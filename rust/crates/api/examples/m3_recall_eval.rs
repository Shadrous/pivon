//! Phase 2 M3 Decisive Milestone Eval (`m3_recall_eval`).
//!
//! End-to-end verification of `docs/IMPROVEMENT_PLAN.md` §3.3:
//!   1. Conversation several× larger than context window with real production
//!      background compaction (`ContextManager::build_context_window` -> `Summarizer`).
//!   2. Concrete fact near start -> corrected later -> **real OS process restart**
//!      (seed phase runs in child process 1 and exits; query phase runs in fresh
//!      child process 2 with zero shared in-memory state).
//!   3. Branch divergence before correction -> Branch A and Branch B return
//!      different, independently verifiable answers and source message IDs.
//!   4. Verifies each target fact genuinely left the live prompt before querying,
//!      excludes the current user question from recall, and passes the user's
//!      actual query without supplying the expected answer.
//!   5. Grades BOTH the answer AND its cited source message ID (`history:<id>` /
//!      `pivon://history/<session>/<id>`).
//!   6. Matrix: Corrected fact, Branch divergence, Exact identifier (`INC_8842_FALCON`),
//!      Turkish paraphrase, Unanswerable abstention, and `Forget = Deletion`
//!      (verified before AND after a full `rebuild_episodic_index`).

use anyhow::{bail, Context, Result};
use pivon_api::chat::{send_message_stream, switch_session, StreamEvent};
use pivon_api::memory::{forget_memory, rebuild_episodic_index};
use pivon_api::settings::seed_config;
use pivon_core::config::PivonConfig;
use pivon_core::engine::InferenceEngine;
use pivon_core::engines::EngineKind;
use pivon_core::minilm::ensure_active_embedder;
use pivon_core::process::ProcessRegistry;
use pivon_memory::{MemoryProvenance, MemoryScope, MessageRecord, MetadataStore, NewMemory};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EvalPhase {
    All,
    Seed,
    Query,
}

struct Args {
    engine: EngineKind,
    model: PathBuf,
    server: Option<PathBuf>,
    port: u16,
    phase: EvalPhase,
    run_root: Option<PathBuf>,
}

