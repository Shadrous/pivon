use super::*;
use async_trait::async_trait;
use pivon_tools::{Tool, ToolCapability};
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn save_during_initialization_cannot_publish_stale_configuration() {
    if !crate::test_support::in_isolated_process(
        "chat::tests::save_during_initialization_cannot_publish_stale_configuration",
    ) {
        return;
    }
    let (read_tx, read_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    *INITIALIZATION_HOOK.lock().unwrap() = Some(Box::new(move || {
        read_tx.send(()).unwrap();
        release_rx.recv().unwrap();
    }));
    let initializer = std::thread::spawn(|| get_runtime_coordinator().unwrap());
    read_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    let mut config = crate::settings::get_config();
    config.trust_weight = 0.83;
    let (saved_tx, saved_rx) = std::sync::mpsc::channel();
    let saver = std::thread::spawn(move || {
        crate::settings::save_config(config).unwrap();
        saved_tx.send(()).unwrap();
    });
    // The initializer holds the transition lock after reading the old
    // config. A save must not finish until publication is complete.
    assert!(saved_rx
        .recv_timeout(std::time::Duration::from_millis(100))
        .is_err());
    release_tx.send(()).unwrap();
    let coordinator = initializer.join().unwrap();
    saver.join().unwrap();
    assert_eq!(crate::settings::get_config().trust_weight, 0.83);
    assert_eq!(coordinator.status().active_trust_weight, 0.83);
    assert_eq!(coordinator.services().trust_weight(), 0.83);
}

#[test]
fn status_and_schema_do_not_replace_runtime_while_work_is_admitted() {
    if !crate::test_support::in_isolated_process(
        "chat::tests::status_and_schema_do_not_replace_runtime_while_work_is_admitted",
    ) {
        return;
    }

    let mut initial = crate::settings::get_config();
    initial.data_dir =
        std::env::temp_dir().join(format!("pivon-r11-runtime-{}", std::process::id()));
    initial.model_path = std::path::PathBuf::from("nonexistent-r11-model-root");
    initial.model_file = "nonexistent-r11-model.gguf".to_string();
    initial.server_path = std::path::PathBuf::from("nonexistent-r11-server.exe");
    initial.embedding_model_file = "nonexistent-r11-embedding.gguf".to_string();
    crate::settings::save_config(initial.clone()).unwrap();

    let admitted = get_runtime_services().unwrap();
    let mut pending = initial.clone();
    pending.chunk_size_tokens += 10;
    crate::settings::save_config(pending.clone()).unwrap();

    let status_before_reads = runtime_config_status();
    assert!(status_before_reads.replacement_pending);
    assert_eq!(
        status_before_reads.active_chunk_size_tokens,
        initial.chunk_size_tokens
    );

    let _system_status = crate::system::get_system_status();
    let _tool_schema = get_all_tool_definitions().unwrap();
    let status_during_work = runtime_config_status();
    assert!(status_during_work.replacement_pending);
    assert_eq!(
        status_during_work.active_chunk_size_tokens,
        initial.chunk_size_tokens,
    );

    drop(admitted);
    let _tool_schema_after_idle = get_all_tool_definitions().unwrap();
    // Schema inspection is pure and must not be the operation that
    // activates a pending runtime replacement.
    assert!(runtime_config_status().replacement_pending);
    let _active_after_idle = get_runtime_services().unwrap();
    let status_after_work = runtime_config_status();
    assert!(!status_after_work.replacement_pending);
    assert_eq!(
        status_after_work.active_chunk_size_tokens,
        pending.chunk_size_tokens
    );
}

#[test]
fn test_api_session_lifecycle() {
    let session = create_session(Some("API Test Session".to_string()), None).unwrap();
    assert_eq!(session.title, "API Test Session");

    let sessions = list_sessions().unwrap();
    assert!(!sessions.is_empty());

    let stats = get_context_stats().unwrap();
    assert_eq!(stats.session_id, session.id);
}

#[test]
fn session_rename_delete_reopens_persisted_state_and_preserves_tree_semantics() {
    if !crate::test_support::in_isolated_process_without_inherited_data_root(
        "chat::tests::session_rename_delete_reopens_persisted_state_and_preserves_tree_semantics",
    ) {
        return;
    }

    let database = crate::settings::get_config()
        .resolve_data_dir()
        .join("db")
        .join("pivon.db");
    let parent = create_session(Some("Parent conversation".into()), None).unwrap();
    let parent_message = {
        let manager = get_context_manager().unwrap().lock().unwrap();
        let mut turn = manager.bind_session(None).unwrap();
        manager.record_user_message_in(&mut turn, "Keep this parent branch").unwrap()
    };
    let branch =
        branch_session(parent_message.id.clone(), Some("Branch to remove".into())).unwrap();
    assert_eq!(
        branch.parent_session_id.as_deref(),
        Some(parent.id.as_str())
    );
    let branch_message = {
        let manager = get_context_manager().unwrap().lock().unwrap();
        let mut turn = manager.bind_session(None).unwrap();
        manager.record_user_message_in(&mut turn, "Delete this child branch").unwrap()
    };

    let store = get_runtime_services().unwrap().metadata_store();
    store
        .save_summary(&pivon_memory::SummaryRecord {
            id: "summary-to-delete".into(),
            session_id: branch.id.clone(),
            level: 1,
            start_message_id: None,
            end_message_id: Some(branch_message.id.clone()),
            summary_text: "A summary owned by the deleted branch.".into(),
            token_count: 8,
            created_at: 1,
            method: "extractive".into(),
            degraded: false,
            failure_reason: None,
        })
        .unwrap();
    let session_memory = store
        .remember_memory(pivon_memory::NewMemory {
            key: "session fact".into(),
            text: "Only this branch knows this fact.".into(),
            scope: MemoryScope::Session {
                session_id: branch.id.clone(),
            },
            source_session_id: Some(branch.id.clone()),
            source_message_id: Some(branch_message.id.clone()),
            provenance: pivon_memory::MemoryProvenance::ExplicitUser,
        })
        .unwrap();
    let global_memory = store
        .remember_memory(pivon_memory::NewMemory {
            key: "global fact".into(),
            text: "Keep this global fact after source deletion.".into(),
            scope: MemoryScope::Global,
            source_session_id: Some(branch.id.clone()),
            source_message_id: Some(branch_message.id.clone()),
            provenance: pivon_memory::MemoryProvenance::ExplicitUser,
        })
        .unwrap();

    let rename_error = rename_session(branch.id.clone(), "   ".into())
        .expect_err("rename rejects an empty title after trimming");
    assert!(rename_error.to_string().contains("must not be empty"));
    let renamed = rename_session(branch.id.clone(), "  Branch, renamed  ".into()).unwrap();
    assert_eq!(renamed.title, "Branch, renamed");
    let reopened_after_rename = MetadataStore::open(&database).unwrap();
    assert_eq!(
        reopened_after_rename
            .get_session(&branch.id)
            .unwrap()
            .unwrap()
            .title,
        "Branch, renamed"
    );

    let wrong_confirmation = delete_session(branch.id.clone(), "delete".into())
        .expect_err("wrong confirmation must not delete a session");
    assert!(wrong_confirmation
        .to_string()
        .contains("exact confirmation DELETE"));
    assert!(store.get_session(&branch.id).unwrap().is_some());
    assert_eq!(
        get_context_manager()
            .unwrap()
            .lock()
            .unwrap()
            .active_session_id()
            .as_deref(),
        Some(branch.id.as_str())
    );

    let foreground = try_admit_foreground_chat(9301).unwrap();
    let busy_delete = delete_session(branch.id.clone(), "DELETE".into())
        .expect_err("a foreground response must keep its session alive");
    assert!(busy_delete
        .to_string()
        .contains("foreground response is running"));
    drop(foreground);
    assert!(store.get_session(&branch.id).unwrap().is_some());

    let parent_delete = delete_session(parent.id.clone(), "DELETE".into())
        .expect_err("a parent with a branch cannot be removed first");
    assert!(parent_delete.to_string().contains("branched sessions"));
    assert_eq!(
        get_context_manager()
            .unwrap()
            .lock()
            .unwrap()
            .active_session_id()
            .as_deref(),
        Some(branch.id.as_str())
    );

    let deletion = delete_session(branch.id.clone(), "DELETE".into()).unwrap();
    assert_eq!(deletion.deleted_session_id, branch.id);
    assert_eq!(
        deletion.replacement_active_session_id.as_deref(),
        Some(parent.id.as_str())
    );
    assert_eq!(deletion.deleted_session_count, 1);
    assert_eq!(deletion.deleted_message_count, 2);
    assert_eq!(deletion.deleted_summary_count, 1);
    assert_eq!(deletion.deleted_memory_count, 1);
    assert_eq!(
        get_context_manager()
            .unwrap()
            .lock()
            .unwrap()
            .active_session_id()
            .as_deref(),
        Some(parent.id.as_str())
    );

    let reopened_after_delete = MetadataStore::open(&database).unwrap();
    assert!(reopened_after_delete
        .get_session(&branch.id)
        .unwrap()
        .is_none());
    assert!(reopened_after_delete
        .get_session_messages(&branch.id)
        .unwrap()
        .is_empty());
    assert!(reopened_after_delete
        .list_memories(MemoryFilter {
            include_forgotten: true,
            scope: Some(MemoryScope::Session {
                session_id: branch.id.clone(),
            }),
            state: None,
        })
        .unwrap()
        .is_empty());
    let persisted_memories = reopened_after_delete
        .list_memories(MemoryFilter {
            include_forgotten: true,
            scope: None,
            state: None,
        })
        .unwrap();
    let retained_global = persisted_memories
        .iter()
        .find(|memory| memory.id == global_memory.id)
        .expect("global memory remains after its source session is deleted");
    assert_eq!(
        retained_global.text.as_deref(),
        Some("Keep this global fact after source deletion.")
    );
    assert_eq!(retained_global.source_session_id, None);
    assert_eq!(retained_global.source_message_id, None);
    assert!(!persisted_memories
        .iter()
        .any(|memory| memory.id == session_memory.id));

    let last_deletion = delete_session(parent.id.clone(), "DELETE".into()).unwrap();
    assert_eq!(last_deletion.replacement_active_session_id, None);
    let manager = get_context_manager().unwrap().lock().unwrap();
    assert_eq!(manager.active_session_id(), None);
    assert_eq!(manager.get_active_leaf(), None);
    assert!(manager.list_sessions().unwrap().is_empty());
    let next_session = manager.ensure_active_session().unwrap();
    assert!(manager
        .list_sessions()
        .unwrap()
        .iter()
        .any(|s| s.id == next_session.id));
}

#[test]
fn test_tool_approval_oneshot_resolution() {
    let req_id = "test_req_123".to_string();
    let (tx, rx) = oneshot::channel();
    {
        let mut map = get_tool_approvals().lock().unwrap();
        map.insert(req_id.clone(), tx);
    }

    approve_tool(req_id.clone(), true)
        .unwrap_or_else(|error| panic!("tool approval failed: {error:#}"));
    let result = rx.blocking_recv().unwrap();
    assert!(result);
}

#[test]
fn explicit_memory_tools_are_exposed_by_the_store_free_schema_route() {
    let definitions = get_all_tool_definitions().unwrap();
    let names: Vec<_> = definitions
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|definition| definition["function"]["name"].as_str())
        .collect();
    for expected in ["memory", "search", "knowledge_search"] {
        assert!(names.contains(&expected), "missing {expected} schema");
    }
    for retired in [
        "remember_memory",
        "list_memories",
        "update_memory",
        "forget_memory",
        "web_search",
        "deep_search",
        "rate_source_trust",
        "index_folder",
        "get_current_time",
    ] {
        assert!(
            !names.contains(&retired),
            "retired {retired} schema remains exposed"
        );
    }
}

