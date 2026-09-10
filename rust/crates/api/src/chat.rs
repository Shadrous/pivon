use anyhow::{bail, Result};
use piertanova_core::config::PiertanovaConfig;
use piertanova_core::context::{ContextManager, ContextStats};
#[cfg(test)]
use piertanova_core::engine::{FunctionCall, ToolCall};
use piertanova_core::engine::{InferenceEngine, ToolEngineEvent};
use piertanova_core::tool_dispatch::ToolDispatcher;
use piertanova_core::{
    RuntimeConfigStatus, RuntimeCoordinator, RuntimeLease, RuntimePolicy, RuntimeServices,
};
use piertanova_memory::{MetadataStore, SessionRecord, SessionTreeNode};
use piertanova_tools::ToolExecutionPolicy;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use tracing::info;

static CONTEXT_MGR: OnceLock<Mutex<ContextManager>> = OnceLock::new();
static RUNTIME_COORDINATOR: OnceLock<Arc<RuntimeCoordinator>> = OnceLock::new();
#[cfg(test)]
static INITIALIZATION_HOOK: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);
static TOOL_APPROVALS: OnceLock<Mutex<HashMap<String, oneshot::Sender<bool>>>> = OnceLock::new();
static ACTIVE_STREAMS: OnceLock<Mutex<HashMap<u64, CancellationToken>>> = OnceLock::new();
static FOREGROUND_CHAT: OnceLock<Mutex<Option<u64>>> = OnceLock::new();
static ACTIVE_DEBUG: OnceLock<Mutex<HashMap<u64, ActiveDebugSnapshot>>> = OnceLock::new();
static STREAM_COUNTER: AtomicU64 = AtomicU64::new(1);
type McpToolList = Vec<Arc<dyn piertanova_tools::Tool>>;
static MCP_TOOLS: OnceLock<Mutex<Option<McpToolList>>> = OnceLock::new();
static MCP_POLICY_HOOK_REGISTERED: OnceLock<()> = OnceLock::new();

/// Remove cached MCP wrappers and stop their app-owned transports.
///
/// The cache stores trait objects rather than a registry, so revocation must
/// explicitly invoke the lifecycle hook before the last wrapper is dropped.
fn clear_cached_mcp_tools() {
    let cached = MCP_TOOLS
        .get()
        .and_then(|cache| cache.lock().ok().and_then(|mut cached| cached.take()));
    if let Some(tools) = cached {
        for tool in tools {
            tool.shutdown();
        }
    }
}

fn ensure_mcp_policy_hook() {
    if MCP_POLICY_HOOK_REGISTERED.set(()).is_ok() {
        piertanova_tools::register_policy_revocation_hook(Arc::new(clear_cached_mcp_tools));
    }
}

fn cache_mcp_tools_if_online(tools: McpToolList) -> McpToolList {
    let cache = MCP_TOOLS.get_or_init(|| Mutex::new(None));
    let Ok(mut cached) = cache.lock() else {
        for tool in &tools {
            tool.shutdown();
        }
        return Vec::new();
    };

    if !ToolExecutionPolicy::current().internet_enabled() {
        for tool in &tools {
            tool.shutdown();
        }
        return Vec::new();
    }

    *cached = Some(tools.clone());
    tools
}

/// Return cached MCP tools only while the current request permits external
/// execution. An offline request also revokes and disconnects any prior cache.
fn cached_mcp_tools() -> Option<McpToolList> {
    if !ToolExecutionPolicy::current().internet_enabled() {
        clear_cached_mcp_tools();
        return None;
    }

    MCP_TOOLS
        .get()
        .and_then(|cache| cache.lock().ok().and_then(|cached| cached.clone()))
}

#[derive(Debug, Clone, Default)]
struct ActiveDebugSnapshot {
    messages: Vec<Value>,
    active_thought: String,
}

pub(crate) fn get_runtime_services() -> Result<RuntimeLease> {
    Ok(get_runtime_coordinator()?.services())
}

pub(crate) fn get_runtime_coordinator() -> Result<Arc<RuntimeCoordinator>> {
    if let Some(coordinator) = RUNTIME_COORDINATOR.get() {
        return Ok(coordinator.clone());
    }
    let _transition = crate::settings::CONFIG_TRANSITION
        .lock()
        .map_err(|_| anyhow::anyhow!("configuration transition lock poisoned"))?;
    if let Some(coordinator) = RUNTIME_COORDINATOR.get() {
        return Ok(coordinator.clone());
    }
    let config = crate::settings::get_config();
    #[cfg(test)]
    if let Some(hook) = INITIALIZATION_HOOK.lock().unwrap().take() {
        hook();
    }
    let store = MetadataStore::open(&config.resolve_data_dir().join("db").join("piertanova.db"))?;
    let services = RuntimeServices::new(
        &config,
        store,
        RuntimePolicy {
            trust_weight: config.trust_weight,
        },
    )?;
    let coordinator = Arc::new(RuntimeCoordinator::new(config, services));
    let _ = RUNTIME_COORDINATOR.set(coordinator);
    RUNTIME_COORDINATOR
        .get()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("runtime coordinator initialization did not publish"))
}

