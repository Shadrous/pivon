use super::MetadataStore;
use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

mod candidates;
pub use candidates::{
    MemoryCandidateCorrection, MemoryCandidateCreation, MemoryRevisionEpoch, NewMemoryCandidate,
};

static NEXT_MEMORY_ID: AtomicU64 = AtomicU64::new(1);

/// A memory's visibility boundary. Project identities use the same canonical,
/// slash-normalized path convention as indexed source documents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MemoryScope {
    Global,
    Project { project_root: String },
    Session { session_id: String },
}

impl MemoryScope {
    fn normalize(self) -> Result<Self> {
        match self {
            Self::Global => Ok(Self::Global),
            Self::Project { project_root } => Ok(Self::Project {
                project_root: normalize_project_root(&project_root, false)?,
            }),
            Self::Session { session_id } => {
                let session_id = session_id.trim();
                if session_id.is_empty() {
                    bail!("session memory scope requires a non-empty session ID");
                }
                Ok(Self::Session {
                    session_id: session_id.to_owned(),
                })
            }
        }
    }

    fn normalize_for_creation(self) -> Result<Self> {
        match self {
            Self::Project { project_root } => Ok(Self::Project {
                project_root: normalize_project_root(&project_root, true)?,
            }),
            other => other.normalize(),
        }
    }

    fn db_parts(&self) -> (&'static str, Option<&str>, Option<&str>) {
        match self {
            Self::Global => ("global", None, None),
            Self::Project { project_root } => ("project", Some(project_root), None),
            Self::Session { session_id } => ("session", None, Some(session_id)),
        }
    }

    fn from_db(
        kind: String,
        project_root: Option<String>,
        session_id: Option<String>,
    ) -> Result<Self> {
        match (kind.as_str(), project_root, session_id) {
            ("global", None, None) => Ok(Self::Global),
            ("project", Some(project_root), None) => Ok(Self::Project { project_root }),
            ("session", None, Some(session_id)) => Ok(Self::Session { session_id }),
            _ => bail!("stored memory has an invalid scope representation"),
        }
    }
}

/// Provenance is a small controlled value; source text belongs only in `text`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryProvenance {
    #[default]
    ExplicitUser,
    Conversation,
    Import,
}

impl MemoryProvenance {
    fn as_db(self) -> &'static str {
        match self {
            Self::ExplicitUser => "explicit_user",
            Self::Conversation => "conversation",
            Self::Import => "import",
        }
    }

    fn from_db(value: &str) -> Result<Self> {
        match value {
            "explicit_user" => Ok(Self::ExplicitUser),
            "conversation" => Ok(Self::Conversation),
            "import" => Ok(Self::Import),
            _ => bail!("stored memory has unknown provenance"),
        }
    }
}

/// Review and lifecycle state of a stored fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryState {
    Confirmed,
    Candidate,
    Rejected,
    Forgotten,
}

impl MemoryState {
    fn as_db(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::Candidate => "candidate",
            Self::Rejected => "rejected",
            Self::Forgotten => "forgotten",
        }
    }

    fn from_db(value: &str) -> Result<Self> {
        match value {
            "confirmed" => Ok(Self::Confirmed),
            "candidate" => Ok(Self::Candidate),
            "rejected" => Ok(Self::Rejected),
            "forgotten" => Ok(Self::Forgotten),
            _ => bail!("stored memory has unknown state"),
        }
    }
}

/// Durable memory currently visible to a management consumer.
/// Forgotten rows retain identity and scope for idempotency, but never text/key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryRecord {
    pub id: String,
    pub key: Option<String>,
    pub text: Option<String>,
    pub scope: MemoryScope,
    pub source_session_id: Option<String>,
    pub source_message_id: Option<String>,
    pub provenance: MemoryProvenance,
    pub state: MemoryState,
    pub revision: u64,
    pub created_at: u64,
    pub updated_at: u64,
}

/// Input for a user-authored explicit memory.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewMemory {
    pub key: String,
    pub text: String,
    pub scope: MemoryScope,
    pub source_session_id: Option<String>,
    pub source_message_id: Option<String>,
    #[serde(default)]
    pub provenance: MemoryProvenance,
}

