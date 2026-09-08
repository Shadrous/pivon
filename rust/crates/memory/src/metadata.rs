use anyhow::{Context, Result};
use rusqlite::{params, Connection, Transaction};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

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
}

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
    pub scheduled_tasks: Vec<ScheduledTaskRecord>,
}

/// Thread-safe SQLite metadata and document chunk store.
#[derive(Clone)]
pub struct MetadataStore {
    pub(crate) conn: Arc<Mutex<Connection>>,
}

impl MetadataStore {
    /// Open or create an SQLite metadata database at the given path.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("Failed to create database directory: {:?}", parent))?;
        }

        let conn = Connection::open(path)
            .with_context(|| format!("Failed to open SQLite database at {:?}", path))?;

        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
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

        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };

        store.init_schema()?;
        Ok(store)
    }

    /// Initialize SQLite tables and indexes.
    fn init_schema(&self) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        conn.execute_batch(
            "
            PRAGMA foreign_keys = ON;
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA busy_timeout = 5000;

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
                FOREIGN KEY(session_id) REFERENCES sessions(id) ON DELETE CASCADE
            );

            CREATE INDEX IF NOT EXISTS idx_summaries_session_id ON summaries(session_id);

            CREATE TABLE IF NOT EXISTS source_trust (
                domain TEXT PRIMARY KEY,
                trust_score REAL NOT NULL,
                total_ratings INTEGER NOT NULL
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
                max_runs INTEGER
            );

            CREATE INDEX IF NOT EXISTS idx_scheduled_tasks_next_run ON scheduled_tasks(enabled, next_run_at);

            CREATE TABLE IF NOT EXISTS vector_index_state (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                generation INTEGER NOT NULL,
                pending_generation INTEGER,
                dirty INTEGER NOT NULL DEFAULT 0
            );
            INSERT OR IGNORE INTO vector_index_state (id, generation) VALUES (1, 0);
            ",
        )?;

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
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let now = Self::now_secs();
        conn.execute(
            "INSERT INTO sessions (id, parent_session_id, title, is_summarizing, created_at, updated_at)
             VALUES (?1, ?2, ?3, 0, ?4, ?5)",
            params![id, parent_session_id, title, now as i64, now as i64],
        )?;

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

        let flag_val = if is_summarizing { 1 } else { 0 };
        conn.execute(
            "UPDATE sessions SET is_summarizing = ?1 WHERE id = ?2",
            params![flag_val, session_id],
        )?;
        Ok(())
    }

    /// Delete a session and all its cascading messages and summaries.
    pub fn delete_session(&self, session_id: &str) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        conn.execute("DELETE FROM sessions WHERE id = ?1", params![session_id])?;
        Ok(())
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
            "INSERT INTO messages (id, session_id, parent_message_id, role, content, name, tool_call_id, tool_calls_json, token_count, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                &message.id,
                &message.session_id,
                &message.parent_message_id,
                &message.role,
                &message.content,
                &message.name,
                &message.tool_call_id,
                &message.tool_calls_json,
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
            "SELECT id, session_id, parent_message_id, role, content, name, tool_call_id, tool_calls_json, token_count, created_at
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
                token_count: row.get::<_, i64>(8)? as usize,
                created_at: row.get::<_, i64>(9)? as u64,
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
            "INSERT INTO summaries (id, session_id, level, start_message_id, end_message_id, summary_text, token_count, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                &summary.id,
                &summary.session_id,
                summary.level as i64,
                &summary.start_message_id,
                &summary.end_message_id,
                &summary.summary_text,
                summary.token_count as i64,
                summary.created_at as i64,
            ],
        )?;

        Ok(())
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
                "SELECT id, session_id, level, start_message_id, end_message_id, summary_text, token_count, created_at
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
                })
            })?;
            for r in rows {
                results.push(r?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, session_id, level, start_message_id, end_message_id, summary_text, token_count, created_at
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
            "SELECT id, session_id, level, start_message_id, end_message_id, summary_text, token_count, created_at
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
            }))
        } else {
            Ok(None)
        }
    }

    /// Insert or update a scheduled background task.
    pub fn add_scheduled_task(&self, task: &ScheduledTaskRecord) -> Result<String> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        conn.execute(
            "INSERT INTO scheduled_tasks (id, task_type, schedule_type, schedule_expr, next_run_at, payload, description, enabled, created_at, last_run_at, last_status, run_count, max_runs)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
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
                max_runs = excluded.max_runs",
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
            ],
        )?;

        Ok(task.id.clone())
    }

    /// Retrieve a single scheduled task by ID.
    pub fn get_scheduled_task(&self, id: &str) -> Result<Option<ScheduledTaskRecord>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let mut stmt = conn.prepare(
            "SELECT id, task_type, schedule_type, schedule_expr, next_run_at, payload, description, enabled, created_at, last_run_at, last_status, run_count, max_runs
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
            "SELECT id, task_type, schedule_type, schedule_expr, next_run_at, payload, description, enabled, created_at, last_run_at, last_status, run_count, max_runs
             FROM scheduled_tasks WHERE enabled = 1 ORDER BY next_run_at ASC"
        } else {
            "SELECT id, task_type, schedule_type, schedule_expr, next_run_at, payload, description, enabled, created_at, last_run_at, last_status, run_count, max_runs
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
            "SELECT id, task_type, schedule_type, schedule_expr, next_run_at, payload, description, enabled, created_at, last_run_at, last_status, run_count, max_runs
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
            })
        })?;

        let mut tasks = Vec::new();
        for task_res in rows {
            tasks.push(task_res?);
        }
        Ok(tasks)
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
             SET last_status = ?1, next_run_at = ?2
             WHERE id = ?3",
            params![reason, next_run_at as i64, id],
        )?;

        Ok(())
    }

    /// Enable or disable a scheduled task.
    pub fn set_task_enabled(&self, id: &str, enabled: bool) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        conn.execute(
            "UPDATE scheduled_tasks SET enabled = ?1 WHERE id = ?2",
            params![if enabled { 1 } else { 0 }, id],
        )?;

        Ok(())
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

        let document_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM documents", [], |r| r.get(0))
            .unwrap_or(0);
        let chunk_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM chunks", [], |r| r.get(0))
            .unwrap_or(0);
        let session_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))
            .unwrap_or(0);
        let message_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))
            .unwrap_or(0);
        let summary_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM summaries", [], |r| r.get(0))
            .unwrap_or(0);
        let trust_domain_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM source_trust", [], |r| r.get(0))
            .unwrap_or(0);
        let scheduled_task_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM scheduled_tasks", [], |r| r.get(0))
            .unwrap_or(0);

        let page_count: i64 = conn
            .query_row("PRAGMA page_count", [], |r| r.get(0))
            .unwrap_or(0);
        let page_size: i64 = conn
            .query_row("PRAGMA page_size", [], |r| r.get(0))
            .unwrap_or(4096);
        let database_size_bytes = (page_count * page_size).max(0) as u64;

        Ok(StorageStats {
            document_count: document_count as usize,
            chunk_count: chunk_count as usize,
            session_count: session_count as usize,
            message_count: message_count as usize,
            summary_count: summary_count as usize,
            trust_domain_count: trust_domain_count as usize,
            scheduled_task_count: scheduled_task_count as usize,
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
                    "> **Level {} ({})** ({} tokens):\n>\n",
                    s.level, lvl, s.token_count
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

    /// Export complete SQLite state to a portable JSON backup archive.
    pub fn export_full_backup_json(&self) -> Result<String> {
        let sessions = self.list_sessions()?;
        let mut all_messages = Vec::new();
        let mut all_summaries = Vec::new();

        for s in &sessions {
            all_messages.extend(self.get_session_messages(&s.id)?);
            all_summaries.extend(self.get_summaries(&s.id, None)?);
        }

        let scheduled_tasks = self.list_scheduled_tasks(false)?;

        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let mut stmt = conn.prepare(
            "SELECT domain, trust_score, total_ratings FROM source_trust ORDER BY trust_score DESC",
        )?;
        let trust_rows = stmt.query_map([], |row| {
            let score: f64 = row.get(1)?;
            Ok(crate::trust::TrustRecord::new(
                row.get(0)?,
                score,
                row.get(2)?,
            ))
        })?;

        let mut trust_records = Vec::new();
        for r in trust_rows {
            trust_records.push(r?);
        }

        let backup = FullBackupPayload {
            export_timestamp: Self::now_secs(),
            version: "0.5.0".to_string(),
            sessions,
            messages: all_messages,
            summaries: all_summaries,
            source_trust: trust_records,
            scheduled_tasks,
        };

        serde_json::to_string_pretty(&backup).context("Failed to serialize full backup JSON")
    }

    /// Clear all conversation sessions, messages, and summaries.
    pub fn clear_session_history(&self) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        conn.execute_batch(
            "DELETE FROM summaries;
             DELETE FROM messages;
             DELETE FROM sessions;",
        )?;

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

fn escape_like_pattern(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(backup_json.contains("\"version\": \"0.5.0\""));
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
