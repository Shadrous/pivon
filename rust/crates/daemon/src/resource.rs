use anyhow::Result;
use pivon_core::process::ProcessRegistry;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
#[cfg(test)]
use tokio::sync::Mutex;
use tracing::{debug, warn};

pub use pivon_core::hardware::VramSnapshot;

/// Observed external pressure that reached the debounce threshold.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HeavyLoadObservation {
    pub external_used_mb: u64,
    /// The threshold used for this observation, automatic or set by hand.
    pub threshold_mb: u64,
    pub gpu_utilization_pct: Option<u32>,
    pub consecutive_polls: u32,
    /// The macOS memory-pressure level behind this observation (2 warning,
    /// 4 critical); `None` where the memory threshold decided.
    #[serde(default)]
    pub memory_pressure: Option<u32>,
}

/// Hardware Resource Monitor tracking GPU VRAM pressure and gaming load.
pub struct ResourceMonitor {
    poll_interval: Duration,
    /// Hand-set threshold in MiB; 0 means automatic.
    vram_pressure_threshold_mb: AtomicU64,
    consecutive_heavy_polls: Arc<AtomicU32>,
    #[cfg(test)]
    mock_snapshot: Arc<Mutex<Option<VramSnapshot>>>,
    #[cfg(test)]
    mock_pressure: AtomicU32,
}

fn llama_pid() -> Option<u32> {
    match ProcessRegistry::global().get_server_process().try_lock() {
        Ok(guard) => guard.as_ref().and_then(|process| process.pid()),
        Err(_) => None,
    }
}

impl ResourceMonitor {
    /// Construct a monitor. `vram_pressure_threshold_mb` is the hand-set
    /// external VRAM threshold; `None` works it out from the card
    /// ([`automatic_heavy_load_threshold_mb`]).
    pub fn new(poll_interval_ms: u64, vram_pressure_threshold_mb: Option<u64>) -> Self {
        Self {
            poll_interval: Duration::from_millis(poll_interval_ms),
            vram_pressure_threshold_mb: AtomicU64::new(vram_pressure_threshold_mb.unwrap_or(0)),
            consecutive_heavy_polls: Arc::new(AtomicU32::new(0)),
            #[cfg(test)]
            mock_snapshot: Arc::new(Mutex::new(None)),
            #[cfg(test)]
            mock_pressure: AtomicU32::new(0),
        }
    }

    /// Polling interval for background watchdog tasks.
    pub fn poll_interval(&self) -> Duration {
        self.poll_interval
    }

    /// Hand-set external VRAM threshold in MiB; `None` is automatic.
    pub fn vram_pressure_threshold_mb(&self) -> Option<u64> {
        Some(self.vram_pressure_threshold_mb.load(Ordering::Relaxed)).filter(|&mb| mb > 0)
    }

    /// Update the external VRAM threshold used by the live load detector.
    pub fn set_vram_pressure_threshold_mb(&self, threshold_mb: Option<u64>) {
        self.vram_pressure_threshold_mb
            .store(threshold_mb.unwrap_or(0), Ordering::Relaxed);
    }

    /// Configure a synthetic snapshot for unit testing.
    #[cfg(test)]
    #[doc(hidden)]
    pub async fn set_mock_snapshot(&self, snapshot: Option<VramSnapshot>) {
        let mut lock = self.mock_snapshot.lock().await;
        *lock = snapshot;
    }

    /// Dynamically detect installed GPU name via NVML.
    pub fn detect_gpu_name() -> String {
        #[cfg(not(target_os = "macos"))]
        if let Some(name) = pivon_core::hardware::detect_gpu_name() {
            return name;
        }
        "GPU telemetry unavailable".to_string()
    }

