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
        let Ok(client) = inference_client(std::time::Duration::from_secs(60)) else {
            return;
        };
        let static_system =
            crate::config::strip_host_environment_block(&config.build_grounded_system_prompt());
        let strict_grammars = config.engine.kind == crate::engines::EngineKind::LlamaCpp
            && (config.engine.strict_tool_grammars
                || std::env::var("PIVON_STRICT_TOOL_GRAMMARS").is_ok_and(|v| v == "1"));
        if strict_grammars {
            if let Some(ref mut defs) = tools_schema {
                apply_llama_strict_tool_schemas(defs);
            }
        }
        let messages = [ChatMessage::system(static_system)];
        let tool_choice = tools_schema.as_ref().map(|_| "auto");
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
        };
        let url = format!(
            "http://{}:{}/v1/chat/completions",
            config.server_host, config.server_port
        );
        let started = std::time::Instant::now();
        let req_future = send_inference_request(
            client.post(&url).json(&req_body),
            &config.server_host,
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
            stream_options: None,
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
}

#[cfg(test)]
mod tests;
