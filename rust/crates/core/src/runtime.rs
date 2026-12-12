use crate::config::PivonConfig;
use anyhow::{bail, Context, Result};
use pivon_memory::{
    ChunkerConfig, EmbeddingProvider, MetadataStore, OnnxMiniLmEmbedder, RagPipeline, TrustStore,
    UnavailableEmbedder,
};
use pivon_tools::{
    native_tools_with_context, HardwareDiagnostics, HardwareDiagnosticsReader, NativeToolContext,
    Tool,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Policy inputs shared by all native-tool runtimes.
#[derive(Debug, Clone, Copy)]
pub struct RuntimePolicy {
    pub trust_weight: f64,
}

#[derive(Debug, Default)]
struct RuntimePolicyState {
    trust_weight: std::sync::atomic::AtomicU64,
}

impl RuntimePolicyState {
    fn new(trust_weight: f64) -> Self {
        Self {
            trust_weight: std::sync::atomic::AtomicU64::new(trust_weight.clamp(0.0, 1.0).to_bits()),
        }
    }

    fn trust_weight(&self) -> f64 {
        f64::from_bits(self.trust_weight.load(std::sync::atomic::Ordering::Acquire))
    }
}

/// Rust-owned saved-versus-active configuration state for runtime consumers.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RuntimeConfigStatus {
    pub active_revision: u64,
    pub saved_revision: u64,
    pub active_data_dir: String,
    pub saved_data_dir: String,
    pub active_chunk_size_tokens: usize,
    pub saved_chunk_size_tokens: usize,
    pub active_chunk_overlap_tokens: usize,
    pub saved_chunk_overlap_tokens: usize,
    pub active_internet_enabled: bool,
    pub saved_internet_enabled: bool,
    pub active_trust_weight: f64,
    pub saved_trust_weight: f64,
    pub replacement_pending: bool,
    pub restart_required: bool,
    pub pending_reason: Option<String>,
}

/// Resolved embedding backend selection shared by runtime construction and Setup probes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmbeddingBackendSelection {
    /// In-process ONNX MiniLM embedder at `dir` (no background server required).
    OnnxMiniLm { dir: PathBuf },
    /// ONNX MiniLM weights are not installed yet.
    Missing,
}

/// Pure, side-effect-free embedding backend resolver shared by runtime construction
/// and Setup readiness probes. Never spawns processes or loads weights.
pub fn resolve_embedding_backend(config: &PivonConfig) -> EmbeddingBackendSelection {
    match crate::minilm::resolve_onnx_minilm_dir(config) {
        Some(dir) => EmbeddingBackendSelection::OnnxMiniLm { dir },
        None => EmbeddingBackendSelection::Missing,
    }
}

/// Build the embedder for the configured embedding engine.
///
/// Missing ONNX MiniLM weights never block chat: RAG reports the missing
/// dependency until the user downloads MiniLM.
///
/// This is side-effect free with respect to the process-wide active
/// embedder: speculative replacements must not flip the active instance.
/// Publication happens only when a runtime selection commits
/// (RuntimeServices::publish_embedder).
struct BuiltEmbedder {
    provider: Arc<dyn EmbeddingProvider>,
    onnx: Option<Arc<OnnxMiniLmEmbedder>>,
    embedding_model_id: String,
}

fn identity_key(identity: &pivon_memory::EmbeddingIdentity) -> String {
    serde_json::to_string(identity).expect("EmbeddingIdentity is serializable")
}

fn build_embedder(config: &PivonConfig) -> Result<BuiltEmbedder> {
    if let EmbeddingBackendSelection::OnnxMiniLm { dir } = resolve_embedding_backend(config) {
        if let Ok(onnx) = crate::minilm::shared_embedder_at(&dir) {
            let embedding_model_id = onnx.embedding_model_id();
            let provider: Arc<dyn EmbeddingProvider> = Arc::clone(&onnx);
            return Ok(BuiltEmbedder {
                provider,
                onnx: Some(onnx),
                embedding_model_id,
            });
        }
    }
    let provider: Arc<dyn EmbeddingProvider> = Arc::new(UnavailableEmbedder::new(
        "Local RAG requires the MiniLM embedding model (download it in Setup or Settings).",
    ));
    let embedding_model_id = identity_key(&provider.identity());
    Ok(BuiltEmbedder {
        provider,
        onnx: None,
        embedding_model_id,
    })
}

