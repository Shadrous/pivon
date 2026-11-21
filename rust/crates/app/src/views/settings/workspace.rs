use super::*;

impl SettingsView {
    pub(super) fn workspace(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let d = self.draft.clone();
        let effective = d.resolve_project_folder();
        let folder_label = effective.display().to_string();
        let is_custom = d
            .project_folder
            .as_ref()
            .is_some_and(|p| !p.as_os_str().is_empty());
        let sandbox = desktop::shell_sandbox_status();
        let sandbox_tone = if d.confine_tools && sandbox.available {
            Tone::Success
        } else {
            Tone::Caution
        };
        let sandbox_badge = if !d.confine_tools {
            "Confinement off"
        } else if sandbox.available {
            "OS sandbox active"
        } else {
            "Not sandboxed"
        };

        let mut out = vec![any(self.heading(
            "Workspace",
            "Choose the project folder that file, search, shell, and scheduled tools can access.",
            cx,
        ))];

        out.push(any(card(cx)
            .child(self.switch_row(
                "confine-tools",
                "Confine tools to project folder",
                "Blocks reads, writes, ripgrep searches, and shell commands outside the project folder, and always blocks secret files (.env*, .ssh, private keys, keychains).",
                d.confine_tools,
                |c, v| c.confine_tools = v,
                cx,
            ))
            .child(divider(cx))
            .child(setting_row(
                "Project folder",
                Some(SharedString::from(if is_custom {
                    folder_label
                } else {
                    format!("{folder_label} (default)")
                })),
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_2)
                    .child(
                        Button::new("choose-project-folder", "Choose folder")
                            .on_click(cx.listener(|view, _, _, cx| view.choose_project_folder(cx))),
                    )
                    .when(is_custom, |el| {
                        el.child(Button::new("reset-project-folder", "Use default").on_click(
                            cx.listener(|view, _, _, cx| {
                                view.edit(cx, |c| c.project_folder = None);
                            }),
                        ))
                    }),
                cx,
            ))
            .child(divider(cx))
            .child(setting_row(
                "Shell OS sandbox",
                Some(SharedString::from(sandbox.summary)),
                badge(sandbox_tone, sandbox_badge, cx),
                cx,
            ))));

        out
    }

    pub(super) fn choose_project_folder(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose project folder".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |view, cx| {
                view.edit(cx, |c| c.project_folder = Some(path));
            });
        })
        .detach();
    }
}
