#[cfg(test)]
use anyhow::Context;
use anyhow::{bail, Result};
use pivon_core::config::PivonConfig;
use pivon_core::context::{ContextManager, ContextStats};
use pivon_core::debug::{DebugRecorder, DebugSnapshot, DebugSnapshotLookup};
#[cfg(test)]
use pivon_core::engine::{FunctionCall, ToolCall};
use pivon_core::engine::{InferenceEngine, ToolEngineEvent};
use pivon_core::tool_dispatch::{cleanup_is_uncertain, ToolDispatcher};
#[cfg(test)]
use pivon_core::tool_dispatch::{CleanupStatus, ToolCleanupError};
use pivon_core::{
    RuntimeConfigStatus, RuntimeCoordinator, RuntimeLease, RuntimePolicy, RuntimeServices,
};
#[cfg(test)]
use pivon_memory::{MemoryFilter, MemoryScope};
use pivon_memory::{MetadataStore, SessionRecord, SessionTreeNode};
use pivon_tools::ToolExecutionPolicy;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use tracing::info;

#[cfg(test)]
static INITIALIZATION_HOOK: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);
pub(crate) type McpToolList = Vec<Arc<dyn pivon_tools::Tool>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct McpCacheKey {
    pub(crate) workspace: std::path::PathBuf,
    pub(crate) extra_read_files: Vec<std::path::PathBuf>,
    pub(crate) config_path: std::path::PathBuf,
    pub(crate) config_sha256: Option<String>,
    pub(crate) catalog_state: Vec<(String, bool, bool)>,
    pub(crate) internet_enabled: bool,
    pub(crate) confine_tools: bool,
}

impl McpCacheKey {
    pub(crate) fn for_workspace(
        config: &PivonConfig,
        workspace: std::path::PathBuf,
        extra_read_files: Vec<std::path::PathBuf>,
    ) -> Self {
        use sha2::{Digest, Sha256};
        let config_path = pivon_core::mcp::configured_mcp_path(config);
        let config_sha256 = std::fs::read(&config_path)
            .ok()
            .map(|bytes| format!("{:x}", Sha256::digest(&bytes)));
        let catalog_state = pivon_core::mcp_catalog::list_catalog_entries(config)
            .unwrap_or_default()
            .into_iter()
            .map(|entry| (entry.entry.id, entry.installed, entry.enabled))
            .collect();
        Self {
            workspace,
            extra_read_files,
            config_path,
            config_sha256,
            catalog_state,
            internet_enabled: ToolExecutionPolicy::current().internet_enabled(),
            confine_tools: config.confine_tools,
        }
    }
}

#[derive(Clone)]
pub(crate) struct CachedMcpTools {
    pub(crate) key: McpCacheKey,
    pub(crate) tools: McpToolList,
}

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
    crate::state::api_state().clear_cached_mcp_tools();
}

fn ensure_mcp_policy_hook() {
    if crate::state::api_state()
        .mcp_policy_hook_registered
        .set(())
        .is_ok()
    {
        pivon_tools::register_policy_revocation_hook(Arc::new(clear_cached_mcp_tools));
    }
}

fn cache_mcp_tools(key: McpCacheKey, tools: McpToolList) -> McpToolList {
    let Ok(mut cached) = crate::state::api_state().mcp_tools.lock() else {
        for tool in &tools {
            tool.shutdown();
        }
        return Vec::new();
    };

    if key.internet_enabled != ToolExecutionPolicy::current().internet_enabled() {
        for tool in &tools {
            tool.shutdown();
        }
        return Vec::new();
    }

    if let Some(previous) = cached.replace(CachedMcpTools {
        key,
        tools: tools.clone(),
    }) {
        for tool in previous.tools {
            tool.shutdown();
        }
    }
    tools
}

/// The MCP tools already started for this workspace. Reading them never stops
/// another workspace's tools, as `cached_mcp_tools` does.
fn started_mcp_tools(
    config: &PivonConfig,
    workspace: &std::path::Path,
    extra_read_files: &[std::path::PathBuf],
) -> McpToolList {
    let key =
        McpCacheKey::for_workspace(config, workspace.to_path_buf(), extra_read_files.to_vec());
    crate::state::api_state()
        .mcp_tools
        .lock()
        .ok()
        .and_then(|guard| {
            let entry = guard.as_ref().filter(|entry| entry.key == key)?;
            Some(entry.tools.clone())
        })
        .unwrap_or_default()
}

