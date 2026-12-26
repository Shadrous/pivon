//! Settings setup as guided steps (engine, model, how it will run, check,
//! basics) with plain explanations for newcomers. Readiness, the model catalog and downloads are
//! decided by `api::setup`; this view shows them and forwards choices.

use super::engine::{EngineCard, EngineCardEvent};
use crate::assets::Icon;
use crate::components::input::TextInput;
use crate::components::*;
use crate::runtime;
use crate::state::{self, AppState};
use crate::theme::*;
use gpui::{
    div, prelude::*, px, App, Context, Div, Entity, PathPromptOptions, SharedString, Subscription,
    Window,
};
use pivon_api::desktop::{self, FitClass, KvCacheType, TuningOverview};
use pivon_api::setup::{
    self as setup_api, DependencyState, DependencyStatusDto, ModelDownloadPhase,
    ModelDownloadStatusDto, ModelPresetDto, ModelPurpose, ModelTier, SetupApplyOptions,
    SetupStatusDto,
};
use pivon_core::engines::EngineKind;
use std::time::Duration;

/// Download sizes in decimal units, as Hugging Face and browsers show them.
pub(crate) fn format_bytes(bytes: u64) -> String {
    const GB: f64 = 1_000_000_000.0;
    const MB: f64 = 1_000_000.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else {
        format!("{:.0} MB", b / MB)
    }
}

fn state_badge(state: DependencyState, cx: &App) -> Div {
    let (tone, label) = match state {
        DependencyState::Ready | DependencyState::Running => (Tone::Success, "Ready"),
        DependencyState::Installed => (Tone::Success, "Installed"),
        DependencyState::Stopped => (Tone::Neutral, "Stopped"),
        DependencyState::Starting => (Tone::Accent, "Starting"),
        DependencyState::NotConfigured => (Tone::Neutral, "Not set up"),
        DependencyState::Missing => (Tone::Caution, "Missing"),
        DependencyState::Failed => (Tone::Critical, "Failed"),
        DependencyState::BlockedOffline => (Tone::Neutral, "Offline"),
        DependencyState::Unknown => (Tone::Neutral, "Unknown"),
    };
    badge(tone, label, cx)
}

fn dependency_row(dep: &DependencyStatusDto, cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .flex()
        .flex_col()
        .gap(SPACE_1)
        .p(SPACE_3)
        .rounded(RADIUS_MD)
        .bg(theme.surface_sunken)
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(div().flex_1().text_size(TEXT_BODY).child(dep.label.clone()))
                .when(dep.optional, |el| el.child(caption("Optional", cx)))
                .child(state_badge(dep.state, cx)),
        )
        .when_some(dep.configured_path.clone(), |el, p| {
            el.child(
                div()
                    .font_family(FONT_MONO)
                    .text_size(TEXT_CAPTION)
                    .text_color(theme.ink_muted)
                    .child(p),
            )
        })
        .when_some(dep.detail.clone(), |el, d| el.child(caption(d, cx)))
}

/// Read-only dependency summary, also shown in Settings.
pub fn dependency_list(status: Option<&SetupStatusDto>, cx: &App) -> Div {
    let Some(status) = status else {
        return card(cx).child(caption("Setup status is loading.", cx));
    };
    let mut el = card(cx)
        .child(
            div()
                .flex()
                .gap(SPACE_2)
                .child(badge(
                    if status.local_chat_ready {
                        Tone::Success
                    } else {
                        Tone::Caution
                    },
                    if status.local_chat_ready {
                        "Local chat is ready"
                    } else {
                        "Local chat needs setup"
                    },
                    cx,
                ))
                .child(badge(
                    if status.rag_dependencies_ready {
                        Tone::Success
                    } else {
                        Tone::Neutral
                    },
                    if status.rag_dependencies_ready {
                        "Knowledge search ready"
                    } else {
                        "Knowledge search unavailable"
                    },
                    cx,
                )),
        )
        .when(!status.rag_dependencies_ready, |el| {
            el.child(caption(
                "Knowledge search needs the ONNX MiniLM model. Local chat still works.",
                cx,
            ))
        })
        .when(status.offline_mode, |el| {
            el.child(caption(
                "Offline mode is on. Search and network MCP services may be unavailable.",
                cx,
            ))
        })
        .child(strong("Local chat"))
        .child(dependency_row(&status.inference_runtime, cx))
        .child(dependency_row(&status.inference_model, cx))
        .child(strong("Local memory and web search"))
        .child(dependency_row(&status.local_memory_model, cx))
        .child(dependency_row(&status.searxng, cx))
        .child(dependency_row(&status.mcp_config, cx));
    for program in &status.mcp_programs {
        el = el.child(dependency_row(program, cx));
    }
    el
}

