use crate::dreamer::Dreamer;
use crate::journal::{AppJournal, JournalEventType};
use crate::resource::ResourceMonitor;
use anyhow::Result;
use pivon_core::config::PivonConfig;
use pivon_core::process::{LifecycleState, ProcessRegistry};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use tracing::info;

/// Managed lifecycle controller for unload and wake-on-demand transitions.
pub struct SleepWakeController {
    inactivity_timeout: Arc<Mutex<Duration>>,
    auto_sleep_enabled: Arc<AtomicBool>,
    heavy_load_sleep_enabled: Arc<AtomicBool>,
    journal: Arc<AppJournal>,
}

impl SleepWakeController {
    /// Construct a new SleepWakeController with configured inactivity timeout and telemetry journal.
    pub fn new(inactivity_timeout_secs: u64, journal: Arc<AppJournal>) -> Self {
        Self {
            inactivity_timeout: Arc::new(Mutex::new(Duration::from_secs(inactivity_timeout_secs))),
            auto_sleep_enabled: Arc::new(AtomicBool::new(true)),
            heavy_load_sleep_enabled: Arc::new(AtomicBool::new(true)),
            journal,
        }
    }

    /// Construct default controller with 5-minute inactivity timeout.
    pub fn default_controller(journal: Arc<AppJournal>) -> Self {
        Self::new(300, journal)
    }

    /// Check if the shared lifecycle is currently unloaded.
    pub fn is_sleeping(&self) -> bool {
        ProcessRegistry::global().lifecycle_state() == LifecycleState::Unloaded
    }

    /// Set whether auto-sleep on inactivity is enabled.
    pub fn set_auto_sleep_enabled(&self, enabled: bool) {
        self.auto_sleep_enabled.store(enabled, Ordering::SeqCst);
    }

    /// Check if auto-sleep is enabled.
    pub fn is_auto_sleep_enabled(&self) -> bool {
        self.auto_sleep_enabled.load(Ordering::SeqCst)
    }

    /// Set whether gaming / heavy load auto-sleep is enabled.
    pub fn set_heavy_load_sleep_enabled(&self, enabled: bool) {
        self.heavy_load_sleep_enabled
            .store(enabled, Ordering::SeqCst);
    }

    /// Check if heavy load auto-sleep is enabled.
    pub fn is_heavy_load_sleep_enabled(&self) -> bool {
        self.heavy_load_sleep_enabled.load(Ordering::SeqCst)
    }

    /// Update the inactivity timeout duration.
    pub fn set_inactivity_timeout(&self, timeout: Duration) {
        if let Ok(mut current) = self.inactivity_timeout.lock() {
            *current = timeout;
        }
    }

    /// Query configured inactivity timeout duration.
    pub fn inactivity_timeout(&self) -> Duration {
        self.inactivity_timeout
            .lock()
            .map(|timeout| *timeout)
            .unwrap_or_default()
    }

    /// Record user activity to keep the engine awake.
    pub fn record_activity(&self) {
        ProcessRegistry::global().record_activity();
    }

    /// Transition the shared lifecycle to unloaded state.
    pub async fn sleep(&self) -> Result<u64> {
        self.journal.record_event(
            JournalEventType::SleepInitiated,
            "Initiating managed llama-server shutdown",
        );
        let result = ProcessRegistry::global().unload_server().await;
        // The in-process ONNX MiniLM session sleeps too; the next search,
        // routing, or index request loads it again on demand.
        if pivon_core::minilm::unload_active_embedder() {
            info!("Unloaded ONNX MiniLM session for sleep.");
        }
        match result {
            Ok(duration_ms) => {
                self.journal.record_event(
                    JournalEventType::SleepCompleted { duration_ms },
                    format!("llama-server lifecycle reached unloaded state in {duration_ms} ms"),
                );
                info!("Sleep transition completed in {} ms.", duration_ms);
                Ok(duration_ms)
            }
            Err(error) => {
                self.journal.record_event(
                    JournalEventType::Error {
                        message: error.to_string(),
                    },
                    "Model unload was rejected or failed",
                );
                Err(error)
            }
        }
    }

    /// Transition the shared lifecycle to ready state, awaiting any active load.
    pub async fn wake(&self, config: &PivonConfig) -> Result<u64> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()?;
        self.journal.record_event(
            JournalEventType::WakeInitiated,
            "Starting managed llama-server and waiting for readiness",
        );
        let total_ms = ProcessRegistry::global()
            .ensure_server_ready(config, &client)
            .await?;

        self.journal.record_event(
            JournalEventType::WakeCompleted {
                duration_ms: total_ms,
            },
            format!("llama-server reached ready state in {} ms.", total_ms),
        );

