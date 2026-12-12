//! Settings: a draft of the saved configuration edited across sections and
//! saved together. Saving merges the draft onto the latest saved values and
//! hands it to `api::desktop::save_settings`.

mod advanced;
mod extensions;
mod general;
mod model;
mod search_data;
mod widgets;
mod workspace;

use super::engine::{EngineCard, EngineCardEvent};
use super::setup::SetupView;
use crate::assets::Icon;
use crate::components::input::TextInput;
use crate::components::*;
use crate::runtime;
use crate::shell::hotkey::Binding;
use crate::state::{self, AppState, Section as LibrarySection};
use crate::theme::*;
use gpui::{
    div, prelude::*, px, AnyElement, Context, Entity, FontWeight, SharedString, Subscription, Task,
    Window,
};
use pivon_api::desktop::{self, AppFolder, ThinkingMode, ThinkingTier};
use pivon_core::config::PivonConfig;
use pivon_core::hardware::VramSnapshot;
use pivon_core::runtime::RuntimeConfigStatus;
use pivon_core::sampling::SamplingSettings;
use pivon_memory::metadata::StorageStats;
use pivon_memory::trust::store::{DomainPreference, TrustRecord};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Section {
    General,
    Workspace,
    Extensions,
    Model,
    Resources,
    Search,
    Memory,
    Data,
    Shortcuts,
    Advanced,
    Setup,
}

const SECTIONS: [(Section, &str); 11] = [
    (Section::General, "General"),
    (Section::Workspace, "Workspace"),
    (Section::Extensions, "Extensions"),
    (Section::Model, "Model and engine"),
    (Section::Resources, "Resources and sleep"),
    (Section::Search, "Search and sources"),
    (Section::Memory, "Memory"),
    (Section::Data, "Data"),
    (Section::Shortcuts, "Shortcuts"),
    (Section::Advanced, "Advanced"),
    (Section::Setup, "Setup and dependencies"),
];

/// A destructive action waiting for typed confirmation.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Confirm {
    WipeConversations,
}

pub struct SettingsView {
    app: Entity<AppState>,
    section: Section,
    saved: PivonConfig,
    draft: PivonConfig,
    saving: bool,
    save_error: Option<String>,
    summon: Entity<TextInput>,
    dock: Entity<TextInput>,
    system_prompt: Entity<TextInput>,
    trust_filter: Entity<TextInput>,
    confirm_input: Entity<TextInput>,
    engine: Entity<EngineCard>,
    setup: Option<Entity<SetupView>>,
    models: Vec<String>,
    model_error: Option<String>,
    estimated_vram_mb: Option<u64>,
    vram: Option<VramSnapshot>,
    vram_error: Option<String>,
    runtime_status: Option<RuntimeConfigStatus>,
    autostart_registered: Option<bool>,
    transition_busy: bool,
    transition_message: Option<(bool, String)>,
    storage: Option<StorageStats>,
    storage_error: Option<String>,
    trusted: Vec<TrustRecord>,
    preferences: Vec<DomainPreference>,
    trust_error: Option<String>,
    confirm: Option<Confirm>,
    /// The selected model's own sampling, keyed by its path.
    recommended_sampling: Option<(std::path::PathBuf, SamplingSettings)>,
    /// Active per-model learned tool & argument aliases (`2.3` / `2.4`).
    learned_fixes: Vec<pivon_core::learned_fixes::LearnedFix>,
    loop_heads_overview: Option<pivon_api::loop_heads::LoopHeadsOverview>,
    loop_head_busy_id: Option<String>,
    loop_head_error: Option<String>,
    extensions: Vec<pivon_api::mcp::McpCatalogItem>,
    extensions_loading: bool,
    extensions_busy: Option<String>,
    extensions_error: Option<(Option<String>, String)>,
    installed_extras: std::collections::BTreeSet<String>,
    extras_expanded: bool,
    extras_busy: Option<pivon_api::extras::Module>,
    extras_error: Option<String>,
    file_batches: Vec<pivon_memory::FileBatchRunRecord>,
    selected_batch: Option<(
        pivon_memory::FileBatchRunRecord,
        Vec<pivon_memory::FileBatchStepRecord>,
    )>,
    batch_undo_report: Option<pivon_tools::file_batch::BatchUndoReport>,
    batch_busy: bool,
    batch_error: Option<String>,
    index_rebuild_busy: bool,
    index_rebuild_status: Option<(bool, String)>,
    _poll: Task<()>,
    _subs: Vec<Subscription>,
}

