use crate::settings::get_config;
use anyhow::Result;
use piertanova_daemon::{
    is_autostart_enabled as daemon_is_autostart, is_start_minimized_enabled as daemon_is_minimized,
    set_autostart_registry as daemon_set_autostart, JournalEntry, PiertanovaDaemon, VramSnapshot,
};
use serde::{Deserialize, Serialize};
use std::sync::{Mutex, OnceLock};

static GLOBAL_DAEMON: OnceLock<Mutex<PiertanovaDaemon>> = OnceLock::new();
static DAEMON_INITIALIZATION: Mutex<()> = Mutex::new(());
#[cfg(test)]
static DAEMON_INIT_BARRIER: OnceLock<std::sync::Barrier> = OnceLock::new();
#[cfg(test)]
static DAEMON_CONSTRUCTIONS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// Access the global daemon instance.
pub fn get_global_daemon() -> anyhow::Result<&'static Mutex<PiertanovaDaemon>> {
    if let Some(daemon) = GLOBAL_DAEMON.get() {
        return Ok(daemon);
    }

    // Resolve the coordinator before taking this lock: first publication may
    // acquire CONFIG_TRANSITION, whose save path can also apply daemon settings.
    let runtime_services = crate::chat::get_runtime_coordinator()?;
    #[cfg(test)]
    if let Some(barrier) = DAEMON_INIT_BARRIER.get() {
        barrier.wait();
    }
    let _initialization = DAEMON_INITIALIZATION
        .lock()
        .map_err(|_| anyhow::anyhow!("daemon initialization lock poisoned"))?;
    if let Some(daemon) = GLOBAL_DAEMON.get() {
        return Ok(daemon);
    }
    let config = get_config();
    #[cfg(test)]
    DAEMON_CONSTRUCTIONS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let daemon = PiertanovaDaemon::new_with_config_and_store_and_runtime(
        2000,
        300,
        &config,
        None,
        Some(runtime_services),
    )?;
    #[cfg(not(test))]
    let mut daemon = daemon;
    #[cfg(not(test))]
    daemon.start(&config);
    let controller = daemon.sleep_wake_controller();
    controller.set_auto_sleep_enabled(config.auto_sleep_enabled);
    controller.set_heavy_load_sleep_enabled(config.heavy_load_sleep_enabled);
    daemon
        .resource_monitor()
        .set_vram_pressure_threshold_mb(config.heavy_load_vram_threshold_mb);
    controller.set_inactivity_timeout(std::time::Duration::from_secs(
        config.sleep_inactivity_minutes.saturating_mul(60),
    ));
    let _ = GLOBAL_DAEMON.set(Mutex::new(daemon));
    GLOBAL_DAEMON
        .get()
        .ok_or_else(|| anyhow::anyhow!("global daemon initialization did not publish"))
}

/// Stop the process-owned daemon without constructing it if it was never used.
pub fn stop_daemon() -> anyhow::Result<()> {
    if let Some(daemon) = GLOBAL_DAEMON.get() {
        daemon
            .lock()
            .map_err(|_| anyhow::anyhow!("global daemon lock poisoned"))?
            .stop();
    }
    Ok(())
}

/// Apply persisted daemon preferences to the live Rust daemon.
pub fn apply_daemon_config(
    config: &piertanova_core::config::PiertanovaConfig,
) -> anyhow::Result<()> {
    let daemon = get_global_daemon()?
        .lock()
        .map_err(|_| anyhow::anyhow!("global daemon lock poisoned"))?;
    let controller = daemon.sleep_wake_controller();
    controller.set_auto_sleep_enabled(config.auto_sleep_enabled);
    controller.set_heavy_load_sleep_enabled(config.heavy_load_sleep_enabled);
    daemon
        .resource_monitor()
        .set_vram_pressure_threshold_mb(config.heavy_load_vram_threshold_mb);
    daemon.task_scheduler().set_config(config);
    controller.set_inactivity_timeout(std::time::Duration::from_secs(
        config.sleep_inactivity_minutes.saturating_mul(60),
    ));
    Ok(())
}

/// System runtime status telemetry for Flutter GUI.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SystemStatus {
    pub is_model_loaded: bool,
    pub active_streams_count: usize,
    pub vram_allocated_mb: Option<usize>,
    pub context_tokens_used: usize,
    pub is_summarizing: bool,
    pub safe_limit_tokens: usize,
    pub is_sleeping: bool,
    pub lifecycle_state: String,
    pub lifecycle_error: Option<String>,
    pub active_inference_leases: usize,
    pub storage_error: Option<String>,
}

