use anyhow::{Context, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use tokio::process::{Child, Command};
use tokio::sync::watch;
use tracing::{debug, info};

/// Default embedding vector dimension for nomic-embed-text-v2.
pub const DEFAULT_EMBEDDING_DIMENSION: usize = 768;

#[derive(Serialize)]
struct EmbeddingRequest<'a> {
    model: &'a str,
    input: Vec<String>,
}

#[derive(Deserialize)]
struct EmbeddingResponse {
    data: Vec<EmbeddingData>,
}

#[derive(Deserialize)]
struct EmbeddingData {
    embedding: Vec<f32>,
    index: usize,
}

/// Stable description of the vector space used by an index.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EmbeddingIdentity {
    pub endpoint_url: String,
    pub model_name: String,
    pub model_fingerprint: String,
    pub dimension: usize,
    pub query_prefix: String,
    pub document_prefix: String,
    pub pooling: String,
    pub normalization: String,
}

impl EmbeddingIdentity {
    pub(crate) fn key(&self) -> String {
        serde_json::to_string(self).expect("EmbeddingIdentity is serializable")
    }
}

/// Coarse backend state for status surfaces and diagnostics.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum EmbeddingBackendStatus {
    Missing(String),
    Starting,
    Ready,
    Failed(String),
}

/// Failure categories surfaced by the production embedding boundary.
#[derive(Debug, Error)]
pub enum EmbeddingError {
    #[error("embedding backend unavailable: {0}")]
    Unavailable(String),
    #[error("embedding backend protocol error: {0}")]
    Protocol(String),
}

/// Embedding backend abstraction used by the RAG pipeline.
///
/// Production uses [`CpuEmbedder`]. Tests inject a deterministic provider so no
/// network service or model process is required by the default test suite.
#[async_trait]
pub trait EmbeddingProvider: Send + Sync {
    fn dimension(&self) -> usize;
    fn identity(&self) -> EmbeddingIdentity;
    async fn backend_status(&self) -> EmbeddingBackendStatus {
        EmbeddingBackendStatus::Ready
    }
    fn shutdown(&self) {}
    async fn shutdown_async(&self) {}
    async fn embed_documents(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>>;
    async fn embed_query(&self, text: &str) -> Result<Vec<f32>>;
}

/// Access to an inference engine that is owned elsewhere (the chat engine) and
/// also serves embeddings. `acquire` starts it if needed and returns a guard
/// that keeps it from being unloaded until dropped.
#[async_trait]
pub trait SharedEngineAccess: Send + Sync {
    async fn acquire(&self) -> Result<Box<dyn std::any::Any + Send>>;
    /// Human-readable owner name for status messages (e.g. "oMLX").
    fn engine_name(&self) -> String;
}

/// Vector-space properties of an embedding model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddingProfile {
    pub dimension: usize,
    pub query_prefix: String,
    pub document_prefix: String,
}

impl EmbeddingProfile {
    /// Known model families by name. The nomic profile is exactly the
    /// historical default so existing index identities are unchanged.
    pub fn for_model_name(model_name: &str) -> Self {
        let lower = model_name.to_ascii_lowercase();
        if lower.contains("minilm") {
            return Self {
                dimension: onnx::ONNX_MINILM_DIMENSION,
                query_prefix: String::new(),
                document_prefix: String::new(),
            };
        }
        if lower.contains("embeddinggemma") {
            return Self {
                dimension: 768,
                query_prefix: "task: search result | query: ".to_string(),
                document_prefix: "title: none | text: ".to_string(),
            };
        }
        Self {
            dimension: DEFAULT_EMBEDDING_DIMENSION,
            query_prefix: default_query_prefix(),
            document_prefix: default_document_prefix(),
        }
    }
}

/// Configuration for the CPU embedding engine.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbedderConfig {
    pub endpoint_url: String,
    pub model_name: String,
    pub dimension: usize,
    pub timeout_secs: u64,
    #[serde(default = "default_query_prefix")]
    pub query_prefix: String,
    #[serde(default = "default_document_prefix")]
    pub document_prefix: String,
    #[serde(default = "default_pooling")]
    pub pooling: String,
}

fn default_query_prefix() -> String {
    "search_query: ".to_string()
}

fn default_document_prefix() -> String {
    "search_document: ".to_string()
}

fn default_pooling() -> String {
    "mean".to_string()
}

impl Default for EmbedderConfig {
    fn default() -> Self {
        Self {
            endpoint_url: "http://127.0.0.1:8081/v1/embeddings".to_string(),
            model_name: "nomic-embed-text-v2-moe.Q4_K_M.gguf".to_string(),
            dimension: DEFAULT_EMBEDDING_DIMENSION,
            timeout_secs: 30,
            query_prefix: default_query_prefix(),
            document_prefix: default_document_prefix(),
            pooling: default_pooling(),
        }
    }
}

/// Configuration for a lazily managed, CPU-only llama-server embedding process.
#[derive(Debug, Clone)]
pub struct ManagedEmbeddingServerConfig {
    pub executable_path: PathBuf,
    pub model_path: PathBuf,
    pub host: String,
    pub port: u16,
    pub readiness_timeout: Duration,
    /// Passed as `--api-key` and sent as a bearer token on every request,
    /// so web pages cannot call the server (llama-server allows any origin).
    pub api_key: Option<String>,
    #[cfg(test)]
    pub test_args: Option<Vec<String>>,
    #[cfg(test)]
    pub test_env: Vec<(String, String)>,
}

