use super::*;

impl SettingsView {
    pub(super) fn general(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let d = self.draft.clone();
        let mut out = vec![any(self.heading("General", cx))];
        if self.external_change {
            out.push(any(callout(Tone::Caution, cx).child(body_muted(
                "Settings changed elsewhere. Your edits are kept and untouched values were refreshed from the latest saved configuration.",
                cx,
            ))));
        }
        // Only worth a word when the system disagrees with the saved choice.
        let autostart_help = match self.autostart_registered {
            Some(registered) if registered != self.saved.start_with_windows => format!(
                "Saved {}, but the system has it {}. Toggle it again to re-register.",
                if self.saved.start_with_windows {
                    "on"
                } else {
                    "off"
                },
                if registered { "on" } else { "off" },
            ),
            _ => String::new(),
        };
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
                "",
                d.start_minimized,
                |c, v| c.start_minimized = v,
                cx,
            ))
            .child(divider(cx))
            .child(self.choice_row(
                "island-edge",
                "Island edge",
                None,
                vec![
                    ("top".to_string(), "Top"),
                    ("left".to_string(), "Left"),
                    ("right".to_string(), "Right"),
                ],
                crate::shell::placement::Edge::from_config(&d.latch_position)
                    .as_config()
                    .to_string(),
                |c, v| c.latch_position = v,
                cx,
            ))
            .child(divider(cx))
            .child(self.switch_row(
                "edge-handle",
                "Rest at the edge",
                "When you switch to another app, the island shrinks to a dot at its edge and stays on top. Off: it goes behind other apps like any window.",
                d.edge_handle_enabled,
                |c, v| c.edge_handle_enabled = v,
                cx,
            ))));
        let mut thinking_modes = vec![(ThinkingMode::On, "On"), (ThinkingMode::Off, "Off")];
        if d.auto_thinking_available {
            thinking_modes.push((ThinkingMode::Auto, "Auto"));
        }
        let level_labels: Vec<String> = ["Quick", "Balanced", "Deep"]
            .iter()
            .zip(d.thinking_presets())
            .map(|(name, tokens)| {
                format!("{name} · {}", crate::views::composer::short_tokens(tokens))
            })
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
                "Adds the passages that match your question from the first two pages. Pages are read on this computer.",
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
            .child(self.switch_row(
                "dream-enabled",
                "Optimize memory while idle",
                "Runs lightweight local memory indexing and duplicate cleanup while Pivon is awake and idle. Never wakes a sleeping model and never auto-saves unreviewed memories.",
                d.dream_enabled,
                |c, v| c.dream_enabled = v,
                cx,
            ))
            .child(divider(cx))
            .child(setting_row(
                "Approval for changes",
                None,
                badge(Tone::Success, "Always on", cx),
                cx,
            ))));
        out.push(any(self.runtime_card(cx)));
        out
    }

    pub(super) fn runtime_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
                    "{}/{} tok",
                    status.active_chunk_size_tokens, status.active_chunk_overlap_tokens
                ),
                format!(
                    "{}/{} tok",
                    status.saved_chunk_size_tokens, status.saved_chunk_overlap_tokens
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
}
