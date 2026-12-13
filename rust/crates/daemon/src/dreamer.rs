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
use pivon_core::process::{LifecycleState, ProcessRegistry};
use pivon_memory::{MemoryFilter, MemoryState, MetadataStore};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

const MAX_BACKFILL_PER_CYCLE: usize = 25;
const MAX_TOOL_OUTCOMES_PER_CYCLE: usize = 25;
const MAX_CANDIDATES_PER_CYCLE: usize = 20;
const DUPLICATE_COSINE_THRESHOLD: f32 = 0.92;
const LAST_DREAM_KEY: &str = "last_dream_unix_secs";

/// Outcome counters for one bounded dream cycle.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DreamReport {
    pub embedded: usize,
    pub tool_outcomes_indexed: usize,
    pub deduped: usize,
    pub preempted: bool,
    pub duration_ms: u64,
}

impl DreamReport {
    pub fn total_work(&self) -> usize {
        self.embedded + self.tool_outcomes_indexed + self.deduped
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
    cooldown_persist_failure_reported: AtomicBool,
}

impl Dreamer {
    pub fn new(store: MetadataStore, journal: Arc<AppJournal>, config: PivonConfig) -> Self {
        Self {
            store,
            journal,
            config: Arc::new(RwLock::new(config)),
            heavy_load_polls: AtomicU32::new(0),
            last_dream_unix: AtomicU64::new(0),
            cooldown_persist_failure_reported: AtomicBool::new(false),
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
        // Sleep counts as preemption at every gate (before embedder
        // acquisition and between batches): a sleeping lifecycle is the
        // same signal SleepWakeController::is_sleeping reports.
        cancel.is_cancelled()
            || ProcessRegistry::global().is_generating()
            || ProcessRegistry::global().lifecycle_state() == LifecycleState::Unloaded
    }

    /// Run one bounded dream cycle using the configured ONNX MiniLM embedder.
    ///
    /// Sleep, foreground generation, and cancellation are checked before
    /// the embedder is acquired: a preempted entry acquires it zero times
    /// but still records the attempt through the shared completion path.
    pub async fn run_cycle(&self, cancel: &CancellationToken) -> Result<DreamReport> {
        let cfg = self.config_snapshot();
        self.run_cycle_with_loader(cancel, move || {
            let embedder = pivon_core::minilm::ensure_active_embedder(&cfg);
            match embedder {
                Some(emb) => {
                    let embedding_model_id = emb.embedding_model_id();
                    Arc::new(move |text: &str| {
                        emb.embed_text_sync(text)
                            .ok()
                            .map(|vec| (vec, embedding_model_id.clone()))
                    })
                }
                None => Arc::new(|_| None),
            }
        })
        .await
    }

    /// Entry gate shared by the production loader and tests: the embedder
    /// loader runs only when the cycle is not already preempted.
    async fn run_cycle_with_loader<F>(
        &self,
        cancel: &CancellationToken,
        load_embed_fn: F,
    ) -> Result<DreamReport>
    where
        F: FnOnce() -> DreamEmbedFn,
    {
        if Self::is_preempted(cancel) {
            let mut report = DreamReport { preempted: true, ..Default::default() };
            self.finish_cycle(&mut report, Instant::now(), None);
            return Ok(report);
        }
        let embed_fn = load_embed_fn();
        self.run_cycle_with(embed_fn, cancel).await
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
    /// Every attempted cycle ends in finish_cycle, which persists the
    /// configured cooldown even on early return or pass failure, so the
    /// watchdog never retries a failed cycle on every poll.
    pub async fn run_cycle_with(
        &self,
        embed_fn: DreamEmbedFn,
        cancel: &CancellationToken,
    ) -> Result<DreamReport> {
        let started = Instant::now();
        let mut report = DreamReport::default();
        let result = self.execute_passes(&embed_fn, cancel, &mut report).await;
        let failure = match &result {
            Ok(()) => None,
            Err(error) => Some(format!("{error:#}")),
        };
        self.finish_cycle(&mut report, started, failure.as_deref());
        match result {
            Ok(()) => Ok(report),
            Err(error) => Err(error),
        }
    }

    async fn execute_passes(
        &self,
        embed_fn: &DreamEmbedFn,
        cancel: &CancellationToken,
        report: &mut DreamReport,
    ) -> Result<()> {
        // Pass 1a: Backfill missing MiniLM vectors on episodic_turns.
        if Self::is_preempted(cancel) {
            report.preempted = true;
            return Ok(());
        }
        report.embedded = self
            .run_blocking_pass(embed_fn, |store, emb| {
                store.backfill_episodic_embeddings(MAX_BACKFILL_PER_CYCLE, |t| emb(t))
            })
            .await?;

        // Pass 1b: Index verified action-tool outcomes into episodic FTS + vectors.
        if Self::is_preempted(cancel) {
            report.preempted = true;
            return Ok(());
        }
        report.tool_outcomes_indexed = self
            .run_blocking_pass(embed_fn, |store, emb| {
                store.index_verified_tool_outcomes(MAX_TOOL_OUTCOMES_PER_CYCLE, |t| emb(t))
            })
            .await?;

        // Pass 2: Deterministically dedup near-identical pending memory
        // candidates. Candidates at or above the duplicate threshold are
        // dismissed; anything below it stays untouched for user review.
        // No model judges candidates here, and none is ever auto-approved.
        if Self::is_preempted(cancel) {
            report.preempted = true;
            return Ok(());
        }
        report.deduped = self
            .run_blocking_pass(embed_fn, |store, emb| dedup_candidates(&store, &emb))
            .await?;

        report.preempted = Self::is_preempted(cancel);
        Ok(())
    }

    /// The single completion path for every attempted cycle: stamps the
    /// duration, persists the cooldown (retaining the in-memory value and
    /// reporting only once if persistence fails), and records the outcome.
    /// Beyond the one metadata write the success path already performed,
    /// it never delays foreground work.
    fn finish_cycle(&self, report: &mut DreamReport, started: Instant, failure: Option<&str>) {
        report.duration_ms = started.elapsed().as_millis() as u64;
        let now_ts = unix_now_secs();
        self.persist_cooldown(now_ts, |store, key, value| {
            store.set_dream_state(key, value)
        });

        if let Some(error) = failure {
            warn!(
                "Dream cycle failed in {} ms (embedded={}, tools={}, deduped={}): {}",
                report.duration_ms,
                report.embedded,
                report.tool_outcomes_indexed,
                report.deduped,
                error
            );
            self.journal.record_event(
                JournalEventType::Error {
                    message: format!("dream cycle failed: {error}"),
                },
                format!(
                    "Dream cycle failed in {} ms (embedded={}, tools={}, deduped={}); cooldown persisted.",
                    report.duration_ms, report.embedded, report.tool_outcomes_indexed, report.deduped
                ),
            );
            return;
        }

        if report.preempted {
            warn!(
                "Dream cycle preempted in {} ms (embedded={}, tools={}, deduped={}); cooldown persisted.",
                report.duration_ms, report.embedded, report.tool_outcomes_indexed, report.deduped
            );
            if report.total_work() > 0 {
                self.record_completed(report, "preempted");
            }
            return;
        }

        if report.total_work() > 0 {
            self.record_completed(report, "completed");
            info!(
                "Dream cycle completed in {} ms: embedded={}, tools={}, deduped={}",
                report.duration_ms, report.embedded, report.tool_outcomes_indexed, report.deduped
            );
        } else {
            debug!(
                "Dream cycle found nothing to optimize ({} ms).",
                report.duration_ms
            );
        }
    }

    fn record_completed(&self, report: &DreamReport, status: &str) {
        self.journal.record_event(
            JournalEventType::DreamCycleCompleted {
                embedded: report.embedded,
                tool_outcomes_indexed: report.tool_outcomes_indexed,
                deduped: report.deduped,
                duration_ms: report.duration_ms,
            },
            format!(
                "Idle dream cycle {} in {} ms (embedded={}, tools={}, deduped={}).",
                status,
                report.duration_ms,
                report.embedded,
                report.tool_outcomes_indexed,
                report.deduped
            ),
        );
    }

    /// Persist the cooldown timestamp. The in-memory value is always kept,
    /// so a failed write still throttles retries in this process; the
    /// failure is reported once until a later write succeeds.
    fn persist_cooldown<F>(&self, now_ts: u64, persist: F)
    where
        F: FnOnce(&MetadataStore, &str, &str) -> Result<()>,
    {
        self.last_dream_unix.store(now_ts, Ordering::Relaxed);
        match persist(&self.store, LAST_DREAM_KEY, &now_ts.to_string()) {
            Ok(()) => {
                self.cooldown_persist_failure_reported
                    .store(false, Ordering::Relaxed);
            }
            Err(error) => {
                if !self
                    .cooldown_persist_failure_reported
                    .swap(true, Ordering::Relaxed)
                {
                    warn!(
                        "Failed to persist last dream time (in-memory cooldown retained): {error:#}"
                    );
                }
            }
        }
    }
}

fn dedup_candidates(store: &MetadataStore, embed_fn: &DreamEmbedFn) -> Result<usize> {
    let mut candidates = store.list_memories(MemoryFilter {
        scope: None,
        state: Some(MemoryState::Candidate),
        include_forgotten: false,
    })?;
    if candidates.is_empty() {
        return Ok(0);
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
            if sim >= DUPLICATE_COSINE_THRESHOLD
                && matches!(store.dismiss_duplicate_candidate(&cand.id), Ok(true))
            {
                rejected_ids.insert(cand.id.clone());
                deduped += 1;
                break;
            }
        }
    }

    Ok(deduped)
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
        let _lifecycle = crate::test_fixtures::global_lifecycle_guard().await;
        ProcessRegistry::global().mark_ready_for_test().await;
        let store = MetadataStore::open_in_memory().unwrap();
        store.create_session("s1", None, "Dream Test", None).unwrap();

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
            .run_cycle_with(embed_fn, &cancel)
            .await
            .unwrap();
        assert_eq!(report.embedded, 1);
        assert_eq!(report.tool_outcomes_indexed, 1);
        assert_eq!(report.deduped, 1);
        assert!(!report.preempted);
        assert!(
            store.get_dream_state(LAST_DREAM_KEY).unwrap().is_some(),
            "successful cycle must persist its cooldown"
        );

        // Verified tool outcome is now searchable via episodic recall; denied one is NOT.
        let hits = store
            .search_episodic_history("s1", Some("t_denied"), "release_plan.md", None, 5)
            .unwrap();
        assert!(hits.iter().any(|h| h.message_id == "t_ok"));
        let denied_hits = store
            .search_episodic_history("s1", Some("t_denied"), "secret_plan", None, 5)
            .unwrap();
        assert!(denied_hits.is_empty());
        ProcessRegistry::global().unload_server().await.unwrap();
    }

