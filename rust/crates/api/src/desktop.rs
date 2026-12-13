//! Typed operations for the native desktop frontend.
//!
//! The GPUI frontend calls these functions directly; there is no FFI bridge.
//! Everything here is orchestration over the Rust-owned services (inference,
//! storage, policy, lifecycle). The UI crate only renders state and forwards
//! user intent, so any rule that decides *what happens* lives in this module.

use crate::chat::{self, EventEmitter, StreamEvent};
use anyhow::{bail, Result};
use pivon_core::config::PivonConfig;
pub use pivon_core::thinking::{ThinkingMode, ThinkingTier};
use pivon_memory::metadata::ScheduledTaskRunRecord;
use pivon_memory::ScheduledTaskRecord;
use pivon_tools::ToolExecutionPolicy;
pub use pivon_tools::{shell_sandbox_status, ShellSandboxStatus};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Runtime status
// ---------------------------------------------------------------------------

/// Model, context and daemon state shown by the frontend.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusOverview {
    pub is_model_loaded: bool,
    pub is_sleeping: bool,
    pub active_streams: usize,
    pub vram_allocated_mb: Option<usize>,
    pub context_tokens_used: usize,
    pub safe_limit_tokens: usize,
    pub is_summarizing: bool,
    pub lifecycle_state: String,
    pub lifecycle_error: Option<String>,
    pub active_inference_leases: usize,
    pub storage_error: Option<String>,
}

/// Read runtime status without triggering process registration or discovery.
/// Process registration runs explicitly on startup (`preload_model`) and
/// lifecycle actions (`trigger_sleep` / `trigger_wake`).
pub async fn status_overview() -> StatusOverview {
    let status = crate::system::get_system_status();
    StatusOverview {
        is_model_loaded: status.is_model_loaded,
        is_sleeping: crate::system::is_daemon_sleeping(),
        active_streams: status.active_streams_count,
        vram_allocated_mb: status.vram_allocated_mb,
        context_tokens_used: status.context_tokens_used,
        safe_limit_tokens: status.safe_limit_tokens,
        is_summarizing: status.is_summarizing,
        lifecycle_state: status.lifecycle_state,
        lifecycle_error: status.lifecycle_error,
        active_inference_leases: status.active_inference_leases,
        storage_error: status.storage_error,
    }
}

/// Outcome of a sleep/wake toggle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SleepToggle {
    pub elapsed_ms: u64,
    pub sleeping: bool,
}

impl SleepToggle {
    /// User-facing summary; shutdown time is not a VRAM-release claim.
    pub fn message(&self) -> String {
        if self.sleeping {
            format!("Model unloaded in {} ms", self.elapsed_ms)
        } else {
            format!("Model resumed in {} ms", self.elapsed_ms)
        }
    }
}

fn has_configured_mcp_servers(config: &PivonConfig) -> bool {
    // External (user-configured) MCP servers.
    let path = pivon_core::mcp::configured_mcp_path(config);
    if path.exists() {
        match pivon_mcp_client::McpServersConfig::load(&path) {
            Ok(servers) => {
                if !servers.mcp_servers.is_empty() {
                    return true;
                }
            }
            // An unparseable MCP config still means the real turn may offer
            // MCP tools; skip the native-only prewarm rather than risk a
            // mismatched tool-schema KV prefix.
            Err(_) => return true,
        }
    }
    // Curated MCP servers that are installed and enabled.
    match pivon_core::mcp_catalog::list_catalog_entries(config) {
        Ok(entries) => entries.iter().any(|entry| entry.enabled),
        Err(_) => false,
    }
}

fn prewarm_tools_schema(config: &PivonConfig) -> Option<Value> {
    // A native-only tool schema would mismatch the KV prefix of a real
    // turn with MCP tools or cue-based routing, so warm the system prompt only.
    if has_configured_mcp_servers(config)
        || config.extra_enabled(pivon_core::extras::Module::EnTrToolRouting)
    {
        return None;
    }
    let coordinator = crate::chat::get_runtime_coordinator().ok()?;
    let runtime = coordinator.services();
    let mut dispatcher =
        pivon_core::tool_dispatch::ToolDispatcher::with_policy(ToolExecutionPolicy::current());
    dispatcher.register_all(runtime.native_tools_for_scope(None, None, None));
    if dispatcher.is_empty() {
        return None;
    }
    let defs = if config.tool_routing {
        let route = pivon_core::routing::route_tools(&[], &dispatcher.list_tools());
        dispatcher.openai_tools_definitions_in_order(&route.ordered_tools)
    } else {
        dispatcher.openai_tools_definitions()
    };
    defs.as_array()
        .is_some_and(|items| !items.is_empty())
        .then_some(defs)
}

fn spawn_kv_prewarm(config: &PivonConfig) {
    let tools = prewarm_tools_schema(config);
    pivon_core::engine::InferenceEngine::spawn_prefix_prewarm(config.clone(), tools);
}

async fn run_with_onnx_preload<T>(fut: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    let onnx_config = crate::settings::get_config();
    let onnx_task = tokio::task::spawn_blocking(move || {
        pivon_core::minilm::preload_embedders(&onnx_config);
    });
    let result = fut.await;
    let _ = onnx_task.await;
    let value = result?;
    let current = crate::settings::get_config();
    spawn_kv_prewarm(&current);
    Ok(value)
}

/// Load the chat model and ONNX MiniLM embedder now instead of on the first
/// message: the app calls this at launch so the last used model is ready when
/// the user types, then kicks off a cancellable background KV prefix prewarm.
/// Does nothing when an engine is already up.
pub async fn preload_model() -> Result<()> {
    run_with_onnx_preload(async {
        let _ = crate::system::ensure_server_registered().await;
        if crate::system::is_daemon_sleeping() {
            crate::system::trigger_wake().await.map(|_| ())
        } else {
            Ok(())
        }
    })
    .await
}

