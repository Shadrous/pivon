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

        let mut out = vec![any(self.heading("Workspace", cx))];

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
            .child(detail_row(
                "Default workspace folder (General)",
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
            .child(detail_row(
                "Shell OS sandbox",
                Some(SharedString::from(sandbox.summary)),
                badge(sandbox_tone, sandbox_badge, cx),
                cx,
            ))));

        // Saved procedural workflows (`1.17`): list and delete.
        let workflows = self.app.read(cx).workflows.clone();
        let mut wf_card = card(cx).child(detail_row(
            "Saved workflows",
            Some(SharedString::from(if workflows.is_empty() {
                "No saved workflows yet. Repeated multi-step patterns are offered quietly after succeeding twice.".to_string()
            } else {
                format!(
                    "{} saved {}. Trigger with /wf <name> in the composer.",
                    workflows.len(),
                    if workflows.len() == 1 { "workflow" } else { "workflows" }
                )
            })),
            div(),
            cx,
        ));
        for wf in workflows {
            let wf_id = wf.id.clone();
            let title = format!("/wf {} — {}", wf.name, wf.title);
            let meta = format!("{} steps · verified {}×", wf.steps.len(), wf.verified_count);
            wf_card = wf_card.child(divider(cx)).child(detail_row(
                title,
                Some(SharedString::from(meta)),
                Button::new(SharedString::from(format!("delete-wf-{wf_id}")), "Delete").on_click(
                    cx.listener(move |view, _, _, cx| {
                        let wf_id = wf_id.clone();
                        let app = view.app.clone();
                        cx.spawn(async move |this, cx| {
                            let refreshed = crate::runtime::blocking(move || {
                                let _ = pivon_api::workflows::delete_workflow(&wf_id);
                                pivon_api::workflows::list_workflows().unwrap_or_default()
                            })
                            .await;
                            let _ = app.update(cx, |s, cx| {
                                s.workflows = refreshed;
                                cx.notify();
                            });
                            let _ = this.update(cx, |_, cx| cx.notify());
                        })
                        .detach();
                    }),
                ),
                cx,
            ));
        }
        out.push(any(wf_card));

        // Durable per-file read grants across projects & General.
        let app_state = self.app.read(cx);
        let grants = app_state.all_file_grants.clone();
        let project_names: std::collections::HashMap<String, String> = app_state
            .projects
            .iter()
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect();
        let mut grants_card = card(cx).child(detail_row(
            "Durable file grants",
            Some(SharedString::from(if grants.is_empty() {
                "No outside files granted yet. Drop any document or code file onto the composer to grant exact-file read-only access.".to_string()
            } else {
                format!(
                    "{} granted {} (exact-file read-only, persists across restarts).",
                    grants.len(),
                    if grants.len() == 1 { "file" } else { "files" }
                )
            })),
            div(),
            cx,
        ));
        for grant in grants {
            let grant_id = grant.id.clone();
            let scope_label = grant
                .project_id
                .as_deref()
                .and_then(|pid| project_names.get(pid))
                .cloned()
                .unwrap_or_else(|| "General".to_string());
            let file_name = std::path::Path::new(&grant.canonical_path)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| grant.canonical_path.clone());
            grants_card = grants_card.child(divider(cx)).child(detail_row(
                format!("{file_name} ({scope_label})"),
                Some(SharedString::from(grant.canonical_path)),
                Button::new(SharedString::from(format!("settings-revoke-{grant_id}")), "Revoke")
                    .on_click(cx.listener(move |view, _, _, cx| {
                        let gid = grant_id.clone();
                        view.app
                            .update(cx, |s, cx| s.revoke_file_grant(gid, cx));
                    })),
                cx,
            ));
        }
        out.push(any(grants_card));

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
