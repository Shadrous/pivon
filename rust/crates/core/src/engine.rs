use crate::config::PiertanovaConfig;
use crate::context::{ContextAccounting, TokenCounter};
use crate::tool_dispatch::ToolDispatcher;
use anyhow::{Context, Result};
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
#[cfg(test)]
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

fn is_loopback_url(url: &reqwest::Url) -> bool {
    url.host_str().is_some_and(is_loopback_host)
}

/// Validate inference redirect destinations synchronously before reqwest
/// forwards a request to them. Local inference may remain loopback-only while
/// offline; remote destinations require the current public-network policy.
fn inference_redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        let source_is_loopback = attempt.previous().first().is_some_and(is_loopback_url);
        let destination_is_loopback = is_loopback_url(attempt.url());

        if source_is_loopback && !destination_is_loopback {
            return attempt.error("loopback inference cannot redirect to a public host");
        }
        if !destination_is_loopback
            && !piertanova_tools::ToolExecutionPolicy::current()
                .allows(piertanova_tools::ToolCapability::PublicNetwork)
        {
            return attempt.error("remote inference redirect revoked by application policy");
        }

        attempt.follow()
    })
}

async fn send_inference_request(
    request: reqwest::RequestBuilder,
    server_host: &str,
) -> Result<reqwest::Response> {
    if is_loopback_host(server_host) {
        request
            .send()
            .await
            .context("Failed to send chat completion request to llama-server")
    } else {
        piertanova_tools::run_with_public_policy(
            async move { request.send().await.map_err(anyhow::Error::from) },
            "remote inference",
        )
        .await
    }
}

/// Await the next inference event while retaining the live cancellation and
/// network-policy boundaries. The policy wrapper must own the pending
/// `stream.next()` future so revocation also interrupts a stalled response.
async fn next_inference_stream_item<S, T, E>(
    stream: &mut S,
    remote: bool,
    cancel_token: Option<&CancellationToken>,
) -> Result<Option<Result<T, E>>>
where
    S: futures_core::Stream<Item = Result<T, E>> + Unpin,
{
    let next_item = async {
        if remote {
            piertanova_tools::run_with_public_policy(
                async { Ok::<_, anyhow::Error>(stream.next().await) },
                "remote inference",
            )
            .await
        } else {
            Ok(stream.next().await)
        }
    };

    if let Some(token) = cancel_token {
        tokio::select! {
            item = next_item => item,
            _ = token.cancelled() => anyhow::bail!("Inference cancelled by user."),
        }
    } else {
        next_item.await
    }
}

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
struct ChatCompletionRequest<'a> {
    model: &'a str,
    messages: &'a [ChatMessage],
    temperature: f32,
    max_tokens: usize,
    chat_template_kwargs: Value,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<&'a str>,
}

#[derive(Serialize, Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Serialize, Deserialize)]
struct ChatChoice {
    message: ChatResponseMessage,
}

#[derive(Serialize, Deserialize)]
struct ChatResponseMessage {
    content: Option<String>,
    tool_calls: Option<Vec<ToolCall>>,
}

#[derive(Deserialize)]
struct ChatStreamChunk {
    choices: Vec<ChatStreamChoice>,
}

#[derive(Deserialize)]
struct ChatStreamChoice {
    delta: ChatStreamDelta,
}

#[derive(Deserialize)]
struct ChatStreamDelta {
    content: Option<String>,
    reasoning_content: Option<String>,
    tool_calls: Option<Vec<ChatStreamToolCall>>,
}

#[derive(Deserialize)]
struct ChatStreamToolCall {
    index: Option<usize>,
    id: Option<String>,
    #[serde(rename = "type")]
    call_type: Option<String>,
    function: Option<ChatStreamFunctionCall>,
}

#[derive(Deserialize)]
struct ChatStreamFunctionCall {
    name: Option<String>,
    arguments: Option<String>,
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
    },
}

pub use crate::process::LlamaServerProcess;
use crate::process::ProcessRegistry;

/// RAII guard for one counted inference lease.
struct GenerationGuard {
    _lease: crate::process::InferenceLease,
}

