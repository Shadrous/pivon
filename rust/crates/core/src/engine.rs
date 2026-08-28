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

            tracing::debug!(
                "Dispatching chat completion request payload to llama-server: {}",
                serde_json::to_string(&req_body).unwrap_or_default()
            );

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

            // Debug dump full JSON of what was sent and what was acquired
            let debug_dump = json!({
                "turn": turn + 1,
                "timestamp": chrono::Utc::now().to_rfc3339(),
                "request": {
                    "messages": &prepared_messages,
                    "tools": &tools_schema,
                },
                "response": &parsed,
            });
            let dump_dir = if std::path::Path::new("data").exists() || std::path::Path::new("rust").exists() {
                std::path::PathBuf::from("data/logs")
            } else if std::path::Path::new("../../data").exists() {
                std::path::PathBuf::from("../../data/logs")
            } else if std::path::Path::new("../data").exists() {
                std::path::PathBuf::from("../data/logs")
            } else {
                std::path::PathBuf::from("data/logs")
            };
            let _ = std::fs::create_dir_all(&dump_dir);
            let _ = std::fs::write(
                dump_dir.join("last_inference_dump.json"),
                serde_json::to_string_pretty(&debug_dump).unwrap_or_default(),
            );

            let choice = parsed
                .choices
                .into_iter()
                .next()
                .ok_or_else(|| anyhow::anyhow!("Received empty choices from llama-server"))?;

            // If the model called tools natively or via embedded JSON tool syntax
            let mut detected_tool_calls = choice.message.tool_calls.clone();
            if detected_tool_calls.as_ref().is_none_or(|v| v.is_empty()) {
                if let Some(ref content) = choice.message.content {
                    detected_tool_calls = try_extract_embedded_tool_call(content, dispatcher);
                }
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
                            } else if tool_name == "web_search" && !internet_enabled {
                                (
                                    idx,
                                    call_id,
                                    tool_name,
                                    "Web search is currently disabled by the user in settings. Please inform the user."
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
        let v6 = "I need to run the tool:\n* `web_search(query=\"height of Atatürk\")`\nNow waiting...";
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
        let mut dispatcher = ToolDispatcher::new();
        dispatcher.register(Arc::new(piertanova_tools::GetCurrentTimeTool));
        dispatcher.register(Arc::new(piertanova_tools::WebSearchTool::default()));

        let schema = dispatcher.openai_tools_definitions();
        let messages = vec![ChatMessage::user("What day was it 360 days ago")];

        let req = ChatCompletionRequest {
            model: "gemma-4.gguf",
            messages: &messages,
            temperature: 0.7,
            max_tokens: 4096,
            stream: false,
            tools: Some(schema),
            tool_choice: Some("auto"),
        };

        let serialized = serde_json::to_string(&req).expect("Failed to serialize request");
        assert!(serialized.contains("get_current_time"));
        assert!(serialized.contains("web_search"));
        assert!(serialized.contains("\"tool_choice\":\"auto\""));
    }
}
