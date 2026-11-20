use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub mod explicit_memory;
pub mod export;
pub mod restore;

/// A stored document record in the metadata database.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentMetadata {
    pub id: String,
    pub path: String,
    pub sha256_hash: String,
    pub chunk_count: usize,
    pub updated_at: u64,
}

/// A stored chunk record in the metadata database.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkMetadata {
    pub id: String,
    pub doc_id: String,
    pub doc_path: String,
    pub chunk_index: usize,
    pub content: String,
    pub start_line: usize,
    pub end_line: usize,
    pub token_count: usize,
    pub created_at: u64,
}

/// An unindexed raw chunk ready to be inserted.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Chunk {
    pub id: String,
    pub chunk_index: usize,
    pub content: String,
    pub start_line: usize,
    pub end_line: usize,
    pub token_count: usize,
}

/// A conversation session record stored in SQLite.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionRecord {
    pub id: String,
    pub parent_session_id: Option<String>,
    pub title: String,
    pub is_summarizing: bool,
    pub created_at: u64,
    pub updated_at: u64,
}

/// Rows removed with a session, counted in the same transaction as deletion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionDeleteCounts {
    pub deleted_session_count: usize,
    pub deleted_message_count: usize,
    pub deleted_summary_count: usize,
    pub deleted_memory_count: usize,
}

/// A conversation message node stored in SQLite with parent pointer for branching.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MessageRecord {
    pub id: String,
    pub session_id: String,
    pub parent_message_id: Option<String>,
    pub role: String,
    pub content: Option<String>,
    pub name: Option<String>,
    pub tool_call_id: Option<String>,
    pub tool_calls_json: Option<String>,
    #[serde(default)]
    pub sources_json: Option<String>,
    pub token_count: usize,
    pub created_at: u64,
}

/// A hierarchical summary record stored in SQLite.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SummaryRecord {
    pub id: String,
    pub session_id: String,
    pub level: usize,
    pub start_message_id: Option<String>,
    pub end_message_id: Option<String>,
    pub summary_text: String,
    pub token_count: usize,
    pub created_at: u64,
    /// How this summary was produced: `llm`, `extractive`, or `legacy`.
    pub method: String,
    /// True when the summary is degraded and must not be presented as an LLM result.
    pub degraded: bool,
    /// The recoverable model/persistence reason that caused degraded output, when known.
    pub failure_reason: Option<String>,
}

/// A recursive node for displaying and traversing conversation session trees.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionTreeNode {
    pub message: MessageRecord,
    pub children: Vec<SessionTreeNode>,
}

/// A scheduled background task stored in SQLite.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScheduledTaskRecord {
    pub id: String,
    pub task_type: String,     // "system_command", "agent_prompt", "reminder"
    pub schedule_type: String, // "once", "daily", "cron", "interval"
    pub schedule_expr: String, // e.g. "14:00", "2026-08-26T15:00:00", "0 15 * * *", "3600"
    pub next_run_at: u64,      // UNIX timestamp in seconds
    pub payload: String,       // Shell command string OR autonomous prompt
    pub description: String,   // Human-readable summary
    pub enabled: bool,
    pub created_at: u64,
    pub last_run_at: Option<u64>,
    pub last_status: Option<String>,
    pub run_count: usize,
    pub max_runs: Option<usize>, // 1 for one-shot, None for recurring
    /// Durable permission snapshot: bounded_local_reads, exact_system_command, or notify_only.
    pub permission_policy: String,
}

/// Durable execution record for one scheduled occurrence.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScheduledTaskRunRecord {
    pub run_id: String,
    pub task_id: String,
    pub occurrence_at: u64,
    pub task_revision: u64,
    pub owner_id: String,
    pub attempt: usize,
    pub claimed_at: u64,
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
    pub status: String,
    pub result: Option<String>,
    pub transcript_ref: Option<String>,
    pub error: Option<String>,
    pub result_truncated: bool,
}

/// Maximum retained size of a scheduled run result or error.
pub const MAX_SCHEDULED_RESULT_BYTES: usize = 64 * 1024;
/// Maximum number of completed run outcomes retained per task. Active claims
/// are never removed by retention, and the newest completed outcome is always
/// retained.
pub const MAX_SCHEDULED_RUN_HISTORY: usize = 100;

static NEXT_SCHEDULED_RUN_ID: AtomicU64 = AtomicU64::new(1);

/// Live database storage metrics snapshot for UI presentation and health checks.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StorageStats {
    pub document_count: usize,
    pub chunk_count: usize,
    pub session_count: usize,
    pub message_count: usize,
    pub summary_count: usize,
    pub trust_domain_count: usize,
    pub scheduled_task_count: usize,
    pub memory_count: usize,
    pub database_size_bytes: u64,
}

/// Durable metadata/vector publication state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VectorPublicationState {
    pub committed_generation: u64,
    pub pending_generation: Option<u64>,
    pub dirty: bool,
}

/// Unified portable full backup payload container.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FullBackupPayload {
    pub export_timestamp: u64,
    pub version: String,
    pub sessions: Vec<SessionRecord>,
    pub messages: Vec<MessageRecord>,
    pub summaries: Vec<SummaryRecord>,
    pub source_trust: Vec<crate::trust::TrustRecord>,
    /// Persisted Bayesian inputs required to reproduce source trust scores.
    pub trust_statistics: Vec<TrustSufficientStatistics>,
    #[serde(default)]
    pub domain_preferences: Vec<crate::trust::DomainPreference>,
    pub scheduled_tasks: Vec<ScheduledTaskRecord>,
    pub scheduled_task_runs: Vec<BackupScheduledTaskRunRecord>,
    /// Includes forgotten tombstones, whose key/text are already erased.
    pub explicit_memories: Vec<explicit_memory::MemoryRecord>,
    /// Content-free lineage for each exported explicit memory.
    pub explicit_memory_revisions: Vec<explicit_memory::MemoryRevision>,
}

/// Portable run outcome plus the persisted cancellation request marker.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackupScheduledTaskRunRecord {
    #[serde(flatten)]
    pub run: ScheduledTaskRunRecord,
    pub cancel_requested_at: Option<u64>,
}

/// The durable inputs from which each persisted Bayesian source score is derived.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TrustSufficientStatistics {
    pub domain: String,
    pub feedback_sum: f64,
    pub feedback_count: i64,
    pub prior_score: f64,
    pub prior_weight: f64,
    pub statistics_version: i64,
}

/// Schema version for full portable JSON snapshots.
pub const FULL_BACKUP_VERSION: &str = "0.6.0";

