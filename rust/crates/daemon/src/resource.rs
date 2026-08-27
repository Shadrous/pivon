use anyhow::Result;
use piertanova_core::process::ProcessRegistry;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;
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
    pub external_used_mb: u64,
    /// VRAM allocated specifically by Piertanova's llama-server.exe in Megabytes.
    pub llama_server_used_mb: u64,
    /// GPU core compute utilization percentage (0 - 100).
    pub gpu_utilization_pct: u32,
}

impl VramSnapshot {
    /// Baseline default snapshot for 6 GB RTX 3060 Mobile target rig.
    pub fn default_target_rig() -> Self {
        Self {
            total_mb: 6144,
            used_mb: 2680,
            free_mb: 3464,
            external_used_mb: 0,
            llama_server_used_mb: 2680,
            gpu_utilization_pct: 0,
        }
    }
}

/// Hardware Resource Monitor tracking GPU VRAM pressure and gaming load.
pub struct ResourceMonitor {
    poll_interval: Duration,
    vram_pressure_threshold_mb: u64,
    gpu_load_threshold_pct: u32,
    consecutive_heavy_polls: Arc<AtomicU32>,
    mock_snapshot: Arc<Mutex<Option<VramSnapshot>>>,
}

impl ResourceMonitor {
    /// Construct a new Resource Monitor with configured poll interval and external VRAM pressure threshold.
    pub fn new(poll_interval_ms: u64, vram_pressure_threshold_mb: u64) -> Self {
        Self {
            poll_interval: Duration::from_millis(poll_interval_ms),
            vram_pressure_threshold_mb,
            gpu_load_threshold_pct: 85,
            consecutive_heavy_polls: Arc::new(AtomicU32::new(0)),
            mock_snapshot: Arc::new(Mutex::new(None)),
        }
    }

    /// Polling interval for background watchdog tasks.
    pub fn poll_interval(&self) -> Duration {
        self.poll_interval
    }

    /// External VRAM pressure threshold in Megabytes.
    pub fn vram_pressure_threshold_mb(&self) -> u64 {
        self.vram_pressure_threshold_mb
    }

    /// Internal test helper: Configure a synthetic mock snapshot for automated unit testing.
    #[doc(hidden)]
    pub async fn set_mock_snapshot(&self, snapshot: Option<VramSnapshot>) {
        let mut lock = self.mock_snapshot.lock().await;
        *lock = snapshot;
    }