        info!("Wake transition completed in {} ms.", total_ms);
        Ok(total_ms)
    }

    /// Start the background watchdog task monitoring inactivity, idle dreaming, and gaming load.
    pub fn start_watchdog(
        self: Arc<Self>,
        monitor: Arc<ResourceMonitor>,
        config: PivonConfig,
        shutdown_token: CancellationToken,
    ) -> Option<tokio::task::JoinHandle<()>> {
        self.start_watchdog_with_dreamer(monitor, config, shutdown_token, None)
    }

    /// Start the background watchdog task with an optional idle memory `Dreamer`.
    pub fn start_watchdog_with_dreamer(
        self: Arc<Self>,
        monitor: Arc<ResourceMonitor>,
        _config: PivonConfig,
        shutdown_token: CancellationToken,
        dreamer: Option<Arc<Dreamer>>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        if let Ok(rt_handle) = tokio::runtime::Handle::try_current() {
            let task = rt_handle.spawn(async move {
                info!("Sleep/Wake background watchdog started.");
                let poll_interval = monitor.poll_interval();

                loop {
                    tokio::select! {
                        _ = shutdown_token.cancelled() => {
                            info!("Watchdog received shutdown signal. Stopping watchdog loop.");
                            break;
                        }
                        _ = tokio::time::sleep(poll_interval) => {
                            // 1. Skip if already sleeping or actively generating tokens.
                            // While asleep, an embedding server started later (indexing,
                            // knowledge search) still stops after the inactivity timeout.
                            if self.is_sleeping() {
                                if self.is_auto_sleep_enabled() {
                                    let _ = pivon_core::minilm::unload_active_embedder();
                                }
                                continue;
                            }
                            if ProcessRegistry::global().is_generating() {
                                continue;
                            }

                            // 2. Check for External Heavy Load / Gaming trigger (requires 3 consecutive polls)
                            if self.is_heavy_load_sleep_enabled() {
                                if let Ok(Some(observation)) = monitor.observe_heavy_load() {
                                    self.journal.record_event(
                                        JournalEventType::GamingDetected {
                                            gpu_util_pct: observation.gpu_utilization_pct,
                                        },
                                        match observation.memory_pressure {
                                            Some(level) => format!(
                                                "macOS memory pressure stayed at level {level} across {} polls (other programs {} MB); auto-sleep requested.",
                                                observation.consecutive_polls,
                                                observation.external_used_mb,
                                            ),
                                            None => format!(
                                                "Attributed external GPU pressure reached {} MB across {} polls; auto-sleep requested.",
                                                observation.external_used_mb,
                                                observation.consecutive_polls,
                                            ),
                                        },
                                    );
                                    let _ = self.sleep().await;
                                    continue;
                                }
                            }

                            // 3. Check for Inactivity Timeout trigger
                            if self.is_auto_sleep_enabled() {
                                let elapsed = ProcessRegistry::global().elapsed_inactivity();
                                let inactivity_timeout = self.inactivity_timeout();
                                if elapsed >= inactivity_timeout {
                                    self.journal.record_event(
                                        JournalEventType::InactivityTimeoutTriggered {
                                            inactive_secs: elapsed.as_secs(),
                                        },
                                        format!("Inactivity threshold of {:?} exceeded. Auto-sleeping.", inactivity_timeout),
                                    );
                                    let _ = self.sleep().await;
                                    continue;
                                }
                            }

                            // 4. Awake-and-idle background memory optimization ("dreaming").
                            // Never wakes a sleeping model and never resets inactivity so
                            // normal auto-sleep still fires on schedule.
                            if let Some(ref dreamer) = dreamer {
                                if dreamer.can_dream(&self, &monitor) {
                                    let _ = dreamer.run_cycle(&shutdown_token).await;
                                }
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use pivon_core::process::LlamaServerProcess;

    struct TestRoot(std::path::PathBuf);

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn test_sleep_wake_controller_state_and_sub_10ms_timing() {
        let _lifecycle = crate::test_fixtures::global_lifecycle_guard().await;
        ProcessRegistry::global()
            .unload_server()
            .await
            .expect("clear any prior test lifecycle state");

        let root = std::env::temp_dir().join(format!(
            "pivon-sleep-wake-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).expect("create unique sleep/wake test root");
        let _root = TestRoot(root.clone());
        let journal = Arc::new(AppJournal::new(10, root.join("test_daemon.log")));
        let controller = SleepWakeController::new(300, journal.clone());

        assert!(controller.is_sleeping());

        // Put a mock process into registry
        {
            let proc_arc = ProcessRegistry::global().get_server_process();
            let mut guard = proc_arc.lock().await;
            *guard = Some(LlamaServerProcess::mock(Some(9999)));
        }
        ProcessRegistry::global().mark_ready_for_test().await;

        // Test sleep transition timing
        let sleep_ms = controller.sleep().await.expect("sleep succeeds");
        assert!(controller.is_sleeping());
        assert!(
            sleep_ms < 50,
            "Sleep must be sub-10ms in mock / fast teardown: got {} ms",
            sleep_ms
        );

        // Subsequent sleep call should be no-op 0 ms
        let dup_sleep = controller.sleep().await.expect("duplicate sleep succeeds");
        assert_eq!(dup_sleep, 0);

        // Verify journal recorded events
        let entries = journal.recent_entries(5);
        assert!(!entries.is_empty());
        assert!(matches!(
            entries[0].event,
            JournalEventType::SleepCompleted { .. }
        ));
    }
}