    #[tokio::test]
    async fn dreamer_respects_cancellation_immediately() {
        let store = MetadataStore::open_in_memory().unwrap();
        let journal = Arc::new(AppJournal::new(
            16,
            std::env::temp_dir().join("pivon-dream-cancel.log"),
        ));
        let dreamer = Dreamer::new(store.clone(), journal, PivonConfig::default());
        let cancel = CancellationToken::new();
        cancel.cancel();

        let embed_fn: DreamEmbedFn = Arc::new(|_| Some((vec![1.0], "test".to_string())));
        let report = dreamer
            .run_cycle_with(embed_fn, &cancel)
            .await
            .unwrap();
        assert!(report.preempted);
        assert_eq!(report.total_work(), 0);
        assert!(
            store.get_dream_state(LAST_DREAM_KEY).unwrap().is_some(),
            "preempted cycle must persist its cooldown"
        );
    }

    #[tokio::test]
    #[ignore = "uses locally installed ONNX MiniLM weights for live dreaming eval"]
    async fn live_minilm_dreaming_eval() {
        let _lifecycle = crate::test_fixtures::global_lifecycle_guard().await;
        ProcessRegistry::global().mark_ready_for_test().await;
        let minilm_dir = std::path::PathBuf::from(std::env::var("HOME").unwrap()).join(
            "Projects/local-model-storage/embedding/paraphrase-multilingual-MiniLM-L12-v2-onnx",
        );
        let embedder = pivon_core::minilm::shared_embedder_at(&minilm_dir)
            .expect("local ONNX MiniLM weights required for live dreaming eval");
        let store = MetadataStore::open_in_memory().unwrap();
        store.create_session("s_eval", None, "Dream Eval", None).unwrap();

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
            .search_episodic_history("s_eval", Some(&leaf), q_xling, Some(&q_xling_vec), 5)
            .unwrap();
        let before_tool = store
            .search_episodic_history("s_eval", Some(&leaf), "nginx_prod.conf", None, 5)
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
            .run_cycle_with(embed_fn, &cancel)
            .await
            .unwrap();

        // Measure AFTER dream
        let after_xling = store
            .search_episodic_history("s_eval", Some(&leaf), q_xling, Some(&q_xling_vec), 5)
            .unwrap();
        let after_tool = store
            .search_episodic_history("s_eval", Some(&leaf), "nginx_prod.conf", None, 5)
            .unwrap();
        let after_denied = store
            .search_episodic_history("s_eval", Some(&leaf), "secrets_vault", None, 5)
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
        ProcessRegistry::global().unload_server().await.unwrap();
    }

