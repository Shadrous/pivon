use crate::settings::get_config;
use anyhow::Result;
use pivon_daemon::{
    is_autostart_enabled as daemon_is_autostart, set_autostart_registry as daemon_set_autostart,
    PivonDaemon, VramSnapshot,
};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

#[cfg(test)]
static DAEMON_INIT_BARRIER: std::sync::OnceLock<std::sync::Barrier> = std::sync::OnceLock::new();
#[cfg(test)]
static DAEMON_CONSTRUCTIONS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// Access the global daemon instance.
pub fn get_global_daemon() -> anyhow::Result<&'static Mutex<PivonDaemon>> {
    let state = crate::state::api_state();
    if let Some(daemon) = state.daemon.get() {
        return Ok(daemon);
    }

    // Resolve the coordinator before taking this lock: first publication may
    // acquire config_transition, whose save path can also apply daemon settings.
    let runtime_services = crate::chat::get_runtime_coordinator()?;
    #[cfg(test)]
    if let Some(barrier) = DAEMON_INIT_BARRIER.get() {
        barrier.wait();
    }
    let _initialization = state
        .daemon_init
        .lock()
        .map_err(|_| anyhow::anyhow!("daemon initialization lock poisoned"))?;
    if let Some(daemon) = state.daemon.get() {
        return Ok(daemon);
    }
    let config = get_config();
    #[cfg(test)]
    DAEMON_CONSTRUCTIONS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let daemon = PivonDaemon::new_with_config_and_store_and_runtime(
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
        .set_vram_pressure_threshold_mb(config.heavy_load_threshold_mb);
    controller.set_inactivity_timeout(std::time::Duration::from_secs(
        config.sleep_inactivity_minutes.saturating_mul(60),
    ));
    let _ = state.daemon.set(Mutex::new(daemon));
    state
        .daemon
        .get()
        .ok_or_else(|| anyhow::anyhow!("global daemon initialization did not publish"))
}

/// Stop the process-owned daemon without constructing it if it was never used.
pub fn stop_daemon() -> anyhow::Result<()> {
    if let Some(daemon) = crate::state::api_state().daemon.get() {
        daemon
            .lock()
            .map_err(|_| anyhow::anyhow!("global daemon lock poisoned"))?
            .stop();
    }
    Ok(())
}

/// Apply persisted daemon preferences to the live Rust daemon.
pub fn apply_daemon_config(config: &pivon_core::config::PivonConfig) -> anyhow::Result<()> {
    let daemon = get_global_daemon()?
        .lock()
        .map_err(|_| anyhow::anyhow!("global daemon lock poisoned"))?;
    let controller = daemon.sleep_wake_controller();
    controller.set_auto_sleep_enabled(config.auto_sleep_enabled);
    controller.set_heavy_load_sleep_enabled(config.heavy_load_sleep_enabled);
    daemon
        .resource_monitor()
        .set_vram_pressure_threshold_mb(config.heavy_load_threshold_mb);
    daemon.task_scheduler().set_config(config);
    daemon.update_dreamer_config(config.clone());
    controller.set_inactivity_timeout(std::time::Duration::from_secs(
        config.sleep_inactivity_minutes.saturating_mul(60),
    ));
    Ok(())
}

/// System runtime status telemetry for the desktop app.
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
    let registry = pivon_core::process::ProcessRegistry::global();
    let lifecycle_state = registry.lifecycle_state();
    let is_sleeping = lifecycle_state == pivon_core::process::LifecycleState::Unloaded;
    let is_model_loaded = lifecycle_state == pivon_core::process::LifecycleState::Ready;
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

