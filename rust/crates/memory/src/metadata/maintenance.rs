use super::{MetadataStore, StorageStats};
use anyhow::{Context, Result};
use rusqlite::{params, Connection, Transaction, TransactionBehavior};

impl MetadataStore {
    // ==========================================
    // Storage Metrics & Data Portability (M8)
    // ==========================================

    /// Retrieve live database storage metrics across all tables.
    pub fn get_storage_stats(&self) -> Result<StorageStats> {
        let conn = self.conn()?;

        let document_count = count_rows(&conn, "SELECT COUNT(*) FROM documents")?;
        let chunk_count = count_rows(&conn, "SELECT COUNT(*) FROM chunks")?;
        let session_count = count_rows(&conn, "SELECT COUNT(*) FROM sessions")?;
        let message_count = count_rows(&conn, "SELECT COUNT(*) FROM messages")?;
        let summary_count = count_rows(&conn, "SELECT COUNT(*) FROM summaries")?;
        let trust_domain_count = count_rows(&conn, "SELECT COUNT(*) FROM source_trust")?;
        let scheduled_task_count = count_rows(&conn, "SELECT COUNT(*) FROM scheduled_tasks")?;
        let memory_count = count_rows(
            &conn,
            "SELECT COUNT(*) FROM explicit_memories WHERE state != 'forgotten'",
        )?;

        let page_count: i64 = conn.query_row("PRAGMA page_count", [], |r| r.get(0))?;
        let page_size: i64 = conn.query_row("PRAGMA page_size", [], |r| r.get(0))?;
        let database_size_bytes = (page_count * page_size).max(0) as u64;

        Ok(StorageStats {
            document_count: document_count as usize,
            chunk_count: chunk_count as usize,
            session_count: session_count as usize,
            message_count: message_count as usize,
            summary_count: summary_count as usize,
            trust_domain_count: trust_domain_count as usize,
            scheduled_task_count: scheduled_task_count as usize,
            memory_count: memory_count as usize,
            database_size_bytes,
        })
    }

    /// Export a single conversation session as formatted GitHub-Flavored Markdown.
    /// Scrubbed rows are filtered out before any text is assembled, so a
    /// legacy scrubbed row with populated fields contributes nothing.
    pub fn export_session_markdown(&self, session_id: &str) -> Result<String> {
        let session = self
            .get_session(session_id)?
            .ok_or_else(|| anyhow::anyhow!("Session '{}' not found", session_id))?;

        // Filter scrubbed rows before assembling any exported text, so
        // populated legacy fields on a scrubbed row cannot leak.
        let messages: Vec<_> = self
            .get_strict_branch_messages(session_id, None)?
            .into_iter()
            .filter(|message| !message.scrubbed)
            .collect();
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
                    "> **Level {} ({})** ({} tokens; method: {}; degraded: {}):\n>\n",
                    s.level, lvl, s.token_count, s.method, s.degraded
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
                "assistant" => "🤖 Pivon",
                "tool" => "🔧 Tool Output",
                "system" => "⚙️ System",
                _ => &msg.role,
            };

            md.push_str(&format!("### {}\n\n", role_name));

            if let Some(ref content) = msg.content {
                md.push_str(content);
                md.push_str("\n\n");
            }

