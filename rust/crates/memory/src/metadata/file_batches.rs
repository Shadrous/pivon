//! Durable per-step journal for batch file operations (`M1b`).
//!
//! Records each batch plan and updates every single step in SQLite *before*
//! and *after* touching the filesystem so a crash mid-batch leaves an exact
//! recovery record rather than a missing post-hoc receipt.

use super::MetadataStore;
use anyhow::Result;
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileBatchRunRecord {
    pub batch_id: String,
    pub session_id: Option<String>,
    pub status: String,
    pub created_at: u64,
    pub updated_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileBatchStepRecord {
    pub batch_id: String,
    pub step_index: usize,
    pub op_kind: String,
    pub src_path: String,
    pub dst_path: String,
    pub status: String,
    pub src_sha256: Option<String>,
    pub dst_sha256_after: Option<String>,
    pub error: Option<String>,
    pub updated_at: u64,
}

impl MetadataStore {
    /// Persist a new batch run and all of its planned steps atomically before
    /// any filesystem mutation begins.
    pub fn create_file_batch(
        &self,
        run: &FileBatchRunRecord,
        steps: &[FileBatchStepRecord],
    ) -> Result<()> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO file_batch_runs (batch_id, session_id, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                &run.batch_id,
                &run.session_id,
                &run.status,
                run.created_at as i64,
                run.updated_at as i64,
            ],
        )?;
        for step in steps {
            tx.execute(
                "INSERT INTO file_batch_steps
                    (batch_id, step_index, op_kind, src_path, dst_path, status,
                     src_sha256, dst_sha256_after, error, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    &step.batch_id,
                    step.step_index as i64,
                    &step.op_kind,
                    &step.src_path,
                    &step.dst_path,
                    &step.status,
                    &step.src_sha256,
                    &step.dst_sha256_after,
                    &step.error,
                    step.updated_at as i64,
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Durably update a single step's progress and hashes during execution or undo.
    pub fn update_file_batch_step(
        &self,
        batch_id: &str,
        step_index: usize,
        status: &str,
        src_sha256: Option<&str>,
        dst_sha256_after: Option<&str>,
        error: Option<&str>,
    ) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let now = Self::now_secs() as i64;
        conn.execute(
            "UPDATE file_batch_steps
             SET status = ?1,
                 src_sha256 = COALESCE(?2, src_sha256),
                 dst_sha256_after = COALESCE(?3, dst_sha256_after),
                 error = ?4,
                 updated_at = ?5
             WHERE batch_id = ?6 AND step_index = ?7",
            params![
                status,
                src_sha256,
                dst_sha256_after,
                error,
                now,
                batch_id,
                step_index as i64,
            ],
        )?;
        conn.execute(
            "UPDATE file_batch_runs SET updated_at = ?1 WHERE batch_id = ?2",
            params![now, batch_id],
        )?;
        Ok(())
    }

    /// Durably update the overall batch run status.
    pub fn update_file_batch_status(&self, batch_id: &str, status: &str) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let now = Self::now_secs() as i64;
        conn.execute(
            "UPDATE file_batch_runs SET status = ?1, updated_at = ?2 WHERE batch_id = ?3",
            params![status, now, batch_id],
        )?;
        Ok(())
    }

    /// Load a batch run and its ordered per-step journal from SQLite.
    pub fn get_file_batch(
        &self,
        batch_id: &str,
    ) -> Result<Option<(FileBatchRunRecord, Vec<FileBatchStepRecord>)>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let run = conn
            .query_row(
                "SELECT batch_id, session_id, status, created_at, updated_at
                 FROM file_batch_runs WHERE batch_id = ?1",
                params![batch_id],
                |row| {
                    Ok(FileBatchRunRecord {
                        batch_id: row.get(0)?,
                        session_id: row.get(1)?,
                        status: row.get(2)?,
                        created_at: row.get::<_, i64>(3)? as u64,
                        updated_at: row.get::<_, i64>(4)? as u64,
                    })
                },
            )
            .optional()?;
        let Some(run) = run else {
            return Ok(None);
        };

        let mut stmt = conn.prepare(
            "SELECT batch_id, step_index, op_kind, src_path, dst_path, status,
                    src_sha256, dst_sha256_after, error, updated_at
             FROM file_batch_steps
             WHERE batch_id = ?1
             ORDER BY step_index ASC",
        )?;
        let rows = stmt.query_map(params![batch_id], |row| {
            Ok(FileBatchStepRecord {
                batch_id: row.get(0)?,
                step_index: row.get::<_, i64>(1)? as usize,
                op_kind: row.get(2)?,
                src_path: row.get(3)?,
                dst_path: row.get(4)?,
                status: row.get(5)?,
                src_sha256: row.get(6)?,
                dst_sha256_after: row.get(7)?,
                error: row.get(8)?,
                updated_at: row.get::<_, i64>(9)? as u64,
            })
        })?;
        let mut steps = Vec::new();
        for row in rows {
            steps.push(row?);
        }
        Ok(Some((run, steps)))
    }

    /// List recent batch runs newest-first.
    pub fn list_file_batches(&self, limit: usize) -> Result<Vec<FileBatchRunRecord>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let mut stmt = conn.prepare(
            "SELECT batch_id, session_id, status, created_at, updated_at
             FROM file_batch_runs
             ORDER BY updated_at DESC, rowid DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit.max(1) as i64], |row| {
            Ok(FileBatchRunRecord {
                batch_id: row.get(0)?,
                session_id: row.get(1)?,
                status: row.get(2)?,
                created_at: row.get::<_, i64>(3)? as u64,
                updated_at: row.get::<_, i64>(4)? as u64,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }
}
