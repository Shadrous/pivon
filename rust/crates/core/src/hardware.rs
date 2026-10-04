use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

/// One read-only NVML sample shared by diagnostics and daemon pressure checks.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VramSnapshot {
    pub total_mb: u64,
    pub used_mb: u64,
    pub free_mb: u64,
    pub external_used_mb: Option<u64>,
    pub llama_server_used_mb: Option<u64>,
    pub gpu_utilization_pct: Option<u32>,
    pub sampled_at_unix_ms: u64,
}

/// Poll the first GPU without starting a model, process, or daemon service.
/// The caller supplies the already-managed inference PID for attribution.
pub fn poll_gpu_vram_snapshot(server_pid: Option<u32>) -> Result<VramSnapshot> {
    let nvml = nvml_wrapper::Nvml::init().context("NVML initialization unavailable")?;
    let device = nvml
        .device_by_index(0)
        .context("GPU device 0 is unavailable")?;
    let memory = device
        .memory_info()
        .context("GPU VRAM memory snapshot unavailable")?;
    let mib = 1024 * 1024;
    let total_mb = memory.total / mib;
    let used_mb = memory.used / mib;
    let free_mb = memory.free / mib;
    let gpu_utilization_pct = device.utilization_rates().ok().map(|usage| usage.gpu);
    let llama_server_used_mb = server_pid.and_then(|pid| {
        process_memory_mb(&device, pid, true).or_else(|| process_memory_mb(&device, pid, false))
    });
    let external_used_mb = llama_server_used_mb.map(|own| used_mb.saturating_sub(own));
    let sampled_at_unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;

    Ok(VramSnapshot {
        total_mb,
        used_mb,
        free_mb,
        external_used_mb,
        llama_server_used_mb,
        gpu_utilization_pct,
        sampled_at_unix_ms,
    })
}

pub fn detect_gpu_name() -> Option<String> {
    let nvml = nvml_wrapper::Nvml::init().ok()?;
    nvml.device_by_index(0).ok()?.name().ok()
}

fn process_memory_mb(device: &nvml_wrapper::Device, pid: u32, compute: bool) -> Option<u64> {
    let processes = if compute {
        device.running_compute_processes().ok()?
    } else {
        device.running_graphics_processes().ok()?
    };
    processes
        .into_iter()
        .find(|process| process.pid == pid)
        .and_then(|process| match process.used_gpu_memory {
            nvml_wrapper::enums::device::UsedGpuMemory::Used(bytes) => Some(bytes / (1024 * 1024)),
            nvml_wrapper::enums::device::UsedGpuMemory::Unavailable => None,
        })
}
