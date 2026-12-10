use anyhow::{Context, Result};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicU64;
#[cfg(any(test, feature = "test-helpers"))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub mod explicit_memory;
pub mod export;
pub mod restore;

mod admission;
mod documents;
pub mod episodic;
mod file_batches;
mod maintenance;
mod projects;
mod scheduler;
pub(crate) mod schema;
mod sessions;

pub use admission::ProfileMaintenanceGuard;
use admission::{scheduled_task_run_from_row, ProfileAdmissionLock};
pub use episodic::EpisodicHit;
pub use file_batches::{FileBatchRunRecord, FileBatchStepRecord};
use maintenance::{escape_like_pattern, reject_pending_conversation_candidates};
use schema::enable_wal_with_retry;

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

/// A workspace project registered in the sidebar.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectRecord {
    pub id: String,
    pub name: String,
    pub root_path: String,
    pub created_at: u64,
    pub last_opened_at: u64,
}

/// A durable, exact-file read-only grant scoped to a project (or `None` for General).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FileGrantRecord {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub canonical_path: String,
    pub access: String,
    pub granted_at: u64,
}

/// A conversation session record stored in SQLite.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SessionRecord {
    pub id: String,
    pub parent_session_id: Option<String>,
    pub title: String,
    pub is_summarizing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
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

/// Structured durable outcome for a persisted `role = "tool"` message.
///
/// Legacy records created before structured outcomes were persisted have
/// `None` in SQLite and are treated as [`ToolOutcomeStatus::Unverified`]:
/// they are never promoted to verified facts in the session ledger or
/// handoff brief.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ToolOutcomeStatus {
    /// Tool executed and produced its intended effect.
    VerifiedSuccess,
    /// Action was queued for human review and is not yet durable state.
    PendingReview,
    /// Execution was blocked by user denial, safe mode, or policy.
    Denied,
    /// Tool returned an error, invalid arguments, or non-zero exit code.
    Failed,
    /// User cancelled execution before completion.
    Cancelled,
    /// Legacy record or uncertain cleanup without verified outcome evidence.
    Unverified,
}

impl ToolOutcomeStatus {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::VerifiedSuccess => "verified_success",
            Self::PendingReview => "pending_review",
            Self::Denied => "denied",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Unverified => "unverified",
        }
    }

    pub fn from_db_str(raw: Option<&str>) -> Option<Self> {
        match raw? {
            "verified_success" => Some(Self::VerifiedSuccess),
            "pending_review" => Some(Self::PendingReview),
            "denied" => Some(Self::Denied),
            "failed" => Some(Self::Failed),
            "cancelled" => Some(Self::Cancelled),
            "unverified" => Some(Self::Unverified),
            _ => Some(Self::Unverified),
        }
    }
}

/// A conversation message node stored in SQLite with parent pointer for branching.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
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
    /// Files attached to a user message: a JSON list of references (content
    /// hash, name, media type). The files live in the attachment store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments_json: Option<String>,
    /// Structured durable outcome for `role = "tool"` messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_outcome: Option<ToolOutcomeStatus>,
    #[serde(default)]
    pub scrubbed: bool,
    pub token_count: usize,
    pub created_at: u64,
}

/// A hierarchical summary record stored in SQLite.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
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
    /// Saved procedural workflows from `workflows.sqlite` (optional in older v0.6.0 backups).
    #[serde(default)]
    pub workflows: Vec<crate::workflows::WorkflowRecord>,
    /// Sidebar projects (optional in older v0.6.0 backups).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<ProjectRecord>,
    /// Durable per-file read grants (optional in older v0.6.0 backups).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_grants: Vec<FileGrantRecord>,
}

impl FullBackupPayload {
    /// Content hashes of every attachment referenced by messages in this snapshot.
    pub fn referenced_attachment_ids(&self) -> std::collections::HashSet<String> {
        let mut ids = std::collections::HashSet::new();
        for message in &self.messages {
            let Some(json) = message.attachments_json.as_deref() else {
                continue;
            };
            let Ok(serde_json::Value::Array(items)) = serde_json::from_str(json) else {
                continue;
            };
            ids.extend(
                items
                    .iter()
                    .filter_map(|item| item.get("id")?.as_str().map(str::to_string)),
            );
        }
        ids
    }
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
#[serde(deny_unknown_fields)]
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

    pub(super) fn conn(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))
    }

    /// Initialize SQLite tables and indexes.
    ///
    /// Several processes (app, CLI, scheduled runs) can open the same database
    /// at once. Switching to WAL and upgrading a read lock inside a deferred
    /// transaction both fail at once with "database is locked" instead of
    /// waiting on the busy timeout, so WAL is set on its own with retries and
    /// the schema work runs in one `BEGIN IMMEDIATE` transaction, which waits.
    fn init_schema(&self) -> Result<()> {
        let conn = self.conn()?;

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
}

pub(super) fn session_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionRecord> {
    Ok(SessionRecord {
        id: row.get(0)?,
        parent_session_id: row.get(1)?,
        title: row.get(2)?,
        is_summarizing: row.get::<_, i64>(3)? != 0,
        created_at: row.get::<_, i64>(4)? as u64,
        updated_at: row.get::<_, i64>(5)? as u64,
        project_id: row.get(6)?,
    })
}

pub(super) fn message_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MessageRecord> {
    let outcome_raw: Option<String> = row.get(12)?;
    let scrubbed_raw: i64 = row.get(13)?;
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
        attachments_json: row.get(11)?,
        tool_outcome: ToolOutcomeStatus::from_db_str(outcome_raw.as_deref()),
        scrubbed: scrubbed_raw != 0,
    })
}

pub(super) fn summary_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SummaryRecord> {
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
}

pub(super) fn scheduled_task_from_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<ScheduledTaskRecord> {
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
}

#[cfg(test)]
mod tests;
