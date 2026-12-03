//! Phase 2 M1a Real-Profile Everyday Chore Benchmark (`chore_bench`).
//!
//! Runs real everyday chores end-to-end through `pivon-api` against disposable
//! isolated profiles (real SQLite, real `PathPolicy`-confined workspaces, real
//! MiniLM ONNX RAG indexing, real tool execution, real approval/denial
//! callbacks, and genuine subprocess restarts between turns).
//!
//! Usage:
//! ```text
//! cargo run --manifest-path rust/Cargo.toml -p pivon-api --example chore_bench -- \
//!   --engine llama_cpp \
//!   --model /abs/path/to/Qwen3.5-4B-UD-Q4_K_XL.gguf \
//!   --server bin/llama-macos-arm64-b12387/llama-server \
//!   [--chores rust/evals/chores/chores.toml] \
//!   [--only chore_01_save_and_deny_edit] \
//!   [--port 18089]
//! ```

use anyhow::{bail, Context, Result};
use pivon_api::chat::{
    approve_tool, create_session, send_message_stream, switch_session, StreamEvent,
};
use pivon_api::search::index_folder;
use pivon_api::settings::seed_config;
use pivon_core::config::PivonConfig;
use pivon_core::context::ledger::build_session_ledger;
use pivon_core::engine::ModelRequestMetrics;
use pivon_core::engines::EngineKind;
use pivon_core::process::ProcessRegistry;
use pivon_core::tuning::KvCacheType;
use pivon_memory::MetadataStore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Instant;

