use anyhow::Result;
use piertanova_core::config::PiertanovaConfig;
use piertanova_core::context::{ContextBudget, ContextManager, InjectedChunk, SmartTruncator, TokenCounter};
use piertanova_core::engine::{FunctionCall, ToolCall};
use piertanova_core::tool_dispatch::ToolDispatcher;
use piertanova_memory::MetadataStore;
use piertanova_tools::default_native_tools;
use std::fs;

#[tokio::test]
async fn test_full_agent_capabilities_end_to_end() -> Result<()> {
    // Setup temporary test sandbox
    let temp_dir = std::env::temp_dir().join(format!("piertanova_test_{}", std::process::id()));
    fs::create_dir_all(&temp_dir)?;

    let test_file = temp_dir.join("sample_code.rs");
    let test_content = "// Piertanova Sample Code\npub fn calculate_pi() -> f64 { 3.14159265 }\npub fn hello_agent() -> &'static str { \"Hello from Piertanova!\" }\n";
    fs::write(&test_file, test_content)?;

    // 1. Initialize In-Memory Metadata Store & Context Manager
    let store = MetadataStore::open_in_memory()?;
    let config = PiertanovaConfig {
        context_length: 16384,
        max_tokens: 4096,
        data_dir: temp_dir.clone(),
        system_prompt: "You are Piertanova, a helpful local AI assistant.".to_string(),
        ..PiertanovaConfig::default()
    };

    let context_mgr = ContextManager::new(store.clone(), &config);

    // 2. Test Session Creation
    let session = context_mgr.create_session(Some("Full Capability Test Session"), None)?;
    assert_eq!(session.title, "Full Capability Test Session");
    assert!(!session.is_summarizing);

    // 3. Test ToolDispatcher with Native Tools (read, write, shell, ripgrep)
    let mut dispatcher = ToolDispatcher::new();
    dispatcher.register_all(default_native_tools());
    assert!(dispatcher.len() >= 4);

    // Test tool: read_file
    let read_res = dispatcher
        .dispatch(
            "read_file",
            serde_json::json!({ "path": test_file.to_str().unwrap() }),
        )
        .await?;
    assert!(read_res.contains("calculate_pi"));

    // Test tool: ripgrep_search
    let grep_res = dispatcher
        .dispatch(
            "ripgrep_search",
            serde_json::json!({
                "path": temp_dir.to_str().unwrap(),
                "query": "hello_agent"
            }),
        )
        .await?;
    assert!(grep_res.contains("sample_code.rs"));

    // Test tool: shell_exec
    let shell_res = dispatcher
        .dispatch(
            "shell_exec",
            serde_json::json!({
                "command": "echo Piertanova_Online"
            }),
        )
        .await?;
    assert!(shell_res.contains("Piertanova_Online"));

    // 4. Record Multi-Turn Dialogue in Context Manager
    let user_msg1 = context_mgr.record_user_message("Can you search for hello_agent in the codebase?")?;
    assert_eq!(user_msg1.role, "user");

    let tool_call_id = "call_grep_001";
    let assistant_tool_call = context_mgr.record_assistant_message(
        Some("I will search for hello_agent using ripgrep."),
        Some(&[ToolCall {
            id: tool_call_id.to_string(),
            call_type: "function".to_string(),
            function: FunctionCall {
                name: "ripgrep_search".to_string(),
                arguments: format!(r#"{{"path": "{}", "query": "hello_agent"}}"#, temp_dir.display()),
            },
        }]),
    )?;
    assert_eq!(assistant_tool_call.role, "assistant");

    let tool_msg1 = context_mgr.record_tool_message(&grep_res, tool_call_id, "ripgrep_search")?;
    assert_eq!(tool_msg1.role, "tool");

    let assistant_final = context_mgr.record_assistant_message(
        Some("Found hello_agent defined in sample_code.rs."),
        None,
    )?;
    assert_eq!(assistant_final.role, "assistant");

    // 5. Test Smart Truncation on Tool Output
    let massive_output = (1..=100)
        .map(|i| format!("src/file.rs:{}: match line number {}", i, i))
        .collect::<Vec<_>>()
        .join("\n");
    let truncated_grep = SmartTruncator::truncate("ripgrep_search", &massive_output, 300);
    assert!(truncated_grep.contains("src/file.rs:1:"));
    assert!(truncated_grep.contains("additional search matches omitted"));

    // 6. Test Ephemeral RAG Grounding Context Injection
    context_mgr.inject_knowledge(InjectedChunk {
        id: "rag_chunk_1".to_string(),
        source_path: "docs/architecture.md".to_string(),
        content: "Piertanova uses sub-10ms VRAM recovery and local SSE streaming.".to_string(),
        score: 0.98,
        pinned: false,
    });

    let assembled = context_mgr.assemble_context(200)?;
    assert!(assembled.total_tokens > 0);
    // Verify system prompt contains injected grounding
    let system_content = assembled.messages[0].content.as_deref().unwrap_or("");
    assert!(system_content.contains("<injected_knowledge>"));
    assert!(system_content.contains("sub-10ms VRAM recovery"));

    // Clear ephemeral knowledge and re-verify evaporation
    context_mgr.clear_ephemeral_knowledge();
    let assembled_after = context_mgr.assemble_context(200)?;
    let sys_after = assembled_after.messages[0].content.as_deref().unwrap_or("");
    assert!(!sys_after.contains("<injected_knowledge>"));

    // 7. Test Session Tree Branching / Forking from message 1
    let branch_session = context_mgr.branch_from_message(&user_msg1.id, Some("Alternative Joke Branch"))?;
    assert_eq!(branch_session.title, "Alternative Joke Branch");
    assert_ne!(branch_session.id, session.id);

    // Record turn in forked branch
    context_mgr.record_user_message("Tell me a developer joke instead.")?;
    context_mgr.record_assistant_message(Some("Why do Rust programmers never get lost? Because they always borrow a map!"), None)?;

    let stats_fork = context_mgr.get_context_stats()?;
    assert_eq!(stats_fork.session_title, "Alternative Joke Branch");
    assert_eq!(stats_fork.total_branch_messages, 3); // Root user msg + fork user msg + fork assistant msg

    // Switch back to original session
    context_mgr.switch_session(&session.id)?;
    let stats_orig = context_mgr.get_context_stats()?;
    assert_eq!(stats_orig.session_title, "Full Capability Test Session");
    assert_eq!(stats_orig.total_branch_messages, 4);

    // 8. Test Session Tree Node Hierarchy
    let tree = context_mgr.get_session_tree(&session.id)?;
    assert_eq!(tree.len(), 1); // Root node
    assert_eq!(tree[0].message.id, user_msg1.id);

    // 9. Test Token Counting & VRAM Limits
    let counter = TokenCounter::new("127.0.0.1", 8080);
    let estimated = counter.estimate_messages(&assembled_after.messages);
    assert!(estimated > 0);

    let safe_vram_limit = ContextBudget::calculate_safe_vram_context_limit(6 * 1024 * 1024 * 1024, 2800000000);
    assert!(safe_vram_limit >= 16384);

    // 10. Clean up temporary test files (no artifacts left behind)
    let _ = fs::remove_dir_all(&temp_dir);

    Ok(())
}
