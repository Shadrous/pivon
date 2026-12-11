//! Engine and model selection shared by the Setup and Model sections of Settings. Every
//! check, save and install decision is made by `api::engine_setup`.

use crate::assets::Icon;
use crate::components::input::{InputEvent, TextInput};
use crate::components::*;
use crate::runtime;
use crate::theme::*;
use gpui::{
    div, prelude::*, px, Context, Entity, EventEmitter, PathPromptOptions, SharedString,
    Subscription, Window,
};
use pivon_api::engine_setup::{
    self as engines, CompatibilityIssueDto, EngineInstallPhase, EngineInstallStatusDto,
    EngineOptionDto, EngineSelectionDto, EngineSetupDto,
};
use pivon_core::engines::{EngineKind, ModelRole, Resolution};
use std::time::Duration;

pub enum EngineCardEvent {
    Saved,
}

pub struct EngineCard {
    setup: Option<EngineSetupDto>,
    draft: Option<EngineSelectionDto>,
    chat: Entity<TextInput>,
    embedding: Entity<TextInput>,
    router: Entity<TextInput>,
    load_error: Option<String>,
    saving: bool,
    message: Option<String>,
    issues: Vec<CompatibilityIssueDto>,
    confirm_install: Option<EngineKind>,
    install: Option<EngineInstallStatusDto>,
    install_error: Option<String>,
    same_router_path: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<EngineCardEvent> for EngineCard {}

impl EngineCard {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let chat = cx.new(|cx| TextInput::new(cx, "Chat model file or folder"));
        let embedding = cx.new(|cx| TextInput::new(cx, "RAG embedding model file or ONNX folder"));
        let router = cx.new(|cx| TextInput::new(cx, "Workflow matching model (ONNX folder)"));
        let _subscriptions = vec![
            cx.subscribe(&embedding, |card, _, event, cx| {
                if matches!(event, InputEvent::Changed) {
                    card.refresh_same_router_path(cx);
                }
            }),
            cx.subscribe(&router, |card, _, event, cx| {
                if matches!(event, InputEvent::Changed) {
                    card.refresh_same_router_path(cx);
                }
            }),
        ];
        let mut card = Self {
            setup: None,
            draft: None,
            chat,
            embedding,
            router,
            load_error: None,
            saving: false,
            message: None,
            issues: Vec::new(),
            confirm_install: None,
            install: None,
            install_error: None,
            same_router_path: false,
            _subscriptions,
        };
        card.load(false, cx);
        card
    }

