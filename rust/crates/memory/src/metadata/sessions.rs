use super::admission::*;
use super::{
    reject_pending_conversation_candidates, MessageRecord, MetadataStore, SessionDeleteCounts,
    SessionRecord, SessionTreeNode, SummaryRecord,
};
use anyhow::Result;
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use std::collections::{HashMap, HashSet};

/// Derive the compact 8-character `#r` handle prefix for a message ID.
///
/// For timestamp-prefixed IDs like `msg_1765000001_<uuid>`, uses the first 8
/// characters of the trailing segment after the last `_` when its length is at
/// least [`MetadataStore::MIN_RESULT_HANDLE_PREFIX_LEN`]; otherwise falls back to
/// the first 8 characters of `message_id`.
pub fn result_handle_prefix(message_id: &str) -> String {
    let segment = match message_id.rsplit_once('_') {
        Some((_, tail)) if tail.chars().count() >= MetadataStore::MIN_RESULT_HANDLE_PREFIX_LEN => {
            tail
        }
        _ => message_id,
    };
    segment.chars().take(8).collect()
}

impl MetadataStore {
    // ==========================================
    // Session Management & Persistence (M4)
    // ==========================================

    /// Create a new session record in SQLite, optionally scoped to a project.
    pub fn create_session(
        &self,
        id: &str,
        parent_session_id: Option<&str>,
        title: &str,
        project_id: Option<&str>,
    ) -> Result<SessionRecord> {
        let mut conn = self.conn()?;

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
        if let Some(project_id) = project_id {
            let project_exists = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM projects WHERE id = ?1)",
                params![project_id],
                |row| row.get::<_, bool>(0),
            )?;
            if !project_exists {
                anyhow::bail!("Project '{}' not found", project_id);
            }
        }

        let now = Self::now_secs();
        transaction.execute(
            "INSERT INTO sessions (id, parent_session_id, title, is_summarizing, project_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6)",
            params![id, parent_session_id, title, project_id, now as i64, now as i64],
        )?;
        if let Some(project_id) = project_id {
            transaction.execute(
                "UPDATE projects SET last_opened_at = ?1 WHERE id = ?2",
                params![now as i64, project_id],
            )?;
        }
        transaction.commit()?;

        Ok(SessionRecord {
            id: id.to_string(),
            parent_session_id: parent_session_id.map(|s| s.to_string()),
            title: title.to_string(),
            is_summarizing: false,
            project_id: project_id.map(|s| s.to_string()),
            created_at: now,
            updated_at: now,
        })
    }

    /// Retrieve a session record by ID.
    pub fn get_session(&self, session_id: &str) -> Result<Option<SessionRecord>> {
        let conn = self.conn()?;

        let mut stmt = conn.prepare(
            "SELECT id, parent_session_id, title, is_summarizing, created_at, updated_at, project_id
             FROM sessions WHERE id = ?1",
        )?;

        let mut rows = stmt.query(params![session_id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(super::session_from_row(row)?))
        } else {
            Ok(None)
        }
    }

    /// List all sessions sorted by updated_at descending.
    pub fn list_sessions(&self) -> Result<Vec<SessionRecord>> {
        let conn = self.conn()?;

        let mut stmt = conn.prepare(
            "SELECT id, parent_session_id, title, is_summarizing, created_at, updated_at, project_id
             FROM sessions ORDER BY updated_at DESC",
        )?;

        let rows = stmt.query_map([], super::session_from_row)?;

        let mut sessions = Vec::new();
        for r in rows {
            sessions.push(r?);
        }
        Ok(sessions)
    }

    /// Update a session's title.
    pub fn update_session_title(&self, session_id: &str, title: &str) -> Result<()> {
        let conn = self.conn()?;

        let now = Self::now_secs();
        conn.execute(
            "UPDATE sessions SET title = ?1, updated_at = ?2 WHERE id = ?3",
            params![title, now as i64, session_id],
        )?;
        Ok(())
    }

    /// Atomically claim a session for one background summarization attempt.
    /// The SQL predicate also coordinates independent owners sharing SQLite.
    pub fn try_claim_session_summarizing(&self, session_id: &str, attempt_id: u64) -> Result<bool> {
        let conn = self.conn()?;
        let changed = conn.execute(
            "UPDATE sessions SET is_summarizing = 1, summarizing_owner = ?1, summarizing_attempt = ?2 WHERE id = ?3 AND is_summarizing = 0",
            params![current_process_owner_id()?, attempt_id as i64, session_id],
        )?;
        Ok(changed == 1)
    }

    /// Release only the attempt that still owns the persisted claim.
    pub fn release_session_summarizing(&self, session_id: &str, attempt_id: u64) -> Result<bool> {
        let conn = self.conn()?;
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
        let mut conn = self.conn()?;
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
        let mut conn = self.conn()?;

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

        // FTS5 virtual tables ignore SQLite foreign-key cascades, so remove
        // episodic index rows explicitly inside the same deletion transaction.
        transaction.execute(
            "DELETE FROM episodic_turns_fts WHERE session_id = ?1",
            params![session_id],
        )?;
        transaction.execute(
            "DELETE FROM episodic_turns WHERE session_id = ?1",
            params![session_id],
        )?;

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
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;

        tx.execute(
            "INSERT INTO messages (id, session_id, parent_message_id, role, content, name, tool_call_id, tool_calls_json, sources_json, token_count, created_at, attachments_json, tool_outcome, scrubbed)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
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
                message.scrubbed as i64,
            ],
        )?;

        // Touch session updated_at
        let now = Self::now_secs();
        tx.execute(
            "UPDATE sessions SET updated_at = ?1 WHERE id = ?2",
            params![now as i64, &message.session_id],
        )?;

        tx.commit()?;
        Ok(())
    }

    /// Content hashes of every attachment any stored message references,
    /// so unreferenced files can be removed from the attachment store.
    pub fn referenced_attachment_ids(&self) -> Result<std::collections::HashSet<String>> {
        let conn = self.conn()?;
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
        let conn = self.conn()?;

        let mut stmt = conn.prepare(
            "SELECT id, session_id, parent_message_id, role, content, name, tool_call_id, tool_calls_json, sources_json, token_count, created_at, attachments_json, tool_outcome, COALESCE(scrubbed, 0)
             FROM messages WHERE session_id = ?1 ORDER BY created_at ASC, rowid ASC",
        )?;

        let rows = stmt.query_map(params![session_id], super::message_from_row)?;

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

        let branch = self.get_strict_branch_messages(session_id, leaf_message_id)?;
        let matches: Vec<&MessageRecord> = branch
            .iter()
            .filter(|msg| {
                msg.role == "tool"
                    && (msg.id == normalized
                        || msg.id.starts_with(normalized)
                        || msg
                            .id
                            .rsplit('_')
                            .next()
                            .is_some_and(|tail| tail.starts_with(normalized)))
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
    ///
    /// Preserves legacy multi-root sessions as one chronological context for UI display.
    pub fn get_branch_messages(
        &self,
        session_id: &str,
        leaf_message_id: Option<&str>,
    ) -> Result<Vec<MessageRecord>> {
        self.get_branch_messages_with_policy(session_id, leaf_message_id, true)
    }

    /// Reconstruct the strict linear ancestry from root to `leaf_message_id` (or latest leaf).
    ///
    /// Never widens a legacy multi-root session into sibling roots; disclosure and recall
    /// callers must use this so evidence from unrelated roots cannot leak across branches.
    pub fn get_strict_branch_messages(
        &self,
        session_id: &str,
        leaf_message_id: Option<&str>,
    ) -> Result<Vec<MessageRecord>> {
        self.get_branch_messages_with_policy(session_id, leaf_message_id, false)
    }

    fn get_branch_messages_with_policy(
        &self,
        session_id: &str,
        leaf_message_id: Option<&str>,
        allow_multi_root_chronological: bool,
    ) -> Result<Vec<MessageRecord>> {
        let all_messages = self.get_session_messages(session_id)?;
        if all_messages.is_empty() {
            return Ok(Vec::new());
        }

        // Older GUI builds persisted each turn as a separate root because the
        // active leaf was not restored when a session was selected. Preserve
        // that existing conversation history as one chronological context
        // until subsequent messages naturally link to the latest leaf.
        if allow_multi_root_chronological {
            let root_count = all_messages
                .iter()
                .filter(|message| message.parent_message_id.is_none())
                .count();
            if root_count > 1 {
                return Ok(all_messages);
            }
        }

        Self::select_lineage(all_messages, leaf_message_id)
    }

    /// Recall needs content and provenance, but never serialized media, calls or evidence.
    pub(super) fn recall_lineage(
        &self,
        session_id: &str,
        leaf: Option<&str>,
    ) -> Result<Vec<MessageRecord>> {
        let messages = {
            let conn = self.conn()?;
            // Preserve message_from_row's column order. Only implicit leaf selection
            // depends on chronological order.
            let mut sql = String::from(
                "SELECT id, session_id, parent_message_id, role, content, name,
                        NULL, NULL, NULL, 0, created_at, NULL, tool_outcome, COALESCE(scrubbed, 0)
                 FROM messages WHERE session_id = ?1",
            );
            if leaf.is_none() {
                sql.push_str(" ORDER BY created_at ASC, rowid ASC");
            }
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![session_id], super::message_from_row)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        Self::select_lineage(messages, leaf)
    }

    fn select_lineage(
        messages: Vec<MessageRecord>,
        leaf: Option<&str>,
    ) -> Result<Vec<MessageRecord>> {
        let positions: std::collections::HashMap<_, _> = messages
            .iter()
            .enumerate()
            .map(|(i, m)| (m.id.as_str(), i))
            .collect();
        let mut next = match leaf {
            Some(id) => positions.get(id).copied(),
            None => {
                let parents: std::collections::HashSet<_> = messages
                    .iter()
                    .filter_map(|m| m.parent_message_id.as_deref())
                    .collect();
                messages
                    .iter()
                    .rposition(|m| !parents.contains(m.id.as_str()))
                    .or_else(|| messages.len().checked_sub(1))
            }
        };
        let mut visited = vec![false; messages.len()];
        let mut indices = Vec::new();
        while let Some(i) = next {
            if visited[i] {
                anyhow::bail!(
                    "Cycle detected in session message lineage at '{}'",
                    messages[i].id
                );
            }
            visited[i] = true;
            indices.push(i);
            next = messages[i]
                .parent_message_id
                .as_deref()
                .and_then(|id| positions.get(id).copied());
        }
        drop(positions);
        // Move records in branch order without cloning their payloads.
        let mut slots: Vec<_> = messages.into_iter().map(Some).collect();
        let branch = indices
            .into_iter()
            .rev()
            .map(|i| slots[i].take().expect("lineage indices are unique"))
            .collect();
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
            visited: &mut std::collections::HashSet<String>,
        ) -> Vec<SessionTreeNode> {
            let mut nodes = Vec::new();
            if let Some(children) = by_parent.get(&parent_id) {
                for child in children {
                    if !visited.insert(child.id.clone()) {
                        continue;
                    }
                    let child_tree = build_subtree(Some(child.id.clone()), by_parent, visited);
                    nodes.push(SessionTreeNode {
                        message: child.clone(),
                        children: child_tree,
                    });
                }
            }
            nodes
        }

        let mut visited = std::collections::HashSet::new();
        Ok(build_subtree(None, &by_parent, &mut visited))
    }

    // ==========================================
    // Hierarchical Summary Storage (M4)
    // ==========================================

    /// Save a hierarchical summary (Level 1 or Level 2) into SQLite.
    pub fn save_summary(&self, summary: &SummaryRecord) -> Result<()> {
        let conn = self.conn()?;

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
        let mut conn = self.conn()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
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

    /// Capture the non-covered ancestors of a covered summary block from the
    /// live branch at input-read time. Covered records themselves must be
    /// captured by the caller from the exact slice fed to the summarizer;
    /// this walk only adds their parent chain (same session, following
    /// parent_message_id) so a later ancestor scrub/replacement is visible
    /// at publication. Sibling branches are never walked.
    pub fn capture_summary_source_ancestors(
        &self,
        session_id: &str,
        covered: &[MessageRecord],
    ) -> Result<Vec<MessageRecord>> {
        if covered.iter().any(|m| m.session_id != session_id) {
            anyhow::bail!("covered summary source belongs to a different session");
        }
        let all = self.get_session_messages(session_id)?;
        let by_id: HashMap<&str, &MessageRecord> =
            all.iter().map(|m| (m.id.as_str(), m)).collect();
        let mut seen: HashSet<String> = covered.iter().map(|m| m.id.clone()).collect();
        let mut ancestors = Vec::new();
        for msg in covered {
            let mut chain_seen: HashSet<&str> = HashSet::new();
            let mut next = msg.parent_message_id.as_deref();
            while let Some(parent_id) = next {
                if !chain_seen.insert(parent_id) {
                    anyhow::bail!(
                        "cycle in summary source ancestry at '{parent_id}'"
                    );
                }
                if seen.contains(parent_id) {
                    break;
                }
                let Some(parent) = by_id.get(parent_id) else {
                    break;
                };
                ancestors.push((*parent).clone());
                seen.insert(parent_id.to_string());
                next = parent.parent_message_id.as_deref();
            }
        }
        Ok(ancestors)
    }

    /// Publish a summary only if the exact covered sources, their captured
    /// ancestors, and the prior summaries it depended on are unchanged in
    /// the publication transaction, and the session title plus
    /// owner/attempt claim still match. Session updated_at and the total
    /// message count are intentionally not compared: a purely appended
    /// tail outside the covered prefix must not invalidate the summary,
    /// while a scrub (which retains the row) or any in-place replacement
    /// of a covered/ancestor/prior-summary row is rejected above.
    #[allow(clippy::too_many_arguments)]
    pub fn save_summary_if_snapshot_current(
        &self,
        summary: &SummaryRecord,
        expected_title: &str,
        expected_attempt_id: u64,
        covered_sources: &[MessageRecord],
        source_ancestors: &[MessageRecord],
        prior_summaries: &[SummaryRecord],
    ) -> Result<bool> {
        if covered_sources.is_empty()
            || covered_sources
                .iter()
                .chain(source_ancestors.iter())
                .any(|m| m.session_id != summary.session_id)
            || prior_summaries
                .iter()
                .any(|s| s.session_id != summary.session_id)
        {
            return Ok(false);
        }
        let mut conn = self.conn()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = transaction
            .query_row(
                "SELECT title, is_summarizing, summarizing_owner, summarizing_attempt FROM sessions WHERE id = ?1",
                params![&summary.session_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)? != 0,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<i64>>(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((title, is_summarizing, summarizing_owner, summarizing_attempt)) = current
        else {
            return Ok(false);
        };
        let current_owner = current_process_owner_id()?;
        if title != expected_title
            || !is_summarizing
            || summarizing_owner.as_deref() != Some(current_owner.as_str())
            || summarizing_attempt != Some(expected_attempt_id as i64)
        {
            return Ok(false);
        }
        const MESSAGE_SELECT: &str = "SELECT id, session_id, parent_message_id, role, content, name, tool_call_id, tool_calls_json, sources_json, token_count, created_at, attachments_json, tool_outcome, COALESCE(scrubbed, 0) FROM messages WHERE id = ?1";
        for expected in covered_sources.iter().chain(source_ancestors.iter()) {
            let live: Option<MessageRecord> = transaction
                .query_row(MESSAGE_SELECT, params![expected.id], super::message_from_row)
                .optional()?;
            if live.as_ref() != Some(expected) {
                return Ok(false);
            }
        }
        const SUMMARY_SELECT: &str = "SELECT id, session_id, level, start_message_id, end_message_id, summary_text, token_count, created_at, method, degraded, failure_reason FROM summaries WHERE id = ?1";
        for expected in prior_summaries {
            let live: Option<SummaryRecord> = transaction
                .query_row(SUMMARY_SELECT, params![expected.id], super::summary_from_row)
                .optional()?;
            if live.as_ref() != Some(expected) {
                return Ok(false);
            }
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
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, session_id, level, start_message_id, end_message_id, summary_text, token_count, created_at, method, degraded, failure_reason
             FROM summaries
             WHERE session_id = ?1 AND (?2 IS NULL OR level = ?2)
             ORDER BY level ASC, created_at ASC, rowid ASC",
        )?;
        let rows = stmt.query_map(
            params![session_id, level.map(|lvl| lvl as i64)],
            super::summary_from_row,
        )?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(
        session_id: &str,
        id: &str,
        parent: Option<&str>,
        role: &str,
        name: Option<&str>,
        content: &str,
        created_at: u64,
    ) -> MessageRecord {
        MessageRecord {
            id: id.to_string(),
            session_id: session_id.to_string(),
            parent_message_id: parent.map(str::to_string),
            role: role.to_string(),
            content: Some(content.to_string()),
            name: name.map(str::to_string),
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            scrubbed: false,
            token_count: 8,
            created_at,
        }
    }

    #[test]
    fn multi_root_legacy_session_preserves_display_but_strict_ancestry_isolates_disclosure() {
        let store = MetadataStore::open_in_memory().expect("in-memory metadata store");
        store.create_session("s1", None, "Multi-root", None).unwrap();

        // Root A (legacy disconnected root with distinct tool evidence).
        store
            .add_session_message(&msg(
                "s1",
                "root-a",
                None,
                "user",
                None,
                "Root A question",
                1,
            ))
            .unwrap();
        store
            .add_session_message(&msg(
                "s1",
                "tool-aaaaaaaa",
                Some("root-a"),
                "tool",
                Some("read_file"),
                "SECRET_ALPHA_EVIDENCE",
                2,
            ))
            .unwrap();

        // Root B (second disconnected root with its own tool evidence).
        store
            .add_session_message(&msg(
                "s1",
                "root-b",
                None,
                "user",
                None,
                "Root B question",
                3,
            ))
            .unwrap();
        store
            .add_session_message(&msg(
                "s1",
                "tool-bbbbbbbb",
                Some("root-b"),
                "tool",
                Some("read_file"),
                "SECRET_BETA_EVIDENCE",
                4,
            ))
            .unwrap();

        // Legacy chronological display still returns all messages across both roots.
        let legacy = store
            .get_branch_messages("s1", Some("tool-bbbbbbbb"))
            .unwrap();
        assert_eq!(legacy.len(), 4);

        // Strict ancestry returns only Root B's lineage.
        let strict_b = store
            .get_strict_branch_messages("s1", Some("tool-bbbbbbbb"))
            .unwrap();
        let strict_ids: Vec<&str> = strict_b.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(strict_ids, vec!["root-b", "tool-bbbbbbbb"]);

        // Stored-result lookup from Root B must NOT disclose Root A's tool output.
        assert_eq!(
            store
                .get_tool_message_in_branch("s1", Some("tool-bbbbbbbb"), "#rtool-aaaaaaaa")
                .unwrap(),
            None
        );
        assert_eq!(
            store
                .get_tool_message_in_branch("s1", Some("tool-bbbbbbbb"), "#rtool-bbbbbbbb")
                .unwrap(),
            Some(("read_file".to_string(), "SECRET_BETA_EVIDENCE".to_string()))
        );
    }

    #[test]
    fn summaries_with_equal_created_at_break_ties_by_rowid() {
        let store = MetadataStore::open_in_memory().unwrap();
        store.create_session("s1", None, "Ties", None).unwrap();

        let mk = |id: &str, level: usize, text: &str| SummaryRecord {
            id: id.to_string(),
            session_id: "s1".to_string(),
            level,
            start_message_id: None,
            end_message_id: None,
            summary_text: text.to_string(),
            token_count: 5,
            created_at: 1000,
            method: "llm".to_string(),
            degraded: false,
            failure_reason: None,
        };

        // Insert out of alphabetical order with identical created_at.
        store.save_summary(&mk("l1-z", 1, "first l1")).unwrap();
        store.save_summary(&mk("l1-a", 1, "second l1")).unwrap();
        store.save_summary(&mk("l2-z", 2, "first l2")).unwrap();
        store.save_summary(&mk("l2-a", 2, "second l2")).unwrap();

        let l1s = store.get_summaries("s1", Some(1)).unwrap();
        let l1_ids: Vec<&str> = l1s.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(l1_ids, vec!["l1-z", "l1-a"]);

        let all = store.get_summaries("s1", None).unwrap();
        let all_ids: Vec<&str> = all.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(all_ids, vec!["l1-z", "l1-a", "l2-z", "l2-a"]);
    }

    #[test]
    fn result_handle_prefix_and_lookup_disambiguate_shared_timestamp_ids() {
        let store = MetadataStore::open_in_memory().unwrap();
        store
            .create_session("s1", None, "Handle Prefix", None)
            .unwrap();

        let id1 = "msg_1765000001_aaaa1111-0000-4000-8000-000000000001";
        let id2 = "msg_1765000001_bbbb2222-0000-4000-8000-000000000002";
        assert_eq!(result_handle_prefix(id1), "aaaa1111");
        assert_eq!(result_handle_prefix(id2), "bbbb2222");
        assert_eq!(result_handle_prefix("tool-bbbbbbbb"), "tool-bbb");
        assert_eq!(result_handle_prefix("msg_123_short"), "msg_123_");

        store
            .add_session_message(&msg("s1", "u1", None, "user", None, "Run tools", 1))
            .unwrap();
        store
            .add_session_message(&msg(
                "s1",
                id1,
                Some("u1"),
                "tool",
                Some("read_file"),
                "FIRST_TOOL_RESULT",
                2,
            ))
            .unwrap();
        store
            .add_session_message(&msg(
                "s1",
                id2,
                Some(id1),
                "tool",
                Some("ripgrep_search"),
                "SECOND_TOOL_RESULT",
                3,
            ))
            .unwrap();

        let h1 = format!("#r{}", result_handle_prefix(id1));
        let h2 = format!("#r{}", result_handle_prefix(id2));
        assert_eq!(
            store
                .get_tool_message_in_branch("s1", Some(id2), &h1)
                .unwrap(),
            Some(("read_file".to_string(), "FIRST_TOOL_RESULT".to_string()))
        );
        assert_eq!(
            store
                .get_tool_message_in_branch("s1", Some(id2), &h2)
                .unwrap(),
            Some((
                "ripgrep_search".to_string(),
                "SECOND_TOOL_RESULT".to_string()
            ))
        );
    }
}
