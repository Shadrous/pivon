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
        if !message_columns
            .iter()
            .any(|column| column == "attachments_json")
        {
            conn.execute("ALTER TABLE messages ADD COLUMN attachments_json TEXT", [])?;
        }
        if !message_columns
            .iter()
            .any(|column| column == "tool_outcome")
        {
            conn.execute("ALTER TABLE messages ADD COLUMN tool_outcome TEXT", [])?;
        }
        if !message_columns.iter().any(|column| column == "scrubbed") {
            conn.execute(
                "ALTER TABLE messages ADD COLUMN scrubbed INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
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

/// Puts the database in WAL mode. The switch does not wait on the busy
/// timeout when another connection holds the file, so it is retried for up
/// to the same five seconds.
pub(super) fn enable_wal_with_retry(conn: &Connection) -> Result<()> {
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
