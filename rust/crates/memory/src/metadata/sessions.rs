use super::admission::*;
use super::{
    reject_pending_conversation_candidates, MessageRecord, MetadataStore, SessionDeleteCounts,
    SessionRecord, SessionTreeNode, SummaryRecord,
};
use anyhow::Result;
use rusqlite::{params, OptionalExtension, TransactionBehavior};

impl MetadataStore {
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
            "INSERT INTO messages (id, session_id, parent_message_id, role, content, name, tool_call_id, tool_calls_json, sources_json, token_count, created_at, attachments_json, tool_outcome)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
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
                &message.attachments_json,
                message.tool_outcome.map(super::ToolOutcomeStatus::as_db_str),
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

    /// Content hashes of every attachment any stored message references,
    /// so unreferenced files can be removed from the attachment store.
    pub fn referenced_attachment_ids(&self) -> Result<std::collections::HashSet<String>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;
        let mut stmt = conn
            .prepare("SELECT attachments_json FROM messages WHERE attachments_json IS NOT NULL")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut ids = std::collections::HashSet::new();
        for json in rows {
            let json = json?;
            let Ok(serde_json::Value::Array(items)) = serde_json::from_str(&json) else {
                continue;
            };
            ids.extend(
                items
                    .iter()
                    .filter_map(|item| item.get("id")?.as_str().map(str::to_string)),
            );
        }
        Ok(ids)
    }

    /// Retrieve all messages stored in a session ordered by creation time.
    pub fn get_session_messages(&self, session_id: &str) -> Result<Vec<MessageRecord>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to acquire SQLite mutex lock"))?;

        let mut stmt = conn.prepare(
            "SELECT id, session_id, parent_message_id, role, content, name, tool_call_id, tool_calls_json, sources_json, token_count, created_at, attachments_json, tool_outcome
             FROM messages WHERE session_id = ?1 ORDER BY created_at ASC, rowid ASC",
        )?;

        let rows = stmt.query_map(params![session_id], |row| {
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

        let mut messages = Vec::new();
        for r in rows {
            messages.push(r?);
        }
        Ok(messages)
    }

    /// Minimum handle prefix length required when looking up a stored tool
    /// output by `#r<prefix>`. Prevents short accidental collisions.
    pub const MIN_RESULT_HANDLE_PREFIX_LEN: usize = 6;

    /// Look up a persisted tool output strictly within the active session and
    /// branch lineage (`session_id`, `leaf_message_id`).
    ///
    /// Rejects prefixes shorter than [`Self::MIN_RESULT_HANDLE_PREFIX_LEN`]
    /// and fails closed if more than one tool message in the active lineage
    /// matches the prefix.
    pub fn get_tool_message_in_branch(
        &self,
        session_id: &str,
        leaf_message_id: Option<&str>,
        handle: &str,
    ) -> Result<Option<(String, String)>> {
        let normalized = handle
            .trim()
            .trim_start_matches("#r")
            .trim_start_matches('#');
        if normalized.is_empty() {
            return Ok(None);
        }
        if normalized.chars().count() < Self::MIN_RESULT_HANDLE_PREFIX_LEN {
            anyhow::bail!(
                "Stored-result handle '{handle}' is too short; provide at least {} characters of the #r<id> handle.",
                Self::MIN_RESULT_HANDLE_PREFIX_LEN
            );
        }

        let branch = self.get_branch_messages(session_id, leaf_message_id)?;
        let matches: Vec<&MessageRecord> = branch
            .iter()
            .filter(|msg| {
                msg.role == "tool"
                    && (msg.id == normalized || msg.id.starts_with(normalized))
            })
            .collect();

        match matches.as_slice() {
            [] => Ok(None),
            [only] => Ok(Some((
                only.name.clone().unwrap_or_else(|| "tool".to_string()),
                only.content.clone().unwrap_or_default(),
            ))),
            many => anyhow::bail!(
                "Ambiguous stored-result handle '{handle}' matches {} tool outputs in this conversation; provide a longer prefix.",
                many.len()
            ),
        }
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
}