/// Make `requested` (a quick change of the chat model) the saved config and
/// load its model. When that model cannot start (too little free memory, a
/// broken file), the previous model is saved and loaded again so chat keeps
/// working, and the error says so.
pub async fn switch_model(baseline: &PivonConfig, requested: &PivonConfig) -> Result<PivonConfig> {
    let latest = crate::settings::get_config();
    let saved = merge_config_changes(baseline, requested, &latest)?;
    // Skip eager Loop Head reconciliation. This operation owns the load and
    // must also roll back if the config was saved but runtime apply failed.
    let error = match save_config_and_apply(saved.clone()) {
        Ok(()) => {
            // Reclaim the current model's memory before planning its replacement.
            if baseline.model_file != requested.model_file
                || baseline.model_path != requested.model_path
                || baseline.engine.kind != requested.engine.kind
            {
                let _ = pivon_core::process::ProcessRegistry::global()
                    .unload_server()
                    .await;
            }
            match load_model().await {
                Ok(()) => return Ok(saved),
                Err(error) => error,
            }
        }
        Err(error) => {
            if !config_is_saved(&saved) {
                return Err(error);
            }
            error
        }
    };
    let mut restore = saved.clone();
    restore.model_file = baseline.model_file.clone();
    restore.model_path = baseline.model_path.clone();
    restore.engine = baseline.engine.clone();
    restore.loop_heads = baseline.loop_heads.clone();
    let latest = crate::settings::get_config();
    let rollback = merge_config_changes(&saved, &restore, &latest).and_then(save_config_and_apply);
    if let Err(rollback) = rollback {
        bail!("{error:#} Restoring the previous model settings failed: {rollback:#}");
    }
    let kept = std::path::Path::new(&baseline.model_file)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    match load_model().await {
        Ok(()) => Err(anyhow::anyhow!("{error:#} Kept {kept}.")),
        Err(second) => Err(anyhow::anyhow!(
            "{error:#} {kept} did not start again either: {second:#}"
        )),
    }
}

/// Load the configured chat model now, replacing a running engine that
/// serves another one (after the user picks a model), or waking it.
pub async fn load_model() -> Result<()> {
    let config = crate::settings::get_config();
    run_with_onnx_preload(async {
        if crate::system::is_daemon_sleeping() {
            crate::system::trigger_wake().await.map(|_| ())
        } else {
            pivon_core::engine::InferenceEngine::load(&config)
                .await
                .map(|_| ())
        }
    })
    .await
}

/// Unload the model when awake, load it when sleeping, then report the
/// observed state.
pub async fn toggle_sleep() -> Result<SleepToggle> {
    let elapsed_ms = if crate::system::is_daemon_sleeping() {
        run_with_onnx_preload(crate::system::trigger_wake()).await?
    } else {
        crate::system::trigger_sleep().await?
    };
    Ok(SleepToggle {
        elapsed_ms,
        sleeping: status_overview().await.is_sleeping,
    })
}

// ---------------------------------------------------------------------------
// Chat
// ---------------------------------------------------------------------------

/// Per-request overrides chosen in the frontend's quick toggles.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChatOptions {
    /// Send this draft without native or MCP tools. Never persisted.
    pub answer_only: bool,
    pub thinking_mode: Option<ThinkingMode>,
    pub thinking_level: Option<u8>,
    pub enable_internet: Option<bool>,
    pub loop_depth: Option<pivon_core::loop_heads::LoopDepth>,
}

impl ChatOptions {
    /// Options that mirror the saved quick settings.
    pub fn from_config(config: &PivonConfig) -> Self {
        Self {
            answer_only: false,
            thinking_mode: Some(config.thinking_mode()),
            thinking_level: Some(config.thinking_level),
            enable_internet: Some(config.internet_enabled),
            loop_depth: Some(config.loop_head_config().depth),
        }
    }
}

/// Saved configuration with the request overrides applied. Changing the
/// internet switch also updates the shared network policy immediately.
pub fn effective_config(options: &ChatOptions) -> PivonConfig {
    let mut config = crate::settings::get_config();
    if let Some(mode) = options.thinking_mode {
        config.set_thinking_mode(mode);
    }
    if let Some(thinking_level) = options.thinking_level {
        config.thinking_level = thinking_level.clamp(1, 3);
    }
    if let Some(depth) = options.loop_depth {
        let model_file = config.model_file.clone();
        let mut selection = config.loop_head_config();
        selection.depth = depth;
        config.set_loop_head_config(&model_file, selection);
    }
    pivon_tools::page_reader::set_enabled(config.search_page_reading);
    if let Some(enable_internet) = options.enable_internet {
        config.internet_enabled = enable_internet;
        ToolExecutionPolicy::set_current_internet_enabled(enable_internet);
    }
    config
}

