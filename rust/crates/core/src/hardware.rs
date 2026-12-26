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
        process_tree(&mut sysinfo::System::new(), pid)
            .iter()
            .filter_map(|pid| {
                let pid = pid.as_u32();
                process_memory_mb(&device, pid, true)
                    .or_else(|| process_memory_mb(&device, pid, false))
            })
            .reduce(|sum, mb| sum + mb)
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
    let llama_server_used_mb = server_pid.and_then(|pid| resident_mb(&mut system, pid));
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

/// Memory an engine holds. On shared memory this includes the model weights,
/// which macOS keeps in place while they are in use.
fn resident_mb(system: &mut sysinfo::System, pid: u32) -> Option<u64> {
    let tree = process_tree(system, pid);
    (!tree.is_empty()).then(|| {
        let bytes: u64 = tree
            .iter()
            .filter_map(|pid| system.process(*pid))
            .map(sysinfo::Process::memory)
            .sum();
        bytes / (1024 * 1024)
    })
}

/// `root` and everything it started: Strata's server runs the engine that
/// holds the model as a child of its own. Empty when `root` is gone.
fn process_tree(system: &mut sysinfo::System, root: u32) -> Vec<sysinfo::Pid> {
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::All,
        sysinfo::ProcessRefreshKind::new().with_memory(),
    );
    let mut tree: Vec<sysinfo::Pid> = system
        .process(sysinfo::Pid::from_u32(root))
        .map(sysinfo::Process::pid)
        .into_iter()
        .collect();
    let mut next = 0;
    while next < tree.len() {
        let parent = tree[next];
        let children: Vec<_> = system
            .processes()
            .values()
            // Linux lists threads here too, each with the memory of the whole.
            .filter(|process| process.thread_kind().is_none())
            .filter(|process| process.parent() == Some(parent) && !tree.contains(&process.pid()))
            .map(sysinfo::Process::pid)
            .collect();
        tree.extend(children);
        next += 1;
    }
    tree
}

/// Available memory once our own engine gives back what it holds.
fn available_with_own(available_mb: u64, own_mb: Option<u64>, total_mb: u64) -> u64 {
    (available_mb + own_mb.unwrap_or(0)).min(total_mb)
}

/// Sample the machine. `server_pid` lets memory held by our own running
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
    let unified_memory = cfg!(all(target_os = "macos", target_arch = "aarch64"));
    // On shared memory the loaded model fills the RAM a new plan would reuse.
    let own_mb = server_pid
        .filter(|_| unified_memory)
        .and_then(|pid| resident_mb(&mut system, pid));
    let ram_available_mb =
        ram_available_mb.map(|mb| available_with_own(mb, own_mb, ram_total_mb.unwrap_or(u64::MAX)));
    let physical_cores = system.physical_core_count().map(|cores| cores as u32);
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
    let facts = machine_facts(crate::process::ProcessRegistry::global().live_server_pid());
    if let Ok(mut guard) = slot.lock() {
        *guard = Some((Instant::now(), facts.clone()));
    }
    facts
}

#[cfg(test)]
mod tests {
    use super::macos_reclaimable_mb_from_counts;

    #[test]
    fn a_running_engine_counts_as_available() {
        assert_eq!(super::available_with_own(3_000, Some(2_000), 16_384), 5_000);
        assert_eq!(super::available_with_own(3_000, None, 16_384), 3_000);
        // Never more than the machine has.
        assert_eq!(
            super::available_with_own(15_000, Some(2_000), 16_384),
            16_384
        );
        let mut system = sysinfo::System::new();
        assert!(super::resident_mb(&mut system, std::process::id()).is_some_and(|mb| mb > 0));
    }

    #[cfg(unix)]
    #[test]
    fn what_an_engine_starts_counts_as_the_engine() {
        use std::os::unix::process::CommandExt;
        let mut server = std::process::Command::new("sh")
            .args(["-c", "sleep 30 & wait"])
            .process_group(0)
            .spawn()
            .unwrap();
        let mut system = sysinfo::System::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut tree = Vec::new();
        while tree.len() < 2 && std::time::Instant::now() < deadline {
            tree = super::process_tree(&mut system, server.id());
        }
        // SAFETY: plain syscall addressing the group this test started.
        unsafe { libc::kill(-(server.id() as libc::pid_t), libc::SIGKILL) };
        server.wait().unwrap();
        assert_eq!(tree.len(), 2, "the shell and its sleep");
        assert!(super::process_tree(&mut system, u32::MAX - 1).is_empty());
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