/// One configured owner for SQLite metadata and the active RAG index.
#[derive(Clone)]
pub struct RuntimeServices {
    metadata_store: MetadataStore,
    trust_store: TrustStore,
    rag_pipeline: Arc<RagPipeline>,
    onnx_embedder: Option<Arc<OnnxMiniLmEmbedder>>,
    embedding_model_id: String,
    policy: Arc<RuntimePolicyState>,
    path_policy: Option<Arc<pivon_tools::PathPolicy>>,
    weekday_rules: Option<Arc<crate::extras::WeekdayRules>>,
}

impl RuntimeServices {
    /// Build services from resolved configuration and an already-open metadata store.
    pub fn new(
        config: &PivonConfig,
        metadata_store: MetadataStore,
        policy: RuntimePolicy,
    ) -> Result<Self> {
        Self::new_inner(config, metadata_store, policy, true)
    }

    fn new_inner(
        config: &PivonConfig,
        metadata_store: MetadataStore,
        policy: RuntimePolicy,
        publish: bool,
    ) -> Result<Self> {
        validate_runtime_config(config)?;
        let trust_store = TrustStore::from_metadata_store(&metadata_store)
            .context("failed to initialize source-trust storage for runtime")?;
        let data_dir = config.resolve_data_dir();
        let vector_path = data_dir.join("vectors").join("index.tvec");
        let built = build_embedder(config)?;
        let rag_pipeline = Arc::new(RagPipeline::with_metadata_store_provider(
            Some(&vector_path),
            metadata_store.clone(),
            built.provider,
            ChunkerConfig {
                max_chunk_tokens: config.chunk_size_tokens,
                overlap_tokens: config.chunk_overlap_tokens,
            },
        )?);
        let services = Self {
            metadata_store,
            trust_store,
            rag_pipeline,
            onnx_embedder: built.onnx,
            embedding_model_id: built.embedding_model_id,
            policy: Arc::new(RuntimePolicyState::new(policy.trust_weight)),
            path_policy: config.effective_path_policy(),
            weekday_rules: config
                .extra_rules(crate::extras::Module::TurkishDates)
                .map(Arc::new),
        };
        if publish {
            services.publish_embedder();
        }
        Ok(services)
    }

    /// Publish this snapshot's embedder as the process-wide active one.
    /// Called only when a runtime selection commits, so a failed or
    /// superseded speculative replacement leaves the old active embedder
    /// intact. Publishing an unavailable selection clears the stale active.
    fn publish_embedder(&self) {
        crate::minilm::set_active_embedder(self.onnx_embedder.clone());
    }

    /// Full identity key of this snapshot's committed embedder, for episodic
    /// reader/writer reuse checks (never a bare model name).
    pub fn embedding_model_id(&self) -> String {
        self.embedding_model_id.clone()
    }

    /// Rebuild only the storage/embedding owner while preserving the shared
    /// metadata connection. The caller swaps the returned owner atomically,
    /// so existing `Arc` snapshots continue using their original identity.
    /// This is speculative: it does NOT publish the new embedder as active.
    /// The coordinator publishes only if the replacement actually commits.
    pub fn reconfigure(&self, config: &PivonConfig) -> Result<Self> {
        Self::new_inner(
            config,
            self.metadata_store.clone(),
            RuntimePolicy {
                trust_weight: self.trust_weight(),
            },
            false,
        )
    }

