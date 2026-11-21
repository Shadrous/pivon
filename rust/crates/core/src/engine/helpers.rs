use super::client::INFERENCE_TIMEOUT;
use super::protocol::{ChatMessage, MessageRole, ToolCall};
use crate::config::HostEnvironment;
use crate::tool_dispatch::ToolDispatcher;
use serde_json::Value;
use std::collections::HashMap;
use tracing::info;

/// Move the host environment block (date, time, OS) from the system message
/// to the end of the latest user message, in the outgoing request only.
///
/// The engine reuses the prompt it already processed only up to the first
/// changed token. In the system message the clock would change that prefix
/// every minute and force the system prompt, the tool schemas and the whole
/// conversation to be read again (~2,700 tokens, about 13 s for Qwen3.5-4B
/// on an M1). Next to the latest message only that exchange is re-read. The
/// same text moves, so request accounting is unchanged. Without a user
/// message the block stays in the system message.
///
/// The user's words come first and the block follows, labelled as app-added
/// background (see `config::HOST_ENVIRONMENT_LABEL` and the stable rule in
/// the system prompt). Placed first and unlabelled, small models read it as
/// the user's message and answer it ("Thanks for sharing your environment
/// details").
pub(super) fn move_environment_to_latest_user_message(
    messages: &mut [ChatMessage],
    environment: &HostEnvironment,
) {
    let Some(latest_user) = messages.iter().rposition(|message| {
        message.role == MessageRole::User
            && message.name.as_deref() != Some(crate::context::EXPLICIT_MEMORY_MESSAGE_NAME)
    }) else {
        return;
    };
    if let Some(system) = messages
        .first_mut()
        .filter(|message| message.role == MessageRole::System)
    {
        if let Some(content) = system.content.as_mut() {
            *content = crate::config::strip_host_environment_block(content);
        }
    }
    let block = crate::config::host_environment_block(environment);
    let user = &mut messages[latest_user];
    let text = user.content.take().unwrap_or_default();
    user.content = Some(if text.is_empty() {
        block
    } else {
        format!("{text}\n\n{block}")
    });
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
pub(super) const ANSWER_IN_TEXT: &str = "[Your previous draft was a tool call written as text, which cannot run. Answer the user directly in plain text now.]";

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
