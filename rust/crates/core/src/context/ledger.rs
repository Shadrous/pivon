//! Deterministic State Ledger, Pointerized Tool Outputs (`1.19`), and
//! Harness-Automatic Read-Only Context Folding (`1.20`).
//!
//! Keeps exact session facts lossless across compactions with zero LLM calls,
//! turns older oversized tool results into retrievable `#r<prefix>` pointers,
//! and folds multi-step read-only investigation bursts in older turns so small
//! models keep a clean working set.

use crate::engine::{ChatMessage, MessageRole, ToolCall};
use pivon_memory::metadata::MessageRecord;
use serde_json::Value;
use std::collections::BTreeSet;

const READ_ONLY_FOLD_TOOLS: &[&str] = &[
    "search",
    "knowledge_search",
    "read_file",
    "ripgrep_search",
    "read_result",
];

/// Short stable handle for a persisted tool message (`#r<8-char-prefix>`).
pub fn result_handle(message_id: &str) -> String {
    let prefix: String = message_id.chars().take(8).collect();
    format!("#r{prefix}")
}

/// Replace an older oversized tool output with a 1-line deterministic outline
/// and a retrievable `#r<prefix>` handle.
pub fn pointerize_tool_output(message_id: &str, tool_name: &str, text: &str) -> String {
    let handle = result_handle(message_id);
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

/// Build a lossless Rust-maintained `[Session ledger]` directly from tool-call
/// history (0 LLM calls). Returns `None` if no tool actions occurred.
pub fn build_session_ledger(messages: &[MessageRecord]) -> Option<String> {
    let mut inspected: BTreeSet<String> = BTreeSet::new();
    let mut written: BTreeSet<String> = BTreeSet::new();
    let mut ran: Vec<String> = Vec::new();
    let mut saved: BTreeSet<String> = BTreeSet::new();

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
            let args: Value = serde_json::from_str(&call.function.arguments).unwrap_or(Value::Null);
            match call.function.name.as_str() {
                "read_file" => {
                    if let Some(p) = args.get("path").and_then(Value::as_str) {
                        inspected.insert(p.to_string());
                    }
                }
                "ripgrep_search" => {
                    if let Some(q) = args.get("pattern").and_then(Value::as_str) {
                        inspected.insert(format!("grep:{q}"));
                    }
                }
                "search" | "knowledge_search" => {
                    if let Some(q) = args.get("query").and_then(Value::as_str) {
                        let short: String = q.chars().take(40).collect();
                        inspected.insert(format!("{}:{short}", call.function.name));
                    }
                }
                "write_file" => {
                    if let Some(p) = args.get("path").and_then(Value::as_str) {
                        written.insert(p.to_string());
                    }
                }
                "shell_exec" => {
                    if let Some(cmd) = args.get("command").and_then(Value::as_str) {
                        let short: String = cmd.chars().take(48).collect();
                        if !ran.contains(&short) && ran.len() < 8 {
                            ran.push(short);
                        }
                    }
                }
                "memory" => {
                    if let Some(action) = args.get("action").and_then(Value::as_str) {
                        if matches!(action, "remember" | "update" | "forget") {
                            saved.insert(format!("memory:{action}"));
                        }
                    }
                }
                "schedule_task" | "cancel_scheduled_task" => {
                    saved.insert(call.function.name);
                }
                _ => {}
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
    if lines.is_empty() {
        return None;
    }
    Some(format!("[Session ledger]\n{}", lines.join("\n")))
}

/// Harness-automatic context folding (`1.20`): for any *earlier* user exchange
/// (never the latest active turn) that ran `>= 3` read-only tool calls, fold
/// those intermediate assistant+tool messages into a single compact digest
/// referencing their `#r<id>` handles, while SQLite retains every raw turn for
/// the UI's expandable disclosure.
pub fn fold_read_only_bursts(messages: &mut Vec<ChatMessage>) {
    let Some(last_user_idx) = messages.iter().rposition(|m| m.role == MessageRole::User) else {
        return;
    };
    if last_user_idx == 0 {
        return;
    }

    let mut folded: Vec<ChatMessage> = Vec::with_capacity(messages.len());
    let mut i = 0;
    while i < last_user_idx {
        // Look for a contiguous run of read-only assistant tool_calls + tool
        // results within an older exchange.
        let run_start = i;
        let mut read_only_calls = 0usize;
        let mut tool_summaries: Vec<String> = Vec::new();
        while i < last_user_idx {
            let msg = &messages[i];
            if msg.role == MessageRole::Assistant {
                let is_ro_call = msg.tool_calls.as_ref().is_some_and(|calls| {
                    !calls.is_empty()
                        && calls
                            .iter()
                            .all(|c| READ_ONLY_FOLD_TOOLS.contains(&c.function.name.as_str()))
                });
                if is_ro_call {
                    read_only_calls += msg.tool_calls.as_ref().map_or(0, Vec::len);
                    i += 1;
                    continue;
                }
                break;
            }
            if msg.role == MessageRole::Tool
                && msg
                    .name
                    .as_deref()
                    .is_some_and(|n| READ_ONLY_FOLD_TOOLS.contains(&n))
            {
                let name = msg.name.as_deref().unwrap_or("tool");
                let snippet: String = msg
                    .content
                    .as_deref()
                    .unwrap_or("")
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .unwrap_or("")
                    .chars()
                    .take(80)
                    .collect();
                tool_summaries.push(format!("{name}: {snippet}"));
                i += 1;
                continue;
            }
            break;
        }

        if read_only_calls >= 3 {
            let digest = format!(
                "[Folded investigation: {read_only_calls} read-only tool calls — {}]",
                tool_summaries.join(" | ")
            );
            folded.push(ChatMessage::assistant(digest));
        } else {
            if i == run_start {
                folded.push(messages[i].clone());
                i += 1;
            } else {
                folded.extend_from_slice(&messages[run_start..i]);
            }
        }
    }

    folded.extend_from_slice(&messages[last_user_idx..]);
    *messages = folded;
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
        }
    }

    #[test]
    fn session_ledger_tracks_inspected_written_and_ran() {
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
        let ledger = build_session_ledger(&[mk_rec("assistant", Some(&calls))]).unwrap();
        assert!(ledger.contains("[Session ledger]"));
        assert!(ledger.contains("Inspected: src/auth.rs"));
        assert!(ledger.contains("Written: calculator.py"));
        assert!(ledger.contains("Ran: cargo test"));
    }

    #[test]
    fn fold_read_only_bursts_collapses_three_or_more_older_calls() {
        let ro_call = |id: &str, name: &str| ChatMessage {
            role: MessageRole::Assistant,
            content: Some(String::new()),
            name: None,
            tool_call_id: None,
            tool_calls: Some(vec![ToolCall {
                id: id.into(),
                call_type: "function".into(),
                function: FunctionCall {
                    name: name.into(),
                    arguments: "{}".into(),
                },
            }]),
            reasoning_content: None,
            media: Default::default(),
        };
        let mut msgs = vec![
            ChatMessage::user("Investigate auth"),
            ro_call("c1", "search"),
            ChatMessage::tool("finding 1", "c1", "search"),
            ro_call("c2", "read_file"),
            ChatMessage::tool("file content", "c2", "read_file"),
            ro_call("c3", "ripgrep_search"),
            ChatMessage::tool("grep hit", "c3", "ripgrep_search"),
            ChatMessage::assistant("Auth uses JWT."),
            ChatMessage::user("Follow-up question"),
        ];
        fold_read_only_bursts(&mut msgs);
        assert!(msgs.iter().any(|m| m
            .content
            .as_deref()
            .unwrap_or("")
            .contains("[Folded investigation: 3 read-only tool calls")));
        assert_eq!(
            msgs.last().unwrap().content.as_deref(),
            Some("Follow-up question")
        );
    }
}
