//! Idle-time background memory optimization ("dreaming").
//!
//! Runs strictly bounded, preemptible consolidation passes while Pivon is awake
//! and idle (never waking a sleeping engine, never resetting the user inactivity
//! timer, never auto-approving unreviewed memories, and preserving `Forget = Deletion`).

use crate::journal::{AppJournal, JournalEventType};
use crate::resource::ResourceMonitor;
use crate::sleep_wake::SleepWakeController;
use anyhow::Result;
use pivon_core::config::PivonConfig;
use pivon_core::engine::{ChatMessage, InferenceEngine};
use pivon_core::process::{LifecycleState, ProcessRegistry};
use pivon_memory::{MemoryFilter, MemoryRecord, MemoryState, MetadataStore};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

const MAX_BACKFILL_PER_CYCLE: usize = 25;
const MAX_TOOL_OUTCOMES_PER_CYCLE: usize = 25;
const MAX_CANDIDATES_PER_CYCLE: usize = 20;
const MAX_RECONCILE_PAIRS_PER_CYCLE: usize = 3;
const DUPLICATE_COSINE_THRESHOLD: f32 = 0.92;
const RECONCILE_MIN_COSINE: f32 = 0.72;
const LAST_DREAM_KEY: &str = "last_dream_unix_secs";

/// Outcome counters for one bounded dream cycle.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DreamReport {
    pub embedded: usize,
    pub tool_outcomes_indexed: usize,
    pub deduped: usize,
    pub reconciled: usize,
    pub preempted: bool,
    pub duration_ms: u64,
}

impl DreamReport {
    pub fn total_work(&self) -> usize {
        self.embedded + self.tool_outcomes_indexed + self.deduped + self.reconciled
    }
}

/// Optional text-embedding callback used by CPU-only dream passes.
pub type DreamEmbedFn = Arc<dyn Fn(&str) -> Option<(Vec<f32>, String)> + Send + Sync>;

/// Preemptible background memory optimizer attached to `PivonDaemon`.
pub struct Dreamer {
    store: MetadataStore,
    journal: Arc<AppJournal>,
    config: Arc<RwLock<PivonConfig>>,
    heavy_load_polls: AtomicU32,
    last_dream_unix: AtomicU64,
}

impl Dreamer {
    pub fn new(store: MetadataStore, journal: Arc<AppJournal>, config: PivonConfig) -> Self {
        Self {
            store,
            journal,
            config: Arc::new(RwLock::new(config)),
            heavy_load_polls: AtomicU32::new(0),
            last_dream_unix: AtomicU64::new(0),
        }
    }

    /// Update the live configuration observed by `Dreamer` without restarting the daemon.
    pub fn set_config(&self, config: PivonConfig) {
        *self.config.write().unwrap_or_else(|e| e.into_inner()) = config;
    }

