mod backup;
mod setup;

#[cfg(test)]
mod tests;

use anyhow::{Context, Result};
use backup::*;
use piertanova_core::config::PiertanovaConfig;
use piertanova_core::context::{
    replace_explicit_memory_message, ContextManager, InjectedChunk, EXPLICIT_MEMORY_MESSAGE_NAME,
};
use piertanova_core::engine::{ChatMessage, InferenceEngine, MessageRole, ToolEngineEvent};
use piertanova_core::tool_dispatch::ToolDispatcher;
use piertanova_memory::{MemoryFilter, MetadataStore};
use piertanova_tools::Tool;
use serde_json::Value;
use setup::*;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Arc;
use tracing::info;

async fn execute_cli_index(
    pipeline: Arc<piertanova_memory::RagPipeline>,
    path: &str,
) -> Result<String> {
    piertanova_tools::IndexFolderTool::new(pipeline)
        .execute(serde_json::json!({"path": path}))
        .await
}

fn cli_memory_action_args(action: &str, mut args: Value) -> Result<Value> {
    if !matches!(action, "remember" | "update" | "forget") {
        anyhow::bail!("unknown CLI memory action");
    }
    let object = args
        .as_object_mut()
        .context("memory arguments must be a JSON object")?;
    if object
        .get("action")
        .is_some_and(|value| value.as_str() != Some(action))
    {
        anyhow::bail!("memory JSON action conflicts with the CLI command");
    }
    object.insert("action".into(), Value::String(action.into()));
    Ok(args)
}

fn persist_cli_tool_event(manager: &ContextManager, event: &ToolEngineEvent<'_>) -> Result<()> {
    match event {
        ToolEngineEvent::AssistantToolCalls { calls } => {
            manager.record_assistant_message(None, Some(calls))?;
        }
        ToolEngineEvent::ToolResult {
            call_id,
            name,
            output,
            sources,
            ..
        } => {
            manager.record_tool_message_with_sources(output, call_id, name, sources)?;
        }
        ToolEngineEvent::CallingTool { .. }
        | ToolEngineEvent::GenerationStopped { .. }
        | ToolEngineEvent::RepeatedToolFailure { .. }
        | ToolEngineEvent::Decision { .. } => {}
    }
    Ok(())
}

fn is_ephemeral_explicit_memory(message: &ChatMessage) -> bool {
    message.role == MessageRole::User
        && message.name.as_deref() == Some(EXPLICIT_MEMORY_MESSAGE_NAME)
}

fn durable_history_message_count(messages: &[ChatMessage]) -> usize {
    messages
        .iter()
        .filter(|message| {
            message.role != MessageRole::System && !is_ephemeral_explicit_memory(message)
        })
        .count()
}

fn new_durable_messages(
    messages: &[ChatMessage],
    initial_history_count: usize,
) -> impl Iterator<Item = &ChatMessage> {
    messages
        .iter()
        .filter(|message| {
            message.role != MessageRole::System && !is_ephemeral_explicit_memory(message)
        })
        .skip(initial_history_count)
}

/// Piertanova CLI — interactive terminal chat with multi-turn tool calling & persistent session trees.
///
/// Usage:
///   piertanova-cli                     # Interactive chat with default config
///   piertanova-cli --config path.toml  # Custom config file
///   piertanova-cli --prompt <text>      # Run single prompt with tools and exit
#[tokio::main]
async fn main() -> Result<()> {
    let result = run_cli().await;
    if let Err(error) = piertanova_core::searxng::stop_managed_searxng().await {
        eprintln!("SearXNG shutdown was not confirmed: {error:#}");
    }
    result
}