    #[tokio::test]
    async fn dreamer_set_config_updates_live_dream_enabled_gate() {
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
    }

    #[tokio::test]
    async fn pre_cancelled_cycle_never_acquires_embedder_and_persists_cooldown() {
        let store = MetadataStore::open_in_memory().unwrap();
        let journal = Arc::new(AppJournal::new(
            16,
            std::env::temp_dir().join("pivon-dream-loader.log"),
        ));
        let dreamer = Dreamer::new(store.clone(), journal.clone(), PivonConfig::default());
        let loads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let loads_in_loader = loads.clone();
        let cancel = CancellationToken::new();
        cancel.cancel();

        let report = dreamer
            .run_cycle_with_loader(&cancel, move || {
                loads_in_loader.fetch_add(1, Ordering::SeqCst);
                let embed_fn: DreamEmbedFn = Arc::new(|_| None);
                embed_fn
            })
            .await
            .unwrap();

        assert_eq!(
            loads.load(Ordering::SeqCst),
            0,
            "pre-cancelled cycle must not acquire the embedder"
        );
        assert!(report.preempted);
        assert_eq!(report.total_work(), 0);
        assert!(
            store.get_dream_state(LAST_DREAM_KEY).unwrap().is_some(),
            "preempted cycle must persist its cooldown"
        );
        let restarted = Dreamer::new(store.clone(), journal, PivonConfig::default());
        assert!(!restarted.cooldown_elapsed(300));
    }

