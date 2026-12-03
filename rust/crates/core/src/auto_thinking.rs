//! Auto-thinking classifier backed by the unified in-process ONNX MiniLM embedder.
//!
//! When MiniLM is not installed, Auto-thinking falls back cleanly to `Thinking::On`.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::thinking::{AutoThinking, AutoThinkingModel};

/// Dimensions of the unified in-process ONNX MiniLM embedder.
pub const MINILM_DIMS: usize = pivon_memory::ONNX_MINILM_DIMENSION;
/// Number of features for the 384-dim ONNX MiniLM model.
pub const MINILM_FEATURES: usize = MINILM_DIMS * 3 + 3;
/// Classes in head order.
pub const CLASSES: [AutoThinking; 3] =
    [AutoThinking::Off, AutoThinking::Quick, AutoThinking::Chosen];
/// The trained head that ships with the app for the unified ONNX MiniLM model.
const BUNDLED_MINILM_HEAD: &str = include_str!("../../../config/auto_thinking_minilm_head.json");

/// Mean-center and L2-normalize a dense embedding vector.
pub fn center_and_normalize(vec: &[f32], mean: &[f32]) -> Vec<f32> {
    let mut out: Vec<f32> = if mean.len() == vec.len() {
        vec.iter().zip(mean).map(|(v, m)| v - m).collect()
    } else {
        vec.to_vec()
    };
    let norm = out.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm > 0.0 {
        out.iter_mut().for_each(|v| *v /= norm);
    }
    out
}

/// Build the 1,155-dim feature vector from precomputed (mean-centered, L2-normalized)
/// MiniLM embeddings for a message and its optional previous reply.
pub fn minilm_features_from_vectors(
    user: &[f32],
    reply: Option<&[f32]>,
    message: &str,
    previous: Option<&str>,
) -> Vec<f32> {
    let zero = [0.0_f32; MINILM_DIMS];
    let reply_vec = reply.unwrap_or(&zero);
    let user_words = message.split_whitespace().count();
    let reply_chars = previous.map(|text| text.chars().count()).unwrap_or(0);
    let mut out = Vec::with_capacity(user.len() * 3 + 3);
    out.extend_from_slice(user);
    out.extend_from_slice(reply_vec);
    out.extend(user.iter().zip(reply_vec).map(|(a, b)| a * b * 8.0));
    out.push(if previous.is_some() { 1.0 } else { 0.0 });
    out.push(((1 + user_words) as f32).ln() / 4.0);
    out.push(((1 + reply_chars) as f32).ln() / 8.0);
    out
}

/// Feature vector for a message and the reply before it using the in-process ONNX MiniLM embedder.
pub fn minilm_features(
    embedder: &pivon_memory::OnnxMiniLmEmbedder,
    mean: &[f32],
    message: &str,
    previous: Option<&str>,
) -> Result<Vec<f32>> {
    let user = center_and_normalize(&embedder.embed_text_sync(message)?, mean);
    let reply = match previous {
        Some(text) => Some(center_and_normalize(&embedder.embed_text_sync(text)?, mean)),
        None => None,
    };
    Ok(minilm_features_from_vectors(
        &user,
        reply.as_deref(),
        message,
        previous,
    ))
}

/// A trained softmax head with decision thresholds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Head {
    pub version: u32,
    pub weights: Vec<Vec<f32>>,
    pub bias: Vec<f32>,
    pub chosen_threshold: f32,
    pub off_threshold: f32,
    #[serde(default)]
    pub mean: Vec<f32>,
}

impl Head {
    pub fn probabilities(&self, features: &[f32]) -> [f32; 3] {
        let logits: Vec<f32> = self
            .weights
            .iter()
            .zip(&self.bias)
            .map(|(row, bias)| row.iter().zip(features).map(|(w, x)| w * x).sum::<f32>() + bias)
            .collect();
        let max = logits.iter().cloned().fold(f32::MIN, f32::max);
        let exp: Vec<f32> = logits.iter().map(|l| (l - max).exp()).collect();
        let total: f32 = exp.iter().sum();
        [exp[0] / total, exp[1] / total, exp[2] / total]
    }

    pub fn decide(&self, features: &[f32]) -> AutoThinking {
        let [off, _, chosen] = self.probabilities(features);
        if chosen >= self.chosen_threshold {
            AutoThinking::Chosen
        } else if off >= self.off_threshold {
            AutoThinking::Off
        } else {
            AutoThinking::Quick
        }
    }
}

/// Auto-thinking model backed by the unified in-process ONNX MiniLM embedder.
pub struct MiniLmAutoThinking {
    embedder: std::sync::Arc<pivon_memory::OnnxMiniLmEmbedder>,
    head: Head,
}

impl MiniLmAutoThinking {
    pub fn from_embedder(
        embedder: std::sync::Arc<pivon_memory::OnnxMiniLmEmbedder>,
    ) -> Result<Self> {
        let head: Head =
            match std::fs::read_to_string(embedder.model_dir().join("auto_thinking_head.json")) {
                Ok(text) => serde_json::from_str(&text)?,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    serde_json::from_str(BUNDLED_MINILM_HEAD)?
                }
                Err(error) => return Err(error).context("cannot read MiniLM auto thinking head"),
            };
        if head.weights.len() != CLASSES.len()
            || head.weights.iter().any(|row| row.len() != MINILM_FEATURES)
        {
            bail!("MiniLM auto thinking head does not match this version");
        }
        Ok(Self { embedder, head })
    }
}

impl AutoThinkingModel for MiniLmAutoThinking {
    fn decide(&self, latest_user_message: &str, previous_reply: Option<&str>) -> AutoThinking {
        match minilm_features(
            &self.embedder,
            &self.head.mean,
            latest_user_message,
            previous_reply,
        ) {
            Ok(feats) => self.head.decide(&feats),
            Err(error) => {
                tracing::warn!("MiniLM auto-thinking failed ({error:#}); defaulting to Chosen");
                AutoThinking::Chosen
            }
        }
    }
}

/// Load the Auto model once per process and install it. Missing MiniLM
/// leaves Auto thinking as On. A test-installed model is kept.
pub fn install_from_config(config: &crate::config::PivonConfig) {
    static ATTEMPTED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    if cfg!(test) {
        return;
    }
    ATTEMPTED.get_or_init(|| {
        if let Err(error) = reload_from_config(config) {
            tracing::info!("Auto thinking model not available ({error:#}); Auto thinks as On")
        }
    });
}

/// Load the ONNX MiniLM Auto-thinking model now and install it.
pub fn reload_from_config(config: &crate::config::PivonConfig) -> Result<()> {
    let Some(embedder) = crate::minilm::ensure_active_router_embedder(config) else {
        bail!("ONNX MiniLM embedder not installed");
    };
    let model = MiniLmAutoThinking::from_embedder(embedder)?;
    tracing::info!("Auto thinking model loaded (in-process ONNX MiniLM)");
    crate::thinking::set_auto_model(Some(std::sync::Arc::new(model)));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_minilm_head_matches_feature_dimensions() {
        let head: Head = serde_json::from_str(BUNDLED_MINILM_HEAD).unwrap();
        assert_eq!(head.weights.len(), CLASSES.len());
        assert!(head.weights.iter().all(|row| row.len() == MINILM_FEATURES));
        assert_eq!(head.bias.len(), CLASSES.len());
    }
}
