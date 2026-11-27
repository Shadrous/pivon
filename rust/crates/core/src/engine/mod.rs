mod client;
mod helpers;
mod protocol;
mod stream_parser;
mod turn_loop;

pub use crate::process::LlamaServerProcess;
use crate::process::ProcessRegistry;
pub use client::INFERENCE_TIMEOUT;
pub(crate) use client::{
    inference_client, is_loopback_host, read_inference_response_body, send_inference_request,
    streaming_inference_client,
};
use helpers::{move_environment_to_latest_user_message, stream_failure_message};
pub use protocol::{
    ChatMessage, FunctionCall, MessageMedia, MessageRole, StreamChunkEvent, ToolCall,
    ToolEngineEvent,
};

use client::next_inference_stream_item;
use protocol::{
    record_request_built, ChatCompletionRequest, ChatCompletionResponse, ChatStreamChunk,
    GenerationGuard,
};
use stream_parser::strip_thought_tags;

use crate::config::{refresh_host_environment_block, HostEnvironment, PivonConfig};
use crate::context::ContextAccounting;
use crate::native_diagnostics::{runtime_diagnostic, DiagnosticPhase};
use crate::tool_dispatch::ToolDispatcher;
use anyhow::{Context, Result};
use eventsource_stream::Eventsource;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

/// The core inference engine, managing llama-server and streaming completions.
pub struct InferenceEngine {
    client: reqwest::Client,
    config: PivonConfig,
    model_name: String,
}

impl InferenceEngine {
    /// Initialize the inference engine and ensure llama-server is healthy.
    pub async fn load(config: &PivonConfig) -> Result<Self> {
        let client = streaming_inference_client()?;

        let global_registry = ProcessRegistry::global();
        let startup_ms = global_registry.ensure_server_ready(config, &client).await?;
        info!(
            "{} is ready for inference (startup {} ms).",
            config.engine.kind, startup_ms
        );
        crate::attachments::confirm_server_modalities(config, &client).await;

        Ok(Self {
            client,
            config: config.clone(),
            model_name: config.model_file.clone(),
        })
    }

    /// Construct the real inference engine against an injected local HTTP
    /// fixture without starting or adopting a llama-server process.
    ///
    /// This helper exists for cross-crate tests that exercise the production
    /// streaming/tool orchestration while replacing only the inference
    /// transport boundary.
    #[cfg(feature = "test-helpers")]
    #[doc(hidden)]
    pub fn with_test_http_transport(config: &PivonConfig) -> Result<Self> {
        Ok(Self {
            client: streaming_inference_client()?,
            config: config.clone(),
            model_name: config.model_file.clone(),
        })
    }

    /// Display name of the loaded model.
    pub fn model_name(&self) -> &str {
        &self.model_name
    }

    /// Apply the CLI/GUI safe-mode choice to subsequent interactive tool calls.
    pub fn set_safe_mode(&mut self, enabled: bool) {
        self.config.safe_mode = enabled;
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
        self.prepare_messages_with_environment(messages, &self.config.host_environment())
    }

    fn prepare_messages_with_environment(
        &self,
        messages: &[ChatMessage],
        environment: &HostEnvironment,
    ) -> Vec<ChatMessage> {
        let mut prepared = messages.to_vec();
        let grounded = self
            .config
            .build_grounded_system_prompt_with_environment(environment);

        if let Some(first) = prepared.first_mut() {
            if first.role == MessageRole::System {
                if let Some(ref mut content) = first.content {
                    if content.contains("<host_environment>") {
                        *content = refresh_host_environment_block(content, environment);
                    } else {
                        content.push_str("\n\n");
                        content.push_str(&grounded);
                    }
                    if self.config.disable_thinking && !content.contains("Do not use <thought>") {
                        content.push_str(
                            " Respond directly and concisely. Do not use <thought> tags.",
                        );
                    }
                } else {
                    first.content = Some(grounded);
                }
            } else {
                prepared.insert(0, ChatMessage::system(&grounded));
            }
        } else {
            prepared.push(ChatMessage::system(&grounded));
        }

        move_environment_to_latest_user_message(&mut prepared, environment);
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
            extra: self.config.generation_request_fields(),
            max_tokens: self.config.effective_max_tokens(),
            chat_template_kwargs: self.config.chat_template_kwargs(),
            stream: false,
            tools: None,
            tool_choice: None,
        };

        let diagnostic = runtime_diagnostic()?;
        record_request_built(
            diagnostic.as_deref(),
            &req_body,
            self.config.context_length,
            !self.config.disable_thinking,
            1,
        )?;

        let resp = match send_inference_request(
            self.client.post(&url).json(&req_body),
            &self.config.server_host,
        )
        .await
        {
            Ok(response) => response,
            Err(error) => {
                if let Some(diagnostic) = &diagnostic {
                    diagnostic.record_error("transport")?;
                    diagnostic.record_phase(DiagnosticPhase::RequestFailed)?;
                }
                return Err(error);
            }
        };
        if let Some(diagnostic) = &diagnostic {
            diagnostic.record_phase(DiagnosticPhase::ResponseStatus(resp.status().as_u16()))?;
        }