/// Thread-safe SQLite metadata and document chunk store.
#[derive(Clone)]
pub struct MetadataStore {
    pub(crate) conn: Arc<Mutex<Connection>>,
    profile_admission: Option<Arc<ProfileAdmissionLock>>,
    #[cfg(any(test, feature = "test-helpers"))]
    process_query_failure: Arc<AtomicBool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProfileAdmissionMode {
    Shared,
    /// Shared OS ownership is back, but this SQLite connection must remain
    /// read-only until its previous maintenance handoff is recovered.
    SharedReadOnly,
    Unlocked,
    Exclusive,
    Lost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueryOnlyUpdate {
    Applied,
    ReplacedWithReadOnlyDatabase,
}

/// Cross-process admission lock for one canonical SQLite profile path.
/// Cloned stores share this handle; independent opens acquire their own shared
/// OS lock so a restore can reject a live foreign runtime owner.
struct ProfileAdmissionLock {
    file: File,
    maintenance_file: File,
    database_path: PathBuf,
    lock_path: PathBuf,
    mode: Mutex<ProfileAdmissionMode>,
    forced_read_only: Arc<AtomicBool>,
    #[cfg(any(test, feature = "test-helpers"))]
    fail_next_reacquire: AtomicBool,
    #[cfg(any(test, feature = "test-helpers"))]
    fail_next_query_only_update: AtomicBool,
    #[cfg(any(test, feature = "test-helpers"))]
    fail_next_read_only_fallback: AtomicBool,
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
    fn open(database_path: &Path) -> Result<Arc<Self>> {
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

    fn acquire_shared_bounded(file: &File, lock_path: &Path, timeout: Duration) -> Result<()> {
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

    fn install_write_quarantine(&self, connection: &Connection) {
        let forced_read_only = self.forced_read_only.clone();
        connection.authorizer(Some(move |_context: rusqlite::hooks::AuthContext<'_>| {
            if forced_read_only.load(Ordering::Acquire) {
                rusqlite::hooks::Authorization::Deny
            } else {
                rusqlite::hooks::Authorization::Allow
            }
        }));
    }

    fn try_promote(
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

fn profile_admission_paths(database_path: &Path) -> Result<(PathBuf, PathBuf)> {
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

fn is_profile_lock_contention(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::WouldBlock || matches!(error.raw_os_error(), Some(32 | 33))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcessInstanceState {
    Alive,
    Dead,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcessStartQuery {
    Running(u64),
    Absent,
    Unknown,
}

fn current_process_owner_id() -> Result<String> {
    let pid = std::process::id();
    match process_start_marker(pid) {
        ProcessStartQuery::Running(start) => Ok(format!("{pid}:{start}")),
        ProcessStartQuery::Absent | ProcessStartQuery::Unknown => {
            anyhow::bail!("unable to establish the current process identity")
        }
    }
}

fn process_instance_state(owner: &str, query_failed: bool) -> ProcessInstanceState {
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

fn scheduled_task_run_from_row(row: &Row<'_>) -> rusqlite::Result<ScheduledTaskRunRecord> {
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

fn bound_scheduled_text(value: Option<&str>) -> (Option<String>, bool) {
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
fn process_start_marker(pid: u32) -> ProcessStartQuery {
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

fn is_sqlite_busy(error: &rusqlite::Error) -> bool {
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
fn process_start_marker(pid: u32) -> ProcessStartQuery {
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
fn process_start_marker(pid: u32) -> ProcessStartQuery {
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
fn process_start_marker(pid: u32) -> ProcessStartQuery {
    if pid == std::process::id() {
        ProcessStartQuery::Running(0)
    } else {
        ProcessStartQuery::Unknown
    }
}

impl MetadataStore {
    /// Open or create an SQLite metadata database at the given path.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("Failed to create database directory: {:?}", parent))?;
        }

        // Establish cross-process ownership before SQLite opens the profile.
        // A restore promotion can then never race an owner that has opened the
        // database but has not yet joined shared admission.
        let profile_admission = ProfileAdmissionLock::open(path)?;
        let conn = Connection::open(path)
            .with_context(|| format!("Failed to open SQLite database at {:?}", path))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        profile_admission.install_write_quarantine(&conn);

        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
            profile_admission: Some(profile_admission),
            #[cfg(any(test, feature = "test-helpers"))]
            process_query_failure: Arc::new(AtomicBool::new(false)),
        };

        store.init_schema()?;
        Ok(store)
    }

    /// Open default database at `data/db/piertanova.db`.
    pub fn open_default() -> Result<Self> {
        let default_path = std::path::PathBuf::from("data/db/piertanova.db");
        Self::open(&default_path)
    }

    /// Open an in-memory SQLite database (used for testing).
    pub fn open_in_memory() -> Result<Self> {
        let conn =
            Connection::open_in_memory().context("Failed to open in-memory SQLite database")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;

        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
            profile_admission: None,
            #[cfg(any(test, feature = "test-helpers"))]
            process_query_failure: Arc::new(AtomicBool::new(false)),
        };

        store.init_schema()?;
        Ok(store)
    }

    /// Promote this process owner's shared profile lock to exclusive
    /// maintenance admission. In-memory stores have no cross-process owner.
    pub fn try_exclusive_profile_admission(&self) -> Result<Option<ProfileMaintenanceGuard>> {
        self.profile_admission
            .as_ref()
            .map(|lock| lock.try_promote(self.conn.clone()))
            .transpose()
    }

    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn fail_next_profile_admission_reacquire_for_test(&self) {
        if let Some(lock) = &self.profile_admission {
            lock.fail_next_reacquire.store(true, Ordering::SeqCst);
        }
    }

    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn fail_next_profile_query_only_enable_for_test(&self) {
        if let Some(lock) = &self.profile_admission {
            lock.fail_next_query_only_update
                .store(true, Ordering::SeqCst);
        }
    }

    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn fail_next_profile_read_only_fallback_for_test(&self) {
        if let Some(lock) = &self.profile_admission {
            lock.fail_next_read_only_fallback
                .store(true, Ordering::SeqCst);
        }
    }

    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn fail_next_process_instance_query_for_test(&self) {
        self.process_query_failure.store(true, Ordering::SeqCst);
    }

    #[cfg(any(test, feature = "test-helpers"))]
    fn take_process_instance_query_failure(&self) -> bool {
        self.process_query_failure.swap(false, Ordering::SeqCst)
    }

    /// Initialize SQLite tables and indexes.
    ///
    /// Several processes (app, CLI, scheduled runs) can open the same database
    /// at once. Switching to WAL and upgrading a read lock inside a deferred
    /// transaction both fail at once with "database is locked" instead of
    /// waiting on the busy timeout, so WAL is set on its own with retries and
    /// the schema work runs in one `BEGIN IMMEDIATE` transaction, which waits.
    fn init_schema(&self) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        conn.execute_batch(
            "PRAGMA foreign_keys = ON; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = 5000;",
        )?;
        enable_wal_with_retry(&conn)?;
        conn.execute_batch("BEGIN IMMEDIATE")?;
        match Self::create_and_migrate_schema(&conn) {
            Ok(()) => conn.execute_batch("COMMIT").map_err(Into::into),
            Err(error) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(error)
            }
        }
    }

    /// Tables, indexes and column migrations, run inside `init_schema`'s
    /// transaction.
    fn create_and_migrate_schema(conn: &Connection) -> Result<()> {
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS documents (
                id TEXT PRIMARY KEY,
                path TEXT UNIQUE NOT NULL,
                sha256_hash TEXT NOT NULL,
                chunk_count INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS chunks (
                id TEXT PRIMARY KEY,
                doc_id TEXT NOT NULL,
                chunk_index INTEGER NOT NULL,
                content TEXT NOT NULL,
                start_line INTEGER NOT NULL,
                end_line INTEGER NOT NULL,
                token_count INTEGER NOT NULL,
                created_at INTEGER NOT NULL,
                FOREIGN KEY(doc_id) REFERENCES documents(id) ON DELETE CASCADE
            );

            CREATE INDEX IF NOT EXISTS idx_chunks_doc_id ON chunks(doc_id);

            -- Session Trees & Message Graphs per Technical Contract (M4)
            CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY,
                parent_session_id TEXT,
                title TEXT NOT NULL,
                is_summarizing INTEGER NOT NULL DEFAULT 0,
                summarizing_owner TEXT,
                summarizing_attempt INTEGER,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS messages (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                parent_message_id TEXT,
                role TEXT NOT NULL,
                content TEXT,
                name TEXT,
                tool_call_id TEXT,
                tool_calls_json TEXT,
                sources_json TEXT,
                token_count INTEGER NOT NULL,
                created_at INTEGER NOT NULL,
                FOREIGN KEY(session_id) REFERENCES sessions(id) ON DELETE CASCADE
            );

            CREATE INDEX IF NOT EXISTS idx_messages_session_id ON messages(session_id);
            CREATE INDEX IF NOT EXISTS idx_messages_parent_id ON messages(parent_message_id);

            -- Hierarchical Summaries (Level 1 & Level 2)
            CREATE TABLE IF NOT EXISTS summaries (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                level INTEGER NOT NULL,
                start_message_id TEXT,
                end_message_id TEXT,
                summary_text TEXT NOT NULL,
                token_count INTEGER NOT NULL,
                created_at INTEGER NOT NULL,
                method TEXT NOT NULL DEFAULT 'legacy',
                degraded INTEGER NOT NULL DEFAULT 1,
                failure_reason TEXT,
                FOREIGN KEY(session_id) REFERENCES sessions(id) ON DELETE CASCADE
            );

            CREATE INDEX IF NOT EXISTS idx_summaries_session_id ON summaries(session_id);

            CREATE TABLE IF NOT EXISTS source_trust (
                domain TEXT PRIMARY KEY,
                trust_score REAL NOT NULL,
                total_ratings INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS domain_preferences (
                domain TEXT PRIMARY KEY,
                preference INTEGER NOT NULL CHECK (preference IN (-1, 1))
            );

            -- Autonomous Scheduled Tasks (M6+)
            CREATE TABLE IF NOT EXISTS scheduled_tasks (
                id TEXT PRIMARY KEY,
                task_type TEXT NOT NULL,
                schedule_type TEXT NOT NULL,
                schedule_expr TEXT NOT NULL,
                next_run_at INTEGER NOT NULL,
                payload TEXT NOT NULL,
                description TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                created_at INTEGER NOT NULL,
                last_run_at INTEGER,
                last_status TEXT,
                run_count INTEGER NOT NULL DEFAULT 0,
                max_runs INTEGER,
                revision INTEGER NOT NULL DEFAULT 0,
                permission_policy TEXT NOT NULL DEFAULT 'bounded_local_reads'
            );

            CREATE INDEX IF NOT EXISTS idx_scheduled_tasks_next_run ON scheduled_tasks(enabled, next_run_at);

            -- Durable claims/results for each scheduled occurrence (S02).
            -- This is additive so existing scheduled_tasks rows remain intact.
            CREATE TABLE IF NOT EXISTS scheduled_task_runs (
                run_id TEXT PRIMARY KEY,
                task_id TEXT NOT NULL,
                occurrence_at INTEGER NOT NULL,
                task_revision INTEGER NOT NULL DEFAULT 0,
                owner_id TEXT NOT NULL,
                attempt INTEGER NOT NULL,
                claimed_at INTEGER NOT NULL,
                started_at INTEGER,
                finished_at INTEGER,
                status TEXT NOT NULL,
                result TEXT,
                transcript_ref TEXT,
                error TEXT,
                result_truncated INTEGER NOT NULL DEFAULT 0,
                cancel_requested_at INTEGER,
                UNIQUE(task_id, occurrence_at),
                FOREIGN KEY(task_id) REFERENCES scheduled_tasks(id) ON DELETE CASCADE
            );

            CREATE INDEX IF NOT EXISTS idx_scheduled_task_runs_task_occurrence
                ON scheduled_task_runs(task_id, occurrence_at DESC);
            CREATE INDEX IF NOT EXISTS idx_scheduled_task_runs_owner_status
                ON scheduled_task_runs(owner_id, status);

            CREATE TABLE IF NOT EXISTS vector_index_state (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                generation INTEGER NOT NULL,
                pending_generation INTEGER,
                dirty INTEGER NOT NULL DEFAULT 0
            );
            INSERT OR IGNORE INTO vector_index_state (id, generation) VALUES (1, 0);
            ",
        )?;

        explicit_memory::migrate(conn)?;

        let message_columns = {
            let mut statement = conn.prepare("PRAGMA table_info(messages)")?;
            let columns = statement
                .query_map([], |row| row.get::<_, String>(1))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            columns
        };
        if !message_columns
            .iter()
            .any(|column| column == "sources_json")
        {
            conn.execute("ALTER TABLE messages ADD COLUMN sources_json TEXT", [])?;
        }

        // Older databases only had the committed generation. Add the
        // publication marker columns before any metadata mutation can commit.
        let columns = {
            let mut statement = conn.prepare("PRAGMA table_info(vector_index_state)")?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(1))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        if !columns.iter().any(|column| column == "pending_generation") {
            conn.execute(
                "ALTER TABLE vector_index_state ADD COLUMN pending_generation INTEGER",
                [],
            )?;
        }
        if !columns.iter().any(|column| column == "dirty") {
            conn.execute(
                "ALTER TABLE vector_index_state ADD COLUMN dirty INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }

        // Older databases predate summary provenance. Existing rows are
        // intentionally marked legacy/degraded instead of being presented as
        // successful model summaries.
        let summary_columns = {
            let mut statement = conn.prepare("PRAGMA table_info(summaries)")?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(1))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        if !summary_columns.iter().any(|column| column == "method") {
            conn.execute(
                "ALTER TABLE summaries ADD COLUMN method TEXT NOT NULL DEFAULT 'legacy'",
                [],
            )?;
        }
        if !summary_columns.iter().any(|column| column == "degraded") {
            conn.execute(
                "ALTER TABLE summaries ADD COLUMN degraded INTEGER NOT NULL DEFAULT 1",
                [],
            )?;
        }
        if !summary_columns
            .iter()
            .any(|column| column == "failure_reason")
        {
            conn.execute("ALTER TABLE summaries ADD COLUMN failure_reason TEXT", [])?;
        }

        let scheduled_task_columns = {
            let mut statement = conn.prepare("PRAGMA table_info(scheduled_tasks)")?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(1))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        if !scheduled_task_columns
            .iter()
            .any(|column| column == "permission_policy")
        {
            conn.execute(
                "ALTER TABLE scheduled_tasks ADD COLUMN permission_policy TEXT NOT NULL DEFAULT 'bounded_local_reads'",
                [],
            )?;
        }

        if !scheduled_task_columns
            .iter()
            .any(|column| column == "revision")
        {
            conn.execute(
                "ALTER TABLE scheduled_tasks ADD COLUMN revision INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }

        // Older task rows were created before unattended permission snapshots
        // existed. Their default was not truthful for system commands or
        // reminders, so normalize by task type and quarantine unknown legacy
        // types instead of silently broadening their authority.
        conn.execute(
            "UPDATE scheduled_tasks
             SET permission_policy = CASE task_type
                 WHEN 'system_command' THEN 'exact_system_command'
                 WHEN 'reminder' THEN 'notify_only'
                 WHEN 'agent_prompt' THEN 'bounded_local_reads'
                 ELSE permission_policy
             END
             WHERE task_type IN ('system_command', 'reminder', 'agent_prompt')
               AND (permission_policy = 'bounded_local_reads'
                    OR permission_policy IS NULL)",
            [],
        )?;
        conn.execute(
            "UPDATE scheduled_tasks
             SET enabled = 0,
                 last_status = 'needs-attention: unsupported legacy task type'
             WHERE task_type NOT IN ('system_command', 'agent_prompt', 'reminder')
               AND enabled = 1",
            [],
        )?;

        let scheduled_run_columns = {
            let mut statement = conn.prepare("PRAGMA table_info(scheduled_task_runs)")?;
            let columns = statement
                .query_map([], |row| row.get::<_, String>(1))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            columns
        };
        if !scheduled_run_columns
            .iter()
            .any(|column| column == "task_revision")
        {
            conn.execute(
                "ALTER TABLE scheduled_task_runs ADD COLUMN task_revision INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        if !scheduled_run_columns
            .iter()
            .any(|column| column == "cancel_requested_at")
        {
            conn.execute(
                "ALTER TABLE scheduled_task_runs ADD COLUMN cancel_requested_at INTEGER",
                [],
            )?;
        }

        let session_columns = {
            let mut statement = conn.prepare("PRAGMA table_info(sessions)")?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(1))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        if !session_columns
            .iter()
            .any(|column| column == "summarizing_attempt")
        {
            conn.execute(
                "ALTER TABLE sessions ADD COLUMN summarizing_attempt INTEGER",
                [],
            )?;
        }
        if !session_columns
            .iter()
            .any(|column| column == "summarizing_owner")
        {
            conn.execute("ALTER TABLE sessions ADD COLUMN summarizing_owner TEXT", [])?;
        }

        Ok(())
    }

    /// Get current Unix timestamp in seconds.
    fn now_secs() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    }

    /// Retrieve the stored SHA-256 hash for a document by path.
    pub fn get_document_hash(&self, path: &str) -> Result<Option<String>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let mut stmt = conn.prepare("SELECT sha256_hash FROM documents WHERE path = ?1")?;
        let mut rows = stmt.query(params![path])?;

        if let Some(row) = rows.next()? {
            let hash: String = row.get(0)?;
            Ok(Some(hash))
        } else {
            Ok(None)
        }
    }

    /// Retrieve the durable document record for a normalized source path.
    pub fn get_document(&self, path: &str) -> Result<Option<DocumentMetadata>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let mut stmt = conn.prepare(
            "SELECT id, path, sha256_hash, chunk_count, updated_at FROM documents WHERE path = ?1",
        )?;
        let mut rows = stmt.query(params![path])?;
        if let Some(row) = rows.next()? {
            Ok(Some(DocumentMetadata {
                id: row.get(0)?,
                path: row.get(1)?,
                sha256_hash: row.get(2)?,
                chunk_count: row.get::<_, i64>(3)? as usize,
                updated_at: row.get::<_, i64>(4)? as u64,
            }))
        } else {
            Ok(None)
        }
    }

    /// Retrieve all chunk IDs belonging to a document path.
    pub fn get_chunk_ids_for_document(&self, path: &str) -> Result<Vec<String>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let mut stmt = conn.prepare(
            "SELECT c.id FROM chunks c JOIN documents d ON c.doc_id = d.id WHERE d.path = ?1",
        )?;
        let rows = stmt.query_map(params![path], |row| row.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// Return the durable metadata/vector publication marker.
    pub fn get_vector_publication_state(&self) -> Result<VectorPublicationState> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let (committed_generation, pending_generation, dirty): (i64, Option<i64>, i64) = conn
            .query_row(
                "SELECT generation, pending_generation, dirty FROM vector_index_state WHERE id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
        Ok(VectorPublicationState {
            committed_generation: u64::try_from(committed_generation)
                .context("Stored vector index generation is negative")?,
            pending_generation: pending_generation
                .map(|generation| {
                    u64::try_from(generation)
                        .context("Stored pending vector generation is negative")
                })
                .transpose()?,
            dirty: dirty != 0,
        })
    }

    /// Return the last generation committed by the durable vector index.
    pub fn get_vector_generation(&self) -> Result<u64> {
        Ok(self.get_vector_publication_state()?.committed_generation)
    }

    fn mark_vector_dirty_transaction(tx: &Transaction<'_>) -> Result<()> {
        tx.execute(
            "UPDATE vector_index_state
             SET dirty = 1,
                 pending_generation = COALESCE(pending_generation, generation + 1)
             WHERE id = 1",
            [],
        )?;
        Ok(())
    }

    /// Mark metadata as awaiting vector publication in its own transaction.
    pub fn mark_vector_dirty(&self) -> Result<()> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let tx = conn.transaction()?;
        Self::mark_vector_dirty_transaction(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Commit the generation marker after the vector file has been replaced.
    pub fn commit_vector_generation(&self, generation: u64) -> Result<()> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE vector_index_state
             SET generation = ?1, pending_generation = NULL, dirty = 0
             WHERE id = 1",
            params![i64::try_from(generation).context("Vector generation exceeds SQLite range")?],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// List document records whose normalized path is below a directory.
    pub fn list_documents_under_path(&self, directory: &str) -> Result<Vec<DocumentMetadata>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let directory = directory.trim_end_matches(['/', '\\']);
        let prefix = format!("{directory}/");
        let escaped_prefix = escape_like_pattern(&prefix);
        let mut stmt = conn.prepare(
            "SELECT id, path, sha256_hash, chunk_count, updated_at \
             FROM documents \
             WHERE path = ?1 OR path LIKE ?2 ESCAPE '\\'",
        )?;
        let rows = stmt.query_map(params![directory, format!("{escaped_prefix}%")], |row| {
            Ok(DocumentMetadata {
                id: row.get(0)?,
                path: row.get(1)?,
                sha256_hash: row.get(2)?,
                chunk_count: row.get::<_, i64>(3)? as usize,
                updated_at: row.get::<_, i64>(4)? as u64,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// List every registered source document in stable path order.
    pub fn list_documents(&self) -> Result<Vec<DocumentMetadata>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let mut stmt = conn.prepare(
            "SELECT id, path, sha256_hash, chunk_count, updated_at
             FROM documents ORDER BY path",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(DocumentMetadata {
                id: row.get(0)?,
                path: row.get(1)?,
                sha256_hash: row.get(2)?,
                chunk_count: row.get::<_, i64>(3)? as usize,
                updated_at: row.get::<_, i64>(4)? as u64,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// Insert or update a document and its associated chunks.
    pub fn insert_or_update_document(
        &self,
        doc_id: &str,
        path: &str,
        sha256_hash: &str,
        chunks: &[Chunk],
    ) -> Result<Vec<String>> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let tx = conn.transaction()?;
        let now = Self::now_secs();

        // 1. Delete existing document if present (cascades to chunks)
        let mut old_chunk_ids = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT c.id FROM chunks c JOIN documents d ON c.doc_id = d.id WHERE d.path = ?1",
            )?;
            let rows = stmt.query_map(params![path], |r| r.get::<_, String>(0))?;
            for r in rows {
                old_chunk_ids.push(r?);
            }
        }

        tx.execute("DELETE FROM documents WHERE path = ?1", params![path])?;

        // 2. Insert new document
        tx.execute(
            "INSERT INTO documents (id, path, sha256_hash, chunk_count, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![doc_id, path, sha256_hash, chunks.len() as i64, now as i64],
        )?;

        // 3. Insert chunks
        {
            let mut stmt = tx.prepare(
                "INSERT INTO chunks (id, doc_id, chunk_index, content, start_line, end_line, token_count, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;

            for chunk in chunks {
                stmt.execute(params![
                    &chunk.id,
                    doc_id,
                    chunk.chunk_index as i64,
                    &chunk.content,
                    chunk.start_line as i64,
                    chunk.end_line as i64,
                    chunk.token_count as i64,
                    now as i64,
                ])?;
            }
        }

        // The metadata transaction is the first durable boundary. A committed
        // dirty marker means the matching vector generation is not yet safe.
        Self::mark_vector_dirty_transaction(&tx)?;
        tx.commit()?;
        Ok(old_chunk_ids)
    }

    /// Delete a document and its chunks by file path. Returns deleted chunk IDs.
    pub fn delete_document_by_path(&self, path: &str) -> Result<Vec<String>> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let tx = conn.transaction()?;

        let mut chunk_ids = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT c.id FROM chunks c JOIN documents d ON c.doc_id = d.id WHERE d.path = ?1",
            )?;
            let rows = stmt.query_map(params![path], |r| r.get::<_, String>(0))?;
            for r in rows {
                chunk_ids.push(r?);
            }
        }

        let deleted = tx.execute("DELETE FROM documents WHERE path = ?1", params![path])?;
        if deleted > 0 {
            // Deletions follow the same dirty-metadata/pending-vector protocol
            // as inserts and updates.
            Self::mark_vector_dirty_transaction(&tx)?;
        }
        tx.commit()?;

        Ok(chunk_ids)
    }

    /// Retrieve a single chunk with its document metadata by chunk ID.
    pub fn get_chunk(&self, chunk_id: &str) -> Result<Option<ChunkMetadata>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let mut stmt = conn.prepare(
            "SELECT c.id, c.doc_id, d.path, c.chunk_index, c.content, c.start_line, c.end_line, c.token_count, c.created_at
             FROM chunks c
             JOIN documents d ON c.doc_id = d.id
             WHERE c.id = ?1",
        )?;

        let mut rows = stmt.query(params![chunk_id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(ChunkMetadata {
                id: row.get(0)?,
                doc_id: row.get(1)?,
                doc_path: row.get(2)?,
                chunk_index: row.get::<_, i64>(3)? as usize,
                content: row.get(4)?,
                start_line: row.get::<_, i64>(5)? as usize,
                end_line: row.get::<_, i64>(6)? as usize,
                token_count: row.get::<_, i64>(7)? as usize,
                created_at: row.get::<_, i64>(8)? as u64,
            }))
        } else {
            Ok(None)
        }
    }

    /// Retrieve multiple chunks by their IDs preserving order.
    pub fn get_chunks_by_ids(&self, chunk_ids: &[String]) -> Result<Vec<ChunkMetadata>> {
        let mut results = Vec::with_capacity(chunk_ids.len());
        for id in chunk_ids {
            if let Some(chunk) = self.get_chunk(id)? {
                results.push(chunk);
            }
        }
        Ok(results)
    }

    /// Total count of indexed documents.
    pub fn count_documents(&self) -> Result<usize> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let count: i64 = conn.query_row("SELECT COUNT(*) FROM documents", [], |r| r.get(0))?;
        Ok(count as usize)
    }

    /// Total count of indexed chunks.
    pub fn count_chunks(&self) -> Result<usize> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let count: i64 = conn.query_row("SELECT COUNT(*) FROM chunks", [], |r| r.get(0))?;
        Ok(count as usize)
    }

    // ==========================================
    // Session Management & Persistence (M4)
    // ==========================================

    /// Create a new session record in SQLite.
    pub fn create_session(
        &self,
        id: &str,
        parent_session_id: Option<&str>,
        title: &str,
    ) -> Result<SessionRecord> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(parent_session_id) = parent_session_id {
            let parent_exists = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM sessions WHERE id = ?1)",
                params![parent_session_id],
                |row| row.get::<_, bool>(0),
            )?;
            if !parent_exists {
                anyhow::bail!("Parent session '{}' not found", parent_session_id);
            }
        }

        let now = Self::now_secs();
        transaction.execute(
            "INSERT INTO sessions (id, parent_session_id, title, is_summarizing, created_at, updated_at)
             VALUES (?1, ?2, ?3, 0, ?4, ?5)",
            params![id, parent_session_id, title, now as i64, now as i64],
        )?;
        transaction.commit()?;

        Ok(SessionRecord {
            id: id.to_string(),
            parent_session_id: parent_session_id.map(|s| s.to_string()),
            title: title.to_string(),
            is_summarizing: false,
            created_at: now,
            updated_at: now,
        })
    }

    /// Retrieve a session record by ID.
    pub fn get_session(&self, session_id: &str) -> Result<Option<SessionRecord>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let mut stmt = conn.prepare(
            "SELECT id, parent_session_id, title, is_summarizing, created_at, updated_at
             FROM sessions WHERE id = ?1",
        )?;

        let mut rows = stmt.query(params![session_id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(SessionRecord {
                id: row.get(0)?,
                parent_session_id: row.get(1)?,
                title: row.get(2)?,
                is_summarizing: row.get::<_, i64>(3)? != 0,
                created_at: row.get::<_, i64>(4)? as u64,
                updated_at: row.get::<_, i64>(5)? as u64,
            }))
        } else {
            Ok(None)
        }
    }

    /// List all sessions sorted by updated_at descending.
    pub fn list_sessions(&self) -> Result<Vec<SessionRecord>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let mut stmt = conn.prepare(
            "SELECT id, parent_session_id, title, is_summarizing, created_at, updated_at
             FROM sessions ORDER BY updated_at DESC",
        )?;

        let rows = stmt.query_map([], |row| {
            Ok(SessionRecord {
                id: row.get(0)?,
                parent_session_id: row.get(1)?,
                title: row.get(2)?,
                is_summarizing: row.get::<_, i64>(3)? != 0,
                created_at: row.get::<_, i64>(4)? as u64,
                updated_at: row.get::<_, i64>(5)? as u64,
            })
        })?;

        let mut sessions = Vec::new();
        for r in rows {
            sessions.push(r?);
        }
        Ok(sessions)
    }

    /// Update a session's title.
    pub fn update_session_title(&self, session_id: &str, title: &str) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let now = Self::now_secs();
        conn.execute(
            "UPDATE sessions SET title = ?1, updated_at = ?2 WHERE id = ?3",
            params![title, now as i64, session_id],
        )?;
        Ok(())
    }

    /// Set or unset the `is_summarizing` background state flag on a session.
    pub fn set_session_summarizing(&self, session_id: &str, is_summarizing: bool) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        if is_summarizing {
            conn.execute(
                "UPDATE sessions SET is_summarizing = 1, summarizing_owner = ?1, summarizing_attempt = 0 WHERE id = ?2 AND is_summarizing = 0",
                params![current_process_owner_id()?, session_id],
            )?;
        } else {
            conn.execute(
                "UPDATE sessions SET is_summarizing = 0, summarizing_owner = NULL, summarizing_attempt = NULL WHERE id = ?1",
                params![session_id],
            )?;
        }
        Ok(())
    }

    /// Atomically claim a session for one background summarization attempt.
    /// The SQL predicate also coordinates independent owners sharing SQLite.
    pub fn try_claim_session_summarizing(&self, session_id: &str, attempt_id: u64) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let changed = conn.execute(
            "UPDATE sessions SET is_summarizing = 1, summarizing_owner = ?1, summarizing_attempt = ?2 WHERE id = ?3 AND is_summarizing = 0",
            params![current_process_owner_id()?, attempt_id as i64, session_id],
        )?;
        Ok(changed == 1)
    }

    /// Release only the attempt that still owns the persisted claim.
    pub fn release_session_summarizing(&self, session_id: &str, attempt_id: u64) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let changed = conn.execute(
            "UPDATE sessions SET is_summarizing = 0, summarizing_owner = NULL, summarizing_attempt = NULL WHERE id = ?1 AND is_summarizing = 1 AND summarizing_owner = ?2 AND summarizing_attempt = ?3",
            params![session_id, current_process_owner_id()?, attempt_id as i64],
        )?;
        Ok(changed == 1)
    }

    /// Recover claims only when the persisted owner process is demonstrably dead.
    /// Unknown legacy owners remain claimed because clearing them would not be
    /// evidence-based and could race a live owner from an older build.
    pub fn recover_stale_summarization_flags(&self) -> Result<usize> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let owners = {
            let mut statement = conn
                .prepare("SELECT id, summarizing_owner FROM sessions WHERE is_summarizing <> 0")?;
            let owners = statement
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            owners
        };
        let transaction = conn.transaction()?;
        let mut recovered = 0;
        for (session_id, owner) in owners {
            let Some(owner) = owner else {
                continue;
            };
            #[cfg(any(test, feature = "test-helpers"))]
            let query_failed = self.take_process_instance_query_failure();
            #[cfg(not(any(test, feature = "test-helpers")))]
            let query_failed = false;
            if !matches!(
                process_instance_state(&owner, query_failed),
                ProcessInstanceState::Dead
            ) {
                continue;
            }
            recovered += transaction.execute(
                "UPDATE sessions SET is_summarizing = 0, summarizing_owner = NULL, summarizing_attempt = NULL WHERE id = ?1 AND is_summarizing <> 0 AND summarizing_owner = ?2",
                params![session_id, owner],
            )?;
        }
        transaction.commit()?;
        Ok(recovered)
    }

    /// Delete a leaf session and count all affected rows in one write transaction.
    ///
    /// An IMMEDIATE transaction serializes branch creation with deletion. The
    /// child predicate remains on DELETE as a final store-level invariant.
    pub fn delete_session(&self, session_id: &str) -> Result<()> {
        self.delete_session_with_counts(session_id).map(|_| ())
    }

    /// Delete a leaf session and return counts read from the deletion transaction.
    pub fn delete_session_with_counts(&self, session_id: &str) -> Result<SessionDeleteCounts> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE id = ?1)",
            params![session_id],
            |row| row.get::<_, bool>(0),
        )?;
        if !exists {
            anyhow::bail!("Session '{}' not found", session_id);
        }

