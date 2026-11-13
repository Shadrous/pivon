//! FFI-safe facade for the Flutter application.
//!
//! This module deliberately contains only primitive DTOs and orchestration
//! adapters. The inference, context, tools, permissions, and cancellation
//! implementation remains in the Rust API/core crates.

use crate::chat::{self, EventEmitter, StreamEvent};
use anyhow::Result;
use flutter_rust_bridge::frb;
use piertanova_core::config::PiertanovaConfig;
use piertanova_tools::ToolExecutionPolicy;
use serde::Serialize;
use serde_json::Value;

use crate::frb_generated::StreamSink;

#[derive(Debug, Clone)]
pub struct BridgeChatOptions {
    pub enable_thinking: Option<bool>,
    pub thinking_level: Option<u8>,
    pub enable_internet: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct BridgeSystemStatus {
    pub is_model_loaded: bool,
    pub active_streams_count: u64,
    pub vram_allocated_mb: Option<u64>,
    pub context_tokens_used: u64,
    pub is_summarizing: bool,
    pub safe_limit_tokens: u64,
    pub is_sleeping: bool,
    pub lifecycle_state: String,
    pub lifecycle_error: Option<String>,
    pub active_inference_leases: u64,
    pub storage_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct BridgeSearxngStatus {
    pub state: String,
    pub endpoint: String,
    pub installed: bool,
    pub running: Option<bool>,
    pub ready: Option<bool>,
    pub detail: Option<String>,
}

fn bridge_searxng_status(status: piertanova_core::searxng::SearxngStatus) -> BridgeSearxngStatus {
    BridgeSearxngStatus {
        state: status.state.as_str().to_string(),
        endpoint: status.endpoint,
        installed: status.installed,
        running: status.running,
        ready: status.ready,
        detail: status.detail,
    }
}

#[derive(Debug, Clone)]
pub struct BridgeVramSnapshot {
    pub available: bool,
    pub error_message: Option<String>,
    pub total_mb: Option<u64>,
    pub used_mb: Option<u64>,
    pub free_mb: Option<u64>,
    pub external_used_mb: Option<u64>,
    pub llama_server_used_mb: Option<u64>,
    pub gpu_utilization_pct: Option<u64>,
    pub sampled_at_unix_ms: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct BridgeStreamEvent {
    pub kind: String,
    pub delta: Option<String>,
    pub full_content: Option<String>,
    pub request_id: Option<String>,
    pub tool_name: Option<String>,
    pub arguments_json: Option<String>,
    pub output: Option<String>,
    pub success: Option<bool>,
    pub sources_json: Option<String>,
    pub context_stats_json: Option<String>,
    pub error_message: Option<String>,
}

fn json_string(value: &Value) -> Option<String> {
    serde_json::to_string(value).ok()
}

fn bridge_event(event: StreamEvent) -> BridgeStreamEvent {
    let mut result = BridgeStreamEvent {
        kind: String::new(),
        delta: None,
        full_content: None,
        request_id: None,
        tool_name: None,
        arguments_json: None,
        output: None,
        success: None,
        sources_json: None,
        context_stats_json: None,
        error_message: None,
    };

    match event {
        StreamEvent::Token { delta } => {
            result.kind = "token".into();
            result.delta = Some(delta);
        }
        StreamEvent::ThoughtDelta { delta } => {
            result.kind = "thoughtDelta".into();
            result.delta = Some(delta);
        }
        StreamEvent::ToolApprovalRequired {
            request_id,
            tool_name,
            arguments,
        } => {
            result.kind = "toolApprovalRequired".into();
            result.request_id = Some(request_id);
            result.tool_name = Some(tool_name);
            result.arguments_json = json_string(&arguments);
        }
        StreamEvent::ToolStarted {
            tool_call_id,
            tool_name,
            arguments,
        } => {
            result.kind = "toolStarted".into();
            // `request_id` is an existing generated bridge slot. For tool
            // lifecycle events it carries the stable model invocation ID;
            // approval events continue to use it for the approval handle.
            result.request_id = Some(tool_call_id);
            result.tool_name = Some(tool_name);
            result.arguments_json = json_string(&arguments);
        }
        StreamEvent::ToolFinished {
            tool_call_id,
            tool_name,
            output,
            success,
            sources,
        } => {
            result.kind = "toolFinished".into();
            result.request_id = Some(tool_call_id);
            result.tool_name = Some(tool_name);
            result.output = Some(output);
            result.success = Some(success);
            result.sources_json = serde_json::to_string(&sources).ok();
        }
        StreamEvent::ContextUpdate { stats } => {
            result.kind = "contextUpdate".into();
            result.context_stats_json = serde_json::to_string(&stats).ok();
        }
        StreamEvent::Completed { full_content } => {
            result.kind = "completed".into();
            result.full_content = Some(full_content);
        }
        StreamEvent::Cancelled => result.kind = "cancelled".into(),
        StreamEvent::Error { message } => {
            result.kind = "error".into();
            result.error_message = Some(message);
        }
    }
    result
}

/// Query Rust-owned model, context, and daemon state for the GUI.
pub async fn get_bridge_system_status() -> BridgeSystemStatus {
    // A previous Piertanova instance may have exited without reaping its
    // server. Adopt that configured process before reporting model state so
    // the GUI reflects a controllable runtime rather than only HTTP health.
    let _ = crate::system::ensure_server_registered().await;
    let is_sleeping = crate::system::is_daemon_sleeping();
    let status = crate::system::get_system_status();
    let context_tokens_used = if status.storage_error.is_none() {
        crate::chat::get_context_stats()
            .map(|stats| stats.assembled_tokens)
            .unwrap_or(status.context_tokens_used)
    } else {
        status.context_tokens_used
    };

    BridgeSystemStatus {
        is_model_loaded: status.is_model_loaded,
        active_streams_count: status.active_streams_count as u64,
        vram_allocated_mb: status.vram_allocated_mb.map(|value| value as u64),
        context_tokens_used: context_tokens_used as u64,
        is_summarizing: status.is_summarizing,
        safe_limit_tokens: status.safe_limit_tokens as u64,
        is_sleeping,
        lifecycle_state: status.lifecycle_state,
        lifecycle_error: status.lifecycle_error,
        active_inference_leases: status.active_inference_leases as u64,
        storage_error: status.storage_error,
    }
}

/// Query live GPU VRAM telemetry from the Rust daemon monitor.
#[frb(sync)]
pub fn get_bridge_vram_snapshot() -> BridgeVramSnapshot {
    match crate::system::get_vram_snapshot() {
        Ok(snapshot) => BridgeVramSnapshot {
            available: true,
            error_message: None,
            total_mb: Some(snapshot.total_mb),
            used_mb: Some(snapshot.used_mb),
            free_mb: Some(snapshot.free_mb),
            external_used_mb: snapshot.external_used_mb,
            llama_server_used_mb: snapshot.llama_server_used_mb,
            gpu_utilization_pct: snapshot.gpu_utilization_pct.map(u64::from),
            sampled_at_unix_ms: Some(snapshot.sampled_at_unix_ms),
        },
        Err(error) => BridgeVramSnapshot {
            available: false,
            error_message: Some(error.to_string()),
            total_mb: None,
            used_mb: None,
            free_mb: None,
            external_used_mb: None,
            llama_server_used_mb: None,
            gpu_utilization_pct: None,
            sampled_at_unix_ms: None,
        },
    }
}

/// Unload the Rust-owned server and release its model memory.
pub async fn trigger_bridge_sleep() -> Result<u64> {
    crate::system::trigger_sleep().await
}

/// Load the model through the Rust-owned process supervisor.
pub async fn trigger_bridge_wake() -> Result<u64> {
    crate::system::trigger_wake().await
}

fn effective_config(options: &BridgeChatOptions) -> PiertanovaConfig {
    let mut config = crate::settings::get_config();
    if let Some(enable_thinking) = options.enable_thinking {
        config.disable_thinking = !enable_thinking;
    }
    if let Some(thinking_level) = options.thinking_level {
        config.thinking_level = thinking_level.clamp(1, 3);
    }
    if let Some(enable_internet) = options.enable_internet {
        config.internet_enabled = enable_internet;
        ToolExecutionPolicy::set_current_internet_enabled(enable_internet);
    }
    config
}

/// Start Rust-owned inference and deliver structured events to Flutter.
pub async fn start_chat_stream(
    stream_id: u64,
    message: String,
    session_id: Option<String>,
    options: BridgeChatOptions,
    sink: StreamSink<BridgeStreamEvent>,
) -> Result<String> {
    let sink_for_events = sink.clone();
    let emitter: EventEmitter = std::sync::Arc::new(std::sync::Mutex::new(Box::new(
        move |event: StreamEvent| {
            let _ = sink_for_events.add(bridge_event(event));
        },
    )));

    chat::send_message_stream_to_emitter(
        stream_id,
        message,
        session_id,
        Some(effective_config(&options)),
        emitter,
    )
    .await
}

/// Allocate the ID used by a chat stream so Flutter cancellation is exact.
#[frb(sync)]
pub fn allocate_bridge_stream_id() -> u64 {
    chat::allocate_stream_id()
}

/// Resolve a Rust-owned tool approval request from Flutter.
#[frb(sync)]
pub fn approve_bridge_tool(request_id: String, approved: bool) -> Result<()> {
    chat::approve_tool(request_id, approved)
}

/// Cancel a Rust-owned chat stream from Flutter.
#[frb(sync)]
pub fn cancel_bridge_stream(stream_id: u64) -> Result<()> {
    chat::cancel_stream(stream_id)
}

/// Toggle the isolated Rust diagnostic recorder and persist the setting.
#[frb(sync)]
pub fn set_debug_mode(enabled: bool) -> Result<()> {
    let mut config = crate::settings::get_config();
    config.debug_mode = enabled;
    crate::settings::save_config(config)
}

/// Read the persisted debug-mode switch.
#[frb(sync)]
pub fn get_debug_mode() -> bool {
    crate::settings::get_config().debug_mode
}

/// Return the persisted Rust configuration in an FFI-safe shape.
#[frb(sync)]
pub fn get_bridge_config() -> BridgeConfig {
    let config = crate::settings::get_config();
    BridgeConfig::from(config)
}

#[derive(Debug, Clone)]
pub struct BridgeConfig {
    pub model_path: String,
    pub model_file: String,
    pub server_path: String,
    pub server_host: String,
    pub server_port: u16,
    pub gpu_layers: i32,
    pub disable_thinking: bool,
    pub context_length: u64,
    pub active_vram_budget_mb: u64,
    pub temperature: f32,
    pub system_prompt: String,
    pub data_dir: String,
    pub max_tokens: u64,
    pub explicit_memory_token_cap: u64,
    pub conversation_memory_learning_enabled: bool,
    pub max_tool_turns: u64,
    pub require_tool_confirmation: bool,
    pub safe_mode: bool,
    pub rag_enabled: bool,
    pub internet_enabled: bool,
    pub debug_mode: bool,
    pub trust_weight: f64,
    pub embedding_server_port: u16,
    pub embedding_model_file: String,
    pub chunk_size_chars: u64,
    pub chunk_overlap_chars: u64,
    pub scheduled_task_vram_retry_minutes: u64,
    pub thinking_level: u8,
    pub allow_experimental_override: bool,
    pub latch_position: String,
    pub hotkey_summon: String,
    pub hotkey_dock: String,
    pub auto_sleep_enabled: bool,
    pub sleep_inactivity_minutes: u64,
    pub heavy_load_sleep_enabled: bool,
    pub heavy_load_vram_threshold_mb: u64,
    pub start_with_windows: bool,
    pub start_minimized: bool,
}

impl From<PiertanovaConfig> for BridgeConfig {
    fn from(config: PiertanovaConfig) -> Self {
        Self {
            model_path: config.model_path.display().to_string(),
            model_file: config.model_file,
            server_path: config.server_path.display().to_string(),
            server_host: config.server_host,
            server_port: config.server_port,
            gpu_layers: config.gpu_layers,
            disable_thinking: config.disable_thinking,
            context_length: config.context_length as u64,
            active_vram_budget_mb: config.active_vram_budget_mb,
            temperature: config.temperature,
            system_prompt: config.system_prompt,
            data_dir: config.data_dir.display().to_string(),
            max_tokens: config.max_tokens as u64,
            explicit_memory_token_cap: config.explicit_memory_token_cap as u64,
            conversation_memory_learning_enabled: config.conversation_memory_learning_enabled,
            max_tool_turns: config.max_tool_turns as u64,
            require_tool_confirmation: true,
            safe_mode: config.safe_mode,
            rag_enabled: config.rag_enabled,
            internet_enabled: config.internet_enabled,
            debug_mode: config.debug_mode,
            trust_weight: config.trust_weight,
            embedding_server_port: config.embedding_server_port,
            embedding_model_file: config.embedding_model_file,
            chunk_size_chars: config.chunk_size_chars as u64,
            chunk_overlap_chars: config.chunk_overlap_chars as u64,
            scheduled_task_vram_retry_minutes: config.scheduled_task_vram_retry_minutes,
            thinking_level: config.thinking_level,
            allow_experimental_override: config.allow_experimental_override,
            latch_position: config.latch_position,
            hotkey_summon: config.hotkey_summon,
            hotkey_dock: config.hotkey_dock,
            auto_sleep_enabled: config.auto_sleep_enabled,
            sleep_inactivity_minutes: config.sleep_inactivity_minutes,
            heavy_load_sleep_enabled: config.heavy_load_sleep_enabled,
            heavy_load_vram_threshold_mb: config.heavy_load_vram_threshold_mb,
            start_with_windows: config.start_with_windows,
            start_minimized: config.start_minimized,
        }
    }
}

impl BridgeConfig {
    fn into_config(self) -> PiertanovaConfig {
        let mut config = crate::settings::get_config();
        config.model_path = self.model_path.into();
        config.model_file = self.model_file;
        config.server_path = self.server_path.into();
        config.server_host = self.server_host;
        config.server_port = self.server_port;
        config.gpu_layers = self.gpu_layers;
        config.disable_thinking = self.disable_thinking;
        config.context_length = self.context_length as usize;
        config.active_vram_budget_mb = self.active_vram_budget_mb;
        config.temperature = self.temperature;
        config.system_prompt = self.system_prompt;
        config.data_dir = self.data_dir.into();
        config.max_tokens = self.max_tokens as usize;
        config.explicit_memory_token_cap = usize::try_from(self.explicit_memory_token_cap)
            .unwrap_or(usize::MAX)
            .min(piertanova_core::config::MAX_EXPLICIT_MEMORY_TOKEN_CAP);
        config.conversation_memory_learning_enabled = self.conversation_memory_learning_enabled;
        config.max_tool_turns = self.max_tool_turns as usize;
        config.require_tool_confirmation = true;
        config.safe_mode = self.safe_mode;
        config.rag_enabled = self.rag_enabled;
        config.internet_enabled = self.internet_enabled;
        config.debug_mode = self.debug_mode;
        config.trust_weight = self.trust_weight.clamp(0.0, 1.0);
        config.embedding_server_port = self.embedding_server_port;
        config.embedding_model_file = self.embedding_model_file;
        config.chunk_size_chars = self.chunk_size_chars as usize;
        config.chunk_overlap_chars = self.chunk_overlap_chars as usize;
        config.scheduled_task_vram_retry_minutes = self.scheduled_task_vram_retry_minutes;
        config.thinking_level = self.thinking_level;
        config.allow_experimental_override = self.allow_experimental_override;
        config.latch_position = self.latch_position;
        config.hotkey_summon = self.hotkey_summon;
        config.hotkey_dock = self.hotkey_dock;
        config.auto_sleep_enabled = self.auto_sleep_enabled;
        config.sleep_inactivity_minutes = self.sleep_inactivity_minutes;
        config.heavy_load_sleep_enabled = self.heavy_load_sleep_enabled;
        config.heavy_load_vram_threshold_mb = self.heavy_load_vram_threshold_mb;
        config.start_with_windows = self.start_with_windows;
        config.start_minimized = self.start_minimized;
        config
    }
}

/// Persist the FFI-safe configuration through the Rust settings layer.
pub fn save_bridge_config(config: BridgeConfig) -> Result<()> {
    let config = config.into_config();
    let result = crate::settings::save_config(config.clone());
    if result.is_ok() {
        crate::system::apply_daemon_config(&config)?;
    }
    result
}

/// Return Rust-owned configuration as JSON for forward-compatible DTO loading.
#[frb(sync)]
pub fn get_bridge_config_json() -> Result<String> {
    Ok(serde_json::to_string(&crate::settings::get_config())?)
}

/// Persist a complete Rust-owned configuration JSON document.
#[frb(sync)]
pub fn save_bridge_config_json(config_json: String) -> Result<()> {
    let config: PiertanovaConfig = serde_json::from_str(&config_json)?;
    let result = crate::settings::save_config(config.clone());
    if result.is_ok() {
        crate::system::apply_daemon_config(&config)?;
    }
    result
}

/// Return saved-versus-active Rust runtime configuration state.
#[frb(sync)]
pub fn get_bridge_runtime_config_status_json() -> Result<String> {
    to_json(&crate::chat::runtime_config_status())
}

/// Read non-starting first-run dependency and runtime status.
pub async fn get_bridge_setup_status_json() -> Result<String> {
    to_json(&crate::setup::get_setup_status().await?)
}

/// Validate and save full first-run dependency paths, then return refreshed status.
pub async fn save_bridge_setup_paths_json(selection_json: String) -> Result<String> {
    let selection: crate::setup::SetupPathSelectionDto = serde_json::from_str(&selection_json)?;
    to_json(&crate::setup::save_setup_paths(selection).await?)
}

/// List fixed, checksummed model presets available through Setup.
#[frb(sync)]
pub fn list_bridge_model_presets_json() -> Result<String> {
    to_json(&crate::setup::list_model_presets()?)
}

/// Start a Rust-owned background download for one curated model preset.
pub async fn start_bridge_model_download_json(preset_id: String) -> Result<String> {
    to_json(&crate::setup::start_model_download(&preset_id)?)
}

/// Read progress or the terminal result for a Rust-owned model download.
#[frb(sync)]
pub fn get_bridge_model_download_status_json(operation_id: u64) -> Result<String> {
    to_json(&crate::setup::get_model_download_status(operation_id)?)
}

/// Request cancellation and return the operation's current state.
#[frb(sync)]
pub fn cancel_bridge_model_download_json(operation_id: u64) -> Result<String> {
    to_json(&crate::setup::cancel_model_download(operation_id)?)
}

/// Engines available here, their install state, and the saved selection.
#[frb(sync)]
pub fn get_bridge_engine_setup_json() -> Result<String> {
    to_json(&crate::engine_setup::get_engine_setup()?)
}

/// Check an engine/model selection without saving it.
#[frb(sync)]
pub fn check_bridge_engine_selection_json(selection_json: String) -> Result<String> {
    let selection: crate::engine_setup::EngineSelectionDto = serde_json::from_str(&selection_json)?;
    to_json(&crate::engine_setup::check_engine_selection(&selection))
}

/// Save an engine/model selection; incompatible selections return issues unsaved.
#[frb(sync)]
pub fn save_bridge_engine_selection_json(selection_json: String) -> Result<String> {
    let selection: crate::engine_setup::EngineSelectionDto = serde_json::from_str(&selection_json)?;
    to_json(&crate::engine_setup::save_engine_selection(selection)?)
}

/// Start a consented engine installation (oMLX through Homebrew).
pub async fn start_bridge_engine_install_json(engine: String) -> Result<String> {
    let kind: piertanova_core::engines::EngineKind =
        serde_json::from_value(serde_json::Value::String(engine))?;
    to_json(&crate::engine_setup::start_engine_install(kind)?)
}

/// Read progress or the terminal result of an engine installation.
#[frb(sync)]
pub fn get_bridge_engine_install_status_json(operation_id: u64) -> Result<String> {
    to_json(&crate::engine_setup::get_engine_install_status(
        operation_id,
    )?)
}

/// Request cancellation of an engine installation.
#[frb(sync)]
pub fn cancel_bridge_engine_install_json(operation_id: u64) -> Result<String> {
    to_json(&crate::engine_setup::cancel_engine_install(operation_id)?)
}

fn to_json<T: Serialize>(value: &T) -> Result<String> {
    Ok(serde_json::to_string(value)?)
}

/// List persisted sessions from Rust SQLite.
#[frb(sync)]
pub fn list_bridge_sessions_json() -> Result<String> {
    to_json(&chat::list_sessions()?)
}

/// Create and activate a persisted Rust session.
#[frb(sync)]
pub fn create_bridge_session_json(title: Option<String>) -> Result<String> {
    to_json(&chat::create_session(title)?)
}

/// Switch to a persisted session and return its record.
#[frb(sync)]
pub fn switch_bridge_session_json(session_id: String) -> Result<String> {
    to_json(&chat::switch_session(session_id)?)
}

/// Rename a persisted session after Rust validates its title.
#[frb(sync)]
pub fn rename_bridge_session_json(session_id: String, title: String) -> Result<String> {
    to_json(&chat::rename_session(session_id, title)?)
}

/// Permanently delete a session after exact confirmation in Rust.
#[frb(sync)]
pub fn delete_bridge_session_json(session_id: String, confirmation: String) -> Result<String> {
    to_json(&chat::delete_session(session_id, confirmation)?)
}

/// Return the persisted message history for a session.
#[frb(sync)]
pub fn get_bridge_session_messages_json(session_id: String) -> Result<String> {
    to_json(&chat::get_session_messages(session_id)?)
}

/// Branch the message graph and activate the new persisted session.
#[frb(sync)]
pub fn branch_bridge_session_json(message_id: String, title: Option<String>) -> Result<String> {
    to_json(&chat::branch_session(message_id, title)?)
}

/// Return the persisted message tree for a session.
#[frb(sync)]
pub fn get_bridge_session_tree_json(session_id: String) -> Result<String> {
    // The Flutter navigation tree is a session tree. The lower-level Rust
    // ContextManager tree is a message tree, so do not leak that internal
    // representation across the compatibility boundary.
    let sessions = chat::list_sessions()?;
    let active_session_exists = sessions.iter().any(|session| session.id == session_id);
    if !active_session_exists {
        anyhow::bail!("Session '{}' not found", session_id);
    }

    #[derive(Serialize, Clone)]
    struct SessionNode {
        id: String,
        title: String,
        message_count: usize,
        children: Vec<SessionNode>,
    }

    let mut nodes = std::collections::HashMap::new();
    let mut children = std::collections::HashMap::<String, Vec<String>>::new();
    for session in &sessions {
        let message_count = chat::get_session_messages(session.id.clone())?.len();
        nodes.insert(
            session.id.clone(),
            SessionNode {
                id: session.id.clone(),
                title: session.title.clone(),
                message_count,
                children: Vec::new(),
            },
        );
        if let Some(parent) = &session.parent_session_id {
            children
                .entry(parent.clone())
                .or_default()
                .push(session.id.clone());
        }
    }

    fn assemble(
        id: &str,
        nodes: &std::collections::HashMap<String, SessionNode>,
        children: &std::collections::HashMap<String, Vec<String>>,
    ) -> Option<SessionNode> {
        let mut node = nodes.get(id)?.clone();
        node.children = children
            .get(id)
            .into_iter()
            .flatten()
            .filter_map(|child| assemble(child, nodes, children))
            .collect();
        Some(node)
    }

    let roots = sessions
        .iter()
        .filter(|session| session.parent_session_id.is_none())
        .filter_map(|session| assemble(&session.id, &nodes, &children))
        .collect::<Vec<_>>();
    to_json(&roots)
}

/// Return Rust-calculated context telemetry.
#[frb(sync)]
pub fn get_bridge_context_stats_json() -> Result<String> {
    to_json(&chat::get_context_stats()?)
}

/// Return Rust-generated OpenAI tool definitions.
#[frb(sync)]
pub fn get_bridge_tool_definitions_json() -> Result<String> {
    to_json(&chat::get_all_tool_definitions()?)
}

/// Return Rust-owned hardware telemetry and safe context bounds.
#[frb(sync)]
pub fn get_bridge_hardware_profile_json() -> Result<String> {
    to_json(&crate::settings::get_hardware_profile())
}

/// Estimate VRAM through the Rust hardware budget implementation.
#[frb(sync)]
pub fn estimate_bridge_vram_usage(context_length: u64, kv_quant: String) -> u64 {
    crate::settings::estimate_vram_usage(context_length as usize, &kv_quant) as u64
}

/// Return Rust-owned scheduled task records.
#[frb(sync)]
pub fn list_bridge_scheduled_tasks_json(enabled_only: bool) -> Result<String> {
    let tasks = crate::system::list_scheduled_tasks(enabled_only)?;
    let daemon = crate::system::get_global_daemon()?;
    let daemon = daemon
        .lock()
        .map_err(|_| anyhow::anyhow!("global daemon lock poisoned"))?;
    let scheduler = daemon.task_scheduler();
    let store = scheduler.store();
    let mut values = Vec::with_capacity(tasks.len());
    for task in tasks {
        let mut value = serde_json::to_value(task.clone())?;
        if let Some(run) = store.get_latest_scheduled_task_run(&task.id)? {
            let needs_attention = run.status == "needs-review" || run.error.is_some();
            if let Value::Object(ref mut object) = value {
                object.insert(
                    "last_run_status".to_string(),
                    Value::String(run.status.clone()),
                );
                object.insert(
                    "last_result".to_string(),
                    run.result.map(Value::String).unwrap_or(Value::Null),
                );
                object.insert(
                    "last_error".to_string(),
                    run.error.map(Value::String).unwrap_or(Value::Null),
                );
                object.insert(
                    "last_transcript_ref".to_string(),
                    run.transcript_ref.map(Value::String).unwrap_or(Value::Null),
                );
                object.insert("needs_attention".to_string(), Value::Bool(needs_attention));
            }
        }
        values.push(value);
    }
    to_json(&values)
}

/// Return the newest retained run records for one scheduled task.
#[frb(sync)]
pub fn list_bridge_scheduled_task_runs_json(task_id: String) -> Result<String> {
    if task_id.trim().is_empty() {
        anyhow::bail!("task ID must not be empty");
    }
    let daemon = crate::system::get_global_daemon()?;
    let daemon = daemon
        .lock()
        .map_err(|_| anyhow::anyhow!("global daemon lock poisoned"))?;
    scheduled_task_run_history_json(daemon.task_scheduler().store(), &task_id)
}

fn scheduled_task_run_history_json(
    store: &piertanova_memory::MetadataStore,
    task_id: &str,
) -> Result<String> {
    // MetadataStore returns only the newest MAX_SCHEDULED_RUN_HISTORY records
    // in ascending display order; this keeps even imported legacy histories
    // bounded at the Rust persistence boundary.
    to_json(&store.list_scheduled_task_runs(task_id)?)
}

/// Return active Rust agent tasks for shutdown warnings.
#[frb(sync)]
pub fn get_bridge_active_agent_tasks_json() -> Result<String> {
    to_json(&crate::system::get_active_agent_tasks()?)
}

/// Persist a new scheduled task through the Rust scheduler store.
#[frb(sync)]
pub fn schedule_bridge_task(
    task_type: String,
    schedule_type: String,
    schedule_expr: String,
    payload: String,
    description: String,
) -> Result<String> {
    crate::system::schedule_task(
        &task_type,
        &schedule_type,
        &schedule_expr,
        &payload,
        &description,
    )
}

/// Delete a persisted scheduled task through the Rust scheduler store.
#[frb(sync)]
pub fn cancel_bridge_scheduled_task(task_id: String) -> Result<bool> {
    crate::system::cancel_scheduled_task(&task_id)
}

/// Pause or resume a scheduled task while retaining its durable run history.
#[frb(sync)]
pub fn set_bridge_scheduled_task_enabled(task_id: String, enabled: bool) -> Result<bool> {
    crate::system::set_scheduled_task_enabled(&task_id, enabled)
}

/// Return Rust-owned skill manifests.
#[frb(sync)]
pub fn scan_bridge_skills_json() -> Result<String> {
    to_json(&crate::skills::SkillCatalog::scan_skills())
}

/// Return readable skills and path-free health for each authoritative source.
#[frb(sync)]
pub fn scan_bridge_skill_catalog_snapshot_json() -> Result<String> {
    to_json(&crate::skills::SkillCatalog::scan_snapshot())
}

/// Return Rust-owned source trust records.
#[frb(sync)]
pub fn list_bridge_trusted_domains_json(
    limit: u64,
    offset: u64,
    search: Option<String>,
) -> Result<String> {
    to_json(&crate::search::list_trusted_domains(
        limit as usize,
        offset as usize,
        search,
    )?)
}

/// Persist Bayesian trust feedback through Rust SQLite.
#[frb(sync)]
pub fn rate_bridge_domain_json(domain: String, rating: f64) -> Result<String> {
    to_json(&crate::search::record_domain_rating(domain, rating)?)
}

/// Read the user's current explicit domain preferences, separately from priors.
#[frb(sync)]
pub fn get_bridge_domain_preferences_json() -> Result<String> {
    to_json(&crate::search::get_domain_preferences()?)
}

/// Replace or clear a user preference; repeated requests are idempotent.
#[frb(sync)]
pub fn set_bridge_domain_preference_json(domain: String, preference: Option<i8>) -> Result<String> {
    to_json(&crate::search::set_domain_preference(domain, preference)?)
}

fn validated_source_url(input: &str) -> Result<reqwest::Url> {
    if input.chars().any(char::is_control) {
        anyhow::bail!("Source links cannot contain control characters");
    }
    let url = reqwest::Url::parse(input)?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        anyhow::bail!("Source links must be HTTP(S) URLs without credentials");
    }
    Ok(url)
}

/// Open a source selected by the user in their default browser.
#[frb(sync)]
pub fn open_bridge_source_url(url: String) -> Result<()> {
    let url = validated_source_url(&url)?;
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        let mut command = std::process::Command::new("rundll32.exe");
        command
            .arg("url.dll,FileProtocolHandler")
            .arg(url.as_str())
            .creation_flags(0x08000000);
        command
    };
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = std::process::Command::new("open");
        command.arg(url.as_str());
        command
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut command = {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(url.as_str());
        command
    };
    let status = command.status()?;
    anyhow::ensure!(
        status.success(),
        "The operating system could not open the source link"
    );
    Ok(())
}

/// Delete a persisted trust-domain record.
#[frb(sync)]
pub fn delete_bridge_domain(domain: String) -> Result<bool> {
    crate::search::delete_trusted_domain(domain)
}

/// Return Rust-owned storage telemetry.
#[frb(sync)]
pub fn get_bridge_storage_stats_json() -> Result<String> {
    to_json(&crate::export::get_storage_stats()?)
}

/// List explicit memories from the shared Rust store using a JSON filter DTO.
#[frb(sync)]
pub fn list_bridge_memories_json(filter_json: String) -> Result<String> {
    let filter: piertanova_memory::MemoryFilter = serde_json::from_str(&filter_json)?;
    to_json(&crate::memory::list_memories(filter)?)
}

/// Store a user-requested explicit memory from its JSON DTO.
#[frb(sync)]
pub fn remember_bridge_memory_json(memory_json: String) -> Result<String> {
    let memory: piertanova_memory::NewMemory = serde_json::from_str(&memory_json)?;
    to_json(&crate::memory::remember_memory(memory)?)
}

/// Update explicit memory key/text while retaining its stable ID and lineage.
#[frb(sync)]
pub fn update_bridge_memory_json(memory_id: String, update_json: String) -> Result<String> {
    let update: piertanova_memory::MemoryUpdate = serde_json::from_str(&update_json)?;
    to_json(&crate::memory::update_memory(memory_id, update)?)
}

/// Forget explicit memory content after validating its exact scope.
#[frb(sync)]
pub fn forget_bridge_memory(memory_id: String, scope_json: String) -> Result<bool> {
    let scope: piertanova_memory::MemoryScope = serde_json::from_str(&scope_json)?;
    crate::memory::forget_memory(memory_id, scope)
}

/// List only conversation-derived candidates that still require review.
#[frb(sync)]
pub fn list_bridge_memory_candidates_json() -> Result<String> {
    to_json(&crate::memory::list_memory_candidates()?)
}

/// Confirm a reviewed candidate, optionally applying correction and replacement.
#[frb(sync)]
pub fn accept_bridge_memory_candidate_json(
    memory_id: String,
    scope_json: String,
    correction_json: Option<String>,
    supersedes_memory_id: Option<String>,
) -> Result<String> {
    let scope: piertanova_memory::MemoryScope = serde_json::from_str(&scope_json)?;
    let correction: Option<
        piertanova_memory::metadata::explicit_memory::MemoryCandidateCorrection,
    > = correction_json
        .map(|json| serde_json::from_str(&json))
        .transpose()?;
    to_json(&crate::memory::accept_memory_candidate(
        memory_id,
        scope,
        correction,
        supersedes_memory_id,
    )?)
}

/// Reject a candidate and scrub its proposed fact text.
#[frb(sync)]
pub fn reject_bridge_memory_candidate(memory_id: String) -> Result<bool> {
    crate::memory::reject_memory_candidate(memory_id)?;
    Ok(true)
}

/// Read recent bounded, content-free conversation extraction outcomes.
#[frb(sync)]
pub fn list_bridge_memory_candidate_attempts_json() -> Result<String> {
    crate::memory::list_recent_memory_candidate_attempts_json()
}

/// Export the Rust-owned persisted debug transcript to the Desktop.
#[frb(sync)]
pub fn export_bridge_debug_log(session_id: Option<String>) -> Result<String> {
    let session_id = session_id
        .filter(|session_id| !session_id.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("A session ID is required for a session debug export."))?;
    export_bridge_debug_log_to_target(&session_id, None)
}

fn export_bridge_debug_log_to_target(
    session_id: &str,
    target_path: Option<&std::path::Path>,
) -> Result<String> {
    let diagnostics = match chat::active_debug_snapshot(session_id) {
        piertanova_core::debug::DebugSnapshotLookup::Available(snapshot) => Some(snapshot),
        piertanova_core::debug::DebugSnapshotLookup::Evicted { reason, .. } => {
            anyhow::bail!(
                "Diagnostics for session '{}' are unavailable: {}",
                session_id,
                reason
            )
        }
        piertanova_core::debug::DebugSnapshotLookup::Unavailable { .. } => None,
    };

    let result = match target_path {
        Some(path) => {
            crate::export::export_debug_log_to_path(session_id, diagnostics.as_ref(), path)
        }
        None => crate::export::export_debug_log_to_desktop(Some(session_id), diagnostics.as_ref()),
    };
    if result.is_ok() {
        if let Some(snapshot) = diagnostics.as_ref() {
            chat::clear_active_debug_snapshot(snapshot);
        }
    }
    result
}

/// Export all Rust-owned persisted application data as JSON.
#[frb(sync)]
pub fn export_bridge_full_backup(destination: Option<String>) -> Result<String> {
    let path = destination.map(std::path::PathBuf::from);
    Ok(crate::export::export_full_backup_to_file(path.as_deref())?
        .to_string_lossy()
        .to_string())
}

/// Start bounded backup validation on a blocking worker and return its operation ID.
pub async fn validate_bridge_full_backup_file(path: String) -> Result<String> {
    let operation =
        crate::export::begin_backup_operation(crate::export::BackupOperationKind::Validate)?;
    let operation_id = operation.operation_id();
    let _worker = tokio::task::spawn_blocking(move || {
        crate::export::run_full_backup_validation(path.into(), operation)
    });
    to_json(&operation_id)
}

/// Start destructive restore on a blocking worker after requiring the exact DELETE confirmation.
pub async fn restore_bridge_full_backup_file(
    path: String,
    destructive_confirmation: String,
) -> Result<String> {
    let operation =
        crate::export::begin_backup_operation(crate::export::BackupOperationKind::Restore)?;
    let operation_id = operation.operation_id();
    let _worker = tokio::task::spawn_blocking(move || {
        crate::export::run_full_backup_restore(path.into(), destructive_confirmation, operation)
    });
    to_json(&operation_id)
}

/// Read the phase and result for one previously started backup operation.
#[frb(sync)]
pub fn get_bridge_full_backup_operation_status_json(operation_id: u64) -> Result<String> {
    to_json(&crate::export::get_full_backup_operation_status(
        operation_id,
    )?)
}

/// Wipe the configured Rust vector cache.
#[frb(sync)]
pub fn wipe_bridge_vector_cache() -> Result<u64> {
    Ok(crate::export::wipe_vector_cache()? as u64)
}

/// Restore curated trust scores in the configured Rust database.
#[frb(sync)]
pub fn reset_bridge_trust_scores() -> Result<u64> {
    Ok(crate::export::reset_trust_scores()? as u64)
}

/// Clear all persisted Rust conversation history.
#[frb(sync)]
pub fn clear_bridge_conversations() -> Result<()> {
    crate::export::clear_all_conversations()
}

/// Set Windows autostart through the Rust daemon layer.
#[frb(sync)]
pub fn set_bridge_autostart(enabled: bool, start_minimized: bool) -> Result<()> {
    crate::system::set_autostart(enabled, start_minimized)
}

/// Query Windows autostart through the Rust daemon layer.
#[frb(sync)]
pub fn get_bridge_autostart() -> bool {
    crate::system::is_autostart_enabled()
}

/// Search the Rust semantic RAG index.
pub async fn search_bridge_knowledge_base(query: String, top_k: u64) -> Result<String> {
    to_json(&crate::search::search_knowledge_base(query, top_k as usize).await?)
}

/// Report configured CPU embedding backend readiness without starting it.
pub async fn get_bridge_embedding_status_json() -> Result<String> {
    let runtime = crate::chat::get_runtime_services()?;
    let status = runtime.rag_pipeline().embedding_backend_status().await;
    to_json(&status)
}

/// Stop all Rust-owned background processes before the desktop closes.
pub async fn shutdown_bridge_runtime() -> Result<()> {
    crate::setup::cancel_active_model_downloads().await;
    let searxng_shutdown = crate::searxng::shutdown().await;
    crate::system::stop_daemon()?;
    crate::chat::shutdown_runtime().await?;
    searxng_shutdown?;
    Ok(())
}

/// Start the managed search service during app startup. Failure is reported as
/// status and does not prevent local inference from starting.
pub async fn start_bridge_searxng() -> BridgeSearxngStatus {
    let config = crate::settings::get_config();
    bridge_searxng_status(crate::searxng::start(&config).await)
}

/// Reconcile the managed search service after an internet-policy change.
pub async fn reconcile_bridge_searxng() -> BridgeSearxngStatus {
    let config = crate::settings::get_config();
    bridge_searxng_status(crate::searxng::reconcile(&config).await)
}

/// Read search-service ownership and readiness without starting a process.
pub async fn get_bridge_searxng_status() -> BridgeSearxngStatus {
    bridge_searxng_status(crate::searxng::status().await)
}

/// Index a folder through the Rust RAG pipeline.
pub async fn index_bridge_folder(path: String) -> Result<String> {
    to_json(&crate::search::index_folder(path).await?)
}

/// Execute the Rust search and trust graph pipeline.
pub async fn deep_search_bridge(
    query: String,
    max_subqueries: Option<u64>,
    trust_weight: Option<f64>,
) -> Result<String> {
    to_json(
        &crate::search::execute_deep_search(
            query,
            max_subqueries.map(|v| v as usize),
            trust_weight,
        )
        .await?,
    )
}

/// Install a skill using the Rust-native skill downloader.
pub async fn install_bridge_skill(
    source: String,
    skill_name: Option<String>,
    installation_root: Option<String>,
) -> Result<String> {
    use piertanova_tools::Tool;
    let (source_identity, default_name) = if let Ok(identity) =
        serde_json::from_str::<piertanova_tools::skills::SkillSource>(&source)
    {
        let name = match &identity {
            piertanova_tools::skills::SkillSource::Local { path } => path
                .file_stem()
                .or_else(|| path.file_name())
                .map(|value| value.to_string_lossy().to_string()),
            piertanova_tools::skills::SkillSource::Repository { repository, .. } => {
                repository.rsplit('/').next().map(str::to_string)
            }
            piertanova_tools::skills::SkillSource::Url { url } => url
                .rsplit('/')
                .next()
                .map(|value| value.trim_end_matches(".md").to_string()),
        };
        (
            identity,
            name.unwrap_or_else(|| "installed-skill".to_string()),
        )
    } else {
        let source_path = std::path::PathBuf::from(&source);
        if source_path.exists() {
            let name = source_path
                .file_stem()
                .or_else(|| source_path.file_name())
                .map(|value| value.to_string_lossy().to_string())
                .unwrap_or_else(|| "installed-skill".to_string());
            (
                piertanova_tools::skills::SkillSource::Local { path: source_path },
                name,
            )
        } else if source.starts_with("http://") || source.starts_with("https://") {
            (
                piertanova_tools::skills::SkillSource::Url {
                    url: source.clone(),
                },
                source
                    .rsplit('/')
                    .next()
                    .unwrap_or("installed-skill")
                    .trim_end_matches(".md")
                    .to_string(),
            )
        } else {
            (
                piertanova_tools::skills::SkillSource::Repository {
                    repository: source.clone(),
                    reference: None,
                },
                source
                    .rsplit('/')
                    .next()
                    .unwrap_or("installed-skill")
                    .trim_end_matches(".git")
                    .to_string(),
            )
        }
    };
    let target_dir = installation_root
        .map(std::path::PathBuf::from)
        .map(|root| validate_skill_installation_root(&root))
        .transpose()?;
    let tool = piertanova_tools::SkillInstallTool {
        target_dir,
        client: None,
    };
    tool.execute(serde_json::json!({
        "source": serde_json::to_value(source_identity)?,
        "display_name": skill_name.unwrap_or(default_name),
    }))
    .await
}

fn validate_skill_installation_root(root: &std::path::Path) -> Result<std::path::PathBuf> {
    let candidate = root
        .canonicalize()
        .map_err(|error| anyhow::anyhow!("skill installation root is unavailable: {error}"))?;
    if !candidate.is_dir() {
        anyhow::bail!("skill installation root is not a directory");
    }

    let mut allowed = vec![std::path::PathBuf::from(".agents").join("skills")];
    if let Some(global) = crate::skills::SkillCatalog::global_skills_dir() {
        allowed.push(global);
    }
    allowed.push(std::path::PathBuf::from(".skills"));
    let allowed = allowed
        .into_iter()
        .filter_map(|path| path.canonicalize().ok())
        .any(|path| path == candidate);
    if !allowed {
        anyhow::bail!(
            "skill installation root is outside app-managed skill roots: {}",
            candidate.display()
        );
    }
    Ok(candidate)
}

/// Remove one Rust-discovered skill from an app-managed skill root.
#[frb(sync)]
pub fn remove_bridge_skill(install_path: String) -> Result<bool> {
    piertanova_tools::skills::remove_installed_skill(std::path::Path::new(&install_path))
}

/// Return actual models found under the configured Rust model directory.
#[frb(sync)]
pub fn scan_bridge_models_json() -> Result<String> {
    let config = crate::settings::get_config();
    let model_dir = config.resolve_path(&config.model_path);
    let mut models = Vec::new();
    if model_dir.exists() {
        for entry in std::fs::read_dir(model_dir)? {
            let path = entry?.path();
            if path.is_file() {
                if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                    if name.to_ascii_lowercase().ends_with(".gguf") {
                        models.push(name.to_string());
                    }
                }
            }
        }
    }
    models.sort();
    to_json(&models)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ConfigRestore(PiertanovaConfig);

