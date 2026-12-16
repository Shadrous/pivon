use super::{
    load_memory, new_memory_id, unix_time, validate_text, MemoryProvenance, MemoryRecord,
    MemoryScope, MemoryState, MetadataStore,
};
use anyhow::{bail, Context, Result};
use rusqlite::{params, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const MAX_CANDIDATES_PER_SOURCE: usize = 8;

/// Content-free fingerprint of the durable memory revision lineage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryRevisionEpoch([u8; 32]);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryCandidateCreation {
    Created(Vec<MemoryRecord>),
    Stale,
}

/// A strictly source-grounded conversation candidate. `evidence` must be an
/// exact substring of the persisted user message and `text` must equal it.
/// Keeping the proposed fact verbatim prevents the extractor from turning an
/// interpretation into a personal fact.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewMemoryCandidate {
    pub key: String,
    pub text: String,
    pub evidence: String,
}

/// Optional user correction applied atomically while confirming a candidate.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryCandidateCorrection {
    pub key: String,
    pub text: String,
}

impl MetadataStore {
    /// Capture a content-free snapshot of durable memory revisions before
    /// starting slow inference. Persistence compares it again transactionally.
    pub fn memory_revision_epoch(&self) -> Result<MemoryRevisionEpoch> {
        let conn = self.conn()?;
        revision_epoch(&conn)
    }

    /// Create unconfirmed conversation candidates for one persisted user
    /// message. Tool, assistant and missing messages are rejected at the
    /// storage boundary even if an extractor or caller supplies their IDs.
    /// The expected epoch prevents a slow extraction from restoring a fact
    /// after any durable memory mutation, including a forget of a deduped fact
    /// whose source is a different message.
    pub fn create_conversation_memory_candidates(
        &self,
        source_session_id: &str,
        source_message_id: &str,
        expected_epoch: &MemoryRevisionEpoch,
        candidates: Vec<NewMemoryCandidate>,
    ) -> Result<MemoryCandidateCreation> {
        if candidates.is_empty() {
            return Ok(MemoryCandidateCreation::Created(Vec::new()));
        }
        if candidates.len() > MAX_CANDIDATES_PER_SOURCE {
            bail!(
                "conversation memory extraction returned more than {MAX_CANDIDATES_PER_SOURCE} candidates"
            );
        }

        let source_session_id = source_session_id.trim();
        let source_message_id = source_message_id.trim();
        if source_session_id.is_empty() || source_message_id.is_empty() {
            bail!("conversation memory candidates require a source session and message");
        }

        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if revision_epoch(&tx)? != *expected_epoch {
            return Ok(MemoryCandidateCreation::Stale);
        }
        let source_row: Option<(Option<String>, i64)> = tx
            .query_row(
                "SELECT content, COALESCE(scrubbed, 0) FROM messages
                 WHERE id = ?1 AND session_id = ?2 AND role = 'user'",
                params![source_message_id, source_session_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let source_text = match source_row {
            Some((_, scrubbed)) if scrubbed != 0 => {
                // Source turn was permanently scrubbed via Forget = Deletion;
                // ignore any late background candidate extraction for it.
                tx.commit()?;
                return Ok(MemoryCandidateCreation::Created(Vec::new()));
            }
            Some((Some(text), _)) => text,
            _ => bail!("conversation memory source must be a persisted user-authored message"),
        };

        for candidate in &candidates {
            validate_text(&candidate.key, &candidate.text)?;
            let evidence = candidate.evidence.trim();
            if evidence.is_empty() || candidate.text.trim() != evidence {
                bail!("conversation memory text must exactly match its user-authored evidence");
            }
            if !source_text.contains(evidence) {
                bail!("conversation memory evidence is not present in its user-authored source");
            }
        }

        // One source message is processed as one atomic batch. Any existing
        // memory link, including a rejected or forgotten tombstone, makes a
        // repeated/late extraction for this source a no-op.
        let already_processed: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM explicit_memories WHERE source_message_id = ?1)",
            params![source_message_id],
            |row| row.get(0),
        )?;
        if already_processed {
            tx.commit()?;
            return Ok(MemoryCandidateCreation::Created(Vec::new()));
        }

        let mut existing_statement = tx.prepare(
            "SELECT content FROM explicit_memories
             WHERE scope_kind = 'global' AND state IN ('confirmed', 'candidate')
               AND content IS NOT NULL",
        )?;
        let existing_rows = existing_statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut seen_text = existing_rows
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .map(|text| normalize_duplicate_text(&text))
            .collect::<std::collections::HashSet<_>>();
        drop(existing_statement);

        let now = unix_time()?;
        let scope = MemoryScope::Global;
        let (scope_kind, project_root, scope_session_id) = scope.db_parts();
        let mut records = Vec::new();
        for candidate in candidates {
            let key = candidate.key.trim();
            let text = candidate.text.trim();
            if !seen_text.insert(normalize_duplicate_text(text)) {
                continue;
            }

            let id = new_memory_id(now);
            tx.execute(
                "INSERT INTO explicit_memories
                    (id, memory_key, content, scope_kind, project_root, scope_session_id,
                     source_session_id, source_message_id, provenance, state, revision, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'conversation', 'candidate', 1, ?9, ?9)",
                params![
                    id,
                    key,
                    text,
                    scope_kind,
                    project_root,
                    scope_session_id,
                    source_session_id,
                    source_message_id,
                    now as i64,
                ],
            )?;
            tx.execute(
                "INSERT INTO explicit_memory_revisions (memory_id, revision, changed_at, change_kind)
                 VALUES (?1, 1, ?2, 'created')",
                params![id, now as i64],
            )?;
            records.push(load_memory(&tx, &id)?.context("new memory candidate was not persisted")?);
        }
        tx.commit()?;
        Ok(MemoryCandidateCreation::Created(records))
    }

