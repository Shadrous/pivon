use anyhow::{bail, Context, Result};
use piertanova_core::config::PiertanovaConfig;
use piertanova_core::context::{ContextManager, ContextStats};
use piertanova_core::debug::{DebugRecorder, DebugSnapshot, DebugSnapshotLookup};
#[cfg(test)]
use piertanova_core::engine::{FunctionCall, ToolCall};
use piertanova_core::engine::{InferenceEngine, ToolEngineEvent};
use piertanova_core::tool_dispatch::{cleanup_is_uncertain, ToolDispatcher};
#[cfg(test)]
use piertanova_core::tool_dispatch::{CleanupStatus, ToolCleanupError};
use piertanova_core::{
    RuntimeConfigStatus, RuntimeCoordinator, RuntimeLease, RuntimePolicy, RuntimeServices,
};
#[cfg(test)]
use piertanova_memory::{MemoryFilter, MemoryScope};
use piertanova_memory::{MetadataStore, SessionRecord, SessionTreeNode};
use piertanova_tools::ToolExecutionPolicy;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
static ACTIVE_DEBUG: OnceLock<Mutex<DebugRecorder>> = OnceLock::new();
static STREAM_COUNTER: AtomicU64 = AtomicU64::new(1);
type McpToolList = Vec<Arc<dyn piertanova_tools::Tool>>;
static MCP_TOOLS: OnceLock<Mutex<Option<McpToolList>>> = OnceLock::new();
static MCP_POLICY_HOOK_REGISTERED: OnceLock<()> = OnceLock::new();

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionDeleteResult {
    pub deleted_session_id: String,
    pub replacement_active_session_id: Option<String>,
    pub deleted_session_count: usize,
    pub deleted_message_count: usize,
    pub deleted_summary_count: usize,
    pub deleted_memory_count: usize,
}

fn remove_tool_approvals_for_stream(stream_id: u64) {
    let prefix = format!("{}:", stream_id);
    if let Ok(mut approvals) = get_tool_approvals().lock() {
        approvals.retain(|request_id, _| !request_id.starts_with(&prefix));
    }
}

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

    let coordinator = get_runtime_coordinator()?;
    let runtime = coordinator.services();
    let manager = ContextManager::new_with_runtime(runtime.metadata_store(), coordinator);
    let _ = CONTEXT_MGR.set(Mutex::new(manager));

    Ok(CONTEXT_MGR.get().unwrap())
}

/// Clear cached foreground/session material after a committed database restore.
/// The caller must hold the runtime maintenance lease so no request can admit
/// against the old in-memory context while this reset runs.
pub(crate) fn reset_context_after_restore() -> Result<()> {
    if let Some(manager) = CONTEXT_MGR.get() {
        manager
            .lock()
            .map_err(|_| anyhow::anyhow!("context manager mutex poisoned"))?
            .reset_after_restore();
    }
    Ok(())
}

/// Apply prompt changes to the live context manager after settings persist.
pub fn update_runtime_config(config: &PiertanovaConfig) -> Result<()> {
    ToolExecutionPolicy::set_current_internet_enabled(config.internet_enabled);
    if let Ok(mut recorder) = get_active_debug().lock() {
        recorder.set_enabled(config.debug_mode);
    }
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

fn get_active_debug() -> &'static Mutex<DebugRecorder> {
    ACTIVE_DEBUG.get_or_init(|| Mutex::new(DebugRecorder::new()))
}

pub(crate) fn begin_debug_snapshot(stream_id: u64, session_id: &str) {
    if let Ok(mut recorder) = get_active_debug().lock() {
        recorder.set_enabled(true);
        recorder.begin(session_id, stream_id);
    }
}

pub(crate) fn record_debug_thought(stream_id: u64, delta: &str) {
    if let Ok(mut recorder) = get_active_debug().lock() {
        recorder.record_thought(stream_id, delta);
    }
}

pub(crate) fn record_debug_content(stream_id: u64, delta: &str) {
    if let Ok(mut recorder) = get_active_debug().lock() {
        recorder.record_content(stream_id, delta);
    }
}

pub(crate) fn record_debug_tool(
    stream_id: u64,
    tool_call_id: &str,
    tool_name: &str,
    arguments: &Value,
    output: Option<&str>,
) {
    if let Ok(mut recorder) = get_active_debug().lock() {
        recorder.record_tool(stream_id, tool_call_id, tool_name, arguments, output);
    }
}

/// Return the retained Rust-owned diagnostics for one session only.
pub(crate) fn active_debug_snapshot(session_id: &str) -> DebugSnapshotLookup {
    get_active_debug()
        .lock()
        .map(|recorder| recorder.snapshot_for_session(session_id))
        .unwrap_or_else(|_| DebugSnapshotLookup::Unavailable {
            session_id: session_id.to_string(),
            reason: "diagnostic recorder lock is unavailable".to_string(),
        })
}

/// Remove exactly the diagnostic generation that was exported successfully.
pub(crate) fn clear_active_debug_snapshot(snapshot: &DebugSnapshot) {
    if let Ok(mut recorder) = get_active_debug().lock() {
        recorder.clear_if_current(snapshot);
    }
}