impl GenerationGuard {
    async fn new() -> Result<Self> {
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

/// Incrementally separates model reasoning tags from answer text.
///
/// llama-server may split an opening or closing tag across SSE chunks. Keeping
/// the partial tag in this parser prevents it from leaking into the visible
/// response while still forwarding thought text as soon as it is available.
struct StreamTextParser {
    buffer: String,
    in_thought: bool,
}

#[derive(Default)]
struct PartialToolCall {
    id: String,
    call_type: String,
    name: String,
    arguments: String,
}

impl StreamTextParser {
    fn new() -> Self {
        Self {
            buffer: String::new(),
            in_thought: false,
        }
    }

    fn process<F>(&mut self, chunk: &str, emit: &mut F, full_content: &mut String)
    where
        F: FnMut(StreamChunkEvent),
    {
        self.buffer.push_str(chunk);

        loop {
            if self.in_thought {
                if let Some((index, tag_len)) =
                    find_first_tag(&self.buffer, &["</thought>", "</think>"])
                {
                    self.emit_thought(&self.buffer[..index], emit);
                    self.buffer.drain(..index + tag_len);
                    self.in_thought = false;
                    continue;
                }

                let keep = partial_tag_suffix_length(&self.buffer, &["</thought>", "</think>"]);
                let emit_len = self.buffer.len().saturating_sub(keep);
                if emit_len > 0 {
                    let text = self.buffer[..emit_len].to_string();
                    self.buffer.drain(..emit_len);
                    self.emit_thought(&text, emit);
                }
                break;
            }

            if let Some((index, tag_len)) = find_first_tag(&self.buffer, &["<thought>", "<think>"])
            {
                self.emit_content(&self.buffer[..index], emit, full_content);
                self.buffer.drain(..index + tag_len);
                self.in_thought = true;
                continue;
            }

            let keep = partial_tag_suffix_length(&self.buffer, &["<thought>", "<think>"]);
            let emit_len = self.buffer.len().saturating_sub(keep);
            if emit_len > 0 {
                let text = self.buffer[..emit_len].to_string();
                self.buffer.drain(..emit_len);
                self.emit_content(&text, emit, full_content);
            }
            break;
        }
    }

    fn flush<F>(&mut self, emit: &mut F, full_content: &mut String)
    where
        F: FnMut(StreamChunkEvent),
    {
        let remaining = std::mem::take(&mut self.buffer);
        if self.in_thought {
            self.emit_thought(&remaining, emit);
        } else {
            self.emit_content(&remaining, emit, full_content);
        }
    }

    fn emit_thought<F>(&self, text: &str, emit: &mut F)
    where
        F: FnMut(StreamChunkEvent),
    {
        if !text.is_empty() {
            emit(StreamChunkEvent::Thought(text.to_string()));
        }
    }

    fn emit_content<F>(&self, text: &str, emit: &mut F, full_content: &mut String)
    where
        F: FnMut(StreamChunkEvent),
    {
        if !text.is_empty() {
            full_content.push_str(text);
            emit(StreamChunkEvent::Content(text.to_string()));
        }
    }
}

fn find_first_tag(input: &str, tags: &[&str]) -> Option<(usize, usize)> {
    tags.iter()
        .filter_map(|tag| input.find(tag).map(|index| (index, tag.len())))
        .min_by_key(|(index, _)| *index)
}

fn partial_tag_suffix_length(input: &str, tags: &[&str]) -> usize {
    tags.iter()
        .map(|tag| {
            (1..tag.len().min(input.len()) + 1)
                .rev()
                .find(|length| input.ends_with(&tag[..*length]))
                .unwrap_or(0)
        })
        .max()
        .unwrap_or(0)
}

/// The core inference engine, managing llama-server and streaming completions.
pub struct InferenceEngine {
    client: reqwest::Client,
    config: PiertanovaConfig,
    model_name: String,
}

impl InferenceEngine {
    /// Initialize the inference engine and ensure llama-server is healthy.
    pub async fn load(config: &PiertanovaConfig) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .redirect(inference_redirect_policy())
            .build()?;

        let global_registry = ProcessRegistry::global();
        let startup_ms = global_registry.ensure_server_ready(config, &client).await?;
        info!(
            "llama-server is ready for inference (startup {} ms).",
            startup_ms
        );

        Ok(Self {
            client,
            config: config.clone(),
            model_name: config.model_file.clone(),
        })
    }

    /// Display name of the loaded model.
    pub fn model_name(&self) -> &str {
        &self.model_name
    }

    /// Check if the engine is loaded and active.
    pub fn is_loaded(&self) -> bool {
        ProcessRegistry::global().lifecycle_state() == crate::process::LifecycleState::Ready
    }

    /// Unload the model and terminate llama-server, freeing 100% of GPU VRAM.
    pub fn unload(&mut self) {
        let registry = ProcessRegistry::global();
        tokio::spawn(async move {
            let _ = registry.unload_server().await;
        });
    }

    /// Unload the model and wait until the managed process has exited.
    /// Frontends use this before a reload or an explicit offload so a new
    /// model never races the previous llama-server instance.
    pub async fn unload_async(&mut self) -> Result<u64> {
        ProcessRegistry::global().unload_server().await
    }

    /// Prepare chat messages, ensuring grounded environment context, tool guidance, and thinking suppression.
    fn prepare_messages(&self, messages: &[ChatMessage]) -> Vec<ChatMessage> {
        let mut prepared = messages.to_vec();
        let grounded = self.config.build_grounded_system_prompt();

        if let Some(first) = prepared.first_mut() {
            if first.role == MessageRole::System {
                if let Some(ref mut content) = first.content {
                    if !content.contains("<host_environment>") {
                        content.push_str("\n\n");
                        content.push_str(&grounded);
                    }
                    if self.config.disable_thinking && !content.contains("Do not use <thought>") {
                        content.push_str(
                            " Respond directly and concisely. Do not use <thought> tags.",
                        );
                    }
                }
            } else {
                prepared.insert(0, ChatMessage::system(&grounded));
            }
        } else {
            prepared.push(ChatMessage::system(&grounded));
        }

        prepared
    }

    /// Send a single-shot chat completion request.
    pub async fn chat(&self, messages: &[ChatMessage]) -> Result<String> {
        self.config.validate_offline_endpoints()?;
        let _guard = GenerationGuard::new().await?;
        let url = format!(
            "http://{}:{}/v1/chat/completions",
            self.config.server_host, self.config.server_port
        );

        let prepared_messages = self.prepare_messages(messages);

        let req_body = ChatCompletionRequest {
            model: &self.config.model_file,
            messages: &prepared_messages,
            temperature: self.config.temperature,
            max_tokens: self.config.effective_max_tokens(),
            chat_template_kwargs: self.config.chat_template_kwargs(),
            stream: false,
            tools: None,
            tool_choice: None,
        };

        let resp = send_inference_request(
            self.client.post(&url).json(&req_body),
            &self.config.server_host,
        )
        .await?;

        if !resp.status().is_success() {
            let err_text = resp.text().await.unwrap_or_default();
            anyhow::bail!("llama-server error: {}", err_text);
        }

        let parsed: ChatCompletionResponse = if is_loopback_host(&self.config.server_host) {
            resp.json()
                .await
                .context("Failed to parse chat response from llama-server")?
        } else {
            let body =
                piertanova_tools::read_public_response_body(resp, "remote inference").await?;
            serde_json::from_slice(&body)
                .context("Failed to parse chat response from llama-server")?
        };

        let mut content = parsed
            .choices
            .into_iter()
            .next()
            .and_then(|c| c.message.content)
            .unwrap_or_default();

        if self.config.disable_thinking {
            content = strip_thought_tags(&content);
        }

        ProcessRegistry::global().record_activity();
        Ok(content)
    }

    /// Send a streaming chat completion request and yield tokens in real time.
    pub async fn chat_stream<F>(&self, messages: &[ChatMessage], mut on_token: F) -> Result<String>
    where
        F: FnMut(&str) + Send,
    {
        self.chat_stream_detailed(
            messages,
            |event| {
                if let StreamChunkEvent::Content(delta) = event {
                    on_token(&delta);
                }
            },
            None,
        )
        .await
    }

    /// Send a streaming chat completion request yielding structured thought and content tokens, with cancellation support.
    pub async fn chat_stream_detailed<F>(
        &self,
        messages: &[ChatMessage],
        mut on_chunk: F,
        cancel_token: Option<CancellationToken>,
    ) -> Result<String>
    where
        F: FnMut(StreamChunkEvent) + Send,
    {
        self.config.validate_offline_endpoints()?;
        let _guard = GenerationGuard::new().await?;
        let url = format!(
            "http://{}:{}/v1/chat/completions",
            self.config.server_host, self.config.server_port
        );

        let prepared_messages = self.prepare_messages(messages);

        let req_body = ChatCompletionRequest {
            model: &self.config.model_file,
            messages: &prepared_messages,
            temperature: self.config.temperature,
            max_tokens: self.config.effective_max_tokens(),
            chat_template_kwargs: self.config.chat_template_kwargs(),
            stream: true,
            tools: None,
            tool_choice: None,
        };

        let req_future = send_inference_request(
            self.client.post(&url).json(&req_body),
            &self.config.server_host,
        );

        let resp = if let Some(ref token) = cancel_token {
            tokio::select! {
                res = req_future => {
                    res?
                }
                _ = token.cancelled() => {
                    anyhow::bail!("Streaming cancelled by user.");
                }
            }
        } else {
            req_future
                .await
                .context("Failed to send streaming request to llama-server")?
        };

        if !resp.status().is_success() {
            let err_text = resp.text().await.unwrap_or_default();
            anyhow::bail!("llama-server streaming error: {}", err_text);
        }

        let mut stream = resp.bytes_stream().eventsource();
        let mut full_response = String::new();
        let mut in_thought_block = false;

        loop {
            let next_item = next_inference_stream_item(
                &mut stream,
                !is_loopback_host(&self.config.server_host),
                cancel_token.as_ref(),
            )
            .await?;

            let event_res = match next_item {
                Some(res) => res,
                None => break,
            };

            match event_res {
                Ok(event) => {
                    if event.data == "[DONE]" {
                        break;
                    }

                    if let Ok(chunk) = serde_json::from_str::<ChatStreamChunk>(&event.data) {
                        for choice in chunk.choices {
                            if let Some(delta) = choice.delta.content {
                                if !delta.is_empty() {
                                    if delta.contains("<thought>") {
                                        in_thought_block = true;
                                        let parts: Vec<&str> = delta.split("<thought>").collect();
                                        if !parts[0].is_empty() {
                                            on_chunk(StreamChunkEvent::Content(
                                                parts[0].to_string(),
                                            ));
                                            full_response.push_str(parts[0]);
                                        }
                                        if parts.len() > 1
                                            && !parts[1].is_empty()
                                            && !self.config.disable_thinking
                                        {
                                            on_chunk(StreamChunkEvent::Thought(
                                                parts[1].to_string(),
                                            ));
                                        }
                                        continue;
                                    }

                                    if delta.contains("</thought>") {
                                        in_thought_block = false;
                                        let parts: Vec<&str> = delta.split("</thought>").collect();
                                        if parts.len() > 1 && !parts[1].is_empty() {
                                            on_chunk(StreamChunkEvent::Content(
                                                parts[1].to_string(),
                                            ));
                                            full_response.push_str(parts[1]);
                                        }
                                        continue;
                                    }

                                    if in_thought_block {
                                        if !self.config.disable_thinking {
                                            on_chunk(StreamChunkEvent::Thought(delta.clone()));
                                        }
                                    } else {
                                        on_chunk(StreamChunkEvent::Content(delta.clone()));
                                        full_response.push_str(&delta);
                                    }
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    warn!("Error in event stream: {}", e);
                    break;
                }
            }
        }

        Ok(full_response)
    }

    /// Multi-turn tool execution loop with synchronous permission gating.
    pub async fn chat_with_tools<A, E>(
        &self,
        messages: &mut Vec<ChatMessage>,
        dispatcher: &ToolDispatcher,
        should_approve: A,
        on_event: E,
    ) -> Result<String>
    where
        A: Fn(&str, &Value) -> bool + Send + Sync,
        E: FnMut(ToolEngineEvent) -> Result<()> + Send,
    {
        self.chat_with_tools_async_approval(
            messages,
            dispatcher,
            |_call_id, tool, args| {
                let approved = should_approve(&tool, &args);
                async move { approved }
            },
            on_event,
            None,
        )
        .await
    }

    /// Multi-turn tool execution loop with asynchronous permission gating and cancellation support.
    pub async fn chat_with_tools_async_approval<F, Fut, E>(
        &self,
        messages: &mut Vec<ChatMessage>,
        dispatcher: &ToolDispatcher,
        should_approve: F,
        on_event: E,
        cancel_token: Option<CancellationToken>,
    ) -> Result<String>
    where
        F: Fn(String, String, Value) -> Fut + Send + Sync,
        Fut: std::future::Future<Output = bool> + Send,
        E: FnMut(ToolEngineEvent) -> Result<()> + Send,
    {
        self.chat_with_tools_async_approval_streaming(
            messages,
            dispatcher,
            should_approve,
            on_event,
            |_| {},
            cancel_token,
        )
        .await
    }

    /// Multi-turn tool execution with streaming thought/content callbacks.
    pub async fn chat_with_tools_async_approval_streaming<F, Fut, E, C>(
        &self,
        messages: &mut Vec<ChatMessage>,
        dispatcher: &ToolDispatcher,
        should_approve: F,
        on_event: E,
        on_chunk: C,
        cancel_token: Option<CancellationToken>,
    ) -> Result<String>
    where
        F: Fn(String, String, Value) -> Fut + Send + Sync,
        Fut: std::future::Future<Output = bool> + Send,
        E: FnMut(ToolEngineEvent) -> Result<()> + Send,
        C: FnMut(StreamChunkEvent) + Send,
    {
        self.chat_with_tools_async_approval_streaming_with_accounting(
            messages,
            dispatcher,
            should_approve,
            on_event,
            on_chunk,
            |_| {},
            None,
            cancel_token,
        )
        .await
    }

    /// Streaming multi-turn inference with a callback at every actual HTTP
    /// request boundary. The optional initial accounting carries semantic
    /// summary/RAG partitions from ContextManager assembly; all other fields
    /// are derived from the final serialized request payload here.
    #[allow(clippy::too_many_arguments)]
    pub async fn chat_with_tools_async_approval_streaming_with_accounting<F, Fut, E, C, A>(
        &self,
        messages: &mut Vec<ChatMessage>,
        dispatcher: &ToolDispatcher,
        should_approve: F,
        mut on_event: E,
        mut on_chunk: C,
        mut on_request: A,
        initial_accounting: Option<ContextAccounting>,
        cancel_token: Option<CancellationToken>,
    ) -> Result<String>
    where
        F: Fn(String, String, Value) -> Fut + Send + Sync,
        Fut: std::future::Future<Output = bool> + Send,
        E: FnMut(ToolEngineEvent) -> Result<()> + Send,
        C: FnMut(StreamChunkEvent) + Send,
        A: FnMut(ContextAccounting) + Send,
    {
        self.config.validate_offline_endpoints()?;
        let _guard = GenerationGuard::new().await?;
        let url = format!(
            "http://{}:{}/v1/chat/completions",
            self.config.server_host, self.config.server_port
        );

        let tools_schema = if !dispatcher.is_empty() {
            Some(dispatcher.openai_tools_definitions())
        } else {
            None
        };
        let token_counter = TokenCounter::new(&self.config.server_host, self.config.server_port);
        let semantic_accounting = initial_accounting.unwrap_or_default();

        for turn in 0..self.config.max_tool_turns {
            self.config.validate_offline_endpoints()?;
            if let Some(ref token) = cancel_token {
                if token.is_cancelled() {
                    anyhow::bail!("Inference cancelled by user.");
                }
            }

            info!("Inference turn {}/{}", turn + 1, self.config.max_tool_turns);

            let prepared_messages = self.prepare_messages(messages);
            let accounting = ContextAccounting::for_request(
                &prepared_messages,
                tools_schema.as_ref(),
                &token_counter,
                &semantic_accounting,
                self.config.context_length,
                self.config.effective_max_tokens(),
            );
            on_request(accounting.clone());
            if !accounting.fits_context {
                anyhow::bail!(
                    "Context capacity exceeded at inference turn {}: request input {} + response reserve {} = {} > {} tokens",
                    turn + 1,
                    accounting.assembled_tokens,
                    accounting.generation_reserve,
                    accounting.request_total_tokens,
                    accounting.total_context,
                );
            }

            let req_body = ChatCompletionRequest {
                model: &self.config.model_file,
                messages: &prepared_messages,
                temperature: self.config.temperature,
                max_tokens: self.config.effective_max_tokens(),
                chat_template_kwargs: self.config.chat_template_kwargs(),
                stream: true,
                tools: tools_schema.clone(),
                tool_choice: if tools_schema.is_some() {
                    Some("auto")
                } else {
                    None
                },
            };

            let req_future = send_inference_request(
                self.client.post(&url).json(&req_body),
                &self.config.server_host,
            );

            let resp = if let Some(ref token) = cancel_token {
                tokio::select! {
                    res = req_future => {
                        res?
                    }
                    _ = token.cancelled() => {
                        anyhow::bail!("Inference cancelled by user.");
                    }
                }
            } else {
                req_future
                    .await
                    .context("Failed to send chat completion request to llama-server")?
            };

            if !resp.status().is_success() {
                let err_text = resp.text().await.unwrap_or_default();
                anyhow::bail!("llama-server error: {}", err_text);
            }

            let mut stream = resp.bytes_stream().eventsource();
            let mut full_response = String::new();
            let mut text_parser = StreamTextParser::new();
            let mut partial_tool_calls: Vec<PartialToolCall> = Vec::new();
            let thinking_enabled = !self.config.disable_thinking;
            let mut emit_chunk = |event| match event {
                StreamChunkEvent::Thought(_) if !thinking_enabled => {}
                other => on_chunk(other),
            };

            loop {
                let next_item = next_inference_stream_item(
                    &mut stream,
                    !is_loopback_host(&self.config.server_host),
                    cancel_token.as_ref(),
                )
                .await?;

                let event_res = match next_item {
                    Some(res) => res,
                    None => break,
                };

                match event_res {
                    Ok(event) => {
                        if event.data == "[DONE]" {
                            break;
                        }

                        let Ok(chunk) = serde_json::from_str::<ChatStreamChunk>(&event.data) else {
                            continue;
                        };

                        for choice in chunk.choices {
                            let delta = choice.delta;
                            if let Some(reasoning) = delta.reasoning_content {
                                if !reasoning.is_empty() {
                                    emit_chunk(StreamChunkEvent::Thought(reasoning));
                                }
                            }
                            if let Some(content) = delta.content {
                                if !content.is_empty() {
                                    text_parser.process(
                                        &content,
                                        &mut emit_chunk,
                                        &mut full_response,
                                    );
                                }
                            }
                            if let Some(tool_calls) = delta.tool_calls {
                                for call in tool_calls {
                                    let index = call.index.unwrap_or(partial_tool_calls.len());
                                    while partial_tool_calls.len() <= index {
                                        partial_tool_calls.push(PartialToolCall::default());
                                    }
                                    let partial = &mut partial_tool_calls[index];
                                    if let Some(id) = call.id {
                                        if partial.id.is_empty() {
                                            partial.id = id;
                                        }
                                    }
                                    if let Some(call_type) = call.call_type {
                                        if partial.call_type.is_empty() {
                                            partial.call_type = call_type;
                                        }
                                    }
                                    if let Some(function) = call.function {
                                        if let Some(name) = function.name {
                                            if partial.name.is_empty() {
                                                partial.name = name;
                                            }
                                        }
                                        if let Some(arguments) = function.arguments {
                                            partial.arguments.push_str(&arguments);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Err(e) => {
                        warn!("Error in event stream: {}", e);
                        break;
                    }
                }
            }

            text_parser.flush(&mut emit_chunk, &mut full_response);

            let streamed_tool_calls: Vec<ToolCall> = partial_tool_calls
                .into_iter()
                .enumerate()
                .filter(|(_, call)| !call.name.is_empty())
                .map(|(index, call)| ToolCall {
                    id: if call.id.is_empty() {
                        format!("call_{index}")
                    } else {
                        call.id
                    },
                    call_type: if call.call_type.is_empty() {
                        "function".to_string()
                    } else {
                        call.call_type
                    },
                    function: FunctionCall {
                        name: call.name,
                        arguments: call.arguments,
                    },
                })
                .collect();

            // If the model called tools natively or via embedded JSON tool syntax
            let mut detected_tool_calls = if streamed_tool_calls.is_empty() {
                None
            } else {
                Some(streamed_tool_calls)
            };
            if detected_tool_calls.as_ref().is_none_or(|v| v.is_empty()) {
                detected_tool_calls = try_extract_embedded_tool_call(&full_response, dispatcher);
            }

            if let Some(tool_calls) = detected_tool_calls {
                if !tool_calls.is_empty() {
                    // Record assistant message with tool calls — immediate truncation (empty content)
                    // ensuring no trailing monologue or simulated waiting leaks into the history
                    messages.push(ChatMessage {
                        role: MessageRole::Assistant,
                        content: Some(String::new()),
                        name: None,
                        tool_call_id: None,
                        tool_calls: Some(tool_calls.clone()),
                    });

                    // Persist/observe the complete protocol envelope before
                    // any result is produced. A callback failure aborts the
                    // turn, so callers cannot report a complete transcript
                    // after the envelope or result write failed.
                    on_event(ToolEngineEvent::AssistantToolCalls { calls: &tool_calls })?;

                    // 1. First pass: Emit CallingTool events and process permissions
                    let mut runnable_calls = Vec::new();

                    for (idx, call) in tool_calls.into_iter().enumerate() {
                        if let Some(ref token) = cancel_token {
                            if token.is_cancelled() {
                                anyhow::bail!("Inference cancelled by user.");
                            }
                        }

                        let tool_name = call.function.name;
                        let args_val: Value = serde_json::from_str(&call.function.arguments)
                            .unwrap_or(json!({ "raw": call.function.arguments }));

                        on_event(ToolEngineEvent::CallingTool {
                            call_id: &call.id,
                            name: &tool_name,
                            arguments: &args_val,
                        })?;

                        // Permission & safety check
                        let is_mutating = dispatcher.is_mutating(&tool_name);
                        let is_safe_mode = self.config.safe_mode && is_mutating;
                        let mut rejected = false;

                        if is_safe_mode {
                            info!("Safe mode active: skipped mutating tool '{}'", tool_name);
                        } else if self.config.require_tool_confirmation && is_mutating {
                            let approved = if let Some(ref token) = cancel_token {
                                tokio::select! {
                                    app = should_approve(call.id.clone(), tool_name.clone(), args_val.clone()) => app,
                                    _ = token.cancelled() => {
                                        anyhow::bail!("Inference cancelled by user while awaiting tool approval.");
                                    }
                                }
                            } else {
                                should_approve(call.id.clone(), tool_name.clone(), args_val.clone())
                                    .await
                            };

                            if !approved {
                                info!("User rejected execution of tool '{}'", tool_name);
                                rejected = true;
                            }
                        }

                        runnable_calls.push((
                            idx,
                            call.id,
                            tool_name,
                            args_val,
                            is_safe_mode,
                            rejected,
                        ));
                    }

                    // 2. Second pass: Execute in parallel with JoinSet
                    let mut join_set = tokio::task::JoinSet::new();

                    for (idx, call_id, tool_name, args_val, is_safe_mode, rejected) in
                        runnable_calls
                    {
                        let disp = dispatcher.clone();

                        join_set.spawn(async move {
                            if is_safe_mode {
                                (
                                    idx,
                                    call_id,
                                    tool_name,
                                    "[Safe Mode Active] Mutating tool execution was skipped. Please inform the user."
                                        .to_string(),
                                    false,
                                )
                            } else if rejected {
                                (
                                    idx,
                                    call_id,
                                    tool_name,
                                    "Tool execution was rejected by the user. Please inform the user."
                                        .to_string(),
                                    false,
                                )
                            } else {
                                match disp.dispatch(&tool_name, args_val).await {
                                    Ok(out) => {
                                        let clean_out = if out.trim().is_empty() {
                                            format!("No results returned by tool '{}'. Consider adjusting your query or parameters.", tool_name)
                                        } else {
                                            out
                                        };
                                        (idx, call_id, tool_name, clean_out, true)
                                    }
                                    Err(err) => {
                                        let err_msg = format!(
                                            "Error executing tool '{}': {}. You may try with different arguments or an alternative approach.",
                                            tool_name, err
                                        );
                                        (idx, call_id, tool_name, err_msg, false)
                                    }
                                }
                            }
                        });
                    }

                    // 3. Third pass: Aggregate all outputs preserving index order
                    let mut results = Vec::new();
                    while let Some(res) = join_set.join_next().await {
                        match res {
                            Ok(tool_res) => results.push(tool_res),
                            Err(join_err) => {
                                results.push((
                                    usize::MAX,
                                    "".to_string(),
                                    "unknown".to_string(),
                                    format!("Tool panic/join error: {}", join_err),
                                    false,
                                ));
                            }
                        }
                    }

                    results.sort_by_key(|(idx, _, _, _, _)| *idx);

                    for (_idx, call_id, tool_name, output, success) in results {
                        on_event(ToolEngineEvent::ToolResult {
                            call_id: &call_id,
                            name: &tool_name,
                            output: &output,
                            success,
                        })?;

                        messages.push(ChatMessage::tool(output, call_id, tool_name));
                    }

                    // Continue multi-turn loop
                    continue;
                }
            }

            // Normal text response
            let mut final_content = full_response;
            if self.config.disable_thinking {
                final_content = strip_thought_tags(&final_content);
            }

            messages.push(ChatMessage::assistant(&final_content));
            return Ok(final_content);
        }

        anyhow::bail!(
            "Tool loop reached maximum allowed turns ({}) without concluding.",
            self.config.max_tool_turns
        )
    }
}

/// Strip any <thought>...</thought> or <think>...</think> blocks from model output.
fn strip_thought_tags(input: &str) -> String {
    let mut result = String::new();
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '<' {
            let peek_str = chars.clone().take(12).collect::<String>();
            if peek_str.starts_with("thought>") {
                // Skip until closing </thought>
                let mut closed = false;
                while let Some(inner) = chars.next() {
                    if inner == '<' && chars.clone().take(9).collect::<String>() == "/thought>" {
                        for _ in 0..9 {
                            chars.next();
                        }
                        closed = true;
                        break;
                    }
                }
                if !closed {
                    break;
                }
                continue;
            } else if peek_str.starts_with("think>") {
                // Skip until closing </think>
                let mut closed = false;
                while let Some(inner) = chars.next() {
                    if inner == '<' && chars.clone().take(7).collect::<String>() == "/think>" {
                        for _ in 0..7 {
                            chars.next();
                        }
                        closed = true;
                        break;
                    }
                }
                if !closed {
                    break;
                }
                continue;
            }
        }
        result.push(c);
    }

    result.trim().to_string()
}

/// Try to extract a structured tool call from raw assistant content across multiple syntax formats:
/// 1. Balanced-brace JSON objects (including nested parameters/arguments)
/// 2. Markdown code blocks (```json ... ```)
/// 3. Call syntax (call:tool_name{...} or call:tool_name(...))
/// 4. XML tags (<tool_call>...</tool_call> or <tool>...</tool>)
fn try_extract_embedded_tool_call(
    content: &str,
    dispatcher: &ToolDispatcher,
) -> Option<Vec<ToolCall>> {
    let make_tool_call = |tool_name: &str, args_str: &str| -> ToolCall {
        let random_suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            % 100000;
        ToolCall {
            id: format!("call_embed_{}", random_suffix),
            call_type: "function".to_string(),
            function: FunctionCall {
                name: tool_name.to_string(),
                arguments: args_str.to_string(),
            },
        }
    };

    // 1. Check for XML tag format <tool_call>...</tool_call> or <tool>...</tool>
    for tag in ["tool_call", "tool"] {
        let open_tag = format!("<{}>", tag);
        let close_tag = format!("</{}>", tag);
        if let Some(open_idx) = content.find(&open_tag) {
            let inner_start = open_idx + open_tag.len();
            if let Some(close_idx) = content[inner_start..].find(&close_tag) {
                let inner = content[inner_start..inner_start + close_idx].trim();
                if let Ok(val) = serde_json::from_str::<Value>(inner) {
                    let tool_name_opt = val
                        .get("name")
                        .and_then(|v| v.as_str())
                        .or_else(|| val.get("tool_name").and_then(|v| v.as_str()))
                        .or_else(|| {
                            val.get("function")
                                .and_then(|v| v.get("name"))
                                .and_then(|v| v.as_str())
                        });

                    if let Some(tool_name) = tool_name_opt {
                        if dispatcher.get(tool_name).is_some() {
                            let args_str = if let Some(args) =
                                val.get("arguments").or_else(|| val.get("parameters"))
                            {
                                if args.is_string() {
                                    args.as_str().unwrap().to_string()
                                } else {
                                    args.to_string()
                                }
                            } else {
                                "{}".to_string()
                            };
                            return Some(vec![make_tool_call(tool_name, &args_str)]);
                        }
                    }
                }
            }
        }
    }

    // 2. Check for call:<name>{...} or call:<name>(...)
    if let Some(call_pos) = content.find("call:") {
        let after_call = &content[call_pos + 5..];
        let name_end = after_call
            .find(|c: char| c == '{' || c == '(' || c.is_whitespace())
            .unwrap_or(after_call.len());
        let tool_name = after_call[..name_end].trim();

        if dispatcher.get(tool_name).is_some() {
            let remainder = &after_call[name_end..];
            if let Some(brace_idx) = remainder.find('{') {
                let json_slice = &remainder[brace_idx..];
                let mut depth = 0;
                let mut end_opt = None;
                for (i, c) in json_slice.char_indices() {
                    if c == '{' {
                        depth += 1;
                    } else if c == '}' {
                        depth -= 1;
                        if depth == 0 {
                            end_opt = Some(i + 1);
                            break;
                        }
                    }
                }
                if let Some(end) = end_opt {
                    let candidate = &json_slice[..end];
                    if let Ok(val) = serde_json::from_str::<Value>(candidate) {
                        return Some(vec![make_tool_call(tool_name, &val.to_string())]);
                    }
                }
            }
        }
    }

    // 3. Balanced-brace JSON scanner across content
    if content.contains('{') && content.contains('}') {
        let start_indices: Vec<_> = content.match_indices('{').map(|(i, _)| i).collect();
        for &start in &start_indices {
            let mut depth = 0;
            let mut end = None;
            for (i, c) in content[start..].char_indices() {
                if c == '{' {
                    depth += 1;
                } else if c == '}' {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(start + i + 1);
                        break;
                    }
                }
            }

            if let Some(end_idx) = end {
                let candidate = &content[start..end_idx];
                if let Ok(val) = serde_json::from_str::<Value>(candidate) {
                    let tool_name_opt = val
                        .get("name")
                        .and_then(|v| v.as_str())
                        .or_else(|| val.get("tool_name").and_then(|v| v.as_str()))
                        .or_else(|| {
                            val.get("function")
                                .and_then(|v| v.get("name"))
                                .and_then(|v| v.as_str())
                        });

                    if let Some(tool_name) = tool_name_opt {
                        if dispatcher.get(tool_name).is_some() {
                            let args_str = if let Some(args) =
                                val.get("arguments").or_else(|| val.get("parameters"))
                            {
                                if args.is_string() {
                                    args.as_str().unwrap().to_string()
                                } else {
                                    args.to_string()
                                }
                            } else {
                                "{}".to_string()
                            };

                            return Some(vec![make_tool_call(tool_name, &args_str)]);
                        }
                    }
                }
            }
        }
    }

    // 4. Check for Python/Functional call syntax: tool_name(key="val", ...) or tool_name("val")
    for tool_name in dispatcher.list_tools() {
        let pattern = format!("{}(", tool_name);
        if let Some(pos) = content.find(&pattern) {
            let start = pos + pattern.len();
            if let Some(close_paren) = content[start..].find(')') {
                let args_raw = content[start..start + close_paren].trim();
                let mut args_map = serde_json::Map::new();

                if args_raw.is_empty() {
                    return Some(vec![make_tool_call(&tool_name, "{}")]);
                }

                // Check for single string literal: tool_name("query") or tool_name('query')
                if (args_raw.starts_with('"') && args_raw.ends_with('"'))
                    || (args_raw.starts_with('\'') && args_raw.ends_with('\''))
                {
                    let unquoted = &args_raw[1..args_raw.len() - 1];
                    let key = if tool_name == "web_search"
                        || tool_name == "deep_search"
                        || tool_name == "rag_search"
                    {
                        "query"
                    } else if tool_name == "read_file"
                        || tool_name == "write_file"
                        || tool_name == "index_folder"
                    {
                        "path"
                    } else if tool_name == "read_skills" {
                        "skill_name"
                    } else {
                        "query"
                    };
                    args_map.insert(key.to_string(), Value::String(unquoted.to_string()));
                    return Some(vec![make_tool_call(
                        &tool_name,
                        &Value::Object(args_map).to_string(),
                    )]);
                }

                // Parse key=value pairs: query="height of Atatürk", path="foo.txt"
                let mut parsed_any = false;
                for part in args_raw.split(',') {
                    if let Some((k, v)) = part.split_once('=') {
                        let k = k.trim().trim_matches(|c| c == '\'' || c == '"');
                        let mut v = v.trim();
                        if (v.starts_with('"') && v.ends_with('"'))
                            || (v.starts_with('\'') && v.ends_with('\''))
                        {
                            v = &v[1..v.len() - 1];
                            args_map.insert(k.to_string(), Value::String(v.to_string()));
                            parsed_any = true;
                        } else if let Ok(num) = v.parse::<i64>() {
                            args_map.insert(k.to_string(), json!(num));
                            parsed_any = true;
                        } else if let Ok(b) = v.parse::<bool>() {
                            args_map.insert(k.to_string(), json!(b));
                            parsed_any = true;
                        } else {
                            args_map.insert(k.to_string(), Value::String(v.to_string()));
                            parsed_any = true;
                        }
                    }
                }

                if parsed_any {
                    return Some(vec![make_tool_call(
                        &tool_name,
                        &Value::Object(args_map).to_string(),
                    )]);
                }
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use piertanova_memory::{MetadataStore, SummaryRecord};
    use piertanova_tools::{Tool, ToolCapability};
    use std::net::SocketAddr;
    use std::sync::{Mutex as StdMutex, OnceLock};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;

    static INFERENCE_POLICY_TEST_LOCK: OnceLock<StdMutex<()>> = OnceLock::new();

    struct AccountingFixtureTool;

    #[async_trait]
    impl Tool for AccountingFixtureTool {
        fn name(&self) -> &str {
            "accounting_tool"
        }

        fn description(&self) -> &str {
            "A local fixture tool with a large MCP-like parameter schema."
        }

        fn parameters_schema(&self) -> Value {
            serde_json::json!({
                "type": "object",
                "properties": {
                    "payload": {
                        "type": "string",
                        "description": "payload ".repeat(300)
                    }
                }
            })
        }

        fn capability(&self, _args: &Value) -> ToolCapability {
            ToolCapability::LocalOnly
        }

        async fn execute(&self, _args: Value) -> anyhow::Result<String> {
            Ok("fixture tool result".to_string())
        }
    }

    async fn read_json_request(socket: &mut tokio::net::TcpStream) -> Value {
        let mut bytes = Vec::new();
        let mut buffer = [0_u8; 4096];
        while !bytes.windows(4).any(|window| window == b"\r\n\r\n") {
            let read = socket.read(&mut buffer).await.unwrap();
            assert!(read > 0, "fixture connection closed before headers");
            bytes.extend_from_slice(&buffer[..read]);
        }
        let header_end = bytes
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .unwrap()
            + 4;
        let headers = String::from_utf8_lossy(&bytes[..header_end]);
        let content_length = headers
            .lines()
            .find_map(|line| {
                line.strip_prefix("Content-Length:")
                    .or_else(|| line.strip_prefix("content-length:"))
            })
            .and_then(|value| value.trim().parse::<usize>().ok())
            .expect("JSON request must include Content-Length");
        while bytes.len() < header_end + content_length {
            let read = socket.read(&mut buffer).await.unwrap();
            assert!(read > 0, "fixture connection closed before request body");
            bytes.extend_from_slice(&buffer[..read]);
        }
        serde_json::from_slice(&bytes[header_end..header_end + content_length]).unwrap()
    }

    async fn accounting_transport() -> (u16, tokio::sync::mpsc::UnboundedReceiver<Value>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (capture_tx, capture_rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            for response_body in [
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_fixture\",\"type\":\"function\",\"function\":{\"name\":\"accounting_tool\",\"arguments\":\"{}\"}}]}}]}\n\ndata: [DONE]\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"final fixture answer\"}}]}\n\ndata: [DONE]\n\n",
            ] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let request = read_json_request(&mut socket).await;
                capture_tx.send(request).unwrap();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    response_body.len(), response_body
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        (port, capture_rx)
    }

    async fn single_response_transport() -> (u16, tokio::sync::mpsc::UnboundedReceiver<Value>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (capture_tx, capture_rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = read_json_request(&mut socket).await;
            capture_tx.send(request).unwrap();
            let response_body =
                "data: {\"choices\":[{\"delta\":{\"content\":\"fixture answer\"}}]}\n\ndata: [DONE]\n\n";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response_body.len(),
                response_body
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        (port, capture_rx)
    }

    async fn two_tool_cancellation_transport() -> (u16, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let response_body = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_fast\",\"type\":\"function\",\"function\":{\"name\":\"fast_tool\",\"arguments\":\"{}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,\"id\":\"call_slow\",\"type\":\"function\",\"function\":{\"name\":\"slow_tool\",\"arguments\":\"{}\"}}]}}]}\n\n",
            "data: [DONE]\n\n"
        );
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let _request = read_json_request(&mut socket).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response_body.len(), response_body
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        (port, task)
    }

    async fn stalled_inference_fixture() -> (u16, oneshot::Receiver<()>, oneshot::Sender<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (ready_tx, ready_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();

        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = socket.read(&mut buffer).await.unwrap();
                if read == 0 {
                    return;
                }
                request.extend_from_slice(&buffer[..read]);
            }

            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: keep-alive\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"fixture\"}}]}\n\n",
                )
                .await
                .unwrap();
            let _ = ready_tx.send(());

            let _ = release_rx.await;
        });

        (port, ready_rx, release_tx)
    }

    fn isolated_remote_engine(port: u16) -> InferenceEngine {
        let mut config = PiertanovaConfig::default();
        config.model_path = std::env::temp_dir().join("piertanova-missing-model-root");
        config.model_file = "deliberately-missing-model.gguf".to_string();
        config.server_path = std::env::temp_dir().join("deliberately-missing-llama.exe");
        config.server_host = "inference.test".to_string();
        config.server_port = port;

        let client = reqwest::Client::builder()
            .resolve("inference.test", SocketAddr::from(([127, 0, 0, 1], port)))
            .build()
            .unwrap();

        InferenceEngine {
            model_name: config.model_file.clone(),
            client,
            config,
        }
    }

    #[test]
    fn test_strip_thought_tags() {
        let text = "<thought>\nI will answer directly.\n</thought>Hello world!";
        assert_eq!(strip_thought_tags(text), "Hello world!");

        let think_text = "<think>\nPlanning steps...\n</think>Answer here.";
        assert_eq!(strip_thought_tags(think_text), "Answer here.");
    }

    #[test]
    fn test_strip_thought_tags_clean() {
        let text = "Hello world!";
        assert_eq!(strip_thought_tags(text), "Hello world!");
    }

    #[test]
    fn test_stream_text_parser_handles_split_thought_tags() {
        let mut parser = StreamTextParser::new();
        let mut events = Vec::new();
        let mut content = String::new();
        let mut emit = |event| events.push(event);

        parser.process("<th", &mut emit, &mut content);
        parser.process("ought>Planning", &mut emit, &mut content);
        parser.process("</thi", &mut emit, &mut content);
        parser.process("nk>Answer", &mut emit, &mut content);
        parser.flush(&mut emit, &mut content);

        assert_eq!(content, "Answer");
        assert_eq!(
            events,
            vec![
                StreamChunkEvent::Thought("Planning".to_string()),
                StreamChunkEvent::Content("Answer".to_string())
            ]
        );
    }

    #[test]
    fn test_stream_tool_call_delta_is_deserializable() {
        let chunk: ChatStreamChunk = serde_json::from_str(
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"web_search","arguments":"{\"query\":\"Atatürk\"}"}}]}}]}"#,
        )
        .unwrap();

        let call = chunk.choices[0].delta.tool_calls.as_ref().unwrap()[0]
            .function
            .as_ref()
            .unwrap();
        assert_eq!(call.name.as_deref(), Some("web_search"));
        assert!(call.arguments.as_deref().unwrap().contains("Atatürk"));
    }

    #[test]
    fn test_chat_message_constructors() {
        let sys = ChatMessage::system("System prompt");
        assert_eq!(sys.role, MessageRole::System);
        assert_eq!(sys.content.as_deref(), Some("System prompt"));

        let user = ChatMessage::user("Hello");
        assert_eq!(user.role, MessageRole::User);
        assert_eq!(user.content.as_deref(), Some("Hello"));

        let tool_msg = ChatMessage::tool("tool output", "call_123", "read_file");
        assert_eq!(tool_msg.role, MessageRole::Tool);
        assert_eq!(tool_msg.tool_call_id.as_deref(), Some("call_123"));
        assert_eq!(tool_msg.name.as_deref(), Some("read_file"));
    }

    #[test]
    fn test_try_extract_embedded_tool_call() {
        let mut dispatcher = ToolDispatcher::new();
        dispatcher.register(Arc::new(piertanova_tools::GetCurrentTimeTool));
        dispatcher.register(Arc::new(piertanova_tools::WebSearchTool::default()));

        // Vector 1: Nested JSON tool call
        let v1 = "I need to search. {\"name\": \"web_search\", \"arguments\": {\"query\": \"test query\"}}";
        let ext1 = try_extract_embedded_tool_call(v1, &dispatcher).expect("Vector 1 failed");
        assert_eq!(ext1[0].function.name, "web_search");
        assert!(ext1[0].function.arguments.contains("test query"));

        // Vector 2: Markdown code block
        let v2 = "I should check the time.\n```json\n{\"tool_name\": \"get_current_time\", \"parameters\": {}}\n```";
        let ext2 = try_extract_embedded_tool_call(v2, &dispatcher).expect("Vector 2 failed");
        assert_eq!(ext2[0].function.name, "get_current_time");

        // Vector 3: Call syntax
        let v3 = "Executing research: call:web_search{\"query\": \"quantum computing\"}";
        let ext3 = try_extract_embedded_tool_call(v3, &dispatcher).expect("Vector 3 failed");
        assert_eq!(ext3[0].function.name, "web_search");
        assert!(ext3[0].function.arguments.contains("quantum computing"));

        // Vector 4: XML tag syntax
        let v4 = "<tool_call>{\"name\": \"get_current_time\", \"arguments\": {}}</tool_call>";
        let ext4 = try_extract_embedded_tool_call(v4, &dispatcher).expect("Vector 4 failed");
        assert_eq!(ext4[0].function.name, "get_current_time");

        // Vector 5: Tool call embedded inside <thought> block
        let v5 = "<thought>\nI will find an essay topic.\n{\"name\": \"web_search\", \"arguments\": {\"query\": \"deep research topic\"}}\n</thought>";
        let ext5 = try_extract_embedded_tool_call(v5, &dispatcher).expect("Vector 5 failed");
        assert_eq!(ext5[0].function.name, "web_search");
        assert!(ext5[0].function.arguments.contains("deep research topic"));

        // Vector 6: Python kwargs syntax: web_search(query="height of Atatürk")
        let v6 =
            "I need to run the tool:\n* `web_search(query=\"height of Atatürk\")`\nNow waiting...";
        let ext6 = try_extract_embedded_tool_call(v6, &dispatcher).expect("Vector 6 failed");
        assert_eq!(ext6[0].function.name, "web_search");
        assert!(ext6[0].function.arguments.contains("height of Atatürk"));

        // Vector 7: Single positional string literal: web_search("height of Atatürk")
        let v7 = "Let's call web_search(\"height of Atatürk\") to check.";
        let ext7 = try_extract_embedded_tool_call(v7, &dispatcher).expect("Vector 7 failed");
        assert_eq!(ext7[0].function.name, "web_search");
        assert!(ext7[0].function.arguments.contains("height of Atatürk"));

        let text_none = "Just a normal response with no tool calls.";
        assert!(try_extract_embedded_tool_call(text_none, &dispatcher).is_none());
    }

    #[test]
    fn test_chat_completion_request_payload_contains_tools() {
        let mut dispatcher =
            ToolDispatcher::with_policy(piertanova_tools::ToolExecutionPolicy::new(true));
        dispatcher.register(Arc::new(piertanova_tools::GetCurrentTimeTool));
        dispatcher.register(Arc::new(piertanova_tools::WebSearchTool::default()));

        let schema = dispatcher.openai_tools_definitions();
        let messages = vec![ChatMessage::user("What day was it 360 days ago")];

        let req = ChatCompletionRequest {
            model: "gemma-4.gguf",
            messages: &messages,
            temperature: 0.7,
            max_tokens: 4096,
            chat_template_kwargs: serde_json::json!({
                "enable_thinking": false,
                "thinking_level": 2,
            }),
            stream: false,
            tools: Some(schema),
            tool_choice: Some("auto"),
        };

        let serialized = serde_json::to_string(&req).expect("Failed to serialize request");
        assert!(serialized.contains("get_current_time"));
        assert!(serialized.contains("web_search"));
        assert!(serialized.contains("\"tool_choice\":\"auto\""));
    }

    #[tokio::test]
    async fn request_boundary_accounting_matches_two_captured_tool_turns() {
        let _test_lock = INFERENCE_POLICY_TEST_LOCK
            .get_or_init(|| StdMutex::new(()))
            .lock()
            .unwrap();
        ProcessRegistry::global().mark_ready_for_test().await;

        let (port, mut captured) = accounting_transport().await;
        let mut config = PiertanovaConfig::default();
        config.context_length = 8192;
        config.max_tokens = 256;
        config.max_tool_turns = 3;
        config.server_host = "127.0.0.1".to_string();
        config.server_port = port;
        config.model_path = std::env::temp_dir().join("piertanova-accounting-model-root");
        config.model_file = "accounting-fixture.gguf".to_string();
        config.server_path = std::env::temp_dir().join("piertanova-accounting-server.exe");

        let store = MetadataStore::open_in_memory().unwrap();
        let manager = crate::context::ContextManager::new(store.clone(), &config);
        let session = manager
            .create_session(Some("Accounting fixture"), None)
            .unwrap();
        store
            .save_summary(&SummaryRecord {
                id: "summary_fixture".to_string(),
                session_id: session.id.clone(),
                level: 1,
                start_message_id: None,
                end_message_id: None,
                summary_text: "Earlier decisions and constraints from the conversation.".repeat(20),
                token_count: 0,
                created_at: 1,
            })
            .unwrap();
        manager.inject_knowledge(crate::context::InjectedChunk {
            id: "rag_fixture".to_string(),
            source_path: "fixture.md".to_string(),
            content: "RAG grounding content that must remain in the request.".repeat(12),
            score: 0.99,
            pinned: true,
        });
        for index in 0..28 {
            manager
                .record_user_message(&format!("history user {index}: {}", "context ".repeat(18)))
                .unwrap();
            manager
                .record_assistant_message(
                    Some(&format!(
                        "history assistant {index}: {}",
                        "response ".repeat(18)
                    )),
                    None,
                )
                .unwrap();
        }
        let skill_call = [ToolCall {
            id: "skill_call".to_string(),
            call_type: "function".to_string(),
            function: FunctionCall {
                name: "read_skills".to_string(),
                arguments: "{}".to_string(),
            },
        }];
        manager
            .record_assistant_message(None, Some(&skill_call))
            .unwrap();
        manager
            .record_tool_message(
                "Loaded skill result: follow the repository implementation contract.",
                "skill_call",
                "read_skills",
            )
            .unwrap();

        let mut dispatcher = ToolDispatcher::new();
        dispatcher.register(Arc::new(AccountingFixtureTool));
        let tools_schema = dispatcher.openai_tools_definitions();
        let assembled = manager.assemble_context(Some(&tools_schema)).unwrap();
        assert!(assembled.accounting.summary_tokens > 0);
        assert!(assembled.accounting.injected_tokens > 0);
        assert!(assembled.accounting.skills_tokens > 0);

        let initial_accounting = assembled.accounting.clone();
        let mut messages = assembled.messages;
        let engine = InferenceEngine {
            model_name: config.model_file.clone(),
            client: reqwest::Client::new(),
            config: config.clone(),
        };
        let snapshots = Arc::new(std::sync::Mutex::new(Vec::new()));
        let snapshot_sink = snapshots.clone();
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let event_sink = events.clone();
        let result = engine
            .chat_with_tools_async_approval_streaming_with_accounting(
                &mut messages,
                &dispatcher,
                |_call_id, _tool_name, _args| async { true },
                move |event| {
                    let label = match event {
                        ToolEngineEvent::AssistantToolCalls { calls } => {
                            format!("assistant:{}", calls.len())
                        }
                        ToolEngineEvent::CallingTool { name, .. } => {
                            format!("calling:{name}")
                        }
                        ToolEngineEvent::ToolResult { name, .. } => {
                            format!("result:{name}")
                        }
                    };
                    event_sink.lock().unwrap().push(label);
                    Ok(())
                },
                |_| {},
                move |accounting| snapshot_sink.lock().unwrap().push(accounting),
                Some(initial_accounting),
                None,
            )
            .await
            .unwrap();
        assert_eq!(result, "final fixture answer");
        assert_eq!(
            *events.lock().unwrap(),
            vec![
                "assistant:1".to_string(),
                "calling:accounting_tool".to_string(),
                "result:accounting_tool".to_string(),
            ]
        );

        let first_payload = captured.recv().await.unwrap();
        let second_payload = captured.recv().await.unwrap();
        let snapshots = snapshots.lock().unwrap().clone();
        assert_eq!(snapshots.len(), 2, "one snapshot per real HTTP request");

        let counter = TokenCounter::new("127.0.0.1", port);
        let independently_count = |payload: &Value| {
            let messages: Vec<ChatMessage> =
                serde_json::from_value(payload.get("messages").cloned().expect("messages payload"))
                    .unwrap();
            counter.estimate_messages(&messages) + counter.estimate_tools(payload.get("tools"))
        };
        for (payload, snapshot) in [
            (&first_payload, &snapshots[0]),
            (&second_payload, &snapshots[1]),
        ] {
            let payload_input_tokens = independently_count(payload);
            assert_eq!(snapshot.assembled_tokens, payload_input_tokens);
            assert_eq!(
                snapshot.generation_reserve,
                payload["max_tokens"].as_u64().unwrap() as usize
            );
            assert_eq!(
                snapshot.request_total_tokens,
                payload_input_tokens + payload["max_tokens"].as_u64().unwrap() as usize
            );
            assert!(snapshot.fits_context);
        }
        assert!(snapshots[1].included_history_messages > snapshots[0].included_history_messages);
        assert_eq!(first_payload["tools"], second_payload["tools"]);
        assert!(
            second_payload["messages"].as_array().unwrap().len()
                > first_payload["messages"].as_array().unwrap().len()
        );

        // A separate no-schema run proves that enabled schema inventory, not
        // a fixed tool constant, controls both the sent payload and budget.
        let (small_port, mut small_captured) = accounting_transport().await;
        let mut small_config = config;
        small_config.server_port = small_port;
        let small_engine = InferenceEngine {
            model_name: small_config.model_file.clone(),
            client: reqwest::Client::new(),
            config: small_config,
        };
        let mut small_messages = vec![ChatMessage::user("small schema fixture")];
        let small_snapshots = Arc::new(std::sync::Mutex::new(Vec::new()));
        let small_snapshot_sink = small_snapshots.clone();
        small_engine
            .chat_with_tools_async_approval_streaming_with_accounting(
                &mut small_messages,
                &ToolDispatcher::new(),
                |_call_id, _tool_name, _args| async { true },
                |_| Ok(()),
                |_| {},
                move |accounting| small_snapshot_sink.lock().unwrap().push(accounting),
                None,
                None,
            )
            .await
            .unwrap();
        let small_payload = small_captured.recv().await.unwrap();
        let _small_second_payload = small_captured.recv().await.unwrap();
        let small_snapshots = small_snapshots.lock().unwrap().clone();
        assert_eq!(small_snapshots[0].tool_schema_tokens, 0);
        assert!(small_payload.get("tools").is_none());
        let small_messages: Vec<ChatMessage> =
            serde_json::from_value(small_payload["messages"].clone()).unwrap();
        assert_eq!(
            small_snapshots[0].assembled_tokens,
            TokenCounter::new("127.0.0.1", small_port).estimate_messages(&small_messages)
        );
    }

    #[tokio::test]
    async fn request_boundary_returns_capacity_error_before_sending_overflow() {
        ProcessRegistry::global().mark_ready_for_test().await;
        let mut config = PiertanovaConfig::default();
        config.context_length = 128;
        config.max_tokens = 64;
        config.server_host = "127.0.0.1".to_string();
        config.server_port = 9;
        config.model_path = std::env::temp_dir().join("piertanova-capacity-model-root");
        config.model_file = "capacity-fixture.gguf".to_string();
        config.server_path = std::env::temp_dir().join("piertanova-capacity-server.exe");

        let engine = InferenceEngine {
            model_name: config.model_file.clone(),
            client: reqwest::Client::new(),
            config,
        };
        let mut messages = vec![ChatMessage::system("mandatory ".repeat(400))];
        let error = engine
            .chat_with_tools_async_approval_streaming_with_accounting(
                &mut messages,
                &ToolDispatcher::new(),
                |_call_id, _tool_name, _args| async { true },
                |_| Ok(()),
                |_| {},
                |_| {},
                None,
                None,
            )
            .await
            .expect_err("mandatory content must not be silently sent over capacity");
        assert!(error.to_string().contains("Context capacity exceeded"));
    }

    #[tokio::test]
    async fn c01_context_boundary_captures_valid_suffix_and_preserves_sqlite_history() {
        let _test_lock = INFERENCE_POLICY_TEST_LOCK
            .get_or_init(|| StdMutex::new(()))
            .lock()
            .unwrap();
        ProcessRegistry::global().mark_ready_for_test().await;

        let root = std::env::temp_dir().join(format!(
            "piertanova-c01-boundary-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let database = root.join("db").join("sessions.sqlite");
        let (port, mut captured) = single_response_transport().await;
        let mut config = PiertanovaConfig::default();
        config.context_length = 2048;
        config.max_tokens = 256;
        config.max_tool_turns = 1;
        config.server_host = "127.0.0.1".to_string();
        config.server_port = port;
        config.model_path = root.join("models");
        config.model_file = "c01-fixture.gguf".to_string();
        config.server_path = root.join("llama-server.exe");

        let (session_id, all_message_ids, snapshot) =
            {
                let store = MetadataStore::open(&database).unwrap();
                let manager = crate::context::ContextManager::new(store.clone(), &config);
                let session = manager.create_session(Some("C01 boundary"), None).unwrap();
                manager.record_user_message("old request").unwrap();
                let calls = vec![
                    ToolCall {
                        id: "old_call_a".to_string(),
                        call_type: "function".to_string(),
                        function: FunctionCall {
                            name: "old_tool_a".to_string(),
                            arguments: "{}".to_string(),
                        },
                    },
                    ToolCall {
                        id: "old_call_b".to_string(),
                        call_type: "function".to_string(),
                        function: FunctionCall {
                            name: "old_tool_b".to_string(),
                            arguments: "{}".to_string(),
                        },
                    },
                ];
                manager
                    .record_assistant_message(Some("old assistant envelope"), Some(&calls))
                    .unwrap();
                manager
                    .record_tool_message("small old result a", "old_call_a", "old_tool_a")
                    .unwrap();
                manager
                    .record_tool_message("small old result b", "old_call_b", "old_tool_b")
                    .unwrap();
                manager.record_user_message("latest prompt").unwrap();

                let assembled = manager.assemble_context(None).unwrap();
                assert!(assembled
                    .messages
                    .iter()
                    .any(|message| message.content.as_deref() == Some("latest prompt")));
                assert_eq!(
                    assembled
                        .messages
                        .iter()
                        .filter(|message| message.role == MessageRole::Tool)
                        .count(),
                    2
                );
                assert!(assembled.messages.iter().any(|message| {
                    message.role == MessageRole::Assistant && message.tool_calls.is_some()
                }));
                assert!(!assembled
                    .messages
                    .iter()
                    .any(|message| message.role == MessageRole::Tool
                        && message.tool_call_id.is_none()));

                let initial_accounting = assembled.accounting.clone();
                let mut messages = assembled.messages;
                let engine = InferenceEngine {
                    model_name: config.model_file.clone(),
                    client: reqwest::Client::new(),
                    config: config.clone(),
                };
                let request_snapshot = Arc::new(StdMutex::new(Vec::new()));
                let snapshot_sink = request_snapshot.clone();
                engine
                    .chat_with_tools_async_approval_streaming_with_accounting(
                        &mut messages,
                        &ToolDispatcher::new(),
                        |_call_id, _tool_name, _args| async { true },
                        |_| Ok(()),
                        |_| {},
                        move |accounting| snapshot_sink.lock().unwrap().push(accounting),
                        Some(initial_accounting),
                        None,
                    )
                    .await
                    .unwrap();

                let payload = captured.recv().await.unwrap();
                let payload_messages: Vec<ChatMessage> =
                    serde_json::from_value(payload["messages"].clone()).unwrap();
                let payload_assistant = payload_messages
                    .iter()
                    .find(|message| message.tool_calls.is_some())
                    .expect("fitting payload must retain the assistant envelope");
                assert_eq!(payload_assistant.tool_calls.as_ref().unwrap().len(), 2);
                let payload_tool_ids: Vec<&str> = payload_messages
                    .iter()
                    .filter(|message| message.role == MessageRole::Tool)
                    .filter_map(|message| message.tool_call_id.as_deref())
                    .collect();
                assert_eq!(payload_tool_ids, ["old_call_a", "old_call_b"]);
                let counter = TokenCounter::new("127.0.0.1", port);
                let payload_input_tokens = counter.estimate_messages(&payload_messages);
                let snapshots = request_snapshot.lock().unwrap().clone();
                assert_eq!(snapshots.len(), 1);
                assert_eq!(snapshots[0].assembled_tokens, payload_input_tokens);
                assert_eq!(
                    snapshots[0].request_total_tokens,
                    payload_input_tokens + payload["max_tokens"].as_u64().unwrap() as usize
                );
                assert!(snapshots[0].fits_context);

                let messages = store.get_session_messages(&session.id).unwrap();
                let all_message_ids: Vec<String> =
                    messages.iter().map(|message| message.id.clone()).collect();
                (session.id, all_message_ids, snapshots[0].clone())
            };

        let reopened = MetadataStore::open(&database).unwrap();
        let persisted = reopened.get_session_messages(&session_id).unwrap();
        assert_eq!(
            persisted
                .iter()
                .map(|message| message.id.clone())
                .collect::<Vec<_>>(),
            all_message_ids,
            "context window selection must not delete durable history"
        );
        let persisted_assistant = persisted
            .iter()
            .find(|message| message.tool_calls_json.is_some())
            .expect("reopened history must retain the assistant envelope");
        let persisted_tools: Vec<&str> = persisted
            .iter()
            .filter(|message| message.role == "tool")
            .filter_map(|message| message.tool_call_id.as_deref())
            .collect();
        assert!(persisted_assistant
            .tool_calls_json
            .as_deref()
            .unwrap()
            .contains("old_call_a"));
        assert_eq!(persisted_tools, ["old_call_a", "old_call_b"]);
        assert!(snapshot.fits_context);
        drop(reopened);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn c01_oversized_latest_prompt_errors_before_private_transport_accepts() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let root = std::env::temp_dir().join(format!(
            "piertanova-c01-overflow-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let database = root.join("db").join("sessions.sqlite");
        let mut config = PiertanovaConfig::default();
        config.context_length = 2048;
        config.max_tokens = 512;
        config.server_host = "127.0.0.1".to_string();
        config.server_port = port;
        config.model_path = root.join("models");
        config.model_file = "c01-overflow.gguf".to_string();
        config.server_path = root.join("llama-server.exe");

        let store = MetadataStore::open(&database).unwrap();
        let manager = crate::context::ContextManager::new(store, &config);
        manager.create_session(Some("C01 overflow"), None).unwrap();
        manager
            .record_user_message(&"latest prompt ".repeat(10_000))
            .unwrap();
        let error = manager
            .assemble_context(None)
            .expect_err("mandatory prompt overflow must be returned before HTTP");
        assert!(error.to_string().contains("current user prompt"));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
        drop(listener);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn assistant_tool_event_failure_stops_before_tool_results_or_next_turn() {
        let _test_lock = INFERENCE_POLICY_TEST_LOCK
            .get_or_init(|| StdMutex::new(()))
            .lock()
            .unwrap();
        ProcessRegistry::global().mark_ready_for_test().await;
        let (port, mut captured) = accounting_transport().await;
        let mut config = PiertanovaConfig::default();
        config.context_length = 8192;
        config.max_tokens = 256;
        config.server_host = "127.0.0.1".to_string();
        config.server_port = port;
        config.model_path = std::env::temp_dir().join("piertanova-c02-event-model-root");
        config.model_file = "c02-event-fixture.gguf".to_string();
        config.server_path = std::env::temp_dir().join("piertanova-c02-event-server.exe");

        let engine = InferenceEngine {
            model_name: config.model_file.clone(),
            client: reqwest::Client::new(),
            config,
        };
        let mut messages = vec![ChatMessage::user("persist this tool turn")];
        let error = engine
            .chat_with_tools_async_approval_streaming_with_accounting(
                &mut messages,
                &{
                    let mut dispatcher = ToolDispatcher::new();
                    dispatcher.register(Arc::new(AccountingFixtureTool));
                    dispatcher
                },
                |_call_id, _tool_name, _args| async { true },
                |event| match event {
                    ToolEngineEvent::AssistantToolCalls { .. } => {
                        Err(anyhow::anyhow!("fixture persistence failed"))
                    }
                    _ => Ok(()),
                },
                |_| {},
                |_| {},
                None,
                None,
            )
            .await
            .expect_err("a persistence callback failure must abort the turn");
        assert!(error.to_string().contains("fixture persistence failed"));
        let _first_request = captured.recv().await.expect("the failing turn was sent");
        assert!(
            tokio::time::timeout(Duration::from_millis(50), captured.recv())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn policy_revocation_interrupts_both_stalled_inference_streams() {
        let _test_lock = INFERENCE_POLICY_TEST_LOCK
            .get_or_init(|| StdMutex::new(()))
            .lock()
            .unwrap();
        let policy = piertanova_tools::ToolExecutionPolicy::current();
        let previous_policy = policy.internet_enabled();
        policy.set_internet_enabled(true);
        ProcessRegistry::global().mark_ready_for_test().await;

        for tool_stream in [false, true] {
            let (port, ready, release) = stalled_inference_fixture().await;
            let engine = isolated_remote_engine(port);
            let mut messages = vec![ChatMessage::user("fixture request")];

            let task = tokio::spawn(async move {
                if tool_stream {
                    let dispatcher = ToolDispatcher::new();
                    engine
                        .chat_with_tools_async_approval_streaming(
                            &mut messages,
                            &dispatcher,
                            |_call_id, _tool_name, _args| async { true },
                            |_| Ok(()),
                            |_| {},
                            None,
                        )
                        .await
                } else {
                    engine.chat_stream_detailed(&messages, |_| {}, None).await
                }
            });

            ready.await.expect("fixture should send an initial event");
            policy.set_internet_enabled(false);

            let result = tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .expect("policy revocation should interrupt a stalled stream")
                .expect("stream task should not panic");
            let error = result.expect_err("revoked remote stream must fail");
            assert!(
                piertanova_tools::is_policy_revoked(&error),
                "unexpected stream error: {error:#}"
            );
            let _ = release.send(());
            policy.set_internet_enabled(true);
        }

        policy.set_internet_enabled(previous_policy);
    }

    #[tokio::test]
    async fn inference_redirect_policy_blocks_loopback_to_public_forwarding() {
        let _test_lock = INFERENCE_POLICY_TEST_LOCK
            .get_or_init(|| StdMutex::new(()))
            .lock()
            .unwrap();
        let policy = piertanova_tools::ToolExecutionPolicy::current();
        let previous_policy = policy.internet_enabled();
        policy.set_internet_enabled(false);
        ProcessRegistry::global().mark_ready_for_test().await;

        let source_listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let source_port = source_listener.local_addr().unwrap().port();
        let destination_listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let destination_port = destination_listener.local_addr().unwrap().port();
        let (ready_tx, ready_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();

        tokio::spawn(async move {
            let (mut socket, _) = source_listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = socket.read(&mut buffer).await.unwrap();
                if read == 0 {
                    return;
                }
                request.extend_from_slice(&buffer[..read]);
            }
            let _ = ready_tx.send(());
            let response = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://public.test:{destination_port}/v1/chat/completions\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            let _ = release_rx.await;
        });

        let mut config = PiertanovaConfig::default();
        config.model_path = std::env::temp_dir().join("piertanova-missing-redirect-model-root");
        config.model_file = "deliberately-missing-redirect-model.gguf".to_string();
        config.server_path = std::env::temp_dir().join("deliberately-missing-redirect-llama.exe");
        config.server_host = "127.0.0.1".to_string();
        config.server_port = source_port;

        let client = reqwest::Client::builder()
            .redirect(inference_redirect_policy())
            .resolve(
                "public.test",
                SocketAddr::from(([127, 0, 0, 1], destination_port)),
            )
            .build()
            .unwrap();
        let engine = InferenceEngine {
            model_name: config.model_file.clone(),
            client,
            config,
        };

        let task = tokio::spawn(async move { engine.chat(&[ChatMessage::user("redirect")]).await });
        ready_rx
            .await
            .expect("source fixture should receive inference");
        let error = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("redirect validation should not stall")
            .expect("inference task should not panic")
            .expect_err("loopback-to-public redirect must be rejected");
        let _ = release_tx.send(());
        assert!(
            error
                .chain()
                .any(|cause| cause.to_string().contains("loopback inference")),
            "unexpected redirect error: {error:#}"
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(100), destination_listener.accept())
                .await
                .is_err()
        );

        policy.set_internet_enabled(previous_policy);
    }
}