/// Run one chat request and deliver structured events. Allocate `stream_id`
/// with [`chat::allocate_stream_id`] first so cancellation targets exactly
/// this request.
pub async fn start_chat<F>(
    stream_id: u64,
    message: String,
    attachments: Vec<pivon_core::attachments::MessageAttachment>,
    referenced_files: Vec<PathBuf>,
    session_id: Option<String>,
    options: ChatOptions,
    on_event: F,
) -> Result<String>
where
    F: FnMut(StreamEvent) + Send + 'static,
{
    let emitter: EventEmitter = Arc::new(Mutex::new(Box::new(on_event)));
    chat::send_message_stream_to_emitter(
        stream_id,
        message,
        attachments,
        referenced_files,
        session_id,
        Some(options),
        emitter,
    )
    .await
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

/// Save configuration and apply the daemon-owned parts (sleep, scheduling).
pub fn save_config_and_apply(config: PivonConfig) -> Result<()> {
    crate::settings::save_config(config.clone())?;
    crate::system::apply_daemon_config(&config)
}

fn config_is_saved(candidate: &PivonConfig) -> bool {
    let persisted = crate::settings::get_config();
    match (
        serde_json::to_value(persisted),
        serde_json::to_value(candidate),
    ) {
        (Ok(persisted), Ok(candidate)) => persisted == candidate,
        _ => false,
    }
}

/// Save configuration, apply it, and reconcile the managed search service and
/// Loop Head server when relevant settings changed. Search failures never undo a
/// saved policy.
pub async fn save_config_reconciling(config: PivonConfig) -> Result<()> {
    let previous = crate::settings::get_config();
    let internet_was_enabled = previous.internet_enabled;
    let internet_now = config.internet_enabled;
    save_config_and_apply(config)?;
    let saved = crate::settings::get_config();
    if internet_was_enabled != internet_now {
        let status = pivon_core::searxng::reconcile_managed_searxng(&saved).await;
        if status.state.as_str() == "failed" {
            tracing::warn!(detail = ?status.detail, "managed SearXNG reconciliation failed");
        }
    }
    reconcile_loop_head_server(&previous, &saved).await?;
    Ok(())
}

/// Transparently restart the managed oMLX / `mlx_loop_server` backend when
/// toggling a Loop Head between `Off` and active (or changing the active
/// Loop Head ID, model, or engine) while a model is loaded.
async fn reconcile_loop_head_server(previous: &PivonConfig, current: &PivonConfig) -> Result<()> {
    let omlx = pivon_core::engines::EngineKind::Omlx;
    if current.engine.kind != omlx && previous.engine.kind != omlx {
        return Ok(());
    }
    let was_loop_server = previous.effective_num_loops() > 1;
    let now_loop_server = current.effective_num_loops() > 1;
    let old_id = previous.loop_head_config().loop_head_id;
    let new_id = current.loop_head_config().loop_head_id;
    let model_or_engine_changed = previous.model_file != current.model_file
        || previous.model_path != current.model_path
        || previous.engine.kind != current.engine.kind;
    let loop_head_changed =
        was_loop_server != now_loop_server || (now_loop_server && old_id != new_id);
    if !model_or_engine_changed && !loop_head_changed {
        return Ok(());
    }
    if crate::system::is_daemon_sleeping() || !crate::system::get_system_status().is_model_loaded {
        return Ok(());
    }
    let _ = pivon_core::process::ProcessRegistry::global()
        .unload_server()
        .await;
    load_model().await
}

/// The sampling the selected model's maker ships with the weights, shown as
/// "Model default" in advanced settings. Empty when the model is missing or
/// carries no recommendation (the server's own defaults then apply).
pub fn recommended_sampling(config: &PivonConfig) -> pivon_core::sampling::SamplingSettings {
    pivon_core::model_info::inspect_model_cached(&config.resolve_model_path())
        .map(|info| info.recommended_sampling)
        .unwrap_or_default()
}

/// Merge a quick-setting change made from `baseline` onto the latest saved
/// configuration, so concurrent edits to other fields are not overwritten.
pub fn merge_config_changes(
    baseline: &PivonConfig,
    requested: &PivonConfig,
    latest: &PivonConfig,
) -> Result<PivonConfig> {
    let base = serde_json::to_value(baseline)?;
    let req = serde_json::to_value(requested)?;
    let mut merged = serde_json::to_value(latest)?;
    merge_value_changes(&base, &req, &mut merged);
    Ok(serde_json::from_value(merged)?)
}

fn merge_value_changes(base: &Value, requested: &Value, merged: &mut Value) {
    match (base, requested) {
        (Value::Object(base), Value::Object(requested)) => {
            let Value::Object(target) = merged else {
                *merged = Value::Object(requested.clone());
                return;
            };
            for key in base.keys() {
                if !requested.contains_key(key) {
                    target.remove(key);
                }
            }
            for (key, requested_value) in requested {
                match base.get(key) {
                    Some(base_value) if base_value == requested_value => {}
                    Some(base_value) => {
                        let slot = target.entry(key.clone()).or_insert(Value::Null);
                        merge_value_changes(base_value, requested_value, slot);
                    }
                    None => {
                        target.insert(key.clone(), requested_value.clone());
                    }
                }
            }
        }
        _ if base != requested => *merged = requested.clone(),
        _ => {}
    }
}

/// Apply a quick-setting change (input bar or composer toggle).
pub async fn save_quick_config(
    baseline: &PivonConfig,
    requested: &PivonConfig,
) -> Result<PivonConfig> {
    let latest = crate::settings::get_config();
    let candidate = merge_config_changes(baseline, requested, &latest)?;
    save_config_reconciling(candidate.clone()).await?;
    Ok(candidate)
}

/// What a full settings save changed outside the config file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SettingsSaveEffects {
    pub summon_hotkey_changed: bool,
    pub autostart_changed: bool,
}

/// Save the full settings form. The OS start-up registration is updated
/// before the config file and rolled back if the save fails; the caller
/// rebinds the summon hotkey (a window-shell concern) when told it changed.
pub async fn save_settings(candidate: PivonConfig) -> Result<SettingsSaveEffects> {
    let previous = crate::settings::get_config();
    let previous_autostart = crate::system::is_autostart_enabled();
    let requested_autostart = candidate.start_with_windows;
    // Windows registry autostart registration only applies on Windows; on
    // macOS/Linux saving Settings must never fail on registry writes. The
    // config value itself is still saved below.
    let autostart_changed = cfg!(windows)
        && (requested_autostart != previous_autostart
            || candidate.start_minimized != previous.start_minimized);
    if autostart_changed {
        crate::system::set_autostart(requested_autostart, candidate.start_minimized)?;
    }
    if let Err(error) = save_config_reconciling(candidate.clone()).await {
        if config_is_saved(&candidate) {
            bail!("Settings were saved, but a runtime apply step did not finish: {error:#}");
        }
        if autostart_changed {
            if let Err(rollback) =
                crate::system::set_autostart(previous_autostart, previous.start_minimized)
            {
                bail!(
                    "Settings were not saved: {error:#}. Start-up registration rollback failed: {rollback:#}"
                );
            }
        }
        bail!("Settings were not saved: {error:#}");
    }
    Ok(SettingsSaveEffects {
        summon_hotkey_changed: candidate.hotkey_summon != previous.hotkey_summon,
        autostart_changed,
    })
}

/// Context sizes offered when experimental limits are unlocked.
pub const EXPERIMENTAL_CONTEXT_STEPS: [usize; 6] = [4096, 8192, 16384, 32768, 65536, 131072];

/// Context sizes the user may pick: the hardware-safe steps, or every step
/// when experimental limits are unlocked. Empty means safety is unknown.
pub fn context_choices(
    hardware: &crate::settings::HardwareProfile,
    allow_experimental: bool,
) -> Vec<usize> {
    if allow_experimental {
        EXPERIMENTAL_CONTEXT_STEPS.to_vec()
    } else if hardware.telemetry_available {
        hardware.safe_context_steps.clone()
    } else {
        Vec::new()
    }
}

/// Estimated graphics memory for the configured llama.cpp model at
/// `context_length`, from its file header and the tuning planner.
pub fn estimated_vram_mb(config: &PivonConfig, context_length: usize) -> Option<u64> {
    if !config.engine.kind.is_llama_server() {
        return None;
    }
    let machine = pivon_core::hardware::machine_facts_recent();
    pivon_core::tuning::plan_for_config_with(config, &machine, context_length as u64)
        .ok()
        .map(|plan| plan.device_mb)
}

pub use pivon_core::hardware::MachineFacts;
pub use pivon_core::tuning::{FitClass, KvCacheType, LaunchPlan, Strategy};

