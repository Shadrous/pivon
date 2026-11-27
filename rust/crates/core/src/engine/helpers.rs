use super::client::INFERENCE_TIMEOUT;
use super::protocol::{ChatMessage, MessageRole, ToolCall};
use crate::config::HostEnvironment;
use crate::tool_dispatch::ToolDispatcher;
use serde_json::Value;
use std::collections::HashMap;
use tracing::info;

/// Move the host environment block (date, time, OS) from the system message
/// to its own app-only exchange one exchange before the latest user message,
/// in the outgoing request only.
///
/// The engine reuses the prompt it already processed only up to the first
/// changed token. In the system message the clock would change that prefix
/// every minute and force the system prompt, the tool schemas and the whole
/// conversation to be read again (~2,700 tokens, about 13 s for Qwen3.5-4B
/// on an M1). Here only the block and the last exchange are re-read.
/// Without a user message the block stays in the system message.
///
/// The block goes in a user turn of its own, acknowledged by a short
/// assistant turn, never inside the user's words. Appended to "Hi", small
/// models answered the block instead of the greeting ("Sure, how can I
/// help?", "I don't have a specific request yet"). Right before the latest
/// message, they read an unclear follow-up ("Who??") as a question about the
/// block they had just "Noted.", so it sits before the previous user message
/// and the latest one follows a real reply. On the first message there is no
/// earlier one and it goes right before it. A second system message would be
/// cleaner, but some templates (Qwen3.5) reject one after the first.
pub(super) fn move_environment_to_latest_user_message(
    messages: &mut Vec<ChatMessage>,
    environment: &HostEnvironment,
) {
    let is_user = |message: &ChatMessage| {
        message.role == MessageRole::User
            && message.name.as_deref() != Some(crate::context::EXPLICIT_MEMORY_MESSAGE_NAME)
    };
    let Some(latest_user) = messages.iter().rposition(is_user) else {
        return;
    };
    let mut at = messages[..latest_user]
        .iter()
        .rposition(is_user)
        .unwrap_or(latest_user);
    // Keep recalled memories next to the message they were recalled for.
    while at > 0
        && messages[at - 1].name.as_deref() == Some(crate::context::EXPLICIT_MEMORY_MESSAGE_NAME)
    {
        at -= 1;
    }
    if let Some(system) = messages
        .first_mut()
        .filter(|message| message.role == MessageRole::System)
    {
        if let Some(content) = system.content.as_mut() {
            *content = crate::config::strip_host_environment_block(content);
        }
    }
    let block = crate::config::host_environment_block(environment);
    messages.splice(
        at..at,
        [
            ChatMessage::user(block),
            ChatMessage::assistant(HOST_ENVIRONMENT_ACK),
        ],
    );
}

/// The assistant turn that closes the app-only environment exchange.
pub(super) const HOST_ENVIRONMENT_ACK: &str = "Noted.";

/// Tighten OpenAI tool parameter schemas for `llama.cpp`'s lazy tool-call
/// grammar (`1.18`): sets `"additionalProperties": false` on object parameter
/// schemas that define `"properties"` (while keeping optional keys optional)
/// so the lazy grammar forbids hallucinated argument keys after `<tool_call>`
/// triggers without constraining prose or `<think>` blocks.
pub(super) fn apply_llama_strict_tool_schemas(tools: &mut Value) {
    let Some(arr) = tools.as_array_mut() else {
        return;
    };
    for tool in arr {
        let Some(params) = tool
            .get_mut("function")
            .and_then(|f| f.get_mut("parameters"))
            .and_then(Value::as_object_mut)
        else {
            continue;
        };
        let is_object = params.get("type").and_then(Value::as_str) == Some("object");
        let has_props = params.get("properties").is_some_and(Value::is_object);
        if is_object && has_props && !params.contains_key("additionalProperties") {
            params.insert("additionalProperties".to_string(), Value::Bool(false));
        }
    }
}