struct ManagedEmbeddingProcess {
    attempt: u64,
    child: Child,
    executable_path: PathBuf,
    arguments: Vec<String>,
    fingerprint_verified: bool,
}

struct ManagedEmbeddingLifecycle {
    process: Option<ManagedEmbeddingProcess>,
    next_attempt: u64,
    shutdown_requested: bool,
}

#[cfg(test)]
struct StartupGate {
    validated: tokio::sync::Notify,
    release: tokio::sync::Notify,
    finished: tokio::sync::Notify,
}

#[cfg(test)]
impl StartupGate {
    fn new() -> Self {
        Self {
            validated: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
            finished: tokio::sync::Notify::new(),
        }
    }
}

struct ManagedEmbeddingServer {
    config: ManagedEmbeddingServerConfig,
    health_url: String,
    models_url: String,
    expected_model_name: String,
    expected_fingerprint: String,
    pooling: String,
    client: reqwest::Client,
    child: std::sync::Mutex<ManagedEmbeddingLifecycle>,
    status: watch::Sender<EmbeddingBackendStatus>,
    /// Embedding requests between `ensure_ready` and their response; an
    /// idle unload waits for none.
    in_flight: std::sync::atomic::AtomicUsize,
    /// When the last request finished (or the server was created).
    last_used: std::sync::Mutex<std::time::Instant>,
    #[cfg(test)]
    startup_gate: std::sync::Mutex<Option<Arc<StartupGate>>>,
}

/// Live managed embedding servers, for sleep (`unload_idle_embedding_servers`).
static MANAGED_SERVERS: std::sync::Mutex<Vec<std::sync::Weak<ManagedEmbeddingServer>>> =
    std::sync::Mutex::new(Vec::new());

fn register_managed_server(server: &Arc<ManagedEmbeddingServer>) {
    if let Ok(mut servers) = MANAGED_SERVERS.lock() {
        servers.retain(|weak| weak.strong_count() > 0);
        servers.push(Arc::downgrade(server));
    }
}

/// Stop every managed embedding server that has had no request for at
/// least `min_idle`, as sleep does for the chat server. The server is not
/// shut down for good: the next embedding request starts it again. A server
/// with a request in flight is left running. Returns how many were stopped.
pub async fn unload_idle_embedding_servers(min_idle: Duration) -> usize {
    let servers: Vec<Arc<ManagedEmbeddingServer>> = MANAGED_SERVERS
        .lock()
        .map(|servers| {
            servers
                .iter()
                .filter_map(std::sync::Weak::upgrade)
                .collect()
        })
        .unwrap_or_default();
    let mut stopped = 0;
    for server in servers {
        if server.unload_if_idle(min_idle).await {
            stopped += 1;
        }
    }
    stopped
}

/// True while a managed embedding server process is running (its memory is
/// then already in use, not something the planner must set aside).
pub fn managed_embedding_server_running() -> bool {
    MANAGED_SERVERS
        .lock()
        .map(|servers| {
            servers
                .iter()
                .filter_map(std::sync::Weak::upgrade)
                .any(|server| {
                    server
                        .child
                        .lock()
                        .map(|child| child.process.is_some())
                        .unwrap_or(false)
                })
        })
        .unwrap_or(false)
}

/// Counts one request for `ManagedEmbeddingServer::in_flight` and stamps
/// `last_used` when it ends.
struct InFlight<'a>(&'a ManagedEmbeddingServer);

impl<'a> InFlight<'a> {
    fn enter(server: &'a ManagedEmbeddingServer) -> Self {
        server
            .in_flight
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self(server)
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        if let Ok(mut last_used) = self.0.last_used.lock() {
            *last_used = std::time::Instant::now();
        }
        self.0
            .in_flight
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl ManagedEmbeddingServer {
    fn new(
        config: ManagedEmbeddingServerConfig,
        health_url: String,
        models_url: String,
        expected_model_name: String,
        pooling: String,
        expected_fingerprint: String,
    ) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(500))
            .default_headers(bearer_headers(config.api_key.as_deref())?)
            .build()
            .context("failed to construct embedding readiness client")?;
        let initial_status = initial_managed_status(&config);
        let (status, _) = watch::channel(initial_status);
        Ok(Self {
            config,
            health_url,
            models_url,
            expected_model_name,
            expected_fingerprint,
            pooling,
            client,
            child: std::sync::Mutex::new(ManagedEmbeddingLifecycle {
                process: None,
                next_attempt: 0,
                shutdown_requested: false,
            }),
            status,
            in_flight: std::sync::atomic::AtomicUsize::new(0),
            last_used: std::sync::Mutex::new(std::time::Instant::now()),
            #[cfg(test)]
            startup_gate: std::sync::Mutex::new(None),
        })
    }

    fn status(&self) -> EmbeddingBackendStatus {
        self.status.borrow().clone()
    }

    fn set_status(&self, status: EmbeddingBackendStatus) {
        self.status.send_replace(status);
    }