    impl Drop for ConfigRestore {
        fn drop(&mut self) {
            if let Ok(json) = serde_json::to_string(&self.0) {
                let _ = save_bridge_config_json(json);
            }
        }
    }

    #[test]
    fn bridge_chat_options_apply_thinking_level_to_runtime_config() {
        let previous_policy = ToolExecutionPolicy::current().internet_enabled();
        let config = effective_config(&BridgeChatOptions {
            enable_thinking: Some(true),
            thinking_level: Some(3),
            enable_internet: Some(false),
        });

        assert!(!config.disable_thinking);
        assert_eq!(config.thinking_level, 3);
        assert!(!config.internet_enabled);
        assert_eq!(config.effective_max_tokens(), config.max_tokens);
        ToolExecutionPolicy::set_current_internet_enabled(previous_policy);
    }

    #[test]
    fn bridge_chat_options_clamp_invalid_thinking_levels() {
        let config = effective_config(&BridgeChatOptions {
            enable_thinking: Some(true),
            thinking_level: Some(255),
            enable_internet: None,
        });

        assert_eq!(config.thinking_level, 3);
    }

    #[test]
    fn both_configuration_routes_share_the_rust_runtime_coordinator() {
        if !crate::test_support::in_isolated_process(
            "bridge::tests::both_configuration_routes_share_the_rust_runtime_coordinator",
        ) {
            return;
        }
        let previous = crate::settings::get_config();
        let _restore = ConfigRestore(previous.clone());
        let mut config = previous.clone();
        config.data_dir =
            std::env::temp_dir().join(format!("piertanova-r09-api-{}", std::process::id()));
        config.model_path = std::path::PathBuf::from("nonexistent-r09-model-root");
        config.model_file = "nonexistent-r09-model.gguf".to_string();
        config.server_path = std::path::PathBuf::from("nonexistent-r09-server.exe");
        config.embedding_model_file = "nonexistent-r09-embedding.gguf".to_string();
        config.trust_weight = 0.41;
        config.explicit_memory_token_cap = 777;
        config.conversation_memory_learning_enabled = true;

        // Exercise an initialized owner as well as both production save routes.
        crate::settings::save_config(config.clone()).unwrap();
        drop(crate::chat::get_runtime_services().unwrap());

        save_bridge_config_json(
            serde_json::to_string(&config).expect("serialize isolated R09 config"),
        )
        .expect("JSON configuration route should save");
        let saved_json: serde_json::Value = serde_json::from_str(
            &get_bridge_config_json().expect("read persisted JSON configuration"),
        )
        .expect("decode persisted JSON configuration");
        assert_eq!(saved_json["explicit_memory_token_cap"], 777);
        assert_eq!(saved_json["conversation_memory_learning_enabled"], true);
        let first: serde_json::Value = serde_json::from_str(
            &get_bridge_runtime_config_status_json().expect("read first runtime status"),
        )
        .expect("decode first runtime status");
        assert_eq!(first["active_trust_weight"], 0.41);
        assert_eq!(first["saved_revision"], first["active_revision"]);

        let mut typed = get_bridge_config();
        typed.trust_weight = 0.77;
        assert_eq!(typed.explicit_memory_token_cap, 777);
        assert!(typed.conversation_memory_learning_enabled);
        typed.explicit_memory_token_cap = 999;
        save_bridge_config(typed).expect("typed configuration route should save");
        let saved_json: serde_json::Value =
            serde_json::from_str(&get_bridge_config_json().expect("read typed configuration save"))
                .expect("decode typed configuration JSON");
        assert_eq!(saved_json["explicit_memory_token_cap"], 999);
        assert_eq!(saved_json["conversation_memory_learning_enabled"], true);
        let second: serde_json::Value = serde_json::from_str(
            &get_bridge_runtime_config_status_json().expect("read second runtime status"),
        )
        .expect("decode second runtime status");
        assert_eq!(second["active_trust_weight"], 0.77);
        assert_eq!(second["saved_trust_weight"], 0.77);
        assert_eq!(second["saved_revision"], second["active_revision"]);
    }

