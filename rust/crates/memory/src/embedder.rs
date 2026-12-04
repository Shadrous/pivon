use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;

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
/// Production uses the in-process [`OnnxMiniLmEmbedder`]. Tests inject
/// [`DeterministicTestEmbedder`] so no model weights are required.
#[async_trait]
pub trait EmbeddingProvider: Send + Sync {
    fn dimension(&self) -> usize;
    /// Maximum number of content tokens (excluding special tokens like BOS/EOS)
    /// that this embedder encodes without truncation.
    fn max_content_tokens(&self) -> usize {
        ONNX_MINILM_MAX_CONTENT_TOKENS
    }
    /// Count content tokens for `text` using this embedder's tokenizer.
    fn count_content_tokens(&self, text: &str) -> usize {
        text.split_whitespace().count()
    }
    fn identity(&self) -> EmbeddingIdentity;
    async fn backend_status(&self) -> EmbeddingBackendStatus {
        EmbeddingBackendStatus::Ready
    }
    fn shutdown(&self) {}
    async fn shutdown_async(&self) {}
    async fn embed_documents(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>>;
    async fn embed_query(&self, text: &str) -> Result<Vec<f32>>;
}

/// L2-normalize an embedding vector so cosine similarity equals dot product.
pub fn l2_normalize(v: &[f32]) -> Vec<f32> {
    let norm_sq: f32 = v.iter().map(|x| x * x).sum();
    let norm = norm_sq.sqrt();
    if norm > 1e-12 {
        v.iter().map(|x| x / norm).collect()
    } else {
        vec![0.0; v.len()]
    }
}

/// Placeholder provider when the in-process ONNX MiniLM model is not installed.
pub struct UnavailableEmbedder {
    reason: String,
}

impl UnavailableEmbedder {
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

#[async_trait]
impl EmbeddingProvider for UnavailableEmbedder {
    fn dimension(&self) -> usize {
        ONNX_MINILM_DIMENSION
    }

    fn identity(&self) -> EmbeddingIdentity {
        EmbeddingIdentity {
            endpoint_url: "unavailable://minilm".to_string(),
            model_name: ONNX_MINILM_MODEL_NAME.to_string(),
            model_fingerprint: "unavailable".to_string(),
            dimension: ONNX_MINILM_DIMENSION,
            query_prefix: String::new(),
            document_prefix: String::new(),
            pooling: "mean".to_string(),
            normalization: "l2".to_string(),
        }
    }

    async fn backend_status(&self) -> EmbeddingBackendStatus {
        EmbeddingBackendStatus::Missing(self.reason.clone())
    }

    async fn embed_documents(&self, _texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        Err(EmbeddingError::Unavailable(self.reason.clone()).into())
    }

    async fn embed_query(&self, _text: &str) -> Result<Vec<f32>> {
        Err(EmbeddingError::Unavailable(self.reason.clone()).into())
    }
}

#[cfg(any(test, feature = "test-helpers"))]
/// Deterministic provider available only to tests and test-helper builds.
pub struct DeterministicTestEmbedder {
    dimension: usize,
}

#[cfg(any(test, feature = "test-helpers"))]
impl DeterministicTestEmbedder {
    pub fn new(dimension: usize) -> Self {
        Self { dimension }
    }

    fn strip_prefix(text: &str) -> &str {
        text.strip_prefix("search_query: ")
            .or_else(|| text.strip_prefix("search_document: "))
            .unwrap_or(text)
    }

    fn deterministic_embedding(&self, text: &str) -> Vec<f32> {
        let mut vec = vec![0.0f32; self.dimension];
        let words: Vec<&str> = text.split_whitespace().collect();
        for (idx, word) in words.iter().enumerate() {
            let hash = word.bytes().fold(5381u64, |acc, b| {
                acc.wrapping_mul(33).wrapping_add(b as u64)
            });
            let pos = (hash as usize) % self.dimension;
            let sign = if hash & 1 == 0 { 1.0 } else { -1.0 };
            vec[pos] += sign * (1.0 / ((idx + 1) as f32).sqrt());
        }
        l2_normalize(&vec)
    }
}

#[cfg(any(test, feature = "test-helpers"))]
#[async_trait]
impl EmbeddingProvider for DeterministicTestEmbedder {
    fn dimension(&self) -> usize {
        self.dimension
    }

    fn identity(&self) -> EmbeddingIdentity {
        EmbeddingIdentity {
            endpoint_url: "test://deterministic".to_string(),
            model_name: "deterministic-test-embedder".to_string(),
            model_fingerprint: "unconfigured".to_string(),
            dimension: self.dimension,
            query_prefix: "search_query: ".to_string(),
            document_prefix: "search_document: ".to_string(),
            pooling: "mean".to_string(),
            normalization: "l2".to_string(),
        }
    }

    async fn embed_documents(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        Ok(texts
            .iter()
            .map(|text| self.deterministic_embedding(Self::strip_prefix(text)))
            .collect())
    }

    async fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        Ok(self.deterministic_embedding(Self::strip_prefix(text)))
    }
}

pub mod onnx;
mod unigram;
pub use onnx::{
    find_onnx_model_file, is_valid_onnx_embedder_dir, OnnxMiniLmEmbedder, ONNX_MINILM_DIMENSION,
    ONNX_MINILM_MAX_CONTENT_TOKENS, ONNX_MINILM_MODEL_NAME,
};

#[cfg(test)]
mod tests;