    async fn ensure_ready(self: &Arc<Self>) -> Result<()> {
        validate_loopback_endpoint(&self.health_url)?;
        loop {
            let mut wait_for_startup = false;
            {
                let mut child_guard = self
                    .child
                    .lock()
                    .map_err(|_| anyhow::anyhow!("embedding process lock poisoned"))?;
                if child_guard.shutdown_requested {
                    anyhow::bail!(
                        "managed embedding server is shut down; recreate the runtime owner"
                    );
                }
                if let Some(process) = child_guard.process.as_mut() {
                    if !process.is_owned_by(self) {
                        child_guard.process = None;
                        self.set_status(EmbeddingBackendStatus::Failed(
                            "managed embedding listener is not owned by this runtime".to_string(),
                        ));
                    } else if process
                        .child
                        .try_wait()
                        .context("failed to inspect embedding server process")?
                        .is_some()
                    {
                        child_guard.process = None;
                        self.set_status(EmbeddingBackendStatus::Failed(
                            "managed embedding server exited before readiness".to_string(),
                        ));
                    } else if matches!(self.status(), EmbeddingBackendStatus::Ready) {
                        return Ok(());
                    } else {
                        wait_for_startup = true;
                    }
                } else if matches!(self.status(), EmbeddingBackendStatus::Starting) {
                    wait_for_startup = true;
                } else {
                    if let Err(error) = validate_managed_artifacts(&self.config) {
                        self.set_status(initial_managed_status(&self.config));
                        return Err(error);
                    }
                    if let Err(error) = self.validate_model_fingerprint() {
                        self.set_status(EmbeddingBackendStatus::Failed(error.to_string()));
                        return Err(error);
                    }
                    let arguments = self.command_arguments();
                    info!(
                        "Starting managed CPU embedding server: {} with {} arguments",
                        self.config.executable_path.display(),
                        arguments.len()
                    );
                    let mut command = Command::new(&self.config.executable_path);
                    command
                        .args(&arguments)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .kill_on_drop(true);

                    #[cfg(test)]
                    command.envs(self.config.test_env.iter().cloned());

                    #[cfg(windows)]
                    command.creation_flags(0x08000000);

                    let child = match command.spawn().with_context(|| {
                        format!(
                            "failed to start embedding server {}",
                            self.config.executable_path.display()
                        )
                    }) {
                        Ok(child) => child,
                        Err(error) => {
                            self.set_status(EmbeddingBackendStatus::Failed(error.to_string()));
                            return Err(error);
                        }
                    };
                    child_guard.next_attempt = child_guard.next_attempt.wrapping_add(1);
                    let attempt = child_guard.next_attempt;
                    child_guard.process = Some(ManagedEmbeddingProcess {
                        attempt,
                        child,
                        executable_path: self.config.executable_path.clone(),
                        arguments,
                        fingerprint_verified: false,
                    });
                    self.set_status(EmbeddingBackendStatus::Starting);
                    wait_for_startup = true;

                    // The startup owner is deliberately detached from the
                    // request future. Cancellation of one caller must not
                    // abandon the child handle or create a second starter.
                    let server = Arc::clone(self);
                    tokio::spawn(async move { server.complete_startup(attempt).await });
                }
            }

            if wait_for_startup {
                let mut status = self.status.subscribe();
                loop {
                    let current = status.borrow().clone();
                    match current {
                        EmbeddingBackendStatus::Ready => return Ok(()),
                        EmbeddingBackendStatus::Failed(error)
                        | EmbeddingBackendStatus::Missing(error) => anyhow::bail!(error),
                        EmbeddingBackendStatus::Starting => {
                            status
                                .changed()
                                .await
                                .map_err(|_| anyhow::anyhow!("embedding startup state closed"))?;
                        }
                    }
                }
            }
        }
    }

    async fn complete_startup(self: Arc<Self>, attempt: u64) {
        let mut last_error = String::new();
        let ready = tokio::time::timeout(self.config.readiness_timeout, async {
            loop {
                match self.check_ready(attempt).await {
                    Ok(()) => break Ok(()),
                    Err(error) => {
                        last_error = error.to_string();
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                }
            }
        })
        .await;

        let result = match ready {
            Ok(result) => result,
            Err(_) => Err(anyhow::anyhow!(
                "managed embedding server did not become ready at {}{}",
                self.health_url,
                if last_error.is_empty() {
                    String::new()
                } else {
                    format!(": {last_error}")
                }
            )),
        };

        if let Err(error) = result {
            self.fail_attempt(attempt, error.to_string()).await;
            return;
        }

        if let Err(error) = self.verify_attempt(attempt) {
            self.fail_attempt(attempt, error.to_string()).await;
            return;
        }

        #[cfg(test)]
        if let Some(gate) = self.take_startup_gate() {
            gate.validated.notify_one();
            gate.release.notified().await;
            let published = self.publish_ready(attempt);
            gate.finished.notify_one();
            if !published {
                return;
            }
            return;
        }

        self.publish_ready(attempt);
    }

    async fn check_ready(&self, attempt: u64) -> Result<()> {
        {
            let mut child_guard = self
                .child
                .lock()
                .map_err(|_| anyhow::anyhow!("embedding process lock poisoned"))?;
            if child_guard.shutdown_requested {
                anyhow::bail!("managed embedding server shutdown during startup");
            }
            let process = child_guard
                .process
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!("embedding process is not running"))?;
            if process.attempt != attempt {
                anyhow::bail!("embedding startup attempt was retired");
            }
            if !process.is_owned_by(self) {
                anyhow::bail!("managed embedding listener is not owned by this runtime");
            }
            if process
                .child
                .try_wait()
                .context("failed to inspect embedding server process")?
                .is_some()
            {
                anyhow::bail!("managed embedding server exited during readiness");
            }
        }
        validate_backend_readiness(
            &self.client,
            &self.health_url,
            &self.models_url,
            &self.expected_model_name,
        )
        .await
    }