    /// Dynamically detect installed GPU name via NVML or return a generic accelerator label.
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
        "Local System Accelerator".to_string()
    }

    /// Poll the GPU for current VRAM usage, external VRAM pressure, and utilization.
    pub fn poll_gpu_vram(&self) -> Result<VramSnapshot> {
        // 1. Check if a test mock snapshot is active
        if let Ok(guard) = self.mock_snapshot.try_lock() {
            if let Some(ref mock) = *guard {
                return Ok(mock.clone());
            }
        }

        // 2. Query llama-server PID from ProcessRegistry without panicking if None or locked
        let llama_pid = {
            match ProcessRegistry::global().get_server_process().try_lock() {
                Ok(guard) => guard.as_ref().and_then(|p| p.pid()),
                Err(_) => None,
            }
        };

        // 3. Attempt hardware polling via NVML
        #[cfg(feature = "nvml")]
        {
            if let Ok(nvml) = Nvml::init() {
                if let Ok(device) = nvml.device_by_index(0) {
                    if let Ok(mem) = device.memory_info() {
                        let total_mb = mem.total / (1024 * 1024);
                        let free_mb = mem.free / (1024 * 1024);
                        let used_mb = mem.used / (1024 * 1024);

                        let gpu_utilization_pct =
                            device.utilization_rates().map(|u| u.gpu).unwrap_or(0);

                        let mut llama_server_used_mb = 0u64;
                        if let Some(target_pid) = llama_pid {
                            // Scan running compute and graphics processes for llama-server PID
                            let mut found_proc_mem = 0u64;
                            if let Ok(procs) = device.running_compute_processes() {
                                for proc in procs {
                                    if proc.pid == target_pid {
                                        found_proc_mem = match proc.used_gpu_memory {
                                            nvml_wrapper::enums::device::UsedGpuMemory::Used(b) => b / (1024 * 1024),
                                            nvml_wrapper::enums::device::UsedGpuMemory::Unavailable => 0,
                                        };
                                        break;
                                    }
                                }
                            }
                            if found_proc_mem == 0 {
                                if let Ok(procs) = device.running_graphics_processes() {
                                    for proc in procs {
                                        if proc.pid == target_pid {
                                            found_proc_mem = match proc.used_gpu_memory {
                                                nvml_wrapper::enums::device::UsedGpuMemory::Used(b) => b / (1024 * 1024),
                                                nvml_wrapper::enums::device::UsedGpuMemory::Unavailable => 0,
                                            };
                                            break;
                                        }
                                    }
                                }
                            }

                            llama_server_used_mb = if found_proc_mem > 0 {
                                found_proc_mem
                            } else {
                                // Model is active, estimate ~2.62 GB default if process query restricted
                                2680
                            };
                        }

                        let external_used_mb = used_mb.saturating_sub(llama_server_used_mb);

                        return Ok(VramSnapshot {
                            total_mb,
                            used_mb,
                            free_mb,
                            external_used_mb,
                            llama_server_used_mb,
                            gpu_utilization_pct,
                        });
                    }
                }
            }
        }

        // 4. Safe fallback for systems without NVML / non-NVIDIA GPU
        debug!("NVML unavailable. Using hardware profile fallback telemetry.");
        let (used_mb, llama_used_mb) = if llama_pid.is_some() {
            (2680, 2680)
        } else {
            (0, 0)
        };

        Ok(VramSnapshot {
            total_mb: 6144,
            used_mb,
            free_mb: 6144u64.saturating_sub(used_mb),
            external_used_mb: 0,
            llama_server_used_mb: llama_used_mb,
            gpu_utilization_pct: 0,
        })
    }

    /// Check whether external 3D gaming or heavy GPU load is active.
    /// Requires 3 consecutive intervals of high external VRAM or GPU load to avoid false triggers.
    pub fn is_gaming_or_heavy_load(&self) -> bool {
        let snapshot = match self.poll_gpu_vram() {
            Ok(s) => s,
            Err(e) => {
                warn!("Failed to poll GPU VRAM: {}. Assuming normal load.", e);
                return false;
            }
        };

        let is_heavy = snapshot.external_used_mb > self.vram_pressure_threshold_mb
            || snapshot.gpu_utilization_pct >= self.gpu_load_threshold_pct;

        if is_heavy {
            let count = self.consecutive_heavy_polls.fetch_add(1, Ordering::SeqCst) + 1;
            debug!(
                "Heavy load detected ({}/3 polls): external_vram={}MB (limit {}MB), gpu_util={}%",
                count,
                snapshot.external_used_mb,
                self.vram_pressure_threshold_mb,
                snapshot.gpu_utilization_pct
            );
            count >= 3
        } else {
            self.consecutive_heavy_polls.store(0, Ordering::SeqCst);
            false
        }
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

        // Normal snapshot: 2680 MB Piertanova, 500 MB external, 20% GPU util
        monitor
            .set_mock_snapshot(Some(VramSnapshot {
                total_mb: 6144,
                used_mb: 3180,
                free_mb: 2964,
                external_used_mb: 500,
                llama_server_used_mb: 2680,
                gpu_utilization_pct: 20,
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
                external_used_mb: 4500,
                llama_server_used_mb: 1000,
                gpu_utilization_pct: 90,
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
                external_used_mb: 0,
                llama_server_used_mb: 2680,
                gpu_utilization_pct: 5,
            }))
            .await;

        assert!(!monitor.is_gaming_or_heavy_load());
        assert_eq!(monitor.consecutive_heavy_polls(), 0);
    }

    #[test]
    fn test_vram_snapshot_defaults() {
        let snapshot = VramSnapshot::default_target_rig();
        assert_eq!(snapshot.total_mb, 6144);
        assert_eq!(snapshot.external_used_mb, 0);
        assert_eq!(snapshot.llama_server_used_mb, 2680);
    }
}
