//! Per-request tool routing.
//!
//! Tool selection is purely language-independent and structural: every
//! policy-allowed native and external tool in `available` is reachable from
//! turn 1 in any language regardless of MiniLM state, except `read_result`,
//! which is structurally gated to appear only when a `#r` stored-result
//! handle is present in `messages` or `read_result` was recently called.
//!
//! `ordered_tools` uses deterministic append-only ordering so `read_result`
//! appends at the tail without invalidating the KV prefix cache of prior turns.

use crate::engine::ChatMessage;
use std::collections::{BTreeSet, HashSet};

/// Core tools placed first in canonical order.
const CORE_TOOLS: &[&str] = &["search", "knowledge_search", "memory"];

/// Remaining known native tools placed in canonical fixed order after `CORE_TOOLS`.
const REMAINING_NATIVE_TOOLS: &[&str] = &[
    "read_file",
    "write_file",
    "list_dir",
    "ripgrep_search",
    "file_batch",
    "shell_exec",
    "schedule_task",
    "list_scheduled_tasks",
    "cancel_scheduled_task",
    "hardware_diagnostics",
    "read_skills",
    "find_skills",
    "install_skill",
    "recall_history",
    "compute",
];

/// Whether `name` is part of the default core tool set.
pub fn is_core_tool(name: &str) -> bool {
    CORE_TOOLS.contains(&name)
}

/// Every native tool the router knows how to place.
pub fn is_known_native_tool(name: &str) -> bool {
    CORE_TOOLS.contains(&name) || REMAINING_NATIVE_TOOLS.contains(&name) || name == "read_result"
}

/// The routing decision for one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRoute {
    /// Tool names to offer.
    pub tools: BTreeSet<String>,
    /// Deterministic append-only ordering of `tools` for KV prefix stability.
    pub ordered_tools: Vec<String>,
    pub reason: &'static str,
}

impl ToolRoute {
    /// The route class the usage journal records.
    pub fn class(&self) -> &'static str {
        if self.tools.contains("read_result") {
            "structural"
        } else {
            "general"
        }
    }

    pub fn allows(&self, name: &str) -> bool {
        self.tools.contains(name)
    }
}

/// Choose the tools to offer for this request using purely structural gating
/// and deterministic append-only ordering.
pub fn route_tools(messages: &[ChatMessage], available: &[String]) -> ToolRoute {
    let available_set: HashSet<&str> = available.iter().map(String::as_str).collect();
    let recently_used = recently_used_tools(messages);
    let has_result_handles = messages.iter().any(|m| {
        m.content
            .as_deref()
            .is_some_and(|c| c.contains("[#r") || c.contains("read_result(id="))
    });
    let include_read_result = has_result_handles || recently_used.contains("read_result");

    let mut tools = BTreeSet::new();
    let mut ordered_tools = Vec::with_capacity(available.len());
    let mut push_tool = |name: &str| {
        if available_set.contains(name) && tools.insert(name.to_string()) {
            ordered_tools.push(name.to_string());
        }
    };

    for &name in CORE_TOOLS {
        push_tool(name);
    }
    for &name in REMAINING_NATIVE_TOOLS {
        push_tool(name);
    }

    let mut external_tools: Vec<&str> = available
        .iter()
        .map(String::as_str)
        .filter(|name| !is_known_native_tool(name))
        .collect();
    external_tools.sort_unstable();
    external_tools.dedup();
    for name in external_tools {
        push_tool(name);
    }

    if include_read_result {
        push_tool("read_result");
    }

    let reason = if tools.contains("read_result") {
        "structural_handles"
    } else {
        "all_policy_tools"
    };

    ToolRoute {
        tools,
        ordered_tools,
        reason,
    }
}

