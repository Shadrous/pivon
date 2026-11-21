use super::admission::*;
use super::{
    MetadataStore, ScheduledTaskRecord, ScheduledTaskRunRecord, MAX_SCHEDULED_RUN_HISTORY,
    NEXT_SCHEDULED_RUN_ID,
};
use anyhow::{Context, Result};
use rusqlite::{params, OptionalExtension};

impl MetadataStore {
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
}
