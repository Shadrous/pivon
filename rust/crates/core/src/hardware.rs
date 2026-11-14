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

/// What the computer offers a model, read without starting anything.
/// Readings that are unavailable stay `None`; they are never reported as zero.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MachineFacts {
    /// The graphics memory llama.cpp can use: a discrete NVIDIA card (NVML),
    /// or the GPU share of unified memory on Apple Silicon.
    pub gpu: Option<GpuFacts>,
    /// The GPU shares system memory (Apple Silicon); weights placed "on the
    /// GPU" and "in RAM" come from the same pool.
    pub unified_memory: bool,
    pub ram_total_mb: Option<u64>,
    pub ram_available_mb: Option<u64>,
    pub physical_cores: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GpuFacts {
    pub name: Option<String>,
    pub total_mb: u64,
    pub free_mb: u64,
}

/// Metal lets one process use about this share of unified memory
/// (`recommendedMaxWorkingSetSize` is ~70% on 16 GB Macs).
const UNIFIED_GPU_SHARE_PERCENT: u64 = 70;

/// Sample the machine. `server_pid` lets VRAM held by our own running
/// engine count as available to it.
pub fn machine_facts(server_pid: Option<u32>) -> MachineFacts {
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    let mib = 1024 * 1024;
    let ram_total_mb = Some(system.total_memory() / mib).filter(|mb| *mb > 0);
    let ram_available_mb = Some(system.available_memory() / mib).filter(|mb| *mb > 0);
    let physical_cores = system.physical_core_count().map(|cores| cores as u32);
    let unified_memory = cfg!(all(target_os = "macos", target_arch = "aarch64"));
    let gpu = if unified_memory {
        ram_total_mb.map(|total| {
            let total_mb = total * UNIFIED_GPU_SHARE_PERCENT / 100;
            GpuFacts {
                name: Some("Apple GPU (shared memory)".to_string()),
                total_mb,
                free_mb: ram_available_mb.unwrap_or(total_mb).min(total_mb),
            }
        })
    } else {
        poll_gpu_vram_snapshot(server_pid)
            .ok()
            .map(|snapshot| GpuFacts {
                name: detect_gpu_name(),
                total_mb: snapshot.total_mb,
                free_mb: snapshot
                    .free_mb
                    .saturating_add(snapshot.llama_server_used_mb.unwrap_or(0)),
            })
    };
    MachineFacts {
        gpu,
        unified_memory,
        ram_total_mb,
        ram_available_mb,
        physical_cores,
    }
}

/// [`machine_facts`] sampled at most every few seconds, for UI estimates
/// that run while rendering. Launch admission samples fresh instead.
pub fn machine_facts_recent() -> MachineFacts {
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};
    static RECENT: OnceLock<Mutex<Option<(Instant, MachineFacts)>>> = OnceLock::new();
    let slot = RECENT.get_or_init(Default::default);
    if let Ok(guard) = slot.lock() {
        if let Some((at, facts)) = guard.as_ref() {
            if at.elapsed() < Duration::from_secs(3) {
                return facts.clone();
            }
        }
    }
    let facts = machine_facts(None);
    if let Ok(mut guard) = slot.lock() {
        *guard = Some((Instant::now(), facts.clone()));
    }
    facts
}
