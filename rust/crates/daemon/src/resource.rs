use anyhow::Result;
use piertanova_core::process::ProcessRegistry;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
#[cfg(test)]
use tokio::sync::Mutex;
use tracing::{debug, warn};

#[cfg(feature = "nvml")]
use nvml_wrapper::Nvml;

/// Snapshot of active GPU VRAM allocation and compute load.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VramSnapshot {
    /// Total VRAM capacity in Megabytes.
    pub total_mb: u64,
    /// Total active VRAM used across entire system in Megabytes.
    pub used_mb: u64,
    /// Free VRAM remaining in Megabytes.
    pub free_mb: u64,
    /// VRAM used by external processes (excluding Piertanova's llama-server.exe) in Megabytes.
    pub external_used_mb: Option<u64>,
    /// VRAM allocated specifically by Piertanova's llama-server.exe in Megabytes.
    pub llama_server_used_mb: Option<u64>,
    /// GPU core compute utilization percentage (0 - 100).
    pub gpu_utilization_pct: Option<u32>,
    /// Unix timestamp in milliseconds when this sample was collected.
    pub sampled_at_unix_ms: u64,
}

/// Observed external pressure that reached the debounce threshold.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HeavyLoadObservation {
    pub external_used_mb: u64,
    pub threshold_mb: u64,
    pub gpu_utilization_pct: Option<u32>,
    pub consecutive_polls: u32,
}

/// Hardware Resource Monitor tracking GPU VRAM pressure and gaming load.
pub struct ResourceMonitor {
    poll_interval: Duration,
    vram_pressure_threshold_mb: AtomicU64,
    consecutive_heavy_polls: Arc<AtomicU32>,
    #[cfg(test)]
    mock_snapshot: Arc<Mutex<Option<VramSnapshot>>>,
}

impl ResourceMonitor {
    /// Construct a new Resource Monitor with configured poll interval and external VRAM pressure threshold.
    pub fn new(poll_interval_ms: u64, vram_pressure_threshold_mb: u64) -> Self {
        Self {
            poll_interval: Duration::from_millis(poll_interval_ms),
            vram_pressure_threshold_mb: AtomicU64::new(vram_pressure_threshold_mb),
            consecutive_heavy_polls: Arc::new(AtomicU32::new(0)),
            #[cfg(test)]
            mock_snapshot: Arc::new(Mutex::new(None)),
        }
    }

    /// Polling interval for background watchdog tasks.
    pub fn poll_interval(&self) -> Duration {
        self.poll_interval
    }

    /// External VRAM pressure threshold in Megabytes.
    pub fn vram_pressure_threshold_mb(&self) -> u64 {
        self.vram_pressure_threshold_mb.load(Ordering::Relaxed)
    }

    /// Update the external VRAM threshold used by the live load detector.
    pub fn set_vram_pressure_threshold_mb(&self, threshold_mb: u64) {
        self.vram_pressure_threshold_mb
            .store(threshold_mb, Ordering::Relaxed);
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
        {
            if let Ok(nvml) = Nvml::init() {
                if let Ok(device) = nvml.device_by_index(0) {
                    if let Ok(name) = device.name() {
                        return name;
                    }
                }
            }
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
        let llama_pid = {
            match ProcessRegistry::global().get_server_process().try_lock() {
                Ok(guard) => guard.as_ref().and_then(|p| p.pid()),
                Err(_) => None,
            }
        };

        #[cfg(feature = "nvml")]
        {
            if let Ok(nvml) = Nvml::init() {
                if let Ok(device) = nvml.device_by_index(0) {
                    if let Ok(mem) = device.memory_info() {
                        let total_mb = mem.total / (1024 * 1024);
                        let free_mb = mem.free / (1024 * 1024);
                        let used_mb = mem.used / (1024 * 1024);

                        let gpu_utilization_pct = device.utilization_rates().ok().map(|u| u.gpu);

                        let llama_server_used_mb = llama_pid.and_then(|target_pid| {
                            let mut found = None;
                            if let Ok(procs) = device.running_compute_processes() {
                                for proc in procs {
                                    if proc.pid == target_pid {
                                        found = match proc.used_gpu_memory {
                                            nvml_wrapper::enums::device::UsedGpuMemory::Used(b) =>
                                                Some(b / (1024 * 1024)),
                                            nvml_wrapper::enums::device::UsedGpuMemory::Unavailable => None,
                                        };
                                        break;
                                    }
                                }
                            }
                            if found.is_none() {
                                if let Ok(procs) = device.running_graphics_processes() {
                                    for proc in procs {
                                        if proc.pid == target_pid {
                                            found = match proc.used_gpu_memory {
                                                nvml_wrapper::enums::device::UsedGpuMemory::Used(b) =>
                                                    Some(b / (1024 * 1024)),
                                                nvml_wrapper::enums::device::UsedGpuMemory::Unavailable => None,
                                            };
                                            break;
                                        }
                                    }
                                }
                            }
                            found
                        });

                        let external_used_mb =
                            llama_server_used_mb.map(|own| used_mb.saturating_sub(own));
                        let sampled_at_unix_ms = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis() as u64;

                        return Ok(VramSnapshot {
                            total_mb,
                            used_mb,
                            free_mb,
                            external_used_mb,
                            llama_server_used_mb,
                            gpu_utilization_pct,
                            sampled_at_unix_ms,
                        });
                    }
                }
            }
        }

        anyhow::bail!("GPU VRAM telemetry unavailable: NVML could not provide a memory snapshot")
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

        let threshold_mb = self.vram_pressure_threshold_mb();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_resource_monitor_mock_and_debounce() {
        let monitor = ResourceMonitor::new(1000, 4000);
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