    /// Confirm a reviewed candidate, optionally correcting it or replacing an
    /// existing confirmed memory in the same scope. A stale source tombstone
    /// prevents queued extraction from being confirmed after forget/reject.
    pub fn accept_memory_candidate(
        &self,
        id: &str,
        expected_scope: MemoryScope,
        correction: Option<MemoryCandidateCorrection>,
        supersedes_memory_id: Option<&str>,
    ) -> Result<MemoryRecord> {
        let expected_scope = expected_scope.normalize()?;
        let now = unix_time()?;
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let candidate = load_memory(&tx, id)?.context("memory candidate ID does not exist")?;
        if candidate.scope != expected_scope {
            bail!("memory candidate scope does not match the requested scope");
        }
        if candidate.provenance != MemoryProvenance::Conversation
            || candidate.state != MemoryState::Candidate
        {
            bail!("only pending conversation candidates can be confirmed");
        }
        let (Some(source_session_id), Some(source_message_id)) = (
            candidate.source_session_id.as_deref(),
            candidate.source_message_id.as_deref(),
        ) else {
            bail!("memory candidate has no verifiable user-authored source");
        };
        validate_user_source(&tx, source_session_id, source_message_id)?;

        let (key, text) = correction
            .map(|correction| (correction.key, correction.text))
            .unwrap_or_else(|| {
                (
                    candidate.key.clone().unwrap_or_default(),
                    candidate.text.clone().unwrap_or_default(),
                )
            });
        validate_text(&key, &text)?;

        if let Some(superseded_id) = supersedes_memory_id {
            if superseded_id == id {
                bail!("a candidate cannot supersede itself");
            }
            let existing = load_memory(&tx, superseded_id)?
                .context("memory selected for replacement does not exist")?;
            if existing.scope != expected_scope || existing.state != MemoryState::Confirmed {
                bail!("replacement target must be a confirmed memory in the same scope");
            }
            ensure_no_confirmed_duplicate(&tx, &text, superseded_id)?;
            let revision = existing
                .revision
                .checked_add(1)
                .context("memory revision overflow")?;
            let changed = tx.execute(
                "UPDATE explicit_memories
                 SET memory_key = ?1, content = ?2, source_session_id = ?3,
                     source_message_id = ?4, provenance = 'conversation',
                     revision = ?5, updated_at = ?6
                 WHERE id = ?7 AND state = 'confirmed'",
                params![
                    key.trim(),
                    text.trim(),
                    source_session_id,
                    source_message_id,
                    revision as i64,
                    now as i64,
                    superseded_id,
                ],
            )?;
            if changed != 1 {
                bail!("replacement target changed or disappeared during review");
            }
            insert_revision(&tx, superseded_id, revision, now, "updated")?;
            reject_candidate_row(&tx, &candidate, now)?;
            let updated = load_memory(&tx, superseded_id)?
                .context("updated replacement memory was not persisted")?;
            tx.commit()?;
            return Ok(updated);
        }

        ensure_no_confirmed_duplicate(&tx, &text, id)?;
        let revision = candidate
            .revision
            .checked_add(1)
            .context("memory revision overflow")?;
        let changed = tx.execute(
            "UPDATE explicit_memories
             SET memory_key = ?1, content = ?2, state = 'confirmed', revision = ?3, updated_at = ?4
             WHERE id = ?5 AND state = 'candidate'",
            params![key.trim(), text.trim(), revision as i64, now as i64, id],
        )?;
        if changed != 1 {
            bail!("memory candidate changed or disappeared during review");
        }
        insert_revision(&tx, id, revision, now, "updated")?;
        let confirmed = load_memory(&tx, id)?.context("confirmed memory was not persisted")?;
        tx.commit()?;
        Ok(confirmed)
    }