impl SettingsView {
    pub fn new(app: Entity<AppState>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let saved = pivon_api::settings::get_config();
        let summon = cx.new(|cx| {
            TextInput::new(cx, "Ctrl + Shift + Space").with_text(saved.hotkey_summon.clone())
        });
        let dock = cx.new(|cx| TextInput::new(cx, "Ctrl + D").with_text(saved.hotkey_dock.clone()));
        let system_prompt = cx.new(|cx| {
            TextInput::new(cx, "Default system prompt")
                .multiline(4, 12)
                .enter_inserts_newline()
                .with_text(saved.system_prompt.clone())
        });
        let trust_filter = cx.new(|cx| TextInput::new(cx, "Filter domains"));
        let confirm_input = cx.new(|cx| TextInput::new(cx, "DELETE"));
        let engine = cx.new(EngineCard::new);
        let subs = vec![
            cx.observe(&app, |_, _, cx| cx.notify()),
            cx.subscribe(&engine, |view, _, EngineCardEvent::Saved, cx| {
                // The engine card saves its own fields; refresh only those fields
                // so a later settings save does not revert them or clobber unsaved
                // tuning/oMLX toggles in `view.draft.engine`.
                let latest = pivon_api::settings::get_config();
                if view.draft.server_path == view.saved.server_path {
                    view.draft.server_path = latest.server_path.clone();
                }
                view.draft.engine.kind = latest.engine.kind;
                view.draft.engine.bonsai_server_path = latest.engine.bonsai_server_path.clone();
                view.draft.engine.omlx_executable = latest.engine.omlx_executable.clone();
                // Only adopt the engine card's model fields the user has not
                // already edited in this draft.
                if view.draft.model_path == view.saved.model_path {
                    view.draft.model_path = latest.model_path.clone();
                }
                if view.draft.model_file == view.saved.model_file {
                    view.draft.model_file = latest.model_file.clone();
                }
                if view.draft.embedding_model_file == view.saved.embedding_model_file {
                    view.draft.embedding_model_file = latest.embedding_model_file.clone();
                }
                view.draft.separate_router_model = latest.separate_router_model;
                if view.draft.router_model_path == view.saved.router_model_path {
                    view.draft.router_model_path = latest.router_model_path.clone();
                }
                view.saved = latest;
                view.app.update(cx, |s, cx| {
                    s.refresh_setup_status(cx);
                    s.refresh_active_loop_head(cx);
                    s.refresh_input_modalities(cx);
                });
                view.scan_models(cx);
                view.refresh_learned_fixes(cx);
                view.refresh_loop_heads(cx);
                view.refresh_estimated_vram(cx);
            }),
            cx.subscribe(&trust_filter, |view, _, _, cx| view.load_trust(cx)),
            cx.observe(&confirm_input, |_, _, cx| cx.notify()),
        ];
        let poll = cx.spawn(async move |this, cx| loop {
            let _ = this.update(cx, |view, cx| {
                if view.section == Section::Resources {
                    view.refresh_vram(cx);
                }
            });
            cx.background_executor().timer(Duration::from_secs(3)).await;
            if this.upgrade().is_none() {
                break;
            }
        });
        let mut view = Self {
            app,
            section: Section::General,
            draft: saved.clone(),
            saved,
            saving: false,
            save_error: None,
            summon,
            dock,
            system_prompt,
            trust_filter,
            confirm_input,
            engine,
            setup: None,
            models: Vec::new(),
            model_error: None,
            estimated_vram_mb: None,
            vram: None,
            vram_error: None,
            runtime_status: None,
            autostart_registered: None,
            transition_busy: false,
            transition_message: None,
            storage: None,
            storage_error: None,
            trusted: Vec::new(),
            preferences: Vec::new(),
            trust_error: None,
            confirm: None,
            recommended_sampling: None,
            learned_fixes: Vec::new(),
            loop_heads_overview: None,
            loop_head_busy_id: None,
            loop_head_error: None,
            extensions: Vec::new(),
            extensions_loading: false,
            extensions_busy: None,
            extensions_error: None,
            installed_extras: Default::default(),
            extras_expanded: false,
            extras_busy: None,
            extras_error: None,
            file_batches: Vec::new(),
            selected_batch: None,
            batch_undo_report: None,
            batch_busy: false,
            batch_error: None,
            index_rebuild_busy: false,
            index_rebuild_status: None,
            _poll: poll,
            _subs: subs,
        };
        view.refresh_runtime(cx);
        view.scan_models(cx);
        view.refresh_learned_fixes(cx);
        view.refresh_loop_heads(cx);
        view.refresh_estimated_vram(cx);
        view
    }

