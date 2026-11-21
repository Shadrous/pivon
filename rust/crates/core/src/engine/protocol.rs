use crate::native_diagnostics::{DiagnosticPhase, NativeDiagnostic, RequestDiagnostics};
use crate::process::ProcessRegistry;
use crate::tool_dispatch::CleanupStatus;
use anyhow::Result;
use piertanova_memory::search_graph::models::SourceEvidence;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Role of a message in the conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    System,
    User,
    Assistant,
    Tool,
}

/// Tool call requested by the model.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type", default = "default_function_type")]
    pub call_type: String,
    pub function: FunctionCall,
}

fn default_function_type() -> String {
    "function".to_string()
}

/// Function name and JSON string arguments in a tool call.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FunctionCall {
    pub name: String,
    pub arguments: String,
}

/// A single message in a conversation, with optional tool call support.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: MessageRole,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::System,
            content: Some(content.into()),
            name: None,
            tool_call_id: None,
            tool_calls: None,
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::User,
            content: Some(content.into()),
            name: None,
            tool_call_id: None,
            tool_calls: None,
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::Assistant,
            content: Some(content.into()),
            name: None,
            tool_call_id: None,
            tool_calls: None,
        }
    }

    pub fn tool(
        content: impl Into<String>,
        tool_call_id: impl Into<String>,
        name: impl Into<String>,
    ) -> Self {
        Self {
            role: MessageRole::Tool,
            content: Some(content.into()),
            name: Some(name.into()),
            tool_call_id: Some(tool_call_id.into()),
            tool_calls: None,
        }
    }
}

#[derive(Serialize)]
pub(super) struct ChatCompletionRequest<'a> {
    pub(super) model: &'a str,
    pub(super) messages: &'a [ChatMessage],
    /// Sampling overrides and the thinking budget; empty sampling leaves it
    /// to the model's own settings.
    #[serde(flatten)]
    pub(super) extra: serde_json::Map<String, Value>,
    pub(super) max_tokens: usize,
    pub(super) chat_template_kwargs: Value,
    pub(super) stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) tools: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) tool_choice: Option<&'a str>,
}

pub(super) fn request_diagnostics(
    request: &ChatCompletionRequest<'_>,
    context_length: usize,
    thinking_enabled: bool,
    tool_turn: usize,
) -> Result<RequestDiagnostics> {
    let mut details = RequestDiagnostics {
        payload_bytes: serde_json::to_vec(request)?.len(),
        message_count: request.messages.len(),
        system_message_count: 0,
        system_content_bytes: 0,
        user_message_count: 0,
        user_content_bytes: 0,
        assistant_message_count: 0,
        assistant_content_bytes: 0,
        tool_message_count: 0,
        tool_content_bytes: 0,
        tool_count: request
            .tools
            .as_ref()
            .and_then(Value::as_array)
            .map_or(0, |array| array.len()),
        tool_schema_bytes: request.tools.as_ref().map_or(0, |schema| {
            serde_json::to_vec(schema).map_or(0, |bytes| bytes.len())
        }),
        max_tokens: Some(request.max_tokens),
        context_length,
        thinking_enabled,
        tool_turn,
    };
    for message in request.messages {
        let bytes = message.content.as_deref().unwrap_or_default().len();
        match &message.role {
            MessageRole::System => {
                details.system_message_count += 1;
                details.system_content_bytes += bytes;
            }
            MessageRole::User => {
                details.user_message_count += 1;
                details.user_content_bytes += bytes;
            }
            MessageRole::Assistant => {
                details.assistant_message_count += 1;
                details.assistant_content_bytes += bytes;
            }
            MessageRole::Tool => {
                details.tool_message_count += 1;
                details.tool_content_bytes += bytes;
            }
        }
    }
    Ok(details)
}

pub(super) fn record_request_built(
    diagnostic: Option<&NativeDiagnostic>,
    request: &ChatCompletionRequest<'_>,
    context_length: usize,
    thinking_enabled: bool,
    tool_turn: usize,
) -> Result<()> {
    if let Some(diagnostic) = diagnostic {
        diagnostic.record_request_built(request_diagnostics(
            request,
            context_length,
            thinking_enabled,
            tool_turn,
        )?)?;
        if tool_turn == 1 {
            diagnostic.record_phase(DiagnosticPhase::FirstRequest)?;
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
pub(super) struct ChatCompletionResponse {
    pub(super) choices: Vec<ChatChoice>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct ChatChoice {
    pub(super) message: ChatResponseMessage,
}

#[derive(Serialize, Deserialize)]
pub(super) struct ChatResponseMessage {
    pub(super) content: Option<String>,
    pub(super) tool_calls: Option<Vec<ToolCall>>,
}

#[derive(Deserialize)]
pub(super) struct ChatStreamChunk {
    pub(super) choices: Vec<ChatStreamChoice>,
}

#[derive(Deserialize)]
pub(super) struct ChatStreamChoice {
    pub(super) delta: ChatStreamDelta,
    /// `length` when the engine stopped at the token limit.
    #[serde(default)]
    pub(super) finish_reason: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct ChatStreamDelta {
    pub(super) content: Option<String>,
    pub(super) reasoning_content: Option<String>,
    pub(super) tool_calls: Option<Vec<ChatStreamToolCall>>,
}

#[derive(Deserialize)]
pub(super) struct ChatStreamToolCall {
    pub(super) index: Option<usize>,
    pub(super) id: Option<String>,
    #[serde(rename = "type")]
    pub(super) call_type: Option<String>,
    pub(super) function: Option<ChatStreamFunctionCall>,
}

#[derive(Deserialize)]
pub(super) struct ChatStreamFunctionCall {
    pub(super) name: Option<String>,
    pub(super) arguments: Option<String>,
}

/// Events emitted during multi-turn tool calling.
pub enum ToolEngineEvent<'a> {
    /// The complete assistant tool-call envelope for one protocol turn.
    ///
    /// This is emitted before any tool result so persistence can retain the
    /// OpenAI-required assistant record and all calls as one group.
    AssistantToolCalls { calls: &'a [ToolCall] },
    CallingTool {
        call_id: &'a str,
        name: &'a str,
        arguments: &'a Value,
    },
    ToolResult {
        call_id: &'a str,
        name: &'a str,
        output: &'a str,
        success: bool,
        sources: &'a [SourceEvidence],
    },
    /// A generation ended early: it looped, or hit the token limit.
    GenerationStopped {
        reason: crate::stream_watch::GenerationStop,
    },
    /// A tool failed with the same error as before in this request; `count`
    /// is how many times. From the second, the model is told so.
    RepeatedToolFailure { name: &'a str, count: usize },
    /// A harness rule decided something (routing, a retry, a skip, an Auto
    /// thinking choice). Codes are fixed strings with no request content;
    /// the usage journal counts them.
    Decision { code: &'static str },
}

pub(super) struct ToolExecutionRecord {
    pub(super) index: usize,
    pub(super) call_id: String,
    pub(super) tool_name: String,
    pub(super) output: String,
    pub(super) success: bool,
    pub(super) sources: Vec<SourceEvidence>,
    pub(super) cleanup: Option<CleanupStatus>,
}

/// RAII guard for one counted inference lease.
pub(super) struct GenerationGuard {
    pub(super) _lease: crate::process::InferenceLease,
}

impl GenerationGuard {
    pub(super) async fn new() -> Result<Self> {
        Ok(Self {
            _lease: ProcessRegistry::global().acquire_inference_lease().await?,
        })
    }
}

/// Event emitted during detailed streaming inference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamChunkEvent {
    Thought(String),
    Content(String),
}
