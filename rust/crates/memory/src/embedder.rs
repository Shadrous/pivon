use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tracing::{debug, info};

/// Default embedding vector dimension for nomic-embed-text-v2.
pub const DEFAULT_EMBEDDING_DIMENSION: usize = 768;

/// Request format for OpenAI-compatible /v1/embeddings endpoint.
#[derive(Serialize)]
struct EmbeddingRequest<'a> {
    model: &'a str,
    input: Vec<&'a str>,
}

/// Response format from /v1/embeddings endpoint.
#[derive(Deserialize)]
struct EmbeddingResponse {
    data: Vec<EmbeddingData>,
}

#[derive(Deserialize)]
struct EmbeddingData {
    embedding: Vec<f32>,
    index: usize,
}

/// Configuration for CPU embedding engine.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbedderConfig {
    pub endpoint_url: String,
    pub model_name: String,
    pub dimension: usize,
    pub timeout_secs: u64,
}

impl Default for EmbedderConfig {
    fn default() -> Self {
        Self {
            endpoint_url: "http://127.0.0.1:8081/v1/embeddings".to_string(),
            model_name: "nomic-embed-text-v2-moe.Q4_K_M.gguf".to_string(),
            dimension: DEFAULT_EMBEDDING_DIMENSION,
            timeout_secs: 30,
        }
    }
}

/// CPU-bound embedding generator connecting to local CPU llama-server or fallback engine.
#[derive(Clone)]
pub struct CpuEmbedder {
    client: reqwest::Client,
    config: EmbedderConfig,
}

impl CpuEmbedder {
    /// Create a new CpuEmbedder with custom configuration.
    pub fn new(config: EmbedderConfig) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(config.timeout_secs))
            .build()
            .unwrap_or_default();

        Self { client, config }
    }

    /// Create with default configuration (port 8081 CPU endpoint).
    pub fn default_cpu() -> Self {
        Self::new(EmbedderConfig::default())
    }

    /// Target embedding dimension.
    pub fn dimension(&self) -> usize {
        self.config.dimension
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

    /// Generate deterministic bag-of-words / character-trigram pseudo-embedding for testing or offline fallback.
    pub fn deterministic_fallback_embedding(&self, text: &str) -> Vec<f32> {
        let mut vector = vec![0.0f32; self.config.dimension];
        let lower = text.to_lowercase();
        let words: Vec<&str> = lower.split_whitespace().collect();

        // 1. Word hash projection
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

        // 2. Character trigram projection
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

    /// Generate an embedding for a single text string.
    pub async fn embed(&self, text: &str) -> Result<Vec<f32>> {
        let results = self.embed_batch(&[text]).await?;
        results
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("Received empty embedding response"))
    }

    /// Generate normalized embeddings for a batch of text chunks.
    pub async fn embed_batch(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }

        debug!(
            "Requesting CPU embeddings for batch of {} texts...",
            texts.len()
        );

        let req_body = EmbeddingRequest {
            model: &self.config.model_name,
            input: texts.to_vec(),
        };

        match self
            .client
            .post(&self.config.endpoint_url)
            .json(&req_body)
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                match resp.json::<EmbeddingResponse>().await {
                    Ok(parsed) => {
                        let mut data = parsed.data;
                        data.sort_by_key(|d| d.index);
                        let normalized: Vec<Vec<f32>> = data
                            .into_iter()
                            .map(|d| Self::l2_normalize(&d.embedding))
                            .collect();
                        return Ok(normalized);
                    }
                    Err(e) => {
                        debug!("Failed to parse embedding server JSON response: {}", e);
                    }
                }
            }
            Ok(resp) => {
                debug!("Embedding server responded with status: {}", resp.status());
            }
            Err(e) => {
                debug!(
                    "Cannot reach embedding server at {}: {}. Using fallback.",
                    self.config.endpoint_url, e
                );
            }
        };

        // Fallback for offline/test environments
        info!(
            "Using CPU deterministic embedding fallback for {} chunks",
            texts.len()
        );
        let fallback_embeddings: Vec<Vec<f32>> = texts
            .iter()
            .map(|t| self.deterministic_fallback_embedding(t))
            .collect();

        Ok(fallback_embeddings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_l2_normalization() {
        let raw = vec![3.0, 4.0];
        let normalized = CpuEmbedder::l2_normalize(&raw);
        assert_eq!(normalized.len(), 2);
        assert!((normalized[0] - 0.6).abs() < 1e-6);
        assert!((normalized[1] - 0.8).abs() < 1e-6);
    }

    #[tokio::test]
    async fn test_deterministic_embedding_consistency() {
        let embedder = CpuEmbedder::default_cpu();

        let text_a = "Rust is a systems programming language focused on safety.";
        let text_b = "Rust is a language emphasizing memory safety and speed.";
        let text_c = "Cooking pasta requires boiling water and salt.";

        let emb_a = embedder.embed(text_a).await.unwrap();
        let emb_b = embedder.embed(text_b).await.unwrap();
        let emb_c = embedder.embed(text_c).await.unwrap();

        assert_eq!(emb_a.len(), DEFAULT_EMBEDDING_DIMENSION);
        assert_eq!(emb_b.len(), DEFAULT_EMBEDDING_DIMENSION);

        // Dot product between similar sentences should be higher than unrelated sentence
        let sim_ab: f32 = emb_a.iter().zip(emb_b.iter()).map(|(x, y)| x * y).sum();
        let sim_ac: f32 = emb_a.iter().zip(emb_c.iter()).map(|(x, y)| x * y).sum();

        assert!(
            sim_ab > sim_ac,
            "Expected sim(a,b) [{}] > sim(a,c) [{}]",
            sim_ab,
            sim_ac
        );
    }
}