/// How the configured chat model would run right now. `None` for engines
/// Pivon does not tune (oMLX, external servers).
fn launch_plan(config: &PivonConfig, machine: &MachineFacts) -> Option<Result<LaunchPlan, String>> {
    config.engine.kind.is_llama_server().then(|| {
        pivon_core::tuning::plan_for_config_with(config, machine, config.context_length as u64)
    })
}

/// One-line description of the configured chat model from its own header.
fn model_summary(config: &PivonConfig) -> Option<String> {
    pivon_core::model_info::inspect_model_cached(&config.resolve_model_path())
        .ok()
        .map(|model| model.summary())
}

/// GGUF files in the configured model folder, sorted by name.
pub fn scan_models() -> Result<Vec<String>> {
    let config = crate::settings::get_config();
    let model_dir = config.resolve_path(&config.model_path);
    let mut models = Vec::new();
    if model_dir.exists() {
        for entry in std::fs::read_dir(model_dir)? {
            let path = entry?.path();
            if !path.is_file() {
                continue;
            }
            if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                if name.to_ascii_lowercase().ends_with(".gguf") {
                    models.push(name.to_string());
                }
            }
        }
    }
    models.sort();
    Ok(models)
}

// ---------------------------------------------------------------------------
// Boot and quit
// ---------------------------------------------------------------------------

/// Start optional managed search in the background. Local chat never waits on it.
pub async fn start_managed_search() {
    let status = pivon_core::searxng::start_managed_searxng(&crate::settings::get_config()).await;
    if status.state.as_str() == "failed" {
        tracing::warn!(detail = ?status.detail, "managed SearXNG did not start");
    }
}

/// Stop every Rust-owned service: downloads, search, daemon, runtime.
pub async fn shutdown_runtime() -> Result<()> {
    crate::setup::cancel_active_model_downloads().await;
    crate::engine_setup::cancel_active_installs();
    let searxng_shutdown = pivon_core::searxng::stop_managed_searxng().await;
    // Awaits the daemon's watchdog/scheduler handles (bounded) via stop_async.
    crate::system::stop_daemon_async().await?;
    chat::shutdown_runtime().await?;
    searxng_shutdown?;
    Ok(())
}

static SHUTDOWN_COMPLETED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Unload a loaded model (or one still loading), verify it left memory, then
/// stop all services. On error the app must stay open so the user is not left
/// with a stray server.
pub async fn shutdown_for_quit() -> Result<()> {
    let lifecycle = pivon_core::process::ProcessRegistry::global().lifecycle_state();
    if status_overview().await.is_model_loaded
        || matches!(lifecycle, pivon_core::process::LifecycleState::Loading)
    {
        crate::system::trigger_sleep().await?;
        let after = status_overview().await;
        if after.is_model_loaded && !after.is_sleeping {
            bail!("the model is still loaded after the unload request");
        }
    }
    shutdown_runtime().await?;
    SHUTDOWN_COMPLETED.store(true, std::sync::atomic::Ordering::SeqCst);
    Ok(())
}

enum SignalShutdownPhase {
    NotStarted,
    InProgress,
    Finished(Option<String>),
}

/// Shared outcome of the one signal-driven teardown. Concurrent callers
/// either lead the teardown, wait for the leader, or replay its stored
/// result; the phase lock is only ever held for the transition itself,
/// never across the teardown await.
struct SignalShutdownState {
    phase: Mutex<SignalShutdownPhase>,
    finished: tokio::sync::Notify,
}

struct SignalShutdownLeaderGuard<'a> {
    state: &'a SignalShutdownState,
    committed: bool,
}

impl Drop for SignalShutdownLeaderGuard<'_> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        // The leader future was cancelled (for example by a caller-side
        // timeout) before publishing an outcome: reopen the claim so a
        // later caller can retry instead of waiting forever.
        let mut phase = self.state.lock_phase();
        if matches!(*phase, SignalShutdownPhase::InProgress) {
            *phase = SignalShutdownPhase::NotStarted;
        }
        drop(phase);
        self.state.finished.notify_waiters();
    }
}

impl SignalShutdownState {
    fn new() -> Self {
        Self {
            phase: Mutex::new(SignalShutdownPhase::NotStarted),
            finished: tokio::sync::Notify::new(),
        }
    }

    fn lock_phase(&self) -> std::sync::MutexGuard<'_, SignalShutdownPhase> {
        self.phase.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    async fn run_once<F, Fut>(&self, teardown: F) -> Result<()>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<()>>,
    {
        let mut teardown = Some(teardown);
        loop {
            let notified = self.finished.notified();
            tokio::pin!(notified);
            let _ = notified.as_mut().enable();
            let leader = {
                let mut phase = self.lock_phase();
                match &*phase {
                    SignalShutdownPhase::Finished(error) => {
                        return match error.clone() {
                            None => Ok(()),
                            Some(message) => bail!("{message}"),
                        };
                    }
                    SignalShutdownPhase::InProgress => None,
                    SignalShutdownPhase::NotStarted => {
                        *phase = SignalShutdownPhase::InProgress;
                        Some(SignalShutdownLeaderGuard {
                            state: self,
                            committed: false,
                        })
                    }
                }
            };
            match leader {
                None => {
                    notified.await;
                }
                Some(mut leader) => {
                    let teardown = teardown.take().expect("teardown runs at most once");
                    let result = teardown().await;
                    let message = result
                        .as_ref()
                        .err()
                        .map(|error| format!("{error:#}"));
                    *self.lock_phase() = SignalShutdownPhase::Finished(message);
                    self.finished.notify_waiters();
                    leader.committed = true;
                    return result;
                }
            }
        }
    }
}

fn signal_shutdown_state() -> &'static SignalShutdownState {
    static STATE: OnceLock<SignalShutdownState> = OnceLock::new();
    STATE.get_or_init(SignalShutdownState::new)
}

