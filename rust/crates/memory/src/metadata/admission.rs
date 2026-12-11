use super::{ScheduledTaskRunRecord, MAX_SCHEDULED_RESULT_BYTES};
use anyhow::{Context, Result};
use rusqlite::Row;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Cross-process shared admission lock for one canonical SQLite profile path.
/// Cloned stores share this handle; independent opens acquire their own shared OS lock.
pub(super) struct ProfileAdmissionLock {
    /// Kept open so the shared OS lock persists for the lifetime of `MetadataStore`.
    #[allow(dead_code)]
    pub(super) file: File,
}

const PROFILE_ADMISSION_OPEN_TIMEOUT: Duration = Duration::from_secs(5);

impl ProfileAdmissionLock {
    pub(super) fn open(database_path: &Path) -> Result<Arc<Self>> {
        let (_database_path, lock_path) = profile_admission_paths(database_path)?;
        if let Some(parent) = lock_path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create profile lock directory {parent:?}"))?;
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .with_context(|| format!("failed to open profile admission lock {lock_path:?}"))?;
        Self::acquire_shared_bounded(&file, &lock_path, PROFILE_ADMISSION_OPEN_TIMEOUT)?;
        Ok(Arc::new(Self { file }))
    }

    pub(super) fn acquire_shared_bounded(
        file: &File,
        lock_path: &Path,
        timeout: Duration,
    ) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            match fs2::FileExt::try_lock_shared(file) {
                Ok(()) => return Ok(()),
                Err(error) if is_profile_lock_contention(&error) => {
                    if Instant::now() >= deadline {
                        anyhow::bail!(
                            "profile maintenance lock is held; retry shortly ({lock_path:?})"
                        );
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!("failed to acquire shared profile admission lock {lock_path:?}")
                    })
                }
            }
        }
    }
}

pub(super) fn profile_admission_paths(database_path: &Path) -> Result<(PathBuf, PathBuf)> {
    let parent = database_path.parent().unwrap_or_else(|| Path::new("."));
    let canonical_parent = fs::canonicalize(parent)
        .with_context(|| format!("failed to resolve profile database directory {parent:?}"))?;
    let file_name = database_path
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("profile database path has no file name"))?;
    let candidate = canonical_parent.join(file_name);
    let canonical_database = match fs::canonicalize(&candidate) {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => candidate,
        Err(error) => {
            return Err(error)
                .with_context(|| format!("failed to resolve profile database path {candidate:?}"))
        }
    };
    let mut lock_path = canonical_database.clone().into_os_string();
    lock_path.push(".runtime.lock");
    Ok((canonical_database, PathBuf::from(lock_path)))
}

pub(super) fn is_profile_lock_contention(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::WouldBlock || matches!(error.raw_os_error(), Some(32 | 33))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProcessInstanceState {
    Alive,
    Dead,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProcessStartQuery {
    Running(u64),
    Absent,
    Unknown,
}

pub(super) fn current_process_owner_id() -> Result<String> {
    let pid = std::process::id();
    match process_start_marker(pid) {
        ProcessStartQuery::Running(start) => Ok(format!("{pid}:{start}")),
        ProcessStartQuery::Absent | ProcessStartQuery::Unknown => {
            anyhow::bail!("unable to establish the current process identity")
        }
    }
}

pub(super) fn process_instance_state(owner: &str, query_failed: bool) -> ProcessInstanceState {
    if query_failed {
        return ProcessInstanceState::Unknown;
    }
    let Some((pid, expected_start)) = owner.split_once(':') else {
        return ProcessInstanceState::Unknown;
    };
    let Ok(pid) = pid.parse::<u32>() else {
        return ProcessInstanceState::Unknown;
    };
    let Ok(expected_start) = expected_start.parse::<u64>() else {
        return ProcessInstanceState::Unknown;
    };

    match process_start_marker(pid) {
        ProcessStartQuery::Running(actual_start) if actual_start == expected_start => {
            ProcessInstanceState::Alive
        }
        ProcessStartQuery::Running(_) | ProcessStartQuery::Absent => ProcessInstanceState::Dead,
        ProcessStartQuery::Unknown => ProcessInstanceState::Unknown,
    }
}

pub(super) fn scheduled_task_run_from_row(
    row: &Row<'_>,
) -> rusqlite::Result<ScheduledTaskRunRecord> {
    Ok(ScheduledTaskRunRecord {
        run_id: row.get(0)?,
        task_id: row.get(1)?,
        occurrence_at: row.get::<_, i64>(2)? as u64,
        task_revision: row.get::<_, i64>(3)? as u64,
        owner_id: row.get(4)?,
        attempt: row.get::<_, i64>(5)? as usize,
        claimed_at: row.get::<_, i64>(6)? as u64,
        started_at: row.get::<_, Option<i64>>(7)?.map(|value| value as u64),
        finished_at: row.get::<_, Option<i64>>(8)?.map(|value| value as u64),
        status: row.get(9)?,
        result: row.get(10)?,
        transcript_ref: row.get(11)?,
        error: row.get(12)?,
        result_truncated: row.get::<_, i64>(13)? != 0,
    })
}

pub(super) fn bound_scheduled_text(value: Option<&str>) -> (Option<String>, bool) {
    let Some(value) = value else {
        return (None, false);
    };
    if value.len() <= MAX_SCHEDULED_RESULT_BYTES {
        return (Some(value.to_string()), false);
    }

    let marker = "\n[truncated; latest scheduled outcome is bounded]";
    let prefix_limit = MAX_SCHEDULED_RESULT_BYTES.saturating_sub(marker.len());
    let mut end = prefix_limit.min(value.len());
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    (Some(format!("{}{}", &value[..end], marker)), true)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub(super) fn process_start_marker(pid: u32) -> ProcessStartQuery {
    let stat = match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return ProcessStartQuery::Absent
        }
        Err(_) => return ProcessStartQuery::Unknown,
    };
    let Some((_, fields)) = stat.rsplit_once(") ") else {
        return ProcessStartQuery::Unknown;
    };
    let Some(start) = fields.split_whitespace().nth(19) else {
        return ProcessStartQuery::Unknown;
    };
    match start.parse() {
        Ok(start) => ProcessStartQuery::Running(start),
        Err(_) => ProcessStartQuery::Unknown,
    }
}

pub(super) fn is_sqlite_busy(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error {
                code: rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked,
                ..
            },
            _,
        )
    )
}