/// Cancel request-owned work and stop the active runtime's managed children.
///
/// This is called by the desktop quit path after inference unload. It is kept
/// in the API owner so bridge callers cannot bypass runtime cleanup by closing
/// the window directly.
pub(crate) async fn shutdown_runtime() -> Result<()> {
    if let Ok(streams) = get_active_streams().lock() {
        for token in streams.values() {
            token.cancel();
        }
    }
    clear_cached_mcp_tools();
    if let Some(coordinator) = RUNTIME_COORDINATOR.get() {
        coordinator.shutdown().await;
    }
    Ok(())
}

fn get_context_manager() -> Result<&'static Mutex<ContextManager>> {
    if let Some(mgr) = CONTEXT_MGR.get() {
        return Ok(mgr);
    }

    let runtime = get_runtime_services()?;
    let manager = ContextManager::new(runtime.metadata_store(), runtime.config());
    let _ = CONTEXT_MGR.set(Mutex::new(manager));

    Ok(CONTEXT_MGR.get().unwrap())
}

/// Apply prompt changes to the live context manager after settings persist.
pub fn update_runtime_config(config: &PiertanovaConfig) -> Result<()> {
    ToolExecutionPolicy::set_current_internet_enabled(config.internet_enabled);
    if let Some(coordinator) = RUNTIME_COORDINATOR.get() {
        coordinator.apply_config(config.clone())?;
    }
    if let Some(manager) = CONTEXT_MGR.get() {
        if let Ok(mut manager) = manager.lock() {
            manager.update_system_prompt(config);
        }
    }
    Ok(())
}

pub fn runtime_config_status() -> RuntimeConfigStatus {
    if let Some(coordinator) = RUNTIME_COORDINATOR.get() {
        return coordinator.status();
    }

    let config = crate::settings::get_config();
    RuntimeConfigStatus {
        active_revision: 0,
        saved_revision: 0,
        active_data_dir: config.resolve_data_dir().display().to_string(),
        saved_data_dir: config.resolve_data_dir().display().to_string(),
        active_embedding_model_file: config.embedding_model_file.clone(),
        saved_embedding_model_file: config.embedding_model_file.clone(),
        active_chunk_size_chars: config.chunk_size_chars,
        saved_chunk_size_chars: config.chunk_size_chars,
        active_chunk_overlap_chars: config.chunk_overlap_chars,
        saved_chunk_overlap_chars: config.chunk_overlap_chars,
        active_internet_enabled: config.internet_enabled,
        saved_internet_enabled: config.internet_enabled,
        active_trust_weight: config.trust_weight,
        saved_trust_weight: config.trust_weight,
        replacement_pending: false,
        restart_required: false,
        pending_reason: None,
    }
}

fn get_tool_approvals() -> &'static Mutex<HashMap<String, oneshot::Sender<bool>>> {
    TOOL_APPROVALS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn get_active_streams() -> &'static Mutex<HashMap<u64, CancellationToken>> {
    ACTIVE_STREAMS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn get_foreground_chat() -> &'static Mutex<Option<u64>> {
    FOREGROUND_CHAT.get_or_init(|| Mutex::new(None))
}

struct ForegroundChatGuard(u64);

impl Drop for ForegroundChatGuard {
    fn drop(&mut self) {
        if let Ok(mut active) = get_foreground_chat().lock() {
            if *active == Some(self.0) {
                *active = None;
            }
        }
    }
}

fn try_admit_foreground_chat(stream_id: u64) -> Result<ForegroundChatGuard> {
    let mut active = get_foreground_chat()
        .lock()
        .map_err(|_| anyhow::anyhow!("foreground chat admission lock poisoned"))?;
    if let Some(active_id) = *active {
        bail!(
            "A foreground chat is already running (stream {}). Your draft was not submitted; wait for it to finish or cancel it.",
            active_id
        );
    }
    *active = Some(stream_id);
    Ok(ForegroundChatGuard(stream_id))
}

fn get_active_debug() -> &'static Mutex<HashMap<u64, ActiveDebugSnapshot>> {
    ACTIVE_DEBUG.get_or_init(|| Mutex::new(HashMap::new()))
}

fn with_active_debug<F>(stream_id: u64, update: F)
where
    F: FnOnce(&mut ActiveDebugSnapshot),
{
    if let Ok(mut snapshots) = get_active_debug().lock() {
        if let Some(snapshot) = snapshots.get_mut(&stream_id) {
            update(snapshot);
        }
    }
}

fn ensure_debug_assistant(snapshot: &mut ActiveDebugSnapshot) -> &mut Value {
    let assistant_exists = snapshot
        .messages
        .last()
        .and_then(Value::as_object)
        .and_then(|message| message.get("role"))
        .and_then(Value::as_str)
        == Some("assistant");
    if !assistant_exists {
        snapshot
            .messages
            .push(serde_json::json!({"role": "assistant", "content": ""}));
    }
    snapshot
        .messages
        .last_mut()
        .expect("assistant message was inserted")
}