/// Stop everything when the process is told to end from outside (Ctrl-C, a
/// terminate signal, or OS quit). Nobody can be asked, so running requests are
/// cancelled first, and the model server is stopped even if a request will not
/// let go. No-ops if a graceful `shutdown_for_quit` already completed.
/// Concurrent callers share the single teardown: they wait for it and
/// observe the same outcome instead of returning success immediately.
pub async fn shutdown_for_signal() -> Result<()> {
    if SHUTDOWN_COMPLETED.load(std::sync::atomic::Ordering::SeqCst) {
        return Ok(());
    }
    let result = signal_shutdown_state()
        .run_once(|| async {
            if SHUTDOWN_COMPLETED.load(std::sync::atomic::Ordering::SeqCst) {
                return Ok(());
            }
            let services = shutdown_runtime().await;
            let registry = pivon_core::process::ProcessRegistry::global();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while registry.active_lease_count() > 0 && std::time::Instant::now() < deadline {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            if registry.active_lease_count() == 0 && registry.unload_server().await.is_ok() {
                return services;
            }
            let server = registry.get_server_process();
            let mut server = server.lock().await;
            if let Some(process) = server.as_mut() {
                process.kill().await?;
            }
            services
        })
        .await;
    if result.is_ok() {
        SHUTDOWN_COMPLETED.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    result
}

// ---------------------------------------------------------------------------
// Scheduled tasks
// ---------------------------------------------------------------------------

/// A scheduled task with its latest run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledTaskView {
    pub task: ScheduledTaskRecord,
    pub last_run: Option<ScheduledTaskRunRecord>,
}

/// What a scheduled task is doing now, for display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduledTaskState {
    CancellationRequested,
    Cancelled,
    Removed,
    Delayed,
    NeedsAttention,
    Completed,
    Enabled,
    Paused,
}

impl ScheduledTaskState {
    pub fn label(self) -> &'static str {
        match self {
            Self::CancellationRequested => "Cancellation requested",
            Self::Cancelled => "Cancelled",
            Self::Removed => "Removed",
            Self::Delayed => "Delayed",
            Self::NeedsAttention => "Needs attention",
            Self::Completed => "Completed",
            Self::Enabled => "Enabled",
            Self::Paused => "Paused",
        }
    }
}

impl ScheduledTaskView {
    pub fn needs_attention(&self) -> bool {
        self.last_run
            .as_ref()
            .is_some_and(|run| run.status == "needs-review" || run.error.is_some())
    }

    pub fn state(&self) -> ScheduledTaskState {
        let status = self
            .task
            .last_status
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase();
        match status.as_str() {
            "cancellation-requested" => return ScheduledTaskState::CancellationRequested,
            "cancelled" => return ScheduledTaskState::Cancelled,
            "removed" => return ScheduledTaskState::Removed,
            _ => {}
        }
        if status.starts_with("delayed") {
            return ScheduledTaskState::Delayed;
        }
        if status == "needs-review"
            || status.starts_with("needs-attention")
            || self.needs_attention()
        {
            return ScheduledTaskState::NeedsAttention;
        }
        if !self.task.enabled
            && self
                .task
                .max_runs
                .is_some_and(|max| self.task.run_count >= max)
        {
            return ScheduledTaskState::Completed;
        }
        if self.task.enabled {
            ScheduledTaskState::Enabled
        } else {
            ScheduledTaskState::Paused
        }
    }

    /// The next scheduled execution for a task that can still run.
    pub fn next_run_at(&self) -> Option<u64> {
        (self.task.enabled
            && !matches!(
                self.state(),
                ScheduledTaskState::CancellationRequested
                    | ScheduledTaskState::Cancelled
                    | ScheduledTaskState::Removed
                    | ScheduledTaskState::Completed
            ))
        .then_some(self.task.next_run_at)
    }

    /// Human task kind.
    pub fn kind_label(&self) -> &str {
        match self.task.task_type.as_str() {
            "agent_prompt" => "Agent task",
            "system_command" => "System task",
            "reminder" => "Reminder",
            other => other,
        }
    }

    /// Schedule text with a `TZ=<zone>;` prefix moved to the end.
    pub fn schedule_label(&self) -> String {
        let expr = &self.task.schedule_expr;
        match expr
            .strip_prefix("TZ=")
            .and_then(|rest| rest.split_once(';'))
        {
            Some((zone, schedule)) => format!("{} {schedule} · {zone}", self.task.schedule_type),
            None => format!("{} {expr}", self.task.schedule_type),
        }
    }
}

fn with_scheduler_store<T>(f: impl FnOnce(&pivon_memory::MetadataStore) -> Result<T>) -> Result<T> {
    let daemon = crate::system::get_global_daemon()?;
    f(daemon.task_scheduler().store())
}

pub fn list_scheduled_tasks(enabled_only: bool) -> Result<Vec<ScheduledTaskView>> {
    let tasks = crate::system::list_scheduled_tasks(enabled_only)?;
    with_scheduler_store(|store| {
        tasks
            .into_iter()
            .map(|task| {
                let last_run = store.get_latest_scheduled_task_run(&task.id)?;
                Ok(ScheduledTaskView { task, last_run })
            })
            .collect()
    })
}

/// Bounded run history, oldest first.
pub fn list_scheduled_task_runs(task_id: &str) -> Result<Vec<ScheduledTaskRunRecord>> {
    if task_id.trim().is_empty() {
        bail!("task ID must not be empty");
    }
    with_scheduler_store(|store| store.list_scheduled_task_runs(task_id))
}

// ---------------------------------------------------------------------------
// Links
// ---------------------------------------------------------------------------

const OFFICIAL_SETUP_LINKS: &[(&str, &str, &str)] = &[
    (
        "llama.cpp releases",
        "github.com",
        "/ggml-org/llama.cpp/releases",
    ),
    (
        "Bonsai llama.cpp releases",
        "github.com",
        "/PrismML-Eng/llama.cpp/releases",
    ),
    (
        "SearXNG installation",
        "docs.searxng.org",
        "/admin/installation.html",
    ),
    (
        "MCP server guide",
        "ts.sdk.modelcontextprotocol.io",
        "/v2/get-started/first-server",
    ),
];

/// Setup help links the app is allowed to open, as (label, URL).
pub fn official_setup_links() -> Vec<(&'static str, String)> {
    OFFICIAL_SETUP_LINKS
        .iter()
        .map(|(label, host, path)| (*label, format!("https://{host}{path}")))
        .collect()
}

fn is_official_setup_link(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && OFFICIAL_SETUP_LINKS
            .iter()
            .any(|(_, host, path)| url.host_str() == Some(host) && url.path() == *path)
}

fn validated_source_url(input: &str) -> Result<reqwest::Url> {
    if input.chars().any(char::is_control) {
        bail!("Source links cannot contain control characters");
    }
    let url = reqwest::Url::parse(input)?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        bail!("Source links must be HTTP(S) URLs without credentials");
    }
    Ok(url)
}

fn open_with_os(url: &reqwest::Url) -> Result<()> {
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
        "The operating system could not open the link"
    );
    Ok(())
}

