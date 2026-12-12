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
    /// A graphics-memory reading was obtained (a discrete card via NVML, or
    /// the Apple unified share). False means the reading is unavailable -
    /// e.g. NVML cannot probe AMD/Intel hardware - never proof that no
    /// device exists; gpu is None in that case.
    #[serde(default)]
    pub gpu_telemetry_available: bool,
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

/// Compute macOS reclaimable memory in MiB from non-overlapping XNU VM
/// counters: `used = (internal - purgeable) + wired + compressor`,
/// `reclaimable = total - used`.
///
/// Using the non-overlapping used set avoids double-counting
/// `speculative_count` (already included in `free_count` by XNU
/// `host_statistics64`) and accounts for reclaimable file-backed (`external`)
/// and `purgeable` pages without overlapping `active`/`inactive` queues.
#[cfg(any(target_os = "macos", test))]
fn macos_reclaimable_mb_from_counts(
    total_bytes: u64,
    page_size: u64,
    internal_pages: u64,
    purgeable_pages: u64,
    wired_pages: u64,
    compressor_pages: u64,
) -> u64 {
    let app_pages = internal_pages.saturating_sub(purgeable_pages);
    let used_pages = app_pages
        .saturating_add(wired_pages)
        .saturating_add(compressor_pages);
    let used_bytes = used_pages.saturating_mul(page_size);
    total_bytes.saturating_sub(used_bytes) / (1024 * 1024)
}

/// Memory macOS can hand to a new process without swapping.
#[cfg(target_os = "macos")]
#[allow(deprecated)] // libc marks mach_host_self deprecated in favour of mach2.
fn macos_reclaimable_mb(total_bytes: u64) -> Option<u64> {
    if total_bytes == 0 {
        return None;
    }
    let mut stats: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
    let mut count = libc::HOST_VM_INFO64_COUNT;
    // SAFETY: host_statistics64 writes at most `count` integers into `stats`,
    // which is a zeroed vm_statistics64 of exactly that size.
    let status = unsafe {
        libc::host_statistics64(
            libc::mach_host_self(),
            libc::HOST_VM_INFO64,
            &mut stats as *mut libc::vm_statistics64 as *mut libc::integer_t,
            &mut count,
        )
    };
    if status != libc::KERN_SUCCESS {
        return None;
    }
    // SAFETY: vm_page_size is a process-wide constant set by the kernel.
    let page = unsafe { libc::vm_page_size } as u64;
    Some(macos_reclaimable_mb_from_counts(
        total_bytes,
        page,
        stats.internal_page_count as u64,
        stats.purgeable_count as u64,
        stats.wire_count as u64,
        stats.compressor_page_count as u64,
    ))
}

#[cfg(not(target_os = "macos"))]
fn macos_reclaimable_mb(_total_bytes: u64) -> Option<u64> {
    None
}

/// The macOS memory-pressure level: 1 normal, 2 warning, 4 critical. The
/// kernel raises it when memory runs short for what is running (it weighs
/// compression and swapping), so it is the OS's own heavy-load signal on
/// shared memory, where "other programs use half" is an ordinary day.
#[cfg(target_os = "macos")]
pub fn macos_memory_pressure_level() -> Option<u32> {
    let mut level: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    // SAFETY: the name is NUL-terminated and `level`/`size` describe a
    // c_int buffer the kernel writes at most `size` bytes into.
    let status = unsafe {
        libc::sysctlbyname(
            c"kern.memorystatus_vm_pressure_level".as_ptr(),
            &mut level as *mut libc::c_int as *mut libc::c_void,
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    (status == 0 && level > 0).then_some(level as u32)
}

#[cfg(not(target_os = "macos"))]
pub fn macos_memory_pressure_level() -> Option<u32> {
    None
}

/// A shared-memory (Apple Silicon) snapshot in the same shape as the NVML
/// one: total system memory, memory macOS can hand out (free, inactive and
/// speculative pages) and what our engine holds, so the rest counts as
/// other programs. `None` off macOS.
pub fn unified_memory_snapshot(server_pid: Option<u32>) -> Option<VramSnapshot> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let mib = 1024 * 1024;
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    let total_bytes = system.total_memory();
    let total_mb = total_bytes / mib;
    let free_mb = macos_reclaimable_mb(total_bytes)?.min(total_mb);
    let used_mb = total_mb.saturating_sub(free_mb);
    let llama_server_used_mb = server_pid.and_then(process_rss_mb);
    Some(VramSnapshot {
        total_mb,
        used_mb,
        free_mb,
        external_used_mb: Some(used_mb.saturating_sub(llama_server_used_mb.unwrap_or(0))),
        llama_server_used_mb,
        gpu_utilization_pct: None,
        sampled_at_unix_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or_default(),
    })
}

fn process_rss_mb(pid: u32) -> Option<u64> {
    let mib = 1024 * 1024;
    let mut system = sysinfo::System::new();
    let pid = sysinfo::Pid::from_u32(pid);
    system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]));
    system.process(pid).map(|process| process.memory() / mib)
}

/// Free graphics memory plus memory our own running engine observably
/// holds, credited once (only when observed), capped at the total.
fn credit_owned_mb(free_mb: u64, cap_mb: u64, owned_observed_mb: Option<u64>) -> u64 {
    free_mb.saturating_add(owned_observed_mb.unwrap_or(0)).min(cap_mb)
}

