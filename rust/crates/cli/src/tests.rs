use super::*;
use pivon_core::context::ContextManager;
use pivon_memory::MetadataStore;
use std::fs;

#[test]
fn cli_persists_tool_protocol_before_a_turn_can_fail() {
    let store = MetadataStore::open_in_memory().unwrap();
    let manager = ContextManager::new(store.clone(), &PivonConfig::default());
    let session = manager
        .create_session(Some("Interrupted tool turn"), None)
        .unwrap();
    manager.record_user_message("Inspect a file").unwrap();
    let calls: Vec<pivon_core::engine::ToolCall> = serde_json::from_value(serde_json::json!([
        {"id":"denied-write", "type":"function", "function":{"name":"write_file", "arguments":"{\"path\":\"private.txt\",\"content\":\"sentinel\"}"}}
    ])).unwrap();
    pivon_api::chat::persist_tool_event(
        &manager,
        &ToolEngineEvent::AssistantToolCalls { calls: &calls },
    )
    .unwrap();
    pivon_api::chat::persist_tool_event(
        &manager,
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

#[test]
fn cli_setup_errors_are_actionable_and_optional_rag_does_not_block_chat() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let fixture =
        std::env::temp_dir().join(format!("pivon-cli-setup-{}-{nonce}", std::process::id()));
    let runtime_path = fixture.join("llama").join("llama-server.exe");
    let model_path = fixture.join("models").join("chat.gguf");
    let embedding_path = fixture.join("embeddings").join("nomic.gguf");
    let config = PivonConfig {
        server_path: runtime_path.clone(),
        model_path: model_path.parent().unwrap().to_path_buf(),
        model_file: "chat.gguf".to_string(),
        embedding_model_file: embedding_path.to_string_lossy().into_owned(),
        internet_enabled: false,
        ..PivonConfig::default()
    };

    let missing_runtime = validate_cli_setup_paths(&config).unwrap_err().to_string();
    assert!(missing_runtime.contains(&runtime_path.to_string_lossy().to_string()));
    assert!(missing_runtime.contains("https://github.com/ggml-org/llama.cpp/releases"));

    std::fs::create_dir_all(runtime_path.parent().unwrap()).unwrap();
    std::fs::write(&runtime_path, b"fixture executable").unwrap();
    let missing_model = validate_cli_setup_paths(&config).unwrap_err().to_string();
    assert!(missing_model.contains(&model_path.to_string_lossy().to_string()));
    assert!(missing_model.contains("https://huggingface.co/unsloth/Qwen3.5-4B-GGUF"));

    std::fs::create_dir_all(model_path.parent().unwrap()).unwrap();
    std::fs::write(&model_path, b"not a model").unwrap();
    let invalid_model = validate_cli_setup_paths(&config).unwrap_err().to_string();
    assert!(invalid_model.contains("not a GGUF file"));

    std::fs::write(&model_path, b"GGUFfixture").unwrap();
    validate_cli_setup_paths(&config)
        .expect("valid local inference files should pass even when optional services are absent");
    let warnings = optional_cli_setup_warnings(&config);
    assert!(warnings.iter().any(|warning| {
        warning.contains("optional CPU embedding model is missing")
            && warning.contains("Local chat remains available")
    }));
    assert!(warnings
        .iter()
        .any(|warning| warning.contains("Offline mode is enabled")));
    std::fs::remove_dir_all(fixture).unwrap();
}

#[test]
fn explicit_config_argument_skips_default_initialization_and_requires_the_exact_file() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let fixture =
        std::env::temp_dir().join(format!("pivon-cli-config-{}-{nonce}", std::process::id()));
    let default_path = fixture.join("LocalAppData/Pivon/config/default.toml");
    let explicit_path = fixture.join("custom/settings.toml");
    std::fs::create_dir_all(explicit_path.parent().unwrap()).unwrap();
    let explicit_config = PivonConfig {
        model_file: "explicit-model.gguf".to_owned(),
        ..PivonConfig::default()
    };
    std::fs::write(&explicit_path, toml::to_string(&explicit_config).unwrap()).unwrap();
    let args = vec![
        "pivon-cli".to_owned(),
        "--config".to_owned(),
        explicit_path.to_string_lossy().into_owned(),
        "--prompt".to_owned(),
        "hello".to_owned(),
    ];
    let default_initializer_called = std::cell::Cell::new(false);
    let (selected, is_explicit) = cli_config_path(&args, || {
        default_initializer_called.set(true);
        std::fs::create_dir_all(default_path.parent().unwrap())?;
        std::fs::write(&default_path, "unexpected default file")?;
        Ok(default_path.clone())
    })
    .unwrap();

    assert_eq!(selected, explicit_path);
    assert!(is_explicit);
    assert!(!default_initializer_called.get());
    assert!(
        !default_path.exists(),
        "explicit config must not initialize the default file"
    );
    assert_eq!(
        PivonConfig::load(&selected).unwrap().model_file,
        "explicit-model.gguf"
    );

    let missing_explicit = fixture.join("missing.toml");
    let missing_args = vec![
        "pivon-cli".to_owned(),
        "--config".to_owned(),
        missing_explicit.to_string_lossy().into_owned(),
    ];
    let (selected_missing, is_explicit) =
        cli_config_path(&missing_args, || Ok(default_path.clone())).unwrap();
    assert!(is_explicit);
    assert_eq!(selected_missing, missing_explicit);
    assert!(PivonConfig::load(&selected_missing).is_err());
    std::fs::remove_dir_all(fixture).unwrap();
}

