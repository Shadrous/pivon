use anyhow::Result;
#[cfg(feature = "nvml")]
use piertanova_core::process::ProcessRegistry;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
#[cfg(test)]
use tokio::sync::Mutex;
use tracing::{debug, warn};

pub use piertanova_core::hardware::VramSnapshot;

/// Observed external pressure that reached the debounce threshold.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HeavyLoadObservation {
    pub external_used_mb: u64,
    /// The threshold used for this observation, automatic or set by hand.
    pub threshold_mb: u64,
    pub gpu_utilization_pct: Option<u32>,
    pub consecutive_polls: u32,
}

/// Hardware Resource Monitor tracking GPU VRAM pressure and gaming load.
pub struct ResourceMonitor {
    poll_interval: Duration,
    /// Hand-set threshold in MiB; 0 means automatic.
    vram_pressure_threshold_mb: AtomicU64,
    consecutive_heavy_polls: Arc<AtomicU32>,
    #[cfg(test)]
    mock_snapshot: Arc<Mutex<Option<VramSnapshot>>>,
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
        #[cfg(feature = "nvml")]
        if let Some(name) = piertanova_core::hardware::detect_gpu_name() {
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

        #[cfg(feature = "nvml")]
        {
            let llama_pid = match ProcessRegistry::global().get_server_process().try_lock() {
                Ok(guard) => guard.as_ref().and_then(|process| process.pid()),
                Err(_) => None,
            };
            piertanova_core::hardware::poll_gpu_vram_snapshot(llama_pid)
        }

        #[cfg(not(feature = "nvml"))]
        anyhow::bail!("GPU VRAM telemetry unavailable: NVML support is disabled")
    }
    /// Return an attributed heavy-load observation after three consecutive polls.
    pub fn observe_heavy_load(&self) -> Result<Option<HeavyLoadObservation>> {
        let snapshot = match self.poll_gpu_vram() {
            Ok(s) => s,
            Err(error) => {
                self.reset_debounce();
                warn!(
                    "Failed to poll GPU VRAM: {}. Heavy-load debounce cleared.",
                    error
                );
                return Err(error);
            }
        };

        let Some(external_used_mb) = snapshot.external_used_mb else {
            self.reset_debounce();
            return Ok(None);
        };

        let Some(threshold_mb) = self
            .vram_pressure_threshold_mb()
            .or_else(|| automatic_heavy_load_threshold_mb(snapshot.total_mb))
        else {
            // No card size to work from: never guess heavy load.
            self.reset_debounce();
            return Ok(None);
        };
        // Utilization without process attribution is intentionally not enough
        // to label external gaming or heavy load.
        let is_heavy = external_used_mb > threshold_mb;

        if is_heavy {
            let count = self.consecutive_heavy_polls.fetch_add(1, Ordering::SeqCst) + 1;
            debug!(
                "Heavy external load detected ({}/3 polls): external_vram={}MB (limit {}MB), gpu_util={:?}%",
                count, external_used_mb, threshold_mb, snapshot.gpu_utilization_pct
            );
            if count >= 3 {
                return Ok(Some(HeavyLoadObservation {
                    external_used_mb,
                    threshold_mb,
                    gpu_utilization_pct: snapshot.gpu_utilization_pct,
                    consecutive_polls: count,
                }));
            }
        } else {
            self.consecutive_heavy_polls.store(0, Ordering::SeqCst);
        }
        Ok(None)
    }

    pub fn is_gaming_or_heavy_load(&self) -> bool {
        self.observe_heavy_load()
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

        // Normal snapshot: 2680 MB Piertanova, 500 MB external, 20% GPU util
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
