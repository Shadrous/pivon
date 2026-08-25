use anyhow::Result;
use piertanova_core::config::PiertanovaConfig;
use piertanova_core::engine::{ChatMessage, InferenceEngine, ToolEngineEvent};
use piertanova_core::tool_dispatch::ToolDispatcher;
use piertanova_mcp_client::McpRegistry;
use piertanova_tools::default_native_tools;
use serde_json::Value;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use tracing::info;

/// Piertanova CLI — interactive terminal chat with multi-turn tool calling.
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

    // Parse simple CLI args
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("Piertanova CLI v0.2.0 - Local AI Assistant with Tools & Skills");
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

    if !config_path.exists() && PathBuf::from("rust/config/default.toml").exists() {
        config_path = PathBuf::from("rust/config/default.toml");
    }

    let mut config = PiertanovaConfig::load_or_default(&config_path);
    info!("Configuration loaded from {}", config_path.display());

    // 1. Initialize ToolDispatcher with Native Tools
    let mut dispatcher = ToolDispatcher::new();
    dispatcher.register_all(default_native_tools());

    // 2. Load MCP Servers from Config
    let mcp_config_path = if Path::new("rust/config/mcp_servers.json").exists() {
        PathBuf::from("rust/config/mcp_servers.json")
    } else {
        PathBuf::from("config/mcp_servers.json")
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

    println!("\n╔══════════════════════════════════════════════╗");
    println!("║           🌟 Piertanova CLI v0.2.0           ║");
    println!("║    Local AI Assistant with Tools & Skills    ║");
    println!("╠══════════════════════════════════════════════╣");
    println!("║  Model: {:<36} ║", truncate_str(&config.model_file, 36));
    println!(
        "║  Active Tools: {:<30} ║",
        format!("{} tools loaded", dispatcher.len())
    );
    println!(
        "║  Context: {:<34} ║",
        format!("{} tokens", config.context_length)
    );
    println!("║  Commands: /tools, /index, /rag, /safe, /clear, quit ║");
    println!("╚══════════════════════════════════════════════╝\n");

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
        ToolEngineEvent::CallingTool { name, arguments } => {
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
        let mut messages = vec![
            ChatMessage::system(&config.system_prompt),
            ChatMessage::user(prompt),
        ];

        print!("\x1b[32m🤖\x1b[0m ");
        io::stdout().flush()?;
        match engine
            .chat_with_tools(&mut messages, &dispatcher, approve_fn, event_handler)
            .await
        {
            Ok(response) => {
                println!("\n\x1b[32m🤖\x1b[0m {}\n", response);
            }
            Err(e) => {
                println!("\n\x1b[31m❌ Error: {}\x1b[0m\n", e);
            }
        }
        engine.unload();
        return Ok(());
    }

    // Initialize conversation with system prompt
    let mut conversation: Vec<ChatMessage> = vec![ChatMessage::system(&config.system_prompt)];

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
        if input == "/clear" {
            conversation.truncate(1);
            println!("🧹 Conversation cleared.\n");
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
                Ok(out) => println!("\x1b[36m{}\x1b[0m\n", out),
                Err(e) => println!("\x1b[31m❌ RAG search failed: {}\x1b[0m\n", e),
            }
            continue;
        }
        if input == "/status" {
            println!(
                "📊 Model: {} | Loaded: {} | Tools: {} | Confirmation: {} | Turns Max: {}",
                engine.model_name(),
                engine.is_loaded(),
                dispatcher.len(),
                config.require_tool_confirmation,
                config.max_tool_turns
            );
            continue;
        }

        conversation.push(ChatMessage::user(input));

        print!("\x1b[32m🤖 Thinking...\x1b[0m ");
        io::stdout().flush()?;

        match engine
            .chat_with_tools(&mut conversation, &dispatcher, approve_fn, event_handler)
            .await
        {
            Ok(full_response) => {
                println!("\n\x1b[32m🤖\x1b[0m {}\n", full_response);
            }
            Err(e) => {
                println!("\n\x1b[31m❌ Error: {}\x1b[0m\n", e);
                // Remove failed user turn
                if conversation.len() > 1 {
                    conversation.pop();
                }
            }
        }
    }

    engine.unload();
    Ok(())
}

/// Truncate a string to fit a display width, adding "..." if needed.
fn truncate_str(s: &str, max_len: usize) -> String {
    if s.len() <= max_len {
        s.to_string()
    } else {
        format!("{}...", &s[..max_len.saturating_sub(3)])
    }
}
