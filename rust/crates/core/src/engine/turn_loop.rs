use super::client::{is_loopback_host, next_inference_stream_item, send_inference_request};
use super::helpers::{
    append_to_latest_tool_or_user, append_to_latest_user_message, apply_learned_fixes_to_calls,
    apply_llama_strict_tool_schemas, attach_failure_notes, attach_media_parts,
    attach_tool_turn_reasoning, ensure_unique_tool_call_ids, is_deterministic_retryable_tool_error,
    offers_tool, record_learned_recovery, repair_tool_call_arguments, stream_failure_message,
    wrap_untrusted_tool_outputs, ANSWER_FROM_FINDINGS, ANSWER_IN_TEXT, ATTACHED_FILES_NOTE,
    CITED_WITHOUT_SEARCH, FORCED_ANSWER_NOTE, SEARCH_BEFORE_CITING, STOPPED_ANSWER,
    UNFINISHED_ANSWER,
};
use super::protocol::{
    record_request_built, ChatCompletionRequest, ChatMessage, ChatStreamChunk, FunctionCall,
    GenerationGuard, MessageRole, StreamChunkEvent, ToolCall, ToolEngineEvent, ToolExecutionRecord,
};
use super::stream_parser::{
    strip_thought_tags, strip_tool_call_markup, try_extract_embedded_tool_call, PartialToolCall,
    StreamTextParser,
};
use super::InferenceEngine;
use crate::config::PivonConfig;
use crate::context::{ContextAccounting, TokenCounter};
use crate::native_diagnostics::{runtime_diagnostic, DiagnosticPhase};
use crate::tool_dispatch::{CleanupStatus, ToolCleanupError, ToolDispatcher, TOOL_CLEANUP_TIMEOUT};
use anyhow::{Context, Result};
use eventsource_stream::Eventsource;
use pivon_memory::search_graph::models::SourceEvidence;
use serde_json::{json, Value};
use std::collections::HashMap;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