    /// Create a cheap owner snapshot with the same storage and RAG pipeline,
    /// but a newly applied trust default for future tool construction.
    pub fn with_policy(&self, policy: RuntimePolicy) -> Self {
        Self {
            metadata_store: self.metadata_store.clone(),
            trust_store: self.trust_store.clone(),
            rag_pipeline: self.rag_pipeline.clone(),
            onnx_embedder: self.onnx_embedder.clone(),
            embedding_model_id: self.embedding_model_id.clone(),
            policy: Arc::new(RuntimePolicyState::new(policy.trust_weight)),
            path_policy: self.path_policy.clone(),
            weekday_rules: self.weekday_rules.clone(),
        }
    }

    pub fn with_path_policy(&self, path_policy: Option<Arc<pivon_tools::PathPolicy>>) -> Self {
        Self {
            metadata_store: self.metadata_store.clone(),
            trust_store: self.trust_store.clone(),
            rag_pipeline: self.rag_pipeline.clone(),
            onnx_embedder: self.onnx_embedder.clone(),
            embedding_model_id: self.embedding_model_id.clone(),
            policy: self.policy.clone(),
            path_policy,
            weekday_rules: self.weekday_rules.clone(),
        }
    }

    pub fn metadata_store(&self) -> MetadataStore {
        self.metadata_store.clone()
    }

    pub fn rag_pipeline(&self) -> Arc<RagPipeline> {
        self.rag_pipeline.clone()
    }

    /// Unload the in-process ONNX MiniLM embedding session owned by this runtime snapshot.
    pub async fn shutdown(&self) {
        self.rag_pipeline.shutdown().await;
    }

    /// Unload the in-process ONNX MiniLM embedding session while replacing a retired owner.
    pub fn shutdown_now(&self) {
        self.rag_pipeline.shutdown_now();
    }

    pub fn native_tools(&self) -> Vec<Arc<dyn Tool>> {
        self.native_tools_for_scope(None, None, None)
    }

    pub fn native_tools_for_scope(
        &self,
        result_scope: Option<pivon_tools::read_result::ResultScopeHandle>,
        approved_batch_plans: Option<pivon_tools::file_batch::ApprovedBatchPlanHandle>,
        path_policy_override: Option<Option<Arc<pivon_tools::PathPolicy>>>,
    ) -> Vec<Arc<dyn Tool>> {
        let hardware_reader: HardwareDiagnosticsReader = Arc::new(|| {
            let inference_pid = crate::process::ProcessRegistry::global().live_server_pid();
            match crate::hardware::poll_gpu_vram_snapshot(inference_pid) {
                Ok(snapshot) => HardwareDiagnostics {
                    status: "available",
                    gpu_name: crate::hardware::detect_gpu_name(),
                    total_vram_mb: Some(snapshot.total_mb),
                    used_vram_mb: Some(snapshot.used_mb),
                    free_vram_mb: Some(snapshot.free_mb),
                    inference_process_vram_mb: snapshot.llama_server_used_mb,
                    other_process_vram_mb: snapshot.external_used_mb,
                    gpu_utilization_pct: snapshot.gpu_utilization_pct,
                    sampled_at_unix_ms: Some(snapshot.sampled_at_unix_ms),
                },
                Err(_) => HardwareDiagnostics::unavailable(),
            }
        });
        let embedding_model_id = if self.onnx_embedder.is_some() {
            Some(self.embedding_model_id.clone())
        } else {
            None
        };
        let onnx_embedder = self.onnx_embedder.clone();
        let query_embedder: pivon_tools::recall_history::QueryEmbedderFn =
            Arc::new(move |query: &str| {
                onnx_embedder
                    .as_ref()
                    .and_then(|e| e.embed_text_sync(query).ok())
            });
        let effective_policy = match path_policy_override {
            Some(override_policy) => override_policy,
            None => self.path_policy.clone(),
        };
        let mut context = NativeToolContext::new(
            self.metadata_store.clone(),
            self.rag_pipeline.clone(),
            self.trust_store.clone(),
            self.trust_weight(),
        )
        .with_hardware_diagnostics_reader(hardware_reader)
        .with_path_policy(effective_policy)
        .with_result_scope(result_scope)
        .with_approved_batch_plans(approved_batch_plans)
        .with_query_embedder(Some(query_embedder))
        .with_embedding_model_id(embedding_model_id);
        context.weekday_rules = self.weekday_rules.clone();
        native_tools_with_context(&context)
    }

