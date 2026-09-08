use anyhow::{Context, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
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
    pub dimension: usize,
    pub query_prefix: String,
    pub document_prefix: String,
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
    Ready,
    Unavailable(String),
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
    async fn embed_documents(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>>;
    async fn embed_query(&self, text: &str) -> Result<Vec<f32>>;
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
}

fn default_query_prefix() -> String {
    "search_query: ".to_string()
}

fn default_document_prefix() -> String {
    "search_document: ".to_string()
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
}

struct ManagedEmbeddingServer {
    config: ManagedEmbeddingServerConfig,
    health_url: String,
    client: reqwest::Client,
    child: Mutex<Option<Child>>,
}

impl ManagedEmbeddingServer {
    fn new(config: ManagedEmbeddingServerConfig, health_url: String) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(500))
            .build()
            .context("failed to construct embedding readiness client")?;
        Ok(Self {
            config,
            health_url,
            client,
            child: Mutex::new(None),
        })
    }

    async fn is_ready(&self) -> bool {
        self.client
            .get(&self.health_url)
            .send()
            .await
            .is_ok_and(|response| response.status().is_success())
    }

    async fn ensure_ready(&self) -> Result<()> {
        if self.is_ready().await {
            return Ok(());
        }

        let mut child_guard = self.child.lock().await;
        if self.is_ready().await {
            return Ok(());
        }

        if let Some(child) = child_guard.as_mut() {
            if child
                .try_wait()
                .context("failed to inspect embedding server process")?
                .is_some()
            {
                *child_guard = None;
                anyhow::bail!("managed embedding server exited before becoming ready");
            }
        } else {
            if !self.config.executable_path.is_file() {
                anyhow::bail!(
                    "embedding server executable not found at {}",
                    self.config.executable_path.display()
                );
            }
            if !self.config.model_path.is_file() {
                anyhow::bail!(
                    "embedding model not found at {}",
                    self.config.model_path.display()
                );
            }

            info!(
                "Starting managed CPU embedding server: {} -m {} --embedding -ngl 0 --host {} --port {}",
                self.config.executable_path.display(),
                self.config.model_path.display(),
                self.config.host,
                self.config.port
            );
            let mut command = Command::new(&self.config.executable_path);
            command
                .arg("-m")
                .arg(&self.config.model_path)
                .arg("--embedding")
                .arg("-ngl")
                .arg("0")
                .arg("--pooling")
                .arg("mean")
                .arg("--embd-normalize")
                .arg("2")
                .arg("--host")
                .arg(&self.config.host)
                .arg("--port")
                .arg(self.config.port.to_string())
                .arg("--no-warmup")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true);

            #[cfg(windows)]
            command.creation_flags(0x08000000);

            let child = command.spawn().with_context(|| {
                format!(
                    "failed to start embedding server {}",
                    self.config.executable_path.display()
                )
            })?;
            *child_guard = Some(child);
        }

        let ready = tokio::time::timeout(self.config.readiness_timeout, async {
            loop {
                if self.is_ready().await {
                    return true;
                }
                if child_guard
                    .as_mut()
                    .and_then(|child| child.try_wait().ok().flatten())
                    .is_some()
                {
                    return false;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or(false);

        if !ready {
            if let Some(mut child) = child_guard.take() {
                let _ = child.kill().await;
                let _ = child.wait().await;
            }
            anyhow::bail!(
                "managed embedding server did not become ready at {}",
                self.health_url
            );
        }

        Ok(())
    }
}

/// CPU-bound embedding generator connecting to a local OpenAI-compatible server.
#[derive(Clone)]
pub struct CpuEmbedder {
    client: reqwest::Client,
    config: EmbedderConfig,
    managed_server: Option<Arc<ManagedEmbeddingServer>>,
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
        }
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
        let managed_server = ManagedEmbeddingServer::new(server_config, health_url)?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(config.timeout_secs))
            .build()
            .context("failed to construct embedding client")?;
        Ok(Self {
            client,
            config,
            managed_server: Some(Arc::new(managed_server)),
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
        let Some(server) = &self.managed_server else {
            return match health_url(&self.config.endpoint_url) {
                Ok(url) => {
                    if self
                        .client
                        .get(&url)
                        .send()
                        .await
                        .is_ok_and(|response| response.status().is_success())
                    {
                        EmbeddingBackendStatus::Ready
                    } else {
                        EmbeddingBackendStatus::Unavailable(format!(
                            "embedding server is not ready at {}",
                            self.config.endpoint_url
                        ))
                    }
                }
                Err(error) => EmbeddingBackendStatus::Unavailable(error.to_string()),
            };
        };

        if server.is_ready().await {
            EmbeddingBackendStatus::Ready
        } else {
            EmbeddingBackendStatus::Unavailable(format!(
                "managed embedding server is not ready at {}",
                self.config.endpoint_url
            ))
        }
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
        }
        Ok(())
    }

    async fn embed_prefixed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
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
            dimension: self.config.dimension,
            query_prefix: self.config.query_prefix.clone(),
            document_prefix: self.config.document_prefix.clone(),
            normalization: "l2".to_string(),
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

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn test_l2_normalization() {
        let raw = vec![3.0, 4.0];
        let normalized = CpuEmbedder::l2_normalize(&raw);
        assert_eq!(normalized.len(), 2);
        assert!((normalized[0] - 0.6).abs() < 1e-6);
        assert!((normalized[1] - 0.8).abs() < 1e-6);
    }

    #[test]
    fn rejects_non_loopback_endpoint() {
        let config = EmbedderConfig {
            endpoint_url: "https://example.com/v1/embeddings".to_string(),
            ..EmbedderConfig::default()
        };
        assert!(CpuEmbedder::with_managed_server(
            config,
            ManagedEmbeddingServerConfig {
                executable_path: PathBuf::from("missing"),
                model_path: PathBuf::from("missing"),
                host: "127.0.0.1".to_string(),
                port: 8081,
                readiness_timeout: Duration::from_millis(10),
            }
        )
        .is_err());
    }

    #[test]
    fn deterministic_provider_is_test_scoped() {
        let provider = DeterministicTestEmbedder::new(8);
        assert_eq!(provider.dimension(), 8);
        assert_eq!(
            provider.identity().model_name,
            "deterministic-test-embedder"
        );
    }

    fn valid_data() -> Vec<EmbeddingData> {
        vec![EmbeddingData {
            embedding: vec![3.0, 4.0],
            index: 0,
        }]
    }

    #[test]
    fn validates_count_dimension_indices_and_finite_values() {
        assert!(validate_embedding_response(&[], 1, 2)
            .unwrap_err()
            .to_string()
            .contains("count mismatch"));
        assert!(validate_embedding_response(
            &[EmbeddingData {
                embedding: vec![1.0],
                index: 0,
            }],
            1,
            2
        )
        .unwrap_err()
        .to_string()
        .contains("dimension mismatch"));
        assert!(validate_embedding_response(
            &[EmbeddingData {
                embedding: vec![1.0, 2.0],
                index: 1,
            }],
            1,
            2
        )
        .is_err());
        assert!(validate_embedding_response(
            &[EmbeddingData {
                embedding: vec![f32::NAN, 1.0],
                index: 0,
            }],
            1,
            2
        )
        .unwrap_err()
        .to_string()
        .contains("non-finite"));
        assert_eq!(
            validate_embedding_response(&valid_data(), 1, 2).unwrap()[0].len(),
            2
        );
    }

    async fn response_server(status: &str, body: &str, delay: Option<Duration>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let body = body.to_string();
        let status = status.to_string();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request).await;
            if let Some(delay) = delay {
                tokio::time::sleep(delay).await;
                return;
            }
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        });
        format!("http://{address}/v1/embeddings")
    }

    fn test_config(endpoint_url: String) -> EmbedderConfig {
        EmbedderConfig {
            endpoint_url,
            model_name: "test-model".to_string(),
            dimension: 2,
            timeout_secs: 1,
            ..EmbedderConfig::default()
        }
    }

    #[tokio::test]
    async fn rejects_http_500_and_malformed_responses_without_fallback() {
        let server = response_server("500 Internal Server Error", "{}", None).await;
        let error = CpuEmbedder::new(test_config(server))
            .embed_documents(&["content"])
            .await
            .unwrap_err();
        assert!(error.to_string().contains("HTTP 500"));

        let server = response_server("200 OK", "not-json", None).await;
        let error = CpuEmbedder::new(test_config(server))
            .embed_documents(&["content"])
            .await
            .unwrap_err();
        assert!(error.to_string().contains("malformed JSON"));
    }

    #[tokio::test]
    async fn rejects_embedding_timeout_without_fallback() {
        let server = response_server("200 OK", "", Some(Duration::from_secs(2))).await;
        let error = CpuEmbedder::new(test_config(server))
            .embed_documents(&["content"])
            .await
            .unwrap_err();
        assert!(error.to_string().contains("unavailable"));
    }
}