    #[tokio::test]
    async fn failed_pass_persists_cooldown_so_restart_does_not_retry_within_cooldown() {
        let _lifecycle = crate::test_fixtures::global_lifecycle_guard().await;
        ProcessRegistry::global().mark_ready_for_test().await;
        let store = MetadataStore::open_in_memory().unwrap();
        store.create_session("s_fail", None, "Fail Test", None).unwrap();
        let u1 = MessageRecord {
            id: "u1".to_string(),
            session_id: "s_fail".to_string(),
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

        let journal = Arc::new(AppJournal::new(
            16,
            std::env::temp_dir().join("pivon-dream-fail.log"),
        ));
        let dreamer = Dreamer::new(store.clone(), journal.clone(), PivonConfig::default());
        let embed_fn: DreamEmbedFn = Arc::new(|_| panic!("injected dream pass failure"));
        let cancel = CancellationToken::new();

        let result = dreamer.run_cycle_with(embed_fn, &cancel).await;
        assert!(result.is_err(), "injected pass failure must propagate");
        assert!(
            store.get_dream_state(LAST_DREAM_KEY).unwrap().is_some(),
            "failed cycle must persist its cooldown"
        );
        assert!(!dreamer.cooldown_elapsed(300));

        // A restarted dreamer over the same store honors the persisted
        // cooldown instead of retrying on the next watchdog poll.
        let restarted = Dreamer::new(store.clone(), journal, PivonConfig::default());
        assert!(!restarted.cooldown_elapsed(300));
        ProcessRegistry::global().unload_server().await.unwrap();
    }

    #[tokio::test]
    async fn cycle_without_judge_leaves_review_queue_unchanged() {
        let _lifecycle = crate::test_fixtures::global_lifecycle_guard().await;
        ProcessRegistry::global().mark_ready_for_test().await;
        let store = MetadataStore::open_in_memory().unwrap();
        store.create_session("s_review", None, "Review Test", None).unwrap();
        let u1 = MessageRecord {
            id: "u1".to_string(),
            session_id: "s_review".to_string(),
            parent_message_id: None,
            role: "user".to_string(),
            content: Some("Our staging server uses port 6432.".to_string()),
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
        store
            .remember_memory(NewMemory {
                scope: MemoryScope::Global,
                key: "staging_port".to_string(),
                text: "My staging server runs on port 6432.".to_string(),
                provenance: MemoryProvenance::ExplicitUser,
                source_session_id: Some("s_review".to_string()),
                source_message_id: Some("u1".to_string()),
            })
            .unwrap();
        // The candidate needs its own source message: creation is a no-op
        // for any source message already linked to a memory (the confirmed
        // memory above uses u1), so reusing u1 here would silently create
        // no candidate at all.
        let u2 = MessageRecord {
            id: "u2".to_string(),
            session_id: "s_review".to_string(),
            parent_message_id: None,
            role: "user".to_string(),
            content: Some("Our staging server uses port 6432.".to_string()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            token_count: 10,
            created_at: 101,
            scrubbed: false,
        };
        store.add_session_message(&u2).unwrap();
        let epoch = store.memory_revision_epoch().unwrap();
        let created = store
            .create_conversation_memory_candidates(
                "s_review",
                "u2",
                &epoch,
                vec![NewMemoryCandidate {
                    key: "staging_port_rephrased".to_string(),
                    text: "Our staging server uses port 6432.".to_string(),
                    evidence: "Our staging server uses port 6432.".to_string(),
                }],
            )
            .unwrap();
        assert!(matches!(created, MemoryCandidateCreation::Created(ref v) if v.len() == 1));

        let journal = Arc::new(AppJournal::new(
            16,
            std::env::temp_dir().join("pivon-dream-review.log"),
        ));
        let dreamer = Dreamer::new(store.clone(), journal, PivonConfig::default());
        // Cosine 0.8 against the confirmed memory: below the deterministic
        // duplicate threshold, inside the band the removed warm-LLM judge
        // used to claim. With no judge, the candidate must be untouched.
        let embed_fn: DreamEmbedFn = Arc::new(|text: &str| {
            let vector = if text.contains("Our staging") {
                vec![0.8, 0.6]
            } else {
                vec![1.0, 0.0]
            };
            Some((vector, "test-minilm".to_string()))
        });
        let cancel = CancellationToken::new();

        let report = dreamer.run_cycle_with(embed_fn, &cancel).await.unwrap();
        assert_eq!(report.deduped, 0);
        assert!(!report.preempted);

        let candidates = store
            .list_memories(MemoryFilter {
                scope: None,
                state: Some(MemoryState::Candidate),
                include_forgotten: false,
            })
            .unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].key.as_deref(), Some("staging_port_rephrased"));
        assert_eq!(candidates[0].state, MemoryState::Candidate);
        ProcessRegistry::global().unload_server().await.unwrap();
    }

    #[tokio::test]
    async fn cooldown_persist_failure_retains_in_memory_cooldown_and_reports_once() {
        let store = MetadataStore::open_in_memory().unwrap();
        let journal = Arc::new(AppJournal::new(
            16,
            std::env::temp_dir().join("pivon-dream-persist.log"),
        ));
        let dreamer = Dreamer::new(store, journal, PivonConfig::default());
        let now = unix_now_secs();
        assert!(!dreamer.cooldown_persist_failure_reported.load(Ordering::Relaxed));

        dreamer.persist_cooldown(now, |_, _, _| {
            Err(anyhow::anyhow!("injected persistence failure"))
        });
        assert!(dreamer.cooldown_persist_failure_reported.load(Ordering::Relaxed));
        assert_eq!(dreamer.last_dream_unix.load(Ordering::Relaxed), now);
        assert!(!dreamer.cooldown_elapsed(300));

        // The latch stays set: a second failure is not reported again.
        dreamer.persist_cooldown(now, |_, _, _| {
            Err(anyhow::anyhow!("injected persistence failure, again"))
        });
        assert!(dreamer.cooldown_persist_failure_reported.load(Ordering::Relaxed));

        // A successful persist clears the latch so the next failure reports.
        dreamer.persist_cooldown(now, |store, key, value| {
            store.set_dream_state(key, value)
        });
        assert!(!dreamer.cooldown_persist_failure_reported.load(Ordering::Relaxed));
    }
}