    fn verify_attempt(&self, attempt: u64) -> Result<()> {
        let mut child_guard = self
            .child
            .lock()
            .map_err(|_| anyhow::anyhow!("embedding process lock poisoned"))?;
        if child_guard.shutdown_requested {
            anyhow::bail!("managed embedding server shutdown during startup");
        }
        let process = child_guard
            .process
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("embedding process exited during readiness"))?;
        if process.attempt != attempt {
            anyhow::bail!("embedding startup attempt was retired");
        }
        if process
            .child
            .try_wait()
            .context("failed to inspect embedding server process")?
            .is_some()
        {
            anyhow::bail!("embedding server exited after readiness");
        }
        self.validate_model_fingerprint()?;
        process.fingerprint_verified = true;
        Ok(())
    }

    fn publish_ready(&self, attempt: u64) -> bool {
        let Ok(mut child_guard) = self.child.lock() else {
            return false;
        };
        if child_guard.shutdown_requested {
            return false;
        }
        let Some(process) = child_guard.process.as_mut() else {
            return false;
        };
        if process.attempt != attempt {
            return false;
        }
        if process.child.try_wait().ok().flatten().is_some() {
            child_guard.process = None;
            self.set_status(EmbeddingBackendStatus::Failed(
                "managed embedding server exited before readiness publication".to_string(),
            ));
            return false;
        }
        self.set_status(EmbeddingBackendStatus::Ready);
        true
    }

    async fn fail_attempt(&self, attempt: u64, error: String) {
        let process = self.child.lock().ok().and_then(|mut child_guard| {
            if child_guard.shutdown_requested
                || !matches!(
                    child_guard.process.as_ref(),
                    Some(process) if process.attempt == attempt
                )
            {
                return None;
            }
            self.set_status(EmbeddingBackendStatus::Failed(error));
            child_guard.process.take()
        });
        terminate_process(process).await;
    }

    #[cfg(test)]
    fn take_startup_gate(&self) -> Option<Arc<StartupGate>> {
        self.startup_gate.lock().ok()?.take()
    }

    #[cfg(test)]
    fn install_startup_gate(&self, gate: Arc<StartupGate>) {
        *self.startup_gate.lock().expect("startup gate lock") = Some(gate);
    }

    fn validate_model_fingerprint(&self) -> Result<()> {
        let current = fingerprint_model(&self.config.model_path);
        if self.expected_fingerprint == "unavailable" || current != self.expected_fingerprint {
            anyhow::bail!("embedding model artifact changed or could not be fingerprinted; recreate the runtime owner before loading it");
        }
        Ok(())
    }

    fn command_arguments(&self) -> Vec<String> {
        #[cfg(test)]
        if let Some(arguments) = &self.config.test_args {
            return arguments.clone();
        }

        vec![
            "-m".to_string(),
            self.config.model_path.display().to_string(),
            "--embedding".to_string(),
            "-ngl".to_string(),
            "0".to_string(),
            "--pooling".to_string(),
            self.pooling.clone(),
            "--embd-normalize".to_string(),
            "2".to_string(),
            "--host".to_string(),
            self.config.host.clone(),
            "--port".to_string(),
            self.config.port.to_string(),
            "--no-warmup".to_string(),
        ]
        .into_iter()
        .chain(
            self.config
                .api_key
                .iter()
                .flat_map(|key| ["--api-key".to_string(), key.clone()]),
        )
        .collect()
    }

    fn shutdown_now(&self) {
        let process = self.child.lock().ok().and_then(|mut child_guard| {
            child_guard.shutdown_requested = true;
            self.set_status(EmbeddingBackendStatus::Failed(
                "managed embedding server shut down".to_string(),
            ));
            child_guard.process.take()
        });
        if let Some(mut process) = process {
            let _ = process.child.start_kill();
        }
    }

    /// Stop the process when no request is in flight and no start is under
    /// way, leaving the server restartable. Requests count themselves before
    /// taking the lifecycle lock, so one that arrives after this check starts
    /// the server again.
    async fn unload_if_idle(&self, min_idle: Duration) -> bool {
        let idle_for = self
            .last_used
            .lock()
            .map(|last_used| last_used.elapsed())
            .unwrap_or_default();
        let process = self.child.lock().ok().and_then(|mut child_guard| {
            if child_guard.shutdown_requested
                || idle_for < min_idle
                || self.in_flight.load(std::sync::atomic::Ordering::SeqCst) > 0
                || !matches!(self.status(), EmbeddingBackendStatus::Ready)
            {
                return None;
            }
            let process = child_guard.process.take()?;
            self.set_status(initial_managed_status(&self.config));
            Some(process)
        });
        let stopped = process.is_some();
        if stopped {
            info!("Stopped the idle managed embedding server; it starts again on the next request");
        }
        terminate_process(process).await;
        stopped
    }

    async fn shutdown(&self) {
        let process = self.child.lock().ok().and_then(|mut child_guard| {
            child_guard.shutdown_requested = true;
            self.set_status(EmbeddingBackendStatus::Failed(
                "managed embedding server shut down".to_string(),
            ));
            child_guard.process.take()
        });
        terminate_process(process).await;
    }
}