    /// Poll the GPU for current VRAM usage, external VRAM pressure, and utilization.
    pub fn poll_gpu_vram(&self) -> Result<VramSnapshot> {
        #[cfg(test)]
        if let Ok(guard) = self.mock_snapshot.try_lock() {
            if let Some(ref mock) = *guard {
                return Ok(mock.clone());
            }
        }

        #[cfg(target_os = "macos")]
        {
            pivon_core::hardware::unified_memory_snapshot(llama_pid())
                .ok_or_else(|| anyhow::anyhow!("shared memory telemetry unavailable"))
        }

        #[cfg(not(target_os = "macos"))]
        {
            pivon_core::hardware::poll_gpu_vram_snapshot(llama_pid())
        }
    }

    /// The macOS memory-pressure level, or a test value.
    fn memory_pressure_level(&self) -> Option<u32> {
        // Tests see only the mock, so they behave the same on every machine.
        #[cfg(test)]
        {
            Some(self.mock_pressure.load(Ordering::Relaxed)).filter(|level| *level > 0)
        }
        #[cfg(not(test))]
        pivon_core::hardware::macos_memory_pressure_level()
    }

    /// Set a synthetic macOS pressure level for unit tests (0 clears it).
    #[cfg(test)]
    pub fn set_mock_pressure(&self, level: u32) {
        self.mock_pressure.store(level, Ordering::Relaxed);
    }
    /// Return an attributed heavy-load observation after three consecutive polls
    /// using the monitor's own debounce counter.
    pub fn observe_heavy_load(&self) -> Result<Option<HeavyLoadObservation>> {
        self.observe_heavy_load_with_counter(&self.consecutive_heavy_polls)
    }

    /// Return an attributed heavy-load observation after three consecutive polls
    /// using a caller-owned debounce counter so independent subsystems do not race.
    pub fn observe_heavy_load_with_counter(
        &self,
        counter: &AtomicU32,
    ) -> Result<Option<HeavyLoadObservation>> {
        let snapshot = match self.poll_gpu_vram() {
            Ok(s) => s,
            Err(error) => {
                counter.store(0, Ordering::SeqCst);
                warn!(
                    "Failed to poll GPU VRAM: {}. Heavy-load debounce cleared.",
                    error
                );
                return Err(error);
            }
        };

        let Some(external_used_mb) = snapshot.external_used_mb else {
            counter.store(0, Ordering::SeqCst);
            return Ok(None);
        };

        // Shared memory without a hand-set threshold: the OS pressure level
        // decides (warning or critical), since other programs holding half of
        // the memory is normal there.
        let pressure = (self.vram_pressure_threshold_mb().is_none())
            .then(|| self.memory_pressure_level())
            .flatten();
        let (is_heavy, threshold_mb, memory_pressure) = if let Some(level) = pressure {
            (level >= 2, 0, Some(level))
        } else {
            let Some(threshold_mb) = self
                .vram_pressure_threshold_mb()
                .or_else(|| automatic_heavy_load_threshold_mb(snapshot.total_mb))
            else {
                // No card size to work from: never guess heavy load.
                counter.store(0, Ordering::SeqCst);
                return Ok(None);
            };
            // Utilization without process attribution is intentionally not
            // enough to label external gaming or heavy load.
            (external_used_mb > threshold_mb, threshold_mb, None)
        };

        if is_heavy {
            let count = counter.fetch_add(1, Ordering::SeqCst) + 1;
            debug!(
                "Heavy external load detected ({}/3 polls): external={}MB (limit {}MB), pressure={:?}, gpu_util={:?}%",
                count, external_used_mb, threshold_mb, memory_pressure, snapshot.gpu_utilization_pct
            );
            if count >= 3 {
                return Ok(Some(HeavyLoadObservation {
                    external_used_mb,
                    threshold_mb,
                    gpu_utilization_pct: snapshot.gpu_utilization_pct,
                    consecutive_polls: count,
                    memory_pressure,
                }));
            }
        } else {
            counter.store(0, Ordering::SeqCst);
        }
        Ok(None)
    }

    pub fn is_gaming_or_heavy_load(&self) -> bool {
        self.observe_heavy_load()
            .is_ok_and(|observation| observation.is_some())
    }