/// Plain-language terms a newcomer meets during setup.
const GLOSSARY: &[(&str, &str)] = &[
    ("Model", "The file (or folder) that holds what the AI has learned. Bigger models are smarter but slower and need more memory."),
    ("Engine", "The program that loads a model and generates text. Pivon starts and stops it for you."),
    ("Parameters (2B, 4B…)", "A rough measure of model size: 2B means about two billion learned numbers. More parameters usually means better answers."),
    ("Quantization (Q4, PTQ1_0, 4-bit)", "Compression of those numbers. Q4 or 4-bit keeps nearly all the quality at a quarter of the size; PrismML's PTQ1_0 ternary format packs 27B models into ~6 GB for Bonsai llama.cpp."),
    ("GGUF, MLX and Strata", "Three model formats. GGUF is used by llama.cpp and Bonsai llama.cpp on any computer; MLX folders are for oMLX on Apple Silicon Macs; Strata folders hold Inkling 2 Mini for the Strata engine."),
    ("Graphics memory (VRAM)", "Memory on the graphics card. A model runs fastest when it fits there completely. Macs share one pool of memory between both."),
    ("Context", "How much of the conversation the model can see at once, measured in tokens (roughly three quarters of a word each). Longer context needs more memory."),
    ("Document search model", "A small second model that makes your own files searchable. Optional; chat works without it."),
];

pub struct SetupView {
    app: Entity<AppState>,
    engine: Entity<EngineCard>,
    runtime_path: Entity<TextInput>,
    presets: Vec<ModelPresetDto>,
    preset_fits: std::collections::HashMap<String, pivon_core::model_info::ModelFitSummary>,
    preset_error: Option<String>,
    download: Option<ModelDownloadStatusDto>,
    download_error: Option<String>,
    saving: bool,
    error: Option<String>,
    synced_paths: bool,
    show_glossary: bool,
    tuning: Option<TuningOverview>,
    loop_head_key: Option<(String, String, bool, bool)>,
    loop_head_enabled: Option<bool>,
    loop_head_busy: bool,
    loop_head_error: Option<String>,
    _subs: Vec<Subscription>,
}

fn fit_tone(fit: FitClass) -> Tone {
    match fit {
        FitClass::Fits => Tone::Success,
        FitClass::FitsWithTricks => Tone::Caution,
        FitClass::TooBig => Tone::Critical,
    }
}

/// Only GGUF headers and Strata's pinned sizes tell the fit before a download.
fn has_fit(preset: &ModelPresetDto) -> bool {
    preset.purpose == ModelPurpose::Inference
        && (!preset.is_folder || preset.engine == EngineKind::Strata)
}

fn fit_label(fit: FitClass) -> &'static str {
    match fit {
        FitClass::Fits => "Fits",
        FitClass::FitsWithTricks => "Fits with tricks",
        FitClass::TooBig => "Too big",
    }
}

impl SetupView {
    pub fn new(app: Entity<AppState>, engine: Entity<EngineCard>, cx: &mut Context<Self>) -> Self {
        let runtime_path = cx.new(|cx| TextInput::new(cx, "Full path to llama-server"));
        let subs = vec![
            cx.subscribe(&engine, |view, _, EngineCardEvent::Saved, cx| {
                view.synced_paths = false;
                view.preset_fits.clear();
                view.load_presets(cx);
                view.load_tuning(cx);
            }),
            // The models offered in step 2 follow the engine picked in step 1.
            cx.observe(&engine, |_, _, cx| cx.notify()),
            cx.observe(&app, |view, app, cx| {
                if let Some(status) = app.read(cx).setup_status.clone() {
                    if !view.synced_paths {
                        view.sync_paths(&status, cx);
                    }
                    view.sync_loop_head(&status);
                }
                cx.notify();
            }),
        ];
        let mut view = Self {
            app,
            engine,
            runtime_path,
            presets: Vec::new(),
            preset_fits: std::collections::HashMap::new(),
            preset_error: None,
            download: None,
            download_error: None,
            saving: false,
            error: None,
            synced_paths: false,
            show_glossary: true,
            tuning: None,
            loop_head_key: None,
            loop_head_enabled: None,
            loop_head_busy: false,
            loop_head_error: None,
            _subs: subs,
        };
        if let Some(status) = view.app.read(cx).setup_status.clone() {
            view.sync_paths(&status, cx);
            view.sync_loop_head(&status);
        }
        view.load_presets(cx);
        view.load_tuning(cx);
        view
    }