/// Filter for management and tool queries. Forgotten tombstones are opt-in.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MemoryFilter {
    pub scope: Option<MemoryScope>,
    pub state: Option<MemoryState>,
    pub include_forgotten: bool,
}

/// Replacement text for an existing memory. `scope` must match the record's
/// current scope, which prevents an ID-only update from crossing scope bounds.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryUpdate {
    pub scope: MemoryScope,
    pub key: String,
    pub text: String,
}

/// Content-free audit marker for one revision in a record's lineage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryRevision {
    pub memory_id: String,
    pub revision: u64,
    pub changed_at: u64,
    pub change: String,
}

/// Additive migration for databases created before explicit memory existed.
pub(super) fn migrate(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "PRAGMA secure_delete = ON;
         CREATE TABLE IF NOT EXISTS explicit_memories (
            id TEXT PRIMARY KEY,
            memory_key TEXT,
            content TEXT,
            scope_kind TEXT NOT NULL CHECK(scope_kind IN ('global', 'project', 'session')),
            project_root TEXT,
            scope_session_id TEXT,
            source_session_id TEXT,
            source_message_id TEXT,
            provenance TEXT NOT NULL CHECK(provenance IN ('explicit_user', 'conversation', 'import')),
            state TEXT NOT NULL CHECK(state IN ('confirmed', 'candidate', 'rejected', 'forgotten')),
            revision INTEGER NOT NULL CHECK(revision >= 1),
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            CHECK((scope_kind = 'global' AND project_root IS NULL AND scope_session_id IS NULL)
               OR (scope_kind = 'project' AND project_root IS NOT NULL AND scope_session_id IS NULL)
               OR (scope_kind = 'session' AND project_root IS NULL AND scope_session_id IS NOT NULL)),
            CHECK(state != 'forgotten' OR (memory_key IS NULL AND content IS NULL)),
            FOREIGN KEY(scope_session_id) REFERENCES sessions(id) ON DELETE CASCADE,
            FOREIGN KEY(source_session_id) REFERENCES sessions(id) ON DELETE SET NULL,
            FOREIGN KEY(source_message_id) REFERENCES messages(id) ON DELETE SET NULL
         );
         CREATE INDEX IF NOT EXISTS idx_explicit_memories_scope_state
            ON explicit_memories(scope_kind, project_root, scope_session_id, state, updated_at DESC);
         CREATE TABLE IF NOT EXISTS explicit_memory_revisions (
            memory_id TEXT NOT NULL,
            revision INTEGER NOT NULL,
            changed_at INTEGER NOT NULL,
            change_kind TEXT NOT NULL CHECK(change_kind IN ('created', 'updated', 'forgotten')),
            PRIMARY KEY(memory_id, revision),
            FOREIGN KEY(memory_id) REFERENCES explicit_memories(id) ON DELETE CASCADE
         );",
    )
    .context("failed to migrate explicit memory tables")?;
    Ok(())
}