fn unified_gpu_facts(
    ram_total_mb: u64,
    ram_available_mb: Option<u64>,
    owned_observed_mb: Option<u64>,
) -> GpuFacts {
    let total_mb = ram_total_mb * UNIFIED_GPU_SHARE_PERCENT / 100;
    let free_mb = ram_available_mb.unwrap_or(total_mb).min(total_mb);
    GpuFacts {
        name: Some("Apple GPU (shared memory)".to_string()),
        total_mb,
        free_mb: credit_owned_mb(free_mb, total_mb, owned_observed_mb),
    }
}

/// Sample the machine. `server_pid` lets VRAM held by our own running
/// engine count as available to it.
pub fn machine_facts(server_pid: Option<u32>) -> MachineFacts {
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    let mib = 1024 * 1024;
    let total_bytes = system.total_memory();
    let ram_total_mb = Some(total_bytes / mib).filter(|mb| *mb > 0);
    let ram_available_mb = macos_reclaimable_mb(total_bytes)
        .or(Some(system.available_memory() / mib))
        .filter(|mb| *mb > 0);
    let physical_cores = system.physical_core_count().map(|cores| cores as u32);
    let unified_memory = cfg!(all(target_os = "macos", target_arch = "aarch64"));
    let (gpu, gpu_telemetry_available) = if unified_memory {
        // Our own engine RSS is already excluded from reclaimable RAM, so
        // crediting it here (once, when observed) restores the memory a
        // restart of that engine may reuse.
        let owned_observed_mb = server_pid.and_then(process_rss_mb);
        match ram_total_mb.map(|total| unified_gpu_facts(total, ram_available_mb, owned_observed_mb)) {
            Some(facts) => (Some(facts), true),
            None => (None, false),
        }
    } else {
        // An NVML failure means the reading is unavailable (no NVIDIA
        // device/driver probed), not that the machine has no graphics
        // hardware: AMD/Intel devices are never established or excluded.
        match poll_gpu_vram_snapshot(server_pid) {
            Ok(snapshot) => (
                Some(GpuFacts {
                    name: detect_gpu_name(),
                    total_mb: snapshot.total_mb,
                    free_mb: credit_owned_mb(
                        snapshot.free_mb,
                        snapshot.total_mb,
                        snapshot.llama_server_used_mb,
                    ),
                }),
                true,
            ),
            Err(_) => (None, false),
        }
    };
    MachineFacts {
        gpu,
        gpu_telemetry_available,
        unified_memory,
        ram_total_mb,
        ram_available_mb,
        physical_cores,
    }
}

/// [`machine_facts`] sampled at most every few seconds, for UI estimates
/// that run while rendering. Launch admission samples fresh instead. The
/// running engine PID (when live) is passed so its observed memory is
/// credited once, exactly as a fresh launch sample credits it.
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
    let facts = machine_facts(crate::process::ProcessRegistry::global().live_server_pid());
    if let Ok(mut guard) = slot.lock() {
        *guard = Some((Instant::now(), facts.clone()));
    }
    facts
}

#[cfg(test)]
mod tests {
    use super::{credit_owned_mb, macos_reclaimable_mb_from_counts, unified_gpu_facts, MachineFacts};

    #[test]
    fn owned_memory_is_credited_once_only_when_observed() {
        assert_eq!(credit_owned_mb(4000, 11_468, Some(2000)), 6000);
        assert_eq!(credit_owned_mb(4000, 11_468, None), 4000);
        assert_eq!(credit_owned_mb(11_000, 11_468, Some(2000)), 11_468);
    }

    #[test]
    fn unified_gpu_facts_credit_observed_engine_memory() {
        let facts = unified_gpu_facts(16_384, Some(4000), Some(2000));
        assert_eq!(facts.total_mb, 11_468);
        assert_eq!(facts.free_mb, 6000);
        assert_eq!(unified_gpu_facts(16_384, Some(4000), None).free_mb, 4000);
        assert_eq!(unified_gpu_facts(16_384, Some(12_000), Some(2000)).free_mb, 11_468);
    }

    #[test]
    fn unavailable_telemetry_is_unknown_not_a_zero_gpu() {
        let facts = MachineFacts::default();
        assert!(facts.gpu.is_none());
        assert!(!facts.gpu_telemetry_available);
    }

    #[test]
    fn macos_reclaimable_uses_non_overlapping_used_pages() {
        // 16 GiB with 16 KiB pages = 1,048,576 pages (64 pages per MiB).
        let page = 16 * 1024;
        let total = 16 * 1024 * 1024 * 1024;
        // internal = 4096 MiB (incl. 1024 MiB purgeable -> 3072 MiB app),
        // wired = 2048 MiB, compressor = 512 MiB -> used = 5632 MiB,
        // reclaimable = 16384 - 5632 = 10752 MiB.
        let avail = macos_reclaimable_mb_from_counts(
            total,
            page,
            4096 * 64,
            1024 * 64,
            2048 * 64,
            512 * 64,
        );
        assert_eq!(avail, 10_752);

        // Saturates cleanly when purgeable exceeds internal or used exceeds total.
        assert_eq!(
            macos_reclaimable_mb_from_counts(total, page, 100, 500, 1024 * 64, 0),
            15_360
        );
        assert_eq!(
            macos_reclaimable_mb_from_counts(total, page, 20_000 * 64, 0, 0, 0),
            0
        );
    }
}