/// Return cached MCP tools when the effective MCP config, catalog state,
/// workspace, granted files, confinement, and network policy match the cached key.
/// A key mismatch revokes and disconnects obsolete transports.
fn cached_mcp_tools(
    config: &PivonConfig,
    workspace: &std::path::Path,
    extra_read_files: &[std::path::PathBuf],
) -> Option<McpToolList> {
    let expected_key =
        McpCacheKey::for_workspace(config, workspace.to_path_buf(), extra_read_files.to_vec());
    let mut guard = crate::state::api_state().mcp_tools.lock().ok()?;
    match guard.as_ref() {
        Some(entry) if entry.key == expected_key => Some(entry.tools.clone()),
        Some(_) => {
            if let Some(stale) = guard.take() {
                drop(guard);
                for tool in stale.tools {
                    tool.shutdown();
                }
            }
            None
        }
        None => None,
    }
}

/// Access the process-shared `RuntimeCoordinator` owned by `pivon-api`.
pub fn runtime_coordinator() -> Result<Arc<RuntimeCoordinator>> {
    get_runtime_coordinator()
}

/// Access the process-shared `ContextManager` owned by `pivon-api`.
pub fn context_manager() -> Result<&'static Mutex<ContextManager>> {
    get_context_manager()
}

pub(crate) fn get_runtime_services() -> Result<RuntimeLease> {
    Ok(get_runtime_coordinator()?.services())
}

pub(crate) fn get_runtime_coordinator() -> Result<Arc<RuntimeCoordinator>> {
    let state = crate::state::api_state();
    if let Some(coordinator) = state.runtime_coordinator.get() {
        return Ok(coordinator.clone());
    }
    let _transition = crate::settings::config_transition()
        .lock()
        .map_err(|_| anyhow::anyhow!("configuration transition lock poisoned"))?;
    if let Some(coordinator) = state.runtime_coordinator.get() {
        return Ok(coordinator.clone());
    }
    let config = crate::settings::get_config();
    #[cfg(test)]
    if let Some(hook) = INITIALIZATION_HOOK.lock().unwrap().take() {
        hook();
    }
    let store = MetadataStore::open(&config.resolve_data_dir().join("db").join("pivon.db"))?;
    let services = RuntimeServices::new(
        &config,
        store,
        RuntimePolicy {
            trust_weight: config.trust_weight,
        },
    )?;
    let coordinator = Arc::new(RuntimeCoordinator::new(config, services));
    let _ = state.runtime_coordinator.set(coordinator);
    state
        .runtime_coordinator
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
    let state = crate::state::api_state();
    state.cancel_all_streams();
    clear_cached_mcp_tools();
    if let Some(coordinator) = state.runtime_coordinator.get() {
        coordinator.shutdown().await;
    }
    Ok(())
}

fn get_context_manager() -> Result<&'static Mutex<ContextManager>> {
    let state = crate::state::api_state();
    if let Some(mgr) = state.context_manager.get() {
        return Ok(mgr);
    }

    let coordinator = get_runtime_coordinator()?;
    let runtime = coordinator.services();
    let manager = ContextManager::new_with_runtime(runtime.metadata_store(), coordinator);
    let _ = state.context_manager.set(Mutex::new(manager));

    Ok(state.context_manager.get().unwrap())
}

/// Apply prompt changes to the live context manager after settings persist.
pub fn update_runtime_config(config: &PivonConfig) -> Result<()> {
    let state = crate::state::api_state();
    ToolExecutionPolicy::set_current_internet_enabled(config.internet_enabled);
    if let Ok(mut recorder) = get_active_debug().lock() {
        recorder.set_enabled(config.debug_mode);
    }
    if let Some(coordinator) = state.runtime_coordinator.get() {
        coordinator.apply_config(config.clone())?;
    }
    if let Some(manager) = state.context_manager.get() {
        if let Ok(mut manager) = manager.lock() {
            manager.update_system_prompt(config);
        }
    }
    Ok(())
}