    /// Re-read the saved selection, e.g. after a download selected a model.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.issues.clear();
        self.message = None;
        self.load(false, cx);
    }

    fn load(&mut self, keep_draft: bool, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking(engines::get_engine_setup).await;
            let _ = this.update(cx, |card, cx| {
                match result {
                    Ok(setup) => {
                        if !keep_draft || card.draft.is_none() {
                            card.set_draft(setup.selection.clone(), cx);
                        }
                        card.setup = Some(setup);
                        card.load_error = None;
                    }
                    Err(error) => card.load_error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn set_draft(&mut self, selection: EngineSelectionDto, cx: &mut Context<Self>) {
        self.chat.update(cx, |i, cx| {
            i.set_text(selection.chat_model_path.clone(), cx)
        });
        self.embedding.update(cx, |i, cx| {
            i.set_text(selection.embedding_model_path.clone(), cx)
        });
        self.router.update(cx, |i, cx| {
            i.set_text(selection.router_model_path.clone(), cx)
        });
        self.draft = Some(selection);
        self.refresh_same_router_path(cx);
    }

    fn refresh_same_router_path(&mut self, cx: &mut Context<Self>) {
        if !self.draft.as_ref().is_some_and(|d| d.separate_router_model) {
            self.same_router_path = false;
            return;
        }
        let emb_text = self.embedding.read(cx).text().trim().to_string();
        let router_text = self.router.read(cx).text().trim().to_string();
        if emb_text.is_empty() || router_text.is_empty() {
            self.same_router_path = false;
            return;
        }
        if emb_text == router_text {
            self.same_router_path = true;
            return;
        }
        cx.spawn(async move |this, cx| {
            let same = runtime::blocking(move || {
                std::fs::canonicalize(&emb_text)
                    .ok()
                    .zip(std::fs::canonicalize(&router_text).ok())
                    .is_some_and(|(a, b)| a == b)
            })
            .await;
            let _ = this.update(cx, |card, cx| {
                if card.same_router_path != same {
                    card.same_router_path = same;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn current(&self, cx: &Context<Self>) -> Option<EngineSelectionDto> {
        let mut selection = self.draft.clone()?;
        selection.chat_model_path = self.chat.read(cx).text().trim().to_string();
        selection.embedding_model_path = self.embedding.read(cx).text().trim().to_string();
        selection.router_model_path = self.router.read(cx).text().trim().to_string();
        Some(selection)
    }

    fn option(&self, kind: EngineKind) -> Option<&EngineOptionDto> {
        self.setup.as_ref()?.options.iter().find(|o| o.kind == kind)
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(selection) = self.current(cx) else {
            return;
        };
        self.saving = true;
        self.message = None;
        self.issues.clear();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking(move || engines::save_engine_selection(selection)).await;
            let _ = this.update(cx, |card, cx| {
                card.saving = false;
                match result {
                    Ok(result) if result.saved => {
                        card.set_draft(result.selection, cx);
                        card.message = Some("Engine and models saved.".into());
                        cx.emit(EngineCardEvent::Saved);
                        card.load(true, cx);
                    }
                    Ok(result) => card.issues = result.issues,
                    Err(error) => card.message = Some(format!("Could not save: {error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn resolve(
        &mut self,
        role: ModelRole,
        resolution: Resolution,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Resolution::ChooseAnotherModel { role } = resolution {
            self.pick_model(role, window, cx);
            return;
        }
        let Some(current) = self.current(cx) else {
            return;
        };
        let next = current.apply(&resolution, role);
        self.set_draft(next, cx);
        self.issues.clear();
        let engine = match resolution {
            Resolution::SwitchEngine { engine } => Some(engine),
            Resolution::ChooseAnotherModel { .. } => None,
        };
        self.message = Some("Applied. Review and save.".into());
        if let Some(engine) = engine {
            if self
                .option(engine)
                .is_some_and(|o| o.needs_install() && o.install.is_some())
            {
                self.confirm_install = Some(engine);
            }
        }
        cx.notify();
    }

    fn pick_model(&mut self, role: ModelRole, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = &self.draft else { return };
        let (allow_files, allow_dirs) = if role == ModelRole::Embedding {
            (true, true)
        } else {
            let folder = self
                .option(draft.kind)
                .is_some_and(|o| o.model_selection == "folder");
            (!folder, folder)
        };
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: allow_files,
            directories: allow_dirs,
            multiple: false,
            prompt: Some("Use this model".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |card, cx| {
                let text = path.display().to_string();
                let input = if role == ModelRole::Embedding {
                    &card.embedding
                } else {
                    &card.chat
                };
                input.update(cx, |i, cx| i.set_text(text, cx));
                card.refresh_same_router_path(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn pick_router_model(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Use this workflow matching model folder".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |card, cx| {
                let text = path.display().to_string();
                card.router.update(cx, |i, cx| i.set_text(text, cx));
                card.refresh_same_router_path(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn set_engine(&mut self, _role: ModelRole, kind: EngineKind, cx: &mut Context<Self>) {
        let Some(mut current) = self.current(cx) else {
            return;
        };
        current.kind = kind;
        self.set_draft(current, cx);
        cx.notify();
    }

    fn start_install(&mut self, kind: EngineKind, cx: &mut Context<Self>) {
        self.confirm_install = None;
        self.install_error = None;
        let _runtime = runtime::handle().enter();
        match engines::start_engine_install(kind) {
            Ok(status) => {
                let id = status.operation_id;
                self.install = Some(status);
                runtime::poll_until(
                    cx,
                    Duration::from_millis(500),
                    move || engines::get_engine_install_status(id),
                    |card, status, cx| match status {
                        Ok(status) => {
                            let finished = status.phase != EngineInstallPhase::Running;
                            if status.phase == EngineInstallPhase::Completed {
                                cx.emit(EngineCardEvent::Saved);
                            }
                            card.install = Some(status);
                            if finished {
                                card.load(true, cx);
                            }
                            finished
                        }
                        Err(error) => {
                            card.install_error = Some(format!("{error:#}"));
                            true
                        }
                    },
                );
            }
            Err(error) => self.install_error = Some(format!("{error:#}")),
        }
        cx.notify();
    }

    fn cancel_install(&mut self, cx: &mut Context<Self>) {
        if let Some(status) = &self.install {
            if let Err(error) = engines::cancel_engine_install(status.operation_id) {
                self.install_error = Some(format!("{error:#}"));
            }
        }
        cx.notify();
    }

    fn engine_choice(
        &self,
        role: ModelRole,
        selected: EngineKind,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let options: Vec<(EngineKind, SharedString)> = self
            .setup
            .as_ref()
            .map(|s| {
                s.options
                    .iter()
                    .map(|o| {
                        let suffix = if !o.available {
                            " (not available here)"
                        } else if o.installed == Some(false) {
                            " (not installed)"
                        } else {
                            ""
                        };
                        (
                            o.kind,
                            SharedString::from(format!("{}{suffix}", o.display_name)),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let this = cx.entity().downgrade();
        segmented(
            format!("engine-{role:?}"),
            options,
            &selected,
            move |kind, _, cx| {
                let _ = this.update(cx, |card, cx| card.set_engine(role, kind, cx));
            },
            cx,
        )
    }
}

impl Render for EngineCard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let mut card = card(cx).child(subtitle("Engine and models")).child(body_muted(
            "Choose the engine that runs your models. Chat and embedding models are checked separately.",
            cx,
        ));
        if let Some(error) = self.load_error.clone() {
            return card.child(
                callout(Tone::Critical, cx)
                    .child(body_muted(
                        format!("Could not read engine options: {error}"),
                        cx,
                    ))
                    .child(
                        Button::new("engine-retry", "Retry")
                            .on_click(cx.listener(|c, _, _, cx| c.load(false, cx))),
                    ),
            );
        }
        let Some(draft) = self.draft.clone() else {
            return card.child(caption("Loading engine options…", cx));
        };
        let chat_option = self.option(draft.kind).cloned();
        if let Some(option) = &chat_option {
            card = card.child(caption(option.detail.clone(), cx));
        }
        card =
            card.child(strong("Chat engine"))
                .child(self.engine_choice(ModelRole::Chat, draft.kind, cx))
                .child(
                    div()
                        .flex()
                        .gap(SPACE_2)
                        .child(div().flex_1().child(self.chat.clone()))
                        .child(Button::icon("pick-chat", Icon::Folder).on_click(
                            cx.listener(|c, _, w, cx| c.pick_model(ModelRole::Chat, w, cx)),
                        )),
                )
                .child(strong(if draft.separate_router_model {
                    "RAG embedding model (ONNX)"
                } else {
                    "Embedding and workflow matching model (ONNX)"
                }))
                .child(
                    div()
                        .flex()
                        .gap(SPACE_2)
                        .child(div().flex_1().child(self.embedding.clone()))
                        .child(Button::icon("pick-embed", Icon::Folder).on_click(
                            cx.listener(|c, _, w, cx| c.pick_model(ModelRole::Embedding, w, cx)),
                        )),
                )
                .child({
                    let this = cx.entity().downgrade();
                    div()
                        .pt(SPACE_1)
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            Switch::new(
                                "separate-router-model",
                                "Use separate models for RAG and workflow matching",
                                draft.separate_router_model,
                            )
                            .on_toggle(move |value, _, cx| {
                                let _ = this.update(cx, |c, cx| {
                                    if let Some(d) = &mut c.draft {
                                        d.separate_router_model = value;
                                    }
                                    c.refresh_same_router_path(cx);
                                    cx.notify();
                                });
                            }),
                        )
                        .child(caption(
                            if draft.separate_router_model {
                                "Select a separate ONNX folder for workflow matching below."
                            } else {
                                "One model handles knowledge search and workflow matching."
                            },
                            cx,
                        ))
                });
        if draft.separate_router_model {
            let same_path = self.same_router_path;
            card = card
                .child(strong("Workflow matching model"))
                .child(
                    div()
                        .flex()
                        .gap(SPACE_2)
                        .child(div().flex_1().child(self.router.clone()))
                        .child(Button::icon("pick-router", Icon::Folder).on_click(
                            cx.listener(|c, _, w, cx| c.pick_router_model(w, cx)),
                        )),
                )
                .when(same_path, |el| {
                    el.child(caption(
                        "Matches the RAG embedding model — Pivon will treat this as unified and load only one copy.",
                        cx,
                    ))
                });
        }
        // Install offers for engines that need one.
        for option in self
            .setup
            .as_ref()
            .map(|s| s.options.clone())
            .unwrap_or_default()
        {
            if option.needs_install() && option.install.is_some() && option.kind == draft.kind {
                let kind = option.kind;
                card = card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(SPACE_2)
                        .child(badge(
                            Tone::Caution,
                            format!("{} is not installed", option.display_name),
                            cx,
                        ))
                        .child(div().flex_1())
                        .child(
                            Button::new(
                                SharedString::from(format!("install-{kind:?}")),
                                "Install…",
                            )
                            .on_click(cx.listener(
                                move |c, _, _, cx| {
                                    c.confirm_install = Some(kind);
                                    cx.notify();
                                },
                            )),
                        ),
                );
            }
        }
        if let Some(kind) = self.confirm_install {
            if let Some(option) = self.option(kind).cloned() {
                let install = option
                    .install
                    .clone()
                    .unwrap_or(engines::EngineInstallInfoDto {
                        commands: vec![],
                        prerequisites_met: false,
                        prerequisite_detail: None,
                    });
                card =
                    card.child(
                        callout(Tone::Caution, cx)
                            .child(strong(format!("Install {}?", option.display_name)))
                            .child(body_muted(
                                "Pivon will perform these steps to download and install it:",
                                cx,
                            ))
                            .children(install.commands.iter().map(|c| mono(c.clone())))
                            .when(!install.prerequisites_met, |el| {
                                el.child(
                                    div()
                                        .text_size(TEXT_CAPTION)
                                        .text_color(theme.critical)
                                        .child(install.prerequisite_detail.clone().unwrap_or_else(
                                            || "Prerequisites are missing.".into(),
                                        )),
                                )
                            })
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .gap(SPACE_2)
                                    .child(Button::new("install-no", "Cancel").on_click(
                                        cx.listener(|c, _, _, cx| {
                                            c.confirm_install = None;
                                            cx.notify();
                                        }),
                                    ))
                                    .child(
                                        Button::new("install-yes", "Install")
                                            .accent()
                                            .disabled(!install.prerequisites_met)
                                            .on_click(cx.listener(move |c, _, _, cx| {
                                                c.start_install(kind, cx)
                                            })),
                                    ),
                            ),
                    );
            }
        }
        if let Some(error) = self.install_error.clone() {
            card = card.child(
                div()
                    .text_size(TEXT_CAPTION)
                    .text_color(theme.critical)
                    .child(format!("Install failed to start: {error}")),
            );
        }
        if let Some(install) = self.install.clone() {
            let text = match install.phase {
                EngineInstallPhase::Running => format!(
                    "Installing… {}",
                    install.current_command.clone().unwrap_or_default()
                ),
                EngineInstallPhase::Completed => format!(
                    "Installed at {}.",
                    install
                        .installed_path
                        .clone()
                        .unwrap_or_else(|| "the default location".into())
                ),
                EngineInstallPhase::Failed => format!(
                    "Install failed: {}",
                    install
                        .error
                        .clone()
                        .unwrap_or_else(|| "unknown error".into())
                ),
                EngineInstallPhase::Cancelled => "Install cancelled.".into(),
            };
            let running = install.phase == EngineInstallPhase::Running;
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(SPACE_1)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(SPACE_2)
                            .child(div().flex_1().child(body_muted(text, cx)))
                            .when(running, |el| {
                                el.child(
                                    Button::new("install-cancel", "Cancel install")
                                        .small()
                                        .on_click(cx.listener(|c, _, _, cx| c.cancel_install(cx))),
                                )
                            }),
                    )
                    .when(!install.log_tail.is_empty(), |el| {
                        el.child(
                            div()
                                .max_h(px(140.))
                                .p(SPACE_2)
                                .rounded(RADIUS_SM)
                                .bg(theme.surface_sunken)
                                .overflow_hidden()
                                .children(
                                    install
                                        .log_tail
                                        .iter()
                                        .rev()
                                        .take(8)
                                        .rev()
                                        .map(|l| mono(l.clone())),
                                ),
                        )
                    }),
            );
        }
        for (index, issue) in self.issues.clone().into_iter().enumerate() {
            let role = issue.role;
            card = card.child(
                callout(Tone::Critical, cx)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(SPACE_2)
                            .child(icon(Icon::Warning, theme.critical, px(16.)))
                            .child(strong(format!(
                                "This {} can't run yet",
                                if role == ModelRole::Embedding {
                                    "embedding model"
                                } else {
                                    "chat model"
                                }
                            ))),
                    )
                    .child(body_muted(issue.reason.clone(), cx))
                    .child(div().flex().flex_wrap().gap(SPACE_2).children(
                        issue.resolutions.iter().enumerate().map(|(r, res)| {
                            let resolution = res.resolution.clone();
                            let mut label = res.description.clone();
                            if let Some(first) = label.get_mut(0..1) {
                                first.make_ascii_uppercase();
                            }
                            Button::new(SharedString::from(format!("resolve-{index}-{r}")), label)
                                .on_click(cx.listener(move |c, _, w, cx| {
                                    c.resolve(role, resolution.clone(), w, cx)
                                }))
                        }),
                    )),
            );
        }
        card.child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(
                    div()
                        .flex_1()
                        .when_some(self.message.clone(), |el, m| el.child(caption(m, cx))),
                )
                .child(
                    Button::new(
                        "engine-save",
                        if self.saving {
                            "Checking…"
                        } else {
                            "Save engine and models"
                        },
                    )
                    .accent()
                    .disabled(self.saving)
                    .on_click(cx.listener(|c, _, _, cx| c.save(cx))),
                ),
        )
    }
}
