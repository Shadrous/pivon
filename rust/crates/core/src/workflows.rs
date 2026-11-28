//! Slash-command parsing (`/wf`, `/workflow`) and unified composer auto-suggest
//! palette data layer (`1.17`).

use pivon_memory::workflows::WorkflowRecord;
use serde::{Deserialize, Serialize};

/// Category badge shown on the right side of each composer auto-suggest row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PaletteKind {
    Command,
    Workflow,
    Skill,
    Attachment,
    Chat,
}

impl PaletteKind {
    pub fn badge(self) -> &'static str {
        match self {
            Self::Command => "Command",
            Self::Workflow => "Workflow",
            Self::Skill => "Skill",
            Self::Attachment => "File",
            Self::Chat => "Chat",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaletteItem {
    pub kind: PaletteKind,
    pub insert_text: String,
    pub title: String,
    pub description: String,
}

/// Parse an explicit `/wf <name> [rest]` or `/workflow <name> [rest]` prefix.
pub fn parse_workflow_command(input: &str) -> Option<(&str, &str)> {
    let trimmed = input.trim_start();
    let rest = trimmed
        .strip_prefix("/workflow")
        .or_else(|| trimmed.strip_prefix("/wf"))?;
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim_start();
    if rest.is_empty() {
        return Some(("", ""));
    }
    let mut parts = rest.splitn(2, char::is_whitespace);
    let name = parts.next().unwrap_or("");
    let remainder = parts.next().unwrap_or("").trim_start();
    Some((name, remainder))
}

/// Rank and filter unified composer auto-suggest items for a `/` or `@` query.
pub fn suggest_palette_items(
    query: &str,
    workflows: &[WorkflowRecord],
    skills: &[(String, String)],
    attachments: &[String],
    recent_chats: &[(String, String)],
    limit: usize,
) -> Vec<PaletteItem> {
    let q = query
        .trim()
        .trim_start_matches('/')
        .trim_start_matches('@')
        .to_ascii_lowercase();

    let mut candidates: Vec<(u8, PaletteItem)> = Vec::new();
    let mut push = |item: PaletteItem| {
        let title_l = item.title.to_ascii_lowercase();
        let desc_l = item.description.to_ascii_lowercase();
        let rank = if q.is_empty() {
            2
        } else if title_l.starts_with(&q) {
            0
        } else if title_l.contains(&q) {
            1
        } else if desc_l.contains(&q) {
            2
        } else {
            return;
        };
        candidates.push((rank, item));
    };

    // Built-in slash commands
    push(PaletteItem {
        kind: PaletteKind::Command,
        insert_text: "/wf ".into(),
        title: "/wf".into(),
        description: "Run or search saved procedural workflows".into(),
    });
    push(PaletteItem {
        kind: PaletteKind::Command,
        insert_text: "/workflow ".into(),
        title: "/workflow".into(),
        description: "Run or search saved procedural workflows".into(),
    });

    for wf in workflows {
        push(PaletteItem {
            kind: PaletteKind::Workflow,
            insert_text: format!("/wf {} ", wf.name),
            title: wf.name.clone(),
            description: wf.title.clone(),
        });
    }
    for (name, desc) in skills {
        push(PaletteItem {
            kind: PaletteKind::Skill,
            insert_text: format!("/{name} "),
            title: name.clone(),
            description: desc.clone(),
        });
    }
    for file in attachments {
        push(PaletteItem {
            kind: PaletteKind::Attachment,
            insert_text: format!("@{file} "),
            title: file.clone(),
            description: "Attached file in current context".into(),
        });
    }
    for (id, title) in recent_chats {
        push(PaletteItem {
            kind: PaletteKind::Chat,
            insert_text: format!("@chat:{id} "),
            title: title.clone(),
            description: "Reference another local chat".into(),
        });
    }

    candidates.sort_by(|a, b| {
        a.0.cmp(&b.0).then_with(|| {
            a.1.title
                .to_ascii_lowercase()
                .cmp(&b.1.title.to_ascii_lowercase())
        })
    });
    candidates
        .into_iter()
        .take(limit)
        .map(|(_, item)| item)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_wf_and_workflow_commands() {
        assert_eq!(
            parse_workflow_command("/wf rust-triage check auth"),
            Some(("rust-triage", "check auth"))
        );
        assert_eq!(
            parse_workflow_command("/workflow weekly"),
            Some(("weekly", ""))
        );
        assert_eq!(parse_workflow_command("/wf"), Some(("", "")));
        assert_eq!(parse_workflow_command("/wfoo bar"), None);
    }

    #[test]
    fn suggests_workflows_skills_files_and_chats_in_ranked_order() {
        let wf = WorkflowRecord {
            id: "1".into(),
            name: "rust-triage".into(),
            title: "Triage failing Rust tests".into(),
            triggers: vec![],
            steps: vec![],
            scope: "project".into(),
            verified_count: 3,
            embedding: None,
            embedding_model: None,
            created_at: 1,
            updated_at: 1,
        };
        let items = suggest_palette_items(
            "/rust",
            &[wf],
            &[("rust-lint".into(), "Run clippy checks".into())],
            &["rust_notes.md".into()],
            &[("c1".into(), "Rust architecture chat".into())],
            10,
        );
        assert_eq!(items.len(), 4);
        assert!(items.iter().any(|i| i.kind == PaletteKind::Skill));
        assert!(items.iter().any(|i| i.kind == PaletteKind::Workflow));
        assert!(items.iter().any(|i| i.kind == PaletteKind::Attachment));
        assert!(items.iter().any(|i| i.kind == PaletteKind::Chat));
    }
}
