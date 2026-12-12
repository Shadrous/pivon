//! M4: Source-Backed Provenance Lookup & User-Controlled Handoff Brief.
//!
//! Assembles a compact, editable Markdown Handoff Brief deterministically from
//! SQLite branch messages and M0's structured [`ToolOutcomeStatus`] contract
//! (zero LLM calls, zero automatic network upload).
//!
//! Deletion scope: forgetting a turn is a logical deletion of that turn's
//! linked records (the message row's text-bearing fields, its paired tool
//! rows, linked memories, summaries and search index entries). It does not
//! claim erasure of independent paraphrases elsewhere, backups, previously
//! exported files, or forensic disk residue. Scrubbed rows are filtered out
//! here before any text is assembled, so a legacy row whose fields were
//! never NULLed still contributes nothing to a brief or provenance detail.

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use pivon_core::engine::ToolCall;
use pivon_memory::metadata::{MessageRecord, ToolOutcomeStatus};
use pivon_memory::SourceEvidence;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

/// Full provenance record for a clicked conversation-history provenance chip.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MessageProvenanceDetail {
    pub message_id: String,
    pub session_id: String,
    pub turn_index: usize,
    pub role: String,
    pub created_at: u64,
    pub content: Option<String>,
    pub scrubbed: bool,
    pub total_branch_turns: usize,
}

/// One user-checkable excerpt in a Handoff Brief draft.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HandoffExcerpt {
    pub id: String,
    pub label: String,
    pub role: String,
    pub created_at: u64,
    pub text: String,
    pub selected: bool,
}

/// Deterministic Handoff Brief assembled from one session branch.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HandoffBriefDraft {
    pub session_id: String,
    pub session_title: String,
    pub goal: String,
    /// Strictly populated from `VerifiedSuccess` tool outcomes & source-backed
    /// citations—never `Unverified`, `PendingReview`, `Denied`, `Failed`, or `Cancelled`.
    pub verified_facts: Vec<String>,
    /// User-checkable conversation excerpts (redacted/unchecked excluded from export).
    pub excerpts: Vec<HandoffExcerpt>,
    /// Verified completed actions from the session.
    pub completed_steps: Vec<String>,
    /// Explicit non-completed actions (`Denied`, `Failed`, `Cancelled`, `PendingReview`, `Unverified`).
    pub non_completed_steps: Vec<String>,
    /// Open or unresolved questions needing follow-up.
    pub unresolved_questions: Vec<String>,
}

fn format_utc(unix_secs: u64) -> String {
    DateTime::<Utc>::from_timestamp(unix_secs as i64, 0)
        .map(|dt| dt.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|| format!("ts:{unix_secs}"))
}

fn summarize_call(name: &str, args_raw: &str) -> String {
    let args: Value = serde_json::from_str(args_raw).unwrap_or(Value::Null);
    let target = args
        .get("path")
        .or_else(|| args.get("query"))
        .or_else(|| args.get("command"))
        .or_else(|| args.get("action"))
        .or_else(|| args.get("description"))
        .and_then(Value::as_str)
        .map(|s| {
            let trimmed = s.trim();
            if trimmed.chars().count() > 80 {
                let mut out: String = trimmed.chars().take(80).collect();
                out.push('…');
                out
            } else {
                trimmed.to_string()
            }
        });
    match target {
        Some(t) if !t.is_empty() => format!("`{name}` ({t})"),
        _ => format!("`{name}`"),
    }
}