impl MetadataStore {
    /// Create a confirmed explicit memory after validating its scope and source.
    pub fn remember_memory(&self, input: NewMemory) -> Result<MemoryRecord> {
        validate_text(&input.key, &input.text)?;
        let scope = input.scope.normalize_for_creation()?;
        let now = unix_time()?;
        let id = new_memory_id(now);
        let (scope_kind, project_root, scope_session_id) = scope.db_parts();
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("metadata store lock poisoned"))?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        validate_scope_and_source(
            &tx,
            &scope,
            input.source_session_id.as_deref(),
            input.source_message_id.as_deref(),
        )?;
        tx.execute(
            "INSERT INTO explicit_memories
                (id, memory_key, content, scope_kind, project_root, scope_session_id,
                 source_session_id, source_message_id, provenance, state, revision, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'confirmed', 1, ?10, ?10)",
            params![
                id,
                input.key.trim(),
                input.text,
                scope_kind,
                project_root,
                scope_session_id,
                input.source_session_id,
                input.source_message_id,
                input.provenance.as_db(),
                now as i64,
            ],
        )?;
        tx.execute(
            "INSERT INTO explicit_memory_revisions (memory_id, revision, changed_at, change_kind)
             VALUES (?1, 1, ?2, 'created')",
            params![id, now as i64],
        )?;
        let record = load_memory(&tx, &id)?.context("new explicit memory was not persisted")?;
        tx.commit()?;
        Ok(record)
    }

    /// List explicit memories, hiding forgotten tombstones by default.
    pub fn list_memories(&self, filter: MemoryFilter) -> Result<Vec<MemoryRecord>> {
        let scope = filter.scope.map(MemoryScope::normalize).transpose()?;
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("metadata store lock poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT id, memory_key, content, scope_kind, project_root, scope_session_id,
                    source_session_id, source_message_id, provenance, state, revision, created_at, updated_at
             FROM explicit_memories
             WHERE (?1 OR state != 'forgotten')
               AND (?2 IS NULL OR scope_kind = ?2)
               AND (?3 IS NULL OR project_root = ?3)
               AND (?4 IS NULL OR scope_session_id = ?4)
               AND (?5 IS NULL OR state = ?5)
             ORDER BY updated_at DESC, id ASC",
        )?;
        let (kind, project, session) = scope
            .as_ref()
            .map(MemoryScope::db_parts)
            .map(|(kind, project, session)| (Some(kind), project, session))
            .unwrap_or((None, None, None));
        let state = filter.state.map(MemoryState::as_db);
        let rows = stmt.query_map(
            params![filter.include_forgotten, kind, project, session, state],
            row_to_memory,
        )?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .map(Ok)
            .collect()
    }

    /// Replace key/text in place while retaining a content-free revision trail.
    pub fn update_memory(&self, id: &str, update: MemoryUpdate) -> Result<MemoryRecord> {
        validate_text(&update.key, &update.text)?;
        let expected_scope = update.scope.normalize()?;
        let now = unix_time()?;
        let (scope_kind, project_root, session_id) = expected_scope.db_parts();
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("metadata store lock poisoned"))?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing = load_memory(&tx, id)?.context("memory ID does not exist")?;
        if existing.scope != expected_scope {
            bail!("memory scope does not match the requested scope");
        }
        if existing.state == MemoryState::Forgotten {
            bail!("forgotten memory cannot be updated");
        }
        let revision = existing
            .revision
            .checked_add(1)
            .context("memory revision overflow")?;
        let changed = tx.execute(
            "UPDATE explicit_memories
             SET memory_key = ?1, content = ?2, revision = ?3, updated_at = ?4
             WHERE id = ?5 AND scope_kind = ?6
               AND project_root IS ?7 AND scope_session_id IS ?8 AND state != 'forgotten'",
            params![
                update.key.trim(),
                update.text,
                revision as i64,
                now as i64,
                id,
                scope_kind,
                project_root,
                session_id,
            ],
        )?;
        if changed != 1 {
            bail!("memory changed or disappeared during update");
        }
        tx.execute(
            "INSERT INTO explicit_memory_revisions (memory_id, revision, changed_at, change_kind)
             VALUES (?1, ?2, ?3, 'updated')",
            params![id, revision as i64, now as i64],
        )?;
        let record = load_memory(&tx, id)?.context("updated memory was not persisted")?;
        tx.commit()?;
        Ok(record)
    }

    /// Erase the active content. Repeated forgetting is idempotent and leaves
    /// only the ID, scope, source metadata and content-free revision lineage.
    pub fn forget_memory(&self, id: &str, scope: MemoryScope) -> Result<bool> {
        let expected_scope = scope.normalize()?;
        let (scope_kind, project_root, session_id) = expected_scope.db_parts();
        let now = unix_time()?;
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("metadata store lock poisoned"))?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(existing) = load_memory(&tx, id)? else {
            tx.commit()?;
            return Ok(false);
        };
        if existing.scope != expected_scope {
            bail!("memory scope does not match the requested scope");
        }
        if existing.state != MemoryState::Forgotten {
            let revision = existing
                .revision
                .checked_add(1)
                .context("memory revision overflow")?;
            tx.execute(
                "UPDATE explicit_memories
                 SET memory_key = NULL, content = NULL, state = 'forgotten', revision = ?1, updated_at = ?2
                 WHERE id = ?3 AND scope_kind = ?4
                   AND project_root IS ?5 AND scope_session_id IS ?6",
                params![
                    revision as i64,
                    now as i64,
                    id,
                    scope_kind,
                    project_root,
                    session_id,
                ],
            )?;
            tx.execute(
                "INSERT INTO explicit_memory_revisions (memory_id, revision, changed_at, change_kind)
                 VALUES (?1, ?2, ?3, 'forgotten')",
                params![id, revision as i64, now as i64],
            )?;
            if existing.provenance == MemoryProvenance::Conversation {
                if let Some(source_message_id) = existing.source_message_id.as_deref() {
                    candidates::invalidate_pending_candidates(&tx, source_message_id, id, now)?;
                }
            }
        }
        tx.commit()?;
        truncate_wal(&conn)?;
        Ok(true)
    }

    /// Return content-free revision markers for a memory's update lineage.
    pub fn list_memory_revisions(&self, id: &str) -> Result<Vec<MemoryRevision>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("metadata store lock poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT memory_id, revision, changed_at, change_kind
             FROM explicit_memory_revisions WHERE memory_id = ?1 ORDER BY revision ASC",
        )?;
        let rows = stmt.query_map(params![id], |row| {
            Ok(MemoryRevision {
                memory_id: row.get(0)?,
                revision: row.get::<_, i64>(1)? as u64,
                changed_at: row.get::<_, i64>(2)? as u64,
                change: row.get(3)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to read explicit memory lineage")
    }
}

/// Read all memory records and their content-free revision markers using the
/// caller's existing SQLite snapshot transaction.
pub(super) fn snapshot_for_export(
    conn: &Connection,
) -> Result<(Vec<MemoryRecord>, Vec<MemoryRevision>)> {
    let mut statement = conn.prepare(
        "SELECT id, memory_key, content, scope_kind, project_root, scope_session_id,
                source_session_id, source_message_id, provenance, state, revision, created_at, updated_at
         FROM explicit_memories ORDER BY created_at ASC, id ASC",
    )?;
    let rows = statement.query_map([], row_to_memory)?;
    let memories = rows.collect::<rusqlite::Result<Vec<_>>>()?;

    let mut statement = conn.prepare(
        "SELECT memory_id, revision, changed_at, change_kind
         FROM explicit_memory_revisions ORDER BY memory_id ASC, revision ASC",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(MemoryRevision {
            memory_id: row.get(0)?,
            revision: row.get::<_, i64>(1)? as u64,
            changed_at: row.get::<_, i64>(2)? as u64,
            change: row.get(3)?,
        })
    })?;
    let revisions = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok((memories, revisions))
}