#[cfg(windows)]
pub(super) fn process_start_marker(pid: u32) -> ProcessStartQuery {
    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(
            desired_access: u32,
            inherit_handle: i32,
            process_id: u32,
        ) -> *mut std::ffi::c_void;
        fn GetProcessTimes(
            process: *mut std::ffi::c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn GetExitCodeProcess(process: *mut std::ffi::c_void, exit_code: *mut u32) -> i32;
        fn CloseHandle(object: *mut std::ffi::c_void) -> i32;
        fn GetLastError() -> u32;
    }

    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return if unsafe { GetLastError() } == 87 {
            ProcessStartQuery::Absent
        } else {
            ProcessStartQuery::Unknown
        };
    }
    let mut creation = FileTime { low: 0, high: 0 };
    let mut exit = FileTime { low: 0, high: 0 };
    let mut kernel = FileTime { low: 0, high: 0 };
    let mut user = FileTime { low: 0, high: 0 };
    let mut exit_code = 0;
    let exit_query_succeeded = unsafe { GetExitCodeProcess(handle, &mut exit_code) != 0 };
    let times_query_succeeded =
        unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) } != 0;
    unsafe {
        CloseHandle(handle);
    }
    if !exit_query_succeeded || !times_query_succeeded {
        return ProcessStartQuery::Unknown;
    }
    if exit_code != 259 {
        return ProcessStartQuery::Absent;
    }
    ProcessStartQuery::Running(((creation.high as u64) << 32) | creation.low as u64)
}

/// macOS has no `/proc`; the kernel's BSD process info carries the start time.
/// The marker is microseconds since the Unix epoch, stable for the process lifetime.
#[cfg(target_os = "macos")]
pub(super) fn process_start_marker(pid: u32) -> ProcessStartQuery {
    // `pid_t` is a positive `c_int`; larger values cannot name a live process.
    let Ok(raw_pid) = libc::c_int::try_from(pid) else {
        return ProcessStartQuery::Absent;
    };
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let expected = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: `info` is a writable buffer of exactly `expected` bytes and the
    // kernel writes at most `buffersize` bytes into it.
    let written = unsafe {
        libc::proc_pidinfo(
            raw_pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            expected,
        )
    };
    if written != expected {
        // Zombies and exited processes report ESRCH; permission or other
        // failures stay unknown so live claims are preserved.
        let errno = std::io::Error::last_os_error().raw_os_error();
        return if written <= 0 && errno == Some(libc::ESRCH) {
            ProcessStartQuery::Absent
        } else {
            ProcessStartQuery::Unknown
        };
    }
    // SAFETY: the kernel filled all `expected` bytes.
    let info = unsafe { info.assume_init() };
    if info.pbi_pid != pid {
        return ProcessStartQuery::Unknown;
    }
    match info
        .pbi_start_tvsec
        .checked_mul(1_000_000)
        .and_then(|micros| micros.checked_add(info.pbi_start_tvusec))
    {
        Some(start) => ProcessStartQuery::Running(start),
        None => ProcessStartQuery::Unknown,
    }
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    windows
)))]
pub(super) fn process_start_marker(pid: u32) -> ProcessStartQuery {
    if pid == std::process::id() {
        ProcessStartQuery::Running(0)
    } else {
        ProcessStartQuery::Unknown
    }
}
