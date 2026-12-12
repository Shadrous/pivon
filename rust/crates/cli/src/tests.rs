use super::*;
use pivon_core::tool_dispatch::ToolDispatcher;
use std::fs;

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
        warning.contains("optional ONNX MiniLM embedding model is missing")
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

#[test]
fn cli_tool_outcome_and_search_approval_formatting_are_explicit() {
    use pivon_memory::ToolOutcomeStatus;

    assert!(approval_prompt_heading("search").contains("outbound web search"));
    assert!(approval_prompt_heading("write_file").contains("mutating tool"));

    assert!(format_tool_finished_line("read_file", "ok", ToolOutcomeStatus::VerifiedSuccess)
        .contains("verified"));
    assert!(format_tool_finished_line("memory", "cand", ToolOutcomeStatus::PendingReview)
        .contains("pending review"));
    assert!(format_tool_finished_line("write_file", "rejected", ToolOutcomeStatus::Denied)
        .contains("denied"));
    assert!(format_tool_finished_line("shell_exec", "boom", ToolOutcomeStatus::Failed)
        .contains("failed"));
    assert!(format_tool_finished_line("shell_exec", "stop", ToolOutcomeStatus::Cancelled)
        .contains("cancelled"));
    let unverified =
        format_tool_finished_line("mcp_ext", "raw", ToolOutcomeStatus::Unverified);
    assert!(unverified.contains("unverified") && unverified.contains("⚠️"));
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
    let stats = pipeline.index_directory(&root).await.unwrap();
    let indexed = format_index_stats(root.to_str().unwrap(), &stats);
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
fn unified_api_vector_wipe_clears_index() {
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
        "pivon-cli-vector-wipe-{}-{nonce}",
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
    pivon_api::settings::seed_config(config).expect("seed test config");

    // Verify wipe_vector_cache clears index.tvec.
    let index_path = data_root.join("vectors").join("index.tvec");
    fs::create_dir_all(index_path.parent().unwrap()).unwrap();
    fs::write(&index_path, b"tvec").unwrap();
    let wiped = pivon_api::export::wipe_vector_cache().unwrap();
    assert_eq!(wiped, 1);
    assert!(!index_path.exists());
}

#[test]
fn cli_mcp_subcommand_parser_handles_flags_and_errors() {
    use crate::mcp::{parse_cli_mcp_command, CliMcpCommand};

    let to_args = |items: &[&str]| items.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();

    assert_eq!(
        parse_cli_mcp_command(&to_args(&["pivon-cli"])).unwrap(),
        None
    );
    assert_eq!(
        parse_cli_mcp_command(&to_args(&["pivon-cli", "--prompt", "hello"])).unwrap(),
        None
    );
    assert_eq!(
        parse_cli_mcp_command(&to_args(&["pivon-cli", "mcp", "list"])).unwrap(),
        Some(CliMcpCommand::List)
    );
    assert_eq!(
        parse_cli_mcp_command(&to_args(&[
            "pivon-cli",
            "--config",
            "/tmp/custom.toml",
            "mcp",
            "install",
            "office-docs"
        ]))
        .unwrap(),
        Some(CliMcpCommand::Install("office-docs".to_string()))
    );
    assert_eq!(
        parse_cli_mcp_command(&to_args(&["pivon-cli", "mcp", "enable", "office-docs"])).unwrap(),
        Some(CliMcpCommand::Enable("office-docs".to_string()))
    );
    assert_eq!(
        parse_cli_mcp_command(&to_args(&["pivon-cli", "mcp", "disable", "office-docs"])).unwrap(),
        Some(CliMcpCommand::Disable("office-docs".to_string()))
    );
    assert_eq!(
        parse_cli_mcp_command(&to_args(&["pivon-cli", "mcp", "remove", "office-docs"])).unwrap(),
        Some(CliMcpCommand::Remove("office-docs".to_string()))
    );
    assert_eq!(
        parse_cli_mcp_command(&to_args(&["pivon-cli", "mcp", "--help"])).unwrap(),
        Some(CliMcpCommand::Help)
    );

    assert!(parse_cli_mcp_command(&to_args(&["pivon-cli", "mcp", "install"])).is_err());
    assert!(parse_cli_mcp_command(&to_args(&["pivon-cli", "mcp", "unknown"])).is_err());
    assert!(parse_cli_mcp_command(&to_args(&["pivon-cli", "mcp", "list", "extra"])).is_err());
}

#[test]
fn cli_loops_argument_accepts_1_to_4_and_rejects_invalid_values() {
    let to_args = |items: &[&str]| items.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
    assert_eq!(parse_cli_loops_arg(&to_args(&["pivon-cli"])).unwrap(), None);
    assert_eq!(
        parse_cli_loops_arg(&to_args(&["pivon-cli", "--loops", "2"])).unwrap(),
        Some(2)
    );
    assert_eq!(
        parse_cli_loops_arg(&to_args(&["pivon-cli", "--loops=4", "--prompt", "hi"])).unwrap(),
        Some(4)
    );
    assert!(parse_cli_loops_arg(&to_args(&["pivon-cli", "--loops"])).is_err());
    assert!(parse_cli_loops_arg(&to_args(&["pivon-cli", "--loops", "0"])).is_err());
    assert!(parse_cli_loops_arg(&to_args(&["pivon-cli", "--loops", "5"])).is_err());
    assert!(parse_cli_loops_arg(&to_args(&["pivon-cli", "--loops", "abc"])).is_err());
}

#[test]
fn truncate_str_handles_multibyte_utf8_without_panicking() {
    let text = "ığüşöçİĞÜŞÖÇ".repeat(5);
    let truncated = truncate_str(&text, 40);
    assert!(truncated.ends_with("..."));
    assert_eq!(truncated.chars().count(), 40);
    let exact = truncate_str("🤖🚀✨", 3);
    assert_eq!(exact, "🤖🚀✨");
}

#[test]
fn cli_mcp_skips_loops_flag() {
    use crate::mcp::{parse_cli_mcp_command, CliMcpCommand};
    let to_args = |items: &[&str]| items.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
    assert_eq!(
        parse_cli_mcp_command(&to_args(&["pivon-cli", "--loops", "2", "mcp", "list"])).unwrap(),
        Some(CliMcpCommand::List)
    );
    assert_eq!(
        parse_cli_mcp_command(&to_args(&["pivon-cli", "--loops=4", "mcp", "list"])).unwrap(),
        Some(CliMcpCommand::List)
    );
}

#[test]
fn cli_help_lists_live_commands_and_trust_reset_clarification() {
    for command in [
        "/help",
        "/session",
        "/model",
        "/thinking",
        "/debug",
        "/system",
        "/safe",
        "/tools",
        "/skills",
        "/index",
        "/rag",
        "/tasks",
        "/batches",
        "/memory",
        "/trust",
        "/export",
        "/debuglog",
        "/storage",
        "/clear",
    ] {
        assert!(CLI_HELP.contains(command), "help missing {command}");
    }
    assert!(CLI_HELP.contains("/trust reset"));
    assert!(CLI_HELP.contains("ranking scores to the curated defaults"));
    assert!(CLI_HELP.contains("domain preferences stay"));
    assert!(!CLI_HELP.contains("/backup"));
    assert!(!CLI_HELP.contains("/restore"));
    assert!(!CLI_HELP.contains("/reset trust"));
}

#[test]
fn cli_version_flag_detects_short_and_long_forms() {
    let to_args = |items: &[&str]| items.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
    assert!(cli_version_requested(&to_args(&["pivon-cli", "--version"])));
    assert!(cli_version_requested(&to_args(&["pivon-cli", "-V"])));
    assert!(!cli_version_requested(&to_args(&["pivon-cli"])));
    assert!(!cli_version_requested(&to_args(&["pivon-cli", "--help"])));
    assert!(!env!("CARGO_PKG_VERSION").is_empty());
}

#[test]
fn rag_injected_chunks_use_real_result_fields_and_skip_empty() {
    assert!(rag_injected_chunks(&[]).is_empty());
    let results = vec![
        pivon_memory::SearchResult {
            chunk_id: "chunk-1".to_string(),
            doc_path: "docs/a.md".to_string(),
            chunk_index: 0,
            start_line: 1,
            end_line: 2,
            score: 0.42,
            content: "first".to_string(),
        },
        pivon_memory::SearchResult {
            chunk_id: "chunk-2".to_string(),
            doc_path: "docs/b.md".to_string(),
            chunk_index: 1,
            start_line: 3,
            end_line: 4,
            score: 0.37,
            content: "second".to_string(),
        },
    ];
    let chunks = rag_injected_chunks(&results);
    assert_eq!(chunks.len(), 2);
    assert_eq!(chunks[0].id, "chunk-1");
    assert_eq!(chunks[0].source_path, "docs/a.md");
    assert_eq!(chunks[0].content, "first");
    assert!((chunks[0].score - 0.42).abs() < f32::EPSILON);
    assert!(!chunks[0].pinned);
    assert_eq!(chunks[1].id, "chunk-2");
    assert_eq!(chunks[1].source_path, "docs/b.md");
}

#[test]
fn batches_undo_format_warns_with_counts_and_items_when_incomplete() {
    let clean = pivon_tools::file_batch::BatchUndoReport {
        batch_id: "b1".to_string(),
        prior_applied: 2,
        prior_unexecuted: 0,
        reverted: 2,
        preserved_external_edits: vec![],
        uncertain_ownership: vec![],
        skipped_conflicts: vec![],
    };
    let clean_text = format_batches_undo_report("b1", &clean);
    assert!(clean_text.contains("reverted=2"));
    assert!(clean_text.contains("skipped_conflicts=0"));
    assert!(clean_text.contains("uncertain_ownership=0"));
    assert!(!clean_text.contains("⚠️"));

    let incomplete = pivon_tools::file_batch::BatchUndoReport {
        uncertain_ownership: vec!["/tmp/uncertain.txt".to_string()],
        skipped_conflicts: vec!["conflict: /tmp/a.txt".to_string()],
        ..clean
    };
    let text = format_batches_undo_report("b1", &incomplete);
    assert!(text.contains("⚠️"));
    assert!(text.contains("skipped_conflicts=1"));
    assert!(text.contains("uncertain_ownership=1"));
    assert!(text.contains("conflict: /tmp/a.txt"));
    assert!(text.contains("/tmp/uncertain.txt"));
}