#[test]
fn gui_schema_snapshot_matches_the_configured_runtime_registry() {
    if !crate::test_support::in_isolated_process(
        "chat::tests::gui_schema_snapshot_matches_the_configured_runtime_registry",
    ) {
        return;
    }
    let runtime = get_runtime_services().unwrap();
    let mut dispatcher = ToolDispatcher::with_policy(ToolExecutionPolicy::current());
    dispatcher.register_all(runtime.native_tools());
    let actual = dispatcher.openai_tools_definitions();
    assert_eq!(get_all_tool_definitions().unwrap(), actual);
    let names: Vec<_> = actual
        .as_array()
        .unwrap()
        .iter()
        .map(|schema| schema["function"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec![
            "cancel_scheduled_task",
            "compute",
            "file_batch",
            "find_skills",
            "hardware_diagnostics",
            "install_skill",
            "knowledge_search",
            "list_dir",
            "list_scheduled_tasks",
            "memory",
            "read_file",
            "read_result",
            "read_skills",
            "recall_history",
            "ripgrep_search",
            "schedule_task",
            "search",
            "shell_exec",
            "write_file"
        ]
    );
    eprintln!(
        "Q07 schema snapshot: {} native schemas, {} UTF-8 bytes",
        names.len(),
        serde_json::to_vec(&actual).unwrap().len()
    );
}

#[test]
fn api_engine_event_boundary_persists_complete_tool_groups() {
    let config = PivonConfig::default();
    let store = MetadataStore::open_in_memory().unwrap();
    let context_manager = Mutex::new(ContextManager::new(store.clone(), &config));
    let session = context_manager
        .lock()
        .unwrap()
        .create_session(Some("API tool group"), None, None)
        .unwrap();
    let stream_context = {
        let manager = context_manager.lock().unwrap();
        let mut context = manager.bind_session(Some(&session.id)).unwrap();
        manager
            .record_user_message_in(&mut context, "use both tools")
            .unwrap();
        manager.activate_context_if_foreground(&context);
        Mutex::new(context)
    };
    let calls = vec![
        ToolCall {
            id: "api_call_a".into(),
            call_type: "function".into(),
            function: FunctionCall {
                name: "first_tool".into(),
                arguments: "{}".into(),
            },
        },
        ToolCall {
            id: "api_call_b".into(),
            call_type: "function".into(),
            function: FunctionCall {
                name: "second_tool".into(),
                arguments: "{}".into(),
            },
        },
    ];
    persist_tool_engine_event(
        &context_manager,
        &stream_context,
        42,
        &ToolEngineEvent::AssistantToolCalls { calls: &calls },
    )
    .unwrap();
    for (call_id, name, output) in [
        ("api_call_a", "first_tool", "first result"),
        ("api_call_b", "second_tool", "rejected result"),
    ] {
        persist_tool_engine_event(
            &context_manager,
            &stream_context,
            42,
            &ToolEngineEvent::ToolResult {
                call_id,
                name,
                output,
                success: name == "first_tool",
                outcome: if name == "first_tool" {
                    pivon_memory::ToolOutcomeStatus::VerifiedSuccess
                } else {
                    pivon_memory::ToolOutcomeStatus::Failed
                },
                sources: &[],
            },
        )
        .unwrap();
    }

    let messages = store.get_session_messages(&session.id).unwrap();
    let envelope = messages
        .iter()
        .find(|message| message.tool_calls_json.is_some())
        .expect("assistant envelope must be durable");
    let saved_calls: Vec<ToolCall> =
        serde_json::from_str(envelope.tool_calls_json.as_deref().unwrap()).unwrap();
    assert_eq!(saved_calls, calls);
    assert_eq!(
        messages
            .iter()
            .filter(|message| message.role == "tool")
            .count(),
        2
    );
}

#[test]
fn test_cancel_stream_registry() {
    let stream_id = 999;
    let token = CancellationToken::new();
    {
        let mut streams = get_active_streams().lock().unwrap();
        streams.insert(stream_id, token.clone());
    }

    assert!(!token.is_cancelled());
    cancel_stream(stream_id)
        .unwrap_or_else(|error| panic!("stream cancellation failed: {error:#}"));
    assert!(token.is_cancelled());
    get_active_streams().lock().unwrap().remove(&stream_id);
}

#[test]
fn cancelled_stream_removes_pending_approvals_and_late_approval_cannot_run() {
    let stream_id = 998;
    let request_id = format!("{stream_id}:call_late");
    let (sender, mut receiver) = oneshot::channel();
    get_tool_approvals()
        .lock()
        .unwrap()
        .insert(request_id.clone(), sender);

    remove_tool_approvals_for_stream(stream_id);
    assert!(receiver.try_recv().is_err());
    let error = approve_tool(request_id, true).expect_err("late approval must be rejected");
    assert!(error.to_string().contains("not found"));
}

#[test]
fn terminal_stream_event_is_emitted_only_once() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let emitter: EventEmitter = Arc::new(Mutex::new(Box::new(move |event| {
        sink.lock().unwrap().push(event);
    }) as Box<dyn FnMut(StreamEvent) + Send>));
    let emitted = AtomicBool::new(false);

    emit_terminal_event(&emitter, &emitted, StreamEvent::Cancelled);
    emit_terminal_event(
        &emitter,
        &emitted,
        StreamEvent::Error {
            message: "late error".to_string(),
        },
    );

    let events = events.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert!(matches!(events[0], StreamEvent::Cancelled));
}

