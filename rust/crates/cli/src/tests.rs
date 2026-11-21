use super::*;
use piertanova_memory::metadata::restore::validate_full_backup_json;
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};

#[test]
fn cli_persists_tool_protocol_before_a_turn_can_fail() {
    let store = MetadataStore::open_in_memory().unwrap();
    let manager = ContextManager::new(store.clone(), &PiertanovaConfig::default());
    let session = manager
        .create_session(Some("Interrupted tool turn"), None)
        .unwrap();
    manager.record_user_message("Inspect a file").unwrap();
    let calls: Vec<piertanova_core::engine::ToolCall> = serde_json::from_value(serde_json::json!([
        {"id":"denied-write", "type":"function", "function":{"name":"write_file", "arguments":"{\"path\":\"private.txt\",\"content\":\"sentinel\"}"}}
    ])).unwrap();
    persist_cli_tool_event(
        &manager,
        &ToolEngineEvent::AssistantToolCalls { calls: &calls },
    )
    .unwrap();
    persist_cli_tool_event(
        &manager,
        &ToolEngineEvent::ToolResult {
            call_id: "denied-write",
            name: "write_file",
            output: "Rejected",
            success: false,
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
    let fixture = std::env::temp_dir().join(format!(
        "piertanova-cli-setup-{}-{nonce}",
        std::process::id()
    ));
    let runtime_path = fixture.join("llama").join("llama-server.exe");
    let model_path = fixture.join("models").join("chat.gguf");
    let embedding_path = fixture.join("embeddings").join("nomic.gguf");
    let config = PiertanovaConfig {
        server_path: runtime_path.clone(),
        model_path: model_path.parent().unwrap().to_path_buf(),
        model_file: "chat.gguf".to_string(),
        embedding_model_file: embedding_path.to_string_lossy().into_owned(),
        internet_enabled: false,
        ..PiertanovaConfig::default()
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
    let fixture = std::env::temp_dir().join(format!(
        "piertanova-cli-config-{}-{nonce}",
        std::process::id()
    ));
    let default_path = fixture.join("LocalAppData/Piertanova/config/default.toml");
    let explicit_path = fixture.join("custom/settings.toml");
    std::fs::create_dir_all(explicit_path.parent().unwrap()).unwrap();
    let explicit_config = PiertanovaConfig {
        model_file: "explicit-model.gguf".to_owned(),
        ..PiertanovaConfig::default()
    };
    std::fs::write(&explicit_path, toml::to_string(&explicit_config).unwrap()).unwrap();
    let args = vec![
        "piertanova-cli".to_owned(),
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
        PiertanovaConfig::load(&selected).unwrap().model_file,
        "explicit-model.gguf"
    );

    let missing_explicit = fixture.join("missing.toml");
    let missing_args = vec![
        "piertanova-cli".to_owned(),
        "--config".to_owned(),
        missing_explicit.to_string_lossy().into_owned(),
    ];
    let (selected_missing, is_explicit) =
        cli_config_path(&missing_args, || Ok(default_path.clone())).unwrap();
    assert!(is_explicit);
    assert_eq!(selected_missing, missing_explicit);
    assert!(PiertanovaConfig::load(&selected_missing).is_err());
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
    dispatcher.register(Arc::new(piertanova_tools::MemoryTool::new(store.clone())));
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
    let root = std::env::temp_dir().join(format!("piertanova-cli-index-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("fixture.md"),
        "The fixture project documents Rust ownership rules.",
    )
    .unwrap();
    let pipeline = Arc::new(
        piertanova_memory::RagPipeline::new(
            None,
            None,
            piertanova_memory::DeterministicTestEmbedder::new(768),
            piertanova_memory::ChunkerConfig::default(),
        )
        .unwrap(),
    );
    let indexed = execute_cli_index(pipeline.clone(), root.to_str().unwrap())
        .await
        .unwrap();
    assert!(indexed.contains("1 file(s) indexed"));
    let mut dispatcher = ToolDispatcher::new();
    dispatcher.register(Arc::new(piertanova_tools::KnowledgeSearchTool::new(
        pipeline,
    )));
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
fn cli_restore_stage_drop_removes_stage_owned_lock_sidecars() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "piertanova-cli-stage-cleanup-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    let stage = root.join("restore-stage.sqlite");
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

    drop(CliRestoreStage(stage.clone()));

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
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn confirmed_cli_restore_is_private_root_scoped_and_resets_live_context() {
    static NEXT_ROOT: AtomicU64 = AtomicU64::new(1);

    struct PrivateRoot(PathBuf);
    impl Drop for PrivateRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let root = std::env::temp_dir().join(format!(
        "piertanova-cli-restore-{}-{}",
        std::process::id(),
        NEXT_ROOT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&root).unwrap();
    let _root = PrivateRoot(root.clone());
    let data_root = root.join("private-data");
    let database_path = data_root.join("db/piertanova.db");
    let store = MetadataStore::open(&database_path).unwrap();
    store
        .create_session("restored-session", None, "Restored")
        .unwrap();
    let backup = store.export_full_backup_json().unwrap();
    let validation = validate_full_backup_json(backup.as_bytes()).unwrap();
    store
        .create_session("discarded-session", None, "Discarded")
        .unwrap();

    let config = PiertanovaConfig {
        data_dir: data_root.clone(),
        model_path: root.join("models"),
        server_path: root.join("llama-server.exe"),
        ..PiertanovaConfig::default()
    };
    let services = piertanova_core::RuntimeServices::new(
        &config,
        store.clone(),
        piertanova_core::RuntimePolicy {
            trust_weight: config.trust_weight,
        },
    )
    .unwrap();
    let runtime = Arc::new(piertanova_core::RuntimeCoordinator::new(config, services));
    let context_manager = ContextManager::new_with_runtime(store.clone(), runtime.clone());
    context_manager.ensure_active_session().unwrap();
    assert!(context_manager.active_session_id().is_some());

    let before_cancel = restore_cli_backup(
        backup.as_bytes(),
        &validation,
        "DELETE \n",
        &runtime,
        &context_manager,
        &data_root,
    )
    .unwrap_err();
    assert!(matches!(before_cancel, CliRestoreFailure::BeforeCommit(_)));
    assert_eq!(store.list_sessions().unwrap().len(), 2);

    let report = restore_cli_backup(
        backup.as_bytes(),
        &validation,
        "DELETE\r\n",
        &runtime,
        &context_manager,
        &data_root,
    )
    .unwrap();
    assert_eq!(report.session_count, 1);
    let sessions = store.list_sessions().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, "restored-session");
    assert_eq!(context_manager.active_session_id(), None);
}