/// Open a cited source in the default browser after validating it.
pub fn open_source_url(url: &str) -> Result<()> {
    open_with_os(&validated_source_url(url)?)
}

/// Open an allow-listed setup help link.
pub fn open_setup_link(url: &str) -> Result<()> {
    let parsed = reqwest::Url::parse(url)?;
    if !is_official_setup_link(&parsed) {
        bail!("This setup link is not on the official list.");
    }
    open_with_os(&parsed)
}

/// App folders the user may open in the system file manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppFolder {
    Models,
    Data,
}

/// Resolve an app folder from the saved configuration.
pub fn app_folder(folder: AppFolder) -> PathBuf {
    let config = crate::settings::get_config();
    match folder {
        AppFolder::Models => config.resolve_path(&config.model_path),
        AppFolder::Data => config.resolve_path(&config.data_dir),
    }
}

/// Open an app folder in the system file manager.
pub fn open_app_folder(folder: AppFolder) -> Result<PathBuf> {
    let path = app_folder(folder);
    anyhow::ensure!(
        path.is_dir(),
        "The folder {} does not exist.",
        path.display()
    );
    let url = reqwest::Url::from_directory_path(&path)
        .map_err(|_| anyhow::anyhow!("Could not open {}.", path.display()))?;
    open_with_os(&url)?;
    Ok(path)
}

// ---------------------------------------------------------------------------
// Diagnostics
// ---------------------------------------------------------------------------

