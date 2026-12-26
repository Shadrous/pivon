//! Outcome-Verified Compact State Ledger, Pointerized Tool Outputs (`1.19`),
//! and Harness-Automatic Read-Only Context Folding (`1.20`).
//!
//! Keeps verified session facts accurate across compactions with zero LLM
//! calls (while underlying SQLite records remain lossless), turns older
//! oversized tool results into lineage-scoped `#r<prefix>` pointers, and folds
//! multi-step read-only investigation bursts in older turns so small models
//! keep a clean working set.

use crate::engine::ToolCall;
use pivon_memory::metadata::{MessageRecord, ToolOutcomeStatus};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

const READ_ONLY_FOLD_TOOLS: &[&str] = &[
    "search",
    "knowledge_search",
    "read_file",
    "ripgrep_search",
    "read_result",
];

/// Short stable handle for a persisted tool message (`#r<8-char-prefix>`).
pub fn result_handle(message_id: &str) -> String {
    format!("#r{}", pivon_memory::result_handle_prefix(message_id))
}

/// Replace an older oversized tool output with a 1-line deterministic outline
/// and a retrievable `#r<prefix>` handle. A result that was itself opened with
/// `read_result` leads back to the original, not to a copy of it.
pub fn pointerize_tool_output(message_id: &str, tool_name: &str, text: &str) -> String {
    let handle = (tool_name == "read_result")
        .then(|| opened_handle(text))
        .flatten()
        .unwrap_or_else(|| result_handle(message_id));
    let line_count = text.lines().count().max(1);
    let char_count = text.chars().count();
    let preview: String = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .chars()
        .take(120)
        .collect();
    format!(
        "[{handle}: {tool_name} ({line_count} lines, {char_count} chars) — {preview}. Call read_result(id=\"{handle}\") for exact lines.]"
    )
}

/// The handle in the header `read_result` puts above what it returns.
fn opened_handle(text: &str) -> Option<String> {
    let handle = text.strip_prefix('[')?.split_once(" (")?.0;
    handle.starts_with("#r").then(|| handle.to_owned())
}

/// Whether `text` is an outline made by [`pointerize_tool_output`].
pub(crate) fn is_pointer(text: &str) -> bool {
    text.starts_with("[#r") && text.contains("Call read_result(id=")
}