async fn terminate_process(process: Option<ManagedEmbeddingProcess>) {
    if let Some(mut process) = process {
        let _ = process.child.kill().await;
        let _ = process.child.wait().await;
    }
}

fn initial_managed_status(config: &ManagedEmbeddingServerConfig) -> EmbeddingBackendStatus {
    if !config.executable_path.is_file() {
        return EmbeddingBackendStatus::Missing(format!(
            "embedding server executable not found at {}",
            config.executable_path.display()
        ));
    }
    if !config.model_path.is_file() {
        return EmbeddingBackendStatus::Missing(format!(
            "embedding model not found at {}",
            config.model_path.display()
        ));
    }
    EmbeddingBackendStatus::Missing("managed embedding server is not running".to_string())
}

impl ManagedEmbeddingProcess {
    fn is_owned_by(&self, server: &ManagedEmbeddingServer) -> bool {
        self.child.id().is_some()
            && self.executable_path == server.config.executable_path
            && self.arguments == server.command_arguments()
    }
}

/// CPU-bound embedding generator connecting to a local OpenAI-compatible server.
#[derive(Clone)]
pub struct CpuEmbedder {
    client: reqwest::Client,
    config: EmbedderConfig,
    managed_server: Option<Arc<ManagedEmbeddingServer>>,
    shared_engine: Option<Arc<dyn SharedEngineAccess>>,
    /// Set when the configured embedding selection cannot run; every request
    /// fails with this reason and status reports it without starting anything.
    unavailable_reason: Option<String>,
    model_fingerprint: String,
}

