//! Per-request model interface. Control actions never enter the tool dispatcher.
use super::stream_parser::PartialToolCall;
use crate::config::PivonConfig;
use serde::Deserialize;
use serde_json::{json, Value};

pub(super) const SUBMIT: &str = "submit_answer";
pub(super) const MORE: &str = "discover_tools";
pub(super) const GUIDE: &str = "Use the supplied information when sufficient. Search local sources only for relevant local evidence. Work concisely. Finish with submit_answer containing only the requested answer.";
pub(super) const EXPANDED: &str =
    "The available tool list is now expanded. Choose an operation only if needed.";
pub(super) const INVALID: &str =
    "Use one offered action with its required arguments. Submit the final answer separately.";

fn name(def: &Value) -> &str {
    def["function"]["name"].as_str().unwrap_or_default()
}

pub(super) fn enabled(config: &PivonConfig) -> bool {
    config.progressive_tools || config.defer_tools || config.structured_answers == Some(true)
}

pub(super) fn configure(defs: &mut Vec<Value>, expanded: bool, config: &PivonConfig) {
    if !expanded && (config.progressive_tools || config.defer_tools) {
        let count = defs.len();
        defs.retain(|d| {
            if config.defer_tools {
                return name(d) == "read_result";
            }
            matches!(
                name(d),
                "read_file" | "list_dir" | "ripgrep_search" | "compute" | "read_result"
            )
        });
        if defs.len() < count {
            let description = if config.defer_tools {
                "Request operations only when the task needs a file, personal record, external information or an action. This reveals the available tools."
            } else {
                "Show other available operations for memory, history, indexed knowledge, web, editing, scheduling, skills, system or connected tools. Does not execute them."
            };
            defs.push(json!({"type":"function","function":{
                "name":MORE,
                "description":description,
                "parameters":{"type":"object","properties":{},"required":[],"additionalProperties":false}
            }}));
        }
    }
    if !config
        .structured_answers
        .unwrap_or(config.progressive_tools)
    {
        return;
    }
    defs.push(json!({"type":"function","function":{
        "name":SUBMIT,"description":"Submit the final answer and finish.",
        "parameters":{"type":"object","properties":{"answer":{"type":"string"}},"required":["answer"],"additionalProperties":false}
    }}));
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    answer: String,
}

#[derive(Debug, PartialEq)]
pub(super) enum Action {
    Answer(String),
    Expand,
    Invalid,
    Normal,
}

pub(super) fn classify(calls: &[PartialToolCall], tools: Option<&Value>, forced: bool) -> Action {
    if forced || calls.is_empty() {
        return Action::Normal;
    }
    if calls
        .iter()
        .any(|c| !super::helpers::offers_tool(tools, &c.name))
    {
        return Action::Invalid;
    }
    if !calls
        .iter()
        .any(|c| matches!(c.name.as_str(), SUBMIT | MORE))
    {
        return Action::Normal;
    }
    let [call] = calls else {
        return Action::Invalid;
    };
    match call.name.as_str() {
        SUBMIT => match serde_json::from_str::<Answer>(&call.arguments) {
            Ok(a) if !a.answer.trim().is_empty() => Action::Answer(a.answer),
            _ => Action::Invalid,
        },
        MORE if serde_json::from_str::<Value>(&call.arguments).ok() == Some(json!({})) => {
            Action::Expand
        }
        _ => Action::Invalid,
    }
}

#[cfg(test)]
mod tests;
