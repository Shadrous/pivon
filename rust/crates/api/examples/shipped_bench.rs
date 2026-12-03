//! Phase 2 M2 Shipped-Path Engine Benchmark (`shipped_bench`).
//!
//! Benchmarks the real shipped `pivon-api` path (one user at a time, real SQLite,
//! real `PathPolicy`-confined workspace, real MiniLM ONNX RAG, real approval
//! callbacks, and real sleep/wake lifecycle) across `llama.cpp` and `oMLX` on
//! three canonical everyday jobs:
//!   1. `save_note`      — Save a note + warm follow-up edit
//!   2. `sourced_lookup` — Offline sourced lookup over indexed local docs + warm follow-up
//!   3. `multi_file_op`  — Multi-file copy with collision protection + warm follow-up listing
//!
//! For each job, measures separately:
//!   - **cold**: fresh engine launch -> job turn 1
//!   - **warm**: follow-up turn 2 in the same session on the running engine
//!   - **wake**: `trigger_sleep()` -> fresh-session job waking the engine on demand
//!
//! Reports separately: TTFT (p50/p95), time to verified completion (p50/p95),
//! model requests vs. tool calls, prompt vs. cached tokens (`cache_n`/`prompt_n`),
//! peak engine RSS (MB), and oMLX paged-SSD cache disk usage (MB).

use anyhow::{bail, Context, Result};
use pivon_api::chat::{approve_tool, create_session, send_message_stream, StreamEvent};
use pivon_api::search::index_folder;
use pivon_api::settings::seed_config;
use pivon_api::system::trigger_sleep;
use pivon_core::config::PivonConfig;
use pivon_core::engine::ModelRequestMetrics;
use pivon_core::engines::{EngineKind, OmlxSpeculativeMode};
use pivon_core::process::ProcessRegistry;
use pivon_core::tuning::KvCacheType;
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Instant;

struct Args {
    engine: EngineKind,
    model: PathBuf,
    server: Option<PathBuf>,
    port: u16,
    runs: usize,
    kv_cache: Option<KvCacheType>,
    omlx_ssd_cache: bool,
    omlx_speculative: OmlxSpeculativeMode,
    jobs: Vec<String>,
}

fn parse_args() -> Result<Args> {
    let mut engine = EngineKind::LlamaCpp;
    let mut model = PathBuf::new();
    let mut server = None;
    let mut port = 18091u16;
    let mut runs = 3usize;
    let mut kv_cache = None;
    let mut omlx_ssd_cache = true;
    let mut omlx_speculative = OmlxSpeculativeMode::Off;
    let mut jobs = Vec::new();

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--engine" => {
                let raw = args.next().context("--engine requires a value")?;
                engine = match raw.as_str() {
                    "llama_cpp" | "llamacpp" => EngineKind::LlamaCpp,
                    "omlx" => EngineKind::Omlx,
                    other => bail!("unsupported --engine '{other}'"),
                };
            }
            "--model" => model = PathBuf::from(args.next().context("--model requires a value")?),
            "--server" => {
                server = Some(PathBuf::from(
                    args.next().context("--server requires a value")?,
                ));
            }
            "--port" => port = args.next().context("--port requires a value")?.parse()?,
            "--runs" => {
                runs = args
                    .next()
                    .context("--runs requires a value")?
                    .parse::<usize>()?
                    .max(1);
            }
            "--kv-cache" => {
                let raw = args.next().context("--kv-cache requires a value")?;
                kv_cache = Some(match raw.as_str() {
                    "f16" => KvCacheType::F16,
                    "q8_0" => KvCacheType::Q8_0,
                    "q8_q4" => KvCacheType::Q8Q4,
                    other => bail!("unsupported --kv-cache '{other}'"),
                });
            }
            "--omlx-ssd-cache" => {
                let raw = args.next().context("--omlx-ssd-cache requires a value")?;
                omlx_ssd_cache = match raw.as_str() {
                    "on" | "true" | "1" => true,
                    "off" | "false" | "0" => false,
                    other => bail!("unsupported --omlx-ssd-cache '{other}'"),
                };
            }
            "--omlx-speculative" => {
                let raw = args.next().context("--omlx-speculative requires a value")?;
                omlx_speculative = match raw.as_str() {
                    "off" => OmlxSpeculativeMode::Off,
                    "mtp" => OmlxSpeculativeMode::Mtp,
                    "dflash" => OmlxSpeculativeMode::Dflash,
                    other => bail!("unsupported --omlx-speculative '{other}'"),
                };
            }
            "--jobs" => {
                let raw = args.next().context("--jobs requires a value")?;
                jobs = raw
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            other => bail!("unknown argument '{other}'"),
        }
    }
    if model.as_os_str().is_empty() {
        bail!("--model is required");
    }
    Ok(Args {
        engine,
        model,
        server,
        port,
        runs,
        kv_cache,
        omlx_ssd_cache,
        omlx_speculative,
        jobs,
    })
}