    fn load_tuning(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let overview = runtime::blocking(desktop::tuning_overview).await;
            let _ = this.update(cx, |view, cx| {
                view.tuning = Some(overview);
                cx.notify();
            });
        })
        .detach();
    }

    fn set_kv_cache(&mut self, kind: KvCacheType, cx: &mut Context<Self>) {
        if let Some(tuning) = &mut self.tuning {
            tuning.kv_cache = kind;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking(move || desktop::save_kv_cache(kind)).await;
            let _ = this.update(cx, |view, cx| {
                if let Err(error) = result {
                    view.error = Some(format!("Could not save the memory setting: {error:#}"));
                }
                view.load_tuning(cx);
                view.preset_fits.clear();
                let to_probe: Vec<String> = view
                    .presets
                    .iter()
                    .filter(|p| has_fit(p))
                    .map(|p| p.id.clone())
                    .collect();
                view.probe_preset_fits(to_probe, cx);
            });
        })
        .detach();
    }

    /// "Your computer" and how the chosen model will run on it.
    fn tuning_card(&self, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let Some(tuning) = &self.tuning else {
            return card(cx).child(caption("Looking at your computer…", cx));
        };
        let machine = &tuning.machine;
        let gb = |mb: u64| format!("{:.1} GB", mb as f64 / 1024.0);
        let mut facts = Vec::new();
        match (&machine.gpu, machine.unified_memory) {
            (Some(gpu), true) => facts.push(format!(
                "Apple Silicon: the graphics chip can use up to {} of the shared memory",
                gb(gpu.total_mb)
            )),
            (Some(gpu), false) => facts.push(format!(
                "{}: {} graphics memory, {} free",
                gpu.name.clone().unwrap_or_else(|| "Graphics card".into()),
                gb(gpu.total_mb),
                gb(gpu.free_mb)
            )),
            (None, _) => facts.push("No supported graphics hardware found".into()),
        }
        if let Some(total) = machine.ram_total_mb {
            facts.push(match machine.ram_available_mb {
                Some(free) => format!("{} system memory, {} free", gb(total), gb(free)),
                None => format!("{} system memory", gb(total)),
            });
        }
        if let Some(cores) = machine.physical_cores {
            facts.push(format!("{cores} processor cores"));
        }
        let mut el = card(cx)
            .child(strong("Your computer"))
            .child(body_muted(facts.join(" · "), cx));

        if tuning.engine == EngineKind::Strata {
            let Some(fit) = tuning.strata else {
                return el.child(caption(
                    "Choose a Strata model in step 2 to see how it will run.",
                    cx,
                ));
            };
            let verdict = match fit.fit {
                FitClass::Fits => format!(
                    "Runs fully in fast memory with up to {} tokens of context.",
                    fit.recommended_context
                ),
                FitClass::FitsWithTricks => {
                    "Part of the model stays in slower memory, so answers take longer.".to_string()
                }
                FitClass::TooBig => {
                    "This model needs more memory than this computer has.".to_string()
                }
            };
            return el
                .child(divider(cx))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(SPACE_2)
                        .child(badge(fit_tone(fit.fit), fit_label(fit.fit), cx))
                        .child(body_muted(
                            format!("Needs {} of {}.", gb(fit.needed_mb), gb(fit.limit_mb)),
                            cx,
                        )),
                )
                .child(body_muted(verdict, cx));
        }
        if !tuning.engine.is_llama_server() {
            return el.child(caption(
                match tuning.engine {
                    EngineKind::Omlx => "oMLX manages memory on its own. Pick a model that is clearly smaller than your free memory.",
                    _ => "Your own server decides how the model runs.",
                },
                cx,
            ));
        }
        el = el.child(divider(cx));
        match &tuning.plan {
            Some(Ok(plan)) => {
                let tone = fit_tone(plan.fit);
                let label = fit_label(plan.fit);
                el = el
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(SPACE_2)
                            .child(
                                div().flex_1().min_w_0().text_size(TEXT_BODY).child(
                                    tuning
                                        .model_summary
                                        .clone()
                                        .unwrap_or_else(|| "Your model".into()),
                                ),
                            )
                            .child(badge(tone, label, cx)),
                    )
                    .child(strong(plan.headline()));
                for reason in &plan.reasons {
                    el = el.child(
                        div()
                            .flex()
                            .gap(SPACE_2)
                            .child(div().flex_none().text_color(theme.ink_muted).child("•"))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(body_muted(reason.clone(), cx)),
                            ),
                    );
                }
                if plan.fit != FitClass::TooBig {
                    let text = if plan.unified_memory {
                        format!(
                            "Estimated use: {} MB of memory, {} MB of it for the graphics chip (of {} MB set aside), with {} tokens of context.",
                            plan.device_mb + plan.host_mb,
                            plan.device_mb,
                            plan.device_limit_mb,
                            plan.context
                        )
                    } else {
                        format!(
                            "Estimated use: {} MB graphics memory (of {} MB set aside) and {} MB system memory, with {} tokens of context.",
                            plan.device_mb, plan.device_limit_mb, plan.host_mb, plan.context
                        )
                    };
                    el = el.child(caption(text, cx));
                }
            }
            Some(Err(_)) | None => {
                el = el.child(body_muted(
                    "Choose or download a model to see how it will run here.",
                    cx,
                ));
            }
        }
        let options = KvCacheType::ALL
            .into_iter()
            .map(|kind| (kind, SharedString::from(kind.label())))
            .collect();
        let selected = tuning.kv_cache;
        let this = cx.entity().downgrade();
        el.child(divider(cx))
            .child(strong("Conversation memory"))
            .child(body_muted(
                "While you chat, the model keeps the conversation in memory. Storing it more compactly lets longer conversations fit, with a small cost in precision.",
                cx,
            ))
            .child(segmented(
                "setup-kv",
                options,
                &selected,
                move |kind, _, cx| {
                    let _ = this.update(cx, |view, cx| view.set_kv_cache(kind, cx));
                },
                cx,
            ))
            .child(caption(selected.explanation(), cx))
    }

    fn sync_paths(&mut self, status: &SetupStatusDto, cx: &mut Context<Self>) {
        if let Some(path) = status.inference_runtime.configured_path.clone() {
            self.runtime_path.update(cx, |i, cx| i.set_text(path, cx));
        }
        self.synced_paths = true;
    }

    fn sync_loop_head(&mut self, status: &SetupStatusDto) {
        if let Some(lh) = &status.curated_loop_head {
            let key = (
                lh.id.clone(),
                lh.model_file.clone(),
                lh.verified,
                lh.attached,
            );
            if self.loop_head_key.as_ref() != Some(&key) {
                self.loop_head_key = Some(key);
                self.loop_head_enabled = Some(lh.attached || lh.default_enabled);
                self.loop_head_error = None;
            }
        } else {
            self.loop_head_key = None;
            self.loop_head_enabled = None;
            self.loop_head_error = None;
        }
    }

    fn apply_loop_head(&mut self, enable: bool, cx: &mut Context<Self>) {
        if self.loop_head_busy {
            return;
        }
        self.loop_head_busy = true;
        self.loop_head_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime::run(setup_api::apply_setup_options(SetupApplyOptions {
                enable_loop_head: enable,
            }))
            .await;
            let _ = this.update(cx, |view, cx| {
                view.loop_head_busy = false;
                match result {
                    Ok(updated) => {
                        view.sync_loop_head(&updated);
                        view.app.update(cx, |s, cx| {
                            s.setup_status = Some(updated);
                            s.refresh_setup_status(cx);
                            s.refresh_active_loop_head(cx);
                        });
                    }
                    Err(error) => {
                        view.loop_head_error = Some(format!("{error:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.synced_paths = false;
        self.load_tuning(cx);
        self.app.update(cx, |s, cx| s.refresh_setup_status(cx));
    }

    fn load_presets(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking(setup_api::list_model_presets).await;
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(presets) => {
                        let to_probe: Vec<String> = presets
                            .iter()
                            .filter(|p| has_fit(p))
                            .map(|p| p.id.clone())
                            .collect();
                        view.presets = presets;
                        view.preset_error = None;
                        view.probe_preset_fits(to_probe, cx);
                    }
                    Err(error) => view.preset_error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn probe_preset_fits(&mut self, preset_ids: Vec<String>, cx: &mut Context<Self>) {
        for preset_id in preset_ids {
            if self.preset_fits.contains_key(&preset_id) {
                continue;
            }
            cx.spawn(async move |this, cx| {
                let id_for_probe = preset_id.clone();
                let result =
                    runtime::run(async move { setup_api::probe_preset_fit(&id_for_probe).await })
                        .await;
                if let Ok(fit) = result {
                    let _ = this.update(cx, |view, cx| {
                        view.preset_fits.insert(preset_id, fit);
                        cx.notify();
                    });
                }
            })
            .detach();
        }
    }

    fn pick_runtime(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use this program".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |view, cx| {
                view.runtime_path
                    .update(cx, |i, cx| i.set_text(path.display().to_string(), cx));
                view.save_runtime(cx);
            });
        })
        .detach();
    }

    fn save_runtime(&mut self, cx: &mut Context<Self>) {
        let path = self.runtime_path.read(cx).text().trim().to_string();
        if path.is_empty() {
            self.error = Some("Choose the llama-server program first.".into());
            cx.notify();
            return;
        }
        self.saving = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime::run(setup_api::save_inference_runtime_path(path)).await;
            let _ = this.update(cx, |view, cx| {
                view.saving = false;
                match result {
                    Ok(_) => view.refresh(cx),
                    Err(error) => {
                        view.error = Some(format!("Could not save the program path: {error:#}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_download(&mut self, preset: String, cx: &mut Context<Self>) {
        if self.download.as_ref().is_some_and(|d| !terminal(d.phase)) {
            return;
        }
        self.download_error = None;
        let _runtime = runtime::handle().enter();
        match setup_api::start_model_download(&preset) {
            Ok(status) => {
                let id = status.operation_id;
                self.download = Some(status);
                runtime::poll_until(
                    cx,
                    Duration::from_millis(400),
                    move || setup_api::get_model_download_status(id),
                    |view, status, cx| match status {
                        Ok(status) => {
                            let done = terminal(status.phase);
                            if status.phase == ModelDownloadPhase::Completed {
                                view.engine.update(cx, |card, cx| card.reload(cx));
                                view.refresh(cx);
                                view.load_presets(cx);
                            }
                            view.download = Some(status);
                            done
                        }
                        Err(error) => {
                            view.download_error =
                                Some(format!("Could not check download progress: {error:#}"));
                            true
                        }
                    },
                );
            }
            Err(error) => {
                self.download_error = Some(format!("Could not start the download: {error:#}"))
            }
        }
        cx.notify();
    }

    fn cancel_download(&mut self, cx: &mut Context<Self>) {
        if let Some(download) = &self.download {
            if let Err(error) = setup_api::cancel_model_download(download.operation_id) {
                self.download_error = Some(format!("Could not cancel the download: {error:#}"));
            }
        }
        cx.notify();
    }

    fn preset_row(&self, preset: &ModelPresetDto, busy: bool, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let id = preset.id.clone();
        let action = if preset.selected {
            "In use"
        } else if preset.installed {
            "Check and use"
        } else {
            "Download and use"
        };
        let (tone, tier) = match preset.tier {
            ModelTier::Recommended => (Tone::Accent, "Recommended"),
            ModelTier::Lighter => (Tone::Neutral, "Lighter"),
            ModelTier::Stronger => (Tone::Success, "Stronger"),
        };
        let size = if preset.is_folder {
            format!("{} download · folder", format_bytes(preset.expected_bytes))
        } else {
            format!("{} download", format_bytes(preset.expected_bytes))
        };
        div()
            .flex()
            .flex_col()
            .gap(SPACE_1)
            .p(SPACE_3)
            .rounded(RADIUS_MD)
            .bg(theme.surface_sunken)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(SPACE_2)
                    .child(strong(preset.label.clone()))
                    .child(badge(tone, tier, cx))
                    .when_some(self.preset_fits.get(&preset.id), |el, fit| {
                        el.child(badge(fit_tone(fit.fit), fit.badge.clone(), cx))
                    })
                    .child(
                        div()
                            .ml_auto()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(SPACE_2)
                            .child(caption(size, cx))
                            .child(
                                Button::new(SharedString::from(format!("dl-{id}")), action)
                                    .small()
                                    .when(
                                        preset.tier == ModelTier::Recommended && !preset.selected,
                                        |b| b.accent(),
                                    )
                                    .disabled(busy || preset.selected)
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        v.start_download(id.clone(), cx)
                                    })),
                            ),
                    ),
            )
            .child(body_muted(preset.summary.clone(), cx))
            .when_some(preset.installed_path.clone(), |el, p| {
                el.child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(TEXT_CAPTION)
                        .text_color(theme.ink_muted)
                        .child(p),
                )
            })
    }

    /// The engine picked in step 1, also before it is saved: saving needs a
    /// model that runs on it, and step 2 is where that model comes from.
    fn chosen_engine(&self, status: Option<&SetupStatusDto>, cx: &Context<Self>) -> EngineKind {
        self.engine
            .read(cx)
            .chosen_engine()
            .or(status.map(|s| s.engine_kind))
            .unwrap_or_default()
    }

    fn recommendations(&self, chat_engine: EngineKind, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let mut el = card(cx);
        if let Some(error) = &self.preset_error {
            return el
                .child(
                    div()
                        .text_size(TEXT_CAPTION)
                        .text_color(theme.critical)
                        .child(format!("Could not load model choices: {error}")),
                )
                .child(
                    Button::new("presets-retry", "Retry")
                        .small()
                        .on_click(cx.listener(|v, _, _, cx| v.load_presets(cx))),
                );
        }
        let busy = self.download.as_ref().is_some_and(|d| !terminal(d.phase));
        el = el.child(subtitle("Chat model")).child(caption(
            "Start with the recommended one. You can switch at any time; your conversations stay.",
            cx,
        ));
        if chat_engine == EngineKind::OpenaiCompatible {
            el = el.child(body_muted(
                "Your own server decides which model runs. Load the model you want there; Pivon uses whatever it serves.",
                cx,
            ));
        } else {
            let auto_budget_mb = self
                .tuning
                .as_ref()
                .and_then(|t| pivon_core::tuning::automatic_budget_mb(&t.machine));
            let matching: Vec<ModelPresetDto> = self
                .presets
                .iter()
                .filter(|p| {
                    if p.engine != chat_engine || p.purpose != ModelPurpose::Inference {
                        return false;
                    }
                    // On standard llama.cpp, hide larger-tier 27B presets on smaller-memory
                    // machines (< ~7.5 GiB automatic budget) unless already installed or selected.
                    if chat_engine == EngineKind::LlamaCpp && !p.installed && !p.selected {
                        if let Some(min_mb) = p.min_budget_mb {
                            if auto_budget_mb.is_none_or(|budget| budget < min_mb) {
                                return false;
                            }
                        }
                    }
                    true
                })
                .cloned()
                .collect();
            if chat_engine == EngineKind::BonsaiLlama
                && auto_budget_mb.is_some_and(|budget| budget < 7_680)
            {
                el = el.child(callout(Tone::Caution, cx).child(body_muted(
                    "Bonsai 2.5 27B needs at least ~7.5 GB of model memory budget (16 GB unified memory or an 8–12 GB GPU). On smaller hardware, switch to llama.cpp with Qwen3.5 4B or LFM3 1.7B.",
                    cx,
                )));
            }
            if chat_engine == EngineKind::Strata
                && !matching.is_empty()
                && matching.iter().all(|p| p.tier != ModelTier::Recommended)
            {
                el = el.child(callout(Tone::Caution, cx).child(body_muted(
                    "Strata only runs Inkling 2 Mini, which is too large for this computer. Choose llama.cpp in step 1 for a model that fits.",
                    cx,
                )));
            }
            if matching.is_empty() && !self.presets.is_empty() {
                el = el.child(body_muted(
                    "There is no curated model for this engine yet. Choose your own in step 1.",
                    cx,
                ));
            }
            for preset in &matching {
                el = el.child(self.preset_row(preset, busy, cx));
            }
            if chat_engine == EngineKind::LlamaCpp
                && auto_budget_mb.is_some_and(|budget| budget >= 7_680)
            {
                el = el.child(caption(
                    "Tip: switching to Bonsai llama.cpp in step 1 unlocks the smaller 6 GB Bonsai 2.5 27B · PTQ1_0 ternary model.",
                    cx,
                ));
            }
        }
        el = el.child(caption(
            "Downloads come from Hugging Face. Each file is checked against a pinned SHA-256 fingerprint before it is used, and an interrupted download picks up where it stopped.",
            cx,
        ));
        if let Some(download) = self.download.clone() {
            el = el.child(download_progress(&download, cx));
        }
        if let Some(error) = &self.download_error {
            el = el.child(
                div()
                    .text_size(TEXT_CAPTION)
                    .text_color(theme.critical)
                    .child(error.clone()),
            );
        }
        el
    }

    fn loop_head_card(
        &self,
        status: Option<&SetupStatusDto>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let lh = status?.curated_loop_head.as_ref()?;
        let theme = *cx.theme();
        let enabled = self
            .loop_head_enabled
            .unwrap_or(lh.attached || lh.default_enabled);
        let size_mb = format!("{:.1} MB", lh.weights_size_bytes as f64 / 1_000_000.0);
        let (status_tone, status_label) = if lh.attached && lh.verified {
            (
                Tone::Success,
                format!("Enabled · {}", lh.recommended_depth_label),
            )
        } else if lh.verified {
            (Tone::Success, "Installed".to_string())
        } else {
            (Tone::Neutral, format!("Will download · {size_mb}"))
        };
        let verified = lh.verified;
        let needs_apply = enabled != lh.attached || (enabled && !verified);
        let blocked_offline = enabled && !verified && !lh.internet_enabled;
        let apply_label = if self.loop_head_busy {
            "Applying…"
        } else if enabled && !verified {
            "Download & enable"
        } else if enabled {
            "Enable (2×)"
        } else {
            "Disable"
        };

        let this = cx.entity().downgrade();
        let mut el = card(cx)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(SPACE_2)
                    .child(strong("Curated Loop Head"))
                    .child(badge(
                        Tone::Accent,
                        format!("Recommended {}", lh.recommended_depth_label),
                        cx,
                    ))
                    .child(badge(status_tone, status_label, cx))
                    .child(div().flex_1())
                    .child(
                        Switch::new("setup-loop-head-toggle", "", enabled).on_toggle(
                            move |next, _, cx| {
                                let _ = this.update(cx, |v, cx| {
                                    if v.loop_head_busy {
                                        return;
                                    }
                                    v.loop_head_enabled = Some(next);
                                    v.loop_head_error = None;
                                    if verified {
                                        v.apply_loop_head(next, cx);
                                    } else {
                                        cx.notify();
                                    }
                                });
                            },
                        ),
                    ),
            )
            .child(div().text_size(TEXT_BODY).child(lh.name.clone()))
            .child(caption(
                format!(
                    "{} · {} · Recommended {} depth",
                    lh.description, size_mb, lh.recommended_depth_label
                ),
                cx,
            ));

        if !verified && !lh.internet_enabled {
            el = el.child(caption(
                "Enable internet access to download this curated Loop Head.",
                cx,
            ));
        }

        if needs_apply {
            el = el.child(
                div().flex().justify_end().child(
                    Button::new("setup-loop-head-apply", apply_label)
                        .small()
                        .when(enabled, |b| b.accent())
                        .disabled(self.loop_head_busy || blocked_offline)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.apply_loop_head(enabled, cx);
                        })),
                ),
            );
        }

        if let Some(err) = &self.loop_head_error {
            el = el.child(
                div()
                    .text_size(TEXT_CAPTION)
                    .text_color(theme.critical)
                    .child(err.clone()),
            );
        }

        Some(el)
    }

    fn runtime_card(&self, status: Option<&SetupStatusDto>, cx: &mut Context<Self>) -> Div {
        let runtime = status.map(|s| s.inference_runtime.state);
        let is_bonsai = status.is_some_and(|s| s.engine_kind == EngineKind::BonsaiLlama);
        let heading = if is_bonsai {
            "Where is Bonsai llama-server?"
        } else {
            "Where is llama-server?"
        };
        let description = if is_bonsai {
            "Use the one-click Install button in step 1 above to download a minimal PrismML llama-server automatically, or choose a custom build below."
        } else {
            "llama.cpp needs its server program. On Windows it ships with Pivon in bin\\llama. On a Mac, install it with Homebrew (brew install llama.cpp) and choose /opt/homebrew/bin/llama-server."
        };
        card(cx)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(div().flex_1().child(strong(heading)))
                    .when_some(runtime, |el, state| el.child(state_badge(state, cx))),
            )
            .child(body_muted(description, cx))
            .child(
                div()
                    .flex()
                    .gap(SPACE_2)
                    .child(div().flex_1().child(self.runtime_path.clone()))
                    .child(
                        Button::icon("pick-runtime", Icon::Folder)
                            .on_click(cx.listener(|v, _, _, cx| v.pick_runtime(cx))),
                    )
                    .child(
                        Button::new("save-runtime", if self.saving { "Saving…" } else { "Save" })
                            .disabled(self.saving)
                            .on_click(cx.listener(|v, _, _, cx| v.save_runtime(cx))),
                    ),
            )
    }

    fn help(&self, cx: &mut Context<Self>) -> Div {
        let mut el = card(cx).child(
            div()
                .id("glossary-toggle")
                .flex()
                .items_center()
                .gap(SPACE_2)
                .cursor_pointer()
                .on_click(cx.listener(|v, _, _, cx| {
                    v.show_glossary = !v.show_glossary;
                    cx.notify();
                }))
                .child(div().flex_1().child(subtitle("Words you will see")))
                .child(icon(
                    if self.show_glossary {
                        Icon::ChevronUp
                    } else {
                        Icon::ChevronDown
                    },
                    cx.theme().ink_muted,
                    px(16.),
                )),
        );
        if self.show_glossary {
            for (term, meaning) in GLOSSARY {
                el = el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(strong(*term))
                        .child(body_muted(*meaning, cx)),
                );
            }
        }
        el.child(divider(cx))
            .child(subtitle("If something does not work"))
            .child(body_muted(
                "Use Check again after changing a file. A red or orange badge in step 4 says what is missing. Local chat only needs the first two rows to be ready; everything else is optional. These checks look at files and local addresses; they never load a model.",
                cx,
            ))
            .child(body_muted(
                "Pivon keeps the model inside a memory budget worked out from your hardware, so games and other apps keep running: a graphics card's memory minus room for the display, or half of the memory on a Mac. You can change it in Settings under Model and engine.",
                cx,
            ))
            .child(
                div().flex().flex_wrap().gap(SPACE_2).children(
                    pivon_api::desktop::official_setup_links()
                        .into_iter()
                        .map(|(label, url)| {
                            Button::new(SharedString::from(format!("link-{label}")), label)
                                .with_icon(Icon::External)
                                .small()
                                .on_click(move |_, _, cx| {
                                    if let Err(error) =
                                        pivon_api::desktop::open_setup_link(&url)
                                    {
                                        state::notify_error(cx, format!("{error:#}"));
                                    }
                                })
                        }),
                ),
            )
    }
}

