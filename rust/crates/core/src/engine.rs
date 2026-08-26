use crate::config::PiertanovaConfig;
use crate::tool_dispatch::ToolDispatcher;
use anyhow::{Context, Result};
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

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
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<&'a str>,
}

#[derive(Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Deserialize)]
struct ChatChoice {
    message: ChatResponseMessage,
}

#[derive(Deserialize)]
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
}

/// Events emitted during multi-turn tool calling.
pub enum ToolEngineEvent<'a> {
    CallingTool {
        name: &'a str,
        arguments: &'a Value,
    },
    ToolResult {
        name: &'a str,
        output: &'a str,
        success: bool,
    },
}

pub use crate::process::LlamaServerProcess;
use crate::process::ProcessRegistry;

/// RAII Guard ensuring is_generating is safely reset when inference finishes or drops.
struct GenerationGuard;

impl GenerationGuard {
    fn new() -> Self {
        ProcessRegistry::global().set_generating(true);
        Self
    }
}

impl Drop for GenerationGuard {
    fn drop(&mut self) {
        ProcessRegistry::global().set_generating(false);
    }
}

/// Event emitted during detailed streaming inference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamChunkEvent {
    Thought(String),
    Content(String),
}

/// The core inference engine, managing llama-server and streaming completions.
pub struct InferenceEngine {
    client: reqwest::Client,
    config: PiertanovaConfig,
    server: Arc<Mutex<Option<LlamaServerProcess>>>,
    model_name: String,
    is_loaded: Arc<AtomicBool>,
}

impl InferenceEngine {
    /// Initialize the inference engine and ensure llama-server is healthy.
    pub async fn load(config: &PiertanovaConfig) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .build()?;

        let health_url = format!(
            "http://{}:{}/health",
            config.server_host, config.server_port
        );

        let global_registry = ProcessRegistry::global();
        let server_arc = global_registry.get_server_process();

        // Check if a server is already running on the configured port
        let already_running = match client.get(&health_url).send().await {
            Ok(resp) => resp.status().is_success(),
            Err(_) => false,
        };

        if !already_running {
            let mut server_guard = server_arc.lock().await;
            if server_guard.is_none() {
                info!("No running llama-server found. Spawning local instance...");
                let process = LlamaServerProcess::spawn(config).await?;
                *server_guard = Some(process);
            }
            drop(server_guard);

            // Poll /health until server is ready (up to 45 seconds)
            info!("Waiting for llama-server to initialize model...");
            let mut ready = false;
            for _ in 0..90 {
                tokio::time::sleep(Duration::from_millis(500)).await;
                if let Ok(resp) = client.get(&health_url).send().await {
                    if resp.status().is_success() {
                        ready = true;
                        break;
                    }
                }
            }

            if !ready {
                let mut server_guard = server_arc.lock().await;
                if let Some(mut p) = server_guard.take() {
                    let _ = p.kill().await;
                }
                anyhow::bail!("llama-server failed to become ready within timeout");
            }
        } else {
            info!("Found existing llama-server running at {}", health_url);
        }

        info!("llama-server is online and ready for inference.");

