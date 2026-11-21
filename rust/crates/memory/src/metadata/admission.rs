use super::{ScheduledTaskRunRecord, MAX_SCHEDULED_RESULT_BYTES};
use anyhow::{Context, Result};
use rusqlite::{Connection, Row};
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProfileAdmissionMode {
    Shared,
    /// Shared OS ownership is back, but this SQLite connection must remain
    /// read-only until its previous maintenance handoff is recovered.
    SharedReadOnly,
    Unlocked,
    Exclusive,
    Lost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum QueryOnlyUpdate {
    Applied,
    ReplacedWithReadOnlyDatabase,
}

/// Cross-process admission lock for one canonical SQLite profile path.
/// Cloned stores share this handle; independent opens acquire their own shared
/// OS lock so a restore can reject a live foreign runtime owner.
pub(super) struct ProfileAdmissionLock {
    pub(super) file: File,
    pub(super) maintenance_file: File,
    pub(super) database_path: PathBuf,
    pub(super) lock_path: PathBuf,
    pub(super) mode: Mutex<ProfileAdmissionMode>,
    pub(super) forced_read_only: Arc<AtomicBool>,
    #[cfg(any(test, feature = "test-helpers"))]
    pub(super) fail_next_reacquire: AtomicBool,
    #[cfg(any(test, feature = "test-helpers"))]
    pub(super) fail_next_query_only_update: AtomicBool,
    #[cfg(any(test, feature = "test-helpers"))]
    pub(super) fail_next_read_only_fallback: AtomicBool,
}

/// Exclusive profile admission held while a runtime maintenance transition is
/// publishing and refreshing a restored database.
pub struct ProfileMaintenanceGuard {
    lock: Arc<ProfileAdmissionLock>,
    connection: Arc<Mutex<Connection>>,
    active: bool,
}

const PROFILE_ADMISSION_OPEN_TIMEOUT: Duration = Duration::from_secs(5);

impl ProfileAdmissionLock {
    pub(super) fn open(database_path: &Path) -> Result<Arc<Self>> {
        let (database_path, lock_path) = profile_admission_paths(database_path)?;
        let mut maintenance_path = lock_path.as_os_str().to_os_string();
        maintenance_path.push(".maintenance");
        let maintenance_path = PathBuf::from(maintenance_path);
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
        let maintenance_file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&maintenance_path)
            .with_context(|| {
                format!("failed to open profile maintenance gate {maintenance_path:?}")
            })?;
        Ok(Arc::new(Self {
            file,
            maintenance_file,
            database_path,
            lock_path,
            mode: Mutex::new(ProfileAdmissionMode::Shared),
            forced_read_only: Arc::new(AtomicBool::new(false)),
            #[cfg(any(test, feature = "test-helpers"))]
            fail_next_reacquire: AtomicBool::new(false),
            #[cfg(any(test, feature = "test-helpers"))]
            fail_next_query_only_update: AtomicBool::new(false),
            #[cfg(any(test, feature = "test-helpers"))]
            fail_next_read_only_fallback: AtomicBool::new(false),
        }))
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
                            "profile is undergoing restore; retry after the maintenance lock is released ({lock_path:?})"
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

    pub(super) fn install_write_quarantine(&self, connection: &Connection) {
        let forced_read_only = self.forced_read_only.clone();
        connection.authorizer(Some(move |_context: rusqlite::hooks::AuthContext<'_>| {
            if forced_read_only.load(Ordering::Acquire) {
                rusqlite::hooks::Authorization::Deny
            } else {
                rusqlite::hooks::Authorization::Allow
            }
        }));
    }

    pub(super) fn try_promote(
        self: &Arc<Self>,
        connection: Arc<Mutex<Connection>>,
    ) -> Result<ProfileMaintenanceGuard> {
        let mut mode = self
            .mode
            .lock()
            .map_err(|_| anyhow::anyhow!("profile admission lock state poisoned"))?;
        if *mode == ProfileAdmissionMode::Lost {
            self.recover_shared(&mut mode, &connection)?;
        }
        if *mode == ProfileAdmissionMode::SharedReadOnly {
            if self.forced_read_only.load(Ordering::Acquire) {
                anyhow::bail!("profile SQLite connection is permanently database-read-only after a failed maintenance handoff");
            }
            match self
                .set_connection_query_only(&connection, false)
                .context("profile admission is shared but SQLite remains read-only")?
            {
                QueryOnlyUpdate::Applied => *mode = ProfileAdmissionMode::Shared,
                QueryOnlyUpdate::ReplacedWithReadOnlyDatabase => {
                    anyhow::bail!("profile SQLite connection remains database-read-only")
                }
            }
        }
        if *mode != ProfileAdmissionMode::Shared {
            anyhow::bail!("profile admission lock is not in shared mode");
        }

        // Serialize promoters before the shared-to-exclusive transition. A
        // losing maintenance request therefore never drops its shared owner
        // while another restore publishes against a stale runtime snapshot.
        match fs2::FileExt::try_lock_exclusive(&self.maintenance_file) {
            Ok(()) => {}
            Err(error) if is_profile_lock_contention(&error) => {
                anyhow::bail!(
                    "another application instance is already performing profile maintenance"
                )
            }
            Err(error) => return Err(error).context("failed to acquire profile maintenance gate"),
        }

        if let Err(error) = fs2::FileExt::unlock(&self.file) {
            let gate_error = fs2::FileExt::unlock(&self.maintenance_file).err();
            return Err(error).context(match gate_error {
                Some(gate_error) => format!(
                    "failed to release shared profile admission lock; maintenance gate release also failed: {gate_error}"
                ),
                None => "failed to release shared profile admission lock for maintenance".to_owned(),
            });
        }
        *mode = ProfileAdmissionMode::Unlocked;

        match fs2::FileExt::try_lock_exclusive(&self.file) {
            Ok(()) => {
                *mode = ProfileAdmissionMode::Exclusive;
                Ok(ProfileMaintenanceGuard {
                    lock: self.clone(),
                    connection,
                    active: true,
                })
            }
            Err(promotion_error) => match self.reacquire_shared() {
                Ok(()) => {
                    *mode = ProfileAdmissionMode::Shared;
                    let gate_error = fs2::FileExt::unlock(&self.maintenance_file).err();
                    if is_profile_lock_contention(&promotion_error) {
                        if let Some(gate_error) = gate_error {
                            anyhow::bail!("another application instance is using the profile; maintenance gate release failed: {gate_error}");
                        }
                        anyhow::bail!("another application instance is using the profile");
                    }
                    if let Some(gate_error) = gate_error {
                        anyhow::bail!("profile lock promotion failed: {promotion_error}; maintenance gate release failed: {gate_error}");
                    }
                    Err(promotion_error).context("failed to promote profile admission lock")
                }
                Err(reacquire_error) => {
                    *mode = ProfileAdmissionMode::Lost;
                    let query_only = self.set_connection_query_only(&connection, true);
                    if query_only.is_ok() {
                        let _ = fs2::FileExt::unlock(&self.maintenance_file);
                    }
                    anyhow::bail!("profile lock promotion failed: {promotion_error}; shared admission reacquisition failed: {reacquire_error}; SQLite fail-closed result: {query_only:?}")
                }
            },
        }
    }

    fn recover_shared(
        &self,
        mode: &mut ProfileAdmissionMode,
        connection: &Arc<Mutex<Connection>>,
    ) -> Result<()> {
        self.reacquire_shared()
            .context("profile admission was lost; failed to reacquire shared ownership")?;
        *mode = ProfileAdmissionMode::SharedReadOnly;
        if let Err(error) = self.set_connection_query_only(connection, false) {
            return Err(error)
                .context("shared profile admission recovered, but SQLite remains read-only");
        }
        if self.forced_read_only.load(Ordering::Acquire) {
            return Err(anyhow::anyhow!(
                "shared profile admission recovered, but its SQLite connection is database-read-only"
            ));
        }
        *mode = ProfileAdmissionMode::Shared;
        Ok(())
    }

    fn reacquire_shared(&self) -> Result<()> {
        #[cfg(any(test, feature = "test-helpers"))]
        if self.fail_next_reacquire.swap(false, Ordering::SeqCst) {
            anyhow::bail!("injected shared profile admission reacquisition failure");
        }
        Self::acquire_shared_bounded(&self.file, &self.lock_path, PROFILE_ADMISSION_OPEN_TIMEOUT)
    }

    fn downgrade(&self, connection: &Arc<Mutex<Connection>>) -> Result<()> {
        let mut mode = self
            .mode
            .lock()
            .map_err(|_| anyhow::anyhow!("profile admission lock state poisoned"))?;
        if *mode == ProfileAdmissionMode::Shared {
            self.set_connection_query_only(connection, false)?;
            return fs2::FileExt::unlock(&self.maintenance_file)
                .context("failed to release profile maintenance gate after shared reacquisition");
        }
        if *mode == ProfileAdmissionMode::SharedReadOnly {
            let connection_result = self.set_connection_query_only(connection, false);
            if matches!(&connection_result, Ok(QueryOnlyUpdate::Applied))
                && !self.forced_read_only.load(Ordering::Acquire)
            {
                *mode = ProfileAdmissionMode::Shared;
            }
            let gate_result = fs2::FileExt::unlock(&self.maintenance_file);
            return match (connection_result, gate_result) {
                (Ok(QueryOnlyUpdate::Applied), Ok(()))
                    if !self.forced_read_only.load(Ordering::Acquire) =>
                {
                    Ok(())
                }
                (Ok(QueryOnlyUpdate::Applied), Ok(())) => {
                    Err(anyhow::anyhow!("SQLite remains database-read-only"))
                }
                (Ok(QueryOnlyUpdate::ReplacedWithReadOnlyDatabase), Ok(())) => {
                    Err(anyhow::anyhow!("SQLite remains database-read-only"))
                }
                (Err(error), Ok(())) => Err(error)
                    .context("shared admission is held, but SQLite remains read-only"),
                (Ok(_), Err(error)) => Err(error)
                    .context("failed to release profile maintenance gate after shared reacquisition"),
                (Err(connection_error), Err(gate_error)) => anyhow::bail!(
                    "shared admission is held but SQLite remains read-only: {connection_error}; maintenance gate release also failed: {gate_error}"
                ),
            };
        }
        if *mode == ProfileAdmissionMode::Exclusive {
            // Fail closed before releasing exclusive OS admission. If SQLite
            // cannot be made read-only, retain both locks and report the
            // uncertain runtime state to the caller.
            let query_only = self.set_connection_query_only(connection, true)?;
            fs2::FileExt::unlock(&self.file)
                .context("failed to release exclusive profile admission lock")?;
            *mode = ProfileAdmissionMode::Unlocked;

            if query_only == QueryOnlyUpdate::ReplacedWithReadOnlyDatabase {
                // Complete the lock handoff, then report that runtime refresh
                // is uncertain. The replacement SQLite handle is read-only at
                // the database-open layer, so ordinary callers cannot write.
                self.finish_read_only_handoff(&mut mode, connection)?;
                anyhow::bail!("SQLite could not enter query-only mode; the profile connection was replaced with a read-only database handle")
            }
        }

        if *mode != ProfileAdmissionMode::Unlocked && *mode != ProfileAdmissionMode::Lost {
            anyhow::bail!("profile admission lock is in an invalid downgrade state");
        }
        if let Err(error) = self.reacquire_shared() {
            *mode = ProfileAdmissionMode::Lost;
            let gate_result = fs2::FileExt::unlock(&self.maintenance_file);
            return Err(error).context(match gate_result {
                Ok(()) => "profile admission was lost; this SQLite owner is read-only".to_owned(),
                Err(gate_error) => format!(
                    "profile admission was lost; this SQLite owner is read-only; maintenance gate release also failed: {gate_error}"
                ),
            });
        }
        self.finish_read_only_handoff(&mut mode, connection)
    }

    fn finish_read_only_handoff(
        &self,
        mode: &mut ProfileAdmissionMode,
        connection: &Arc<Mutex<Connection>>,
    ) -> Result<()> {
        *mode = ProfileAdmissionMode::SharedReadOnly;
        let connection_result = self.set_connection_query_only(connection, false);
        match &connection_result {
            Ok(QueryOnlyUpdate::Applied) if !self.forced_read_only.load(Ordering::Acquire) => {
                *mode = ProfileAdmissionMode::Shared
            }
            Ok(QueryOnlyUpdate::ReplacedWithReadOnlyDatabase) | Err(_) => {
                *mode = ProfileAdmissionMode::SharedReadOnly
            }
            Ok(QueryOnlyUpdate::Applied) => *mode = ProfileAdmissionMode::SharedReadOnly,
        }
        let gate_result = fs2::FileExt::unlock(&self.maintenance_file);
        match (connection_result, gate_result) {
            (Ok(QueryOnlyUpdate::Applied), Ok(()))
                if !self.forced_read_only.load(Ordering::Acquire) =>
            {
                Ok(())
            }
            (Ok(QueryOnlyUpdate::Applied), Ok(())) => anyhow::bail!(
                "profile admission is shared, but its SQLite connection is database-read-only"
            ),
            (Ok(QueryOnlyUpdate::ReplacedWithReadOnlyDatabase), Ok(())) => {
                anyhow::bail!("profile admission is shared, but its SQLite connection remains database-read-only")
            }
            (Err(error), Ok(())) => Err(error)
                .context("shared admission is held, but SQLite remains read-only"),
            (Ok(_), Err(error)) => Err(error)
                .context("failed to release profile maintenance gate after shared reacquisition"),
            (Err(connection_error), Err(gate_error)) => anyhow::bail!(
                "shared admission is held but SQLite remains read-only: {connection_error}; maintenance gate release also failed: {gate_error}"
            ),
        }
    }

    fn set_connection_query_only(
        &self,
        connection: &Arc<Mutex<Connection>>,
        read_only: bool,
    ) -> Result<QueryOnlyUpdate> {
        #[cfg(any(test, feature = "test-helpers"))]
        if self
            .fail_next_query_only_update
            .swap(false, Ordering::SeqCst)
        {
            if !read_only {
                anyhow::bail!("injected query-only disable failure");
            }
            self.forced_read_only.store(true, Ordering::Release);
            self.replace_connection_with_read_only(connection)
                .context("injected query-only enable failure; read-only fallback failed")?;
            return Ok(QueryOnlyUpdate::ReplacedWithReadOnlyDatabase);
        }
        let query = if read_only {
            "PRAGMA query_only = ON;"
        } else {
            "PRAGMA query_only = OFF;"
        };
        let connection_guard = connection
            .lock()
            .map_err(|_| anyhow::anyhow!("profile SQLite connection mutex poisoned"))?;
        match connection_guard.execute_batch(query) {
            Ok(()) => Ok(QueryOnlyUpdate::Applied),
            Err(error) if read_only => {
                self.forced_read_only.store(true, Ordering::Release);
                drop(connection_guard);
                self.replace_connection_with_read_only(connection)
                    .with_context(|| {
                        format!("failed to enable SQLite query-only mode ({error}); read-only fallback failed")
                    })?;
                Ok(QueryOnlyUpdate::ReplacedWithReadOnlyDatabase)
            }
            Err(error) => Err(error).context("failed to update SQLite query-only admission state"),
        }
    }

    fn replace_connection_with_read_only(&self, connection: &Arc<Mutex<Connection>>) -> Result<()> {
        #[cfg(any(test, feature = "test-helpers"))]
        if self
            .fail_next_read_only_fallback
            .swap(false, Ordering::SeqCst)
        {
            anyhow::bail!("injected read-only database open failure");
        }
        let mut connection = connection
            .lock()
            .map_err(|_| anyhow::anyhow!("profile SQLite connection mutex poisoned"))?;
        let replacement = Connection::open_with_flags(
            &self.database_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                | rusqlite::OpenFlags::SQLITE_OPEN_FULL_MUTEX,
        )
        .with_context(|| {
            format!(
                "failed to open profile database read-only at {:?}",
                self.database_path
            )
        })?;
        replacement.busy_timeout(Duration::from_secs(5))?;
        replacement.execute_batch("PRAGMA query_only = ON;")?;
        self.install_write_quarantine(&replacement);
        *connection = replacement;
        Ok(())
    }
}

impl ProfileMaintenanceGuard {
    /// Return this profile owner to shared admission after maintenance.
    pub fn finish(&mut self) -> Result<()> {
        if !self.active {
            return Ok(());
        }
        let result = self.lock.downgrade(&self.connection);
        if self.lock.mode.lock().is_ok_and(|mode| {
            matches!(
                *mode,
                ProfileAdmissionMode::Shared
                    | ProfileAdmissionMode::SharedReadOnly
                    | ProfileAdmissionMode::Lost
            )
        }) {
            self.active = false;
        }
        result
    }
}

impl Drop for ProfileMaintenanceGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = self.lock.downgrade(&self.connection);
            self.active = false;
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