    fn select(&mut self, section: Section, cx: &mut Context<Self>) {
        self.section = section;
        self.confirm = None;
        match section {
            Section::Model => {
                self.refresh_learned_fixes(cx);
                self.refresh_loop_heads(cx);
            }
            Section::Workspace => self.app.update(cx, |s, cx| {
                s.reload_workflows(cx);
                s.refresh_file_grants(cx);
            }),
            Section::Extensions => self.load_extensions(cx),
            Section::Resources => self.refresh_vram(cx),
            Section::Search => self.load_trust(cx),
            Section::Setup => self.app.update(cx, |s, cx| s.refresh_setup_status(cx)),
            Section::Data => {
                self.load_storage(cx);
                self.load_file_batches(cx);
            }
            Section::General => self.refresh_runtime(cx),
            Section::Advanced => self.load_recommended_sampling(cx),
            _ => {}
        }
        cx.notify();
    }

    pub fn open_setup(&mut self, cx: &mut Context<Self>) {
        self.select(Section::Setup, cx);
    }

    pub fn open_file_batch(&mut self, batch_id: String, cx: &mut Context<Self>) {
        self.select(Section::Data, cx);
        self.inspect_file_batch(batch_id, cx);
    }

    fn edit(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut PivonConfig)) {
        change(&mut self.draft);
        self.refresh_estimated_vram(cx);
        cx.notify();
    }

    pub(super) fn refresh_estimated_vram(&mut self, cx: &mut Context<Self>) {
        let cfg = self.draft.clone();
        let ctx = cfg.context_length;
        cx.spawn(async move |this, cx| {
            let est = runtime::blocking(move || desktop::estimated_vram_mb(&cfg, ctx)).await;
            let _ = this.update(cx, |view, cx| {
                if view.estimated_vram_mb != est {
                    view.estimated_vram_mb = est;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    // -- loading ------------------------------------------------------------

    fn refresh_runtime(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let (status, autostart) = runtime::blocking(|| {
                (
                    pivon_api::chat::runtime_config_status(),
                    pivon_api::system::is_autostart_enabled(),
                )
            })
            .await;
            let _ = this.update(cx, |view, cx| {
                view.runtime_status = Some(status);
                view.autostart_registered = Some(autostart);
                cx.notify();
            });
        })
        .detach();
    }

    fn load_recommended_sampling(&mut self, cx: &mut Context<Self>) {
        let config = self.draft.clone();
        let key = config.model_path.join(&config.model_file);
        if self
            .recommended_sampling
            .as_ref()
            .is_some_and(|(path, _)| *path == key)
        {
            return;
        }
        cx.spawn(async move |this, cx| {
            let sampling = runtime::blocking(move || desktop::recommended_sampling(&config)).await;
            let _ = this.update(cx, |view, cx| {
                view.recommended_sampling = Some((key, sampling));
                cx.notify();
            });
        })
        .detach();
    }

    fn scan_models(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking(desktop::scan_models).await;
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(models) => {
                        view.models = models;
                        view.model_error = None;
                    }
                    Err(error) => {
                        view.model_error =
                            Some(format!("Could not scan the models folder: {error:#}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_vram(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking(pivon_api::system::get_vram_snapshot).await;
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(snapshot) => {
                        view.vram = Some(snapshot);
                        view.vram_error = None;
                    }
                    Err(error) => view.vram_error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_storage(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking(pivon_api::export::get_storage_stats).await;
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(stats) => {
                        view.storage = Some(stats);
                        view.storage_error = None;
                    }
                    Err(error) => {
                        view.storage_error =
                            Some(format!("Storage counts are unavailable: {error:#}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_trust(&mut self, cx: &mut Context<Self>) {
        let filter = self.trust_filter.read(cx).text().trim().to_string();
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking(move || -> anyhow::Result<_> {
                let filter = (!filter.is_empty()).then_some(filter);
                let trusted = pivon_api::search::list_trusted_domains(100, 0, filter)?;
                let preferences = pivon_api::search::get_domain_preferences()?;
                Ok((trusted, preferences))
            })
            .await;
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok((trusted, preferences)) => {
                        view.trusted = trusted;
                        view.preferences = preferences;
                        view.trust_error = None;
                    }
                    Err(error) => view.trust_error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // -- actions ------------------------------------------------------------

    fn validate_shortcuts(&self, cx: &Context<Self>) -> Result<(String, String), String> {
        let summon = Binding::parse(self.summon.read(cx).text())
            .map_err(|e| format!("Summon shortcut: {e}"))?;
        let dock =
            Binding::parse(self.dock.read(cx).text()).map_err(|e| format!("Dock shortcut: {e}"))?;
        if summon.canonical == dock.canonical {
            return Err("The summon and dock shortcuts must differ.".into());
        }
        Ok((summon.canonical, dock.canonical))
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.saving || self.extras_busy.is_some() {
            return;
        }
        let (summon, dock) = match self.validate_shortcuts(cx) {
            Ok(pair) => pair,
            Err(error) => {
                self.save_error = Some(error);
                self.section = Section::Shortcuts;
                cx.notify();
                return;
            }
        };
        let mut draft = self.draft.clone();
        draft.hotkey_summon = summon;
        draft.hotkey_dock = dock;
        draft.system_prompt = self.system_prompt.read(cx).text().to_string();
        let latest = pivon_api::settings::get_config();
        let candidate = match desktop::merge_config_changes(&self.saved, &draft, &latest) {
            Ok(candidate) => candidate,
            Err(error) => {
                self.save_error = Some(format!("Could not save settings: {error:#}"));
                cx.notify();
                return;
            }
        };
        self.saving = true;
        self.save_error = None;
        cx.notify();
        let task = self
            .app
            .update(cx, |s, cx| s.save_settings(candidate.clone(), cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                view.saving = false;
                match result {
                    Ok(()) => {
                        view.saved = candidate.clone();
                        view.draft = candidate;
                        view.app.update(cx, |s, cx| s.close_settings(cx));
                    }
                    Err(error) => {
                        let persisted = pivon_api::settings::get_config();
                        if serde_json::to_value(&persisted).ok() == serde_json::to_value(&candidate).ok() {
                            view.saved = persisted;
                            view.draft = candidate;
                            view.save_error = Some(format!(
                                "Settings were saved, but another apply step failed: {error:#}. Check the status below."
                            ));
                        } else {
                            view.save_error = Some(format!("{error:#}"));
                        }
                        view.refresh_runtime(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        self.app.update(cx, |s, cx| s.close_settings(cx));
    }

    fn retry_summon(&mut self, cx: &mut Context<Self>) {
        let label = self.saved.hotkey_summon.clone();
        self.app
            .update(cx, |_, cx| cx.emit(state::AppEvent::RebindSummon(label)));
    }

    fn transition(&mut self, wake: bool, cx: &mut Context<Self>) {
        if self.transition_busy {
            return;
        }
        self.transition_busy = true;
        self.transition_message = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime::run(async move {
                if wake {
                    pivon_api::system::trigger_wake().await
                } else {
                    pivon_api::system::trigger_sleep().await
                }
            })
            .await;
            let _ = this.update(cx, |view, cx| {
                view.transition_busy = false;
                view.transition_message = Some(match result {
                    Ok(ms) => (
                        true,
                        format!(
                            "{} in {:.1} s.",
                            if wake {
                                "Model loaded"
                            } else {
                                "Model unloaded"
                            },
                            ms as f64 / 1000.0
                        ),
                    ),
                    Err(error) => (false, format!("Model transition failed: {error:#}")),
                });
                view.refresh_vram(cx);
                view.app.update(cx, |s, cx| s.refresh_status(cx));
                cx.notify();
            });
        })
        .detach();
    }

    fn open_folder(&self, folder: AppFolder, cx: &mut Context<Self>) {
        if let Err(error) = desktop::open_app_folder(folder) {
            state::notify_error(cx, format!("Could not open the folder: {error:#}"));
        }
    }

    fn ask(&mut self, confirm: Confirm, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm = Some(confirm);
        self.confirm_input.update(cx, |i, cx| i.clear(cx));
        self.confirm_input.read(cx).focus(window);
        cx.notify();
    }

    fn confirmed(&mut self, cx: &mut Context<Self>) {
        let Some(confirm) = self.confirm.take() else {
            return;
        };
        let typed = self.confirm_input.read(cx).text().trim().to_string();
        if typed != "DELETE" {
            return;
        }
        match confirm {
            Confirm::WipeConversations => {
                let app = self.app.clone();
                let view = cx.entity().downgrade();
                state::run_or_toast(
                    cx,
                    "Conversation wipe failed",
                    pivon_api::export::clear_all_conversations,
                    move |_, cx| {
                        state::notify(cx, "All conversation history was deleted.");
                        app.update(cx, |s, cx| s.reload_sessions(cx));
                        let _ = view.update(cx, |v, cx| v.load_storage(cx));
                    },
                );
            }
        }
        cx.notify();
    }

    // -- rendering helpers ----------------------------------------------------

    fn confirm_panel(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let confirm = self.confirm?;
        let typed = self.confirm_input.read(cx).text().trim() == "DELETE";
        let (title, body, button) = match confirm {
            Confirm::WipeConversations => (
                "Delete all conversations?",
                "Every conversation, message, summary, unreferenced attachment, and file-batch undo history is removed for good. Global and project memories stay.",
                "Delete all",
            ),
        };
        Some(
            callout(Tone::Critical, cx)
                .child(strong(title))
                .child(body_muted(body, cx))
                .child(caption("Type DELETE to confirm.", cx))
                .child(self.confirm_input.clone())
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(SPACE_2)
                        .child(
                            Button::new("confirm-cancel", "Cancel").on_click(cx.listener(
                                |v, _, _, cx| {
                                    v.confirm = None;
                                    cx.notify();
                                },
                            )),
                        )
                        .child(
                            Button::new("confirm-go", button)
                                .critical()
                                .disabled(!typed)
                                .on_click(cx.listener(|v, _, _, cx| v.confirmed(cx))),
                        ),
                ),
        )
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let content: Vec<AnyElement> = match self.section {
            Section::General => self.general(cx),
            Section::Workspace => self.workspace(cx),
            Section::Extensions => self.extensions(cx),
            Section::Model => self.model(cx),
            Section::Resources => self.resources(cx),
            Section::Search => self.search(cx),
            Section::Memory => self.memory(cx),
            Section::Data => self.data(window, cx),
            Section::Shortcuts => self.shortcuts(cx),
            Section::Advanced => self.advanced(cx),
            Section::Setup => {
                let setup = self.setup.get_or_insert_with(|| {
                    cx.new(|cx| SetupView::new(self.app.clone(), self.engine.clone(), cx))
                });
                vec![any(setup.clone())]
            }
        };
        let confirm = self.confirm_panel(cx);
        let current = self.section;
        let dirty = serde_json::to_value(&self.draft).ok()
            != serde_json::to_value(&self.saved).ok()
            || self.summon.read(cx).text() != self.saved.hotkey_summon
            || self.dock.read(cx).text() != self.saved.hotkey_dock
            || self.system_prompt.read(cx).text() != self.saved.system_prompt;
        // A pending approval in any session gets a persistent strip here so
        // it can be answered without leaving Settings (leaving would drop
        // this view and its unsaved draft edits).
        let pending_approval = {
            let app = self.app.read(cx);
            AppState::pending_approval_target(&app.streams).and_then(
                |(session_id, request_id)| {
                    let s = app.streams.get(&session_id)?;
                    let approval = s.approval.as_ref()?;
                    Some((
                        session_id,
                        request_id,
                        crate::state::stream::friendly_tool_name(&approval.tool_name),
                        super::conversation::approval_preview(
                            &approval.tool_name,
                            &approval.arguments,
                        ),
                        s.resolving_approval || s.approval_decision.is_some(),
                        super::conversation::file_batch_preview_blocked(
                            &approval.tool_name,
                            &approval.arguments,
                        ),
                        s.approval_error.clone(),
                    ))
                },
            )
        };
        let approval_deny_app = self.app.clone();
        let approval_allow_app = self.app.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.surface)
            .child(
                div()
                    .id("settings-strip")
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(px(44.))
                    .pl(if cfg!(target_os = "macos") {
                        px(84.)
                    } else {
                        SPACE_4
                    })
                    .pr(SPACE_2)
                    .border_b_1()
                    .border_color(theme.stroke)
                    .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                        crate::shell::native::begin_drag(window)
                    })
                    .child(
                        div()
                            .text_size(TEXT_BODY)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Settings"),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::icon("settings-close", Icon::Close)
                            .subtle()
                            .small()
                            .on_click(cx.listener(|v, _, _, cx| v.cancel(cx))),
                    ),
            )
            .when_some(
                pending_approval,
                |el, (session_id, request_id, tool_label, preview, busy, allow_blocked, error)| {
                    let deny_app = approval_deny_app.clone();
                    let allow_app = approval_allow_app.clone();
                    let deny_session = session_id.clone();
                    let deny_request = request_id.clone();
                    let allow_session = session_id.clone();
                    let allow_request = request_id.clone();
                    el.child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(SPACE_2)
                            .px(SPACE_4)
                            .py(SPACE_2)
                            .bg(theme.surface_raised)
                            .border_b_1()
                            .border_color(theme.stroke)
                            .child(icon(Icon::Warning, theme.caution, px(16.)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(strong(format!("Allow {tool_label}?")))
                                    .child(
                                        div()
                                            .id("settings-approval-preview")
                                            .mt(SPACE_1)
                                            .max_h(px(132.))
                                            .overflow_y_scroll()
                                            .p(SPACE_2)
                                            .rounded(RADIUS_SM)
                                            .bg(theme.surface_sunken)
                                            .child(mono(preview)),
                                    )
                                    .when_some(error, |el, error| {
                                        el.child(
                                            div()
                                                .text_size(TEXT_CAPTION)
                                                .text_color(theme.critical)
                                                .child(error),
                                        )
                                    }),
                            )
                            .child(
                                Button::new("settings-approval-deny", "Deny")
                                    .disabled(busy)
                                    .on_click(move |_, _, cx| {
                                        deny_app.update(cx, |s, cx| {
                                            s.resolve_approval(
                                                deny_session.clone(),
                                                deny_request.clone(),
                                                false,
                                                cx,
                                            )
                                        })
                                    }),
                            )
                            .child(
                                Button::new("settings-approval-allow", "Allow")
                                    .accent()
                                    .disabled(busy || allow_blocked)
                                    .on_click(move |_, _, cx| {
                                        allow_app.update(cx, |s, cx| {
                                            s.resolve_approval(
                                                allow_session.clone(),
                                                allow_request.clone(),
                                                true,
                                                cx,
                                            )
                                        })
                                    }),
                            ),
                    )
                },
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .w(px(200.))
                            .p(SPACE_2)
                            .gap(px(2.))
                            .border_r_1()
                            .border_color(theme.stroke)
                            .children(SECTIONS.iter().map(|(section, label)| {
                                let section = *section;
                                let active = section == current;
                                div()
                                    .id(SharedString::from(format!("settings-nav-{label}")))
                                    .px(SPACE_3)
                                    .py(px(6.))
                                    .rounded(RADIUS_SM)
                                    .text_size(TEXT_BODY)
                                    .cursor_pointer()
                                    .when(active, |el| {
                                        el.bg(theme.accent_soft)
                                            .text_color(theme.accent)
                                            .font_weight(FontWeight::SEMIBOLD)
                                    })
                                    .when(!active, |el| {
                                        el.text_color(theme.ink_muted).hover(move |s| {
                                            s.bg(theme.surface_hover).text_color(theme.ink)
                                        })
                                    })
                                    .on_click(cx.listener(move |v, _, _, cx| v.select(section, cx)))
                                    .child(*label)
                            })),
                    )
                    .child(
                        // One scroll position per section, so each opens at its top.
                        scroll_column(SharedString::from(format!("settings-content-{current:?}")))
                            .flex_1()
                            .p(SPACE_6)
                            .gap(SPACE_4)
                            .when_some(confirm, |el, c| el.child(c))
                            .children(content),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(SPACE_2)
                    .px(SPACE_4)
                    .py(SPACE_3)
                    .border_t_1()
                    .border_color(theme.stroke)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when_some(self.save_error.clone(), |el, e| {
                                el.child(
                                    div()
                                        .text_size(TEXT_CAPTION)
                                        .text_color(theme.critical)
                                        .child(e),
                                )
                            })
                            .when(self.save_error.is_none() && dirty, |el| {
                                el.child(caption("Unsaved changes", cx))
                            }),
                    )
                    .child(
                        Button::new("settings-cancel", "Cancel")
                            .disabled(self.saving)
                            .on_click(cx.listener(|v, _, _, cx| v.cancel(cx))),
                    )
                    .child(
                        Button::new(
                            "settings-save",
                            if self.saving { "Saving…" } else { "Save" },
                        )
                        .accent()
                        .disabled(self.saving || self.extras_busy.is_some())
                        .on_click(cx.listener(|v, _, _, cx| v.save(cx))),
                    ),
            )
    }
}