/// Pure deterministic builder from a slice of branch messages (easily unit-tested
/// without touching global API state). Scrubbed rows are excluded before any
/// goal, fact, step, question or excerpt text is assembled from them.
fn build_handoff_brief_from_messages(
    session_id: &str,
    session_title: &str,
    messages: &[MessageRecord],
) -> HandoffBriefDraft {
    // Filter scrubbed rows before assembling any text from them. A legacy
    // scrubbed row may still carry populated content, tool calls, sources
    // and outcomes; the flag alone must exclude it, not DB NULLing alone.
    // Original branch indices are kept for excerpt labels.
    let live_messages: Vec<(usize, &MessageRecord)> = messages
        .iter()
        .enumerate()
        .filter(|(_, message)| !message.scrubbed)
        .collect();
    let mut outcomes_by_call_id: HashMap<&str, (ToolOutcomeStatus, &str, Vec<SourceEvidence>)> =
        HashMap::new();
    for (_, rec) in &live_messages {
        if rec.role == "tool" {
            if let Some(call_id) = rec.tool_call_id.as_deref() {
                let sources: Vec<SourceEvidence> = rec
                    .sources_json
                    .as_deref()
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_default();
                outcomes_by_call_id.insert(
                    call_id,
                    (
                        rec.tool_outcome.unwrap_or(ToolOutcomeStatus::Unverified),
                        rec.content.as_deref().unwrap_or(""),
                        sources,
                    ),
                );
            }
        }
    }

    // Evidence identities from live VERIFIED tool records only, keyed by
    // URL. Assistant citations resolve against these records; a citation
    // whose record is deleted (scrubbed), unverified, or from an unrelated
    // invocation never matches here.
    let mut verified_sources_by_url: HashMap<String, Vec<SourceEvidence>> = HashMap::new();
    for (outcome, _output, sources) in outcomes_by_call_id.values() {
        if *outcome == ToolOutcomeStatus::VerifiedSuccess {
            for source in sources {
                let url = source.url.trim().to_string();
                if !url.is_empty() {
                    verified_sources_by_url
                        .entry(url)
                        .or_default()
                        .push(source.clone());
                }
            }
        }
    }

    let user_turns: Vec<(usize, &MessageRecord)> = live_messages
        .iter()
        .copied()
        .filter(|(_, m)| {
            m.role == "user" && m.content.as_deref().is_some_and(|c| !c.trim().is_empty())
        })
        .collect();

    let goal = match (user_turns.first(), user_turns.last()) {
        (Some((_, first)), Some((_, last))) if first.id != last.id => {
            let f = first.content.as_deref().unwrap_or("").trim();
            let l = last.content.as_deref().unwrap_or("").trim();
            format!("{f}\n\nLatest follow-up: {l}")
        }
        (Some((_, first)), _) => first.content.as_deref().unwrap_or("").trim().to_string(),
        _ => "No user goal recorded yet.".to_string(),
    };

    let mut verified_facts_set: BTreeSet<String> = BTreeSet::new();
    let mut completed_steps: Vec<String> = Vec::new();
    let mut non_completed_steps: Vec<String> = Vec::new();
    let mut unresolved_questions: Vec<String> = Vec::new();

    for (_, rec) in &live_messages {
        if rec.role != "assistant" {
            continue;
        }
        if let Some(raw) = rec.tool_calls_json.as_deref() {
            if let Ok(calls) = serde_json::from_str::<Vec<ToolCall>>(raw) {
                for call in calls {
                    let label = summarize_call(&call.function.name, &call.function.arguments);
                    let (outcome, _output, sources) = outcomes_by_call_id
                        .get(call.id.as_str())
                        .cloned()
                        .unwrap_or((ToolOutcomeStatus::Unverified, "", Vec::new()));
                    match outcome {
                        ToolOutcomeStatus::VerifiedSuccess => {
                            completed_steps.push(format!("Verified: {label}"));
                            verified_facts_set.insert(format!("Completed {label}"));
                            for src in sources {
                                let title = src.title.trim();
                                let url = src.url.trim();
                                if !title.is_empty() && !url.is_empty() {
                                    verified_facts_set.insert(format!("Source: [{title}]({url})"));
                                }
                            }
                        }
                        ToolOutcomeStatus::PendingReview => {
                            non_completed_steps
                                .push(format!("Pending review (not yet saved): {label}"));
                            unresolved_questions.push(format!("Pending user review for {label}."));
                        }
                        ToolOutcomeStatus::Denied => {
                            non_completed_steps
                                .push(format!("Denied / blocked by policy or user: {label}"));
                        }
                        ToolOutcomeStatus::Failed => {
                            non_completed_steps.push(format!("Failed: {label}"));
                            unresolved_questions.push(format!("Investigate failure in {label}."));
                        }
                        ToolOutcomeStatus::Cancelled => {
                            non_completed_steps
                                .push(format!("Cancelled before completion: {label}"));
                        }
                        ToolOutcomeStatus::Unverified => {
                            non_completed_steps
                                .push(format!("Unverified (legacy record): {label}"));
                        }
                    }
                }
            }
        }
        // Direct assistant source citations are never promoted on the
        // assistant's say-so. A citation joins verified facts only when it
        // matches a live VERIFIED tool record on URL and title, and on
        // source_id whenever the assistant citation carries one. Anything
        // else stays visible as an explicitly unverified reference.
        if let Some(raw_sources) = rec.sources_json.as_deref() {
            if let Ok(sources) = serde_json::from_str::<Vec<SourceEvidence>>(raw_sources) {
                for src in sources {
                    let title = src.title.trim();
                    let url = src.url.trim();
                    if title.is_empty() || url.is_empty() {
                        continue;
                    }
                    let source_id = src.source_id.trim();
                    let matches_verified = verified_sources_by_url
                        .get(url)
                        .is_some_and(|candidates| {
                            candidates.iter().any(|candidate| {
                                candidate.title.trim() == title
                                    && (source_id.is_empty()
                                        || candidate.source_id.trim() == source_id)
                            })
                        });
                    if matches_verified {
                        verified_facts_set.insert(format!("Source: [{title}]({url})"));
                    } else {
                        unresolved_questions
                            .push(format!("Unverified source reference: [{title}]({url})"));
                    }
                }
            }
        }
    }

    // Build user-checkable excerpts from non-scrubbed user & assistant prose turns
    // (latest 8 turns checked by default = false for privacy until user checks,
    // except the latest 2 turns checked by default for immediate utility).
    let prose_turns: Vec<(usize, &MessageRecord)> = live_messages
        .iter()
        .copied()
        .filter(|(_, m)| {
            matches!(m.role.as_str(), "user" | "assistant")
                && m.content.as_deref().is_some_and(|c| !c.trim().is_empty())
        })
        .collect();
    let total_prose = prose_turns.len();
    let mut excerpts = Vec::new();
    for (pos, (turn_idx, rec)) in prose_turns.iter().enumerate() {
        let text = rec.content.as_deref().unwrap_or("").trim();
        let clipped: String = if text.chars().count() > 400 {
            let mut s: String = text.chars().take(400).collect();
            s.push('…');
            s
        } else {
            text.to_string()
        };
        let selected = total_prose.saturating_sub(pos) <= 2;
        excerpts.push(HandoffExcerpt {
            id: rec.id.clone(),
            label: format!(
                "Turn #{} ({}, {})",
                turn_idx + 1,
                rec.role,
                format_utc(rec.created_at)
            ),
            role: rec.role.clone(),
            created_at: rec.created_at,
            text: clipped,
            selected,
        });
    }

    if let Some((_, last_user)) = user_turns.last() {
        let text = last_user.content.as_deref().unwrap_or("").trim();
        if text.contains('?') {
            unresolved_questions.push(format!("Latest user question: {text}"));
        }
    }

    HandoffBriefDraft {
        session_id: session_id.to_string(),
        session_title: session_title.to_string(),
        goal,
        verified_facts: verified_facts_set.into_iter().collect(),
        excerpts,
        completed_steps,
        non_completed_steps,
        unresolved_questions,
    }
}

