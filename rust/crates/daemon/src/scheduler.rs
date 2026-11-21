use anyhow::Result;
use chrono::Local;
use piertanova_core::config::PiertanovaConfig;
use piertanova_core::context::ContextManager;
use piertanova_core::engine::{ChatMessage, InferenceEngine, ToolEngineEvent};
#[cfg(test)]
use piertanova_core::process::LifecycleState;
use piertanova_core::process::ProcessRegistry;
use piertanova_core::tool_dispatch::{
    cleanup_is_uncertain, cleanup_status, CleanupStatus, ToolDispatcher,
};
use piertanova_core::RuntimeCoordinator;
use piertanova_memory::metadata::ScheduledTaskRunRecord;
use piertanova_memory::{MetadataStore, ScheduledTaskRecord};
use piertanova_tools::{schedule::compute_next_run_at, ToolCapability, ToolExecutionPolicy};
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
#[cfg(test)]
use std::{future::Future, pin::Pin};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

#[cfg(test)]
type ScheduledTaskFuture = Pin<Box<dyn Future<Output = Result<String>> + Send>>;

#[cfg(test)]
trait ScheduledTaskExecutor: Send + Sync {
    fn execute(&self, task: &ScheduledTaskRecord) -> ScheduledTaskFuture;
}

use crate::journal::{AppJournal, JournalEventType};
use crate::resource::ResourceMonitor;
use crate::sleep_wake::SleepWakeController;
use crate::windows::show_tray_notification;

struct ScheduledExecution {
    status: &'static str,
    result: Option<String>,
    error: Option<String>,
    transcript_ref: Option<String>,
}

impl ScheduledExecution {
    fn success(result: impl Into<String>) -> Self {
        Self {
            status: "success",
            result: Some(result.into()),
            error: None,
            transcript_ref: None,
        }
    }

    fn attention(error: impl Into<String>, transcript_ref: Option<String>) -> Self {
        Self {
            status: "needs-attention",
            result: None,
            error: Some(error.into()),
            transcript_ref,
        }
    }

    fn review(error: impl Into<String>, transcript_ref: Option<String>) -> Self {
        Self {
            status: "needs-review",
            result: None,
            error: Some(error.into()),
            transcript_ref,
        }
    }

    fn cancelled(transcript_ref: Option<String>) -> Self {
        Self {
            status: "cancelled",
            result: None,
            error: Some("cancellation requested; process cleanup was observed".to_string()),
            transcript_ref,
        }
    }