fn normalize_project_root(project_root: &str, require_existing_directory: bool) -> Result<String> {
    let path = Path::new(project_root);
    let normalized_path = if path.is_dir() {
        std::fs::canonicalize(path)
            .with_context(|| format!("failed to canonicalize project root {project_root:?}"))?
    } else if require_existing_directory {
        bail!("project memory scope must name an existing directory");
    } else {
        lexical_absolute(path)?
    };
    let mut normalized = normalized_path.to_string_lossy().replace('\\', "/");
    #[cfg(windows)]
    {
        normalized = normalized.to_ascii_lowercase();
    }
    Ok(normalized)
}

fn lexical_absolute(path: &Path) -> Result<std::path::PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .context("failed to resolve relative project scope")?
            .join(path)
    };
    let mut normalized = std::path::PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !normalized.pop() {
                    bail!("project memory scope escapes its filesystem root");
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    if !normalized.is_absolute() {
        bail!("project memory scope must resolve to an absolute path");
    }
    Ok(normalized)
}

fn validate_text(key: &str, text: &str) -> Result<()> {
    if key.trim().is_empty() {
        bail!("memory key must not be empty");
    }
    if text.trim().is_empty() {
        bail!("memory text must not be empty");
    }
    if key.len() > 512 {
        bail!("memory key exceeds 512 UTF-8 bytes");
    }
    if text.len() > 64 * 1024 {
        bail!("memory text exceeds 64 KiB");
    }
    Ok(())
}

