mod client;
mod helpers;
mod prompt_count;
mod protocol;
mod stream_parser;
mod turn_loop;

use crate::process::ProcessRegistry;
pub use client::INFERENCE_TIMEOUT;
pub(crate) use client::{
    format_host_port, inference_client, is_loopback_host, read_inference_response_body,
    send_inference_request, streaming_inference_client,
};
use helpers::{apply_llama_strict_tool_schemas, move_environment_to_latest_user_message};
pub use protocol::{
    ChatMessage, FunctionCall, MessageMedia, MessageRole, ModelRequestMetrics, ModelRequestOutcome,
    StreamChunkEvent, ToolCall, ToolEngineEvent,
};

use protocol::{
    record_request_built, ChatCompletionRequest, ChatCompletionResponse, GenerationGuard,
};
use stream_parser::strip_thought_tags;

use crate::config::{refresh_host_environment_block, HostEnvironment, PivonConfig};
use crate::context::ContextAccounting;
use crate::native_diagnostics::{runtime_diagnostic, DiagnosticPhase};
use crate::tool_dispatch::ToolDispatcher;
use anyhow::{Context, Result};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tracing::info;

/// Inputs for [`InferenceEngine::execute_turn`].
pub struct TurnRequest<'a> {
    pub messages: &'a mut Vec<ChatMessage>,
    pub dispatcher: &'a ToolDispatcher,
    pub initial_accounting: Option<ContextAccounting>,
    pub cancel_token: Option<CancellationToken>,
}

impl<'a> TurnRequest<'a> {
    pub fn new(messages: &'a mut Vec<ChatMessage>, dispatcher: &'a ToolDispatcher) -> Self {
        Self {
            messages,
            dispatcher,
            initial_accounting: None,
            cancel_token: None,
        }
    }
}

fn noop_chunk(_: StreamChunkEvent) {}
fn noop_request(_: ContextAccounting) {}
fn noop_prepare(_: usize, _: &mut Vec<ChatMessage>) -> Result<Option<ContextAccounting>> {
    Ok(None)
}

/// Lifecycle callbacks for [`InferenceEngine::execute_turn`].
pub struct TurnHooks<F, E, C, A, P> {
    pub should_approve: F,
    pub on_event: E,
    pub on_chunk: C,
    pub on_request: A,
    pub prepare_request: P,
}

impl<F, Fut, E>
    TurnHooks<
        F,
        E,
        fn(StreamChunkEvent),
        fn(ContextAccounting),
        fn(usize, &mut Vec<ChatMessage>) -> Result<Option<ContextAccounting>>,
    >
where
    F: Fn(String, String, Value) -> Fut + Send + Sync,
    Fut: std::future::Future<Output = bool> + Send,
    E: FnMut(ToolEngineEvent) -> Result<()> + Send,
{
    pub fn new(should_approve: F, on_event: E) -> Self {
        Self {
            should_approve,
            on_event,
            on_chunk: noop_chunk,
            on_request: noop_request,
            prepare_request: noop_prepare,
        }
    }
}

impl<F, E, C, A, P> TurnHooks<F, E, C, A, P> {
    pub fn with_on_chunk<C2>(self, on_chunk: C2) -> TurnHooks<F, E, C2, A, P> {
        TurnHooks {
            should_approve: self.should_approve,
            on_event: self.on_event,
            on_chunk,
            on_request: self.on_request,
            prepare_request: self.prepare_request,
        }
    }

    pub fn with_on_request<A2>(self, on_request: A2) -> TurnHooks<F, E, C, A2, P> {
        TurnHooks {
            should_approve: self.should_approve,
            on_event: self.on_event,
            on_chunk: self.on_chunk,
            on_request,
            prepare_request: self.prepare_request,
        }
    }

    pub fn with_prepare_request<P2>(self, prepare_request: P2) -> TurnHooks<F, E, C, A, P2> {
        TurnHooks {
            should_approve: self.should_approve,
            on_event: self.on_event,
            on_chunk: self.on_chunk,
            on_request: self.on_request,
            prepare_request,
        }
    }
}