#[test]
fn cleanup_uncertainty_maps_to_error_terminal_instead_of_cancelled() {
    let uncertain = anyhow::Error::new(ToolCleanupError::new(
        "mcp_external_effect",
        CleanupStatus::Uncertain,
        "external effect outcome is unknown",
    ));
    assert!(matches!(
        terminal_event_for_error(&uncertain, true),
        StreamEvent::Error { message } if message.contains("external effect outcome is unknown")
    ));

    let ordinary_cancel = anyhow::anyhow!("Inference cancelled by user.");
    assert!(matches!(
        terminal_event_for_error(&ordinary_cancel, true),
        StreamEvent::Cancelled
    ));
}

#[test]
fn persisted_cleanup_uncertainty_survives_reopen_and_allows_retry_history() {
    let root = std::env::temp_dir().join(format!(
        "pivon-c05-api-history-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock should be after epoch")
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).expect("create private API fixture root");
    let database = root.join("sessions.sqlite");
    let config = PivonConfig::default();
    let store = MetadataStore::open(&database).expect("open private database");
    let context_manager = Mutex::new(ContextManager::new(store.clone(), &config));
    let session = context_manager
        .lock()
        .unwrap()
        .create_session(Some("cleanup uncertainty"), None, None)
        .unwrap();
    let stream_context = {
        let manager = context_manager.lock().unwrap();
        let mut context = manager.bind_session(Some(&session.id)).unwrap();
        manager
            .record_user_message_in(&mut context, "run the external effect")
            .unwrap();
        manager.activate_context_if_foreground(&context);
        Mutex::new(context)
    };
    let calls = vec![ToolCall {
        id: "cleanup-call".into(),
        call_type: "function".into(),
        function: FunctionCall {
            name: "mcp_external_effect".into(),
            arguments: "{}".into(),
        },
    }];
    persist_tool_engine_event(
        &context_manager,
        &stream_context,
        705,
        &ToolEngineEvent::AssistantToolCalls { calls: &calls },
    )
    .unwrap();
    persist_tool_engine_event(
        &context_manager,
        &stream_context,
        705,
        &ToolEngineEvent::ToolResult {
            call_id: "cleanup-call",
            name: "mcp_external_effect",
            output: "Tool cleanup incomplete/uncertain; external effect outcome is unknown.",
            success: false,
            outcome: pivon_memory::ToolOutcomeStatus::Unverified,
            sources: &[],
        },
    )
    .unwrap();
    drop(stream_context);
    drop(context_manager);
    drop(store);

    let reopened = MetadataStore::open(&database).expect("reopen private database");
    let messages = reopened
        .get_session_messages(&session.id)
        .expect("read persisted retry history");
    assert!(messages.iter().any(|message| {
        message.role == "tool"
            && message
                .content
                .as_deref()
                .is_some_and(|content| content.contains("cleanup incomplete/uncertain"))
    }));

    let retry_manager = ContextManager::new(reopened.clone(), &config);
    let mut retry_context = retry_manager
        .bind_session(Some(&session.id))
        .expect("bind persisted session for retry");
    retry_manager
        .record_user_message_in(&mut retry_context, "retry after cleanup review")
        .expect("append valid next-request history");
    let retry_messages = reopened
        .get_session_messages(&session.id)
        .expect("read retry history after reopen");
    assert!(retry_messages
        .iter()
        .any(|message| message.content.as_deref() == Some("retry after cleanup review")));
    drop(retry_context);
    drop(retry_manager);
    drop(reopened);
    std::fs::remove_dir_all(root).expect("remove private API fixture root");
}

