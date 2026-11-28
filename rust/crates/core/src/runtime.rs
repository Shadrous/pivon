use crate::config::PivonConfig;
use anyhow::{bail, Context, Result};
use pivon_memory::{
    ChunkerConfig, CpuEmbedder, EmbedderConfig, EmbeddingProvider, ManagedEmbeddingServerConfig,
    MetadataStore, RagPipeline, TrustStore,
};
use pivon_tools::{
    native_tools_with_context, HardwareDiagnostics, HardwareDiagnosticsReader, NativeToolContext,
    Tool,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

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
    pub active_embedding_model_file: String,
    pub saved_embedding_model_file: String,
    pub active_chunk_size_chars: usize,
    pub saved_chunk_size_chars: usize,
    pub active_chunk_overlap_chars: usize,
    pub saved_chunk_overlap_chars: usize,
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
    /// Managed `llama-server` CPU embedder using `model_path` on `port`.
    ManagedLlamaCpp {
        model_path: PathBuf,
        port: u16,
        issue: Option<String>,
    },
    /// Shared embedding endpoint on the `oMLX` or external chat server.
    SharedChatServer {
        engine: crate::engines::EngineKind,
        model_path: PathBuf,
        issue: Option<String>,
    },
}

/// Pure, side-effect-free embedding backend resolver shared by runtime construction
/// and Setup readiness probes. Never spawns processes or loads weights.
pub fn resolve_embedding_backend(config: &PivonConfig) -> EmbeddingBackendSelection {
    use crate::engines::{check_embedding_sharing, check_model, EngineKind, ModelRole};

    let settings = &config.engine;
    let embedding_model_path = config.resolve_embedding_model_path();
    let explicit_non_onnx_rag = config.effective_router_model_path().is_some()
        && embedding_model_path.is_file()
        && !pivon_memory::is_valid_onnx_embedder_dir(&embedding_model_path);

    if settings.embedding_kind == EngineKind::LlamaCpp && !explicit_non_onnx_rag {
        if let Some(dir) = crate::minilm::resolve_onnx_minilm_dir(config) {
            return EmbeddingBackendSelection::OnnxMiniLm { dir };
        }
    }

    if settings.embedding_kind == EngineKind::LlamaCpp {
        // A present model in the wrong format is refused up front; a missing
        // model keeps the historical lazy "missing" status.
        let issue = if embedding_model_path.exists() {
            check_model(
                ModelRole::Embedding,
                EngineKind::LlamaCpp,
                settings.kind,
                &embedding_model_path,
            )
            .map(|issue| issue.to_string())
        } else {
            None
        };
        return EmbeddingBackendSelection::ManagedLlamaCpp {
            model_path: embedding_model_path,
            port: config.embedding_server_port,
            issue,
        };
    }

    let chat_model_path = config.resolve_model_path();
    let issue = check_model(
        ModelRole::Embedding,
        settings.embedding_kind,
        settings.kind,
        &embedding_model_path,
    )
    .or_else(|| check_embedding_sharing(settings, &chat_model_path, &embedding_model_path))
    .map(|issue| issue.to_string());
    EmbeddingBackendSelection::SharedChatServer {
        engine: settings.embedding_kind,
        model_path: embedding_model_path,
        issue,
    }
}

