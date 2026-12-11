use super::{explicit_memory, MetadataStore};
use anyhow::{Context, Result};
use rusqlite::Connection;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

impl MetadataStore {
    /// Tables, indexes and column migrations, run inside `init_schema`'s
    /// transaction.
    pub(super) fn create_and_migrate_schema(conn: &Connection) -> Result<()> {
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

            -- Projects & Durable Per-File Read Grants
            CREATE TABLE IF NOT EXISTS projects (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                root_path TEXT UNIQUE NOT NULL,
                created_at INTEGER NOT NULL,
                last_opened_at INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_projects_last_opened ON projects(last_opened_at DESC);

            CREATE TABLE IF NOT EXISTS file_grants (
                id TEXT PRIMARY KEY,
                project_id TEXT,
                canonical_path TEXT NOT NULL,
                access TEXT NOT NULL DEFAULT 'read_only',
                granted_at INTEGER NOT NULL,
                FOREIGN KEY(project_id) REFERENCES projects(id) ON DELETE CASCADE
            );

            CREATE UNIQUE INDEX IF NOT EXISTS idx_file_grants_scope_path
                ON file_grants(COALESCE(project_id, ''), canonical_path);

            -- Session Trees & Message Graphs per Technical Contract (M4)
            CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY,
                parent_session_id TEXT,
                title TEXT NOT NULL,
                is_summarizing INTEGER NOT NULL DEFAULT 0,
                summarizing_owner TEXT,
                summarizing_attempt INTEGER,
                project_id TEXT,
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
                attachments_json TEXT,
                tool_outcome TEXT,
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
                total_ratings INTEGER NOT NULL,
                feedback_sum REAL NOT NULL DEFAULT 0.0,
                feedback_count INTEGER NOT NULL DEFAULT 0,
                prior_score REAL NOT NULL DEFAULT 5.0,
                prior_weight REAL NOT NULL DEFAULT 3.0,
                statistics_version INTEGER NOT NULL DEFAULT 1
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

            CREATE TABLE IF NOT EXISTS file_batch_runs (
                batch_id TEXT PRIMARY KEY,
                session_id TEXT,
                status TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS file_batch_steps (
                batch_id TEXT NOT NULL,
                step_index INTEGER NOT NULL,
                op_kind TEXT NOT NULL,
                src_path TEXT NOT NULL,
                dst_path TEXT NOT NULL,
                status TEXT NOT NULL,
                src_sha256 TEXT,
                dst_sha256_after TEXT,
                error TEXT,
                updated_at INTEGER NOT NULL,
                PRIMARY KEY (batch_id, step_index),
                FOREIGN KEY(batch_id) REFERENCES file_batch_runs(batch_id) ON DELETE CASCADE
            );

            -- M3: Hybrid episodic conversation recall (MiniLM vectors + FTS5 lexical)
            CREATE TABLE IF NOT EXISTS episodic_turns (
                message_id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                parent_message_id TEXT,
                role TEXT NOT NULL,
                content TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                embedding BLOB,
                embedding_dim INTEGER,
                embedding_model TEXT,
                FOREIGN KEY(session_id) REFERENCES sessions(id) ON DELETE CASCADE
            );

            CREATE INDEX IF NOT EXISTS idx_episodic_turns_session
                ON episodic_turns(session_id, created_at);

            CREATE VIRTUAL TABLE IF NOT EXISTS episodic_turns_fts USING fts5(
                message_id UNINDEXED,
                session_id UNINDEXED,
                content,
                tokenize = 'unicode61 remove_diacritics 2'
            );
            ",
        )?;

        explicit_memory::migrate(conn)?;
        crate::trust::store::migrate_legacy_schema(conn)?;

        ensure_columns(
            conn,
            "messages",
            &[
                ("sources_json", "TEXT"),
                ("attachments_json", "TEXT"),
                ("tool_outcome", "TEXT"),
                ("scrubbed", "INTEGER NOT NULL DEFAULT 0"),
            ],
        )?;

        // Older databases only had the committed generation. Add the
        // publication marker columns before any metadata mutation can commit.
        ensure_columns(
            conn,
            "vector_index_state",
            &[
                ("pending_generation", "INTEGER"),
                ("dirty", "INTEGER NOT NULL DEFAULT 0"),
            ],
        )?;

        // Older databases predate summary provenance. Existing rows are
        // intentionally marked legacy/degraded instead of being presented as
        // successful model summaries.
        ensure_columns(
            conn,
            "summaries",
            &[
                ("method", "TEXT NOT NULL DEFAULT 'legacy'"),
                ("degraded", "INTEGER NOT NULL DEFAULT 1"),
                ("failure_reason", "TEXT"),
            ],
        )?;

        ensure_columns(
            conn,
            "scheduled_tasks",
            &[
                (
                    "permission_policy",
                    "TEXT NOT NULL DEFAULT 'bounded_local_reads'",
                ),
                ("revision", "INTEGER NOT NULL DEFAULT 0"),
            ],
        )?;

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

        ensure_columns(
            conn,
            "scheduled_task_runs",
            &[
                ("task_revision", "INTEGER NOT NULL DEFAULT 0"),
                ("cancel_requested_at", "INTEGER"),
            ],
        )?;

        ensure_columns(
            conn,
            "sessions",
            &[
                ("summarizing_attempt", "INTEGER"),
                ("summarizing_owner", "TEXT"),
                ("project_id", "TEXT"),
            ],
        )?;

        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_sessions_project_id ON sessions(project_id, updated_at DESC)",
            [],
        )?;

        conn.execute(
            "CREATE TABLE IF NOT EXISTS dream_state (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            )",
            [],
        )?;

        Ok(())
    }

    /// Get current Unix timestamp in seconds.
    pub(super) fn now_secs() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    }
}

/// Ensure all `(name, definition)` columns exist on `table`, adding any missing ones.
pub(crate) fn ensure_columns(
    conn: &Connection,
    table: &str,
    columns: &[(&str, &str)],
) -> Result<()> {
    let mut statement = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let existing = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (name, definition) in columns {
        if !existing.iter().any(|col| col == name) {
            conn.execute(
                &format!("ALTER TABLE {table} ADD COLUMN {name} {definition}"),
                [],
            )?;
        }
    }
    Ok(())
}

/// Checkpoint and truncate the WAL so forgotten content is removed from `-wal`.
pub(super) fn truncate_wal(conn: &Connection) -> Result<()> {
    let (busy, _, _): (i64, i64, i64) =
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
    if busy != 0 {
        anyhow::bail!("SQLite WAL checkpoint could not truncate forgotten rows while busy");
    }
    Ok(())
}

/// Puts the database in WAL mode. The switch does not wait on the busy
/// timeout when another connection holds the file, so it is retried for up
/// to the same five seconds.
pub(crate) fn enable_wal_with_retry(conn: &Connection) -> Result<()> {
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