pub fn runtime_config_status() -> RuntimeConfigStatus {
    if let Some(coordinator) = crate::state::api_state().runtime_coordinator.get() {
        return coordinator.status();
    }

    let config = crate::settings::get_config();
    RuntimeConfigStatus {
        active_revision: 0,
        saved_revision: 0,
        active_data_dir: config.resolve_data_dir().display().to_string(),
        saved_data_dir: config.resolve_data_dir().display().to_string(),
        active_chunk_size_tokens: config.chunk_size_tokens,
        saved_chunk_size_tokens: config.chunk_size_tokens,
        active_chunk_overlap_tokens: config.chunk_overlap_tokens,
        saved_chunk_overlap_tokens: config.chunk_overlap_tokens,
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
    &crate::state::api_state().tool_approvals
}

fn get_active_streams() -> &'static Mutex<HashMap<u64, CancellationToken>> {
    &crate::state::api_state().active_streams
}

fn get_foreground_chat() -> &'static Mutex<Option<u64>> {
    &crate::state::api_state().foreground_chat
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
    &crate::state::api_state().active_debug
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
    /// Remove this exact text from the end of the response: it was a draft
    /// the model closed with a stray thinking tag.
    Retract {
        text: String,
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
        #[serde(default = "default_tool_outcome")]
        outcome: pivon_memory::ToolOutcomeStatus,
        #[serde(default)]
        sources: Vec<pivon_memory::SourceEvidence>,
    },
    ContextUpdate {
        stats: ContextStats,
    },
    /// One HTTP completion request finished at the inference boundary.
    ModelRequest {
        metrics: pivon_core::engine::ModelRequestMetrics,
    },
    /// The user turn has been persisted (with any attachments) and its
    /// draft pins dropped. Frontends treat this — never token receipt —
    /// as acceptance of the sent draft.
    UserMessageRecorded {
        message_id: String,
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
#[cfg(test)]
pub(crate) fn get_all_tool_definitions() -> Result<Value> {
    let mut dispatcher = ToolDispatcher::with_policy(ToolExecutionPolicy::current());
    // Schema inspection is deliberately pure: native schemas do not require
    // a MetadataStore, RAG pipeline, embedding process, or model startup.
    let config = crate::settings::get_config();
    dispatcher.register_all(pivon_tools::default_native_tools_with_trust_weight(
        config.trust_weight,
    ));
    dispatcher.register(Arc::new(pivon_tools::KnowledgeSearchTool::unconfigured()));
    if let Some(mcp_tools) = cached_mcp_tools(&config, &config.resolve_project_folder(), &[]) {
        dispatcher.register_external(mcp_tools);
    }
    let mut definitions = dispatcher
        .openai_tools_definitions()
        .as_array()
        .context("native tool definitions were not an array")?
        .clone();
    for extra_schema in pivon_tools::memory::memory_tool_schemas()
        .into_iter()
        .chain([
            pivon_tools::read_result::read_result_tool_schema(),
            pivon_tools::recall_history::recall_history_tool_schema(),
            pivon_tools::file_batch::file_batch_tool_schema(),
        ])
    {
        let extra_name = extra_schema["function"]["name"].as_str();
        let already_registered = definitions
            .iter()
            .any(|definition| definition["function"]["name"].as_str() == extra_name);
        if !already_registered {
            definitions.push(extra_schema);
        }
    }
    definitions.sort_by(|left, right| {
        left["function"]["name"]
            .as_str()
            .cmp(&right["function"]["name"].as_str())
    });
    Ok(Value::Array(definitions))
}

/// Create a new session optionally scoped to a project via API.
pub fn create_session(title: Option<String>, project_id: Option<String>) -> Result<SessionRecord> {
    let _runtime = get_runtime_services()?;
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.create_session(title.as_deref(), None, project_id.as_deref())
}

/// List all stored sessions via API.
pub fn list_sessions() -> Result<Vec<SessionRecord>> {
    let _runtime = get_runtime_services()?;
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.list_sessions()
}

/// Title of a session nobody has named yet.
pub const UNTITLED_SESSION: &str = "New conversation";

/// Whether `title` is still the placeholder. Older profiles also hold
/// "New Conversation", the core's former default.
pub fn is_untitled(title: &str) -> bool {
    title.trim().eq_ignore_ascii_case(UNTITLED_SESSION)
}

/// The newest unnamed empty session in `project_id` (`None` for General),
/// made active; creates a new one in that scope if none exists.
pub fn open_empty_session(project_id: Option<String>) -> Result<SessionRecord> {
    let sessions = list_sessions()?;
    let empty = sessions
        .iter()
        .filter(|s| s.project_id == project_id && is_untitled(&s.title))
        .max_by_key(|s| s.updated_at)
        .filter(|s| {
            get_session_messages(s.id.clone())
                .map(|messages| messages.is_empty())
                .unwrap_or(false)
        });
    match empty {
        Some(session) => switch_session(session.id.clone()),
        None => create_session(Some(UNTITLED_SESSION.into()), project_id),
    }
}

/// Name for a session taken from its first message: the first non-empty
/// line with whitespace collapsed, cut at a word boundary to at most
/// `TITLE_MAX_CHARS` characters. The UI scrolls titles that don't fit.
pub fn title_from_message(message: &str) -> Option<String> {
    const TITLE_MAX_CHARS: usize = 80;
    let line = message.lines().map(str::trim).find(|l| !l.is_empty())?;
    let words: Vec<&str> = line.split_whitespace().collect();
    let mut title = String::new();
    for word in words {
        let extra = if title.is_empty() { 0 } else { 1 } + word.chars().count();
        if title.chars().count() + extra > TITLE_MAX_CHARS {
            if title.is_empty() {
                title = word.chars().take(TITLE_MAX_CHARS).collect();
            }
            break;
        }
        if !title.is_empty() {
            title.push(' ');
        }
        title.push_str(word);
    }
    Some(title)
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
    // Files only this session's messages referenced go with it.
    if let Err(error) = crate::attachments::remove_unreferenced(mgr.metadata_store()) {
        tracing::warn!("Failed to remove the deleted session's attachments: {error:#}");
    }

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
pub fn get_session_messages(session_id: String) -> Result<Vec<pivon_memory::MessageRecord>> {
    let _runtime = get_runtime_services()?;
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.metadata_store().get_session_messages(&session_id)
}

/// Get context stats (budget, tokens, consolidating state) via API.
///
/// A conversation without a request on record gets an estimate of its next one.
pub fn get_context_stats() -> Result<ContextStats> {
    let runtime = get_runtime_services()?;
    let (context, stats) = {
        let mgr = get_context_manager()?.lock().unwrap();
        let context = mgr.bind_session(None)?;
        let stats = mgr.get_context_stats_in(&context)?;
        (context, stats)
    };
    if stats.request_accounted {
        return Ok(stats);
    }
    let config = crate::settings::get_config();
    let (_, workspace_root, granted_files) = crate::projects::resolve_session_workspace(
        &runtime.metadata_store(),
        &config,
        context.session_id(),
    );
    let mcp_tools = started_mcp_tools(&config, &workspace_root, &granted_files);
    let tools_schema = crate::desktop::offered_tools_schema(&config, &runtime, mcp_tools);
    let mgr = get_context_manager()?.lock().unwrap();
    mgr.estimate_context_stats_in(&context, tools_schema.as_ref())
}

/// Whether the active conversation is being summarized in the background.
pub(crate) fn is_summarizing() -> bool {
    get_context_manager()
        .and_then(|mgr| mgr.lock().unwrap().get_context_stats())
        .is_ok_and(|stats| stats.is_summarizing)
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
    if crate::state::api_state().cancel_stream(stream_id) {
        info!("Cancelled active stream ID {}", stream_id);
        Ok(())
    } else {
        bail!("Active stream ID {} not found", stream_id);
    }
}

/// Allocate a cancellable stream ID before starting asynchronous FFI work.
pub fn allocate_stream_id() -> u64 {
    crate::state::api_state().allocate_stream_id()
}

/// Return the number of active Rust-owned inference streams.
pub(crate) fn active_stream_count() -> usize {
    get_active_streams()
        .lock()
        .map(|streams| streams.len())
        .unwrap_or(0)
}

pub(crate) type EventEmitter = Arc<Mutex<Box<dyn FnMut(StreamEvent) + Send>>>;

/// Store a content-free journal record; failures are logged, never shown.
fn record_usage_journal(config: &PivonConfig, record: pivon_memory::journal::RequestRecord) {
    let path = config
        .resolve_data_dir()
        .join("db")
        .join("usage-journal.db");
    if let Err(error) =
        pivon_memory::journal::UsageJournal::open(&path).and_then(|journal| journal.record(&record))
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
    if let Err(error) = pivon_memory::journal::UsageJournal::open(&path)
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

fn default_tool_outcome() -> pivon_memory::ToolOutcomeStatus {
    pivon_memory::ToolOutcomeStatus::Unverified
}

fn stream_event_for_tool_engine_event(event: &ToolEngineEvent<'_>) -> Option<StreamEvent> {
    match event {
        ToolEngineEvent::CallingTool {
            call_id,
            name,
            arguments,
            ..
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
            outcome,
            sources,
            ..
        } => Some(StreamEvent::ToolFinished {
            tool_call_id: (*call_id).to_string(),
            tool_name: (*name).to_string(),
            output: (*output).to_string(),
            success: *success,
            outcome: *outcome,
            sources: sources.to_vec(),
        }),
        ToolEngineEvent::ModelRequest { metrics } => Some(StreamEvent::ModelRequest {
            metrics: (*metrics).clone(),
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

/// Persist protocol records emitted by the engine against a bound session context.
fn persist_tool_event_in(
    manager: &ContextManager,
    context: &mut pivon_core::SessionContext,
    event: &ToolEngineEvent<'_>,
) -> Result<bool> {
    match event {
        ToolEngineEvent::AssistantToolCalls { calls } => {
            manager.record_assistant_message_in(context, None, Some(calls))?;
            Ok(true)
        }
        ToolEngineEvent::ToolResult {
            call_id,
            name,
            output,
            outcome,
            sources,
            ..
        } => {
            manager.record_tool_message_with_outcome_in(
                context, output, call_id, name, sources, *outcome,
            )?;
            Ok(true)
        }
        ToolEngineEvent::CallingTool { .. }
        | ToolEngineEvent::GenerationStopped { .. }
        | ToolEngineEvent::RepeatedToolFailure { .. }
        | ToolEngineEvent::Decision { .. }
        | ToolEngineEvent::ModelRequest { .. } => Ok(false),
    }
}

/// Persist protocol records emitted by the engine against the stream-owned
/// context. Keeping this at the API event boundary ensures tool results can
/// never be saved without their preceding grouped assistant envelope.
fn persist_tool_engine_event(
    manager: &Mutex<ContextManager>,
    stream_context: &Mutex<pivon_core::SessionContext>,
    stream_id: u64,
    event: &ToolEngineEvent<'_>,
) -> Result<()> {
    let mut context = stream_context
        .lock()
        .map_err(|_| anyhow::anyhow!("stream context lock poisoned"))?;
    let guard = manager
        .lock()
        .map_err(|_| anyhow::anyhow!("context manager lock poisoned"))?;

    let persisted = persist_tool_event_in(&guard, &mut context, event).map_err(|error| {
        anyhow::anyhow!(
            "failed to persist tool protocol event for stream {}: {error:#}",
            stream_id
        )
    })?;
    if persisted {
        guard.activate_context_if_foreground(&context);
    }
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
    send_message_stream_to_emitter(
        stream_id,
        message,
        Vec::new(),
        Vec::new(),
        session_id,
        None,
        emitter,
    )
    .await
}

/// Shared implementation behind the streaming chat entry points.
pub(crate) async fn send_message_stream_to_emitter(
    stream_id: u64,
    message: String,
    attachments: Vec<pivon_core::attachments::MessageAttachment>,
    referenced_files: Vec<std::path::PathBuf>,
    session_id: Option<String>,
    config_override: Option<crate::desktop::ChatOptions>,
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
    // Draft pins have a single owner at a time. The frontend transfers
    // ownership to this in-flight submission at submit (its chips leave the
    // composer, so they cannot be removed mid-flight), and pins are NOT
    // released on early errors before the user turn is recorded:
    // release_drafts sweeps unreferenced files synchronously, which would
    // delete bytes under chips the frontend restores on failure. The pin
    // drops only at mark_sent after record_user_message persists the
    // message (below) — signalled to frontends with UserMessageRecorded —
    // or when a restored chip is explicitly removed (release_draft).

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

    let mut config = runtime.config().clone();
    // Per-turn options cannot activate pending model/storage configuration.
    let answer_only = config_override.is_some_and(|options| options.answer_only);
    if answer_only && !referenced_files.is_empty() {
        anyhow::bail!("Use Send to read referenced files.");
    }
    if let Some(options) = config_override {
        let options = crate::desktop::effective_config(&options);
        config.disable_thinking = options.disable_thinking;
        config.thinking_level = options.thinking_level;
        config.thinking_budgets = options.thinking_budgets;
        config.internet_enabled = options.internet_enabled;
        config.loop_heads = options.loop_heads;
    }
    config.validate_explicit_memory_token_cap()?;
    config.validate_offline_endpoints()?;

    // 1. Setup Dispatcher with native and configured MCP tools scoped to the
    // session's project workspace and durable per-file read grants.
    let (resolved_session_id, result_scope) = {
        let context = stream_context.lock().unwrap();
        let sid = context.session_id().to_string();
        let scope = pivon_tools::read_result::ResultScopeHandle::new(
            sid.clone(),
            context.leaf_id().map(str::to_string),
        );
        (sid, scope)
    };
    let (_project_id, workspace_root, granted_files) = crate::projects::resolve_session_workspace(
        &runtime.metadata_store(),
        &config,
        &resolved_session_id,
    );
    let turn_path_policy = config.confine_tools.then(|| {
        Arc::new(
            pivon_tools::PathPolicy::new(workspace_root.clone())
                .with_extra_read_files(granted_files.clone()),
        )
    });
    let approved_batch_plans = pivon_tools::file_batch::ApprovedBatchPlanHandle::default();
    let mut dispatcher = ToolDispatcher::with_policy(ToolExecutionPolicy::current());
    if !answer_only {
        dispatcher.register_all(runtime.native_tools_for_scope(
            Some(result_scope.clone()),
            Some(approved_batch_plans.clone()),
            Some(turn_path_policy.clone()),
        ));
        let mcp_tools = match cached_mcp_tools(&config, &workspace_root, &granted_files) {
            Some(tools) => tools,
            None => {
                let cache_key = McpCacheKey::for_workspace(
                    &config,
                    workspace_root.clone(),
                    granted_files.clone(),
                );
                match pivon_core::mcp::configured_mcp_tools(
                    &config,
                    &workspace_root,
                    &granted_files,
                )
                .await
                {
                    Ok(tools) => cache_mcp_tools(cache_key, tools),
                    Err(error) => {
                        tracing::warn!("MCP tools unavailable: {}", error);
                        Vec::new()
                    }
                }
            }
        };
        dispatcher.register_external(mcp_tools);
    }
    let tools_schema = (!dispatcher.is_empty()).then(|| dispatcher.openai_tools_definitions());

    // 2. Refuse attachments that cannot fit before anything is stored, then
    // record the user message.
    if !attachments.is_empty() {
        let counter = pivon_core::TokenCounter::new(&config.server_host, config.server_port);
        let fixed = counter.estimate_text(&config.submission_prompt(answer_only))
            + counter.estimate_tools(tools_schema.as_ref())
            + config.effective_max_tokens();
        crate::attachments::check_fits(
            &config,
            &attachments,
            counter.estimate_text(&message) + 8,
            fixed,
        )?;
    }
    let (source_session_id, source_message_id) = {
        let mut context = stream_context.lock().unwrap();
        let guard = mgr.lock().unwrap();
        let user_message =
            guard.record_user_message_with_attachments_in(&mut context, &message, &attachments)?;
        guard.activate_context_if_foreground(&context);
        (context.session_id().to_string(), user_message.id)
    };
    result_scope.update_leaf(Some(source_message_id.clone()));
    result_scope.set_current_user_message(Some(source_message_id.clone()));
    crate::attachments::mark_sent(&attachments);
    emit_event(
        &emitter,
        StreamEvent::UserMessageRecorded {
            message_id: source_message_id.clone(),
        },
    );

    if config.debug_mode {
        // The user turn is already persisted by ContextManager above. Keep
        // only unpersisted assistant/thought/tool data here so export can
        // combine it with the complete durable session without duplication.
        let session_id = stream_context.lock().unwrap().session_id().to_string();
        begin_debug_snapshot(stream_id, &session_id);
    }

    // 3. Check if cancellation fired early
    if cancel_token.is_cancelled() {
        emit_terminal_event(&emitter, &terminal_emitted, StreamEvent::Cancelled);
        return Ok("Inference cancelled.".to_string());
    }

    // 4. In production/test: execute or wake daemon and stream
    let health_path = config.engine.kind.health_path();
    let probe_host = if config.server_host.contains(':') && !config.server_host.starts_with('[') {
        format!("[{}]", config.server_host)
    } else {
        config.server_host.clone()
    };
    let is_server_reachable = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(2))
        .build()
        .ok()
        .map(|client| {
            let req = client.get(format!(
                "http://{}:{}{}",
                probe_host, config.server_port, health_path
            ));
            if config.engine.kind.is_managed() {
                req.bearer_auth(pivon_core::process::managed_engine_api_key())
            } else {
                req
            }
        });
    let is_server_reachable = match is_server_reachable {
        Some(req) => req
            .send()
            .await
            .map(|r| r.status().is_success())
            .unwrap_or(false),
        None => false,
    };

    if !is_server_reachable && crate::system::is_daemon_sleeping() {
        let _ = crate::system::trigger_wake().await;
    }

    // `InferenceEngine::load` owns cold-start recovery: it reuses a healthy
    // server or spawns llama-server and waits for /health. Do not gate it on
    // the preflight probe, otherwise every first request fails before the
    // process supervisor gets a chance to start the engine.
    let engine = InferenceEngine::load(&config).await?;

    let planning_counter = tokio::select! {
        counter = engine.planning_counter(tools_schema.as_ref()) => counter,
        _ = cancel_token.cancelled() => {
            emit_terminal_event(&emitter, &terminal_emitted, StreamEvent::Cancelled);
            return Ok("Inference cancelled.".to_string());
        }
    };
    // 5. Assemble sliding window context
    let assembled = {
        let context = stream_context.lock().unwrap().clone();
        let guard = mgr.lock().unwrap();
        guard.assemble_submission(
            &context,
            tools_schema.as_ref(),
            &planning_counter,
            answer_only,
            0,
            &pivon_core::context::HistoryPlan::default(),
        )?
    };

    let initial_accounting = assembled.accounting.clone();
    let mut chat_messages = assembled.messages;
    let referenced_files_block = (!referenced_files.is_empty()).then(|| {
        let list = referenced_files
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        format!("[Referenced files: {list}]")
    });
    if let Some(ref block) = referenced_files_block {
        if let Some(user_idx) = chat_messages
            .iter()
            .rposition(|m| m.role == pivon_core::MessageRole::User)
        {
            let user = &mut chat_messages[user_idx];
            let text = user.content.take().unwrap_or_default();
            user.content = Some(format!("{block}\n\n{text}"));
        }
    }

    let tool_cancel = cancel_token.clone();
    let approval_emitter = emitter.clone();
    let approval_path_policy = turn_path_policy;
    let approval_plans = approved_batch_plans.clone();
    let should_approve = move |call_id: String, tool_name: String, mut args: Value| {
        // For batch file operations, compute and freeze the exact resolved
        // preview (including collision detection and any resolved rename
        // destinations) BEFORE presenting the approval card so approval means
        // strictly what the user saw—never silently switching destinations.
        let mut staged_plan_key: Option<String> = None;
        let mut cannot_run = false;
        if tool_name == "file_batch" {
            let plan_key = pivon_tools::file_batch::approval_plan_key(&args);
            let (preview_json, staged) = pivon_tools::file_batch::preview_file_batch_args(
                &args,
                approval_path_policy.as_deref(),
            );
            if let Some(plan) = staged {
                approval_plans.stage(plan_key.clone(), plan);
                staged_plan_key = Some(plan_key);
            } else {
                approval_plans.remove(&plan_key);
                cannot_run = true;
            }
            if let Some(obj) = args.as_object_mut() {
                obj.insert("resolved_preview".to_string(), preview_json);
            }
        }

        record_debug_tool(stream_id, &call_id, &tool_name, &args, None);
        // A plan that cannot run has nothing to approve. Without a staged plan
        // the tool changes nothing and tells the model what to correct.
        let answer = (!cannot_run).then(|| {
            let req_id = format!("{}:{}", stream_id, call_id);
            let (tx, rx) = oneshot::channel();
            get_tool_approvals()
                .lock()
                .unwrap()
                .insert(req_id.clone(), tx);
            emit_event(
                &approval_emitter,
                StreamEvent::ToolApprovalRequired {
                    request_id: req_id.clone(),
                    tool_name,
                    arguments: args,
                },
            );
            (req_id, rx)
        });

        let cancel = tool_cancel.clone();
        let plans_for_cleanup = approval_plans.clone();
        async move {
            let Some((req_id, rx)) = answer else {
                return true;
            };
            let approved = tokio::select! {
                res = rx => res.unwrap_or(false),
                _ = cancel.cancelled() => {
                    if let Ok(mut approvals) = get_tool_approvals().lock() {
                        approvals.remove(&req_id);
                    }
                    false
                },
            };
            if !approved {
                if let Some(key) = staged_plan_key {
                    plans_for_cleanup.remove(&key);
                }
            }
            approved
        }
    };

    let mut streamed_content = String::new();
    let journal = config.usage_journal_enabled.then(|| {
        Mutex::new(pivon_core::journal::JournalBuilder::start(
            &config,
            &chat_messages,
            &dispatcher.list_tools(),
        ))
    });
    let engine_result = engine
        .execute_turn(
            pivon_core::engine::TurnRequest {
                messages: &mut chat_messages,
                dispatcher: &dispatcher,
                initial_accounting: Some(initial_accounting),
                cancel_token: Some(cancel_token.clone()),
            },
            pivon_core::engine::TurnHooks {
                should_approve,
                on_event: |evt: pivon_core::ToolEngineEvent<'_>| -> anyhow::Result<()> {
                    if let Some(journal) = &journal {
                        if let Ok(mut journal) = journal.lock() {
                            journal.observe(&evt);
                        }
                    }
                    persist_tool_engine_event(mgr, &stream_context, stream_id, &evt)?;
                    result_scope
                        .update_leaf(stream_context.lock().unwrap().leaf_id().map(str::to_string));
                    if let Some(stream_event) = stream_event_for_tool_engine_event(&evt) {
                        emit_event(&emitter, stream_event);
                    }
                    match evt {
                        ToolEngineEvent::CallingTool {
                            call_id,
                            name,
                            arguments,
                            ..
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
                        ToolEngineEvent::AssistantToolCalls { .. }
                        | ToolEngineEvent::GenerationStopped { .. }
                        | ToolEngineEvent::RepeatedToolFailure { .. }
                        | ToolEngineEvent::Decision { .. }
                        | ToolEngineEvent::ModelRequest { .. } => {}
                    }
                    Ok(())
                },
                on_chunk: |chunk| match chunk {
                    pivon_core::StreamChunkEvent::Thought(delta) => {
                        record_debug_thought(stream_id, &delta);
                        emit_event(&emitter, StreamEvent::ThoughtDelta { delta });
                    }
                    pivon_core::StreamChunkEvent::Content(delta) => {
                        streamed_content.push_str(&delta);
                        record_debug_content(stream_id, &delta);
                        emit_event(&emitter, StreamEvent::Token { delta });
                    }
                    pivon_core::StreamChunkEvent::Retract(text) => {
                        if streamed_content.ends_with(&text) {
                            streamed_content.truncate(streamed_content.len() - text.len());
                        }
                        emit_event(&emitter, StreamEvent::Retract { text });
                    }
                },
                on_request: {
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
                prepare_request: {
                    let stream_context = stream_context.clone();
                    let referenced_files_block = referenced_files_block.clone();
                    let mut plan = pivon_core::context::HistoryPlan::default();
                    move |headroom: usize,
                          messages: &mut Vec<pivon_core::engine::ChatMessage>|
                          -> Result<Option<pivon_core::context::ContextAccounting>> {
                        let context = stream_context
                            .lock()
                            .map_err(|_| anyhow::anyhow!("stream context lock poisoned"))?
                            .clone();
                        let guard = mgr
                            .lock()
                            .map_err(|_| anyhow::anyhow!("context manager lock poisoned"))?;
                        let mut assembled = guard.assemble_submission(
                            &context,
                            tools_schema.as_ref(),
                            &planning_counter,
                            answer_only,
                            headroom,
                            &plan,
                        )?;
                        plan = std::mem::take(&mut assembled.plan);
                        if let Some(ref block) = referenced_files_block {
                            if let Some(user_idx) = assembled
                                .messages
                                .iter()
                                .rposition(|m| m.role == pivon_core::MessageRole::User)
                            {
                                let user = &mut assembled.messages[user_idx];
                                let text = user.content.take().unwrap_or_default();
                                user.content = Some(format!("{block}\n\n{text}"));
                            }
                        }
                        *messages = assembled.messages;
                        Ok(Some(assembled.accounting))
                    }
                },
            },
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
        pivon_core::memory_candidates::enqueue_conversation_memory_candidates(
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
mod tests;
