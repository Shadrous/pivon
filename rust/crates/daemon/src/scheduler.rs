use anyhow::Result;
use chrono::Local;
use piertanova_core::config::PiertanovaConfig;
use piertanova_core::engine::{ChatMessage, InferenceEngine};
use piertanova_core::tool_dispatch::ToolDispatcher;
use piertanova_core::RuntimeCoordinator;
use piertanova_memory::{MetadataStore, ScheduledTaskRecord};
use piertanova_tools::{schedule::compute_next_run_at, ToolExecutionPolicy};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use crate::journal::{AppJournal, JournalEventType};
use crate::resource::ResourceMonitor;
use crate::sleep_wake::SleepWakeController;
use crate::windows::show_tray_notification;

/// The background task scheduler coordinating scheduled OS commands and autonomous agent tasks.
pub struct TaskScheduler {
    store: MetadataStore,
    sleep_controller: Option<Arc<SleepWakeController>>,
    resource_monitor: Option<Arc<ResourceMonitor>>,
    journal: Option<Arc<AppJournal>>,
    poll_interval: Duration,
    vram_retry_delay_secs: AtomicU64,
    config: Arc<RwLock<PiertanovaConfig>>,
    cancel_token: CancellationToken,
    runtime_services: Option<Arc<RuntimeCoordinator>>,
}

impl TaskScheduler {
    pub fn new(
        store: Option<MetadataStore>,
        sleep_controller: Option<Arc<SleepWakeController>>,
        resource_monitor: Option<Arc<ResourceMonitor>>,
        journal: Option<Arc<AppJournal>>,
    ) -> Result<Self> {
        let config = PiertanovaConfig::default();
        Self::new_with_config(store, sleep_controller, resource_monitor, journal, &config)
    }

    /// Construct a scheduler using the live application configuration.
    pub fn new_with_config(
        store: Option<MetadataStore>,
        sleep_controller: Option<Arc<SleepWakeController>>,
        resource_monitor: Option<Arc<ResourceMonitor>>,
        journal: Option<Arc<AppJournal>>,
        config: &PiertanovaConfig,
    ) -> Result<Self> {
        ToolExecutionPolicy::set_current_internet_enabled(config.internet_enabled);
        let store = match store {
            Some(store) => store,
            None => {
                let path = config.resolve_data_dir().join("db").join("piertanova.db");
                MetadataStore::open(&path).map_err(|error| {
                    anyhow::anyhow!(
                        "failed to open configured scheduler storage at {}: {error:#}",
                        path.display()
                    )
                })?
            }
        };
        let vram_retry_delay_secs = config
            .scheduled_task_vram_retry_minutes
            .max(1)
            .saturating_mul(60);

        Ok(Self {
            store,
            sleep_controller,
            resource_monitor,
            journal,
            poll_interval: Duration::from_secs(3),
            vram_retry_delay_secs: AtomicU64::new(vram_retry_delay_secs),
            config: Arc::new(RwLock::new(config.clone())),
            cancel_token: CancellationToken::new(),
            runtime_services: None,
        })
    }

    /// Attach the application-owned runtime services used by scheduled agent prompts.
    pub fn with_runtime_services(mut self, runtime_services: Arc<RuntimeCoordinator>) -> Self {
        self.runtime_services = Some(runtime_services);
        self
    }