    /// Single-poll heavy-load check without mutating the watchdog's 3-poll
    /// debounce counter (used by `TaskScheduler` so an `agent_prompt` due
    /// during active gaming does not wake the model on poll 1).
    pub fn is_currently_under_heavy_load(&self) -> bool {
        let Ok(snapshot) = self.poll_gpu_vram() else {
            return false;
        };
        let Some(external_used_mb) = snapshot.external_used_mb else {
            return false;
        };
        let pressure = (self.vram_pressure_threshold_mb().is_none())
            .then(|| self.memory_pressure_level())
            .flatten();
        if let Some(level) = pressure {
            return level >= 2;
        }
        let Some(threshold_mb) = self
            .vram_pressure_threshold_mb()
            .or_else(|| automatic_heavy_load_threshold_mb(snapshot.total_mb))
        else {
            return false;
        };
        external_used_mb > threshold_mb
    }

    pub fn is_gaming_or_heavy_load_with_counter(&self, counter: &AtomicU32) -> bool {
        self.observe_heavy_load_with_counter(counter)
            .is_ok_and(|observation| observation.is_some())
    }

    /// Retrieve the current consecutive heavy load poll count.
    pub fn consecutive_heavy_polls(&self) -> u32 {
        self.consecutive_heavy_polls.load(Ordering::SeqCst)
    }

    /// Reset debounce counter.
    pub fn reset_debounce(&self) {
        self.consecutive_heavy_polls.store(0, Ordering::SeqCst);
    }
}

