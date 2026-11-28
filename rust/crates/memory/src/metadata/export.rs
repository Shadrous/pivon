use super::{
    explicit_memory, BackupScheduledTaskRunRecord, FullBackupPayload, MessageRecord, MetadataStore,
    ScheduledTaskRecord, SessionRecord, SummaryRecord, TrustSufficientStatistics,
    FULL_BACKUP_VERSION,
};
use anyhow::{Context, Result};
use rusqlite::{Connection, TransactionBehavior};
use std::collections::HashSet;

impl MetadataStore {
    /// Export one consistent, versioned snapshot of the durable SQLite records.
    /// Vector indexes, model files, and external source files are not included.
    pub fn export_full_backup_payload(&self) -> Result<FullBackupPayload> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        read_snapshot(&mut conn, || Ok(()))
    }

    /// Export one consistent, versioned snapshot of the durable SQLite records as JSON.
    /// Vector indexes, model files, and external source files are not included.
    pub fn export_full_backup_json(&self) -> Result<String> {
        let backup = self.export_full_backup_payload()?;
        serde_json::to_string_pretty(&backup).context("Failed to serialize full backup JSON")
    }
}

fn read_snapshot(
    conn: &mut Connection,
    after_sessions: impl FnOnce() -> Result<()>,
) -> Result<FullBackupPayload> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Deferred)?;

    // This first read fixes SQLite's WAL snapshot before any related table is
    // collected. Every following query uses this same transaction.
    let sessions = query_sessions(&tx)?;
    after_sessions()?;
    let messages = query_messages(&tx)?;
    let summaries = query_summaries(&tx)?;
    let scheduled_tasks = query_scheduled_tasks(&tx)?;
    let scheduled_task_runs = query_scheduled_task_runs(&tx)?;
    let (source_trust, trust_statistics) = query_trust(&tx)?;
    let domain_preferences = query_domain_preferences(&tx)?;
    let (explicit_memories, explicit_memory_revisions) = explicit_memory::snapshot_for_export(&tx)?;

    let backup = FullBackupPayload {
        export_timestamp: MetadataStore::now_secs(),
        version: FULL_BACKUP_VERSION.to_owned(),
        sessions,
        messages,
        summaries,
        source_trust,
        trust_statistics,
        domain_preferences,
        scheduled_tasks,
        scheduled_task_runs,
        explicit_memories,
        explicit_memory_revisions,
        workflows: Vec::new(),
    };
    tx.commit()?;
    Ok(backup)
}

