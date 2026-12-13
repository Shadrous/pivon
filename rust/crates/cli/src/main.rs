mod jsonl;
mod mcp;
mod provision;
mod setup;

#[cfg(test)]
mod tests;

use anyhow::{Context, Result};
use pivon_api::chat::StreamEvent;
use pivon_core::config::PivonConfig;
use pivon_core::context::{ContextManager, InjectedChunk};
use pivon_core::thinking::ThinkingMode;
use pivon_memory::{MemoryFilter, MetadataStore};
use pivon_tools::Tool;
use serde_json::Value;
use setup::*;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tracing::info;

struct CliState {
    config: PivonConfig,
    config_path: PathBuf,
    explicit_config: bool,
    runtime_coordinator: Arc<pivon_core::RuntimeCoordinator>,
    metadata_store: MetadataStore,
    context_manager: &'static Mutex<ContextManager>,
}

fn parse_cli_loops_arg(args: &[String]) -> Result<Option<u8>> {
    let mut parsed = None;
    let mut i = 1;
    while i < args.len() {
        let raw = if args[i] == "--loops" {
            let val = args
                .get(i + 1)
                .context("--loops requires a value between 1 and 4")?;
            i += 2;
            val.as_str()
        } else if let Some(val) = args[i].strip_prefix("--loops=") {
            i += 1;
            val
        } else {
            i += 1;
            continue;
        };
        let n: u8 = raw
            .parse()
            .with_context(|| format!("invalid --loops value '{raw}'; expected 1..=4"))?;
        if !(1..=4).contains(&n) {
            anyhow::bail!("--loops must be between 1 and 4 (got {n})");
        }
        parsed = Some(n);
    }
    Ok(parsed)
}

async fn execute_cli_index(path: &str) -> Result<String> {
    let stats = pivon_api::search::index_folder(path.to_string()).await?;
    Ok(format_index_stats(path, &stats))
}

fn format_index_stats(path: &str, stats: &pivon_memory::IngestionStats) -> String {
    format!(
        "Indexed '{}': {} file(s) indexed, {} skipped, {} failed, {} chunk(s) created.",
        path, stats.files_indexed, stats.files_skipped, stats.files_failed, stats.chunks_created
    )
}

fn cli_version_requested(args: &[String]) -> bool {
    args.iter().skip(1).any(|a| a == "-V" || a == "--version")
}

fn rag_injected_chunks(results: &[pivon_memory::SearchResult]) -> Vec<InjectedChunk> {
    results
        .iter()
        .map(|r| InjectedChunk {
            id: r.chunk_id.clone(),
            source_path: r.doc_path.clone(),
            content: r.content.clone(),
            score: r.score,
            pinned: false,
        })
        .collect()
}

fn format_batches_undo_report(
    batch_id: &str,
    report: &pivon_tools::file_batch::BatchUndoReport,
) -> String {
    let mut out = format!(
        "✅ Batch '{}' undo complete: prior_applied={}, prior_unexecuted={}, reverted={}, preserved_external_edits={}, skipped_conflicts={}, uncertain_ownership={}\n",
        batch_id,
        report.prior_applied,
        report.prior_unexecuted,
        report.reverted,
        report.preserved_external_edits.len(),
        report.skipped_conflicts.len(),
        report.uncertain_ownership.len()
    );
    if !report.preserved_external_edits.is_empty()
        || !report.skipped_conflicts.is_empty()
        || !report.uncertain_ownership.is_empty()
    {
        out.push_str("⚠️  Warning: batch undo was incomplete — some steps were not reverted.\n");
        if !report.preserved_external_edits.is_empty() {
            out.push_str(&format!(
                "  Preserved external edits ({}):\n",
                report.preserved_external_edits.len()
            ));
            for item in &report.preserved_external_edits {
                out.push_str(&format!("    - {}\n", item));
            }
        }
        if !report.skipped_conflicts.is_empty() {
            out.push_str(&format!(
                "  Skipped conflicts ({}):\n",
                report.skipped_conflicts.len()
            ));
            for item in &report.skipped_conflicts {
                out.push_str(&format!("    - {}\n", item));
            }
        }
        if !report.uncertain_ownership.is_empty() {
            out.push_str(&format!(
                "  Uncertain ownership ({}):\n",
                report.uncertain_ownership.len()
            ));
            for item in &report.uncertain_ownership {
                out.push_str(&format!("    - {}\n", item));
            }
        }
    }
    out
}

const CLI_HELP: &str = r"Available commands:
  /help                  Show this help
  /session [list]        List sessions
  /session new [title]   Create and switch to a new session
  /session switch <id>   Switch session
  /session branch [msg]  Fork a branch from a message
  /session tree          Show conversation tree
  /session summary       Show hierarchical summaries
  /session info, /status Show context status
  /clear                 Start a fresh conversation
  /clear all             Delete all conversations (confirmation required)
  /model [list|status|load|offload|select <file>]
  /thinking [on|off|low|medium|deep]
  /debug [status|on|off]
  /system [status|vram|sleep|wake|autostart status|autostart enable [minimized]|autostart disable]
  /safe                  Toggle safe mode
  /tools                 List registered native tools
  /skills                List installed agent skills
  /index [path]          Index a folder for RAG (default: .)
  /rag <query>           Search the RAG index and inject matches into the next prompt
  /tasks [list|runs <id>|pause <id>|resume <id>|cancel <id>]
  /batches [list|show <id>|undo <id>]
  /memory list [filter JSON] | /memory rebuild [session_id] | /memory remember <JSON> | /memory update <JSON> | /memory forget <JSON>
  /trust [list [search]|set <domain> <score>|delete <domain>|reset]
                         /trust reset resets trust ranking scores to the curated defaults while domain preferences stay unchanged
  /export [json]         Export the active session (Markdown, or JSON with 'json')
  /debuglog              Export the active session debug log
  /storage               Show storage statistics
  /wipe vectors          Delete persisted RAG vector indexes (confirmation required)
Quit with 'quit' or 'exit', or close stdin (Ctrl-D).";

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

fn approval_prompt_heading(tool_name: &str) -> String {
    if matches!(tool_name, "search" | "web_search") {
        format!(
            "Assistant wants to run outbound web search '{}' after reading local/external content",
            tool_name
        )
    } else {
        format!("Assistant wants to run mutating tool '{}'", tool_name)
    }
}