/// Query real-time GPU VRAM snapshot and compute load, reusing a fresh sample
/// within a 2-second window so overlapping status and Settings polls do not
/// issue redundant hardware queries.
pub fn get_vram_snapshot() -> Result<VramSnapshot> {
    const VRAM_SAMPLE_TTL: std::time::Duration = std::time::Duration::from_secs(2);
    static LAST_SAMPLE: std::sync::OnceLock<Mutex<Option<(std::time::Instant, VramSnapshot)>>> =
        std::sync::OnceLock::new();
    let cache = LAST_SAMPLE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((captured_at, snapshot)) = guard.as_ref() {
            if captured_at.elapsed() < VRAM_SAMPLE_TTL {
                return Ok(snapshot.clone());
            }
        }
    }

    let snapshot = if let Some(daemon) = crate::state::api_state().daemon.get() {
        let daemon_lock = daemon
            .lock()
            .map_err(|_| anyhow::anyhow!("global daemon lock poisoned"))?;
        daemon_lock.resource_monitor().poll_gpu_vram()?
    } else {
        let config = get_config();
        pivon_daemon::ResourceMonitor::new(0, config.heavy_load_threshold_mb).poll_gpu_vram()?
    };

    if let Ok(mut guard) = cache.lock() {
        *guard = Some((std::time::Instant::now(), snapshot.clone()));
    }
    Ok(snapshot)
}

/// Ensure a healthy configured llama-server is represented by the process
/// registry so lifecycle controls can act on the real OS process.
pub async fn ensure_server_registered() -> Result<bool> {
    let config = get_config();
    pivon_core::process::ProcessRegistry::global()
        .ensure_server_registered(&config)
        .await
}

/// Request Sleep mode through the managed server lifecycle and report the observed shutdown time in milliseconds.
/// The elapsed value measures server shutdown; it does not establish when GPU allocations become reusable.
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
    crate::state::api_state()
        .daemon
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