/// Structured events emitted during streaming inference to the UI.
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
        tool_call_id: String,
        tool_name: String,
        arguments: Value,
    },
    ToolFinished {
        tool_call_id: String,
        tool_name: String,
        output: String,
        success: bool,
        #[serde(default)]
        sources: Vec<piertanova_memory::search_graph::models::SourceEvidence>,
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
    let mut definitions = dispatcher
        .openai_tools_definitions()
        .as_array()
        .context("native tool definitions were not an array")?
        .clone();
    for memory_schema in piertanova_tools::memory::memory_tool_schemas() {
        let memory_name = memory_schema["function"]["name"].as_str();
        let already_registered = definitions
            .iter()
            .any(|definition| definition["function"]["name"].as_str() == memory_name);
        if !already_registered {
            definitions.push(memory_schema);
        }
    }
    definitions.sort_by(|left, right| {
        left["function"]["name"]
            .as_str()
            .cmp(&right["function"]["name"].as_str())
    });
    Ok(Value::Array(definitions))
}

/// Create a new session via API.
pub fn create_session(title: Option<String>) -> Result<SessionRecord> {
    let _runtime = get_runtime_services()?;
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.create_session(title.as_deref(), None)
}

/// List all stored sessions via API.
pub fn list_sessions() -> Result<Vec<SessionRecord>> {
    let _runtime = get_runtime_services()?;
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.list_sessions()
}

/// Rename a persisted session and return the record read back from SQLite.
pub fn rename_session(session_id: String, title: String) -> Result<SessionRecord> {
    let title = title.trim();
    if title.is_empty() {
        bail!("session title must not be empty");
    }
    let _runtime = get_runtime_services()?;
    let mgr = get_context_manager()?
        .lock()
        .map_err(|_| anyhow::anyhow!("context manager mutex poisoned"))?;
    mgr.rename_session(&session_id, title)
}

/// Delete exactly one leaf session after an explicit destructive confirmation.
/// A foreground stream blocks deletion so its durable writes retain their owner.
pub fn delete_session(session_id: String, confirmation: String) -> Result<SessionDeleteResult> {
    if confirmation != "DELETE" {
        bail!("session deletion requires the exact confirmation DELETE");
    }

    let foreground = get_foreground_chat()
        .lock()
        .map_err(|_| anyhow::anyhow!("foreground chat admission lock poisoned"))?;
    if foreground.is_some() {
        bail!("cannot delete a session while a foreground response is running");
    }

    let _runtime = get_runtime_services()?;
    let mgr = get_context_manager()?
        .lock()
        .map_err(|_| anyhow::anyhow!("context manager mutex poisoned"))?;
    let (replacement_active_session_id, deleted_counts) =
        mgr.delete_session_with_counts(&session_id)?;

    Ok(SessionDeleteResult {
        deleted_session_id: session_id,
        replacement_active_session_id,
        deleted_session_count: deleted_counts.deleted_session_count,
        deleted_message_count: deleted_counts.deleted_message_count,
        deleted_summary_count: deleted_counts.deleted_summary_count,
        deleted_memory_count: deleted_counts.deleted_memory_count,
    })
}

/// Switch active session via API.
pub fn switch_session(session_id: String) -> Result<SessionRecord> {
    let _runtime = get_runtime_services()?;
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.switch_session(&session_id)
}

/// Branch from a specific message in a session.
pub fn branch_session(message_id: String, new_title: Option<String>) -> Result<SessionRecord> {
    let _runtime = get_runtime_services()?;
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.branch_from_message(&message_id, new_title.as_deref())
}

/// Get hierarchical session tree for visual branch navigation.
pub fn get_session_tree(session_id: String) -> Result<Vec<SessionTreeNode>> {
    let _runtime = get_runtime_services()?;
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.get_session_tree(&session_id)
}

/// Get all persisted messages for a session in chronological order.
pub fn get_session_messages(session_id: String) -> Result<Vec<piertanova_memory::MessageRecord>> {
    let _runtime = get_runtime_services()?;
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.metadata_store().get_session_messages(&session_id)
}

