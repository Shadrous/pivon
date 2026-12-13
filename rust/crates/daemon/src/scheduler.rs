use anyhow::Result;
use chrono::Local;
use pivon_core::config::PivonConfig;
use pivon_core::context::ContextManager;
use pivon_core::engine::{ChatMessage, InferenceEngine, ToolEngineEvent};
#[cfg(test)]
use pivon_core::process::LifecycleState;
use pivon_core::process::ProcessRegistry;
use pivon_core::tool_dispatch::{
    cleanup_is_uncertain, cleanup_status, CleanupStatus, ToolDispatcher,
};
use pivon_core::RuntimeCoordinator;
use pivon_memory::metadata::ScheduledTaskRunRecord;
use pivon_memory::{MetadataStore, ScheduledTaskRecord};
use pivon_tools::{schedule::compute_next_run_at, ToolCapability, ToolExecutionPolicy};
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use std::{future::Future, pin::Pin};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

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

/// Reminder of a failed VRAM-pressure postpone attempt, used to throttle
/// repeat postpone attempts and suppress identical notifications.
struct PostponeFailureState {
    /// Identity of the unchanged due task plus delay behind the failure.
    signature: String,
    last_attempt: Instant,
    notified: bool,
}

enum PostponeGate {
    Attempt { notify_on_failure: bool },
    Throttled,
}

/// Scheduler-local view of the compute tool without lineage-bound operations.
///
/// Scheduled prompts never receive the foreground conversation lineage, so
/// the stored-result operation is removed from the advertised schema and
/// rejected here if called anyway. Independent operations (eval, date, and
/// table by path) delegate unchanged to the wrapped tool. The wrapped
/// tool itself is never granted a scope by this type.
struct ScheduledComputeTool {
    inner: Arc<dyn pivon_tools::Tool>,
    description: String,
    schema: serde_json::Value,
}

impl ScheduledComputeTool {
    fn new(inner: Arc<dyn pivon_tools::Tool>) -> Self {
        let mut schema = pivon_tools::Tool::parameters_schema(inner.as_ref());
        if let Some(properties) = schema
            .get_mut("properties")
            .and_then(serde_json::Value::as_object_mut)
        {
            properties.remove("result_id");
        }
        let description = pivon_tools::Tool::description(inner.as_ref())
            .replace(" or #rN handles", "");
        Self {
            inner,
            description,
            schema,
        }
    }

    fn result_id_rejection(args: &serde_json::Value) -> Option<anyhow::Error> {
        args.get("result_id")
            .filter(|value| !value.is_null())
            .map(|_| {
                anyhow::anyhow!("compute result_id operation is unavailable in scheduled tasks without conversation lineage; use eval, date, or table by path instead")
            })
    }
}

// Manual async-trait impl: pivon-daemon does not depend on async-trait in
// production builds, so this delegates with the trait's expanded signature.
#[allow(clippy::manual_async_fn)]
impl pivon_tools::Tool for ScheduledComputeTool {
    fn name(&self) -> &str {
        pivon_tools::Tool::name(self.inner.as_ref())
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters_schema(&self) -> serde_json::Value {
        self.schema.clone()
    }

    fn is_mutating(&self) -> bool {
        pivon_tools::Tool::is_mutating(self.inner.as_ref())
    }

    fn mutation_for_args(&self, args: &serde_json::Value) -> Result<bool> {
        if let Some(error) = Self::result_id_rejection(args) {
            return Err(error);
        }
        pivon_tools::Tool::mutation_for_args(self.inner.as_ref(), args)
    }

    fn approval_summary(&self, args: &serde_json::Value) -> Option<String> {
        pivon_tools::Tool::approval_summary(self.inner.as_ref(), args)
    }

    fn capability(&self, args: &serde_json::Value) -> ToolCapability {
        pivon_tools::Tool::capability(self.inner.as_ref(), args)
    }

    fn supports_offline(&self) -> bool {
        pivon_tools::Tool::supports_offline(self.inner.as_ref())
    }

    fn shutdown(&self) {
        pivon_tools::Tool::shutdown(self.inner.as_ref());
    }

    fn execute<'life0, 'async_trait>(
        &'life0 self,
        args: serde_json::Value,
    ) -> Pin<Box<dyn Future<Output = Result<String>> + Send + 'async_trait>>
    where
        Self: 'async_trait,
        'life0: 'async_trait,
    {
        let inner = self.inner.clone();
        Box::pin(async move {
            if let Some(error) = Self::result_id_rejection(&args) {
                return Err(error);
            }
            pivon_tools::Tool::execute(inner.as_ref(), args).await
        })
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
    config: Arc<RwLock<PivonConfig>>,
    cancel_token: CancellationToken,
    cancel_notify: Arc<tokio::sync::Notify>,
    active_runs: Mutex<HashMap<String, (String, CancellationToken)>>,
    postpone_failures: Mutex<HashMap<String, PostponeFailureState>>,
    #[cfg(test)]
    fail_next_postpone: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(test)]
    postpone_attempts: Arc<std::sync::atomic::AtomicUsize>,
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
    test_mcp_tools: Option<Result<Vec<Arc<dyn pivon_tools::Tool>>, String>>,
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
        let config = PivonConfig::default();
        Self::new_with_config(store, sleep_controller, resource_monitor, journal, &config)
    }

