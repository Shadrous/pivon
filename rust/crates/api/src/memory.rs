use anyhow::{Context, Result};
use piertanova_memory::metadata::explicit_memory::{MemoryCandidateCorrection, MemoryState};
use piertanova_memory::{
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
    with_configured_memory_store(|store| forget_in_store(store, &id, scope))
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
    with_configured_memory_store(|store| {
        store.accept_memory_candidate(&id, scope, correction, supersedes_memory_id.as_deref())
    })
}

/// Reject a pending conversation candidate and erase its proposed fact text.
pub fn reject_memory_candidate(id: String) -> Result<MemoryRecord> {
    with_configured_memory_store(|store| store.reject_memory_candidate(&id))
}

/// Return the bounded, content-free outcomes of recent detached extraction
/// attempts for the review surface.
pub fn list_recent_memory_candidate_attempts(
) -> Vec<piertanova_core::memory_candidates::MemoryCandidateAttemptStatus> {
    piertanova_core::memory_candidates::recent_conversation_memory_attempts()
}

/// Serialize bounded extraction outcomes for the primitive Flutter bridge.
pub fn list_recent_memory_candidate_attempts_json() -> Result<String> {
    serialize_memory_candidate_attempts(&list_recent_memory_candidate_attempts())
}

fn serialize_memory_candidate_attempts(
    statuses: &[piertanova_core::memory_candidates::MemoryCandidateAttemptStatus],
) -> Result<String> {
    serde_json::to_string(statuses).context("failed to serialize memory candidate attempt status")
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
    use piertanova_memory::{MemoryFilter, MemoryProvenance};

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
    fn malformed_candidate_attempt_is_exposed_as_content_free_failed_api_status() {
        use piertanova_core::memory_candidates::{
            MemoryCandidateAttemptState, MemoryCandidateAttemptStatus,
        };

        let json = serialize_memory_candidate_attempts(&[MemoryCandidateAttemptStatus {
            source_session_id: "session-1".into(),
            source_message_id: "message-2".into(),
            state: MemoryCandidateAttemptState::Failed,
            candidate_count: 0,
            updated_at: 7,
        }])
        .unwrap();
        let decoded: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded[0]["state"], "failed");
        assert_eq!(decoded[0]["candidate_count"], 0);
        assert_eq!(decoded[0]["source_message_id"], "message-2");
        assert!(decoded[0].get("error").is_none());
        assert!(decoded[0].get("source_text").is_none());
    }

    #[test]
    fn public_routes_use_configured_runtime_store_and_survive_reopen() {
        if !crate::test_support::in_isolated_process_without_inherited_data_root(
            "memory::tests::public_routes_use_configured_runtime_store_and_survive_reopen",
        ) {
            return;
        }

        let config = crate::settings::get_config();
        let database = config.resolve_data_dir().join("db").join("piertanova.db");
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