#[test]
fn cli_memory_command_rejects_conflicting_action_and_nonobject_args() {
    assert!(cli_memory_action_args("remember", serde_json::json!({"action":"forget"})).is_err());
    assert!(cli_memory_action_args("remember", serde_json::json!([])).is_err());
    assert!(cli_memory_action_args("unknown", serde_json::json!({})).is_err());
}

#[tokio::test]
async fn cli_consolidated_memory_actions_preserve_scoped_crud() {
    let store = MetadataStore::open_in_memory().unwrap();
    let mut dispatcher = ToolDispatcher::new();
    dispatcher.register(Arc::new(pivon_tools::MemoryTool::new(store.clone())));
    let remembered = dispatcher
        .dispatch(
            "memory",
            cli_memory_action_args(
                "remember",
                serde_json::json!({
                    "key":"style", "text":"concise", "scope":{"kind":"global"}
                }),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let memory: Value = serde_json::from_str(&remembered).unwrap();
    let id = memory["id"].as_str().unwrap();
    dispatcher
        .dispatch(
            "memory",
            cli_memory_action_args(
                "update",
                serde_json::json!({
                    "memory_id":id, "key":"style", "text":"clear", "scope":{"kind":"global"}
                }),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    assert!(dispatcher
        .dispatch("memory", serde_json::json!({"action":"list"}))
        .await
        .unwrap()
        .contains("clear"));
    dispatcher
        .dispatch(
            "memory",
            cli_memory_action_args(
                "forget",
                serde_json::json!({
                    "memory_id":id, "scope":{"kind":"global"}
                }),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let forgotten = store
        .list_memories(MemoryFilter {
            include_forgotten: true,
            ..MemoryFilter::default()
        })
        .unwrap();
    assert!(forgotten[0].text.is_none());
}

#[tokio::test]
async fn cli_explicit_index_and_consolidated_knowledge_search_remain_available() {
    let root = std::env::temp_dir().join(format!("pivon-cli-index-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("fixture.md"),
        "The fixture project documents Rust ownership rules.",
    )
    .unwrap();
    let pipeline = Arc::new(
        pivon_memory::RagPipeline::new(
            None,
            None,
            pivon_memory::DeterministicTestEmbedder::new(768),
            pivon_memory::ChunkerConfig::default(),
        )
        .unwrap(),
    );
    let indexed = execute_cli_index(pipeline.clone(), root.to_str().unwrap())
        .await
        .unwrap();
    assert!(indexed.contains("1 file(s) indexed"));
    let mut dispatcher = ToolDispatcher::new();
    dispatcher.register(Arc::new(pivon_tools::KnowledgeSearchTool::new(pipeline)));
    assert!(dispatcher.get("index_folder").is_none());
    let output = dispatcher
        .dispatch(
            "knowledge_search",
            serde_json::json!({"query":"Rust ownership rules", "min_score":0.0}),
        )
        .await
        .unwrap();
    assert!(output.contains("Rust ownership rules"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn cli_persistence_boundary_ignores_ephemeral_memory_refresh() {
    let mut initial_memory = ChatMessage::user("old memory");
    initial_memory.name = Some(EXPLICIT_MEMORY_MESSAGE_NAME.to_owned());
    let initial = vec![
        ChatMessage::system("trusted system"),
        initial_memory,
        ChatMessage::user("persisted prompt"),
        ChatMessage::assistant("persisted answer"),
    ];
    let history_count = durable_history_message_count(&initial);
    assert_eq!(history_count, 2);

    let after_forget = vec![
        ChatMessage::system("trusted system"),
        ChatMessage::user("persisted prompt"),
        ChatMessage::assistant("persisted answer"),
        ChatMessage::assistant("new tool call"),
        ChatMessage::tool("new tool result", "call-1", "fixture"),
    ];
    let persisted_after_forget: Vec<_> =
        new_durable_messages(&after_forget, history_count).collect();
    assert_eq!(persisted_after_forget.len(), 2);
    assert_eq!(
        persisted_after_forget[0].content.as_deref(),
        Some("new tool call")
    );
    assert_eq!(
        persisted_after_forget[1].content.as_deref(),
        Some("new tool result")
    );

    let mut newly_added_memory = ChatMessage::user("new memory");
    newly_added_memory.name = Some(EXPLICIT_MEMORY_MESSAGE_NAME.to_owned());
    let after_remember = vec![
        ChatMessage::system("trusted system"),
        newly_added_memory,
        ChatMessage::user("persisted prompt"),
        ChatMessage::assistant("persisted answer"),
        ChatMessage::assistant("new response"),
    ];
    let persisted_after_remember: Vec<_> =
        new_durable_messages(&after_remember, history_count).collect();
    assert_eq!(persisted_after_remember.len(), 1);
    assert_eq!(
        persisted_after_remember[0].content.as_deref(),
        Some("new response")
    );
}

#[test]
fn restore_path_and_delete_confirmation_parsing_are_exact() {
    assert_eq!(
        parse_cli_restore_path(r#""C:\backup files\snapshot.json""#).unwrap(),
        PathBuf::from(r#"C:\backup files\snapshot.json"#)
    );
    assert!(parse_cli_restore_path("   ").is_err());
    assert!(is_exact_cli_delete_confirmation("DELETE\n"));
    assert!(is_exact_cli_delete_confirmation("DELETE\r\n"));
    assert!(!is_exact_cli_delete_confirmation(" DELETE\n"));
    assert!(!is_exact_cli_delete_confirmation("DELETE \n"));
    assert!(!is_exact_cli_delete_confirmation("delete\n"));
}

#[test]
fn unified_api_backup_restore_and_vector_wipe_cover_attachments_and_workflows() {
    struct PrivateRoot(PathBuf);
    impl Drop for PrivateRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "pivon-cli-unified-backup-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    let _root = PrivateRoot(root.clone());

    let data_root = root.join("data");
    let config = PivonConfig {
        data_dir: data_root.clone(),
        model_path: root.join("models"),
        server_path: root.join("llama-server"),
        ..PivonConfig::default()
    };
    pivon_api::settings::seed_config(config);

    let coordinator = pivon_api::chat::runtime_coordinator().unwrap();
    let store = coordinator.services().metadata_store();
    store
        .create_session("restored-session", None, "Restored")
        .unwrap();

    // Create a saved workflow and an attachment referenced by a message.
    let wf_path = data_root.join("db").join("workflows.sqlite");
    let wf_store = pivon_memory::workflows::WorkflowStore::open(&wf_path).unwrap();
    wf_store
        .save_workflow(&pivon_memory::workflows::WorkflowRecord {
            id: "wf-1".to_owned(),
            name: "release-check".to_owned(),
            title: "Release Check".to_owned(),
            triggers: vec!["release".to_owned()],
            steps: vec!["Run tests".to_owned()],
            scope: "global".to_owned(),
            verified_count: 2,
            embedding: None,
            embedding_model: None,
            created_at: 100,
            updated_at: 100,
        })
        .unwrap();

    let attachment =
        pivon_api::attachments::import_bytes("note.png", b"\x89PNG\r\n\x1a\nfixture").unwrap();
    let attachments_json = serde_json::to_string(&vec![attachment.clone()]).unwrap();
    store
        .add_session_message(&pivon_memory::MessageRecord {
            id: "msg-1".to_owned(),
            session_id: "restored-session".to_owned(),
            parent_message_id: None,
            role: "user".to_owned(),
            content: Some("See image".to_owned()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            attachments_json: Some(attachments_json),
            tool_outcome: None,
            token_count: 10,
            created_at: 100,
        })
        .unwrap();

    let backup_file = root.join("snapshot.json");
    let summary =
        pivon_api::export::export_full_backup_to_file_detailed(Some(&backup_file)).unwrap();
    assert_eq!(summary.copied_attachments, 1);
    assert!(summary.missing_attachments.is_empty());
    assert_eq!(summary.workflow_count, 1);
    assert!(pivon_api::attachments::backup_folder(&backup_file).is_dir());

    // Mutate state, wipe attachment on disk, and verify restore brings everything back.
    store
        .create_session("discarded-session", None, "Discarded")
        .unwrap();
    wf_store.delete_workflow("wf-1").unwrap();
    let _ = fs::remove_dir_all(data_root.join("attachments"));

    let validation = pivon_api::export::validate_full_backup_file(&backup_file).unwrap();
    assert_eq!(validation.session_count, 1);
    assert_eq!(validation.workflow_count, 1);

    let bad_confirm = pivon_api::export::restore_full_backup_from_file(&backup_file, "DELETE ");
    assert!(bad_confirm.is_err());

    // Simulate an unavailable live workflows.sqlite (a directory at its path):
    // restore must fail BEFORE committing pivon.db so `discarded-session` is preserved.
    drop(wf_store);
    fs::remove_file(&wf_path).unwrap();
    fs::create_dir(&wf_path).unwrap();
    let blocked = pivon_api::export::restore_full_backup_from_file(&backup_file, "DELETE");
    assert!(
        blocked.is_err(),
        "restore must fail when workflows.sqlite cannot be opened"
    );
    assert_eq!(
        store.list_sessions().unwrap().len(),
        2,
        "conversation database must remain untouched when workflow prepare fails"
    );
    fs::remove_dir(&wf_path).unwrap();

    let report = pivon_api::export::restore_full_backup_from_file(&backup_file, "DELETE").unwrap();
    assert_eq!(report.session_count, 1);
    assert_eq!(report.workflow_count, 1);
    let restored_sessions = store.list_sessions().unwrap();
    assert_eq!(restored_sessions.len(), 1);
    assert_eq!(restored_sessions[0].id, "restored-session");
    let wf_store = pivon_memory::workflows::WorkflowStore::open(&wf_path).unwrap();
    let restored_workflows = wf_store.list_workflows().unwrap();
    assert_eq!(restored_workflows.len(), 1);
    assert_eq!(restored_workflows[0].name, "release-check");
    let restored_attachment =
        pivon_core::attachments::path_for(&data_root.join("attachments"), &attachment.id).unwrap();
    assert!(restored_attachment.is_file());

    // Verify wipe_vector_cache clears index.tvec.
    let index_path = data_root.join("vectors").join("index.tvec");
    fs::create_dir_all(index_path.parent().unwrap()).unwrap();
    fs::write(&index_path, b"tvec").unwrap();
    let wiped = pivon_api::export::wipe_vector_cache().unwrap();
    assert_eq!(wiped, 1);
    assert!(!index_path.exists());
}