/// Other programs using more than half of the card's memory count as heavy
/// load: at that point a game or other GPU work and the model no longer fit
/// together comfortably. `None` when the card's size is unknown.
pub fn automatic_heavy_load_threshold_mb(card_total_mb: u64) -> Option<u64> {
    (card_total_mb > 0).then_some(card_total_mb / 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn external(total_mb: u64, external_mb: u64) -> VramSnapshot {
        VramSnapshot {
            total_mb,
            used_mb: external_mb,
            free_mb: total_mb.saturating_sub(external_mb),
            external_used_mb: Some(external_mb),
            llama_server_used_mb: Some(0),
            gpu_utilization_pct: Some(80),
            sampled_at_unix_ms: 1,
        }
    }

    #[tokio::test]
    async fn automatic_threshold_is_half_of_the_card() {
        assert_eq!(automatic_heavy_load_threshold_mb(6144), Some(3072));
        assert_eq!(automatic_heavy_load_threshold_mb(24_576), Some(12_288));
        assert_eq!(automatic_heavy_load_threshold_mb(0), None);

        let monitor = ResourceMonitor::new(1000, None);
        // 2.5 GB of other programs on a 6 GB card is not heavy load...
        monitor.set_mock_snapshot(Some(external(6144, 2500))).await;
        for _ in 0..3 {
            assert!(!monitor.is_gaming_or_heavy_load());
        }
        // ...but the same 2.5 GB counts on a 4 GB card.
        monitor.set_mock_snapshot(Some(external(4096, 2500))).await;
        assert!(!monitor.is_gaming_or_heavy_load());
        assert!(!monitor.is_gaming_or_heavy_load());
        let observation = monitor.observe_heavy_load().unwrap().unwrap();
        assert_eq!(observation.threshold_mb, 2048);

        // Unknown card size never reports heavy load.
        monitor.reset_debounce();
        monitor.set_mock_snapshot(Some(external(0, 9000))).await;
        for _ in 0..3 {
            assert!(!monitor.is_gaming_or_heavy_load());
        }

        // A hand-set threshold wins.
        monitor.set_vram_pressure_threshold_mb(Some(4000));
        assert_eq!(monitor.vram_pressure_threshold_mb(), Some(4000));
        monitor.set_mock_snapshot(Some(external(4096, 2500))).await;
        for _ in 0..3 {
            assert!(!monitor.is_gaming_or_heavy_load());
        }
    }

    #[tokio::test]
    async fn shared_memory_uses_the_pressure_level() {
        let monitor = ResourceMonitor::new(1000, None);
        // 12 GB of other programs on a 16 GB Mac is normal at level 1.
        monitor
            .set_mock_snapshot(Some(external(16_384, 12_000)))
            .await;
        monitor.set_mock_pressure(1);
        for _ in 0..3 {
            assert!(!monitor.is_gaming_or_heavy_load());
        }
        // Warning pressure for three polls is heavy load.
        monitor.set_mock_pressure(2);
        assert!(!monitor.is_gaming_or_heavy_load());
        assert!(!monitor.is_gaming_or_heavy_load());
        let observation = monitor.observe_heavy_load().unwrap().unwrap();
        assert_eq!(observation.memory_pressure, Some(2));
        // A hand-set threshold replaces the pressure level.
        monitor.reset_debounce();
        monitor.set_vram_pressure_threshold_mb(Some(13_000));
        for _ in 0..3 {
            assert!(!monitor.is_gaming_or_heavy_load());
        }
    }

    #[tokio::test]
    async fn test_resource_monitor_mock_and_debounce() {
        let monitor = ResourceMonitor::new(1000, Some(4000));
        assert_eq!(monitor.consecutive_heavy_polls(), 0);

        monitor
            .set_mock_snapshot(Some(VramSnapshot {
                total_mb: 6144,
                used_mb: 5500,
                free_mb: 644,
                external_used_mb: None,
                llama_server_used_mb: None,
                gpu_utilization_pct: Some(99),
                sampled_at_unix_ms: 4,
            }))
            .await;
        assert!(!monitor.is_gaming_or_heavy_load());
        assert_eq!(monitor.consecutive_heavy_polls(), 0);

        // Normal snapshot: 2680 MB Pivon, 500 MB external, 20% GPU util
        monitor
            .set_mock_snapshot(Some(VramSnapshot {
                total_mb: 6144,
                used_mb: 3180,
                free_mb: 2964,
                external_used_mb: Some(500),
                llama_server_used_mb: Some(2680),
                gpu_utilization_pct: Some(20),
                sampled_at_unix_ms: 1,
            }))
            .await;

        assert!(!monitor.is_gaming_or_heavy_load());
        assert_eq!(monitor.consecutive_heavy_polls(), 0);

        // Heavy external load: 4500 MB external VRAM (game launched)
        monitor
            .set_mock_snapshot(Some(VramSnapshot {
                total_mb: 6144,
                used_mb: 5500,
                free_mb: 644,
                external_used_mb: Some(4500),
                llama_server_used_mb: Some(1000),
                gpu_utilization_pct: Some(90),
                sampled_at_unix_ms: 2,
            }))
            .await;

        // Poll 1: heavy detected, but debounce requires 3
        assert!(!monitor.is_gaming_or_heavy_load());
        assert_eq!(monitor.consecutive_heavy_polls(), 1);

        // Poll 2: heavy detected, count is 2
        assert!(!monitor.is_gaming_or_heavy_load());
        assert_eq!(monitor.consecutive_heavy_polls(), 2);

        // Poll 3: confirmed heavy load!
        assert!(monitor.is_gaming_or_heavy_load());
        assert_eq!(monitor.consecutive_heavy_polls(), 3);

        // Normal snapshot clears debounce counter
        monitor
            .set_mock_snapshot(Some(VramSnapshot {
                total_mb: 6144,
                used_mb: 2680,
                free_mb: 3464,
                external_used_mb: Some(0),
                llama_server_used_mb: Some(2680),
                gpu_utilization_pct: Some(5),
                sampled_at_unix_ms: 3,
            }))
            .await;

        assert!(!monitor.is_gaming_or_heavy_load());
        assert_eq!(monitor.consecutive_heavy_polls(), 0);
    }
}