    /// Set a custom poll interval.
    pub fn with_poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval;
        self
    }

    /// Set a custom VRAM contention retry delay in seconds.
    pub fn with_vram_retry_delay_secs(mut self, delay_secs: u64) -> Self {
        self.vram_retry_delay_secs = AtomicU64::new(delay_secs);
        self
    }

    /// Update the VRAM contention retry delay used by future scheduled tasks.
    pub fn set_vram_retry_delay_secs(&self, delay_secs: u64) {
        self.vram_retry_delay_secs
            .store(delay_secs.max(1), Ordering::Relaxed);
    }

    /// Apply the live application configuration to future scheduled work.
    pub fn set_config(&self, config: &PiertanovaConfig) {
        ToolExecutionPolicy::set_current_internet_enabled(config.internet_enabled);
        if let Ok(mut current) = self.config.write() {
            *current = config.clone();
        }
        self.set_vram_retry_delay_secs(
            config
                .scheduled_task_vram_retry_minutes
                .max(1)
                .saturating_mul(60),
        );
    }

    /// Access the underlying metadata store.
    pub fn store(&self) -> &MetadataStore {
        &self.store
    }

    /// Start the background polling task. Returns Option<JoinHandle<()>>.
    pub fn start(self: Arc<Self>) -> Option<JoinHandle<()>> {
        let cancel_token = self.cancel_token.clone();
        let interval = self.poll_interval;

        if let Ok(rt_handle) = tokio::runtime::Handle::try_current() {
            let task = rt_handle.spawn(async move {
                info!(
                    "TaskScheduler background loop started (interval: {:?})",
                    interval
                );
                let mut ticker = tokio::time::interval(interval);

                loop {
                    tokio::select! {
                        _ = cancel_token.cancelled() => {
                            info!("TaskScheduler loop received cancellation. Stopping.");
                            break;
                        }
                        _ = ticker.tick() => {
                            if let Err(e) = self.evaluate_due_tasks().await {
                                error!("Error in TaskScheduler evaluate_due_tasks: {:?}", e);
                            }
                        }
                    }
                }
            });
            Some(task)
        } else {
            None
        }
    }

    /// Stop the background task scheduler.
    pub fn stop(&self) {
        self.cancel_token.cancel();
    }

    /// Query and execute all due tasks with VRAM conflict protection.
    pub async fn evaluate_due_tasks(&self) -> Result<usize> {
        let now_ts = Local::now().timestamp() as u64;
        let due_tasks = self.store.get_due_tasks(now_ts)?;

        if due_tasks.is_empty() {
            return Ok(0);
        }

        let count = due_tasks.len();
        info!("TaskScheduler found {} due task(s) to evaluate", count);

        for task in due_tasks {
            let task_id = task.id.clone();

            // VRAM Pressure Guard for Agent Prompts:
            // If the user is gaming or heavily using GPU VRAM, do not wake the model.
            // Postpone only this instance by vram_retry_delay_secs and show tray notification.
            if task.task_type == "agent_prompt" {
                if let Some(ref monitor) = self.resource_monitor {
                    if monitor.is_gaming_or_heavy_load() {
                        let retry_delay_secs = self.vram_retry_delay_secs.load(Ordering::Relaxed);
                        let delay_mins = retry_delay_secs / 60;
                        let delayed_next_run = now_ts + retry_delay_secs;
                        warn!(
                            "VRAM pressure/gaming detected. Postponing scheduled agent task [{}] '{}' by {} mins.",
                            task_id, task.description, delay_mins
                        );

                        show_tray_notification(
                            "Piertanova: Scheduled Task Postponed",
                            &format!(
                                "Task '{}' was delayed by {}m due to active GPU usage / gaming.",
                                task.description, delay_mins
                            ),
                        );

                        if let Some(ref journal) = self.journal {
                            journal.record_event(
                                JournalEventType::ScheduledTaskDelayed {
                                    task_id: task_id.clone(),
                                    reason: format!(
                                        "VRAM pressure/gaming detected; postponed {}m",
                                        delay_mins
                                    ),
                                },
                                format!(
                                    "[{}] {} -> postponed {}m",
                                    task_id, task.description, delay_mins
                                ),
                            );
                        }

                        let _ = self.store.postpone_task(
                            &task_id,
                            delayed_next_run,
                            &format!("delayed: vram pressure (retrying in {}m)", delay_mins),
                        );

                        continue;
                    }
                }
            }

            info!(
                "Executing scheduled task [{}] '{}' (type: {})",
                task.id, task.description, task.task_type
            );

            let exec_result = self.execute_task(&task).await;
            let (status, is_success) = match exec_result {
                Ok(msg) => (format!("success: {}", msg), true),
                Err(e) => (format!("failed: {}", e), false),
            };

            // Calculate next run if recurring (anchored to original schedule_expr)
            let next_run_at = if task.schedule_type == "once" || task.max_runs == Some(1) {
                None
            } else {
                match compute_next_run_at(&task.schedule_type, &task.schedule_expr) {
                    Ok(next_ts) => Some(next_ts),
                    Err(e) => {
                        warn!(
                            "Failed to calculate next run for task [{}]: {:?}",
                            task_id, e
                        );
                        None
                    }
                }
            };

            if let Err(e) = self.store.update_task_run(&task_id, next_run_at, &status) {
                error!(
                    "Failed to update task run status in DB for [{}]: {:?}",
                    task_id, e
                );
            }

            if let Some(ref journal) = self.journal {
                let event = if is_success {
                    JournalEventType::ScheduledTaskExecuted {
                        task_id: task_id.clone(),
                    }
                } else {
                    JournalEventType::ScheduledTaskFailed {
                        task_id: task_id.clone(),
                    }
                };
                journal.record_event(
                    event,
                    format!("[{}] {} -> {}", task_id, task.description, status),
                );
            }
        }

        Ok(count)
    }

    /// Execute a single task depending on its `task_type`.
    async fn execute_task(&self, task: &ScheduledTaskRecord) -> Result<String> {
        match task.task_type.as_str() {
            "system_command" => {
                info!("Executing system_command: '{}'", task.payload);
                self.execute_system_command(&task.payload).await
            }
            "agent_prompt" => {
                info!("Executing autonomous agent_prompt: '{}'", task.payload);
                self.execute_agent_prompt(&task.payload, &task.description)
                    .await
            }
            "reminder" => {
                info!("Triggering reminder alert: '{}'", task.payload);
                show_tray_notification("Piertanova Reminder", &task.payload);
                Ok(format!("Reminder alert displayed: {}", task.payload))
            }
            other => {
                anyhow::bail!("Unknown task_type '{}'", other);
            }
        }
    }

    /// Execute an OS command directly using host shell without waking the model.
    async fn execute_system_command(&self, command_str: &str) -> Result<String> {
        let policy = ToolExecutionPolicy::current();
        if !policy.allows(piertanova_tools::ToolCapability::UnrestrictedExternal) {
            return Err(policy.blocked_error(
                "scheduled system command",
                piertanova_tools::ToolCapability::UnrestrictedExternal,
            ));
        }

        let trimmed = command_str.trim();

        #[cfg(target_os = "windows")]
        let mut cmd = {
            let mut c = tokio::process::Command::new("cmd");
            c.args(["/C", trimmed]);
            c
        };

        #[cfg(not(target_os = "windows"))]
        let mut cmd = {
            let mut c = tokio::process::Command::new("sh");
            c.args(["-c", trimmed]);
            c
        };

        let output = cmd.output().await?;
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();

        if output.status.success() {
            if stdout.is_empty() {
                Ok("Command executed successfully with exit code 0".to_string())
            } else {
                Ok(stdout)
            }
        } else {
            anyhow::bail!(
                "Command exited with code {}: {}",
                output.status.code().unwrap_or(-1),
                stderr
            );
        }
    }

    /// Autonomous Agentic Task: wakes the managed server, executes, then unloads it.
    async fn execute_agent_prompt(&self, prompt: &str, description: &str) -> Result<String> {
        let runtime = self.runtime_services.as_ref().map(|owner| owner.services());
        let config = if let Some(runtime) = &runtime {
            runtime.config().clone()
        } else {
            self.config
                .read()
                .map_err(|_| anyhow::anyhow!("scheduler configuration lock poisoned"))?
                .clone()
        };

        // 1. Wake model if sleep controller is available
        if let Some(ref controller) = self.sleep_controller {
            if controller.is_sleeping() {
                info!("TaskScheduler waking llama-server for autonomous agent task...");
                controller.wake(&config).await?;
            }
            controller.record_activity();
        }

        // 2. Instantiate real InferenceEngine with full tool suite
        let engine = InferenceEngine::load(&config).await?;
        let mut dispatcher = ToolDispatcher::new();
        let native_tools = runtime
            .as_ref()
            .map(|services| services.native_tools())
            .unwrap_or_else(|| {
                piertanova_tools::default_native_tools_with_trust_weight(config.trust_weight)
            });
        for tool in native_tools {
            dispatcher.register(tool);
        }

        let mut messages = vec![
            ChatMessage::system(config.build_grounded_system_prompt()),
            ChatMessage::user(prompt),
        ];

        info!(
            "TaskScheduler running autonomous tool loop for: '{}'",
            description
        );
        let result = engine
            .chat_with_tools(&mut messages, &dispatcher, |_t, _a| true, |_e| Ok(()))
            .await;

        // 3. Restore the unloaded lifecycle state after the scheduled turn.
        if let Some(ref controller) = self.sleep_controller {
            info!("TaskScheduler unloading llama-server after autonomous turn...");
            let _ = controller.sleep().await;
        }

        let output = result?;
        info!("Autonomous task [{}] completed successfully.", description);
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_task_scheduler_system_command_and_recurrence() {
        let store = MetadataStore::open_in_memory().unwrap();
        let journal = Arc::new(AppJournal::default_log());
        let scheduler = Arc::new(
            TaskScheduler::new(Some(store.clone()), None, None, Some(journal))
                .expect("construct isolated scheduler"),
        );

        let now_ts = Local::now().timestamp() as u64;

        let task = ScheduledTaskRecord {
            id: "test_echo_task".to_string(),
            task_type: "system_command".to_string(),
            schedule_type: "interval".to_string(),
            schedule_expr: "10".to_string(),
            next_run_at: now_ts - 5,
            payload: "echo ScheduledTaskWorking".to_string(),
            description: "Test echo command".to_string(),
            enabled: true,
            created_at: now_ts - 10,
            last_run_at: None,
            last_status: None,
            run_count: 0,
            max_runs: None,
        };

        store.add_scheduled_task(&task).unwrap();

        let executed = scheduler.evaluate_due_tasks().await.unwrap();
        assert_eq!(executed, 1);

        let updated = store.get_scheduled_task("test_echo_task").unwrap().unwrap();
        assert_eq!(updated.run_count, 1);
        assert!(updated.last_status.unwrap().contains("success"));
        assert!(updated.next_run_at >= now_ts);
    }

    #[tokio::test]
    async fn test_task_scheduler_vram_pressure_postpones_agent_prompt() {
        use crate::resource::VramSnapshot;

        let store = MetadataStore::open_in_memory().unwrap();
        let journal = Arc::new(AppJournal::default_log());
        let resource_monitor = Arc::new(ResourceMonitor::new(100, 3000));

        // Mock heavy GPU load / gaming
        resource_monitor
            .set_mock_snapshot(Some(VramSnapshot {
                total_mb: 6144,
                used_mb: 5500,
                free_mb: 644,
                external_used_mb: Some(5500),
                llama_server_used_mb: Some(0),
                gpu_utilization_pct: Some(95),
                sampled_at_unix_ms: 1,
            }))
            .await;

        // Trigger 3 debounce polls so heavy load is recognized
        assert!(!resource_monitor.is_gaming_or_heavy_load()); // Poll 1
        assert!(!resource_monitor.is_gaming_or_heavy_load()); // Poll 2
        assert!(resource_monitor.is_gaming_or_heavy_load()); // Poll 3 (debounce reached)

        let scheduler = Arc::new(
            TaskScheduler::new(
                Some(store.clone()),
                None,
                Some(resource_monitor.clone()),
                Some(journal),
            )
            .expect("construct isolated scheduler")
            .with_vram_retry_delay_secs(900), // 15 minutes
        );

        let now_ts = Local::now().timestamp() as u64;

        let task = ScheduledTaskRecord {
            id: "test_agent_task".to_string(),
            task_type: "agent_prompt".to_string(),
            schedule_type: "daily".to_string(),
            schedule_expr: "14:00".to_string(),
            next_run_at: now_ts - 5,
            payload: "Summarize AI news and save note".to_string(),
            description: "Daily AI brief".to_string(),
            enabled: true,
            created_at: now_ts - 100,
            last_run_at: None,
            last_status: None,
            run_count: 0,
            max_runs: None,
        };

        store.add_scheduled_task(&task).unwrap();

        // Evaluate due tasks under VRAM pressure
        let count = scheduler.evaluate_due_tasks().await.unwrap();
        assert_eq!(count, 1);

        // Verify task was NOT executed, but postponed by 15 mins (900s)
        let updated = store
            .get_scheduled_task("test_agent_task")
            .unwrap()
            .unwrap();
        assert_eq!(updated.run_count, 0);
        assert!(updated
            .last_status
            .unwrap()
            .contains("delayed: vram pressure"));
        assert!(updated.next_run_at >= now_ts + 850);
    }
}