/// List scheduled background tasks.
pub fn list_scheduled_tasks(enabled_only: bool) -> Result<Vec<pivon_memory::ScheduledTaskRecord>> {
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
pub fn get_active_agent_tasks() -> Result<Vec<pivon_memory::ScheduledTaskRecord>> {
    let tasks = list_scheduled_tasks(true)?;
    Ok(tasks
        .into_iter()
        .filter(|t| t.task_type == "agent_prompt" && t.enabled)
        .collect())
}

/// Schedule a background task (system_command, agent_prompt, or reminder).
fn with_task_control_runtime<T>(
    operation: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let _runtime = crate::chat::get_runtime_services()?;
    operation()
}

pub fn schedule_task(
    task_type: &str,
    schedule_type: &str,
    schedule_expr: &str,
    payload: &str,
    description: &str,
) -> Result<String> {
    with_task_control_runtime(|| {
        let daemon_lock = get_global_daemon()?
            .lock()
            .map_err(|_| anyhow::anyhow!("global daemon lock poisoned"))?;
        let record = pivon_tools::schedule::create_scheduled_task(
            daemon_lock.task_scheduler().store(),
            pivon_tools::schedule::CreateScheduledTaskRequest {
                task_type,
                schedule_type,
                schedule_expr,
                payload,
                description,
                permission_policy: None,
            },
        )?;
        Ok(record.id)
    })
}

/// Cancel a scheduled task while retaining its durable run history.
pub fn cancel_scheduled_task(task_id: &str) -> Result<bool> {
    with_task_control_runtime(|| {
        let daemon_lock = get_global_daemon()?
            .lock()
            .map_err(|_| anyhow::anyhow!("global daemon lock poisoned"))?;
        daemon_lock.task_scheduler().cancel_scheduled_task(task_id)
    })
}

/// Pause or resume a persisted scheduled task without deleting its history.
pub fn set_scheduled_task_enabled(task_id: &str, enabled: bool) -> Result<bool> {
    with_task_control_runtime(|| {
        let daemon_lock = get_global_daemon()?
            .lock()
            .map_err(|_| anyhow::anyhow!("global daemon lock poisoned"))?;
        daemon_lock
            .task_scheduler()
            .store()
            .set_task_enabled(task_id, enabled)
    })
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
            std::env::var("PIVON_TEST_DATA_DIR").expect("isolated storage test data root"),
        ))
    }

    fn prepare_isolated_storage_root(test_name: &str) -> Option<PathBuf> {
        if std::env::var("PIVON_ISOLATED_TEST").as_deref() == Ok(test_name) {
            return isolated_storage_root(test_name);
        }

        let root = std::env::temp_dir().join(format!(
            "pivon-r10-{}-{}",
            test_name.replace("::", "-"),
            std::process::id()
        ));
        std::fs::create_dir_all(&root).expect("create isolated storage fixture");
        let _ = crate::test_support::in_isolated_process_with_data_root(test_name, &root);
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
    fn task_control_runtime_admission_covers_the_store_mutation() {
        const TEST_NAME: &str =
            "system::tests::task_control_runtime_admission_covers_the_store_mutation";
        if !crate::test_support::in_isolated_process_without_inherited_data_root(TEST_NAME) {
            return;
        }

        let runtime = crate::chat::get_runtime_coordinator().unwrap();
        let status = runtime.status();
        let root = PathBuf::from(&status.active_data_dir);
        let blocked = with_task_control_runtime(|| {
            match runtime.maintenance_lease(&root, status.active_revision) {
                Ok(_) => Ok(false),
                Err(error) => Ok(error.to_string().contains("runtime operations to be idle")),
            }
        })
        .unwrap();
        assert!(
            blocked,
            "the task-control mutation closure retains its runtime lease"
        );

        let mut maintenance = runtime
            .maintenance_lease(&root, status.active_revision)
            .expect("maintenance resumes when the task-control closure has returned");
        maintenance.finish().unwrap();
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
        std::env::set_var("PIVON_TEST_DATA_DIR", &blocked_root);

        let status = get_system_status();

        assert!(status
            .storage_error
            .as_deref()
            .is_some_and(|error| error.contains("storage is unavailable")));
        assert!(crate::state::api_state().daemon.get().is_none());
    }

    #[test]
    fn storage_error_can_retry_after_correcting_the_data_root() {
        let Some(root) = prepare_isolated_storage_root(
            "system::tests::storage_error_can_retry_after_correcting_the_data_root",
        ) else {
            return;
        };
        let blocked_root = root.join("data-file");
        std::fs::write(&blocked_root, b"not a directory").expect("create blocked root fixture");
        std::env::set_var("PIVON_TEST_DATA_DIR", &blocked_root);

        let mut invalid = crate::settings::get_config();
        invalid.data_dir = blocked_root;
        let error = crate::desktop::save_config_and_apply(invalid.clone())
            .expect_err("invalid storage must reach the frontend caller");
        assert!(error.to_string().contains("storage"));

        let valid_root = root.join("valid-data");
        let mut valid = invalid;
        valid.data_dir = valid_root;
        crate::desktop::save_config_and_apply(valid)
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
        let db_path = root.join("db").join("pivon.db");
        std::fs::create_dir_all(db_path.parent().expect("database parent"))
            .expect("create db root");
        let lock = rusqlite::Connection::open(&db_path).expect("open lock fixture");
        lock.execute_batch("BEGIN EXCLUSIVE")
            .expect("lock fixture database");

        let status = crate::desktop::status_overview().await;

        assert!(status
            .storage_error
            .as_deref()
            .is_some_and(|error| error.contains("storage is unavailable")));
        drop(lock);
        assert!(crate::chat::get_runtime_coordinator().is_ok());
    }

    #[tokio::test]
    #[cfg(windows)]
    async fn api_cancel_stops_active_scheduled_child_and_reopens_terminal_run() {
        let Some(root) = prepare_isolated_storage_root(
            "system::tests::api_cancel_stops_active_scheduled_child_and_reopens_terminal_run",
        ) else {
            return;
        };
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let script = format!(
            "$client = [System.Net.Sockets.TcpClient]::new('127.0.0.1', {port}); $stream = $client.GetStream(); $stream.WriteByte(65); $stream.ReadByte() | Out-Null; Start-Sleep -Seconds 30"
        );
        let utf16le = script
            .encode_utf16()
            .flat_map(|unit| unit.to_le_bytes())
            .collect::<Vec<_>>();
        let encoded = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, utf16le);
        let command = format!("powershell -NoProfile -NonInteractive -EncodedCommand {encoded}");
        let task_id = schedule_task(
            "system_command",
            "interval",
            "60",
            &command,
            "private cancellation fixture",
        )
        .expect("schedule private child fixture");
        let scheduler = {
            let daemon = get_global_daemon().expect("global daemon");
            let daemon = daemon.lock().expect("daemon lock");
            daemon.task_scheduler()
        };
        let task = scheduler
            .store()
            .get_scheduled_task(&task_id)
            .unwrap()
            .unwrap();
        let mut due_task = task;
        due_task.next_run_at = chrono::Utc::now().timestamp().saturating_sub(1) as u64;
        scheduler.store().add_scheduled_task(&due_task).unwrap();
        let running = scheduler.clone();
        let mut evaluation = tokio::spawn(async move { running.evaluate_due_tasks().await });

        // Parallel API fixtures can delay PowerShell startup. Observe a child
        // connection within its 30-second shell lifetime plus cleanup margin,
        // and report an early terminal task instead of hiding dispatch failure.
        let (mut child_socket, _) = tokio::select! {
            connection = tokio::time::timeout(std::time::Duration::from_secs(35), listener.accept()) => {
                connection.expect("private scheduled child connected to loopback fixture").unwrap()
            }
            outcome = &mut evaluation => {
                panic!("scheduled fixture ended before connection: {outcome:?}; run: {:?}",
                    scheduler.store().get_latest_scheduled_task_run(&task_id));
            }
        };
        let mut started = [0_u8; 1];
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            tokio::io::AsyncReadExt::read_exact(&mut child_socket, &mut started),
        )
        .await
        .expect("private scheduled child start signal arrived")
        .unwrap();
        assert_eq!(started[0], 65);
        assert!(cancel_scheduled_task(&task_id).expect("API cancel request"));
        assert_eq!(
            scheduler
                .store()
                .get_scheduled_task(&task_id)
                .unwrap()
                .unwrap()
                .last_status
                .as_deref(),
            Some("cancellation-requested")
        );
        assert_eq!(evaluation.await.unwrap().unwrap(), 1);

        let database = root.join("db").join("pivon.db");
        let reopened = pivon_memory::MetadataStore::open(&database)
            .expect("reopen isolated scheduler database");
        let run = reopened
            .get_latest_scheduled_task_run(&task_id)
            .unwrap()
            .expect("retain terminal run");
        assert_eq!(run.status, "cancelled");
        assert!(run
            .error
            .as_deref()
            .is_some_and(|error| error.contains("cleanup was observed")));
        drop(reopened);
        drop(scheduler);
        let _ = std::fs::remove_dir_all(root);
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
        std::env::set_var("PIVON_TEST_DATA_DIR", &blocked_root);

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

    #[tokio::test]
    async fn scheduled_task_lifecycle_pause_resume_restart_single_run_and_cancel_persists() {
        let Some(root) = prepare_isolated_storage_root(
            "system::tests::scheduled_task_lifecycle_pause_resume_restart_single_run_and_cancel_persists",
        ) else {
            return;
        };

        let task_id = schedule_task(
            "reminder",
            "interval",
            "1",
            "standup reminder",
            "Daily standup",
        )
        .unwrap();

        let listed = list_scheduled_tasks(false).unwrap();
        let created = listed.iter().find(|t| t.id == task_id).unwrap();
        assert!(created.enabled);

        assert!(set_scheduled_task_enabled(&task_id, false).unwrap());
        assert!(list_scheduled_tasks(true)
            .unwrap()
            .iter()
            .all(|t| t.id != task_id));

        assert!(set_scheduled_task_enabled(&task_id, true).unwrap());
        assert!(list_scheduled_tasks(true)
            .unwrap()
            .iter()
            .any(|t| t.id == task_id));

        // Wait past the 1-second interval so the task is due after simulated restart.
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;

        let database = root.join("db").join("pivon.db");
        let reopened = pivon_memory::MetadataStore::open(&database).unwrap();
        let config = get_config();
        let scheduler = pivon_daemon::TaskScheduler::new_with_config(
            Some(reopened.clone()),
            None,
            None,
            None,
            &config,
        )
        .unwrap();
        assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);

        let runs = crate::desktop::list_scheduled_task_runs(&task_id).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, "success");

        assert!(cancel_scheduled_task(&task_id).unwrap());
        let after_cancel = pivon_memory::MetadataStore::open(&database)
            .unwrap()
            .get_scheduled_task(&task_id)
            .unwrap()
            .unwrap();
        assert!(!after_cancel.enabled);
        assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 0);
        let _ = std::fs::remove_dir_all(root);
    }
}