fn query_sessions(conn: &Connection) -> Result<Vec<SessionRecord>> {
    let mut statement = conn.prepare(
        "SELECT id, parent_session_id, title, is_summarizing, created_at, updated_at
         FROM sessions ORDER BY updated_at DESC, id ASC",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(SessionRecord {
            id: row.get(0)?,
            parent_session_id: row.get(1)?,
            title: row.get(2)?,
            is_summarizing: row.get::<_, i64>(3)? != 0,
            created_at: row.get::<_, i64>(4)? as u64,
            updated_at: row.get::<_, i64>(5)? as u64,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .context("failed to read backup sessions")
}

fn query_messages(conn: &Connection) -> Result<Vec<MessageRecord>> {
    let mut statement = conn.prepare(
        "SELECT id, session_id, parent_message_id, role, content, name, tool_call_id,
                tool_calls_json, sources_json, token_count, created_at, attachments_json,
                tool_outcome
         FROM messages ORDER BY session_id ASC, created_at ASC, rowid ASC",
    )?;
    let rows = statement.query_map([], |row| {
        let outcome_raw: Option<String> = row.get(12)?;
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
            tool_outcome: super::ToolOutcomeStatus::from_db_str(outcome_raw.as_deref()),
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .context("failed to read backup messages")
}

fn query_domain_preferences(conn: &Connection) -> Result<Vec<crate::trust::DomainPreference>> {
    let mut statement =
        conn.prepare("SELECT domain, preference FROM domain_preferences ORDER BY domain ASC")?;
    let rows = statement.query_map([], |row| {
        Ok(crate::trust::DomainPreference {
            domain: row.get(0)?,
            preference: row.get(1)?,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .context("failed to read explicit domain preferences")
}

fn query_summaries(conn: &Connection) -> Result<Vec<SummaryRecord>> {
    let mut statement = conn.prepare(
        "SELECT id, session_id, level, start_message_id, end_message_id, summary_text,
                token_count, created_at, method, degraded, failure_reason
         FROM summaries ORDER BY session_id ASC, level ASC, created_at ASC, id ASC",
    )?;
    let rows = statement.query_map([], |row| {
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
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .context("failed to read backup summaries")
}

fn query_scheduled_tasks(conn: &Connection) -> Result<Vec<ScheduledTaskRecord>> {
    let mut statement = conn.prepare(
        "SELECT id, task_type, schedule_type, schedule_expr, next_run_at, payload,
                description, enabled, created_at, last_run_at, last_status, run_count,
                max_runs, permission_policy
         FROM scheduled_tasks ORDER BY created_at ASC, id ASC",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(ScheduledTaskRecord {
            id: row.get(0)?,
            task_type: row.get(1)?,
            schedule_type: row.get(2)?,
            schedule_expr: row.get(3)?,
            next_run_at: row.get::<_, i64>(4)? as u64,
            payload: row.get(5)?,
            description: row.get(6)?,
            enabled: row.get::<_, i64>(7)? != 0,
            created_at: row.get::<_, i64>(8)? as u64,
            last_run_at: row.get::<_, Option<i64>>(9)?.map(|value| value as u64),
            last_status: row.get(10)?,
            run_count: row.get::<_, i64>(11)? as usize,
            max_runs: row.get::<_, Option<i64>>(12)?.map(|value| value as usize),
            permission_policy: row.get(13)?,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .context("failed to read backup scheduled tasks")
}

fn query_scheduled_task_runs(conn: &Connection) -> Result<Vec<BackupScheduledTaskRunRecord>> {
    let mut statement = conn.prepare(
        "SELECT run_id, task_id, occurrence_at, task_revision, owner_id, attempt, claimed_at,
                started_at, finished_at, status, result, transcript_ref, error, result_truncated,
                cancel_requested_at
         FROM scheduled_task_runs ORDER BY occurrence_at ASC, claimed_at ASC, run_id ASC",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(BackupScheduledTaskRunRecord {
            run: super::scheduled_task_run_from_row(row)?,
            cancel_requested_at: row.get::<_, Option<i64>>(14)?.map(|value| value as u64),
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .context("failed to read backup scheduled task runs")
}

fn query_trust(
    conn: &Connection,
) -> Result<(
    Vec<crate::trust::TrustRecord>,
    Vec<TrustSufficientStatistics>,
)> {
    let columns = table_columns(conn, "source_trust")?;
    let feedback_sum = select_column(&columns, "feedback_sum", "0.0");
    let feedback_count = select_column(&columns, "feedback_count", "0");
    let prior_score = select_column(&columns, "prior_score", "trust_score");
    let prior_weight = select_column(
        &columns,
        "prior_weight",
        "CASE WHEN total_ratings > 0 THEN CAST(total_ratings AS REAL) ELSE 3.0 END",
    );
    let has_statistics_version = columns.contains("statistics_version");
    let statistics_version = select_column(&columns, "statistics_version", "1");
    let query = format!(
        "SELECT domain, trust_score, total_ratings, {feedback_sum}, {feedback_count},
                {prior_score}, {prior_weight}, {statistics_version}
         FROM source_trust ORDER BY trust_score DESC, domain ASC"
    );
    let mut statement = conn.prepare(&query)?;
    let rows = statement.query_map([], |row| {
        let domain: String = row.get(0)?;
        let score: f64 = row.get(1)?;
        let ratings: i64 = row.get(2)?;
        let raw_version: i64 = row.get(7)?;
        let legacy = !has_statistics_version || raw_version == 0;
        let effective_feedback_count = if legacy { 0 } else { row.get(4)? };
        let trust_record =
            crate::trust::TrustRecord::new(domain.clone(), score, effective_feedback_count);
        let statistics = TrustSufficientStatistics {
            domain,
            feedback_sum: if legacy { 0.0 } else { row.get(3)? },
            feedback_count: effective_feedback_count,
            prior_score: if legacy { score } else { row.get(5)? },
            prior_weight: if legacy {
                if ratings > 0 {
                    ratings as f64
                } else {
                    3.0
                }
            } else {
                row.get(6)?
            },
            // Version zero is an unmigrated legacy row; the equivalent current
            // representation uses its score as an explicit prior.
            statistics_version: if legacy { 1 } else { raw_version },
        };
        Ok((trust_record, statistics))
    })?;
    let rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let (records, statistics) = rows.into_iter().unzip();
    Ok((records, statistics))
}

fn table_columns(conn: &Connection, table: &str) -> Result<HashSet<String>> {
    // `table` is selected only from this module's fixed source_trust query.
    let mut statement = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
    rows.collect::<rusqlite::Result<HashSet<_>>>()
        .context("failed to inspect source trust schema")
}

fn select_column(columns: &HashSet<String>, column: &str, fallback: &str) -> String {
    if columns.contains(column) {
        column.to_owned()
    } else {
        fallback.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::explicit_memory::{
        MemoryProvenance, MemoryScope, MemoryUpdate, NewMemory,
    };
    use crate::metadata::{MessageRecord, ScheduledTaskRecord, SummaryRecord};
    use crate::trust::TrustStore;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(1);

    struct TemporaryDatabase(PathBuf);

    impl TemporaryDatabase {
        fn new() -> Self {
            let id = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("pivon-m03-export-{}-{id}.db", std::process::id()));
            Self(path)
        }
    }

    impl Drop for TemporaryDatabase {
        fn drop(&mut self) {
            for path in [
                self.0.clone(),
                PathBuf::from(format!("{}-wal", self.0.display())),
                PathBuf::from(format!("{}-shm", self.0.display())),
            ] {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    fn fixture_task(description: &str) -> ScheduledTaskRecord {
        ScheduledTaskRecord {
            id: "portable-task".into(),
            task_type: "reminder".into(),
            schedule_type: "once".into(),
            schedule_expr: "2099-01-01T00:00:00Z".into(),
            next_run_at: 4_070_908_800,
            payload: "review the project notes".into(),
            description: description.into(),
            enabled: true,
            created_at: 10,
            last_run_at: None,
            last_status: None,
            run_count: 0,
            max_runs: Some(1),
            permission_policy: "notify_only".into(),
        }
    }

    fn fixture_message() -> MessageRecord {
        MessageRecord {
            id: "source-message".into(),
            session_id: "source-session".into(),
            parent_message_id: None,
            role: "user".into(),
            content: Some("Please remember my concise style preference.".into()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            token_count: 8,
            created_at: 11,
        }
    }

    fn insert_run(store: &MetadataStore, status: &str) -> Result<()> {
        let conn = store.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO scheduled_task_runs
                (run_id, task_id, occurrence_at, task_revision, owner_id, attempt,
                 claimed_at, started_at, finished_at, status, result, transcript_ref,
                 error, result_truncated, cancel_requested_at)
             VALUES ('portable-run', 'portable-task', 4070908800, 0, 'owner:1', 1,
                     10, 11, 12, ?1, 'reminder shown', NULL, NULL, 0, 11)",
            [status],
        )?;
        Ok(())
    }

    #[test]
    fn backup_v060_contains_related_durable_records_and_memory_lineage() -> Result<()> {
        let database = TemporaryDatabase::new();
        let store = MetadataStore::open(&database.0)?;
        store.create_session("source-session", None, "Source session")?;
        store.add_session_message(&fixture_message())?;
        store.save_summary(&SummaryRecord {
            id: "source-summary".into(),
            session_id: "source-session".into(),
            level: 1,
            start_message_id: Some("source-message".into()),
            end_message_id: Some("source-message".into()),
            summary_text: "Short style requested".into(),
            token_count: 5,
            created_at: 12,
            method: "extractive".into(),
            degraded: false,
            failure_reason: None,
        })?;

        store.remember_memory(NewMemory {
            key: "answer_style".into(),
            text: "Use concise answers".into(),
            scope: MemoryScope::Global,
            source_session_id: Some("source-session".into()),
            source_message_id: Some("source-message".into()),
            provenance: MemoryProvenance::ExplicitUser,
        })?;
        let forgotten = store.remember_memory(NewMemory {
            key: "temporary".into(),
            text: "A temporary preference".into(),
            scope: MemoryScope::Session {
                session_id: "source-session".into(),
            },
            source_session_id: Some("source-session".into()),
            source_message_id: None,
            provenance: MemoryProvenance::ExplicitUser,
        })?;
        store.update_memory(
            &forgotten.id,
            MemoryUpdate {
                scope: forgotten.scope.clone(),
                key: "temporary".into(),
                text: "Updated temporary preference".into(),
            },
        )?;
        store.forget_memory(&forgotten.id, forgotten.scope)?;

        let trust = TrustStore::from_metadata_store(&store)?;
        trust.record_rating("portable.example", 9.0)?;
        store.add_scheduled_task(&fixture_task("Snapshot reminder"))?;
        insert_run(&store, "cancelled")?;

        let json = store.export_full_backup_json()?;
        let backup: FullBackupPayload = serde_json::from_str(&json)?;
        assert_eq!(backup.version, "0.6.0");
        assert_eq!(backup.sessions.len(), 1);
        assert_eq!(backup.messages[0].id, "source-message");
        assert_eq!(backup.summaries[0].summary_text, "Short style requested");
        assert_eq!(backup.scheduled_tasks[0].description, "Snapshot reminder");
        assert_eq!(backup.scheduled_task_runs[0].run.run_id, "portable-run");
        assert_eq!(backup.scheduled_task_runs[0].cancel_requested_at, Some(11));
        assert!(backup
            .source_trust
            .iter()
            .any(|record| record.domain == "portable.example"));
        let statistics = backup
            .trust_statistics
            .iter()
            .find(|record| record.domain == "portable.example")
            .unwrap();
        assert_eq!(statistics.feedback_sum, 9.0);
        assert_eq!(statistics.feedback_count, 1);
        assert_eq!(statistics.prior_score, 5.0);
        assert_eq!(statistics.prior_weight, 3.0);
        assert_eq!(backup.explicit_memories.len(), 2);
        assert!(backup.explicit_memories.iter().any(|record| {
            record.key.as_deref() == Some("answer_style")
                && record.text.as_deref() == Some("Use concise answers")
                && record.scope == MemoryScope::Global
                && record.provenance == MemoryProvenance::ExplicitUser
                && record.source_message_id.as_deref() == Some("source-message")
        }));
        let tombstone = backup
            .explicit_memories
            .iter()
            .find(|record| record.id == forgotten.id)
            .unwrap();
        assert!(tombstone.key.is_none());
        assert!(tombstone.text.is_none());
        assert_eq!(
            tombstone.state,
            crate::metadata::explicit_memory::MemoryState::Forgotten
        );
        assert_eq!(backup.explicit_memory_revisions.len(), 4);
        Ok(())
    }

    #[test]
    fn legacy_trust_snapshot_preserves_prior_without_legacy_feedback_count() -> Result<()> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "CREATE TABLE source_trust (
                domain TEXT PRIMARY KEY,
                trust_score REAL NOT NULL,
                total_ratings INTEGER NOT NULL
             );
             INSERT INTO source_trust (domain, trust_score, total_ratings)
             VALUES ('legacy.example', 7.25, 4);",
        )?;

        let (records, statistics) = query_trust(&conn)?;

        assert_eq!(records.len(), 1);
        assert_eq!(records[0].total_ratings, 0);
        assert_eq!(statistics.len(), 1);
        assert_eq!(statistics[0].feedback_count, 0);
        assert_eq!(statistics[0].feedback_sum, 0.0);
        assert_eq!(statistics[0].prior_score, 7.25);
        assert_eq!(statistics[0].prior_weight, 4.0);
        assert_eq!(statistics[0].statistics_version, 1);
        Ok(())
    }

    #[test]
    fn export_keeps_one_read_snapshot_while_another_owner_commits() -> Result<()> {
        let database = TemporaryDatabase::new();
        let reader = MetadataStore::open(&database.0)?;
        let writer = MetadataStore::open(&database.0)?;
        reader.create_session("snapshot", None, "Before")?;
        reader.add_scheduled_task(&fixture_task("Before"))?;

        let mut conn = reader.conn.lock().unwrap();
        let backup = read_snapshot(&mut conn, || {
            let changed = fixture_task("After");
            writer.add_scheduled_task(&changed)?;
            writer.remember_memory(NewMemory {
                key: "mid_export".into(),
                text: "Committed during backup".into(),
                scope: MemoryScope::Global,
                source_session_id: None,
                source_message_id: None,
                provenance: MemoryProvenance::ExplicitUser,
            })?;
            Ok(())
        })?;
        assert_eq!(backup.scheduled_tasks[0].description, "Before");
        assert!(backup.explicit_memories.is_empty());
        assert_eq!(writer.list_memories(Default::default())?.len(), 1);
        Ok(())
    }

    #[test]
    fn stats_count_live_memories_and_exclude_forgotten_tombstones() -> Result<()> {
        let store = MetadataStore::open_in_memory()?;
        let memory = store.remember_memory(NewMemory {
            key: "style".into(),
            text: "Brief".into(),
            scope: MemoryScope::Global,
            source_session_id: None,
            source_message_id: None,
            provenance: MemoryProvenance::ExplicitUser,
        })?;
        assert_eq!(store.get_storage_stats()?.memory_count, 1);
        store.forget_memory(&memory.id, memory.scope)?;
        assert_eq!(store.get_storage_stats()?.memory_count, 0);
        Ok(())
    }
}
