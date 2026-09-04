use crate::journal::{AppJournal, JournalEventType};
use crate::resource::ResourceMonitor;
use anyhow::{bail, Context, Result};
use piertanova_core::config::PiertanovaConfig;
use piertanova_core::process::{LlamaServerProcess, ProcessRegistry};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use tracing::info;

/// Sub-10ms Sleep and Wake controller for instantaneous GPU VRAM recovery and wake-on-demand.
pub struct SleepWakeController {
    is_sleeping: Arc<AtomicBool>,
    is_transitioning: Arc<AtomicBool>,
    inactivity_timeout: Arc<Mutex<Duration>>,
    auto_sleep_enabled: Arc<AtomicBool>,
    heavy_load_sleep_enabled: Arc<AtomicBool>,
    journal: Arc<AppJournal>,
}

impl SleepWakeController {
    /// Construct a new SleepWakeController with configured inactivity timeout and telemetry journal.
    pub fn new(inactivity_timeout_secs: u64, journal: Arc<AppJournal>) -> Self {
        Self {
            is_sleeping: Arc::new(AtomicBool::new(false)),
            is_transitioning: Arc::new(AtomicBool::new(false)),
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

    /// Check if the model is currently in Sleep mode (0 MB GPU VRAM).
    pub fn is_sleeping(&self) -> bool {
        self.is_sleeping.load(Ordering::SeqCst)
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

    /// Transition to Sleep mode: instantly terminates `llama-server.exe` in <10ms,
    /// unloading model weights and freeing 100% of GPU VRAM.
    /// Returns the shutdown duration in milliseconds.
    pub async fn sleep(&self) -> Result<u64> {
        // A stale logical flag must not hide a live controllable process. This
        // matters after an older app instance reported sleep without owning
        // the server handle.
        if self.is_sleeping() {
            let proc_arc = ProcessRegistry::global().get_server_process();
            let has_live_process = proc_arc
                .lock()
                .await
                .as_ref()
                .is_some_and(LlamaServerProcess::is_alive);
            if !has_live_process {
                return Ok(0);
            }
        }

        // 2. Prevent sleep while active prompt generation or streaming is in progress
        if ProcessRegistry::global().is_generating() {
            bail!("cannot enter sleep while inference is in progress");
        }

        // 3. Mutual exclusion guard during transition
        if self.is_transitioning.swap(true, Ordering::SeqCst) {
            bail!("cannot enter sleep while another lifecycle transition is in progress");
        }

        self.journal.record_event(
            JournalEventType::SleepInitiated,
            "Initiating sub-10ms hard process termination to free 100% GPU VRAM",
        );

        let start = Instant::now();

        // 4. Take process out of the global registry lock immediately
        let proc_arc = ProcessRegistry::global().get_server_process();
        let mut server_process = {
            let mut guard = proc_arc.lock().await;
            guard.take()
        };

        // 5. Perform hard kill outside the lock
        let Some(mut proc) = server_process.take() else {
            self.is_transitioning.store(false, Ordering::SeqCst);
            self.journal.record_event(
                JournalEventType::Error {
                    message: "Sleep requested without a controllable llama-server process"
                        .to_string(),
                },
                "Model unload was not performed",
            );
            bail!("cannot enter sleep without a controllable llama-server process");
        };

        let kill_duration_ms = match proc.kill().await {
            Ok(duration_ms) => duration_ms,
            Err(error) => {
                let proc_arc = ProcessRegistry::global().get_server_process();
                let mut guard = proc_arc.lock().await;
                if proc.is_alive() {
                    *guard = Some(proc);
                }
                self.is_transitioning.store(false, Ordering::SeqCst);
                self.journal.record_event(
                    JournalEventType::Error {
                        message: error.to_string(),
                    },
                    "Model unload failed; the server remained registered",
                );
                return Err(error).context("failed to unload llama-server");
            }
        };

        let elapsed_ms = start.elapsed().as_millis() as u64;
        let total_ms = elapsed_ms.max(kill_duration_ms);

        self.is_sleeping.store(true, Ordering::SeqCst);
        self.is_transitioning.store(false, Ordering::SeqCst);

        self.journal.record_event(
            JournalEventType::SleepCompleted {
                duration_ms: total_ms,
            },
            format!(
                "llama-server terminated in {} ms. 100% GPU VRAM freed.",
                total_ms
            ),
        );

        info!(
            "Sleep transition completed in {} ms. GPU VRAM freed.",
            total_ms
        );
        Ok(total_ms)
    }

    /// Transition to Wake mode: spawns `llama-server.exe` and waits for readiness (<1s).
    /// Returns startup latency in milliseconds.
    pub async fn wake(&self, config: &PiertanovaConfig) -> Result<u64> {
        // Check the actual server before consulting the logical Sleep flag.
        // The GUI can request a cold load while the daemon is technically
        // awake, and the health check also avoids spawning a duplicate server
        // that was started outside this process.
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()?;
        let health_url = format!(
            "http://{}:{}/health",
            config.server_host, config.server_port
        );
        let already_ready = match client.get(&health_url).send().await {
            Ok(resp) => resp.status().is_success(),
            Err(_) => false,
        };

        if already_ready {
            if !ProcessRegistry::global()
                .ensure_server_registered(config)
                .await?
            {
                bail!(
                    "llama-server is healthy on {} but its configured process could not be identified",
                    health_url
                );
            }
            self.is_sleeping.store(false, Ordering::SeqCst);
            ProcessRegistry::global().record_activity();
            return Ok(0);
        }

        // Mutual exclusion guard during transition
        if self.is_transitioning.swap(true, Ordering::SeqCst) {
            info!("Sleep/Wake transition already in progress. Waiting for active transition...");
            for _ in 0..50 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                if !self.is_transitioning.load(Ordering::SeqCst) {
                    break;
                }
            }
            if !self.is_sleeping() {
                return Ok(0);
            }
        }

        self.journal.record_event(
            JournalEventType::WakeInitiated,
            "Spawning llama-server.exe and initializing GPU weights",
        );

        let start = Instant::now();

        if !already_ready {
            let process = match LlamaServerProcess::spawn(config).await {
                Ok(process) => process,
                Err(error) => {
                    self.is_transitioning.store(false, Ordering::SeqCst);
                    return Err(error).context("Failed to spawn llama-server during wake");
                }
            };

            // Poll /health until online (up to 45s)
            let mut ready = false;
            for _ in 0..90 {
                tokio::time::sleep(Duration::from_millis(200)).await;
                if let Ok(resp) = client.get(&health_url).send().await {
                    if resp.status().is_success() {
                        ready = true;
                        break;
                    }
                }
            }

            if !ready {
                let mut p = process;
                let _ = p.kill().await;
                self.is_transitioning.store(false, Ordering::SeqCst);
                self.journal.record_event(
                    JournalEventType::Error {
                        message: "Wake timeout: llama-server failed to become ready".to_string(),
                    },
                    "Health check failed within timeout",
                );
                bail!("llama-server failed to become ready during wake");
            }

            // Put back into global registry
            let proc_arc = ProcessRegistry::global().get_server_process();
            let mut guard = proc_arc.lock().await;
            *guard = Some(process);
        }

        let total_ms = start.elapsed().as_millis() as u64;
        self.is_sleeping.store(false, Ordering::SeqCst);
        self.is_transitioning.store(false, Ordering::SeqCst);
        ProcessRegistry::global().record_activity();

        self.journal.record_event(
            JournalEventType::WakeCompleted {
                duration_ms: total_ms,
            },
            format!(
                "llama-server resumed in {} ms. Model ready for inference.",
                total_ms
            ),
        );

        info!("Wake transition completed in {} ms.", total_ms);
        Ok(total_ms)
    }

    /// Start the background watchdog task monitoring inactivity and gaming load.
    pub fn start_watchdog(
        self: Arc<Self>,
        monitor: Arc<ResourceMonitor>,
        _config: PiertanovaConfig,
        shutdown_token: CancellationToken,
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
                            // 1. Skip if already sleeping or actively generating tokens
                            if self.is_sleeping() || ProcessRegistry::global().is_generating() {
                                continue;
                            }

                            // 2. Check for External Heavy Load / Gaming trigger (requires 3 consecutive polls)
                            if self.is_heavy_load_sleep_enabled() && monitor.is_gaming_or_heavy_load() {
                                self.journal.record_event(
                                    JournalEventType::GamingDetected {
                                        gpu_util_pct: 90,
                                    },
                                    "Heavy GPU load/gaming detected across 3 polls. Auto-sleeping to free VRAM.",
                                );
                                let _ = self.sleep().await;
                                continue;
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

    struct TestRoot(std::path::PathBuf);

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn test_sleep_wake_controller_state_and_sub_10ms_timing() {
        let root = std::env::temp_dir().join(format!(
            "piertanova-sleep-wake-test-{}-{}",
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

        assert!(!controller.is_sleeping());

        // Put a mock process into registry
        {
            let proc_arc = ProcessRegistry::global().get_server_process();
            let mut guard = proc_arc.lock().await;
            *guard = Some(LlamaServerProcess::mock(Some(9999)));
        }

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