    /// Reject a candidate and erase its proposed fact while retaining its
    /// source link as a content-free marker against repeated extraction.
    pub fn reject_memory_candidate(&self, id: &str) -> Result<MemoryRecord> {
        let now = unix_time()?;
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let candidate = load_memory(&tx, id)?.context("memory candidate ID does not exist")?;
        if candidate.state == MemoryState::Rejected {
            tx.commit()?;
            return Ok(candidate);
        }
        if candidate.state != MemoryState::Candidate
            || candidate.provenance != MemoryProvenance::Conversation
        {
            bail!("only pending conversation candidates can be rejected");
        }
        reject_candidate_row(&tx, &candidate, now)?;
        let rejected = load_memory(&tx, id)?.context("rejected candidate was not persisted")?;
        tx.commit()?;
        Ok(rejected)
    }

    /// Dismiss a single redundant/duplicate pending candidate without
    /// invalidating unrelated sibling candidates from the same source message.
    pub fn dismiss_duplicate_candidate(&self, id: &str) -> Result<bool> {
        let now = unix_time()?;
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(candidate) = load_memory(&tx, id)? else {
            return Ok(false);
        };
        if candidate.state != MemoryState::Candidate
            || candidate.provenance != MemoryProvenance::Conversation
        {
            return Ok(false);
        }
        reject_candidate_row(&tx, &candidate, now)?;
        tx.commit()?;
        Ok(true)
    }
}