fn download_progress(download: &ModelDownloadStatusDto, cx: &mut Context<SetupView>) -> Div {
    let text = download_text(download);
    let fraction = download
        .total_bytes
        .filter(|t| *t > 0)
        .map(|t| download.received_bytes as f32 / t as f32);
    download_progress_body(download, text, fraction, cx)
}

/// A download's state in words.
pub(crate) fn download_text(download: &ModelDownloadStatusDto) -> String {
    match download.phase {
        ModelDownloadPhase::Starting => "Preparing download…".to_string(),
        ModelDownloadPhase::Downloading => match download.total_bytes {
            Some(total) => format!(
                "Downloaded {} of {}",
                format_bytes(download.received_bytes),
                format_bytes(total)
            ),
            None => format!(
                "Downloaded {}; total size unknown",
                format_bytes(download.received_bytes)
            ),
        },
        ModelDownloadPhase::Verifying => "Checking the fingerprint…".into(),
        ModelDownloadPhase::Selecting => "Saving your choice…".into(),
        ModelDownloadPhase::Completed => "Checked and ready to use.".into(),
        ModelDownloadPhase::Canceled => "Download canceled.".into(),
        ModelDownloadPhase::Failed => format!(
            "Download failed{}",
            download
                .detail
                .clone()
                .map(|d| format!(": {d}"))
                .unwrap_or_else(|| ".".into())
        ),
    }
}