/// Build a compact, outcome-verified `[Session ledger]` directly from persisted
/// tool-call and tool-result history (0 LLM calls).
///
/// Only calls with a persisted [`ToolOutcomeStatus::VerifiedSuccess`] result
/// enter `Inspected`, `Written`, `Ran`, or `Saved/Scheduled`. Pending-review
/// submissions, denials, failures, cancellations, and unverified results
/// are preserved under distinct non-completed labels so compacted context and
/// handoff briefs never report an unexecuted or failed action as done.
pub fn build_session_ledger(messages: &[MessageRecord]) -> Option<String> {
    let mut outcomes_by_call_id: HashMap<&str, (ToolOutcomeStatus, &str)> = HashMap::new();
    for rec in messages {
        if rec.role == "tool" {
            if let (Some(call_id), Some(outcome)) = (rec.tool_call_id.as_deref(), rec.tool_outcome)
            {
                outcomes_by_call_id
                    .insert(call_id, (outcome, rec.content.as_deref().unwrap_or("")));
            }
        }
    }

    let mut inspected: BTreeSet<String> = BTreeSet::new();
    let mut written: BTreeSet<String> = BTreeSet::new();
    let mut ran: Vec<String> = Vec::new();
    let mut saved: BTreeSet<String> = BTreeSet::new();
    let mut pending_review: BTreeSet<String> = BTreeSet::new();
    let mut denied: BTreeSet<String> = BTreeSet::new();
    let mut failed: BTreeSet<String> = BTreeSet::new();
    let mut unverified: BTreeSet<String> = BTreeSet::new();

    for rec in messages {
        if rec.role != "assistant" {
            continue;
        }
        let Some(raw) = rec.tool_calls_json.as_deref() else {
            continue;
        };
        let Ok(calls) = serde_json::from_str::<Vec<ToolCall>>(raw) else {
            continue;
        };
        for call in calls {
            let (outcome, result_text) = outcomes_by_call_id
                .get(call.id.as_str())
                .copied()
                .unwrap_or((ToolOutcomeStatus::Unverified, ""));
            let args: Value = serde_json::from_str(&call.function.arguments).unwrap_or(Value::Null);

            // Preserve per-step outcomes for `file_batch` rather than using
            // the requested operation count: a mixed batch records applied
            // steps under `Written:` and failed steps under `Failed/Cancelled:`.
            if call.function.name == "file_batch" {
                if let Some((applied, failed_cnt)) = parse_file_batch_counts(result_text) {
                    if applied > 0 {
                        written.insert(format!("file_batch({applied} applied)"));
                    }
                    if failed_cnt > 0 {
                        failed.insert(format!("file_batch({failed_cnt} failed)"));
                    }
                    continue;
                }
            }

            let Some((kind, label)) = describe_ledger_call(&call.function.name, &args) else {
                continue;
            };
            match outcome {
                ToolOutcomeStatus::VerifiedSuccess => match kind {
                    LedgerKind::Inspected => {
                        inspected.insert(label);
                    }
                    LedgerKind::Written => {
                        written.insert(label);
                    }
                    LedgerKind::Ran => {
                        if !ran.contains(&label) && ran.len() < 8 {
                            ran.push(label);
                        }
                    }
                    LedgerKind::Saved => {
                        saved.insert(label);
                    }
                },
                ToolOutcomeStatus::PendingReview => {
                    pending_review.insert(label);
                }
                ToolOutcomeStatus::Denied => {
                    denied.insert(format!("{}:{label}", call.function.name));
                }
                ToolOutcomeStatus::Failed | ToolOutcomeStatus::Cancelled => {
                    failed.insert(format!("{}:{label}", call.function.name));
                }
                ToolOutcomeStatus::Unverified => {
                    if !matches!(kind, LedgerKind::Inspected) {
                        unverified.insert(format!("{}:{label}", call.function.name));
                    }
                }
            }
        }
    }

    let mut lines = Vec::new();
    if !inspected.is_empty() {
        let items: Vec<String> = inspected.into_iter().take(12).collect();
        lines.push(format!("Inspected: {}", items.join(", ")));
    }
    if !written.is_empty() {
        let items: Vec<String> = written.into_iter().take(12).collect();
        lines.push(format!("Written: {}", items.join(", ")));
    }
    if !ran.is_empty() {
        lines.push(format!("Ran: {}", ran.join(", ")));
    }
    if !saved.is_empty() {
        let items: Vec<String> = saved.into_iter().take(8).collect();
        lines.push(format!("Saved/Scheduled: {}", items.join(", ")));
    }
    if !pending_review.is_empty() {
        let items: Vec<String> = pending_review.into_iter().take(8).collect();
        lines.push(format!("Pending review: {}", items.join(", ")));
    }
    if !denied.is_empty() {
        let items: Vec<String> = denied.into_iter().take(8).collect();
        lines.push(format!("Denied: {}", items.join(", ")));
    }
    if !failed.is_empty() {
        let items: Vec<String> = failed.into_iter().take(8).collect();
        lines.push(format!("Failed/Cancelled: {}", items.join(", ")));
    }
    if !unverified.is_empty() {
        let items: Vec<String> = unverified.into_iter().take(8).collect();
        lines.push(format!("Unverified: {}", items.join(", ")));
    }
    if lines.is_empty() {
        return None;
    }
    Some(format!("[Session ledger]\n{}", lines.join("\n")))
}

#[derive(Clone, Copy)]
enum LedgerKind {
    Inspected,
    Written,
    Ran,
    Saved,
}

fn parse_file_batch_counts(result_text: &str) -> Option<(usize, usize)> {
    let first_line = result_text.lines().next()?;
    if !first_line.starts_with("Batch ") {
        return None;
    }
    let after_colon = first_line.split_once(": ")?.1;
    let mut applied = None;
    let mut failed = None;
    for part in after_colon.split(',') {
        let trimmed = part.trim().trim_end_matches('.');
        let mut words = trimmed.split_whitespace();
        let num = words.next()?.parse::<usize>().ok()?;
        match words.next()? {
            "applied" => applied = Some(num),
            "failed" => failed = Some(num),
            _ => {}
        }
    }
    Some((applied?, failed?))
}