    pub fn trust_weight(&self) -> f64 {
        self.policy.trust_weight()
    }
}

struct RuntimeState {
    services: Arc<RuntimeServices>,
    active_config: PivonConfig,
    saved_config: PivonConfig,
    active_revision: u64,
    saved_revision: u64,
    pending_reason: Option<String>,
    active_operations: Arc<AtomicUsize>,
}

/// Admission and owner snapshot for one operation. Keep this value alive across
/// all awaits and tool execution; dropping it releases admission on cancellation.
pub struct RuntimeLease {
    services: Arc<RuntimeServices>,
    config: PivonConfig,
    // Fields drop in declaration order; release the snapshot before admission.
    _admission: RuntimeAdmission,
}

struct RuntimeAdmission(Arc<AtomicUsize>);

impl std::ops::Deref for RuntimeLease {
    type Target = RuntimeServices;
    fn deref(&self) -> &Self::Target {
        &self.services
    }
}

impl RuntimeLease {
    pub fn config(&self) -> &PivonConfig {
        &self.config
    }
}

impl Drop for RuntimeAdmission {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Coordinates the saved configuration and the current Rust runtime owner.
///
/// Admission and configuration replacement share one lock. Callers cannot
/// declare themselves idle from an unrelated stream counter.
pub struct RuntimeCoordinator {
    state: Mutex<RuntimeState>,
}

impl RuntimeCoordinator {
    pub fn new(config: PivonConfig, services: RuntimeServices) -> Self {
        services.publish_embedder();
        Self {
            state: Mutex::new(RuntimeState {
                services: Arc::new(services),
                active_config: config.clone(),
                saved_config: config,
                active_revision: 1,
                saved_revision: 1,
                pending_reason: None,
                active_operations: Arc::new(AtomicUsize::new(0)),
            }),
        }
    }

    /// Return the current owner, applying a pending replacement only at idle.
    /// A failed replacement leaves the prior owner usable and records the
    /// reason in status for the settings surface.
    pub fn services(&self) -> RuntimeLease {
        let pending = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.active_operations.load(Ordering::Acquire) == 0
                && state.pending_reason.is_some()
                && same_data_root(&state.active_config, &state.saved_config)
            {
                Some((
                    state.services.clone(),
                    state.saved_config.clone(),
                    state.saved_revision,
                ))
            } else {
                None
            }
        };

        let replacement = pending
            .as_ref()
            .map(|(services, saved, _)| services.reconfigure(saved));

        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let (Some((_, saved, expected_saved_revision)), Some(outcome)) = (pending, replacement) {
            if state.active_operations.load(Ordering::Acquire) == 0
                && state.pending_reason.is_some()
                && state.saved_revision == expected_saved_revision
                && same_data_root(&state.active_config, &state.saved_config)
            {
                match outcome {
                    Ok(replacement) => {
                        state.services.shutdown_now();
                        replacement.publish_embedder();
                        state.services = Arc::new(replacement);
                        state.active_config = saved;
                        state.active_revision = state.saved_revision;
                        state.pending_reason = None;
                    }
                    Err(error) => {
                        state.pending_reason = Some(format!(
                            "saved runtime replacement failed validation; previous owner remains active: {error:#}"
                        ));
                    }
                }
            }
        }
        state.active_operations.fetch_add(1, Ordering::AcqRel);
        RuntimeLease {
            services: state.services.clone(),
            config: state.active_config.clone(),
            _admission: RuntimeAdmission(state.active_operations.clone()),
        }
    }