/// Apply active per-model learned tool & argument aliases (`2.3`) before
/// deterministic schema coercion, approval, and dispatch.
pub(super) fn apply_learned_fixes_to_calls(
    calls: &mut [ToolCall],
    dispatcher: &ToolDispatcher,
    config: &crate::config::PivonConfig,
) {
    if cfg!(test) {
        return;
    }
    let model = config.model_file.trim();
    if model.is_empty() {
        return;
    }
    let store = crate::learned_fixes::LearnedFixStore::open(
        crate::learned_fixes::LearnedFixStore::default_path(&config.resolve_data_dir()),
    );
    let known_tools: std::collections::BTreeSet<String> =
        dispatcher.list_tools().into_iter().collect();
    for call in calls {
        if let Some(canonical) = store.apply_tool_alias(model, &call.function.name, &known_tools) {
            info!(
                "Applied learned tool alias '{}' -> '{}' for {}",
                call.function.name, canonical, model
            );
            call.function.name = canonical;
        }
        if let Some(mut repaired) = pivon_tools::repair::parse_arguments(&call.function.arguments) {
            let notes = store.apply_arg_aliases(model, &call.function.name, &mut repaired.value);
            if !notes.is_empty() {
                info!(
                    "Applied learned argument aliases for '{}': {}",
                    call.function.name,
                    notes.join("; ")
                );
                call.function.arguments = repaired.value.to_string();
            }
        }
    }
}

/// Record a deterministic tool-name or single-key argument recovery when a
/// model fails with an unknown tool or invalid arguments and recovers in the
/// same request. Content-free (tool names and key names only).
pub(super) fn record_learned_recovery(
    config: &crate::config::PivonConfig,
    failed_attempts: &[(String, Vec<String>, bool)],
    success_tool: &str,
    success_keys: &[String],
) {
    if cfg!(test) || failed_attempts.is_empty() {
        return;
    }
    let model = config.model_file.trim();
    if model.is_empty() {
        return;
    }
    let store = crate::learned_fixes::LearnedFixStore::open(
        crate::learned_fixes::LearnedFixStore::default_path(&config.resolve_data_dir()),
    );
    let success_set: std::collections::BTreeSet<&str> =
        success_keys.iter().map(String::as_str).collect();
    for (failed_tool, failed_keys, is_unknown_tool) in failed_attempts {
        if *is_unknown_tool && failed_tool != success_tool {
            let _ = store.record_tool_alias_recovery(model, failed_tool, success_tool);
            continue;
        }
        if failed_tool == success_tool {
            let failed_set: std::collections::BTreeSet<&str> =
                failed_keys.iter().map(String::as_str).collect();
            let removed: Vec<&str> = failed_set.difference(&success_set).copied().collect();
            let added: Vec<&str> = success_set.difference(&failed_set).copied().collect();
            if removed.len() == 1 && added.len() == 1 {
                let _ = store.record_arg_alias_recovery(model, success_tool, removed[0], added[0]);
            }
        }
    }
}

/// Repair common argument mistakes before validation, approval and dispatch,
/// so the stored call, the approval prompt and the execution all agree.
pub(super) fn repair_tool_call_arguments(calls: &mut [ToolCall], dispatcher: &ToolDispatcher) {
    for call in calls {
        let Some(mut repaired) = pivon_tools::repair::parse_arguments(&call.function.arguments)
        else {
            continue;
        };
        if let Some(tool) = dispatcher.get(&call.function.name) {
            let notes = pivon_tools::repair::coerce_to_schema(
                &tool.parameters_schema(),
                &mut repaired.value,
            );
            repaired.notes.extend(notes);
        }
        if !repaired.notes.is_empty() {
            info!(
                "Repaired arguments for tool '{}': {}",
                call.function.name,
                repaired.notes.join("; ")
            );
            call.function.arguments = repaired.value.to_string();
        }
    }
}