/// Build the embedder for the configured embedding engine.
///
/// An incompatible embedding selection never blocks chat: RAG reports the
/// compatibility issue (reason and choices) until the user fixes it.
fn build_embedder(config: &PivonConfig) -> Result<Arc<dyn EmbeddingProvider>> {
    use crate::engines::EngineKind;

    let settings = &config.engine;
    let selection = resolve_embedding_backend(config);
    if let EmbeddingBackendSelection::OnnxMiniLm { dir } = &selection {
        if let Ok(onnx) = crate::minilm::shared_embedder_at(dir) {
            crate::minilm::set_active_embedder(Some(Arc::clone(&onnx)));
            return Ok(onnx as Arc<dyn EmbeddingProvider>);
        }
    }

    let model_name = config.embedding_model_file.clone();
    let profile = pivon_memory::EmbeddingProfile::for_model_name(&model_name);
    let mut embedding_config = EmbedderConfig {
        endpoint_url: String::new(),
        model_name,
        dimension: settings.embedding_dimension.unwrap_or(profile.dimension),
        timeout_secs: 30,
        query_prefix: settings
            .embedding_query_prefix
            .clone()
            .unwrap_or(profile.query_prefix),
        document_prefix: settings
            .embedding_document_prefix
            .clone()
            .unwrap_or(profile.document_prefix),
        ..EmbedderConfig::default()
    };

    match selection {
        EmbeddingBackendSelection::OnnxMiniLm { .. }
        | EmbeddingBackendSelection::ManagedLlamaCpp { .. } => {
            let (embedding_model_path, embedding_port, issue) = match selection {
                EmbeddingBackendSelection::ManagedLlamaCpp {
                    model_path,
                    port,
                    issue,
                } => (model_path, port, issue),
                _ => (
                    config.resolve_embedding_model_path(),
                    config.embedding_server_port,
                    None,
                ),
            };
            embedding_config.endpoint_url =
                format!("http://127.0.0.1:{embedding_port}/v1/embeddings");
            if let Some(issue) = issue {
                return Ok(Arc::new(CpuEmbedder::unavailable(embedding_config, issue)));
            }
            let executable_path = config.resolve_server_path();
            let api_key = crate::engine_caps::probe(&executable_path)
                .is_some_and(|caps| caps.has("--api-key"))
                .then(|| crate::process::managed_engine_api_key().to_string());
            Ok(Arc::new(CpuEmbedder::with_managed_server(
                embedding_config,
                ManagedEmbeddingServerConfig {
                    executable_path,
                    model_path: embedding_model_path,
                    host: "127.0.0.1".to_string(),
                    port: embedding_port,
                    readiness_timeout: Duration::from_secs(10),
                    api_key,
                },
            )?))
        }
        EmbeddingBackendSelection::SharedChatServer {
            engine,
            model_path,
            issue,
        } => {
            embedding_config.endpoint_url = format!(
                "http://{}:{}/v1/embeddings",
                config.server_host, config.server_port
            );
            if let Some(issue) = issue {
                return Ok(Arc::new(CpuEmbedder::unavailable(embedding_config, issue)));
            }
            if !crate::engine::is_loopback_host(&config.server_host) {
                return Ok(Arc::new(CpuEmbedder::unavailable(
                    embedding_config,
                    "embeddings require a loopback inference server",
                )));
            }
            let bearer = (engine == EngineKind::Omlx).then(crate::process::managed_engine_api_key);
            Ok(Arc::new(CpuEmbedder::with_shared_engine(
                embedding_config,
                Arc::new(ChatEngineEmbeddingAccess {
                    config: config.clone(),
                }),
                bearer,
                &model_path,
            )?))
        }
    }
}

/// Starts (or reuses) the configured chat engine and holds an inference lease
/// for the duration of one embedding request.
struct ChatEngineEmbeddingAccess {
    config: PivonConfig,
}

#[async_trait::async_trait]
impl pivon_memory::SharedEngineAccess for ChatEngineEmbeddingAccess {
    async fn acquire(&self) -> Result<Box<dyn std::any::Any + Send>> {
        let registry = crate::process::ProcessRegistry::global();
        let client = crate::engine::inference_client(crate::engine::INFERENCE_TIMEOUT)?;
        registry.ensure_server_ready(&self.config, &client).await?;
        let lease = registry.acquire_inference_lease().await?;
        Ok(Box::new(lease))
    }

    fn engine_name(&self) -> String {
        self.config.engine.embedding_kind.display_name().to_string()
    }
}