pub(super) fn maybe_apply_strict_tool_schemas(
    config: &PivonConfig,
    tools_schema: &mut Option<Value>,
) {
    let strict_grammars = config.engine.kind.is_llama_server()
        && (config.engine.strict_tool_grammars
            || std::env::var("PIVON_STRICT_TOOL_GRAMMARS").is_ok_and(|v| v == "1"));
    if strict_grammars {
        if let Some(ref mut defs) = tools_schema {
            apply_llama_strict_tool_schemas(defs);
        }
    }
}

/// The core inference engine, managing llama-server and streaming completions.
pub struct InferenceEngine {
    client: reqwest::Client,
    config: PivonConfig,
}

impl InferenceEngine {
    /// Initialize the inference engine and ensure llama-server is healthy.
    pub async fn load(config: &PivonConfig) -> Result<Self> {
        let client = streaming_inference_client()?;
        let health_client = inference_client(std::time::Duration::from_secs(2))?;

        let global_registry = ProcessRegistry::global();
        let startup_ms = global_registry
            .ensure_server_ready(config, &health_client)
            .await?;
        info!(
            "{} is ready for inference (startup {} ms).",
            config.engine.kind, startup_ms
        );
        crate::attachments::confirm_server_modalities(config, &health_client).await;

        Ok(Self {
            client,
            config: config.clone(),
        })
    }

    /// Connect to the already-ready inference server without starting or
    /// restarting a managed engine. Returns `Ok(None)` when the server is not
    /// currently in [`LifecycleState::Ready`](crate::process::LifecycleState::Ready).
    pub async fn connect_if_ready(config: &PivonConfig) -> Result<Option<Self>> {
        if ProcessRegistry::global().lifecycle_state() != crate::process::LifecycleState::Ready {
            return Ok(None);
        }
        let client = streaming_inference_client()?;
        Ok(Some(Self {
            client,
            config: config.clone(),
        }))
    }

    /// Fire-and-forget background KV-cache prefix prewarm for local managed
    /// engines (`llama.cpp` / `oMLX`). Sends a single 1-token completion with
    /// the exact static grounded system prompt (and optional core tool schemas)
    /// so the engine's KV prefix cache is already hot before the user types.
    ///
    /// Never runs for external APIs, never mutates conversation state, never
    /// touches diagnostics or usage telemetry, and cancels immediately if a
    /// real user turn or server unload starts.
    pub fn spawn_prefix_prewarm(config: PivonConfig, tools_schema: Option<Value>) {
        if !config.engine.kind.is_managed() {
            return;
        }
        let registry = ProcessRegistry::global();
        if registry.is_generating()
            || registry.lifecycle_state() != crate::process::LifecycleState::Ready
        {
            return;
        }
        let cancel = registry.begin_prewarm();
        tokio::spawn(async move {
            Self::prewarm_prefix_with_cancel(&config, tools_schema, cancel).await;
        });
    }