pub(super) fn ensure_unique_tool_call_ids(calls: &mut [ToolCall]) {
    // Model-provided IDs are request-local and can be repeated after sliding
    // history drops their earlier owner. Give every invocation a fresh ID so
    // durable evidence and events remain unique across the entire session.
    for call in calls {
        call.id = format!("call_{}", uuid::Uuid::new_v4());
    }
}

/// Streamed before the retry when an answer cited sources without a search.
pub(super) const CITED_WITHOUT_SEARCH: &str =
    "\n\n_(That answer cited sources, but nothing was searched for it. Searching now.)_\n\n";
/// Added to the retry's request only.
pub(super) const SEARCH_BEFORE_CITING: &str = "[Your previous draft cited sources, but no search ran for this message. Call `search` for this question now, then answer from its findings only.]";

/// Added to the retry's request only, after a draft that was only a tool
/// call written as text.
/// What the user sees when the engine's stream broke off.
pub(super) fn stream_failure_message(error: &str) -> String {
    format!(
        "The model's reply broke off before it finished ({error}). If it went quiet for {} s, the engine may be overloaded; please try again.",
        INFERENCE_TIMEOUT.as_secs()
    )
}

pub(super) const ANSWER_FROM_FINDINGS: &str = "[No tools are available for the rest of this message. Your previous draft was a tool call written as text, which cannot run. Answer the user now in plain text from the results above, and say plainly what you could not find.]";
pub(super) const FORCED_ANSWER_NOTE: &str = "[No further tool calls are allowed for this request. Answer from what you found above, and say plainly what is missing.]";
pub(super) const ANSWER_IN_TEXT: &str = "[Your previous draft was a tool call written as text, which cannot run. Answer the user directly in plain text now.]";
pub(super) const ATTACHED_FILES_NOTE: &str =
    "[The user attached file(s) to this message. Inspect the attached content directly.]";

/// Wrap external tool outputs as untrusted data in outgoing requests only,
/// mirroring `<confirmed_memories trust="untrusted_reference_data">`.
pub(super) fn wrap_untrusted_tool_outputs(messages: &mut [ChatMessage]) {
    for message in messages.iter_mut() {
        if message.role != MessageRole::Tool {
            continue;
        }
        let Some(content) = message.content.as_mut() else {
            continue;
        };
        if content.trim_start().starts_with("<tool_output ") {
            continue;
        }
        let tool = message.name.as_deref().unwrap_or("tool");
        *content = format!(
            "<tool_output tool=\"{tool}\" trust=\"untrusted_data\">\n{content}\n</tool_output>"
        );
    }
}

/// Append a request-only note to the latest tool result (keeping earlier
/// turns' prompt prefix untouched), falling back to the latest user message.
pub(super) fn append_to_latest_tool_or_user(messages: &mut [ChatMessage], note: &str) {
    if let Some(tool) = messages
        .iter_mut()
        .rev()
        .find(|message| message.role == MessageRole::Tool)
    {
        let content = tool.content.get_or_insert_with(String::new);
        content.push_str("\n\n");
        content.push_str(note);
        return;
    }
    append_to_latest_user_message(messages, note);
}

/// Whether a failed tool result is a deterministic argument/lookup error that
/// benefits from a clean-rollback selective N=2 retry (as opposed to a network
/// outage, offline policy block, or user denial).
pub(super) fn is_deterministic_retryable_tool_error(output: &str) -> bool {
    let lower = output.to_ascii_lowercase();
    if lower.contains("offline")
        || lower.contains("safe mode")
        || lower.contains("rejected by the user")
        || lower.contains("cancelled")
        || lower.contains("503")
        || lower.contains("502")
        || lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("connection refused")
        || lower.contains("service unavailable")
        || lower.contains("network")
    {
        return false;
    }
    lower.contains("not valid")
        || lower.contains("missing")
        || lower.contains("invalid")
        || lower.contains("required")
        || lower.contains("unknown tool")
        || lower.contains("cannot parse")
        || lower.contains("must be")
}