fn format_tool_finished_line(
    tool_name: &str,
    output: &str,
    outcome: pivon_memory::ToolOutcomeStatus,
) -> String {
    let outcome_label = match outcome {
        pivon_memory::ToolOutcomeStatus::VerifiedSuccess => "verified",
        pivon_memory::ToolOutcomeStatus::PendingReview => "pending review",
        pivon_memory::ToolOutcomeStatus::Denied => "denied",
        pivon_memory::ToolOutcomeStatus::Failed => "failed",
        pivon_memory::ToolOutcomeStatus::Cancelled => "cancelled",
        pivon_memory::ToolOutcomeStatus::Unverified => "unverified",
    };
    match outcome {
        pivon_memory::ToolOutcomeStatus::VerifiedSuccess => format!(
            "\x1b[32m📋 [Tool Result - {} ({})] ({} chars)\x1b[0m",
            tool_name,
            outcome_label,
            output.len()
        ),
        pivon_memory::ToolOutcomeStatus::PendingReview => format!(
            "\x1b[33m⏳ [Tool Result - {} ({})]\x1b[0m\n{}",
            tool_name, outcome_label, output
        ),
        pivon_memory::ToolOutcomeStatus::Denied
        | pivon_memory::ToolOutcomeStatus::Failed
        | pivon_memory::ToolOutcomeStatus::Cancelled => format!(
            "\x1b[31m❌ [Tool Result - {} ({})]\x1b[0m\n{}",
            tool_name, outcome_label, output
        ),
        pivon_memory::ToolOutcomeStatus::Unverified => format!(
            "\x1b[33m⚠️ [Tool Result - {} ({})]\x1b[0m\n{}",
            tool_name, outcome_label, output
        ),
    }
}

fn prompt_cli_approval(tool_name: &str, args: &Value) -> bool {
    println!(
        "\n\x1b[33m❓ [Permission Request] {}\x1b[0m",
        approval_prompt_heading(tool_name)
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
}

async fn execute_cli_turn(prompt: &str, context_manager: &Mutex<ContextManager>) -> Result<()> {
    print!("\x1b[32m🤖 Thinking...\x1b[0m ");
    io::stdout().flush()?;

    let stream_error = Arc::new(Mutex::new(None::<String>));
    let stream_error_cb = Arc::clone(&stream_error);

    let res =
        pivon_api::chat::send_message_stream(prompt.to_string(), None, move |event| match event {
            StreamEvent::ToolApprovalRequired {
                request_id,
                tool_name,
                arguments,
            } => {
                tokio::task::spawn_blocking(move || {
                    let approved = prompt_cli_approval(&tool_name, &arguments);
                    let _ = pivon_api::chat::approve_tool(request_id, approved);
                });
            }
            StreamEvent::ToolStarted {
                tool_name,
                arguments,
                ..
            } => {
                println!(
                    "\n\x1b[33m🔧 [Tool Request] \x1b[1m{}\x1b[0m\x1b[33m({})\x1b[0m",
                    tool_name, arguments
                );
            }
            StreamEvent::ToolFinished {
                tool_name,
                output,
                outcome,
                ..
            } => {
                println!(
                    "{}",
                    format_tool_finished_line(&tool_name, &output, outcome)
                );
            }
            StreamEvent::Error { message } => {
                if let Ok(mut guard) = stream_error_cb.lock() {
                    *guard = Some(message);
                }
            }
            StreamEvent::Completed { .. }
            | StreamEvent::Token { .. }
            | StreamEvent::ThoughtDelta { .. }
            | StreamEvent::Retract { .. }
            | StreamEvent::ContextUpdate { .. }
            | StreamEvent::ModelRequest { .. }
            | StreamEvent::UserMessageRecorded { .. }
            | StreamEvent::Cancelled => {}
        })
        .await;

    match res {
        Ok(full_response) => {
            if let Some(err_msg) = stream_error.lock().ok().and_then(|mut g| g.take()) {
                println!("\n\x1b[31m❌ Error: {}\x1b[0m\n", err_msg);
                anyhow::bail!("{err_msg}");
            }
            println!("\n\x1b[32m🤖\x1b[0m {}\n", full_response);
            if let Ok(mgr) = context_manager.lock() {
                mgr.clear_ephemeral_knowledge();
            }
            Ok(())
        }
        Err(e) => {
            println!("\n\x1b[31m❌ Error: {}\x1b[0m\n", e);
            Err(e)
        }
    }
}

fn spawn_cli_signal_handler() {
    tokio::spawn(async {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            let mut sigterm = signal(SignalKind::terminate()).ok();
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = async {
                    if let Some(ref mut s) = sigterm {
                        s.recv().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {}
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
        let _ = pivon_api::desktop::shutdown_for_signal().await;
        std::process::exit(130);
    });
}

/// Pivon CLI — interactive terminal chat with multi-turn tool calling & persistent session trees.
#[tokio::main]
async fn main() -> Result<()> {
    run_cli().await
}

async fn run_cli() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let args: Vec<String> = std::env::args().collect();
    if cli_version_requested(&args) {
        println!("pivon-cli v{}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args.get(1).is_some_and(|arg| arg == "setup") {
        return provision::run(&args[2..]).await;
    }
    let mcp_command = mcp::parse_cli_mcp_command(&args)?;
    if matches!(mcp_command, Some(mcp::CliMcpCommand::Help)) {
        mcp::print_mcp_help();
        return Ok(());
    }
    if mcp_command.is_none() && args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "Pivon CLI v{} - Local inference and storage with optional online tools",
            env!("CARGO_PKG_VERSION")
        );
        println!();
        println!("Usage:");
        println!("  pivon-cli                      # Interactive chat with default config");
        println!("  pivon-cli --config <path.toml> # Use custom configuration file");
        println!("  pivon-cli --jsonl              # One JSON prompt per line, fresh sessions, deny approvals");
        println!("  pivon-cli --prompt <text>      # Run single prompt and exit");
        println!("  pivon-cli --loops <1..4>       # Set curated Loop Head depth (1 = Off)");
        println!("  pivon-cli setup --help         # Provision the default user profile");
        println!("  pivon-cli mcp list             # List curated MCP catalog entries");
        println!("  pivon-cli mcp install <id>     # Install a curated MCP server");
        println!("  pivon-cli mcp enable <id>      # Enable an installed curated MCP server");
        println!("  pivon-cli mcp disable <id>     # Disable an installed curated MCP server");
        println!("  pivon-cli mcp remove <id>      # Uninstall a curated MCP server");
        println!("  pivon-cli --help               # Show this help message");
        println!("  pivon-cli --version, -V        # Show version");
        return Ok(());
    }

    let (config_path, explicit_config) =
        cli_config_path(&args, pivon_core::config::ensure_user_config_file)?;
    let loops_arg = parse_cli_loops_arg(&args)?;
    let mut json_lines = false;
    let mut single_prompt: Option<String> = None;
    if mcp_command.is_none() {
        let mut i = 1;
        while i < args.len() {
            let arg = &args[i];
            if arg == "--config" || arg == "-c" {
                i += 2;
            } else if arg == "--jsonl" {
                json_lines = true;
                i += 1;
            } else if arg == "--prompt" || arg == "-p" {
                let prompt = args
                    .get(i + 1)
                    .filter(|s| !s.is_empty())
                    .with_context(|| format!("{arg} requires a prompt string"))?;
                single_prompt = Some(prompt.clone());
                i += 2;
            } else if arg == "--loops" {
                i += 2;
            } else if arg.starts_with("--loops=") {
                i += 1;
            } else {
                anyhow::bail!("unknown argument '{arg}'. Run `pivon-cli --help` for usage.");
            }
        }
    }

    let mut config = if explicit_config {
        PivonConfig::load(&config_path)?
    } else {
        PivonConfig::load_or_default(&config_path)?
    };
    info!("Configuration loaded from {}", config_path.display());

    if let Some(command) = mcp_command {
        pivon_api::settings::seed_config(config)?;
        return mcp::execute_cli_mcp_command(command).await;
    }

    validate_cli_setup_paths(&config)?;
    for warning in optional_cli_setup_warnings(&config) {
        eprintln!("Setup: {warning}");
    }

    if let Some(num_loops) = loops_arg {
        pivon_api::loop_heads::resolve_cli_loop_depth(&mut config, num_loops)?;
    }
    pivon_api::settings::seed_config(config.clone())?;

    spawn_cli_signal_handler();

    let runtime_coordinator = pivon_api::chat::runtime_coordinator()?;
    let metadata_store = runtime_coordinator.services().metadata_store();
    let context_manager = pivon_api::chat::context_manager()?;
    let active_session = context_manager
        .lock()
        .map_err(|_| anyhow::anyhow!("context manager lock poisoned"))?
        .ensure_active_session()?;

    pivon_tools::page_reader::set_enabled(config.search_page_reading);
    let tool_count = runtime_coordinator.services().native_tools().len();

    if json_lines {
        anyhow::ensure!(single_prompt.is_none(), "--jsonl conflicts with --prompt");
        let result = jsonl::run().await;
        pivon_api::desktop::shutdown_for_signal().await?;
        return result;
    }
    print_banner(&config, &active_session, tool_count);

    println!("⏳ Loading model... (this may take a moment)");
    if let Err(e) = pivon_api::desktop::load_model().await {
        let message = format!(
            "Could not start local inference using {} ('{}') and model '{}': {e:#}. Check `server_path` / `engine.bonsai_server_path`, `model_path`, and `model_file` in the selected config, then retry from Setup. llama.cpp releases: https://github.com/ggml-org/llama.cpp/releases; Bonsai llama.cpp releases: https://github.com/PrismML-Eng/llama.cpp/releases",
            config.engine.kind,
            config.resolve_active_llama_server_path().display(),
            config.resolve_model_path().display()
        );
        eprintln!("\n❌ {message}");
        let _ = pivon_api::desktop::shutdown_for_quit().await;
        return Err(anyhow::anyhow!(message));
    }
    println!("✅ Model and tools loaded successfully!\n");

    if config.internet_enabled {
        pivon_api::desktop::start_managed_search().await;
    }

    if let Some(prompt) = single_prompt {
        let turn_res = execute_cli_turn(&prompt, context_manager).await;
        let _ = pivon_api::desktop::shutdown_for_quit().await;
        return turn_res;
    }

    if let Err(error) = pivon_api::system::apply_daemon_config(&config) {
        tracing::warn!("Background daemon unavailable in CLI: {error:#}");
    }

    let mut state = CliState {
        config,
        config_path,
        explicit_config,
        runtime_coordinator,
        metadata_store,
        context_manager,
    };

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
        match handle_cli_command(input, &mut state).await {
            Ok(true) => continue,
            Ok(false) => {
                if input.starts_with('/') {
                    println!(
                        "Unknown command '{}'. Type /help for available commands.\n",
                        input
                    );
                    continue;
                }
            }
            Err(e) => {
                println!("❌ Command failed: {e:#}\n");
                continue;
            }
        }
        if let Err(e) = execute_cli_turn(input, state.context_manager).await {
            tracing::debug!("CLI turn failed: {e:#}");
        }
    }
    let _ = pivon_api::desktop::shutdown_for_quit().await;
    Ok(())
}