#[test]
fn source_event_and_durable_record_share_the_same_invocation_evidence() {
    let store = MetadataStore::open_in_memory().unwrap();
    let manager = Mutex::new(ContextManager::new(store.clone(), &PivonConfig::default()));
    let session = manager.lock().unwrap().create_session(None, None, None).unwrap();
    let mut context = manager
        .lock()
        .unwrap()
        .bind_session(Some(&session.id))
        .unwrap();
    manager
        .lock()
        .unwrap()
        .record_user_message_in(&mut context, "search fixture")
        .unwrap();
    let context = Mutex::new(context);
    let calls = vec![ToolCall {
        id: "source-invocation".into(),
        call_type: "function".into(),
        function: FunctionCall {
            name: "search".into(),
            arguments: "{\"query\":\"fixture\"}".into(),
        },
    }];
    persist_tool_engine_event(
        &manager,
        &context,
        706,
        &ToolEngineEvent::AssistantToolCalls { calls: &calls },
    )
    .unwrap();
    let sources = vec![pivon_memory::SourceEvidence {
        source_id: pivon_memory::source_identity("https://fixture.example/source"),
        url: "https://fixture.example/source".into(),
        title: "Fixture".into(),
        snippet: "Evidence".into(),
        domain: "fixture.example".into(),
        provider: "fixture".into(),
        relevance_score: 1.0,
        rank_score: 0.8,
        domain_prior_score: 5.0,
        legacy_rating_count: 0,
        domain_preference: None,
        preference_available: true,
    }];
    let event = ToolEngineEvent::ToolResult {
        call_id: "source-invocation",
        name: "search",
        output: "source finding",
        success: true,
        outcome: pivon_memory::ToolOutcomeStatus::VerifiedSuccess,
        sources: &sources,
    };
    let stream = stream_event_for_tool_engine_event(&event).unwrap();
    persist_tool_engine_event(&manager, &context, 706, &event).unwrap();
    let record = store
        .get_session_messages(&session.id)
        .unwrap()
        .into_iter()
        .find(|record| record.role == "tool")
        .unwrap();
    let durable: Vec<pivon_memory::SourceEvidence> =
        serde_json::from_str(record.sources_json.as_deref().unwrap()).unwrap();
    assert_eq!(record.tool_call_id.as_deref(), Some("source-invocation"));
    match stream {
        StreamEvent::ToolFinished {
            tool_call_id: call_id,
            sources: streamed,
            ..
        } => {
            assert_eq!(call_id, "source-invocation");
            assert_eq!(streamed, durable);
        }
        other => panic!("unexpected stream event: {other:?}"),
    }
}