        let has_children = transaction.query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM sessions WHERE parent_session_id = ?1
             )",
            params![session_id],
            |row| row.get::<_, bool>(0),
        )?;
        if has_children {
            anyhow::bail!(
                "Session '{}' has branched sessions. Delete those sessions first.",
                session_id
            );
        }

        let deleted_message_count: i64 = transaction.query_row(
            "SELECT COUNT(*) FROM messages WHERE session_id = ?1",
            params![session_id],
            |row| row.get(0),
        )?;
        let deleted_summary_count: i64 = transaction.query_row(
            "SELECT COUNT(*) FROM summaries WHERE session_id = ?1",
            params![session_id],
            |row| row.get(0),
        )?;
        let deleted_memory_count: i64 = transaction.query_row(
            "SELECT COUNT(*) FROM explicit_memories
             WHERE scope_kind = 'session' AND scope_session_id = ?1",
            params![session_id],
            |row| row.get(0),
        )?;

        reject_pending_conversation_candidates(&transaction, Some(session_id))?;

        let deleted = transaction.execute(
            "DELETE FROM sessions
             WHERE id = ?1
               AND NOT EXISTS (
                   SELECT 1 FROM sessions AS child
                   WHERE child.parent_session_id = ?1
               )",
            params![session_id],
        )?;
        if deleted != 1 {
            // No other writer can change the rows while this IMMEDIATE
            // transaction is held, but preserve a typed distinction if the
            // DELETE predicate is changed in the future.
            anyhow::bail!("Session '{}' could not be deleted", session_id);
        }
        transaction.commit()?;

        Ok(SessionDeleteCounts {
            deleted_session_count: deleted,
            deleted_message_count: deleted_message_count as usize,
            deleted_summary_count: deleted_summary_count as usize,
            deleted_memory_count: deleted_memory_count as usize,
        })
    }

    // ==========================================
    // Message Tree & Branch Operations (M4)
    // ==========================================

    /// Add a message node to the session message tree.
    pub fn add_session_message(&self, message: &MessageRecord) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        conn.execute(
            "INSERT INTO messages (id, session_id, parent_message_id, role, content, name, tool_call_id, tool_calls_json, sources_json, token_count, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                &message.id,
                &message.session_id,
                &message.parent_message_id,
                &message.role,
                &message.content,
                &message.name,
                &message.tool_call_id,
                &message.tool_calls_json,
                &message.sources_json,
                message.token_count as i64,
                message.created_at as i64,
            ],
        )?;

        // Touch session updated_at
        let now = Self::now_secs();
        conn.execute(
            "UPDATE sessions SET updated_at = ?1 WHERE id = ?2",
            params![now as i64, &message.session_id],
        )?;

        Ok(())
    }

    /// Retrieve all messages stored in a session ordered by creation time.
    pub fn get_session_messages(&self, session_id: &str) -> Result<Vec<MessageRecord>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let mut stmt = conn.prepare(
            "SELECT id, session_id, parent_message_id, role, content, name, tool_call_id, tool_calls_json, sources_json, token_count, created_at
             FROM messages WHERE session_id = ?1 ORDER BY created_at ASC, rowid ASC",
        )?;

        let rows = stmt.query_map(params![session_id], |row| {
            Ok(MessageRecord {
                id: row.get(0)?,
                session_id: row.get(1)?,
                parent_message_id: row.get(2)?,
                role: row.get(3)?,
                content: row.get(4)?,
                name: row.get(5)?,
                tool_call_id: row.get(6)?,
                tool_calls_json: row.get(7)?,
                sources_json: row.get(8)?,
                token_count: row.get::<_, i64>(9)? as usize,
                created_at: row.get::<_, i64>(10)? as u64,
            })
        })?;

        let mut messages = Vec::new();
        for r in rows {
            messages.push(r?);
        }
        Ok(messages)
    }

    /// Reconstruct the linear active branch from root to the specified leaf message (or latest message).
    pub fn get_branch_messages(
        &self,
        session_id: &str,
        leaf_message_id: Option<&str>,
    ) -> Result<Vec<MessageRecord>> {
        let all_messages = self.get_session_messages(session_id)?;
        if all_messages.is_empty() {
            return Ok(Vec::new());
        }

        // Older GUI builds persisted each turn as a separate root because the
        // active leaf was not restored when a session was selected. Preserve
        // that existing conversation history as one chronological context
        // until subsequent messages naturally link to the latest leaf.
        let root_count = all_messages
            .iter()
            .filter(|message| message.parent_message_id.is_none())
            .count();
        if root_count > 1 {
            return Ok(all_messages);
        }

        let map: std::collections::HashMap<String, MessageRecord> = all_messages
            .iter()
            .map(|m| (m.id.clone(), m.clone()))
            .collect();

        // Determine starting leaf message
        let leaf_id = match leaf_message_id {
            Some(id) => id.to_string(),
            None => {
                // Find true leaf messages (messages not referenced as parent by any other message)
                let parent_ids: std::collections::HashSet<String> = all_messages
                    .iter()
                    .filter_map(|m| m.parent_message_id.clone())
                    .collect();

                all_messages
                    .iter()
                    .rfind(|m| !parent_ids.contains(&m.id))
                    .map(|m| m.id.clone())
                    .unwrap_or_else(|| {
                        all_messages
                            .last()
                            .map(|m| m.id.clone())
                            .unwrap_or_default()
                    })
            }
        };

        let mut branch = Vec::new();
        let mut curr_id = Some(leaf_id);

        while let Some(id) = curr_id {
            if let Some(msg) = map.get(&id) {
                branch.push(msg.clone());
                curr_id = msg.parent_message_id.clone();
            } else {
                break;
            }
        }

        branch.reverse();
        Ok(branch)
    }

    /// Reconstruct the full tree representation of messages for a session.
    pub fn get_session_tree(&self, session_id: &str) -> Result<Vec<SessionTreeNode>> {
        let messages = self.get_session_messages(session_id)?;
        if messages.is_empty() {
            return Ok(Vec::new());
        }

        let mut by_parent: std::collections::HashMap<Option<String>, Vec<MessageRecord>> =
            std::collections::HashMap::new();
        for msg in messages {
            by_parent
                .entry(msg.parent_message_id.clone())
                .or_default()
                .push(msg);
        }

        fn build_subtree(
            parent_id: Option<String>,
            by_parent: &std::collections::HashMap<Option<String>, Vec<MessageRecord>>,
        ) -> Vec<SessionTreeNode> {
            let mut nodes = Vec::new();
            if let Some(children) = by_parent.get(&parent_id) {
                for child in children {
                    let child_tree = build_subtree(Some(child.id.clone()), by_parent);
                    nodes.push(SessionTreeNode {
                        message: child.clone(),
                        children: child_tree,
                    });
                }
            }
            nodes
        }

        Ok(build_subtree(None, &by_parent))
    }

    // ==========================================
    // Hierarchical Summary Storage (M4)
    // ==========================================

    /// Save a hierarchical summary (Level 1 or Level 2) into SQLite.
    pub fn save_summary(&self, summary: &SummaryRecord) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        conn.execute(
            "INSERT INTO summaries (id, session_id, level, start_message_id, end_message_id, summary_text, token_count, created_at, method, degraded, failure_reason)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                &summary.id,
                &summary.session_id,
                summary.level as i64,
                &summary.start_message_id,
                &summary.end_message_id,
                &summary.summary_text,
                summary.token_count as i64,
                summary.created_at as i64,
                &summary.method,
                i64::from(summary.degraded),
                &summary.failure_reason,
            ],
        )?;

        Ok(())
    }

    /// Publish a summary only if the session is still the same revision and
    /// still owned by a summarization attempt. The transaction closes the
    /// check-to-insert publication race for independent SQLite owners.
    pub fn save_summary_if_current(
        &self,
        summary: &SummaryRecord,
        expected_updated_at: u64,
        expected_title: &str,
        expected_message_count: usize,
        expected_attempt_id: u64,
    ) -> Result<bool> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let transaction = conn.transaction()?;
        let current = transaction
            .query_row(
                "SELECT updated_at, title, is_summarizing, summarizing_owner, summarizing_attempt, (SELECT COUNT(*) FROM messages WHERE session_id = ?1) FROM sessions WHERE id = ?1",
                params![&summary.session_id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)? != 0,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<i64>>(4)?,
                        row.get::<_, i64>(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            updated_at,
            title,
            is_summarizing,
            summarizing_owner,
            summarizing_attempt,
            message_count,
        )) = current
        else {
            return Ok(false);
        };
        let current_owner = current_process_owner_id()?;
        if updated_at as u64 != expected_updated_at
            || title != expected_title
            || !is_summarizing
            || summarizing_owner.as_deref() != Some(current_owner.as_str())
            || summarizing_attempt != Some(expected_attempt_id as i64)
            || message_count as usize != expected_message_count
        {
            return Ok(false);
        }

        transaction.execute(
            "INSERT INTO summaries (id, session_id, level, start_message_id, end_message_id, summary_text, token_count, created_at, method, degraded, failure_reason)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                &summary.id,
                &summary.session_id,
                summary.level as i64,
                &summary.start_message_id,
                &summary.end_message_id,
                &summary.summary_text,
                summary.token_count as i64,
                summary.created_at as i64,
                &summary.method,
                i64::from(summary.degraded),
                &summary.failure_reason,
            ],
        )?;
        transaction.commit()?;
        Ok(true)
    }

    /// Retrieve summaries for a session, optionally filtered by level.
    pub fn get_summaries(
        &self,
        session_id: &str,
        level: Option<usize>,
    ) -> Result<Vec<SummaryRecord>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let mut results = Vec::new();
        if let Some(lvl) = level {
            let mut stmt = conn.prepare(
                "SELECT id, session_id, level, start_message_id, end_message_id, summary_text, token_count, created_at, method, degraded, failure_reason
                 FROM summaries WHERE session_id = ?1 AND level = ?2 ORDER BY created_at ASC",
            )?;
            let rows = stmt.query_map(params![session_id, lvl as i64], |row| {
                Ok(SummaryRecord {
                    id: row.get(0)?,
                    session_id: row.get(1)?,
                    level: row.get::<_, i64>(2)? as usize,
                    start_message_id: row.get(3)?,
                    end_message_id: row.get(4)?,
                    summary_text: row.get(5)?,
                    token_count: row.get::<_, i64>(6)? as usize,
                    created_at: row.get::<_, i64>(7)? as u64,
                    method: row.get(8)?,
                    degraded: row.get::<_, i64>(9)? != 0,
                    failure_reason: row.get(10)?,
                })
            })?;
            for r in rows {
                results.push(r?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, session_id, level, start_message_id, end_message_id, summary_text, token_count, created_at, method, degraded, failure_reason
                 FROM summaries WHERE session_id = ?1 ORDER BY level ASC, created_at ASC",
            )?;
            let rows = stmt.query_map(params![session_id], |row| {
                Ok(SummaryRecord {
                    id: row.get(0)?,
                    session_id: row.get(1)?,
                    level: row.get::<_, i64>(2)? as usize,
                    start_message_id: row.get(3)?,
                    end_message_id: row.get(4)?,
                    summary_text: row.get(5)?,
                    token_count: row.get::<_, i64>(6)? as usize,
                    created_at: row.get::<_, i64>(7)? as u64,
                    method: row.get(8)?,
                    degraded: row.get::<_, i64>(9)? != 0,
                    failure_reason: row.get(10)?,
                })
            })?;
            for r in rows {
                results.push(r?);
            }
        }

        Ok(results)
    }

    /// Retrieve the highest-level or most recent summary for a session.
    pub fn get_latest_summary(&self, session_id: &str) -> Result<Option<SummaryRecord>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let mut stmt = conn.prepare(
            "SELECT id, session_id, level, start_message_id, end_message_id, summary_text, token_count, created_at, method, degraded, failure_reason
             FROM summaries WHERE session_id = ?1 ORDER BY level DESC, created_at DESC LIMIT 1",
        )?;

        let mut rows = stmt.query(params![session_id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(SummaryRecord {
                id: row.get(0)?,
                session_id: row.get(1)?,
                level: row.get::<_, i64>(2)? as usize,
                start_message_id: row.get(3)?,
                end_message_id: row.get(4)?,
                summary_text: row.get(5)?,
                token_count: row.get::<_, i64>(6)? as usize,
                created_at: row.get::<_, i64>(7)? as u64,
                method: row.get(8)?,
                degraded: row.get::<_, i64>(9)? != 0,
                failure_reason: row.get(10)?,
            }))
        } else {
            Ok(None)
        }
    }

    /// Insert or update a scheduled background task.
    pub fn add_scheduled_task(&self, task: &ScheduledTaskRecord) -> Result<String> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let transaction = conn.transaction()?;
        transaction.execute(
            "INSERT INTO scheduled_tasks (id, task_type, schedule_type, schedule_expr, next_run_at, payload, description, enabled, created_at, last_run_at, last_status, run_count, max_runs, permission_policy)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(id) DO UPDATE SET
                task_type = excluded.task_type,
                schedule_type = excluded.schedule_type,
                schedule_expr = excluded.schedule_expr,
                next_run_at = excluded.next_run_at,
                payload = excluded.payload,
                description = excluded.description,
                enabled = excluded.enabled,
                last_run_at = excluded.last_run_at,
                last_status = excluded.last_status,
                run_count = excluded.run_count,
                max_runs = excluded.max_runs,
                permission_policy = excluded.permission_policy",
            params![
                task.id,
                task.task_type,
                task.schedule_type,
                task.schedule_expr,
                task.next_run_at as i64,
                task.payload,
                task.description,
                if task.enabled { 1 } else { 0 },
                task.created_at as i64,
                task.last_run_at.map(|t| t as i64),
                task.last_status,
                task.run_count as i64,
                task.max_runs.map(|m| m as i64),
                task.permission_policy,
            ],
        )?;

        transaction.execute(
            "UPDATE scheduled_task_runs
             SET status = 'cancelled', finished_at = ?1,
                 error = 'scheduled task changed before effect admission'
             WHERE task_id = ?2 AND status = 'claimed'",
            params![Self::now_secs() as i64, task.id],
        )?;
        transaction.execute(
            "UPDATE scheduled_tasks SET revision = revision + 1 WHERE id = ?1",
            params![task.id],
        )?;
        transaction.commit()?;

        Ok(task.id.clone())
    }

    /// Retrieve a single scheduled task by ID.
    pub fn get_scheduled_task(&self, id: &str) -> Result<Option<ScheduledTaskRecord>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let mut stmt = conn.prepare(
            "SELECT id, task_type, schedule_type, schedule_expr, next_run_at, payload, description, enabled, created_at, last_run_at, last_status, run_count, max_runs, permission_policy
             FROM scheduled_tasks WHERE id = ?1",
        )?;

        let mut rows = stmt.query(params![id])?;
        if let Some(row) = rows.next()? {
            let last_run: Option<i64> = row.get(9)?;
            let max_runs: Option<i64> = row.get(12)?;
            Ok(Some(ScheduledTaskRecord {
                id: row.get(0)?,
                task_type: row.get(1)?,
                schedule_type: row.get(2)?,
                schedule_expr: row.get(3)?,
                next_run_at: row.get::<_, i64>(4)? as u64,
                payload: row.get(5)?,
                description: row.get(6)?,
                enabled: row.get::<_, i64>(7)? == 1,
                created_at: row.get::<_, i64>(8)? as u64,
                last_run_at: last_run.map(|r| r as u64),
                last_status: row.get(10)?,
                run_count: row.get::<_, i64>(11)? as usize,
                max_runs: max_runs.map(|m| m as usize),
                permission_policy: row.get(13)?,
            }))
        } else {
            Ok(None)
        }
    }

    /// List all scheduled tasks (optionally filtering for enabled only).
    pub fn list_scheduled_tasks(&self, enabled_only: bool) -> Result<Vec<ScheduledTaskRecord>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let query = if enabled_only {
            "SELECT id, task_type, schedule_type, schedule_expr, next_run_at, payload, description, enabled, created_at, last_run_at, last_status, run_count, max_runs, permission_policy
             FROM scheduled_tasks WHERE enabled = 1 ORDER BY next_run_at ASC"
        } else {
            "SELECT id, task_type, schedule_type, schedule_expr, next_run_at, payload, description, enabled, created_at, last_run_at, last_status, run_count, max_runs, permission_policy
             FROM scheduled_tasks ORDER BY created_at DESC"
        };

        let mut stmt = conn.prepare(query)?;
        let rows = stmt.query_map([], |row| {
            let last_run: Option<i64> = row.get(9)?;
            let max_runs: Option<i64> = row.get(12)?;
            Ok(ScheduledTaskRecord {
                id: row.get(0)?,
                task_type: row.get(1)?,
                schedule_type: row.get(2)?,
                schedule_expr: row.get(3)?,
                next_run_at: row.get::<_, i64>(4)? as u64,
                payload: row.get(5)?,
                description: row.get(6)?,
                enabled: row.get::<_, i64>(7)? == 1,
                created_at: row.get::<_, i64>(8)? as u64,
                last_run_at: last_run.map(|r| r as u64),
                last_status: row.get(10)?,
                run_count: row.get::<_, i64>(11)? as usize,
                max_runs: max_runs.map(|m| m as usize),
                permission_policy: row.get(13)?,
            })
        })?;

        let mut tasks = Vec::new();
        for task_res in rows {
            tasks.push(task_res?);
        }
        Ok(tasks)
    }

    /// Query tasks that are enabled and ready to run (next_run_at <= current_timestamp).
    pub fn get_due_tasks(&self, current_timestamp: u64) -> Result<Vec<ScheduledTaskRecord>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let mut stmt = conn.prepare(
            "SELECT id, task_type, schedule_type, schedule_expr, next_run_at, payload, description, enabled, created_at, last_run_at, last_status, run_count, max_runs, permission_policy
             FROM scheduled_tasks
             WHERE enabled = 1 AND next_run_at <= ?1
             ORDER BY next_run_at ASC",
        )?;

        let rows = stmt.query_map(params![current_timestamp as i64], |row| {
            let last_run: Option<i64> = row.get(9)?;
            let max_runs: Option<i64> = row.get(12)?;
            Ok(ScheduledTaskRecord {
                id: row.get(0)?,
                task_type: row.get(1)?,
                schedule_type: row.get(2)?,
                schedule_expr: row.get(3)?,
                next_run_at: row.get::<_, i64>(4)? as u64,
                payload: row.get(5)?,
                description: row.get(6)?,
                enabled: row.get::<_, i64>(7)? == 1,
                created_at: row.get::<_, i64>(8)? as u64,
                last_run_at: last_run.map(|r| r as u64),
                last_status: row.get(10)?,
                run_count: row.get::<_, i64>(11)? as usize,
                max_runs: max_runs.map(|m| m as usize),
                permission_policy: row.get(13)?,
            })
        })?;

        let mut tasks = Vec::new();
        for task_res in rows {
            tasks.push(task_res?);
        }
        Ok(tasks)
    }

    /// Atomically claim one scheduled occurrence for the current process.
    /// A unique `(task_id, occurrence_at)` row is the durable cross-process
    /// fence; an existing live or uncertain claim is never reclaimed here.
    pub fn claim_scheduled_task_run(
        &self,
        task_id: &str,
        occurrence_at: u64,
    ) -> Result<Option<ScheduledTaskRunRecord>> {
        let owner_id = current_process_owner_id()?;
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        for retry in 0..=20 {
            let result = (|| -> rusqlite::Result<Option<ScheduledTaskRunRecord>> {
                let transaction = conn.transaction()?;
                let task = transaction
                    .query_row(
                        "SELECT enabled, run_count, max_runs, next_run_at, revision
                         FROM scheduled_tasks WHERE id = ?1",
                        params![task_id],
                        |row| {
                            Ok((
                                row.get::<_, i64>(0)? != 0,
                                row.get::<_, i64>(1)? as usize,
                                row.get::<_, Option<i64>>(2)?.map(|value| value as usize),
                                row.get::<_, i64>(3)? as u64,
                                row.get::<_, i64>(4)? as u64,
                            ))
                        },
                    )
                    .optional()?;
                let Some((enabled, run_count, max_runs, current_occurrence, task_revision)) = task
                else {
                    transaction.commit()?;
                    return Ok(None);
                };
                if !enabled
                    || current_occurrence != occurrence_at
                    || max_runs.is_some_and(|limit| run_count >= limit)
                {
                    transaction.commit()?;
                    return Ok(None);
                }

                let now = Self::now_secs();
                let attempt = run_count.saturating_add(1);
                let run_id = format!(
                    "scheduled-{}-{}-{}",
                    std::process::id(),
                    now,
                    NEXT_SCHEDULED_RUN_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                );
                let inserted = transaction.execute(
                    "INSERT INTO scheduled_task_runs
                        (run_id, task_id, occurrence_at, task_revision, owner_id, attempt, claimed_at, status)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'claimed')
                     ON CONFLICT(task_id, occurrence_at) DO NOTHING",
                    params![
                        run_id,
                        task_id,
                        occurrence_at as i64,
                        task_revision as i64,
                        owner_id,
                        attempt as i64,
                        now as i64,
                    ],
                )?;
                let claimed = if inserted == 1 {
                    transaction
                        .query_row(
                            "SELECT run_id, task_id, occurrence_at, task_revision, owner_id, attempt, claimed_at,
                                    started_at, finished_at, status, result, transcript_ref, error,
                                    result_truncated
                             FROM scheduled_task_runs WHERE task_id = ?1 AND occurrence_at = ?2",
                            params![task_id, occurrence_at as i64],
                            scheduled_task_run_from_row,
                        )
                        .optional()?
                } else {
                    None
                };
                transaction.commit()?;
                Ok(claimed)
            })();

            match result {
                Ok(claimed) => return Ok(claimed),
                Err(error) if is_sqlite_busy(&error) && retry < 20 => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(error) => return Err(error.into()),
            }
        }
        unreachable!("scheduled run claim retry loop always returns")
    }

    /// Mark a claimed run as started and increment the task's started-attempt count once.
    pub fn mark_scheduled_task_run_started(&self, run_id: &str) -> Result<bool> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let transaction = conn.transaction()?;
        let now = Self::now_secs();
        let task_id: Option<String> = transaction
            .query_row(
                "UPDATE scheduled_task_runs AS run
                 SET status = 'running', started_at = ?1
                 WHERE run_id = ?2
                   AND status = 'claimed'
                   AND EXISTS (
                       SELECT 1 FROM scheduled_tasks AS task
                       WHERE task.id = run.task_id
                         AND task.enabled = 1
                         AND task.next_run_at = run.occurrence_at
                         AND task.revision = run.task_revision
                         AND (task.max_runs IS NULL OR task.run_count < task.max_runs)
                   )
                 RETURNING task_id",
                params![now as i64, run_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(task_id) = task_id else {
            transaction.commit()?;
            return Ok(false);
        };
        transaction.execute(
            "UPDATE scheduled_tasks SET run_count = run_count + 1 WHERE id = ?1",
            params![task_id],
        )?;
        transaction.commit()?;
        Ok(true)
    }

    /// Finish a run, persist a bounded outcome, and advance or disable its task.
    pub fn finish_scheduled_task_run(
        &self,
        run_id: &str,
        status: &str,
        result: Option<&str>,
        transcript_ref: Option<&str>,
        error: Option<&str>,
        next_run_at: Option<u64>,
    ) -> Result<bool> {
        let (result, result_truncated) = bound_scheduled_text(result);
        let (error, error_truncated) = bound_scheduled_text(error);
        let error = match error {
            Some(error) => Some(error),
            None if result_truncated || error_truncated => {
                Some("scheduled outcome was truncated".to_string())
            }
            None => None,
        };
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let transaction = conn.transaction()?;
        let now = Self::now_secs();
        let run_identity: Option<(String, u64, u64)> = transaction
            .query_row(
                "UPDATE scheduled_task_runs
                 SET status = ?1, finished_at = ?2, result = ?3, transcript_ref = ?4,
                     error = ?5, result_truncated = ?6
                 WHERE run_id = ?7 AND status IN ('claimed', 'running')
                 RETURNING task_id, occurrence_at, task_revision",
                params![
                    status,
                    now as i64,
                    result,
                    transcript_ref,
                    error,
                    if result_truncated || error_truncated {
                        1
                    } else {
                        0
                    },
                    run_id,
                ],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get::<_, i64>(1)? as u64,
                        row.get::<_, i64>(2)? as u64,
                    ))
                },
            )
            .optional()?;
        let Some((task_id, occurrence_at, task_revision)) = run_identity else {
            transaction.commit()?;
            return Ok(false);
        };

        let task_state: Option<(bool, u64, u64, usize, Option<usize>)> = transaction
            .query_row(
                "SELECT enabled, next_run_at, revision, run_count, max_runs
                 FROM scheduled_tasks WHERE id = ?1",
                params![task_id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)? != 0,
                        row.get::<_, i64>(1)? as u64,
                        row.get::<_, i64>(2)? as u64,
                        row.get::<_, i64>(3)? as usize,
                        row.get::<_, Option<i64>>(4)?.map(|value| value as usize),
                    ))
                },
            )
            .optional()?;
        let Some((enabled, current_occurrence, current_revision, run_count, max_runs)) = task_state
        else {
            transaction.commit()?;
            return Ok(true);
        };
        let admitted_task =
            enabled && current_occurrence == occurrence_at && current_revision == task_revision;
        let max_runs_reached = max_runs.is_some_and(|limit| run_count >= limit);
        let terminal = next_run_at.is_none() || status == "needs-review" || max_runs_reached;
        if !enabled {
            transaction.execute(
                "UPDATE scheduled_tasks SET last_run_at = ?1, last_status = ?3
                 WHERE id = ?2 AND last_status = 'cancellation-requested'",
                params![now as i64, task_id, status],
            )?;
        } else if admitted_task && terminal {
            transaction.execute(
                "UPDATE scheduled_tasks
                 SET last_run_at = ?1, last_status = ?2, enabled = 0,
                     revision = revision + 1
                 WHERE id = ?3",
                params![now as i64, status, task_id],
            )?;
        } else if admitted_task {
            transaction.execute(
                "UPDATE scheduled_tasks
                 SET last_run_at = ?1, last_status = ?2, next_run_at = ?3,
                     revision = revision + 1
                 WHERE id = ?4 AND enabled = 1 AND next_run_at = ?5 AND revision = ?6",
                params![
                    now as i64,
                    status,
                    next_run_at.map(|value| value as i64),
                    task_id,
                    occurrence_at as i64,
                    task_revision as i64,
                ],
            )?;
        }
        transaction.execute(
            "DELETE FROM scheduled_task_runs
             WHERE task_id = ?1
               AND status NOT IN ('claimed', 'running')
               AND run_id NOT IN (
                   SELECT run_id FROM scheduled_task_runs
                   WHERE task_id = ?1
                   ORDER BY occurrence_at DESC, claimed_at DESC
                   LIMIT ?2
               )",
            params![task_id, MAX_SCHEDULED_RUN_HISTORY as i64],
        )?;
        transaction.commit()?;
        Ok(true)
    }

    /// List durable runs in occurrence order for task history/reopen flows.
    pub fn list_scheduled_task_runs(&self, task_id: &str) -> Result<Vec<ScheduledTaskRunRecord>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let mut statement = conn.prepare(
            "SELECT run_id, task_id, occurrence_at, task_revision, owner_id, attempt, claimed_at,
                    started_at, finished_at, status, result, transcript_ref, error,
                    result_truncated
             FROM (
                 SELECT run_id, task_id, occurrence_at, task_revision, owner_id, attempt, claimed_at,
                        started_at, finished_at, status, result, transcript_ref, error,
                        result_truncated
                 FROM scheduled_task_runs
                 WHERE task_id = ?1
                 ORDER BY occurrence_at DESC, claimed_at DESC, run_id DESC
                 LIMIT ?2
             ) AS recent_runs
             ORDER BY occurrence_at ASC, claimed_at ASC, run_id ASC",
        )?;
        let rows = statement.query_map(
            params![task_id, MAX_SCHEDULED_RUN_HISTORY as i64],
            scheduled_task_run_from_row,
        )?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// Return the latest durable outcome for one scheduled task.
    pub fn get_latest_scheduled_task_run(
        &self,
        task_id: &str,
    ) -> Result<Option<ScheduledTaskRunRecord>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        conn.query_row(
            "SELECT run_id, task_id, occurrence_at, task_revision, owner_id, attempt, claimed_at,
                    started_at, finished_at, status, result, transcript_ref, error,
                    result_truncated
             FROM scheduled_task_runs WHERE task_id = ?1
             ORDER BY occurrence_at DESC, claimed_at DESC LIMIT 1",
            params![task_id],
            scheduled_task_run_from_row,
        )
        .optional()
        .map_err(Into::into)
    }

    /// Convert only runs whose process instance is positively dead to needs-review.
    pub fn recover_interrupted_scheduled_task_runs(&self) -> Result<usize> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let mut statement = conn.prepare(
            "SELECT run_id, task_id, owner_id FROM scheduled_task_runs
             WHERE status IN ('claimed', 'running')",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(statement);

        let query_failed = {
            #[cfg(any(test, feature = "test-helpers"))]
            {
                self.take_process_instance_query_failure()
            }
            #[cfg(not(any(test, feature = "test-helpers")))]
            {
                false
            }
        };
        let mut changed = 0;
        for (run_id, task_id, owner_id) in rows {
            if process_instance_state(&owner_id, query_failed) != ProcessInstanceState::Dead {
                continue;
            }
            let now = Self::now_secs();
            let transaction = conn
                .unchecked_transaction()
                .context("failed to begin scheduled-run recovery transaction")?;
            let updated = transaction.execute(
                "UPDATE scheduled_task_runs
                 SET status = 'needs-review', finished_at = ?1,
                     error = 'scheduled owner died before the external effect was confirmed'
                 WHERE run_id = ?2 AND status IN ('claimed', 'running')",
                params![now as i64, run_id],
            )?;
            if updated == 1 {
                transaction.execute(
                    "UPDATE scheduled_tasks SET last_run_at = ?1, last_status = 'needs-review', enabled = 0
                     WHERE id = ?2",
                    params![now as i64, task_id],
                )?;
                transaction.commit()?;
                changed += 1;
            } else {
                transaction.rollback()?;
            }
        }
        Ok(changed)
    }

    /// Record a task execution run, updating status, count, and scheduling the next occurrence.
    pub fn update_task_run(&self, id: &str, next_run_at: Option<u64>, status: &str) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let now = Self::now_secs();
        if let Some(next) = next_run_at {
            conn.execute(
                "UPDATE scheduled_tasks
                 SET last_run_at = ?1, last_status = ?2, run_count = run_count + 1, next_run_at = ?3
                 WHERE id = ?4",
                params![now as i64, status, next as i64, id],
            )?;
        } else {
            // Task has finished its lifecycle (one-shot or max runs reached) -> disable it
            conn.execute(
                "UPDATE scheduled_tasks
                 SET last_run_at = ?1, last_status = ?2, run_count = run_count + 1, enabled = 0
                 WHERE id = ?3",
                params![now as i64, status, id],
            )?;
        }

        Ok(())
    }

    /// Postpone a task instance to a new next_run_at timestamp without incrementing run_count.
    pub fn postpone_task(&self, id: &str, next_run_at: u64, reason: &str) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        conn.execute(
            "UPDATE scheduled_tasks
             SET last_status = ?1, next_run_at = ?2, revision = revision + 1
             WHERE id = ?3",
            params![reason, next_run_at as i64, id],
        )?;

        conn.execute(
            "UPDATE scheduled_task_runs
             SET status = 'cancelled', finished_at = ?1,
                 error = 'scheduled occurrence postponed before effect admission'
             WHERE task_id = ?2 AND status = 'claimed'",
            params![Self::now_secs() as i64, id],
        )?;

        Ok(())
    }

    /// Enable or disable a scheduled task.
    pub fn set_task_enabled(&self, id: &str, enabled: bool) -> Result<bool> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let transaction = conn.transaction()?;
        let now = Self::now_secs();
        let rows = if enabled {
            transaction.execute(
                "UPDATE scheduled_tasks
                 SET enabled = 1,
                     next_run_at = CASE
                         WHEN EXISTS (
                             SELECT 1 FROM scheduled_task_runs
                             WHERE task_id = scheduled_tasks.id AND status = 'cancelled'
                         ) THEN MAX(next_run_at, ?1)
                         ELSE next_run_at
                     END,
                     revision = revision + 1
                 WHERE id = ?2",
                params![now as i64, id],
            )?
        } else {
            let changed = transaction.execute(
                "UPDATE scheduled_tasks
                 SET enabled = 0, last_status = 'paused', revision = revision + 1
                 WHERE id = ?1",
                params![id],
            )?;
            transaction.execute(
                "UPDATE scheduled_task_runs
                 SET status = 'cancelled', finished_at = ?1,
                     error = 'scheduled task paused before effect admission'
                 WHERE task_id = ?2 AND status = 'claimed'",
                params![now as i64, id],
            )?;
            changed
        };
        transaction.commit()?;

        Ok(rows > 0)
    }

    /// Cancel a task while retaining its durable run history. Claimed work
    /// that has not entered its effect is cancelled; running work remains
    /// finishable so its outcome is not silently discarded.
    pub fn cancel_scheduled_task(&self, id: &str) -> Result<bool> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let transaction = conn.transaction()?;
        let now = Self::now_secs();
        let changed = transaction.execute(
            "UPDATE scheduled_tasks
             SET enabled = 0, last_status = 'cancelled', revision = revision + 1
             WHERE id = ?1",
            params![id],
        )?;
        if changed == 1 {
            transaction.execute(
                "UPDATE scheduled_task_runs
                 SET status = 'cancelled', finished_at = ?1,
                     error = 'scheduled task cancelled before effect admission'
                 WHERE task_id = ?2 AND status = 'claimed'",
                params![now as i64, id],
            )?;
        }
        transaction.commit()?;
        Ok(changed > 0)
    }

    /// Request cancellation while preserving an active run until its owner
    /// confirms process cleanup and persists the terminal outcome.
    pub fn request_cancel_scheduled_task(&self, id: &str) -> Result<bool> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let transaction = conn.transaction()?;
        let now = Self::now_secs();
        let changed = transaction.execute(
            "UPDATE scheduled_tasks
             SET enabled = 0, last_status = 'cancellation-requested', revision = revision + 1
             WHERE id = ?1",
            params![id],
        )?;
        if changed == 1 {
            transaction.execute(
                "UPDATE scheduled_task_runs
                 SET status = 'cancelled', finished_at = ?1,
                     error = 'scheduled task cancelled before effect admission'
                 WHERE task_id = ?2 AND status = 'claimed'",
                params![now as i64, id],
            )?;

            transaction.execute(
                "UPDATE scheduled_task_runs
                 SET cancel_requested_at = COALESCE(cancel_requested_at, ?1)
                 WHERE task_id = ?2 AND status = 'running'",
                params![now as i64, id],
            )?;

            let has_running_run: bool = transaction.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM scheduled_task_runs
                    WHERE task_id = ?1 AND status = 'running'
                 )",
                params![id],
                |row| row.get::<_, i64>(0).map(|value| value != 0),
            )?;
            if !has_running_run {
                transaction.execute(
                    "UPDATE scheduled_tasks SET last_status = 'cancelled'
                     WHERE id = ?1 AND last_status = 'cancellation-requested'",
                    params![id],
                )?;
            }
        }
        transaction.commit()?;
        Ok(changed > 0)
    }

    /// Check cancellation intent for exactly one durable run.
    pub fn is_scheduled_task_run_cancel_requested(
        &self,
        run_id: &str,
        owner_id: &str,
        task_revision: u64,
    ) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let requested = conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM scheduled_task_runs
                WHERE run_id = ?1 AND owner_id = ?2 AND task_revision = ?3
                  AND cancel_requested_at IS NOT NULL
             )",
            params![run_id, owner_id, task_revision as i64],
            |row| row.get::<_, i64>(0).map(|value| value != 0),
        )?;
        Ok(requested)
    }

    /// Delete a scheduled task by ID. Returns true if a task was deleted.
    pub fn delete_scheduled_task(&self, id: &str) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let rows = conn.execute("DELETE FROM scheduled_tasks WHERE id = ?1", params![id])?;

        Ok(rows > 0)
    }

    // ==========================================
    // Storage Metrics & Data Portability (M8)
    // ==========================================

    /// Retrieve live database storage metrics across all tables.
    pub fn get_storage_stats(&self) -> Result<StorageStats> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let document_count = count_rows(&conn, "SELECT COUNT(*) FROM documents")?;
        let chunk_count = count_rows(&conn, "SELECT COUNT(*) FROM chunks")?;
        let session_count = count_rows(&conn, "SELECT COUNT(*) FROM sessions")?;
        let message_count = count_rows(&conn, "SELECT COUNT(*) FROM messages")?;
        let summary_count = count_rows(&conn, "SELECT COUNT(*) FROM summaries")?;
        let trust_domain_count = count_rows(&conn, "SELECT COUNT(*) FROM source_trust")?;
        let scheduled_task_count = count_rows(&conn, "SELECT COUNT(*) FROM scheduled_tasks")?;
        let memory_count = count_rows(
            &conn,
            "SELECT COUNT(*) FROM explicit_memories WHERE state != 'forgotten'",
        )?;

        let page_count: i64 = conn.query_row("PRAGMA page_count", [], |r| r.get(0))?;
        let page_size: i64 = conn.query_row("PRAGMA page_size", [], |r| r.get(0))?;
        let database_size_bytes = (page_count * page_size).max(0) as u64;

        Ok(StorageStats {
            document_count: document_count as usize,
            chunk_count: chunk_count as usize,
            session_count: session_count as usize,
            message_count: message_count as usize,
            summary_count: summary_count as usize,
            trust_domain_count: trust_domain_count as usize,
            scheduled_task_count: scheduled_task_count as usize,
            memory_count: memory_count as usize,
            database_size_bytes,
        })
    }

    /// Export a single conversation session as formatted GitHub-Flavored Markdown.
    pub fn export_session_markdown(&self, session_id: &str) -> Result<String> {
        let session = self
            .get_session(session_id)?
            .ok_or_else(|| anyhow::anyhow!("Session '{}' not found", session_id))?;

        let messages = self.get_branch_messages(session_id, None)?;
        let summaries = self.get_summaries(session_id, None)?;

        let mut md = String::new();
        md.push_str(&format!("# Conversation Log: {}\n\n", session.title));
        md.push_str(&format!(
            "- **Session ID:** `{}`\n- **Created:** {}\n- **Messages:** {}\n\n---\n\n",
            session.id,
            session.created_at,
            messages.len()
        ));

        if !summaries.is_empty() {
            md.push_str("## Consolidated Memory Summaries\n\n");
            for s in &summaries {
                let lvl = if s.level == 2 {
                    "Executive Synopsis"
                } else {
                    "Block Summary"
                };
                md.push_str(&format!(
                    "> **Level {} ({})** ({} tokens; method: {}; degraded: {}):\n>\n",
                    s.level, lvl, s.token_count, s.method, s.degraded
                ));
                for line in s.summary_text.lines() {
                    md.push_str(&format!("> {}\n", line));
                }
                md.push('\n');
            }
            md.push_str("---\n\n## Conversation Transcript\n\n");
        }

        for msg in &messages {
            let role_name = match msg.role.as_str() {
                "user" => "👤 User",
                "assistant" => "🤖 Piertanova",
                "tool" => "🔧 Tool Output",
                "system" => "⚙️ System",
                _ => &msg.role,
            };

            md.push_str(&format!("### {}\n\n", role_name));

            if let Some(ref content) = msg.content {
                md.push_str(content);
                md.push_str("\n\n");
            }

            if let Some(ref tool_calls) = msg.tool_calls_json {
                md.push_str(
                    "<details>\n<summary><b>🛠️ Tool Invocations</b></summary>\n\n```json\n",
                );
                md.push_str(tool_calls);
                md.push_str("\n```\n</details>\n\n");
            }

            if msg.role == "tool" {
                if let Some(ref name) = msg.name {
                    md.push_str(&format!("*Tool Name: `{}`*\n\n", name));
                }
            }

            md.push_str("---\n\n");
        }

        Ok(md)
    }

    /// Export a single conversation session as JSON.
    pub fn export_session_json(&self, session_id: &str) -> Result<String> {
        let session = self
            .get_session(session_id)?
            .ok_or_else(|| anyhow::anyhow!("Session '{}' not found", session_id))?;

        let messages = self.get_session_messages(session_id)?;
        let summaries = self.get_summaries(session_id, None)?;

        let payload = serde_json::json!({
            "session": session,
            "messages": messages,
            "summaries": summaries,
            "exported_at": Self::now_secs(),
        });

        serde_json::to_string_pretty(&payload).context("Failed to serialize session export JSON")
    }

    /// Clear all conversation sessions, messages, and summaries.
    pub fn clear_session_history(&self) -> Result<()> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        reject_pending_conversation_candidates(&transaction, None)?;
        transaction.execute_batch(
            "DELETE FROM summaries;
             DELETE FROM messages;
             DELETE FROM sessions;",
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Reset source trust scores to curated authoritative seeds.
    pub fn reset_trust_scores_to_curated(&self) -> Result<usize> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let tx = conn.transaction()?;
        tx.execute("DELETE FROM source_trust", [])?;
        tx.execute("DELETE FROM domain_preferences", [])?;

        let seeds = crate::trust::seeds::get_curated_seed_domains();
        let count = seeds.len();

        {
            let mut stmt = tx.prepare(
                "INSERT INTO source_trust (domain, trust_score, total_ratings) VALUES (?1, ?2, ?3)",
            )?;
            for (domain, score, ratings) in seeds {
                stmt.execute(params![domain, score, ratings])?;
            }
        }

        tx.commit()?;
        Ok(count)
    }
}

