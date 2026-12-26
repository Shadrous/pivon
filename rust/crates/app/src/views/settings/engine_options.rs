use super::*;
use pivon_core::engine_options::{problem, OptionInput};

impl SettingsView {
    /// Ask again on every visit: the engine may have changed in between.
    pub(super) fn load_engine_options(&mut self, cx: &mut Context<Self>) {
        self.engine_options = None;
        let config = self.draft.clone();
        cx.spawn(async move |this, cx| {
            let asked = (
                config.engine.kind,
                config.resolve_active_llama_server_path(),
            );
            let options = runtime::blocking(move || desktop::engine_options(&config)).await;
            let _ = this.update(cx, |view, cx| {
                // The engine changed in between; that change asked again.
                let engine = &view.draft;
                if asked
                    == (
                        engine.engine.kind,
                        engine.resolve_active_llama_server_path(),
                    )
                {
                    view.engine_options = Some(options);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The options of the active engine, for the selected model.
    pub(super) fn engine_options_card(&self, cx: &mut Context<Self>) -> gpui::Div {
        let engine = self.draft.engine.kind;
        let mut section = card(cx).child(strong(format!("{engine} options")));
        let Some(options) = &self.engine_options else {
            return section.child(caption("Checking what this engine offers…", cx));
        };
        if options.is_empty() {
            return section.child(caption(
                "No extra options. The engine is not installed, or Pivon does not run it.",
                cx,
            ));
        }
        section = section.child(caption(
            format!(
                "For {}. Default keeps what Pivon and the engine choose. The model reloads after you save; if it stops loading, set the option back to Default.",
                self.draft.model_file
            ),
            cx,
        ));
        if let Some(problem) = problem(&self.draft) {
            section = section.child(callout(Tone::Caution, cx).child(body_muted(problem, cx)));
        }
        for option in options {
            section = section
                .child(divider(cx))
                .child(self.engine_option_row(option, cx));
        }
        section
    }

    fn engine_option_row(
        &self,
        option: &'static EngineOption,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.draft.engine_option_values().get(option.id).cloned();
        match option.input {
            OptionInput::Choice(choices) => {
                let values = std::iter::once((None, "Default"))
                    .chain(
                        choices
                            .iter()
                            .map(|(value, label)| (Some((*value).to_owned()), *label)),
                    )
                    .collect();
                any(self.choice_row(
                    option.id,
                    option.label,
                    Some(option.help),
                    values,
                    selected,
                    |c, value| c.set_engine_option(option.id, value),
                    cx,
                ))
            }
            OptionInput::Folder | OptionInput::File => {
                let name = selected.as_ref().map(|path| {
                    std::path::Path::new(path)
                        .file_name()
                        .map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned())
                });
                let controls = div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(caption(name.unwrap_or_else(|| "None".to_owned()), cx))
                    .child(
                        Button::new(
                            SharedString::from(format!("{}-choose", option.id)),
                            "Choose",
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.choose_option_path(option, cx);
                        })),
                    )
                    .when(selected.is_some(), |row| {
                        row.child(
                            Button::new(
                                SharedString::from(format!("{}-clear", option.id)),
                                "Clear",
                            )
                            .on_click(cx.listener(
                                move |view, _, _, cx| {
                                    view.edit(cx, |c| c.set_engine_option(option.id, None));
                                },
                            )),
                        )
                    });
                any(setting_row(
                    option.label,
                    Some(option.help.into()),
                    controls,
                    cx,
                ))
            }
        }
    }

    fn choose_option_path(&mut self, option: &'static EngineOption, cx: &mut Context<Self>) {
        let folder = option.input == OptionInput::Folder;
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: Some(option.label.into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |view, cx| {
                let path = path.to_string_lossy().into_owned();
                view.edit(cx, |c| c.set_engine_option(option.id, Some(path)));
            });
        })
        .detach();
    }
}