impl CpuEmbedder {
    /// Create a client for a pre-existing endpoint. The endpoint is still
    /// required to be loopback; production startup uses `with_managed_server`.
    pub fn new(config: EmbedderConfig) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(config.timeout_secs))
            .build()
            .unwrap_or_default();

        Self {
            client,
            config,
            managed_server: None,
            shared_engine: None,
            unavailable_reason: None,
            model_fingerprint: "unmanaged-endpoint".to_string(),
        }
    }

    /// Embeddings served by an engine owned elsewhere (e.g. the oMLX chat
    /// server). `bearer` is sent on every request to that loopback endpoint.
    pub fn with_shared_engine(
        config: EmbedderConfig,
        access: Arc<dyn SharedEngineAccess>,
        bearer: Option<&str>,
        model_path: &Path,
    ) -> Result<Self> {
        validate_loopback_endpoint(&config.endpoint_url)?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(config.timeout_secs))
            .default_headers(bearer_headers(bearer)?)
            .build()
            .context("failed to construct embedding client")?;
        Ok(Self {
            client,
            config,
            managed_server: None,
            shared_engine: Some(access),
            unavailable_reason: None,
            model_fingerprint: fingerprint_model(model_path),
        })
    }

    /// An embedder for a selection that cannot run. Chat is unaffected; RAG
    /// reports `reason` until the selection is fixed.
    pub fn unavailable(config: EmbedderConfig, reason: impl Into<String>) -> Self {
        let mut embedder = Self::new(config);
        embedder.unavailable_reason = Some(reason.into());
        embedder.model_fingerprint = "unavailable".to_string();
        embedder
    }

    /// Create a client whose server is started lazily on the first request.
    pub fn with_managed_server(
        config: EmbedderConfig,
        server_config: ManagedEmbeddingServerConfig,
    ) -> Result<Self> {
        validate_loopback_endpoint(&config.endpoint_url)?;
        if !is_loopback_host(&server_config.host) {
            anyhow::bail!(
                "managed embedding server host must be loopback, got {}",
                server_config.host
            );
        }
        let health_url = health_url(&config.endpoint_url)?;
        let models_url = models_url(&config.endpoint_url)?;
        let model_fingerprint = fingerprint_model(&server_config.model_path);
        let headers = bearer_headers(server_config.api_key.as_deref())?;
        let managed_server = ManagedEmbeddingServer::new(
            server_config,
            health_url,
            models_url,
            config.model_name.clone(),
            config.pooling.clone(),
            model_fingerprint.clone(),
        )?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(config.timeout_secs))
            .default_headers(headers)
            .build()
            .context("failed to construct embedding client")?;
        let managed_server = Arc::new(managed_server);
        register_managed_server(&managed_server);
        Ok(Self {
            client,
            config,
            managed_server: Some(managed_server),
            shared_engine: None,
            unavailable_reason: None,
            model_fingerprint,
        })
    }

    /// Create with the default loopback CPU endpoint.
    pub fn default_cpu() -> Self {
        Self::new(EmbedderConfig::default())
    }

    /// Target embedding dimension.
    pub fn dimension(&self) -> usize {
        self.config.dimension
    }

    /// Return the configured backend state without starting a process.
    pub async fn backend_status(&self) -> EmbeddingBackendStatus {
        if let Some(reason) = &self.unavailable_reason {
            return EmbeddingBackendStatus::Failed(reason.clone());
        }
        if let Some(shared) = &self.shared_engine {
            let readiness = health_url(&self.config.endpoint_url).and_then(|health| {
                models_url(&self.config.endpoint_url).map(|models| (health, models))
            });
            return match readiness {
                Ok((health, models)) => validate_backend_readiness(
                    &self.client,
                    &health,
                    &models,
                    &self.config.model_name,
                )
                .await
                .map_or_else(
                    |_| {
                        EmbeddingBackendStatus::Missing(format!(
                            "embeddings start with the {} server",
                            shared.engine_name()
                        ))
                    },
                    |_| EmbeddingBackendStatus::Ready,
                ),
                Err(error) => EmbeddingBackendStatus::Failed(error.to_string()),
            };
        }
        let Some(server) = &self.managed_server else {
            let readiness = health_url(&self.config.endpoint_url).and_then(|health| {
                models_url(&self.config.endpoint_url).map(|models| (health, models))
            });
            return match readiness {
                Ok((health, models)) => validate_backend_readiness(
                    &self.client,
                    &health,
                    &models,
                    &self.config.model_name,
                )
                .await
                .map_or_else(
                    |error| EmbeddingBackendStatus::Failed(error.to_string()),
                    |_| EmbeddingBackendStatus::Ready,
                ),
                Err(error) => EmbeddingBackendStatus::Failed(error.to_string()),
            };
        };

        let status = server.status();
        let process_state = server.child.lock().ok().map(|mut child_guard| {
            let Some(process) = child_guard.process.as_mut() else {
                return false;
            };
            if process.child.try_wait().ok().flatten().is_some() {
                child_guard.process = None;
                server.set_status(EmbeddingBackendStatus::Failed(
                    "managed embedding server exited before status could be confirmed".to_string(),
                ));
                return false;
            }
            true
        });
        if !process_state.unwrap_or(false)
            && matches!(
                status,
                EmbeddingBackendStatus::Ready | EmbeddingBackendStatus::Starting
            )
        {
            let failed = EmbeddingBackendStatus::Failed(
                "managed embedding server exited before status could be confirmed".to_string(),
            );
            return failed;
        }
        if !process_state.unwrap_or(false) && matches!(status, EmbeddingBackendStatus::Missing(_)) {
            return initial_managed_status(&server.config);
        }
        status
    }

    /// Compute L2 normalization of a float slice.
    pub fn l2_normalize(vector: &[f32]) -> Vec<f32> {
        let sum_sq: f32 = vector.iter().map(|v| v * v).sum();
        let norm = sum_sq.sqrt();
        if norm < 1e-8 {
            vector.to_vec()
        } else {
            vector.iter().map(|v| v / norm).collect()
        }
    }

    #[cfg(any(test, feature = "test-helpers"))]
    /// Generate deterministic vectors for injected tests only.
    pub fn deterministic_fallback_embedding(&self, text: &str) -> Vec<f32> {
        let mut vector = vec![0.0f32; self.config.dimension];
        let lower = text.to_lowercase();
        let words: Vec<&str> = lower.split_whitespace().collect();

        for (i, word) in words.iter().enumerate() {
            let mut h = 5381u64;
            for b in word.bytes() {
                h = ((h << 5).wrapping_add(h)).wrapping_add(b as u64);
            }
            let idx = (h as usize) % self.config.dimension;
            let sign = if (h & 1) == 0 { 1.0 } else { -1.0 };
            let pos_decay = 1.0 / (1.0 + (i as f32) * 0.05);
            vector[idx] += sign * pos_decay;
        }

        let chars: Vec<char> = lower.chars().collect();
        for window in chars.windows(3) {
            let mut h = 0u64;
            for &c in window {
                h = h.wrapping_mul(31).wrapping_add(c as u64);
            }
            let idx = (h as usize) % self.config.dimension;
            vector[idx] += 0.5;
        }

        Self::l2_normalize(&vector)
    }

    async fn ensure_ready(&self) -> Result<()> {
        validate_loopback_endpoint(&self.config.endpoint_url)?;
        if let Some(server) = &self.managed_server {
            server.ensure_ready().await?;
        } else {
            let health = health_url(&self.config.endpoint_url)?;
            let models = models_url(&self.config.endpoint_url)?;
            validate_backend_readiness(&self.client, &health, &models, &self.config.model_name)
                .await?;
        }
        Ok(())
    }

    async fn embed_prefixed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(reason) = &self.unavailable_reason {
            return Err(EmbeddingError::Unavailable(reason.clone()).into());
        }
        // Holding the guard keeps a shared engine loaded for this request.
        let _engine_guard = match &self.shared_engine {
            Some(shared) => Some(shared.acquire().await.map_err(|error| {
                anyhow::Error::new(EmbeddingError::Unavailable(format!("{error:#}")))
            })?),
            None => None,
        };
        let _in_flight = self
            .managed_server
            .as_ref()
            .map(|server| InFlight::enter(server));
        self.ensure_ready()
            .await
            .map_err(|error| anyhow::Error::new(EmbeddingError::Unavailable(error.to_string())))?;

        debug!(
            "Requesting CPU embeddings for batch of {} texts from {}",
            texts.len(),
            self.config.endpoint_url
        );
        let req_body = EmbeddingRequest {
            model: &self.config.model_name,
            input: texts.to_vec(),
        };
        let response = self
            .client
            .post(&self.config.endpoint_url)
            .json(&req_body)
            .send()
            .await
            .map_err(|error| {
                anyhow::Error::new(EmbeddingError::Unavailable(format!(
                    "{}: {error}",
                    self.config.endpoint_url
                )))
            })?;
        let status = response.status();
        if !status.is_success() {
            return Err(EmbeddingError::Unavailable(format!(
                "HTTP {} at {}",
                status, self.config.endpoint_url
            ))
            .into());
        }

        let parsed = response
            .json::<EmbeddingResponse>()
            .await
            .map_err(|error| {
                anyhow::Error::new(EmbeddingError::Protocol(format!("malformed JSON: {error}")))
            })?;
        validate_embedding_response(&parsed.data, texts.len(), self.config.dimension)
    }

    /// Generate a query embedding with the model-card-required query prefix.
    pub async fn embed(&self, text: &str) -> Result<Vec<f32>> {
        self.embed_query(text).await
    }

    /// Generate document embeddings with the model-card-required document prefix.
    pub async fn embed_batch(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        self.embed_documents(texts).await
    }
}