    /// Construct a scheduler using the live application configuration.
    pub fn new_with_config(
        store: Option<MetadataStore>,
        sleep_controller: Option<Arc<SleepWakeController>>,
        resource_monitor: Option<Arc<ResourceMonitor>>,
        journal: Option<Arc<AppJournal>>,
        config: &PivonConfig,
    ) -> Result<Self> {
        ToolExecutionPolicy::set_current_internet_enabled(config.internet_enabled);
        let store = match store {
            Some(store) => store,
            None => {
                let path = config.resolve_data_dir().join("db").join("pivon.db");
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
            cancel_notify: Arc::new(tokio::sync::Notify::new()),
            active_runs: Mutex::new(HashMap::new()),
            postpone_failures: Mutex::new(HashMap::new()),
            #[cfg(test)]
            fail_next_postpone: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            #[cfg(test)]
            postpone_attempts: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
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
    fn with_mcp_tools(mut self, tools: Result<Vec<Arc<dyn pivon_tools::Tool>>, String>) -> Self {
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

    /// Decide whether a repeated VRAM-pressure postpone may be attempted.
    ///
    /// An unchanged failure (same signature) is throttled for the existing
    /// retry interval; after that interval the attempt may repeat but its
    /// identical notification stays suppressed until the signature changes.
    fn postpone_decision(
        &self,
        task_id: &str,
        signature: &str,
        retry_delay: Duration,
        now: Instant,
    ) -> PostponeGate {
        let failures = self
            .postpone_failures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(state) = failures.get(task_id) {
            if state.signature == signature {
                if now.duration_since(state.last_attempt) < retry_delay {
                    return PostponeGate::Throttled;
                }
                return PostponeGate::Attempt {
                    notify_on_failure: !state.notified,
                };
            }
        }
        PostponeGate::Attempt {
            notify_on_failure: true,
        }
    }

    fn record_postpone_failure(
        &self,
        task_id: &str,
        signature: String,
        now: Instant,
        notified: bool,
    ) {
        let mut failures = self
            .postpone_failures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let already_notified = failures
            .get(task_id)
            .filter(|state| state.signature == signature)
            .is_some_and(|state| state.notified);
        failures.insert(
            task_id.to_string(),
            PostponeFailureState {
                signature,
                last_attempt: now,
                notified: notified || already_notified,
            },
        );
    }

    fn clear_postpone_failure(&self, task_id: &str) {
        let mut failures = self
            .postpone_failures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        failures.remove(task_id);
    }

    /// Persist one VRAM-pressure postpone; errors are the caller's to handle.
    fn attempt_postpone_task(
        &self,
        task_id: &str,
        delayed_next_run: u64,
        reason: &str,
    ) -> Result<()> {
        #[cfg(test)]
        {
            self.postpone_attempts.fetch_add(1, Ordering::SeqCst);
            if self.fail_next_postpone.swap(false, Ordering::SeqCst) {
                anyhow::bail!("injected postpone failure");
            }
        }
        self.store.postpone_task(task_id, delayed_next_run, reason)
    }

    #[cfg(test)]
    fn arm_next_postpone_failure(&self) {
        self.fail_next_postpone.store(true, Ordering::SeqCst);
    }

    #[cfg(test)]
    fn postpone_attempt_count(&self) -> usize {
        self.postpone_attempts.load(Ordering::SeqCst)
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
    pub fn set_config(&self, config: &PivonConfig) {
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
            drop(active_runs);
            self.cancel_notify.notify_waiters();
        }
        Ok(changed)
    }

    /// Start the background polling task.
    ///
    /// Fails instead of silently doing nothing when there is no current
    /// Tokio runtime to spawn the loop on.
    pub fn start(self: Arc<Self>) -> Result<JoinHandle<()>> {
        let cancel_token = self.cancel_token.clone();
        let interval = self.poll_interval;

        let rt_handle = tokio::runtime::Handle::try_current().map_err(|_| {
            anyhow::anyhow!("TaskScheduler requires an active Tokio runtime to start")
        })?;
        {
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
            Ok(task)
        }
    }

    /// Stop the background task scheduler.
    pub fn stop(&self) {
        self.cancel_token.cancel();
    }

    /// Query and execute all due tasks with VRAM conflict protection.
    fn remove_active_run(&self, run_id: &str) -> Result<()> {
        self.active_runs
            .lock()
            .map_err(|_| anyhow::anyhow!("active scheduled-run lock poisoned"))?
            .remove(run_id);
        Ok(())
    }

    fn is_uncertain_error(error: &anyhow::Error) -> bool {
        cleanup_is_uncertain(error) || error.to_string().to_ascii_lowercase().contains("uncertain")
    }

    fn resolve_config(&self) -> Result<PivonConfig> {
        match self.runtime_services.as_ref() {
            Some(owner) => Ok(owner.services().config().clone()),
            None => self
                .config
                .read()
                .map(|c| c.clone())
                .map_err(|_| anyhow::anyhow!("scheduler configuration lock poisoned")),
        }
    }

    pub async fn evaluate_due_tasks(&self) -> Result<usize> {
        // Claim, postpone, run and terminal-result writes all belong to one
        // admitted evaluation. Shutdown must wait until this future has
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

        let outcomes = futures_util::future::join_all(
            due_tasks
                .into_iter()
                .map(|task| self.evaluate_single_due_task(task, now_ts)),
        )
        .await;

        let mut claimed_count = 0usize;
        for outcome in outcomes {
            match outcome {
                Ok(n) => claimed_count += n,
                Err(error) => warn!("Scheduled task evaluation error: {error:#}"),
            }
        }
        Ok(claimed_count)
    }

    async fn evaluate_single_due_task(
        &self,
        task: ScheduledTaskRecord,
        now_ts: u64,
    ) -> Result<usize> {
        let task_id = task.id.clone();

        // VRAM Pressure Guard for Agent Prompts:
        // If the user is gaming or heavily using GPU VRAM, do not wake the model.
        // Postpone only this instance by vram_retry_delay_secs and show tray notification.
        if task.task_type == "agent_prompt" {
            if let Some(ref monitor) = self.resource_monitor {
                if monitor.is_currently_under_heavy_load() {
                    let retry_delay_secs = self.vram_retry_delay_secs.load(Ordering::Relaxed);
                    let delay_mins = retry_delay_secs / 60;
                    let delayed_next_run = now_ts + retry_delay_secs;
                    let signature = format!(
                        "{}|{}|{}|{delay_mins}",
                        task_id, task.next_run_at, task.description
                    );
                    let now = Instant::now();
                    let notify_on_failure = match self.postpone_decision(
                        &task_id,
                        &signature,
                        Duration::from_secs(retry_delay_secs),
                        now,
                    ) {
                        PostponeGate::Throttled => {
                            debug!(
                                "Throttling repeated postpone attempt for scheduled agent task [{}] '{}' after a failed postpone; task remains pending.",
                                task_id, task.description
                            );
                            return Ok(1);
                        }
                        PostponeGate::Attempt { notify_on_failure } => notify_on_failure,
                    };

                    match self.attempt_postpone_task(
                        &task_id,
                        delayed_next_run,
                        &format!("delayed: vram pressure (retrying in {}m)", delay_mins),
                    ) {
                        Ok(()) => {
                            self.clear_postpone_failure(&task_id);
                            warn!(
                                "VRAM pressure/gaming detected. Postponing scheduled agent task [{}] '{}' by {} mins.",
                                task_id, task.description, delay_mins
                            );
                            if let Err(error) = self
                                .show_notification(
                                    "Pivon: Scheduled Task Postponed",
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
                        }
                        Err(error) => {
                            warn!(
                                "Failed to postpone scheduled agent task [{}] '{}' under VRAM pressure; task remains pending and will be retried after {}m: {error:#}",
                                task_id, task.description, delay_mins
                            );
                            let mut notified = false;
                            if notify_on_failure {
                                match self
                                    .show_notification(
                                        "Pivon: Scheduled Task Postponed",
                                        &format!(
                                            "Task '{}' could not be postponed due to active GPU usage / gaming; it remains pending and will be retried in {}m.",
                                            task.description, delay_mins
                                        ),
                                    )
                                    .await
                                {
                                    Ok(()) => notified = true,
                                    Err(notify_error) => {
                                        warn!("Scheduled-task postponement failure notification failed: {notify_error:#}");
                                    }
                                }
                            }
                            self.record_postpone_failure(&task_id, signature, now, notified);
                        }
                    }

                    return Ok(1);
                }
            }
        }

        // Pressure has cleared (or does not apply): any failed-postpone
        // suppression for this task is stale and must not outlive the run.
        if task.task_type == "agent_prompt" {
            self.clear_postpone_failure(&task_id);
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
            return Ok(0);
        };
        let Some(effective_task) = self.store.get_scheduled_task(&task.id)? else {
            if let Err(error) = self.store.finish_scheduled_task_run(
                &run.run_id,
                "cancelled",
                None,
                None,
                Some("scheduled task was deleted before execution started"),
                None,
            ) {
                warn!(
                    "Failed to finish scheduled task run {} cancelled after task deletion: {error:#}",
                    run.run_id
                );
                return Err(error);
            }
            return Ok(0);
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
            return Ok(0);
        }

        #[cfg(test)]
        if let Some(barrier) = &self.admission_barrier {
            barrier.wait().await;
            barrier.wait().await;
        }

        let started = match self.store.mark_scheduled_task_run_started(&run.run_id) {
            Ok(started) => started,
            Err(error) => {
                self.remove_active_run(&run.run_id)?;
                return Err(error);
            }
        };
        if !started {
            self.remove_active_run(&run.run_id)?;
            return Ok(0);
        }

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
        self.remove_active_run(&run.run_id)?;
        let run_status = execution.status;
        let result = execution.result.as_deref();
        let error = execution.error.as_deref();
        let is_success = run_status == "success";

        // Calculate next run if recurring (anchored to original schedule_expr).
        // Transient failures on recurring schedules keep the schedule alive by
        // advancing to the next occurrence instead of permanently disabling it.
        let next_run_at = if run_status == "cancelled"
            || effective_task.schedule_type == "once"
            || effective_task
                .max_runs
                .is_some_and(|max_runs| effective_task.run_count.saturating_add(1) >= max_runs)
        {
            None
        } else {
            match compute_next_run_at(&effective_task.schedule_type, &effective_task.schedule_expr)
            {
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

        Ok(1)
    }

    async fn wait_for_durable_cancellation(&self, run: &ScheduledTaskRunRecord) -> Result<()> {
        loop {
            // Register for a cancellation wake-up before the durable check so
            // a notify racing the check is not lost; the 500ms fallback still
            // bounds the wait when cancellation lands directly in the store.
            let notified = self.cancel_notify.notified();
            tokio::pin!(notified);
            let _ = notified.as_mut().enable();
            let store = self.store.clone();
            let run_id = run.run_id.clone();
            let owner_id = run.owner_id.clone();
            let task_revision = run.task_revision;
            let requested = tokio::task::spawn_blocking(move || {
                store.is_scheduled_task_run_cancel_requested(&run_id, &owner_id, task_revision)
            })
            .await
            .map_err(|error| anyhow::anyhow!("scheduled cancellation check task failed: {error}"))??;
            if requested {
                return Ok(());
            }
            tokio::select! {
                _ = &mut notified => {}
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
            }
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
                    .show_notification("Pivon Reminder", &task.payload)
                    .await
                {
                    Ok(()) => ScheduledExecution::success(format!(
                        "Reminder submitted for display: {}",
                        task.payload
                    )),
                    Err(error) if Self::is_uncertain_error(&error) => ScheduledExecution::review(
                        format!("notification submission cleanup is uncertain: {error:#}"),
                        None,
                    ),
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
        if Self::is_uncertain_error(&error) {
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
        if Self::is_uncertain_error(&error) {
            ScheduledExecution::review(
                format!("cancellation cleanup is uncertain: {error:#}"),
                transcript_ref,
            )
        } else {
            ScheduledExecution::cancelled(transcript_ref)
        }
    }

    /// Filter a native tool list down to what a scheduled prompt may use.
    ///
    /// Scheduled runs have no conversation lineage, so lineage-bound tools
    /// are omitted entirely rather than advertised and then failing, and
    /// compute loses only its stored-result operation. The foreground
    /// user scope is never granted here. Independent compute operations
    /// (eval, date, table by path) are retained through the wrapper.
    fn scheduled_tool_set(
        tools: Vec<Arc<dyn pivon_tools::Tool>>,
    ) -> Vec<Arc<dyn pivon_tools::Tool>> {
        tools
            .into_iter()
            .filter_map(|tool| match pivon_tools::Tool::name(tool.as_ref()) {
                "recall_history" | "read_result" => None,
                "compute" => Some(
                    Arc::new(ScheduledComputeTool::new(tool)) as Arc<dyn pivon_tools::Tool>,
                ),
                _ => Some(tool),
            })
            .collect()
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
    ) -> Result<pivon_tools::ToolExecutionResult> {
        let config = self.resolve_config()?;
        let shell_tool = pivon_tools::ShellExecTool::with_policy(config.effective_path_policy());
        let policy = ToolExecutionPolicy::current();
        let required_capability = pivon_tools::Tool::capability(&shell_tool, &json!({}));
        if !policy.allows(required_capability) {
            return Err(policy.blocked_error("scheduled system command", required_capability));
        }

        let mut dispatcher = ToolDispatcher::with_policy(policy);
        dispatcher.register(Arc::new(shell_tool));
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
        let config = match self.resolve_config() {
            Ok(config) => config,
            Err(error) => return ScheduledExecution::attention(format!("{error:#}"), None),
        };
        let runtime_lease = self.runtime_services.as_ref().map(|owner| owner.services());
        let context_manager = match &self.runtime_services {
            Some(runtime) => ContextManager::new_with_runtime(self.store.clone(), runtime.clone()),
            None => ContextManager::new(self.store.clone(), &config),
        };
        let session = match context_manager
            .create_session(Some(&format!("Scheduled task: {description}")), None, None)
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

        let scheduled_config = config.clone();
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
                pivon_tools::default_native_tools_with_policy(
                    config.trust_weight,
                    config.effective_path_policy(),
                )
            });
        dispatcher.register_all(Self::scheduled_tool_set(native_tools));

        // Scheduled prompts run under `ToolExecutionPolicy::new(false)`, which
        // blocks `UnrestrictedExternal` (including all MCP tools). Never start
        // or discover configured MCP transports here — doing so would spawn
        // unusable external processes and could mark unrelated tasks as needing
        // attention. In unit tests, an explicitly injected tool list can still
        // exercise the defense-in-depth dispatch denial boundary.
        #[cfg(not(test))]
        let mcp_error: Option<String> = None;
        #[cfg(test)]
        let mut mcp_error = None;
        #[cfg(test)]
        if let Some(mcp_result) = self.test_mcp_tools.clone() {
            match mcp_result {
                Ok(tools) => dispatcher.register_external(tools),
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
                .execute_turn(
                    pivon_core::engine::TurnRequest {
                        messages: &mut messages,
                        dispatcher: &dispatcher,
                        initial_accounting: None,
                        cancel_token: Some(cancel_token.clone()),
                    },
                    pivon_core::engine::TurnHooks::new(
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
                                    outcome,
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
                                    context_manager.record_tool_message_with_outcome_in(
                                        &mut session_context,
                                        output,
                                        call_id,
                                        name,
                                        sources,
                                        outcome,
                                    )?;
                                }
                                ToolEngineEvent::CallingTool { .. }
                                | ToolEngineEvent::GenerationStopped { .. }
                                | ToolEngineEvent::RepeatedToolFailure { .. }
                                | ToolEngineEvent::Decision { .. }
                                | ToolEngineEvent::ModelRequest { .. } => {}
                            }
                            Ok(())
                        },
                    ),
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
                info!(
                    "TaskScheduler deferring post-task sleep because {} foreground inference lease(s) remain active.",
                    ProcessRegistry::global().active_lease_count()
                );
                return Ok(());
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
pub(crate) mod tests;