fn revision_epoch(conn: &rusqlite::Connection) -> Result<MemoryRevisionEpoch> {
    let mut statement = conn.prepare(
        "SELECT memory_id, revision, changed_at, change_kind
         FROM explicit_memory_revisions ORDER BY memory_id ASC, revision ASC",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;
    let mut digest = Sha256::new();
    for row in rows {
        let (memory_id, revision, changed_at, change_kind) = row?;
        digest.update((memory_id.len() as u64).to_le_bytes());
        digest.update(memory_id.as_bytes());
        digest.update(revision.to_le_bytes());
        digest.update(changed_at.to_le_bytes());
        digest.update((change_kind.len() as u64).to_le_bytes());
        digest.update(change_kind.as_bytes());
    }
    Ok(MemoryRevisionEpoch(digest.finalize().into()))
}

fn validate_user_source(tx: &Transaction<'_>, session_id: &str, message_id: &str) -> Result<()> {
    let role: Option<String> = tx
        .query_row(
            "SELECT role FROM messages WHERE id = ?1 AND session_id = ?2",
            params![message_id, session_id],
            |row| row.get(0),
        )
        .optional()?;
    if role.as_deref() != Some("user") {
        bail!("conversation memory source is missing or is not user-authored");
    }
    Ok(())
}

fn ensure_no_confirmed_duplicate(tx: &Transaction<'_>, text: &str, except_id: &str) -> Result<()> {
    let normalized = normalize_duplicate_text(text);
    let mut statement = tx.prepare(
        "SELECT id, content FROM explicit_memories
         WHERE scope_kind = 'global' AND state = 'confirmed' AND id != ?1 AND content IS NOT NULL",
    )?;
    let rows = statement.query_map(params![except_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (existing_id, existing_text) = row?;
        if normalize_duplicate_text(&existing_text) == normalized {
            bail!("memory duplicates already confirmed record {existing_id}");
        }
    }
    Ok(())
}

fn normalize_duplicate_text(text: &str) -> String {
    text.split_whitespace()
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

fn reject_candidate_row(tx: &Transaction<'_>, candidate: &MemoryRecord, now: u64) -> Result<()> {
    let revision = candidate
        .revision
        .checked_add(1)
        .context("memory revision overflow")?;
    let changed = tx.execute(
        "UPDATE explicit_memories
         SET memory_key = NULL, content = NULL, state = 'rejected', revision = ?1, updated_at = ?2
         WHERE id = ?3 AND state = 'candidate'",
        params![revision as i64, now as i64, candidate.id],
    )?;
    if changed != 1 {
        bail!("memory candidate changed or disappeared during rejection");
    }
    insert_revision(tx, &candidate.id, revision, now, "updated")
}

fn insert_revision(
    tx: &Transaction<'_>,
    id: &str,
    revision: u64,
    now: u64,
    kind: &str,
) -> Result<()> {
    tx.execute(
        "INSERT INTO explicit_memory_revisions (memory_id, revision, changed_at, change_kind)
         VALUES (?1, ?2, ?3, ?4)",
        params![id, revision as i64, now as i64, kind],
    )?;
    Ok(())
}

/// A forgotten conversation fact invalidates every still-pending candidate
/// sourced from that same user message. The forget transaction also keeps the
/// durable source tombstone, so a queued result that arrives later is skipped.
pub(super) fn invalidate_pending_candidates(
    tx: &Transaction<'_>,
    source_message_id: &str,
    except_id: &str,
    now: u64,
) -> Result<()> {
    let mut statement = tx.prepare(
        "SELECT id, revision FROM explicit_memories
         WHERE source_message_id = ?1 AND id != ?2
           AND provenance = 'conversation' AND state = 'candidate'",
    )?;
    let rows = statement.query_map(params![source_message_id, except_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64))
    })?;
    let pending = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    drop(statement);
    for (id, previous_revision) in pending {
        let revision = previous_revision
            .checked_add(1)
            .context("memory revision overflow")?;
        tx.execute(
            "UPDATE explicit_memories
             SET memory_key = NULL, content = NULL, state = 'rejected', revision = ?1, updated_at = ?2
             WHERE id = ?3 AND state = 'candidate'",
            params![revision as i64, now as i64, id],
        )?;
        insert_revision(tx, &id, revision, now, "updated")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seeded_store() -> MetadataStore {
        let store = MetadataStore::open_in_memory().unwrap();
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO sessions (id, title, created_at, updated_at)
                 VALUES ('source-session', 'candidate test', 1, 1)",
                [],
            )
            .unwrap();
            for (id, role, content) in [
                ("user-message", "user", "I prefer concise answers."),
                ("tool-message", "tool", "The user lives in Paris."),
            ] {
                conn.execute(
                    "INSERT INTO messages (id, session_id, role, content, token_count, created_at)
                     VALUES (?1, 'source-session', ?2, ?3, 1, 1)",
                    params![id, role, content],
                )
                .unwrap();
            }
        }
        store
    }

    fn candidate(key: &str, text: &str) -> NewMemoryCandidate {
        NewMemoryCandidate {
            key: key.into(),
            text: text.into(),
            evidence: text.into(),
        }
    }

    fn create_for(
        store: &MetadataStore,
        source_message_id: &str,
        rows: Vec<NewMemoryCandidate>,
    ) -> Result<Vec<MemoryRecord>> {
        let epoch = store.memory_revision_epoch()?;
        match store.create_conversation_memory_candidates(
            "source-session",
            source_message_id,
            &epoch,
            rows,
        )? {
            MemoryCandidateCreation::Created(records) => Ok(records),
            MemoryCandidateCreation::Stale => bail!("test candidate source changed"),
        }
    }

    fn create(store: &MetadataStore, rows: Vec<NewMemoryCandidate>) -> Result<Vec<MemoryRecord>> {
        create_for(store, "user-message", rows)
    }

    #[test]
    fn candidates_require_exact_user_evidence_and_remain_invisible_until_reviewed() {
        let store = seeded_store();
        let record = create(
            &store,
            vec![candidate("response_style", "I prefer concise answers.")],
        )
        .unwrap()
        .remove(0);
        assert_eq!(record.state, MemoryState::Candidate);
        assert_eq!(record.provenance, MemoryProvenance::Conversation);
        assert_eq!(record.source_message_id.as_deref(), Some("user-message"));
        assert!(store
            .list_memories(crate::metadata::explicit_memory::MemoryFilter {
                state: Some(MemoryState::Confirmed),
                ..Default::default()
            })
            .unwrap()
            .is_empty());

        assert!(store
            .create_conversation_memory_candidates(
                "source-session",
                "tool-message",
                &store.memory_revision_epoch().unwrap(),
                vec![candidate("location", "The user lives in Paris.")],
            )
            .is_err());
        assert!(create(
            &store,
            vec![NewMemoryCandidate {
                key: "inferred_style".into(),
                text: "The user likes concise answers".into(),
                evidence: "I prefer concise answers.".into(),
            }],
        )
        .is_err());
    }

    #[test]
    fn forget_of_a_deduplicated_fact_invalidates_an_inflight_other_source_extraction() {
        let store = seeded_store();
        store
            .add_session_message(&crate::metadata::MessageRecord {
                id: "other-source-message".into(),
                session_id: "source-session".into(),
                parent_message_id: None,
                role: "user".into(),
                content: Some("I prefer concise answers.".into()),
                name: None,
                tool_call_id: None,
                tool_calls_json: None,
                sources_json: None,
                attachments_json: None,
                tool_outcome: None,
                scrubbed: false,
                token_count: 1,
                created_at: 2,
            })
            .unwrap();
        let existing = store
            .remember_memory(super::super::NewMemory {
                key: "response_style".into(),
                text: "I prefer concise answers.".into(),
                scope: MemoryScope::Global,
                source_session_id: Some("source-session".into()),
                source_message_id: Some("other-source-message".into()),
                provenance: MemoryProvenance::Conversation,
            })
            .unwrap();
        let extraction_epoch = store.memory_revision_epoch().unwrap();

        assert!(store
            .forget_memory(&existing.id, MemoryScope::Global)
            .unwrap());

        let outcome = store
            .create_conversation_memory_candidates(
                "source-session",
                "user-message",
                &extraction_epoch,
                vec![candidate("response_style", "I prefer concise answers.")],
            )
            .unwrap();
        assert_eq!(outcome, MemoryCandidateCreation::Stale);
        assert!(store
            .list_memories(crate::metadata::explicit_memory::MemoryFilter {
                state: Some(MemoryState::Candidate),
                ..Default::default()
            })
            .unwrap()
            .is_empty());
        let tombstone = store
            .list_memories(crate::metadata::explicit_memory::MemoryFilter {
                include_forgotten: true,
                ..Default::default()
            })
            .unwrap()
            .into_iter()
            .find(|memory| memory.id == existing.id)
            .unwrap();
        assert_eq!(tombstone.state, MemoryState::Forgotten);
        assert_eq!(tombstone.text, None);
    }

    #[test]
    fn acceptance_can_correct_and_rejection_scrubs_then_blocks_stale_extraction() {
        let store = seeded_store();
        let records = create(
            &store,
            vec![
                candidate("response_style", "I prefer concise answers."),
                candidate("answer_tone", "I prefer concise answers."),
            ],
        )
        .unwrap();
        assert_eq!(records.len(), 1, "duplicate facts are collapsed");
        let accepted = store
            .accept_memory_candidate(
                &records[0].id,
                MemoryScope::Global,
                Some(MemoryCandidateCorrection {
                    key: "response_style".into(),
                    text: "Keep replies concise.".into(),
                }),
                None,
            )
            .unwrap();
        assert_eq!(accepted.state, MemoryState::Confirmed);
        assert_eq!(accepted.text.as_deref(), Some("Keep replies concise."));
        assert_eq!(accepted.revision, 2);

        let rejected_source = "second-message";
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO messages (id, session_id, role, content, token_count, created_at)
                 VALUES (?1, 'source-session', 'user', 'I enjoy quiet mornings.', 1, 2)",
                params![rejected_source],
            )
            .unwrap();
        }
        let rejected = create_for(
            &store,
            rejected_source,
            vec![candidate("routine", "I enjoy quiet mornings.")],
        )
        .unwrap()
        .remove(0);
        let rejected = store.reject_memory_candidate(&rejected.id).unwrap();
        assert_eq!(rejected.state, MemoryState::Rejected);
        assert_eq!(rejected.key, None);
        assert_eq!(rejected.text, None);
        assert!(create_for(
            &store,
            rejected_source,
            vec![candidate("routine", "I enjoy quiet mornings.")],
        )
        .unwrap()
        .is_empty());
    }

    #[test]
    fn rejecting_one_candidate_preserves_unrelated_sibling_candidates() {
        let store = seeded_store();
        let extra = "I also prefer short lists.";
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "UPDATE messages SET content = ?1 WHERE id = 'user-message'",
                params![format!("I prefer concise answers. {extra}")],
            )
            .unwrap();
        }
        let records = create(
            &store,
            vec![
                candidate("response_style", "I prefer concise answers."),
                candidate("list_style", extra),
            ],
        )
        .unwrap();
        assert_eq!(records.len(), 2);

        let rejected = store.reject_memory_candidate(&records[0].id).unwrap();
        assert_eq!(rejected.state, MemoryState::Rejected);

        let pending = store
            .list_memories(crate::metadata::explicit_memory::MemoryFilter {
                state: Some(MemoryState::Candidate),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, records[1].id);
        assert_eq!(pending[0].text.as_deref(), Some(extra));

        let confirmed = store
            .accept_memory_candidate(&records[1].id, MemoryScope::Global, None, None)
            .unwrap();
        assert_eq!(confirmed.state, MemoryState::Confirmed);
        assert_eq!(confirmed.text.as_deref(), Some(extra));
    }

    #[test]
    fn forgetting_a_conversation_memory_invalidates_sibling_candidates_and_late_output() {
        let store = seeded_store();
        let extra = "I also prefer short lists.";
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "UPDATE messages SET content = ?1 WHERE id = 'user-message'",
                params![format!("I prefer concise answers. {extra}")],
            )
            .unwrap();
        }
        let records = create(
            &store,
            vec![
                candidate("response_style", "I prefer concise answers."),
                candidate("list_style", extra),
            ],
        )
        .unwrap();
        assert_eq!(records.len(), 2);
        assert!(store
            .forget_memory(&records[0].id, MemoryScope::Global)
            .unwrap());
        let sibling = store
            .list_memories(crate::metadata::explicit_memory::MemoryFilter {
                state: Some(MemoryState::Rejected),
                ..Default::default()
            })
            .unwrap()
            .into_iter()
            .find(|record| record.id == records[1].id)
            .expect("pending sibling is scrubbed and retained as a marker");
        assert_eq!(sibling.text, None);
        assert!(create(
            &store,
            vec![candidate("response_style", "I prefer concise answers.")],
        )
        .unwrap()
        .is_empty());
        assert!(store
            .accept_memory_candidate(&records[1].id, MemoryScope::Global, None, None)
            .is_err());
    }

    #[test]
    fn candidate_can_supersede_confirmed_memory_with_revision_lineage() {
        let store = seeded_store();
        let old = store
            .remember_memory(super::super::NewMemory {
                key: "response_style".into(),
                text: "Use long detailed answers.".into(),
                scope: MemoryScope::Global,
                source_session_id: None,
                source_message_id: None,
                provenance: MemoryProvenance::ExplicitUser,
            })
            .unwrap();
        let candidate = create(
            &store,
            vec![candidate("response_style", "I prefer concise answers.")],
        )
        .unwrap()
        .remove(0);
        let updated = store
            .accept_memory_candidate(&candidate.id, MemoryScope::Global, None, Some(&old.id))
            .unwrap();
        assert_eq!(updated.id, old.id);
        assert_eq!(updated.revision, 2);
        assert_eq!(updated.text.as_deref(), Some("I prefer concise answers."));
        let candidate = store
            .list_memories(crate::metadata::explicit_memory::MemoryFilter {
                include_forgotten: true,
                ..Default::default()
            })
            .unwrap()
            .into_iter()
            .find(|memory| memory.id == candidate.id)
            .unwrap();
        assert_eq!(candidate.state, MemoryState::Rejected);
        assert_eq!(candidate.text, None);
        assert_eq!(
            store
                .conn
                .lock()
                .unwrap()
                .query_row(
                    "SELECT COUNT(*) FROM explicit_memory_revisions WHERE memory_id = ?1",
                    [&old.id],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
            2
        );
    }
}