    fn config_snapshot(&self) -> PivonConfig {
        self.config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Check whether a dream cycle is permitted right now.
    ///
    /// Never wakes a sleeping engine, never runs during foreground generation
    /// or heavy GPU/memory load, and respects `dream_idle_secs` + `dream_cooldown_secs`.
    pub fn can_dream(&self, sleep_wake: &SleepWakeController, monitor: &ResourceMonitor) -> bool {
        let cfg = self.config_snapshot();
        if !cfg.dream_enabled {
            return false;
        }
        if sleep_wake.is_sleeping() {
            return false;
        }
        let registry = ProcessRegistry::global();
        if registry.is_generating() {
            return false;
        }
        let elapsed_idle = registry.elapsed_inactivity();
        if elapsed_idle < Duration::from_secs(cfg.dream_idle_secs) {
            return false;
        }
        if sleep_wake.is_heavy_load_sleep_enabled()
            && matches!(
                monitor.observe_heavy_load_with_counter(&self.heavy_load_polls),
                Ok(Some(_))
            )
        {
            return false;
        }
        if !self.cooldown_elapsed(cfg.dream_cooldown_secs) {
            return false;
        }
        true
    }

    fn cooldown_elapsed(&self, dream_cooldown_secs: u64) -> bool {
        let now = unix_now_secs();
        let db_last = self
            .store
            .get_dream_state(LAST_DREAM_KEY)
            .ok()
            .flatten()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        let last = db_last.max(self.last_dream_unix.load(Ordering::Relaxed));
        now.saturating_sub(last) >= dream_cooldown_secs
    }

    fn is_preempted(cancel: &CancellationToken) -> bool {
        cancel.is_cancelled() || ProcessRegistry::global().is_generating()
    }

    /// Run one bounded dream cycle using the configured ONNX MiniLM embedder
    /// (and warm local LLM if already `LifecycleState::Ready`).
    pub async fn run_cycle(&self, cancel: &CancellationToken) -> Result<DreamReport> {
        let cfg = self.config_snapshot();
        let embedder = pivon_core::minilm::ensure_active_embedder(&cfg);
        let embed_fn: DreamEmbedFn = match embedder {
            Some(emb) => Arc::new(move |text: &str| {
                emb.embed_text_sync(text)
                    .ok()
                    .map(|vec| (vec, pivon_memory::ONNX_MINILM_MODEL_NAME.to_string()))
            }),
            None => Arc::new(|_| None),
        };
        let allow_warm_llm = ProcessRegistry::global().lifecycle_state() == LifecycleState::Ready;
        self.run_cycle_with(embed_fn, allow_warm_llm, cancel).await
    }

    async fn run_blocking_pass<T, F>(&self, embed_fn: &DreamEmbedFn, work: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(MetadataStore, DreamEmbedFn) -> Result<T> + Send + 'static,
    {
        let store_bg = self.store.clone();
        let emb_bg = embed_fn.clone();
        tokio::task::spawn_blocking(move || work(store_bg, emb_bg)).await?
    }

    /// Core dream cycle runner (also directly testable with deterministic embedders).
    /// A failed cycle also starts the cooldown, so it is not retried on every poll.
    pub async fn run_cycle_with(
        &self,
        embed_fn: DreamEmbedFn,
        allow_warm_llm: bool,
        cancel: &CancellationToken,
    ) -> Result<DreamReport> {
        let result = self.run_passes(embed_fn, allow_warm_llm, cancel).await;
        if let Err(error) = &result {
            warn!("Dream cycle failed: {error:#}");
            self.last_dream_unix
                .store(unix_now_secs(), Ordering::Relaxed);
        }
        result
    }

    async fn run_passes(
        &self,
        embed_fn: DreamEmbedFn,
        allow_warm_llm: bool,
        cancel: &CancellationToken,
    ) -> Result<DreamReport> {
        let started = Instant::now();
        let mut report = DreamReport::default();

        // Pass 1a: Backfill missing MiniLM vectors on `episodic_turns`.
        if Self::is_preempted(cancel) {
            report.preempted = true;
            return Ok(report);
        }
        report.embedded = self
            .run_blocking_pass(&embed_fn, |store, emb| {
                store.backfill_episodic_embeddings(MAX_BACKFILL_PER_CYCLE, |t| emb(t))
            })
            .await?;

        // Pass 1b: Index verified action-tool outcomes into episodic FTS + vectors.
        if Self::is_preempted(cancel) {
            report.preempted = true;
            return Ok(report);
        }
        report.tool_outcomes_indexed = self
            .run_blocking_pass(&embed_fn, |store, emb| {
                store.index_verified_tool_outcomes(MAX_TOOL_OUTCOMES_PER_CYCLE, |t| emb(t))
            })
            .await?;

        // Pass 2: Dedup near-identical pending memory candidates and find
        // high-overlap (candidate, confirmed) pairs for optional warm-LLM check.
        if Self::is_preempted(cancel) {
            report.preempted = true;
            return Ok(report);
        }
        let (deduped, reconcile_pairs) = self
            .run_blocking_pass(&embed_fn, |store, emb| {
                dedup_and_cluster_candidates(&store, &emb)
            })
            .await?;
        report.deduped = deduped;

        // Pass 3: Warm-LLM NOOP reconciliation (Thinking::Off, strictly never
        // auto-approves; only dismisses confirmed-redundant pending candidates).
        if allow_warm_llm && !reconcile_pairs.is_empty() && !Self::is_preempted(cancel) {
            report.reconciled = self
                .reconcile_candidates_with_warm_llm(&reconcile_pairs, cancel)
                .await;
        }

        report.preempted = Self::is_preempted(cancel);
        report.duration_ms = started.elapsed().as_millis() as u64;
        let now_ts = unix_now_secs();
        self.last_dream_unix.store(now_ts, Ordering::Relaxed);
        if let Err(error) = self
            .store
            .set_dream_state(LAST_DREAM_KEY, &now_ts.to_string())
        {
            warn!("Failed to persist last dream time: {error:#}");
        }

        if report.total_work() > 0 {
            self.journal.record_event(
                JournalEventType::DreamCycleCompleted {
                    embedded: report.embedded,
                    tool_outcomes_indexed: report.tool_outcomes_indexed,
                    deduped: report.deduped,
                    reconciled: report.reconciled,
                    duration_ms: report.duration_ms,
                },
                format!(
                    "Idle dream cycle optimized memory in {} ms (embedded={}, tools={}, deduped={}, reconciled={}).",
                    report.duration_ms,
                    report.embedded,
                    report.tool_outcomes_indexed,
                    report.deduped,
                    report.reconciled,
                ),
            );
            info!(
                "Dream cycle completed in {} ms: embedded={}, tools={}, deduped={}, reconciled={}",
                report.duration_ms,
                report.embedded,
                report.tool_outcomes_indexed,
                report.deduped,
                report.reconciled
            );
        } else {
            debug!(
                "Dream cycle found nothing to optimize ({} ms).",
                report.duration_ms
            );
        }

        Ok(report)
    }
}

fn dedup_and_cluster_candidates(
    store: &MetadataStore,
    embed_fn: &DreamEmbedFn,
) -> Result<(usize, Vec<(MemoryRecord, MemoryRecord)>)> {
    let mut candidates = store.list_memories(MemoryFilter {
        scope: None,
        state: Some(MemoryState::Candidate),
        include_forgotten: false,
    })?;
    if candidates.is_empty() {
        return Ok((0, Vec::new()));
    }
    // Keep newest first so older near-duplicates are rejected.
    candidates.sort_by_key(|a| std::cmp::Reverse(a.created_at));
    candidates.truncate(MAX_CANDIDATES_PER_CYCLE);

    let confirmed = store.list_memories(MemoryFilter {
        scope: None,
        state: Some(MemoryState::Confirmed),
        include_forgotten: false,
    })?;

    let cand_vecs: Vec<Option<Vec<f32>>> = candidates
        .iter()
        .map(|c| c.text.as_deref().and_then(|t| embed_fn(t).map(|(v, _)| v)))
        .collect();
    let conf_vecs: Vec<Option<Vec<f32>>> = confirmed
        .iter()
        .map(|c| c.text.as_deref().and_then(|t| embed_fn(t).map(|(v, _)| v)))
        .collect();

    let mut deduped = 0usize;
    let mut rejected_ids = std::collections::HashSet::new();
    let mut reconcile_pairs = Vec::new();

    // 2a. Collapse near-duplicate pending candidates in the same scope.
    for i in 0..candidates.len() {
        if rejected_ids.contains(&candidates[i].id) {
            continue;
        }
        let text_i = candidates[i].text.as_deref().unwrap_or_default().trim();
        if text_i.is_empty() {
            continue;
        }
        for j in (i + 1)..candidates.len() {
            if rejected_ids.contains(&candidates[j].id)
                || candidates[i].scope != candidates[j].scope
            {
                continue;
            }
            let text_j = candidates[j].text.as_deref().unwrap_or_default().trim();
            let text_match = !text_j.is_empty() && text_i.eq_ignore_ascii_case(text_j);
            let vec_sim = match (&cand_vecs[i], &cand_vecs[j]) {
                (Some(a), Some(b)) => cosine_sim(a, b),
                _ => 0.0,
            };
            if (text_match || vec_sim >= DUPLICATE_COSINE_THRESHOLD)
                && matches!(
                    store.dismiss_duplicate_candidate(&candidates[j].id),
                    Ok(true)
                )
            {
                rejected_ids.insert(candidates[j].id.clone());
                deduped += 1;
            }
        }
    }

    // 2b. Compare surviving candidates against confirmed memories in the same scope.
    for (i, cand) in candidates.iter().enumerate() {
        if rejected_ids.contains(&cand.id) {
            continue;
        }
        let cand_text = cand.text.as_deref().unwrap_or_default().trim();
        if cand_text.is_empty() {
            continue;
        }
        let mut best_confirmed: Option<(f32, &MemoryRecord)> = None;
        for (k, conf) in confirmed.iter().enumerate() {
            if cand.scope != conf.scope {
                continue;
            }
            let conf_text = conf.text.as_deref().unwrap_or_default().trim();
            let text_match = !conf_text.is_empty() && cand_text.eq_ignore_ascii_case(conf_text);
            let sim = if text_match {
                1.0
            } else {
                match (&cand_vecs[i], &conf_vecs[k]) {
                    (Some(a), Some(b)) => cosine_sim(a, b),
                    _ => 0.0,
                }
            };
            if sim >= DUPLICATE_COSINE_THRESHOLD {
                if matches!(store.dismiss_duplicate_candidate(&cand.id), Ok(true)) {
                    rejected_ids.insert(cand.id.clone());
                    deduped += 1;
                }
                best_confirmed = None;
                break;
            }
            if sim >= RECONCILE_MIN_COSINE && best_confirmed.is_none_or(|(best_s, _)| sim > best_s)
            {
                best_confirmed = Some((sim, conf));
            }
        }
        if let Some((_, conf)) = best_confirmed {
            if reconcile_pairs.len() < MAX_RECONCILE_PAIRS_PER_CYCLE {
                reconcile_pairs.push((cand.clone(), conf.clone()));
            }
        }
    }

    Ok((deduped, reconcile_pairs))
}

impl Dreamer {
    async fn reconcile_candidates_with_warm_llm(
        &self,
        pairs: &[(MemoryRecord, MemoryRecord)],
        cancel: &CancellationToken,
    ) -> usize {
        // Re-check immediately before Pass 3 so a Sleep triggered during Passes
        // 1-2 is never reversed by waking the engine.
        if ProcessRegistry::global().lifecycle_state() != LifecycleState::Ready {
            return 0;
        }
        let mut cfg = self.config_snapshot();
        cfg.disable_thinking = true;
        cfg.thinking_level = 0;
        let engine = match InferenceEngine::connect_if_ready(&cfg).await {
            Ok(Some(engine)) => engine,
            _ => return 0,
        };

        let mut reconciled = 0usize;
        for (cand, existing) in pairs {
            if Self::is_preempted(cancel)
                || ProcessRegistry::global().lifecycle_state() != LifecycleState::Ready
            {
                break;
            }
            let (Some(existing_text), Some(cand_text)) =
                (existing.text.as_deref(), cand.text.as_deref())
            else {
                continue;
            };
            let prompt = format!(
                "Compare two user memory statements.\nExisting saved memory: {}\nNew candidate: {}\n\nReply with exactly one word:\n- NOOP if the new candidate adds no new or updated fact beyond the existing memory.\n- KEEP if the new candidate updates, contradicts, or adds distinct information.",
                existing_text, cand_text
            );
            let msgs = vec![
                ChatMessage::system("You classify memory candidates strictly as NOOP or KEEP."),
                ChatMessage::user(prompt),
            ];
            if let Ok(reply) = engine.chat_background(msgs).await {
                if reply.trim().to_ascii_uppercase().starts_with("NOOP")
                    && matches!(self.store.dismiss_duplicate_candidate(&cand.id), Ok(true))
                {
                    reconciled += 1;
                }
            }
        }
        reconciled
    }
}

fn cosine_sim(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let (mut dot, mut na, mut nb) = (0.0f32, 0.0f32, 0.0f32);
    for (&x, &y) in a.iter().zip(b.iter()) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    let denom = na.sqrt() * nb.sqrt();
    if denom > 1e-9 {
        dot / denom
    } else {
        0.0
    }
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pivon_memory::metadata::explicit_memory::{MemoryCandidateCreation, NewMemoryCandidate};
    use pivon_memory::{
        MemoryProvenance, MemoryScope, MessageRecord, NewMemory, ToolOutcomeStatus,
    };

    #[tokio::test]
    async fn dreamer_backfills_vectors_indexes_verified_tools_and_dedups_candidates() {
        let store = MetadataStore::open_in_memory().unwrap();
        store
            .create_session("s1", None, "Dream Test", None)
            .unwrap();

        // 1. Unembedded episodic turn (lazy lexical backfill)
        let u1 = MessageRecord {
            id: "u1".to_string(),
            session_id: "s1".to_string(),
            parent_message_id: None,
            role: "user".to_string(),
            content: Some("My staging server runs on port 6432.".to_string()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            token_count: 10,
            created_at: 100,
            scrubbed: false,
        };
        store.add_session_message(&u1).unwrap();
        store.index_episodic_turn(&u1, None).unwrap();

        // 2. Verified tool outcome (should be indexed) + Denied tool outcome (must NOT be indexed)
        let t_ok = MessageRecord {
            id: "t_ok".to_string(),
            session_id: "s1".to_string(),
            parent_message_id: Some("u1".to_string()),
            role: "tool".to_string(),
            content: Some("Wrote notes/release_plan.md (128 bytes)".to_string()),
            name: Some("write_file".to_string()),
            tool_call_id: Some("call_1".to_string()),
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: Some(ToolOutcomeStatus::VerifiedSuccess),
            token_count: 10,
            created_at: 101,
            scrubbed: false,
        };
        let t_denied = MessageRecord {
            id: "t_denied".to_string(),
            session_id: "s1".to_string(),
            parent_message_id: Some("t_ok".to_string()),
            role: "tool".to_string(),
            content: Some("Denied write to secret_plan.md".to_string()),
            name: Some("write_file".to_string()),
            tool_call_id: Some("call_2".to_string()),
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: Some(ToolOutcomeStatus::Denied),
            token_count: 10,
            created_at: 102,
            scrubbed: false,
        };
        store.add_session_message(&t_ok).unwrap();
        store.add_session_message(&t_denied).unwrap();

        // 3. Confirmed memory + semantically near-duplicate pending candidate in same scope
        //    (different wording so exact-string dedup does not drop it, but MiniLM cosine >= 0.92)
        store
            .remember_memory(NewMemory {
                scope: MemoryScope::Global,
                key: "staging_port".to_string(),
                text: "My staging server runs on port 6432.".to_string(),
                provenance: MemoryProvenance::ExplicitUser,
                source_session_id: Some("s1".to_string()),
                source_message_id: Some("u1".to_string()),
            })
            .unwrap();
        let u2 = MessageRecord {
            id: "u2".to_string(),
            session_id: "s1".to_string(),
            parent_message_id: Some("t_denied".to_string()),
            role: "user".to_string(),
            content: Some("Our staging server uses port 6432.".to_string()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            token_count: 10,
            created_at: 103,
            scrubbed: false,
        };
        store.add_session_message(&u2).unwrap();
        let epoch = store.memory_revision_epoch().unwrap();
        let created = store
            .create_conversation_memory_candidates(
                "s1",
                "u2",
                &epoch,
                vec![NewMemoryCandidate {
                    key: "staging_port_dup".to_string(),
                    text: "Our staging server uses port 6432.".to_string(),
                    evidence: "Our staging server uses port 6432.".to_string(),
                }],
            )
            .unwrap();
        assert!(matches!(created, MemoryCandidateCreation::Created(ref v) if v.len() == 1));

        let journal = Arc::new(AppJournal::new(
            64,
            std::env::temp_dir().join("pivon-dream-test.log"),
        ));
        let dreamer = Dreamer::new(store.clone(), journal, PivonConfig::default());
        let embed_fn: DreamEmbedFn =
            Arc::new(|_| Some((vec![1.0, 0.0, 0.0], "test-minilm".to_string())));
        let cancel = CancellationToken::new();

        let report = dreamer
            .run_cycle_with(embed_fn, false, &cancel)
            .await
            .unwrap();
        assert_eq!(report.embedded, 1);
        assert_eq!(report.tool_outcomes_indexed, 1);
        assert_eq!(report.deduped, 1);
        assert!(!report.preempted);

        // Verified tool outcome is now searchable via episodic recall; denied one is NOT.
        let hits = store
            .search_episodic_history_excluding(
                "s1",
                Some("t_denied"),
                "release_plan.md",
                None,
                5,
                None,
            )
            .unwrap();
        assert!(hits.iter().any(|h| h.message_id == "t_ok"));
        let denied_hits = store
            .search_episodic_history_excluding("s1", Some("t_denied"), "secret_plan", None, 5, None)
            .unwrap();
        assert!(denied_hits.is_empty());
    }

    #[tokio::test]
    async fn a_failed_cycle_starts_the_cooldown() {
        let store = MetadataStore::open_in_memory().unwrap();
        store.create_session("s1", None, "Chat", None).unwrap();
        let journal = Arc::new(AppJournal::new(
            16,
            std::env::temp_dir().join("pivon-dream-failed.log"),
        ));
        let dreamer = Dreamer::new(store.clone(), journal, PivonConfig::default());
        assert!(dreamer.cooldown_elapsed(3600));
        let turn = MessageRecord {
            id: "u1".to_string(),
            session_id: "s1".to_string(),
            parent_message_id: None,
            role: "user".to_string(),
            content: Some("My staging server runs on port 6432.".to_string()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            token_count: 10,
            created_at: 100,
            scrubbed: false,
        };
        store.add_session_message(&turn).unwrap();
        store.index_episodic_turn(&turn, None).unwrap();
        let embed_fn: DreamEmbedFn = Arc::new(|_| panic!("embedder crashed"));
        assert!(dreamer
            .run_cycle_with(embed_fn, false, &CancellationToken::new())
            .await
            .is_err());
        assert!(!dreamer.cooldown_elapsed(3600));
    }

    #[tokio::test]
    async fn dreamer_respects_cancellation_immediately() {
        let store = MetadataStore::open_in_memory().unwrap();
        let journal = Arc::new(AppJournal::new(
            16,
            std::env::temp_dir().join("pivon-dream-cancel.log"),
        ));
        let dreamer = Dreamer::new(store, journal, PivonConfig::default());
        let cancel = CancellationToken::new();
        cancel.cancel();

        let embed_fn: DreamEmbedFn = Arc::new(|_| Some((vec![1.0], "test".to_string())));
        let report = dreamer
            .run_cycle_with(embed_fn, false, &cancel)
            .await
            .unwrap();
        assert!(report.preempted);
        assert_eq!(report.total_work(), 0);
    }

    #[tokio::test]
    #[ignore = "uses locally installed ONNX MiniLM weights for live dreaming eval"]
    async fn live_minilm_dreaming_eval() {
        let minilm_dir = std::path::PathBuf::from(std::env::var("HOME").unwrap()).join(
            "Projects/local-model-storage/embedding/paraphrase-multilingual-MiniLM-L12-v2-onnx",
        );
        let embedder = pivon_core::minilm::shared_embedder_at(&minilm_dir)
            .expect("local ONNX MiniLM weights required for live dreaming eval");
        let store = MetadataStore::open_in_memory().unwrap();
        store
            .create_session("s_eval", None, "Dream Eval", None)
            .unwrap();

        // 1. Seed 10 unembedded turns including a Turkish fact (zero lexical overlap with English query)
        let m_tr = MessageRecord {
            id: "m_tr".to_string(),
            session_id: "s_eval".to_string(),
            parent_message_id: None,
            role: "user".to_string(),
            content: Some(
                "Yıllık mimari değerlendirme toplantısı İzmir ofisinde Cuma günü saat 14:00'te yapılacak."
                    .to_string(),
            ),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            token_count: 20,
            created_at: 1000,
            scrubbed: false,
        };
        store.add_session_message(&m_tr).unwrap();
        store.index_episodic_turn(&m_tr, None).unwrap();

        let mut leaf = "m_tr".to_string();
        for i in 1..=9 {
            let id = format!("m_pad_{i}");
            let msg = MessageRecord {
                id: id.clone(),
                session_id: "s_eval".to_string(),
                parent_message_id: Some(leaf.clone()),
                role: "user".to_string(),
                content: Some(format!("Routine status update #{i}: build cache nominal.")),
                name: None,
                tool_call_id: None,
                tool_calls_json: None,
                sources_json: None,
                attachments_json: None,
                tool_outcome: None,
                token_count: 10,
                created_at: 1000 + i,
                scrubbed: false,
            };
            store.add_session_message(&msg).unwrap();
            store.index_episodic_turn(&msg, None).unwrap();
            leaf = id;
        }

        // 2. Seed verified tool outcome + denied tool outcome
        let t_ok = MessageRecord {
            id: "t_write_ok".to_string(),
            session_id: "s_eval".to_string(),
            parent_message_id: Some(leaf.clone()),
            role: "tool".to_string(),
            content: Some("Wrote deployment/nginx_prod.conf (412 bytes)".to_string()),
            name: Some("write_file".to_string()),
            tool_call_id: Some("c1".to_string()),
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: Some(ToolOutcomeStatus::VerifiedSuccess),
            token_count: 10,
            created_at: 1020,
            scrubbed: false,
        };
        let t_denied = MessageRecord {
            id: "t_write_denied".to_string(),
            session_id: "s_eval".to_string(),
            parent_message_id: Some("t_write_ok".to_string()),
            role: "tool".to_string(),
            content: Some("Denied write to secrets_vault.env".to_string()),
            name: Some("write_file".to_string()),
            tool_call_id: Some("c2".to_string()),
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: Some(ToolOutcomeStatus::Denied),
            token_count: 10,
            created_at: 1021,
            scrubbed: false,
        };
        store.add_session_message(&t_ok).unwrap();
        store.add_session_message(&t_denied).unwrap();
        leaf = "t_write_denied".to_string();

        // 3. Seed confirmed memory + near-duplicate rephrased candidate + distinct candidate
        let u_mem = MessageRecord {
            id: "u_mem".to_string(),
            session_id: "s_eval".to_string(),
            parent_message_id: Some(leaf.clone()),
            role: "user".to_string(),
            content: Some(
                "Our staging database is running on port 6432. I prefer Ethiopian coffee."
                    .to_string(),
            ),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            token_count: 16,
            created_at: 1030,
            scrubbed: false,
        };
        store.add_session_message(&u_mem).unwrap();
        leaf = "u_mem".to_string();

        store
            .remember_memory(NewMemory {
                scope: MemoryScope::Global,
                key: "db_port".to_string(),
                text: "My staging database runs on port 6432.".to_string(),
                provenance: MemoryProvenance::ExplicitUser,
                source_session_id: Some("s_eval".to_string()),
                source_message_id: Some("m_pad_1".to_string()),
            })
            .unwrap();
        let epoch = store.memory_revision_epoch().unwrap();
        store
            .create_conversation_memory_candidates(
                "s_eval",
                "u_mem",
                &epoch,
                vec![
                    NewMemoryCandidate {
                        key: "db_port_rephrased".to_string(),
                        text: "Our staging database is running on port 6432.".to_string(),
                        evidence: "Our staging database is running on port 6432.".to_string(),
                    },
                    NewMemoryCandidate {
                        key: "coffee_pref".to_string(),
                        text: "I prefer Ethiopian coffee.".to_string(),
                        evidence: "I prefer Ethiopian coffee.".to_string(),
                    },
                ],
            )
            .unwrap();

        // Measure BEFORE dream
        let q_xling = "Which city is the annual architecture review meeting held in?";
        let q_xling_vec = embedder.embed_text_sync(q_xling).unwrap();
        let before_xling = store
            .search_episodic_history_excluding(
                "s_eval",
                Some(&leaf),
                q_xling,
                Some(&q_xling_vec),
                5,
                None,
            )
            .unwrap();
        let before_tool = store
            .search_episodic_history_excluding(
                "s_eval",
                Some(&leaf),
                "nginx_prod.conf",
                None,
                5,
                None,
            )
            .unwrap();
        let before_cands = store
            .list_memories(MemoryFilter {
                scope: None,
                state: Some(MemoryState::Candidate),
                include_forgotten: false,
            })
            .unwrap()
            .len();

        // Run ONE real ONNX MiniLM dream cycle
        let journal = Arc::new(AppJournal::new(
            64,
            std::env::temp_dir().join("pivon-dream-live-eval.log"),
        ));
        let dreamer = Dreamer::new(store.clone(), journal, PivonConfig::default());
        let emb_clone = embedder.clone();
        let embed_fn: DreamEmbedFn = Arc::new(move |text: &str| {
            emb_clone
                .embed_text_sync(text)
                .ok()
                .map(|v| (v, "minilm-l12-v2-int8".to_string()))
        });
        let cancel = CancellationToken::new();
        let report = dreamer
            .run_cycle_with(embed_fn, false, &cancel)
            .await
            .unwrap();

        // Measure AFTER dream
        let after_xling = store
            .search_episodic_history_excluding(
                "s_eval",
                Some(&leaf),
                q_xling,
                Some(&q_xling_vec),
                5,
                None,
            )
            .unwrap();
        let after_tool = store
            .search_episodic_history_excluding(
                "s_eval",
                Some(&leaf),
                "nginx_prod.conf",
                None,
                5,
                None,
            )
            .unwrap();
        let after_denied = store
            .search_episodic_history_excluding(
                "s_eval",
                Some(&leaf),
                "secrets_vault",
                None,
                5,
                None,
            )
            .unwrap();
        let after_cands = store
            .list_memories(MemoryFilter {
                scope: None,
                state: Some(MemoryState::Candidate),
                include_forgotten: false,
            })
            .unwrap();

        println!(
            "LIVE_DREAM_EVAL report={report:?} | xling_before={} xling_after={} | tool_before={} tool_after={} denied_after={} | cands_before={} cands_after={}",
            before_xling.iter().any(|h| h.message_id == "m_tr"),
            after_xling.iter().any(|h| h.message_id == "m_tr"),
            before_tool.iter().any(|h| h.message_id == "t_write_ok"),
            after_tool.iter().any(|h| h.message_id == "t_write_ok"),
            after_denied.len(),
            before_cands,
            after_cands.len(),
        );

        assert!(!before_xling.iter().any(|h| h.message_id == "m_tr"));
        assert!(after_xling.iter().any(|h| h.message_id == "m_tr"));
        assert!(after_tool.iter().any(|h| h.message_id == "t_write_ok"));
        assert!(after_denied.is_empty());
        assert_eq!(before_cands, 2);
        assert_eq!(after_cands.len(), 1);
        assert_eq!(after_cands[0].key.as_deref(), Some("coffee_pref"));
    }

    #[tokio::test]
    async fn dreamer_set_config_updates_live_and_pass3_never_wakes_sleeping_engine() {
        let store = MetadataStore::open_in_memory().unwrap();
        let journal = Arc::new(AppJournal::new(
            16,
            std::env::temp_dir().join("pivon-dream-c8-test.log"),
        ));
        let mut cfg = PivonConfig {
            dream_enabled: true,
            dream_idle_secs: 0,
            dream_cooldown_secs: 0,
            ..PivonConfig::default()
        };

        let dreamer = Dreamer::new(store.clone(), journal.clone(), cfg.clone());
        let sleep_wake = SleepWakeController::new(300, journal);
        let monitor = ResourceMonitor::new(1000, None);

        // Live toggle off -> can_dream immediately reflects false.
        cfg.dream_enabled = false;
        dreamer.set_config(cfg);
        assert!(!dreamer.can_dream(&sleep_wake, &monitor));

        // Even if allow_warm_llm was true, Pass 3 must return 0 without waking
        // when LifecycleState != Ready.
        let cancel = CancellationToken::new();
        let c1 = MemoryRecord {
            id: "c1".into(),
            key: None,
            text: Some("User likes tea".into()),
            scope: MemoryScope::Global,
            state: MemoryState::Candidate,
            provenance: MemoryProvenance::Conversation,
            source_session_id: None,
            source_message_id: None,
            revision: 1,
            created_at: 1,
            updated_at: 1,
        };
        let c2 = MemoryRecord {
            id: "c2".into(),
            state: MemoryState::Confirmed,
            ..c1.clone()
        };
        assert_eq!(
            dreamer
                .reconcile_candidates_with_warm_llm(&[(c1, c2)], &cancel)
                .await,
            0
        );
    }
}