#[test]
fn production_tool_event_mapping_preserves_ids_on_reverse_completion() {
    let first_args = serde_json::json!({"path": "a.txt"});
    let second_args = serde_json::json!({"path": "b.txt"});
    let events = vec![
        stream_event_for_tool_engine_event(&ToolEngineEvent::CallingTool {
            call_id: "call-a",
            name: "read_file",
            raw_arguments: "{}",
            arguments: &first_args,
        }),
        stream_event_for_tool_engine_event(&ToolEngineEvent::CallingTool {
            call_id: "call-b",
            name: "read_file",
            raw_arguments: "{}",
            arguments: &second_args,
        }),
        stream_event_for_tool_engine_event(&ToolEngineEvent::ToolResult {
            call_id: "call-b",
            name: "read_file",
            output: "b output",
            success: true,
            outcome: pivon_memory::ToolOutcomeStatus::VerifiedSuccess,
            sources: &[],
        }),
        stream_event_for_tool_engine_event(&ToolEngineEvent::ToolResult {
            call_id: "call-a",
            name: "read_file",
            output: "a output",
            success: false,
            outcome: pivon_memory::ToolOutcomeStatus::Failed,
            sources: &[],
        }),
    ];

    assert_eq!(
        events,
        vec![
            Some(StreamEvent::ToolStarted {
                tool_call_id: "call-a".to_string(),
                tool_name: "read_file".to_string(),
                arguments: first_args,
            }),
            Some(StreamEvent::ToolStarted {
                tool_call_id: "call-b".to_string(),
                tool_name: "read_file".to_string(),
                arguments: second_args,
            }),
            Some(StreamEvent::ToolFinished {
                tool_call_id: "call-b".to_string(),
                tool_name: "read_file".to_string(),
                output: "b output".to_string(),
                success: true,
                outcome: pivon_memory::ToolOutcomeStatus::VerifiedSuccess,
                sources: Vec::new(),
            }),
            Some(StreamEvent::ToolFinished {
                tool_call_id: "call-a".to_string(),
                tool_name: "read_file".to_string(),
                output: "a output".to_string(),
                success: false,
                outcome: pivon_memory::ToolOutcomeStatus::Failed,
                sources: Vec::new(),
            }),
        ]
    );
}

#[test]
fn foreground_chat_admission_is_single_and_releases_on_drop() {
    if !crate::test_support::in_isolated_process(
        "chat::tests::foreground_chat_admission_is_single_and_releases_on_drop",
    ) {
        return;
    }
    let first = try_admit_foreground_chat(7001).expect("first chat is admitted");
    let second = try_admit_foreground_chat(7002)
        .err()
        .expect("second chat must be busy");
    assert!(second.to_string().contains("already running"));
    drop(first);
    assert!(try_admit_foreground_chat(7002).is_ok());
    *get_foreground_chat().lock().unwrap() = None;
}

#[tokio::test]
async fn overlapping_send_returns_busy_before_runtime_or_storage_work() {
    if !crate::test_support::in_isolated_process(
        "chat::tests::overlapping_send_returns_busy_before_runtime_or_storage_work",
    ) {
        return;
    }
    let first = try_admit_foreground_chat(7101).expect("first chat is admitted");
    let stream_id = allocate_stream_id();
    let result = send_message_stream_to_emitter(
        stream_id,
        "draft must remain with caller".to_string(),
        Vec::new(),
        Vec::new(),
        None,
        None,
        Arc::new(Mutex::new(
            Box::new(|_| {}) as Box<dyn FnMut(StreamEvent) + Send>
        )),
    )
    .await;
    let error = result.expect_err("overlapping send must be rejected");
    assert!(error.to_string().contains("already running"));
    assert!(!get_active_streams()
        .lock()
        .unwrap()
        .contains_key(&stream_id));
    drop(first);
}