/// Render a [`HandoffBriefDraft`] into clean, editable Markdown ready for
/// Copy / Export (zero automatic network upload).
pub fn render_handoff_markdown(draft: &HandoffBriefDraft) -> String {
    let mut out = String::new();
    out.push_str(&format!("# Handoff Brief: {}\n\n", draft.session_title));

    out.push_str("## Goal\n");
    out.push_str(draft.goal.trim());
    out.push_str("\n\n");

    out.push_str("## Verified Facts\n");
    if draft.verified_facts.is_empty() {
        out.push_str("- *(No verified tool outcomes or citations recorded yet.)*\n");
    } else {
        for fact in &draft.verified_facts {
            out.push_str(&format!("- {fact}\n"));
        }
    }
    out.push('\n');

    out.push_str("## Selected Excerpts\n");
    let selected: Vec<&HandoffExcerpt> = draft.excerpts.iter().filter(|e| e.selected).collect();
    if selected.is_empty() {
        out.push_str("- *(No excerpts selected.)*\n");
    } else {
        for ex in selected {
            out.push_str(&format!("### {}\n{}\n\n", ex.label, ex.text));
        }
    }
    if !draft.excerpts.iter().any(|e| e.selected) {
        out.push('\n');
    }

    out.push_str("## Steps Already Tried\n");
    if draft.completed_steps.is_empty() && draft.non_completed_steps.is_empty() {
        out.push_str("- *(No tool actions recorded in this session.)*\n");
    } else {
        for step in &draft.completed_steps {
            out.push_str(&format!("- {step}\n"));
        }
        for step in &draft.non_completed_steps {
            out.push_str(&format!("- {step}\n"));
        }
    }
    out.push('\n');

    out.push_str("## Unresolved Questions\n");
    if draft.unresolved_questions.is_empty() {
        out.push_str("- *(Add any open questions or decisions needed before sharing.)*\n");
    } else {
        for q in &draft.unresolved_questions {
            out.push_str(&format!("- {q}\n"));
        }
    }

    out
}

/// Extract any user-edited `### <label>` excerpt bodies from the
/// `## Selected Excerpts` section of `current_markdown` and persist them back
/// into `draft.excerpts[*].text`.
///
/// Calling this before toggling an excerpt off guarantees that manual
/// redactions made inside an excerpt survive unchecking and later re-checking
/// that same excerpt.
pub fn capture_handoff_excerpt_edits(current_markdown: &str, draft: &mut HandoffBriefDraft) {
    const HEADER: &str = "## Selected Excerpts";
    let lines: Vec<&str> = current_markdown.lines().collect();
    let Some(start) = lines.iter().position(|line| line.trim() == HEADER) else {
        return;
    };
    let end = lines[start + 1..]
        .iter()
        .position(|line| line.starts_with("## "))
        .map(|rel| start + 1 + rel)
        .unwrap_or(lines.len());
    let existing_section_lines = &lines[start + 1..end];

    let mut edited_bodies: HashMap<String, String> = HashMap::new();
    let mut current_label: Option<String> = None;
    let mut current_body: Vec<&str> = Vec::new();
    for line in existing_section_lines {
        if let Some(label) = line.strip_prefix("### ") {
            if let Some(prev) = current_label.take() {
                edited_bodies.insert(prev, current_body.join("\n").trim().to_string());
                current_body.clear();
            }
            current_label = Some(label.trim().to_string());
        } else if current_label.is_some() {
            current_body.push(line);
        }
    }
    if let Some(prev) = current_label {
        edited_bodies.insert(prev, current_body.join("\n").trim().to_string());
    }

    for ex in &mut draft.excerpts {
        if let Some(edited) = edited_bodies.get(&ex.label) {
            ex.text = edited.clone();
        }
    }
}

