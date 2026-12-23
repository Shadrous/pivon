use super::*;

impl SettingsView {
    pub(super) fn workspace(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let d = self.draft.clone();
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
                "Shell OS sandbox",
                Some(SharedString::from(sandbox.summary)),
                badge(sandbox_tone, sandbox_badge, cx),
                cx,
            ))));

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
                Button::new(
                    SharedString::from(format!("settings-revoke-{grant_id}")),
                    "Revoke",
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    let gid = grant_id.clone();
                    view.app.update(cx, |s, cx| s.revoke_file_grant(gid, cx));
                })),
                cx,
            ));
        }
        out.push(any(grants_card));

        out
    }
}
