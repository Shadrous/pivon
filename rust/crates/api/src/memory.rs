use anyhow::Result;
use pivon_memory::metadata::explicit_memory::{MemoryCandidateCorrection, MemoryState};
use pivon_memory::{
    MemoryFilter, MemoryRecord, MemoryScope, MemoryUpdate, MetadataStore, NewMemory,
};

fn with_configured_memory_store<T>(
    operation: impl FnOnce(&MetadataStore) -> Result<T>,
) -> Result<T> {
    let runtime = crate::chat::get_runtime_services()?;
    let store = runtime.metadata_store();
    operation(&store)
}

/// List explicit memories from the configured application database.
pub fn list_memories(filter: MemoryFilter) -> Result<Vec<MemoryRecord>> {
    with_configured_memory_store(|store| store.list_memories(filter))
}

/// Persist one user-requested memory in the configured application database.
pub fn remember_memory(input: NewMemory) -> Result<MemoryRecord> {
    with_configured_memory_store(|store| store.remember_memory(input))
}

/// Replace a memory's current key/text while retaining its ID and revision trail.
pub fn update_memory(id: String, update: MemoryUpdate) -> Result<MemoryRecord> {
    with_configured_memory_store(|store| store.update_memory(&id, update))
}

/// Erase a memory's key/text from the configured application database.
pub fn forget_memory(id: String, scope: MemoryScope) -> Result<bool> {
    with_configured_memory_store(|store| {
        let forgotten = store.forget_memory(&id, scope)?;
        if forgotten {
            if let Err(error) = crate::attachments::remove_unreferenced(store) {
                tracing::warn!(
                    "Failed to prune unreferenced attachments after forget_memory: {error}"
                );
            }
        }
        Ok(forgotten)
    })
}

/// Permanently forget a conversation turn (`Forget = Deletion` contract):
/// scrubs `messages.content`, attachments, tool-call arguments, source snippets,
/// and derived recall excerpts, removes it from FTS5 and MiniLM episodic
/// indexes, clears derived session summaries, forgets linked explicit memories,
/// and deletes any now-unreferenced attachment files on disk.
pub fn forget_message(message_id: String) -> Result<bool> {
    with_configured_memory_store(|store| {
        let forgotten = store.forget_message(&message_id)?;
        if forgotten {
            if let Err(error) = crate::attachments::remove_unreferenced(store) {
                tracing::warn!(
                    "Failed to prune unreferenced attachments after forget_message: {error}"
                );
            }
        }
        Ok(forgotten)
    })
}

/// Rebuild the hybrid episodic conversation index from non-scrubbed turns.
pub fn rebuild_episodic_index(session_id: Option<String>) -> Result<usize> {
    let config = crate::settings::get_config();
    let embedder = pivon_core::minilm::ensure_active_embedder(&config);
    with_configured_memory_store(|store| {
        store.rebuild_episodic_index(session_id.as_deref(), |text| {
            embedder.as_ref().and_then(|e| {
                e.embed_text_sync(text)
                    .ok()
                    .map(|v| (v, pivon_memory::ONNX_MINILM_MODEL_NAME.to_string()))
            })
        })
    })
}

/// List only unconfirmed conversation-derived facts awaiting user review.
pub fn list_memory_candidates() -> Result<Vec<MemoryRecord>> {
    with_configured_memory_store(|store| {
        store.list_memories(MemoryFilter {
            state: Some(MemoryState::Candidate),
            ..MemoryFilter::default()
        })
    })
}

/// Confirm a reviewed candidate, optionally applying an explicit correction
/// or replacing an existing confirmed memory in the same scope.
pub fn accept_memory_candidate(
    id: String,
    scope: MemoryScope,
    correction: Option<MemoryCandidateCorrection>,
    supersedes_memory_id: Option<String>,
) -> Result<MemoryRecord> {
    let record = with_configured_memory_store(|store| {
        store.accept_memory_candidate(&id, scope, correction, supersedes_memory_id.as_deref())
    })?;
    crate::chat::count_usage_signal("memory_review", "memory_candidate_saved");
    Ok(record)
}