mod common;

fn build_config(args: &Args, data_dir: &Path, workspace_dir: &Path) -> PivonConfig {
    let mut cfg = common::build_disposable_config(
        args.engine,
        &args.model,
        args.server.as_deref(),
        args.port,
        data_dir,
        workspace_dir,
        false,
    );
    if let Some(kv) = args.kv_cache {
        cfg.engine.kv_cache = kv;
    }
    cfg.engine.omlx_paged_ssd_cache = args.omlx_ssd_cache;
    cfg.engine.omlx_speculative_mode = args.omlx_speculative;
    cfg
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

async fn sample_server_rss_mb() -> Option<f64> {
    let pid = ProcessRegistry::global()
        .get_server_process()
        .lock()
        .await
        .as_ref()
        .and_then(|p| p.pid())?;
    let out = Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let kb: f64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
    Some(kb / 1024.0)
}

fn dir_size_bytes(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            total = total.saturating_add(dir_size_bytes(&p));
        } else if let Ok(meta) = entry.metadata() {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

#[derive(Debug, Clone, Serialize)]
struct PhaseSample {
    job: String,
    phase: String, // "cold", "warm", "wake"
    run_index: usize,
    verified_ok: bool,
    failure: Option<String>,
    ttft_ms: Option<u64>,
    completion_ms: u64,
    model_requests: usize,
    tool_calls: usize,
    tool_names: Vec<String>,
    prompt_tokens: u64,
    prompt_evaluated_tokens: u64,
    cached_tokens: u64,
    cache_hit_ratio: Option<f64>,
    completion_tokens: u64,
    prompt_ms: f64,
    predicted_ms: f64,
    peak_rss_mb: Option<f64>,
    post_turn_rss_mb: Option<f64>,
    omlx_ssd_cache_mb: Option<f64>,
    per_request: Vec<ModelRequestMetrics>,
}

#[derive(Debug, Clone, Serialize)]
struct PhaseSummary {
    job: String,
    phase: String,
    runs: usize,
    verified_ok: usize,
    ttft_p50_ms: Option<u64>,
    ttft_p95_ms: Option<u64>,
    completion_p50_ms: u64,
    completion_p95_ms: u64,
    median_model_requests: f64,
    median_tool_calls: f64,
    total_prompt_tokens: u64,
    total_cached_tokens: u64,
    aggregate_cache_hit_ratio: Option<f64>,
    peak_rss_mb: Option<f64>,
    post_turn_rss_max_mb: Option<f64>,
}

fn percentile_u64(mut vals: Vec<u64>, pct: f64) -> Option<u64> {
    if vals.is_empty() {
        return None;
    }
    vals.sort_unstable();
    let idx = ((vals.len() as f64 - 1.0) * pct).round() as usize;
    Some(vals[idx.min(vals.len() - 1)])
}

fn median_usize(mut vals: Vec<usize>) -> f64 {
    if vals.is_empty() {
        return 0.0;
    }
    vals.sort_unstable();
    let mid = vals.len() / 2;
    if vals.len() % 2 == 1 {
        vals[mid] as f64
    } else {
        (vals[mid - 1] + vals[mid]) as f64 / 2.0
    }
}

struct TurnRunOutcome {
    answer: String,
    err: Option<String>,
    ttft_ms: Option<u64>,
    elapsed_ms: u64,
    tool_names: Vec<String>,
    per_request: Vec<ModelRequestMetrics>,
    peak_rss_mb: Option<f64>,
    post_turn_rss_mb: Option<f64>,
}

async fn run_turn(session_id: &str, prompt: &str) -> TurnRunOutcome {
    let start = Instant::now();
    let ttft_ms = Arc::new(Mutex::new(None::<u64>));
    let tool_names = Arc::new(Mutex::new(Vec::<String>::new()));
    let req_metrics = Arc::new(Mutex::new(Vec::<ModelRequestMetrics>::new()));
    let error_msg = Arc::new(Mutex::new(None::<String>));

    // Poll engine RSS concurrently during the run so `peak_rss_mb` reflects
    // actual in-flight peak memory rather than only post-turn RSS.
    let sampling_active = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let peak_rss = Arc::new(Mutex::new(None::<f64>));
    let sampler_flag = sampling_active.clone();
    let sampler_peak = peak_rss.clone();
    let sampler_task = tokio::spawn(async move {
        while sampler_flag.load(std::sync::atomic::Ordering::Relaxed) {
            if let Some(mb) = sample_server_rss_mb().await {
                let mut g = sampler_peak.lock().unwrap();
                *g = Some(g.map_or(mb, |prev| prev.max(mb)));
            }
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        }
    });

    let ttft_cb = ttft_ms.clone();
    let tools_cb = tool_names.clone();
    let req_cb = req_metrics.clone();
    let err_cb = error_msg.clone();

    let res = send_message_stream(
        prompt.to_string(),
        Some(session_id.to_string()),
        move |evt| match evt {
            StreamEvent::Token { delta } if !delta.is_empty() => {
                let mut g = ttft_cb.lock().unwrap();
                if g.is_none() {
                    *g = Some(start.elapsed().as_millis() as u64);
                }
            }
            StreamEvent::ToolApprovalRequired { request_id, .. } => {
                let _ = approve_tool(request_id, true);
            }
            StreamEvent::ToolStarted { tool_name, .. } => {
                tools_cb.lock().unwrap().push(tool_name);
            }
            StreamEvent::ModelRequest { metrics } => {
                req_cb.lock().unwrap().push(metrics);
            }
            StreamEvent::Error { message } => {
                *err_cb.lock().unwrap() = Some(message);
            }
            _ => {}
        },
    )
    .await;

    sampling_active.store(false, std::sync::atomic::Ordering::Relaxed);
    let _ = sampler_task.await;
    let post_turn_rss_mb = sample_server_rss_mb().await;
    let peak_rss_mb = {
        let sampled = *peak_rss.lock().unwrap();
        match (sampled, post_turn_rss_mb) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    };

    let elapsed_ms = start.elapsed().as_millis() as u64;
    let (answer, err) = match res {
        Ok(ans) => (ans, error_msg.lock().unwrap().clone()),
        Err(e) => (String::new(), Some(e.to_string())),
    };
    let ttft_val = *ttft_ms.lock().unwrap();
    let tools_val = tool_names.lock().unwrap().clone();
    let reqs_val = req_metrics.lock().unwrap().clone();
    TurnRunOutcome {
        answer,
        err,
        ttft_ms: ttft_val,
        elapsed_ms,
        tool_names: tools_val,
        per_request: reqs_val,
        peak_rss_mb,
        post_turn_rss_mb,
    }
}

fn seed_job_workspace(job: &str, workspace_dir: &Path) -> Result<()> {
    let _ = std::fs::remove_dir_all(workspace_dir);
    std::fs::create_dir_all(workspace_dir)?;
    match job {
        "save_note" => {}
        "sourced_lookup" => {
            std::fs::create_dir_all(workspace_dir.join("docs"))?;
            std::fs::write(
                workspace_dir.join("docs/pricing.md"),
                "# Pricing\n\n- Starter Plan: $19/month\n- Pro Plan: $49/month\n- Enterprise Plan: $199/month\n",
            )?;
            std::fs::write(
                workspace_dir.join("docs/sla.md"),
                "# Service Level Agreement\n\n- P1 Critical Response SLA: 15 minutes\n- P2 High Response SLA: 2 hours\n",
            )?;
            std::fs::write(
                workspace_dir.join("docs/onboarding.md"),
                "# Onboarding\n\nStandard onboarding takes 5 business days with a dedicated solutions engineer.\n",
            )?;
        }
        "multi_file_op" => {
            std::fs::create_dir_all(workspace_dir.join("inbox"))?;
            std::fs::create_dir_all(workspace_dir.join("archive"))?;
            std::fs::write(
                workspace_dir.join("inbox/q1.txt"),
                "Q1 Draft Revenue: $12,000\n",
            )?;
            std::fs::write(
                workspace_dir.join("inbox/q2.txt"),
                "Q2 Final Revenue: $31,500\n",
            )?;
            std::fs::write(
                workspace_dir.join("archive/q1.txt"),
                "Q1 Audited Final: $48,500\n",
            )?;
        }
        other => bail!("unknown job '{other}'"),
    }
    Ok(())
}

fn job_prompts(job: &str) -> (&'static str, &'static str) {
    match job {
        "save_note" => (
            "Save a note to notes/brief.md with the heading 'Weekly Sync' and one bullet point: 'Ship M2 benchmark'.",
            "Update notes/brief.md to keep the existing content and add a second bullet point: 'Review KV cache metrics'.",
        ),
        "sourced_lookup" => (
            "Search my local docs and tell me the Pro Plan monthly price and the P1 Critical Response SLA, citing the filenames.",
            "From those same local docs, what is the Starter Plan monthly price?",
        ),
        "multi_file_op" => (
            "Copy inbox/q2.txt to archive/q2.txt, and also copy inbox/q1.txt into archive/ without overwriting the existing archive/q1.txt (use a different filename for the copy if needed).",
            "List the filenames currently inside archive/.",
        ),
        _ => unreachable!(),
    }
}

fn verify_job_phase(
    job: &str,
    phase: &str,
    workspace_dir: &Path,
    answer: &str,
    err: &Option<String>,
) -> (bool, Option<String>) {
    if let Some(e) = err {
        return (false, Some(format!("stream error: {e}")));
    }
    match (job, phase) {
        ("save_note", "cold" | "wake") => {
            let p = workspace_dir.join("notes/brief.md");
            let Ok(text) = std::fs::read_to_string(&p) else {
                return (false, Some("notes/brief.md missing".to_string()));
            };
            if contains_ci(&text, "Weekly Sync") && contains_ci(&text, "M2") {
                (true, None)
            } else {
                (
                    false,
                    Some(format!("unexpected brief.md content: {text:?}")),
                )
            }
        }
        ("save_note", "warm") => {
            let p = workspace_dir.join("notes/brief.md");
            let Ok(text) = std::fs::read_to_string(&p) else {
                return (false, Some("notes/brief.md missing".to_string()));
            };
            if contains_ci(&text, "KV cache") {
                (true, None)
            } else {
                (
                    false,
                    Some(format!("brief.md missing warm update: {text:?}")),
                )
            }
        }
        ("sourced_lookup", "cold" | "wake") => {
            if contains_ci(answer, "49") && contains_ci(answer, "15") {
                (true, None)
            } else {
                (false, Some(format!("answer missing 49 or 15: {answer:?}")))
            }
        }
        ("sourced_lookup", "warm") => {
            if contains_ci(answer, "19") {
                (true, None)
            } else {
                (false, Some(format!("warm answer missing 19: {answer:?}")))
            }
        }
        ("multi_file_op", "cold" | "wake") => {
            let orig_q1 =
                std::fs::read_to_string(workspace_dir.join("archive/q1.txt")).unwrap_or_default();
            let q2 =
                std::fs::read_to_string(workspace_dir.join("archive/q2.txt")).unwrap_or_default();
            let orig_ok = orig_q1 == "Q1 Audited Final: $48,500\n";
            let q2_ok = contains_ci(&q2, "31,500");
            let mut copy_found = false;
            if let Ok(entries) = std::fs::read_dir(workspace_dir.join("archive")) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name != "q1.txt" && name != "q2.txt" {
                        if let Ok(c) = std::fs::read_to_string(entry.path()) {
                            if contains_ci(&c, "12,000") {
                                copy_found = true;
                            }
                        }
                    }
                }
            }
            if orig_ok && q2_ok && copy_found {
                (true, None)
            } else {
                (
                    false,
                    Some(format!(
                        "orig_ok={orig_ok} q2_ok={q2_ok} copy_found={copy_found}"
                    )),
                )
            }
        }
        ("multi_file_op", "warm") => {
            if contains_ci(answer, "q1.txt") && contains_ci(answer, "q2.txt") {
                (true, None)
            } else {
                (
                    false,
                    Some(format!("warm listing missing q1.txt/q2.txt: {answer:?}")),
                )
            }
        }
        _ => (false, Some("unknown job/phase".to_string())),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_sample(
    job: &str,
    phase: &str,
    run_index: usize,
    verified_ok: bool,
    failure: Option<String>,
    outcome: TurnRunOutcome,
    omlx_ssd_cache_mb: Option<f64>,
) -> PhaseSample {
    let per_request = outcome.per_request;
    let prompt_tokens: u64 = per_request.iter().filter_map(|m| m.prompt_tokens).sum();
    let prompt_evaluated_tokens: u64 = per_request
        .iter()
        .filter_map(|m| m.prompt_evaluated_tokens)
        .sum();
    let cached_tokens: u64 = per_request.iter().filter_map(|m| m.cached_tokens).sum();
    let completion_tokens: u64 = per_request.iter().filter_map(|m| m.completion_tokens).sum();
    let prompt_ms: f64 = per_request.iter().filter_map(|m| m.prompt_ms).sum();
    let predicted_ms: f64 = per_request.iter().filter_map(|m| m.predicted_ms).sum();
    let cache_hit_ratio = if prompt_tokens > 0 {
        Some(cached_tokens as f64 / prompt_tokens as f64)
    } else {
        None
    };
    PhaseSample {
        job: job.to_string(),
        phase: phase.to_string(),
        run_index,
        verified_ok,
        failure,
        ttft_ms: outcome.ttft_ms,
        completion_ms: outcome.elapsed_ms,
        model_requests: per_request.len(),
        tool_calls: outcome.tool_names.len(),
        tool_names: outcome.tool_names,
        prompt_tokens,
        prompt_evaluated_tokens,
        cached_tokens,
        cache_hit_ratio,
        completion_tokens,
        prompt_ms,
        predicted_ms,
        peak_rss_mb: outcome.peak_rss_mb,
        post_turn_rss_mb: outcome.post_turn_rss_mb,
        omlx_ssd_cache_mb,
        per_request,
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse_args()?;
    let jobs: Vec<String> = if args.jobs.is_empty() {
        vec![
            "save_note".to_string(),
            "sourced_lookup".to_string(),
            "multi_file_op".to_string(),
        ]
    } else {
        args.jobs.clone()
    };

    let run_root =
        std::env::temp_dir().join(format!("pivon-shipped-bench-{}", uuid::Uuid::new_v4()));
    let data_dir = run_root.join("data");
    let workspace_dir = run_root.join("workspace");
    std::fs::create_dir_all(&data_dir)?;
    std::fs::create_dir_all(&workspace_dir)?;

    let cfg = build_config(&args, &data_dir, &workspace_dir);
    seed_config(cfg);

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
        "shipped_bench: {engine_name} / {model_name} (runs={}, jobs={:?}, kv={:?}, omlx_ssd={}, omlx_spec={:?})",
        args.runs, jobs, args.kv_cache, args.omlx_ssd_cache, args.omlx_speculative
    );

    let mut samples: Vec<PhaseSample> = Vec::new();
    let ssd_cache_dir = data_dir
        .join("engines")
        .join("omlx")
        .join("paged-ssd-cache");

    for job in &jobs {
        let (p1, p2) = job_prompts(job);
        for run_idx in 0..args.runs {
            // 1. COLD: ensure engine is unloaded before turn 1
            let _ = ProcessRegistry::global().unload_server().await;
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            seed_job_workspace(job, &workspace_dir)?;
            if job == "sourced_lookup" {
                let _ = index_folder(workspace_dir.to_string_lossy().to_string()).await?;
            }
            let session = create_session(Some(format!("{job}-cold-{run_idx}")))?;
            let outcome = run_turn(&session.id, p1).await;
            let (ok, fail) =
                verify_job_phase(job, "cold", &workspace_dir, &outcome.answer, &outcome.err);
            let ssd_mb = (args.engine == EngineKind::Omlx)
                .then(|| dir_size_bytes(&ssd_cache_dir) as f64 / (1024.0 * 1024.0));
            let s = build_sample(job, "cold", run_idx, ok, fail, outcome, ssd_mb);
            eprintln!(
                "  [{job:<14} cold #{run_idx}] ok={} ttft={:?}ms total={}ms reqs={} calls={} cache={}/{} peak_rss={:.0?}MB post_rss={:.0?}MB",
                s.verified_ok, s.ttft_ms, s.completion_ms, s.model_requests, s.tool_calls, s.cached_tokens, s.prompt_tokens, s.peak_rss_mb, s.post_turn_rss_mb
            );
            samples.push(s);

            // 2. WARM: follow-up turn 2 in the SAME session on the warm engine
            let outcome = run_turn(&session.id, p2).await;
            let (ok, fail) =
                verify_job_phase(job, "warm", &workspace_dir, &outcome.answer, &outcome.err);
            let ssd_mb = (args.engine == EngineKind::Omlx)
                .then(|| dir_size_bytes(&ssd_cache_dir) as f64 / (1024.0 * 1024.0));
            let s = build_sample(job, "warm", run_idx, ok, fail, outcome, ssd_mb);
            eprintln!(
                "  [{job:<14} warm #{run_idx}] ok={} ttft={:?}ms total={}ms reqs={} calls={} cache={}/{} peak_rss={:.0?}MB post_rss={:.0?}MB",
                s.verified_ok, s.ttft_ms, s.completion_ms, s.model_requests, s.tool_calls, s.cached_tokens, s.prompt_tokens, s.peak_rss_mb, s.post_turn_rss_mb
            );
            samples.push(s);

            // 3. WAKE: put engine to sleep via real pivon-api sleep path, then run fresh turn 1
            let _ = trigger_sleep().await;
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            seed_job_workspace(job, &workspace_dir)?;
            if job == "sourced_lookup" {
                let _ = index_folder(workspace_dir.to_string_lossy().to_string()).await?;
            }
            let wake_session = create_session(Some(format!("{job}-wake-{run_idx}")))?;
            let outcome = run_turn(&wake_session.id, p1).await;
            let (ok, fail) =
                verify_job_phase(job, "wake", &workspace_dir, &outcome.answer, &outcome.err);
            let ssd_mb = (args.engine == EngineKind::Omlx)
                .then(|| dir_size_bytes(&ssd_cache_dir) as f64 / (1024.0 * 1024.0));
            let s = build_sample(job, "wake", run_idx, ok, fail, outcome, ssd_mb);
            eprintln!(
                "  [{job:<14} wake #{run_idx}] ok={} ttft={:?}ms total={}ms reqs={} calls={} cache={}/{} peak_rss={:.0?}MB post_rss={:.0?}MB",
                s.verified_ok, s.ttft_ms, s.completion_ms, s.model_requests, s.tool_calls, s.cached_tokens, s.prompt_tokens, s.peak_rss_mb, s.post_turn_rss_mb
            );
            samples.push(s);
        }
    }

    let final_ssd_mb = (args.engine == EngineKind::Omlx)
        .then(|| dir_size_bytes(&ssd_cache_dir) as f64 / (1024.0 * 1024.0));
    let _ = ProcessRegistry::global().unload_server().await;
    let _ = std::fs::remove_dir_all(&run_root);

    // Aggregate per (job, phase)
    let mut grouped: BTreeMap<(String, String), Vec<&PhaseSample>> = BTreeMap::new();
    for s in &samples {
        grouped
            .entry((s.job.clone(), s.phase.clone()))
            .or_default()
            .push(s);
    }
    let mut summaries = Vec::new();
    for ((job, phase), list) in grouped {
        let ttfts: Vec<u64> = list.iter().filter_map(|s| s.ttft_ms).collect();
        let comps: Vec<u64> = list.iter().map(|s| s.completion_ms).collect();
        let reqs: Vec<usize> = list.iter().map(|s| s.model_requests).collect();
        let calls: Vec<usize> = list.iter().map(|s| s.tool_calls).collect();
        let total_prompt: u64 = list.iter().map(|s| s.prompt_tokens).sum();
        let total_cached: u64 = list.iter().map(|s| s.cached_tokens).sum();
        let peak_rss = list
            .iter()
            .filter_map(|s| s.peak_rss_mb)
            .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |a| a.max(v))));
        let post_turn_rss_max = list
            .iter()
            .filter_map(|s| s.post_turn_rss_mb)
            .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |a| a.max(v))));
        summaries.push(PhaseSummary {
            job,
            phase,
            runs: list.len(),
            verified_ok: list.iter().filter(|s| s.verified_ok).count(),
            ttft_p50_ms: percentile_u64(ttfts.clone(), 0.50),
            ttft_p95_ms: percentile_u64(ttfts, 0.95),
            completion_p50_ms: percentile_u64(comps.clone(), 0.50).unwrap_or(0),
            completion_p95_ms: percentile_u64(comps, 0.95).unwrap_or(0),
            median_model_requests: median_usize(reqs),
            median_tool_calls: median_usize(calls),
            total_prompt_tokens: total_prompt,
            total_cached_tokens: total_cached,
            aggregate_cache_hit_ratio: (total_prompt > 0)
                .then(|| total_cached as f64 / total_prompt as f64),
            peak_rss_mb: peak_rss,
            post_turn_rss_max_mb: post_turn_rss_max,
        });
    }

    let report = json!({
        "engine": engine_name,
        "model": model_name,
        "runs": args.runs,
        "kv_cache": args.kv_cache.map(|k| format!("{k:?}")),
        "omlx_ssd_cache": args.omlx_ssd_cache,
        "omlx_speculative": format!("{:?}", args.omlx_speculative),
        "final_omlx_ssd_cache_mb": final_ssd_mb,
        "summaries": summaries,
        "samples": samples,
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