/// One configured owner for SQLite metadata and the active RAG index.
#[derive(Clone)]
pub struct RuntimeServices {
    metadata_store: MetadataStore,
    trust_store: TrustStore,
    rag_pipeline: Arc<RagPipeline>,
    policy: Arc<RuntimePolicyState>,
    path_policy: Option<Arc<pivon_tools::PathPolicy>>,
}

impl RuntimeServices {
    /// Build services from resolved configuration and an already-open metadata store.
    pub fn new(
        config: &PivonConfig,
        metadata_store: MetadataStore,
        policy: RuntimePolicy,
    ) -> Result<Self> {
        validate_runtime_config(config)?;
        let trust_store = TrustStore::from_metadata_store(&metadata_store)
            .context("failed to initialize source-trust storage for runtime")?;
        let data_dir = config.resolve_data_dir();
        let vector_path = data_dir.join("vectors").join("index.tvec");
        let embedder = build_embedder(config)?;
        let rag_pipeline = Arc::new(RagPipeline::with_metadata_store_provider(
            Some(&vector_path),
            metadata_store.clone(),
            embedder,
            ChunkerConfig {
                max_chunk_chars: config.chunk_size_chars,
                overlap_chars: config.chunk_overlap_chars,
            },
        )?);
        Ok(Self {
            metadata_store,
            trust_store,
            rag_pipeline,
            policy: Arc::new(RuntimePolicyState::new(policy.trust_weight)),
            path_policy: config.effective_path_policy(),
        })
    }

    /// Rebuild only the storage/embedding owner while preserving the shared
    /// metadata connection. The caller swaps the returned owner atomically,
    /// so existing `Arc` snapshots continue using their original identity.
    pub fn reconfigure(&self, config: &PivonConfig) -> Result<Self> {
        Self::new(
            config,
            self.metadata_store.clone(),
            RuntimePolicy {
                trust_weight: self.trust_weight(),
            },
        )
    }

    /// Create a cheap owner snapshot with the same storage and RAG pipeline,
    /// but a newly applied trust default for future tool construction.
    pub fn with_policy(&self, policy: RuntimePolicy) -> Self {
        Self {
            metadata_store: self.metadata_store.clone(),
            trust_store: self.trust_store.clone(),
            rag_pipeline: self.rag_pipeline.clone(),
            policy: Arc::new(RuntimePolicyState::new(policy.trust_weight)),
            path_policy: self.path_policy.clone(),
        }
    }

    pub fn with_path_policy(&self, path_policy: Option<Arc<pivon_tools::PathPolicy>>) -> Self {
        Self {
            metadata_store: self.metadata_store.clone(),
            trust_store: self.trust_store.clone(),
            rag_pipeline: self.rag_pipeline.clone(),
            policy: self.policy.clone(),
            path_policy,
        }
    }

    pub fn metadata_store(&self) -> MetadataStore {
        self.metadata_store.clone()
    }

    pub fn rag_pipeline(&self) -> Arc<RagPipeline> {
        self.rag_pipeline.clone()
    }

    /// Stop the CPU embedding process owned by this runtime snapshot.
    pub async fn shutdown(&self) {
        self.rag_pipeline.shutdown().await;
    }

    /// Request immediate termination while replacing a retired owner.
    pub fn shutdown_now(&self) {
        self.rag_pipeline.shutdown_now();
    }

    pub fn native_tools(&self) -> Vec<Arc<dyn Tool>> {
        self.native_tools_for_scope(None, None)
    }