#[async_trait]
impl EmbeddingProvider for CpuEmbedder {
    fn dimension(&self) -> usize {
        self.dimension()
    }

    fn identity(&self) -> EmbeddingIdentity {
        EmbeddingIdentity {
            endpoint_url: self.config.endpoint_url.clone(),
            model_name: self.config.model_name.clone(),
            model_fingerprint: self.model_fingerprint.clone(),
            dimension: self.config.dimension,
            query_prefix: self.config.query_prefix.clone(),
            document_prefix: self.config.document_prefix.clone(),
            pooling: self.config.pooling.clone(),
            normalization: "l2".to_string(),
        }
    }

    fn shutdown(&self) {
        if let Some(server) = &self.managed_server {
            server.shutdown_now();
        }
    }

    async fn shutdown_async(&self) {
        if let Some(server) = &self.managed_server {
            server.shutdown().await;
        }
    }

    async fn backend_status(&self) -> EmbeddingBackendStatus {
        CpuEmbedder::backend_status(self).await
    }

    async fn embed_documents(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        let prefixed = texts
            .iter()
            .map(|text| format!("{}{}", self.config.document_prefix, text))
            .collect::<Vec<_>>();
        self.embed_prefixed(&prefixed).await
    }

    async fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        let prefixed = vec![format!("{}{}", self.config.query_prefix, text)];
        self.embed_prefixed(&prefixed)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("embedding backend returned no query vector"))
    }
}

fn validate_embedding_response(
    data: &[EmbeddingData],
    expected_count: usize,
    expected_dimension: usize,
) -> Result<Vec<Vec<f32>>> {
    if data.len() != expected_count {
        return Err(EmbeddingError::Protocol(format!(
            "embedding response count mismatch: expected {}, got {}",
            expected_count,
            data.len()
        ))
        .into());
    }

    let mut ordered = vec![None; expected_count];
    for item in data {
        if item.index >= expected_count || ordered[item.index].is_some() {
            return Err(EmbeddingError::Protocol(format!(
                "embedding response contains invalid or duplicate index {}",
                item.index
            ))
            .into());
        }
        if item.embedding.len() != expected_dimension {
            return Err(EmbeddingError::Protocol(format!(
                "embedding dimension mismatch at index {}: expected {}, got {}",
                item.index,
                expected_dimension,
                item.embedding.len()
            ))
            .into());
        }
        if item.embedding.is_empty() || item.embedding.iter().any(|value| !value.is_finite()) {
            return Err(EmbeddingError::Protocol(format!(
                "embedding at index {} is empty or contains non-finite values",
                item.index
            ))
            .into());
        }
        let normalized = CpuEmbedder::l2_normalize(&item.embedding);
        let norm = normalized
            .iter()
            .map(|value| value * value)
            .sum::<f32>()
            .sqrt();
        if !norm.is_finite() || norm < 1e-8 {
            return Err(EmbeddingError::Protocol(format!(
                "embedding at index {} has zero or invalid norm",
                item.index
            ))
            .into());
        }
        ordered[item.index] = Some(normalized);
    }

    ordered
        .into_iter()
        .enumerate()
        .map(|(index, vector)| {
            vector.ok_or_else(|| {
                anyhow::Error::new(EmbeddingError::Protocol(format!(
                    "missing embedding index {}",
                    index
                )))
            })
        })
        .collect()
}

fn health_url(endpoint_url: &str) -> Result<String> {
    let mut url = reqwest::Url::parse(endpoint_url).context("invalid embedding endpoint URL")?;
    url.set_path("/health");
    url.set_query(None);
    Ok(url.to_string())
}

/// An `Authorization: Bearer` header marked sensitive, or no headers.
fn bearer_headers(key: Option<&str>) -> Result<reqwest::header::HeaderMap> {
    let mut headers = reqwest::header::HeaderMap::new();
    if let Some(key) = key {
        let mut value = reqwest::header::HeaderValue::from_str(&format!("Bearer {key}"))
            .context("invalid embedding API key")?;
        value.set_sensitive(true);
        headers.insert(reqwest::header::AUTHORIZATION, value);
    }
    Ok(headers)
}

fn models_url(endpoint_url: &str) -> Result<String> {
    let mut url = reqwest::Url::parse(endpoint_url).context("invalid embedding endpoint URL")?;
    url.set_path("/v1/models");
    url.set_query(None);
    Ok(url.to_string())
}

