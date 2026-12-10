use super::*;
use crate::metadata::{
    explicit_memory::{MemoryRecord, MemoryRevision},
    BackupScheduledTaskRunRecord, FullBackupPayload, MessageRecord, ScheduledTaskRecord,
    SessionRecord, SummaryRecord, TrustSufficientStatistics,
};
use crate::trust::TrustRecord;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ROOT: AtomicU64 = AtomicU64::new(1);

fn validate_full_backup_json(bytes: &[u8]) -> Result<BackupValidation> {
    ValidatedBackup::parse(bytes).map(|backup| backup.summary())
}

fn stage_full_backup_json(path: &Path, bytes: &[u8]) -> Result<RestoreImportReport> {
    ValidatedBackup::parse(bytes)?.stage_to(path)
}

struct TestRoot(PathBuf);

impl TestRoot {
    fn new(label: &str) -> Self {
        let id = NEXT_ROOT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "pivon-m05-restore-{}-{label}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixture_payload() -> FullBackupPayload {
    let session_id = "restore-session".to_owned();
    let message_id = "restore-user-message".to_owned();
    let task_id = "restore-reminder".to_owned();
    let trust = TrustRecord::new("restored.example".to_owned(), 5.0, 0);
    FullBackupPayload {
        export_timestamp: 500,
        version: FULL_BACKUP_VERSION.to_owned(),
        sessions: vec![SessionRecord {
            id: session_id.clone(),
            parent_session_id: None,
            title: "Imported branch".to_owned(),
            is_summarizing: true,
            project_id: None,
            created_at: 100,
            updated_at: 400,
        }],
        messages: vec![MessageRecord {
            id: message_id.clone(),
            session_id: session_id.clone(),
            parent_message_id: None,
            role: "user".to_owned(),
            content: Some("my preference is concise answers".to_owned()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            scrubbed: false,
            token_count: 8,
            created_at: 150,
        }],
        summaries: vec![SummaryRecord {
            id: "restore-summary".to_owned(),
            session_id: session_id.clone(),
            level: 1,
            start_message_id: Some(message_id.clone()),
            end_message_id: Some(message_id.clone()),
            summary_text: "Imported summary".to_owned(),
            token_count: 3,
            created_at: 180,
            method: "extractive".to_owned(),
            degraded: false,
            failure_reason: None,
        }],
        source_trust: vec![trust],
        trust_statistics: vec![TrustSufficientStatistics {
            domain: "restored.example".to_owned(),
            feedback_sum: 0.0,
            feedback_count: 0,
            prior_score: 5.0,
            prior_weight: 3.0,
            statistics_version: TRUST_STATISTICS_VERSION,
        }],
        domain_preferences: Vec::new(),
        scheduled_tasks: vec![ScheduledTaskRecord {
            id: task_id.clone(),
            task_type: "reminder".to_owned(),
            schedule_type: "once".to_owned(),
            schedule_expr: "2099-01-01T12:00:00Z".to_owned(),
            next_run_at: 600,
            payload: "Imported reminder".to_owned(),
            description: "Imported and disabled".to_owned(),
            enabled: true,
            created_at: 120,
            last_run_at: Some(203),
            last_status: Some("success".to_owned()),
            run_count: 1,
            max_runs: Some(1),
            permission_policy: "notify_only".to_owned(),
        }],
        scheduled_task_runs: vec![BackupScheduledTaskRunRecord {
            run: crate::metadata::ScheduledTaskRunRecord {
                run_id: "restore-run".to_owned(),
                task_id,
                occurrence_at: 200,
                task_revision: 0,
                owner_id: "fixture-owner".to_owned(),
                attempt: 1,
                claimed_at: 201,
                started_at: Some(202),
                finished_at: Some(203),
                status: "success".to_owned(),
                result: Some("Reminder submitted".to_owned()),
                transcript_ref: None,
                error: None,
                result_truncated: false,
            },
            cancel_requested_at: Some(202),
        }],
        explicit_memories: vec![
            MemoryRecord {
                id: "restore-candidate".to_owned(),
                key: Some("answer_style".to_owned()),
                text: Some("prefers concise answers".to_owned()),
                scope: MemoryScope::Session {
                    session_id: session_id.clone(),
                },
                source_session_id: Some(session_id.clone()),
                source_message_id: Some(message_id.clone()),
                provenance: MemoryProvenance::Conversation,
                state: MemoryState::Candidate,
                revision: 1,
                created_at: 170,
                updated_at: 170,
            },
            MemoryRecord {
                id: "restore-rejected".to_owned(),
                key: None,
                text: None,
                scope: MemoryScope::Session {
                    session_id: session_id.clone(),
                },
                source_session_id: Some(session_id.clone()),
                source_message_id: Some(message_id.clone()),
                provenance: MemoryProvenance::Conversation,
                state: MemoryState::Rejected,
                revision: 2,
                created_at: 165,
                updated_at: 185,
            },
            MemoryRecord {
                id: "restore-tombstone".to_owned(),
                key: None,
                text: None,
                scope: MemoryScope::Session {
                    session_id: session_id.clone(),
                },
                source_session_id: Some(session_id),
                source_message_id: Some(message_id),
                provenance: MemoryProvenance::ExplicitUser,
                state: MemoryState::Forgotten,
                revision: 2,
                created_at: 160,
                updated_at: 190,
            },
        ],
        explicit_memory_revisions: vec![
            MemoryRevision {
                memory_id: "restore-candidate".to_owned(),
                revision: 1,
                changed_at: 170,
                change: "created".to_owned(),
            },
            MemoryRevision {
                memory_id: "restore-rejected".to_owned(),
                revision: 1,
                changed_at: 165,
                change: "created".to_owned(),
            },
            MemoryRevision {
                memory_id: "restore-rejected".to_owned(),
                revision: 2,
                changed_at: 185,
                change: "updated".to_owned(),
            },
            MemoryRevision {
                memory_id: "restore-tombstone".to_owned(),
                revision: 1,
                changed_at: 160,
                change: "created".to_owned(),
            },
            MemoryRevision {
                memory_id: "restore-tombstone".to_owned(),
                revision: 2,
                changed_at: 190,
                change: "forgotten".to_owned(),
            },
        ],
        workflows: Vec::new(),
        projects: Vec::new(),
        file_grants: Vec::new(),
    }
}

fn fixture_json() -> Vec<u8> {
    serde_json::to_vec(&fixture_payload()).unwrap()
}

#[test]
fn parser_rejects_duplicate_keys_oversize_and_unknown_versions() {
    let duplicate = br#"{"export_timestamp":1,"version":"0.6.0","version":"0.6.0"}"#;
    let duplicate_error = validate_full_backup_json(duplicate).unwrap_err();
    assert!(format!("{duplicate_error:#}").contains("duplicate JSON object key"));

    // Duplicate workflow IDs and duplicate workflow names must be rejected during validation.
    let wf_base = crate::workflows::WorkflowRecord {
        id: "wf-dup".to_owned(),
        name: "release-check".to_owned(),
        title: "Release Check".to_owned(),
        triggers: vec!["release".to_owned()],
        steps: vec!["cargo test".to_owned()],
        scope: "global".to_owned(),
        verified_count: 2,
        embedding: None,
        embedding_model: None,
        created_at: 100,
        updated_at: 100,
    };
    let mut dup_id_payload = fixture_payload();
    let mut second_id = wf_base.clone();
    second_id.name = "release-check-2".to_owned();
    dup_id_payload.workflows = vec![wf_base.clone(), second_id];
    let err = validate_full_backup_json(&serde_json::to_vec(&dup_id_payload).unwrap()).unwrap_err();
    assert!(format!("{err:#}").contains("duplicate workflow ID"));

    let mut dup_name_payload = fixture_payload();
    let mut second_name = wf_base.clone();
    second_name.id = "wf-dup-2".to_owned();
    dup_name_payload.workflows = vec![wf_base, second_name];
    let err =
        validate_full_backup_json(&serde_json::to_vec(&dup_name_payload).unwrap()).unwrap_err();
    assert!(format!("{err:#}").contains("duplicate workflow name"));

    assert!(
        validate_full_backup_json(&vec![b' '; MAX_FULL_BACKUP_BYTES + 1])
            .unwrap_err()
            .to_string()
            .contains("64 MiB")
    );

    let unsupported = br#"{"version":"9.9.0"}"#;
    assert!(validate_full_backup_json(unsupported)
        .unwrap_err()
        .to_string()
        .contains("unsupported backup version"));

    let legacy_v05 = br#"{"version":"0.5.0"}"#;
    assert!(validate_full_backup_json(legacy_v05)
        .unwrap_err()
        .to_string()
        .contains("unsupported backup version"));
}

#[test]
fn parser_rejects_malformed_messages_unknown_fields_and_null_workflows() {
    for bad_messages in [Value::Null, serde_json::json!({}), serde_json::json!(42)] {
        let mut payload = serde_json::to_value(fixture_payload()).unwrap();
        payload["messages"] = bad_messages;
        assert!(
            validate_full_backup_json(&serde_json::to_vec(&payload).unwrap()).is_err(),
            "malformed messages field must return Err without panicking"
        );
    }

    let mut missing_messages = serde_json::to_value(fixture_payload()).unwrap();
    missing_messages.as_object_mut().unwrap().remove("messages");
    assert!(validate_full_backup_json(&serde_json::to_vec(&missing_messages).unwrap()).is_err());

    let mut unknown_root = serde_json::to_value(fixture_payload()).unwrap();
    unknown_root["unexpected_key"] = serde_json::json!(true);
    assert!(validate_full_backup_json(&serde_json::to_vec(&unknown_root).unwrap()).is_err());

    let mut unknown_session = serde_json::to_value(fixture_payload()).unwrap();
    unknown_session["sessions"][0]["extra"] = serde_json::json!(1);
    assert!(validate_full_backup_json(&serde_json::to_vec(&unknown_session).unwrap()).is_err());

    let mut omitted_workflows = serde_json::to_value(fixture_payload()).unwrap();
    omitted_workflows
        .as_object_mut()
        .unwrap()
        .remove("workflows");
    let parsed = ValidatedBackup::parse(&serde_json::to_vec(&omitted_workflows).unwrap()).unwrap();
    assert!(parsed.workflows().is_none());

    let mut null_workflows = serde_json::to_value(fixture_payload()).unwrap();
    null_workflows["workflows"] = Value::Null;
    assert!(validate_full_backup_json(&serde_json::to_vec(&null_workflows).unwrap()).is_err());
}

#[test]
fn invalid_graph_or_scope_is_rejected_before_staging() {
    let mut payload = serde_json::to_value(fixture_payload()).unwrap();
    payload["messages"][0]["session_id"] = Value::String("missing".to_owned());
    assert!(validate_full_backup_json(&serde_json::to_vec(&payload).unwrap()).is_err());

    let mut payload = serde_json::to_value(fixture_payload()).unwrap();
    payload["explicit_memories"][0]["scope"]["session_id"] = Value::String("missing".to_owned());
    assert!(validate_full_backup_json(&serde_json::to_vec(&payload).unwrap()).is_err());

    let mut payload = serde_json::to_value(fixture_payload()).unwrap();
    payload["explicit_memories"][0]["scope"] =
        serde_json::json!({"kind": "project", "project_root": "../relative/project"});
    assert!(validate_full_backup_json(&serde_json::to_vec(&payload).unwrap()).is_err());
}

#[test]
fn malformed_domain_preference_is_rejected_before_staging() {
    for domain in ["news.example/path", "user@news.example", "news.example:443"] {
        let mut payload = serde_json::to_value(fixture_payload()).unwrap();
        payload["domain_preferences"] = serde_json::json!([{
            "domain": domain,
            "preference": 1
        }]);
        assert!(
            validate_full_backup_json(&serde_json::to_vec(&payload).unwrap()).is_err(),
            "accepted malformed preference domain {domain}"
        );
    }
}

#[test]
fn source_evidence_and_domain_preferences_survive_backup_stage_publish_and_reopen() {
    let root = TestRoot::new("source-evidence-restore");
    let database = root.0.join("db/pivon.db");
    let stage = root.0.join("db/restore-stage.sqlite");
    let store = MetadataStore::open(&database).unwrap();
    let mut payload = fixture_payload();
    let url = "https://restored.example/source";
    let source = crate::sources::SourceEvidence {
        source_id: crate::sources::source_identity(url),
        url: url.to_owned(),
        title: crate::sources::truncate_source_preview(
            &"界".repeat(1_000),
            crate::sources::MAX_SOURCE_TITLE_BYTES,
        ),
        snippet: crate::sources::truncate_source_preview(
            &"界".repeat(3_000),
            crate::sources::MAX_SOURCE_SNIPPET_BYTES,
        ),
        domain: "restored.example".to_owned(),
        provider: "fixture".to_owned(),
        relevance_score: 0.8,
        rank_score: 0.82,
        domain_prior_score: 5.0,
        legacy_rating_count: 0,
        domain_preference: Some(-1),
        preference_available: true,
    };
    assert_eq!(source.title.len(), 1_998);
    assert_eq!(source.snippet.len(), 7_998);
    payload.messages.push(MessageRecord {
        id: "restore-tool-message".to_owned(),
        session_id: "restore-session".to_owned(),
        parent_message_id: Some("restore-user-message".to_owned()),
        role: "tool".to_owned(),
        content: Some("Search completed".to_owned()),
        name: Some("search".to_owned()),
        tool_call_id: Some("search-call-1".to_owned()),
        tool_calls_json: None,
        sources_json: Some(serde_json::to_string(&vec![source.clone()]).unwrap()),
        attachments_json: None,
        tool_outcome: None,
        scrubbed: false,
        token_count: 4,
        created_at: 151,
    });
    payload.domain_preferences = vec![crate::trust::DomainPreference {
        domain: "restored.example".to_owned(),
        preference: -1,
    }];
    let backup = serde_json::to_vec(&payload).unwrap();
    stage_full_backup_json(&stage, &backup).unwrap();
    publish_staged_database(&store, &stage, false).unwrap();
    drop(store);

    let reopened = MetadataStore::open(&database).unwrap();
    let message = reopened
        .get_session_messages("restore-session")
        .unwrap()
        .into_iter()
        .find(|message| message.id == "restore-tool-message")
        .unwrap();
    let restored_sources: Vec<crate::sources::SourceEvidence> =
        serde_json::from_str(message.sources_json.as_deref().unwrap()).unwrap();
    assert_eq!(restored_sources, vec![source]);
    let trust = crate::trust::TrustStore::from_metadata_store(&reopened).unwrap();
    assert_eq!(
        trust.get_domain_preference("restored.example").unwrap(),
        Some(crate::trust::DomainPreference {
            domain: "restored.example".to_owned(),
            preference: -1,
        })
    );
    drop(trust);
    drop(reopened);
    remove_database_family(&stage);
    fs::remove_dir_all(&root.0).unwrap();
}

#[test]
fn canonical_absolute_project_scope_is_allowed_even_if_root_is_missing() {
    let root = TestRoot::new("missing-project-root");
    let missing_project = root.0.join("source-project-that-no-longer-exists");
    assert!(!missing_project.exists());
    let project_root = missing_project.to_string_lossy().replace('\\', "/");
    #[cfg(windows)]
    let project_root = project_root.to_ascii_lowercase();

    let mut payload = serde_json::to_value(fixture_payload()).unwrap();
    payload["explicit_memories"][0]["scope"] = serde_json::json!({
        "kind": "project",
        "project_root": project_root,
    });
    validate_full_backup_json(&serde_json::to_vec(&payload).unwrap())
        .expect("portable backups may refer to an absolute project root that disappeared");
}

#[test]
fn conversation_memory_requires_user_source_but_allows_wiped_source_links() {
    let mut payload = serde_json::to_value(fixture_payload()).unwrap();
    payload["messages"][0]["role"] = Value::String("assistant".to_owned());
    let error = validate_full_backup_json(&serde_json::to_vec(&payload).unwrap())
        .expect_err("conversation facts must not be linked to assistant output");
    assert!(format!("{error:#}").contains("non-user source message"));

    let mut payload = serde_json::to_value(fixture_payload()).unwrap();
    payload["explicit_memories"][0]["state"] = Value::String("confirmed".to_owned());
    payload["explicit_memories"][0]["source_session_id"] = Value::Null;
    payload["explicit_memories"][0]["source_message_id"] = Value::Null;
    validate_full_backup_json(&serde_json::to_vec(&payload).unwrap())
        .expect("conversation wipe clears source links from confirmed facts");

    let mut payload = serde_json::to_value(fixture_payload()).unwrap();
    payload["explicit_memories"][1]["source_session_id"] = Value::Null;
    payload["explicit_memories"][1]["source_message_id"] = Value::Null;
    validate_full_backup_json(&serde_json::to_vec(&payload).unwrap())
        .expect("conversation wipe leaves rejected tombstones without source links");
}

#[test]
fn staged_restore_is_visible_to_two_open_database_owners_and_disables_tasks() {
    let root = TestRoot::new("two-open-owners");
    let database = root.0.join("db/pivon.db");
    let stage = root.0.join("db/restore-stage.sqlite");
    let active_store = MetadataStore::open(&database).unwrap();
    active_store
        .create_session("original-session", None, "Original")
        .unwrap();
    let retained_daemon_store = MetadataStore::open(&database).unwrap();
    let report = stage_full_backup_json(&stage, &fixture_json()).unwrap();
    assert_eq!(report.scheduled_task_count, 1);
    assert_eq!(report.disabled_task_count, 1);
    assert_eq!(report.explicit_memory_count, 3);
    assert_eq!(report.explicit_memory_revision_count, 5);

    active_store.publish_full_backup_stage(&stage).unwrap();

    let sessions = retained_daemon_store.list_sessions().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, "restore-session");
    assert!(!sessions[0].is_summarizing);
    assert!(retained_daemon_store
        .get_session("original-session")
        .unwrap()
        .is_none());
    let imported_task = retained_daemon_store
        .get_scheduled_task("restore-reminder")
        .unwrap()
        .unwrap();
    assert!(!imported_task.enabled);
    let (enabled, revision): (i64, i64) = retained_daemon_store
        .conn
        .lock()
        .unwrap()
        .query_row(
            "SELECT enabled, revision FROM scheduled_tasks WHERE id = 'restore-reminder'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((enabled, revision), (0, 0));
    let runs = retained_daemon_store
        .list_scheduled_task_runs("restore-reminder")
        .unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, "success");
    let cancel_requested_at: Option<i64> = retained_daemon_store
        .conn
        .lock()
        .unwrap()
        .query_row(
            "SELECT cancel_requested_at FROM scheduled_task_runs WHERE run_id = 'restore-run'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(cancel_requested_at, Some(202));
    let memories = retained_daemon_store
        .list_memories(crate::metadata::explicit_memory::MemoryFilter {
            include_forgotten: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(memories.len(), 3);
    let candidate = memories
        .iter()
        .find(|memory| memory.id == "restore-candidate")
        .unwrap();
    assert_eq!(candidate.state, MemoryState::Candidate);
    let rejected = memories
        .iter()
        .find(|memory| memory.id == "restore-rejected")
        .unwrap();
    assert_eq!(rejected.state, MemoryState::Rejected);
    assert_eq!(rejected.key, None);
    assert_eq!(rejected.text, None);
    assert_eq!(
        rejected.source_session_id.as_deref(),
        Some("restore-session")
    );
    let tombstone = memories
        .iter()
        .find(|memory| memory.id == "restore-tombstone")
        .unwrap();
    assert_eq!(tombstone.state, MemoryState::Forgotten);
    assert_eq!(tombstone.key, None);
    assert_eq!(tombstone.text, None);
    assert_eq!(
        retained_daemon_store
            .list_memory_revisions("restore-rejected")
            .unwrap()
            .len(),
        2
    );
    let trust = crate::trust::TrustStore::from_metadata_store(&retained_daemon_store).unwrap();
    assert_eq!(
        trust
            .get_domain_trust("restored.example")
            .unwrap()
            .trust_score,
        5.0
    );
    let publication = retained_daemon_store
        .get_vector_publication_state()
        .unwrap();
    assert!(publication.dirty);
    assert_eq!(publication.pending_generation, Some(1));
}

#[test]
fn injected_precommit_failure_preserves_original_rows_and_vector_generation() {
    let root = TestRoot::new("rollback");
    let database = root.0.join("db/pivon.db");
    let stage = root.0.join("db/restore-stage.sqlite");
    let active_store = MetadataStore::open(&database).unwrap();
    active_store
        .create_session("original-session", None, "Original")
        .unwrap();
    active_store.commit_vector_generation(7).unwrap();
    let retained_owner_store = MetadataStore::open(&database).unwrap();
    let original_vector_state = active_store.get_vector_publication_state().unwrap();
    stage_full_backup_json(&stage, &fixture_json()).unwrap();

    let error = publish_staged_database(&active_store, &stage, true).unwrap_err();

    assert!(error
        .to_string()
        .contains("injected restore publication failure"));
    assert_eq!(
        active_store.list_sessions().unwrap()[0].id,
        "original-session"
    );
    assert_eq!(
        retained_owner_store.list_sessions().unwrap()[0].id,
        "original-session"
    );
    assert_eq!(
        active_store.get_vector_publication_state().unwrap(),
        original_vector_state
    );
    assert!(retained_owner_store
        .get_scheduled_task("restore-reminder")
        .unwrap()
        .is_none());
}

#[test]
fn postcommit_publication_error_is_typed_and_restored_rows_are_durable() {
    let root = TestRoot::new("post-commit");
    let database = root.0.join("db/pivon.db");
    let stage = root.0.join("db/restore-stage.sqlite");
    let store = MetadataStore::open(&database).unwrap();
    store
        .create_session("original-session", None, "Original")
        .unwrap();
    stage_full_backup_json(&stage, &fixture_json()).unwrap();

    let error = publish_staged_database_with_failure(&store, &stage, false, true)
        .expect_err("injected cleanup failure must report committed publication");
    assert!(error.committed());
    assert!(error.to_string().contains("private-stage cleanup failed"));
    assert_eq!(store.list_sessions().unwrap()[0].id, "restore-session");
    drop(store);

    let reopened = MetadataStore::open(&database).unwrap();
    assert_eq!(reopened.list_sessions().unwrap()[0].id, "restore-session");
    assert!(reopened
        .get_scheduled_task("restore-reminder")
        .unwrap()
        .is_some_and(|task| !task.enabled));
    drop(reopened);
    remove_database_family(&stage);
    fs::remove_dir_all(&root.0).unwrap();
}

#[test]
fn wiped_pending_candidate_is_scrubbed_and_roundtrips_as_rejected_tombstone() {
    let root = TestRoot::new("wipe-backup-restore");
    let database = root.0.join("db/pivon.db");
    let stage = root.0.join("db/restore-stage.sqlite");
    let store = MetadataStore::open(&database).unwrap();
    store
        .create_session("wipe-session", None, "Wipe me")
        .unwrap();
    store
        .add_session_message(&MessageRecord {
            id: "wipe-user-message".to_owned(),
            session_id: "wipe-session".to_owned(),
            parent_message_id: None,
            role: "user".to_owned(),
            content: Some("My private fact".to_owned()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            scrubbed: false,
            token_count: 3,
            created_at: 100,
        })
        .unwrap();
    {
        let conn = store.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO explicit_memories
                (id, memory_key, content, scope_kind, project_root, scope_session_id,
                 source_session_id, source_message_id, provenance, state, revision,
                 created_at, updated_at)
             VALUES ('wipe-candidate', 'private_key', 'My private fact', 'global', NULL, NULL,
                     'wipe-session', 'wipe-user-message', 'conversation', 'candidate', 1, 100, 100)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO explicit_memory_revisions
                (memory_id, revision, changed_at, change_kind)
             VALUES ('wipe-candidate', 1, 100, 'created')",
            [],
        )
        .unwrap();
    }

    store.clear_session_history().unwrap();
    let wiped = store
        .list_memories(crate::metadata::explicit_memory::MemoryFilter {
            include_forgotten: true,
            ..Default::default()
        })
        .unwrap();
    let tombstone = wiped
        .iter()
        .find(|memory| memory.id == "wipe-candidate")
        .unwrap();
    assert_eq!(tombstone.state, MemoryState::Rejected);
    assert_eq!(tombstone.key, None);
    assert_eq!(tombstone.text, None);
    assert_eq!(tombstone.source_session_id, None);
    assert_eq!(tombstone.source_message_id, None);
    assert_eq!(tombstone.revision, 2);

    let backup = store.export_full_backup_json().unwrap();
    validate_full_backup_json(backup.as_bytes()).unwrap();
    stage_full_backup_json(&stage, backup.as_bytes()).unwrap();
    store.publish_full_backup_stage(&stage).unwrap();
    drop(store);

    let reopened = MetadataStore::open(&database).unwrap();
    let restored = reopened
        .list_memories(crate::metadata::explicit_memory::MemoryFilter {
            include_forgotten: true,
            ..Default::default()
        })
        .unwrap();
    let restored = restored
        .iter()
        .find(|memory| memory.id == "wipe-candidate")
        .unwrap();
    assert_eq!(restored.state, MemoryState::Rejected);
    assert_eq!(restored.key, None);
    assert_eq!(restored.text, None);
    assert_eq!(restored.source_session_id, None);
    assert_eq!(restored.source_message_id, None);
    assert_eq!(restored.revision, 2);
    assert_eq!(
        reopened
            .list_memory_revisions("wipe-candidate")
            .unwrap()
            .len(),
        2
    );
    drop(reopened);
    remove_database_family(&stage);
    fs::remove_dir_all(&root.0).unwrap();
}

#[test]
fn staged_database_family_cleanup_removes_only_stage_sidecars() {
    let root = TestRoot::new("stage-cleanup");
    let stage = root.0.join("restore-stage.sqlite");
    for suffix in [
        "",
        "-wal",
        "-shm",
        "-journal",
        ".runtime.lock",
        ".runtime.lock.maintenance",
    ] {
        let mut path = stage.as_os_str().to_os_string();
        path.push(suffix);
        fs::write(PathBuf::from(path), b"stage-owned").unwrap();
    }

    remove_database_family(&stage);

    assert!(!stage.exists());
    for suffix in [
        "-wal",
        "-shm",
        "-journal",
        ".runtime.lock",
        ".runtime.lock.maintenance",
    ] {
        let mut path = stage.as_os_str().to_os_string();
        path.push(suffix);
        assert!(
            !PathBuf::from(path).exists(),
            "stage sidecar {suffix} remains"
        );
    }
    fs::remove_dir_all(&root.0).unwrap();
}

#[test]
fn backup_replacement_removes_prior_episodic_fts_rows_directly() {
    let root = TestRoot::new("backup-replace-fts");
    let db_path = root.0.join("live.db");
    let backup_path = root.0.join("backup.json");

    // 1. Export a clean backup without any secret text.
    let store = MetadataStore::open(&db_path).unwrap();
    store.create_session("clean", None, "Clean").unwrap();
    let exported = store.export_full_backup_json().unwrap();
    fs::write(&backup_path, exported.as_bytes()).unwrap();

    // 2. Add a session + indexed episodic turn to the live store.
    store.create_session("temp", None, "Temp").unwrap();
    let msg = MessageRecord {
        id: "m_temp".to_owned(),
        session_id: "temp".to_owned(),
        parent_message_id: None,
        role: "user".to_owned(),
        content: Some("PRE_RESTORE_SECRET_5512".to_owned()),
        name: None,
        tool_call_id: None,
        tool_calls_json: None,
        sources_json: None,
        attachments_json: None,
        tool_outcome: None,
        scrubbed: false,
        token_count: 8,
        created_at: 100,
    };
    store.add_session_message(&msg).unwrap();
    store.index_episodic_turn(&msg, None).unwrap();

    let before_fts: i64 = store
        .conn
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM episodic_turns_fts WHERE episodic_turns_fts MATCH '\"PRE_RESTORE_SECRET_5512\"'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(before_fts, 1);

    // 3. Stage and publish the clean backup replacement.
    let stage = root.0.join("stage.db");
    let backup_bytes = fs::read(&backup_path).unwrap();
    validate_full_backup_json(&backup_bytes).unwrap();
    stage_full_backup_json(&stage, &backup_bytes).unwrap();
    store.publish_full_backup_stage(&stage).unwrap();

    // 4. Verify `episodic_turns_fts` has zero leftover rows from pre-restore state.
    let after_fts: i64 = store
        .conn
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM episodic_turns_fts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        after_fts, 0,
        "backup replacement must clear episodic_turns_fts in the same transaction"
    );

    drop(store);
    remove_database_family(&stage);
    fs::remove_dir_all(&root.0).unwrap();
}

#[test]
fn restore_preserves_scrubbed_flag_and_clears_stale_file_batches_and_dream_state() {
    let root = TestRoot::new("h15_h20");
    let src_db = root.0.join("source.db");
    let src_store = MetadataStore::open(&src_db).unwrap();
    src_store.create_session("s1", None, "H15").unwrap();
    src_store
        .add_session_message(&MessageRecord {
            id: "m_scrub".to_owned(),
            session_id: "s1".to_owned(),
            parent_message_id: None,
            role: "user".to_owned(),
            content: Some("Secret forgotten turn".to_owned()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            scrubbed: false,
            token_count: 4,
            created_at: 100,
        })
        .unwrap();
    assert!(src_store.forget_message("m_scrub").unwrap());
    let backup_json = src_store.export_full_backup_json().unwrap();
    drop(src_store);

    // Target DB has stale file_batch_runs, file_batch_steps, and dream_state.
    let target_db = root.0.join("target.db");
    let target_store = MetadataStore::open(&target_db).unwrap();
    target_store.create_session("old_s", None, "Old").unwrap();
    {
        let conn = target_store.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO file_batch_runs (batch_id, session_id, status, created_at, updated_at)
             VALUES ('batch_stale', 'old_s', 'in_progress', 10, 10)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO file_batch_steps (batch_id, step_index, op_kind, src_path, dst_path, status, updated_at)
             VALUES ('batch_stale', 0, 'move', 'a.txt', 'b.txt', 'pending', 10)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO dream_state (key, value, updated_at) VALUES ('last_dream_unix_secs', '999', 999)",
            [],
        )
        .unwrap();
    }

    let stage = root.0.join("stage.db");
    stage_full_backup_json(&stage, backup_json.as_bytes()).unwrap();
    target_store.publish_full_backup_stage(&stage).unwrap();

    // H15: scrubbed flag must remain true after restore.
    let restored_msgs = target_store.get_session_messages("s1").unwrap();
    assert_eq!(restored_msgs.len(), 1);
    assert!(restored_msgs[0].scrubbed);
    assert_eq!(restored_msgs[0].content, None);

    // H20: file_batch_runs, file_batch_steps, and dream_state must be cleared.
    {
        let conn = target_store.conn.lock().unwrap();
        let batch_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM file_batch_runs", [], |r| r.get(0))
            .unwrap();
        let step_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM file_batch_steps", [], |r| r.get(0))
            .unwrap();
        let dream_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM dream_state", [], |r| r.get(0))
            .unwrap();
        assert_eq!(batch_count, 0);
        assert_eq!(step_count, 0);
        assert_eq!(dream_count, 0);
    }

    drop(target_store);
    remove_database_family(&stage);
}

#[test]
fn projects_and_file_grants_round_trip_through_backup_restore() {
    let root = TestRoot::new("backup_projects");
    let source_store = MetadataStore::open(&root.0.join("src.db")).unwrap();
    let project = source_store
        .add_or_touch_project("pivon", "/tmp/pivon")
        .unwrap();
    let sess = source_store
        .create_session_in_project("s-proj", None, "In project", Some(&project.id))
        .unwrap();
    source_store
        .grant_file_read(Some(&project.id), "/tmp/outside/spec.pdf")
        .unwrap();
    source_store
        .grant_file_read(None, "/tmp/outside/general.txt")
        .unwrap();

    let backup_json = source_store.export_full_backup_json().unwrap();
    let target_store = MetadataStore::open(&root.0.join("dst.db")).unwrap();
    let stage = root.0.join("stage.db");
    stage_full_backup_json(&stage, backup_json.as_bytes()).unwrap();
    target_store.publish_full_backup_stage(&stage).unwrap();

    let projects = target_store.list_projects().unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].id, project.id);
    let restored_sess = target_store.get_session(&sess.id).unwrap().unwrap();
    assert_eq!(restored_sess.project_id.as_deref(), Some(project.id.as_str()));
    assert_eq!(target_store.list_file_grants(Some(&project.id)).unwrap().len(), 1);
    assert_eq!(target_store.list_file_grants(None).unwrap().len(), 1);

    drop(source_store);
    drop(target_store);
    remove_database_family(&stage);
}