fn describe_ledger_call(tool_name: &str, args: &Value) -> Option<(LedgerKind, String)> {
    match tool_name {
        "read_file" => args
            .get("path")
            .and_then(Value::as_str)
            .map(|p| (LedgerKind::Inspected, p.to_string())),
        "ripgrep_search" => args
            .get("pattern")
            .and_then(Value::as_str)
            .map(|q| (LedgerKind::Inspected, format!("grep:{q}"))),
        "search" | "knowledge_search" => args.get("query").and_then(Value::as_str).map(|q| {
            let short: String = q.chars().take(40).collect();
            (LedgerKind::Inspected, format!("{tool_name}:{short}"))
        }),
        "write_file" => args
            .get("path")
            .and_then(Value::as_str)
            .map(|p| (LedgerKind::Written, p.to_string())),
        "file_batch" => {
            let count = args
                .get("operations")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            Some((LedgerKind::Written, format!("file_batch({count} ops)")))
        }
        "shell_exec" => args.get("command").and_then(Value::as_str).map(|cmd| {
            let short: String = cmd.chars().take(48).collect();
            (LedgerKind::Ran, short)
        }),
        "memory" => args
            .get("action")
            .and_then(Value::as_str)
            .filter(|a| matches!(*a, "remember" | "update" | "forget"))
            .map(|action| (LedgerKind::Saved, format!("memory:{action}"))),
        "schedule_task" | "cancel_scheduled_task" => {
            Some((LedgerKind::Saved, tool_name.to_string()))
        }
        _ => None,
    }
}

pub(crate) fn extract_result_handle(text: &str) -> Option<&str> {
    text.match_indices("#r").find_map(|(start, _)| {
        let rest = &text[start + 2..];
        let length = rest
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            .count();
        // Bracketed outlines (`[#r<prefix>: ...]`) allow alphanumeric, `_`, and `-`
        // so timestamped or hyphenated message IDs are accepted without relaxing
        // bare `#r` prose matching (which requires hex to avoid `#report`/`#readme`).
        let bracketed = text[..start].ends_with('[');
        if !bracketed && !rest[..length].bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        (length >= pivon_memory::MetadataStore::MIN_RESULT_HANDLE_PREFIX_LEN)
            .then(|| &text[start..start + 2 + length])
    })
}

fn summarize_folded_tool(name: &str, message_id: Option<&str>, content: Option<&str>) -> String {
    let text = content.unwrap_or("");
    let snippet: String = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .chars()
        .take(80)
        .collect();
    if let Some(handle) = extract_result_handle(text) {
        if !snippet.contains(handle) {
            return format!("{name} ({handle}): {snippet}");
        }
    } else if let Some(id) = message_id {
        let handle = result_handle(id);
        if !snippet.contains(&handle) {
            return format!("{name} ({handle}): {snippet}");
        }
    }
    format!("{name}: {snippet}")
}

fn format_folded_digest(
    read_only_calls: usize,
    tool_summaries: &[String],
    assistant_notes: &[String],
) -> String {
    let mut digest = format!(
        "[Folded investigation: {read_only_calls} read-only tool calls — {}]",
        tool_summaries.join(" | ")
    );
    if !assistant_notes.is_empty() {
        digest.push('\n');
        digest.push_str(&assistant_notes.join("\n"));
    }
    digest
}

fn merge_digest_into_reply(digest: String, reply: Option<&str>) -> String {
    match reply.map(str::trim).filter(|s| !s.is_empty()) {
        Some(existing) => format!("{digest}\n\n{existing}"),
        None => digest,
    }
}

