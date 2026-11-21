//! Settings: a draft of the saved configuration edited across sections and
//! saved together. Saving merges the draft onto the latest saved values and
//! hands it to `api::desktop::save_settings`.

use super::engine::{EngineCard, EngineCardEvent};
use crate::assets::Icon;
use crate::components::input::TextInput;
use crate::components::*;
use crate::runtime;
use crate::shell::hotkey::Binding;
use crate::state::{self, AppState, Section as LibrarySection};
use crate::theme::*;
use gpui::{
    div, prelude::*, px, AnyElement, Context, Entity, FontWeight, PathPromptOptions, SharedString,
    Subscription, Task, Window,
};
use piertanova_api::desktop::{self, AppFolder, ThinkingMode, ThinkingTier};
use piertanova_api::export::{BackupOperationKind, BackupOperationPhase, BackupOperationStatus};
use piertanova_api::setup::{AutoThinkingStatusDto, ModelDownloadPhase, ModelDownloadStatusDto};
use piertanova_core::config::PiertanovaConfig;
use piertanova_core::hardware::VramSnapshot;
use piertanova_core::runtime::RuntimeConfigStatus;
use piertanova_core::sampling::SamplingSettings;
use piertanova_memory::metadata::StorageStats;
use piertanova_memory::trust::store::{DomainPreference, TrustRecord};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Section {
    General,
    Model,
    Resources,
    Search,
    Memory,
    Data,
    Shortcuts,
    Advanced,
    Setup,
}

const SECTIONS: [(Section, &str); 9] = [
    (Section::General, "General"),
    (Section::Model, "Model and engine"),
    (Section::Resources, "Resources and sleep"),
    (Section::Search, "Search and sources"),
    (Section::Memory, "Memory"),
    (Section::Data, "Data and backup"),
    (Section::Shortcuts, "Shortcuts"),
    (Section::Advanced, "Advanced"),
    (Section::Setup, "Setup and dependencies"),
];

/// A destructive action waiting for typed confirmation.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Confirm {
    WipeConversations,
    RestoreBackup,
}

pub struct SettingsView {
    app: Entity<AppState>,
    section: Section,
    saved: PiertanovaConfig,
    draft: PiertanovaConfig,
    saving: bool,
    save_error: Option<String>,
    external_change: bool,
    summon: Entity<TextInput>,
    dock: Entity<TextInput>,
    system_prompt: Entity<TextInput>,
    trust_filter: Entity<TextInput>,
    confirm_input: Entity<TextInput>,
    engine: Entity<EngineCard>,
    models: Vec<String>,
    model_error: Option<String>,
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
    backup_path: Option<std::path::PathBuf>,
    backup: Option<BackupOperationStatus>,
    backup_error: Option<String>,
    validated_path: Option<std::path::PathBuf>,
    confirm: Option<Confirm>,
    /// The selected model's own sampling, keyed by its path.
    recommended_sampling: Option<(std::path::PathBuf, SamplingSettings)>,
    /// The Auto thinking model's install state and its running install.
    auto_model: AutoThinkingStatusDto,
    auto_download: Option<ModelDownloadStatusDto>,
    auto_error: Option<String>,
    _poll: Task<()>,
    _subs: Vec<Subscription>,
}

