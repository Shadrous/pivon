use super::*;

impl SettingsView {
    /// Per-model sampling overrides. Each field reads "Model default" until
    /// changed, showing the value the model's maker ships with the weights.
    pub(super) fn sampling_card(&mut self, cx: &mut Context<Self>) -> gpui::Div {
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

    pub(super) fn advanced(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let d = self.draft.clone();
        let app = self.app.clone();
        vec![
            any(self.heading("Advanced", cx)),
            any(card(cx)
                .child(self.switch_row(
                    "routing",
                    "Gate stored-result lookup",
                    "Offer stored-result lookup when the conversation contains a result handle or recently used the tool.",
                    d.tool_routing,
                    |c, v| c.tool_routing = v,
                    cx,
                ))
                .child(divider(cx))
                .child(self.switch_row(
                    "progressive-tools",
                    "Progressive tools (experimental)",
                    "Start with file reads, directory listing, project search and calculation. The model can request the remaining tools and submit an answer directly.",
                    d.progressive_tools,
                    |c, v| c.progressive_tools = v,
                    cx,
                ))
                .child(divider(cx))
                .child(self.switch_row(
                    "selective-verification",
                    "Selective verification (experimental)",
                    "Retry one failed read-only call once after re-checking its arguments. One extra read-only attempt can add latency. Profiles without this setting now load it as off; an explicit saved on or off is kept.",
                    d.selective_verification,
                    |c, v| c.selective_verification = v,
                    cx,
                ))
                .child(divider(cx))
                .child(self.switch_row("safe-mode", "Safe mode", "", d.safe_mode, |c, v| c.safe_mode = v, cx))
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
                .child(self.switch_row("debug", "Diagnostic capture", "", d.debug_mode, |c, v| c.debug_mode = v, cx))
                .child(divider(cx))
                .child(setting_row(
                    "Export diagnostic log",
                    None,
                    Button::new("export-debug", "Export").on_click(move |_, _, cx| app.update(cx, |s, cx| s.export_debug_log(cx))),
                    cx,
                ))),
        ]
    }
}