fn reject_pending_conversation_candidates(
    transaction: &Transaction<'_>,
    source_session_id: Option<&str>,
) -> Result<usize> {
    let pending = if let Some(session_id) = source_session_id {
        let mut statement = transaction.prepare(
            "SELECT id, revision FROM explicit_memories
             WHERE provenance = 'conversation' AND state = 'candidate'
               AND (source_session_id = ?1 OR source_message_id IN (
                   SELECT id FROM messages WHERE session_id = ?1
               ))",
        )?;
        let rows = statement
            .query_map([session_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    } else {
        let mut statement = transaction.prepare(
            "SELECT id, revision FROM explicit_memories
             WHERE provenance = 'conversation' AND state = 'candidate'",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };

    let now = MetadataStore::now_secs();
    for (id, previous_revision) in &pending {
        let revision = previous_revision
            .checked_add(1)
            .context("explicit memory revision overflow while scrubbing deleted conversation")?;
        let revision_sql = i64::try_from(revision)
            .context("explicit memory revision exceeds SQLite integer range")?;
        let changed = transaction.execute(
            "UPDATE explicit_memories
             SET memory_key = NULL, content = NULL, state = 'rejected',
                 source_session_id = NULL, source_message_id = NULL,
                 revision = ?1, updated_at = ?2
             WHERE id = ?3 AND state = 'candidate' AND provenance = 'conversation'",
            params![revision_sql, now as i64, id],
        )?;
        if changed != 1 {
            anyhow::bail!("pending conversation memory changed during deletion scrub");
        }
        transaction.execute(
            "INSERT INTO explicit_memory_revisions (memory_id, revision, changed_at, change_kind)
             VALUES (?1, ?2, ?3, 'updated')",
            params![id, revision_sql, now as i64],
        )?;
    }
    Ok(pending.len())
}

fn count_rows(conn: &Connection, query: &str) -> Result<i64> {
    conn.query_row(query, [], |row| row.get(0))
        .context("failed to read SQLite storage count")
}

fn escape_like_pattern(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Puts the database in WAL mode. The switch does not wait on the busy
/// timeout when another connection holds the file, so it is retried for up
/// to the same five seconds.
fn enable_wal_with_retry(conn: &Connection) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match conn.query_row("PRAGMA journal_mode = WAL", [], |row| {
            row.get::<_, String>(0)
        }) {
            Ok(_) => return Ok(()),
            Err(rusqlite::Error::SqliteFailure(error, _))
                if error.code == rusqlite::ErrorCode::DatabaseBusy && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => return Err(error).context("Failed to enable SQLite WAL mode"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        windows
    ))]
    #[test]
    fn process_start_marker_identifies_live_and_exited_processes() {
        let own = process_start_marker(std::process::id());
        assert!(matches!(own, ProcessStartQuery::Running(_)), "{own:?}");
        assert_eq!(own, process_start_marker(std::process::id()));
        let owner = current_process_owner_id().expect("current process identity");
        assert_eq!(
            process_instance_state(&owner, false),
            ProcessInstanceState::Alive
        );

        let mut child = if cfg!(windows) {
            std::process::Command::new("cmd")
                .args(["/C", "exit 0"])
                .spawn()
        } else {
            std::process::Command::new("true").spawn()
        }
        .expect("spawn short-lived child");
        let child_pid = child.id();
        let child_marker = process_start_marker(child_pid);
        child.wait().expect("reap child");
        if let ProcessStartQuery::Running(start) = child_marker {
            let stale_owner = format!("{child_pid}:{start}");
            assert_eq!(
                process_instance_state(&stale_owner, false),
                ProcessInstanceState::Dead
            );
        }
        assert_eq!(process_start_marker(child_pid), ProcessStartQuery::Absent);
    }

    fn scheduled_test_task(id: &str, max_runs: Option<usize>) -> ScheduledTaskRecord {
        ScheduledTaskRecord {
            id: id.to_string(),
            task_type: "system_command".to_string(),
            schedule_type: "interval".to_string(),
            schedule_expr: "60".to_string(),
            next_run_at: 100,
            payload: "would mutate the host if executed".to_string(),
            description: "S02 durable run test".to_string(),
            enabled: true,
            created_at: 1,
            last_run_at: None,
            last_status: None,
            run_count: 0,
            max_runs,
            permission_policy: "exact_system_command".to_string(),
        }
    }

    fn scheduled_test_db(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "piertanova-s02-memory-{}-{}-{}",
            name,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("metadata.db");
        (root, path)
    }

    #[test]
    fn profile_admission_rejects_independent_owners_and_serializes_promoters() {
        let (root, path) = scheduled_test_db("profile-admission");
        let first = MetadataStore::open(&path).unwrap();
        let second = MetadataStore::open(&path).unwrap();
        let gate = Arc::new(Barrier::new(3));

        let (first_promoted, second_promoted) = std::thread::scope(|scope| {
            let first_gate = gate.clone();
            let first_store = &first;
            let first = scope.spawn(move || {
                first_gate.wait();
                first_store
                    .try_exclusive_profile_admission()
                    .map(|guard| guard.is_some())
            });
            let second_gate = gate.clone();
            let second_store = &second;
            let second = scope.spawn(move || {
                second_gate.wait();
                second_store
                    .try_exclusive_profile_admission()
                    .map(|guard| guard.is_some())
            });
            gate.wait();
            (first.join().unwrap(), second.join().unwrap())
        });
        assert!(!matches!(first_promoted, Ok(true)));
        assert!(!matches!(second_promoted, Ok(true)));

        drop(second);
        let guard = first
            .try_exclusive_profile_admission()
            .unwrap()
            .expect("the sole remaining owner can promote");
        drop(guard);
        drop(first);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn profile_admission_child_process_owner_blocks_restore_promotion() {
        const DATABASE_ENV: &str = "PIERTANOVA_PROFILE_LOCK_CHILD_DATABASE";
        const READY_ENV: &str = "PIERTANOVA_PROFILE_LOCK_CHILD_READY";
        const RELEASE_ENV: &str = "PIERTANOVA_PROFILE_LOCK_CHILD_RELEASE";

        if let (Ok(database), Ok(ready), Ok(release)) = (
            std::env::var(DATABASE_ENV),
            std::env::var(READY_ENV),
            std::env::var(RELEASE_ENV),
        ) {
            let store = MetadataStore::open(Path::new(&database)).unwrap();
            fs::write(&ready, b"ready").unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            while !Path::new(&release).exists() {
                assert!(
                    Instant::now() < deadline,
                    "parent did not release child owner"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            drop(store);
            return;
        }

        let (root, database) = scheduled_test_db("profile-admission-child");
        let ready = root.join("child.ready");
        let release = root.join("child.release");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("metadata::tests::profile_admission_child_process_owner_blocks_restore_promotion")
            .arg("--nocapture")
            .env(DATABASE_ENV, &database)
            .env(READY_ENV, &ready)
            .env(RELEASE_ENV, &release)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready.exists() {
            if let Some(status) = child.try_wait().unwrap() {
                panic!("profile-lock child exited before acquiring its store: {status}");
            }
            if Instant::now() >= deadline {
                let _ = fs::write(&release, b"release");
                let _ = child.wait();
                panic!("profile-lock child did not acquire its store in time");
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        let owner = MetadataStore::open(&database).unwrap();
        let blocked = owner.try_exclusive_profile_admission();
        fs::write(&release, b"release").unwrap();
        let child_status = child.wait().unwrap();
        assert!(
            child_status.success(),
            "profile-lock child failed: {child_status}"
        );
        assert!(
            blocked.is_err(),
            "a live child process must block restore admission"
        );

        let guard = owner
            .try_exclusive_profile_admission()
            .unwrap()
            .expect("promotion should succeed after the child owner exits");
        drop(guard);
        drop(owner);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn profile_admission_clones_do_not_block_their_shared_owner() {
        let (root, path) = scheduled_test_db("profile-admission-clone");
        let store = MetadataStore::open(&path).unwrap();
        let runtime_policy_clone = store.clone();
        let guard = runtime_policy_clone
            .try_exclusive_profile_admission()
            .unwrap()
            .expect("a clone shares the existing OS lock handle");
        drop(guard);
        drop(runtime_policy_clone);
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn profile_admission_shared_reacquire_failure_is_read_only_and_recoverable() {
        let (root, path) = scheduled_test_db("profile-admission-reacquire");
        let store = MetadataStore::open(&path).unwrap();
        store.fail_next_profile_admission_reacquire_for_test();
        let mut guard = store
            .try_exclusive_profile_admission()
            .unwrap()
            .expect("file-backed store has profile admission");
        let error = guard
            .finish()
            .expect_err("injected reacquisition failure must be reported");
        assert!(error.to_string().contains("admission was lost"));
        let query_only = store
            .conn
            .lock()
            .unwrap()
            .query_row("PRAGMA query_only", [], |row| row.get::<_, i64>(0))
            .unwrap();
        assert_eq!(query_only, 1, "the lost owner must remain fail-closed");

        let mut recovered = store
            .try_exclusive_profile_admission()
            .unwrap()
            .expect("a later attempt should reacquire shared ownership before promotion");
        recovered.finish().unwrap();
        let query_only = store
            .conn
            .lock()
            .unwrap()
            .query_row("PRAGMA query_only", [], |row| row.get::<_, i64>(0))
            .unwrap();
        assert_eq!(query_only, 0);
        drop(recovered);
        drop(guard);
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_query_only_transition_replaces_connection_with_read_only_database() {
        let (root, path) = scheduled_test_db("profile-admission-read-only");
        let store = MetadataStore::open(&path).unwrap();
        store.fail_next_profile_query_only_enable_for_test();
        let mut guard = store
            .try_exclusive_profile_admission()
            .unwrap()
            .expect("file-backed store has profile admission");
        let error = guard
            .finish()
            .expect_err("read-only fallback must surface uncertain runtime refresh");
        assert!(error.to_string().contains("read-only"));
        assert_eq!(
            *store
                .profile_admission
                .as_ref()
                .unwrap()
                .mode
                .lock()
                .unwrap(),
            ProfileAdmissionMode::SharedReadOnly
        );
        assert!(store
            .create_session("must-not-write", None, "must remain blocked")
            .is_err());
        let reopened = MetadataStore::open(&path).unwrap();
        assert!(reopened.get_session("must-not-write").unwrap().is_none());
        drop(reopened);
        drop(guard);
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_read_only_fallback_quarantines_all_sql_until_recovery() {
        let (root, path) = scheduled_test_db("profile-admission-fail-closed");
        let store = MetadataStore::open(&path).unwrap();
        store.fail_next_profile_query_only_enable_for_test();
        store.fail_next_profile_read_only_fallback_for_test();
        let mut guard = store
            .try_exclusive_profile_admission()
            .unwrap()
            .expect("file-backed store has profile admission");
        let error = guard
            .finish()
            .expect_err("failed query-only and read-only fallback must be surfaced");
        assert!(error.to_string().contains("read-only fallback failed"));
        assert_eq!(
            *store
                .profile_admission
                .as_ref()
                .unwrap()
                .mode
                .lock()
                .unwrap(),
            ProfileAdmissionMode::Exclusive,
            "do not release profile admission when the owner cannot establish read-only mode"
        );
        assert!(store
            .create_session("must-not-write", None, "must remain blocked")
            .is_err());
        assert!(store.list_sessions().is_err());
        drop(guard);
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn profile_open_lock_wait_is_bounded() {
        let (root, path) = scheduled_test_db("profile-admission-bounded");
        let (_, lock_path) = profile_admission_paths(&path).unwrap();
        let owner = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        fs2::FileExt::lock_exclusive(&owner).unwrap();
        let contender = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        let started = Instant::now();
        let error = ProfileAdmissionLock::acquire_shared_bounded(
            &contender,
            &lock_path,
            Duration::from_millis(30),
        )
        .expect_err("an exclusive owner must bound shared acquisition");
        assert!(error.to_string().contains("undergoing restore"));
        assert!(started.elapsed() < Duration::from_secs(1));
        fs2::FileExt::unlock(&owner).unwrap();
        drop(contender);
        drop(owner);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn scheduled_run_claim_result_and_latest_bound_survive_reopen() {
        let (root, path) = scheduled_test_db("reopen");
        let store = MetadataStore::open(&path).unwrap();
        store
            .add_scheduled_task(&scheduled_test_task("durable", Some(1)))
            .unwrap();

        let claim = store
            .claim_scheduled_task_run("durable", 100)
            .unwrap()
            .expect("one owner claims the occurrence");
        assert!(!claim.run_id.is_empty());
        assert_eq!(claim.occurrence_at, 100);
        assert_eq!(claim.status, "claimed");
        assert!(store
            .mark_scheduled_task_run_started(&claim.run_id)
            .unwrap());

        let oversized_result = "result-".to_string() + &"x".repeat(MAX_SCHEDULED_RESULT_BYTES);
        assert!(store
            .finish_scheduled_task_run(
                &claim.run_id,
                "success",
                Some(&oversized_result),
                Some("session:durable/run:1"),
                None,
                None,
            )
            .unwrap());
        drop(store);

        let reopened = MetadataStore::open(&path).unwrap();
        let runs = reopened.list_scheduled_task_runs("durable").unwrap();
        assert_eq!(runs.len(), 1);
        let run = reopened
            .get_latest_scheduled_task_run("durable")
            .unwrap()
            .unwrap();
        assert_eq!(run.run_id, claim.run_id);
        assert_eq!(run.status, "success");
        assert_eq!(run.transcript_ref.as_deref(), Some("session:durable/run:1"));
        assert!(run.result_truncated);
        assert!(run.result.as_deref().unwrap().contains("truncated"));
        assert!(run.claimed_at <= run.started_at.unwrap());
        assert!(run.started_at.unwrap() <= run.finished_at.unwrap());

        let task = reopened.get_scheduled_task("durable").unwrap().unwrap();
        assert_eq!(task.run_count, 1);
        assert!(!task.enabled);
        assert_eq!(task.last_status.as_deref(), Some("success"));
        drop(reopened);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn independent_owners_claim_once_and_dead_claim_becomes_needs_review() {
        let (root, path) = scheduled_test_db("claim");
        let store = MetadataStore::open(&path).unwrap();
        store
            .add_scheduled_task(&scheduled_test_task("claimed", None))
            .unwrap();
        drop(store);

        let first = MetadataStore::open(&path).unwrap();
        let second = MetadataStore::open(&path).unwrap();
        let (left, right) = std::thread::scope(|scope| {
            let left = scope.spawn(|| first.claim_scheduled_task_run("claimed", 100));
            let right = scope.spawn(|| second.claim_scheduled_task_run("claimed", 100));
            (
                left.join().unwrap().unwrap(),
                right.join().unwrap().unwrap(),
            )
        });
        assert_eq!(
            usize::from(left.is_some()) + usize::from(right.is_some()),
            1
        );
        let run_id = left
            .or(right)
            .expect("exactly one scheduler owns the occurrence")
            .run_id;

        let recovered = MetadataStore::open(&path).unwrap();
        {
            let conn = recovered.conn.lock().unwrap();
            conn.execute(
                "UPDATE scheduled_task_runs SET owner_id = '4294967294:1', status = 'running', started_at = 101 WHERE run_id = ?1",
                params![run_id],
            )
            .unwrap();
        }
        assert_eq!(
            recovered.recover_interrupted_scheduled_task_runs().unwrap(),
            1
        );
        let run = recovered
            .get_latest_scheduled_task_run("claimed")
            .unwrap()
            .unwrap();
        assert_eq!(run.status, "needs-review");
        assert!(run.finished_at.is_some());
        assert!(run.error.as_deref().unwrap().contains("owner"));
        let task = recovered.get_scheduled_task("claimed").unwrap().unwrap();
        assert!(!task.enabled);
        assert_eq!(task.last_status.as_deref(), Some("needs-review"));
        drop(recovered);
        drop(first);
        drop(second);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn scheduled_run_schema_migration_preserves_legacy_task_rows() {
        let (root, path) = scheduled_test_db("migration");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            r#"CREATE TABLE scheduled_tasks (
                id TEXT PRIMARY KEY,
                task_type TEXT NOT NULL,
                schedule_type TEXT NOT NULL,
                schedule_expr TEXT NOT NULL,
                next_run_at INTEGER NOT NULL,
                payload TEXT NOT NULL,
                description TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                created_at INTEGER NOT NULL,
                last_run_at INTEGER,
                last_status TEXT,
                run_count INTEGER NOT NULL DEFAULT 0,
                max_runs INTEGER
            );
            INSERT INTO scheduled_tasks
                (id, task_type, schedule_type, schedule_expr, next_run_at, payload, description, enabled, created_at, run_count)
            VALUES
                ('legacy', 'reminder', 'once', '14:00', 100, 'remember', 'legacy reminder', 1, 5, 0),
                ('legacy-command', 'system_command', 'once', '14:00', 100, 'echo legacy', 'legacy command', 1, 5, 0),
                ('legacy-unknown', 'old_task_type', 'once', '14:00', 100, 'payload', 'unknown task', 1, 5, 0);
            CREATE TABLE scheduled_task_runs (
                run_id TEXT PRIMARY KEY,
                task_id TEXT NOT NULL,
                occurrence_at INTEGER NOT NULL,
                owner_id TEXT NOT NULL,
                attempt INTEGER NOT NULL,
                claimed_at INTEGER NOT NULL,
                started_at INTEGER,
                finished_at INTEGER,
                status TEXT NOT NULL,
                result TEXT,
                transcript_ref TEXT,
                error TEXT,
                result_truncated INTEGER NOT NULL DEFAULT 0,
                UNIQUE(task_id, occurrence_at),
                FOREIGN KEY(task_id) REFERENCES scheduled_tasks(id) ON DELETE CASCADE
            );
            INSERT INTO scheduled_task_runs
                (run_id, task_id, occurrence_at, owner_id, attempt, claimed_at, started_at, finished_at, status, result)
            VALUES ('legacy-run', 'legacy', 100, 'legacy-owner', 1, 10, 11, 12, 'success', 'legacy result');"#,
        )
        .unwrap();
        drop(conn);

        let store = MetadataStore::open(&path).unwrap();
        let task = store.get_scheduled_task("legacy").unwrap().unwrap();
        assert_eq!(task.payload, "remember");
        assert_eq!(task.permission_policy, "notify_only");
        assert_eq!(
            store
                .get_scheduled_task("legacy-command")
                .unwrap()
                .unwrap()
                .permission_policy,
            "exact_system_command"
        );
        let unknown = store.get_scheduled_task("legacy-unknown").unwrap().unwrap();
        assert!(!unknown.enabled);
        assert!(unknown
            .last_status
            .as_deref()
            .is_some_and(|status| status.contains("needs-attention")));
        let legacy_run = store
            .get_latest_scheduled_task_run("legacy")
            .unwrap()
            .expect("legacy run survives the additive scheduler schema migration");
        assert_eq!(legacy_run.run_id, "legacy-run");
        assert_eq!(legacy_run.status, "success");
        assert!(!store
            .is_scheduled_task_run_cancel_requested(
                &legacy_run.run_id,
                &legacy_run.owner_id,
                legacy_run.task_revision,
            )
            .unwrap());
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stale_occurrence_and_pause_fence_claim_and_start() {
        let store = MetadataStore::open_in_memory().unwrap();
        store
            .add_scheduled_task(&scheduled_test_task("fenced", None))
            .unwrap();

        assert!(store
            .claim_scheduled_task_run("fenced", 99)
            .unwrap()
            .is_none());

        let claim = store
            .claim_scheduled_task_run("fenced", 100)
            .unwrap()
            .expect("current occurrence is claimable");
        assert!(store.set_task_enabled("fenced", false).unwrap());
        assert!(!store
            .mark_scheduled_task_run_started(&claim.run_id)
            .unwrap());

        let run = store
            .get_latest_scheduled_task_run("fenced")
            .unwrap()
            .unwrap();
        assert_eq!(run.status, "cancelled");
        assert!(run.finished_at.is_some());
        assert!(run.error.as_deref().unwrap().contains("paused"));
    }

    #[test]
    fn cancelled_running_outcome_survives_reopen_without_rescheduling() {
        let (root, path) = scheduled_test_db("cancel-history");
        let store = MetadataStore::open(&path).unwrap();
        store
            .add_scheduled_task(&scheduled_test_task("cancelled", None))
            .unwrap();
        let claim = store
            .claim_scheduled_task_run("cancelled", 100)
            .unwrap()
            .unwrap();
        assert!(store
            .mark_scheduled_task_run_started(&claim.run_id)
            .unwrap());
        assert!(store.cancel_scheduled_task("cancelled").unwrap());
        assert!(store
            .finish_scheduled_task_run(
                &claim.run_id,
                "success",
                Some("completed after cancellation"),
                Some("session:cancelled/run:1"),
                None,
                Some(200),
            )
            .unwrap());
        drop(store);

        let reopened = MetadataStore::open(&path).unwrap();
        let run = reopened
            .get_latest_scheduled_task_run("cancelled")
            .unwrap()
            .unwrap();
        assert_eq!(run.status, "success");
        assert_eq!(run.result.as_deref(), Some("completed after cancellation"));
        assert_eq!(
            run.transcript_ref.as_deref(),
            Some("session:cancelled/run:1")
        );
        let task = reopened.get_scheduled_task("cancelled").unwrap().unwrap();
        assert!(!task.enabled);
        assert_eq!(task.next_run_at, 100);
        assert_eq!(task.last_status.as_deref(), Some("cancelled"));
        drop(reopened);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cancellation_intent_remains_fenced_to_its_run_after_replacement_claim() {
        let (root, path) = scheduled_test_db("run-cancel-fence");
        let store = MetadataStore::open(&path).unwrap();
        store
            .add_scheduled_task(&scheduled_test_task("replacement", Some(2)))
            .unwrap();
        let first = store
            .claim_scheduled_task_run("replacement", 100)
            .unwrap()
            .unwrap();
        assert!(store
            .mark_scheduled_task_run_started(&first.run_id)
            .unwrap());
        assert!(store.request_cancel_scheduled_task("replacement").unwrap());
        assert!(store
            .is_scheduled_task_run_cancel_requested(
                &first.run_id,
                &first.owner_id,
                first.task_revision,
            )
            .unwrap());
        assert!(store
            .finish_scheduled_task_run(
                &first.run_id,
                "cancelled",
                None,
                None,
                Some("process cleanup was observed"),
                None,
            )
            .unwrap());

        let mut replacement_task = store.get_scheduled_task("replacement").unwrap().unwrap();
        replacement_task.enabled = true;
        replacement_task.next_run_at = 200;
        store.add_scheduled_task(&replacement_task).unwrap();
        let second = store
            .claim_scheduled_task_run("replacement", 200)
            .unwrap()
            .expect("new occurrence gets a distinct durable owner identity");
        assert_ne!(first.run_id, second.run_id);
        assert!(store
            .mark_scheduled_task_run_started(&second.run_id)
            .unwrap());
        drop(store);

        let reopened = MetadataStore::open(&path).unwrap();
        assert!(reopened
            .is_scheduled_task_run_cancel_requested(
                &first.run_id,
                &first.owner_id,
                first.task_revision,
            )
            .unwrap());
        assert!(!reopened
            .is_scheduled_task_run_cancel_requested(
                &second.run_id,
                &second.owner_id,
                second.task_revision,
            )
            .unwrap());
        assert_eq!(
            reopened
                .get_latest_scheduled_task_run("replacement")
                .unwrap()
                .unwrap()
                .run_id,
            second.run_id
        );
        drop(reopened);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cancellation_racing_with_completed_effect_preserves_confirmed_result() {
        let (root, path) = scheduled_test_db("cancel-completion-race");
        let store = MetadataStore::open(&path).unwrap();
        store
            .add_scheduled_task(&scheduled_test_task("completion-race", Some(1)))
            .unwrap();
        let run = store
            .claim_scheduled_task_run("completion-race", 100)
            .unwrap()
            .unwrap();
        assert!(store.mark_scheduled_task_run_started(&run.run_id).unwrap());

        // The child has already reported success, but its scheduler owner has
        // not committed the durable result when the other owner requests cancel.
        assert!(store
            .request_cancel_scheduled_task("completion-race")
            .unwrap());
        assert!(store
            .finish_scheduled_task_run(
                &run.run_id,
                "success",
                Some("effect completed before cancellation cleanup began"),
                None,
                None,
                None,
            )
            .unwrap());
        drop(store);

        let reopened = MetadataStore::open(&path).unwrap();
        let outcome = reopened
            .get_latest_scheduled_task_run("completion-race")
            .unwrap()
            .unwrap();
        assert_eq!(outcome.status, "success");
        assert_eq!(
            outcome.result.as_deref(),
            Some("effect completed before cancellation cleanup began")
        );
        assert!(reopened
            .is_scheduled_task_run_cancel_requested(&run.run_id, &run.owner_id, run.task_revision,)
            .unwrap());
        let task = reopened
            .get_scheduled_task("completion-race")
            .unwrap()
            .unwrap();
        assert!(!task.enabled);
        assert_eq!(task.last_status.as_deref(), Some("success"));
        drop(reopened);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn completed_run_history_is_bounded_and_keeps_latest_outcome() {
        let store = MetadataStore::open_in_memory().unwrap();
        store
            .add_scheduled_task(&scheduled_test_task("retained", None))
            .unwrap();

        for occurrence in 100..(100 + MAX_SCHEDULED_RUN_HISTORY as u64 + 5) {
            let claim = store
                .claim_scheduled_task_run("retained", occurrence)
                .unwrap()
                .expect("each current occurrence is claimable");
            assert!(store
                .mark_scheduled_task_run_started(&claim.run_id)
                .unwrap());
            assert!(store
                .finish_scheduled_task_run(
                    &claim.run_id,
                    "success",
                    Some(&format!("outcome-{occurrence}")),
                    None,
                    None,
                    Some(occurrence + 1),
                )
                .unwrap());
            store
                .postpone_task("retained", occurrence + 1, "test next occurrence")
                .unwrap();
        }

        let runs = store.list_scheduled_task_runs("retained").unwrap();
        assert!(runs.len() <= MAX_SCHEDULED_RUN_HISTORY);
        assert_eq!(
            store
                .get_latest_scheduled_task_run("retained")
                .unwrap()
                .unwrap()
                .result
                .as_deref(),
            Some("outcome-204")
        );
    }

    #[test]
    fn scheduled_task_history_query_bounds_imported_rows_to_latest_in_display_order() {
        let store = MetadataStore::open_in_memory().unwrap();
        store
            .add_scheduled_task(&scheduled_test_task("imported-history", None))
            .unwrap();
        let total = MAX_SCHEDULED_RUN_HISTORY as u64 + 17;

        // Import/restore can insert rows without the normal completion-time
        // retention pass, so seed the database directly to exercise the read bound.
        {
            let conn = store.conn.lock().unwrap();
            for occurrence in 1..=total {
                conn.execute(
                    "INSERT INTO scheduled_task_runs
                        (run_id, task_id, occurrence_at, task_revision, owner_id, attempt,
                         claimed_at, started_at, finished_at, status, result)
                     VALUES (?1, 'imported-history', ?2, 0, 'import-owner', 1, ?2, ?2, ?2,
                             'success', ?3)",
                    params![
                        format!("imported-{occurrence:03}"),
                        occurrence as i64,
                        format!("result-{occurrence:03}"),
                    ],
                )
                .unwrap();
            }
        }

        let runs = store.list_scheduled_task_runs("imported-history").unwrap();
        let first_expected = total - MAX_SCHEDULED_RUN_HISTORY as u64 + 1;
        let expected_ids = (first_expected..=total)
            .map(|occurrence| format!("imported-{occurrence:03}"))
            .collect::<Vec<_>>();
        assert_eq!(runs.len(), MAX_SCHEDULED_RUN_HISTORY);
        assert_eq!(
            runs.iter()
                .map(|run| run.run_id.clone())
                .collect::<Vec<_>>(),
            expected_ids
        );
        assert!(runs
            .windows(2)
            .all(|pair| pair[0].occurrence_at < pair[1].occurrence_at));

        // The durable schema enforces one row per task occurrence. Shadow it
        // temporarily to pin the query's stable order if imported rows tie.
        {
            let conn = store.conn.lock().unwrap();
            conn.execute_batch(
                "CREATE TEMP TABLE scheduled_task_runs (
                    run_id TEXT, task_id TEXT, occurrence_at INTEGER, task_revision INTEGER,
                    owner_id TEXT, attempt INTEGER, claimed_at INTEGER, started_at INTEGER,
                    finished_at INTEGER, status TEXT, result TEXT, transcript_ref TEXT,
                    error TEXT, result_truncated INTEGER NOT NULL DEFAULT 0
                )",
            )
            .unwrap();
            for run_id in ["tie-z", "tie-a"] {
                conn.execute(
                    "INSERT INTO scheduled_task_runs
                        (run_id, task_id, occurrence_at, task_revision, owner_id, attempt,
                         claimed_at, started_at, finished_at, status)
                     VALUES (?1, 'imported-history', 500, 0, 'import-owner', 1,
                             500, 500, 500, 'success')",
                    [run_id],
                )
                .unwrap();
            }
        }
        let tied_runs = store.list_scheduled_task_runs("imported-history").unwrap();
        assert_eq!(
            tied_runs
                .iter()
                .map(|run| run.run_id.as_str())
                .collect::<Vec<_>>(),
            vec!["tie-a", "tie-z"]
        );
    }

    #[test]
    fn test_metadata_store_in_memory_crud() {
        let store = MetadataStore::open_in_memory().unwrap();

        assert_eq!(store.count_documents().unwrap(), 0);
        assert_eq!(store.count_chunks().unwrap(), 0);

        let chunks = vec![
            Chunk {
                id: "c1".to_string(),
                chunk_index: 0,
                content: "fn main() { println!(\"Hello\"); }".to_string(),
                start_line: 1,
                end_line: 1,
                token_count: 8,
            },
            Chunk {
                id: "c2".to_string(),
                chunk_index: 1,
                content: "fn helper() -> bool { true }".to_string(),
                start_line: 2,
                end_line: 2,
                token_count: 6,
            },
        ];

        let old_ids = store
            .insert_or_update_document("doc_1", "src/main.rs", "hash_abc_123", &chunks)
            .unwrap();
        assert!(old_ids.is_empty());

        assert_eq!(store.count_documents().unwrap(), 1);
        assert_eq!(store.count_chunks().unwrap(), 2);

        // Check hash retrieval
        let hash = store.get_document_hash("src/main.rs").unwrap();
        assert_eq!(hash.as_deref(), Some("hash_abc_123"));

        // Hydrate chunk
        let chunk_meta = store.get_chunk("c1").unwrap().unwrap();
        assert_eq!(chunk_meta.doc_path, "src/main.rs");
        assert_eq!(chunk_meta.start_line, 1);
        assert_eq!(chunk_meta.content, "fn main() { println!(\"Hello\"); }");

        // Hydrate multiple chunks
        let hydrated = store
            .get_chunks_by_ids(&["c1".to_string(), "c2".to_string()])
            .unwrap();
        assert_eq!(hydrated.len(), 2);
        assert_eq!(hydrated[0].id, "c1");
        assert_eq!(hydrated[1].id, "c2");

        // Delete document
        let deleted_ids = store.delete_document_by_path("src/main.rs").unwrap();
        assert_eq!(deleted_ids.len(), 2);
        assert_eq!(store.count_documents().unwrap(), 0);
        assert_eq!(store.count_chunks().unwrap(), 0);
    }

    #[test]
    fn list_documents_under_path_uses_literal_separator_bounded_matching() {
        let store = MetadataStore::open_in_memory().unwrap();
        for (id, path) in [
            ("root", "C:/workspace/data_a"),
            ("nested", "C:/workspace/data_a/nested/file.txt"),
            ("sibling", "C:/workspace/dataXa/file.txt"),
            ("percent", "C:/workspace/data%_literal/file.txt"),
        ] {
            store
                .insert_or_update_document(id, path, "hash", &[])
                .unwrap();
        }

        let data_a = store
            .list_documents_under_path("C:/workspace/data_a/")
            .unwrap();
        assert_eq!(
            data_a
                .iter()
                .map(|document| document.id.as_str())
                .collect::<Vec<_>>(),
            vec!["root", "nested"]
        );

        let literal_percent = store
            .list_documents_under_path("C:/workspace/data%_literal")
            .unwrap();
        assert_eq!(literal_percent.len(), 1);
        assert_eq!(literal_percent[0].id, "percent");
    }

    #[test]
    fn test_session_crud_and_summarizing_flag() {
        let store = MetadataStore::open_in_memory().unwrap();

        let s1 = store
            .create_session("sess_1", None, "First Session")
            .unwrap();
        assert_eq!(s1.id, "sess_1");
        assert_eq!(s1.title, "First Session");
        assert!(!s1.is_summarizing);

        // Toggle summarizing flag
        store.set_session_summarizing("sess_1", true).unwrap();
        let fetched = store.get_session("sess_1").unwrap().unwrap();
        assert!(fetched.is_summarizing);

        store.set_session_summarizing("sess_1", false).unwrap();
        let fetched2 = store.get_session("sess_1").unwrap().unwrap();
        assert!(!fetched2.is_summarizing);

        // Update title
        store
            .update_session_title("sess_1", "Updated Title")
            .unwrap();
        let fetched3 = store.get_session("sess_1").unwrap().unwrap();
        assert_eq!(fetched3.title, "Updated Title");

        // List sessions
        let list = store.list_sessions().unwrap();
        assert_eq!(list.len(), 1);

        // Delete session
        store.delete_session("sess_1").unwrap();
        assert!(store.get_session("sess_1").unwrap().is_none());
    }

    #[test]
    fn session_delete_rechecks_children_atomically_across_store_owners() {
        let root = std::env::temp_dir().join(format!(
            "piertanova-session-delete-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let database = root.join("db").join("sessions.sqlite");
        let deleting_owner = MetadataStore::open(&database).unwrap();
        let branching_owner = MetadataStore::open(&database).unwrap();
        deleting_owner
            .create_session("parent", None, "Parent")
            .unwrap();

        // The second database owner adds a branch after the deleting owner
        // could have performed its own list-based preflight.
        branching_owner
            .create_session("child", Some("parent"), "Child")
            .unwrap();
        let error = deleting_owner
            .delete_session("parent")
            .expect_err("a concurrently added branch must block the parent delete");
        assert!(error.to_string().contains("branched sessions"));
        assert!(deleting_owner.get_session("parent").unwrap().is_some());
        assert!(branching_owner.get_session("child").unwrap().is_some());

        branching_owner.delete_session("child").unwrap();
        deleting_owner.delete_session("parent").unwrap();
        let late_branch = branching_owner.create_session(
            "late-child",
            Some("parent"),
            "Must not outlive its parent",
        );
        assert!(late_branch.is_err());
        assert!(branching_owner.get_session("late-child").unwrap().is_none());
        let missing = deleting_owner
            .delete_session("parent")
            .expect_err("missing sessions are distinct from branch conflicts");
        assert!(missing.to_string().contains("not found"));

        drop(branching_owner);
        drop(deleting_owner);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn deleting_leaf_session_scrubs_pending_candidate_and_preserves_unrelated_memory() {
        use crate::metadata::explicit_memory::{
            MemoryCandidateCreation, MemoryFilter, MemoryProvenance, MemoryScope, MemoryState,
            NewMemory, NewMemoryCandidate,
        };

        let (root, path) = scheduled_test_db("pending-candidate-leaf-delete");
        let project_root = root.join("unrelated-project");
        std::fs::create_dir_all(&project_root).unwrap();

        let store = MetadataStore::open(&path).unwrap();
        store
            .create_session("source-session", None, "Source leaf")
            .unwrap();
        store
            .add_session_message(&MessageRecord {
                id: "source-message".to_string(),
                session_id: "source-session".to_string(),
                parent_message_id: None,
                role: "user".to_string(),
                content: Some("My favorite color is cobalt blue.".to_string()),
                name: None,
                tool_call_id: None,
                tool_calls_json: None,
                sources_json: None,
                token_count: 7,
                created_at: 1,
            })
            .unwrap();

        let unrelated_global = store
            .remember_memory(NewMemory {
                key: "answer_style".to_string(),
                text: "Use concise answers.".to_string(),
                scope: MemoryScope::Global,
                source_session_id: None,
                source_message_id: None,
                provenance: MemoryProvenance::ExplicitUser,
            })
            .unwrap();
        let project_path = project_root.to_string_lossy().into_owned();
        let unrelated_project = store
            .remember_memory(NewMemory {
                key: "project_stack".to_string(),
                text: "This project uses Rust.".to_string(),
                scope: MemoryScope::Project {
                    project_root: project_path.clone(),
                },
                source_session_id: None,
                source_message_id: None,
                provenance: MemoryProvenance::ExplicitUser,
            })
            .unwrap();
        let deleted_session_memory = store
            .remember_memory(NewMemory {
                key: "temporary_context".to_string(),
                text: "Keep this only for the source session.".to_string(),
                scope: MemoryScope::Session {
                    session_id: "source-session".to_string(),
                },
                source_session_id: None,
                source_message_id: None,
                provenance: MemoryProvenance::ExplicitUser,
            })
            .unwrap();
        store
            .save_summary(&SummaryRecord {
                id: "source-summary".to_string(),
                session_id: "source-session".to_string(),
                level: 1,
                start_message_id: None,
                end_message_id: None,
                summary_text: "A source session summary.".to_string(),
                token_count: 6,
                created_at: 2,
                method: "manual".to_string(),
                degraded: false,
                failure_reason: None,
            })
            .unwrap();

        let candidate_epoch = store.memory_revision_epoch().unwrap();
        let candidate = match store
            .create_conversation_memory_candidates(
                "source-session",
                "source-message",
                &candidate_epoch,
                vec![NewMemoryCandidate {
                    key: "favorite_color".to_string(),
                    text: "My favorite color is cobalt blue.".to_string(),
                    evidence: "My favorite color is cobalt blue.".to_string(),
                }],
            )
            .unwrap()
        {
            MemoryCandidateCreation::Created(mut records) => {
                assert_eq!(records.len(), 1);
                records.remove(0)
            }
            MemoryCandidateCreation::Stale => panic!("fresh candidate epoch must be accepted"),
        };
        assert_eq!(candidate.state, MemoryState::Candidate);
        assert_eq!(candidate.revision, 1);

        let counts = store.delete_session_with_counts("source-session").unwrap();
        assert_eq!(
            counts,
            SessionDeleteCounts {
                deleted_session_count: 1,
                deleted_message_count: 1,
                deleted_summary_count: 1,
                deleted_memory_count: 1,
            }
        );
        assert!(store.get_session("source-session").unwrap().is_none());
        drop(store);

        let reopened = MetadataStore::open(&path).unwrap();
        let memories = reopened
            .list_memories(MemoryFilter {
                include_forgotten: true,
                ..Default::default()
            })
            .unwrap();
        let rejected = memories
            .iter()
            .find(|memory| memory.id == candidate.id)
            .expect("deleted source leaves a durable rejected candidate tombstone");
        assert_eq!(rejected.state, MemoryState::Rejected);
        assert_eq!(rejected.revision, 2);
        assert_eq!(rejected.key, None);
        assert_eq!(rejected.text, None);
        assert_eq!(rejected.source_session_id, None);
        assert_eq!(rejected.source_message_id, None);
        assert!(reopened
            .list_memories(MemoryFilter {
                state: Some(MemoryState::Candidate),
                include_forgotten: true,
                ..Default::default()
            })
            .unwrap()
            .is_empty());

        let revisions = reopened.list_memory_revisions(&candidate.id).unwrap();
        assert_eq!(
            revisions
                .iter()
                .map(|revision| revision.revision)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(revisions[0].change, "created");
        assert_eq!(revisions[1].change, "updated");

        let reopened_global = memories
            .iter()
            .find(|memory| memory.id == unrelated_global.id)
            .expect("unrelated global memory survives source deletion");
        assert_eq!(
            reopened_global.text.as_deref(),
            Some("Use concise answers.")
        );
        assert_eq!(reopened_global.scope, MemoryScope::Global);
        let reopened_project = memories
            .iter()
            .find(|memory| memory.id == unrelated_project.id)
            .expect("unrelated project memory survives source deletion");
        assert_eq!(
            reopened_project.text.as_deref(),
            Some("This project uses Rust.")
        );
        assert_eq!(reopened_project.scope, unrelated_project.scope);
        assert!(memories
            .iter()
            .all(|memory| memory.id != deleted_session_memory.id));
        drop(reopened);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn test_message_tree_branching_and_reconstruction() {
        let store = MetadataStore::open_in_memory().unwrap();
        store
            .create_session("sess_tree", None, "Tree Test")
            .unwrap();

        // 1. Root message (m1: user)
        let m1 = MessageRecord {
            id: "m1".to_string(),
            session_id: "sess_tree".to_string(),
            parent_message_id: None,
            role: "user".to_string(),
            content: Some("Hello".to_string()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            token_count: 5,
            created_at: 100,
        };
        store.add_session_message(&m1).unwrap();

        // 2. Main branch (m2: assistant)
        let m2 = MessageRecord {
            id: "m2".to_string(),
            session_id: "sess_tree".to_string(),
            parent_message_id: Some("m1".to_string()),
            role: "assistant".to_string(),
            content: Some("Hi there!".to_string()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            token_count: 8,
            created_at: 200,
        };
        store.add_session_message(&m2).unwrap();

        // 3. Main branch continue (m3: user)
        let m3 = MessageRecord {
            id: "m3".to_string(),
            session_id: "sess_tree".to_string(),
            parent_message_id: Some("m2".to_string()),
            role: "user".to_string(),
            content: Some("How is the weather?".to_string()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            token_count: 10,
            created_at: 300,
        };
        store.add_session_message(&m3).unwrap();

        // 4. Fork/Branch from m1 (m4: alternative user turn)
        let m4 = MessageRecord {
            id: "m4".to_string(),
            session_id: "sess_tree".to_string(),
            parent_message_id: Some("m1".to_string()),
            role: "user".to_string(),
            content: Some("Tell me a joke instead".to_string()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            token_count: 12,
            created_at: 400,
        };
        store.add_session_message(&m4).unwrap();

        // Check active branch ending at m3
        let branch_m3 = store.get_branch_messages("sess_tree", Some("m3")).unwrap();
        assert_eq!(branch_m3.len(), 3);
        assert_eq!(branch_m3[0].id, "m1");
        assert_eq!(branch_m3[1].id, "m2");
        assert_eq!(branch_m3[2].id, "m3");

        // Check active branch ending at m4 (forked branch)
        let branch_m4 = store.get_branch_messages("sess_tree", Some("m4")).unwrap();
        assert_eq!(branch_m4.len(), 2);
        assert_eq!(branch_m4[0].id, "m1");
        assert_eq!(branch_m4[1].id, "m4");

        // Check session tree structure
        let tree = store.get_session_tree("sess_tree").unwrap();
        assert_eq!(tree.len(), 1); // 1 root node (m1)
        assert_eq!(tree[0].message.id, "m1");
        assert_eq!(tree[0].children.len(), 2); // 2 children: m2 and m4
    }

    #[test]
    fn test_hierarchical_summary_persistence() {
        let store = MetadataStore::open_in_memory().unwrap();
        store
            .create_session("sess_sum", None, "Summary Test")
            .unwrap();

        let s1 = SummaryRecord {
            id: "sum_1".to_string(),
            session_id: "sess_sum".to_string(),
            level: 1,
            start_message_id: Some("m1".to_string()),
            end_message_id: Some("m5".to_string()),
            summary_text: "User asked about codebase architecture.".to_string(),
            token_count: 25,
            created_at: 1000,
            method: "manual".to_string(),
            degraded: false,
            failure_reason: None,
        };
        store.save_summary(&s1).unwrap();

        let s2 = SummaryRecord {
            id: "sum_2".to_string(),
            session_id: "sess_sum".to_string(),
            level: 2,
            start_message_id: None,
            end_message_id: None,
            summary_text: "Executive session summary: Full project overview discussed.".to_string(),
            token_count: 50,
            created_at: 2000,
            method: "manual".to_string(),
            degraded: false,
            failure_reason: None,
        };
        store.save_summary(&s2).unwrap();

        let l1_sums = store.get_summaries("sess_sum", Some(1)).unwrap();
        assert_eq!(l1_sums.len(), 1);
        assert_eq!(l1_sums[0].summary_text, s1.summary_text);

        let latest = store.get_latest_summary("sess_sum").unwrap().unwrap();
        assert_eq!(latest.level, 2);
        assert_eq!(latest.summary_text, s2.summary_text);
    }

    #[test]
    fn test_scheduled_tasks_crud_and_due_queries() {
        let store = MetadataStore::open_in_memory().unwrap();

        let task1 = ScheduledTaskRecord {
            id: "task_shutdown".to_string(),
            task_type: "system_command".to_string(),
            schedule_type: "once".to_string(),
            schedule_expr: "14:00".to_string(),
            next_run_at: 1000,
            payload: "shutdown /s /t 0".to_string(),
            description: "Shutdown PC at 2 PM".to_string(),
            enabled: true,
            created_at: 500,
            last_run_at: None,
            last_status: None,
            run_count: 0,
            max_runs: Some(1),
            permission_policy: "exact_system_command".to_string(),
        };

        let task2 = ScheduledTaskRecord {
            id: "task_dinner".to_string(),
            task_type: "agent_prompt".to_string(),
            schedule_type: "daily".to_string(),
            schedule_expr: "15:00".to_string(),
            next_run_at: 2000,
            payload: "Search healthy recipes and write note to Desktop".to_string(),
            description: "Daily 3 PM dinner recipe note".to_string(),
            enabled: true,
            created_at: 500,
            last_run_at: None,
            last_status: None,
            run_count: 0,
            max_runs: None,
            permission_policy: "bounded_local_reads".to_string(),
        };

        store.add_scheduled_task(&task1).unwrap();
        store.add_scheduled_task(&task2).unwrap();

        // List tasks
        let all = store.list_scheduled_tasks(false).unwrap();
        assert_eq!(all.len(), 2);

        // Query due tasks at timestamp 1500 -> only task1 should be due
        let due_1500 = store.get_due_tasks(1500).unwrap();
        assert_eq!(due_1500.len(), 1);
        assert_eq!(due_1500[0].id, "task_shutdown");

        // Update task1 run as completed (one-shot, next_run_at: None -> disables task)
        store
            .update_task_run("task_shutdown", None, "success")
            .unwrap();
        let fetched_task1 = store.get_scheduled_task("task_shutdown").unwrap().unwrap();
        assert!(!fetched_task1.enabled);
        assert_eq!(fetched_task1.run_count, 1);
        assert_eq!(fetched_task1.last_status.as_deref(), Some("success"));

        // Query due tasks at timestamp 2500 -> task1 is disabled, task2 is due
        let due_2500 = store.get_due_tasks(2500).unwrap();
        assert_eq!(due_2500.len(), 1);
        assert_eq!(due_2500[0].id, "task_dinner");

        // Update task2 recurring next_run_at to 3000
        store
            .update_task_run("task_dinner", Some(3000), "success")
            .unwrap();
        let fetched_task2 = store.get_scheduled_task("task_dinner").unwrap().unwrap();
        assert!(fetched_task2.enabled);
        assert_eq!(fetched_task2.run_count, 1);
        assert_eq!(fetched_task2.next_run_at, 3000);

        // Delete task
        assert!(store.delete_scheduled_task("task_shutdown").unwrap());
        assert_eq!(store.list_scheduled_tasks(false).unwrap().len(), 1);
    }

    #[test]
    fn test_storage_stats_and_data_export_flow() {
        let store = MetadataStore::open_in_memory().unwrap();

        // 1. Initial empty storage stats
        let stats_empty = store.get_storage_stats().unwrap();
        assert_eq!(stats_empty.session_count, 0);
        assert_eq!(stats_empty.message_count, 0);

        // 2. Populate session, messages, summaries, and seeds
        store
            .create_session("sess_export", None, "Rust Architecture Discussion")
            .unwrap();

        let m1 = MessageRecord {
            id: "m_u1".to_string(),
            session_id: "sess_export".to_string(),
            parent_message_id: None,
            role: "user".to_string(),
            content: Some("Explain Piertanova RAG memory.".to_string()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            token_count: 6,
            created_at: 100,
        };
        let m2 = MessageRecord {
            id: "m_a1".to_string(),
            session_id: "sess_export".to_string(),
            parent_message_id: Some("m_u1".to_string()),
            role: "assistant".to_string(),
            content: Some(
                "TurboVec provides 4-bit scalar quantization with zero VRAM CPU embeddings."
                    .to_string(),
            ),
            name: None,
            tool_call_id: None,
            tool_calls_json: Some(
                r#"[{"name":"rag_search","arguments":"{\"query\":\"TurboVec\"}"}]"#.to_string(),
            ),
            sources_json: None,
            token_count: 14,
            created_at: 200,
        };
        store.add_session_message(&m1).unwrap();
        store.add_session_message(&m2).unwrap();

        let s1 = SummaryRecord {
            id: "sum_exp".to_string(),
            session_id: "sess_export".to_string(),
            level: 1,
            start_message_id: Some("m_u1".to_string()),
            end_message_id: Some("m_a1".to_string()),
            summary_text: "Discussed TurboVec SQ4 architecture.".to_string(),
            token_count: 10,
            created_at: 300,
            method: "manual".to_string(),
            degraded: false,
            failure_reason: None,
        };
        store.save_summary(&s1).unwrap();

        // Re-seed trust scores
        let seed_count = store.reset_trust_scores_to_curated().unwrap();
        assert!(seed_count > 30);

        // 3. Test updated stats
        let stats = store.get_storage_stats().unwrap();
        assert_eq!(stats.session_count, 1);
        assert_eq!(stats.message_count, 2);
        assert_eq!(stats.summary_count, 1);
        assert_eq!(stats.trust_domain_count, seed_count);

        // 4. Test Session Markdown Export
        let md = store.export_session_markdown("sess_export").unwrap();
        assert!(md.contains("# Conversation Log: Rust Architecture Discussion"));
        assert!(md.contains("Explain Piertanova RAG memory."));
        assert!(md.contains("TurboVec provides 4-bit scalar quantization"));
        assert!(md.contains("🛠️ Tool Invocations"));

        // 5. Test Session JSON Export
        let json_str = store.export_session_json("sess_export").unwrap();
        assert!(json_str.contains("sess_export"));
        assert!(json_str.contains("m_u1"));

        // 6. Test Full Backup JSON
        let backup_json = store.export_full_backup_json().unwrap();
        assert!(backup_json.contains("\"version\": \"0.6.0\""));
        assert!(backup_json.contains("sess_export"));
        assert!(backup_json.contains("doc.rust-lang.org"));

        // 7. Test Clear Session History
        store.clear_session_history().unwrap();
        let stats_after_clear = store.get_storage_stats().unwrap();
        assert_eq!(stats_after_clear.session_count, 0);
        assert_eq!(stats_after_clear.message_count, 0);
        assert_eq!(stats_after_clear.summary_count, 0);
        // Trust domains should still be retained after session history clear
        assert_eq!(stats_after_clear.trust_domain_count, seed_count);
    }
}
