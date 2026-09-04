use anyhow::Result;
use piertanova_core::config::PiertanovaConfig;
use piertanova_core::context::{ContextManager, InjectedChunk, TokenCounter};
use piertanova_core::engine::{InferenceEngine, MessageRole, ToolEngineEvent};
use piertanova_core::tool_dispatch::ToolDispatcher;
use piertanova_mcp_client::McpRegistry;
use piertanova_memory::{MetadataStore, SessionTreeNode};
use piertanova_tools::default_native_tools_with_trust_weight;
use serde_json::Value;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use tracing::info;

/// Piertanova CLI — interactive terminal chat with multi-turn tool calling & persistent session trees.
///
/// Usage:
///   piertanova-cli                     # Interactive chat with default config
///   piertanova-cli --config path.toml  # Custom config file
///   piertanova-cli --prompt <text>      # Run single prompt with tools and exit
#[tokio::main]
async fn main() -> Result<()> {
    // Initialize logging
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    // Parse CLI args
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("Piertanova CLI v0.5.0 - 100% Local AI Assistant with Tools, RAG & Search Graph");
        println!();
        println!("Usage:");
        println!("  piertanova-cli                      # Interactive chat with default config");
        println!("  piertanova-cli --config <path.toml> # Use custom configuration file");
        println!("  piertanova-cli --prompt <text>      # Run single prompt and exit");
        println!("  piertanova-cli --help               # Show this help message");
        return Ok(());
    }

    let mut config_path = PathBuf::from("config/default.toml");
    let mut single_prompt: Option<String> = None;

    let mut i = 1;
    while i < args.len() {
        if (args[i] == "--config" || args[i] == "-c") && i + 1 < args.len() {
            config_path = PathBuf::from(&args[i + 1]);
            i += 2;
        } else if (args[i] == "--prompt" || args[i] == "-p") && i + 1 < args.len() {
            single_prompt = Some(args[i + 1].clone());
            i += 2;
        } else {
            i += 1;
        }
    }

    if !config_path.exists() {
        let rust_config = PathBuf::from("rust/config/default.toml");
        if rust_config.exists() {
            config_path = rust_config;
        }
    }

    let mut config = PiertanovaConfig::load_or_default(&config_path);
    info!("Configuration loaded from {}", config_path.display());

    // 1. Initialize SQLite MetadataStore & ContextManager
    let data_dir = config.resolve_data_dir();
    let db_dir = data_dir.join("db");
    let _ = std::fs::create_dir_all(&db_dir);
    let db_path = db_dir.join("piertanova.db");

    let metadata_store = match MetadataStore::open(&db_path) {
        Ok(store) => store,
        Err(e) => {
            eprintln!(
                "⚠️  Could not open SQLite database at {}: {}. Using in-memory fallback.",
                db_path.display(),
                e
            );
            MetadataStore::open_in_memory()?
        }
    };

    let context_manager = ContextManager::new(metadata_store.clone(), &config);
    let active_session = context_manager.ensure_active_session()?;

    // 2. Initialize ToolDispatcher with Native Tools
    let mut dispatcher = ToolDispatcher::new();
    dispatcher.register_all(default_native_tools_with_trust_weight(config.trust_weight));

    // 3. Load MCP Servers from Config
    let mcp_candidate_1 = config.resolve_path(Path::new("rust/config/mcp_servers.json"));
    let mcp_config_path = if mcp_candidate_1.exists() {
        mcp_candidate_1
    } else {
        config.resolve_path(Path::new("config/mcp_servers.json"))
    };

    if let Ok(mcp_registry) = McpRegistry::init_from_config_file(&mcp_config_path).await {
        let mcp_tools = mcp_registry.collect_all_tools().await;
        if !mcp_tools.is_empty() {
            info!(
                "Registered {} MCP tools from {}",
                mcp_tools.len(),
                mcp_config_path.display()
            );
            dispatcher.register_all(mcp_tools);
        }
    }

    println!("\n╔══════════════════════════════════════════════════════════╗");
    println!("║       🌟 Piertanova CLI v0.5.0 (M12 SearXNG & Tools)     ║");
    println!("║   100% Local Assistant with Tools, RAG & Search Graph    ║");
    println!("╠══════════════════════════════════════════════════════════╣");
    println!("║  Model: {:<48} ║", truncate_str(&config.model_file, 48));
    println!(
        "║  Active Session: {:<40} ║",
        truncate_str(
            &format!("{} ({})", active_session.title, active_session.id),
            40
        )
    );
    println!(
        "║  Context Limit: {:<42} ║",
        format!("{} tokens (model-agnostic)", config.context_length)
    );
    println!(
        "║  Active Tools: {:<43} ║",
        format!("{} loaded", dispatcher.len())
    );
    println!("║  Commands: /session, /rag, /index, /tools, /skills,      ║");
    println!("║            /deepsearch, /trust, /tasks, /storage, /safe  ║");
    println!("╚══════════════════════════════════════════════════════════╝\n");

    // Load the model
    println!("⏳ Loading model... (this may take a moment)");
    let mut engine = match InferenceEngine::load(&config).await {
        Ok(eng) => eng,
        Err(e) => {
            eprintln!("\n❌ Failed to load engine: {:?}", e);
            return Err(e);
        }
    };
    println!("✅ Model and tools loaded successfully!\n");

    let approve_fn = |tool_name: &str, args: &Value| -> bool {
        println!(
            "\n\x1b[33m❓ [Permission Request] Assistant wants to run mutating tool '{}'\x1b[0m",
            tool_name
        );
        println!("   \x1b[90mArguments: {}\x1b[0m", args);
        print!("   \x1b[1mApprove execution? [y/N]: \x1b[0m");
        let _ = io::stdout().flush();

        let mut answer = String::new();
        if io::stdin().read_line(&mut answer).is_ok() {
            let trimmed = answer.trim().to_lowercase();
            trimmed == "y" || trimmed == "yes"
        } else {
            false
        }
    };

    let event_handler = |event: ToolEngineEvent| match event {
        ToolEngineEvent::CallingTool {
            name, arguments, ..
        } => {
            println!(
                "\n\x1b[33m🔧 [Tool Request] \x1b[1m{}\x1b[0m\x1b[33m({})\x1b[0m",
                name, arguments
            );
        }
        ToolEngineEvent::ToolResult {
            name,
            output,
            success,
        } => {
            if success {
                println!(
                    "\x1b[32m📋 [Tool Result - {}] ({} chars)\x1b[0m",
                    name,
                    output.len()
                );
            } else {
                println!("\x1b[31m❌ [Tool Error - {}]\x1b[0m\n{}", name, output);
            }
        }
    };

    // If single prompt mode is requested
    if let Some(prompt) = single_prompt {
        context_manager.record_user_message(&prompt)?;
        let token_counter = TokenCounter::new(&config.server_host, config.server_port);
        let tools_overhead =
            token_counter.estimate_tools(Some(&dispatcher.openai_tools_definitions()));
        let mut assembled = context_manager.assemble_context(tools_overhead)?;

        print!("\x1b[32m🤖\x1b[0m ");
        io::stdout().flush()?;
        let initial_len = assembled.messages.len();

        match engine
            .chat_with_tools(
                &mut assembled.messages,
                &dispatcher,
                approve_fn,
                event_handler,
            )
            .await
        {
            Ok(response) => {
                println!("\n\x1b[32m🤖\x1b[0m {}\n", response);
                for msg in assembled.messages.iter().skip(initial_len) {
                    if msg.role == MessageRole::Assistant {
                        let _ = context_manager.record_assistant_message(
                            msg.content.as_deref(),
                            msg.tool_calls.as_deref(),
                        );
                    } else if msg.role == MessageRole::Tool {
                        let _ = context_manager.record_tool_message(
                            msg.content.as_deref().unwrap_or(""),
                            msg.tool_call_id.as_deref().unwrap_or(""),
                            msg.name.as_deref().unwrap_or("tool"),
                        );
                    }
                }
            }
            Err(e) => {
                println!("\n\x1b[31m❌ Error: {}\x1b[0m\n", e);
            }
        }
        engine.unload();
        return Ok(());
    }

    // Interactive chat loop
    loop {
        print!("\x1b[36m❯\x1b[0m ");
        io::stdout().flush()?;

        let mut input = String::new();
        if io::stdin().read_line(&mut input)? == 0 {
            println!("\n👋 Goodbye!");
            break;
        }
        let input = input.trim();

        if input.is_empty() {
            continue;
        }
        if input == "quit" || input == "exit" {
            println!("👋 Goodbye!");
            break;
        }

        // ==========================================
        // Slash Commands & Session Management
        // ==========================================
        if input == "/session" || input == "/sessions" || input == "/session list" {
            let sessions = context_manager.list_sessions()?;
            let active_id = context_manager.active_session_id().unwrap_or_default();
            println!("\n📁 Stored Conversation Sessions ({}):", sessions.len());
            for s in sessions {
                let marker = if s.id == active_id {
                    " \x1b[32m[ACTIVE]\x1b[0m"
                } else {
                    ""
                };
                let sum_badge = if s.is_summarizing {
                    " \x1b[33m[Consolidating Memory...]\x1b[0m"
                } else {
                    ""
                };
                println!(
                    "  - \x1b[1m{}\x1b[0m (ID: {}{}{})",
                    s.title, s.id, marker, sum_badge
                );
            }
            println!();
            continue;
        }

        if input.starts_with("/session new") {
            let title_arg = input.strip_prefix("/session new").unwrap_or("").trim();
            let title = if title_arg.is_empty() {
                "New Session"
            } else {
                title_arg
            };
            let new_s = context_manager.create_session(Some(title), None)?;
            println!(
                "✨ Created and switched to new session '{}' (ID: {})\n",
                new_s.title, new_s.id
            );
            continue;
        }

        if input.starts_with("/session switch") {
            let id_arg = input.strip_prefix("/session switch").unwrap_or("").trim();
            if id_arg.is_empty() {
                println!("Usage: /session switch <session_id>\n");
                continue;
            }
            match context_manager.switch_session(id_arg) {
                Ok(s) => println!("🔀 Switched to session '{}' (ID: {})\n", s.title, s.id),
                Err(e) => println!("❌ Failed to switch session: {}\n", e),
            }
            continue;
        }

        if input.starts_with("/session branch") {
            let arg = input.strip_prefix("/session branch").unwrap_or("").trim();
            let leaf = context_manager.get_active_leaf();
            let target_msg = if !arg.is_empty() {
                arg
            } else {
                leaf.as_deref().unwrap_or("")
            };

            if target_msg.is_empty() {
                println!("❌ No active message to branch from. Start a conversation first.\n");
                continue;
            }

            match context_manager.branch_from_message(target_msg, Some("Forked Branch")) {
                Ok(s) => println!(
                    "🌿 Forked conversation branch into new session '{}' (ID: {})\n",
                    s.title, s.id
                ),
                Err(e) => println!("❌ Failed to branch conversation: {}\n", e),
            }
            continue;
        }

        if input == "/session tree" {
            let active_id = context_manager.active_session_id().unwrap_or_default();
            println!("\n🌳 Conversation Tree for Session '{}':", active_id);
            match context_manager.get_session_tree(&active_id) {
                Ok(nodes) if !nodes.is_empty() => {
                    print_session_tree(&nodes, "  ");
                }
                Ok(_) => println!("  (No messages recorded in this session yet)"),
                Err(e) => println!("  ❌ Failed to load tree: {}", e),
            }
            println!();
            continue;
        }

        if input == "/session summary" {
            let active_id = context_manager.active_session_id().unwrap_or_default();
            let summaries = context_manager.get_session_summaries(&active_id)?;
            println!(
                "\n📜 Hierarchical Summaries for Session '{}' ({}):",
                active_id,
                summaries.len()
            );
            if summaries.is_empty() {
                println!("  (No consolidated summaries generated yet)");
            } else {
                for sum in summaries {
                    let lvl_tag = if sum.level == 2 {
                        "\x1b[35m[Level 2 - Executive Synopsis]\x1b[0m"
                    } else {
                        "\x1b[36m[Level 1 - Block]\x1b[0m"
                    };
                    println!(
                        "\n{} ({} tokens):\n{}",
                        lvl_tag, sum.token_count, sum.summary_text
                    );
                }
            }
            println!();
            continue;
        }

        if input == "/session info" || input == "/status" {
            match context_manager.get_context_stats() {
                Ok(stats) => {
                    println!("\n📊 Context Manager Status:");
                    println!(
                        "  - Active Session: {} (ID: {})",
                        stats.session_title, stats.session_id
                    );
                    println!(
                        "  - Memory Status: {}",
                        if stats.is_summarizing {
                            "🔄 Consolidating Memory in background..."
                        } else {
                            "🟢 Idle / Ready"
                        }
                    );
                    println!("  - Model Context Ceiling: {} tokens", stats.total_context);
                    println!(
                        "  - Generation Headroom: {} tokens",
                        stats.generation_reserve
                    );
                    println!(
                        "  - Active Branch Messages: {}",
                        stats.total_branch_messages
                    );
                    println!(
                        "  - Active Prompt Tokens: {} tokens",
                        stats.assembled_tokens
                    );
                    println!("  - Injected RAG Chunks: {}", stats.injected_memory_chunks);
                    println!("  - Consolidated Summaries: {}", stats.summary_count);
                    println!("  - Model: {}", engine.model_name());
                    println!("  - Tools Loaded: {}", dispatcher.len());
                    println!("  - Safe Mode: {}", config.safe_mode);
                    println!();
                }
                Err(e) => println!("❌ Failed to get stats: {}\n", e),
            }
            continue;
        }

        if input == "/clear" {
            let _ = context_manager.create_session(Some("Fresh Conversation"), None);
            println!("🧹 Conversation cleared and fresh session started.\n");
            continue;
        }

        if input == "/tools" {
            println!("\n🛠️  Registered Tools ({}):", dispatcher.len());
            for tool_name in dispatcher.list_tools() {
                if let Some(t) = dispatcher.get(&tool_name) {
                    let mut_tag = if t.is_mutating() {
                        " [mutating/protected]"
                    } else {
                        ""
                    };
                    println!(
                        "  - \x1b[1m{}\x1b[0m{}: {}",
                        t.name(),
                        mut_tag,
                        t.description()
                    );
                }
            }
            println!();
            continue;
        }

        if input.starts_with("/skills") {
            let skills = piertanova_tools::skills::discover_skills(None);
            println!(
                "\n🧩 \x1b[1mInstalled Agent Skills ({}):\x1b[0m",
                skills.len()
            );
            if skills.is_empty() {
                println!("  (No custom skills found in ~/.agents/skills/ or workspace)");
            } else {
                for s in skills {
                    println!(
                        "  - \x1b[36m{:<26}\x1b[0m: {}",
                        s.name,
                        s.description.trim()
                    );
                }
            }
            println!();
            continue;
        }

        if input == "/safe" {
            config.require_tool_confirmation = !config.require_tool_confirmation;
            println!(
                "🛡️  Tool confirmation policy set to: {}\n",
                if config.require_tool_confirmation {
                    "ALWAYS REQUIRE CONFIRMATION"
                } else {
                    "AUTO-APPROVE"
                }
            );
            continue;
        }

        if input.starts_with("/index") {
            let path_arg = input.strip_prefix("/index").unwrap_or("").trim();
            let target_path = if path_arg.is_empty() { "." } else { path_arg };
            println!("📚 Indexing directory '{}'...", target_path);
            match dispatcher
                .dispatch("index_folder", serde_json::json!({ "path": target_path }))
                .await
            {
                Ok(out) => println!("\x1b[32m{}\x1b[0m\n", out),
                Err(e) => println!("\x1b[31m❌ Indexing failed: {}\x1b[0m\n", e),
            }
            continue;
        }

        if input.starts_with("/rag") {
            let query_arg = input.strip_prefix("/rag").unwrap_or("").trim();
            if query_arg.is_empty() {
                println!("Usage: /rag <search query>\n");
                continue;
            }
            println!("🔍 Searching RAG index for '{}'...", query_arg);
            match dispatcher
                .dispatch(
                    "rag_search",
                    serde_json::json!({ "query": query_arg, "top_k": 3 }),
                )
                .await
            {
                Ok(out) => {
                    println!("\x1b[36m{}\x1b[0m\n", out);
                    // Inject into ephemeral InjectedMemory for active grounding
                    context_manager.inject_knowledge(InjectedChunk {
                        id: format!("rag_{}", fastrand_val()),
                        source_path: format!("RAG Query: {}", query_arg),
                        content: out,
                        score: 0.95,
                        pinned: false,
                    });
                    println!("💡 Injected RAG search results into ephemeral working memory for your next prompt.\n");
                }
                Err(e) => println!("\x1b[31m❌ RAG search failed: {}\x1b[0m\n", e),
            }
            continue;
        }

        if input.starts_with("/trust") {
            let args = input.strip_prefix("/trust").unwrap_or("").trim();
            let store = piertanova_memory::TrustStore::open_default()?;
            if args.is_empty() || args == "list" || args.starts_with("list ") {
                let search = args
                    .strip_prefix("list ")
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty());
                let domains = store.list_domains(15, 0, search)?;
                println!("\n🌐 \x1b[1mTop Trusted Domains:\x1b[0m");
                for d in domains {
                    println!(
                        "  - \x1b[36m{:<26}\x1b[0m [{:<13}] \x1b[32m{:.1}/10\x1b[0m ({} ratings)",
                        d.domain, d.tier, d.trust_score, d.total_ratings
                    );
                }
                println!();
            } else if args.starts_with("set ") {
                let parts: Vec<&str> = args
                    .strip_prefix("set ")
                    .unwrap()
                    .split_whitespace()
                    .collect();
                if parts.len() >= 2 {
                    if let Ok(score) = parts[1].parse::<f64>() {
                        let record = store.set_domain_trust(parts[0], score, None)?;
                        println!("✅ Updated trust for \x1b[36m{}\x1b[0m to \x1b[32m{:.1}/10\x1b[0m ({})\n", record.domain, record.trust_score, record.tier);
                    } else {
                        println!("Usage: /trust set <domain> <1.0-10.0>\n");
                    }
                } else {
                    println!("Usage: /trust set <domain> <1.0-10.0>\n");
                }
            } else {
                println!("Usage: /trust list [search] | /trust set <domain> <1-10>\n");
            }
            continue;
        }

        if input.starts_with("/deepsearch ") {
            let query = input.strip_prefix("/deepsearch ").unwrap_or("").trim();
            if query.is_empty() {
                println!("Usage: /deepsearch <query>\n");
                continue;
            }
            println!("🌐 Executing Search & Trust Graph for '{}'...", query);
            match dispatcher
                .dispatch("deep_search", serde_json::json!({ "query": query }))
                .await
            {
                Ok(out) => println!("\n{}\n", out),
                Err(e) => println!("\x1b[31m❌ Deep search failed: {}\x1b[0m\n", e),
            }
            continue;
        }

        if input.starts_with("/tasks") {
            let args = input.strip_prefix("/tasks").unwrap_or("").trim();
            if args.starts_with("cancel ") {
                let task_id = args.strip_prefix("cancel ").unwrap().trim();
                match dispatcher
                    .dispatch(
                        "cancel_scheduled_task",
                        serde_json::json!({ "task_id": task_id }),
                    )
                    .await
                {
                    Ok(out) => println!("\x1b[32m{}\x1b[0m\n", out),
                    Err(e) => println!("\x1b[31m❌ Failed to cancel task: {}\x1b[0m\n", e),
                }
            } else {
                match dispatcher
                    .dispatch(
                        "list_scheduled_tasks",
                        serde_json::json!({ "enabled_only": true }),
                    )
                    .await
                {
                    Ok(out) => println!("\n{}\n", out),
                    Err(e) => println!("\x1b[31m❌ Failed to list tasks: {}\x1b[0m\n", e),
                }
            }
            continue;
        }

        if input.starts_with("/export") {
            let args = input.strip_prefix("/export").unwrap_or("").trim();
            let active_id = context_manager.active_session_id().unwrap_or_default();
            if args == "json" {
                match metadata_store.export_session_json(&active_id) {
                    Ok(json_str) => {
                        let desktop = dirs::desktop_dir().unwrap_or_else(|| PathBuf::from("."));
                        let out_path =
                            desktop.join(format!("piertanova_session_{}.json", active_id));
                        let _ = std::fs::write(&out_path, &json_str);
                        println!(
                            "📁 Exported session JSON to: \x1b[32m{}\x1b[0m\n",
                            out_path.display()
                        );
                    }
                    Err(e) => println!("\x1b[31m❌ Export failed: {}\x1b[0m\n", e),
                }
            } else {
                match metadata_store.export_session_markdown(&active_id) {
                    Ok(md_str) => {
                        let desktop = dirs::desktop_dir().unwrap_or_else(|| PathBuf::from("."));
                        let out_path = desktop.join(format!("piertanova_session_{}.md", active_id));
                        let _ = std::fs::write(&out_path, &md_str);
                        println!(
                            "📄 Exported session Markdown to: \x1b[32m{}\x1b[0m\n",
                            out_path.display()
                        );
                    }
                    Err(e) => println!("\x1b[31m❌ Export failed: {}\x1b[0m\n", e),
                }
            }
            continue;
        }

        if input.starts_with("/backup") {
            match metadata_store.export_full_backup_json() {
                Ok(backup_json) => {
                    let desktop = dirs::desktop_dir().unwrap_or_else(|| PathBuf::from("."));
                    let ts = chrono::Local::now().format("%Y%m%d_%H%M%S");
                    let out_path = desktop.join(format!("piertanova_full_backup_{}.json", ts));
                    let _ = std::fs::write(&out_path, &backup_json);
                    println!(
                        "💾 Full database backup exported to: \x1b[32m{}\x1b[0m\n",
                        out_path.display()
                    );
                }
                Err(e) => println!("\x1b[31m❌ Backup failed: {}\x1b[0m\n", e),
            }
            continue;
        }

        if input == "/debuglog" {
            let active_id = context_manager.active_session_id().unwrap_or_default();
            match metadata_store.export_session_markdown(&active_id) {
                Ok(md_content) => {
                    let desktop = dirs::desktop_dir().unwrap_or_else(|| PathBuf::from("."));
                    let ts = chrono::Local::now().format("%Y%m%d_%H%M%S");
                    let out_path =
                        desktop.join(format!("piertanova_debug_session_{}_{}.md", active_id, ts));
                    let _ = std::fs::write(&out_path, &md_content);
                    println!(
                        "🪵 Exported complete debug log to Desktop: \x1b[32m{}\x1b[0m\n",
                        out_path.display()
                    );
                }
                Err(e) => println!("\x1b[31m❌ Debug log export failed: {}\x1b[0m\n", e),
            }
            continue;
        }

        if input == "/storage" {
            match metadata_store.get_storage_stats() {
                Ok(stats) => {
                    println!("\n💾 \x1b[1mPiertanova Database & Storage Statistics:\x1b[0m");
                    println!("  - Sessions:          {}", stats.session_count);
                    println!("  - Messages:          {}", stats.message_count);
                    println!("  - Summaries:         {}", stats.summary_count);
                    println!("  - Indexed Documents: {}", stats.document_count);
                    println!("  - Indexed Chunks:    {}", stats.chunk_count);
                    println!("  - Trust Domains:     {}", stats.trust_domain_count);
                    println!("  - Scheduled Tasks:   {}", stats.scheduled_task_count);
                    println!(
                        "  - SQLite DB Size:    {:.2} KB",
                        stats.database_size_bytes as f64 / 1024.0
                    );
                    println!();
                }
                Err(e) => println!("\x1b[31m❌ Failed to query storage stats: {}\x1b[0m\n", e),
            }
            continue;
        }

        // ==========================================
        // Normal Conversation Turn with Context Manager
        // ==========================================
        context_manager.record_user_message(input)?;

        let token_counter = TokenCounter::new(&config.server_host, config.server_port);
        let tools_overhead =
            token_counter.estimate_tools(Some(&dispatcher.openai_tools_definitions()));
        let mut assembled = context_manager.assemble_context(tools_overhead)?;

        print!("\x1b[32m🤖 Thinking...\x1b[0m ");
        io::stdout().flush()?;

        let initial_msg_count = assembled.messages.len();

        match engine
            .chat_with_tools(
                &mut assembled.messages,
                &dispatcher,
                approve_fn,
                event_handler,
            )
            .await
        {
            Ok(full_response) => {
                println!("\n\x1b[32m🤖\x1b[0m {}\n", full_response);

                // Persist any assistant and tool messages generated during the turn
                for msg in assembled.messages.iter().skip(initial_msg_count) {
                    if msg.role == MessageRole::Assistant {
                        let _ = context_manager.record_assistant_message(
                            msg.content.as_deref(),
                            msg.tool_calls.as_deref(),
                        );
                    } else if msg.role == MessageRole::Tool {
                        let _ = context_manager.record_tool_message(
                            msg.content.as_deref().unwrap_or(""),
                            msg.tool_call_id.as_deref().unwrap_or(""),
                            msg.name.as_deref().unwrap_or("tool"),
                        );
                    }
                }

                // Evaporate ephemeral RAG memory after turn completes
                context_manager.clear_ephemeral_knowledge();
            }
            Err(e) => {
                println!("\n\x1b[31m❌ Error: {}\x1b[0m\n", e);
            }
        }
    }

    engine.unload();
    Ok(())
}

