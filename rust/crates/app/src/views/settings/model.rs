use super::*;

impl SettingsView {
    pub(super) fn model(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let d = self.draft.clone();
        let hardware = self.app.read(cx).hardware.clone();
        let theme = *cx.theme();
        let mut out = vec![any(self.heading("Model and engine", cx))];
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
        let gguf = d.engine.kind.is_llama_server();
        if gguf && self.models.is_empty() {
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
                        let _ = this.update(cx, |v, cx| {
                            v.edit(cx, |c| c.model_file = value);
                            v.refresh_learned_fixes(cx);
                            v.refresh_loop_heads(cx);
                        });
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
            models = models.child(error_text(error, cx));
        }
        models = models.child(caption(if gguf {
            "Put .gguf models in the models folder. Vision projectors (mmproj) can go there or in a mmproj subfolder.".to_string()
        } else {
            format!("Choose the {} model under Chat engine above.", d.engine.kind.display_name())
        }, cx));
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
                    let estimate = self
                        .estimated_vram_mb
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
        if d.engine.kind.is_llama_server() {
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
                        .map(|kind| (kind, SharedString::from(kind.label())))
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
                "When a matching mtp-*.gguf or dspark-*.gguf file sits beside the model, use it to guess several words at once. Needs a recent llama.cpp; turn off if the model stops loading.",
                d.engine.speculative,
                |c, v| c.engine.speculative = v,
                cx,
            ));
        } else if d.engine.kind == pivon_core::engines::EngineKind::Strata {
            tuning = tuning.child(divider(cx)).child(self.switch_row(
                "strata-drafting",
                "Prediction head",
                "Use the DFlash 2 file beside the model to guess several words at once. It takes about 0.6 GB of memory; turn it off to make room for longer conversations.",
                d.engine.strata_drafting,
                |c, v| c.engine.strata_drafting = v,
                cx,
            ));
        } else if d.engine.kind == pivon_core::engines::EngineKind::Omlx {
            use pivon_core::engines::OmlxSpeculativeMode;
            tuning = tuning
                .child(divider(cx))
                .child(self.switch_row(
                    "omlx-paged-ssd-cache",
                    "Paged SSD prefix cache",
                    "Caches conversation KV prefixes on SSD so long chats resume quickly without holding extra unified memory.",
                    d.engine.omlx_paged_ssd_cache,
                    |c, v| c.engine.omlx_paged_ssd_cache = v,
                    cx,
                ))
                .child(self.choice_row(
                    "omlx-ssd-cache-gb",
                    "SSD cache cap",
                    None,
                    vec![(4u32, "4 GB"), (8, "8 GB"), (16, "16 GB"), (32, "32 GB")],
                    d.engine.omlx_paged_ssd_cache_max_gb,
                    |c, v| c.engine.omlx_paged_ssd_cache_max_gb = v,
                    cx,
                ));
            let spec_this = this.clone();
            tuning = tuning.child(divider(cx)).child(setting_row(
                "Speculative decoding",
                Some(
                    "Experimental oMLX acceleration (written to model_settings.json; MTP and DFlash are mutually exclusive)."
                        .into(),
                ),
                segmented(
                    "omlx-speculative",
                    vec![
                        (OmlxSpeculativeMode::Off, SharedString::from("Off")),
                        (OmlxSpeculativeMode::Mtp, SharedString::from("MTP")),
                        (OmlxSpeculativeMode::Dflash, SharedString::from("DFlash")),
                    ],
                    &d.engine.omlx_speculative_mode,
                    move |value, _, cx| {
                        let _ = spec_this
                            .update(cx, |v, cx| v.edit(cx, |c| c.engine.omlx_speculative_mode = value));
                    },
                    cx,
                ),
                cx,
            ));
        }
        out.push(any(tuning));
        out.push(any(self.curated_loop_head_card(&d, cx)));

        // Per-model learned tool & argument aliases (`2.3` / `2.4`).
        let fixes = self.learned_fixes.clone();
        let mut fixes_card = card(cx).child(detail_row(
            "Learned fixes",
            Some(SharedString::from(if fixes.is_empty() {
                "No learned tool or argument aliases for this model yet.".to_string()
            } else {
                format!(
                    "{} active {} for {}.",
                    fixes.len(),
                    if fixes.len() == 1 { "alias" } else { "aliases" },
                    d.model_file
                )
            })),
            div().when(!fixes.is_empty(), |el| {
                el.child(
                    Button::new("reset-learned-fixes", "Reset all")
                        .on_click(cx.listener(|view, _, _, cx| view.reset_learned_fixes(cx))),
                )
            }),
            cx,
        ));
        for fix in fixes {
            let id = fix.id.clone();
            let summary = fix.summary();
            fixes_card = fixes_card.child(divider(cx)).child(detail_row(
                summary,
                None,
                Button::new(SharedString::from(format!("remove-fix-{id}")), "Remove").on_click(
                    cx.listener(move |view, _, _, cx| {
                        view.remove_learned_fix(id.clone(), cx);
                    }),
                ),
                cx,
            ));
        }
        out.push(any(fixes_card));
        out
    }

    fn curated_loop_head_card(
        &self,
        d: &pivon_core::config::PivonConfig,
        cx: &Context<Self>,
    ) -> gpui::Div {
        use pivon_api::loop_heads::{LoopDepth, ModelLoopHeadConfig};

        let mut section = card(cx).child(strong("Curated Loop Head")).child(caption(
            "Optional latent-reasoning adapter verified by SHA-256 against the curated allowlist.",
            cx,
        ));

        let Some(overview) = &self.loop_heads_overview else {
            return section.child(caption("Checking curated Loop Heads…", cx));
        };

        if let Some(msg) = &overview.engine_message {
            section = section.child(callout(Tone::Caution, cx).child(body_muted(msg.clone(), cx)));
        }

        if let Some(err) = &self.loop_head_error {
            section = section.child(error_text(err.clone(), cx));
        }

        let current_selection = d.loop_head_config();
        let selected_id = current_selection.loop_head_id.as_deref();
        let model_file = d.model_file.clone();

        if overview.items.is_empty() {
            return section.child(body_muted("No curated Loop Heads are registered.", cx));
        }

        for item in &overview.items {
            let id = item.entry.id.clone();
            let is_attached = selected_id == Some(id.as_str());
            let busy = self.loop_head_busy_id.as_deref() == Some(id.as_str());

            let status_badge = if item.verified {
                badge(Tone::Accent, "Verified", cx)
            } else if item.installed {
                badge(Tone::Critical, "Verification failed", cx)
            } else {
                let mb = item.entry.weights_size_bytes.div_ceil(1024 * 1024);
                badge(Tone::Neutral, format!("Not installed · {mb} MB"), cx)
            };

            let mut actions = div().flex().items_center().gap(SPACE_2);
            if !item.verified {
                let label = if busy {
                    "Installing…"
                } else if item.installed {
                    "Reinstall"
                } else {
                    "Install"
                };
                let install_id = id.clone();
                actions = actions.child(
                    Button::new(SharedString::from(format!("loop-install-{id}")), label)
                        .small()
                        .disabled(busy || !overview.internet_enabled)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.download_loop_head(install_id.clone(), cx);
                        })),
                );
            } else {
                let attach_id = id.clone();
                let mf = model_file.clone();
                let engine_supported =
                    overview.engine_supported && item.compatibility_issue.is_none();
                if is_attached {
                    actions = actions.child(
                        Button::new(SharedString::from(format!("loop-detach-{id}")), "Detach")
                            .small()
                            .on_click(cx.listener(move |view, _, _, cx| {
                                let mf = mf.clone();
                                view.edit(cx, move |c| {
                                    c.set_loop_head_config(
                                        &mf,
                                        ModelLoopHeadConfig {
                                            loop_head_id: None,
                                            depth: LoopDepth::Off,
                                        },
                                    );
                                });
                            })),
                    );
                } else {
                    actions = actions.child(
                        Button::new(SharedString::from(format!("loop-attach-{id}")), "Attach")
                            .small()
                            .disabled(!engine_supported)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                let mf = mf.clone();
                                let attach_id = attach_id.clone();
                                view.edit(cx, move |c| {
                                    c.set_loop_head_config(
                                        &mf,
                                        ModelLoopHeadConfig {
                                            loop_head_id: Some(attach_id),
                                            depth: LoopDepth::Balanced,
                                        },
                                    );
                                });
                            })),
                    );
                }
                let remove_id = id.clone();
                actions = actions.child(
                    Button::new(SharedString::from(format!("loop-remove-{id}")), "Remove")
                        .subtle()
                        .small()
                        .disabled(busy)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.remove_loop_head(remove_id.clone(), cx);
                        })),
                );
            }

            let mut badges = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(SPACE_2)
                .child(status_badge);
            if item.compatible_with_model {
                badges = badges.child(badge(Tone::Accent, "Compatible", cx));
            }

            section = section.child(divider(cx)).child(
                div()
                    .flex()
                    .flex_col()
                    .gap(SPACE_2)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(SPACE_2)
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(div().text_size(TEXT_BODY).child(item.entry.name.clone()))
                                    .child(caption(
                                        format!(
                                            "{} · layers {}–{} · max {}×",
                                            item.entry.model_family,
                                            item.entry.loop_start,
                                            item.entry.loop_end,
                                            item.entry.max_loops
                                        ),
                                        cx,
                                    )),
                            )
                            .child(actions),
                    )
                    .child(badges)
                    .when_some(item.error.clone(), |el, err| {
                        el.child(error_text(err, cx))
                    })
                    .when(
                        !item.verified && !overview.internet_enabled,
                        |el| {
                            el.child(caption(
                                "Enable internet access in General or the composer to download this curated Loop Head.",
                                cx,
                            ))
                        },
                    )
                    .when(is_attached && item.verified, |el| {
                        if let Some(issue) = &item.compatibility_issue {
                            el.child(caption(issue.clone(), cx))
                        } else {
                            let mf = model_file.clone();
                            let depth_id = id.clone();
                            let this = cx.entity().downgrade();
                            let mut options = vec![(LoopDepth::Off, SharedString::from("Off"))];
                            if item.entry.max_loops >= 2 {
                                options.push((LoopDepth::Balanced, SharedString::from("2×")));
                            }
                            if item.entry.max_loops >= 4 {
                                options.push((LoopDepth::Deep, SharedString::from("4×")));
                            }
                            el.child(setting_row(
                                "Loop depth",
                                Some("Latent loop passes per token (2× recommended).".into()),
                                segmented(
                                    SharedString::from(format!("loop-depth-{id}")),
                                    options,
                                    &current_selection.depth,
                                    move |depth, _, cx| {
                                        let mf = mf.clone();
                                        let depth_id = depth_id.clone();
                                        let _ = this.update(cx, |v, cx| {
                                            v.edit(cx, move |c| {
                                                c.set_loop_head_config(
                                                    &mf,
                                                    ModelLoopHeadConfig {
                                                        loop_head_id: Some(depth_id),
                                                        depth,
                                                    },
                                                );
                                            });
                                        });
                                    },
                                    cx,
                                ),
                                cx,
                            ))
                        }
                    }),
            );
        }

        section
    }

    pub(super) fn refresh_loop_heads(&mut self, cx: &mut Context<Self>) {
        let config = self.draft.clone();
        cx.spawn(async move |this, cx| {
            let overview =
                runtime::blocking(move || pivon_api::loop_heads::loop_heads_overview(&config))
                    .await;
            let _ = this.update(cx, |view, cx| {
                view.loop_heads_overview = Some(overview);
                cx.notify();
            });
        })
        .detach();
    }

    fn download_loop_head(&mut self, id: String, cx: &mut Context<Self>) {
        self.loop_head_busy_id = Some(id.clone());
        self.loop_head_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime::run(async move {
                pivon_api::loop_heads::download_curated_loop_head(&id).await
            })
            .await;
            let _ = this.update(cx, |view, cx| {
                view.loop_head_busy_id = None;
                if let Err(err) = result {
                    view.loop_head_error = Some(format!("{err:#}"));
                }
                view.refresh_loop_heads(cx);
                view.app.update(cx, |s, cx| s.refresh_active_loop_head(cx));
                cx.notify();
            });
        })
        .detach();
    }

    fn remove_loop_head(&mut self, id: String, cx: &mut Context<Self>) {
        self.loop_head_busy_id = Some(id.clone());
        self.loop_head_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result =
                runtime::run(
                    async move { pivon_api::loop_heads::remove_curated_loop_head(&id).await },
                )
                .await;
            let _ = this.update(cx, |view, cx| {
                view.loop_head_busy_id = None;
                match result {
                    Ok(saved) => {
                        view.draft.loop_heads = saved.loop_heads.clone();
                        view.saved.loop_heads = saved.loop_heads;
                    }
                    Err(err) => {
                        view.loop_head_error = Some(format!("{err:#}"));
                    }
                }
                view.refresh_loop_heads(cx);
                view.app.update(cx, |s, cx| s.refresh_active_loop_head(cx));
                cx.notify();
            });
        })
        .detach();
    }

    fn run_learned_fix_op<F>(&mut self, op: F, cx: &mut Context<Self>)
    where
        F: FnOnce(&str) -> anyhow::Result<()> + Send + 'static,
    {
        let model = self.draft.model_file.clone();
        cx.spawn(async move |this, cx| {
            let result = runtime::blocking(move || {
                op(&model)?;
                pivon_api::learned_fixes::list_learned_fixes(Some(&model))
            })
            .await;
            let _ = this.update(cx, |view, cx| match result {
                Ok(fixes) => {
                    view.learned_fixes = fixes;
                    cx.notify();
                }
                Err(error) => state::notify_error(cx, format!("Learned fixes: {error:#}")),
            });
        })
        .detach();
    }

    pub(super) fn refresh_learned_fixes(&mut self, cx: &mut Context<Self>) {
        self.run_learned_fix_op(|_| Ok(()), cx);
    }

    fn remove_learned_fix(&mut self, id: String, cx: &mut Context<Self>) {
        self.run_learned_fix_op(
            move |_| pivon_api::learned_fixes::delete_learned_fix(&id).map(|_| ()),
            cx,
        );
    }

    fn reset_learned_fixes(&mut self, cx: &mut Context<Self>) {
        self.run_learned_fix_op(
            |model| pivon_api::learned_fixes::reset_learned_fixes(Some(model)).map(|_| ()),
            cx,
        );
    }

    pub(super) fn resources(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let d = self.draft.clone();
        let theme = *cx.theme();
        let status = self.app.read(cx).status.clone();
        let mut out = vec![any(self.heading("Resources and sleep", cx))];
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
            gpu = gpu.child(error_text(
                format!("GPU telemetry unavailable: {error}"),
                cx,
            ));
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
            .when_some(status.lifecycle_error.clone(), |el, e| {
                el.child(error_text(format!("Engine error: {e}"), cx))
            })
            .when_some(status.storage_error.clone(), |el, e| {
                el.child(error_text(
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
                None,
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
}