        if !resp.status().is_success() {
            if let Some(diagnostic) = &diagnostic {
                diagnostic.record_error("stream")?;
                diagnostic.record_phase(DiagnosticPhase::RequestFailed)?;
            }
            let err_text = resp.text().await.unwrap_or_default();
            anyhow::bail!("llama-server error: {}", err_text);
        }

        let body = match read_inference_response_body(resp, &self.config.server_host).await {
            Ok(body) => body,
            Err(error) => {
                if let Some(diagnostic) = &diagnostic {
                    diagnostic.record_error("stream")?;
                    diagnostic.record_phase(DiagnosticPhase::RequestFailed)?;
                }
                return Err(error);
            }
        };
        let parsed: ChatCompletionResponse = match serde_json::from_slice(&body)
            .context("Failed to parse chat response from llama-server")
        {
            Ok(response) => response,
            Err(error) => {
                if let Some(diagnostic) = &diagnostic {
                    diagnostic.record_error("stream")?;
                    diagnostic.record_phase(DiagnosticPhase::RequestFailed)?;
                }
                return Err(error);
            }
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
        if let Some(diagnostic) = &diagnostic {
            diagnostic.record_phase(DiagnosticPhase::RequestComplete)?;
        }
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
            extra: self.config.generation_request_fields(),
            max_tokens: self.config.effective_max_tokens(),
            chat_template_kwargs: self.config.chat_template_kwargs(),
            stream: true,
            tools: None,
            tool_choice: None,
        };

        let diagnostic = runtime_diagnostic()?;
        record_request_built(
            diagnostic.as_deref(),
            &req_body,
            self.config.context_length,
            !self.config.disable_thinking,
            1,
        )?;

        let req_future = send_inference_request(
            self.client.post(&url).json(&req_body),
            &self.config.server_host,
        );

        let response_result = if let Some(ref token) = cancel_token {
            tokio::select! {
                res = req_future => res,
                _ = token.cancelled() => {
                    if let Some(diagnostic) = &diagnostic {
                        diagnostic.record_phase(DiagnosticPhase::RequestCancelled)?;
                        diagnostic.record_error("cancel")?;
                    }
                    anyhow::bail!("Streaming cancelled by user.");
                }
            }
        } else {
            req_future.await
        };
        let resp = match response_result {
            Ok(response) => response,
            Err(error) => {
                if let Some(diagnostic) = &diagnostic {
                    diagnostic.record_error("transport")?;
                    diagnostic.record_phase(DiagnosticPhase::RequestFailed)?;
                }
                return Err(error).context("Failed to send streaming request to llama-server");
            }
        };
        if let Some(diagnostic) = &diagnostic {
            diagnostic.record_phase(DiagnosticPhase::ResponseStatus(resp.status().as_u16()))?;
        }

        if !resp.status().is_success() {
            if let Some(diagnostic) = &diagnostic {
                diagnostic.record_error("stream")?;
                diagnostic.record_phase(DiagnosticPhase::RequestFailed)?;
            }
            let err_text = resp.text().await.unwrap_or_default();
            anyhow::bail!("llama-server streaming error: {}", err_text);
        }

        let mut stream = resp.bytes_stream().eventsource();
        let mut full_response = String::new();
        let mut in_thought_block = false;
        let mut first_sse_event = false;
        let mut stream_failed = false;
        let mut stream_error: Option<String> = None;

        loop {
            let next_item = match next_inference_stream_item(
                &mut stream,
                !is_loopback_host(&self.config.server_host),
                cancel_token.as_ref(),
            )
            .await
            {
                Ok(item) => item,
                Err(error) => {
                    if let Some(diagnostic) = &diagnostic {
                        let cancelled = cancel_token
                            .as_ref()
                            .is_some_and(CancellationToken::is_cancelled);
                        diagnostic.record_error(if cancelled { "cancel" } else { "stream" })?;
                        diagnostic.record_phase(if cancelled {
                            DiagnosticPhase::RequestCancelled
                        } else {
                            DiagnosticPhase::RequestFailed
                        })?;
                    }
                    return Err(error);
                }
            };

            let event_res = match next_item {
                Some(res) => res,
                None => break,
            };

            match event_res {
                Ok(event) => {
                    if !first_sse_event {
                        first_sse_event = true;
                        if let Some(diagnostic) = &diagnostic {
                            diagnostic.record_phase(DiagnosticPhase::FirstSseEvent)?;
                        }
                    }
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
                    stream_failed = true;
                    stream_error = Some(e.to_string());
                    if let Some(diagnostic) = &diagnostic {
                        diagnostic.record_error("stream")?;
                        diagnostic.record_phase(DiagnosticPhase::RequestFailed)?;
                    }
                    break;
                }
            }
        }

        if !stream_failed {
            if let Some(diagnostic) = &diagnostic {
                diagnostic.record_phase(DiagnosticPhase::RequestComplete)?;
            }
        }
        if let Some(error) = stream_error {
            anyhow::bail!(stream_failure_message(&error));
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
        on_event: E,
        on_chunk: C,
        on_request: A,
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
        self.chat_with_tools_async_approval_streaming_with_request_preparation(
            messages,
            dispatcher,
            should_approve,
            on_event,
            on_chunk,
            on_request,
            initial_accounting,
            |_, _| Ok(None),
            cancel_token,
        )
        .await
    }
}

#[cfg(test)]
mod tests;
