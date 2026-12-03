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
    with_configured_memory_store(|store| list_from_store(store, filter))
}

/// Persist one user-requested memory in the configured application database.
pub fn remember_memory(input: NewMemory) -> Result<MemoryRecord> {
    with_configured_memory_store(|store| remember_in_store(store, input))
}

/// Replace a memory's current key/text while retaining its ID and revision trail.
pub fn update_memory(id: String, update: MemoryUpdate) -> Result<MemoryRecord> {
    with_configured_memory_store(|store| update_in_store(store, &id, update))
}

/// Erase a memory's key/text from the configured application database.
pub fn forget_memory(id: String, scope: MemoryScope) -> Result<bool> {
    with_configured_memory_store(|store| {
        let forgotten = forget_in_store(store, &id, scope)?;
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

fn list_from_store(store: &MetadataStore, filter: MemoryFilter) -> Result<Vec<MemoryRecord>> {
    store.list_memories(filter)
}

fn remember_in_store(store: &MetadataStore, input: NewMemory) -> Result<MemoryRecord> {
    store.remember_memory(input)
}

fn update_in_store(store: &MetadataStore, id: &str, update: MemoryUpdate) -> Result<MemoryRecord> {
    store.update_memory(id, update)
}

fn forget_in_store(store: &MetadataStore, id: &str, scope: MemoryScope) -> Result<bool> {
    store.forget_memory(id, scope)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pivon_memory::{MemoryFilter, MemoryProvenance};

    #[test]
    fn management_routes_share_scoped_store_semantics() {
        let store = MetadataStore::open_in_memory().unwrap();
        let created = remember_in_store(
            &store,
            NewMemory {
                key: "answer_style".into(),
                text: "Use concise explanations".into(),
                scope: MemoryScope::Global,
                source_session_id: None,
                source_message_id: None,
                provenance: MemoryProvenance::ExplicitUser,
            },
        )
        .unwrap();
        assert_eq!(
            list_from_store(
                &store,
                MemoryFilter {
                    scope: Some(MemoryScope::Global),
                    ..MemoryFilter::default()
                }
            )
            .unwrap()[0]
                .id,
            created.id
        );
        let updated = update_in_store(
            &store,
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
        assert!(forget_in_store(&store, &created.id, MemoryScope::Global).unwrap());
        assert!(list_from_store(&store, MemoryFilter::default())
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
        assert_eq!(
            reopened.list_memory_revisions(&created.id).unwrap().len(),
            3
        );
    }
}