    fn failed(error: impl Into<String>, result: Option<String>) -> Self {
        Self {
            status: "failed",
            result,
            error: Some(error.into()),
            transcript_ref: None,
        }
    }
}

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
    active_runs: Mutex<HashMap<String, (String, CancellationToken)>>,
    runtime_services: Option<Arc<RuntimeCoordinator>>,
    #[cfg(test)]
    test_executor: Option<Arc<dyn ScheduledTaskExecutor>>,
    #[cfg(test)]
    claim_barrier: Option<Arc<tokio::sync::Barrier>>,
    #[cfg(test)]
    admission_barrier: Option<Arc<tokio::sync::Barrier>>,
    #[cfg(test)]
    execution_barrier: Option<Arc<tokio::sync::Barrier>>,
    #[cfg(test)]
    test_mcp_tools: Option<Result<Vec<Arc<dyn piertanova_tools::Tool>>, String>>,
    #[cfg(test)]
    test_http_fixture: bool,
    #[cfg(test)]
    test_notification_factory: Option<Arc<dyn crate::windows::NotificationChildFactory>>,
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
            active_runs: Mutex::new(HashMap::new()),
            runtime_services: None,
            #[cfg(test)]
            test_executor: None,
            #[cfg(test)]
            claim_barrier: None,
            #[cfg(test)]
            admission_barrier: None,
            #[cfg(test)]
            execution_barrier: None,
            #[cfg(test)]
            test_mcp_tools: None,
            #[cfg(test)]
            test_http_fixture: false,
            #[cfg(test)]
            test_notification_factory: None,
        })
    }

    /// Attach the application-owned runtime services used by scheduled agent prompts.
    pub fn with_runtime_services(mut self, runtime_services: Arc<RuntimeCoordinator>) -> Self {
        self.runtime_services = Some(runtime_services);
        self
    }

    #[cfg(test)]
    fn with_test_executor(mut self, executor: Arc<dyn ScheduledTaskExecutor>) -> Self {
        self.test_executor = Some(executor);
        self
    }

    #[cfg(test)]
    fn with_claim_barrier(mut self, barrier: Arc<tokio::sync::Barrier>) -> Self {
        self.claim_barrier = Some(barrier);
        self
    }

    #[cfg(all(test, windows))]
    fn with_admission_barrier(mut self, barrier: Arc<tokio::sync::Barrier>) -> Self {
        self.admission_barrier = Some(barrier);
        self
    }

    #[cfg(test)]
    fn with_execution_barrier(mut self, barrier: Arc<tokio::sync::Barrier>) -> Self {
        self.execution_barrier = Some(barrier);
        self
    }

    #[cfg(test)]
    fn with_mcp_tools(
        mut self,
        tools: Result<Vec<Arc<dyn piertanova_tools::Tool>>, String>,
    ) -> Self {
        self.test_mcp_tools = Some(tools);
        self
    }

    #[cfg(test)]
    fn with_http_fixture(mut self) -> Self {
        self.test_http_fixture = true;
        self
    }

    #[cfg(test)]
    fn with_notification_factory(
        mut self,
        factory: Arc<dyn crate::windows::NotificationChildFactory>,
    ) -> Self {
        self.test_notification_factory = Some(factory);
        self
    }

    async fn show_notification(&self, title: &str, message: &str) -> Result<()> {
        #[cfg(test)]
        if let Some(factory) = &self.test_notification_factory {
            return crate::windows::show_tray_notification_with_factory(
                factory.as_ref(),
                title,
                message,
            )
            .await;
        }

        show_tray_notification(title, message).await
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

    /// Cancel future occurrences and request cleanup of the currently active run.
    /// The durable run remains running until its effect cleanup is observed.
    pub fn cancel_scheduled_task(&self, task_id: &str) -> Result<bool> {
        let changed = self.store.request_cancel_scheduled_task(task_id)?;
        if changed {
            let active_runs = self
                .active_runs
                .lock()
                .map_err(|_| anyhow::anyhow!("active scheduled-run lock poisoned"))?;
            for (active_task_id, token) in active_runs.values() {
                if active_task_id == task_id {
                    token.cancel();
                }
            }
        }
        Ok(changed)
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
        // Claim, postpone, run and terminal-result writes all belong to one
        // admitted evaluation. Restore must wait until this future has
        // observed every final write and cleanup path.
        let _runtime_lease = self.runtime_services.as_ref().map(|owner| owner.services());
        let now_ts = Local::now().timestamp() as u64;
        self.store.recover_interrupted_scheduled_task_runs()?;
        let due_tasks = self.store.get_due_tasks(now_ts)?;

        if due_tasks.is_empty() {
            return Ok(0);
        }

        let due_count = due_tasks.len();
        info!("TaskScheduler found {} due task(s) to evaluate", due_count);
        let mut claimed_count = 0;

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

                        if let Err(error) = self
                            .show_notification(
                                "Piertanova: Scheduled Task Postponed",
                                &format!(
                                "Task '{}' was delayed by {}m due to active GPU usage / gaming.",
                                task.description, delay_mins
                            ),
                            )
                            .await
                        {
                            warn!("Scheduled-task postponement notification failed: {error:#}");
                        }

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

                        claimed_count += 1;

                        continue;
                    }
                }
            }

            #[cfg(test)]
            if let Some(barrier) = &self.claim_barrier {
                barrier.wait().await;
                barrier.wait().await;
            }

            let Some(run) = self
                .store
                .claim_scheduled_task_run(&task.id, task.next_run_at)?
            else {
                continue;
            };
            let Some(effective_task) = self.store.get_scheduled_task(&task.id)? else {
                continue;
            };

            // Publish the per-run cancellation owner before crossing the
            // durable effect-admission fence. A concurrent API cancellation
            // either cancels the still-claimed row (so admission fails), or
            // observes this token after the row becomes running.
            let run_cancel = self.cancel_token.child_token();
            let registration_error = match self.active_runs.lock() {
                Ok(active_runs)
                    if active_runs
                        .values()
                        .any(|(active_task_id, _)| active_task_id == &effective_task.id) =>
                {
                    Some("another run already owns this task's cancellation slot")
                }
                Ok(mut active_runs) => {
                    active_runs.insert(
                        run.run_id.clone(),
                        (effective_task.id.clone(), run_cancel.clone()),
                    );
                    None
                }
                Err(_) => Some("active scheduled-run lock poisoned"),
            };
            if let Some(reason) = registration_error {
                self.store.finish_scheduled_task_run(
                    &run.run_id,
                    "needs-attention",
                    None,
                    None,
                    Some(&format!("{reason}; no effect was admitted")),
                    None,
                )?;
                continue;
            }

            #[cfg(test)]
            if let Some(barrier) = &self.admission_barrier {
                barrier.wait().await;
                barrier.wait().await;
            }

            let started = match self.store.mark_scheduled_task_run_started(&run.run_id) {
                Ok(started) => started,
                Err(error) => {
                    self.active_runs
                        .lock()
                        .map_err(|_| anyhow::anyhow!("active scheduled-run lock poisoned"))?
                        .remove(&run.run_id);
                    return Err(error);
                }
            };
            if !started {
                self.active_runs
                    .lock()
                    .map_err(|_| anyhow::anyhow!("active scheduled-run lock poisoned"))?
                    .remove(&run.run_id);
                continue;
            }
            claimed_count += 1;

            #[cfg(test)]
            if let Some(barrier) = &self.execution_barrier {
                barrier.wait().await;
                barrier.wait().await;
            }

            info!(
                "Executing scheduled task [{}] '{}' (type: {})",
                effective_task.id, effective_task.description, effective_task.task_type
            );

            let execution = self
                .execute_task_with_durable_cancellation(&run, &effective_task, run_cancel)
                .await;
            self.active_runs
                .lock()
                .map_err(|_| anyhow::anyhow!("active scheduled-run lock poisoned"))?
                .remove(&run.run_id);
            let run_status = execution.status;
            let result = execution.result.as_deref();
            let error = execution.error.as_deref();
            let is_success = run_status == "success";

            // Calculate next run if recurring (anchored to original schedule_expr)
            let next_run_at = if !is_success
                || effective_task.schedule_type == "once"
                || effective_task
                    .max_runs
                    .is_some_and(|max_runs| effective_task.run_count.saturating_add(1) >= max_runs)
            {
                None
            } else {
                match compute_next_run_at(
                    &effective_task.schedule_type,
                    &effective_task.schedule_expr,
                ) {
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

            self.store.finish_scheduled_task_run(
                &run.run_id,
                run_status,
                result,
                execution.transcript_ref.as_deref(),
                error,
                next_run_at,
            )?;

            let status = match (result, error) {
                (Some(result), _) => format!("success: {result}"),
                (_, Some(error)) => format!("{run_status}: {error}"),
                _ => run_status.to_string(),
            };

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

        Ok(claimed_count)
    }

    async fn wait_for_durable_cancellation(&self, run: &ScheduledTaskRunRecord) -> Result<()> {
        loop {
            if self.store.is_scheduled_task_run_cancel_requested(
                &run.run_id,
                &run.owner_id,
                run.task_revision,
            )? {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Keep the effect future alive until it has observed cleanup after durable cancellation.
    async fn execute_task_with_durable_cancellation(
        &self,
        run: &ScheduledTaskRunRecord,
        task: &ScheduledTaskRecord,
        cancel_token: CancellationToken,
    ) -> ScheduledExecution {
        let execution = self.execute_task(task, cancel_token.clone());
        tokio::pin!(execution);
        let cancellation = self.wait_for_durable_cancellation(run);
        tokio::pin!(cancellation);

        tokio::select! {
            outcome = &mut execution => outcome,
            cancellation_result = &mut cancellation => {
                cancel_token.cancel();
                match cancellation_result {
                    Ok(()) => execution.await,
                    Err(error) => {
                        let outcome = execution.await;
                        ScheduledExecution::review(
                            format!(
                                "run cancellation monitor failed; effect stopped with status {}; cleanup evidence: {error:#}",
                                outcome.status,
                            ),
                            outcome.transcript_ref,
                        )
                    }
                }
            }
        }
    }

    /// Execute a single task depending on its `task_type`.
    async fn execute_task(
        &self,
        task: &ScheduledTaskRecord,
        cancel_token: CancellationToken,
    ) -> ScheduledExecution {
        #[cfg(test)]
        if let Some(executor) = &self.test_executor {
            return match executor.execute(task).await {
                Ok(result) => ScheduledExecution::success(result),
                Err(error) => Self::execution_error(error, None),
            };
        }
        match task.task_type.as_str() {
            "system_command" => {
                if task.permission_policy != "exact_system_command" {
                    return ScheduledExecution::attention(
                        "scheduled system command requires exact_system_command policy",
                        None,
                    );
                }
                info!("Executing system_command: '{}'", task.payload);
                match self
                    .execute_system_command(&task.payload, &cancel_token)
                    .await
                {
                    Ok(result) if result.exit_code == Some(0) => {
                        ScheduledExecution::success(result.output)
                    }
                    Ok(result) => ScheduledExecution::failed(
                        format!(
                            "scheduled command exited with code {}",
                            result
                                .exit_code
                                .map(|code| code.to_string())
                                .unwrap_or_else(|| "unknown".to_string())
                        ),
                        Some(result.output),
                    ),
                    Err(error) if cancel_token.is_cancelled() => {
                        Self::cancellation_error(error, None)
                    }
                    Err(error) => Self::execution_error(error, None),
                }
            }
            "agent_prompt" => {
                if task.permission_policy != "bounded_local_reads" {
                    return ScheduledExecution::attention(
                        "scheduled agent prompt requires bounded_local_reads policy",
                        None,
                    );
                }
                info!("Executing autonomous agent_prompt: '{}'", task.payload);
                let outcome = self
                    .execute_agent_prompt(&task.payload, &task.description, cancel_token.clone())
                    .await;
                if cancel_token.is_cancelled() && outcome.status == "needs-attention" {
                    ScheduledExecution::cancelled(outcome.transcript_ref)
                } else {
                    outcome
                }
            }
            "reminder" => {
                if task.permission_policy != "notify_only" {
                    return ScheduledExecution::attention(
                        "scheduled reminder requires notify_only policy",
                        None,
                    );
                }
                info!("Triggering reminder alert: '{}'", task.payload);
                match self
                    .show_notification("Piertanova Reminder", &task.payload)
                    .await
                {
                    Ok(()) => ScheduledExecution::success(format!(
                        "Reminder submitted for display: {}",
                        task.payload
                    )),
                    Err(error)
                        if cleanup_is_uncertain(&error)
                            || error.to_string().to_ascii_lowercase().contains("uncertain") =>
                    {
                        ScheduledExecution::review(
                            format!("notification submission cleanup is uncertain: {error:#}"),
                            None,
                        )
                    }
                    Err(error) => ScheduledExecution::failed(
                        format!("notification submission failed: {error:#}"),
                        None,
                    ),
                }
            }
            other => ScheduledExecution::attention(format!("Unknown task_type '{other}'"), None),
        }
    }

    fn execution_error(error: anyhow::Error, transcript_ref: Option<String>) -> ScheduledExecution {
        if cleanup_is_uncertain(&error)
            || error.to_string().to_ascii_lowercase().contains("uncertain")
        {
            ScheduledExecution::review(format!("{error:#}"), transcript_ref)
        } else {
            ScheduledExecution::attention(format!("{error:#}"), transcript_ref)
        }
    }

    fn cancellation_error(
        error: anyhow::Error,
        transcript_ref: Option<String>,
    ) -> ScheduledExecution {
        match cleanup_status(&error) {
            Some(CleanupStatus::Observed) => return ScheduledExecution::cancelled(transcript_ref),
            Some(CleanupStatus::Incomplete | CleanupStatus::Uncertain) => {
                return ScheduledExecution::review(
                    format!("cancellation cleanup is uncertain: {error:#}"),
                    transcript_ref,
                )
            }
            None => {}
        }
        if cleanup_is_uncertain(&error)
            || error.to_string().to_ascii_lowercase().contains("uncertain")
        {
            ScheduledExecution::review(
                format!("cancellation cleanup is uncertain: {error:#}"),
                transcript_ref,
            )
        } else {
            ScheduledExecution::cancelled(transcript_ref)
        }
    }

    fn scheduled_tool_allowed(
        dispatcher: &ToolDispatcher,
        tool: &str,
        args: &serde_json::Value,
    ) -> bool {
        let Some(tool_impl) = dispatcher.get(tool) else {
            return false;
        };
        let capability = tool_impl.capability(args);
        capability == ToolCapability::LocalOnly
            && matches!(dispatcher.mutation_for_args(tool, args), Ok(false))
            && ToolExecutionPolicy::new(false).allows(capability)
    }

    /// Execute an OS command directly using host shell without waking the model.
    async fn execute_system_command(
        &self,
        command_str: &str,
        cancel_token: &CancellationToken,
    ) -> Result<piertanova_tools::ToolExecutionResult> {
        let policy = ToolExecutionPolicy::current();
        if !policy.allows(ToolCapability::UnrestrictedExternal) {
            return Err(policy.blocked_error(
                "scheduled system command",
                ToolCapability::UnrestrictedExternal,
            ));
        }

        let mut dispatcher = ToolDispatcher::with_policy(policy);
        dispatcher.register(Arc::new(piertanova_tools::ShellExecTool::default()));
        dispatcher
            .dispatch_with_cancellation_result(
                "shell_exec",
                json!({"command": command_str}),
                Some(cancel_token),
            )
            .await
    }

    /// Autonomous Agentic Task: wakes the managed server, executes, then unloads it.
    async fn execute_agent_prompt(
        &self,
        prompt: &str,
        description: &str,
        cancel_token: CancellationToken,
    ) -> ScheduledExecution {
        let runtime_lease = self.runtime_services.as_ref().map(|owner| owner.services());
        let config = match runtime_lease.as_ref() {
            Some(runtime) => runtime.config().clone(),
            None => match self.config.read() {
                Ok(config) => config.clone(),
                Err(_) => {
                    return ScheduledExecution::attention(
                        "scheduler configuration lock poisoned",
                        None,
                    )
                }
            },
        };
        let context_manager = match &self.runtime_services {
            Some(runtime) => ContextManager::new_with_runtime(self.store.clone(), runtime.clone()),
            None => ContextManager::new(self.store.clone(), &config),
        };
        let session = match context_manager
            .create_session(Some(&format!("Scheduled task: {description}")), None)
        {
            Ok(session) => session,
            Err(error) => return Self::execution_error(error, None),
        };
        let transcript_ref = Some(session.id.clone());
        let mut session_context = match context_manager.bind_session(Some(&session.id)) {
            Ok(context) => context,
            Err(error) => return Self::execution_error(error, transcript_ref),
        };
        if let Err(error) = context_manager.record_user_message_in(&mut session_context, prompt) {
            return Self::execution_error(error, transcript_ref);
        }

        let mut scheduled_config = config.clone();
        // Scheduled prompts never inherit an interactive confirmation bypass:
        // every mutating or external tool must be rejected by the bounded policy
        // below, even when the foreground setting is permissive.
        scheduled_config.require_tool_confirmation = true;
        let was_sleeping = self
            .sleep_controller
            .as_ref()
            .is_some_and(|controller| controller.is_sleeping());
        // This instance-scoped policy allows argument-specific local reads and
        // blocks every public-network or unrestricted external effect at the
        // dispatch boundary, including configured MCP tools.
        let mut dispatcher = ToolDispatcher::with_policy(ToolExecutionPolicy::new(false));
        let native_tools = runtime_lease
            .as_ref()
            .map(|runtime| runtime.native_tools())
            .unwrap_or_else(|| {
                piertanova_tools::default_native_tools_with_trust_weight(config.trust_weight)
            });
        dispatcher.register_all(native_tools);

        let mut mcp_error = None;
        if config.internet_enabled
            && ToolExecutionPolicy::current().allows(ToolCapability::UnrestrictedExternal)
        {
            #[cfg(test)]
            let mcp_result = if let Some(result) = self.test_mcp_tools.clone() {
                result
            } else {
                piertanova_core::mcp::configured_mcp_tools(&config)
                    .await
                    .map_err(|error| format!("{error:#}"))
            };
            #[cfg(not(test))]
            let mcp_result = piertanova_core::mcp::configured_mcp_tools(&config)
                .await
                .map_err(|error| format!("{error:#}"));
            match mcp_result {
                Ok(tools) => dispatcher.register_all(tools),
                Err(error) => mcp_error = Some(format!("configured MCP unavailable: {error}")),
            }
        }

        let mut messages = vec![
            ChatMessage::system(scheduled_config.build_grounded_system_prompt()),
            ChatMessage::user(prompt),
        ];
        let mut attention_reason = mcp_error.clone();
        let operation = async {
            if let Some(controller) = &self.sleep_controller {
                if was_sleeping {
                    info!("TaskScheduler waking llama-server for autonomous agent task...");
                    controller.wake(&scheduled_config).await?;
                }
                controller.record_activity();
            }

            info!(
                "TaskScheduler running autonomous tool loop for: '{}' with {} configured tools",
                description,
                dispatcher.len()
            );
            #[cfg(test)]
            let engine = if self.test_http_fixture {
                InferenceEngine::with_test_http_transport(&scheduled_config)?
            } else {
                InferenceEngine::load(&scheduled_config).await?
            };
            #[cfg(not(test))]
            let engine = InferenceEngine::load(&scheduled_config).await?;
            let approval_dispatcher = dispatcher.clone();
            engine
                .chat_with_tools_async_approval_streaming(
                    &mut messages,
                    &dispatcher,
                    move |_call_id, tool, args| {
                        let dispatcher = approval_dispatcher.clone();
                        async move { Self::scheduled_tool_allowed(&dispatcher, &tool, &args) }
                    },
                    |event| {
                        match event {
                            ToolEngineEvent::AssistantToolCalls { calls } => {
                                context_manager.record_assistant_message_in(
                                    &mut session_context,
                                    None,
                                    Some(calls),
                                )?;
                            }
                            ToolEngineEvent::ToolResult {
                                call_id,
                                name,
                                output,
                                success,
                                sources,
                            } => {
                                if !success {
                                    attention_reason.get_or_insert_with(|| {
                                        format!(
                                            "scheduled tool '{}' was denied or failed: {}",
                                            name, output
                                        )
                                    });
                                }
                                context_manager.record_tool_message_with_sources_in(
                                    &mut session_context,
                                    output,
                                    call_id,
                                    name,
                                    sources,
                                )?;
                            }
                            ToolEngineEvent::CallingTool { .. }
                            | ToolEngineEvent::GenerationStopped { .. }
                            | ToolEngineEvent::RepeatedToolFailure { .. }
                            | ToolEngineEvent::Decision { .. } => {}
                        }
                        Ok(())
                    },
                    |_| {},
                    Some(cancel_token.clone()),
                )
                .await
        }
        .await;

        let restore = async {
            if !was_sleeping {
                return Ok::<(), anyhow::Error>(());
            }
            let Some(controller) = &self.sleep_controller else {
                return Ok(());
            };
            if ProcessRegistry::global().active_lease_count() != 0 {
                anyhow::bail!(
                    "scheduled task cannot restore sleep while {} inference lease(s) remain active",
                    ProcessRegistry::global().active_lease_count()
                );
            }
            info!("TaskScheduler restoring the previously unloaded inference lifecycle...");
            controller.sleep().await.map(|_| ())
        }
        .await;

        let mut outcome = match operation {
            Ok(output) => {
                if let Err(error) = context_manager.record_assistant_message_in(
                    &mut session_context,
                    Some(&output),
                    None,
                ) {
                    Self::execution_error(error, transcript_ref.clone())
                } else if attention_reason.is_some() {
                    ScheduledExecution {
                        status: "needs-attention",
                        result: Some(output),
                        error: attention_reason,
                        transcript_ref: transcript_ref.clone(),
                    }
                } else {
                    ScheduledExecution {
                        status: "success",
                        result: Some(output),
                        error: None,
                        transcript_ref: transcript_ref.clone(),
                    }
                }
            }
            Err(error) => {
                let error_text = format!("{error:#}");
                let _ = context_manager.record_assistant_message_in(
                    &mut session_context,
                    Some(&format!("Scheduled task failed: {error_text}")),
                    None,
                );
                Self::execution_error(error, transcript_ref.clone())
            }
        };
        if let Err(error) = restore {
            let restore_text = format!("lifecycle cleanup failed: {error:#}");
            outcome.status = "needs-review";
            outcome.error = Some(match outcome.error.take() {
                Some(existing) => format!("{existing}; {restore_text}"),
                None => restore_text,
            });
            outcome.transcript_ref = transcript_ref;
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The shell tool may spend up to 30 seconds starting/executing the child;
    // the fixture must observe that outcome before declaring no connection.
    #[cfg(windows)]
    const LOOPBACK_CHILD_CONNECT_TIMEOUT: Duration = Duration::from_secs(35);

    use piertanova_tools::{Tool, ToolCapability};
    use serde_json::Value;
    use std::sync::{Mutex as StdMutex, OnceLock};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::{Mutex as AsyncMutex, MutexGuard as AsyncMutexGuard};

    struct TestJournalRoot(std::path::PathBuf);

    impl TestJournalRoot {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "piertanova-test-journal-{}-{name}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("clock after epoch")
                    .as_nanos()
            ));
            std::fs::create_dir_all(&root).expect("create test journal root");
            Self(root)
        }

        fn journal(&self) -> Arc<AppJournal> {
            Arc::new(AppJournal::for_data_dir(self.0.join("data")))
        }
    }

    impl Drop for TestJournalRoot {
        fn drop(&mut self) {
            let Ok(temp_root) = std::env::temp_dir().canonicalize() else {
                return;
            };
            let Ok(target) = self.0.canonicalize() else {
                return;
            };
            let expected_prefix = format!("piertanova-test-journal-{}-", std::process::id());
            let has_expected_prefix = target
                .file_name()
                .and_then(std::ffi::OsStr::to_str)
                .is_some_and(|name| name.starts_with(&expected_prefix));
            if target.parent() == Some(temp_root.as_path()) && has_expected_prefix {
                let _ = std::fs::remove_dir_all(target);
            }
        }
    }

    #[derive(Clone)]
    struct CountingExecutor {
        calls: Arc<std::sync::atomic::AtomicUsize>,
        result: String,
    }

    impl CountingExecutor {
        fn new(result: impl Into<String>) -> Self {
            Self {
                calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                result: result.into(),
            }
        }
    }

    impl ScheduledTaskExecutor for CountingExecutor {
        fn execute(&self, _task: &ScheduledTaskRecord) -> ScheduledTaskFuture {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let result = self.result.clone();
            Box::pin(async move { Ok(result) })
        }
    }

    struct CountedExternalTool {
        calls: Arc<std::sync::atomic::AtomicUsize>,
        name: &'static str,
        capability: ToolCapability,
    }

    #[async_trait::async_trait]
    impl Tool for CountedExternalTool {
        fn name(&self) -> &str {
            self.name
        }

        fn description(&self) -> &str {
            "Private external-effect fixture"
        }

        fn parameters_schema(&self) -> Value {
            serde_json::json!({"type":"object","properties":{}})
        }

        fn is_mutating(&self) -> bool {
            false
        }

        fn capability(&self, _args: &Value) -> ToolCapability {
            self.capability
        }

        async fn execute(&self, _args: Value) -> anyhow::Result<String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok("must not execute".to_string())
        }
    }

    struct DelayedFailureNotificationChild {
        polls: usize,
        fail_after_polls: usize,
        completion_observed: Arc<std::sync::atomic::AtomicBool>,
    }

    impl crate::windows::NotificationChild for DelayedFailureNotificationChild {
        fn try_wait(&mut self) -> std::io::Result<Option<bool>> {
            self.polls += 1;
            if self.polls >= self.fail_after_polls {
                self.completion_observed.store(true, Ordering::SeqCst);
                Ok(Some(false))
            } else {
                Ok(None)
            }
        }

        fn kill(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    struct DelayedFailureNotificationFactory {
        child: StdMutex<Option<DelayedFailureNotificationChild>>,
    }

    impl crate::windows::NotificationChildFactory for DelayedFailureNotificationFactory {
        fn spawn(
            &self,
            _title: &str,
            _message: &str,
        ) -> std::io::Result<Box<dyn crate::windows::NotificationChild>> {
            self.child
                .lock()
                .unwrap()
                .take()
                .map(|child| Box::new(child) as Box<dyn crate::windows::NotificationChild>)
                .ok_or_else(|| {
                    std::io::Error::other("delayed notification fixture already consumed")
                })
        }
    }

    async fn agent_http_fixture(
        tool_calls: Vec<(String, Value)>,
    ) -> (u16, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let tool_response = serde_json::to_string(&json!({
                    "choices": [{
                        "delta": {"tool_calls": tool_calls.iter().enumerate().map(|(index, (name, args))| json!({
                            "index": index,
                            "id": format!("scheduled-call-{index}"),
                            "type": "function",
                            "function": {"name": name, "arguments": args.to_string()}
                        })).collect::<Vec<_>>()}
                    }]
                }))
                .unwrap();
            let final_response =
                r#"{"choices":[{"delta":{"content":"scheduled final response"}}]}"#.to_string();
            let responses = if tool_calls.is_empty() {
                vec![final_response]
            } else {
                vec![tool_response, final_response]
            };
            for response_body in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = Vec::new();
                let mut buffer = [0_u8; 2048];
                while !bytes.windows(4).any(|window| window == b"\r\n\r\n") {
                    let count = socket.read(&mut buffer).await.unwrap();
                    assert!(count > 0, "inference client closed before request headers");
                    bytes.extend_from_slice(&buffer[..count]);
                }
                let header_end = bytes
                    .windows(4)
                    .position(|window| window == b"\r\n\r\n")
                    .unwrap()
                    + 4;
                let headers = String::from_utf8_lossy(&bytes[..header_end]);
                let content_length = headers
                    .lines()
                    .find_map(|line| {
                        line.strip_prefix("Content-Length:")
                            .or_else(|| line.strip_prefix("content-length:"))
                    })
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .unwrap();
                while bytes.len() < header_end + content_length {
                    let count = socket.read(&mut buffer).await.unwrap();
                    assert!(count > 0, "inference client closed before request body");
                    bytes.extend_from_slice(&buffer[..count]);
                }
                let _request: Value =
                    serde_json::from_slice(&bytes[header_end..header_end + content_length])
                        .unwrap();
                let body = format!("data: {response_body}\n\ndata: [DONE]\n\n");
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(), body
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        (port, task)
    }

    fn scheduled_agent_task(id: &str) -> ScheduledTaskRecord {
        let now_ts = Local::now().timestamp() as u64;
        ScheduledTaskRecord {
            id: id.to_string(),
            task_type: "agent_prompt".to_string(),
            schedule_type: "once".to_string(),
            schedule_expr: "ignored-after-seeding".to_string(),
            next_run_at: now_ts.saturating_sub(1),
            payload: "Perform the scheduled bounded task".to_string(),
            description: "S03 production agent barrier".to_string(),
            enabled: true,
            created_at: now_ts.saturating_sub(10),
            last_run_at: None,
            last_status: None,
            run_count: 0,
            max_runs: Some(1),
            permission_policy: "bounded_local_reads".to_string(),
        }
    }

    fn scheduled_config(internet_enabled: bool) -> PiertanovaConfig {
        PiertanovaConfig {
            internet_enabled,
            model_path: std::env::temp_dir().join("piertanova-s03-test-models"),
            server_path: std::env::temp_dir().join("piertanova-s03-test-server.exe"),
            ..PiertanovaConfig::default()
        }
    }

    #[cfg(windows)]
    fn private_loopback_child_command(port: u16, block_until_cancelled: bool) -> String {
        let finish = if block_until_cancelled {
            "$stream.ReadByte() | Out-Null; Start-Sleep -Seconds 30"
        } else {
            ""
        };
        let script = format!(
            "$client = [System.Net.Sockets.TcpClient]::new('127.0.0.1', {port}); $stream = $client.GetStream(); $stream.WriteByte(65); {finish}"
        );
        let utf16le = script
            .encode_utf16()
            .flat_map(|unit| unit.to_le_bytes())
            .collect::<Vec<_>>();
        let encoded = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, utf16le);
        format!("powershell -NoProfile -NonInteractive -EncodedCommand {encoded}")
    }

    async fn s03_test_lock() -> AsyncMutexGuard<'static, ()> {
        static LOCK: OnceLock<AsyncMutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| AsyncMutex::new(())).lock().await
    }

    fn scheduled_test_task(id: &str, max_runs: Option<usize>) -> ScheduledTaskRecord {
        let now_ts = Local::now().timestamp() as u64;
        ScheduledTaskRecord {
            id: id.to_string(),
            task_type: "system_command".to_string(),
            schedule_type: "interval".to_string(),
            schedule_expr: "60".to_string(),
            next_run_at: now_ts.saturating_sub(2),
            payload: "would mutate the host if executed".to_string(),
            description: "S02 scheduler boundary test".to_string(),
            enabled: true,
            created_at: now_ts.saturating_sub(10),
            last_run_at: None,
            last_status: None,
            run_count: 0,
            max_runs,
            permission_policy: "exact_system_command".to_string(),
        }
    }

    fn scheduled_test_db(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "piertanova-s02-daemon-{}-{}-{}",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("metadata.db");
        (root, path)
    }

    #[tokio::test]
    async fn competing_schedulers_execute_one_occurrence_and_reopen_latest_result() {
        let _lock = s03_test_lock().await;
        let (root, path) = scheduled_test_db("compete");
        let seed = MetadataStore::open(&path).unwrap();
        seed.add_scheduled_task(&scheduled_test_task("once", Some(1)))
            .unwrap();
        drop(seed);

        let store_a = MetadataStore::open(&path).unwrap();
        let store_b = MetadataStore::open(&path).unwrap();
        let executor = Arc::new(CountingExecutor::new("latest scheduled result"));
        let scheduler_a = Arc::new(
            TaskScheduler::new(Some(store_a), None, None, None)
                .unwrap()
                .with_test_executor(executor.clone()),
        );
        let scheduler_b = Arc::new(
            TaskScheduler::new(Some(store_b), None, None, None)
                .unwrap()
                .with_test_executor(executor.clone()),
        );

        let (left, right) = tokio::join!(
            scheduler_a.evaluate_due_tasks(),
            scheduler_b.evaluate_due_tasks()
        );
        assert_eq!(left.unwrap() + right.unwrap(), 1);
        assert_eq!(executor.calls.load(Ordering::SeqCst), 1);

        let reopened = MetadataStore::open(&path).unwrap();
        let runs = reopened.list_scheduled_task_runs("once").unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, "success");
        assert_eq!(runs[0].result.as_deref(), Some("latest scheduled result"));
        assert_eq!(
            reopened
                .get_scheduled_task("once")
                .unwrap()
                .unwrap()
                .run_count,
            1
        );
        drop(reopened);
        drop(scheduler_a);
        drop(scheduler_b);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn runtime_admission_covers_scheduler_writes_until_terminal_result() {
        let _lock = s03_test_lock().await;
        let store = MetadataStore::open_in_memory().unwrap();
        store
            .add_scheduled_task(&scheduled_test_task("maintenance-fence", Some(1)))
            .unwrap();
        let config = scheduled_config(false);
        let services = piertanova_core::runtime::RuntimeServices::new(
            &config,
            store.clone(),
            piertanova_core::runtime::RuntimePolicy {
                trust_weight: config.trust_weight,
            },
        )
        .unwrap();
        let runtime = Arc::new(piertanova_core::runtime::RuntimeCoordinator::new(
            config.clone(),
            services,
        ));
        let execution_barrier = Arc::new(tokio::sync::Barrier::new(2));
        let scheduler = Arc::new(
            TaskScheduler::new_with_config(Some(store.clone()), None, None, None, &config)
                .unwrap()
                .with_runtime_services(runtime.clone())
                .with_test_executor(Arc::new(CountingExecutor::new("completed")))
                .with_execution_barrier(execution_barrier.clone()),
        );

        let evaluation = tokio::spawn(async move { scheduler.evaluate_due_tasks().await });
        execution_barrier.wait().await;
        let status = runtime.status();
        assert!(
            runtime
                .maintenance_lease(
                    std::path::Path::new(&status.active_data_dir),
                    status.active_revision
                )
                .is_err(),
            "maintenance must wait while the scheduler owns admitted writes"
        );
        execution_barrier.wait().await;
        assert_eq!(evaluation.await.unwrap().unwrap(), 1);

        let status = runtime.status();
        let mut maintenance = runtime
            .maintenance_lease(
                std::path::Path::new(&status.active_data_dir),
                status.active_revision,
            )
            .expect("maintenance becomes available after terminal scheduler persistence");
        maintenance.finish().unwrap();
    }

    #[tokio::test]
    async fn production_due_entrypoint_rejects_postponed_snapshot_before_claim() {
        let _lock = s03_test_lock().await;
        let (root, path) = scheduled_test_db("stale-snapshot");
        let store = MetadataStore::open(&path).unwrap();
        let task = scheduled_test_task("stale", None);
        let original_occurrence = task.next_run_at;
        store.add_scheduled_task(&task).unwrap();

        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let scheduler = TaskScheduler::new(Some(store.clone()), None, None, None)
            .unwrap()
            .with_claim_barrier(barrier.clone());
        let evaluation = tokio::spawn(async move { scheduler.evaluate_due_tasks().await });

        barrier.wait().await;
        let postponed = original_occurrence + 900;
        store
            .postpone_task("stale", postponed, "test postponed occurrence")
            .unwrap();
        barrier.wait().await;

        assert_eq!(evaluation.await.unwrap().unwrap(), 0);
        assert!(store.list_scheduled_task_runs("stale").unwrap().is_empty());
        assert_eq!(
            store
                .get_scheduled_task("stale")
                .unwrap()
                .unwrap()
                .next_run_at,
            postponed
        );
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn production_due_entrypoint_fences_pause_before_effect_admission() {
        let _lock = s03_test_lock().await;
        let (root, path) = scheduled_test_db("paused-snapshot");
        let store = MetadataStore::open(&path).unwrap();
        store
            .add_scheduled_task(&scheduled_test_task("paused", Some(1)))
            .unwrap();

        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let executor = Arc::new(CountingExecutor::new("must not execute"));
        let scheduler = TaskScheduler::new(Some(store.clone()), None, None, None)
            .unwrap()
            .with_test_executor(executor.clone())
            .with_claim_barrier(barrier.clone());
        let evaluation = tokio::spawn(async move { scheduler.evaluate_due_tasks().await });

        barrier.wait().await;
        assert!(store.set_task_enabled("paused", false).unwrap());
        barrier.wait().await;

        assert_eq!(evaluation.await.unwrap().unwrap(), 0);
        assert_eq!(executor.calls.load(Ordering::SeqCst), 0);
        assert!(store.list_scheduled_task_runs("paused").unwrap().is_empty());
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn recurring_task_counts_started_attempts_and_honors_max_runs() {
        let _lock = s03_test_lock().await;
        let store = MetadataStore::open_in_memory().unwrap();
        let task = scheduled_test_task("recurring", Some(2));
        store.add_scheduled_task(&task).unwrap();
        let executor = Arc::new(CountingExecutor::new("bounded"));
        let scheduler = TaskScheduler::new(Some(store.clone()), None, None, None)
            .unwrap()
            .with_test_executor(executor.clone());

        assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);
        let mut second_occurrence = store.get_scheduled_task("recurring").unwrap().unwrap();
        second_occurrence.next_run_at = Local::now().timestamp() as u64 - 1;
        store.add_scheduled_task(&second_occurrence).unwrap();
        assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);
        assert_eq!(executor.calls.load(Ordering::SeqCst), 2);

        let completed = store.get_scheduled_task("recurring").unwrap().unwrap();
        assert_eq!(completed.run_count, 2);
        assert!(!completed.enabled);
        assert_eq!(
            store.list_scheduled_task_runs("recurring").unwrap().len(),
            2
        );
    }

    #[tokio::test]
    async fn test_task_scheduler_system_command_and_recurrence() {
        let _lock = s03_test_lock().await;
        let store = MetadataStore::open_in_memory().unwrap();
        let journal_root = TestJournalRoot::new("system-command");
        let journal = journal_root.journal();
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
            permission_policy: "exact_system_command".to_string(),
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
    async fn scheduled_exit_seven_is_durable_failure_after_reopen() {
        let _lock = s03_test_lock().await;
        let (root, path) = scheduled_test_db("exit-seven");
        let store = MetadataStore::open(&path).unwrap();
        let mut task = scheduled_test_task("exit-seven", Some(1));
        task.payload = if cfg!(windows) {
            "exit /b 7".to_string()
        } else {
            "exit 7".to_string()
        };
        store.add_scheduled_task(&task).unwrap();
        let scheduler = TaskScheduler::new_with_config(
            Some(store.clone()),
            None,
            None,
            None,
            &scheduled_config(true),
        )
        .unwrap();

        assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);
        let run = store
            .get_latest_scheduled_task_run(&task.id)
            .unwrap()
            .expect("nonzero command outcome persisted");
        assert_eq!(run.status, "failed");
        assert!(run
            .error
            .as_deref()
            .is_some_and(|error| error.contains("code 7")));
        assert!(run
            .result
            .as_deref()
            .is_some_and(|output| output.contains("EXIT CODE: 7")));

        let reopened = MetadataStore::open(&path).unwrap();
        let recovered = reopened
            .get_latest_scheduled_task_run(&task.id)
            .unwrap()
            .unwrap();
        assert_eq!(recovered.status, "failed");
        assert!(recovered
            .error
            .as_deref()
            .is_some_and(|error| error.contains("code 7")));
        drop(reopened);
        drop(scheduler);
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn delayed_reminder_submission_failure_is_durable_after_reopen() {
        let _lock = s03_test_lock().await;
        let (root, path) = scheduled_test_db("reminder-delayed-failure");
        let store = MetadataStore::open(&path).unwrap();
        let mut task = scheduled_test_task("reminder-delayed-failure", Some(1));
        task.task_type = "reminder".to_string();
        task.permission_policy = "notify_only".to_string();
        task.payload = "fixture reminder payload".to_string();
        store.add_scheduled_task(&task).unwrap();

        let completion_observed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let factory = Arc::new(DelayedFailureNotificationFactory {
            child: StdMutex::new(Some(DelayedFailureNotificationChild {
                polls: 0,
                fail_after_polls: 3,
                completion_observed: completion_observed.clone(),
            })),
        });
        let scheduler = TaskScheduler::new_with_config(
            Some(store.clone()),
            None,
            None,
            None,
            &scheduled_config(true),
        )
        .unwrap()
        .with_notification_factory(factory);

        assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);
        assert!(completion_observed.load(Ordering::SeqCst));

        let reopened = MetadataStore::open(&path).unwrap();
        let run = reopened
            .get_latest_scheduled_task_run(&task.id)
            .unwrap()
            .expect("failed reminder result remains in run history");
        assert_eq!(run.status, "failed");
        assert!(run.error.as_deref().is_some_and(
            |error| error.contains("notification submission process exited unsuccessfully")
        ));
        assert_eq!(
            reopened
                .get_scheduled_task(&task.id)
                .unwrap()
                .unwrap()
                .last_status
                .as_deref(),
            Some("failed")
        );
        drop(reopened);
        drop(scheduler);
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    #[cfg(windows)]
    async fn cancel_before_effect_admission_cancels_claim_without_launching_child() {
        let _lock = s03_test_lock().await;
        let (root, path) = scheduled_test_db("cancel-before-admission");
        let store = MetadataStore::open(&path).unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut task = scheduled_test_task("cancel-before-admission", Some(1));
        task.payload = private_loopback_child_command(port, false);
        store.add_scheduled_task(&task).unwrap();

        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let scheduler = Arc::new(
            TaskScheduler::new_with_config(
                Some(store.clone()),
                None,
                None,
                None,
                &scheduled_config(true),
            )
            .unwrap()
            .with_admission_barrier(barrier.clone()),
        );
        let running = scheduler.clone();
        let evaluation = tokio::spawn(async move { running.evaluate_due_tasks().await });

        barrier.wait().await;
        assert!(scheduler.cancel_scheduled_task(&task.id).unwrap());
        barrier.wait().await;

        assert_eq!(evaluation.await.unwrap().unwrap(), 0);
        assert!(
            tokio::time::timeout(Duration::from_millis(500), listener.accept())
                .await
                .is_err(),
            "cancelled claimed work must not launch the command child"
        );

        let reopened = MetadataStore::open(&path).unwrap();
        let run = reopened
            .get_latest_scheduled_task_run(&task.id)
            .unwrap()
            .expect("the cancelled claim remains in run history");
        assert_eq!(run.status, "cancelled");
        assert!(run
            .error
            .as_deref()
            .is_some_and(|error| error.contains("before effect admission")));
        assert_eq!(
            reopened
                .get_scheduled_task(&task.id)
                .unwrap()
                .unwrap()
                .last_status
                .as_deref(),
            Some("cancelled")
        );
        drop(reopened);
        drop(scheduler);
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    #[cfg(windows)]
    async fn cancel_requests_active_child_cleanup_and_persists_terminal_state() {
        let _lock = s03_test_lock().await;
        let (root, path) = scheduled_test_db("cancel-active-child");
        let store = MetadataStore::open(&path).unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut task = scheduled_test_task("cancel-active-child", Some(1));
        task.payload = private_loopback_child_command(port, true);
        store.add_scheduled_task(&task).unwrap();
        let scheduler = Arc::new(
            TaskScheduler::new_with_config(
                Some(store.clone()),
                None,
                None,
                None,
                &scheduled_config(true),
            )
            .unwrap(),
        );
        let running = scheduler.clone();
        let mut evaluation = tokio::spawn(async move { running.evaluate_due_tasks().await });

        let connection =
            tokio::time::timeout(LOOPBACK_CHILD_CONNECT_TIMEOUT, listener.accept()).await;
        if connection.is_err() {
            let evaluation_result =
                tokio::time::timeout(Duration::from_secs(2), &mut evaluation).await;
            panic!(
                "private child did not connect; scheduler_result={evaluation_result:?}; latest_run={:?}",
                store.get_latest_scheduled_task_run(&task.id)
            );
        }
        let (mut child_socket, _) = connection.unwrap().unwrap();
        let mut started = [0_u8; 1];
        tokio::time::timeout(
            Duration::from_secs(2),
            child_socket.read_exact(&mut started),
        )
        .await
        .expect("private child start signal arrived")
        .unwrap();
        assert_eq!(started[0], 65);
        assert_eq!(
            store
                .get_latest_scheduled_task_run(&task.id)
                .unwrap()
                .unwrap()
                .status,
            "running"
        );
        assert!(scheduler.cancel_scheduled_task(&task.id).unwrap());
        assert_eq!(
            store
                .get_scheduled_task(&task.id)
                .unwrap()
                .unwrap()
                .last_status
                .as_deref(),
            Some("cancellation-requested")
        );

        assert_eq!(evaluation.await.unwrap().unwrap(), 1);
        let reopened = MetadataStore::open(&path).unwrap();
        let run = reopened
            .get_latest_scheduled_task_run(&task.id)
            .unwrap()
            .unwrap();
        assert_eq!(run.status, "cancelled");
        assert!(run
            .error
            .as_deref()
            .is_some_and(|error| error.contains("cleanup was observed")));
        assert_eq!(
            reopened
                .get_scheduled_task(&task.id)
                .unwrap()
                .unwrap()
                .last_status
                .as_deref(),
            Some("cancelled")
        );
        drop(reopened);
        drop(scheduler);
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    #[cfg(windows)]
    async fn independent_scheduler_cancellation_stops_only_the_owned_run() {
        let _lock = s03_test_lock().await;
        let (root, path) = scheduled_test_db("independent-owner-cancel");
        let store = MetadataStore::open(&path).unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut task = scheduled_test_task("cancel-active-child", Some(1));
        task.payload = private_loopback_child_command(port, true);
        store.add_scheduled_task(&task).unwrap();

        let owner_a_store = MetadataStore::open(&path).unwrap();
        let owner_a = Arc::new(
            TaskScheduler::new_with_config(
                Some(owner_a_store.clone()),
                None,
                None,
                None,
                &scheduled_config(true),
            )
            .unwrap(),
        );
        let running = owner_a.clone();
        let mut first_evaluation = tokio::spawn(async move { running.evaluate_due_tasks().await });

        let connection =
            tokio::time::timeout(LOOPBACK_CHILD_CONNECT_TIMEOUT, listener.accept()).await;
        if connection.is_err() {
            owner_a.stop();
            let evaluation_result =
                tokio::time::timeout(Duration::from_secs(5), &mut first_evaluation).await;
            panic!(
                "owner A child did not connect; scheduler_result={evaluation_result:?}; latest_run={:?}",
                owner_a_store.get_latest_scheduled_task_run(&task.id)
            );
        }
        let (mut first_child_socket, _) = connection.unwrap().unwrap();
        let mut started = [0_u8; 1];
        tokio::time::timeout(
            Duration::from_secs(2),
            first_child_socket.read_exact(&mut started),
        )
        .await
        .expect("owner A child start signal arrived")
        .unwrap();
        assert_eq!(started[0], 65);
        let owner_b = TaskScheduler::new_with_config(
            Some(MetadataStore::open(&path).unwrap()),
            None,
            None,
            None,
            &scheduled_config(true),
        )
        .unwrap();
        let first_run_id = owner_a_store
            .get_latest_scheduled_task_run(&task.id)
            .unwrap()
            .unwrap()
            .run_id;

        assert!(owner_b.cancel_scheduled_task(&task.id).unwrap());
        assert_eq!(
            owner_a_store
                .get_scheduled_task(&task.id)
                .unwrap()
                .unwrap()
                .last_status
                .as_deref(),
            Some("cancellation-requested")
        );
        let first_owner_exit_observed =
            tokio::time::timeout(Duration::from_secs(3), &mut first_evaluation)
                .await
                .is_ok();
        if !first_owner_exit_observed {
            owner_a.stop();
            first_evaluation.await.unwrap().unwrap();
        }
        let mut closed = [0_u8; 1];
        let child_exit =
            tokio::time::timeout(Duration::from_secs(2), first_child_socket.read(&mut closed))
                .await
                .expect("owner A child socket closes after its process exits");
        assert!(match child_exit {
            Ok(0) => true,
            Err(error) => error.kind() == std::io::ErrorKind::ConnectionReset,
            Ok(_) => false,
        });
        let reopened = MetadataStore::open(&path).unwrap();
        let first_run = reopened
            .get_latest_scheduled_task_run(&task.id)
            .unwrap()
            .unwrap();
        assert_eq!(first_run.run_id, first_run_id);
        assert_eq!(first_run.status, "cancelled");
        assert!(first_run
            .error
            .as_deref()
            .is_some_and(|error| error.contains("cleanup was observed")));
        assert!(
            first_owner_exit_observed,
            "owner B cancellation must make owner A observe and stop its child"
        );

        // Keep the old cancellation durable while a distinct occurrence is
        // admitted; its run-scoped fence must leave the replacement alive.
        let mut replacement_task = reopened.get_scheduled_task(&task.id).unwrap().unwrap();
        replacement_task.enabled = true;
        replacement_task.max_runs = Some(2);
        replacement_task.next_run_at = first_run.occurrence_at.saturating_add(1);
        reopened.add_scheduled_task(&replacement_task).unwrap();
        let replacement_scheduler = owner_a.clone();
        let mut replacement_evaluation =
            tokio::spawn(async move { replacement_scheduler.evaluate_due_tasks().await });
        let replacement_connection =
            tokio::time::timeout(LOOPBACK_CHILD_CONNECT_TIMEOUT, listener.accept()).await;
        if replacement_connection.is_err() {
            owner_a.stop();
            let evaluation_result =
                tokio::time::timeout(Duration::from_secs(5), &mut replacement_evaluation).await;
            panic!(
                "replacement child did not connect; scheduler_result={evaluation_result:?}; latest_run={:?}",
                reopened.get_latest_scheduled_task_run(&task.id)
            );
        }
        let (mut replacement_socket, _) = replacement_connection.unwrap().unwrap();
        let mut replacement_started = [0_u8; 1];
        tokio::time::timeout(
            Duration::from_secs(2),
            replacement_socket.read_exact(&mut replacement_started),
        )
        .await
        .expect("replacement child start signal arrived")
        .unwrap();
        assert_eq!(replacement_started[0], 65);
        let replacement_run = reopened
            .get_latest_scheduled_task_run(&task.id)
            .unwrap()
            .unwrap();
        assert_ne!(replacement_run.run_id, first_run_id);
        assert_eq!(replacement_run.status, "running");
        assert!(reopened
            .is_scheduled_task_run_cancel_requested(
                &first_run.run_id,
                &first_run.owner_id,
                first_run.task_revision,
            )
            .unwrap());
        assert!(!reopened
            .is_scheduled_task_run_cancel_requested(
                &replacement_run.run_id,
                &replacement_run.owner_id,
                replacement_run.task_revision,
            )
            .unwrap());
        assert!(
            tokio::time::timeout(Duration::from_millis(150), &mut replacement_evaluation)
                .await
                .is_err()
        );
        drop(reopened);
        owner_a.stop();
        replacement_evaluation.await.unwrap().unwrap();

        drop(owner_b);
        drop(owner_a);
        drop(owner_a_store);
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn real_engine_dispatch_blocks_public_and_mcp_but_allows_local_reads() {
        let _lock = s03_test_lock().await;
        let _lifecycle_guard = crate::test_fixtures::global_lifecycle_guard().await;
        let registry = ProcessRegistry::global();
        assert_eq!(registry.lifecycle_state(), LifecycleState::Unloaded);
        registry.mark_ready_for_test().await;
        let (root, path) = scheduled_test_db("agent-policy-dispatch");
        let local_file = root.join("local-read.txt");
        std::fs::write(&local_file, "private local read sentinel").unwrap();
        let public_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mcp_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let tool_calls = vec![
            (
                "read_file".to_string(),
                json!({"path": local_file.to_string_lossy()}),
            ),
            ("web_search".to_string(), json!({"query": "fixture"})),
            ("scheduled_private_mcp".to_string(), json!({})),
        ];
        let (port, fixture) = agent_http_fixture(tool_calls).await;
        let store = MetadataStore::open(&path).unwrap();
        let task = scheduled_agent_task("agent-policy-dispatch");
        store.add_scheduled_task(&task).unwrap();
        let mut config = scheduled_config(true);
        config.server_port = port;
        let tools: Vec<Arc<dyn Tool>> = vec![
            Arc::new(CountedExternalTool {
                calls: public_calls.clone(),
                name: "web_search",
                capability: ToolCapability::PublicNetwork,
            }),
            Arc::new(CountedExternalTool {
                calls: mcp_calls.clone(),
                name: "scheduled_private_mcp",
                capability: ToolCapability::UnrestrictedExternal,
            }),
        ];
        let scheduler = Arc::new(
            TaskScheduler::new_with_config(Some(store.clone()), None, None, None, &config)
                .unwrap()
                .with_http_fixture()
                .with_mcp_tools(Ok(tools)),
        );

        assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);
        let run = store
            .get_latest_scheduled_task_run(&task.id)
            .unwrap()
            .expect("scheduled run should be durable");
        assert_eq!(run.status, "needs-attention");
        assert_eq!(public_calls.load(Ordering::SeqCst), 0);
        assert_eq!(mcp_calls.load(Ordering::SeqCst), 0);
        let transcript = run
            .transcript_ref
            .clone()
            .expect("task transcript retained");
        let reopened = MetadataStore::open(&path).unwrap();
        let messages = reopened.get_session_messages(&transcript).unwrap();
        assert!(messages.iter().any(|message| message.role == "tool"
            && message
                .content
                .as_deref()
                .is_some_and(|content| content.contains("private local read sentinel"))));
        assert!(messages.iter().any(|message| message.role == "tool"
            && message
                .content
                .as_deref()
                .is_some_and(|content| content.contains("internet access is disabled"))));
        assert_eq!(
            reopened
                .get_latest_scheduled_task_run(&task.id)
                .unwrap()
                .unwrap()
                .status,
            "needs-attention"
        );
        fixture.await.unwrap();
        drop(reopened);
        drop(scheduler);
        drop(store);
        registry.unload_server().await.unwrap();
        assert_eq!(registry.lifecycle_state(), LifecycleState::Unloaded);
        assert_eq!(registry.active_lease_count(), 0);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn production_due_entrypoint_blocks_offline_system_effect() {
        let _lock = s03_test_lock().await;
        let store = MetadataStore::open_in_memory().unwrap();
        let mut task = scheduled_test_task("offline-system", Some(1));
        task.payload = "echo offline-effect-must-not-run".to_string();
        store.add_scheduled_task(&task).unwrap();
        let scheduler = Arc::new(
            TaskScheduler::new_with_config(
                Some(store.clone()),
                None,
                None,
                None,
                &scheduled_config(false),
            )
            .unwrap(),
        );

        assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);
        let run = store
            .get_latest_scheduled_task_run(&task.id)
            .unwrap()
            .expect("offline run should be durable");
        assert_eq!(run.status, "needs-attention");
        assert!(run
            .error
            .as_deref()
            .is_some_and(|error| error.contains("internet access is disabled")));
        ToolExecutionPolicy::set_current_internet_enabled(true);
    }

    #[tokio::test]
    async fn production_due_entrypoint_rejects_revoked_policy_before_effect() {
        let _lock = s03_test_lock().await;
        let store = MetadataStore::open_in_memory().unwrap();
        let mut task = scheduled_test_task("revoked-policy", Some(1));
        task.payload = "echo revoked-policy-effect-must-not-run".to_string();
        store.add_scheduled_task(&task).unwrap();
        let scheduler = Arc::new(
            TaskScheduler::new_with_config(
                Some(store.clone()),
                None,
                None,
                None,
                &scheduled_config(true),
            )
            .unwrap(),
        );

        // Revoke the live policy after scheduler construction and before the
        // production due-task barrier admits the effect.
        ToolExecutionPolicy::set_current_internet_enabled(false);
        assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);
        let run = store
            .get_latest_scheduled_task_run(&task.id)
            .unwrap()
            .expect("revoked-policy run should be durable");
        assert_eq!(run.status, "needs-attention");
        assert!(run
            .error
            .as_deref()
            .is_some_and(|error| error.contains("internet access is disabled")));
        ToolExecutionPolicy::set_current_internet_enabled(true);
    }

    #[tokio::test]
    async fn production_agent_entrypoint_preserves_overlapping_foreground_lease() {
        let _lock = s03_test_lock().await;
        let _lifecycle_guard = crate::test_fixtures::global_lifecycle_guard().await;
        let registry = ProcessRegistry::global();
        assert_eq!(registry.lifecycle_state(), LifecycleState::Unloaded);
        registry.mark_ready_for_test().await;
        let foreground = registry
            .acquire_inference_lease()
            .await
            .expect("foreground lease should be admitted");
        let store = MetadataStore::open_in_memory().unwrap();
        let task = scheduled_agent_task("foreground-lease");
        store.add_scheduled_task(&task).unwrap();
        let (port, fixture) = agent_http_fixture(Vec::new()).await;
        let mut config = scheduled_config(true);
        config.server_port = port;
        let journal_root = TestJournalRoot::new("agent-entrypoint");
        let journal = journal_root.journal();
        let controller = Arc::new(SleepWakeController::new(300, journal));
        let scheduler = Arc::new(
            TaskScheduler::new_with_config(
                Some(store.clone()),
                Some(controller),
                None,
                None,
                &config,
            )
            .unwrap()
            .with_http_fixture()
            .with_mcp_tools(Ok(Vec::new())),
        );

        assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);
        assert_eq!(registry.lifecycle_state(), LifecycleState::Ready);
        assert_eq!(registry.active_lease_count(), 1);
        fixture.await.unwrap();
        drop(foreground);
        registry.unload_server().await.unwrap();
        assert_eq!(registry.lifecycle_state(), LifecycleState::Unloaded);
        assert_eq!(registry.active_lease_count(), 0);
    }

    #[tokio::test]
    async fn scheduler_stop_cancels_an_admitted_system_command_with_observed_cleanup() {
        let _lock = s03_test_lock().await;
        let store = MetadataStore::open_in_memory().unwrap();
        let mut task = scheduled_test_task("cancel-cleanup", Some(1));
        task.payload = if cfg!(windows) {
            "powershell -NoProfile -Command Start-Sleep -Seconds 30".to_string()
        } else {
            "sleep 30".to_string()
        };
        store.add_scheduled_task(&task).unwrap();
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let scheduler = Arc::new(
            TaskScheduler::new_with_config(
                Some(store.clone()),
                None,
                None,
                None,
                &scheduled_config(true),
            )
            .unwrap()
            .with_execution_barrier(barrier.clone()),
        );
        let running = scheduler.clone();
        let evaluation = tokio::spawn(async move { running.evaluate_due_tasks().await });

        barrier.wait().await;
        scheduler.stop();
        barrier.wait().await;

        assert_eq!(evaluation.await.unwrap().unwrap(), 1);
        let run = store
            .get_latest_scheduled_task_run(&task.id)
            .unwrap()
            .expect("cancelled run should be durable");
        assert_eq!(run.status, "cancelled");
        assert!(run
            .error
            .as_deref()
            .is_some_and(|error| error.contains("cleanup was observed")));
    }

    #[tokio::test]
    async fn test_task_scheduler_vram_pressure_postpones_agent_prompt() {
        let _lock = s03_test_lock().await;
        use crate::resource::VramSnapshot;

        let store = MetadataStore::open_in_memory().unwrap();
        let journal_root = TestJournalRoot::new("vram-pressure");
        let journal = journal_root.journal();
        let resource_monitor = Arc::new(ResourceMonitor::new(100, Some(3000)));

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
            permission_policy: "bounded_local_reads".to_string(),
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
