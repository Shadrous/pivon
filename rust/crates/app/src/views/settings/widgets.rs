use super::*;

impl SettingsView {
    pub(super) fn heading(&self, title: &str, _cx: &Context<Self>) -> impl IntoElement {
        subtitle(title.to_string())
    }

    pub(super) fn switch_row(
        &self,
        id: &'static str,
        label: &str,
        help: &str,
        value: bool,
        set: impl Fn(&mut PivonConfig, bool) + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let set = std::rc::Rc::new(set);
        setting_row(
            label.to_string(),
            (!help.is_empty()).then(|| help.to_string().into()),
            Switch::new(id, "", value).on_toggle(move |on, _, cx| {
                let set = set.clone();
                let _ = this.update(cx, |view, cx| view.edit(cx, |c| set(c, on)));
            }),
            cx,
        )
    }

    /// The memory the model may use. Automatic by default, worked out from
    /// this machine's hardware; the stepper sets it by hand.
    pub(super) fn budget_row(
        &self,
        hw: &pivon_api::settings::HardwareProfile,
        d: &PivonConfig,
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
            return detail_row(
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
    pub(super) fn auto_model_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::views::setup::{download_text, format_bytes, terminal};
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
                            let _ = pivon_api::setup::cancel_model_download(id);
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
        detail_row("Auto thinking model", Some(help), control, cx)
    }

    pub(super) fn install_auto_model(&mut self, cx: &mut Context<Self>) {
        self.auto_error = None;
        let status = match pivon_api::setup::start_auto_thinking_install() {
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
                runtime::blocking(move || pivon_api::setup::get_model_download_status(id)).await;
            let done = this
                .update(cx, |view, cx| {
                    let done = match status {
                        Ok(status) => {
                            let done = status.phase == ModelDownloadPhase::Completed
                                || status.phase == ModelDownloadPhase::Canceled
                                || status.phase == ModelDownloadPhase::Failed;
                            view.auto_download = Some(status);
                            if done {
                                view.auto_model = pivon_api::setup::auto_thinking_status();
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

    pub(super) fn thinking_budgets_row(
        &self,
        d: &PivonConfig,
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
            let set = move |c: &mut PivonConfig, value: usize| {
                let mut budgets = c.thinking_presets();
                budgets[index] = value;
                c.thinking_budgets = Some(pivon_core::thinking::clamp_budgets(budgets));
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
    pub(super) fn choice_row<T: Clone + PartialEq + 'static>(
        &self,
        id: &'static str,
        label: &str,
        help: Option<&str>,
        options: Vec<(T, &str)>,
        selected: T,
        set: impl Fn(&mut PivonConfig, T) + 'static,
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
                    .items_center()
                    .gap(px(6.))
                    .child(div().text_size(TEXT_BODY).child(label.to_string()))
                    .when_some(help, |el, help| {
                        el.child(hint(
                            SharedString::from(format!("hint-{id}")),
                            help.to_string().into(),
                            cx,
                        ))
                    }),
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

    pub(super) fn error_text(
        &self,
        text: impl Into<SharedString>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        div()
            .text_size(TEXT_CAPTION)
            .text_color(cx.theme().critical)
            .child(text.into())
    }

    // -- sections -----------------------------------------------------------
}