impl SettingsView {
    pub fn new(app: Entity<AppState>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let saved = piertanova_api::settings::get_config();
        let summon = cx.new(|cx| {
            TextInput::new(cx, "Ctrl + Shift + Space").with_text(saved.hotkey_summon.clone())
        });
        let dock = cx.new(|cx| TextInput::new(cx, "Ctrl + D").with_text(saved.hotkey_dock.clone()));
        let system_prompt = cx.new(|cx| {
            TextInput::new(cx, "Default system prompt")
                .multiline(4, 12)
                .with_text(saved.system_prompt.clone())
        });
        let trust_filter = cx.new(|cx| TextInput::new(cx, "Filter domains"));
        let confirm_input = cx.new(|cx| TextInput::new(cx, "DELETE"));
        let engine = cx.new(EngineCard::new);
        let subs = vec![
            cx.subscribe(&engine, |view, _, EngineCardEvent::Saved, cx| {
                // The engine card saves its own fields; refresh the baseline
                // so a later settings save does not revert them.
                let latest = piertanova_api::settings::get_config();
                view.draft.engine = latest.engine.clone();
                view.draft.model_path = latest.model_path.clone();
                view.draft.model_file = latest.model_file.clone();
                view.draft.embedding_model_file = latest.embedding_model_file.clone();
                view.saved = latest;
                view.app.update(cx, |s, cx| s.refresh_setup_status(cx));
                view.scan_models(cx);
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
            external_change: false,
            summon,
            dock,
            system_prompt,
            trust_filter,
            confirm_input,
            engine,
            models: Vec::new(),
            model_error: None,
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
            backup_path: None,
            backup: None,
            backup_error: None,
            validated_path: None,
            confirm: None,
            recommended_sampling: None,
            auto_model: piertanova_api::setup::auto_thinking_status(),
            auto_download: None,
            auto_error: None,
            _poll: poll,
            _subs: subs,
        };
        view.refresh_runtime(cx);
        view.scan_models(cx);
        view
    }

    fn select(&mut self, section: Section, cx: &mut Context<Self>) {
        self.section = section;
        self.confirm = None;
        match section {
            Section::Resources => self.refresh_vram(cx),
            Section::Search => self.load_trust(cx),
            Section::Data => self.load_storage(cx),
            Section::General => self.refresh_runtime(cx),
            Section::Advanced => self.load_recommended_sampling(cx),
            _ => {}
        }
        cx.notify();
    }

    fn edit(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut PiertanovaConfig)) {
        change(&mut self.draft);
        cx.notify();
    }

    // -- loading ------------------------------------------------------------

    fn refresh_runtime(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let (status, autostart) = runtime::blocking(|| {
                (
                    piertanova_api::chat::runtime_config_status(),
                    piertanova_api::system::is_autostart_enabled(),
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
            let result = runtime::blocking(piertanova_api::system::get_vram_snapshot).await;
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
            let result = runtime::blocking(piertanova_api::export::get_storage_stats).await;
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
                let trusted = piertanova_api::search::list_trusted_domains(100, 0, filter)?;
                let preferences = piertanova_api::search::get_domain_preferences()?;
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
        if self.saving {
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
        let latest = piertanova_api::settings::get_config();
        let candidate = match desktop::merge_config_changes(&self.saved, &draft, &latest) {
            Ok(candidate) => candidate,
            Err(error) => {
                self.save_error = Some(format!("Could not save settings: {error:#}"));
                cx.notify();
                return;
            }
        };
        if serde_json::to_value(&latest).ok() != serde_json::to_value(&self.saved).ok() {
            self.external_change = true;
        }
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
                        view.external_change = false;
                        view.app.update(cx, |s, cx| s.close_settings(cx));
                    }
                    Err(error) => {
                        let persisted = piertanova_api::settings::get_config();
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
                    piertanova_api::system::trigger_wake().await
                } else {
                    piertanova_api::system::trigger_sleep().await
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

    fn export_backup(&mut self, cx: &mut Context<Self>) {
        state::run_or_toast(
            cx,
            "Backup failed",
            || piertanova_api::export::export_full_backup_to_file(None),
            |path, cx| state::notify(cx, format!("Full backup exported to {}", path.display())),
        );
    }

    fn choose_backup(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Validate backup".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |view, cx| {
                view.backup_path = Some(path.clone());
                view.validated_path = None;
                view.start_backup(path, None, cx);
            });
        })
        .detach();
    }

    fn start_backup(
        &mut self,
        path: std::path::PathBuf,
        confirmation: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.backup_error = None;
        self.backup = None;
        let started = match &confirmation {
            Some(confirmation) => desktop::begin_backup_restore(path.clone(), confirmation.clone()),
            None => desktop::begin_backup_validation(path.clone()),
        };
        let operation = match started {
            Ok(id) => id,
            Err(error) => {
                self.backup_error = Some(format!("{error:#}"));
                cx.notify();
                return;
            }
        };
        cx.notify();
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            let status = runtime::blocking(move || {
                piertanova_api::export::get_full_backup_operation_status(operation)
            })
            .await;
            let done = this
                .update(cx, |view, cx| {
                    let done = match status {
                        Ok(status) => {
                            let terminal = matches!(
                                status.phase,
                                BackupOperationPhase::Completed
                                    | BackupOperationPhase::Failed
                                    | BackupOperationPhase::CommittedNeedsRefresh
                            );
                            if terminal && status.phase == BackupOperationPhase::Completed {
                                if status.kind == BackupOperationKind::Validate {
                                    view.validated_path = Some(path.clone());
                                } else {
                                    view.validated_path = None;
                                    view.app.update(cx, |s, cx| s.reload_sessions(cx));
                                    view.load_storage(cx);
                                }
                            }
                            view.backup = Some(status);
                            terminal
                        }
                        Err(error) => {
                            view.backup_error = Some(format!("{error:#}"));
                            true
                        }
                    };
                    cx.notify();
                    done
                })
                .unwrap_or(true);
            if done {
                break;
            }
        })
        .detach();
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
                    piertanova_api::export::clear_all_conversations,
                    move |_, cx| {
                        state::notify(cx, "All conversation history was deleted.");
                        app.update(cx, |s, cx| s.reload_sessions(cx));
                        let _ = view.update(cx, |v, cx| v.load_storage(cx));
                    },
                );
            }
            Confirm::RestoreBackup => {
                if let Some(path) = self.validated_path.clone() {
                    self.start_backup(path, Some(typed), cx);
                }
            }
        }
        cx.notify();
    }

    // -- rendering helpers ----------------------------------------------------

    fn heading(&self, title: &str, help: &str, cx: &Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap(SPACE_1)
            .child(subtitle(title.to_string()))
            .child(body_muted(help.to_string(), cx))
    }

    fn switch_row(
        &self,
        id: &'static str,
        label: &str,
        help: &str,
        value: bool,
        set: impl Fn(&mut PiertanovaConfig, bool) + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let set = std::rc::Rc::new(set);
        setting_row(
            label.to_string(),
            Some(help.to_string().into()),
            Switch::new(id, "", value).on_toggle(move |on, _, cx| {
                let set = set.clone();
                let _ = this.update(cx, |view, cx| view.edit(cx, |c| set(c, on)));
            }),
            cx,
        )
    }

    /// The memory the model may use. Automatic by default, worked out from
    /// this machine's hardware; the stepper sets it by hand.
    fn budget_row(
        &self,
        hw: &piertanova_api::settings::HardwareProfile,
        d: &PiertanovaConfig,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        const STEP: u64 = 512;
        let automatic = hw.automatic_budget_mb;
        let memory = if hw.unified_memory {
            "shared memory"
        } else {
            "graphics memory"
        };
        let Some(current) = d.model_memory_budget_mb.or(automatic) else {
            return setting_row(
                "Model memory budget",
                Some("No graphics memory was found, so the model runs on the processor.".into()),
                div(),
                cx,
            );
        };
        let help = match (d.model_memory_budget_mb, automatic) {
            (None, _) if hw.unified_memory => format!(
                "How much of the {memory} the model may use. Automatic: half of this Mac's memory, so other apps keep the rest."
            ),
            (None, _) => format!(
                "How much {memory} the model may use. Automatic: the card's memory minus room for the display and other apps."
            ),
            (Some(_), Some(auto)) => format!(
                "How much {memory} the model may use. Set by hand; automatic for this machine is {:.1} GB.",
                auto as f64 / 1024.0
            ),
            (Some(_), None) => format!("How much {memory} the model may use. Set by hand."),
        };
        let dec = cx.entity().downgrade();
        let inc = dec.clone();
        let reset = dec.clone();
        let mut controls = div().flex().items_center().gap(SPACE_2).child(stepper(
            "model-budget",
            format!("{:.1} GB", current as f64 / 1024.0).into(),
            move |_, cx| {
                let _ = dec.update(cx, |v, cx| {
                    v.edit(cx, |c| {
                        c.model_memory_budget_mb = Some(current.saturating_sub(STEP).max(1024))
                    })
                });
            },
            move |_, cx| {
                let _ = inc.update(cx, |v, cx| {
                    v.edit(cx, |c| c.model_memory_budget_mb = Some(current + STEP))
                });
            },
            cx,
        ));
        if d.model_memory_budget_mb.is_some() {
            controls = controls.child(
                Button::new("model-budget-auto", "Automatic")
                    .subtle()
                    .small()
                    .on_click(move |_, _, cx| {
                        let _ = reset
                            .update(cx, |v, cx| v.edit(cx, |c| c.model_memory_budget_mb = None));
                    }),
            );
        }
        setting_row("Model memory budget", Some(help.into()), controls, cx)
    }

    /// Thinking tokens per level: the preset for this machine's graphics
    /// memory, or the user's own values.
    /// Install state of the Auto thinking model, with a consented download.
    fn auto_model_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use super::setup::{download_text, format_bytes, terminal};
        let running = self
            .auto_download
            .as_ref()
            .is_some_and(|d| !terminal(d.phase));
        let help: SharedString = if self.auto_model.installed {
            format!(
                "Installed ({}). Auto decides per message on this computer.",
                format_bytes(self.auto_model.installed_bytes)
            )
            .into()
        } else {
            format!(
                "Not installed, so Auto thinks on every answer. Installing downloads {} once from Hugging Face, converts it to {} on this computer and deletes the download.",
                format_bytes(self.auto_model.download_bytes),
                format_bytes(self.auto_model.installed_bytes)
            )
            .into()
        };
        let mut control = div().flex().flex_col().gap(SPACE_2);
        if running {
            let id = self.auto_download.as_ref().map(|d| d.operation_id);
            control = control.child(
                Button::new("auto-model-cancel", "Cancel")
                    .subtle()
                    .small()
                    .on_click(move |_, _, _| {
                        if let Some(id) = id {
                            let _ = piertanova_api::setup::cancel_model_download(id);
                        }
                    }),
            );
        } else if !self.auto_model.installed {
            let this = cx.entity().downgrade();
            control = control.child(
                Button::new(
                    "auto-model-install",
                    format!("Download {}", format_bytes(self.auto_model.download_bytes)),
                )
                .small()
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |v, cx| v.install_auto_model(cx));
                }),
            );
        }
        if let Some(download) = &self.auto_download {
            control = control.child(caption(
                match download.phase {
                    ModelDownloadPhase::Selecting => "Converting on this computer…".to_string(),
                    ModelDownloadPhase::Completed => "Installed and in use.".to_string(),
                    _ => download_text(download),
                },
                cx,
            ));
        }
        if let Some(error) = &self.auto_error {
            control = control.child(caption(error.clone(), cx));
        }
        setting_row("Auto thinking model", Some(help), control, cx)
    }

    fn install_auto_model(&mut self, cx: &mut Context<Self>) {
        self.auto_error = None;
        let status = match piertanova_api::setup::start_auto_thinking_install() {
            Ok(status) => status,
            Err(error) => {
                self.auto_error = Some(format!("Could not start the download: {error:#}"));
                cx.notify();
                return;
            }
        };
        let id = status.operation_id;
        self.auto_download = Some(status);
        cx.notify();
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            let status =
                runtime::blocking(move || piertanova_api::setup::get_model_download_status(id))
                    .await;
            let done = this
                .update(cx, |view, cx| {
                    let done = match status {
                        Ok(status) => {
                            let done = status.phase == ModelDownloadPhase::Completed
                                || status.phase == ModelDownloadPhase::Canceled
                                || status.phase == ModelDownloadPhase::Failed;
                            view.auto_download = Some(status);
                            if done {
                                view.auto_model = piertanova_api::setup::auto_thinking_status();
                            }
                            done
                        }
                        Err(error) => {
                            view.auto_error =
                                Some(format!("Could not check download progress: {error:#}"));
                            true
                        }
                    };
                    cx.notify();
                    done
                })
                .unwrap_or(true);
            if done {
                break;
            }
        })
        .detach();
    }

    fn thinking_budgets_row(
        &self,
        d: &PiertanovaConfig,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        const STEP: usize = 256;
        let presets = d.thinking_presets();
        let help = if d.thinking_budgets.is_some() {
            format!(
                "Set by hand. The preset for this machine ({} graphics memory) is {}.",
                ThinkingTier::detected().label(),
                ThinkingTier::detected()
                    .budgets()
                    .map(|t| t.to_string())
                    .join(" / ")
            )
        } else {
            format!(
                "The preset for this machine ({} graphics memory). Long context limits may shorten Deep.",
                ThinkingTier::detected().label()
            )
        };
        let mut controls = div().flex().flex_wrap().items_center().gap(SPACE_2);
        for (index, name) in ["Quick", "Balanced", "Deep"].into_iter().enumerate() {
            let dec = cx.entity().downgrade();
            let inc = dec.clone();
            let current = presets[index];
            let set = move |c: &mut PiertanovaConfig, value: usize| {
                let mut budgets = c.thinking_presets();
                budgets[index] = value;
                c.thinking_budgets = Some(piertanova_core::thinking::clamp_budgets(budgets));
            };
            controls = controls.child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_1)
                    .child(caption(name, cx))
                    .child(stepper(
                        SharedString::from(format!("thinking-budget-{index}")),
                        current.to_string().into(),
                        move |_, cx| {
                            let _ = dec.update(cx, |v, cx| {
                                v.edit(cx, |c| set(c, current.saturating_sub(STEP)))
                            });
                        },
                        move |_, cx| {
                            let _ = inc.update(cx, |v, cx| v.edit(cx, |c| set(c, current + STEP)));
                        },
                        cx,
                    )),
            );
        }
        if d.thinking_budgets.is_some() {
            let reset = cx.entity().downgrade();
            controls = controls.child(
                Button::new("thinking-budgets-auto", "Automatic")
                    .subtle()
                    .small()
                    .on_click(move |_, _, cx| {
                        let _ = reset.update(cx, |v, cx| v.edit(cx, |c| c.thinking_budgets = None));
                    }),
            );
        }
        setting_row("Thinking tokens per level", Some(help.into()), controls, cx)
    }

    #[allow(clippy::too_many_arguments)]
    fn choice_row<T: Clone + PartialEq + 'static>(
        &self,
        id: &'static str,
        label: &str,
        help: Option<&str>,
        options: Vec<(T, &str)>,
        selected: T,
        set: impl Fn(&mut PiertanovaConfig, T) + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let set = std::rc::Rc::new(set);
        div()
            .flex()
            .flex_col()
            .gap(SPACE_2)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(div().text_size(TEXT_BODY).child(label.to_string()))
                    .when_some(help, |el, help| el.child(caption(help.to_string(), cx))),
            )
            .child(segmented(
                id,
                options
                    .into_iter()
                    .map(|(v, l)| (v, SharedString::from(l.to_string())))
                    .collect(),
                &selected,
                move |value, _, cx| {
                    let set = set.clone();
                    let _ = this.update(cx, |view, cx| view.edit(cx, |c| set(c, value)));
                },
                cx,
            ))
    }

    fn error_text(&self, text: impl Into<SharedString>, cx: &Context<Self>) -> impl IntoElement {
        div()
            .text_size(TEXT_CAPTION)
            .text_color(cx.theme().critical)
            .child(text.into())
    }

    // -- sections -----------------------------------------------------------

    fn general(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let d = self.draft.clone();
        let mut out = vec![any(self.heading(
            "General",
            "How Piertanova starts, appears and thinks.",
            cx,
        ))];
        if self.external_change {
            out.push(any(callout(Tone::Caution, cx).child(body_muted(
                "Settings changed elsewhere. Your edits are kept and untouched values were refreshed from the latest saved configuration.",
                cx,
            ))));
        }
        let autostart_help = format!(
            "Saved: {}. Registered with the system: {}.",
            if self.saved.start_with_windows {
                "on"
            } else {
                "off"
            },
            match self.autostart_registered {
                Some(true) => "on",
                Some(false) => "off",
                None => "unknown",
            }
        );
        out.push(any(card(cx)
            .child(self.switch_row(
                "start-login",
                "Start at sign-in",
                &autostart_help,
                d.start_with_windows,
                |c, v| c.start_with_windows = v,
                cx,
            ))
            .child(divider(cx))
            .child(self.switch_row(
                "start-min",
                "Start hidden in the tray",
                "When started at sign-in, stay in the tray until summoned.",
                d.start_minimized,
                |c, v| c.start_minimized = v,
                cx,
            ))
            .child(divider(cx))
            .child(self.choice_row(
                "latch",
                "Answer tray position",
                Some("Where the tray opens when you send from the summon bar."),
                vec![
                    ("right".to_string(), "Right edge"),
                    ("left".to_string(), "Left edge"),
                    ("never".to_string(), "Centered"),
                ],
                d.latch_position.clone(),
                |c, v| c.latch_position = v,
                cx,
            ))));
        let mut thinking_modes = vec![(ThinkingMode::On, "On"), (ThinkingMode::Off, "Off")];
        if d.auto_thinking_available {
            thinking_modes.push((ThinkingMode::Auto, "Auto"));
        }
        let level_labels: Vec<String> = ["Quick", "Balanced", "Deep"]
            .iter()
            .zip(d.thinking_presets())
            .map(|(name, tokens)| format!("{name} · {}", crate::views::bar::short_tokens(tokens)))
            .collect();
        out.push(any(card(cx)
            .child(self.choice_row(
                "thinking-mode",
                "Thinking",
                Some("On reasons before every answer. Auto lets a small local model decide per message. You can inspect the reasoning."),
                thinking_modes,
                d.thinking_mode(),
                |c, v| c.set_thinking_mode(v),
                cx,
            ))
            .child(divider(cx))
            .child(self.switch_row(
                "auto-thinking",
                "Offer Auto thinking",
                "Off removes Auto entirely; a saved Auto choice then thinks on every answer.",
                d.auto_thinking_available,
                |c, v| c.auto_thinking_available = v,
                cx,
            ))
            .when(d.auto_thinking_available, |el| {
                el.child(divider(cx)).child(self.auto_model_row(cx))
            })
            .child(divider(cx))
            .child(self.choice_row(
                "depth",
                "Thinking level",
                None,
                level_labels.iter().zip(1u8..).map(|(label, level)| (level, label.as_str())).collect(),
                d.thinking_level.clamp(1, 3),
                |c, v| c.thinking_level = v,
                cx,
            ))
            .child(divider(cx))
            .child(self.thinking_budgets_row(&d, cx))
            .child(divider(cx))
            .child(self.switch_row(
                "internet",
                "Web search and online tools",
                "Off keeps everything local and also blocks online skills and network MCP servers.",
                d.internet_enabled,
                |c, v| c.internet_enabled = v,
                cx,
            ))
            .child(divider(cx))
            .child(self.switch_row(
                "page-reading",
                "Read the top pages after a web search",
                "Adds the passages that match your question from the first two pages (three for deep searches). Pages are read on this computer.",
                d.search_page_reading,
                |c, v| c.search_page_reading = v,
                cx,
            ))
            .child(divider(cx))
            .child(self.switch_row(
                "usage-journal",
                "Keep a usage journal",
                "Records which tools and harness rules each request used, errors by type and timings, on this computer only. Never what you or the model said.",
                d.usage_journal_enabled,
                |c, v| c.usage_journal_enabled = v,
                cx,
            ))
            .child(divider(cx))
            .child(setting_row(
                "Approval for changes",
                Some("File changes, commands and other actions that change state always wait for your approval.".into()),
                badge(Tone::Success, "Always on", cx),
                cx,
            ))));
        out.push(any(self.runtime_card(cx)));
        out
    }

    fn runtime_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(status) = self.runtime_status.clone() else {
            return card(cx).child(caption("Runtime status is loading.", cx));
        };
        let dirty =
            serde_json::to_value(&self.draft).ok() != serde_json::to_value(&self.saved).ok();
        let restart = status.active_data_dir != status.saved_data_dir;
        let pending = status.active_revision != status.saved_revision;
        let summary = if dirty {
            "Unsaved changes. The status below describes saved values."
        } else if restart {
            "Restart to use the saved data location."
        } else if pending {
            "Saved settings take effect when current work finishes."
        } else {
            "Saved settings are active."
        };
        let on = |b: bool| if b { "on" } else { "off" };
        let rows = vec![
            (
                "Data location",
                status.active_data_dir.clone(),
                status.saved_data_dir.clone(),
            ),
            (
                "Embedding model",
                status.active_embedding_model_file.clone(),
                status.saved_embedding_model_file.clone(),
            ),
            (
                "Knowledge chunking",
                format!(
                    "{}/{}",
                    status.active_chunk_size_chars, status.active_chunk_overlap_chars
                ),
                format!(
                    "{}/{}",
                    status.saved_chunk_size_chars, status.saved_chunk_overlap_chars
                ),
            ),
            (
                "Online tools",
                on(status.active_internet_enabled).into(),
                on(status.saved_internet_enabled).into(),
            ),
            (
                "Trust weighting",
                format!("{:.2}", status.active_trust_weight),
                format!("{:.2}", status.saved_trust_weight),
            ),
            (
                "Revision",
                status.active_revision.to_string(),
                status.saved_revision.to_string(),
            ),
        ];
        let theme = *cx.theme();
        card(cx)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(strong("Runtime status"))
                    .child(div().flex_1())
                    .child(
                        Button::icon("runtime-refresh", Icon::Refresh)
                            .subtle()
                            .small()
                            .on_click(cx.listener(|v, _, _, cx| v.refresh_runtime(cx))),
                    ),
            )
            .child(body_muted(summary, cx))
            .children(rows.into_iter().map(move |(label, active, saved)| {
                let differs = active != saved;
                div()
                    .flex()
                    .gap(SPACE_2)
                    .text_size(TEXT_CAPTION)
                    .child(div().w(px(140.)).text_color(theme.ink_muted).child(label))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(FONT_MONO)
                            .child(if differs {
                                format!("{active} → {saved}")
                            } else {
                                active
                            }),
                    )
            }))
    }

    fn model(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let d = self.draft.clone();
        let hardware = self.app.read(cx).hardware.clone();
        let theme = *cx.theme();
        let mut out = vec![any(self.heading(
            "Model and engine",
            "What runs your conversations and how much it remembers.",
            cx,
        ))];
        if let Some(hw) = &hardware {
            out.push(any(div()
                .flex()
                .gap(SPACE_2)
                .child(badge(Tone::Accent, format!("GPU: {}", hw.gpu_name), cx))
                .when(!hw.telemetry_available, |el| {
                    el.child(badge(Tone::Caution, "GPU telemetry unavailable", cx))
                })));
        }
        out.push(any(self.engine.clone()));

        // Model file inside the configured folder (llama.cpp).
        let this = cx.entity().downgrade();
        let mut models = card(cx)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(strong("Model file"))
                    .child(div().flex_1())
                    .child(
                        Button::icon("rescan", Icon::Refresh)
                            .subtle()
                            .small()
                            .on_click(cx.listener(|v, _, _, cx| v.scan_models(cx))),
                    )
                    .child(
                        Button::new("open-models", "Open folder")
                            .with_icon(Icon::Folder)
                            .small()
                            .on_click(
                                cx.listener(|v, _, _, cx| v.open_folder(AppFolder::Models, cx)),
                            ),
                    ),
            )
            .child(caption(
                format!(
                    "Selected: {}. A new model loads after you save.",
                    d.model_file
                ),
                cx,
            ));
        if self.models.is_empty() {
            models = models.child(body_muted("No .gguf files in the models folder.", cx));
        }
        for name in self.models.clone() {
            let selected = name == d.model_file;
            let this = this.clone();
            let value = name.clone();
            models = models.child(
                div()
                    .id(SharedString::from(format!("model-{name}")))
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .px(SPACE_2)
                    .py(px(6.))
                    .rounded(RADIUS_SM)
                    .cursor_pointer()
                    .when(selected, |el| el.bg(theme.accent_soft))
                    .when(!selected, |el| el.hover(move |s| s.bg(theme.surface_hover)))
                    .on_click(move |_, _, cx| {
                        let value = value.clone();
                        let _ = this.update(cx, |v, cx| v.edit(cx, |c| c.model_file = value));
                    })
                    .child(icon(
                        if selected { Icon::Check } else { Icon::Book },
                        if selected {
                            theme.accent
                        } else {
                            theme.ink_muted
                        },
                        px(14.),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .font_family(FONT_MONO)
                            .text_size(px(13.))
                            .child(name),
                    ),
            );
        }
        if let Some(error) = self.model_error.clone() {
            models = models.child(self.error_text(error, cx));
        }
        models = models.child(caption("Put .gguf models in the models folder. Vision projectors (mmproj) can go there or in a mmproj subfolder.", cx));
        out.push(any(models));

        // Context and sampling.
        let mut tuning = card(cx);
        match &hardware {
            Some(hw) => {
                let choices = desktop::context_choices(hw, d.allow_experimental_override);
                if choices.is_empty() {
                    tuning = tuning.child(div().text_size(TEXT_CAPTION).text_color(theme.caution).child(
                        "Context limits are unavailable until GPU and model telemetry are detected.",
                    ));
                } else {
                    let label = |n: usize| format!("{}K", n / 1024);
                    let estimate = desktop::estimated_vram_mb(&d, d.context_length)
                        .map(|mb| {
                            let pool = if hw.unified_memory {
                                "shared memory the graphics chip can use"
                            } else {
                                "graphics memory"
                            };
                            format!("About {mb} MB of {} MB {pool}.", hw.vram_total_mb)
                        })
                        .unwrap_or_else(|| {
                            "Memory use for this model could not be estimated.".into()
                        });
                    let options: Vec<(usize, String)> = choices
                        .iter()
                        .map(|n| {
                            (
                                *n,
                                if *n == hw.safe_limit {
                                    format!("{} (safe max)", label(*n))
                                } else {
                                    label(*n)
                                },
                            )
                        })
                        .collect();
                    let this = this.clone();
                    tuning = tuning
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .child(div().text_size(TEXT_BODY).child("Context length"))
                                .child(caption(estimate, cx)),
                        )
                        .child(segmented(
                            "context",
                            options
                                .into_iter()
                                .map(|(v, l)| (v, SharedString::from(l)))
                                .collect(),
                            &d.context_length,
                            move |value, _, cx| {
                                let _ = this
                                    .update(cx, |v, cx| v.edit(cx, |c| c.context_length = value));
                            },
                            cx,
                        ));
                    if d.context_length > hw.safe_limit {
                        tuning = tuning.child(
                            callout(Tone::Caution, cx).child(body_muted(
                                "This context length is above the safe limit for this GPU and can hang the driver or run out of memory.",
                                cx,
                            )),
                        );
                    }
                }
            }
            None => tuning = tuning.child(caption("Hardware profile is loading.", cx)),
        }
        if d.engine.kind == piertanova_core::engines::EngineKind::LlamaCpp {
            if let Some(hw) = &hardware {
                tuning = tuning.child(divider(cx)).child(self.budget_row(hw, &d, cx));
            }
            let kv_this = this.clone();
            tuning = tuning.child(divider(cx)).child(setting_row(
                "Conversation memory",
                Some(d.engine.kv_cache.explanation().into()),
                segmented(
                    "kv-cache",
                    desktop::KvCacheType::ALL
                        .into_iter()
                        .map(|kind| (kind, SharedString::from(kv_short_label(kind))))
                        .collect(),
                    &d.engine.kv_cache,
                    move |value, _, cx| {
                        let _ =
                            kv_this.update(cx, |v, cx| v.edit(cx, |c| c.engine.kv_cache = value));
                    },
                    cx,
                ),
                cx,
            ));
            tuning = tuning.child(self.switch_row(
                "speculative",
                "Prediction head (experimental)",
                "When an mtp-*.gguf file sits beside the model, use it to guess several words at once. Needs a recent llama.cpp; turn off if the model stops loading.",
                d.engine.speculative,
                |c, v| c.engine.speculative = v,
                cx,
            ));
        }
        out.push(any(tuning));
        out
    }

    fn resources(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let d = self.draft.clone();
        let theme = *cx.theme();
        let status = self.app.read(cx).status.clone();
        let mut out = vec![any(self.heading(
            "Resources and sleep",
            "Free GPU memory when you are not using Piertanova.",
            cx,
        ))];
        let metric = |label: &str, value: String| {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .p(SPACE_3)
                .rounded(RADIUS_MD)
                .bg(theme.surface_sunken)
                .child(
                    div()
                        .text_size(TEXT_CAPTION)
                        .text_color(theme.ink_muted)
                        .child(label.to_string()),
                )
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(TEXT_BODY)
                        .child(value),
                )
        };
        let unavailable = || "Unavailable".to_string();
        let snapshot = self.vram.clone();
        let mut gpu = card(cx)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(strong("GPU memory"))
                    .child(div().flex_1())
                    .child(
                        Button::icon("vram-refresh", Icon::Refresh)
                            .subtle()
                            .small()
                            .on_click(cx.listener(|v, _, _, cx| v.refresh_vram(cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(SPACE_2)
                    .child(metric(
                        "Model",
                        snapshot
                            .as_ref()
                            .and_then(|s| s.llama_server_used_mb)
                            .map(|m| format!("{m} MB"))
                            .unwrap_or_else(unavailable),
                    ))
                    .child(metric(
                        "Other apps",
                        snapshot
                            .as_ref()
                            .and_then(|s| s.external_used_mb)
                            .map(|m| format!("{m} MB"))
                            .unwrap_or_else(unavailable),
                    ))
                    .child(metric(
                        "Free",
                        snapshot
                            .as_ref()
                            .filter(|s| s.total_mb > 0)
                            .map(|s| format!("{} MB", s.free_mb))
                            .unwrap_or_else(unavailable),
                    ))
                    .child(metric(
                        "GPU load",
                        snapshot
                            .as_ref()
                            .and_then(|s| s.gpu_utilization_pct)
                            .map(|p| format!("{p}%"))
                            .unwrap_or_else(unavailable),
                    )),
            );
        if let Some(error) = self.vram_error.clone() {
            gpu = gpu.child(self.error_text(format!("GPU telemetry unavailable: {error}"), cx));
        }
        let lifecycle = if status.is_sleeping {
            "The model is unloaded. It loads again on your next message."
        } else if status.is_model_loaded {
            "The model is loaded and ready."
        } else {
            "The model is stopped. It loads on your next message or when you load it here."
        };
        gpu = gpu
            .child(caption(
                format!("Lifecycle: {}", status.lifecycle_state),
                cx,
            ))
            .child(body_muted(lifecycle, cx))
            .when_some(status.storage_error.clone(), |el, e| {
                el.child(self.error_text(
                    format!("Storage unavailable. Correct the data location and retry: {e}"),
                    cx,
                ))
            })
            .child(
                div()
                    .flex()
                    .gap(SPACE_2)
                    .child(
                        Button::new(
                            "load-model",
                            if self.transition_busy {
                                "Working…"
                            } else {
                                "Load model"
                            },
                        )
                        .disabled(self.transition_busy || status.is_model_loaded)
                        .on_click(cx.listener(|v, _, _, cx| v.transition(true, cx))),
                    )
                    .child(
                        Button::new("unload-model", "Unload model")
                            .disabled(self.transition_busy || !status.is_model_loaded)
                            .on_click(cx.listener(|v, _, _, cx| v.transition(false, cx))),
                    ),
            )
            .when_some(self.transition_message.clone(), |el, (ok, m)| {
                el.child(
                    div()
                        .text_size(TEXT_CAPTION)
                        .text_color(if ok { theme.success } else { theme.critical })
                        .child(m),
                )
            });
        out.push(any(gpu));
        out.push(any(card(cx)
            .child(self.switch_row(
                "auto-sleep",
                "Sleep when idle",
                &format!(
                    "Unload the model after {} minutes without activity.",
                    d.sleep_inactivity_minutes
                ),
                d.auto_sleep_enabled,
                |c, v| c.auto_sleep_enabled = v,
                cx,
            ))
            .child(self.choice_row(
                "idle",
                "Idle time",
                None,
                vec![
                    (1u64, "1 min"),
                    (3, "3 min"),
                    (5, "5 min"),
                    (10, "10 min"),
                    (30, "30 min"),
                ],
                d.sleep_inactivity_minutes,
                |c, v| c.sleep_inactivity_minutes = v,
                cx,
            ))
            .child(divider(cx))
            .child(self.switch_row(
                "heavy-load",
                "Sleep during games and heavy GPU use",
                "Unload the model while other apps use more than half of the graphics card's memory.",
                d.heavy_load_sleep_enabled,
                |c, v| c.heavy_load_sleep_enabled = v,
                cx,
            ))
            .child(divider(cx))
            .child(self.choice_row(
                "task-delay",
                "Delay scheduled tasks when the GPU is busy",
                Some("How long an agent task waits before retrying."),
                vec![
                    (5u64, "5 min"),
                    (10, "10 min"),
                    (15, "15 min"),
                    (30, "30 min"),
                    (60, "60 min"),
                ],
                d.scheduled_task_vram_retry_minutes,
                |c, v| c.scheduled_task_vram_retry_minutes = v,
                cx,
            ))));
        out
    }

    fn search(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let d = self.draft.clone();
        let theme = *cx.theme();
        let this = cx.entity().downgrade();
        let mut out = vec![any(self.heading(
            "Search and sources",
            "How web results are ranked. Scores rank results; they do not verify citations.",
            cx,
        ))];
        let dec = this.clone();
        let inc = this.clone();
        let weight = (d.trust_weight * 100.0).round() as i64;
        out.push(any(card(cx).child(setting_row(
            "Trust weighting",
            Some(format!("{weight}% source trust, {}% relevance.", 100 - weight).into()),
            stepper(
                "trust",
                format!("{:.2}", d.trust_weight).into(),
                move |_, cx| {
                    let _ = dec.update(cx, |v, cx| {
                        v.edit(cx, |c| {
                            c.trust_weight =
                                ((c.trust_weight - 0.05).max(0.0) * 100.0).round() / 100.0
                        })
                    });
                },
                move |_, cx| {
                    let _ = inc.update(cx, |v, cx| {
                        v.edit(cx, |c| {
                            c.trust_weight =
                                ((c.trust_weight + 0.05).min(1.0) * 100.0).round() / 100.0
                        })
                    });
                },
                cx,
            ),
            cx,
        ))));

        let mut prefs = card(cx)
            .child(strong("Your domain preferences"))
            .child(caption(
            "Set from the source cards under answers. Clearing one returns the domain to neutral.",
            cx,
        ));
        if self.preferences.is_empty() {
            prefs = prefs.child(body_muted("No domain preferences yet.", cx));
        }
        for pref in self.preferences.clone() {
            let app = self.app.clone();
            let view = this.clone();
            let domain = pref.domain.clone();
            prefs = prefs.child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(
                        div()
                            .flex_1()
                            .font_family(FONT_MONO)
                            .text_size(px(13.))
                            .child(pref.domain.clone()),
                    )
                    .child(badge(
                        if pref.preference > 0 {
                            Tone::Success
                        } else {
                            Tone::Critical
                        },
                        if pref.preference > 0 {
                            "Prefer"
                        } else {
                            "Avoid"
                        },
                        cx,
                    ))
                    .child(
                        Button::new(
                            SharedString::from(format!("clear-pref-{}", pref.domain)),
                            "Clear",
                        )
                        .small()
                        .on_click(move |_, _, cx| {
                            app.update(cx, |s, cx| s.set_domain_pref(domain.clone(), None, cx));
                            let view = view.clone();
                            cx.spawn(async move |cx| {
                                cx.background_executor()
                                    .timer(Duration::from_millis(300))
                                    .await;
                                let _ = view.update(cx, |v, cx| v.load_trust(cx));
                            })
                            .detach();
                        }),
                    ),
            );
        }
        out.push(any(prefs));

        let mut trust = card(cx)
            .child(strong("Ranking scores"))
            .child(caption("Curated priors and older aggregate ratings whose origin may not be recorded. These are not your preferences.", cx))
            .child(self.trust_filter.clone());
        if let Some(error) = self.trust_error.clone() {
            trust = trust.child(self.error_text(error, cx));
        }
        for record in self.trusted.clone() {
            let view = this.clone();
            let domain = record.domain.clone();
            trust = trust.child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(
                        div()
                            .flex_1()
                            .font_family(FONT_MONO)
                            .text_size(px(13.))
                            .child(record.domain.clone()),
                    )
                    .child(
                        div()
                            .text_size(TEXT_CAPTION)
                            .text_color(theme.ink_muted)
                            .child(format!(
                                "{:.2} · {} ratings · {}",
                                record.trust_score, record.total_ratings, record.tier
                            )),
                    )
                    .child(
                        Button::icon(
                            SharedString::from(format!("del-trust-{}", record.domain)),
                            Icon::Trash,
                        )
                        .subtle()
                        .small()
                        .on_click(move |_, _, cx| {
                            let domain = domain.clone();
                            let view = view.clone();
                            state::run_or_toast(
                                cx,
                                "Could not remove the domain",
                                move || piertanova_api::search::delete_trusted_domain(domain),
                                move |_, cx| {
                                    let _ = view.update(cx, |v, cx| v.load_trust(cx));
                                },
                            );
                        }),
                    ),
            );
        }
        out.push(any(trust));
        out
    }

    fn memory(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let d = self.draft.clone();
        let this = cx.entity().downgrade();
        let dec = this.clone();
        let inc = this.clone();
        let app = self.app.clone();
        vec![
            any(self.heading("Memory", "What Piertanova keeps between conversations.", cx)),
            any(card(cx)
                .child(self.switch_row(
                    "learning",
                    "Suggest memories from conversations",
                    "After a completed turn, Piertanova may suggest facts to remember. Nothing is saved until you review it.",
                    d.conversation_memory_learning_enabled,
                    |c, v| c.conversation_memory_learning_enabled = v,
                    cx,
                ))
                .child(divider(cx))
                .child(setting_row(
                    "Memory budget",
                    Some("Most tokens of saved memories added to each request. 0 turns memory injection off.".into()),
                    stepper(
                        "memory-cap",
                        d.explicit_memory_token_cap.to_string().into(),
                        move |_, cx| {
                            let _ = dec.update(cx, |v, cx| v.edit(cx, |c| c.explicit_memory_token_cap = c.explicit_memory_token_cap.saturating_sub(128)));
                        },
                        move |_, cx| {
                            let _ = inc.update(cx, |v, cx| {
                                v.edit(cx, |c| c.explicit_memory_token_cap = (c.explicit_memory_token_cap + 128).min(piertanova_core::config::MAX_EXPLICIT_MEMORY_TOKEN_CAP))
                            });
                        },
                        cx,
                    ),
                    cx,
                ))
                .child(divider(cx))
                .child(setting_row(
                    "Saved memories and suggestions",
                    Some("Review, edit or forget what Piertanova remembers.".into()),
                    Button::new("open-memory", "Open memory").on_click(move |_, _, cx| app.update(cx, |s, cx| s.show_section(LibrarySection::Memory, cx))),
                    cx,
                ))),
        ]
    }

    fn data(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = *cx.theme();
        let _ = window;
        let mut out = vec![any(self.heading(
            "Data and backup",
            "Everything is stored on this device.",
            cx,
        ))];
        let mut storage = card(cx).child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(strong("Storage"))
                .child(div().flex_1())
                .child(
                    Button::new("open-data", "Open data folder")
                        .with_icon(Icon::Folder)
                        .small()
                        .on_click(cx.listener(|v, _, _, cx| v.open_folder(AppFolder::Data, cx))),
                ),
        );
        match (&self.storage, &self.storage_error) {
            (Some(s), _) => {
                let rows = [
                    ("Conversations", s.session_count),
                    ("Messages", s.message_count),
                    ("Summaries", s.summary_count),
                    ("Memories", s.memory_count),
                    ("Knowledge documents", s.document_count),
                    ("Knowledge chunks", s.chunk_count),
                    ("Ranked domains", s.trust_domain_count),
                    ("Scheduled tasks", s.scheduled_task_count),
                ];
                storage =
                    storage
                        .child(div().flex().flex_wrap().gap(SPACE_2).children(
                            rows.into_iter().map(|(l, n)| {
                                div()
                                    .w(px(150.))
                                    .flex()
                                    .flex_col()
                                    .p(SPACE_2)
                                    .rounded(RADIUS_SM)
                                    .bg(theme.surface_sunken)
                                    .child(
                                        div()
                                            .text_size(TEXT_CAPTION)
                                            .text_color(theme.ink_muted)
                                            .child(l),
                                    )
                                    .child(div().font_family(FONT_MONO).child(n.to_string()))
                            }),
                        ))
                        .child(caption(
                            format!(
                                "Database size: {:.1} MB",
                                s.database_size_bytes as f64 / 1_048_576.0
                            ),
                            cx,
                        ));
            }
            (None, Some(e)) => {
                storage = storage.child(self.error_text(e.clone(), cx)).child(
                    Button::new("retry-storage", "Retry")
                        .small()
                        .on_click(cx.listener(|v, _, _, cx| v.load_storage(cx))),
                );
            }
            _ => storage = storage.child(caption("Loading storage counts…", cx)),
        }
        out.push(any(storage));

        let mut backup = card(cx)
            .child(strong("Full backup"))
            .child(body_muted("Exports conversations and branches, summaries, memories, ranking data and scheduled tasks as JSON. Models, vectors and source files are not included.", cx))
            .child(div().flex().gap(SPACE_2)
                .child(Button::new("export-backup", "Export backup").on_click(cx.listener(|v, _, _, cx| v.export_backup(cx))))
                .child(Button::new("choose-backup", if self.backup_path.is_some() { "Choose another file" } else { "Restore from backup…" }).on_click(cx.listener(|v, _, _, cx| v.choose_backup(cx)))));
        if let Some(path) = &self.backup_path {
            backup = backup.child(caption(format!("Selected: {}", path.display()), cx));
        }
        if let Some(status) = self.backup.clone() {
            let (tone, text) = match status.phase {
                BackupOperationPhase::Completed if status.kind == BackupOperationKind::Validate => (Tone::Success, format!("Backup is valid. {}", status.message)),
                BackupOperationPhase::Completed => (Tone::Success, format!("Restore completed. {}", status.message)),
                BackupOperationPhase::Failed => (Tone::Critical, status.error_message.clone().unwrap_or(status.message.clone())),
                BackupOperationPhase::CommittedNeedsRefresh => (
                    Tone::Caution,
                    "The restore was saved, but the app did not finish refreshing. Do not import again; restart Piertanova.".to_string(),
                ),
                _ => (Tone::Neutral, status.message.clone()),
            };
            backup = backup.child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(badge(
                        tone,
                        format!("{:?}", status.phase).replace('_', " "),
                        cx,
                    ))
                    .child(div().flex_1().child(caption(text, cx))),
            );
            if let Some(report) = status
                .result_json
                .as_ref()
                .and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok())
            {
                let counts: Vec<String> = [
                    "session_count",
                    "message_count",
                    "summary_count",
                    "explicit_memory_count",
                    "trust_domain_count",
                    "scheduled_task_count",
                ]
                .iter()
                .filter_map(|k| {
                    report
                        .get(*k)
                        .and_then(|v| v.as_u64())
                        .map(|n| format!("{}: {n}", k.trim_end_matches("_count").replace('_', " ")))
                })
                .collect();
                if !counts.is_empty() {
                    backup = backup.child(caption(counts.join(" · "), cx));
                }
            }
        }
        if let Some(error) = self.backup_error.clone() {
            backup = backup.child(self.error_text(error, cx));
        }
        if self.validated_path.is_some() {
            backup = backup.child(
                callout(Tone::Caution, cx)
                    .child(body_muted("Restoring replaces the conversations, memories, ranking data and tasks stored here with the backup's contents.", cx))
                    .child(div().flex().justify_end().child(Button::new("restore-backup", "Restore backup").critical().on_click(cx.listener(|v, _, w, cx| v.ask(Confirm::RestoreBackup, w, cx))))),
            );
        }
        out.push(any(backup));

        let danger = |id: &'static str, title: &str, help: &str, button: &str| {
            (id, title.to_string(), help.to_string(), button.to_string())
        };
        let rows = [
            danger("wipe-vectors", "Clear the vector cache", "Deletes cached vector index files without touching knowledge documents. Indexes then need a rebuild.", "Clear cache"),
            danger("reset-trust", "Reset ranking scores", "Restores ranking scores to the curated defaults. Your domain preferences stay.", "Reset scores"),
            danger("wipe-chats", "Delete all conversations", "Deletes every conversation, message and summary. Global and project memories stay.", "Delete all"),
        ];
        let mut zone = card(cx).child(strong("Clean up"));
        for (id, title, help, button) in rows {
            zone = zone.child(setting_row(
                title,
                Some(help.into()),
                Button::new(id, button).critical().on_click(cx.listener(
                    move |v, _, w, cx| match id {
                        "wipe-vectors" => state::run_or_toast(
                            cx,
                            "Could not clear the cache",
                            piertanova_api::export::wipe_vector_cache,
                            |n, cx| state::notify(cx, format!("Cleared {n} vector cache file(s).")),
                        ),
                        "reset-trust" => state::run_or_toast(
                            cx,
                            "Could not reset scores",
                            piertanova_api::export::reset_trust_scores,
                            |_, cx| {
                                state::notify(
                                    cx,
                                    "Ranking scores were reset to the curated defaults.",
                                )
                            },
                        ),
                        _ => v.ask(Confirm::WipeConversations, w, cx),
                    },
                )),
                cx,
            ));
        }
        out.push(any(zone));
        out
    }

    fn shortcuts(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = *cx.theme();
        let check = self.validate_shortcuts(cx);
        let mut out = vec![any(self.heading(
            "Shortcuts",
            "Use Ctrl, Alt or Shift with one letter, digit, Space or F1 to F11.",
            cx,
        ))];
        out.push(any(card(cx)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(SPACE_1)
                    .child(div().text_size(TEXT_BODY).child("Show or hide Piertanova"))
                    .child(caption("Works from any app.", cx))
                    .child(self.summon.clone()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(caption(format!("Saved: {}", self.saved.hotkey_summon), cx))
                    .child(div().flex_1())
                    .child(
                        Button::new("retry-summon", "Register again")
                            .small()
                            .on_click(cx.listener(|v, _, _, cx| v.retry_summon(cx))),
                    ),
            )
            .child(divider(cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(SPACE_1)
                    .child(
                        div()
                            .text_size(TEXT_BODY)
                            .child("Switch between bar and docked window"),
                    )
                    .child(caption("Works while Piertanova is focused.", cx))
                    .child(self.dock.clone()),
            )
            .when_some(check.err(), |el, e| {
                el.child(
                    div()
                        .text_size(TEXT_CAPTION)
                        .text_color(theme.critical)
                        .child(e),
                )
            })));
        out.push(any(card(cx).child(strong("Built in")).children(
            [
                ("Escape", "Close settings or return to the bar"),
                ("Enter", "Send"),
                ("Shift + Enter", "New line"),
                (
                    if cfg!(target_os = "macos") {
                        "Cmd + N"
                    } else {
                        "Ctrl + N"
                    },
                    "New conversation",
                ),
            ]
            .into_iter()
            .map(|(k, d)| {
                div()
                    .flex()
                    .text_size(TEXT_CAPTION)
                    .child(div().w(px(140.)).font_family(FONT_MONO).child(k))
                    .child(div().text_color(theme.ink_muted).child(d))
            }),
        )));
        out
    }

    /// Per-model sampling overrides. Each field reads "Model default" until
    /// changed, showing the value the model's maker ships with the weights.
    fn sampling_card(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let model = self.draft.model_file.clone();
        let current = self.draft.sampling_overrides();
        let key = self.draft.model_path.join(&model);
        let recommended = self
            .recommended_sampling
            .as_ref()
            .filter(|(path, _)| *path == key)
            .map(|(_, sampling)| *sampling)
            .unwrap_or_default();
        let mut card = card(cx).child(strong("Sampling")).child(caption(
            format!(
                "For {model}. Leave these on Model default unless the model card says otherwise; the default is what the model's maker ships with it."
            ),
            cx,
        ));
        type Get = fn(&SamplingSettings) -> Option<f32>;
        type Set = fn(&mut SamplingSettings, Option<f32>);
        // id, label, help, read, write, step, min, max, first value.
        type Row = (
            &'static str,
            &'static str,
            &'static str,
            Get,
            Set,
            f32,
            f32,
            f32,
            f32,
        );
        let rows: [Row; 6] = [
            (
                "temperature",
                "Temperature",
                "Lower is more focused, higher is more varied.",
                |s| s.temperature,
                |s, v| s.temperature = v,
                0.05,
                0.0,
                2.0,
                0.7,
            ),
            (
                "top-p",
                "Top P",
                "Only consider the most likely words that together reach this probability.",
                |s| s.top_p,
                |s, v| s.top_p = v,
                0.05,
                0.05,
                1.0,
                0.95,
            ),
            (
                "top-k",
                "Top K",
                "Only consider this many of the most likely words. 0 turns it off.",
                |s| s.top_k.map(|k| k as f32),
                |s, v| s.top_k = v.map(|k| k.round() as u32),
                5.0,
                0.0,
                200.0,
                40.0,
            ),
            (
                "min-p",
                "Min P",
                "Drop words far less likely than the best one.",
                |s| s.min_p,
                |s, v| s.min_p = v,
                0.01,
                0.0,
                1.0,
                0.05,
            ),
            (
                "presence",
                "Presence penalty",
                "Discourages repeating topics. Some models need it to avoid loops.",
                |s| s.presence_penalty,
                |s, v| s.presence_penalty = v,
                0.1,
                0.0,
                2.0,
                0.0,
            ),
            (
                "repeat",
                "Repeat penalty",
                "Discourages repeating recent words. 1.0 turns it off.",
                |s| s.repeat_penalty,
                |s, v| s.repeat_penalty = v,
                0.05,
                1.0,
                2.0,
                1.0,
            ),
        ];
        for (id, label, help, get, set, step, min, max, fallback) in rows {
            let value = get(&current);
            let base = value.or(get(&recommended)).unwrap_or(fallback);
            let decimals = if step >= 1.0 { 0 } else { 2 };
            let shown: SharedString = match (value, get(&recommended)) {
                (Some(v), _) => format!("{v:.decimals$}").into(),
                (None, Some(r)) => format!("Model default ({r:.decimals$})").into(),
                (None, None) => "Model default".into(),
            };
            let change = move |view: &mut Self, cx: &mut Context<Self>, next: Option<f32>| {
                let model = view.draft.model_file.clone();
                view.edit(cx, |c| {
                    let entry = c.sampling.entry(model.clone()).or_default();
                    set(entry, next);
                    if entry.is_empty() {
                        c.sampling.remove(&model);
                    }
                });
            };
            let (dec, inc, reset) = (cx.entity(), cx.entity(), cx.entity());
            let step_to = move |delta: f32| {
                let next = ((base + delta).clamp(min, max) * 100.0).round() / 100.0;
                Some(next)
            };
            let controls = div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(stepper(
                    format!("sampling-{id}"),
                    shown,
                    move |_, cx| {
                        let next = step_to(-step);
                        dec.update(cx, |v, cx| change(v, cx, next));
                    },
                    move |_, cx| {
                        let next = step_to(step);
                        inc.update(cx, |v, cx| change(v, cx, next));
                    },
                    cx,
                ))
                .when(value.is_some(), |row| {
                    row.child(
                        Button::new(SharedString::from(format!("sampling-{id}-reset")), "Reset")
                            .on_click(move |_, _, cx| {
                                reset.update(cx, |v, cx| change(v, cx, None));
                            }),
                    )
                });
            card =
                card.child(divider(cx))
                    .child(setting_row(label, Some(help.into()), controls, cx));
        }
        card
    }

    fn advanced(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let d = self.draft.clone();
        let app = self.app.clone();
        vec![
            any(self.heading("Advanced", "Expert options. Defaults suit most setups.", cx)),
            any(card(cx)
                .child(self.switch_row(
                    "routing",
                    "Offer only relevant tools",
                    "Each request gets the tool schemas its message points at. Small talk gets none. This is not a permission boundary.",
                    d.tool_routing,
                    |c, v| c.tool_routing = v,
                    cx,
                ))
                .child(divider(cx))
                .child(self.switch_row("safe-mode", "Safe mode", "Block every tool that would change files, settings or other state.", d.safe_mode, |c, v| c.safe_mode = v, cx))
                .child(divider(cx))
                .child(self.switch_row(
                    "experimental-context",
                    "Unlock context sizes above the safe limit",
                    "Allows 64K and 128K. These can run out of memory and slow down or freeze other apps.",
                    d.allow_experimental_override,
                    |c, v| c.allow_experimental_override = v,
                    cx,
                ))),
            any(self.sampling_card(cx)),
            any(card(cx)
                .child(strong("System prompt"))
                .child(caption("Replaces the default instructions. A poor prompt can break tool use and grounding.", cx))
                .child(self.system_prompt.clone())),
            any(card(cx)
                .child(self.switch_row("debug", "Diagnostic capture", "Record bounded, per-request diagnostics for the current conversation.", d.debug_mode, |c, v| c.debug_mode = v, cx))
                .child(divider(cx))
                .child(setting_row(
                    "Export diagnostic log",
                    Some("Saves the current conversation's diagnostics to your desktop.".into()),
                    Button::new("export-debug", "Export").on_click(move |_, _, cx| app.update(cx, |s, cx| s.export_debug_log(cx))),
                    cx,
                ))),
        ]
    }

    fn confirm_panel(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let confirm = self.confirm?;
        let typed = self.confirm_input.read(cx).text().trim() == "DELETE";
        let (title, body, button) = match confirm {
            Confirm::WipeConversations => (
                "Delete all conversations?",
                "Every conversation, message and summary is removed for good. Global and project memories stay.",
                "Delete all",
            ),
            Confirm::RestoreBackup => (
                "Restore this backup?",
                "The stored conversations, memories, ranking data and tasks are replaced by the backup's contents.",
                "Restore",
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
            Section::Model => self.model(cx),
            Section::Resources => self.resources(cx),
            Section::Search => self.search(cx),
            Section::Memory => self.memory(cx),
            Section::Data => self.data(window, cx),
            Section::Shortcuts => self.shortcuts(cx),
            Section::Advanced => self.advanced(cx),
            Section::Setup => {
                let setup = self.app.read(cx).setup_status.clone();
                vec![
                    any(self.heading(
                        "Setup and dependencies",
                        "What Piertanova needs and whether it is ready.",
                        cx,
                    )),
                    any(super::setup::dependency_list(setup.as_ref(), cx)),
                ]
            }
        };
        let confirm = self.confirm_panel(cx);
        let current = self.section;
        let dirty = serde_json::to_value(&self.draft).ok()
            != serde_json::to_value(&self.saved).ok()
            || self.summon.read(cx).text() != self.saved.hotkey_summon
            || self.dock.read(cx).text() != self.saved.hotkey_dock
            || self.system_prompt.read(cx).text() != self.saved.system_prompt;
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
                        window.start_window_move()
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
                        scroll_column("settings-content")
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
                        .disabled(self.saving)
                        .on_click(cx.listener(|v, _, _, cx| v.save(cx))),
                    ),
            )
    }
}

/// Short labels for the conversation-memory choice.
fn kv_short_label(kind: desktop::KvCacheType) -> &'static str {
    match kind {
        desktop::KvCacheType::F16 => "Full",
        desktop::KvCacheType::Q8_0 => "8-bit",
        desktop::KvCacheType::Q8Q4 => "8/4-bit",
    }
}