/// Get context stats (budget, tokens, consolidating state) via API.
pub fn get_context_stats() -> Result<ContextStats> {
    let _runtime = get_runtime_services()?;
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

/// Store a content-free journal record; failures are logged, never shown.
fn record_usage_journal(
    config: &PiertanovaConfig,
    record: piertanova_memory::journal::RequestRecord,
) {
    let path = config
        .resolve_data_dir()
        .join("db")
        .join("usage-journal.db");
    if let Err(error) = piertanova_memory::journal::UsageJournal::open(&path)
        .and_then(|journal| journal.record(&record))
    {
        tracing::warn!("Usage journal not updated: {error:#}");
    }
}

/// Count a journal signal outside a request (memory Save/Dismiss).
pub(crate) fn count_usage_signal(route: &str, signal: &str) {
    let config = crate::settings::get_config();
    if !config.usage_journal_enabled {
        return;
    }
    let path = config
        .resolve_data_dir()
        .join("db")
        .join("usage-journal.db");
    let day = chrono::Local::now().format("%Y-%m-%d").to_string();
    if let Err(error) = piertanova_memory::journal::UsageJournal::open(&path)
        .and_then(|journal| journal.count_signal(&day, &config.model_file, route, signal))
    {
        tracing::warn!("Usage journal not updated: {error:#}");
    }
}

fn emit_event(emitter: &EventEmitter, event: StreamEvent) {
    if let Ok(mut callback) = emitter.lock() {
        callback(event);
    }
}

fn stream_event_for_tool_engine_event(event: &ToolEngineEvent<'_>) -> Option<StreamEvent> {
    match event {
        ToolEngineEvent::CallingTool {
            call_id,
            name,
            arguments,
        } => Some(StreamEvent::ToolStarted {
            tool_call_id: (*call_id).to_string(),
            tool_name: (*name).to_string(),
            arguments: (*arguments).clone(),
        }),
        ToolEngineEvent::ToolResult {
            call_id,
            name,
            output,
            success,
            sources,
        } => Some(StreamEvent::ToolFinished {
            tool_call_id: (*call_id).to_string(),
            tool_name: (*name).to_string(),
            output: (*output).to_string(),
            success: *success,
            sources: sources.to_vec(),
        }),
        ToolEngineEvent::AssistantToolCalls { .. }
        | ToolEngineEvent::GenerationStopped { .. }
        | ToolEngineEvent::RepeatedToolFailure { .. }
        | ToolEngineEvent::Decision { .. } => None,
    }
}

fn emit_terminal_event(emitter: &EventEmitter, emitted: &AtomicBool, event: StreamEvent) {
    if !emitted.swap(true, Ordering::AcqRel) {
        emit_event(emitter, event);
    }
}

fn terminal_event_for_error(error: &anyhow::Error, cancellation_requested: bool) -> StreamEvent {
    if cancellation_requested && !cleanup_is_uncertain(error) {
        StreamEvent::Cancelled
    } else {
        StreamEvent::Error {
            message: error.to_string(),
        }
    }
}

struct StreamTerminalGuard {
    emitter: EventEmitter,
    emitted: Arc<AtomicBool>,
    cancel_token: CancellationToken,
}

impl Drop for StreamTerminalGuard {
    fn drop(&mut self) {
        if self.cancel_token.is_cancelled() {
            emit_terminal_event(&self.emitter, &self.emitted, StreamEvent::Cancelled);
        } else {
            emit_terminal_event(
                &self.emitter,
                &self.emitted,
                StreamEvent::Error {
                    message: "Inference stream ended before a terminal event was emitted."
                        .to_string(),
                },
            );
        }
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
            sources,
            ..
        } => guard
            .record_tool_message_with_sources_in(&mut context, output, call_id, name, sources)
            .map_err(|error| {
                anyhow::anyhow!(
                    "failed to persist tool result for stream {}: {error:#}",
                    stream_id
                )
            })?,
        ToolEngineEvent::CallingTool { .. }
        | ToolEngineEvent::GenerationStopped { .. }
        | ToolEngineEvent::RepeatedToolFailure { .. }
        | ToolEngineEvent::Decision { .. } => {
            return Ok(());
        }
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

/// Shared implementation behind the streaming chat entry points.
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
    let terminal_emitted = Arc::new(AtomicBool::new(false));
    let _terminal_guard = StreamTerminalGuard {
        emitter: emitter.clone(),
        emitted: terminal_emitted.clone(),
        cancel_token: cancel_token.clone(),
    };

    // Ensure cleanup of stream on exit
    struct StreamGuard(u64);
    impl Drop for StreamGuard {
        fn drop(&mut self) {
            let mut streams = get_active_streams().lock().unwrap();
            streams.remove(&self.0);
            remove_tool_approvals_for_stream(self.0);
            // Completed diagnostic snapshots remain available until their own
            // session-specific export succeeds or the bounded recorder evicts them.
        }
    }
    let _guard = StreamGuard(stream_id);
    let _foreground_guard = try_admit_foreground_chat(stream_id)?;
    let coordinator = get_runtime_coordinator()?;
    let runtime = coordinator.services();

    let mgr = get_context_manager()?;
    let stream_context = {
        let guard = mgr.lock().unwrap();
        guard.bind_session(session_id.as_deref())?
    };
    let stream_context = Arc::new(Mutex::new(stream_context));

    // 1. Record user message
    let (source_session_id, source_message_id) = {
        let mut context = stream_context.lock().unwrap();
        let guard = mgr.lock().unwrap();
        let user_message = guard.record_user_message_in(&mut context, &message)?;
        guard.activate_context_if_foreground(&context);
        (context.session_id().to_string(), user_message.id)
    };

    let mut config = runtime.config().clone();
    // Per-turn options cannot activate pending model/storage configuration.
    if let Some(options) = config_override {
        config.disable_thinking = options.disable_thinking;
        config.thinking_level = options.thinking_level;
        config.thinking_auto = options.thinking_auto;
        config.auto_thinking_available = options.auto_thinking_available;
        config.thinking_budgets = options.thinking_budgets;
        config.internet_enabled = options.internet_enabled;
    }
    config.validate_explicit_memory_token_cap()?;
    config.validate_offline_endpoints()?;

    if config.debug_mode {
        // The user turn is already persisted by ContextManager above. Keep
        // only unpersisted assistant/thought/tool data here so export can
        // combine it with the complete durable session without duplication.
        let session_id = stream_context.lock().unwrap().session_id().to_string();
        begin_debug_snapshot(stream_id, &session_id);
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
        emit_terminal_event(&emitter, &terminal_emitted, StreamEvent::Cancelled);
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
        let request_id_for_cleanup = req_id.clone();

        record_debug_tool(stream_id, &call_id, &tool_name, &args, None);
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
                _ = cancel.cancelled() => {
                    if let Ok(mut approvals) = get_tool_approvals().lock() {
                        approvals.remove(&request_id_for_cleanup);
                    }
                    false
                },
            }
        }
    };

    let mut streamed_content = String::new();
    let journal = config.usage_journal_enabled.then(|| {
        Mutex::new(piertanova_core::journal::JournalBuilder::start(
            &config,
            &chat_messages,
            &dispatcher.list_tools(),
        ))
    });
    let engine_result = engine
        .chat_with_tools_async_approval_streaming_with_request_preparation(
            &mut chat_messages,
            &dispatcher,
            should_approve,
            |evt| -> anyhow::Result<()> {
                if let Some(journal) = &journal {
                    if let Ok(mut journal) = journal.lock() {
                        journal.observe(&evt);
                    }
                }
                persist_tool_engine_event(mgr, &stream_context, stream_id, &evt)?;
                if let Some(stream_event) = stream_event_for_tool_engine_event(&evt) {
                    emit_event(&emitter, stream_event);
                }
                match evt {
                    ToolEngineEvent::AssistantToolCalls { calls } => {
                        let _ = calls;
                    }
                    ToolEngineEvent::CallingTool {
                        call_id,
                        name,
                        arguments,
                    } => {
                        record_debug_tool(stream_id, call_id, name, arguments, None);
                    }
                    ToolEngineEvent::ToolResult {
                        call_id,
                        name,
                        output,
                        ..
                    } => {
                        record_debug_tool(stream_id, call_id, name, &Value::Null, Some(output));
                    }
                    // The visible notice arrives as content; the stop itself
                    // is for evaluation and the future usage journal.
                    ToolEngineEvent::GenerationStopped { .. }
                    | ToolEngineEvent::RepeatedToolFailure { .. }
                    | ToolEngineEvent::Decision { .. } => {}
                }
                Ok(())
            },
            |chunk| match chunk {
                piertanova_core::StreamChunkEvent::Thought(delta) => {
                    record_debug_thought(stream_id, &delta);
                    emit_event(&emitter, StreamEvent::ThoughtDelta { delta });
                }
                piertanova_core::StreamChunkEvent::Content(delta) => {
                    streamed_content.push_str(&delta);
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
            {
                let stream_context = stream_context.clone();
                move |_, messages| -> Result<Option<piertanova_core::context::ContextAccounting>> {
                    let context = stream_context
                        .lock()
                        .map_err(|_| anyhow::anyhow!("stream context lock poisoned"))?
                        .clone();
                    let guard = mgr
                        .lock()
                        .map_err(|_| anyhow::anyhow!("context manager lock poisoned"))?;
                    let assembled = guard.assemble_context_in(&context, tools_schema.as_ref())?;
                    *messages = assembled.messages;
                    Ok(Some(assembled.accounting))
                }
            },
            Some(cancel_token.clone()),
        )
        .await;
    if let Some(journal) = journal.and_then(|journal| journal.into_inner().ok()) {
        let outcome = match &engine_result {
            Ok(_) => "answered",
            Err(_) if cancel_token.is_cancelled() => "cancelled",
            Err(_) => "error",
        };
        record_usage_journal(&config, journal.finish(outcome));
    }
    let final_content = match engine_result {
        Ok(content) => {
            // Compatibility fallback for servers that close a stream without
            // yielding content chunks; normal streamed output is not duplicated.
            if streamed_content.is_empty() && !content.is_empty() {
                record_debug_content(stream_id, &content);
                emit_event(
                    &emitter,
                    StreamEvent::Token {
                        delta: content.clone(),
                    },
                );
                streamed_content.push_str(&content);
            }
            content
        }
        Err(e) => {
            if cancel_token.is_cancelled() && !cleanup_is_uncertain(&e) {
                if !streamed_content.trim().is_empty() {
                    let mut context = stream_context.lock().unwrap();
                    let guard = mgr.lock().unwrap();
                    guard.record_assistant_message_in(
                        &mut context,
                        Some(&streamed_content),
                        None,
                    )?;
                    guard.activate_context_if_foreground(&context);
                }
                emit_terminal_event(&emitter, &terminal_emitted, StreamEvent::Cancelled);
                return Ok("Inference cancelled.".to_string());
            }

            emit_terminal_event(
                &emitter,
                &terminal_emitted,
                terminal_event_for_error(&e, cancel_token.is_cancelled()),
            );
            return Err(e);
        }
    };

    if final_content.trim().is_empty() {
        let error = anyhow::anyhow!("Inference completed without assistant content");
        emit_terminal_event(
            &emitter,
            &terminal_emitted,
            StreamEvent::Error {
                message: error.to_string(),
            },
        );
        return Err(error);
    }

    // 6. Record assistant response in ContextManager
    if cancel_token.is_cancelled() {
        let mut context = stream_context.lock().unwrap();
        let guard = mgr.lock().unwrap();
        guard.record_assistant_message_in(&mut context, Some(&final_content), None)?;
        guard.activate_context_if_foreground(&context);
        emit_terminal_event(&emitter, &terminal_emitted, StreamEvent::Cancelled);
        return Ok("Inference cancelled.".to_string());
    }
    {
        let mut context = stream_context.lock().unwrap();
        let guard = mgr.lock().unwrap();
        guard.record_assistant_message_in(&mut context, Some(&final_content), None)?;
        guard.activate_context_if_foreground(&context);
    }

    // 7. Emit Completed and updated ContextStats
    emit_terminal_event(
        &emitter,
        &terminal_emitted,
        StreamEvent::Completed {
            full_content: final_content.clone(),
        },
    );

    if config.conversation_memory_learning_enabled {
        piertanova_core::memory_candidates::enqueue_conversation_memory_candidates(
            coordinator,
            source_session_id,
            source_message_id,
        );
    }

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
    fn session_rename_delete_reopens_persisted_state_and_preserves_tree_semantics() {
        if !crate::test_support::in_isolated_process_without_inherited_data_root(
            "chat::tests::session_rename_delete_reopens_persisted_state_and_preserves_tree_semantics",
        ) {
            return;
        }

        let database = crate::settings::get_config()
            .resolve_data_dir()
            .join("db")
            .join("piertanova.db");
        let parent = create_session(Some("Parent conversation".into())).unwrap();
        let parent_message = get_context_manager()
            .unwrap()
            .lock()
            .unwrap()
            .record_user_message("Keep this parent branch")
            .unwrap();
        let branch =
            branch_session(parent_message.id.clone(), Some("Branch to remove".into())).unwrap();
        assert_eq!(
            branch.parent_session_id.as_deref(),
            Some(parent.id.as_str())
        );
        let branch_message = get_context_manager()
            .unwrap()
            .lock()
            .unwrap()
            .record_user_message("Delete this child branch")
            .unwrap();

        let store = get_runtime_services().unwrap().metadata_store();
        store
            .save_summary(&piertanova_memory::SummaryRecord {
                id: "summary-to-delete".into(),
                session_id: branch.id.clone(),
                level: 1,
                start_message_id: None,
                end_message_id: Some(branch_message.id.clone()),
                summary_text: "A summary owned by the deleted branch.".into(),
                token_count: 8,
                created_at: 1,
                method: "extractive".into(),
                degraded: false,
                failure_reason: None,
            })
            .unwrap();
        let session_memory = store
            .remember_memory(piertanova_memory::NewMemory {
                key: "session fact".into(),
                text: "Only this branch knows this fact.".into(),
                scope: MemoryScope::Session {
                    session_id: branch.id.clone(),
                },
                source_session_id: Some(branch.id.clone()),
                source_message_id: Some(branch_message.id.clone()),
                provenance: piertanova_memory::MemoryProvenance::ExplicitUser,
            })
            .unwrap();
        let global_memory = store
            .remember_memory(piertanova_memory::NewMemory {
                key: "global fact".into(),
                text: "Keep this global fact after source deletion.".into(),
                scope: MemoryScope::Global,
                source_session_id: Some(branch.id.clone()),
                source_message_id: Some(branch_message.id.clone()),
                provenance: piertanova_memory::MemoryProvenance::ExplicitUser,
            })
            .unwrap();

        let rename_error = rename_session(branch.id.clone(), "   ".into())
            .expect_err("rename rejects an empty title after trimming");
        assert!(rename_error.to_string().contains("must not be empty"));
        let renamed = rename_session(branch.id.clone(), "  Branch, renamed  ".into()).unwrap();
        assert_eq!(renamed.title, "Branch, renamed");
        let reopened_after_rename = MetadataStore::open(&database).unwrap();
        assert_eq!(
            reopened_after_rename
                .get_session(&branch.id)
                .unwrap()
                .unwrap()
                .title,
            "Branch, renamed"
        );

        let wrong_confirmation = delete_session(branch.id.clone(), "delete".into())
            .expect_err("wrong confirmation must not delete a session");
        assert!(wrong_confirmation
            .to_string()
            .contains("exact confirmation DELETE"));
        assert!(store.get_session(&branch.id).unwrap().is_some());
        assert_eq!(
            get_context_manager()
                .unwrap()
                .lock()
                .unwrap()
                .active_session_id()
                .as_deref(),
            Some(branch.id.as_str())
        );

        let foreground = try_admit_foreground_chat(9301).unwrap();
        let busy_delete = delete_session(branch.id.clone(), "DELETE".into())
            .expect_err("a foreground response must keep its session alive");
        assert!(busy_delete
            .to_string()
            .contains("foreground response is running"));
        drop(foreground);
        assert!(store.get_session(&branch.id).unwrap().is_some());

        let parent_delete = delete_session(parent.id.clone(), "DELETE".into())
            .expect_err("a parent with a branch cannot be removed first");
        assert!(parent_delete.to_string().contains("branched sessions"));
        assert_eq!(
            get_context_manager()
                .unwrap()
                .lock()
                .unwrap()
                .active_session_id()
                .as_deref(),
            Some(branch.id.as_str())
        );

        let deletion = delete_session(branch.id.clone(), "DELETE".into()).unwrap();
        assert_eq!(deletion.deleted_session_id, branch.id);
        assert_eq!(
            deletion.replacement_active_session_id.as_deref(),
            Some(parent.id.as_str())
        );
        assert_eq!(deletion.deleted_session_count, 1);
        assert_eq!(deletion.deleted_message_count, 2);
        assert_eq!(deletion.deleted_summary_count, 1);
        assert_eq!(deletion.deleted_memory_count, 1);
        assert_eq!(
            get_context_manager()
                .unwrap()
                .lock()
                .unwrap()
                .active_session_id()
                .as_deref(),
            Some(parent.id.as_str())
        );

        let reopened_after_delete = MetadataStore::open(&database).unwrap();
        assert!(reopened_after_delete
            .get_session(&branch.id)
            .unwrap()
            .is_none());
        assert!(reopened_after_delete
            .get_session_messages(&branch.id)
            .unwrap()
            .is_empty());
        assert!(reopened_after_delete
            .list_memories(MemoryFilter {
                include_forgotten: true,
                scope: Some(MemoryScope::Session {
                    session_id: branch.id.clone(),
                }),
                state: None,
            })
            .unwrap()
            .is_empty());
        let persisted_memories = reopened_after_delete
            .list_memories(MemoryFilter {
                include_forgotten: true,
                scope: None,
                state: None,
            })
            .unwrap();
        let retained_global = persisted_memories
            .iter()
            .find(|memory| memory.id == global_memory.id)
            .expect("global memory remains after its source session is deleted");
        assert_eq!(
            retained_global.text.as_deref(),
            Some("Keep this global fact after source deletion.")
        );
        assert_eq!(retained_global.source_session_id, None);
        assert_eq!(retained_global.source_message_id, None);
        assert!(!persisted_memories
            .iter()
            .any(|memory| memory.id == session_memory.id));

        let last_deletion = delete_session(parent.id.clone(), "DELETE".into()).unwrap();
        assert_eq!(last_deletion.replacement_active_session_id, None);
        let manager = get_context_manager().unwrap().lock().unwrap();
        assert_eq!(manager.active_session_id(), None);
        assert_eq!(manager.get_active_leaf(), None);
        assert!(manager.list_sessions().unwrap().is_empty());
        let next_session = manager.ensure_active_session().unwrap();
        assert!(manager
            .list_sessions()
            .unwrap()
            .iter()
            .any(|s| s.id == next_session.id));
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
    fn explicit_memory_tools_are_exposed_by_the_store_free_schema_route() {
        let definitions = get_all_tool_definitions().unwrap();
        let names: Vec<_> = definitions
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|definition| definition["function"]["name"].as_str())
            .collect();
        for expected in ["memory", "search", "knowledge_search"] {
            assert!(names.contains(&expected), "missing {expected} schema");
        }
        for retired in [
            "remember_memory",
            "list_memories",
            "update_memory",
            "forget_memory",
            "web_search",
            "deep_search",
            "rate_source_trust",
            "index_folder",
            "get_current_time",
        ] {
            assert!(
                !names.contains(&retired),
                "retired {retired} schema remains exposed"
            );
        }
    }

    #[test]
    fn gui_schema_snapshot_matches_the_configured_runtime_registry() {
        if !crate::test_support::in_isolated_process(
            "chat::tests::gui_schema_snapshot_matches_the_configured_runtime_registry",
        ) {
            return;
        }
        let runtime = get_runtime_services().unwrap();
        let mut dispatcher = ToolDispatcher::with_policy(ToolExecutionPolicy::current());
        dispatcher.register_all(runtime.native_tools());
        let actual = dispatcher.openai_tools_definitions();
        assert_eq!(get_all_tool_definitions().unwrap(), actual);
        let names: Vec<_> = actual
            .as_array()
            .unwrap()
            .iter()
            .map(|schema| schema["function"]["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec![
                "cancel_scheduled_task",
                "find_skills",
                "hardware_diagnostics",
                "install_skill",
                "knowledge_search",
                "list_scheduled_tasks",
                "memory",
                "read_file",
                "read_skills",
                "ripgrep_search",
                "schedule_task",
                "search",
                "shell_exec",
                "write_file"
            ]
        );
        eprintln!(
            "Q07 schema snapshot: {} native schemas, {} UTF-8 bytes",
            names.len(),
            serde_json::to_vec(&actual).unwrap().len()
        );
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
                    sources: &[],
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
    fn cancelled_stream_removes_pending_approvals_and_late_approval_cannot_run() {
        let stream_id = 998;
        let request_id = format!("{stream_id}:call_late");
        let (sender, mut receiver) = oneshot::channel();
        get_tool_approvals()
            .lock()
            .unwrap()
            .insert(request_id.clone(), sender);

        remove_tool_approvals_for_stream(stream_id);
        assert!(receiver.try_recv().is_err());
        let error = approve_tool(request_id, true).expect_err("late approval must be rejected");
        assert!(error.to_string().contains("not found"));
    }

    #[test]
    fn terminal_stream_event_is_emitted_only_once() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let emitter: EventEmitter = Arc::new(Mutex::new(Box::new(move |event| {
            sink.lock().unwrap().push(event);
        })
            as Box<dyn FnMut(StreamEvent) + Send>));
        let emitted = AtomicBool::new(false);

        emit_terminal_event(&emitter, &emitted, StreamEvent::Cancelled);
        emit_terminal_event(
            &emitter,
            &emitted,
            StreamEvent::Error {
                message: "late error".to_string(),
            },
        );

        let events = events.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0], StreamEvent::Cancelled));
    }

    #[test]
    fn cleanup_uncertainty_maps_to_error_terminal_instead_of_cancelled() {
        let uncertain = anyhow::Error::new(ToolCleanupError::new(
            "mcp_external_effect",
            CleanupStatus::Uncertain,
            "external effect outcome is unknown",
        ));
        assert!(matches!(
            terminal_event_for_error(&uncertain, true),
            StreamEvent::Error { message } if message.contains("external effect outcome is unknown")
        ));

        let ordinary_cancel = anyhow::anyhow!("Inference cancelled by user.");
        assert!(matches!(
            terminal_event_for_error(&ordinary_cancel, true),
            StreamEvent::Cancelled
        ));
    }

    #[test]
    fn persisted_cleanup_uncertainty_survives_reopen_and_allows_retry_history() {
        let root = std::env::temp_dir().join(format!(
            "piertanova-c05-api-history-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock should be after epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).expect("create private API fixture root");
        let database = root.join("sessions.sqlite");
        let config = PiertanovaConfig::default();
        let store = MetadataStore::open(&database).expect("open private database");
        let context_manager = Mutex::new(ContextManager::new(store.clone(), &config));
        let session = context_manager
            .lock()
            .unwrap()
            .create_session(Some("cleanup uncertainty"), None)
            .unwrap();
        let stream_context = {
            let manager = context_manager.lock().unwrap();
            let mut context = manager.bind_session(Some(&session.id)).unwrap();
            manager
                .record_user_message_in(&mut context, "run the external effect")
                .unwrap();
            manager.activate_context_if_foreground(&context);
            Mutex::new(context)
        };
        let calls = vec![ToolCall {
            id: "cleanup-call".into(),
            call_type: "function".into(),
            function: FunctionCall {
                name: "mcp_external_effect".into(),
                arguments: "{}".into(),
            },
        }];
        persist_tool_engine_event(
            &context_manager,
            &stream_context,
            705,
            &ToolEngineEvent::AssistantToolCalls { calls: &calls },
        )
        .unwrap();
        persist_tool_engine_event(
            &context_manager,
            &stream_context,
            705,
            &ToolEngineEvent::ToolResult {
                call_id: "cleanup-call",
                name: "mcp_external_effect",
                output: "Tool cleanup incomplete/uncertain; external effect outcome is unknown.",
                success: false,
                sources: &[],
            },
        )
        .unwrap();
        drop(stream_context);
        drop(context_manager);
        drop(store);

        let reopened = MetadataStore::open(&database).expect("reopen private database");
        let messages = reopened
            .get_session_messages(&session.id)
            .expect("read persisted retry history");
        assert!(messages.iter().any(|message| {
            message.role == "tool"
                && message
                    .content
                    .as_deref()
                    .is_some_and(|content| content.contains("cleanup incomplete/uncertain"))
        }));

        let retry_manager = ContextManager::new(reopened.clone(), &config);
        let mut retry_context = retry_manager
            .bind_session(Some(&session.id))
            .expect("bind persisted session for retry");
        retry_manager
            .record_user_message_in(&mut retry_context, "retry after cleanup review")
            .expect("append valid next-request history");
        let retry_messages = reopened
            .get_session_messages(&session.id)
            .expect("read retry history after reopen");
        assert!(retry_messages
            .iter()
            .any(|message| message.content.as_deref() == Some("retry after cleanup review")));
        drop(retry_context);
        drop(retry_manager);
        drop(reopened);
        std::fs::remove_dir_all(root).expect("remove private API fixture root");
    }

    #[test]
    fn source_event_and_durable_record_share_the_same_invocation_evidence() {
        let store = MetadataStore::open_in_memory().unwrap();
        let manager = Mutex::new(ContextManager::new(
            store.clone(),
            &PiertanovaConfig::default(),
        ));
        let session = manager.lock().unwrap().create_session(None, None).unwrap();
        let mut context = manager
            .lock()
            .unwrap()
            .bind_session(Some(&session.id))
            .unwrap();
        manager
            .lock()
            .unwrap()
            .record_user_message_in(&mut context, "search fixture")
            .unwrap();
        let context = Mutex::new(context);
        let calls = vec![ToolCall {
            id: "source-invocation".into(),
            call_type: "function".into(),
            function: FunctionCall {
                name: "search".into(),
                arguments: "{\"query\":\"fixture\"}".into(),
            },
        }];
        persist_tool_engine_event(
            &manager,
            &context,
            706,
            &ToolEngineEvent::AssistantToolCalls { calls: &calls },
        )
        .unwrap();
        let sources = vec![piertanova_memory::search_graph::SourceEvidence {
            source_id: piertanova_memory::search_graph::source_identity(
                "https://fixture.example/source",
            ),
            url: "https://fixture.example/source".into(),
            title: "Fixture".into(),
            snippet: "Evidence".into(),
            domain: "fixture.example".into(),
            provider: "fixture".into(),
            relevance_score: 1.0,
            rank_score: 0.8,
            domain_prior_score: 5.0,
            legacy_rating_count: 0,
            domain_preference: None,
            preference_available: true,
        }];
        let event = ToolEngineEvent::ToolResult {
            call_id: "source-invocation",
            name: "search",
            output: "source finding",
            success: true,
            sources: &sources,
        };
        let stream = stream_event_for_tool_engine_event(&event).unwrap();
        persist_tool_engine_event(&manager, &context, 706, &event).unwrap();
        let record = store
            .get_session_messages(&session.id)
            .unwrap()
            .into_iter()
            .find(|record| record.role == "tool")
            .unwrap();
        let durable: Vec<piertanova_memory::search_graph::SourceEvidence> =
            serde_json::from_str(record.sources_json.as_deref().unwrap()).unwrap();
        assert_eq!(record.tool_call_id.as_deref(), Some("source-invocation"));
        match stream {
            StreamEvent::ToolFinished {
                tool_call_id: call_id,
                sources: streamed,
                ..
            } => {
                assert_eq!(call_id, "source-invocation");
                assert_eq!(streamed, durable);
            }
            other => panic!("unexpected stream event: {other:?}"),
        }
    }

    #[test]
    fn production_tool_event_mapping_preserves_ids_on_reverse_completion() {
        let first_args = serde_json::json!({"path": "a.txt"});
        let second_args = serde_json::json!({"path": "b.txt"});
        let events = vec![
            stream_event_for_tool_engine_event(&ToolEngineEvent::CallingTool {
                call_id: "call-a",
                name: "read_file",
                arguments: &first_args,
            }),
            stream_event_for_tool_engine_event(&ToolEngineEvent::CallingTool {
                call_id: "call-b",
                name: "read_file",
                arguments: &second_args,
            }),
            stream_event_for_tool_engine_event(&ToolEngineEvent::ToolResult {
                call_id: "call-b",
                name: "read_file",
                output: "b output",
                success: true,
                sources: &[],
            }),
            stream_event_for_tool_engine_event(&ToolEngineEvent::ToolResult {
                call_id: "call-a",
                name: "read_file",
                output: "a output",
                success: false,
                sources: &[],
            }),
        ];

        assert_eq!(
            events,
            vec![
                Some(StreamEvent::ToolStarted {
                    tool_call_id: "call-a".to_string(),
                    tool_name: "read_file".to_string(),
                    arguments: first_args,
                }),
                Some(StreamEvent::ToolStarted {
                    tool_call_id: "call-b".to_string(),
                    tool_name: "read_file".to_string(),
                    arguments: second_args,
                }),
                Some(StreamEvent::ToolFinished {
                    tool_call_id: "call-b".to_string(),
                    tool_name: "read_file".to_string(),
                    output: "b output".to_string(),
                    success: true,
                    sources: Vec::new(),
                }),
                Some(StreamEvent::ToolFinished {
                    tool_call_id: "call-a".to_string(),
                    tool_name: "read_file".to_string(),
                    output: "a output".to_string(),
                    success: false,
                    sources: Vec::new(),
                }),
            ]
        );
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
        begin_debug_snapshot(stream_id, "debug-test-session");

        record_debug_thought(stream_id, "considering");
        record_debug_content(stream_id, "answer");
        let args = serde_json::json!({"query": "live"});
        record_debug_tool(stream_id, "call-live", "web_search", &args, None);
        record_debug_tool(
            stream_id,
            "call-live",
            "web_search",
            &Value::Null,
            Some("result"),
        );

        let DebugSnapshotLookup::Available(snapshot) = active_debug_snapshot("debug-test-session")
        else {
            panic!("debug snapshot")
        };
        assert_eq!(snapshot.active_thought(), "considering");
        assert_eq!(snapshot.messages()[0]["content"], "answer");
        assert_eq!(
            snapshot.messages()[0]["tools"][0]["tool_name"],
            "web_search"
        );
        assert_eq!(
            snapshot.messages()[0]["tools"][0]["tool_call_id"],
            "call-live"
        );
        assert_eq!(snapshot.messages()[0]["tools"][0]["output"], "result");

        clear_active_debug_snapshot(&snapshot);
        get_active_streams().lock().unwrap().remove(&stream_id);
    }

    #[test]
    fn denied_approval_duplicate_observations_remain_one_identity_bound_record() {
        let stream_id = allocate_stream_id();
        begin_debug_snapshot(stream_id, "denied-tool-session");
        let args = serde_json::json!({"path": "secret.txt"});
        record_debug_tool(stream_id, "call-denied", "write_file", &args, None);
        record_debug_tool(stream_id, "call-denied", "write_file", &args, None);
        record_debug_tool(
            stream_id,
            "call-denied",
            "write_file",
            &Value::Null,
            Some("Tool execution was rejected by the user."),
        );

        let DebugSnapshotLookup::Available(snapshot) = active_debug_snapshot("denied-tool-session")
        else {
            panic!("debug snapshot missing")
        };
        let tools = snapshot.messages()[0]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["tool_call_id"], "call-denied");
        assert_eq!(tools[0]["arguments"]["path"], "secret.txt");
        assert_eq!(
            tools[0]["output"],
            "Tool execution was rejected by the user."
        );
        clear_active_debug_snapshot(&snapshot);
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