fn print_banner(
    config: &PivonConfig,
    active_session: &pivon_memory::SessionRecord,
    tool_count: usize,
) {
    println!("\n╔══════════════════════════════════════════════════════════╗");
    println!(
        "║          🌟 Pivon CLI v{} (Rust runtime)         ║",
        env!("CARGO_PKG_VERSION")
    );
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
        format!("{} loaded", tool_count)
    );
    println!("║  Commands: /session, /rag, /index, /tools, /skills,      ║");
    println!("║  /model, /thinking, /system, /trust, /tasks, /batches,   ║");
    println!("║  /memory, /storage, /export, /debuglog, /clear, /safe    ║");
    println!("╚══════════════════════════════════════════════════════════╝\n");
}

async fn handle_cli_command(input: &str, state: &mut CliState) -> Result<bool> {
    if input == "/help" {
        println!("{CLI_HELP}\n");
        return Ok(true);
    }
    Ok(handle_session_command(input, state)?
        || handle_model_and_system_command(input, state).await?
        || handle_tools_and_rag_command(input, state).await?
        || handle_storage_command(input, state)?)
}

fn handle_session_command(input: &str, state: &CliState) -> Result<bool> {
    let cm = state.context_manager;
    if input == "/session" || input == "/sessions" || input == "/session list" {
        let (sessions, active_id) = {
            let mgr = cm
                .lock()
                .map_err(|_| anyhow::anyhow!("context manager lock poisoned"))?;
            (
                mgr.list_sessions()?,
                mgr.active_session_id().unwrap_or_default(),
            )
        };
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
    } else if let Some(title_arg) = input.strip_prefix("/session new") {
        let title = match title_arg.trim() {
            "" => "New Session",
            t => t,
        };
        let new_s = cm
            .lock()
            .map_err(|_| anyhow::anyhow!("context manager lock poisoned"))?
            .create_session(Some(title), None, None)?;
        println!(
            "✨ Created and switched to new session '{}' (ID: {})\n",
            new_s.title, new_s.id
        );
    } else if let Some(id_arg) = input.strip_prefix("/session switch") {
        let id_arg = id_arg.trim();
        if id_arg.is_empty() {
            println!("Usage: /session switch <session_id>\n");
        } else {
            match cm
                .lock()
                .map_err(|_| anyhow::anyhow!("context manager lock poisoned"))?
                .switch_session(id_arg)
            {
                Ok(s) => println!("🔀 Switched to session '{}' (ID: {})\n", s.title, s.id),
                Err(e) => println!("❌ Failed to switch session: {}\n", e),
            }
        }
    } else if let Some(arg) = input.strip_prefix("/session branch") {
        let mgr = cm
            .lock()
            .map_err(|_| anyhow::anyhow!("context manager lock poisoned"))?;
        let leaf = mgr.get_active_leaf();
        let target_msg = match arg.trim() {
            "" => leaf.as_deref().unwrap_or(""),
            a => a,
        };
        if target_msg.is_empty() {
            println!("❌ No active message to branch from. Start a conversation first.\n");
        } else {
            match mgr.branch_from_message(target_msg, Some("Forked Branch")) {
                Ok(s) => println!(
                    "🌿 Forked conversation branch into new session '{}' (ID: {})\n",
                    s.title, s.id
                ),
                Err(e) => println!("❌ Failed to branch conversation: {}\n", e),
            }
        }
    } else if input == "/session tree" {
        let mgr = cm
            .lock()
            .map_err(|_| anyhow::anyhow!("context manager lock poisoned"))?;
        let active_id = mgr.active_session_id().unwrap_or_default();
        println!("\n🌳 Conversation Tree for Session '{}':", active_id);
        match mgr.get_session_tree(&active_id) {
            Ok(nodes) if !nodes.is_empty() => print_session_tree(&nodes, "  "),
            Ok(_) => println!("  (No messages recorded in this session yet)"),
            Err(e) => println!("  ❌ Failed to load tree: {}", e),
        }
        println!();
    } else if input == "/session summary" {
        let mgr = cm
            .lock()
            .map_err(|_| anyhow::anyhow!("context manager lock poisoned"))?;
        let active_id = mgr.active_session_id().unwrap_or_default();
        let summaries = mgr.get_session_summaries(&active_id)?;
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
    } else if input == "/session info" || input == "/status" {
        match cm
            .lock()
            .map_err(|_| anyhow::anyhow!("context manager lock poisoned"))?
            .get_context_stats()
        {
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
                println!("  - Model: {}", state.config.model_file);
                println!(
                    "  - Tools Loaded: {}",
                    state.runtime_coordinator.services().native_tools().len()
                );
                println!("  - Safe Mode: {}\n", state.config.safe_mode);
            }
            Err(e) => println!("❌ Failed to get stats: {}\n", e),
        }
    } else if input == "/clear" {
        let _ = cm
            .lock()
            .map_err(|_| anyhow::anyhow!("context manager lock poisoned"))?
            .create_session(Some("Fresh Conversation"), None, None);
        println!("🧹 Conversation cleared and fresh session started.\n");
    } else if input == "/clear all" || input == "/wipe conversations" {
        if confirm_destructive_action("permanently delete every stored conversation") {
            match pivon_api::export::clear_all_conversations() {
                Ok(_) => {
                    let fresh = cm
                        .lock()
                        .map_err(|_| anyhow::anyhow!("context manager lock poisoned"))?
                        .create_session(Some("Fresh Conversation"), None, None)?;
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
    } else {
        return Ok(false);
    }
    Ok(true)
}

async fn handle_model_and_system_command(input: &str, state: &mut CliState) -> Result<bool> {
    if let Some(args) = input.strip_prefix("/model") {
        let args = args.trim();
        let model_dir = state.config.resolve_path(&state.config.model_path);
        let overview = pivon_api::desktop::status_overview().await;
        let loaded = overview.is_model_loaded;
        if args == "list" || args.is_empty() {
            let mut models = list_model_files(&model_dir);
            println!("\n🧠 Available GGUF models in {}:", model_dir.display());
            if models.is_empty() {
                println!("  (No .gguf model files found)");
            } else {
                models.sort();
                for model in models {
                    let marker = if model == state.config.model_file {
                        " [ACTIVE]"
                    } else {
                        ""
                    };
                    println!("  - {}{}", model, marker);
                }
            }
            println!("  Loaded: {}\n", loaded);
        } else if args == "status" {
            println!(
                "\n🧠 Model: {}\n  File: {}\n  Loaded: {}\n",
                state.config.model_file, state.config.model_file, loaded
            );
        } else if args == "load" {
            if loaded {
                println!("✅ Model is already loaded.\n");
            } else {
                match pivon_api::desktop::load_model().await {
                    Ok(()) => println!("✅ Loaded model '{}'.\n", state.config.model_file),
                    Err(e) => println!("❌ Model load failed: {}\n", e),
                }
            }
        } else if args == "offload" || args == "unload" {
            if !loaded {
                println!("💤 Model is already offloaded.\n");
            } else {
                match pivon_api::desktop::toggle_sleep().await {
                    Ok(_) => println!("💤 Model offloaded.\n"),
                    Err(e) => println!("❌ Model offload failed: {}\n", e),
                }
            }
        } else if let Some(model_file) = args.strip_prefix("select ") {
            let model_file = model_file.trim();
            let valid_name = !model_file.is_empty()
                && model_file.ends_with(".gguf")
                && PathBuf::from(model_file)
                    .file_name()
                    .and_then(|n| n.to_str())
                    == Some(model_file);
            if !valid_name || !model_dir.join(model_file).is_file() {
                println!(
                    "❌ Model must be an existing .gguf file in {}.\n",
                    model_dir.display()
                );
            } else {
                let prev = state.config.clone();
                let mut requested = prev.clone();
                requested.model_file = model_file.to_string();
                if state.explicit_config {
                    save_cli_config(&state.config_path, &requested)?;
                    let _ = pivon_core::process::ProcessRegistry::global()
                        .unload_server()
                        .await;
                    // Apply to the live runtime and cache next. A failure
                    // here must take the same rollback path as a load
                    // failure instead of propagating after the disk save
                    // and server unload have already happened.
                    let apply_result: Result<()> = (|| {
                        pivon_api::chat::update_runtime_config(&requested)?;
                        pivon_api::settings::seed_config(requested.clone())
                    })();
                    let load_result = match apply_result {
                        Ok(()) => pivon_api::desktop::load_model().await,
                        Err(error) => Err(error),
                    };
                    match load_result {
                        Ok(()) => {
                            state.config = requested;
                            println!("✅ Selected and loaded '{}'.\n", state.config.model_file);
                        }
                        Err(e) => {
                            // Best-effort rollback: every step runs even
                            // if an earlier one fails, so disk, runtime,
                            // and cache are each given their chance to
                            // return to the previous config.
                            let mut rollback_errors = Vec::new();
                            if let Err(error) = save_cli_config(&state.config_path, &prev) {
                                rollback_errors.push(format!(
                                    "could not restore the saved config: {error:#}"
                                ));
                            }
                            if let Err(error) =
                                pivon_api::chat::update_runtime_config(&prev)
                            {
                                rollback_errors.push(format!(
                                    "could not restore the runtime config: {error:#}"
                                ));
                            }
                            if let Err(error) =
                                pivon_api::settings::seed_config(prev.clone())
                            {
                                rollback_errors.push(format!(
                                    "could not restore the cached config: {error:#}"
                                ));
                            }
                            let _ = pivon_api::desktop::load_model().await;
                            state.config = prev;
                            if rollback_errors.is_empty() {
                                println!(
                                    "⚠️  Model load failed, rolled back to '{}': {}\n",
                                    state.config.model_file, e
                                );
                            } else {
                                println!(
                                    "⚠️  Model switch failed and rollback was incomplete ({}): {:#}\n",
                                    rollback_errors.join("; "),
                                    e
                                );
                            }
                        }
                    }
                } else {
                    match pivon_api::desktop::switch_model(&prev, &requested).await {
                        Ok(updated) => {
                            state.config = updated;
                            println!("✅ Selected and loaded '{}'.\n", state.config.model_file);
                        }
                        Err(e) => {
                            state.config = prev;
                            println!("⚠️  Model switch failed: {}\n", e);
                        }
                    }
                }
            }
        } else {
            println!("Usage: /model list|status|load|offload|select <file>\n");
        }
    } else if let Some(raw_args) = input.strip_prefix("/thinking") {
        let args = raw_args.trim().to_lowercase();
        const USAGE: &str = "Usage: /thinking on|off|low|medium|deep\n";
        match args.as_str() {
            "low" | "1" => state.config.thinking_level = 1,
            "medium" | "balanced" | "2" => state.config.thinking_level = 2,
            "deep" | "high" | "3" => state.config.thinking_level = 3,
            "on" | "enabled" => state.config.set_thinking_mode(ThinkingMode::On),
            "off" | "disabled" => state.config.set_thinking_mode(ThinkingMode::Off),
            "" => {
                println!(
                    "Thinking: {} (level {}, budgets {:?} tokens)\n{USAGE}",
                    state.config.thinking_mode().label(),
                    state.config.normalized_thinking_level(),
                    state.config.thinking_presets(),
                );
                return Ok(true);
            }
            _ => {
                println!("{USAGE}");
                return Ok(true);
            }
        }
        save_cli_config(&state.config_path, &state.config)?;
        pivon_api::chat::update_runtime_config(&state.config)?;
        println!(
            "✅ Thinking {} (level {}) applied to the live engine.\n",
            state.config.thinking_mode().label(),
            state.config.normalized_thinking_level()
        );
    } else if let Some(raw_args) = input.strip_prefix("/debug") {
        if input == "/debuglog" {
            return Ok(false);
        }
        let args = raw_args.trim();
        if args.is_empty() || args == "status" {
            println!(
                "Debug capture: {}\n",
                if state.config.debug_mode { "ON" } else { "OFF" }
            );
        } else if matches!(args, "on" | "enable" | "off" | "disable") {
            state.config.debug_mode = args == "on" || args == "enable";
            save_cli_config(&state.config_path, &state.config)?;
            pivon_api::chat::update_runtime_config(&state.config)?;
            println!(
                "✅ Debug capture {}. Use /debuglog to export the current session transcript.\n",
                if state.config.debug_mode {
                    "enabled"
                } else {
                    "disabled"
                }
            );
        } else {
            println!("Usage: /debug status|on|off\n");
        }
    } else if let Some(raw_args) = input.strip_prefix("/system") {
        let args = raw_args.trim();
        let overview = pivon_api::desktop::status_overview().await;
        if args == "status" || args.is_empty() {
            println!(
                "\n🖥️  System status:\n  Model loaded: {}\n  Active model: {}\n  Server: {}:{}\n  Autostart: managed by GUI/Windows service\n",
                overview.is_model_loaded, state.config.model_file, state.config.server_host, state.config.server_port
            );
        } else if args == "vram" {
            match live_vram_snapshot() {
                Ok(snap) => println!(
                    "\n🎮 Live VRAM: {} MB used / {} MB total ({} MB free)\n  llama-server: {:?} MB\n  External processes: {:?} MB\n  GPU utilization: {:?}\n",
                    snap.used_mb, snap.total_mb, snap.free_mb, snap.llama_server_used_mb, snap.external_used_mb, snap.gpu_utilization_pct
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
            if overview.is_sleeping {
                println!("💤 Model is already asleep.\n");
            } else {
                match pivon_api::desktop::toggle_sleep().await {
                    Ok(_) => println!("💤 Model offloaded.\n"),
                    Err(e) => println!("❌ Sleep failed: {}\n", e),
                }
            }
        } else if args == "wake" {
            if !overview.is_sleeping {
                println!("✅ Model is already awake.\n");
            } else {
                match pivon_api::desktop::load_model().await {
                    Ok(()) => println!("✅ Model is awake and ready.\n"),
                    Err(e) => println!("❌ Wake failed: {}\n", e),
                }
            }
        } else {
            println!("Usage: /system status|vram|sleep|wake|autostart status|autostart enable [minimized]|autostart disable\n");
        }
    } else if input == "/safe" {
        state.config.safe_mode = !state.config.safe_mode;
        save_cli_config(&state.config_path, &state.config)?;
        pivon_api::chat::update_runtime_config(&state.config)?;
        println!(
            "🛡️  Safe mode: {}. Interactive mutations always require approval.\n",
            state.config.safe_mode
        );
    } else {
        return Ok(false);
    }
    Ok(true)
}

/// Home directory mirroring `dirs::home_dir()` as used by pivon-tools'
/// configured_skill_search_dirs (tools/src/lib.rs), whose derivation the
/// /skills listing replicates: `$HOME` on Unix, `%USERPROFILE%` on
/// Windows. pivon-cli has no `dirs` dependency; adding
/// `dirs.workspace = true` to cli/Cargo.toml would allow calling
/// `dirs::home_dir()` directly.
fn cli_home_dir() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

async fn handle_tools_and_rag_command(input: &str, state: &CliState) -> Result<bool> {
    if input == "/tools" {
        let tools = state.runtime_coordinator.services().native_tools();
        println!("\n🛠️  Registered Native Tools ({}):", tools.len());
        for t in tools {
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
        println!();
    } else if input.starts_with("/skills") {
        // Configured roots derived exactly as pivon-tools'
        // configured_skill_search_dirs (tools/src/lib.rs): home skills first,
        // then the PathPolicy workspace locations; None (no confinement
        // policy) keeps skills.rs's cwd-independent home-only fallback.
        let skill_roots = state.config.effective_path_policy().map(|policy| {
            let root = policy.root().to_path_buf();
            let mut dirs = vec![root.join(".agents").join("skills"), root.join(".skills")];
            if let Some(home) = cli_home_dir() {
                dirs.insert(0, home.join(".agents").join("skills"));
            }
            dirs
        });
        let skills = pivon_tools::skills::refresh_skill_storage(skill_roots.as_deref());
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
    } else if let Some(path_arg) = input.strip_prefix("/index") {
        let target_path = match path_arg.trim() {
            "" => ".",
            p => p,
        };
        println!("📚 Indexing directory '{}'...", target_path);
        match execute_cli_index(target_path).await {
            Ok(out) => println!("\x1b[32m{}\x1b[0m\n", out),
            Err(e) => println!("\x1b[31m❌ Indexing failed: {}\x1b[0m\n", e),
        }
    } else if let Some(query_arg) = input.strip_prefix("/rag") {
        let query_arg = query_arg.trim();
        if query_arg.is_empty() {
            println!("Usage: /rag <search query>\n");
            return Ok(true);
        }
        println!("🔍 Searching RAG index for '{}'...", query_arg);
        match pivon_api::search::search_knowledge_base(query_arg.to_string(), 3).await {
            Ok(results) => {
                let out = if results.is_empty() {
                    "No matching documents found.".to_string()
                } else {
                    results
                        .iter()
                        .map(|r| format!("[{:.2}] {}: {}", r.score, r.doc_path, r.content))
                        .collect::<Vec<_>>()
                        .join("\n\n")
                };
                println!("\x1b[36m{}\x1b[0m\n", out);
                let chunks = rag_injected_chunks(&results);
                if !chunks.is_empty() {
                    let mgr = state
                        .context_manager
                        .lock()
                        .map_err(|_| anyhow::anyhow!("context manager lock poisoned"))?;
                    for chunk in chunks {
                        mgr.inject_knowledge(chunk);
                    }
                    println!("💡 Injected RAG search results into ephemeral working memory for your next prompt.\n");
                }
            }
            Err(e) => println!("\x1b[31m❌ RAG search failed: {}\x1b[0m\n", e),
        }
    } else if let Some(args) = input.strip_prefix("/tasks") {
        let args = args.trim();
        if args.is_empty() || args == "list" {
            match pivon_api::desktop::list_scheduled_tasks(false) {
                Ok(tasks) => {
                    println!("\n⏰ \x1b[1mScheduled Tasks ({}):\x1b[0m", tasks.len());
                    if tasks.is_empty() {
                        println!("  (No scheduled tasks)");
                    } else {
                        for task in tasks {
                            let state_label = match task.state() {
                                pivon_api::desktop::ScheduledTaskState::Enabled => "enabled",
                                pivon_api::desktop::ScheduledTaskState::Paused => "paused",
                                pivon_api::desktop::ScheduledTaskState::Cancelled => "cancelled",
                                pivon_api::desktop::ScheduledTaskState::CancellationRequested => {
                                    "cancelling"
                                }
                                pivon_api::desktop::ScheduledTaskState::Removed => "removed",
                                pivon_api::desktop::ScheduledTaskState::NeedsAttention => {
                                    "needs attention"
                                }
                                pivon_api::desktop::ScheduledTaskState::Completed => "completed",
                                pivon_api::desktop::ScheduledTaskState::Delayed => "delayed",
                            };
                            let next = task
                                .next_run_at()
                                .map(|ts| format!(" | next={ts}"))
                                .unwrap_or_default();
                            println!(
                                "  - \x1b[36m{}\x1b[0m [{}] {} ({}){next} | last={}",
                                task.task.id,
                                state_label,
                                task.task.task_type,
                                task.schedule_label(),
                                task.task.last_status.as_deref().unwrap_or("never"),
                            );
                            println!("    {}", task.task.description);
                        }
                    }
                    println!();
                }
                Err(e) => println!("\x1b[31m❌ Failed to list tasks: {}\x1b[0m\n", e),
            }
        } else if let Some(task_id) = args.strip_prefix("runs ") {
            let task_id = task_id.trim();
            match pivon_api::desktop::list_scheduled_task_runs(task_id) {
                Ok(runs) => {
                    println!("\n📜 \x1b[1mRuns for {} ({}):\x1b[0m", task_id, runs.len());
                    for run in runs {
                        println!(
                            "  - {} | status={} | started={:?} | finished={:?} | error={:?}",
                            run.run_id, run.status, run.started_at, run.finished_at, run.error
                        );
                    }
                    println!();
                }
                Err(e) => println!("\x1b[31m❌ Failed to list task runs: {}\x1b[0m\n", e),
            }
        } else if let Some(task_id) = args.strip_prefix("pause ") {
            match pivon_api::system::set_scheduled_task_enabled(task_id.trim(), false) {
                Ok(true) => println!("⏸️  Paused task '{}'.\n", task_id.trim()),
                Ok(false) => println!("ℹ️  Task '{}' not found.\n", task_id.trim()),
                Err(e) => println!("\x1b[31m❌ Failed to pause task: {}\x1b[0m\n", e),
            }
        } else if let Some(task_id) = args.strip_prefix("resume ") {
            match pivon_api::system::set_scheduled_task_enabled(task_id.trim(), true) {
                Ok(true) => println!("▶️  Resumed task '{}'.\n", task_id.trim()),
                Ok(false) => println!("ℹ️  Task '{}' not found.\n", task_id.trim()),
                Err(e) => println!("\x1b[31m❌ Failed to resume task: {}\x1b[0m\n", e),
            }
        } else if let Some(task_id) = args.strip_prefix("cancel ") {
            match pivon_api::system::cancel_scheduled_task(task_id.trim()) {
                Ok(true) => println!("\x1b[32m✅ Cancelled task '{}'.\x1b[0m\n", task_id.trim()),
                Ok(false) => println!("ℹ️  Task '{}' not found.\n", task_id.trim()),
                Err(e) => println!("\x1b[31m❌ Failed to cancel task: {}\x1b[0m\n", e),
            }
        } else {
            println!("Usage: /tasks [list] | /tasks runs <id> | /tasks pause <id> | /tasks resume <id> | /tasks cancel <id>\n");
        }
    } else if let Some(args) = input.strip_prefix("/batches") {
        let args = args.trim();
        if args.is_empty() || args == "list" {
            match pivon_api::export::list_file_batches(20) {
                Ok(batches) => {
                    println!("\n📦 \x1b[1mFile Batches ({}):\x1b[0m", batches.len());
                    if batches.is_empty() {
                        println!("  (No recorded file batches)");
                    } else {
                        for batch in batches {
                            println!(
                                "  - \x1b[36m{}\x1b[0m [{}] created={}",
                                batch.batch_id, batch.status, batch.created_at
                            );
                        }
                    }
                    println!();
                }
                Err(e) => println!("\x1b[31m❌ Failed to list file batches: {}\x1b[0m\n", e),
            }
        } else if let Some(batch_id) = args.strip_prefix("show ") {
            let batch_id = batch_id.trim();
            match pivon_api::export::get_file_batch(batch_id) {
                Ok(Some((run, steps))) => {
                    let applied = steps.iter().filter(|s| s.status == "applied").count();
                    let remaining = steps.len().saturating_sub(applied);
                    println!(
                        "\n📦 \x1b[1mBatch {}\x1b[0m [{}] ({} completed, {} remaining):",
                        run.batch_id, run.status, applied, remaining
                    );
                    for step in steps {
                        let dst_state =
                            if std::path::Path::new(&step.dst_path).exists() {
                                "dst exists"
                            } else {
                                "dst missing"
                            };
                        let detail = step
                            .error
                            .as_deref()
                            .map(|e| format!(" ({e})"))
                            .unwrap_or_default();
                        println!(
                            "  #{} [{}] {}: {} -> {} [{}]{}",
                            step.step_index,
                            step.status,
                            step.op_kind,
                            step.src_path,
                            step.dst_path,
                            dst_state,
                            detail
                        );
                    }
                    println!();
                }
                Ok(None) => println!("ℹ️  File batch '{}' not found.\n", batch_id),
                Err(e) => println!("\x1b[31m❌ Failed to inspect file batch: {}\x1b[0m\n", e),
            }
        } else if let Some(batch_id) = args.strip_prefix("undo ") {
            let batch_id = batch_id.trim();
            match pivon_api::export::undo_file_batch(batch_id) {
                Ok(report) => print!("{}", format_batches_undo_report(batch_id, &report)),
                Err(e) => println!("\x1b[31m❌ Failed to undo file batch: {}\x1b[0m\n", e),
            }
        } else {
            println!("Usage: /batches [list] | /batches show <id> | /batches undo <id>\n");
        }
    } else if input == "/memory" || input.starts_with("/memory ") {
        let args = input.strip_prefix("/memory").unwrap_or("").trim();
        let (command, payload) = args
            .split_once(' ')
            .map(|(c, p)| (c, p.trim()))
            .unwrap_or((args, ""));
        if command == "list" {
            let filter: Result<MemoryFilter> = if payload.is_empty() {
                Ok(MemoryFilter::default())
            } else {
                serde_json::from_str::<MemoryFilter>(payload).map_err(Into::into)
            };
            match filter.and_then(pivon_api::memory::list_memories) {
                Ok(memories) => match serde_json::to_string_pretty(&memories) {
                    Ok(json) => println!("\n{json}\n"),
                    Err(error) => println!("❌ Failed to serialize memories: {error}\n"),
                },
                Err(error) => println!("❌ Failed to list memories: {error}\n"),
            }
            return Ok(true);
        }
        if command == "rebuild" {
            let session_id = (!payload.is_empty()).then(|| payload.to_string());
            match pivon_api::memory::rebuild_episodic_index(session_id) {
                Ok(count) => println!("✅ Rebuilt episodic index ({count} turns).\n"),
                Err(error) => println!("\x1b[31m❌ Episodic rebuild failed: {error}\x1b[0m\n"),
            }
            return Ok(true);
        }
        let operation = match command {
            "remember" => Some(("remember", "Failed to remember memory")),
            "update" => Some(("update", "Failed to update memory")),
            "forget" => Some(("forget", "Failed to forget memory")),
            _ => None,
        };
        let Some((action, failure_message)) = operation else {
            println!(
                "Usage: /memory list [filter JSON] | /memory rebuild [session_id] | /memory remember <JSON> | /memory update <JSON> | /memory forget <JSON>\n\
                 Mutations require an explicit scope. Example: /memory remember {{\"key\":\"style\",\"text\":\"Use concise answers\",\"scope\":{{\"kind\":\"global\"}}}}\n"
            );
            return Ok(true);
        };
        if payload.is_empty() {
            println!("{failure_message}: JSON arguments are required.\n");
            return Ok(true);
        }
        let tool_args = serde_json::from_str::<Value>(payload)
            .map_err(anyhow::Error::from)
            .and_then(|args| cli_memory_action_args(action, args));
        let memory_tool = pivon_tools::MemoryTool::new(state.metadata_store.clone())
            .with_default_project_root(
                state
                    .config
                    .resolve_project_folder()
                    .to_string_lossy()
                    .into_owned(),
            );
        match tool_args {
            Ok(tool_args) => match memory_tool.execute(tool_args).await {
                Ok(output) => println!("\n{}\n", output),
                Err(error) => println!("\x1b[31m❌ {}: {}\x1b[0m\n", failure_message, error),
            },
            Err(error) => println!(
                "\x1b[31m❌ {}: provide valid JSON arguments ({})\x1b[0m\n",
                failure_message, error
            ),
        }
    } else {
        return Ok(false);
    }
    Ok(true)
}

fn handle_storage_command(input: &str, state: &CliState) -> Result<bool> {
    if let Some(args) = input.strip_prefix("/trust") {
        let args = args.trim();
        let store = pivon_memory::TrustStore::from_metadata_store(&state.metadata_store)?;
        if args.is_empty() || args == "list" || args.starts_with("list ") {
            let search = args
                .strip_prefix("list ")
                .map(str::trim)
                .filter(|s| !s.is_empty());
            println!("\n🌐 \x1b[1mTop Trusted Domains:\x1b[0m");
            for d in store.list_domains(15, 0, search)? {
                println!(
                    "  - \x1b[36m{:<26}\x1b[0m [{:<13}] \x1b[32m{:.1}/10\x1b[0m ({} ratings)",
                    d.domain, d.tier, d.trust_score, d.total_ratings
                );
            }
            println!();
        } else if let Some(rest) = args.strip_prefix("set ") {
            let parts: Vec<&str> = rest.split_whitespace().collect();
            if let (Some(domain), Some(Ok(score))) =
                (parts.first(), parts.get(1).map(|s| s.parse::<f64>()))
            {
                let record = store.set_domain_trust(domain, score, None)?;
                println!(
                    "✅ Updated trust for \x1b[36m{}\x1b[0m to \x1b[32m{:.1}/10\x1b[0m ({})\n",
                    record.domain, record.trust_score, record.tier
                );
            } else {
                println!("Usage: /trust set <domain> <1.0-10.0>\n");
            }
        } else if let Some(domain) = args.strip_prefix("delete ") {
            let domain = domain.trim();
            if domain.is_empty() {
                println!("Usage: /trust delete <domain>\n");
            } else if confirm_destructive_action(&format!("delete trust data for '{}' ", domain)) {
                match store.delete_domain(domain) {
                    Ok(true) => println!("✅ Deleted trust domain '{}'.\n", domain),
                    Ok(false) => println!("ℹ️  Trust domain '{}' was not stored.\n", domain),
                    Err(e) => println!("❌ Trust deletion failed: {}\n", e),
                }
            } else {
                println!("🛡️  Trust deletion cancelled.\n");
            }
        } else if args == "reset" {
            if confirm_destructive_action(
                "reset trust ranking scores to the curated defaults while domain preferences stay unchanged",
            ) {
                match state.metadata_store.reset_trust_scores_to_curated() {
                    Ok(count) => println!(
                        "✅ Restored {} curated trust domains (ranking scores reset; domain preferences unchanged).\n",
                        count
                    ),
                    Err(e) => println!("❌ Trust reset failed: {}\n", e),
                }
            } else {
                println!("🛡️  Trust reset cancelled.\n");
            }
        } else {
            println!("Usage: /trust list [search] | /trust set <domain> <1-10> | /trust delete <domain> | /trust reset\n");
        }
    } else if let Some(args) = input.strip_prefix("/export") {
        let active_id = state
            .context_manager
            .lock()
            .map_err(|_| anyhow::anyhow!("context manager lock poisoned"))?
            .active_session_id()
            .unwrap_or_default();
        let desktop = pivon_api::export::resolve_desktop_dir();
        if args.trim() == "json" {
            let out_path = desktop.join(format!("pivon_session_{}.json", active_id));
            match state
                .metadata_store
                .export_session_json(&active_id)
                .and_then(|s| {
                    std::fs::write(&out_path, &s).with_context(|| {
                        format!("failed to write session JSON to {}", out_path.display())
                    })
                }) {
                Ok(()) => println!(
                    "📁 Exported session JSON to: \x1b[32m{}\x1b[0m\n",
                    out_path.display()
                ),
                Err(e) => println!("\x1b[31m❌ Export failed: {e:#}\x1b[0m\n"),
            }
        } else {
            let out_path = desktop.join(format!("pivon_session_{}.md", active_id));
            match state
                .metadata_store
                .export_session_markdown(&active_id)
                .and_then(|s| {
                    std::fs::write(&out_path, &s).with_context(|| {
                        format!("failed to write session Markdown to {}", out_path.display())
                    })
                }) {
                Ok(()) => println!(
                    "📄 Exported session Markdown to: \x1b[32m{}\x1b[0m\n",
                    out_path.display()
                ),
                Err(e) => println!("\x1b[31m❌ Export failed: {e:#}\x1b[0m\n"),
            }
        }
    } else if input == "/debuglog" {
        let active_id = state
            .context_manager
            .lock()
            .map_err(|_| anyhow::anyhow!("context manager lock poisoned"))?
            .active_session_id()
            .unwrap_or_default();
        match pivon_api::desktop::export_session_debug_log(&active_id, None) {
            Ok(out_path) => println!(
                "🪵 Exported complete debug log to Desktop: \x1b[32m{}\x1b[0m\n",
                out_path
            ),
            Err(e) => println!("\x1b[31m❌ Debug log export failed: {e:#}\x1b[0m\n"),
        }
    } else if input == "/storage" {
        match pivon_api::export::get_storage_stats() {
            Ok(stats) => {
                println!("\n💾 \x1b[1mPivon Database & Storage Statistics:\x1b[0m");
                println!("  - Sessions:          {}", stats.session_count);
                println!("  - Messages:          {}", stats.message_count);
                println!("  - Summaries:         {}", stats.summary_count);
                println!("  - Indexed Documents: {}", stats.document_count);
                println!("  - Indexed Chunks:    {}", stats.chunk_count);
                println!("  - Trust Domains:     {}", stats.trust_domain_count);
                println!("  - Scheduled Tasks:   {}", stats.scheduled_task_count);
                println!(
                    "  - SQLite DB Size:    {:.2} KB\n",
                    stats.database_size_bytes as f64 / 1024.0
                );
            }
            Err(e) => println!("\x1b[31m❌ Failed to query storage stats: {}\x1b[0m\n", e),
        }
    } else if input == "/wipe vectors" || input == "/vectors wipe" {
        if !confirm_destructive_action("delete all persisted RAG vector indexes") {
            println!("🛡️  Vector-cache wipe cancelled.\n");
        } else {
            match pivon_api::export::wipe_vector_cache() {
                Ok(deleted) => println!("🧹 Deleted {} vector index file(s).\n", deleted),
                Err(e) => println!("\x1b[31m❌ Vector wipe failed: {e:#}\x1b[0m\n"),
            }
        }
    } else {
        return Ok(false);
    }
    Ok(true)
}