/// Export a session's diagnostic log (desktop folder unless `target` is given).
/// A successful export clears only the exported diagnostic generation.
pub fn export_session_debug_log(session_id: &str, target: Option<&Path>) -> Result<String> {
    if session_id.trim().is_empty() {
        bail!("A session ID is required for a session debug export.");
    }
    let diagnostics = match chat::active_debug_snapshot(session_id) {
        pivon_core::debug::DebugSnapshotLookup::Available(snapshot) => Some(snapshot),
        pivon_core::debug::DebugSnapshotLookup::Evicted { reason, .. } => {
            bail!("Diagnostics for session '{session_id}' are unavailable: {reason}")
        }
        pivon_core::debug::DebugSnapshotLookup::Unavailable { .. } => None,
    };
    let result = match target {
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

/// Embedding backend availability; never starts embeddings.
pub async fn embedding_status() -> Result<pivon_memory::embedder::EmbeddingBackendStatus> {
    let runtime = chat::get_runtime_services()?;
    Ok(runtime.rag_pipeline().embedding_backend_status().await)
}

// ---------------------------------------------------------------------------
// Skills
// ---------------------------------------------------------------------------

/// Resolve what the user typed (a path, URL or `owner/repo`) to a skill source.
pub fn resolve_skill_source(source: &str) -> (pivon_tools::skills::SkillSource, String) {
    use pivon_tools::skills::SkillSource;
    if let Ok(identity) = serde_json::from_str::<SkillSource>(source) {
        let name = match &identity {
            SkillSource::Local { path } => path
                .file_stem()
                .or_else(|| path.file_name())
                .map(|value| value.to_string_lossy().to_string()),
            SkillSource::Repository { repository, .. } => {
                repository.rsplit('/').next().map(str::to_string)
            }
            SkillSource::Url { url } => url
                .rsplit('/')
                .next()
                .map(|value| value.trim_end_matches(".md").to_string()),
        };
        return (identity, name.unwrap_or_else(|| "installed-skill".into()));
    }
    let source_path = PathBuf::from(source);
    if source_path.exists() {
        let name = source_path
            .file_stem()
            .or_else(|| source_path.file_name())
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_else(|| "installed-skill".into());
        return (SkillSource::Local { path: source_path }, name);
    }
    let tail = source.rsplit('/').next().unwrap_or("installed-skill");
    if source.starts_with("http://") || source.starts_with("https://") {
        return (
            SkillSource::Url {
                url: source.to_string(),
            },
            tail.trim_end_matches(".md").to_string(),
        );
    }
    (
        SkillSource::Repository {
            repository: source.to_string(),
            reference: None,
        },
        tail.trim_end_matches(".git").to_string(),
    )
}

/// Install a skill into an app-managed root (default root when `None`).
pub async fn install_skill(
    source: &str,
    display_name: Option<String>,
    installation_root: Option<PathBuf>,
) -> Result<String> {
    use pivon_tools::Tool;
    let (identity, default_name) = resolve_skill_source(source);
    let target_dir = installation_root
        .map(|root| validate_skill_installation_root(&root))
        .transpose()?;
    let tool = pivon_tools::SkillInstallTool {
        target_dir,
        client: None,
    };
    tool.execute(serde_json::json!({
        "source": serde_json::to_value(identity)?,
        "display_name": display_name.unwrap_or(default_name),
    }))
    .await
}

/// Install (or update) a skill listed by the catalog from its recorded source.
pub async fn install_catalog_skill(skill: &crate::skills::SkillManifest) -> Result<String> {
    let source = match &skill.source {
        Some(source) => serde_json::to_string(source)?,
        None => skill
            .install_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| skill.name.clone()),
    };
    install_skill(
        &source,
        Some(
            skill
                .display_name
                .clone()
                .unwrap_or_else(|| skill.name.clone()),
        ),
        skill.installation_root.clone(),
    )
    .await
}

fn validate_skill_installation_root(root: &Path) -> Result<PathBuf> {
    let candidate = root
        .canonicalize()
        .map_err(|error| anyhow::anyhow!("skill installation root is unavailable: {error}"))?;
    if !candidate.is_dir() {
        bail!("skill installation root is not a directory");
    }
    let mut allowed = vec![PathBuf::from(".agents").join("skills")];
    if let Some(global) = crate::skills::SkillCatalog::global_skills_dir() {
        allowed.push(global);
    }
    allowed.push(PathBuf::from(".skills"));
    let allowed = allowed
        .into_iter()
        .filter_map(|path| path.canonicalize().ok())
        .any(|path| path == candidate);
    if !allowed {
        bail!(
            "skill installation root is outside app-managed skill roots: {}",
            candidate.display()
        );
    }
    Ok(candidate)
}

/// Remove an installed skill folder.
pub fn remove_skill(install_path: &Path) -> Result<bool> {
    pivon_tools::skills::remove_installed_skill(install_path)
}

/// Everything the setup screen shows about how the chat model will run.
#[derive(Debug, Clone, PartialEq)]
pub struct TuningOverview {
    pub machine: MachineFacts,
    pub engine: pivon_core::engines::EngineKind,
    /// `None` for engines Pivon does not tune.
    pub plan: Option<Result<LaunchPlan, String>>,
    pub model_summary: Option<String>,
    pub kv_cache: KvCacheType,
    pub speculative: bool,
}

/// Sample the machine and plan the saved chat model. Reads the model header
/// and may run `llama-server --help` once, so call it off the UI thread.
pub fn tuning_overview() -> TuningOverview {
    let config = crate::settings::get_config();
    let machine = pivon_core::hardware::machine_facts(
        pivon_core::process::ProcessRegistry::global().live_server_pid(),
    );
    TuningOverview {
        plan: launch_plan(&config, &machine),
        model_summary: model_summary(&config),
        engine: config.engine.kind,
        kv_cache: config.engine.kv_cache,
        speculative: config.engine.speculative,
        machine,
    }
}

/// Save how llama.cpp stores conversation memory. A running engine picks the
/// change up on its next start.
pub fn save_kv_cache(kind: KvCacheType) -> anyhow::Result<()> {
    crate::settings::update_config(|config| {
        config.engine.kv_cache = kind;
        Ok(())
    })
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_options_apply_thinking_level_and_internet_policy() {
        let previous_policy = ToolExecutionPolicy::current().internet_enabled();
        let config = effective_config(&ChatOptions {
            answer_only: false,
            thinking_mode: Some(ThinkingMode::On),
            thinking_level: Some(3),
            enable_internet: Some(false),
            loop_depth: None,
        });
        assert!(!config.disable_thinking);
        assert_eq!(config.thinking_level, 3);
        assert!(!config.internet_enabled);
        // Deep thinking: the largest budget that fits the context share.
        assert!(config.thinking_budget_tokens().unwrap() > 1536);
        ToolExecutionPolicy::set_current_internet_enabled(previous_policy);
    }

    #[test]
    fn chat_options_clamp_invalid_thinking_levels() {
        let config = effective_config(&ChatOptions {
            answer_only: false,
            thinking_mode: Some(ThinkingMode::On),
            thinking_level: Some(255),
            enable_internet: None,
            loop_depth: None,
        });
        assert_eq!(config.thinking_level, 3);
    }

    #[test]
    fn quick_config_merge_keeps_concurrent_changes() {
        let baseline = PivonConfig::default();
        let mut requested = baseline.clone();
        requested.internet_enabled = !baseline.internet_enabled;
        let mut latest = baseline.clone();
        latest.context_length = baseline.context_length / 2;
        let merged = merge_config_changes(&baseline, &requested, &latest).unwrap();
        assert_eq!(merged.internet_enabled, requested.internet_enabled);
        assert_eq!(merged.context_length, latest.context_length);
    }

    #[test]
    fn quick_config_merge_without_changes_returns_latest() {
        let baseline = PivonConfig::default();
        let mut latest = baseline.clone();
        latest.thinking_level = 1;
        let merged = merge_config_changes(&baseline, &baseline, &latest).unwrap();
        assert_eq!(merged.thinking_level, 1);
    }

    #[test]
    fn source_links_reject_credentials_and_other_schemes() {
        assert!(validated_source_url("https://example.org/a").is_ok());
        assert!(validated_source_url("file:///etc/passwd").is_err());
        assert!(validated_source_url("https://user:pw@example.org").is_err());
        assert!(validated_source_url("https://example.org/\u{7}").is_err());
    }

    fn task(
        status: Option<&str>,
        enabled: bool,
        runs: usize,
        max: Option<usize>,
    ) -> ScheduledTaskView {
        ScheduledTaskView {
            task: ScheduledTaskRecord {
                id: "t".into(),
                task_type: "agent_prompt".into(),
                schedule_type: "daily".into(),
                schedule_expr: "TZ=Europe/Amsterdam;09:00".into(),
                next_run_at: 0,
                payload: String::new(),
                description: String::new(),
                enabled,
                created_at: 0,
                last_run_at: None,
                last_status: status.map(str::to_string),
                run_count: runs,
                max_runs: max,
                permission_policy: String::new(),
            },
            last_run: None,
        }
    }

    #[test]
    fn task_states_and_labels() {
        assert_eq!(
            task(Some("cancelled"), true, 0, None).state(),
            ScheduledTaskState::Cancelled
        );
        assert_eq!(
            task(Some("needs-attention: gpu"), true, 0, None).state(),
            ScheduledTaskState::NeedsAttention
        );
        assert_eq!(
            task(None, false, 1, Some(1)).state(),
            ScheduledTaskState::Completed
        );
        assert_eq!(
            task(None, false, 0, Some(1)).state(),
            ScheduledTaskState::Paused
        );
        assert_eq!(
            task(None, true, 0, None).state(),
            ScheduledTaskState::Enabled
        );
        assert_eq!(
            task(None, true, 0, None).schedule_label(),
            "daily 09:00 · Europe/Amsterdam"
        );
        assert_eq!(task(None, true, 0, None).kind_label(), "Agent task");
        let enabled = task(None, true, 0, None);
        assert_eq!(enabled.next_run_at(), Some(enabled.task.next_run_at));
        assert_eq!(task(None, false, 0, None).next_run_at(), None);
        assert_eq!(task(Some("cancelled"), true, 0, None).next_run_at(), None);
    }

    #[test]
    fn setup_links_are_allow_listed_exactly() {
        for (_, link) in official_setup_links() {
            assert!(is_official_setup_link(&reqwest::Url::parse(&link).unwrap()));
        }
        for link in [
            "https://github.com/ggml-org/llama.cpp/releases?x=1",
            "http://github.com/ggml-org/llama.cpp/releases",
            "https://github.com/other/repo",
            "https://github.com:8443/ggml-org/llama.cpp/releases",
        ] {
            assert!(!is_official_setup_link(&reqwest::Url::parse(link).unwrap()));
        }
    }

    #[test]
    fn skill_sources_resolve_by_shape() {
        use pivon_tools::skills::SkillSource;
        let (source, name) = resolve_skill_source("https://example.org/skills/notes.md");
        assert!(matches!(source, SkillSource::Url { .. }));
        assert_eq!(name, "notes");
        let (source, name) = resolve_skill_source("owner/writing-skill.git");
        assert!(matches!(source, SkillSource::Repository { .. }));
        assert_eq!(name, "writing-skill");
    }

    #[test]
    fn merge_config_changes_deletes_removed_map_keys() {
        let mut baseline = PivonConfig::default();
        baseline.sampling.insert(
            "model-a.gguf".to_string(),
            pivon_core::sampling::SamplingSettings {
                temperature: Some(0.5),
                ..Default::default()
            },
        );
        baseline.loop_heads.insert(
            "model-b".to_string(),
            pivon_core::config::ModelLoopHeadConfig {
                loop_head_id: Some("lfm3-1.7b-loop".to_string()),
                depth: pivon_core::loop_heads::LoopDepth::Balanced,
            },
        );
        let mut requested = baseline.clone();
        requested.sampling.remove("model-a.gguf");
        requested.loop_heads.remove("model-b");

        let mut latest = baseline.clone();
        latest.internet_enabled = true;

        let merged = merge_config_changes(&baseline, &requested, &latest).unwrap();
        assert!(!merged.sampling.contains_key("model-a.gguf"));
        assert!(!merged.loop_heads.contains_key("model-b"));
        assert!(merged.internet_enabled);
    }

    #[tokio::test]
    async fn failed_model_switch_rolls_back_to_the_previous_model() {
        let test_name = "desktop::tests::failed_model_switch_rolls_back_to_the_previous_model";
        if !crate::test_support::in_isolated_process(test_name) {
            return;
        }
        let mut baseline = crate::settings::get_config();
        baseline.model_file = "baseline-missing.gguf".to_string();
        crate::settings::save_config(baseline.clone()).expect("baseline profile should save");
        let mut requested = baseline.clone();
        requested.model_file = "requested-missing.gguf".to_string();

        let error = switch_model(&baseline, &requested)
            .await
            .expect_err("a missing requested model must fail to load");
        assert!(
            format!("{error:#}").contains("baseline-missing"),
            "the error must name the model that was kept: {error:#}"
        );
        assert_eq!(
            crate::settings::get_config().model_file,
            "baseline-missing.gguf",
            "the cache must be coherent with the rollback"
        );
        let persisted = PivonConfig::load(&crate::settings::get_default_config_path())
            .expect("the rolled-back profile must reopen");
        assert_eq!(
            persisted.model_file, "baseline-missing.gguf",
            "disk must be coherent with the rollback"
        );
    }

    #[tokio::test]
    async fn concurrent_signal_shutdown_callers_share_one_teardown() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let state = Arc::new(SignalShutdownState::new());
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Barrier::new(2));
        let runs = Arc::new(AtomicUsize::new(0));

        let first = {
            let state = Arc::clone(&state);
            let started = Arc::clone(&started);
            let release = Arc::clone(&release);
            let runs = Arc::clone(&runs);
            tokio::spawn(async move {
                state
                    .run_once(|| async move {
                        started.notify_one();
                        release.wait().await;
                        runs.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    })
                    .await
            })
        };
        started.notified().await;

        let second = {
            let state = Arc::clone(&state);
            let runs = Arc::clone(&runs);
            tokio::spawn(async move {
                state
                    .run_once(|| async move {
                        runs.fetch_add(100, Ordering::SeqCst);
                        Ok(())
                    })
                    .await
            })
        };
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(
            !second.is_finished(),
            "a concurrent caller must wait for the in-flight teardown"
        );

        release.wait().await;
        first.await.expect("leader task").expect("leader succeeds");
        second
            .await
            .expect("follower task")
            .expect("follower observes the same success");
        assert_eq!(runs.load(Ordering::SeqCst), 1, "teardown ran exactly once");

        let after_runs = Arc::new(AtomicUsize::new(0));
        let after_counter = Arc::clone(&after_runs);
        state
            .run_once(|| async move {
                after_counter.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .await
            .expect("a later caller replays the completed outcome");
        assert_eq!(after_runs.load(Ordering::SeqCst), 0, "teardown is not re-run");
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn concurrent_signal_shutdown_callers_share_teardown_error() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let state = Arc::new(SignalShutdownState::new());
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Barrier::new(2));
        let runs = Arc::new(AtomicUsize::new(0));

        let first = {
            let state = Arc::clone(&state);
            let started = Arc::clone(&started);
            let release = Arc::clone(&release);
            let runs = Arc::clone(&runs);
            tokio::spawn(async move {
                state
                    .run_once(|| async move {
                        started.notify_one();
                        release.wait().await;
                        runs.fetch_add(1, Ordering::SeqCst);
                        bail!("fake signal teardown failed")
                    })
                    .await
            })
        };
        started.notified().await;

        let second = {
            let state = Arc::clone(&state);
            tokio::spawn(async move { state.run_once(|| async { Ok(()) }).await })
        };
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(!second.is_finished());

        release.wait().await;
        let leader_error = first
            .await
            .expect("leader task")
            .expect_err("leader observes the teardown error");
        let follower_error = second
            .await
            .expect("follower task")
            .expect_err("follower observes the same teardown error");
        assert!(
            leader_error.to_string().contains("fake signal teardown failed"),
            "{leader_error:#}"
        );
        assert!(
            follower_error.to_string().contains("fake signal teardown failed"),
            "{follower_error:#}"
        );
        assert_eq!(runs.load(Ordering::SeqCst), 1, "teardown ran exactly once");

        let replay_error = state
            .run_once(|| async { Ok(()) })
            .await
            .expect_err("a later caller replays the same error");
        assert!(
            replay_error.to_string().contains("fake signal teardown failed"),
            "{replay_error:#}"
        );
    }

    #[tokio::test]
    async fn signal_shutdown_leader_cancellation_allows_retry() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let state = Arc::new(SignalShutdownState::new());
        let pending_runs = Arc::new(AtomicUsize::new(0));
        let leader = {
            let state = Arc::clone(&state);
            let pending_runs = Arc::clone(&pending_runs);
            tokio::spawn(async move {
                state
                    .run_once(|| async move {
                        pending_runs.fetch_add(1, Ordering::SeqCst);
                        std::future::pending::<Result<()>>().await
                    })
                    .await
            })
        };
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        leader.abort();
        let join_error = leader.await.expect_err("leader task is cancelled");
        assert!(join_error.is_cancelled());

        let runs = Arc::new(AtomicUsize::new(0));
        let retry_counter = Arc::clone(&runs);
        state
            .run_once(|| async move {
                retry_counter.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .await
            .expect("a caller after cancellation can lead a fresh teardown");
        assert_eq!(pending_runs.load(Ordering::SeqCst), 1);
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }
}