    async fn prewarm_prefix_with_cancel(
        config: &PivonConfig,
        mut tools_schema: Option<Value>,
        cancel: CancellationToken,
    ) {
        struct PrewarmGuard(CancellationToken);
        impl Drop for PrewarmGuard {
            fn drop(&mut self) {
                ProcessRegistry::global().end_prewarm(&self.0);
            }
        }
        let _prewarm_guard = PrewarmGuard(cancel.clone());

        let Ok(client) = inference_client(std::time::Duration::from_secs(60)) else {
            return;
        };
        let static_system =
            crate::config::strip_host_environment_block(&config.build_grounded_system_prompt());
        maybe_apply_strict_tool_schemas(config, &mut tools_schema);
        let messages = [ChatMessage::system(static_system)];
        let tool_choice = tools_schema.as_ref().map(|_| "auto");
        let num_loops = match config.effective_num_loops() {
            n if n > 1 => Some(n),
            _ => None,
        };
        let req_body = ChatCompletionRequest {
            model: &config.model_file,
            messages: &messages,
            extra: config.sampling_request_fields(),
            max_tokens: 1,
            chat_template_kwargs: config.chat_template_kwargs(),
            stream: false,
            stream_options: None,
            tools: tools_schema,
            tool_choice,
            num_loops,
            cache_prompt: None,
        };
        let url = format!(
            "http://{}/v1/chat/completions",
            format_host_port(&config.server_host, config.server_port)
        );
        let started = std::time::Instant::now();
        let req_future = send_inference_request(
            client.post(&url).json(&req_body),
            &config.server_host,
            config.engine.kind,
        );
        tokio::select! {
            _ = cancel.cancelled() => {
                tracing::debug!("Background KV prefix prewarm cancelled before completion");
            }
            res = req_future => {
                match res {
                    Ok(resp) if resp.status().is_success() => {
                        let _ = tokio::select! {
                            _ = cancel.cancelled() => None,
                            bytes = resp.bytes() => Some(bytes),
                        };
                        info!(
                            "Background KV prefix prewarm completed in {} ms",
                            started.elapsed().as_millis()
                        );
                    }
                    Ok(resp) => {
                        tracing::debug!(
                            "Background KV prefix prewarm returned HTTP {}",
                            resp.status()
                        );
                    }
                    Err(error) => {
                        tracing::debug!("Background KV prefix prewarm skipped: {}", error);
                    }
                }
            }
        }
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
        })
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
        self.chat_with_options(messages, false).await
    }

    /// Send a single-shot background maintenance completion request (e.g. Dreamer Pass 3).
    ///
    /// Never resets inactivity (`record_activity`), never wakes a sleeping managed server,
    /// forces thinking off, and disables Loop Head (`num_loops: None`).
    pub async fn chat_background(&self, messages: Vec<ChatMessage>) -> Result<String> {
        self.chat_background_in(messages, ProcessRegistry::global())
            .await
    }

    pub(super) async fn chat_background_in(
        &self,
        messages: Vec<ChatMessage>,
        registry: &ProcessRegistry,
    ) -> Result<String> {
        if self.config.engine.kind.is_managed()
            && registry.lifecycle_state() != crate::process::LifecycleState::Ready
        {
            anyhow::bail!("managed inference server is not ready for background chat");
        }
        self.chat_with_options(&messages, true).await
    }

    async fn chat_with_options(
        &self,
        messages: &[ChatMessage],
        background: bool,
    ) -> Result<String> {
        self.config.validate_offline_endpoints()?;
        let _guard = if background {
            GenerationGuard::new_background().await?
        } else {
            GenerationGuard::new().await?
        };
        let url = format!(
            "http://{}/v1/chat/completions",
            format_host_port(&self.config.server_host, self.config.server_port)
        );

        let prepared_messages = self.prepare_messages(messages);
        let chat_template_kwargs = if background {
            self.config.internal_task_template_kwargs()
        } else {
            self.config.chat_template_kwargs()
        };
        let num_loops = if background {
            None
        } else {
            match self.config.effective_num_loops() {
                n if n > 1 => Some(n),
                _ => None,
            }
        };

        let req_body = ChatCompletionRequest {
            model: &self.config.model_file,
            messages: &prepared_messages,
            extra: self.config.generation_request_fields(),
            max_tokens: self.config.effective_max_tokens(),
            chat_template_kwargs,
            stream: false,
            stream_options: None,
            tools: None,
            tool_choice: None,
            num_loops,
            cache_prompt: (background && self.config.engine.kind.is_llama_server()).then_some(false),
        };

        let diagnostic = runtime_diagnostic()?;
        record_request_built(
            diagnostic.as_deref(),
            &req_body,
            self.config.context_length,
            !background && !self.config.disable_thinking,
            1,
        )?;

        let resp = match send_inference_request(
            self.client.post(&url).json(&req_body),
            &self.config.server_host,
            self.config.engine.kind,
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

        if background || self.config.disable_thinking {
            content = strip_thought_tags(&content);
        }

        if !background {
            ProcessRegistry::global().record_activity();
        }
        if let Some(diagnostic) = &diagnostic {
            diagnostic.record_phase(DiagnosticPhase::RequestComplete)?;
        }
        Ok(content)
    }
}

#[cfg(test)]
mod tests;