fn record_debug_thought(stream_id: u64, delta: &str) {
    with_active_debug(stream_id, |snapshot| {
        snapshot.active_thought.push_str(delta);
        let thought = snapshot.active_thought.clone();
        let assistant = ensure_debug_assistant(snapshot);
        assistant["thought"] = Value::String(thought);
    });
}

fn record_debug_content(stream_id: u64, delta: &str) {
    with_active_debug(stream_id, |snapshot| {
        let assistant = ensure_debug_assistant(snapshot);
        let content = assistant
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        assistant["content"] = Value::String(format!("{content}{delta}"));
    });
}

fn record_debug_tool(stream_id: u64, tool_name: &str, arguments: &Value, output: Option<&str>) {
    with_active_debug(stream_id, |snapshot| {
        let assistant = ensure_debug_assistant(snapshot);
        if assistant.get("tools").and_then(Value::as_array).is_none() {
            assistant["tools"] = Value::Array(Vec::new());
        }
        let tools = assistant["tools"]
            .as_array_mut()
            .expect("tools array was inserted");
        if let Some(existing) = tools.iter_mut().rev().find(|tool| {
            tool.get("tool_name").and_then(Value::as_str) == Some(tool_name)
                && tool.get("output").map(Value::is_null).unwrap_or(true)
        }) {
            if let Some(output) = output {
                existing["output"] = Value::String(output.to_string());
            }
        } else {
            tools.push(serde_json::json!({
                "tool_name": tool_name,
                "arguments": arguments,
                "output": output,
            }));
        }
    });
}

/// Return the latest Rust-owned active diagnostics snapshot for debug export.
pub(crate) fn active_debug_snapshot() -> Option<(Vec<Value>, String)> {
    get_active_debug().lock().ok().and_then(|snapshots| {
        snapshots
            .iter()
            .max_by_key(|(id, _)| *id)
            .map(|(_, snapshot)| (snapshot.messages.clone(), snapshot.active_thought.clone()))
    })
}

/// Remove the retained diagnostic snapshot after a successful export.
pub(crate) fn clear_active_debug_snapshot() {
    if let Ok(mut snapshots) = get_active_debug().lock() {
        snapshots.clear();
    }
}

/// Structured events emitted during streaming inference to Flutter.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", content = "payload")]
pub enum StreamEvent {
    Token {
        delta: String,
    },
    ThoughtDelta {
        delta: String,
    },
    ToolApprovalRequired {
        request_id: String,
        tool_name: String,
        arguments: Value,
    },
    ToolStarted {
        tool_name: String,
        arguments: Value,
    },
    ToolFinished {
        tool_name: String,
        output: String,
        success: bool,
    },
    ContextUpdate {
        stats: ContextStats,
    },
    Completed {
        full_content: String,
    },
    Cancelled,
    Error {
        message: String,
    },
}

/// Single Source of Truth: Return full list of OpenAI-compatible tool definitions from the Rust ToolDispatcher.
pub fn get_all_tool_definitions() -> Result<Value> {
    let mut dispatcher = ToolDispatcher::with_policy(ToolExecutionPolicy::current());
    // Schema inspection is deliberately pure: native schemas do not require
    // a MetadataStore, RAG pipeline, embedding process, or model startup.
    let config = crate::settings::get_config();
    dispatcher.register_all(piertanova_tools::default_native_tools_with_trust_weight(
        config.trust_weight,
    ));
    if let Some(mcp_tools) = cached_mcp_tools() {
        dispatcher.register_all(mcp_tools);
    }
    Ok(dispatcher.openai_tools_definitions())
}

/// Create a new session via API.
pub fn create_session(title: Option<String>) -> Result<SessionRecord> {
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.create_session(title.as_deref(), None)
}

/// List all stored sessions via API.
pub fn list_sessions() -> Result<Vec<SessionRecord>> {
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.list_sessions()
}

/// Switch active session via API.
pub fn switch_session(session_id: String) -> Result<SessionRecord> {
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.switch_session(&session_id)
}

/// Branch from a specific message in a session.
pub fn branch_session(message_id: String, new_title: Option<String>) -> Result<SessionRecord> {
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.branch_from_message(&message_id, new_title.as_deref())
}

/// Get hierarchical session tree for visual branch navigation.
pub fn get_session_tree(session_id: String) -> Result<Vec<SessionTreeNode>> {
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.get_session_tree(&session_id)
}

/// Get all persisted messages for a session in chronological order.
pub fn get_session_messages(session_id: String) -> Result<Vec<piertanova_memory::MessageRecord>> {
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.metadata_store().get_session_messages(&session_id)
}

/// Get context stats (budget, tokens, consolidating state) via API.
pub fn get_context_stats() -> Result<ContextStats> {
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.get_context_stats()
}

