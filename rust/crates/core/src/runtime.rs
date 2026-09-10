use crate::config::PiertanovaConfig;
use anyhow::{bail, Result};
use piertanova_memory::{
    ChunkerConfig, CpuEmbedder, EmbedderConfig, ManagedEmbeddingServerConfig, MetadataStore,
    RagPipeline, DEFAULT_EMBEDDING_DIMENSION,
};
use piertanova_tools::{native_tools_with_context, NativeToolContext, Tool};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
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

/// One configured owner for SQLite metadata and the active RAG index.
#[derive(Clone)]
pub struct RuntimeServices {
    metadata_store: MetadataStore,
    rag_pipeline: Arc<RagPipeline>,
    policy: Arc<RuntimePolicyState>,
}

impl RuntimeServices {
    /// Build services from resolved configuration and an already-open metadata store.
    pub fn new(
        config: &PiertanovaConfig,
        metadata_store: MetadataStore,
        policy: RuntimePolicy,
    ) -> Result<Self> {
        validate_runtime_config(config)?;
        let data_dir = config.resolve_data_dir();
        let vector_path = data_dir.join("vectors").join("index.tvec");
        let embedding_port = config.embedding_server_port;
        let embedding_config = EmbedderConfig {
            endpoint_url: format!("http://127.0.0.1:{embedding_port}/v1/embeddings"),
            model_name: config.embedding_model_file.clone(),
            dimension: DEFAULT_EMBEDDING_DIMENSION,
            timeout_secs: 30,
            ..EmbedderConfig::default()
        };
        let embedding_model_path =
            config.resolve_path(&config.model_path.join(&config.embedding_model_file));
        let embedder = CpuEmbedder::with_managed_server(
            embedding_config,
            ManagedEmbeddingServerConfig {
                executable_path: config.resolve_server_path(),
                model_path: embedding_model_path,
                host: "127.0.0.1".to_string(),
                port: embedding_port,
                readiness_timeout: Duration::from_secs(10),
            },
        )?;
        let rag_pipeline = Arc::new(RagPipeline::with_metadata_store(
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
            rag_pipeline,
            policy: Arc::new(RuntimePolicyState::new(policy.trust_weight)),
        })
    }

    /// Rebuild only the storage/embedding owner while preserving the shared
    /// metadata connection. The caller swaps the returned owner atomically,
    /// so existing `Arc` snapshots continue using their original identity.
    pub fn reconfigure(&self, config: &PiertanovaConfig) -> Result<Self> {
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
            rag_pipeline: self.rag_pipeline.clone(),
            policy: Arc::new(RuntimePolicyState::new(policy.trust_weight)),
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
        native_tools_with_context(&NativeToolContext::new(
            self.metadata_store.clone(),
            self.rag_pipeline.clone(),
            self.trust_weight(),
        ))
    }

    pub fn trust_weight(&self) -> f64 {
        self.policy.trust_weight()
    }
}

struct RuntimeState {
    services: Arc<RuntimeServices>,
    active_config: PiertanovaConfig,
    saved_config: PiertanovaConfig,
    active_revision: u64,
    saved_revision: u64,
    pending_reason: Option<String>,
    active_operations: Arc<AtomicUsize>,
}

/// Admission and owner snapshot for one operation. Keep this value alive across
/// all awaits and tool execution; dropping it releases admission on cancellation.
pub struct RuntimeLease {
    services: Arc<RuntimeServices>,
    config: PiertanovaConfig,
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
    pub fn config(&self) -> &PiertanovaConfig {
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
    pub fn new(config: PiertanovaConfig, services: RuntimeServices) -> Self {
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

    /// Apply a persisted configuration. Immediate policy fields are applied
    /// without changing storage ownership; model/embedding/chunk changes are
    /// swapped only when the coordinator has no admitted operations.
    pub fn apply_config(&self, config: PiertanovaConfig) -> Result<RuntimeConfigStatus> {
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

fn validate_runtime_config(config: &PiertanovaConfig) -> Result<()> {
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

fn same_data_root(left: &PiertanovaConfig, right: &PiertanovaConfig) -> bool {
    left.resolve_data_dir() == right.resolve_data_dir()
}

fn owner_config_changed(left: &PiertanovaConfig, right: &PiertanovaConfig) -> bool {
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

    fn test_config() -> PiertanovaConfig {
        PiertanovaConfig {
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