fn download_progress_body(
    download: &ModelDownloadStatusDto,
    text: String,
    fraction: Option<f32>,
    cx: &mut Context<SetupView>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(SPACE_1)
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .child(strong(download.label.clone()))
                .child(div().flex_1())
                .when(!terminal(download.phase), |el| {
                    el.child(
                        Button::new("dl-cancel", "Cancel")
                            .small()
                            .on_click(cx.listener(|v, _, _, cx| v.cancel_download(cx))),
                    )
                }),
        )
        .when_some(fraction, |el, f| el.child(meter(f, px(320.), cx)))
        .child(caption(text, cx))
}

pub(crate) fn terminal(phase: ModelDownloadPhase) -> bool {
    matches!(
        phase,
        ModelDownloadPhase::Completed | ModelDownloadPhase::Canceled | ModelDownloadPhase::Failed
    )
}

/// A numbered step heading with a done marker.
fn step(number: u8, heading: &str, lead: &str, done: bool, cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .flex()
        .gap(SPACE_3)
        .pt(SPACE_2)
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(28.))
                .rounded_full()
                .bg(if done { theme.success } else { theme.accent })
                .text_color(theme.surface)
                .text_size(TEXT_BODY)
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .map(|el| {
                    if done {
                        el.child(icon(Icon::Check, theme.surface, px(16.)))
                    } else {
                        el.child(number.to_string())
                    }
                }),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(subtitle(heading.to_string()))
                .child(body_muted(lead.to_string(), cx)),
        )
}