/// Retrieve the active system status snapshot.
pub fn get_system_status() -> SystemStatus {
    // This initializes only the shared metadata/runtime owner; it does not
    // start the daemon scheduler or an inference/embedding process.
    let storage_error = crate::chat::get_runtime_coordinator()
        .err()
        .map(|error| format!("configured storage is unavailable: {error:#}"));
    let registry = piertanova_core::process::ProcessRegistry::global();
    let lifecycle_state = registry.lifecycle_state();
    let is_sleeping = lifecycle_state == piertanova_core::process::LifecycleState::Unloaded;
    let is_model_loaded = lifecycle_state == piertanova_core::process::LifecycleState::Ready;
    let vram_mb = get_vram_snapshot()
        .ok()
        .and_then(|snapshot| snapshot.llama_server_used_mb.map(|value| value as usize));
    let safe_limit_tokens = crate::settings::get_hardware_profile().safe_limit;
    let context_stats = storage_error
        .is_none()
        .then(|| crate::chat::get_context_stats().ok())
        .flatten();

    SystemStatus {
        is_model_loaded,
        active_streams_count: crate::chat::active_stream_count(),
        vram_allocated_mb: vram_mb,
        context_tokens_used: context_stats
            .as_ref()
            .map(|stats| stats.assembled_tokens)
            .unwrap_or(0),
        is_summarizing: context_stats
            .as_ref()
            .map(|stats| stats.is_summarizing)
            .unwrap_or(false),
        safe_limit_tokens,
        is_sleeping,
        lifecycle_state: lifecycle_state.as_str().to_string(),
        lifecycle_error: registry.lifecycle_error(),
        active_inference_leases: registry.active_lease_count(),
        storage_error,
    }
}

/// Query real-time GPU VRAM snapshot and compute load.
pub fn get_vram_snapshot() -> Result<VramSnapshot> {
    if let Some(daemon) = GLOBAL_DAEMON.get() {
        let daemon_lock = daemon
            .lock()
            .map_err(|_| anyhow::anyhow!("global daemon lock poisoned"))?;
        return daemon_lock.resource_monitor().poll_gpu_vram();
    }

    let config = get_config();
    piertanova_daemon::ResourceMonitor::new(0, config.heavy_load_vram_threshold_mb).poll_gpu_vram()
}

/// Ensure a healthy configured llama-server is represented by the process
/// registry so lifecycle controls can act on the real OS process.
pub async fn ensure_server_registered() -> Result<bool> {
    let config = get_config();
    piertanova_core::process::ProcessRegistry::global()
        .ensure_server_registered(&config)
        .await
}

/// Trigger sub-10ms Sleep mode, immediately killing `llama-server.exe` and freeing 100% of GPU VRAM.
/// Returns elapsed shutdown time in milliseconds.
pub async fn trigger_sleep() -> Result<u64> {
    let server_registered = ensure_server_registered().await?;
    if !server_registered && !is_daemon_sleeping() {
        anyhow::bail!(
            "cannot unload the model because no controllable llama-server process is running"
        );
    }
    let controller = {
        let daemon_lock = get_global_daemon()?
            .lock()
            .map_err(|_| anyhow::anyhow!("global daemon lock poisoned"))?;
        daemon_lock.sleep_wake_controller()
    };
    controller.sleep().await
}

/// Trigger Wake mode, spawning `llama-server.exe` and initializing model weights.
/// Returns elapsed startup time in milliseconds.
pub async fn trigger_wake() -> Result<u64> {
    let config = get_config();
    let controller = {
        let daemon_lock = get_global_daemon()?
            .lock()
            .map_err(|_| anyhow::anyhow!("global daemon lock poisoned"))?;
        daemon_lock.sleep_wake_controller()
    };
    controller.wake(&config).await
}

/// Check if the assistant's managed inference server is unloaded.
pub fn is_daemon_sleeping() -> bool {
    GLOBAL_DAEMON
        .get()
        .and_then(|daemon| daemon.lock().ok())
        .map(|daemon| daemon.sleep_wake_controller().is_sleeping())
        .unwrap_or(true)
}

/// Configure Windows autostart registry entry.
pub fn set_autostart(enabled: bool, start_minimized: bool) -> Result<()> {
    daemon_set_autostart(enabled, start_minimized)
}

/// Query whether Windows autostart is enabled.
pub fn is_autostart_enabled() -> bool {
    daemon_is_autostart()
}

/// Query whether Windows autostart is set to start minimized.
pub fn is_start_minimized_enabled() -> bool {
    daemon_is_minimized()
}

/// Retrieve recent daemon and system lifecycle journal entries.
pub fn get_daemon_journal_entries(limit: usize) -> Vec<JournalEntry> {
    let Ok(daemon) = get_global_daemon() else {
        return Vec::new();
    };
    let Ok(daemon_lock) = daemon.lock() else {
        return Vec::new();
    };
    daemon_lock.journal().recent_entries(limit)
}

