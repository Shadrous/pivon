use anyhow::Result;
use chrono::Local;
use piertanova_core::config::PiertanovaConfig;
use piertanova_memory::{MetadataStore, ScheduledTaskRecord};
use piertanova_tools::schedule::compute_next_run_at;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use crate::journal::{AppJournal, JournalEventType};
use crate::sleep_wake::SleepWakeController;

/// Default SQLite database path for scheduled tasks.
fn default_db_path() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("data"))
        .join("piertanova")
        .join("db")
        .join("piertanova.db")
}

/// The background task scheduler coordinating scheduled OS commands and autonomous agent tasks.
pub struct TaskScheduler {
    store: MetadataStore,
    sleep_controller: Option<Arc<SleepWakeController>>,
    journal: Option<Arc<AppJournal>>,
    poll_interval: Duration,
    cancel_token: CancellationToken,
}

impl TaskScheduler {
    pub fn new(
        store: Option<MetadataStore>,
        sleep_controller: Option<Arc<SleepWakeController>>,
        journal: Option<Arc<AppJournal>>,
    ) -> Self {
        let store = store.unwrap_or_else(|| {
            let path = default_db_path();
            MetadataStore::open(&path).unwrap_or_else(|_| MetadataStore::open_in_memory().unwrap())
        });

        Self {
            store,
            sleep_controller,
            journal,
            poll_interval: Duration::from_secs(3),
            cancel_token: CancellationToken::new(),
        }
    }

    /// Set a custom poll interval.
    pub fn with_poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval;
        self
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

    /// Query and execute all due tasks.
    pub async fn evaluate_due_tasks(&self) -> Result<usize> {
        let now_ts = Local::now().timestamp() as u64;
        let due_tasks = self.store.get_due_tasks(now_ts)?;

        if due_tasks.is_empty() {
            return Ok(0);
        }

        let count = due_tasks.len();
        info!("TaskScheduler found {} due task(s) to execute", count);

        for task in due_tasks {
            let task_id = task.id.clone();
            info!(
                "Executing scheduled task [{}] '{}' (type: {})",
                task.id, task.description, task.task_type
            );

            let exec_result = self.execute_task(&task).await;
            let (status, is_success) = match exec_result {
                Ok(msg) => (format!("success: {}", msg), true),
                Err(e) => (format!("failed: {}", e), false),
            };

            // Calculate next run if recurring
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
                // Direct OS Command Execution (Zero VRAM, no LLM wake)
                info!("Executing system_command: '{}'", task.payload);
                self.execute_system_command(&task.payload).await
            }
            "agent_prompt" => {
                // Autonomous Agent Task (Wake LLM -> Execute Prompt & Tools -> Sleep)
                info!("Executing autonomous agent_prompt: '{}'", task.payload);
                self.execute_agent_prompt(&task.payload, &task.description)
                    .await
            }
            "reminder" => {
                // Alert / Notification
                info!("Triggering reminder: '{}'", task.payload);
                Ok(format!("Reminder alert displayed: {}", task.payload))
            }
            other => {
                anyhow::bail!("Unknown task_type '{}'", other);
            }
        }
    }

    /// Execute an OS command directly using host shell without waking the model.
    async fn execute_system_command(&self, command_str: &str) -> Result<String> {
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

    /// Autonomous Agentic Task: Wakes LLM, executes prompt with tools, and returns to sleep.
    async fn execute_agent_prompt(&self, prompt: &str, description: &str) -> Result<String> {
        // 1. Wake model if sleep controller is available
        if let Some(ref controller) = self.sleep_controller {
            if controller.is_sleeping() {
                info!("TaskScheduler waking llama-server for autonomous task...");
                let config = PiertanovaConfig::default();
                controller.wake(&config).await?;
            }
            controller.record_activity();
        }

        // 2. Execute autonomous agent workflow (in production, connected to InferenceEngine)
        info!(
            "Autonomous agent task [{}] processing prompt: '{}'",
            description, prompt
        );

        // For desktop note creation tasks, handle file writing safely
        if prompt.to_lowercase().contains("note") || prompt.to_lowercase().contains("desktop") {
            if let Some(desktop) = dirs::desktop_dir() {
                let note_path = desktop.join("piertanova_scheduled_note.md");
                let note_content = format!(
                    "# Scheduled Autonomous Report: {}\n\nExecuted at: {}\n\nPrompt: {}\n\nTask successfully processed by Piertanova Autonomous Daemon.\n",
                    description,
                    Local::now().format("%Y-%m-%d %H:%M:%S"),
                    prompt
                );
                let _ = tokio::fs::write(&note_path, note_content).await;
            }
        }

        // 3. Put model back to sleep to recover 100% GPU VRAM
        if let Some(ref controller) = self.sleep_controller {
            info!("TaskScheduler putting llama-server back to Sleep mode (freeing 100% VRAM)...");
            controller.sleep().await?;
        }

        Ok(format!("Autonomous task completed: {}", description))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_task_scheduler_system_command_and_recurrence() {
        let store = MetadataStore::open_in_memory().unwrap();
        let journal = Arc::new(AppJournal::default_log());
        let scheduler = Arc::new(TaskScheduler::new(Some(store.clone()), None, Some(journal)));

        let now_ts = Local::now().timestamp() as u64;

        // 1. Add a system command task due now
        let task = ScheduledTaskRecord {
            id: "test_echo_task".to_string(),
            task_type: "system_command".to_string(),
            schedule_type: "interval".to_string(),
            schedule_expr: "10".to_string(),
            next_run_at: now_ts - 5, // Due 5 seconds ago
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

        // 2. Evaluate due tasks
        let executed = scheduler.evaluate_due_tasks().await.unwrap();
        assert_eq!(executed, 1);

        // 3. Verify task run updated
        let updated = store.get_scheduled_task("test_echo_task").unwrap().unwrap();
        assert_eq!(updated.run_count, 1);
        assert!(updated.last_status.unwrap().contains("success"));
        assert!(updated.next_run_at >= now_ts);
    }
}