    pub fn native_tools_for_scope(
        &self,
        result_scope: Option<pivon_tools::read_result::ResultScopeHandle>,
        approved_batch_plans: Option<pivon_tools::file_batch::ApprovedBatchPlanHandle>,
    ) -> Vec<Arc<dyn Tool>> {
        let hardware_reader: HardwareDiagnosticsReader = Arc::new(|| {
            let inference_pid = crate::process::ProcessRegistry::global()
                .get_server_process()
                .try_lock()
                .ok()
                .and_then(|server| server.as_ref().and_then(|process| process.pid()));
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
        native_tools_with_context(
            &NativeToolContext::new(
                self.metadata_store.clone(),
                self.rag_pipeline.clone(),
                self.trust_store.clone(),
                self.trust_weight(),
            )
            .with_hardware_diagnostics_reader(hardware_reader)
            .with_path_policy(self.path_policy.clone())
            .with_result_scope(result_scope)
            .with_approved_batch_plans(approved_batch_plans),
        )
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

/// Exclusive admission boundary for a short maintenance operation on the
/// currently active metadata root. Keeping this value alive blocks new
/// runtime admissions and configuration publication until the operation ends.
pub struct RuntimeMaintenanceLease<'a> {
    // Drop the OS exclusive admission before allowing new same-process
    // runtime admissions through the coordinator mutex.
    profile_admission: Option<pivon_memory::metadata::ProfileMaintenanceGuard>,
    state: MutexGuard<'a, RuntimeState>,
}

impl RuntimeMaintenanceLease<'_> {
    /// Rejoin shared cross-process profile admission after maintenance.
    pub fn finish(&mut self) -> Result<()> {
        if let Some(admission) = self.profile_admission.as_mut() {
            admission.finish()?;
        }
        Ok(())
    }

    pub fn metadata_store(&self) -> MetadataStore {
        self.state.services.metadata_store()
    }

    pub fn rag_pipeline(&self) -> Arc<RagPipeline> {
        self.state.services.rag_pipeline()
    }

    pub fn config(&self) -> &PivonConfig {
        &self.state.active_config
    }

    pub fn revision(&self) -> u64 {
        self.state.active_revision
    }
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
        let mut state = self
            .state
            .lock()
            .expect("runtime coordinator mutex poisoned");
        if state.active_operations.load(Ordering::Acquire) == 0
            && state.pending_reason.is_some()
            && same_data_root(&state.active_config, &state.saved_config)
        {
            let saved = state.saved_config.clone();
            match state.services.reconfigure(&saved) {
                Ok(replacement) => {
                    state.services.shutdown_now();
                    state.services = Arc::new(replacement);
                    state.active_config = saved;
                    state.active_revision = state.saved_revision;
                    state.pending_reason = None;
                }
                Err(error) => {
                    state.pending_reason = Some(format!("saved runtime replacement failed validation; previous owner remains active: {error:#}"));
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

    /// Block new admissions for destructive metadata replacement. The caller
    /// supplies the root and revision it validated before staging; stale or
    /// pending saved configuration must not silently redirect publication.
    pub fn maintenance_lease(
        &self,
        expected_data_dir: &Path,
        expected_revision: u64,
    ) -> Result<RuntimeMaintenanceLease<'_>> {
        let state = self
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("runtime coordinator mutex poisoned"))?;
        if state.active_operations.load(Ordering::Acquire) != 0 {
            bail!("restore requires all runtime operations to be idle");
        }
        if state.active_revision != expected_revision
            || state.saved_revision != expected_revision
            || state.pending_reason.is_some()
            || state.active_config.resolve_data_dir() != expected_data_dir
            || state.saved_config.resolve_data_dir() != expected_data_dir
        {
            bail!("restore target no longer matches the active runtime configuration");
        }
        let profile_admission = state
            .services
            .metadata_store()
            .try_exclusive_profile_admission()
            .context("restore could not promote the profile's cross-process admission lock")?;
        Ok(RuntimeMaintenanceLease {
            profile_admission,
            state,
        })
    }

    /// Apply a persisted configuration. Immediate policy fields are applied
    /// without changing storage ownership; model/embedding/chunk changes are
    /// swapped only when the coordinator has no admitted operations.
    pub fn apply_config(&self, config: PivonConfig) -> Result<RuntimeConfigStatus> {
        let mut state = self
            .state
            .lock()
            .expect("runtime coordinator mutex poisoned");
        state.saved_revision = state.saved_revision.saturating_add(1);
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

        let replacement = state.services.reconfigure(&config);
        match replacement {
            Ok(replacement) => {
                state.services.shutdown_now();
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
            .expect("runtime coordinator mutex poisoned");
        status_for(&state)
    }

    /// Shut down all processes owned by the active runtime snapshot.
    pub async fn shutdown(&self) {
        let services = self
            .state
            .lock()
            .expect("runtime coordinator mutex poisoned")
            .services
            .clone();
        services.shutdown().await;
    }
}

fn validate_runtime_config(config: &PivonConfig) -> Result<()> {
    if config.embedding_server_port == 0 {
        bail!("embedding server port must be non-zero");
    }
    if config.chunk_size_chars == 0 {
        bail!("chunk size must be greater than zero");
    }
    if config.chunk_overlap_chars >= config.chunk_size_chars {
        bail!(
            "chunk overlap ({}) must be smaller than chunk size ({})",
            config.chunk_overlap_chars,
            config.chunk_size_chars
        );
    }
    Ok(())
}

fn same_data_root(left: &PivonConfig, right: &PivonConfig) -> bool {
    left.resolve_data_dir() == right.resolve_data_dir()
}

fn owner_config_changed(left: &PivonConfig, right: &PivonConfig) -> bool {
    left.model_path != right.model_path
        || left.model_file != right.model_file
        || left.server_path != right.server_path
        || left.server_host != right.server_host
        || left.server_port != right.server_port
        || left.gpu_layers != right.gpu_layers
        || left.embedding_server_port != right.embedding_server_port
        || left.embedding_model_file != right.embedding_model_file
        || left.chunk_size_chars != right.chunk_size_chars
        || left.chunk_overlap_chars != right.chunk_overlap_chars
}

fn status_for(state: &RuntimeState) -> RuntimeConfigStatus {
    RuntimeConfigStatus {
        active_revision: state.active_revision,
        saved_revision: state.saved_revision,
        active_data_dir: state.active_config.resolve_data_dir().display().to_string(),
        saved_data_dir: state.saved_config.resolve_data_dir().display().to_string(),
        active_embedding_model_file: state.active_config.embedding_model_file.clone(),
        saved_embedding_model_file: state.saved_config.embedding_model_file.clone(),
        active_chunk_size_chars: state.active_config.chunk_size_chars,
        saved_chunk_size_chars: state.saved_config.chunk_size_chars,
        active_chunk_overlap_chars: state.active_config.chunk_overlap_chars,
        saved_chunk_overlap_chars: state.saved_config.chunk_overlap_chars,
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
        assert_eq!(
            coordinator.status().active_embedding_model_file,
            "new-nonexistent-embedding.gguf"
        );
    }

    #[test]
    fn failed_replacement_keeps_previous_owner_and_reports_pending_saved_state() {
        let coordinator = coordinator();
        let old = coordinator.services().services.clone();
        let mut config = test_config();
        config.chunk_overlap_chars = config.chunk_size_chars;

        let error = coordinator
            .apply_config(config)
            .expect_err("invalid replacement must fail");
        assert!(error.to_string().contains("previous owner remains active"));
        assert!(Arc::ptr_eq(&old, &coordinator.services().services));
        let status = coordinator.status();
        assert!(status.replacement_pending);
        assert_eq!(status.active_chunk_overlap_chars, 200);
        assert_eq!(
            status.saved_chunk_overlap_chars,
            status.saved_chunk_size_chars
        );
    }

    #[test]
    fn restore_maintenance_requires_idle_matching_identity_and_blocks_admission() {
        use std::sync::mpsc;
        use std::time::Duration;

        let coordinator = Arc::new(coordinator());
        let status = coordinator.status();
        let root = PathBuf::from(&status.active_data_dir);
        let active = coordinator.services();
        assert!(coordinator
            .maintenance_lease(&root, status.active_revision)
            .is_err());
        drop(active);

        assert!(coordinator
            .maintenance_lease(&root, status.active_revision.saturating_add(1))
            .is_err());
        let maintenance = coordinator
            .maintenance_lease(&root, status.active_revision)
            .expect("matching idle owner should admit restore maintenance");
        assert_eq!(maintenance.revision(), status.active_revision);

        let (attempted_tx, attempted_rx) = mpsc::channel();
        let (admitted_tx, admitted_rx) = mpsc::channel();
        let worker_coordinator = coordinator.clone();
        let worker = std::thread::spawn(move || {
            attempted_tx.send(()).unwrap();
            drop(worker_coordinator.services());
            admitted_tx.send(()).unwrap();
        });
        attempted_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(admitted_rx.recv_timeout(Duration::from_millis(50)).is_err());
        drop(maintenance);
        admitted_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn restore_maintenance_requires_independent_profile_owners_to_close() {
        let root = std::env::temp_dir().join(format!(
            "pivon-runtime-profile-owner-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let database = root.join("db").join("pivon.sqlite");
        let mut config = test_config();
        config.data_dir = root.clone();
        let store = MetadataStore::open(&database).unwrap();
        let services = RuntimeServices::new(
            &config,
            store,
            RuntimePolicy {
                trust_weight: config.trust_weight,
            },
        )
        .unwrap();
        let policy_snapshot = services.with_policy(RuntimePolicy { trust_weight: 0.7 });
        drop(policy_snapshot);
        let coordinator = RuntimeCoordinator::new(config, services);
        let status = coordinator.status();
        let runtime_lease = coordinator.services();
        let runtime_store = runtime_lease.metadata_store().clone();
        runtime_store
            .create_session("preserve-on-refused-restore", None, "Original")
            .unwrap();
        runtime_store.commit_vector_generation(7).unwrap();
        let original_vector_state = runtime_store.get_vector_publication_state().unwrap();
        drop(runtime_lease);
        let other_owner = MetadataStore::open(&database).unwrap();

        let error = match coordinator.maintenance_lease(&root, status.active_revision) {
            Ok(_) => panic!("another independently opened store must prevent restore"),
            Err(error) => error,
        };
        assert!(format!("{error:#}").contains("using the profile"));
        assert_eq!(
            other_owner.list_sessions().unwrap()[0].id,
            "preserve-on-refused-restore",
            "a refused restore must preserve existing conversation rows"
        );
        assert_eq!(
            other_owner.get_vector_publication_state().unwrap(),
            original_vector_state,
            "a refused restore must preserve the vector generation marker"
        );
        drop(other_owner);

        let mut maintenance = coordinator
            .maintenance_lease(&root, status.active_revision)
            .expect("the runtime's shared handle and policy snapshot must not self-block");
        maintenance.finish().unwrap();
        drop(maintenance);
        drop(runtime_store);
        drop(coordinator);
        std::fs::remove_dir_all(root).unwrap();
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
        config.chunk_size_chars += 128;
        coordinator.apply_config(config.clone()).unwrap();
        assert!(coordinator.status().replacement_pending);
        assert_ne!(
            coordinator.services().config().chunk_size_chars,
            config.chunk_size_chars
        );
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert_eq!(
            coordinator.services().config().chunk_size_chars,
            config.chunk_size_chars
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
        config.chunk_size_chars += 256;
        coordinator.apply_config(config.clone()).unwrap();
        assert!(coordinator.status().replacement_pending);

        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        assert!(coordinator.status().replacement_pending);
        assert_ne!(
            coordinator.services().config().chunk_size_chars,
            config.chunk_size_chars
        );

        second.abort();
        assert!(second.await.unwrap_err().is_cancelled());
        assert_eq!(
            coordinator.services().config().chunk_size_chars,
            config.chunk_size_chars
        );
        assert!(!coordinator.status().replacement_pending);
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