/// Reject a pending conversation candidate and erase its proposed fact text.
pub fn reject_memory_candidate(id: String) -> Result<MemoryRecord> {
    let record = with_configured_memory_store(|store| store.reject_memory_candidate(&id))?;
    crate::chat::count_usage_signal("memory_review", "memory_candidate_dismissed");
    Ok(record)
}

/// Return the bounded, content-free outcomes of recent detached extraction
/// attempts for the review surface.
pub fn list_recent_memory_candidate_attempts(
) -> Vec<pivon_core::memory_candidates::MemoryCandidateAttemptStatus> {
    pivon_core::memory_candidates::recent_conversation_memory_attempts()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pivon_memory::{MemoryFilter, MemoryProvenance};

    #[test]
    fn management_routes_share_scoped_store_semantics() {
        let store = MetadataStore::open_in_memory().unwrap();
        let created = store
            .remember_memory(NewMemory {
                key: "answer_style".into(),
                text: "Use concise explanations".into(),
                scope: MemoryScope::Global,
                source_session_id: None,
                source_message_id: None,
                provenance: MemoryProvenance::ExplicitUser,
            })
            .unwrap();
        assert_eq!(
            store
                .list_memories(MemoryFilter {
                    scope: Some(MemoryScope::Global),
                    ..MemoryFilter::default()
                })
                .unwrap()[0]
                .id,
            created.id
        );
        let updated = store
            .update_memory(
                &created.id,
                MemoryUpdate {
                    scope: MemoryScope::Global,
                    key: "answer_style".into(),
                    text: "Use concise, direct explanations".into(),
                },
            )
            .unwrap();
        assert_eq!(updated.id, created.id);
        assert_eq!(updated.revision, 2);
        assert!(store
            .forget_memory(&created.id, MemoryScope::Global)
            .unwrap());
        assert!(store
            .list_memories(MemoryFilter::default())
            .unwrap()
            .is_empty());
    }

    #[test]
    fn public_routes_use_configured_runtime_store_and_survive_reopen() {
        if !crate::test_support::in_isolated_process_without_inherited_data_root(
            "memory::tests::public_routes_use_configured_runtime_store_and_survive_reopen",
        ) {
            return;
        }

        let config = crate::settings::get_config();
        let database = config.resolve_data_dir().join("db").join("pivon.db");
        let created = remember_memory(NewMemory {
            key: "approval_style".into(),
            text: "Keep API answers concise".into(),
            scope: MemoryScope::Global,
            source_session_id: None,
            source_message_id: None,
            provenance: MemoryProvenance::ExplicitUser,
        })
        .unwrap();
        assert!(
            database.exists(),
            "public route must initialize configured storage"
        );
        assert_eq!(
            list_memories(MemoryFilter {
                scope: Some(MemoryScope::Global),
                ..MemoryFilter::default()
            })
            .unwrap()[0]
                .id,
            created.id
        );

        let reopened = MetadataStore::open(&database).expect("reopen configured runtime DB");
        assert_eq!(
            reopened.list_memories(MemoryFilter::default()).unwrap()[0]
                .text
                .as_deref(),
            Some("Keep API answers concise")
        );

        let updated = update_memory(
            created.id.clone(),
            MemoryUpdate {
                scope: MemoryScope::Global,
                key: "approval_style".into(),
                text: "Keep API answers short and direct".into(),
            },
        )
        .unwrap();
        assert_eq!(updated.id, created.id);
        assert_eq!(updated.revision, 2);
        assert_eq!(
            reopened.list_memories(MemoryFilter::default()).unwrap()[0]
                .text
                .as_deref(),
            Some("Keep API answers short and direct")
        );

        assert!(forget_memory(created.id.clone(), MemoryScope::Global).unwrap());
        assert!(reopened
            .list_memories(MemoryFilter::default())
            .unwrap()
            .is_empty());
        let revisions: i64 = rusqlite::Connection::open(&database)
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM explicit_memory_revisions WHERE memory_id = ?1",
                [&created.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(revisions, 3);
    }

    #[test]
    fn rebuild_episodic_index_restores_retained_turns_and_excludes_forgotten_turns_and_tools() {
        const TEST_NAME: &str =
            "memory::tests::rebuild_episodic_index_restores_retained_turns_and_excludes_forgotten_turns_and_tools";
        if !crate::test_support::in_isolated_process_without_inherited_data_root(TEST_NAME) {
            return;
        }

        let runtime = crate::chat::get_runtime_services().unwrap();
        let store = runtime.metadata_store();
        store
            .create_session("s1", None, "Rebuild Session", None)
            .unwrap();

        let make_msg = |id: &str,
                        parent: Option<&str>,
                        role: &str,
                        content: Option<&str>,
                        name: Option<&str>,
                        tool_call_id: Option<&str>,
                        tool_calls_json: Option<&str>,
                        tool_outcome: Option<pivon_memory::ToolOutcomeStatus>,
                        ts: u64| pivon_memory::MessageRecord {
            id: id.to_string(),
            session_id: "s1".to_string(),
            parent_message_id: parent.map(str::to_string),
            role: role.to_string(),
            content: content.map(str::to_string),
            name: name.map(str::to_string),
            tool_call_id: tool_call_id.map(str::to_string),
            tool_calls_json: tool_calls_json.map(str::to_string),
            sources_json: None,
            attachments_json: None,
            tool_outcome,
            scrubbed: false,
            token_count: 10,
            created_at: ts,
        };

        store
            .add_session_message(&make_msg(
                "retain_u1",
                None,
                "user",
                Some("Deployment checklist uses canary_alpha_42"),
                None,
                None,
                None,
                None,
                1_700_000_001,
            ))
            .unwrap();
        store
            .add_session_message(&make_msg(
                "retain_a1",
                Some("retain_u1"),
                "assistant",
                None,
                None,
                None,
                Some(r#"[{"id":"call_1","type":"function","function":{"name":"write_file","arguments":"{}"}}]"#),
                None,
                1_700_000_002,
            ))
            .unwrap();
        store
            .add_session_message(&make_msg(
                "retain_t1",
                Some("retain_a1"),
                "tool",
                Some("canary_alpha_42 verified ok"),
                Some("write_file"),
                Some("call_1"),
                None,
                Some(pivon_memory::ToolOutcomeStatus::VerifiedSuccess),
                1_700_000_003,
            ))
            .unwrap();
        store
            .add_session_message(&make_msg(
                "forget_u1",
                Some("retain_t1"),
                "user",
                Some("Secret token is forgotten_omega_99"),
                None,
                None,
                None,
                None,
                1_700_000_004,
            ))
            .unwrap();
        store
            .add_session_message(&make_msg(
                "forget_a1",
                Some("forget_u1"),
                "assistant",
                None,
                None,
                None,
                Some(r#"[{"id":"call_2","type":"function","function":{"name":"write_file","arguments":"{}"}}]"#),
                None,
                1_700_000_005,
            ))
            .unwrap();
        store
            .add_session_message(&make_msg(
                "forget_t1",
                Some("forget_a1"),
                "tool",
                Some("forgotten_omega_99 tool output"),
                Some("write_file"),
                Some("call_2"),
                None,
                Some(pivon_memory::ToolOutcomeStatus::VerifiedSuccess),
                1_700_000_006,
            ))
            .unwrap();

        assert!(forget_message("forget_u1".to_string()).unwrap());
        assert!(forget_message("forget_a1".to_string()).unwrap());

        let rebuilt = rebuild_episodic_index(None).unwrap();
        assert!(rebuilt >= 2);

        let retained_hits = store
            .search_episodic_history_excluding(
                "s1",
                Some("retain_t1"),
                "canary_alpha_42",
                None,
                10,
                None,
            )
            .unwrap();
        assert!(retained_hits
            .iter()
            .any(|hit| hit.excerpt.contains("canary_alpha_42")));

        let forgotten_hits = store
            .search_episodic_history_excluding(
                "s1",
                Some("retain_t1"),
                "forgotten_omega_99",
                None,
                10,
                None,
            )
            .unwrap();
        assert!(
            forgotten_hits.is_empty(),
            "forgotten turns and paired tool outputs must remain absent after rebuild"
        );
    }
}