/// Update only the `## Selected Excerpts` section of an edited Handoff Brief
/// Markdown buffer when the user toggles excerpt checkboxes.
///
/// All manual edits and redactions outside `## Selected Excerpts` (Goal,
/// Verified Facts, Steps Already Tried, Unresolved Questions, custom sections)
/// as well as manual edits inside excerpt blocks (including excerpts that are
/// unchecked and later re-checked) are preserved verbatim.
pub fn sync_handoff_markdown_excerpts(
    current_markdown: &str,
    draft: &mut HandoffBriefDraft,
) -> String {
    capture_handoff_excerpt_edits(current_markdown, draft);

    const HEADER: &str = "## Selected Excerpts";
    let lines: Vec<&str> = current_markdown.lines().collect();

    let header_idx = lines.iter().position(|line| line.trim() == HEADER);
    let (prefix, suffix) = match header_idx {
        Some(start) => {
            let end = lines[start + 1..]
                .iter()
                .position(|line| line.starts_with("## "))
                .map(|rel| start + 1 + rel)
                .unwrap_or(lines.len());
            let prefix = lines[..start].join("\n");
            let suffix = lines[end..].join("\n");
            (prefix, suffix)
        }
        None => {
            // User removed the heading; preserve their entire document and only
            // append newly selected excerpts if any are checked.
            let selected: Vec<&HandoffExcerpt> =
                draft.excerpts.iter().filter(|e| e.selected).collect();
            if selected.is_empty() {
                return current_markdown.to_string();
            }
            let mut out = current_markdown.trim_end().to_string();
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(HEADER);
            out.push('\n');
            for ex in selected {
                out.push_str(&format!("### {}\n{}\n\n", ex.label, ex.text));
            }
            return out;
        }
    };

    let mut rebuilt_section = String::new();
    rebuilt_section.push_str(HEADER);
    rebuilt_section.push('\n');
    let selected: Vec<&HandoffExcerpt> = draft.excerpts.iter().filter(|e| e.selected).collect();
    if selected.is_empty() {
        rebuilt_section.push_str("- *(No excerpts selected.)*\n");
    } else {
        for (idx, ex) in selected.iter().enumerate() {
            rebuilt_section.push_str(&format!("### {}\n{}", ex.label, ex.text));
            if idx + 1 < selected.len() {
                rebuilt_section.push_str("\n\n");
            } else {
                rebuilt_section.push('\n');
            }
        }
    }

    let mut out = String::new();
    if !prefix.is_empty() {
        out.push_str(prefix.trim_end());
        out.push_str("\n\n");
    }
    out.push_str(&rebuilt_section);
    if !suffix.is_empty() {
        out.push('\n');
        out.push_str(&suffix);
        if current_markdown.ends_with('\n') && !out.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

/// Assemble a [`HandoffBriefDraft`] for `session_id` (or the active session)
/// from the configured SQLite store.
pub fn build_handoff_brief(session_id: Option<String>) -> Result<HandoffBriefDraft> {
    let runtime = crate::chat::get_runtime_services()?;
    let store = runtime.metadata_store();
    let cm = crate::chat::context_manager()?;
    let (sid, leaf_id) = {
        let guard = cm
            .lock()
            .map_err(|_| anyhow::anyhow!("context manager lock poisoned"))?;
        let sid = match session_id {
            Some(id) => id,
            None => guard
                .active_session_id()
                .ok_or_else(|| anyhow::anyhow!("no active session"))?,
        };
        let leaf = if guard.active_session_id().as_deref() == Some(sid.as_str()) {
            guard.get_active_leaf()
        } else {
            None
        };
        (sid, leaf)
    };

    let session = store
        .get_session(&sid)?
        .ok_or_else(|| anyhow::anyhow!("session '{sid}' not found"))?;
    let messages = store.get_branch_messages(&sid, leaf_id.as_deref())?;
    Ok(build_handoff_brief_from_messages(
        &session.id,
        &session.title,
        &messages,
    ))
}

/// Look up provenance details for a specific message inside `session_id`
/// (used when clicking a conversation-history provenance chip in the UI).
pub fn get_message_provenance(
    session_id: String,
    message_id: String,
) -> Result<Option<MessageProvenanceDetail>> {
    let runtime = crate::chat::get_runtime_services()?;
    let store = runtime.metadata_store();
    let cm = crate::chat::context_manager()?;
    let leaf_id = {
        let guard = cm
            .lock()
            .map_err(|_| anyhow::anyhow!("context manager lock poisoned"))?;
        if guard.active_session_id().as_deref() == Some(session_id.as_str()) {
            guard.get_active_leaf()
        } else {
            None
        }
    };
    let branch = store.get_branch_messages(&session_id, leaf_id.as_deref())?;
    let total = branch.len();
    for (idx, msg) in branch.iter().enumerate() {
        if msg.id == message_id {
            let scrubbed = msg.scrubbed;
            return Ok(Some(MessageProvenanceDetail {
                message_id: msg.id.clone(),
                session_id: msg.session_id.clone(),
                turn_index: idx + 1,
                role: msg.role.clone(),
                created_at: msg.created_at,
                // Never surface a scrubbed row's text, even if a legacy row
                // still carries populated content.
                content: if scrubbed { None } else { msg.content.clone() },
                scrubbed,
                total_branch_turns: total,
            }));
        }
    }
    Ok(None)
}

/// Export an edited Handoff Brief Markdown file to the user's Desktop.
pub fn export_handoff_brief_to_desktop(session_title: &str, markdown: &str) -> Result<PathBuf> {
    let desktop = crate::export::resolve_desktop_dir();
    std::fs::create_dir_all(&desktop)
        .with_context(|| format!("failed to access Desktop at {}", desktop.display()))?;
    let slug: String = session_title
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .chars()
        .take(40)
        .collect();
    let slug = if slug.is_empty() {
        "session".to_string()
    } else {
        slug
    };
    let stamp = Utc::now().format("%Y%m%d-%H%M%S");
    let path = desktop.join(format!("pivon-handoff-{slug}-{stamp}.md"));
    std::fs::write(&path, markdown)
        .with_context(|| format!("failed to write Handoff Brief to {}", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pivon_core::engine::FunctionCall;

    fn msg(
        id: &str,
        role: &str,
        content: Option<&str>,
        tool_call_id: Option<&str>,
        tool_calls: Option<Vec<ToolCall>>,
        tool_outcome: Option<ToolOutcomeStatus>,
    ) -> MessageRecord {
        MessageRecord {
            id: id.to_string(),
            session_id: "s1".to_string(),
            parent_message_id: None,
            role: role.to_string(),
            content: content.map(str::to_string),
            name: None,
            tool_call_id: tool_call_id.map(str::to_string),
            tool_calls_json: tool_calls.map(|c| serde_json::to_string(&c).unwrap()),
            sources_json: None,
            attachments_json: None,
            tool_outcome,
            scrubbed: false,
            token_count: 10,
            created_at: 1_730_000_000,
        }
    }

    fn call(id: &str, name: &str, args: &str) -> ToolCall {
        ToolCall {
            id: id.to_string(),
            call_type: "function".to_string(),
            function: FunctionCall {
                name: name.to_string(),
                arguments: args.to_string(),
            },
        }
    }

    #[test]
    fn handoff_brief_respects_outcome_contract_and_excludes_scrubbed_turns() {
        let messages = vec![
            msg(
                "u1",
                "user",
                Some("Audit notes and update config.toml?"),
                None,
                None,
                None,
            ),
            msg("u_scrubbed", "user", None, None, None, None), // Forgotten turn!
            msg(
                "a1",
                "assistant",
                None,
                None,
                Some(vec![
                    call("c1", "write_file", r#"{"path":"notes/summary.md"}"#),
                    call("c2", "write_file", r#"{"path":"config.toml"}"#),
                    call("c3", "shell_exec", r#"{"command":"cargo test"}"#),
                    call("c4", "memory", r#"{"action":"remember"}"#),
                    call("c5", "read_file", r#"{"path":"legacy.txt"}"#),
                ]),
                None,
            ),
            msg(
                "t1",
                "tool",
                Some("ok"),
                Some("c1"),
                None,
                Some(ToolOutcomeStatus::VerifiedSuccess),
            ),
            msg(
                "t2",
                "tool",
                Some("denied"),
                Some("c2"),
                None,
                Some(ToolOutcomeStatus::Denied),
            ),
            msg(
                "t3",
                "tool",
                Some("exit 1"),
                Some("c3"),
                None,
                Some(ToolOutcomeStatus::Failed),
            ),
            msg(
                "t4",
                "tool",
                Some("candidate"),
                Some("c4"),
                None,
                Some(ToolOutcomeStatus::PendingReview),
            ),
            msg("t5", "tool", Some("legacy"), Some("c5"), None, None), // Unverified legacy
            msg(
                "a2",
                "assistant",
                Some("Saved notes/summary.md; config.toml was denied."),
                None,
                None,
                None,
            ),
        ];

        let mut draft = build_handoff_brief_from_messages("s1", "Config Audit", &messages);
        // Verified facts MUST contain ONLY c1 (notes/summary.md), never denied/failed/pending/legacy.
        assert_eq!(draft.verified_facts.len(), 1);
        assert!(draft.verified_facts[0].contains("notes/summary.md"));
        assert!(!draft
            .verified_facts
            .iter()
            .any(|f| f.contains("config.toml")));
        assert!(!draft
            .verified_facts
            .iter()
            .any(|f| f.contains("cargo test")));
        assert!(!draft
            .verified_facts
            .iter()
            .any(|f| f.contains("legacy.txt")));

        // Non-completed steps must truthfully report Denied, Failed, PendingReview, and Unverified.
        assert_eq!(draft.non_completed_steps.len(), 4);
        assert!(draft
            .non_completed_steps
            .iter()
            .any(|s| s.contains("Denied") && s.contains("config.toml")));
        assert!(draft
            .non_completed_steps
            .iter()
            .any(|s| s.contains("Failed") && s.contains("cargo test")));
        assert!(draft
            .non_completed_steps
            .iter()
            .any(|s| s.contains("Pending review")));
        assert!(draft
            .non_completed_steps
            .iter()
            .any(|s| s.contains("Unverified")));

        // Scrubbed turn must never appear in excerpts.
        assert!(!draft.excerpts.iter().any(|e| e.id == "u_scrubbed"));

        // Toggling all excerpts off excludes them from rendered Markdown.
        for ex in &mut draft.excerpts {
            ex.selected = false;
        }
        let md = render_handoff_markdown(&draft);
        assert!(md.contains("# Handoff Brief: Config Audit"));
        assert!(md.contains("## Verified Facts"));
        assert!(md.contains("notes/summary.md"));
        assert!(md.contains("*(No excerpts selected.)*"));
        assert!(md.contains("## Unresolved Questions"));
    }

    #[test]
    fn handoff_redactions_survive_excerpt_toggles_in_clipboard_and_export() {
        let messages = vec![
            msg(
                "u1",
                "user",
                Some("Fix auth bug. Internal token REDACT_ME_GOAL_999 must not leave device."),
                None,
                None,
                None,
            ),
            msg(
                "a1",
                "assistant",
                Some("Checked logs. Customer email REDACT_ME_EXCERPT_888 found in trace."),
                None,
                None,
                None,
            ),
            msg(
                "u2",
                "user",
                Some("Can you summarize next steps?"),
                None,
                None,
                None,
            ),
        ];

        let mut draft = build_handoff_brief_from_messages("s1", "Auth Audit", &messages);
        let initial_md = render_handoff_markdown(&draft);
        assert!(initial_md.contains("REDACT_ME_GOAL_999"));
        assert!(initial_md.contains("REDACT_ME_EXCERPT_888"));

        // User manually redacts both sensitive sentences in the Markdown editor.
        let edited_md = initial_md
            .replace(
                "Internal token REDACT_ME_GOAL_999 must not leave device.",
                "[redacted]",
            )
            .replace(
                "Customer email REDACT_ME_EXCERPT_888 found in trace.",
                "[redacted email]",
            );

        // User toggles u2 excerpt OFF, then back ON (leaving u1 unchecked).
        draft.excerpts[2].selected = false;
        let after_toggle_1 = sync_handoff_markdown_excerpts(&edited_md, &mut draft);
        draft.excerpts[2].selected = true;
        let after_toggle_2 = sync_handoff_markdown_excerpts(&after_toggle_1, &mut draft);

        // Now reproduce the exact bug: uncheck the SAME edited excerpt (a1),
        // then check it again. The redacted sentence must NEVER return.
        draft.excerpts[1].selected = false;
        let after_uncheck_edited = sync_handoff_markdown_excerpts(&after_toggle_2, &mut draft);
        assert!(!after_uncheck_edited.contains("### Turn #2"));
        draft.excerpts[1].selected = true;
        let final_md = sync_handoff_markdown_excerpts(&after_uncheck_edited, &mut draft);

        // Clipboard string (`final_md`) must preserve BOTH manual redactions across toggles.
        assert!(
            !final_md.contains("REDACT_ME_GOAL_999"),
            "goal redaction lost:\n{final_md}"
        );
        assert!(
            !final_md.contains("REDACT_ME_EXCERPT_888"),
            "excerpt redaction lost after uncheck+recheck:\n{final_md}"
        );
        assert!(final_md.contains("[redacted]"));
        assert!(final_md.contains("[redacted email]"));
        assert!(!after_toggle_1.contains("### Turn #3"));
        assert!(final_md.contains("### Turn #2"));
        assert!(final_md.contains("### Turn #3"));

        // Exported `.md` file must also omit the redacted sentences.
        let tmp = std::env::temp_dir().join(format!(
            "pivon_handoff_redaction_{}.md",
            uuid::Uuid::new_v4()
        ));
        std::fs::write(&tmp, &final_md).unwrap();
        let exported = std::fs::read_to_string(&tmp).unwrap();
        let _ = std::fs::remove_file(&tmp);
        assert!(!exported.contains("REDACT_ME_GOAL_999"));
        assert!(!exported.contains("REDACT_ME_EXCERPT_888"));
        assert!(exported.contains("[redacted]"));
    }

    #[test]
    fn p1_fixture_scrubbed_rows_absent_from_handoff_brief_sibling_and_adjacent_remain() {
        const MARKER: &str = "P1_DELETED_MARKER_7F3A9C";
        let marker_source = serde_json::to_string(&vec![SourceEvidence {
            source_id: "history:p1-malformed-assistant".to_string(),
            url: "pivon://history/p1-session/p1-malformed-assistant".to_string(),
            title: format!("Turn #{MARKER}"),
            snippet: format!("Calling writer for {MARKER}"),
            domain: "conversation-history".to_string(),
            provider: "episodic_recall".to_string(),
            relevance_score: 1.0,
            rank_score: 1.0,
            domain_prior_score: 1.0,
            legacy_rating_count: 0,
            domain_preference: None,
            preference_available: false,
        }])
        .unwrap();

        // Legacy scrubbed rows: populated content, tool calls, sources and
        // outcomes remain on the row; only the scrubbed flag marks deletion.
        let mut deleted_user = msg(
            "p1-deleted-user",
            "user",
            Some(&format!("the code is {MARKER}")),
            None,
            None,
            None,
        );
        deleted_user.session_id = "p1-session".to_string();
        deleted_user.scrubbed = true;

        let malformed_call = call(
            "p1-call-1",
            "write_file",
            &format!(r#"{{"path":"{MARKER}.txt"}}"#),
        );
        let mut malformed_assistant = msg(
            "p1-malformed-assistant",
            "assistant",
            Some(&format!("Calling writer for {MARKER}")),
            None,
            Some(vec![malformed_call]),
            None,
        );
        malformed_assistant.session_id = "p1-session".to_string();
        malformed_assistant.scrubbed = true;
        malformed_assistant.sources_json = Some(marker_source.clone());

        let mut malformed_tool_1 = msg(
            "p1-malformed-tool-1",
            "tool",
            Some(&format!("Wrote {MARKER} to note.txt")),
            Some("p1-call-1"),
            None,
            Some(ToolOutcomeStatus::VerifiedSuccess),
        );
        malformed_tool_1.session_id = "p1-session".to_string();
        malformed_tool_1.scrubbed = true;
        malformed_tool_1.sources_json = Some(marker_source);

        let mut malformed_tool_2 = msg(
            "p1-malformed-tool-2",
            "tool",
            Some(&format!("shell echoed {MARKER}")),
            Some("p1-call-2"),
            None,
            Some(ToolOutcomeStatus::VerifiedSuccess),
        );
        malformed_tool_2.session_id = "p1-session".to_string();
        malformed_tool_2.scrubbed = true;

        let sibling_call = call(
            "p1-sibling-call",
            "write_file",
            r#"{"path":"sibling.txt"}"#,
        );
        let mut sibling_assistant = msg(
            "p1-sibling-assistant",
            "assistant",
            Some("sibling calling"),
            None,
            Some(vec![sibling_call]),
            None,
        );
        sibling_assistant.session_id = "p1-session".to_string();
        let mut sibling_tool = msg(
            "p1-sibling-tool",
            "tool",
            Some("Sibling wrote independently"),
            Some("p1-sibling-call"),
            None,
            Some(ToolOutcomeStatus::VerifiedSuccess),
        );
        sibling_tool.session_id = "p1-session".to_string();

        let mut root = msg("p1-root", "user", Some("root context"), None, None, None);
        root.session_id = "p1-session".to_string();
        let mut adjacent = msg(
            "p1-adjacent-assistant",
            "assistant",
            Some("valid adjacent turn"),
            None,
            None,
            None,
        );
        adjacent.session_id = "p1-session".to_string();
        let mut followup = msg(
            "p1-followup-assistant",
            "assistant",
            Some("done"),
            None,
            None,
            None,
        );
        followup.session_id = "p1-session".to_string();
        let mut sibling_user = msg(
            "p1-sibling-user",
            "user",
            Some("sibling request"),
            None,
            None,
            None,
        );
        sibling_user.session_id = "p1-session".to_string();

        let messages = vec![
            root,
            deleted_user,
            adjacent,
            malformed_assistant,
            malformed_tool_1,
            malformed_tool_2,
            followup,
            sibling_user,
            sibling_assistant,
            sibling_tool,
        ];
        let draft = build_handoff_brief_from_messages("p1-session", "P1 Snapshot", &messages);
        let md = render_handoff_markdown(&draft);

        assert!(!md.contains(MARKER), "handoff leaked scrubbed marker:\n{md}");
        assert!(!draft.goal.contains(MARKER), "goal leaked scrubbed marker");
        assert!(
            draft
                .verified_facts
                .iter()
                .all(|fact| !fact.contains(MARKER)),
            "verified facts leaked scrubbed marker: {:?}",
            draft.verified_facts
        );
        assert!(
            draft
                .completed_steps
                .iter()
                .all(|step| !step.contains(MARKER))
                && draft
                    .non_completed_steps
                    .iter()
                    .all(|step| !step.contains(MARKER)),
            "steps leaked scrubbed marker"
        );
        for id in [
            "p1-root",
            "p1-adjacent-assistant",
            "p1-sibling-user",
            "p1-followup-assistant",
            "p1-sibling-assistant",
        ] {
            assert!(
                draft.excerpts.iter().any(|excerpt| excerpt.id == id),
                "retained excerpt {id} missing"
            );
        }
        for id in ["p1-deleted-user", "p1-malformed-assistant"] {
            assert!(
                !draft.excerpts.iter().any(|excerpt| excerpt.id == id),
                "scrubbed excerpt {id} present"
            );
        }
        assert!(
            draft
                .excerpts
                .iter()
                .any(|excerpt| excerpt.text == "valid adjacent turn"),
            "adjacent turn retained"
        );
        assert!(
            draft
                .verified_facts
                .iter()
                .any(|fact| fact.contains("sibling.txt")),
            "sibling verified fact retained: {:?}",
            draft.verified_facts
        );
        assert!(md.contains("sibling request"), "sibling control retained");
    }

    #[test]
    fn p3_handoff_promotes_only_citations_matching_verified_tool_records() {
        fn src(id: &str, url: &str, title: &str) -> SourceEvidence {
            SourceEvidence {
                source_id: id.to_string(),
                url: url.to_string(),
                title: title.to_string(),
                snippet: "snippet".to_string(),
                domain: "example.test".to_string(),
                provider: "fixture".to_string(),
                relevance_score: 1.0,
                rank_score: 1.0,
                domain_prior_score: 1.0,
                legacy_rating_count: 0,
                domain_preference: None,
                preference_available: false,
            }
        }
        let hit = src("src-hit", "https://example.test/hit", "Hit Title");
        let partial = src("src-partial", "https://example.test/partial", "Partial Title");
        let deleted = src("src-deleted", "https://example.test/deleted", "Deleted Title");
        let ghost = src("src-ghost", "https://example.test/ghost", "Ghost Title");
        let wrong_id = src("src-wrong", "https://example.test/hit", "Hit Title");
        fn with_sources(mut record: MessageRecord, sources: &[SourceEvidence]) -> MessageRecord {
            record.sources_json = Some(serde_json::to_string(sources).unwrap());
            record
        }
        let mut deleted_tool = with_sources(
            msg(
                "t-deleted",
                "tool",
                Some("wrote deleted.txt"),
                Some("c-p3-deleted"),
                None,
                Some(ToolOutcomeStatus::VerifiedSuccess),
            ),
            std::slice::from_ref(&deleted),
        );
        deleted_tool.scrubbed = true;
        let mut final_assistant = msg(
            "a-p3-final",
            "assistant",
            Some("Done."),
            None,
            None,
            None,
        );
        final_assistant.sources_json = Some(
            serde_json::to_string(&vec![
                hit.clone(),
                ghost.clone(),
                wrong_id,
                deleted.clone(),
                partial.clone(),
            ])
            .unwrap(),
        );
        let messages = vec![
            msg("u-p3", "user", Some("Research it and write notes."), None, None, None),
            msg(
                "a-p3-calls",
                "assistant",
                None,
                None,
                Some(vec![
                    call("c-p3-hit", "search", "{\"query\":\"hit\"}"),
                    call("c-p3-empty", "search", "{\"query\":\"empty\"}"),
                    call("c-p3-partial", "search", "{\"query\":\"partial\"}"),
                    call("c-p3-unavail", "hardware_diagnostics", "{}"),
                    call("c-p3-denied", "write_file", "{\"path\":\"denied.txt\"}"),
                    call("c-p3-failed", "shell_exec", "{\"command\":\"false\"}"),
                    call("c-p3-write", "write_file", "{\"path\":\"notes.md\"}"),
                    call("c-p3-legacy", "read_file", "{\"path\":\"legacy.txt\"}"),
                    call("c-p3-deleted", "write_file", "{\"path\":\"deleted.txt\"}"),
                ]),
                None,
            ),
            with_sources(
                msg(
                    "t-hit",
                    "tool",
                    Some("found hit"),
                    Some("c-p3-hit"),
                    None,
                    Some(ToolOutcomeStatus::VerifiedSuccess),
                ),
                std::slice::from_ref(&hit),
            ),
            // Completed-empty lookup persists unverified: never a fact.
            msg(
                "t-empty",
                "tool",
                Some("no findings"),
                Some("c-p3-empty"),
                None,
                Some(ToolOutcomeStatus::Unverified),
            ),
            // Partial lookup persists unverified: evidence is not promoted.
            with_sources(
                msg(
                    "t-partial",
                    "tool",
                    Some("some findings, provider errors"),
                    Some("c-p3-partial"),
                    None,
                    Some(ToolOutcomeStatus::Unverified),
                ),
                std::slice::from_ref(&partial),
            ),
            msg(
                "t-unavail",
                "tool",
                Some("unavailable"),
                Some("c-p3-unavail"),
                None,
                Some(ToolOutcomeStatus::Failed),
            ),
            msg(
                "t-denied",
                "tool",
                Some("denied"),
                Some("c-p3-denied"),
                None,
                Some(ToolOutcomeStatus::Denied),
            ),
            msg(
                "t-failed",
                "tool",
                Some("exit 1"),
                Some("c-p3-failed"),
                None,
                Some(ToolOutcomeStatus::Failed),
            ),
            // Verified write: a local action needs no web citation.
            msg(
                "t-write",
                "tool",
                Some("wrote notes.md"),
                Some("c-p3-write"),
                None,
                Some(ToolOutcomeStatus::VerifiedSuccess),
            ),
            // Stale legacy record without a structured outcome.
            msg("t-legacy", "tool", Some("legacy"), Some("c-p3-legacy"), None, None),
            deleted_tool,
            final_assistant,
        ];

        let draft = build_handoff_brief_from_messages("s1", "P3 Fixture", &messages);
        // Verified facts: the real hit source and the verified write only.
        assert!(
            draft
                .verified_facts
                .iter()
                .any(|fact| fact == "Source: [Hit Title](https://example.test/hit)"),
            "matching verified citation retained: {:?}",
            draft.verified_facts
        );
        assert!(
            draft.verified_facts.iter().any(|fact| fact.contains("notes.md")),
            "verified local write retained: {:?}",
            draft.verified_facts
        );
        for rejected_url in [
            "https://example.test/ghost",
            "https://example.test/deleted",
            "https://example.test/partial",
        ] {
            assert!(
                !draft.verified_facts.iter().any(|fact| fact.contains(rejected_url)),
                "assistant-only/unverified/deleted citation promoted: {rejected_url}"
            );
            assert!(
                draft
                    .unresolved_questions
                    .iter()
                    .any(|q| q.contains("Unverified source reference") && q.contains(rejected_url)),
                "rejected citation not marked unverified: {rejected_url}"
            );
        }
        // Wrong-ID citation (right URL/title, wrong source_id) is rejected
        // and marked unverified even though a lookalike verified source exists.
        assert!(
            draft.unresolved_questions.iter().any(|q| {
                q.contains("Unverified source reference")
                    && q.contains("https://example.test/hit")
            }),
            "wrong-ID citation not marked unverified: {:?}",
            draft.unresolved_questions
        );
        // Steps stay truthful for every non-verified row.
        assert!(draft
            .non_completed_steps
            .iter()
            .any(|s| s.contains("Denied") && s.contains("denied.txt")));
        assert!(draft
            .non_completed_steps
            .iter()
            .any(|s| s.contains("Failed") && s.contains("false")));
        assert!(draft
            .non_completed_steps
            .iter()
            .any(|s| s.contains("Unverified") && s.contains("legacy.txt")));
        assert!(draft
            .non_completed_steps
            .iter()
            .any(|s| s.contains("Unverified") && s.contains("deleted.txt")));
        assert!(draft
            .completed_steps
            .iter()
            .any(|s| s.contains("notes.md")));
        assert!(!draft
            .completed_steps
            .iter()
            .any(|s| s.contains("deleted.txt")));
        // Exported markdown keeps rejected citations out of Verified Facts.
        let md = render_handoff_markdown(&draft);
        let verified_section = md
            .split("## Verified Facts")
            .nth(1)
            .and_then(|rest| rest.split("## Selected Excerpts").next())
            .unwrap_or("");
        assert!(verified_section.contains("https://example.test/hit"));
        assert!(verified_section.contains("notes.md"));
        for rejected_url in [
            "https://example.test/ghost",
            "https://example.test/deleted",
            "https://example.test/partial",
        ] {
            assert!(
                !verified_section.contains(rejected_url),
                "export verified section leaked {rejected_url}"
            );
        }
        let unresolved_section = md.split("## Unresolved Questions").nth(1).unwrap_or("");
        assert!(unresolved_section.contains("https://example.test/ghost"));
        assert!(unresolved_section.contains("Unverified source reference"));
    }
}