/// List scheduled background tasks.
pub fn list_scheduled_tasks(
    enabled_only: bool,
) -> Result<Vec<piertanova_memory::ScheduledTaskRecord>> {
    let daemon_lock = get_global_daemon()?
        .lock()
        .map_err(|_| anyhow::anyhow!("global daemon lock poisoned"))?;
    daemon_lock
        .task_scheduler()
        .store()
        .list_scheduled_tasks(enabled_only)
}

/// List active scheduled tasks specifically assigned to the agent (task_type == "agent_prompt").
/// Used to warn the user before application shutdown.
pub fn get_active_agent_tasks() -> Result<Vec<piertanova_memory::ScheduledTaskRecord>> {
    let tasks = list_scheduled_tasks(true)?;
    Ok(tasks
        .into_iter()
        .filter(|t| t.task_type == "agent_prompt" && t.enabled)
        .collect())
}

/// Schedule a background task (system_command, agent_prompt, or reminder).
pub fn schedule_task(
    task_type: &str,
    schedule_type: &str,
    schedule_expr: &str,
    payload: &str,
    description: &str,
) -> Result<String> {
    let next_run_at =
        piertanova_tools::schedule::compute_next_run_at(schedule_type, schedule_expr)?;
    let max_runs = if schedule_type == "once" {
        Some(1)
    } else {
        None
    };
    static TASK_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let count = TASK_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let task_id = format!("task_{}_{}", chrono::Utc::now().timestamp_millis(), count);

    let record = piertanova_memory::ScheduledTaskRecord {
        id: task_id.clone(),
        task_type: task_type.to_string(),
        schedule_type: schedule_type.to_string(),
        schedule_expr: schedule_expr.to_string(),
        next_run_at,
        payload: payload.to_string(),
        description: description.to_string(),
        enabled: true,
        created_at: chrono::Utc::now().timestamp() as u64,
        last_run_at: None,
        last_status: None,
        run_count: 0,
        max_runs,
    };

    let daemon_lock = get_global_daemon()?
        .lock()
        .map_err(|_| anyhow::anyhow!("global daemon lock poisoned"))?;
    daemon_lock
        .task_scheduler()
        .store()
        .add_scheduled_task(&record)?;
    Ok(task_id)
}