fn validate_managed_artifacts(config: &ManagedEmbeddingServerConfig) -> Result<()> {
    if !config.executable_path.is_file() {
        anyhow::bail!(
            "embedding server executable not found at {}",
            config.executable_path.display()
        );
    }
    if !config.model_path.is_file() {
        anyhow::bail!(
            "embedding model not found at {}",
            config.model_path.display()
        );
    }
    Ok(())
}

async fn validate_backend_readiness(
    client: &reqwest::Client,
    health_url: &str,
    models_url: &str,
    expected_model_name: &str,
) -> Result<()> {
    let health_response = client
        .get(health_url)
        .send()
        .await
        .with_context(|| format!("failed to query embedding health at {health_url}"))?;
    if !health_response.status().is_success() {
        anyhow::bail!(
            "embedding health check returned HTTP {}",
            health_response.status()
        );
    }

    let models_response = client
        .get(models_url)
        .send()
        .await
        .with_context(|| format!("failed to query embedding models at {models_url}"))?;
    if !models_response.status().is_success() {
        anyhow::bail!(
            "embedding model identity check returned HTTP {}",
            models_response.status()
        );
    }
    let models = models_response
        .json::<serde_json::Value>()
        .await
        .context("embedding model identity response was malformed JSON")?;
    let matches = models
        .get("data")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|entries| {
            entries.iter().any(|entry| {
                entry
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|model| model == expected_model_name)
            })
        });
    if !matches {
        anyhow::bail!("embedding backend model identity mismatch: expected {expected_model_name}");
    }
    Ok(())
}

fn fingerprint_model(path: &Path) -> String {
    if path.is_dir() {
        return fingerprint_model_dir(path);
    }
    let Ok(mut file) = File::open(path) else {
        return "unavailable".to_string();
    };
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return format!("sha256:{:x}", hasher.finalize()),
            Ok(read) => hasher.update(&buffer[..read]),
            Err(_) => return "unavailable".to_string(),
        }
    }
}

/// Fingerprint a model folder from its file names, sizes and JSON metadata.
/// Weight files are identified by name and size rather than hashed in full.
fn fingerprint_model_dir(path: &Path) -> String {
    let Ok(entries) = std::fs::read_dir(path) else {
        return "unavailable".to_string();
    };
    let mut files = entries
        .flatten()
        .filter_map(|entry| {
            let metadata = entry.metadata().ok()?;
            metadata.is_file().then(|| {
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    metadata.len(),
                )
            })
        })
        .collect::<Vec<_>>();
    files.sort();
    let mut hasher = Sha256::new();
    for (name, size) in &files {
        hasher.update(name.as_bytes());
        hasher.update(size.to_le_bytes());
        if name.ends_with(".json") {
            match std::fs::read(path.join(name)) {
                Ok(bytes) => hasher.update(&bytes),
                Err(_) => return "unavailable".to_string(),
            }
        }
    }
    format!("sha256-dir:{:x}", hasher.finalize())
}

fn validate_loopback_endpoint(endpoint_url: &str) -> Result<()> {
    let url = reqwest::Url::parse(endpoint_url).context("invalid embedding endpoint URL")?;
    if url.scheme() != "http" {
        anyhow::bail!(
            "embedding endpoint must use local HTTP, got {}",
            url.scheme()
        );
    }
    let host = url
        .host_str()
        .ok_or_else(|| anyhow::anyhow!("embedding endpoint has no host"))?;
    if !is_loopback_host(host) {
        anyhow::bail!("embedding endpoint must be loopback, got {}", host);
    }
    Ok(())
}

use crate::net::is_loopback_host;

#[cfg(any(test, feature = "test-helpers"))]
/// Deterministic provider available only to tests and test-helper builds.
pub struct DeterministicTestEmbedder {
    embedder: CpuEmbedder,
}

#[cfg(any(test, feature = "test-helpers"))]
impl DeterministicTestEmbedder {
    pub fn new(dimension: usize) -> Self {
        let config = EmbedderConfig {
            dimension,
            endpoint_url: "http://127.0.0.1:0/v1/embeddings".to_string(),
            ..Default::default()
        };
        Self {
            embedder: CpuEmbedder::new(config),
        }
    }

    fn strip_prefix(text: &str) -> &str {
        text.strip_prefix("search_query: ")
            .or_else(|| text.strip_prefix("search_document: "))
            .unwrap_or(text)
    }
}

#[cfg(any(test, feature = "test-helpers"))]
#[async_trait]
impl EmbeddingProvider for DeterministicTestEmbedder {
    fn dimension(&self) -> usize {
        self.embedder.dimension()
    }

    fn identity(&self) -> EmbeddingIdentity {
        let mut identity = self.embedder.identity();
        identity.endpoint_url = "test://deterministic".to_string();
        identity.model_name = "deterministic-test-embedder".to_string();
        identity
    }

    async fn embed_documents(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        Ok(texts
            .iter()
            .map(|text| {
                self.embedder
                    .deterministic_fallback_embedding(Self::strip_prefix(text))
            })
            .collect())
    }

    async fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        Ok(self
            .embedder
            .deterministic_fallback_embedding(Self::strip_prefix(text)))
    }
}

pub mod onnx;
pub mod unigram;
pub use onnx::{
    find_onnx_model_file, is_valid_onnx_embedder_dir, OnnxMiniLmEmbedder, ONNX_MINILM_DIMENSION,
    ONNX_MINILM_MODEL_NAME,
};

#[cfg(test)]
mod tests;