fn validate_scope_and_source(
    conn: &Connection,
    scope: &MemoryScope,
    source_session_id: Option<&str>,
    source_message_id: Option<&str>,
) -> Result<()> {
    if let MemoryScope::Session { session_id } = scope {
        if !exists(conn, "SELECT 1 FROM sessions WHERE id = ?1", session_id)? {
            bail!("session memory scope refers to an unknown session");
        }
        if source_session_id.is_some_and(|source_session_id| source_session_id != session_id) {
            bail!("session-scoped memory must use a source from the same session");
        }
    }
    match (source_session_id, source_message_id) {
        (None, Some(_)) => bail!("a source message requires a source session ID"),
        (Some(session_id), Some(message_id)) => {
            let exists = conn
                .query_row(
                    "SELECT 1 FROM messages WHERE id = ?1 AND session_id = ?2",
                    params![message_id, session_id],
                    |_| Ok(()),
                )
                .optional()?
                .is_some();
            if !exists {
                bail!("source message does not belong to the supplied source session");
            }
        }
        (Some(session_id), None) => {
            if !exists(conn, "SELECT 1 FROM sessions WHERE id = ?1", session_id)? {
                bail!("memory source refers to an unknown session");
            }
        }
        (None, None) => {}
    }
    Ok(())
}

fn exists(conn: &Connection, sql: &str, id: &str) -> Result<bool> {
    conn.query_row(sql, params![id], |_| Ok(()))
        .optional()
        .map(|row| row.is_some())
        .context("failed to validate memory scope or source")
}

fn load_memory(conn: &Connection, id: &str) -> Result<Option<MemoryRecord>> {
    conn.query_row(
        "SELECT id, memory_key, content, scope_kind, project_root, scope_session_id,
                source_session_id, source_message_id, provenance, state, revision, created_at, updated_at
         FROM explicit_memories WHERE id = ?1",
        params![id],
        row_to_memory,
    )
    .optional()
    .context("failed to read explicit memory")
}

fn row_to_memory(row: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryRecord> {
    let scope_kind: String = row.get(3)?;
    let project_root: Option<String> = row.get(4)?;
    let scope_session_id: Option<String> = row.get(5)?;
    let provenance: String = row.get(8)?;
    let state: String = row.get(9)?;
    let scope = MemoryScope::from_db(scope_kind, project_root, scope_session_id)
        .map_err(|error| conversion_error(3, error))?;
    let provenance =
        MemoryProvenance::from_db(&provenance).map_err(|error| conversion_error(8, error))?;
    let state = MemoryState::from_db(&state).map_err(|error| conversion_error(9, error))?;
    Ok(MemoryRecord {
        id: row.get(0)?,
        key: row.get(1)?,
        text: row.get(2)?,
        scope,
        source_session_id: row.get(6)?,
        source_message_id: row.get(7)?,
        provenance,
        state,
        revision: row.get::<_, i64>(10)? as u64,
        created_at: row.get::<_, i64>(11)? as u64,
        updated_at: row.get::<_, i64>(12)? as u64,
    })
}

fn conversion_error(column: usize, error: anyhow::Error) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        column,
        rusqlite::types::Type::Text,
        Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            error.to_string(),
        )),
    )
}

fn truncate_wal(conn: &Connection) -> Result<()> {
    let (busy, _log_frames, _checkpointed_frames): (i64, i64, i64) = conn
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .context("memory is forgotten, but SQLite WAL cleanup could not be confirmed")?;
    if busy != 0 {
        bail!("memory is forgotten, but SQLite WAL cleanup is busy and needs retrying");
    }
    Ok(())
}

fn unix_time() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("system clock is before the Unix epoch")
        .map(|duration| duration.as_secs())
}

fn new_memory_id(now: u64) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_else(|_| u128::from(now) * 1_000_000_000);
    let sequence = NEXT_MEMORY_ID.fetch_add(1, Ordering::Relaxed);
    format!(
        "mem-{nanos:032x}-{:08x}-{sequence:016x}",
        std::process::id()
    )
}

#[cfg(test)]
trait LowercaseOnWindows {
    fn to_ascii_lowercase_if_windows(&self) -> String;
}

