use crate::native_diagnostics::{DiagnosticPhase, NativeDiagnostic, RequestDiagnostics};
use crate::process::ProcessRegistry;
use crate::tool_dispatch::CleanupStatus;
use anyhow::Result;
use pivon_memory::search_graph::models::SourceEvidence;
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
///
/// Serialized by hand: a message with media goes out as OpenAI content parts
/// (the media, then the text); every other message keeps plain text content.
#[derive(Debug, Clone, Deserialize)]
pub struct ChatMessage {
    pub role: MessageRole,
    pub content: Option<String>,
    pub name: Option<String>,
    pub tool_call_id: Option<String>,
    pub tool_calls: Option<Vec<ToolCall>>,
    /// The model's reasoning before these tool calls, sent back on the later
    /// turns of the same request only (Qwen3.5 and LFM3 templates render it
    /// after the latest user message). Never stored.
    #[serde(default)]
    pub reasoning_content: Option<String>,
    /// Attachments sent to the model with this message.
    #[serde(skip)]
    pub media: MessageMedia,
}

/// Attachments a message carries to the model. Ones the model cannot read,
/// or that the window had no room for, are already text placeholders in
/// `content` and are not listed here.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MessageMedia {
    pub attachments: Vec<crate::attachments::MessageAttachment>,
    /// Their context cost for the loaded model.
    pub tokens: usize,
    /// Content parts, filled for the outgoing request only.
    pub parts: Vec<Value>,
}

impl Serialize for ChatMessage {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("role", &self.role)?;
        if self.media.parts.is_empty() {
            if let Some(content) = &self.content {
                map.serialize_entry("content", content)?;
            }
        } else {
            let mut parts = self.media.parts.clone();
            if let Some(text) = self.content.as_deref().filter(|text| !text.is_empty()) {
                parts.push(serde_json::json!({"type": "text", "text": text}));
            }
            map.serialize_entry("content", &parts)?;
        }
        if let Some(name) = &self.name {
            map.serialize_entry("name", name)?;
        }
        if let Some(id) = &self.tool_call_id {
            map.serialize_entry("tool_call_id", id)?;
        }
        if let Some(calls) = &self.tool_calls {
            map.serialize_entry("tool_calls", calls)?;
        }
        if let Some(reasoning) = &self.reasoning_content {
            map.serialize_entry("reasoning_content", reasoning)?;
        }
        map.end()
    }
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::System,
            content: Some(content.into()),
            name: None,
            tool_call_id: None,
            tool_calls: None,
            reasoning_content: None,
            media: MessageMedia::default(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::User,
            content: Some(content.into()),
            name: None,
            tool_call_id: None,
            tool_calls: None,
            reasoning_content: None,
            media: MessageMedia::default(),
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::Assistant,
            content: Some(content.into()),
            name: None,
            tool_call_id: None,
            tool_calls: None,
            reasoning_content: None,
            media: MessageMedia::default(),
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
            reasoning_content: None,
            media: MessageMedia::default(),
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
        let bytes = message.content.as_deref().unwrap_or_default().len()
            + message
                .reasoning_content
                .as_deref()
                .unwrap_or_default()
                .len();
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
        outcome: pivon_memory::ToolOutcomeStatus,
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
    pub(super) outcome: pivon_memory::ToolOutcomeStatus,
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
    /// Answer text already sent that turned out to be a draft: remove this
    /// exact text from the end of the response shown so far.
    Retract(String),
}