#[test]
fn test_debug_snapshot_tracks_unpersisted_turn_data() {
    let stream_id = allocate_stream_id();
    begin_debug_snapshot(stream_id, "debug-test-session");

    record_debug_thought(stream_id, "considering");
    record_debug_content(stream_id, "answer");
    let args = serde_json::json!({"query": "live"});
    record_debug_tool(stream_id, "call-live", "web_search", &args, None);
    record_debug_tool(
        stream_id,
        "call-live",
        "web_search",
        &Value::Null,
        Some("result"),
    );

    let DebugSnapshotLookup::Available(snapshot) = active_debug_snapshot("debug-test-session")
    else {
        panic!("debug snapshot")
    };
    assert_eq!(snapshot.active_thought(), "considering");
    assert_eq!(snapshot.messages()[0]["content"], "answer");
    assert_eq!(
        snapshot.messages()[0]["tools"][0]["tool_name"],
        "web_search"
    );
    assert_eq!(
        snapshot.messages()[0]["tools"][0]["tool_call_id"],
        "call-live"
    );
    assert_eq!(snapshot.messages()[0]["tools"][0]["output"], "result");

    clear_active_debug_snapshot(&snapshot);
    get_active_streams().lock().unwrap().remove(&stream_id);
}

#[test]
fn denied_approval_duplicate_observations_remain_one_identity_bound_record() {
    let stream_id = allocate_stream_id();
    begin_debug_snapshot(stream_id, "denied-tool-session");
    let args = serde_json::json!({"path": "secret.txt"});
    record_debug_tool(stream_id, "call-denied", "write_file", &args, None);
    record_debug_tool(stream_id, "call-denied", "write_file", &args, None);
    record_debug_tool(
        stream_id,
        "call-denied",
        "write_file",
        &Value::Null,
        Some("Tool execution was rejected by the user."),
    );

    let DebugSnapshotLookup::Available(snapshot) = active_debug_snapshot("denied-tool-session")
    else {
        panic!("debug snapshot missing")
    };
    let tools = snapshot.messages()[0]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["tool_call_id"], "call-denied");
    assert_eq!(tools[0]["arguments"]["path"], "secret.txt");
    assert_eq!(
        tools[0]["output"],
        "Tool execution was rejected by the user."
    );
    clear_active_debug_snapshot(&snapshot);
    get_active_streams().lock().unwrap().remove(&stream_id);
}

#[tokio::test]
async fn test_cancelled_stream_does_not_start_inference() {
    if !crate::test_support::in_isolated_process(
        "chat::tests::test_cancelled_stream_does_not_start_inference",
    ) {
        return;
    }
    // Keep this unit test offline so host-cached external MCP servers
    // (e.g. uvx mcp-server-git) are not spawned during cancellation checks.
    crate::settings::get_cached_config()
        .lock()
        .unwrap()
        .internet_enabled = false;
    ToolExecutionPolicy::set_current_internet_enabled(false);
    let stream_id = allocate_stream_id();
    get_active_streams()
        .lock()
        .unwrap()
        .get(&stream_id)
        .expect("allocated stream token")
        .cancel();
    let events = Arc::new(Mutex::new(Vec::new()));
    let event_sink = events.clone();
    let res = send_message_stream_to_emitter(
        stream_id,
        "Hello test".to_string(),
        Vec::new(),
        Vec::new(),
        None,
        None,
        Arc::new(Mutex::new(Box::new(move |evt| {
            event_sink.lock().unwrap().push(evt);
        }) as Box<dyn FnMut(StreamEvent) + Send>)),
    )
    .await;
    let events = events.lock().unwrap();

    assert_eq!(res.unwrap(), "Inference cancelled.");
    assert!(events.iter().any(|e| matches!(e, StreamEvent::Cancelled)));
}

struct CachedExternalProbe {
    shutdowns: Arc<AtomicUsize>,
}

#[async_trait]
impl Tool for CachedExternalProbe {
    fn name(&self) -> &str {
        "cached_probe"
    }

    fn description(&self) -> &str {
        "Injected cached MCP probe"
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({"type": "object"})
    }

    fn capability(&self, _args: &Value) -> ToolCapability {
        ToolCapability::UnrestrictedExternal
    }

    fn shutdown(&self) {
        self.shutdowns.fetch_add(1, Ordering::SeqCst);
    }

    async fn execute(&self, _args: Value) -> anyhow::Result<String> {
        Ok("not called".to_string())
    }
}

static MCP_CACHE_TEST_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn offline_policy_immediately_clears_cached_mcp_tools() {
    let _guard = MCP_CACHE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let previous_policy = ToolExecutionPolicy::current().internet_enabled();
    let shutdowns = Arc::new(AtomicUsize::new(0));
    let probe = Arc::new(CachedExternalProbe {
        shutdowns: shutdowns.clone(),
    });
    let config = crate::settings::get_config();
    crate::state::api_state()
        .mcp_tools
        .lock()
        .expect("MCP cache lock")
        .replace(CachedMcpTools {
            key: McpCacheKey::for_workspace(
                &config,
                config.resolve_project_folder(),
                Vec::new(),
            ),
            tools: vec![probe],
        });

    ensure_mcp_policy_hook();
    ToolExecutionPolicy::set_current_internet_enabled(false);
    assert_eq!(shutdowns.load(Ordering::SeqCst), 1);
    assert!(crate::state::api_state()
        .mcp_tools
        .lock()
        .ok()
        .and_then(|cached| cached.clone())
        .is_none());
    ToolExecutionPolicy::set_current_internet_enabled(previous_policy);
}