    /// Apply a persisted configuration. Immediate policy fields are applied
    /// without changing storage ownership; model/embedding/chunk changes are
    /// swapped only when the coordinator has no admitted operations.
    pub fn apply_config(&self, config: PivonConfig) -> Result<RuntimeConfigStatus> {
        let (base_services, target_saved_revision) = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.saved_revision = state.saved_revision.saturating_add(1);
            let target_saved_revision = state.saved_revision;
            state.saved_config = config.clone();

            if state.active_config.trust_weight != config.trust_weight {
                state.services = Arc::new(state.services.with_policy(RuntimePolicy {
                    trust_weight: config.trust_weight,
                }));
                state.active_config.trust_weight = config.trust_weight;
                state.active_revision = state.saved_revision;
            }
            if state.active_config.project_folder != config.project_folder
                || state.active_config.confine_tools != config.confine_tools
            {
                state.services = Arc::new(
                    state
                        .services
                        .with_path_policy(config.effective_path_policy()),
                );
                state.active_config.project_folder = config.project_folder.clone();
                state.active_config.confine_tools = config.confine_tools;
                state.active_revision = state.saved_revision;
            }
            state.active_config.internet_enabled = config.internet_enabled;
            if !same_data_root(&state.active_config, &config) {
                state.pending_reason = Some(
                    "data-root changes require application restart; the saved root is not active"
                        .to_string(),
                );
                return Ok(status_for(&state));
            }

            let weekday_rules = config
                .extra_rules(crate::extras::Module::TurkishDates)
                .map(Arc::new);
            if state.services.weekday_rules != weekday_rules {
                let mut services = (*state.services).clone();
                services.weekday_rules = weekday_rules;
                state.services = Arc::new(services);
            }
            state
                .active_config
                .enabled_extras
                .clone_from(&config.enabled_extras);

            if !owner_config_changed(&state.active_config, &config) {
                state.active_config = config;
                state.active_revision = state.saved_revision;
                state.pending_reason = None;
                return Ok(status_for(&state));
            }

            if state.active_operations.load(Ordering::Acquire) != 0 {
                state.pending_reason = Some(
                    "runtime replacement is pending until active work reaches an idle boundary"
                        .to_string(),
                );
                return Ok(status_for(&state));
            }

            (state.services.clone(), target_saved_revision)
        };

        let replacement = base_services.reconfigure(&config);

        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.saved_revision != target_saved_revision {
            return Ok(status_for(&state));
        }
        if state.active_operations.load(Ordering::Acquire) != 0 {
            return match replacement {
                Ok(_) => {
                    state.pending_reason = Some(
                        "runtime replacement is pending until active work reaches an idle boundary"
                            .to_string(),
                    );
                    Ok(status_for(&state))
                }
                Err(error) => {
                    state.pending_reason =
                        Some(format!("saved runtime replacement is pending: {error:#}"));
                    Err(error.context(
                        "runtime configuration was saved but the previous owner remains active",
                    ))
                }
            };
        }

        match replacement {
            Ok(replacement) => {
                state.services.shutdown_now();
                replacement.publish_embedder();
                state.services = Arc::new(replacement);
                state.active_config = config;
                state.active_revision = state.saved_revision;
                state.pending_reason = None;
                Ok(status_for(&state))
            }
            Err(error) => {
                state.pending_reason =
                    Some(format!("saved runtime replacement is pending: {error:#}"));
                Err(error.context(
                    "runtime configuration was saved but the previous owner remains active",
                ))
            }
        }
    }

    pub fn status(&self) -> RuntimeConfigStatus {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        status_for(&state)
    }

    /// Unload the in-process ONNX MiniLM embedding session owned by the active runtime snapshot.
    pub async fn shutdown(&self) {
        let services = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .services
            .clone();
        services.shutdown().await;
    }
}

fn validate_runtime_config(config: &PivonConfig) -> Result<()> {
    if config.chunk_size_tokens == 0 {
        bail!("chunk size must be greater than zero");
    }
    if config.chunk_overlap_tokens >= config.chunk_size_tokens {
        bail!(
            "chunk overlap ({}) must be smaller than chunk size ({})",
            config.chunk_overlap_tokens,
            config.chunk_size_tokens
        );
    }
    Ok(())
}

fn same_data_root(left: &PivonConfig, right: &PivonConfig) -> bool {
    left.resolve_data_dir() == right.resolve_data_dir()
}