            // Attachments are listed by name; their files stay in the store.
            for (name, kind) in attachment_names(msg.attachments_json.as_deref()) {
                md.push_str(&format!("📎 Attached {kind}: {name}\n\n"));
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

    /// Export a single conversation session as JSON. Scrubbed rows are
    /// filtered out before serialization, including legacy rows whose
    /// fields were never NULLed.
    pub fn export_session_json(&self, session_id: &str) -> Result<String> {
        let session = self
            .get_session(session_id)?
            .ok_or_else(|| anyhow::anyhow!("Session '{}' not found", session_id))?;

        // Filter scrubbed rows before assembling any exported text, so
        // populated legacy fields on a scrubbed row cannot leak.
        let messages: Vec<_> = self
            .get_strict_branch_messages(session_id, None)?
            .into_iter()
            .filter(|message| !message.scrubbed)
            .collect();
        let summaries = self.get_summaries(session_id, None)?;

        let payload = serde_json::json!({
            "session": session,
            "messages": messages,
            "summaries": summaries,
            "exported_at": Self::now_secs(),
        });

        serde_json::to_string_pretty(&payload).context("Failed to serialize session export JSON")
    }

    /// Clear all conversation sessions, messages, and summaries.
    pub fn clear_session_history(&self) -> Result<()> {
        let mut conn = self.conn()?;
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        reject_pending_conversation_candidates(&transaction, None)?;
        transaction.execute_batch(
            "DELETE FROM file_batch_steps;
             DELETE FROM file_batch_runs;
             DELETE FROM episodic_turns_fts;
             DELETE FROM episodic_turns;
             DELETE FROM summaries;
             DELETE FROM messages;
             DELETE FROM sessions;",
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Reset source trust scores to curated authoritative seeds while preserving
    /// explicit user domain preferences.
    pub fn reset_trust_scores_to_curated(&self) -> Result<usize> {
        let mut conn = self.conn()?;

        let tx = conn.transaction()?;
        tx.execute("DELETE FROM source_trust", [])?;

        let seeds = crate::trust::seeds::get_curated_seed_domains();
        let count = seeds.len();

        {
            let mut stmt = tx.prepare(
                "INSERT INTO source_trust (
                    domain, trust_score, total_ratings, feedback_sum, feedback_count,
                    prior_score, prior_weight, statistics_version
                 ) VALUES (?1, ?2, 0, 0.0, 0, ?2, ?3, 1)",
            )?;
            for (domain, score, ratings) in seeds {
                stmt.execute(params![domain, score, ratings as f64])?;
            }
        }

        tx.commit()?;
        Ok(count)
    }
}

pub(super) fn reject_pending_conversation_candidates(
    transaction: &Transaction<'_>,
    source_session_id: Option<&str>,
) -> Result<usize> {
    let pending = if let Some(session_id) = source_session_id {
        let mut statement = transaction.prepare(
            "SELECT id, revision FROM explicit_memories
             WHERE provenance = 'conversation' AND state = 'candidate'
               AND (source_session_id = ?1 OR source_message_id IN (
                   SELECT id FROM messages WHERE session_id = ?1
               ))",
        )?;
        let rows = statement
            .query_map([session_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    } else {
        let mut statement = transaction.prepare(
            "SELECT id, revision FROM explicit_memories
             WHERE provenance = 'conversation' AND state = 'candidate'",
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };

    let now = MetadataStore::now_secs();
    for (id, previous_revision) in &pending {
        let revision = previous_revision
            .checked_add(1)
            .context("explicit memory revision overflow while scrubbing deleted conversation")?;
        let revision_sql = i64::try_from(revision)
            .context("explicit memory revision exceeds SQLite integer range")?;
        let changed = transaction.execute(
            "UPDATE explicit_memories
             SET memory_key = NULL, content = NULL, state = 'rejected',
                 source_session_id = NULL, source_message_id = NULL,
                 revision = ?1, updated_at = ?2
             WHERE id = ?3 AND state = 'candidate' AND provenance = 'conversation'",
            params![revision_sql, now as i64, id],
        )?;
        if changed != 1 {
            anyhow::bail!("pending conversation memory changed during deletion scrub");
        }
        transaction.execute(
            "INSERT INTO explicit_memory_revisions (memory_id, revision, changed_at, change_kind)
             VALUES (?1, ?2, ?3, 'updated')",
            params![id, revision_sql, now as i64],
        )?;
    }
    Ok(pending.len())
}

fn count_rows(conn: &Connection, query: &str) -> Result<i64> {
    conn.query_row(query, [], |row| row.get(0))
        .context("failed to read SQLite storage count")
}

pub(super) fn escape_like_pattern(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// `(name, kind)` of each attachment in a message's stored list.
fn attachment_names(json: Option<&str>) -> Vec<(String, String)> {
    let Some(list) = json.and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
    else {
        return Vec::new();
    };
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            Some((
                item.get("name")?.as_str()?.to_string(),
                item.get("kind")
                    .and_then(|kind| kind.as_str())
                    .unwrap_or("file")
                    .to_string(),
            ))
        })
        .collect()
}