fn ready(dep: &DependencyStatusDto) -> bool {
    matches!(
        dep.state,
        DependencyState::Ready | DependencyState::Running | DependencyState::Installed
    )
}

impl Render for SetupView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let app = self.app.read(cx);
        let status = app.setup_status.clone();
        let status_error = app.setup_error.clone();
        let chosen = self.chosen_engine(status.as_ref(), cx);
        // The server path belongs to the saved engine.
        let llama =
            chosen.is_llama_server() && status.as_ref().is_none_or(|s| s.engine_kind == chosen);
        let engine_done = status.as_ref().is_some_and(|s| ready(&s.inference_runtime));
        let model_done = status.as_ref().is_some_and(|s| ready(&s.inference_model));
        let all_done = status.as_ref().is_some_and(|s| s.local_chat_ready);

        // Stretch plus auto margins, not `w_full` inside an `items_center`
        // column: the percentage width made wrapped text measure shorter
        // than it draws, so the page could not scroll to its end.
        let mut body = div()
            .flex_none()
            .max_w(px(760.))
            .mx_auto()
            .flex()
            .flex_col()
            .gap(SPACE_4)
            .child(title("Setup and dependencies"))
            .child(body_muted(
                "For local chat, choose an engine and a model on this computer. If you choose an external server, it receives your chat requests and supplies the model.",
                cx,
            ));
        if all_done {
            body = body.child(
                callout(Tone::Success, cx)
                    .child(strong("You are ready to chat"))
                    .child(body_muted(
                        "Close Settings to start a conversation, or review the optional dependencies below.",
                        cx,
                    )),
            );
        }
        if let Some(error) = status_error.or(self.error.clone()) {
            body = body.child(
                callout(Tone::Critical, cx)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(SPACE_2)
                            .child(icon(Icon::Error, theme.critical, px(16.)))
                            .child(strong("Something needs attention")),
                    )
                    .child(body_muted(error, cx))
                    .child(
                        Button::new("setup-retry", "Check again")
                            .small()
                            .on_click(cx.listener(|v, _, _, cx| v.refresh(cx))),
                    ),
            );
        }

        body = body
            .child(step(
                1,
                "Choose an engine",
                "llama.cpp works on every computer and uses your graphics hardware. Bonsai llama.cpp adds support for PrismML's compact 1.75-bit ternary 27B models. oMLX is made for Apple Silicon Macs and is fastest at long conversations. Strata runs one model family only, Inkling 2 Mini, and suits Macs with 16 GB or more and NVIDIA cards with 8 GB or more. Choose your own server if you already run one, such as LM Studio or Ollama. If unsure, keep the default.",
                engine_done,
                cx,
            ))
            .child(self.engine.clone());
        if llama {
            body = body.child(self.runtime_card(status.as_ref(), cx));
        }
        body = body
            .child(step(
                2,
                "Get a model",
                "Pick one below and Pivon downloads, checks and selects it for you. Already have a model file? Use the folder button in step 1 instead.",
                model_done,
                cx,
            ))
            .child(self.recommendations(chosen, cx))
            .when_some(self.loop_head_card(status.as_ref(), cx), |el, card| {
                el.child(card)
            })
            .child(step(
                3,
                "See how it will run",
                "Pivon reads your model and your computer, then picks the fastest settings that fit. Nothing to do here unless you want to change how much memory conversations use.",
                model_done
                    && self.tuning.as_ref().is_some_and(|t| {
                        !matches!(&t.plan, Some(Ok(plan)) if plan.fit == FitClass::TooBig)
                    }),
                cx,
            ))
            .child(self.tuning_card(cx))
            .child(step(
                4,
                "Check that everything works",
                "Green means ready. The optional rows only matter for document search, web search and tools.",
                all_done,
                cx,
            ))
            .child(dependency_list(status.as_ref(), cx))
            .child(
                div().flex().justify_end().child(
                    Button::new("setup-recheck", "Check again")
                        .with_icon(Icon::Refresh)
                        .on_click(cx.listener(|v, _, _, cx| v.refresh(cx))),
                ),
            )
            .child(step(
                5,
                "Learn the basics",
                "A short glossary and what to do when something does not work.",
                false,
                cx,
            ))
            .child(self.help(cx));

        body
    }
}