        Ok(Self {
            client,
            config: config.clone(),
            server: server_arc,
            model_name: config.model_file.clone(),
            is_loaded: Arc::new(AtomicBool::new(true)),
        })
    }

    /// Display name of the loaded model.
    pub fn model_name(&self) -> &str {
        &self.model_name
    }

    /// Check if the engine is loaded and active.
    pub fn is_loaded(&self) -> bool {
        self.is_loaded.load(Ordering::SeqCst)
    }

    /// Unload the model and terminate llama-server, freeing 100% of GPU VRAM.
    pub fn unload(&mut self) {
        self.is_loaded.store(false, Ordering::SeqCst);
        let server_arc = self.server.clone();
        tokio::spawn(async move {
            let mut lock = server_arc.lock().await;
            if let Some(mut process) = lock.take() {
                let _ = process.kill().await;
            }
        });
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
        let _guard = GenerationGuard::new();
        let url = format!(
            "http://{}:{}/v1/chat/completions",
            self.config.server_host, self.config.server_port
        );

        let prepared_messages = self.prepare_messages(messages);

        let req_body = ChatCompletionRequest {
            model: &self.config.model_file,
            messages: &prepared_messages,
            temperature: self.config.temperature,
            max_tokens: self.config.max_tokens,
            stream: false,
            tools: None,
            tool_choice: None,
        };

        let resp = self
            .client
            .post(&url)
            .json(&req_body)
            .send()
            .await
            .context("Failed to send chat completion request to llama-server")?;

        if !resp.status().is_success() {
            let err_text = resp.text().await.unwrap_or_default();
            anyhow::bail!("llama-server error: {}", err_text);
        }

        let parsed: ChatCompletionResponse = resp
            .json()
            .await
            .context("Failed to parse chat response from llama-server")?;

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
        let _guard = GenerationGuard::new();
        let url = format!(
            "http://{}:{}/v1/chat/completions",
            self.config.server_host, self.config.server_port
        );

        let prepared_messages = self.prepare_messages(messages);

        let req_body = ChatCompletionRequest {
            model: &self.config.model_file,
            messages: &prepared_messages,
            temperature: self.config.temperature,
            max_tokens: self.config.max_tokens,
            stream: true,
            tools: None,
            tool_choice: None,
        };

        let req_future = self.client.post(&url).json(&req_body).send();

        let resp = if let Some(ref token) = cancel_token {
            tokio::select! {
                res = req_future => {
                    res.context("Failed to send streaming request to llama-server")?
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
            let next_item = if let Some(ref token) = cancel_token {
                tokio::select! {
                    item = stream.next() => item,
                    _ = token.cancelled() => {
                        anyhow::bail!("Streaming cancelled by user.");
                    }
                }
            } else {
                stream.next().await
            };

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
        E: FnMut(ToolEngineEvent) + Send,
    {
        self.chat_with_tools_async_approval(
            messages,
            dispatcher,
            |tool, args| {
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
        mut on_event: E,
        cancel_token: Option<CancellationToken>,
    ) -> Result<String>
    where
        F: Fn(String, Value) -> Fut + Send + Sync,
        Fut: std::future::Future<Output = bool> + Send,
        E: FnMut(ToolEngineEvent) + Send,
    {
        let _guard = GenerationGuard::new();
        let url = format!(
            "http://{}:{}/v1/chat/completions",
            self.config.server_host, self.config.server_port
        );

        let tools_schema = if !dispatcher.is_empty() {
            Some(dispatcher.openai_tools_definitions())
        } else {
            None
        };

        for turn in 0..self.config.max_tool_turns {
            if let Some(ref token) = cancel_token {
                if token.is_cancelled() {
                    anyhow::bail!("Inference cancelled by user.");
                }
            }

            info!("Inference turn {}/{}", turn + 1, self.config.max_tool_turns);

            let prepared_messages = self.prepare_messages(messages);

            let req_body = ChatCompletionRequest {
                model: &self.config.model_file,
                messages: &prepared_messages,
                temperature: self.config.temperature,
                max_tokens: self.config.max_tokens,
                stream: false,
                tools: tools_schema.clone(),
                tool_choice: if tools_schema.is_some() {
                    Some("auto")
                } else {
                    None
                },
            };

            let req_future = self.client.post(&url).json(&req_body).send();

            let resp = if let Some(ref token) = cancel_token {
                tokio::select! {
                    res = req_future => {
                        res.context("Failed to send chat completion request to llama-server")?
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

            let parsed: ChatCompletionResponse = resp
                .json()
                .await
                .context("Failed to parse chat completion response from llama-server")?;

            let choice = parsed
                .choices
                .into_iter()
                .next()
                .ok_or_else(|| anyhow::anyhow!("Received empty choices from llama-server"))?;

            // If the model called tools
            if let Some(tool_calls) = choice.message.tool_calls {
                if !tool_calls.is_empty() {
                    // Record assistant message with tool calls
                    messages.push(ChatMessage {
                        role: MessageRole::Assistant,
                        content: choice.message.content.clone(),
                        name: None,
                        tool_call_id: None,
                        tool_calls: Some(tool_calls.clone()),
                    });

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
                            name: &tool_name,
                            arguments: &args_val,
                        });

                        // Permission & safety check
                        let is_mutating = dispatcher.is_mutating(&tool_name);
                        let is_safe_mode = self.config.safe_mode && is_mutating;
                        let mut rejected = false;

                        if is_safe_mode {
                            info!("Safe mode active: skipped mutating tool '{}'", tool_name);
                        } else if self.config.require_tool_confirmation && is_mutating {
                            let approved = if let Some(ref token) = cancel_token {
                                tokio::select! {
                                    app = should_approve(tool_name.clone(), args_val.clone()) => app,
                                    _ = token.cancelled() => {
                                        anyhow::bail!("Inference cancelled by user while awaiting tool approval.");
                                    }
                                }
                            } else {
                                should_approve(tool_name.clone(), args_val.clone()).await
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
                    let internet_enabled = self.config.internet_enabled;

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
                                    "[Safe Mode Active] Mutating tool execution skipped."
                                        .to_string(),
                                    false,
                                )
                            } else if rejected {
                                (
                                    idx,
                                    call_id,
                                    tool_name,
                                    "Tool execution rejected by user.".to_string(),
                                    false,
                                )
                            } else if tool_name == "web_search" && !internet_enabled {
                                (
                                    idx,
                                    call_id,
                                    tool_name,
                                    "Web search is disabled by the user in settings.".to_string(),
                                    false,
                                )
                            } else {
                                match disp.dispatch(&tool_name, args_val).await {
                                    Ok(out) => (idx, call_id, tool_name, out, true),
                                    Err(err) => {
                                        let err_msg = format!(
                                            "Error executing tool '{}': {}",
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
                            name: &tool_name,
                            output: &output,
                            success,
                        });

                        messages.push(ChatMessage::tool(output, call_id, tool_name));
                    }

                    // Continue multi-turn loop
                    continue;
                }
            }

            // Normal text response
            let mut final_content = choice.message.content.unwrap_or_default();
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
