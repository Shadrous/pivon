use anyhow::Result;
use piertanova_core::config::PiertanovaConfig;
use piertanova_core::context::{ContextManager, InjectedChunk};
use piertanova_core::engine::{InferenceEngine, MessageRole, ToolEngineEvent};
use piertanova_core::tool_dispatch::ToolDispatcher;
use piertanova_memory::{MetadataStore, SessionTreeNode};
use serde_json::Value;
use std::io::{self, Write};
use std::path::PathBuf;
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
    let db_path = db_dir.join("piertanova.db");
    let metadata_store = MetadataStore::open(&db_path)?;

    let context_manager = ContextManager::new(metadata_store.clone(), &config);
    let active_session = context_manager.ensure_active_session()?;

    let runtime_services = piertanova_core::RuntimeServices::new(
        &config,
        metadata_store.clone(),
        piertanova_core::RuntimePolicy {
            trust_weight: config.trust_weight,
        },
    )?;

    piertanova_tools::ToolExecutionPolicy::set_current_internet_enabled(config.internet_enabled);

    // 2. Initialize ToolDispatcher with Native Tools
    let mut dispatcher =
        ToolDispatcher::with_policy(piertanova_tools::ToolExecutionPolicy::current());
    dispatcher.register_all(runtime_services.native_tools());

    // 3. Load MCP Servers from the same application-owned path used by GUI.
    match piertanova_core::mcp::configured_mcp_tools(&config).await {
        Ok(tools) => dispatcher.register_all(tools),
        Err(error) => eprintln!("MCP tools unavailable: {}", error),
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
    println!("║  /model, /thinking, /system, /trust, /tasks, /storage   ║");
    println!("║  /export, /backup, /debuglog, /clear, /safe             ║");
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

    let event_handler = |event: ToolEngineEvent| -> anyhow::Result<()> {
        match event {
            ToolEngineEvent::AssistantToolCalls { calls } => {
                println!(
                    "\n\x1b[90m🧾 [Assistant Tool Turn] {} call(s)\x1b[0m",
                    calls.len()
                );
            }
            ToolEngineEvent::CallingTool {
                name, arguments, ..
            } => {
                println!(
                    "\n\x1b[33m🔧 [Tool Request] \x1b[1m{}\x1b[0m\x1b[33m({})\x1b[0m",
                    name, arguments
                );
            }
            ToolEngineEvent::ToolResult {
                call_id: _,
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
        }
        Ok(())
    };

    // If single prompt mode is requested
    if let Some(prompt) = single_prompt {
        context_manager.record_user_message(&prompt)?;
        let tools_schema = (!dispatcher.is_empty()).then(|| dispatcher.openai_tools_definitions());
        let mut assembled = context_manager.assemble_context(tools_schema.as_ref())?;
        let initial_accounting = assembled.accounting.clone();
        let accounting_session_id = context_manager
            .active_session_id()
            .ok_or_else(|| anyhow::anyhow!("no active session for request accounting"))?;
        let accounting_manager = &context_manager;

        print!("\x1b[32m🤖\x1b[0m ");
        io::stdout().flush()?;
        let initial_len = assembled.messages.len();

        match engine
            .chat_with_tools_async_approval_streaming_with_accounting(
                &mut assembled.messages,
                &dispatcher,
                {
                    move |_call_id, tool_name, args| {
                        let approved = approve_fn(&tool_name, &args);
                        async move { approved }
                    }
                },
                event_handler,
                |_| {},
                {
                    let session_id = accounting_session_id.clone();
                    move |accounting| {
                        let _ =
                            accounting_manager.record_request_accounting(&session_id, accounting);
                    }
                },
                Some(initial_accounting),
                None,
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

        if input == "/clear all" || input == "/wipe conversations" {
            if confirm_destructive_action("permanently delete every stored conversation") {
                match metadata_store.clear_session_history() {
                    Ok(()) => {
                        let fresh =
                            context_manager.create_session(Some("Fresh Conversation"), None)?;
                        println!(
                            "🧹 Deleted all persisted conversations; active session is now '{}'.\n",
                            fresh.id
                        );
                    }
                    Err(e) => println!("❌ Conversation wipe failed: {}\n", e),
                }
            } else {
                println!("🛡️  Conversation wipe cancelled.\n");
            }
            continue;
        }

        if input.starts_with("/model") {
            let args = input.strip_prefix("/model").unwrap_or("").trim();
            let model_dir = config.resolve_path(&config.model_path);
            if args == "list" || args.is_empty() {
                let mut models = list_model_files(&model_dir);
                println!("\n🧠 Available GGUF models in {}:", model_dir.display());
                if models.is_empty() {
                    println!("  (No .gguf model files found)");
                } else {
                    models.sort();
                    for model in models {
                        let marker = if model == config.model_file {
                            " [ACTIVE]"
                        } else {
                            ""
                        };
                        println!("  - {}{}", model, marker);
                    }
                }
                println!("  Loaded: {}", engine.is_loaded());
                println!();
            } else if args == "status" {
                println!(
                    "\n🧠 Model: {}\n  File: {}\n  Loaded: {}\n",
                    engine.model_name(),
                    config.model_file,
                    engine.is_loaded()
                );
            } else if args == "load" {
                if engine.is_loaded() {
                    println!("✅ Model is already loaded.\n");
                } else {
                    match InferenceEngine::load(&config).await {
                        Ok(loaded) => {
                            engine = loaded;
                            println!("✅ Loaded model '{}'.\n", config.model_file);
                        }
                        Err(e) => println!("❌ Model load failed: {}\n", e),
                    }
                }
            } else if args == "offload" || args == "unload" {
                match engine.unload_async().await {
                    Ok(ms) => println!("💤 Model offloaded in {} ms.\n", ms),
                    Err(e) => println!("❌ Model offload failed: {}\n", e),
                }
            } else if let Some(model_file) = args.strip_prefix("select ") {
                let model_file = model_file.trim();
                let valid_name = !model_file.is_empty()
                    && model_file.ends_with(".gguf")
                    && PathBuf::from(model_file)
                        .file_name()
                        .and_then(|name| name.to_str())
                        == Some(model_file);
                let candidate = model_dir.join(model_file);
                if !valid_name || !candidate.is_file() {
                    println!(
                        "❌ Model must be an existing .gguf file in {}.\n",
                        model_dir.display()
                    );
                } else {
                    config.model_file = model_file.to_string();
                    save_cli_config(&config_path, &config)?;
                    if engine.is_loaded() {
                        let _ = engine.unload_async().await;
                    }
                    match InferenceEngine::load(&config).await {
                        Ok(loaded) => {
                            engine = loaded;
                            println!("✅ Selected and loaded '{}'.\n", config.model_file);
                        }
                        Err(e) => println!("⚠️  Selection saved, but model load failed: {}\n", e),
                    }
                }
            } else {
                println!("Usage: /model list|status|load|offload|select <file>\n");
            }
            continue;
        }

        if input.starts_with("/thinking") {
            let args = input
                .strip_prefix("/thinking")
                .unwrap_or("")
                .trim()
                .to_lowercase();
            let level = match args.as_str() {
                "low" | "1" => Some(1),
                "medium" | "balanced" | "2" => Some(2),
                "deep" | "high" | "3" => Some(3),
                "off" | "disabled" => None,
                "" => {
                    println!(
                        "Thinking: {} (level {})\nUsage: /thinking off|low|medium|deep\n",
                        if config.disable_thinking { "OFF" } else { "ON" },
                        config.normalized_thinking_level()
                    );
                    continue;
                }
                _ => {
                    println!("Usage: /thinking off|low|medium|deep\n");
                    continue;
                }
            };
            if let Some(level) = level {
                config.disable_thinking = false;
                config.thinking_level = level;
            } else {
                config.disable_thinking = true;
            }
            save_cli_config(&config_path, &config)?;
            if engine.is_loaded() {
                let _ = engine.unload_async().await;
                match InferenceEngine::load(&config).await {
                    Ok(loaded) => engine = loaded,
                    Err(e) => println!("⚠️  Setting saved, but model reload failed: {}\n", e),
                }
            }
            println!(
                "✅ Thinking {} (level {}) applied to the live engine.\n",
                if config.disable_thinking {
                    "disabled"
                } else {
                    "enabled"
                },
                config.normalized_thinking_level()
            );
            continue;
        }

        if input.starts_with("/debug") {
            let args = input.strip_prefix("/debug").unwrap_or("").trim();
            if args.is_empty() || args == "status" {
                println!(
                    "Debug capture: {}\n",
                    if config.debug_mode { "ON" } else { "OFF" }
                );
            } else if args == "on" || args == "enable" || args == "off" || args == "disable" {
                config.debug_mode = args == "on" || args == "enable";
                save_cli_config(&config_path, &config)?;
                if engine.is_loaded() {
                    let _ = engine.unload_async().await;
                    match InferenceEngine::load(&config).await {
                        Ok(loaded) => engine = loaded,
                        Err(e) => println!("⚠️  Setting saved, but model reload failed: {}\n", e),
                    }
                }
                println!(
                    "✅ Debug capture {}. Use /debuglog to export the latest Rust-owned diagnostics.\n",
                    if config.debug_mode { "enabled" } else { "disabled" }
                );
            } else {
                println!("Usage: /debug status|on|off\n");
            }
            continue;
        }

        if input.starts_with("/system") {
            let args = input.strip_prefix("/system").unwrap_or("").trim();
            if args == "status" || args.is_empty() {
                println!("\n🖥️  System status:\n  Model loaded: {}\n  Active model: {}\n  Server: {}:{}\n  Autostart: managed by GUI/Windows service\n", engine.is_loaded(), config.model_file, config.server_host, config.server_port);
            } else if args == "vram" {
                match live_vram_snapshot() {
                    Ok((total, used, free, llama, external, utilization)) => println!(
                        "\n🎮 Live VRAM: {} MB used / {} MB total ({} MB free)\n  llama-server: {:?} MB\n  External processes: {:?} MB\n  GPU utilization: {:?}\n",
                        used, total, free, llama, external, utilization
                    ),
                    Err(e) => println!("⚠️  Live VRAM telemetry unavailable: {}\n", e),
                }
            } else if args == "autostart status" {
                println!(
                    "\n🚀 Autostart: {}\n  Start minimized: {}\n",
                    cli_autostart_enabled(),
                    cli_autostart_minimized()
                );
            } else if args == "autostart enable" || args == "autostart enable minimized" {
                let minimized = args.ends_with("minimized");
                match set_cli_autostart(true, minimized) {
                    Ok(()) => println!(
                        "✅ Windows autostart enabled{} .\n",
                        if minimized { " (minimized)" } else { "" }
                    ),
                    Err(e) => println!("❌ Could not enable autostart: {}\n", e),
                }
            } else if args == "autostart disable" {
                match set_cli_autostart(false, false) {
                    Ok(()) => println!("✅ Windows autostart disabled.\n"),
                    Err(e) => println!("❌ Could not disable autostart: {}\n", e),
                }
            } else if args == "sleep" {
                match engine.unload_async().await {
                    Ok(ms) => println!("💤 Model offloaded in {} ms.\n", ms),
                    Err(e) => println!("❌ Sleep failed: {}\n", e),
                }
            } else if args == "wake" {
                if engine.is_loaded() {
                    println!("✅ Model is already awake.\n");
                } else {
                    match InferenceEngine::load(&config).await {
                        Ok(loaded) => {
                            engine = loaded;
                            println!("✅ Model is awake and ready.\n");
                        }
                        Err(e) => println!("❌ Wake failed: {}\n", e),
                    }
                }
            } else {
                println!("Usage: /system status|vram|sleep|wake|autostart status|autostart enable [minimized]|autostart disable\n");
            }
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
            let skills = piertanova_tools::skills::refresh_skill_storage(None);
            println!(
                "\n🧩 \x1b[1mInstalled Agent Skills ({}):\x1b[0m",
                skills.len()
            );
            if skills.is_empty() {
                println!("  (No custom skills found in ~/.agents/skills/ or workspace)");
            } else {
                for s in skills {
                    println!(
                        "  - \x1b[36m{:<26}\x1b[0m: {}\n    Location: {}",
                        s.name,
                        s.description.trim(),
                        s.location.display()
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
            } else if args.starts_with("delete ") {
                let domain = args.strip_prefix("delete ").unwrap().trim();
                if domain.is_empty() {
                    println!("Usage: /trust delete <domain>\n");
                } else if confirm_destructive_action(&format!(
                    "delete trust data for '{}' ",
                    domain
                )) {
                    match store.delete_domain(domain) {
                        Ok(true) => println!("✅ Deleted trust domain '{}'.\n", domain),
                        Ok(false) => println!("ℹ️  Trust domain '{}' was not stored.\n", domain),
                        Err(e) => println!("❌ Trust deletion failed: {}\n", e),
                    }
                } else {
                    println!("🛡️  Trust deletion cancelled.\n");
                }
            } else if args == "reset" {
                if confirm_destructive_action("reset all trust ratings to the curated defaults") {
                    match metadata_store.reset_trust_scores_to_curated() {
                        Ok(count) => println!("✅ Restored {} curated trust domains.\n", count),
                        Err(e) => println!("❌ Trust reset failed: {}\n", e),
                    }
                } else {
                    println!("🛡️  Trust reset cancelled.\n");
                }
            } else {
                println!("Usage: /trust list [search] | /trust set <domain> <1-10> | /trust delete <domain> | /trust reset\n");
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
                    let mut md_content = md_content;
                    let diagnostics_path = config
                        .resolve_data_dir()
                        .join("logs/last_inference_dump.json");
                    if config.debug_mode {
                        if let Ok(diagnostics) = std::fs::read_to_string(&diagnostics_path) {
                            md_content.push_str("\n\n## Rust-Owned Live Diagnostics\n\n<details open>\n<summary>Latest inference request and response</summary>\n\n```json\n");
                            md_content.push_str(&diagnostics);
                            md_content.push_str("\n```\n</details>\n");
                        }
                    }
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

        if input == "/wipe vectors" || input == "/vectors wipe" {
            let vectors_dir = config.resolve_data_dir().join("vectors");
            if !confirm_destructive_action("delete all persisted RAG vector indexes") {
                println!("🛡️  Vector-cache wipe cancelled.\n");
                continue;
            }
            let mut deleted = 0usize;
            if vectors_dir.is_dir() {
                for entry in std::fs::read_dir(&vectors_dir)? {
                    let path = entry?.path();
                    if path.is_file()
                        && path.extension().and_then(|ext| ext.to_str()) == Some("bin")
                    {
                        std::fs::remove_file(path)?;
                        deleted += 1;
                    }
                }
            }
            println!("🧹 Deleted {} vector index file(s).\n", deleted);
            continue;
        }

        if input == "/reset trust" {
            if confirm_destructive_action("reset all trust ratings to the curated defaults") {
                match metadata_store.reset_trust_scores_to_curated() {
                    Ok(count) => println!("✅ Restored {} curated trust domains.\n", count),
                    Err(e) => println!("❌ Trust reset failed: {}\n", e),
                }
            } else {
                println!("🛡️  Trust reset cancelled.\n");
            }
            continue;
        }

        // ==========================================
        // Normal Conversation Turn with Context Manager
        // ==========================================
        context_manager.record_user_message(input)?;

        let tools_schema = (!dispatcher.is_empty()).then(|| dispatcher.openai_tools_definitions());
        let mut assembled = context_manager.assemble_context(tools_schema.as_ref())?;
        let initial_accounting = assembled.accounting.clone();
        let accounting_session_id = context_manager
            .active_session_id()
            .ok_or_else(|| anyhow::anyhow!("no active session for request accounting"))?;
        let accounting_manager = &context_manager;

        print!("\x1b[32m🤖 Thinking...\x1b[0m ");
        io::stdout().flush()?;

        let initial_msg_count = assembled.messages.len();

        match engine
            .chat_with_tools_async_approval_streaming_with_accounting(
                &mut assembled.messages,
                &dispatcher,
                {
                    move |_call_id, tool_name, args| {
                        let approved = approve_fn(&tool_name, &args);
                        async move { approved }
                    }
                },
                event_handler,
                |_| {},
                {
                    let session_id = accounting_session_id.clone();
                    move |accounting| {
                        let _ =
                            accounting_manager.record_request_accounting(&session_id, accounting);
                    }
                },
                Some(initial_accounting),
                None,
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

fn list_model_files(model_dir: &std::path::Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(model_dir) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("gguf")
        })
        .filter_map(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .map(str::to_owned)
        })
        .collect()
}

fn confirm_destructive_action(action: &str) -> bool {
    println!("⚠️  This will {}.", action);
    print!("Type DELETE to continue: ");
    let _ = io::stdout().flush();
    let mut confirmation = String::new();
    io::stdin()
        .read_line(&mut confirmation)
        .map(|_| confirmation.trim() == "DELETE")
        .unwrap_or(false)
}

fn save_cli_config(path: &std::path::Path, config: &PiertanovaConfig) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let serialized = toml::to_string_pretty(config)?;
    std::fs::write(path, serialized)?;
    Ok(())
}

type LiveVramSnapshot = (u64, u64, u64, Option<u64>, Option<u64>, Option<u32>);

fn live_vram_snapshot() -> Result<LiveVramSnapshot> {
    let nvml = nvml_wrapper::Nvml::init()
        .map_err(|error| anyhow::anyhow!("NVML initialization failed: {}", error))?;
    let device = nvml
        .device_by_index(0)
        .map_err(|error| anyhow::anyhow!("GPU 0 is unavailable: {}", error))?;
    let memory = device
        .memory_info()
        .map_err(|error| anyhow::anyhow!("GPU memory query failed: {}", error))?;
    let total = memory.total / (1024 * 1024);
    let used = memory.used / (1024 * 1024);
    let free = memory.free / (1024 * 1024);
    let llama = piertanova_core::ProcessRegistry::global()
        .get_server_process()
        .try_lock()
        .ok()
        .and_then(|process| process.as_ref().and_then(|server| server.pid()))
        .and_then(|pid| {
            device
                .running_compute_processes()
                .ok()
                .into_iter()
                .flatten()
                .chain(
                    device
                        .running_graphics_processes()
                        .ok()
                        .into_iter()
                        .flatten(),
                )
                .find(|process| process.pid == pid)
                .and_then(|process| match process.used_gpu_memory {
                    nvml_wrapper::enums::device::UsedGpuMemory::Used(bytes) => {
                        Some(bytes / (1024 * 1024))
                    }
                    nvml_wrapper::enums::device::UsedGpuMemory::Unavailable => None,
                })
        });
    let external = llama.map(|own| used.saturating_sub(own));
    let utilization = device.utilization_rates().ok().map(|rates| rates.gpu);
    Ok((total, used, free, llama, external, utilization))
}

fn cli_autostart_enabled() -> bool {
    piertanova_core::windows::is_autostart_enabled()
}

fn cli_autostart_minimized() -> bool {
    piertanova_core::windows::is_start_minimized_enabled()
}

fn set_cli_autostart(enabled: bool, minimized: bool) -> Result<()> {
    piertanova_core::windows::set_autostart_registry(enabled, minimized)
}