/// Approve or deny a suspended tool execution request.
pub fn approve_tool(request_id: String, approved: bool) -> Result<()> {
    let mut map = get_tool_approvals().lock().unwrap();
    if let Some(sender) = map.remove(&request_id) {
        let _ = sender.send(approved);
        info!(
            "Resolved tool approval request '{}' with approved={}",
            request_id, approved
        );
        Ok(())
    } else {
        bail!(
            "Tool approval request '{}' not found or already resolved",
            request_id
        );
    }
}

/// Cancel an ongoing inference stream by ID.
pub fn cancel_stream(stream_id: u64) -> Result<()> {
    let map = get_active_streams().lock().unwrap();
    if let Some(token) = map.get(&stream_id) {
        token.cancel();
        info!("Cancelled active stream ID {}", stream_id);
        Ok(())
    } else {
        bail!("Active stream ID {} not found", stream_id);
    }
}

/// Allocate a cancellable stream ID before starting asynchronous FFI work.
pub fn allocate_stream_id() -> u64 {
    let stream_id = STREAM_COUNTER.fetch_add(1, Ordering::SeqCst);
    get_active_streams()
        .lock()
        .unwrap()
        .insert(stream_id, CancellationToken::new());
    stream_id
}

/// Return the number of active Rust-owned inference streams.
pub fn active_stream_count() -> usize {
    get_active_streams()
        .lock()
        .map(|streams| streams.len())
        .unwrap_or(0)
}

pub(crate) type EventEmitter = Arc<Mutex<Box<dyn FnMut(StreamEvent) + Send>>>;

fn emit_event(emitter: &EventEmitter, event: StreamEvent) {
    if let Ok(mut callback) = emitter.lock() {
        callback(event);
    }
}

/// Persist protocol records emitted by the engine against the stream-owned
/// context. Keeping this at the API event boundary ensures tool results can
/// never be saved without their preceding grouped assistant envelope.
fn persist_tool_engine_event(
    manager: &Mutex<ContextManager>,
    stream_context: &Mutex<piertanova_core::SessionContext>,
    stream_id: u64,
    event: &ToolEngineEvent<'_>,
) -> Result<()> {
    let mut context = stream_context
        .lock()
        .map_err(|_| anyhow::anyhow!("stream context lock poisoned"))?;
    let guard = manager
        .lock()
        .map_err(|_| anyhow::anyhow!("context manager lock poisoned"))?;

    match event {
        ToolEngineEvent::AssistantToolCalls { calls } => guard
            .record_assistant_message_in(&mut context, None, Some(calls))
            .map_err(|error| {
                anyhow::anyhow!(
                    "failed to persist assistant tool-call envelope for stream {}: {error:#}",
                    stream_id
                )
            })?,
        ToolEngineEvent::ToolResult {
            call_id,
            name,
            output,
            ..
        } => guard
            .record_tool_message_in(&mut context, output, call_id, name)
            .map_err(|error| {
                anyhow::anyhow!(
                    "failed to persist tool result for stream {}: {error:#}",
                    stream_id
                )
            })?,
        ToolEngineEvent::CallingTool { .. } => return Ok(()),
    };
    guard.activate_context_if_foreground(&context);
    Ok(())
}

/// Send a streaming chat message with live token events, tool approval suspension, and cancellation.
pub async fn send_message_stream<F>(
    message: String,
    session_id: Option<String>,
    on_event: F,
) -> Result<String>
where
    F: FnMut(StreamEvent) + Send + 'static,
{
    let stream_id = allocate_stream_id();
    let emitter: EventEmitter = Arc::new(Mutex::new(Box::new(on_event)));
    send_message_stream_to_emitter(stream_id, message, session_id, None, emitter).await
}