#[test]
fn mcp_cache_invalidates_and_shuts_down_transports_when_workspace_changes() {
    let _guard = MCP_CACHE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let previous_policy = ToolExecutionPolicy::current().internet_enabled();
    ToolExecutionPolicy::set_current_internet_enabled(true);

    let shutdowns = Arc::new(AtomicUsize::new(0));
    let probe = Arc::new(CachedExternalProbe {
        shutdowns: shutdowns.clone(),
    });
    let cfg_a = PivonConfig {
        project_folder: Some(std::path::PathBuf::from("/tmp/pivon-workspace-a")),
        ..Default::default()
    };
    let cfg_b = PivonConfig {
        project_folder: Some(std::path::PathBuf::from("/tmp/pivon-workspace-b")),
        ..Default::default()
    };

    cache_mcp_tools(
        McpCacheKey::for_workspace(&cfg_a, cfg_a.resolve_project_folder(), Vec::new()),
        vec![probe],
    );
    assert!(cached_mcp_tools(&cfg_a, &cfg_a.resolve_project_folder(), &[]).is_some());
    assert_eq!(shutdowns.load(Ordering::SeqCst), 0);

    // Changing workspace invalidates the cache and shuts down the old transport.
    assert!(cached_mcp_tools(&cfg_b, &cfg_b.resolve_project_folder(), &[]).is_none());
    assert_eq!(shutdowns.load(Ordering::SeqCst), 1);

    ToolExecutionPolicy::set_current_internet_enabled(previous_policy);
}

#[test]
fn title_from_message_uses_first_line_collapsed() {
    assert_eq!(
        super::title_from_message("\n  Plan   my\ttrip  \nsecond line").as_deref(),
        Some("Plan my trip")
    );
    assert_eq!(super::title_from_message("  \n "), None);
}

#[test]
fn title_from_message_cuts_long_text_at_a_word() {
    let long = "word ".repeat(40);
    let title = super::title_from_message(&long).unwrap();
    assert!(title.chars().count() <= 80);
    assert!(title.ends_with("word"));
    let one = "x".repeat(200);
    assert_eq!(super::title_from_message(&one).unwrap().chars().count(), 80);
}

