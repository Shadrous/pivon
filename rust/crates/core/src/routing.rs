//! Per-request tool routing.
//!
//! Tool selection is purely language-independent and structural:
//! - In `Direct` mode (default), every policy-allowed native and external tool
//!   in `available` is reachable from turn 1 in any language regardless of
//!   MiniLM state, except `read_result` (which is structurally gated on `#r`
//!   handles or recent use).
//! - In `OnDemand` mode, turn 1 offers `CORE_TOOLS` plus `discover_tools`,
//!   keeping deferred native/external schemas out of the prompt until the
//!   model discovers and activates them by exact name (or narrow query).
//!
//! `ordered_tools` uses deterministic append-only ordering so `read_result`
//! and newly activated tools append at the tail without invalidating the KV
//! prefix cache of prior turns.

use crate::engine::ChatMessage;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};

/// How `route_tools_with_mode` exposes deferred native and external tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolRoutingMode {
    /// Offer all policy-allowed native and external tools from turn 1.
    #[default]
    Direct,
    /// Offer core tools plus `discover_tools`, activating deferred tools on demand.
    OnDemand,
}

/// Name of the harness-managed on-demand tool discovery tool.
pub const DISCOVER_TOOLS_NAME: &str = "discover_tools";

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
    CORE_TOOLS.contains(&name)
        || REMAINING_NATIVE_TOOLS.contains(&name)
        || name == "read_result"
        || name == DISCOVER_TOOLS_NAME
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

/// Choose the tools to offer for this request using `ToolRoutingMode::Direct`.
pub fn route_tools(messages: &[ChatMessage], available: &[String]) -> ToolRoute {
    route_tools_with_mode(messages, available, ToolRoutingMode::Direct, &[])
}

/// Choose the tools to offer for this request using purely structural gating,
/// optional on-demand discovery, and deterministic append-only ordering.
pub fn route_tools_with_mode(
    messages: &[ChatMessage],
    available: &[String],
    mode: ToolRoutingMode,
    activated: &[String],
) -> ToolRoute {
    let available_set: HashSet<&str> = available.iter().map(String::as_str).collect();
    let recently_used = recently_used_tools(messages);
    let has_result_handles = messages.iter().any(|m| {
        m.content
            .as_deref()
            .is_some_and(|c| c.contains("[#r") || c.contains("read_result(id="))
    });
    let include_read_result = has_result_handles || recently_used.contains("read_result");

    let mut tools = BTreeSet::new();
    let mut ordered_tools = Vec::with_capacity(available.len() + 1);
    if mode == ToolRoutingMode::OnDemand {
        let has_deferred = available.iter().any(|name| {
            let n = name.as_str();
            !is_core_tool(n) && n != "read_result" && n != DISCOVER_TOOLS_NAME
        });
        // Reserved slot marker handled after CORE_TOOLS below.
        let _ = has_deferred;
    }

    let push_if_available = |name: &str, tools: &mut BTreeSet<String>, ordered: &mut Vec<String>| {
        if available_set.contains(name) && tools.insert(name.to_string()) {
            ordered.push(name.to_string());
        }
    };

    for &name in CORE_TOOLS {
        push_if_available(name, &mut tools, &mut ordered_tools);
    }

    match mode {
        ToolRoutingMode::Direct => {
            for &name in REMAINING_NATIVE_TOOLS {
                push_if_available(name, &mut tools, &mut ordered_tools);
            }

            let mut external_tools: Vec<&str> = available
                .iter()
                .map(String::as_str)
                .filter(|name| !is_known_native_tool(name))
                .collect();
            external_tools.sort_unstable();
            external_tools.dedup();
            for name in external_tools {
                push_if_available(name, &mut tools, &mut ordered_tools);
            }

            if include_read_result {
                push_if_available("read_result", &mut tools, &mut ordered_tools);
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
        ToolRoutingMode::OnDemand => {
            let has_deferred = available.iter().any(|name| {
                let n = name.as_str();
                !is_core_tool(n) && n != "read_result" && n != DISCOVER_TOOLS_NAME
            });
            if has_deferred && tools.insert(DISCOVER_TOOLS_NAME.to_string()) {
                ordered_tools.push(DISCOVER_TOOLS_NAME.to_string());
            }

            // Preserve tools already used in recent history in canonical order
            // so warm follow-ups keep those schemas available.
            for &name in REMAINING_NATIVE_TOOLS {
                if recently_used.contains(name) {
                    push_if_available(name, &mut tools, &mut ordered_tools);
                }
            }
            let mut recent_external: Vec<&str> = available
                .iter()
                .map(String::as_str)
                .filter(|name| !is_known_native_tool(name) && recently_used.contains(*name))
                .collect();
            recent_external.sort_unstable();
            recent_external.dedup();
            for name in recent_external {
                push_if_available(name, &mut tools, &mut ordered_tools);
            }

            // Append newly activated tools at the tail in activation order for
            // KV prefix stability.
            for name in activated {
                if name != "read_result" && name != DISCOVER_TOOLS_NAME {
                    push_if_available(name, &mut tools, &mut ordered_tools);
                }
            }

            if include_read_result {
                push_if_available("read_result", &mut tools, &mut ordered_tools);
            }

            let reason = if !activated.is_empty() {
                "on_demand_activated"
            } else {
                "on_demand_discovery"
            };
            ToolRoute {
                tools,
                ordered_tools,
                reason,
            }
        }
    }
}

/// Policy-allowed tools in `available` that are not yet active in `active_route`
/// (excluding `read_result` and `discover_tools`), sorted deterministically.
pub fn deferred_tool_names(available: &[String], active_route: &ToolRoute) -> Vec<String> {
    let mut deferred: Vec<String> = available
        .iter()
        .filter(|name| {
            let n = name.as_str();
            n != "read_result" && n != DISCOVER_TOOLS_NAME && !active_route.allows(n)
        })
        .cloned()
        .collect();
    deferred.sort_unstable();
    deferred.dedup();
    deferred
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

    #[test]
    fn on_demand_mode_offers_core_and_discover_then_appends_activated_at_tail() {
        let messages = vec![ChatMessage::user("Read spreadsheet")];
        let available = all_tools();
        let route1 =
            route_tools_with_mode(&messages, &available, ToolRoutingMode::OnDemand, &[]);
        assert_eq!(route1.reason, "on_demand_discovery");
        assert_eq!(
            route1.ordered_tools,
            vec!["search", "knowledge_search", "memory", "discover_tools"]
        );
        let deferred = deferred_tool_names(&available, &route1);
        assert!(deferred.contains(&"read_file".to_string()));
        assert!(deferred.contains(&"mcp_github_create_issue".to_string()));
        assert!(!deferred.contains(&"read_result".to_string()));

        let activated = vec![
            "mcp_slack_post".to_string(),
            "read_file".to_string(),
        ];
        let route2 = route_tools_with_mode(
            &messages,
            &available,
            ToolRoutingMode::OnDemand,
            &activated,
        );
        assert_eq!(route2.reason, "on_demand_activated");
        assert_eq!(
            &route2.ordered_tools[..route1.ordered_tools.len()],
            &route1.ordered_tools[..]
        );
        assert_eq!(
            &route2.ordered_tools[route1.ordered_tools.len()..],
            &["mcp_slack_post", "read_file"]
        );
    }
}
