//! FFI-safe facade for the Flutter application.
//!
//! This module deliberately contains only primitive DTOs and orchestration
//! adapters. The inference, context, tools, permissions, and cancellation
//! implementation remains in the Rust API/core crates.

use crate::chat::{self, EventEmitter, StreamEvent};
use anyhow::Result;
use flutter_rust_bridge::frb;
use piertanova_core::config::PiertanovaConfig;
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
    pub vram_allocated_mb: u64,
    pub context_tokens_used: u64,
    pub is_summarizing: bool,
    pub safe_limit_tokens: u64,
    pub is_sleeping: bool,
}

#[derive(Debug, Clone)]
pub struct BridgeVramSnapshot {
    pub total_mb: u64,
    pub used_mb: u64,
    pub free_mb: u64,
    pub external_used_mb: u64,
    pub llama_server_used_mb: u64,
    pub gpu_utilization_pct: u64,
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
            tool_name,
            arguments,
        } => {
            result.kind = "toolStarted".into();
            result.tool_name = Some(tool_name);
            result.arguments_json = json_string(&arguments);
        }
        StreamEvent::ToolFinished {
            tool_name,
            output,
            success,
        } => {
            result.kind = "toolFinished".into();
            result.tool_name = Some(tool_name);
            result.output = Some(output);
            result.success = Some(success);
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

/// Query live Rust-owned model and daemon state for the GUI.
pub async fn get_bridge_system_status() -> BridgeSystemStatus {
    let config = crate::settings::get_config();
    let is_sleeping = crate::system::is_daemon_sleeping();
    let health_url = format!(
        "http://{}:{}/health",
        config.server_host, config.server_port
    );
    let is_model_loaded = if is_sleeping {
        false
    } else {
        match reqwest::Client::builder()
            .timeout(std::time::Duration::from_millis(750))
            .build()
        {
            Ok(client) => client
                .get(health_url)
                .send()
                .await
                .map(|response| response.status().is_success())
                .unwrap_or(false),
            Err(_) => false,
        }
    };
    let status = crate::system::get_system_status();

    BridgeSystemStatus {
        is_model_loaded,
        active_streams_count: status.active_streams_count as u64,
        vram_allocated_mb: if is_model_loaded {
            status.vram_allocated_mb as u64
        } else {
            0
        },
        context_tokens_used: status.context_tokens_used as u64,
        is_summarizing: status.is_summarizing,
        safe_limit_tokens: status.safe_limit_tokens as u64,
        is_sleeping,
    }
}

/// Query live GPU VRAM telemetry from the Rust daemon monitor.
#[frb(sync)]
pub fn get_bridge_vram_snapshot() -> BridgeVramSnapshot {
    let snapshot = crate::system::get_vram_snapshot();
    BridgeVramSnapshot {
        total_mb: snapshot.total_mb,
        used_mb: snapshot.used_mb,
        free_mb: snapshot.free_mb,
        external_used_mb: snapshot.external_used_mb,
        llama_server_used_mb: snapshot.llama_server_used_mb,
        gpu_utilization_pct: snapshot.gpu_utilization_pct as u64,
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
    if options.enable_internet.is_some() {
        config.internet_enabled = options.enable_internet.unwrap_or(false);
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
    pub temperature: f32,
    pub system_prompt: String,
    pub data_dir: String,
    pub max_tokens: u64,
    pub max_tool_turns: u64,
    pub require_tool_confirmation: bool,
    pub safe_mode: bool,
    pub rag_enabled: bool,
    pub internet_enabled: bool,
    pub debug_mode: bool,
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
            temperature: config.temperature,
            system_prompt: config.system_prompt,
            data_dir: config.data_dir.display().to_string(),
            max_tokens: config.max_tokens as u64,
            max_tool_turns: config.max_tool_turns as u64,
            require_tool_confirmation: config.require_tool_confirmation,
            safe_mode: config.safe_mode,
            rag_enabled: config.rag_enabled,
            internet_enabled: config.internet_enabled,
            debug_mode: config.debug_mode,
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
        config.temperature = self.temperature;
        config.system_prompt = self.system_prompt;
        config.data_dir = self.data_dir.into();
        config.max_tokens = self.max_tokens as usize;
        config.max_tool_turns = self.max_tool_turns as usize;
        config.require_tool_confirmation = self.require_tool_confirmation;
        config.safe_mode = self.safe_mode;
        config.rag_enabled = self.rag_enabled;
        config.internet_enabled = self.internet_enabled;
        config.debug_mode = self.debug_mode;
        config
    }
}

/// Persist the FFI-safe configuration through the Rust settings layer.
pub fn save_bridge_config(config: BridgeConfig) -> Result<()> {
    crate::settings::save_config(config.into_config())
}