/// Fold `>= 3` read-only tool-call bursts in persisted `MessageRecord`s before
/// window budget sizing so older turns are not evicted for unfolded tool noise.
pub(super) fn fold_read_only_burst_records(records: &[MessageRecord]) -> Vec<MessageRecord> {
    let Some(last_user_idx) = records.iter().rposition(|m| m.role == "user") else {
        return records.to_vec();
    };
    if last_user_idx == 0 {
        return records.to_vec();
    }

    let mut folded: Vec<MessageRecord> = Vec::with_capacity(records.len());
    let mut i = 0;
    while i < last_user_idx {
        let run_start = i;
        let mut read_only_calls = 0usize;
        let mut tool_summaries: Vec<String> = Vec::new();
        let mut assistant_notes: Vec<String> = Vec::new();
        while i < last_user_idx {
            let msg = &records[i];
            if msg.role == "assistant" {
                let calls = msg
                    .tool_calls_json
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<Vec<ToolCall>>(raw).ok());
                let is_ro_call = calls.as_ref().is_some_and(|calls| {
                    !calls.is_empty()
                        && calls
                            .iter()
                            .all(|c| READ_ONLY_FOLD_TOOLS.contains(&c.function.name.as_str()))
                });
                if is_ro_call {
                    if let Some(note) = msg
                        .content
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        assistant_notes.push(note.to_string());
                    }
                    read_only_calls += calls.as_ref().map_or(0, Vec::len);
                    i += 1;
                    continue;
                }
                break;
            }
            if msg.role == "tool"
                && msg
                    .name
                    .as_deref()
                    .is_some_and(|n| READ_ONLY_FOLD_TOOLS.contains(&n))
            {
                let name = msg.name.as_deref().unwrap_or("tool");
                tool_summaries.push(summarize_folded_tool(
                    name,
                    Some(&msg.id),
                    msg.content.as_deref(),
                ));
                i += 1;
                continue;
            }
            break;
        }

        if read_only_calls >= 3 {
            let digest = format_folded_digest(read_only_calls, &tool_summaries, &assistant_notes);
            if i < last_user_idx
                && records[i].role == "assistant"
                && records[i].tool_calls_json.is_none()
            {
                let mut merged = records[i].clone();
                merged.content = Some(merge_digest_into_reply(digest, merged.content.as_deref()));
                folded.push(merged);
                i += 1;
            } else {
                let mut synthetic = records[run_start].clone();
                synthetic.content = Some(digest);
                synthetic.tool_calls_json = None;
                synthetic.name = None;
                synthetic.tool_call_id = None;
                synthetic.attachments_json = None;
                folded.push(synthetic);
            }
        } else if i == run_start {
            folded.push(records[i].clone());
            i += 1;
        } else {
            folded.extend_from_slice(&records[run_start..i]);
        }
    }

    folded.extend_from_slice(&records[last_user_idx..]);
    folded
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::FunctionCall;

    fn mk_rec(role: &str, tool_calls_json: Option<&str>) -> MessageRecord {
        MessageRecord {
            id: "abcd1234-0000".to_string(),
            session_id: "s1".to_string(),
            parent_message_id: None,
            role: role.to_string(),
            content: Some(String::new()),
            name: None,
            tool_call_id: None,
            tool_calls_json: tool_calls_json.map(str::to_string),
            sources_json: None,
            token_count: 10,
            created_at: 1,
            attachments_json: None,
            tool_outcome: None,
            scrubbed: false,
        }
    }

    fn mk_tool_result(
        call_id: &str,
        name: &str,
        outcome: Option<ToolOutcomeStatus>,
    ) -> MessageRecord {
        MessageRecord {
            id: format!("res_{call_id}"),
            session_id: "s1".to_string(),
            parent_message_id: None,
            role: "tool".to_string(),
            content: Some("ok".to_string()),
            name: Some(name.to_string()),
            tool_call_id: Some(call_id.to_string()),
            tool_calls_json: None,
            sources_json: None,
            token_count: 10,
            created_at: 2,
            attachments_json: None,
            tool_outcome: outcome,
            scrubbed: false,
        }
    }

    #[test]
    fn a_reopened_result_that_is_shortened_again_leads_to_the_original() {
        let reopened = "[#r15fb7afd (read_file, lines 1-76 of 76)]\n   1 | # monday";
        let pointer = pointerize_tool_output("ddc4e558-1", "read_result", reopened);
        assert!(
            pointer.contains("read_result(id=\"#r15fb7afd\")"),
            "{pointer}"
        );
        let pointer = pointerize_tool_output("ddc4e558-1", "read_file", reopened);
        assert!(
            pointer.contains("read_result(id=\"#rddc4e558\")"),
            "{pointer}"
        );
    }

    #[test]
    fn session_ledger_tracks_only_verified_success_as_completed() {
        let calls = serde_json::to_string(&vec![
            ToolCall {
                id: "c1".into(),
                call_type: "function".into(),
                function: FunctionCall {
                    name: "read_file".into(),
                    arguments: r#"{"path":"src/auth.rs"}"#.into(),
                },
            },
            ToolCall {
                id: "c2".into(),
                call_type: "function".into(),
                function: FunctionCall {
                    name: "write_file".into(),
                    arguments: r#"{"path":"calculator.py","content":"x=1"}"#.into(),
                },
            },
            ToolCall {
                id: "c3".into(),
                call_type: "function".into(),
                function: FunctionCall {
                    name: "shell_exec".into(),
                    arguments: r#"{"command":"cargo test"}"#.into(),
                },
            },
        ])
        .unwrap();
        let ledger = build_session_ledger(&[
            mk_rec("assistant", Some(&calls)),
            mk_tool_result("c1", "read_file", Some(ToolOutcomeStatus::VerifiedSuccess)),
            mk_tool_result("c2", "write_file", Some(ToolOutcomeStatus::VerifiedSuccess)),
            mk_tool_result("c3", "shell_exec", Some(ToolOutcomeStatus::VerifiedSuccess)),
        ])
        .unwrap();
        assert!(ledger.contains("[Session ledger]"));
        assert!(ledger.contains("Inspected: src/auth.rs"));
        assert!(ledger.contains("Written: calculator.py"));
        assert!(ledger.contains("Ran: cargo test"));
    }

    #[test]
    fn session_ledger_never_marks_denied_failed_pending_or_unverified_as_completed() {
        let calls = serde_json::to_string(&vec![
            ToolCall {
                id: "denied_write".into(),
                call_type: "function".into(),
                function: FunctionCall {
                    name: "write_file".into(),
                    arguments: r#"{"path":"secret.txt","content":"nope"}"#.into(),
                },
            },
            ToolCall {
                id: "failed_cmd".into(),
                call_type: "function".into(),
                function: FunctionCall {
                    name: "shell_exec".into(),
                    arguments: r#"{"command":"rm -rf build"}"#.into(),
                },
            },
            ToolCall {
                id: "cancelled_cmd".into(),
                call_type: "function".into(),
                function: FunctionCall {
                    name: "shell_exec".into(),
                    arguments: r#"{"command":"cargo build"}"#.into(),
                },
            },
            ToolCall {
                id: "pending_mem".into(),
                call_type: "function".into(),
                function: FunctionCall {
                    name: "memory".into(),
                    arguments: r#"{"action":"remember","text":"prefers tea"}"#.into(),
                },
            },
            ToolCall {
                id: "unverified_write".into(),
                call_type: "function".into(),
                function: FunctionCall {
                    name: "write_file".into(),
                    arguments: r#"{"path":"old.txt","content":"unverified"}"#.into(),
                },
            },
        ])
        .unwrap();

        let ledger = build_session_ledger(&[
            mk_rec("assistant", Some(&calls)),
            mk_tool_result(
                "denied_write",
                "write_file",
                Some(ToolOutcomeStatus::Denied),
            ),
            mk_tool_result("failed_cmd", "shell_exec", Some(ToolOutcomeStatus::Failed)),
            mk_tool_result(
                "cancelled_cmd",
                "shell_exec",
                Some(ToolOutcomeStatus::Cancelled),
            ),
            mk_tool_result(
                "pending_mem",
                "memory",
                Some(ToolOutcomeStatus::PendingReview),
            ),
            mk_tool_result(
                "unverified_write",
                "write_file",
                Some(ToolOutcomeStatus::Unverified),
            ),
        ])
        .unwrap();

        assert!(!ledger.contains("Written:"));
        assert!(!ledger.contains("Ran:"));
        assert!(!ledger.contains("Saved/Scheduled:"));
        assert!(ledger.contains("Pending review: memory:remember"));
        assert!(ledger.contains("Denied: write_file:secret.txt"));
        assert!(ledger.contains("Failed/Cancelled: "));
        assert!(ledger.contains("shell_exec:rm -rf build"));
        assert!(ledger.contains("shell_exec:cargo build"));
        assert!(ledger.contains("Unverified: write_file:old.txt"));
    }

    #[test]
    fn session_ledger_preserves_mixed_and_failed_file_batch_step_outcomes() {
        let calls = serde_json::to_string(&vec![ToolCall {
            id: "batch_mixed".into(),
            call_type: "function".into(),
            function: FunctionCall {
                name: "file_batch".into(),
                arguments: r#"{"operations":[{"op":"move","src":"a","dst":"b"},{"op":"move","src":"c","dst":"d"},{"op":"move","src":"e","dst":"f"}]}"#.into(),
            },
        }])
        .unwrap();
        let mut res = mk_tool_result("batch_mixed", "file_batch", Some(ToolOutcomeStatus::Failed));
        res.content = Some(
            "Batch batch_123 (partially_applied): 2 applied, 0 skipped, 1 failed.\n- [applied] move a -> b"
                .to_string(),
        );
        let ledger = build_session_ledger(&[mk_rec("assistant", Some(&calls)), res]).unwrap();
        assert!(
            ledger.contains("Written: file_batch(2 applied)"),
            "{ledger}"
        );
        assert!(
            ledger.contains("Failed/Cancelled: file_batch(1 failed)"),
            "{ledger}"
        );
        assert!(
            !ledger.contains("3 ops"),
            "must not report requested count: {ledger}"
        );
    }

    #[test]
    fn result_handles_and_folded_digests_distinguish_same_second_messages() {
        let id1 = "msg_1765000001_aaaa1111bbbb2222";
        let id2 = "msg_1765000001_cccc3333dddd4444";
        let h1 = result_handle(id1);
        let h2 = result_handle(id2);
        assert_eq!(h1, "#raaaa1111");
        assert_eq!(h2, "#rcccc3333");
        assert_ne!(h1, h2);

        let ro_call = |call_id: &str, name: &str| {
            serde_json::to_string(&vec![ToolCall {
                id: call_id.into(),
                call_type: "function".into(),
                function: FunctionCall {
                    name: name.into(),
                    arguments: "{}".into(),
                },
            }])
            .unwrap()
        };
        let mut tool1 = mk_tool_result("c1", "search", Some(ToolOutcomeStatus::VerifiedSuccess));
        tool1.id = id1.to_string();
        tool1.content = Some("finding 1".to_string());
        let mut tool2 = mk_tool_result("c2", "read_file", Some(ToolOutcomeStatus::VerifiedSuccess));
        tool2.id = id2.to_string();
        tool2.content = Some("file content".to_string());
        let mut tool3 = mk_tool_result(
            "c3",
            "ripgrep_search",
            Some(ToolOutcomeStatus::VerifiedSuccess),
        );
        tool3.id = "msg_1765000001_eeee5555ffff6666".to_string();
        tool3.content = Some("grep hit".to_string());

        let mut assistant_reply = mk_rec("assistant", None);
        assistant_reply.content = Some("Auth uses JWT.".to_string());

        let mut user1 = mk_rec("user", None);
        user1.content = Some("Investigate auth".to_string());
        let mut user2 = mk_rec("user", None);
        user2.content = Some("Follow-up question".to_string());

        let records = vec![
            user1,
            mk_rec("assistant", Some(&ro_call("c1", "search"))),
            tool1,
            mk_rec("assistant", Some(&ro_call("c2", "read_file"))),
            tool2,
            mk_rec("assistant", Some(&ro_call("c3", "ripgrep_search"))),
            tool3,
            assistant_reply,
            user2,
        ];

        let folded = fold_read_only_burst_records(&records);
        assert!(
            folded.iter().any(|m| {
                let c = m.content.as_deref().unwrap_or("");
                c.contains("[Folded investigation: 3 read-only tool calls")
                    && c.contains(&format!("search ({h1}): finding 1"))
                    && c.contains(&format!("read_file ({h2}): file content"))
                    && c.contains("ripgrep_search (#reeee5555): grep hit")
                    && c.contains("Auth uses JWT.")
            }),
            "expected distinct folded handles, got {folded:?}"
        );
        assert_eq!(
            folded.last().unwrap().content.as_deref(),
            Some("Follow-up question")
        );
        assert!(
            !folded
                .windows(2)
                .any(|w| w[0].role == "assistant" && w[1].role == "assistant"),
            "consecutive assistant records emitted: {folded:?}"
        );
    }
}