/// Cancel and delete a scheduled task.
pub fn cancel_scheduled_task(task_id: &str) -> Result<bool> {
    let daemon_lock = get_global_daemon()?
        .lock()
        .map_err(|_| anyhow::anyhow!("global daemon lock poisoned"))?;
    daemon_lock
        .task_scheduler()
        .store()
        .delete_scheduled_task(task_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn simultaneous_first_daemon_access_constructs_one_owner() {
        if !crate::test_support::in_isolated_process_without_inherited_data_root(
            "system::tests::simultaneous_first_daemon_access_constructs_one_owner",
        ) {
            return;
        }
        crate::chat::get_runtime_coordinator().unwrap();
        DAEMON_INIT_BARRIER.set(std::sync::Barrier::new(4)).unwrap();
        let callers: Vec<_> = (0..4)
            .map(|_| std::thread::spawn(|| get_global_daemon().unwrap() as *const _ as usize))
            .collect();
        let owners: Vec<_> = callers
            .into_iter()
            .map(|call| call.join().unwrap())
            .collect();
        assert!(owners.iter().all(|owner| *owner == owners[0]));
        assert_eq!(
            DAEMON_CONSTRUCTIONS.load(std::sync::atomic::Ordering::SeqCst),
            1
        );
    }

    fn isolated_storage_root(test_name: &str) -> Option<PathBuf> {
        if !crate::test_support::in_isolated_process(test_name) {
            return None;
        }
        Some(PathBuf::from(
            std::env::var("PIERTANOVA_TEST_DATA_DIR").expect("isolated storage test data root"),
        ))
    }

    fn prepare_isolated_storage_root(test_name: &str) -> Option<PathBuf> {
        if std::env::var("PIERTANOVA_ISOLATED_TEST").as_deref() == Ok(test_name) {
            return isolated_storage_root(test_name);
        }

        let root = std::env::temp_dir().join(format!(
            "piertanova-r10-{}-{}",
            test_name.replace("::", "-"),
            std::process::id()
        ));
        std::fs::create_dir_all(&root).expect("create isolated storage fixture");
        std::env::set_var("PIERTANOVA_TEST_DATA_DIR", &root);
        let _ = crate::test_support::in_isolated_process(test_name);
        let _ = std::fs::remove_dir_all(&root);
        None
    }

    #[test]
    fn test_system_status_defaults() {
        let status = get_system_status();
        assert!(!status.lifecycle_state.is_empty());
        assert!(status.active_inference_leases < usize::MAX);
    }

    #[test]
    fn test_vram_snapshot_query() {
        let snapshot = get_vram_snapshot();
        if let Ok(snapshot) = snapshot {
            assert!(snapshot.total_mb > 0);
            assert!(snapshot.used_mb <= snapshot.total_mb);
        }
    }

    #[test]
    fn test_api_scheduled_tasks() {
        let task_id = schedule_task(
            "system_command",
            "daily",
            "14:00",
            "shutdown /s /t 0",
            "Daily PC Shutdown",
        )
        .expect("schedule_task succeeds");

        assert!(task_id.starts_with("task_"));

        let tasks = list_scheduled_tasks(false).expect("list_scheduled_tasks succeeds");
        assert!(tasks.iter().any(|t| t.id == task_id));

        let deleted = cancel_scheduled_task(&task_id).expect("cancel succeeds");
        assert!(deleted);
    }

    #[test]
    fn test_get_active_agent_tasks_filters_correctly() {
        let agent_task_id = schedule_task(
            "agent_prompt",
            "daily",
            "09:00",
            "Summarize unread emails and leave note on desktop",
            "Morning Email Briefing",
        )
        .expect("schedule agent task succeeds");

        let agent_tasks = get_active_agent_tasks().expect("get_active_agent_tasks succeeds");
        assert!(agent_tasks
            .iter()
            .any(|t| t.id == agent_task_id && t.task_type == "agent_prompt"));

        let _ = cancel_scheduled_task(&agent_task_id);
    }

    #[test]
    fn invalid_storage_is_reported_without_starting_the_daemon() {
        let Some(root) = prepare_isolated_storage_root(
            "system::tests::invalid_storage_is_reported_without_starting_the_daemon",
        ) else {
            return;
        };
        let blocked_root = root.join("data-file");
        std::fs::write(&blocked_root, b"not a directory").expect("create blocked root fixture");
        std::env::set_var("PIERTANOVA_TEST_DATA_DIR", &blocked_root);

        let status = get_system_status();

        assert!(status
            .storage_error
            .as_deref()
            .is_some_and(|error| error.contains("storage is unavailable")));
        assert!(GLOBAL_DAEMON.get().is_none());
    }

    #[test]
    fn bridge_storage_error_can_retry_after_correcting_the_data_root() {
        let Some(root) = prepare_isolated_storage_root(
            "system::tests::bridge_storage_error_can_retry_after_correcting_the_data_root",
        ) else {
            return;
        };
        let blocked_root = root.join("data-file");
        std::fs::write(&blocked_root, b"not a directory").expect("create blocked root fixture");
        std::env::set_var("PIERTANOVA_TEST_DATA_DIR", &blocked_root);

        let mut invalid = crate::settings::get_config();
        invalid.data_dir = blocked_root;
        let error = crate::bridge::save_bridge_config_json(
            serde_json::to_string(&invalid).expect("serialize invalid config"),
        )
        .expect_err("invalid storage must reach the bridge caller");
        assert!(error.to_string().contains("storage"));

        let valid_root = root.join("valid-data");
        let mut valid = invalid;
        valid.data_dir = valid_root;
        crate::bridge::save_bridge_config_json(
            serde_json::to_string(&valid).expect("serialize corrected config"),
        )
        .expect("corrected storage root should initialize the shared owner");
        assert!(get_global_daemon().is_ok());
    }

    #[tokio::test]
    async fn locked_storage_is_reported_by_the_public_status_route() {
        let Some(root) = prepare_isolated_storage_root(
            "system::tests::locked_storage_is_reported_by_the_public_status_route",
        ) else {
            return;
        };
        let db_path = root.join("db").join("piertanova.db");
        std::fs::create_dir_all(db_path.parent().expect("database parent"))
            .expect("create db root");
        let lock = rusqlite::Connection::open(&db_path).expect("open lock fixture");
        lock.execute_batch("BEGIN EXCLUSIVE")
            .expect("lock fixture database");

        let status = crate::bridge::get_bridge_system_status().await;

        assert!(status
            .storage_error
            .as_deref()
            .is_some_and(|error| error.contains("storage is unavailable")));
        drop(lock);
        assert!(crate::chat::get_runtime_coordinator().is_ok());
    }

    #[test]
    fn unwritable_storage_is_reported_by_the_schedule_route() {
        let Some(root) = prepare_isolated_storage_root(
            "system::tests::unwritable_storage_is_reported_by_the_schedule_route",
        ) else {
            return;
        };
        let blocked_root = root.join("read-only-target");
        std::fs::write(
            &blocked_root,
            b"a file cannot contain the database directory",
        )
        .expect("create unwritable root fixture");
        std::env::set_var("PIERTANOVA_TEST_DATA_DIR", &blocked_root);

        let error = schedule_task(
            "reminder",
            "daily",
            "14:00",
            "retry storage",
            "storage failure fixture",
        )
        .expect_err("durable scheduling must not use hidden fallback storage");
        assert!(error.to_string().contains("storage"));
    }
}