fn canonical_project_folder(config: &PivonConfig) -> PathBuf {
    let folder = config.resolve_project_folder();
    folder.canonicalize().unwrap_or(folder)
}

fn owner_config_changed(left: &PivonConfig, right: &PivonConfig) -> bool {
    left.confine_tools != right.confine_tools
        || canonical_project_folder(left) != canonical_project_folder(right)
        || left.embedding_model_file != right.embedding_model_file
        || left.chunk_size_tokens != right.chunk_size_tokens
        || left.chunk_overlap_tokens != right.chunk_overlap_tokens
}

fn status_for(state: &RuntimeState) -> RuntimeConfigStatus {
    RuntimeConfigStatus {
        active_revision: state.active_revision,
        saved_revision: state.saved_revision,
        active_data_dir: state.active_config.resolve_data_dir().display().to_string(),
        saved_data_dir: state.saved_config.resolve_data_dir().display().to_string(),
        active_chunk_size_tokens: state.active_config.chunk_size_tokens,
        saved_chunk_size_tokens: state.saved_config.chunk_size_tokens,
        active_chunk_overlap_tokens: state.active_config.chunk_overlap_tokens,
        saved_chunk_overlap_tokens: state.saved_config.chunk_overlap_tokens,
        active_internet_enabled: state.active_config.internet_enabled,
        saved_internet_enabled: state.saved_config.internet_enabled,
        active_trust_weight: state.active_config.trust_weight,
        saved_trust_weight: state.saved_config.trust_weight,
        replacement_pending: state.pending_reason.is_some()
            && same_data_root(&state.active_config, &state.saved_config),
        restart_required: !same_data_root(&state.active_config, &state.saved_config),
        pending_reason: state.pending_reason.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn test_config() -> PivonConfig {
        PivonConfig {
            data_dir: std::env::temp_dir().join("nonexistent-r09-data-root"),
            model_path: std::env::temp_dir().join("nonexistent-r09-model-root"),
            server_path: std::env::temp_dir().join("nonexistent-r09-server.exe"),
            ..Default::default()
        }
    }

    fn coordinator() -> RuntimeCoordinator {
        let config = test_config();
        let store = MetadataStore::open_in_memory().expect("isolated metadata store");
        let services = RuntimeServices::new(
            &config,
            store,
            RuntimePolicy {
                trust_weight: config.trust_weight,
            },
        )
        .expect("runtime fixture should build without starting a model");
        RuntimeCoordinator::new(config, services)
    }

    #[tokio::test]
    async fn runtime_native_tools_expose_search_without_a_model_preference_writer() {
        let runtime = coordinator().services();
        let metadata_store = runtime.metadata_store();
        let tools = runtime.native_tools();
        let web_search = tools
            .iter()
            .find(|tool| tool.name() == "search")
            .expect("runtime tools include web search");
        assert_eq!(
            web_search.capability(&serde_json::json!({})),
            pivon_tools::ToolCapability::PublicNetwork
        );
        assert!(!tools.iter().any(|tool| tool.name() == "rate_source_trust"));
        let trust_store = TrustStore::from_metadata_store(&metadata_store).unwrap();
        trust_store
            .set_domain_preference("runtime-context.example", Some(1))
            .unwrap();
        assert_eq!(
            trust_store
                .get_domain_preference("runtime-context.example")
                .unwrap()
                .unwrap()
                .preference,
            1
        );
    }

    #[test]
    fn policy_updates_immediately_without_reusing_old_owner() {
        let coordinator = coordinator();
        let old = coordinator.services();
        let mut config = test_config();
        config.trust_weight = 0.91;
        config.internet_enabled = false;

        coordinator
            .apply_config(config)
            .expect("policy-only update should apply");
        let current = coordinator.services();
        assert_eq!(current.trust_weight(), 0.91);
        assert!(!Arc::ptr_eq(&old.services, &current.services));
        assert!(!coordinator.status().active_internet_enabled);
        assert_eq!(coordinator.status().active_trust_weight, 0.91);
    }

    #[test]
    fn owner_replacement_waits_for_idle_and_preserves_snapshot() {
        let coordinator = coordinator();
        let old = coordinator.services();
        let mut config = test_config();
        config.embedding_model_file = "new-nonexistent-embedding.gguf".to_string();

        coordinator
            .apply_config(config)
            .expect("busy save should remain pending");
        let busy = coordinator.services();
        assert!(Arc::ptr_eq(&old.services, &busy.services));
        assert!(coordinator.status().replacement_pending);
        drop(old);
        assert!(coordinator.status().replacement_pending);
        assert_ne!(
            busy.config().embedding_model_file,
            "new-nonexistent-embedding.gguf"
        );
        drop(busy);
        let current = coordinator.services();
        assert_eq!(
            current.config().embedding_model_file,
            "new-nonexistent-embedding.gguf"
        );
        assert!(!coordinator.status().replacement_pending);
    }

    #[test]
    fn failed_replacement_keeps_previous_owner_and_reports_pending_saved_state() {
        let coordinator = coordinator();
        let old = coordinator.services().services.clone();
        let mut config = test_config();
        config.chunk_overlap_tokens = config.chunk_size_tokens;

        let error = coordinator
            .apply_config(config)
            .expect_err("invalid replacement must fail");
        assert!(error.to_string().contains("previous owner remains active"));
        assert!(Arc::ptr_eq(&old, &coordinator.services().services));
        let status = coordinator.status();
        assert!(status.replacement_pending);
        assert_eq!(status.active_chunk_overlap_tokens, 20);
        assert_eq!(
            status.saved_chunk_overlap_tokens,
            status.saved_chunk_size_tokens
        );
    }

    #[test]
    fn owner_config_changed_tracks_runtime_ownership_and_ignores_engine_fields() {
        let base = test_config();

        let mut engine_only = base.clone();
        engine_only.model_path = PathBuf::from("/tmp/other-models");
        engine_only.model_file = "other-model.gguf".to_string();
        engine_only.server_path = PathBuf::from("/tmp/other-llama-server");
        engine_only.server_host = "127.0.0.2".to_string();
        engine_only.server_port = 18080;
        engine_only.gpu_layers = 12;
        assert!(!owner_config_changed(&base, &engine_only));

        let mut chunk_changed = base.clone();
        chunk_changed.chunk_size_tokens += 16;
        assert!(owner_config_changed(&base, &chunk_changed));

        let mut confine_changed = base.clone();
        confine_changed.confine_tools = !base.confine_tools;
        assert!(owner_config_changed(&base, &confine_changed));

        let mut embed_changed = base.clone();
        embed_changed.embedding_model_file = "other-embed.onnx".to_string();
        assert!(owner_config_changed(&base, &embed_changed));
    }

    #[tokio::test]
    async fn cancelling_admitted_work_releases_pending_runtime_replacement() {
        let coordinator = Arc::new(coordinator());
        let (admitted_tx, admitted_rx) = tokio::sync::oneshot::channel();
        let task_owner = coordinator.clone();
        let task = tokio::spawn(async move {
            let _runtime = task_owner.services();
            admitted_tx.send(()).unwrap();
            std::future::pending::<()>().await;
        });
        admitted_rx.await.unwrap();
        let mut config = test_config();
        config.chunk_size_tokens += 10;
        coordinator.apply_config(config.clone()).unwrap();
        assert!(coordinator.status().replacement_pending);
        assert_ne!(
            coordinator.services().config().chunk_size_tokens,
            config.chunk_size_tokens
        );
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert_eq!(
            coordinator.services().config().chunk_size_tokens,
            config.chunk_size_tokens
        );
        assert!(!coordinator.status().replacement_pending);
    }

    #[tokio::test]
    async fn cancelling_one_operation_keeps_another_admitted() {
        let coordinator = Arc::new(coordinator());
        let (first_tx, first_rx) = tokio::sync::oneshot::channel();
        let (second_tx, second_rx) = tokio::sync::oneshot::channel();

        let first_owner = coordinator.clone();
        let first = tokio::spawn(async move {
            let _runtime = first_owner.services();
            first_tx.send(()).unwrap();
            std::future::pending::<()>().await;
        });
        let second_owner = coordinator.clone();
        let second = tokio::spawn(async move {
            let _runtime = second_owner.services();
            second_tx.send(()).unwrap();
            std::future::pending::<()>().await;
        });

        first_rx.await.unwrap();
        second_rx.await.unwrap();
        let mut config = test_config();
        config.chunk_size_tokens += 20;
        coordinator.apply_config(config.clone()).unwrap();
        assert!(coordinator.status().replacement_pending);

        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        assert!(coordinator.status().replacement_pending);
        assert_ne!(
            coordinator.services().config().chunk_size_tokens,
            config.chunk_size_tokens
        );

        second.abort();
        assert!(second.await.unwrap_err().is_cancelled());
        assert_eq!(
            coordinator.services().config().chunk_size_tokens,
            config.chunk_size_tokens
        );
        assert!(!coordinator.status().replacement_pending);
    }

    #[test]
    fn p4_discarded_speculative_replacement_leaves_old_active_embedder() {
        fn fake_model_dir(label: &str, weights: &[u8]) -> PathBuf {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let dir = std::env::temp_dir().join(format!(
                "pivon-runtime-publish-{label}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("tokenizer.json"), "{}").unwrap();
            std::fs::write(dir.join("model_int8.onnx"), weights).unwrap();
            dir
        }

        let dir_a = fake_model_dir("a", b"weights-runtime-a");
        let dir_b = fake_model_dir("b", b"weights-runtime-b");
        let mut config_a = test_config();
        config_a.embedding_model_file = dir_a.to_string_lossy().into_owned();
        let store = MetadataStore::open_in_memory().unwrap();
        let services_a = RuntimeServices::new(
            &config_a,
            store,
            RuntimePolicy {
                trust_weight: config_a.trust_weight,
            },
        )
        .unwrap();
        let active_a = crate::minilm::active_embedder().expect("initial build publishes A");
        assert!(Arc::ptr_eq(
            &active_a,
            services_a.onnx_embedder.as_ref().unwrap()
        ));
        let id_a = services_a.embedding_model_id();
        assert!(id_a.contains("sha256-dir:"));

        let mut config_b = config_a.clone();
        config_b.embedding_model_file = dir_b.to_string_lossy().into_owned();
        let speculative = services_a.reconfigure(&config_b).unwrap();
        let active_after_speculative = crate::minilm::active_embedder().unwrap();
        assert!(Arc::ptr_eq(&active_after_speculative, &active_a));
        assert_ne!(speculative.embedding_model_id(), id_a);

        let coordinator = RuntimeCoordinator::new(config_a.clone(), services_a);
        let lease = coordinator.services();
        coordinator.apply_config(config_b.clone()).unwrap();
        assert!(coordinator.status().replacement_pending);
        let active_while_busy = crate::minilm::active_embedder().unwrap();
        assert!(Arc::ptr_eq(&active_while_busy, &active_a));
        drop(lease);

        let current = coordinator.services();
        let active_b = crate::minilm::active_embedder().unwrap();
        assert!(Arc::ptr_eq(
            &active_b,
            current.onnx_embedder.as_ref().unwrap()
        ));
        assert!(!Arc::ptr_eq(&active_b, &active_a));
        assert_ne!(current.embedding_model_id(), id_a);
        drop(current);
        crate::minilm::set_active_embedder(None);
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn data_root_change_is_visible_as_restart_required() {
        let coordinator = coordinator();
        let mut config = test_config();
        config.data_dir = PathBuf::from("another-nonexistent-r09-data-root");

        coordinator
            .apply_config(config)
            .expect("data root changes are saved as restart-pending");
        let status = coordinator.status();
        assert!(status.restart_required);
        assert!(!status.replacement_pending);
        assert_ne!(status.active_data_dir, status.saved_data_dir);
        assert!(status
            .pending_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("restart")));
    }
}