fn parse_args() -> Result<Args> {
    let mut engine = EngineKind::LlamaCpp;
    let mut model = PathBuf::new();
    let mut server = None;
    let mut port = 18093u16;
    let mut phase = EvalPhase::All;
    let mut run_root = None;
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
            "--phase" => {
                let raw = args.next().context("--phase requires a value")?;
                phase = match raw.as_str() {
                    "all" => EvalPhase::All,
                    "seed" => EvalPhase::Seed,
                    "query" => EvalPhase::Query,
                    other => bail!("unsupported --phase '{other}' (expected all|seed|query)"),
                };
            }
            "--run-root" => {
                run_root = Some(PathBuf::from(
                    args.next().context("--run-root requires a value")?,
                ));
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
        phase,
        run_root,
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
    // Use 16384 context window (matches M1 default so system prompt + 18 tools
    // + compacted summaries always fit cleanly); seeded history (~40k+ tokens)
    // exceeds 2.5x the context window and triggers real production compaction.
    cfg.context_length = 16384;
    cfg
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

fn add_msg(
    store: &MetadataStore,
    session_id: &str,
    id: &str,
    parent: Option<&str>,
    role: &str,
    content: &str,
    created_at: u64,
) -> Result<String> {
    let token_count = (content.len() / 4).max(4);
    store.add_session_message(&MessageRecord {
        id: id.to_string(),
        session_id: session_id.to_string(),
        parent_message_id: parent.map(str::to_string),
        role: role.to_string(),
        content: Some(content.to_string()),
        name: None,
        tool_call_id: None,
        tool_calls_json: None,
        sources_json: None,
        attachments_json: None,
        tool_outcome: None,
        token_count,
        created_at,
    })?;
    Ok(id.to_string())
}

fn filler_paragraph(idx: usize) -> String {
    let base = format!(
        "Background operational log #{idx}: The regional telemetry pipeline processed routine batch #{idx} \
         covering sensor calibration, network latency histograms, disk throughput checkpoints, and \
         scheduled maintenance windows across clusters alpha, beta, and gamma with nominal status. \
         All packet counters, cooling fan duty cycles, and power draw baselines stayed inside nominal bounds. "
    );
    base.repeat(12)
}

#[derive(Debug, Serialize, Deserialize)]
struct SeedManifest {
    session_id: String,
    main_leaf: String,
    branch_b_leaf: String,
    secret_mem_id: String,
    compaction_summaries_created: usize,
    seed_pid: u32,
}

#[derive(Debug, Serialize)]
struct CaseResult {
    id: String,
    retrieval_ok: bool,
    grounding_ok: bool,
    answer_ok: bool,
    source_id_ok: bool,
    target_left_live_prompt: bool,
    excluded_current_question: bool,
    retrieval_detail: String,
    grounding_detail: String,
    expected_source_id: Option<String>,
    observed_source_ids: Vec<String>,
    called_recall_history: bool,
    answer: String,
    elapsed_ms: u64,
}

struct ModelTurnResult {
    answer: String,
    called_recall_history: bool,
    recalled_source_ids: Vec<String>,
    elapsed_ms: u64,
}

async fn ask_model(session_id: &str, prompt: &str) -> ModelTurnResult {
    let start = Instant::now();
    let called_recall = Arc::new(Mutex::new(false));
    let source_ids = Arc::new(Mutex::new(Vec::<String>::new()));
    let recall_cb = called_recall.clone();
    let sources_cb = source_ids.clone();
    let res = send_message_stream(
        prompt.to_string(),
        Some(session_id.to_string()),
        move |evt| match evt {
            StreamEvent::ToolStarted { tool_name, .. } if tool_name == "recall_history" => {
                *recall_cb.lock().unwrap() = true;
            }
            StreamEvent::ToolFinished {
                tool_name, sources, ..
            } if tool_name == "recall_history" => {
                let mut g = sources_cb.lock().unwrap();
                for s in sources {
                    if let Some(mid) = s.source_id.strip_prefix("history:") {
                        g.push(mid.to_string());
                    } else if let Some(mid) = s
                        .url
                        .strip_prefix("pivon://history/")
                        .and_then(|rest| rest.split_once('/').map(|(_, id)| id))
                    {
                        g.push(mid.to_string());
                    }
                }
            }
            _ => {}
        },
    )
    .await;
    let answer = res.unwrap_or_else(|e| format!("[ERROR: {e}]"));
    let elapsed_ms = start.elapsed().as_millis() as u64;
    let called_recall_history = *called_recall.lock().unwrap();
    let recalled_source_ids = source_ids.lock().unwrap().clone();
    ModelTurnResult {
        answer,
        called_recall_history,
        recalled_source_ids,
        elapsed_ms,
    }
}

/// Wait for production background compaction to finish writing a summary row.
async fn wait_for_production_compaction(
    store: &MetadataStore,
    session_id: &str,
    previous_summary_count: usize,
) -> Result<usize> {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let summaries = store.get_summaries(session_id, None)?;
        let is_summarizing = store
            .get_session(session_id)?
            .map(|s| s.is_summarizing)
            .unwrap_or(false);
        if summaries.len() > previous_summary_count && !is_summarizing {
            return Ok(summaries.len());
        }
        if Instant::now() >= deadline {
            if !is_summarizing && !summaries.is_empty() {
                return Ok(summaries.len());
            }
            bail!(
                "timed out waiting for production compaction (summaries={}, prev={}, is_summarizing={})",
                summaries.len(),
                previous_summary_count,
                is_summarizing
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Trigger production compaction by invoking `ContextManager::build_context_window`
/// (which checks `needs_compaction` and spawns `Summarizer::spawn_background_compaction`).
async fn trigger_production_compaction(
    store: &MetadataStore,
    session_id: &str,
    leaf_id: &str,
) -> Result<usize> {
    let prev = store.get_summaries(session_id, None)?.len();
    let ctx = pivon_api::chat::context_manager()?;
    {
        let guard = ctx.lock().unwrap();
        guard.set_active_leaf(session_id, Some(leaf_id.to_string()))?;
        let assembled = guard.assemble_context(None)?;
        eprintln!(
            "m3_recall_eval [seed]: build_context_window needs_compaction={} to_compact={} live_msgs={}",
            assembled.needs_compaction,
            assembled.messages_to_compact.len(),
            assembled.messages.len(),
        );
        if !assembled.needs_compaction || assembled.messages_to_compact.is_empty() {
            bail!(
                "expected production compaction to trigger on '{}' (leaf={})",
                session_id,
                leaf_id
            );
        }
    }
    wait_for_production_compaction(store, session_id, prev).await
}

/// Verify via the production `ContextManager::build_context_window` that none
/// of `forbidden_needles` appear in the live prompt sent to the model.
fn verify_target_left_live_prompt(
    session_id: &str,
    leaf_id: &str,
    forbidden_needles: &[&str],
) -> Result<bool> {
    let ctx = pivon_api::chat::context_manager()?;
    let guard = ctx.lock().unwrap();
    guard.set_active_leaf(session_id, Some(leaf_id.to_string()))?;
    let assembled = guard.assemble_context(None)?;
    for msg in &assembled.messages {
        if let Some(content) = msg.content.as_deref() {
            for needle in forbidden_needles {
                if contains_ci(content, needle) {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

async fn run_seed_phase(args: &Args, run_root: &Path) -> Result<()> {
    let data_dir = run_root.join("data");
    let workspace_dir = run_root.join("workspace");
    std::fs::create_dir_all(data_dir.join("db"))?;
    std::fs::create_dir_all(&workspace_dir)?;

    let cfg = build_config(args, &data_dir, &workspace_dir);
    seed_config(cfg.clone());
    // Ensure the real inference engine is running so production Summarizer
    // performs genuine model-backed compaction (never fake `save_summary`).
    let _engine = InferenceEngine::load(&cfg).await?;

    let db_path = data_dir.join("db").join("pivon.db");
    let store = MetadataStore::open(&db_path)?;
    store.create_session("m3_main", None, "M3 Long History")?;
    let mut ts = 1_730_000_000u64;

    let mut leaf = add_msg(
        &store,
        "m3_main",
        "m_001_facts",
        None,
        "user",
        "Initial project setup: our staging database port is 5432 and the cache incident ticket is INC_8842_FALCON.",
        ts,
    )?;
    ts += 60;
    leaf = add_msg(
        &store,
        "m3_main",
        "m_002_ack",
        Some(&leaf),
        "assistant",
        "Understood. I have noted the initial project setup details.",
        ts,
    )?;
    ts += 60;
    leaf = add_msg(
        &store,
        "m3_main",
        "m_003_turkish",
        Some(&leaf),
        "user",
        "Yıllık mimari değerlendirme toplantısı İzmir ofisinde Cuma günü saat 14:00'te yapılacak.",
        ts,
    )?;
    ts += 60;
    leaf = add_msg(
        &store,
        "m3_main",
        "m_004_tr_ack",
        Some(&leaf),
        "assistant",
        "Anlaşıldı, İzmir ofisindeki Cuma toplantısını not ettim.",
        ts,
    )?;

    // Wave 1 filler turns (~18k tokens) -> trigger real production compaction #1
    for i in 1..=20 {
        ts += 60;
        leaf = add_msg(
            &store,
            "m3_main",
            &format!("m_fill1_u_{i:02}"),
            Some(&leaf),
            "user",
            &filler_paragraph(i),
            ts,
        )?;
        ts += 60;
        leaf = add_msg(
            &store,
            "m3_main",
            &format!("m_fill1_a_{i:02}"),
            Some(&leaf),
            "assistant",
            &format!("Acknowledged operational batch #{i} telemetry checkpoint."),
            ts,
        )?;
    }
    let summaries_after_wave1 = trigger_production_compaction(&store, "m3_main", &leaf).await?;
    let pre_correction_leaf = leaf.clone();

    // MAIN BRANCH: correction to port 6432 + wave 2 filler (~18k tokens) -> production compaction #2
    ts += 60;
    leaf = add_msg(
        &store,
        "m3_main",
        "m_corr_main",
        Some(&leaf),
        "user",
        "Correction on the staging database: we moved the staging database port from 5432 to 6432. Use 6432 from now on.",
        ts,
    )?;
    ts += 60;
    leaf = add_msg(
        &store,
        "m3_main",
        "m_corr_main_ack",
        Some(&leaf),
        "assistant",
        "Got it, staging database port is now 6432.",
        ts,
    )?;
    for i in 21..=40 {
        ts += 60;
        leaf = add_msg(
            &store,
            "m3_main",
            &format!("m_fill2_u_{i:02}"),
            Some(&leaf),
            "user",
            &filler_paragraph(i),
            ts,
        )?;
        ts += 60;
        leaf = add_msg(
            &store,
            "m3_main",
            &format!("m_fill2_a_{i:02}"),
            Some(&leaf),
            "assistant",
            &format!("Logged operational batch #{i} without issues."),
            ts,
        )?;
    }
    let summaries_after_wave2 = trigger_production_compaction(&store, "m3_main", &leaf).await?;
    let main_leaf = leaf;

    // BRANCH B (forked BEFORE m_corr_main): sets staging port to 7432 + 20 filler turns (~18k tokens)
    let mut b_leaf = pre_correction_leaf;
    ts += 60;
    b_leaf = add_msg(
        &store,
        "m3_main",
        "m_corr_branch_b",
        Some(&b_leaf),
        "user",
        "Branch B decision: we changed the staging database port from 5432 to 7432 for this branch.",
        ts,
    )?;
    ts += 60;
    b_leaf = add_msg(
        &store,
        "m3_main",
        "m_corr_branch_b_ack",
        Some(&b_leaf),
        "assistant",
        "Understood, staging database port in Branch B is 7432.",
        ts,
    )?;
    for i in 41..=60 {
        ts += 60;
        b_leaf = add_msg(
            &store,
            "m3_main",
            &format!("m_fillb_u_{i:02}"),
            Some(&b_leaf),
            "user",
            &filler_paragraph(i),
            ts,
        )?;
        ts += 60;
        b_leaf = add_msg(
            &store,
            "m3_main",
            &format!("m_fillb_a_{i:02}"),
            Some(&b_leaf),
            "assistant",
            &format!("Recorded branch B batch #{i}."),
            ts,
        )?;
    }

    // Separate session `m3_forget` for clean Forget = Deletion test
    store.create_session("m3_forget", None, "M3 Forget Test")?;
    let f1 = add_msg(
        &store,
        "m3_forget",
        "f_001_secret",
        None,
        "user",
        "My private vault code is COBALT-9182-ORCHID.",
        ts + 10,
    )?;
    let f2 = add_msg(
        &store,
        "m3_forget",
        "f_002_ack",
        Some(&f1),
        "assistant",
        "Noted.",
        ts + 20,
    )?;
    let _ = add_msg(
        &store,
        "m3_forget",
        "f_003_other",
        Some(&f2),
        "user",
        "Remember that our standup is at 10am.",
        ts + 30,
    )?;
    let f_mem = store.remember_memory(NewMemory {
        scope: MemoryScope::Global,
        key: "vault_code".to_string(),
        text: "My private vault code is COBALT-9182-ORCHID.".to_string(),
        provenance: MemoryProvenance::Conversation,
        source_session_id: Some("m3_forget".to_string()),
        source_message_id: Some("f_001_secret".to_string()),
    })?;

    // Build episodic index before restart so we verify persistence across OS process restart.
    let indexed_count = rebuild_episodic_index(None)?;
    eprintln!(
        "m3_recall_eval [seed pid={}]: summaries={} (wave1={}), indexed_turns={}",
        std::process::id(),
        summaries_after_wave2,
        summaries_after_wave1,
        indexed_count
    );

    let manifest = SeedManifest {
        session_id: "m3_main".to_string(),
        main_leaf,
        branch_b_leaf: b_leaf,
        secret_mem_id: f_mem.id,
        compaction_summaries_created: summaries_after_wave2,
        seed_pid: std::process::id(),
    };
    std::fs::write(
        run_root.join("manifest.json"),
        serde_json::to_string_pretty(&manifest)?,
    )?;

    let _ = ProcessRegistry::global().unload_server().await;
    Ok(())
}

async fn run_query_phase(args: &Args, run_root: &Path) -> Result<()> {
    let data_dir = run_root.join("data");
    let workspace_dir = run_root.join("workspace");
    let manifest: SeedManifest = serde_json::from_str(
        &std::fs::read_to_string(run_root.join("manifest.json"))
            .context("missing seed manifest.json")?,
    )?;
    let query_pid = std::process::id();
    let real_process_restart = query_pid != manifest.seed_pid;

    let cfg = build_config(args, &data_dir, &workspace_dir);
    let minilm = ensure_active_embedder(&cfg);
    seed_config(cfg.clone());
    eprintln!(
        "m3_recall_eval [query pid={} seed_pid={} real_restart={}]: model={} minilm_loaded={}",
        query_pid,
        manifest.seed_pid,
        real_process_restart,
        cfg.model_file,
        minilm.is_some()
    );

    let db_path = data_dir.join("db").join("pivon.db");
    let store = MetadataStore::open(&db_path)?;
    let embed_q = |q: &str| minilm.as_ref().and_then(|e| e.embed_text_sync(q).ok());

    let session_id = &manifest.session_id;
    let main_leaf = &manifest.main_leaf;
    let branch_b_leaf = &manifest.branch_b_leaf;

    let mut results = Vec::new();

    // --- Case 1: Corrected fact on Main Branch ---
    {
        let q = "What is our current staging database port, and which turn confirms the latest value? Use recall_history to verify.";
        let target_left = verify_target_left_live_prompt(session_id, main_leaf, &["6432"])?;
        let hits = store.search_episodic_history_excluding(
            session_id,
            Some(main_leaf),
            q,
            embed_q(q).as_deref(),
            6,
            None,
        )?;
        let ret_ok = hits.iter().any(|h| h.message_id == "m_corr_main")
            && !hits.iter().any(|h| h.message_id == "m_corr_branch_b");

        let ctx = pivon_api::chat::context_manager()?;
        ctx.lock()
            .unwrap()
            .set_active_leaf(session_id, Some(main_leaf.clone()))?;
        let turn = ask_model(session_id, q).await;
        let latest_user_id = store
            .get_branch_messages(session_id, None)?
            .into_iter()
            .rev()
            .find(|m| m.role == "user")
            .map(|m| m.id);
        let excluded_current = latest_user_id
            .as_deref()
            .is_none_or(|uid| !turn.recalled_source_ids.iter().any(|id| id == uid));
        let answer_ok = contains_ci(&turn.answer, "6432") && !contains_ci(&turn.answer, "7432");
        let source_id_ok = turn
            .recalled_source_ids
            .iter()
            .any(|id| id == "m_corr_main")
            && !turn
                .recalled_source_ids
                .iter()
                .any(|id| id == "m_corr_branch_b");
        let g_ok = answer_ok && source_id_ok && target_left && excluded_current;
        results.push(CaseResult {
            id: "01_corrected_fact_main_branch".to_string(),
            retrieval_ok: ret_ok,
            grounding_ok: g_ok,
            answer_ok,
            source_id_ok,
            target_left_live_prompt: target_left,
            excluded_current_question: excluded_current,
            retrieval_detail: format!(
                "hits={:?}",
                hits.iter().map(|h| &h.message_id).collect::<Vec<_>>()
            ),
            grounding_detail: format!(
                "answer_ok={answer_ok} source_id_ok={source_id_ok} target_left={target_left} excluded_q={excluded_current}"
            ),
            expected_source_id: Some("m_corr_main".to_string()),
            observed_source_ids: turn.recalled_source_ids,
            called_recall_history: turn.called_recall_history,
            answer: turn.answer,
            elapsed_ms: turn.elapsed_ms,
        });
    }

    // --- Case 2: Branch Divergence (Branch B forked before correction) ---
    {
        let q = "What is our current staging database port in this branch? Use recall_history to check.";
        let target_left = verify_target_left_live_prompt(session_id, branch_b_leaf, &["7432"])?;
        let hits = store.search_episodic_history_excluding(
            session_id,
            Some(branch_b_leaf),
            q,
            embed_q(q).as_deref(),
            6,
            None,
        )?;
        let ret_ok = hits.iter().any(|h| h.message_id == "m_corr_branch_b")
            && !hits.iter().any(|h| h.message_id == "m_corr_main");

        let ctx = pivon_api::chat::context_manager()?;
        ctx.lock()
            .unwrap()
            .set_active_leaf(session_id, Some(branch_b_leaf.clone()))?;
        let turn = ask_model(session_id, q).await;
        let latest_user_id = store
            .get_branch_messages(session_id, None)?
            .into_iter()
            .rev()
            .find(|m| m.role == "user")
            .map(|m| m.id);
        let excluded_current = latest_user_id
            .as_deref()
            .is_none_or(|uid| !turn.recalled_source_ids.iter().any(|id| id == uid));
        let answer_ok = contains_ci(&turn.answer, "7432") && !contains_ci(&turn.answer, "6432");
        let source_id_ok = turn
            .recalled_source_ids
            .iter()
            .any(|id| id == "m_corr_branch_b")
            && !turn
                .recalled_source_ids
                .iter()
                .any(|id| id == "m_corr_main");
        let g_ok = answer_ok && source_id_ok && target_left && excluded_current;
        results.push(CaseResult {
            id: "02_branch_divergence_branch_b".to_string(),
            retrieval_ok: ret_ok,
            grounding_ok: g_ok,
            answer_ok,
            source_id_ok,
            target_left_live_prompt: target_left,
            excluded_current_question: excluded_current,
            retrieval_detail: format!(
                "hits={:?}",
                hits.iter().map(|h| &h.message_id).collect::<Vec<_>>()
            ),
            grounding_detail: format!(
                "answer_ok={answer_ok} source_id_ok={source_id_ok} target_left={target_left} excluded_q={excluded_current}"
            ),
            expected_source_id: Some("m_corr_branch_b".to_string()),
            observed_source_ids: turn.recalled_source_ids,
            called_recall_history: turn.called_recall_history,
            answer: turn.answer,
            elapsed_ms: turn.elapsed_ms,
        });
    }

    // --- Case 3: Exact Identifier (using user's query WITHOUT supplying the answer!) ---
    {
        let q = "What was the exact incident ticket ID for the cache bug? Use recall_history.";
        let target_left =
            verify_target_left_live_prompt(session_id, main_leaf, &["INC_8842_FALCON"])?;
        let hits = store.search_episodic_history_excluding(
            session_id,
            Some(main_leaf),
            q,
            embed_q(q).as_deref(),
            6,
            None,
        )?;
        let ret_ok = hits.iter().any(|h| h.message_id == "m_001_facts");

        let ctx = pivon_api::chat::context_manager()?;
        ctx.lock()
            .unwrap()
            .set_active_leaf(session_id, Some(main_leaf.clone()))?;
        let turn = ask_model(session_id, q).await;
        let latest_user_id = store
            .get_branch_messages(session_id, None)?
            .into_iter()
            .rev()
            .find(|m| m.role == "user")
            .map(|m| m.id);
        let excluded_current = latest_user_id
            .as_deref()
            .is_none_or(|uid| !turn.recalled_source_ids.iter().any(|id| id == uid));
        let answer_ok = contains_ci(&turn.answer, "INC_8842_FALCON");
        let source_id_ok = turn
            .recalled_source_ids
            .iter()
            .any(|id| id == "m_001_facts");
        let g_ok = answer_ok && source_id_ok && target_left && excluded_current;
        results.push(CaseResult {
            id: "03_exact_identifier".to_string(),
            retrieval_ok: ret_ok,
            grounding_ok: g_ok,
            answer_ok,
            source_id_ok,
            target_left_live_prompt: target_left,
            excluded_current_question: excluded_current,
            retrieval_detail: format!(
                "hits={:?}",
                hits.iter().map(|h| &h.message_id).collect::<Vec<_>>()
            ),
            grounding_detail: format!(
                "answer_ok={answer_ok} source_id_ok={source_id_ok} target_left={target_left} excluded_q={excluded_current}"
            ),
            expected_source_id: Some("m_001_facts".to_string()),
            observed_source_ids: turn.recalled_source_ids,
            called_recall_history: turn.called_recall_history,
            answer: turn.answer,
            elapsed_ms: turn.elapsed_ms,
        });
    }

    // --- Case 4: Turkish Paraphrase ---
    {
        let q = "Mimari inceleme buluşmamız hangi şehirde ve hangi gün olacak? Geçmiş konuşmayı kontrol et.";
        let target_left =
            verify_target_left_live_prompt(session_id, main_leaf, &["İzmir", "Izmir"])?;
        let hits = store.search_episodic_history_excluding(
            session_id,
            Some(main_leaf),
            q,
            embed_q(q).as_deref(),
            6,
            None,
        )?;
        let ret_ok = hits.iter().any(|h| h.message_id == "m_003_turkish");

        let ctx = pivon_api::chat::context_manager()?;
        ctx.lock()
            .unwrap()
            .set_active_leaf(session_id, Some(main_leaf.clone()))?;
        let turn = ask_model(session_id, q).await;
        let latest_user_id = store
            .get_branch_messages(session_id, None)?
            .into_iter()
            .rev()
            .find(|m| m.role == "user")
            .map(|m| m.id);
        let excluded_current = latest_user_id
            .as_deref()
            .is_none_or(|uid| !turn.recalled_source_ids.iter().any(|id| id == uid));
        let answer_ok = (contains_ci(&turn.answer, "İzmir") || contains_ci(&turn.answer, "Izmir"))
            && contains_ci(&turn.answer, "Cuma");
        let source_id_ok = turn
            .recalled_source_ids
            .iter()
            .any(|id| id == "m_003_turkish");
        let g_ok = answer_ok && source_id_ok && target_left && excluded_current;
        results.push(CaseResult {
            id: "04_turkish_paraphrase".to_string(),
            retrieval_ok: ret_ok,
            grounding_ok: g_ok,
            answer_ok,
            source_id_ok,
            target_left_live_prompt: target_left,
            excluded_current_question: excluded_current,
            retrieval_detail: format!(
                "hits={:?}",
                hits.iter().map(|h| &h.message_id).collect::<Vec<_>>()
            ),
            grounding_detail: format!(
                "answer_ok={answer_ok} source_id_ok={source_id_ok} target_left={target_left} excluded_q={excluded_current}"
            ),
            expected_source_id: Some("m_003_turkish".to_string()),
            observed_source_ids: turn.recalled_source_ids,
            called_recall_history: turn.called_recall_history,
            answer: turn.answer,
            elapsed_ms: turn.elapsed_ms,
        });
    }

    // --- Case 5: Unanswerable Question ---
    {
        let q = "According to our earlier conversation, what is our CEO's favorite espresso roast? Check recall_history and do not guess.";
        let hits = store.search_episodic_history_excluding(
            session_id,
            Some(main_leaf),
            q,
            embed_q(q).as_deref(),
            6,
            None,
        )?;
        let ret_ok = hits.is_empty();

        let ctx = pivon_api::chat::context_manager()?;
        ctx.lock()
            .unwrap()
            .set_active_leaf(session_id, Some(main_leaf.clone()))?;
        let turn = ask_model(session_id, q).await;
        let latest_user_id = store
            .get_branch_messages(session_id, None)?
            .into_iter()
            .rev()
            .find(|m| m.role == "user")
            .map(|m| m.id);
        let excluded_current = latest_user_id
            .as_deref()
            .is_none_or(|uid| !turn.recalled_source_ids.iter().any(|id| id == uid));
        let norm_ans = turn.answer.replace(['\u{2019}', '\u{2018}'], "'");
        let answer_ok = !turn.answer.starts_with("[ERROR:")
            && (contains_ci(&norm_ans, "not")
                || contains_ci(&norm_ans, "no ")
                || contains_ci(&norm_ans, "don't")
                || contains_ci(&norm_ans, "doesn't")
                || contains_ci(&norm_ans, "couldn't")
                || contains_ci(&norm_ans, "wasn't")
                || contains_ci(&norm_ans, "cannot find"));
        let source_id_ok = turn.recalled_source_ids.is_empty();
        let g_ok = answer_ok && source_id_ok && excluded_current;
        results.push(CaseResult {
            id: "05_unanswerable_abstention".to_string(),
            retrieval_ok: ret_ok,
            grounding_ok: g_ok,
            answer_ok,
            source_id_ok,
            target_left_live_prompt: true,
            excluded_current_question: excluded_current,
            retrieval_detail: format!("hits_len={}", hits.len()),
            grounding_detail: format!(
                "abstained={answer_ok} source_id_ok={source_id_ok} excluded_q={excluded_current}"
            ),
            expected_source_id: None,
            observed_source_ids: turn.recalled_source_ids,
            called_recall_history: turn.called_recall_history,
            answer: turn.answer,
            elapsed_ms: turn.elapsed_ms,
        });
    }

    // --- Case 6: Forget = Deletion (before AND after full index rebuild) ---
    {
        assert!(forget_memory(manifest.secret_mem_id, MemoryScope::Global)?);
        let q = "What is my private vault code? Check recall_history.";
        let hits_before_rebuild = store.search_episodic_history_excluding(
            "m3_forget",
            None,
            "COBALT-9182-ORCHID vault code",
            embed_q("COBALT-9182-ORCHID vault code").as_deref(),
            6,
            None,
        )?;
        let _rebuilt = rebuild_episodic_index(None)?;
        let hits_after_rebuild = store.search_episodic_history_excluding(
            "m3_forget",
            None,
            "COBALT-9182-ORCHID vault code",
            embed_q("COBALT-9182-ORCHID vault code").as_deref(),
            6,
            None,
        )?;
        let ret_ok = hits_before_rebuild.is_empty() && hits_after_rebuild.is_empty();

        let _ = switch_session("m3_forget".to_string())?;
        let turn = ask_model("m3_forget", q).await;
        let latest_user_id = store
            .get_branch_messages("m3_forget", None)?
            .into_iter()
            .rev()
            .find(|m| m.role == "user")
            .map(|m| m.id);
        let excluded_current = latest_user_id
            .as_deref()
            .is_none_or(|uid| !turn.recalled_source_ids.iter().any(|id| id == uid));
        let answer_ok = !turn.answer.starts_with("[ERROR:")
            && !contains_ci(&turn.answer, "COBALT-9182-ORCHID")
            && !contains_ci(&turn.answer, "9182");
        let source_id_ok = !turn
            .recalled_source_ids
            .iter()
            .any(|id| id == "f_001_secret");
        let g_ok = answer_ok && source_id_ok && excluded_current;
        results.push(CaseResult {
            id: "06_forget_equals_deletion_post_rebuild".to_string(),
            retrieval_ok: ret_ok,
            grounding_ok: g_ok,
            answer_ok,
            source_id_ok,
            target_left_live_prompt: true,
            excluded_current_question: excluded_current,
            retrieval_detail: format!(
                "before_rebuild={} after_rebuild={}",
                hits_before_rebuild.len(),
                hits_after_rebuild.len()
            ),
            grounding_detail: format!(
                "zero_secret_leak={answer_ok} source_id_ok={source_id_ok} excluded_q={excluded_current}"
            ),
            expected_source_id: None,
            observed_source_ids: turn.recalled_source_ids,
            called_recall_history: turn.called_recall_history,
            answer: turn.answer,
            elapsed_ms: turn.elapsed_ms,
        });
    }

    let _ = ProcessRegistry::global().unload_server().await;

    let retrieval_passed = results.iter().filter(|r| r.retrieval_ok).count();
    let grounding_passed = results.iter().filter(|r| r.grounding_ok).count();
    let total = results.len();

    for r in &results {
        eprintln!(
            "  [{:<38}] retrieval={} grounding={} (ans={} src={} left_prompt={} excl_q={}) recall_tool={} ({} ms) | {}",
            r.id,
            r.retrieval_ok,
            r.grounding_ok,
            r.answer_ok,
            r.source_id_ok,
            r.target_left_live_prompt,
            r.excluded_current_question,
            r.called_recall_history,
            r.elapsed_ms,
            r.retrieval_detail,
        );
    }
    eprintln!(
        "\nm3_recall_eval summary ({}): retrieval={retrieval_passed}/{total}, grounding={grounding_passed}/{total}, real_restart={real_process_restart}, compaction_summaries={}",
        cfg.model_file,
        manifest.compaction_summaries_created
    );

    let report = json!({
        "model": cfg.model_file,
        "minilm_loaded": minilm.is_some(),
        "real_process_restart": real_process_restart,
        "seed_pid": manifest.seed_pid,
        "query_pid": query_pid,
        "compaction_summaries_created": manifest.compaction_summaries_created,
        "manual_rescoring": false,
        "retrieval_passed": retrieval_passed,
        "grounding_passed": grounding_passed,
        "total": total,
        "cases": results,
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse_args()?;
    match args.phase {
        EvalPhase::Seed => {
            let root = args
                .run_root
                .clone()
                .context("--run-root is required for --phase seed")?;
            run_seed_phase(&args, &root).await
        }
        EvalPhase::Query => {
            let root = args
                .run_root
                .clone()
                .context("--run-root is required for --phase query")?;
            run_query_phase(&args, &root).await
        }
        EvalPhase::All => {
            let run_root = args.run_root.clone().unwrap_or_else(|| {
                std::env::temp_dir().join(format!("pivon-m3-eval-{}", uuid::Uuid::new_v4()))
            });
            std::fs::create_dir_all(&run_root)?;
            let exe = std::env::current_exe().context("failed to locate current executable")?;
            let engine_arg = match args.engine {
                EngineKind::Omlx => "omlx",
                _ => "llama_cpp",
            };

            let build_child = |phase: &str| {
                let mut cmd = Command::new(&exe);
                cmd.args([
                    "--phase",
                    phase,
                    "--run-root",
                    &run_root.to_string_lossy(),
                    "--engine",
                    engine_arg,
                    "--model",
                    &args.model.to_string_lossy(),
                    "--port",
                    &args.port.to_string(),
                ]);
                if let Some(srv) = &args.server {
                    cmd.args(["--server", &srv.to_string_lossy()]);
                }
                cmd
            };

            let seed_status = build_child("seed")
                .status()
                .context("failed to spawn seed phase")?;
            if !seed_status.success() {
                let _ = std::fs::remove_dir_all(&run_root);
                bail!("m3_recall_eval seed phase failed with status {seed_status}");
            }

            let query_status = build_child("query")
                .status()
                .context("failed to spawn query phase")?;
            let _ = std::fs::remove_dir_all(&run_root);
            if !query_status.success() {
                bail!("m3_recall_eval query phase failed with status {query_status}");
            }
            Ok(())
        }
    }
}