/// Tools called in the last few exchanges, so `read_result` remains available
/// after it was already called even if handles are outside the latest text.
fn recently_used_tools(messages: &[ChatMessage]) -> BTreeSet<&str> {
    messages
        .iter()
        .rev()
        .take(12)
        .filter_map(|message| message.tool_calls.as_ref())
        .flatten()
        .map(|call| call.function.name.as_str())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{FunctionCall, MessageRole, ToolCall};

    fn all_tools() -> Vec<String> {
        let mut tools: Vec<String> = CORE_TOOLS
            .iter()
            .chain(REMAINING_NATIVE_TOOLS.iter())
            .chain(["read_result"].iter())
            .map(|s| (*s).to_string())
            .collect();
        tools.push("mcp_slack_post".to_string());
        tools.push("mcp_github_create_issue".to_string());
        tools
    }

    #[test]
    fn all_policy_tools_offered_from_turn_one_in_any_language() {
        for prompt in [
            "Hi! How are you today?",
            "What is 17 times 23?",
            "Merhaba, yarın saat 10'da hatırlat",
            "Bitte lies die Datei notes.md",
            "明日の天気を調べてください",
            "Peux-tu calculer 1250 * 1.2 ?",
        ] {
            let route = route_tools(&[ChatMessage::user(prompt)], &all_tools());
            assert_eq!(route.reason, "all_policy_tools", "{prompt}");
            assert_eq!(route.class(), "general", "{prompt}");
            for name in CORE_TOOLS.iter().chain(REMAINING_NATIVE_TOOLS.iter()) {
                assert!(route.allows(name), "{prompt} should offer {name}");
            }
            assert!(route.allows("mcp_github_create_issue"), "{prompt}");
            assert!(route.allows("mcp_slack_post"), "{prompt}");
            assert!(
                !route.allows("read_result"),
                "{prompt} should gate read_result without #r handle"
            );
        }
    }

    #[test]
    fn deterministic_canonical_order_and_append_only_read_result() {
        let mut reversed = all_tools();
        reversed.reverse();

        let turn1 = vec![ChatMessage::user("Check my notes")];
        let route1 = route_tools(&turn1, &reversed);
        let expected_turn1: Vec<String> = CORE_TOOLS
            .iter()
            .chain(REMAINING_NATIVE_TOOLS.iter())
            .chain(["mcp_github_create_issue", "mcp_slack_post"].iter())
            .map(|s| (*s).to_string())
            .collect();
        assert_eq!(route1.ordered_tools, expected_turn1);

        let mut turn2 = turn1;
        turn2.push(ChatMessage::tool(
            "Stored full output in [#r3f2a1c8b]. Use read_result(id=\"#r3f2a1c8b\")",
            "call_1",
            "read_file",
        ));
        let route2 = route_tools(&turn2, &reversed);
        assert_eq!(route2.reason, "structural_handles");
        assert_eq!(route2.class(), "structural");
        assert_eq!(
            &route2.ordered_tools[..route1.ordered_tools.len()],
            &route1.ordered_tools[..]
        );
        assert_eq!(route2.ordered_tools.last().map(String::as_str), Some("read_result"));
    }

    #[test]
    fn read_result_stays_available_when_recently_used() {
        let messages = vec![
            ChatMessage::user("Inspect output"),
            ChatMessage {
                role: MessageRole::Assistant,
                content: Some(String::new()),
                name: None,
                tool_call_id: None,
                tool_calls: Some(vec![ToolCall {
                    id: "call_rr_1".to_string(),
                    call_type: "function".to_string(),
                    function: FunctionCall {
                        name: "read_result".to_string(),
                        arguments: r##"{"id":"#r1"}"##.to_string(),
                    },
                }]),
                reasoning_content: None,
                media: Default::default(),
            },
            ChatMessage::tool("chunk", "call_rr_1", "read_result"),
            ChatMessage::assistant("Done."),
            ChatMessage::user("Continue"),
        ];
        let route = route_tools(&messages, &all_tools());
        assert!(route.allows("read_result"));
        assert_eq!(route.reason, "structural_handles");
        assert_eq!(route.class(), "structural");
    }
}