/// Recursively print ASCII representation of session message tree.
fn print_session_tree(nodes: &[SessionTreeNode], indent: &str) {
    for (i, node) in nodes.iter().enumerate() {
        let is_last = i == nodes.len() - 1;
        let branch_sym = if is_last { "└── " } else { "├── " };
        let next_indent = if is_last { "    " } else { "│   " };

        let preview = node.message.content.as_deref().unwrap_or("[tool/call]");
        let first_line = preview.lines().next().unwrap_or("").trim();
        let short_preview = if first_line.len() > 40 {
            format!("{}...", &first_line[..37])
        } else {
            first_line.to_string()
        };

        let role_color = match node.message.role.as_str() {
            "user" => "\x1b[36m",
            "assistant" => "\x1b[32m",
            "tool" => "\x1b[33m",
            _ => "\x1b[37m",
        };

        println!(
            "{}{}[{}] {}{:<9}\x1b[0m: \"{}\"",
            indent, branch_sym, node.message.id, role_color, node.message.role, short_preview
        );

        if !node.children.is_empty() {
            print_session_tree(&node.children, &format!("{}{}", indent, next_indent));
        }
    }
}

/// Truncate a string to fit a display width, adding "..." if needed.
fn truncate_str(s: &str, max_len: usize) -> String {
    if s.len() <= max_len {
        s.to_string()
    } else {
        format!("{}...", &s[..max_len.saturating_sub(3)])
    }
}

fn fastrand_val() -> u32 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos();
    now ^ 0x5deece66
}