#[tokio::test]
async fn recall_forget_reopen_export_and_next_model_request_leak_nothing() {
    let root = std::env::temp_dir().join(format!(
        "pivon-blocker3-recall-forget-{}",
        uuid::Uuid::new_v4()
    ));
    let db_path = root.join("db").join("pivon.db");
    let attachments_dir = root.join("attachments");
    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&attachments_dir).unwrap();

    let png_bytes = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x04\0\0\0\x04\x08\x06\0\0\0";
    let attachment =
        pivon_core::attachments::import(&attachments_dir, "confidential_diagram.png", png_bytes)
            .unwrap();
    let attachment_disk_path =
        pivon_core::attachments::path_for(&attachments_dir, &attachment.id).unwrap();
    assert!(attachment_disk_path.exists());
    let attachments_json =
        pivon_core::attachments::MessageAttachment::list_to_json(std::slice::from_ref(&attachment));

    let secret_msg_id = "msg_secret_attach_01".to_string();
    {
        let store = MetadataStore::open(&db_path).unwrap();
        store
            .create_session("s1", None, "Blocker3 Session", None)
            .unwrap();

        // 1. Original secret turn with attachment.
        let secret_msg = pivon_memory::MessageRecord {
            id: secret_msg_id.clone(),
            session_id: "s1".to_string(),
            parent_message_id: None,
            role: "user".to_string(),
            content: Some("Secret launch passphrase is ORION_9911_DELTA.".to_string()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            attachments_json: attachments_json.clone(),
            tool_outcome: None,
            scrubbed: false,
            token_count: 20,
            created_at: 1_700_000_001,
        };
        store.add_session_message(&secret_msg).unwrap();
        store.index_episodic_turn(&secret_msg, None).unwrap();

        // 2. Recall the secret turn via RecallHistoryTool and persist the tool + assistant turns.
        let scope =
            pivon_tools::read_result::ResultScopeHandle::new("s1", Some(secret_msg_id.clone()));
        let recall_tool =
            pivon_tools::recall_history::RecallHistoryTool::new(store.clone(), Some(scope), None);
        let recalled = pivon_tools::Tool::execute_result(
            &recall_tool,
            serde_json::json!({"query": "launch passphrase"}),
        )
        .await
        .unwrap();
        assert!(recalled.output.contains("ORION_9911_DELTA"));
        assert!(!recalled.sources.is_empty());
        let sources_json = serde_json::to_string(&recalled.sources).unwrap();

        let call_json = serde_json::to_string(&vec![ToolCall {
            id: "call_recall_1".to_string(),
            call_type: "function".to_string(),
            function: FunctionCall {
                name: "recall_history".to_string(),
                arguments: r#"{"query":"launch passphrase"}"#.to_string(),
            },
        }])
        .unwrap();
        store
            .add_session_message(&pivon_memory::MessageRecord {
                id: "m_asst_call".to_string(),
                session_id: "s1".to_string(),
                parent_message_id: Some(secret_msg_id.clone()),
                role: "assistant".to_string(),
                content: None,
                name: None,
                tool_call_id: None,
                tool_calls_json: Some(call_json),
                sources_json: None,
                attachments_json: None,
                tool_outcome: None,
                scrubbed: false,
                token_count: 10,
                created_at: 1_700_000_002,
            })
            .unwrap();
        store
            .add_session_message(&pivon_memory::MessageRecord {
                id: "m_recall_tool".to_string(),
                session_id: "s1".to_string(),
                parent_message_id: Some("m_asst_call".to_string()),
                role: "tool".to_string(),
                content: Some(recalled.output),
                name: Some("recall_history".to_string()),
                tool_call_id: Some("call_recall_1".to_string()),
                tool_calls_json: None,
                sources_json: Some(sources_json.clone()),
                attachments_json: None,
                tool_outcome: Some(pivon_memory::ToolOutcomeStatus::VerifiedSuccess),
                scrubbed: false,
                token_count: 30,
                created_at: 1_700_000_003,
            })
            .unwrap();
        store
            .add_session_message(&pivon_memory::MessageRecord {
                id: "m_asst_reply".to_string(),
                session_id: "s1".to_string(),
                parent_message_id: Some("m_recall_tool".to_string()),
                role: "assistant".to_string(),
                content: Some("I checked your history.".to_string()),
                name: None,
                tool_call_id: None,
                tool_calls_json: None,
                sources_json: Some(sources_json),
                attachments_json: None,
                tool_outcome: None,
                scrubbed: false,
                token_count: 8,
                created_at: 1_700_000_004,
            })
            .unwrap();

        // 3. Forget the secret turn and prune unreferenced attachments on disk.
        assert!(store.forget_message(&secret_msg_id).unwrap());
        let removed = crate::attachments::remove_unreferenced_in(&store, &root).unwrap();
        assert_eq!(removed, 1, "unreferenced attachment blob must be deleted");
    }

    assert!(
        !attachment_disk_path.exists(),
        "forgotten attachment file must be removed from disk"
    );

    // 4. Reopen SQLite from disk, export JSON & Markdown, and inspect the next model request.
    let reopened = MetadataStore::open(&db_path).unwrap();
    let export_json = reopened.export_session_json("s1").unwrap();
    let export_md = reopened.export_session_markdown("s1").unwrap();
    for (label, text) in [("json", &export_json), ("markdown", &export_md)] {
        assert!(
            !text.contains("ORION_9911_DELTA"),
            "{label} export leaked forgotten passphrase: {text}"
        );
        assert!(
            !text.contains("confidential_diagram.png"),
            "{label} export leaked forgotten attachment name: {text}"
        );
        assert!(
            !text.contains(&attachment.id),
            "{label} export leaked forgotten attachment hash: {text}"
        );
    }

    // 5. Inspect the next model request built by ContextManager.
    let cfg = PivonConfig {
        data_dir: root.clone(),
        ..PivonConfig::default()
    };
    let cm = ContextManager::new(reopened, &cfg);
    cm.set_active_leaf("s1", Some("m_asst_reply".to_string()))
        .unwrap();
    let mut turn = cm.bind_session(None).unwrap();
    cm.record_user_message_in(&mut turn, "What did I say earlier?").unwrap();
    cm.activate_context_if_foreground(&turn);
    let assembled = cm.assemble_context(None).unwrap();
    for msg in &assembled.messages {
        let serialized = serde_json::to_string(msg).unwrap();
        assert!(
            !serialized.contains("ORION_9911_DELTA"),
            "next model request leaked forgotten content: {serialized}"
        );
        assert!(
            !serialized.contains("confidential_diagram.png"),
            "next model request leaked forgotten attachment: {serialized}"
        );
        assert!(
            msg.media.attachments.is_empty(),
            "next model request still carried forgotten attachment media"
        );
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn persists_tool_protocol_before_a_turn_can_fail() {
    let store = MetadataStore::open_in_memory().unwrap();
    let manager = ContextManager::new(store.clone(), &PivonConfig::default());
    let session = manager
        .create_session(Some("Interrupted tool turn"), None, None)
        .unwrap();
    let mut ctx = manager.bind_session(Some(&session.id)).unwrap();
    manager
        .record_user_message_in(&mut ctx, "Inspect a file")
        .unwrap();
    let calls: Vec<pivon_core::engine::ToolCall> = serde_json::from_value(serde_json::json!([
        {"id":"denied-write", "type":"function", "function":{"name":"write_file", "arguments":"{\"path\":\"private.txt\",\"content\":\"sentinel\"}"}}
    ])).unwrap();
    persist_tool_event_in(
        &manager,
        &mut ctx,
        &ToolEngineEvent::AssistantToolCalls { calls: &calls },
    )
    .unwrap();
    persist_tool_event_in(
        &manager,
        &mut ctx,
        &ToolEngineEvent::ToolResult {
            call_id: "denied-write",
            name: "write_file",
            output: "Rejected",
            success: false,
            outcome: pivon_memory::ToolOutcomeStatus::Denied,
            sources: &[],
        },
    )
    .unwrap();
    let messages = store.get_session_messages(&session.id).unwrap();
    assert_eq!(messages.len(), 3);
    assert_eq!(
        messages[1].tool_calls_json.as_deref(),
        Some(serde_json::to_string(&calls).unwrap().as_str())
    );
    assert_eq!(
        messages[2].parent_message_id.as_deref(),
        Some(messages[1].id.as_str())
    );
    assert_eq!(messages[2].tool_call_id.as_deref(), Some("denied-write"));
}