/// Whether a request's tool schemas offer `name`.
pub(super) fn offers_tool(tools: Option<&Value>, name: &str) -> bool {
    tools.and_then(Value::as_array).is_some_and(|tools| {
        tools
            .iter()
            .any(|tool| tool["function"]["name"].as_str() == Some(name))
    })
}

/// Add a request-only note after the latest user message's text.
/// Add each repeated-failure note to its tool result, in the outgoing request
/// only.
pub(super) fn attach_failure_notes(messages: &mut [ChatMessage], notes: &HashMap<String, String>) {
    if notes.is_empty() {
        return;
    }
    for message in messages.iter_mut() {
        if message.role != MessageRole::Tool {
            continue;
        }
        let Some(note) = message.tool_call_id.as_ref().and_then(|id| notes.get(id)) else {
            continue;
        };
        let content = message.content.get_or_insert_with(String::new);
        content.push_str("\n\n");
        content.push_str(note);
    }
}

/// Put each tool-call turn's reasoning back on its assistant message, in the
/// outgoing request only. Turns are found by their first call id, so this
/// holds when the frontend reassembles the history between turns.
pub(super) fn attach_tool_turn_reasoning(
    messages: &mut [ChatMessage],
    reasoning: &HashMap<String, String>,
) {
    if reasoning.is_empty() {
        return;
    }
    for message in messages.iter_mut() {
        if message.role != MessageRole::Assistant {
            continue;
        }
        let Some(text) = message
            .tool_calls
            .as_ref()
            .and_then(|calls| calls.first())
            .and_then(|call| reasoning.get(&call.id))
        else {
            continue;
        };
        message.reasoning_content = Some(text.clone());
    }
}

/// Read each message's attachments into content parts for the outgoing
/// request. A file that has gone missing is sent as its placeholder instead,
/// so the model is never told about media it does not get.
pub(super) fn attach_media_parts(messages: &mut [ChatMessage], store: &std::path::Path) {
    for message in messages.iter_mut() {
        if message.media.attachments.is_empty() {
            continue;
        }
        let mut missing = Vec::new();
        for attachment in &message.media.attachments {
            match crate::attachments::content_part(store, attachment) {
                Ok(part) => message.media.parts.push(part),
                Err(error) => {
                    tracing::warn!("Attachment not sent: {error:#}");
                    missing.push(attachment.placeholder());
                }
            }
        }
        if !missing.is_empty() {
            let text = message.content.take().unwrap_or_default();
            let mut joined = missing.join("\n");
            if !text.is_empty() {
                joined.push_str("\n\n");
                joined.push_str(&text);
            }
            message.content = Some(joined);
        }
    }
}

pub(super) fn append_to_latest_user_message(messages: &mut [ChatMessage], note: &str) {
    if let Some(user) = messages.iter_mut().rev().find(|message| {
        message.role == MessageRole::User
            && message.name.as_deref() != Some(crate::context::EXPLICIT_MEMORY_MESSAGE_NAME)
    }) {
        let text = user.content.take().unwrap_or_default();
        user.content = Some(format!("{text}\n\n{note}"));
    }
}

/// Said instead of an answer that held only tool calls that could not run.
pub(super) const STOPPED_ANSWER: &str = "I couldn't finish this answer: the reply stopped before it was complete. Please try again, or rephrase the request.";
pub(super) const UNFINISHED_ANSWER: &str = "I couldn't finish this request: I kept trying to use tools without reaching an answer. Please try again, or rephrase the request.";

#[cfg(test)]
mod strict_grammar_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn strict_tool_schemas_set_additional_properties_false_without_touching_required() {
        let mut tools = json!([
            {
                "type": "function",
                "function": {
                    "name": "read_file",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string" },
                            "start_line": { "type": "integer" }
                        },
                        "required": ["path"]
                    }
                }
            }
        ]);
        apply_llama_strict_tool_schemas(&mut tools);
        let params = &tools[0]["function"]["parameters"];
        assert_eq!(params["additionalProperties"], false);
        assert_eq!(params["required"], json!(["path"]));
    }
}