/// Shared implementation used by the handwritten Rust API and generated FRB boundary.
pub(crate) async fn send_message_stream_to_emitter(
    stream_id: u64,
    message: String,
    session_id: Option<String>,
    config_override: Option<PiertanovaConfig>,
    emitter: EventEmitter,
) -> Result<String> {
    ensure_mcp_policy_hook();
    let cancel_token = {
        let mut streams = get_active_streams().lock().unwrap();
        streams.entry(stream_id).or_default().clone()
    };

    // Ensure cleanup of stream on exit
    struct StreamGuard(u64);
    impl Drop for StreamGuard {
        fn drop(&mut self) {
            let mut streams = get_active_streams().lock().unwrap();
            streams.remove(&self.0);
            // Keep the last completed diagnostic snapshot available for the
            // Desktop exporter. A subsequent debug-enabled stream replaces it.
        }
    }
    let _guard = StreamGuard(stream_id);
    let _foreground_guard = try_admit_foreground_chat(stream_id)?;
    let runtime = get_runtime_services()?;

    let mgr = get_context_manager()?;
    let stream_context = {
        let guard = mgr.lock().unwrap();
        guard.bind_session(session_id.as_deref())?
    };
    let stream_context = Arc::new(Mutex::new(stream_context));

    // 1. Record user message
    {
        let mut context = stream_context.lock().unwrap();
        let guard = mgr.lock().unwrap();
        guard.record_user_message_in(&mut context, &message)?;
        guard.activate_context_if_foreground(&context);
    }

    let mut config = runtime.config().clone();
    // Per-turn options cannot activate pending model/storage configuration.
    if let Some(options) = config_override {
        config.disable_thinking = options.disable_thinking;
        config.thinking_level = options.thinking_level;
        config.internet_enabled = options.internet_enabled;
    }
    config.validate_offline_endpoints()?;

    if config.debug_mode {
        // The user turn is already persisted by ContextManager above. Keep
        // only unpersisted assistant/thought/tool data here so export can
        // combine it with the complete durable session without duplication.
        let snapshot = ActiveDebugSnapshot::default();
        let mut snapshots = get_active_debug().lock().unwrap();
        snapshots.clear();
        snapshots.insert(stream_id, snapshot);
    } else if let Ok(mut snapshots) = get_active_debug().lock() {
        snapshots.clear();
    }

    // 2. Setup Dispatcher with native and configured MCP tools. The MCP
    // registry is owned here so GUI and CLI execute the same tool surface.
    let mut dispatcher = ToolDispatcher::with_policy(ToolExecutionPolicy::current());
    dispatcher.register_all(runtime.native_tools());
    let mcp_tools = match cached_mcp_tools() {
        Some(tools) => tools,
        None if !ToolExecutionPolicy::current().internet_enabled() => Vec::new(),
        None => match piertanova_core::mcp::configured_mcp_tools(&config).await {
            Ok(tools) => cache_mcp_tools_if_online(tools),
            Err(error) => {
                tracing::warn!("MCP tools unavailable: {}", error);
                Vec::new()
            }
        },
    };
    dispatcher.register_all(mcp_tools.clone());

    // 3. Assemble sliding window context
    let tools_schema = (!dispatcher.is_empty()).then(|| dispatcher.openai_tools_definitions());
    let assembled = {
        let context = stream_context.lock().unwrap().clone();
        let guard = mgr.lock().unwrap();
        guard.assemble_context_in(&context, tools_schema.as_ref())?
    };

    let initial_accounting = assembled.accounting.clone();
    let mut chat_messages = assembled.messages;

    // 4. Check if cancellation fired early
    if cancel_token.is_cancelled() {
        emit_event(&emitter, StreamEvent::Cancelled);
        return Ok("Inference cancelled.".to_string());
    }

    // 5. In production/test: execute or wake daemon and stream
    let is_server_reachable = reqwest::Client::new()
        .get(format!(
            "http://{}:{}/health",
            config.server_host, config.server_port
        ))
        .send()
        .await
        .map(|r| r.status().is_success())
        .unwrap_or(false);

    if !is_server_reachable && crate::system::is_daemon_sleeping() {
        let _ = crate::system::trigger_wake().await;
    }

    // `InferenceEngine::load` owns cold-start recovery: it reuses a healthy
    // server or spawns llama-server and waits for /health. Do not gate it on
    // the preflight probe, otherwise every first request fails before the
    // process supervisor gets a chance to start the engine.
    let engine = InferenceEngine::load(&config).await?;

    let tool_cancel = cancel_token.clone();
    let approval_emitter = emitter.clone();
    let should_approve = move |call_id: String, tool_name: String, args: Value| {
        let req_id = format!("{}:{}", stream_id, call_id);
        let (tx, rx) = oneshot::channel();
        {
            let mut map = get_tool_approvals().lock().unwrap();
            map.insert(req_id.clone(), tx);
        }

        record_debug_tool(stream_id, &tool_name, &args, None);
        emit_event(
            &approval_emitter,
            StreamEvent::ToolApprovalRequired {
                request_id: req_id,
                tool_name,
                arguments: args,
            },
        );

        let cancel = tool_cancel.clone();
        async move {
            tokio::select! {
                res = rx => res.unwrap_or(false),
                _ = cancel.cancelled() => false,
            }
        }
    };

    let mut streamed_content = false;
    let final_content = match engine
        .chat_with_tools_async_approval_streaming_with_accounting(
            &mut chat_messages,
            &dispatcher,
            should_approve,
            |evt| -> anyhow::Result<()> {
                persist_tool_engine_event(mgr, &stream_context, stream_id, &evt)?;
                match evt {
                    ToolEngineEvent::AssistantToolCalls { calls } => {
                        let _ = calls;
                    }
                    ToolEngineEvent::CallingTool {
                        name, arguments, ..
                    } => {
                        emit_event(
                            &emitter,
                            StreamEvent::ToolStarted {
                                tool_name: name.to_string(),
                                arguments: arguments.clone(),
                            },
                        );
                        record_debug_tool(stream_id, name, arguments, None);
                    }
                    ToolEngineEvent::ToolResult {
                        call_id,
                        name,
                        output,
                        success,
                    } => {
                        let _ = (call_id, output);
                        emit_event(
                            &emitter,
                            StreamEvent::ToolFinished {
                                tool_name: name.to_string(),
                                output: output.to_string(),
                                success,
                            },
                        );
                        record_debug_tool(stream_id, name, &Value::Null, Some(output));
                    }
                }
                Ok(())
            },
            |chunk| match chunk {
                piertanova_core::StreamChunkEvent::Thought(delta) => {
                    record_debug_thought(stream_id, &delta);
                    emit_event(&emitter, StreamEvent::ThoughtDelta { delta });
                }
                piertanova_core::StreamChunkEvent::Content(delta) => {
                    streamed_content = true;
                    record_debug_content(stream_id, &delta);
                    emit_event(&emitter, StreamEvent::Token { delta });
                }
            },
            {
                let stream_context = stream_context.clone();
                move |accounting| {
                    if let (Ok(context), Ok(guard)) = (stream_context.lock(), mgr.lock()) {
                        if let Err(error) =
                            guard.record_request_accounting(context.session_id(), accounting)
                        {
                            tracing::warn!(
                                "Failed to publish request accounting for stream {}: {}",
                                stream_id,
                                error
                            );
                        }
                    }
                }
            },
            Some(initial_accounting),
            Some(cancel_token.clone()),
        )
        .await
    {
        Ok(content) => {
            // Compatibility fallback for servers that close a stream without
            // yielding content chunks; normal streamed output is not duplicated.
            if !streamed_content && !content.is_empty() {
                record_debug_content(stream_id, &content);
                emit_event(
                    &emitter,
                    StreamEvent::Token {
                        delta: content.clone(),
                    },
                );
            }
            content
        }
        Err(e) => {
            if cancel_token.is_cancelled() {
                emit_event(&emitter, StreamEvent::Cancelled);
                return Ok("Inference cancelled.".to_string());
            }

            emit_event(
                &emitter,
                StreamEvent::Error {
                    message: e.to_string(),
                },
            );
            return Err(e);
        }
    };

    if final_content.trim().is_empty() {
        let error = anyhow::anyhow!("Inference completed without assistant content");
        emit_event(
            &emitter,
            StreamEvent::Error {
                message: error.to_string(),
            },
        );
        return Err(error);
    }

    // 6. Record assistant response in ContextManager
    {
        let mut context = stream_context.lock().unwrap();
        let guard = mgr.lock().unwrap();
        guard.record_assistant_message_in(&mut context, Some(&final_content), None)?;
        guard.activate_context_if_foreground(&context);
    }

    // 7. Emit Completed and updated ContextStats
    emit_event(
        &emitter,
        StreamEvent::Completed {
            full_content: final_content.clone(),
        },
    );

    let stream_stats = {
        let context = stream_context.lock().unwrap().clone();
        mgr.lock()
            .ok()
            .and_then(|guard| guard.get_context_stats_in(&context).ok())
    };
    if let Some(stats) = stream_stats {
        emit_event(&emitter, StreamEvent::ContextUpdate { stats });
    }

    Ok(final_content)
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use piertanova_tools::{Tool, ToolCapability};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn save_during_initialization_cannot_publish_stale_configuration() {
        if !crate::test_support::in_isolated_process(
            "chat::tests::save_during_initialization_cannot_publish_stale_configuration",
        ) {
            return;
        }
        let (read_tx, read_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *INITIALIZATION_HOOK.lock().unwrap() = Some(Box::new(move || {
            read_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        }));
        let initializer = std::thread::spawn(|| get_runtime_coordinator().unwrap());
        read_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let mut config = crate::settings::get_config();
        config.trust_weight = 0.83;
        let (saved_tx, saved_rx) = std::sync::mpsc::channel();
        let saver = std::thread::spawn(move || {
            crate::settings::save_config(config).unwrap();
            saved_tx.send(()).unwrap();
        });
        // The initializer holds the transition lock after reading the old
        // config. A save must not finish until publication is complete.
        assert!(saved_rx
            .recv_timeout(std::time::Duration::from_millis(100))
            .is_err());
        release_tx.send(()).unwrap();
        let coordinator = initializer.join().unwrap();
        saver.join().unwrap();
        assert_eq!(crate::settings::get_config().trust_weight, 0.83);
        assert_eq!(coordinator.status().active_trust_weight, 0.83);
        assert_eq!(coordinator.services().trust_weight(), 0.83);
    }

    #[test]
    fn status_and_schema_do_not_replace_runtime_while_work_is_admitted() {
        if !crate::test_support::in_isolated_process(
            "chat::tests::status_and_schema_do_not_replace_runtime_while_work_is_admitted",
        ) {
            return;
        }

        let mut initial = crate::settings::get_config();
        initial.data_dir =
            std::env::temp_dir().join(format!("piertanova-r11-runtime-{}", std::process::id()));
        initial.model_path = std::path::PathBuf::from("nonexistent-r11-model-root");
        initial.model_file = "nonexistent-r11-model.gguf".to_string();
        initial.server_path = std::path::PathBuf::from("nonexistent-r11-server.exe");
        initial.embedding_model_file = "nonexistent-r11-embedding.gguf".to_string();
        crate::settings::save_config(initial.clone()).unwrap();

        let admitted = get_runtime_services().unwrap();
        let mut pending = initial.clone();
        pending.chunk_size_chars += 128;
        crate::settings::save_config(pending.clone()).unwrap();

        let status_before_reads = runtime_config_status();
        assert!(status_before_reads.replacement_pending);
        assert_eq!(
            status_before_reads.active_chunk_size_chars,
            initial.chunk_size_chars
        );

        let _system_status = crate::system::get_system_status();
        let _tool_schema = get_all_tool_definitions().unwrap();
        let status_during_work = runtime_config_status();
        assert!(status_during_work.replacement_pending);
        assert_eq!(
            status_during_work.active_chunk_size_chars,
            initial.chunk_size_chars,
        );

        drop(admitted);
        let _tool_schema_after_idle = get_all_tool_definitions().unwrap();
        // Schema inspection is pure and must not be the operation that
        // activates a pending runtime replacement.
        assert!(runtime_config_status().replacement_pending);
        let _active_after_idle = get_runtime_services().unwrap();
        let status_after_work = runtime_config_status();
        assert!(!status_after_work.replacement_pending);
        assert_eq!(
            status_after_work.active_chunk_size_chars,
            pending.chunk_size_chars
        );
    }

    #[test]
    fn test_api_session_lifecycle() {
        let session = create_session(Some("API Test Session".to_string())).unwrap();
        assert_eq!(session.title, "API Test Session");

        let sessions = list_sessions().unwrap();
        assert!(!sessions.is_empty());

        let stats = get_context_stats().unwrap();
        assert_eq!(stats.session_id, session.id);
    }

    #[test]
    fn test_tool_approval_oneshot_resolution() {
        let req_id = "test_req_123".to_string();
        let (tx, rx) = oneshot::channel();
        {
            let mut map = get_tool_approvals().lock().unwrap();
            map.insert(req_id.clone(), tx);
        }

        approve_tool(req_id.clone(), true)
            .unwrap_or_else(|error| panic!("tool approval failed: {error:#}"));
        let result = rx.blocking_recv().unwrap();
        assert!(result);
    }

    #[test]
    fn api_engine_event_boundary_persists_complete_tool_groups() {
        let config = PiertanovaConfig::default();
        let store = MetadataStore::open_in_memory().unwrap();
        let context_manager = Mutex::new(ContextManager::new(store.clone(), &config));
        let session = context_manager
            .lock()
            .unwrap()
            .create_session(Some("API tool group"), None)
            .unwrap();
        let stream_context = {
            let manager = context_manager.lock().unwrap();
            let mut context = manager.bind_session(Some(&session.id)).unwrap();
            manager
                .record_user_message_in(&mut context, "use both tools")
                .unwrap();
            manager.activate_context_if_foreground(&context);
            Mutex::new(context)
        };
        let calls = vec![
            ToolCall {
                id: "api_call_a".into(),
                call_type: "function".into(),
                function: FunctionCall {
                    name: "first_tool".into(),
                    arguments: "{}".into(),
                },
            },
            ToolCall {
                id: "api_call_b".into(),
                call_type: "function".into(),
                function: FunctionCall {
                    name: "second_tool".into(),
                    arguments: "{}".into(),
                },
            },
        ];
        persist_tool_engine_event(
            &context_manager,
            &stream_context,
            42,
            &ToolEngineEvent::AssistantToolCalls { calls: &calls },
        )
        .unwrap();
        for (call_id, name, output) in [
            ("api_call_a", "first_tool", "first result"),
            ("api_call_b", "second_tool", "rejected result"),
        ] {
            persist_tool_engine_event(
                &context_manager,
                &stream_context,
                42,
                &ToolEngineEvent::ToolResult {
                    call_id,
                    name,
                    output,
                    success: name == "first_tool",
                },
            )
            .unwrap();
        }

        let messages = store.get_session_messages(&session.id).unwrap();
        let envelope = messages
            .iter()
            .find(|message| message.tool_calls_json.is_some())
            .expect("assistant envelope must be durable");
        let saved_calls: Vec<ToolCall> =
            serde_json::from_str(envelope.tool_calls_json.as_deref().unwrap()).unwrap();
        assert_eq!(saved_calls, calls);
        assert_eq!(
            messages
                .iter()
                .filter(|message| message.role == "tool")
                .count(),
            2
        );
    }

    #[test]
    fn test_cancel_stream_registry() {
        let stream_id = 999;
        let token = CancellationToken::new();
        {
            let mut streams = get_active_streams().lock().unwrap();
            streams.insert(stream_id, token.clone());
        }

        assert!(!token.is_cancelled());
        cancel_stream(stream_id)
            .unwrap_or_else(|error| panic!("stream cancellation failed: {error:#}"));
        assert!(token.is_cancelled());
        get_active_streams().lock().unwrap().remove(&stream_id);
    }

    #[test]
    fn foreground_chat_admission_is_single_and_releases_on_drop() {
        if !crate::test_support::in_isolated_process(
            "chat::tests::foreground_chat_admission_is_single_and_releases_on_drop",
        ) {
            return;
        }
        let first = try_admit_foreground_chat(7001).expect("first chat is admitted");
        let second = try_admit_foreground_chat(7002)
            .err()
            .expect("second chat must be busy");
        assert!(second.to_string().contains("already running"));
        drop(first);
        assert!(try_admit_foreground_chat(7002).is_ok());
        *get_foreground_chat().lock().unwrap() = None;
    }

    #[tokio::test]
    async fn overlapping_send_returns_busy_before_runtime_or_storage_work() {
        if !crate::test_support::in_isolated_process(
            "chat::tests::overlapping_send_returns_busy_before_runtime_or_storage_work",
        ) {
            return;
        }
        let first = try_admit_foreground_chat(7101).expect("first chat is admitted");
        let stream_id = allocate_stream_id();
        let result = send_message_stream_to_emitter(
            stream_id,
            "draft must remain with caller".to_string(),
            None,
            None,
            Arc::new(Mutex::new(
                Box::new(|_| {}) as Box<dyn FnMut(StreamEvent) + Send>
            )),
        )
        .await;
        let error = result.expect_err("overlapping send must be rejected");
        assert!(error.to_string().contains("already running"));
        assert!(!get_active_streams()
            .lock()
            .unwrap()
            .contains_key(&stream_id));
        drop(first);
    }

    #[test]
    fn test_debug_snapshot_tracks_unpersisted_turn_data() {
        let stream_id = allocate_stream_id();
        get_active_debug()
            .lock()
            .unwrap()
            .insert(stream_id, ActiveDebugSnapshot::default());

        record_debug_thought(stream_id, "considering");
        record_debug_content(stream_id, "answer");
        let args = serde_json::json!({"query": "live"});
        record_debug_tool(stream_id, "web_search", &args, None);
        record_debug_tool(stream_id, "web_search", &Value::Null, Some("result"));

        let (messages, thought) = active_debug_snapshot().expect("debug snapshot");
        assert_eq!(thought, "considering");
        assert_eq!(messages[0]["content"], "answer");
        assert_eq!(messages[0]["tools"][0]["tool_name"], "web_search");
        assert_eq!(messages[0]["tools"][0]["output"], "result");

        get_active_debug().lock().unwrap().remove(&stream_id);
        get_active_streams().lock().unwrap().remove(&stream_id);
    }

    #[tokio::test]
    async fn test_cancelled_stream_does_not_start_inference() {
        let stream_id = allocate_stream_id();
        get_active_streams()
            .lock()
            .unwrap()
            .get(&stream_id)
            .expect("allocated stream token")
            .cancel();
        let events = Arc::new(Mutex::new(Vec::new()));
        let event_sink = events.clone();
        let res = send_message_stream_to_emitter(
            stream_id,
            "Hello test".to_string(),
            None,
            None,
            Arc::new(Mutex::new(Box::new(move |evt| {
                event_sink.lock().unwrap().push(evt);
            })
                as Box<dyn FnMut(StreamEvent) + Send>)),
        )
        .await;
        let events = events.lock().unwrap();

        assert_eq!(res.unwrap(), "Inference cancelled.");
        assert!(events.iter().any(|e| matches!(e, StreamEvent::Cancelled)));
    }

    struct CachedExternalProbe {
        shutdowns: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Tool for CachedExternalProbe {
        fn name(&self) -> &str {
            "cached_probe"
        }

        fn description(&self) -> &str {
            "Injected cached MCP probe"
        }

        fn parameters_schema(&self) -> Value {
            serde_json::json!({"type": "object"})
        }

        fn capability(&self, _args: &Value) -> ToolCapability {
            ToolCapability::UnrestrictedExternal
        }

        fn shutdown(&self) {
            self.shutdowns.fetch_add(1, Ordering::SeqCst);
        }

        async fn execute(&self, _args: Value) -> anyhow::Result<String> {
            Ok("not called".to_string())
        }
    }

    #[test]
    fn offline_policy_immediately_clears_cached_mcp_tools() {
        let previous_policy = ToolExecutionPolicy::current().internet_enabled();
        let shutdowns = Arc::new(AtomicUsize::new(0));
        let probe = Arc::new(CachedExternalProbe {
            shutdowns: shutdowns.clone(),
        });
        MCP_TOOLS
            .get_or_init(|| Mutex::new(None))
            .lock()
            .expect("MCP cache lock")
            .replace(vec![probe]);

        ensure_mcp_policy_hook();
        ToolExecutionPolicy::set_current_internet_enabled(false);
        assert_eq!(shutdowns.load(Ordering::SeqCst), 1);
        assert!(MCP_TOOLS
            .get()
            .and_then(|cache| cache.lock().ok().and_then(|cached| cached.clone()))
            .is_none());
        ToolExecutionPolicy::set_current_internet_enabled(previous_policy);
    }
}