async fn run_cli() -> Result<()> {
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
        println!("Piertanova CLI v0.5.0 - Local inference and storage with optional online tools");
        println!();
        println!("Usage:");
        println!("  piertanova-cli                      # Interactive chat with default config");
        println!("  piertanova-cli --config <path.toml> # Use custom configuration file");
        println!("  piertanova-cli --prompt <text>      # Run single prompt and exit");
        println!("  piertanova-cli --help               # Show this help message");
        return Ok(());
    }

    let (config_path, explicit_config) =
        cli_config_path(&args, piertanova_core::config::ensure_user_config_file)?;
    let mut single_prompt: Option<String> = None;

    let mut i = 1;
    while i < args.len() {
        if (args[i] == "--config" || args[i] == "-c") && i + 1 < args.len() {
            i += 2;
        } else if (args[i] == "--prompt" || args[i] == "-p") && i + 1 < args.len() {
            single_prompt = Some(args[i + 1].clone());
            i += 2;
        } else {
            i += 1;
        }
    }

    let mut config = if explicit_config {
        PiertanovaConfig::load(&config_path)?
    } else {
        PiertanovaConfig::load_or_default(&config_path)
    };
    info!("Configuration loaded from {}", config_path.display());

    validate_cli_setup_paths(&config)?;
    for warning in optional_cli_setup_warnings(&config) {
        eprintln!("Setup: {warning}");
    }

    // 1. Initialize SQLite MetadataStore & ContextManager
    let data_dir = config.resolve_data_dir();
    let db_dir = data_dir.join("db");
    let db_path = db_dir.join("piertanova.db");
    let metadata_store = MetadataStore::open(&db_path)?;

    let runtime_services = piertanova_core::RuntimeServices::new(
        &config,
        metadata_store.clone(),
        piertanova_core::RuntimePolicy {
            trust_weight: config.trust_weight,
        },
    )?;
    let runtime_coordinator = Arc::new(piertanova_core::RuntimeCoordinator::new(
        config.clone(),
        runtime_services,
    ));
    let context_manager =
        ContextManager::new_with_runtime(metadata_store.clone(), runtime_coordinator.clone());
    let active_session = context_manager.ensure_active_session()?;

    piertanova_tools::ToolExecutionPolicy::set_current_internet_enabled(config.internet_enabled);
    piertanova_tools::page_reader::set_enabled(config.search_page_reading);

    // 2. Initialize ToolDispatcher with Native Tools
    let mut dispatcher =
        ToolDispatcher::with_policy(piertanova_tools::ToolExecutionPolicy::current());
    dispatcher.register_all(runtime_coordinator.services().native_tools());

    // 3. Load MCP Servers from the same application-owned path used by GUI.
    match piertanova_core::mcp::configured_mcp_tools(&config).await {
        Ok(tools) => dispatcher.register_all(tools),
        Err(error) => eprintln!("MCP tools unavailable: {}", error),
    }

    println!("\n╔══════════════════════════════════════════════════════════╗");
    println!("║          🌟 Piertanova CLI v0.5.0 (Rust runtime)         ║");
    println!("║  Local inference, storage & optional online tools       ║");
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
    println!("║  /model, /thinking, /system, /trust, /tasks, /memory   ║");
    println!("║  /storage, /export, /backup, /restore <file>          ║");
    println!("║  /restore validate <file>                             ║");
    println!("║  /debuglog, /clear, /safe                              ║");
    println!("╚══════════════════════════════════════════════════════════╝\n");

    // Load the model
    println!("⏳ Loading model... (this may take a moment)");
    let mut engine = match InferenceEngine::load(&config).await {
        Ok(eng) => eng,
        Err(e) => {
            let message = format!(
                "Could not start local inference using llama-server '{}' and model '{}': {e:#}. Check `server_path`, `model_path`, and `model_file` in the selected config, then retry from Setup. llama.cpp releases: https://github.com/ggml-org/llama.cpp/releases; model files: https://huggingface.co/unsloth/Qwen3.5-4B-GGUF",
                config.resolve_server_path().display(),
                config.resolve_model_path().display()
            );
            eprintln!("\n❌ {message}");
            return Err(anyhow::anyhow!(message));
        }
    };
    println!("✅ Model and tools loaded successfully!\n");

    if config.internet_enabled {
        let status = piertanova_core::searxng::start_managed_searxng(&config).await;
        if status.state != piertanova_core::searxng::SearxngState::Ready {
            eprintln!(
                "Search service is {}: {} Local chat remains available.",
                status.state.as_str(),
                status
                    .detail
                    .as_deref()
                    .unwrap_or("SearXNG readiness was not confirmed.")
            );
        }
    }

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
            ToolEngineEvent::GenerationStopped { reason } => {
                println!(
                    "\n\x1b[90m⏹ [Generation stopped: {}]\x1b[0m",
                    reason.label()
                );
            }
            ToolEngineEvent::RepeatedToolFailure { name, count } => {
                println!("\x1b[90m↻ [{name} failed the same way {count} times]\x1b[0m");
            }
            ToolEngineEvent::Decision { .. } => {}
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
                ..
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
        let initial_history_count = durable_history_message_count(&assembled.messages);

        match engine
            .chat_with_tools_async_approval_streaming_with_request_preparation(
                &mut assembled.messages,
                &dispatcher,
                {
                    move |_call_id, tool_name, args| {
                        let approved = approve_fn(&tool_name, &args);
                        async move { approved }
                    }
                },
                |event| {
                    persist_cli_tool_event(&context_manager, &event)?;
                    event_handler(event)
                },
                |_| {},
                {
                    let session_id = accounting_session_id.clone();
                    move |accounting| {
                        let _ =
                            accounting_manager.record_request_accounting(&session_id, accounting);
                    }
                },
                Some(initial_accounting),
                |_, messages| {
                    let refreshed = context_manager.assemble_context(tools_schema.as_ref())?;
                    if let Some(system_message) = refreshed.messages.first() {
                        if let Some(current_system) = messages
                            .first_mut()
                            .filter(|message| message.role == MessageRole::System)
                        {
                            *current_system = system_message.clone();
                        }
                    }
                    replace_explicit_memory_message(messages, &refreshed.messages);
                    Ok(Some(refreshed.accounting))
                },
                None,
            )
            .await
        {
            Ok(response) => {
                println!("\n\x1b[32m🤖\x1b[0m {}\n", response);
                for msg in new_durable_messages(&assembled.messages, initial_history_count) {
                    if msg.role == MessageRole::Assistant && msg.tool_calls.is_none() {
                        let _ = context_manager.record_assistant_message(
                            msg.content.as_deref(),
                            msg.tool_calls.as_deref(),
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
                        "\n{} ({} tokens; method: {}; degraded: {}):\n{}",
                        lvl_tag, sum.token_count, sum.method, sum.degraded, sum.summary_text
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
            use piertanova_core::thinking::ThinkingMode;
            const USAGE: &str = "Usage: /thinking on|off|auto|low|medium|deep\n";
            match args.as_str() {
                "low" | "1" => config.thinking_level = 1,
                "medium" | "balanced" | "2" => config.thinking_level = 2,
                "deep" | "high" | "3" => config.thinking_level = 3,
                "on" | "enabled" => config.set_thinking_mode(ThinkingMode::On),
                "off" | "disabled" => config.set_thinking_mode(ThinkingMode::Off),
                "auto" => config.set_thinking_mode(ThinkingMode::Auto),
                "" => {
                    println!(
                        "Thinking: {} (level {}, budgets {:?} tokens)\n{USAGE}",
                        config.thinking_mode().label(),
                        config.normalized_thinking_level(),
                        config.thinking_presets(),
                    );
                    continue;
                }
                _ => {
                    println!("{USAGE}");
                    continue;
                }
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
                config.thinking_mode().label(),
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
                    "✅ Debug capture {}. Use /debuglog to export the current session transcript.\n",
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
                    let mut_tag = if t.name() == "memory" {
                        " [approval depends on action]"
                    } else if t.is_mutating() {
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
            config.safe_mode = !config.safe_mode;
            engine.set_safe_mode(config.safe_mode);
            println!(
                "🛡️  Safe mode: {}. Interactive mutations always require approval.\n",
                config.safe_mode
            );
            continue;
        }

        if input.starts_with("/index") {
            let path_arg = input.strip_prefix("/index").unwrap_or("").trim();
            let target_path = if path_arg.is_empty() { "." } else { path_arg };
            println!("📚 Indexing directory '{}'...", target_path);
            let runtime = runtime_coordinator.services();
            match execute_cli_index(runtime.rag_pipeline(), target_path).await {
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
                    "knowledge_search",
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
                .dispatch(
                    "search",
                    serde_json::json!({ "query": query, "effort": "deep" }),
                )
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

        if input == "/memory" || input.starts_with("/memory ") {
            let args = input.strip_prefix("/memory").unwrap_or("").trim();
            let (command, payload) = args
                .split_once(' ')
                .map(|(command, payload)| (command, payload.trim()))
                .unwrap_or((args, ""));
            if command == "list" {
                let filter: Result<MemoryFilter> = if payload.is_empty() {
                    Ok(MemoryFilter::default())
                } else {
                    serde_json::from_str::<MemoryFilter>(payload).map_err(Into::into)
                };
                match filter.and_then(|filter| metadata_store.list_memories(filter)) {
                    Ok(memories) => match serde_json::to_string_pretty(&memories) {
                        Ok(json) => println!("\n{json}\n"),
                        Err(error) => println!("❌ Failed to serialize memories: {error}\n"),
                    },
                    Err(error) => println!("❌ Failed to list memories: {error}\n"),
                }
                continue;
            }
            let operation = match command {
                "remember" => Some(("remember", "Failed to remember memory")),
                "update" => Some(("update", "Failed to update memory")),
                "forget" => Some(("forget", "Failed to forget memory")),
                _ => None,
            };
            let Some((action, failure_message)) = operation else {
                println!(
                    "Usage: /memory list [filter JSON] | /memory remember <JSON> | /memory update <JSON> | /memory forget <JSON>\n\
                     Mutations require an explicit scope. Example: /memory remember {{\"key\":\"style\",\"text\":\"Use concise answers\",\"scope\":{{\"kind\":\"global\"}}}}\n"
                );
                continue;
            };
            if payload.is_empty() {
                println!("{failure_message}: JSON arguments are required.\n");
                continue;
            }
            let tool_args = serde_json::from_str::<serde_json::Value>(payload)
                .map_err(anyhow::Error::from)
                .and_then(|args| cli_memory_action_args(action, args));
            match tool_args {
                Ok(tool_args) => match dispatcher.dispatch("memory", tool_args).await {
                    Ok(output) => println!("\n{}\n", output),
                    Err(error) => println!("\x1b[31m❌ {}: {}\x1b[0m\n", failure_message, error),
                },
                Err(error) => println!(
                    "\x1b[31m❌ {}: provide valid JSON arguments ({})\x1b[0m\n",
                    failure_message, error
                ),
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

        if input == "/restore" {
            println!("Usage: /restore validate <backup.json> | /restore <backup.json>\n");
            continue;
        }

        if let Some(arguments) = input.strip_prefix("/restore ") {
            if let Some(path_argument) = arguments.strip_prefix("validate ") {
                match parse_cli_restore_path(path_argument)
                    .and_then(|path| load_and_validate_cli_backup(&path))
                {
                    Ok((_, validation)) => print_cli_backup_validation(&validation),
                    Err(error) => println!("❌ Backup validation failed: {error:#}\n"),
                }
                continue;
            }

            let path = match parse_cli_restore_path(arguments) {
                Ok(path) => path,
                Err(error) => {
                    println!("❌ {error:#}\n");
                    continue;
                }
            };
            println!("Validating the selected backup...");
            let (backup_bytes, validation) = match load_and_validate_cli_backup(&path) {
                Ok(loaded) => loaded,
                Err(error) => {
                    println!("❌ Backup validation failed: {error:#}\n");
                    continue;
                }
            };
            print_cli_backup_validation(&validation);
            print!("This replaces the backed-up conversations, memories, trust data, and scheduled tasks. Type DELETE exactly to continue: ");
            io::stdout().flush()?;
            let mut confirmation = String::new();
            if io::stdin().read_line(&mut confirmation).is_err()
                || !is_exact_cli_delete_confirmation(&confirmation)
            {
                println!("🛡️  Restore cancelled; app data was not replaced.\n");
                continue;
            }

            match restore_cli_backup(
                    &backup_bytes,
                    &validation,
                    &confirmation,
                    &runtime_coordinator,
                    &context_manager,
                    &data_dir,
                ) {
                    Ok(report) => print_cli_restore_report(&report),
                    Err(CliRestoreFailure::BeforeCommit(error)) => println!(
                        "❌ Restore did not commit; app data was not replaced: {error:#}\n"
                    ),
                    Err(CliRestoreFailure::CommittedNeedsRefresh(error)) => println!(
                        "⚠️  Restore committed, but runtime refresh did not finish: {error:#}. Do not repeat the import; close and reopen the app before using memory or vector search.\n"
                    ),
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

        let initial_history_count = durable_history_message_count(&assembled.messages);

        match engine
            .chat_with_tools_async_approval_streaming_with_request_preparation(
                &mut assembled.messages,
                &dispatcher,
                {
                    move |_call_id, tool_name, args| {
                        let approved = approve_fn(&tool_name, &args);
                        async move { approved }
                    }
                },
                |event| {
                    persist_cli_tool_event(&context_manager, &event)?;
                    event_handler(event)
                },
                |_| {},
                {
                    let session_id = accounting_session_id.clone();
                    move |accounting| {
                        let _ =
                            accounting_manager.record_request_accounting(&session_id, accounting);
                    }
                },
                Some(initial_accounting),
                |_, messages| {
                    let refreshed = context_manager.assemble_context(tools_schema.as_ref())?;
                    if let Some(system_message) = refreshed.messages.first() {
                        if let Some(current_system) = messages
                            .first_mut()
                            .filter(|message| message.role == MessageRole::System)
                        {
                            *current_system = system_message.clone();
                        }
                    }
                    replace_explicit_memory_message(messages, &refreshed.messages);
                    Ok(Some(refreshed.accounting))
                },
                None,
            )
            .await
        {
            Ok(full_response) => {
                println!("\n\x1b[32m🤖\x1b[0m {}\n", full_response);

                // Tool envelopes/results were persisted at their event boundary.
                for msg in new_durable_messages(&assembled.messages, initial_history_count) {
                    if msg.role == MessageRole::Assistant && msg.tool_calls.is_none() {
                        let _ = context_manager.record_assistant_message(
                            msg.content.as_deref(),
                            msg.tool_calls.as_deref(),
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