impl InferenceEngine {
    /// Streaming multi-turn inference with fresh request preparation before
    /// every HTTP turn. Frontends may replace the protocol-local message copy
    /// with a newly assembled view of durable context and semantic accounting.
    #[allow(clippy::too_many_arguments)]
    pub async fn chat_with_tools_async_approval_streaming_with_request_preparation<
        F,
        Fut,
        E,
        C,
        A,
        P,
    >(
        &self,
        messages: &mut Vec<ChatMessage>,
        dispatcher: &ToolDispatcher,
        should_approve: F,
        mut on_event: E,
        mut on_chunk: C,
        mut on_request: A,
        initial_accounting: Option<ContextAccounting>,
        mut prepare_request: P,
        cancel_token: Option<CancellationToken>,
    ) -> Result<String>
    where
        F: Fn(String, String, Value) -> Fut + Send + Sync,
        Fut: std::future::Future<Output = bool> + Send,
        E: FnMut(ToolEngineEvent) -> Result<()> + Send,
        C: FnMut(StreamChunkEvent) + Send,
        A: FnMut(ContextAccounting) + Send,
        P: FnMut(usize, &mut Vec<ChatMessage>) -> Result<Option<ContextAccounting>> + Send,
    {
        self.config.validate_offline_endpoints()?;
        let _guard = GenerationGuard::new().await?;
        let url = format!(
            "http://{}:{}/v1/chat/completions",
            self.config.server_host, self.config.server_port
        );

        // Lazily register the routing ONNX MiniLM embedder (zero RAM until first embed;
        // shares the RAG embedder unless a distinct routing model is configured).
        let _ = crate::minilm::ensure_active_router_embedder(&self.config);

        let tools_schema =
            resolve_routed_tools_schema(&self.config, messages, dispatcher, &mut on_event)?;
        let token_counter = TokenCounter::new(&self.config.server_host, self.config.server_port);
        let mut semantic_accounting = initial_accounting.unwrap_or_default();
        let diagnostic = runtime_diagnostic()?;
        // Outcomes of every tool call in this request, for the final answer's
        // claimed-action check.
        let mut request_outcomes: Vec<crate::honesty::ToolOutcome> = Vec::new();
        // Search evidence returned in this request, in the order the model saw
        // it, and the largest source number one tool result showed.
        let mut request_sources: Vec<SourceEvidence> = Vec::new();
        let mut numbered_sources = 0usize;
        // Skips calls that repeat earlier successful ones in this request.
        let mut loop_guard = crate::loop_guard::LoopGuard::new();
        // One environment snapshot for every turn of this request: a system
        // prompt that changes between tool turns stops the engine reusing the
        // prompt it already processed.
        let environment = self.config.host_environment();
        let attachment_store = crate::attachments::store_dir(&self.config);
        // Set when a draft answer needs one retry (it cited sources without
        // searching, or was only tool-call markup): the retry's request
        // carries this note, never stored. Each kind of retry happens once.
        let mut request_note: Option<&'static str> = None;
        let mut selective_retry_used = false;
        let mut failed_tool_attempts: Vec<(String, Vec<String>, bool)> = Vec::new();
        let mut selective_retry_note: Option<String> = None;
        let mut search_retry_used = false;
        let mut markup_retry_used = false;
        // A forced answer that came back as a tool call written as text gets
        // one more turn without tool schemas, past the turn limit if needed:
        // the findings are already in the conversation.
        let mut rescue_turn = false;
        // A turn whose thinking looped, or used the whole limit without an
        // answer, is asked again once with thinking off.
        let mut thinking_off_retry_used = false;
        let mut thinking_off_now = false;
        // Auto thinking: the vector model decides once per request from the
        // latest message and the reply before it. Without the model, Auto
        // thinks as On.
        let latest_user_has_attachments = messages
            .iter()
            .rev()
            .find(|message| message.role == MessageRole::User)
            .is_some_and(|message| !message.media.attachments.is_empty());
        let auto_thinking = resolve_auto_thinking(
            &self.config,
            messages,
            latest_user_has_attachments,
            &mut on_event,
        )?;
        let auto_quick_config = PivonConfig {
            thinking_level: 1,
            ..self.config.clone()
        };
        // Notes for repeated failures, by tool call id. They ride on that
        // tool result in every later request of this one (so the prompt
        // prefix stays the same) and are never stored.
        let mut failure_notes: HashMap<String, String> = HashMap::new();
        // The reasoning behind each tool-call turn of this request, by the
        // turn's first call id. Later turns of this request send it back on
        // that assistant message (vendor guidance for Qwen3.5 and LFM3, and
        // the engine's cached prompt already holds it); it is never stored,
        // so the next message starts without it.
        let mut tool_turn_reasoning: HashMap<String, String> = HashMap::new();
        // Once the user denies a mutating tool call in this request, never ask
        // again or allow an equivalent mutation in the same request; force a
        // direct honest answer on the next turn. A later user turn starts fresh.
        let mut user_denied_mutation = false;
        let offers_search = offers_tool(tools_schema.as_ref(), "search");
        // Earlier search results or cited answers in this conversation. Only
        // then are `[n]` markers without a new search a sign of reused
        // findings; some models also write "[1]" as a habit in plain answers.
        let earlier_citations = has_earlier_citations(messages);

        for turn in 0..=self.config.max_tool_turns {
            if turn == self.config.max_tool_turns && !rescue_turn {
                break;
            }
            self.config.validate_offline_endpoints()?;
            if let Some(ref token) = cancel_token {
                if token.is_cancelled() {
                    anyhow::bail!("Inference cancelled by user.");
                }
            }

            info!("Inference turn {}/{}", turn + 1, self.config.max_tool_turns);
            // After repeated calls, or on the last allowed turn after tool
            // use, ask for the answer: the tools stay in the prompt (so the
            // cached prefix is reused) but the model may not call them.
            let answer_now = turn > 0
                && (rescue_turn
                    || user_denied_mutation
                    || loop_guard.should_answer_now()
                    || turn + 1 >= self.config.max_tool_turns);
            if answer_now {
                info!("Asking for an answer without further tool calls");
                on_event(ToolEngineEvent::Decision { code: "answer_now" })?;
            }

            if let Some(refreshed) = prepare_request(turn, messages)? {
                semantic_accounting = refreshed;
            }

            let mut prepared_messages =
                self.prepare_messages_with_environment(messages, &environment);
            if latest_user_has_attachments {
                append_to_latest_user_message(&mut prepared_messages, ATTACHED_FILES_NOTE);
            }
            if let Some(note) = request_note {
                append_to_latest_user_message(&mut prepared_messages, note);
            }
            if let Some(note) = selective_retry_note.take() {
                append_to_latest_tool_or_user(&mut prepared_messages, &note);
            }
            wrap_untrusted_tool_outputs(&mut prepared_messages);
            attach_failure_notes(&mut prepared_messages, &failure_notes);
            if answer_now && !rescue_turn {
                append_to_latest_tool_or_user(&mut prepared_messages, FORCED_ANSWER_NOTE);
            } else if turn > 0 && !answer_now {
                let turns_left = self.config.max_tool_turns.saturating_sub(turn + 1);
                if turns_left > 0 && turns_left <= 2 {
                    let note = format!(
                        "[{turns_left} tool turn{} left; wrap up soon or answer from what you found.]",
                        if turns_left == 1 { "" } else { "s" }
                    );
                    append_to_latest_tool_or_user(&mut prepared_messages, &note);
                }
            }
            attach_tool_turn_reasoning(&mut prepared_messages, &tool_turn_reasoning);
            attach_media_parts(&mut prepared_messages, &attachment_store);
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

            let thinking_this_turn = !self.config.disable_thinking
                && !thinking_off_now
                && auto_thinking != Some(crate::thinking::AutoThinking::Off);
            let turn_config = if auto_thinking == Some(crate::thinking::AutoThinking::Quick) {
                &auto_quick_config
            } else {
                &self.config
            };
            let req_body = ChatCompletionRequest {
                model: &self.config.model_file,
                messages: &prepared_messages,
                extra: if thinking_this_turn {
                    turn_config.generation_request_fields()
                } else {
                    self.config.sampling_request_fields()
                },
                max_tokens: if thinking_this_turn {
                    turn_config.effective_max_tokens()
                } else {
                    self.config.max_tokens
                },
                chat_template_kwargs: if thinking_this_turn {
                    turn_config.chat_template_kwargs()
                } else {
                    self.config.internal_task_template_kwargs()
                },
                stream: true,
                // The rescue turn leaves the schemas out: some small models
                // keep writing calls as text while they can see tools.
                tools: if rescue_turn {
                    None
                } else {
                    tools_schema.clone()
                },
                tool_choice: match (&tools_schema, answer_now, rescue_turn) {
                    (None, _, _) | (_, _, true) => None,
                    (Some(_), false, _) => Some("auto"),
                    (Some(_), true, _) => Some("none"),
                },
            };
            thinking_off_now = false;

            if let Some(diagnostic) = &diagnostic {
                diagnostic.record_turn_index(turn + 1)?;
            }
            record_request_built(
                diagnostic.as_deref(),
                &req_body,
                self.config.context_length,
                !self.config.disable_thinking,
                turn + 1,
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
                        anyhow::bail!("Inference cancelled by user.");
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
                    return Err(error)
                        .context("Failed to send chat completion request to llama-server");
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

            let mut stream = resp.bytes_stream().eventsource();
            let mut full_response = String::new();
            let mut text_parser = StreamTextParser::new();
            let mut partial_tool_calls: Vec<PartialToolCall> = Vec::new();
            let thinking_enabled = !self.config.disable_thinking;
            let mut first_sse_event = false;
            let mut stream_failed = false;
            let mut stream_error: Option<String> = None;
            let mut thought_watch = crate::stream_watch::RepetitionDetector::new();
            let mut answer_watch = crate::stream_watch::RepetitionDetector::new();
            let mut stop: Option<crate::stream_watch::GenerationStop> = None;
            let mut turn_reasoning = String::new();
            let mut emit_chunk = |event| match event {
                StreamChunkEvent::Thought(_) if !thinking_enabled => {}
                StreamChunkEvent::Thought(text) => {
                    if thinking_this_turn {
                        turn_reasoning.push_str(&text);
                    }
                    on_chunk(StreamChunkEvent::Thought(text));
                }
                other => on_chunk(other),
            };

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

                        let Ok(chunk) = serde_json::from_str::<ChatStreamChunk>(&event.data) else {
                            continue;
                        };

                        for choice in chunk.choices {
                            if choice.finish_reason.as_deref() == Some("length") {
                                stop = Some(crate::stream_watch::GenerationStop::LengthLimit);
                            }
                            let delta = choice.delta;
                            if let Some(reasoning) = delta.reasoning_content {
                                if !reasoning.is_empty() {
                                    if thought_watch.feed(&reasoning) {
                                        stop = Some(
                                            crate::stream_watch::GenerationStop::RepeatedThinking,
                                        );
                                    }
                                    emit_chunk(StreamChunkEvent::Thought(reasoning));
                                }
                            }
                            if let Some(content) = delta.content {
                                if !content.is_empty() {
                                    // Thinking inside the content (tags the
                                    // server left in) is watched as thinking.
                                    let looped = if text_parser.in_thought {
                                        thought_watch.feed(&content)
                                    } else {
                                        answer_watch.feed(&content)
                                    };
                                    if looped {
                                        stop = Some(if text_parser.in_thought {
                                            crate::stream_watch::GenerationStop::RepeatedThinking
                                        } else {
                                            crate::stream_watch::GenerationStop::RepeatedAnswer
                                        });
                                    }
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
                        // A loop stops the generation here: dropping the
                        // stream closes the connection, which ends it on the
                        // server too.
                        if stop.is_some_and(|reason| {
                            reason != crate::stream_watch::GenerationStop::LengthLimit
                        }) {
                            warn!("Stopped a generation that started repeating itself");
                            break;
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

            text_parser.flush(&mut emit_chunk, &mut full_response);
            drop(stream);
            // A broken stream is not an answer: an empty or half-written
            // reply would read as the model's own.
            if let Some(error) = stream_error {
                anyhow::bail!(stream_failure_message(&error));
            }

            if let Some(reason) = stop {
                info!("Generation stopped early: {}", reason.label());
                on_event(ToolEngineEvent::GenerationStopped { reason })?;
            }
            if stop == Some(crate::stream_watch::GenerationStop::RepeatedAnswer) {
                if let Some(chunk) = answer_watch.repeated_chunk() {
                    full_response = crate::stream_watch::trim_repetition(&full_response, chunk);
                }
            }
            let can_retry_without_thinking = thinking_this_turn
                && !thinking_off_retry_used
                && turn + 1 < self.config.max_tool_turns;
            if stop == Some(crate::stream_watch::GenerationStop::RepeatedThinking)
                && can_retry_without_thinking
                && partial_tool_calls.iter().all(|call| call.name.is_empty())
            {
                info!("Thinking went in circles; asking again with thinking off");
                on_event(ToolEngineEvent::Decision {
                    code: "thinking_off_retry",
                })?;
                thinking_off_retry_used = true;
                thinking_off_now = true;
                continue;
            }

            let streamed_tool_calls: Vec<ToolCall> = partial_tool_calls
                .into_iter()
                .filter(|call| !call.name.is_empty())
                .map(|call| ToolCall {
                    id: call.id,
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
            if answer_now {
                if detected_tool_calls.is_some() {
                    warn!("Ignored tool calls on a turn that asked for an answer");
                    on_event(ToolEngineEvent::Decision {
                        code: "ignored_forced_calls",
                    })?;
                }
                detected_tool_calls = None;
            } else if detected_tool_calls.as_ref().is_none_or(|v| v.is_empty()) {
                detected_tool_calls = try_extract_embedded_tool_call(&full_response, dispatcher);
            }

            if let Some(calls) = detected_tool_calls.as_mut() {
                ensure_unique_tool_call_ids(calls);
                apply_learned_fixes_to_calls(calls, dispatcher, &self.config);
                repair_tool_call_arguments(calls, dispatcher);
            }

            if let Some(tool_calls) = detected_tool_calls {
                if !tool_calls.is_empty() {
                    let msg_len_before_turn = messages.len();
                    // External servers may reject the extra field.
                    let reasoning = turn_reasoning.trim();
                    if !reasoning.is_empty() && self.config.engine.kind.is_managed() {
                        tool_turn_reasoning.insert(tool_calls[0].id.clone(), reasoning.to_string());
                    }
                    // Record assistant message with tool calls — immediate truncation (empty content)
                    // ensuring no trailing monologue or simulated waiting leaks into the history
                    messages.push(ChatMessage {
                        role: MessageRole::Assistant,
                        content: Some(String::new()),
                        name: None,
                        tool_call_id: None,
                        tool_calls: Some(tool_calls.clone()),
                        reasoning_content: None,
                        media: Default::default(),
                    });

                    // Only defer persisting `AssistantToolCalls` when this turn is
                    // eligible for Selective N=2 rollback (all calls non-mutating and
                    // retry budget remaining). If Candidate 1 triggers rollback, neither
                    // `AssistantToolCalls` nor `ToolResult` is persisted to SQLite so
                    // DB-backed `prepare_request` cannot resurrect the failed turn.
                    let may_selective_n2 = self.config.selective_verification
                        && !selective_retry_used
                        && turn + 1 < self.config.max_tool_turns
                        && tool_calls.iter().all(|call| {
                            let args_val: Value = serde_json::from_str(&call.function.arguments)
                                .unwrap_or(json!({ "raw": call.function.arguments }));
                            !dispatcher
                                .mutation_for_args(&call.function.name, &args_val)
                                .unwrap_or(false)
                        });
                    let deferred_envelope = if may_selective_n2 {
                        Some(tool_calls.clone())
                    } else {
                        // Persist/observe the complete protocol envelope before
                        // any result is produced. A callback failure aborts the
                        // turn, so callers cannot report a complete transcript
                        // after the envelope or result write failed.
                        on_event(ToolEngineEvent::AssistantToolCalls { calls: &tool_calls })?;
                        None
                    };

                    // 1. First pass: Emit CallingTool events and process permissions.
                    // Cancellation still completes the persisted tool group with
                    // truthful per-call outcomes; it must not leave an assistant
                    // envelope with missing tool results.
                    let mut runnable_calls = Vec::new();
                    let mut cancelled_calls = Vec::new();
                    let mut call_arguments: HashMap<String, Value> = HashMap::new();
                    let mut cancellation_observed = false;
                    let mut repeated_calls = Vec::new();
                    loop_guard.begin_turn();

                    for (idx, call) in tool_calls.into_iter().enumerate() {
                        if let Some(ref token) = cancel_token {
                            if token.is_cancelled() {
                                cancellation_observed = true;
                                cancelled_calls.push((idx, call.id, call.function.name));
                                continue;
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
                        call_arguments.insert(call.id.clone(), args_val.clone());

                        if let Some(note) = loop_guard.check(&tool_name, &args_val) {
                            info!("Skipped a repeated '{}' call", tool_name);
                            on_event(ToolEngineEvent::Decision {
                                code: "skipped_repeat",
                            })?;
                            repeated_calls.push((idx, call.id, tool_name, note));
                            continue;
                        }

                        // Permission & safety check
                        // Malformed and unknown invocations are treated as
                        // mutating until dispatch can reject them safely.
                        let is_mutating = dispatcher
                            .mutation_for_args(&tool_name, &args_val)
                            .unwrap_or(true);
                        let is_safe_mode = self.config.safe_mode && is_mutating;
                        let mut rejected = false;

                        if is_safe_mode {
                            info!("Safe mode active: skipped mutating tool '{}'", tool_name);
                            on_event(ToolEngineEvent::Decision {
                                code: "safe_mode_skip",
                            })?;
                        } else if is_mutating && user_denied_mutation {
                            info!(
                                "Skipping repeat approval for '{}' after prior user denial in this request",
                                tool_name
                            );
                            on_event(ToolEngineEvent::Decision {
                                code: "user_rejected_repeat_blocked",
                            })?;
                            rejected = true;
                        } else if is_mutating {
                            let approved = if let Some(ref token) = cancel_token {
                                tokio::select! {
                                    app = should_approve(call.id.clone(), tool_name.clone(), args_val.clone()) => app,
                                    _ = token.cancelled() => {
                                        false
                                    }
                                }
                            } else {
                                should_approve(call.id.clone(), tool_name.clone(), args_val.clone())
                                    .await
                            };

                            if !approved
                                && cancel_token
                                    .as_ref()
                                    .is_some_and(|token| token.is_cancelled())
                            {
                                cancellation_observed = true;
                                cancelled_calls.push((idx, call.id, tool_name));
                                continue;
                            }
                            if !approved {
                                info!("User rejected execution of tool '{}'", tool_name);
                                on_event(ToolEngineEvent::Decision {
                                    code: "user_rejected",
                                })?;
                                user_denied_mutation = true;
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

                    // 2. Second pass: Execute in parallel with JoinSet. Every
                    // task retains the same cancellation boundary as the model
                    // stream, and cancellation is followed by an awaited drain.
                    let mut join_set = tokio::task::JoinSet::new();
                    let mut pending_calls = HashMap::new();
                    let mut cleanup_status = None;

                    for (idx, call_id, tool_name, args_val, is_safe_mode, rejected) in
                        runnable_calls
                    {
                        let disp = dispatcher.clone();
                        let tool_cancel = cancel_token.clone();
                        pending_calls.insert(idx, (call_id.clone(), tool_name.clone()));

                        join_set.spawn(async move {
                            if is_safe_mode {
                                ToolExecutionRecord {
                                    index: idx,
                                    call_id,
                                    tool_name,
                                    output: "[Safe Mode Active] Mutating tool execution was skipped. Please inform the user.".to_string(),
                                    success: false,
                                    outcome: pivon_memory::ToolOutcomeStatus::Denied,
                                    sources: Vec::new(),
                                    cleanup: Some(CleanupStatus::Observed),
                                }
                            } else if rejected {
                                ToolExecutionRecord {
                                    index: idx,
                                    call_id,
                                    tool_name,
                                    output: "Tool execution was rejected by the user. Please inform the user.".to_string(),
                                    success: false,
                                    outcome: pivon_memory::ToolOutcomeStatus::Denied,
                                    sources: Vec::new(),
                                    cleanup: Some(CleanupStatus::Observed),
                                }
                            } else {
                                match disp
                                    .dispatch_with_cancellation_result(
                                        &tool_name,
                                        args_val,
                                        tool_cancel.as_ref(),
                                    )
                                    .await
                                {
                                    Ok(outcome) => {
                                        let exit_ok = outcome.exit_code.is_none_or(|code| code == 0);
                                        let partial_batch_failure = tool_name == "file_batch"
                                            && outcome.output.contains("(partially_applied)");
                                        let success = exit_ok && !partial_batch_failure;
                                        let tool_outcome = if !success {
                                            pivon_memory::ToolOutcomeStatus::Failed
                                        } else if is_pending_review_tool_output(
                                            &tool_name,
                                            &outcome.output,
                                        ) {
                                            pivon_memory::ToolOutcomeStatus::PendingReview
                                        } else {
                                            pivon_memory::ToolOutcomeStatus::VerifiedSuccess
                                        };
                                        let clean_out = if outcome.output.trim().is_empty() {
                                            format!("No results returned by tool '{}'. Consider adjusting your query or parameters.", tool_name)
                                        } else {
                                            outcome.output
                                        };
                                        ToolExecutionRecord {
                                            index: idx,
                                            call_id,
                                            tool_name,
                                            output: clean_out,
                                            success,
                                            outcome: tool_outcome,
                                            sources: outcome.sources,
                                            cleanup: None,
                                        }
                                    }
                                    Err(err) => {
                                        let status = crate::tool_dispatch::cleanup_status(&err);
                                        let tool_outcome =
                                            if status == Some(CleanupStatus::Uncertain) {
                                                pivon_memory::ToolOutcomeStatus::Unverified
                                            } else {
                                                pivon_memory::ToolOutcomeStatus::Failed
                                            };
                                        ToolExecutionRecord {
                                            index: idx,
                                            call_id,
                                            tool_name: tool_name.clone(),
                                            output: format!(
                                                "Error executing tool '{}': {}. The call failed and changed nothing. Fix the arguments and call the tool again, or tell the user it failed; never say it succeeded.",
                                                tool_name, err,
                                            ),
                                            success: false,
                                            outcome: tool_outcome,
                                            sources: Vec::new(),
                                            cleanup: status,
                                        }
                                    }
                                }
                            }
                        });
                    }

                    // 3. Third pass: Aggregate all outputs preserving index order.
                    let mut results = Vec::new();
                    while !join_set.is_empty() {
                        let next = if let Some(ref token) = cancel_token {
                            tokio::select! {
                                result = join_set.join_next() => result,
                                _ = token.cancelled() => {
                                    cancellation_observed = true;
                                    let drain = async {
                                        while let Some(result) = join_set.join_next().await {
                                            match result {
                                                Ok(tool_res) => {
                                                    pending_calls.remove(&tool_res.index);
                                                    if let Some(status) = tool_res.cleanup {
                                                        cleanup_status = Some(
                                                            cleanup_status
                                                                .unwrap_or(CleanupStatus::Observed)
                                                                .max(status),
                                                        );
                                                    }
                                                    results.push(tool_res);
                                                }
                                                Err(join_err) => {
                                                    cleanup_status = Some(CleanupStatus::Uncertain);
                                                    results.push(ToolExecutionRecord {
                                                        index: usize::MAX,
                                                        call_id: String::new(),
                                                        tool_name: "unknown".to_string(),
                                                        output: format!("Tool cleanup could not be observed: {}", join_err),
                                                        success: false,
                                                        outcome: pivon_memory::ToolOutcomeStatus::Unverified,
                                                        sources: Vec::new(),
                                                        cleanup: Some(CleanupStatus::Uncertain),
                                                    });
                                                }
                                            }
                                        }
                                    };
                                    if tokio::time::timeout(
                                        TOOL_CLEANUP_TIMEOUT + TOOL_CLEANUP_TIMEOUT,
                                        drain,
                                    )
                                    .await
                                    .is_err()
                                    {
                                        cleanup_status = Some(CleanupStatus::Uncertain);
                                        warn!("Timed out while observing cancelled tool effects");
                                    }
                                    None
                                }
                            }
                        } else {
                            join_set.join_next().await
                        };

                        let Some(res) = next else {
                            break;
                        };
                        match res {
                            Ok(tool_res) => {
                                pending_calls.remove(&tool_res.index);
                                if let Some(status) = tool_res.cleanup {
                                    cleanup_status = Some(
                                        cleanup_status
                                            .unwrap_or(CleanupStatus::Observed)
                                            .max(status),
                                    );
                                }
                                results.push(tool_res);
                            }
                            Err(join_err) => {
                                cleanup_status = Some(CleanupStatus::Uncertain);
                                results.push(ToolExecutionRecord {
                                    index: usize::MAX,
                                    call_id: String::new(),
                                    tool_name: "unknown".to_string(),
                                    output: format!("Tool panic/join error: {}", join_err),
                                    success: false,
                                    outcome: pivon_memory::ToolOutcomeStatus::Failed,
                                    sources: Vec::new(),
                                    cleanup: Some(CleanupStatus::Uncertain),
                                });
                            }
                        }
                    }

                    results.extend(repeated_calls.into_iter().map(
                        |(idx, call_id, tool_name, note)| ToolExecutionRecord {
                            index: idx,
                            call_id,
                            tool_name,
                            output: note,
                            success: false,
                            outcome: pivon_memory::ToolOutcomeStatus::Failed,
                            sources: Vec::new(),
                            cleanup: Some(CleanupStatus::Observed),
                        },
                    ));
                    results.extend(
                        cancelled_calls
                            .into_iter()
                            .map(|(idx, call_id, tool_name)| {
                                ToolExecutionRecord {
                                    index: idx,
                                    call_id,
                                    tool_name,
                                    output: "Tool execution cancelled before completion; no effect was started.".to_string(),
                                    success: false,
                                    outcome: pivon_memory::ToolOutcomeStatus::Cancelled,
                                    sources: Vec::new(),
                                    cleanup: Some(CleanupStatus::Observed),
                                }
                            }),
                    );

                    if cancellation_observed && !pending_calls.is_empty() {
                        cleanup_status = Some(CleanupStatus::Uncertain);
                        results.extend(pending_calls.into_iter().map(
                            |(idx, (call_id, tool_name))| {
                                ToolExecutionRecord {
                                    index: idx,
                                    call_id,
                                    tool_name,
                                    output: "Tool cleanup incomplete/uncertain; external effect outcome is unknown.".to_string(),
                                    success: false,
                                    outcome: pivon_memory::ToolOutcomeStatus::Unverified,
                                    sources: Vec::new(),
                                    cleanup: Some(CleanupStatus::Uncertain),
                                }
                            },
                        ));
                    }

                    results.sort_by_key(|result| result.index);

                    for r in &results {
                        let keys: Vec<String> = call_arguments
                            .get(&r.call_id)
                            .and_then(Value::as_object)
                            .map(|obj| obj.keys().cloned().collect())
                            .unwrap_or_default();
                        if r.success {
                            if !failed_tool_attempts.is_empty() {
                                record_learned_recovery(
                                    &self.config,
                                    &failed_tool_attempts,
                                    &r.tool_name,
                                    &keys,
                                );
                                failed_tool_attempts.clear();
                            }
                        } else if is_deterministic_retryable_tool_error(&r.output) {
                            let is_unknown = r.output.to_ascii_lowercase().contains("unknown tool");
                            failed_tool_attempts.push((r.tool_name.clone(), keys, is_unknown));
                        }
                    }

                    let policy_or_repeat_block = cancellation_observed
                        || results.iter().any(|r| {
                            r.output.starts_with("[Safe Mode Active]")
                                || r.output.starts_with("Tool execution was rejected")
                                || r.output.starts_with("Tool execution cancelled")
                                || r.output.contains("earlier result")
                        });
                    let do_selective_n2 = may_selective_n2
                        && !policy_or_repeat_block
                        && !results.is_empty()
                        && results.iter().all(|r| {
                            !r.success && is_deterministic_retryable_tool_error(&r.output)
                        });

                    if !do_selective_n2 {
                        if let Some(ref envelope) = deferred_envelope {
                            on_event(ToolEngineEvent::AssistantToolCalls { calls: envelope })?;
                        }
                    }

                    let mut first_retry_summary: Option<(String, String)> = None;
                    for result in results {
                        let ToolExecutionRecord {
                            call_id,
                            tool_name,
                            output,
                            success,
                            outcome,
                            sources,
                            ..
                        } = result;
                        if !do_selective_n2 {
                            on_event(ToolEngineEvent::ToolResult {
                                call_id: &call_id,
                                name: &tool_name,
                                output: &output,
                                success,
                                outcome,
                                sources: &sources,
                            })?;
                        } else if first_retry_summary.is_none() {
                            let brief: String = output.chars().take(240).collect();
                            first_retry_summary = Some((tool_name.clone(), brief));
                        }
                        if success {
                            numbered_sources = numbered_sources.max(sources.len());
                            request_sources.extend(sources.iter().cloned());
                        }
                        let arguments = call_arguments.remove(&call_id).unwrap_or(Value::Null);
                        let mutating = dispatcher
                            .mutation_for_args(&tool_name, &arguments)
                            .unwrap_or(true);
                        loop_guard.record(&tool_name, &arguments, success, mutating);
                        if tool_name == "search" {
                            loop_guard
                                .record_search(success, sources.iter().map(|s| s.url.as_str()));
                        }
                        request_outcomes.push(crate::honesty::ToolOutcome {
                            name: tool_name.clone(),
                            arguments,
                            success,
                        });
                        if !success {
                            let count = loop_guard.record_failure(&tool_name, &output);
                            if count >= 2 {
                                on_event(ToolEngineEvent::RepeatedToolFailure {
                                    name: &tool_name,
                                    count,
                                })?;
                            }
                            if count == crate::loop_guard::FAILURES_BEFORE_NOTE {
                                info!(
                                    "'{}' failed {} times the same way; noting it",
                                    tool_name, count
                                );
                                failure_notes.insert(
                                    call_id.clone(),
                                    crate::loop_guard::repeated_failure_note(&tool_name, &output),
                                );
                            } else if count == crate::loop_guard::FAILURES_BEFORE_ANSWER {
                                info!(
                                    "'{}' failed {} times the same way; answering now",
                                    tool_name, count
                                );
                                failure_notes.insert(
                                    call_id.clone(),
                                    crate::loop_guard::repeated_failure_stop_note(
                                        &tool_name, &output,
                                    ),
                                );
                                loop_guard.give_up_on(&tool_name, &output);
                            }
                        }

                        if !do_selective_n2 {
                            messages.push(ChatMessage::tool(output, call_id, tool_name));
                        }
                    }

                    if do_selective_n2 {
                        // Tool-Gated Selective N=2 Verification: rewind the
                        // failed turn out of prompt context so Candidate 2 is
                        // not anchored to the broken call (0 extra VRAM).
                        messages.truncate(msg_len_before_turn);
                        selective_retry_used = true;
                        on_event(ToolEngineEvent::Decision {
                            code: "selective_n2_retry",
                        })?;
                        if let Some((tool_name, brief)) = first_retry_summary {
                            selective_retry_note = Some(format!(
                                "[Previous tool call to `{tool_name}` failed: {brief}. Re-check the arguments or use a different tool/approach.]"
                            ));
                        }
                    }

                    if matches!(
                        cleanup_status,
                        Some(CleanupStatus::Incomplete | CleanupStatus::Uncertain)
                    ) {
                        anyhow::bail!(ToolCleanupError::new(
                            "tool turn",
                            cleanup_status.unwrap(),
                            "cancellation cleanup did not establish termination of every external effect",
                        ));
                    }

                    if cancellation_observed
                        || cancel_token
                            .as_ref()
                            .is_some_and(|token| token.is_cancelled())
                    {
                        anyhow::bail!("Inference cancelled by user.");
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
            // Tool calls written as text that could not be run (a forced
            // answer turn, or markup the extractor cannot parse) are not an
            // answer for the user.
            let without_calls = strip_tool_call_markup(&final_content);
            if without_calls.len() != final_content.trim().len() {
                warn!("Removed unrunnable tool-call markup from the final answer");
                on_event(ToolEngineEvent::Decision {
                    code: "markup_removed",
                })?;
                if without_calls.is_empty() && !markup_retry_used {
                    markup_retry_used = true;
                    if answer_now {
                        info!(
                            "Forced answer was only tool-call markup; asking again without tools"
                        );
                        on_event(ToolEngineEvent::Decision {
                            code: "rescue_turn",
                        })?;
                        rescue_turn = true;
                        thinking_off_now = true;
                        request_note = Some(ANSWER_FROM_FINDINGS);
                    } else {
                        info!("Answer was only tool-call markup; asking for a plain answer");
                        on_event(ToolEngineEvent::Decision {
                            code: "markup_retry",
                        })?;
                        request_note = Some(ANSWER_IN_TEXT);
                    }
                    continue;
                }
                final_content = if without_calls.is_empty() {
                    UNFINISHED_ANSWER.to_string()
                } else {
                    without_calls
                };
            }
            // A generation that stopped early: with no answer, ask once more
            // with thinking off (its reasoning looped or used the whole
            // limit); with an answer, say how it ended.
            if let Some(reason) = stop {
                if final_content.trim().is_empty() {
                    if can_retry_without_thinking {
                        info!("No answer before the generation stopped; asking again with thinking off");
                        on_event(ToolEngineEvent::Decision {
                            code: "thinking_off_retry",
                        })?;
                        thinking_off_retry_used = true;
                        thinking_off_now = true;
                        continue;
                    }
                    final_content = STOPPED_ANSWER.to_string();
                    on_chunk(StreamChunkEvent::Content(final_content.clone()));
                } else {
                    let notice = match reason {
                        crate::stream_watch::GenerationStop::LengthLimit => {
                            crate::stream_watch::LENGTH_NOTICE
                        }
                        _ => crate::stream_watch::REPETITION_NOTICE,
                    };
                    on_chunk(StreamChunkEvent::Content(notice.to_string()));
                    final_content.push_str(notice);
                }
            }
            // A tool the harness stopped retrying: tell the user why the
            // answer may be incomplete.
            if let Some(notice) = loop_guard.gave_up_notice() {
                on_chunk(StreamChunkEvent::Content(notice.clone()));
                final_content.push_str(&notice);
            }
            // Citation markers with nothing searched in this request, in a
            // conversation that cited search findings before, mean the facts
            // came from the model's memory in the style of the earlier cited
            // answer. Search once and answer again.
            let searched = request_outcomes
                .iter()
                .any(|outcome| outcome.name == "search" || outcome.name == "knowledge_search");
            if offers_search
                && earlier_citations
                && !search_retry_used
                && !answer_now
                && !searched
                && !crate::citations::citation_markers(&final_content).is_empty()
            {
                info!("Answer cited sources without a search; retrying with a search");
                on_event(ToolEngineEvent::Decision {
                    code: "citation_search_retry",
                })?;
                on_chunk(StreamChunkEvent::Content(CITED_WITHOUT_SEARCH.to_string()));
                search_retry_used = true;
                request_note = Some(SEARCH_BEFORE_CITING);
                continue;
            }
            if let Some(addendum) = crate::citations::citation_addendum(
                &final_content,
                &request_sources,
                numbered_sources,
            ) {
                info!("Appended a citation addendum");
                on_event(ToolEngineEvent::Decision {
                    code: "citation_addendum",
                })?;
                on_chunk(StreamChunkEvent::Content(addendum.clone()));
                final_content.push_str(&addendum);
            }
            if let Some(correction) =
                crate::honesty::unsupported_action_correction(&final_content, &request_outcomes)
            {
                info!("Appended a correction for an unsupported action claim");
                on_event(ToolEngineEvent::Decision {
                    code: "honesty_correction",
                })?;
                on_chunk(StreamChunkEvent::Content(correction.clone()));
                final_content.push_str(&correction);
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

/// Resolve the tool definitions offered to the model for this request, applying
/// semantic/heuristic routing and optional llama.cpp strict lazy grammars.
fn resolve_routed_tools_schema<E>(
    config: &PivonConfig,
    messages: &[ChatMessage],
    dispatcher: &ToolDispatcher,
    on_event: &mut E,
) -> Result<Option<Value>>
where
    E: FnMut(ToolEngineEvent<'_>) -> Result<()>,
{
    let mut tools_schema = if dispatcher.is_empty() {
        None
    } else if config.tool_routing {
        let route = crate::routing::route_tools(messages, &dispatcher.list_tools());
        info!(
            "Tool routing ({}): offering {} of {} tools",
            route.reason,
            route.tools.len(),
            dispatcher.len()
        );
        on_event(ToolEngineEvent::Decision {
            code: match route.reason {
                "small talk" => "route_small_talk",
                "arithmetic" => "route_arithmetic",
                _ => "route_intent_cues",
            },
        })?;
        let definitions = dispatcher.openai_tools_definitions_where(|name| route.allows(name));
        definitions
            .as_array()
            .is_some_and(|definitions| !definitions.is_empty())
            .then_some(definitions)
    } else {
        Some(dispatcher.openai_tools_definitions())
    };

    let strict_grammars = config.engine.kind == crate::engines::EngineKind::LlamaCpp
        && (config.engine.strict_tool_grammars
            || std::env::var("PIVON_STRICT_TOOL_GRAMMARS").is_ok_and(|v| v == "1"));
    if strict_grammars {
        if let Some(ref mut defs) = tools_schema {
            apply_llama_strict_tool_schemas(defs);
        }
    }
    Ok(tools_schema)
}

/// Resolve the once-per-request Auto-thinking decision from the latest user
/// message and the previous assistant reply.
fn resolve_auto_thinking<E>(
    config: &PivonConfig,
    messages: &[ChatMessage],
    latest_user_has_attachments: bool,
    on_event: &mut E,
) -> Result<Option<crate::thinking::AutoThinking>>
where
    E: FnMut(ToolEngineEvent<'_>) -> Result<()>,
{
    if config.thinking_mode() != crate::thinking::ThinkingMode::Auto {
        return Ok(None);
    }
    crate::auto_thinking::install_from_config(config);
    let latest_user = messages
        .iter()
        .rposition(|message| message.role == MessageRole::User);
    let text = latest_user
        .and_then(|index| messages[index].content.as_deref())
        .unwrap_or("");
    let decision = if latest_user_has_attachments && text.trim().is_empty() {
        Some(crate::thinking::AutoThinking::Quick)
    } else {
        let previous_reply = latest_user.and_then(|index| {
            messages[..index]
                .iter()
                .rev()
                .find(|message| {
                    message.role == MessageRole::Assistant
                        && message.content.as_deref().is_some_and(|c| !c.is_empty())
                })
                .and_then(|message| message.content.as_deref())
        });
        crate::thinking::auto_decision(text, previous_reply)
    };
    on_event(ToolEngineEvent::Decision {
        code: match decision {
            None => "auto_thinking_unavailable",
            Some(crate::thinking::AutoThinking::Off) => "auto_thinking_off",
            Some(crate::thinking::AutoThinking::Quick) => "auto_thinking_quick",
            Some(crate::thinking::AutoThinking::Chosen) => "auto_thinking_chosen",
        },
    })?;
    Ok(decision)
}

fn has_earlier_citations(messages: &[ChatMessage]) -> bool {
    messages.iter().any(|message| match message.role {
        MessageRole::Tool => message.name.as_deref() == Some("search"),
        MessageRole::Assistant => message
            .content
            .as_deref()
            .is_some_and(|text| !crate::citations::citation_markers(text).is_empty()),
        _ => false,
    })
}

/// Distinguish durable mutations from actions queued for human review (e.g.
/// memory candidates awaiting confirmation).
fn is_pending_review_tool_output(tool_name: &str, output: &str) -> bool {
    if tool_name != "memory" {
        return false;
    }
    serde_json::from_str::<Value>(output)
        .ok()
        .and_then(|v| v.get("state").and_then(Value::as_str).map(str::to_string))
        .is_some_and(|state| state.eq_ignore_ascii_case("candidate"))
}