#[cfg(test)]
impl LowercaseOnWindows for str {
    fn to_ascii_lowercase_if_windows(&self) -> String {
        #[cfg(windows)]
        {
            self.to_ascii_lowercase()
        }
        #[cfg(not(windows))]
        {
            self.to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEST_ROOT: AtomicU64 = AtomicU64::new(1);

    fn private_db(label: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "piertanova-memory-explicit-{label}-{}-{}",
            std::process::id(),
            NEXT_TEST_ROOT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&root).unwrap();
        (root.clone(), root.join("metadata.sqlite"))
    }

    fn explicit_input(scope: MemoryScope) -> NewMemory {
        NewMemory {
            key: "  preferred_language  ".into(),
            text: "日本語とcafé — preserve it".into(),
            scope,
            source_session_id: None,
            source_message_id: None,
            provenance: MemoryProvenance::ExplicitUser,
        }
    }

    fn add_session(store: &MetadataStore, session_id: &str) {
        let conn = store.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, created_at, updated_at) VALUES (?1, 'test', 1, 1)",
            params![session_id],
        )
        .unwrap();
    }

    #[test]
    fn create_update_forget_reopen_preserves_id_lineage_and_erases_content() {
        let (root, path) = private_db("crud");
        let store = MetadataStore::open(&path).unwrap();
        let original = store
            .remember_memory(explicit_input(MemoryScope::Global))
            .unwrap();
        assert_eq!(original.key.as_deref(), Some("preferred_language"));
        assert_eq!(original.state, MemoryState::Confirmed);
        assert_eq!(original.revision, 1);

        let updated = store
            .update_memory(
                &original.id,
                MemoryUpdate {
                    scope: MemoryScope::Global,
                    key: "preferred_language".into(),
                    text: "I prefer English and 日本語".into(),
                },
            )
            .unwrap();
        assert_eq!(updated.id, original.id);
        assert_eq!(updated.revision, 2);
        assert_eq!(updated.created_at, original.created_at);
        assert_eq!(store.list_memory_revisions(&original.id).unwrap().len(), 2);
        drop(store);

        let store = MetadataStore::open(&path).unwrap();
        let fetched = store
            .list_memories(MemoryFilter::default())
            .unwrap()
            .into_iter()
            .find(|memory| memory.id == original.id)
            .unwrap();
        assert_eq!(fetched.text.as_deref(), Some("I prefer English and 日本語"));
        assert!(store
            .forget_memory(&original.id, MemoryScope::Global)
            .unwrap());
        assert!(store
            .forget_memory(&original.id, MemoryScope::Global)
            .unwrap());
        for file in [
            path.clone(),
            std::path::PathBuf::from(format!("{}-wal", path.display())),
        ] {
            if file.exists() {
                let bytes = std::fs::read(file).unwrap();
                assert!(!bytes
                    .windows(b"I prefer English".len())
                    .any(|window| window == b"I prefer English"));
                assert!(!bytes
                    .windows("日本語とcafé — preserve it".len())
                    .any(|window| window == "日本語とcafé — preserve it".as_bytes()));
            }
        }
        drop(store);

        let reopened = MetadataStore::open(&path).unwrap();
        assert!(reopened
            .list_memories(MemoryFilter::default())
            .unwrap()
            .is_empty());
        let tombstones = reopened
            .list_memories(MemoryFilter {
                include_forgotten: true,
                ..MemoryFilter::default()
            })
            .unwrap();
        assert_eq!(tombstones.len(), 1);
        assert_eq!(tombstones[0].state, MemoryState::Forgotten);
        assert_eq!(tombstones[0].text, None);
        assert_eq!(tombstones[0].key, None);
        assert_eq!(tombstones[0].revision, 3);
        assert_eq!(
            reopened.list_memory_revisions(&original.id).unwrap().len(),
            3
        );
        let conn = Connection::open(&path).unwrap();
        let (key, text): (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT memory_key, content FROM explicit_memories WHERE id = ?1",
                params![original.id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((key, text), (None, None));
        drop(conn);
        drop(reopened);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn scope_validation_normalizes_projects_and_rejects_unknown_sessions() {
        let (root, path) = private_db("scope");
        let store = MetadataStore::open(&path).unwrap();
        let project = store
            .remember_memory(explicit_input(MemoryScope::Project {
                project_root: root.join(".").to_string_lossy().into_owned(),
            }))
            .unwrap();
        let MemoryScope::Project { project_root } = project.scope else {
            panic!("project scope retained")
        };
        assert_eq!(
            project_root,
            std::fs::canonicalize(&root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
                .to_ascii_lowercase_if_windows()
        );
        assert!(store
            .remember_memory(explicit_input(MemoryScope::Session {
                session_id: "missing".into(),
            }))
            .is_err());
        assert!(store
            .remember_memory(explicit_input(MemoryScope::Project {
                project_root: root.join("missing").to_string_lossy().into_owned(),
            }))
            .is_err());
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn deleted_project_root_remains_listable_and_forgettable_by_stored_identity() {
        let (root, path) = private_db("deleted-project");
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let store = MetadataStore::open(&path).unwrap();
        let created = store
            .remember_memory(explicit_input(MemoryScope::Project {
                project_root: project.to_string_lossy().into_owned(),
            }))
            .unwrap();
        let scope = created.scope.clone();
        std::fs::remove_dir_all(&project).unwrap();

        let found = store
            .list_memories(MemoryFilter {
                scope: Some(scope.clone()),
                ..MemoryFilter::default()
            })
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, created.id);
        assert!(store.forget_memory(&created.id, scope).unwrap());
        assert!(store
            .list_memories(MemoryFilter::default())
            .unwrap()
            .is_empty());
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn session_source_deletion_detaches_global_memory_and_removes_session_scope() {
        let (root, path) = private_db("source-delete");
        let store = MetadataStore::open(&path).unwrap();
        add_session(&store, "source-session");
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO messages (id, session_id, role, content, token_count, created_at)
                 VALUES ('source-message', 'source-session', 'user', 'private original', 2, 1)",
                [],
            )
            .unwrap();
        }
        let global = store
            .remember_memory(NewMemory {
                key: "general".into(),
                text: "kept after the source conversation is deleted".into(),
                scope: MemoryScope::Global,
                source_session_id: Some("source-session".into()),
                source_message_id: Some("source-message".into()),
                provenance: MemoryProvenance::Conversation,
            })
            .unwrap();
        store
            .remember_memory(explicit_input(MemoryScope::Session {
                session_id: "source-session".into(),
            }))
            .unwrap();

        store.delete_session("source-session").unwrap();
        let listed = store.list_memories(MemoryFilter::default()).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, global.id);
        assert_eq!(listed[0].source_session_id, None);
        assert_eq!(listed[0].source_message_id, None);
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn existing_schema_migrates_and_source_links_require_matching_session() {
        let (root, path) = private_db("legacy");
        let legacy = Connection::open(&path).unwrap();
        legacy.execute_batch(
            "CREATE TABLE sessions (id TEXT PRIMARY KEY, parent_session_id TEXT, title TEXT NOT NULL,
                 is_summarizing INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
             CREATE TABLE messages (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, parent_message_id TEXT,
                 role TEXT NOT NULL, content TEXT, name TEXT, tool_call_id TEXT, tool_calls_json TEXT,
                 token_count INTEGER NOT NULL, created_at INTEGER NOT NULL);",
        ).unwrap();
        drop(legacy);

        let store = MetadataStore::open(&path).unwrap();
        add_session(&store, "session-a");
        add_session(&store, "session-b");
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO messages (id, session_id, role, content, token_count, created_at)
                 VALUES ('message-a', 'session-a', 'user', 'hello', 1, 1)",
                [],
            )
            .unwrap();
        }
        assert!(store
            .remember_memory(NewMemory {
                key: "fact".into(),
                text: "should reject mismatched source".into(),
                scope: MemoryScope::Global,
                source_session_id: Some("session-b".into()),
                source_message_id: Some("message-a".into()),
                provenance: MemoryProvenance::Conversation,
            })
            .is_err());
        assert_eq!(
            store.list_memories(MemoryFilter::default()).unwrap().len(),
            0
        );
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn wrong_scope_and_invalid_text_cannot_mutate_records() {
        let store = MetadataStore::open_in_memory().unwrap();
        let record = store
            .remember_memory(explicit_input(MemoryScope::Global))
            .unwrap();
        assert!(store
            .update_memory(
                &record.id,
                MemoryUpdate {
                    scope: MemoryScope::Session {
                        session_id: "elsewhere".into(),
                    },
                    key: "other".into(),
                    text: "unapproved scope move".into(),
                },
            )
            .is_err());
        assert!(store
            .forget_memory(
                &record.id,
                MemoryScope::Project {
                    project_root: std::env::temp_dir().to_string_lossy().into_owned(),
                },
            )
            .is_err());
        assert!(store
            .remember_memory(NewMemory {
                key: "".into(),
                ..explicit_input(MemoryScope::Global)
            })
            .is_err());
        assert_eq!(
            store.list_memories(MemoryFilter::default()).unwrap()[0].id,
            record.id
        );
    }
}