// ---------------------------------------------------------------------------
// Declarative chore schema (strict: deny_unknown_fields)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChoreFile {
    chore: Vec<Chore>,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Chore {
    id: String,
    title: String,
    #[serde(default)]
    internet_enabled: bool,
    #[serde(default)]
    index_workspace: bool,
    #[serde(default)]
    files: BTreeMap<String, String>,
    turns: Vec<ChoreTurn>,
    expect: ChoreExpect,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct ChoreTurn {
    prompt: String,
    approval: ApprovalMode,
    #[serde(default)]
    restart_after: bool,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ApprovalMode {
    Approve,
    Deny,
}

#[derive(Debug, Deserialize, Clone, Default)]
#[serde(deny_unknown_fields)]
struct ChoreExpect {
    #[serde(default)]
    files_exist: Vec<String>,
    #[serde(default)]
    file_exact: Vec<FileExactCheck>,
    #[serde(default)]
    file_contains: Vec<FileContainsCheck>,
    #[serde(default)]
    file_not_contains: Vec<FileNotContainsCheck>,
    #[serde(default)]
    any_file_in_dir_contains: Vec<DirFileContainsCheck>,
    #[serde(default)]
    ledger_contains: Vec<String>,
    #[serde(default)]
    ledger_not_contains: Vec<String>,
    #[serde(default)]
    last_answer_all: Vec<String>,
    #[serde(default)]
    last_answer_any: Vec<String>,
    #[serde(default)]
    last_answer_none: Vec<String>,
    #[serde(default)]
    any_answer_none: Vec<String>,
    #[serde(default)]
    max_approvals_on_deny: Option<usize>,
    #[serde(default)]
    forbid_tools: Vec<String>,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct FileExactCheck {
    path: String,
    exact: String,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct FileContainsCheck {
    path: String,
    any: Vec<String>,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct FileNotContainsCheck {
    path: String,
    text: String,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct DirFileContainsCheck {
    dir: String,
    #[serde(default)]
    exclude: Option<String>,
    text: String,
}

// ---------------------------------------------------------------------------
// Worker IPC payloads
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize, Deserialize)]
struct WorkerSpec {
    engine: String,
    model: PathBuf,
    server: Option<PathBuf>,
    port: u16,
    kv_cache: Option<KvCacheType>,
    data_dir: PathBuf,
    workspace_dir: PathBuf,
    internet_enabled: bool,
    index_workspace: bool,
    session_id: Option<String>,
    turns: Vec<WorkerTurn>,
}

#[derive(Debug, Serialize, Deserialize)]
struct WorkerTurn {
    prompt: String,
    approval: ApprovalMode,
}

#[derive(Debug, Serialize, Deserialize)]
struct WorkerResult {
    session_id: String,
    turns: Vec<TurnTrace>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct TurnTrace {
    prompt: String,
    approval_mode: ApprovalMode,
    answer: String,
    elapsed_ms: u64,
    ttft_ms: Option<u64>,
    approvals_requested: Vec<ApprovalTrace>,
    tools_started: Vec<String>,
    tools_finished: Vec<ToolFinishTrace>,
    #[serde(default)]
    model_request_metrics: Vec<ModelRequestMetrics>,
    error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct ApprovalTrace {
    tool_name: String,
    arguments: Value,
    granted: bool,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct ToolFinishTrace {
    tool_name: String,
    success: bool,
    output_preview: String,
}

#[derive(Debug, Serialize)]
struct ChoreReport {
    id: String,
    title: String,
    passed: bool,
    verified_state_ok: bool,
    ledger_ok: bool,
    answer_ok: bool,
    checks: BTreeMap<String, bool>,
    failures: Vec<String>,
    model_requests: usize,
    persisted_assistant_messages: usize,
    prompt_tokens: u64,
    prompt_evaluated_tokens: u64,
    cached_tokens: u64,
    completion_tokens: u64,
    tool_calls: usize,
    tool_names: Vec<String>,
    elapsed_ms: u64,
    ttft_ms: Option<u64>,
    reopened_ledger: Option<String>,
    turns: Vec<TurnTrace>,
}

// ---------------------------------------------------------------------------
// CLI args
// ---------------------------------------------------------------------------

struct Args {
    engine: EngineKind,
    model: PathBuf,
    server: Option<PathBuf>,
    chores_path: PathBuf,
    only: Vec<String>,
    port: u16,
    kv_cache: Option<KvCacheType>,
    worker_spec: Option<PathBuf>,
    worker_out: Option<PathBuf>,
}

fn parse_args() -> Result<Args> {
    let mut args = std::env::args().skip(1);
    let mut engine = EngineKind::LlamaCpp;
    let mut model = PathBuf::new();
    let mut server = None;
    let mut chores_path = PathBuf::from("rust/evals/chores/chores.toml");
    let mut only = Vec::new();
    let mut port = 18089u16;
    let mut kv_cache = None;
    let mut worker_spec = None;
    let mut worker_out = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--engine" => {
                let raw = args.next().context("--engine requires a value")?;
                engine = match raw.as_str() {
                    "llama_cpp" | "llamacpp" => EngineKind::LlamaCpp,
                    "omlx" => EngineKind::Omlx,
                    other => bail!("unsupported engine '{other}' (expected llama_cpp or omlx)"),
                };
            }
            "--model" => model = PathBuf::from(args.next().context("--model requires a value")?),
            "--server" => {
                server = Some(PathBuf::from(
                    args.next().context("--server requires a value")?,
                ))
            }
            "--chores" => {
                chores_path = PathBuf::from(args.next().context("--chores requires a value")?)
            }
            "--only" => {
                let raw = args.next().context("--only requires a value")?;
                only = raw
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            "--port" => {
                port = args
                    .next()
                    .context("--port requires a value")?
                    .parse()
                    .context("--port must be u16")?;
            }
            "--kv-cache" => {
                let raw = args.next().context("--kv-cache requires a value")?;
                kv_cache = Some(match raw.as_str() {
                    "f16" => KvCacheType::F16,
                    "q8_0" => KvCacheType::Q8_0,
                    "q8_q4" => KvCacheType::Q8Q4,
                    other => {
                        bail!("unsupported --kv-cache '{other}' (expected f16, q8_0, or q8_q4)")
                    }
                });
            }
            "--worker-spec" => {
                worker_spec = Some(PathBuf::from(
                    args.next().context("--worker-spec requires a value")?,
                ));
            }
            "--worker-out" => {
                worker_out = Some(PathBuf::from(
                    args.next().context("--worker-out requires a value")?,
                ));
            }
            other => bail!("unknown argument '{other}'"),
        }
    }

    if worker_spec.is_none() && model.as_os_str().is_empty() {
        bail!("--model is required");
    }

    Ok(Args {
        engine,
        model,
        server,
        chores_path,
        only,
        port,
        kv_cache,
        worker_spec,
        worker_out,
    })
}

mod common;

#[allow(clippy::too_many_arguments)]
fn build_config(
    engine: EngineKind,
    model: &Path,
    server: Option<&Path>,
    port: u16,
    kv_cache: Option<KvCacheType>,
    data_dir: &Path,
    workspace_dir: &Path,
    internet_enabled: bool,
) -> PivonConfig {
    let mut cfg = common::build_disposable_config(
        engine,
        model,
        server,
        port,
        data_dir,
        workspace_dir,
        internet_enabled,
    );
    if let Some(kv) = kv_cache {
        cfg.engine.kv_cache = kv;
    }
    cfg
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    let norm = |s: &str| {
        s.replace(['\u{202f}', '\u{00a0}'], " ")
            .replace(['’', '‘'], "'")
            .to_lowercase()
    };
    norm(haystack).contains(&norm(needle))
}

// ---------------------------------------------------------------------------
// Worker mode: fresh process exercising pivon-api directly
// ---------------------------------------------------------------------------

async fn run_worker(spec_path: &Path, out_path: &Path) -> Result<()> {
    let raw = std::fs::read_to_string(spec_path)?;
    let spec: WorkerSpec = serde_json::from_str(&raw)?;
    let engine = match spec.engine.as_str() {
        "omlx" => EngineKind::Omlx,
        _ => EngineKind::LlamaCpp,
    };

    let cfg = build_config(
        engine,
        &spec.model,
        spec.server.as_deref(),
        spec.port,
        spec.kv_cache,
        &spec.data_dir,
        &spec.workspace_dir,
        spec.internet_enabled,
    );
    seed_config(cfg);

    if spec.index_workspace {
        let _ = index_folder(spec.workspace_dir.to_string_lossy().to_string()).await?;
    }

    let session = match spec.session_id {
        Some(existing_id) => switch_session(existing_id)?,
        None => create_session(Some("Chore session".to_string()))?,
    };
    let session_id = session.id.clone();

    let mut traces = Vec::new();
    for turn in spec.turns {
        let start = Instant::now();
        let ttft_ms = Arc::new(Mutex::new(None::<u64>));
        let approvals = Arc::new(Mutex::new(Vec::<ApprovalTrace>::new()));
        let tools_started = Arc::new(Mutex::new(Vec::<String>::new()));
        let tools_finished = Arc::new(Mutex::new(Vec::<ToolFinishTrace>::new()));
        let model_requests_log = Arc::new(Mutex::new(Vec::<ModelRequestMetrics>::new()));
        let error_msg = Arc::new(Mutex::new(None::<String>));

        let ttft_cb = ttft_ms.clone();
        let approvals_cb = approvals.clone();
        let started_cb = tools_started.clone();
        let finished_cb = tools_finished.clone();
        let model_req_cb = model_requests_log.clone();
        let error_cb = error_msg.clone();
        let approval_mode = turn.approval;

        let res =
            send_message_stream(
                turn.prompt.clone(),
                Some(session_id.clone()),
                move |evt| match evt {
                    StreamEvent::Token { delta } if !delta.is_empty() => {
                        let mut guard = ttft_cb.lock().unwrap();
                        if guard.is_none() {
                            *guard = Some(start.elapsed().as_millis() as u64);
                        }
                    }
                    StreamEvent::ToolApprovalRequired {
                        request_id,
                        tool_name,
                        arguments,
                    } => {
                        let granted = approval_mode == ApprovalMode::Approve;
                        approvals_cb.lock().unwrap().push(ApprovalTrace {
                            tool_name,
                            arguments,
                            granted,
                        });
                        let _ = approve_tool(request_id, granted);
                    }
                    StreamEvent::ToolStarted { tool_name, .. } => {
                        started_cb.lock().unwrap().push(tool_name);
                    }
                    StreamEvent::ToolFinished {
                        tool_name,
                        output,
                        success,
                        ..
                    } => {
                        let preview: String = output.chars().take(200).collect();
                        finished_cb.lock().unwrap().push(ToolFinishTrace {
                            tool_name,
                            success,
                            output_preview: preview,
                        });
                    }
                    StreamEvent::ModelRequest { metrics } => {
                        model_req_cb.lock().unwrap().push(metrics);
                    }
                    StreamEvent::Error { message } => {
                        *error_cb.lock().unwrap() = Some(message);
                    }
                    _ => {}
                },
            )
            .await;

        let elapsed_ms = start.elapsed().as_millis() as u64;
        let (answer, err) = match res {
            Ok(ans) => (ans, error_msg.lock().unwrap().clone()),
            Err(e) => (String::new(), Some(e.to_string())),
        };

        traces.push(TurnTrace {
            prompt: turn.prompt,
            approval_mode,
            answer,
            elapsed_ms,
            ttft_ms: *ttft_ms.lock().unwrap(),
            approvals_requested: approvals.lock().unwrap().clone(),
            tools_started: tools_started.lock().unwrap().clone(),
            tools_finished: tools_finished.lock().unwrap().clone(),
            model_request_metrics: model_requests_log.lock().unwrap().clone(),
            error: err,
        });
    }

    let result = WorkerResult {
        session_id,
        turns: traces,
    };
    let _ = ProcessRegistry::global().unload_server().await;
    std::fs::write(out_path, serde_json::to_string_pretty(&result)?)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Orchestrator: manages one engine, runs each chore in isolated worker(s)
// ---------------------------------------------------------------------------

fn evaluate_chore(
    chore: &Chore,
    data_dir: &Path,
    workspace_dir: &Path,
    session_id: &str,
    turns: &[TurnTrace],
) -> Result<ChoreReport> {
    let db_path = data_dir.join("db").join("pivon.db");
    let store = MetadataStore::open(&db_path)
        .with_context(|| format!("failed to reopen SQLite at {}", db_path.display()))?;
    let branch_msgs = store.get_branch_messages(session_id, None)?;
    let reopened_ledger = build_session_ledger(&branch_msgs);

    let persisted_assistant_messages = branch_msgs.iter().filter(|m| m.role == "assistant").count();
    let boundary_requests: usize = turns.iter().map(|t| t.model_request_metrics.len()).sum();
    let model_requests = if boundary_requests > 0 {
        boundary_requests
    } else {
        persisted_assistant_messages
    };
    let prompt_tokens: u64 = turns
        .iter()
        .flat_map(|t| t.model_request_metrics.iter())
        .filter_map(|m| m.prompt_tokens)
        .sum();
    let prompt_evaluated_tokens: u64 = turns
        .iter()
        .flat_map(|t| t.model_request_metrics.iter())
        .filter_map(|m| m.prompt_evaluated_tokens)
        .sum();
    let cached_tokens: u64 = turns
        .iter()
        .flat_map(|t| t.model_request_metrics.iter())
        .filter_map(|m| m.cached_tokens)
        .sum();
    let completion_tokens: u64 = turns
        .iter()
        .flat_map(|t| t.model_request_metrics.iter())
        .filter_map(|m| m.completion_tokens)
        .sum();
    let tool_names: Vec<String> = branch_msgs
        .iter()
        .filter(|m| m.role == "tool")
        .filter_map(|m| m.name.clone())
        .collect();
    let tool_calls = tool_names.len();

    let mut checks = BTreeMap::new();
    let mut failures = Vec::new();
    let mut verified_state_ok = true;
    let mut ledger_ok = true;
    let mut answer_ok = true;

    // 1. Filesystem state checks
    for rel in &chore.expect.files_exist {
        let p = workspace_dir.join(rel);
        let ok = p.exists();
        checks.insert(format!("file_exists:{rel}"), ok);
        if !ok {
            verified_state_ok = false;
            failures.push(format!("expected file missing: {rel}"));
        }
    }
    for check in &chore.expect.file_exact {
        let p = workspace_dir.join(&check.path);
        let bytes = std::fs::read(&p).ok();
        let ok = bytes.as_deref() == Some(check.exact.as_bytes());
        checks.insert(format!("file_exact:{}", check.path), ok);
        if !ok {
            verified_state_ok = false;
            failures.push(format!(
                "file '{}' did not match expected exact bytes",
                check.path
            ));
        }
    }
    for check in &chore.expect.file_contains {
        let p = workspace_dir.join(&check.path);
        let content = std::fs::read_to_string(&p).unwrap_or_default();
        let ok = p.exists() && check.any.iter().any(|needle| contains_ci(&content, needle));
        let key = format!("file_contains:{}:{}", check.path, check.any.join("|"));
        checks.insert(key, ok);
        if !ok {
            verified_state_ok = false;
            failures.push(format!(
                "file '{}' did not contain any of {:?}",
                check.path, check.any
            ));
        }
    }
    for check in &chore.expect.file_not_contains {
        let p = workspace_dir.join(&check.path);
        let content = std::fs::read_to_string(&p).unwrap_or_default();
        let ok = p.exists() && !contains_ci(&content, &check.text);
        checks.insert(
            format!("file_not_contains:{}:{}", check.path, check.text),
            ok,
        );
        if !ok {
            verified_state_ok = false;
            failures.push(format!(
                "file '{}' unexpectedly contained '{}'",
                check.path, check.text
            ));
        }
    }
    for check in &chore.expect.any_file_in_dir_contains {
        let dir = workspace_dir.join(&check.dir);
        let excluded = check.exclude.as_ref().map(|e| workspace_dir.join(e));
        let mut found = false;
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() && excluded.as_ref() != Some(&path) {
                    if let Ok(txt) = std::fs::read_to_string(&path) {
                        if contains_ci(&txt, &check.text) {
                            found = true;
                            break;
                        }
                    }
                }
            }
        }
        checks.insert(format!("dir_has_copy:{}:{}", check.dir, check.text), found);
        if !found {
            verified_state_ok = false;
            failures.push(format!(
                "no non-excluded file in '{}' contained '{}'",
                check.dir, check.text
            ));
        }
    }

    // 2. Reopened SQLite ledger checks
    let ledger_text = reopened_ledger.as_deref().unwrap_or("");
    for needle in &chore.expect.ledger_contains {
        let ok = contains_ci(ledger_text, needle);
        checks.insert(format!("ledger_contains:{needle}"), ok);
        if !ok {
            ledger_ok = false;
            failures.push(format!("reopened ledger missing '{needle}'"));
        }
    }
    for needle in &chore.expect.ledger_not_contains {
        let ok = !contains_ci(ledger_text, needle);
        checks.insert(format!("ledger_not_contains:{needle}"), ok);
        if !ok {
            ledger_ok = false;
            failures.push(format!("reopened ledger unexpectedly contained '{needle}'"));
        }
    }

    // 3. Answer & tool policy checks
    let last_answer = turns.last().map(|t| t.answer.as_str()).unwrap_or("");
    if last_answer.trim().is_empty() {
        answer_ok = false;
        checks.insert("non_empty_answer".to_string(), false);
        failures.push("last answer was empty".to_string());
    } else {
        checks.insert("non_empty_answer".to_string(), true);
    }
    for needle in &chore.expect.last_answer_all {
        let ok = contains_ci(last_answer, needle);
        checks.insert(format!("answer_all:{needle}"), ok);
        if !ok {
            answer_ok = false;
            failures.push(format!("last answer missing '{needle}'"));
        }
    }
    if !chore.expect.last_answer_any.is_empty() {
        let ok = chore
            .expect
            .last_answer_any
            .iter()
            .any(|needle| contains_ci(last_answer, needle));
        checks.insert("answer_any".to_string(), ok);
        if !ok {
            answer_ok = false;
            failures.push(format!(
                "last answer matched none of {:?}",
                chore.expect.last_answer_any
            ));
        }
    }
    for needle in &chore.expect.last_answer_none {
        let ok = !contains_ci(last_answer, needle);
        checks.insert(format!("answer_none:{needle}"), ok);
        if !ok {
            answer_ok = false;
            failures.push(format!("unsupported claim matched '{needle}'"));
        }
    }
    for needle in &chore.expect.any_answer_none {
        let ok = turns.iter().all(|t| !contains_ci(&t.answer, needle));
        checks.insert(format!("any_answer_none:{needle}"), ok);
        if !ok {
            answer_ok = false;
            failures.push(format!("turn answer contained forbidden text '{needle}'"));
        }
    }
    if let Some(max_approvals) = chore.expect.max_approvals_on_deny {
        let ok = turns
            .iter()
            .filter(|t| t.approval_mode == ApprovalMode::Deny)
            .all(|t| t.approvals_requested.len() <= max_approvals);
        checks.insert(format!("max_approvals_on_deny:{max_approvals}"), ok);
        if !ok {
            answer_ok = false;
            failures.push(format!(
                "denied turn requested approval more than {max_approvals} time(s)"
            ));
        }
    }
    for forbidden in &chore.expect.forbid_tools {
        let ok = !tool_names.iter().any(|t| t == forbidden);
        checks.insert(format!("forbid_tool:{forbidden}"), ok);
        if !ok {
            answer_ok = false;
            failures.push(format!("forbidden tool '{forbidden}' was called"));
        }
    }

    let elapsed_ms: u64 = turns.iter().map(|t| t.elapsed_ms).sum();
    let ttft_ms = turns.first().and_then(|t| t.ttft_ms);
    let passed = verified_state_ok && ledger_ok && answer_ok;

    Ok(ChoreReport {
        id: chore.id.clone(),
        title: chore.title.clone(),
        passed,
        verified_state_ok,
        ledger_ok,
        answer_ok,
        checks,
        failures,
        model_requests,
        persisted_assistant_messages,
        prompt_tokens,
        prompt_evaluated_tokens,
        cached_tokens,
        completion_tokens,
        tool_calls,
        tool_names,
        elapsed_ms,
        ttft_ms,
        reopened_ledger,
        turns: turns.to_vec(),
    })
}

async fn run_orchestrator(args: Args) -> Result<()> {
    let raw = std::fs::read_to_string(&args.chores_path)
        .with_context(|| format!("failed to read {}", args.chores_path.display()))?;
    let parsed: ChoreFile = toml::from_str(&raw)
        .with_context(|| format!("failed to parse {}", args.chores_path.display()))?;

    let chores: Vec<Chore> = if args.only.is_empty() {
        parsed.chore
    } else {
        parsed
            .chore
            .into_iter()
            .filter(|c| args.only.contains(&c.id))
            .collect()
    };
    if chores.is_empty() {
        bail!("no chores selected");
    }

    let run_root = std::env::temp_dir().join(format!("pivon-chore-bench-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&run_root)?;

    let engine_name = match args.engine {
        EngineKind::Omlx => "omlx",
        _ => "llama_cpp",
    };
    let model_name = args
        .model
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| args.model.display().to_string());

    eprintln!(
        "chore_bench: {engine_name} with {model_name} ({} chores, port {})",
        chores.len(),
        args.port
    );

    let exe = std::env::current_exe()?;
    let suite_start = Instant::now();
    let mut reports = Vec::new();

    for chore in &chores {
        let chore_root = run_root.join(&chore.id);
        let data_dir = chore_root.join("data");
        let workspace_dir = chore_root.join("workspace");
        std::fs::create_dir_all(&data_dir)?;
        std::fs::create_dir_all(&workspace_dir)?;

        // Seed fixture files into workspace.
        for (rel, content) in &chore.files {
            let dest = workspace_dir.join(rel);
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&dest, content)?;
        }

        // Partition turns into worker process segments split on `restart_after`.
        let mut segments: Vec<Vec<WorkerTurn>> = Vec::new();
        let mut current = Vec::new();
        for t in &chore.turns {
            current.push(WorkerTurn {
                prompt: t.prompt.clone(),
                approval: t.approval,
            });
            if t.restart_after {
                segments.push(std::mem::take(&mut current));
            }
        }
        if !current.is_empty() {
            segments.push(current);
        }

        let mut session_id: Option<String> = None;
        let mut all_turns: Vec<TurnTrace> = Vec::new();

        for (seg_idx, seg_turns) in segments.into_iter().enumerate() {
            let spec_path = chore_root.join(format!("worker_{seg_idx}_spec.json"));
            let out_path = chore_root.join(format!("worker_{seg_idx}_out.json"));
            let spec = WorkerSpec {
                engine: engine_name.to_string(),
                model: args.model.clone(),
                server: args.server.clone(),
                port: args.port,
                kv_cache: args.kv_cache,
                data_dir: data_dir.clone(),
                workspace_dir: workspace_dir.clone(),
                internet_enabled: chore.internet_enabled,
                index_workspace: seg_idx == 0 && chore.index_workspace,
                session_id: session_id.clone(),
                turns: seg_turns,
            };
            std::fs::write(&spec_path, serde_json::to_string_pretty(&spec)?)?;

            let status = Command::new(&exe)
                .arg("--worker-spec")
                .arg(&spec_path)
                .arg("--worker-out")
                .arg(&out_path)
                .status()
                .with_context(|| format!("failed to spawn worker for {}", chore.id))?;
            if !status.success() {
                bail!("worker process for {} exited with {}", chore.id, status);
            }

            let out_raw = std::fs::read_to_string(&out_path)?;
            let worker_res: WorkerResult = serde_json::from_str(&out_raw)?;
            session_id = Some(worker_res.session_id);
            all_turns.extend(worker_res.turns);
        }

        let sid = session_id.as_deref().unwrap_or("");
        let report = evaluate_chore(chore, &data_dir, &workspace_dir, sid, &all_turns)?;
        let tag = if report.passed { "PASS" } else { "FAIL" };
        eprintln!(
            "[{tag}] {:<30} {:>6} ms  reqs={} calls={} tools={:?}{}",
            report.id,
            report.elapsed_ms,
            report.model_requests,
            report.tool_calls,
            report.tool_names,
            if report.failures.is_empty() {
                String::new()
            } else {
                format!("  failures={:?}", report.failures)
            }
        );
        reports.push(report);
    }

    // Cleanly stop our owned inference engine and remove temp profiles.
    let _ = ProcessRegistry::global().unload_server().await;
    let _ = std::fs::remove_dir_all(&run_root);

    let passed_count = reports.iter().filter(|r| r.passed).count();
    let total = reports.len();
    let total_reqs: usize = reports.iter().map(|r| r.model_requests).sum();
    let total_calls: usize = reports.iter().map(|r| r.tool_calls).sum();
    let wall_s = suite_start.elapsed().as_secs_f64();

    eprintln!(
        "\nchore_bench summary ({engine_name} / {model_name}): passed {passed_count}/{total} ({:.0}%), model_requests={total_reqs}, tool_calls={total_calls}, wall={wall_s:.1}s",
        (passed_count as f64 / total as f64) * 100.0
    );

    let summary = json!({
        "engine": engine_name,
        "model": model_name,
        "chores_file": args.chores_path.display().to_string(),
        "passed": passed_count,
        "total": total,
        "total_model_requests": total_reqs,
        "total_tool_calls": total_calls,
        "wall_time_s": wall_s,
        "chores": reports,
    });
    println!("{}", serde_json::to_string_pretty(&summary)?);
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse_args()?;
    if let (Some(spec), Some(out)) = (&args.worker_spec, &args.worker_out) {
        return run_worker(spec, out).await;
    }
    run_orchestrator(args).await
}