    #[test]
    fn debug_export_is_session_bound_and_failed_writes_preserve_retry_data() {
        let root = std::env::temp_dir().join(format!(
            "piertanova-c03-debug-{}-{}",
            std::process::id(),
            crate::chat::allocate_stream_id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let bad_path = root.join("missing").join("debug.md");
        let retry_path = root.join("retry.md");
        let b_path = root.join("b.md");

        let a_stream = crate::chat::allocate_stream_id();
        crate::chat::begin_debug_snapshot(a_stream, "session-a");
        crate::chat::record_debug_content(a_stream, "A diagnostic");
        let b_stream = crate::chat::allocate_stream_id();
        crate::chat::begin_debug_snapshot(b_stream, "session-b");
        crate::chat::record_debug_content(b_stream, "B diagnostic");

        assert!(export_bridge_debug_log_to_target("session-a", Some(&bad_path)).is_err());
        let a_export = export_bridge_debug_log_to_target("session-a", Some(&retry_path)).unwrap();
        let a_content = std::fs::read_to_string(a_export).unwrap();
        assert!(a_content.contains("A diagnostic"));
        assert!(!a_content.contains("B diagnostic"));

        // A successful export clears only A; B remains available for its own
        // later export, proving the route does not retain a latest-global slot.
        let b_export = export_bridge_debug_log_to_target("session-b", Some(&b_path)).unwrap();
        assert!(std::fs::read_to_string(b_export)
            .unwrap()
            .contains("B diagnostic"));
        assert!(matches!(
            crate::chat::active_debug_snapshot("session-a"),
            piertanova_core::debug::DebugSnapshotLookup::Unavailable { .. }
        ));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn bridge_tool_events_preserve_distinct_ids_and_reverse_completion() {
        let evidence: piertanova_memory::SourceEvidence = serde_json::from_value(serde_json::json!({
            "source_id":"https://fixture.example/evidence", "url":"https://fixture.example/evidence",
            "title":"Direct evidence", "snippet":"A supported claim", "domain":"fixture.example", "provider":"private",
            "relevance_score":1.0, "rank_score":1.0, "domain_prior_score":5.0, "legacy_rating_count":0,
            "domain_preference":null, "preference_available":true
        })).unwrap();
        let started_a = bridge_event(StreamEvent::ToolStarted {
            tool_call_id: "call-a".to_string(),
            tool_name: "read_file".to_string(),
            arguments: serde_json::json!({"path": "a.txt"}),
        });
        let started_b = bridge_event(StreamEvent::ToolStarted {
            tool_call_id: "call-b".to_string(),
            tool_name: "read_file".to_string(),
            arguments: serde_json::json!({"path": "b.txt"}),
        });
        let finished_b = bridge_event(StreamEvent::ToolFinished {
            tool_call_id: "call-b".to_string(),
            tool_name: "read_file".to_string(),
            output: "b output".to_string(),
            success: true,
            sources: vec![evidence.clone()],
        });
        let finished_a = bridge_event(StreamEvent::ToolFinished {
            tool_call_id: "call-a".to_string(),
            tool_name: "read_file".to_string(),
            output: "a output".to_string(),
            success: true,
            sources: Vec::new(),
        });

        assert_eq!(started_a.request_id.as_deref(), Some("call-a"));
        assert_eq!(started_b.request_id.as_deref(), Some("call-b"));
        assert_eq!(finished_b.request_id.as_deref(), Some("call-b"));
        assert_eq!(finished_b.output.as_deref(), Some("b output"));
        let received: Vec<piertanova_memory::SourceEvidence> =
            serde_json::from_str(finished_b.sources_json.as_deref().unwrap()).unwrap();
        assert_eq!(received, vec![evidence]);
        assert_eq!(finished_a.request_id.as_deref(), Some("call-a"));
        assert_eq!(finished_a.output.as_deref(), Some("a output"));
        assert_eq!(finished_a.sources_json.as_deref(), Some("[]"));
    }

    #[test]
    fn source_links_validate_before_an_os_handoff() {
        assert!(validated_source_url("https://docs.example/path?q=evidence").is_ok());
        for input in [
            "file:///C:/secret.txt",
            "javascript:alert(1)",
            "https://user:secret@example.com",
            "https://example.com\n--argument",
            "https://",
        ] {
            assert!(
                validated_source_url(input).is_err(),
                "accepted unsafe source URL {input:?}"
            );
        }
    }

    #[test]
    fn persisted_debug_export_contains_identity_bound_session_and_live_records() {
        let session_id = format!("c03-persisted-{}", crate::chat::allocate_stream_id());
        let store = crate::chat::get_runtime_services()
            .expect("private test runtime should initialize")
            .metadata_store();
        store
            .create_session(&session_id, None, "C03 persisted identity")
            .expect("create private persisted session");
        store
            .add_session_message(&piertanova_memory::MessageRecord {
                id: format!("{session_id}-assistant"),
                session_id: session_id.clone(),
                parent_message_id: None,
                role: "assistant".to_string(),
                content: Some(String::new()),
                name: None,
                tool_call_id: None,
                tool_calls_json: Some(
                    serde_json::json!([
                        {"id": "call-a", "type": "function", "function": {"name": "read_file", "arguments": r#"{"path":"a.txt"}"#}},
                        {"id": "call-b", "type": "function", "function": {"name": "read_file", "arguments": r#"{"path":"b.txt"}"#}}
                    ])
                    .to_string(),
                ),
                sources_json: None,
                token_count: 1,
                created_at: 1,
            })
            .expect("persist tool-call envelope");

        let stream_id = crate::chat::allocate_stream_id();
        crate::chat::begin_debug_snapshot(stream_id, &session_id);
        crate::chat::record_debug_tool(
            stream_id,
            "call-a",
            "read_file",
            &serde_json::json!({"path": "a.txt"}),
            None,
        );
        crate::chat::record_debug_tool(
            stream_id,
            "call-b",
            "read_file",
            &serde_json::json!({"path": "b.txt"}),
            None,
        );
        crate::chat::record_debug_tool(
            stream_id,
            "call-b",
            "read_file",
            &serde_json::Value::Null,
            Some("b output"),
        );
        crate::chat::record_debug_tool(
            stream_id,
            "call-a",
            "read_file",
            &serde_json::Value::Null,
            Some("a output"),
        );

        let root = std::env::temp_dir().join(format!(
            "piertanova-c03-persisted-export-{}",
            crate::chat::allocate_stream_id()
        ));
        std::fs::create_dir_all(&root).expect("create private export root");
        let path = root.join("debug.md");
        let exported = export_bridge_debug_log_to_target(&session_id, Some(&path))
            .expect("persisted debug export should succeed");
        let content = std::fs::read_to_string(exported).expect("read private export");
        assert!(content.contains("call-a"));
        assert!(content.contains("call-b"));
        assert!(content.contains("a.txt"));
        assert!(content.contains("b.txt"));
        assert!(content.contains("a output"));
        assert!(content.contains("b output"));
        assert!(matches!(
            crate::chat::active_debug_snapshot(&session_id),
            piertanova_core::debug::DebugSnapshotLookup::Unavailable { .. }
        ));

        store
            .delete_session(&session_id)
            .expect("remove private session");
        std::fs::remove_dir_all(root).expect("remove private export root");
    }

    #[test]
    fn scheduled_task_history_bridge_returns_latest_bounded_records_in_order() {
        use piertanova_memory::metadata::{
            ScheduledTaskRecord, ScheduledTaskRunRecord, MAX_SCHEDULED_RUN_HISTORY,
        };

        let root = std::env::temp_dir().join(format!(
            "piertanova-u04-run-history-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root).expect("create private history database root");
        let database = root.join("piertanova.db");
        let store = piertanova_memory::MetadataStore::open(&database)
            .expect("open private history database");
        store
            .add_scheduled_task(&ScheduledTaskRecord {
                id: "private-history-task".to_string(),
                task_type: "agent_prompt".to_string(),
                schedule_type: "interval".to_string(),
                schedule_expr: "60".to_string(),
                next_run_at: 1,
                payload: "private fixture".to_string(),
                description: "Private fixture".to_string(),
                enabled: true,
                created_at: 1,
                last_run_at: None,
                last_status: None,
                run_count: 0,
                max_runs: None,
                permission_policy: "bounded_local_reads".to_string(),
            })
            .expect("create private scheduled task");
        drop(store);

        // Imported histories can exceed normal runtime retention. Seed more
        // rows than the public history limit to exercise the bridge response.
        let mut connection = rusqlite::Connection::open(&database)
            .expect("open private database for oversized imported fixture");
        let transaction = connection.transaction().expect("start fixture transaction");
        let total = MAX_SCHEDULED_RUN_HISTORY + 5;
        for occurrence in 0..total {
            transaction
                .execute(
                    "INSERT INTO scheduled_task_runs
                        (run_id, task_id, occurrence_at, task_revision, owner_id, attempt,
                         claimed_at, started_at, finished_at, status, result, transcript_ref,
                         error, result_truncated)
                     VALUES (?1, ?2, ?3, 1, 'private-owner', 1, ?3, ?3, ?3,
                             'success', ?4, NULL, NULL, 0)",
                    rusqlite::params![
                        format!("imported-{occurrence:03}"),
                        "private-history-task",
                        occurrence as i64,
                        format!("result-{occurrence:03}")
                    ],
                )
                .expect("seed imported history row");
        }
        transaction.commit().expect("commit private fixture rows");
        drop(connection);

        let store = piertanova_memory::MetadataStore::open(&database)
            .expect("reopen private history database");
        let json = scheduled_task_run_history_json(&store, "private-history-task")
            .expect("serialize bounded history route result");
        let runs: Vec<ScheduledTaskRunRecord> =
            serde_json::from_str(&json).expect("decode bridge history result");

        assert_eq!(runs.len(), MAX_SCHEDULED_RUN_HISTORY);
        assert_eq!(runs.first().unwrap().occurrence_at, 5);
        assert_eq!(
            runs.last().unwrap().occurrence_at,
            MAX_SCHEDULED_RUN_HISTORY as u64 + 4
        );
        assert!(runs.windows(2).all(|pair| {
            (pair[0].occurrence_at, &pair[0].run_id) < (pair[1].occurrence_at, &pair[1].run_id)
        }));

        drop(store);
        std::fs::remove_dir_all(root).expect("remove private history fixture");
    }

    async fn wait_for_backup_operation(operation_id: u64) -> crate::export::BackupOperationStatus {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let status = crate::export::get_full_backup_operation_status(operation_id)
                .expect("operation status should remain queryable");
            if matches!(
                status.phase,
                crate::export::BackupOperationPhase::Completed
                    | crate::export::BackupOperationPhase::Failed
                    | crate::export::BackupOperationPhase::CommittedNeedsRefresh
            ) {
                return status;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "backup operation timed out"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn backup_file_bridge_validates_and_restores_only_the_private_test_profile() {
        const TEST_NAME: &str = "bridge::tests::backup_file_bridge_validates_and_restores_only_the_private_test_profile";
        if !crate::test_support::in_isolated_process_without_inherited_data_root(TEST_NAME) {
            return;
        }

        let private_root =
            std::env::temp_dir().join(format!("piertanova-api-tests-{}", std::process::id()));
        std::fs::create_dir_all(&private_root).expect("create private test root");
        let backup_path = private_root.join("m05-restore.json");
        let original = crate::chat::create_session(Some("portable backup source".into()))
            .expect("create private source session");
        crate::export::export_full_backup_to_file(Some(&backup_path))
            .expect("export private source database");
        crate::chat::create_session(Some("temporary session".into()))
            .expect("create private row that restore will remove");

        let validation_id = serde_json::from_str::<u64>(
            &validate_bridge_full_backup_file(backup_path.to_string_lossy().into_owned())
                .await
                .expect("start private backup validation"),
        )
        .expect("decode validation operation ID");
        let validation = wait_for_backup_operation(validation_id).await;
        assert_eq!(
            validation.kind,
            crate::export::BackupOperationKind::Validate
        );
        assert_eq!(
            validation.phase,
            crate::export::BackupOperationPhase::Completed
        );
        let validation_result: serde_json::Value = serde_json::from_str(
            validation
                .result_json
                .as_deref()
                .expect("validation result"),
        )
        .expect("decode validation report");
        assert_eq!(validation_result["session_count"], 1);

        let declined_id = serde_json::from_str::<u64>(
            &restore_bridge_full_backup_file(
                backup_path.to_string_lossy().into_owned(),
                "delete".into(),
            )
            .await
            .expect("start restore confirmation regression"),
        )
        .expect("decode declined restore operation ID");
        let declined = wait_for_backup_operation(declined_id).await;
        assert_eq!(declined.phase, crate::export::BackupOperationPhase::Failed);
        assert!(declined
            .error_message
            .as_deref()
            .unwrap_or_default()
            .contains("exactly match DELETE"));
        assert_eq!(crate::chat::list_sessions().unwrap().len(), 2);
        assert_eq!(
            crate::export::get_full_backup_operation_status(validation_id)
                .unwrap()
                .phase,
            crate::export::BackupOperationPhase::Completed
        );

        let restore_id = serde_json::from_str::<u64>(
            &restore_bridge_full_backup_file(
                backup_path.to_string_lossy().into_owned(),
                "DELETE".into(),
            )
            .await
            .expect("start confirmed private restore"),
        )
        .expect("decode restore operation ID");
        let restored = wait_for_backup_operation(restore_id).await;
        assert_eq!(restored.kind, crate::export::BackupOperationKind::Restore);
        assert_eq!(
            restored.phase,
            crate::export::BackupOperationPhase::Completed
        );
        let report: serde_json::Value =
            serde_json::from_str(restored.result_json.as_deref().expect("restore report"))
                .expect("decode restore report");
        assert_eq!(report["session_count"], 1);
        assert_eq!(report["disabled_task_count"], 0);
        let sessions = crate::chat::list_sessions().expect("read restored live context owner");
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, original.id);
        assert_eq!(
            crate::export::get_full_backup_operation_status(declined_id)
                .unwrap()
                .phase,
            crate::export::BackupOperationPhase::Failed
        );
    }
}
