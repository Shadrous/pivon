//! The Auto thinking model: a static multilingual embedding plus a small
//! trained head that picks no thinking, Quick, or the user's level.
//!
//! The embedding is `sentence-transformers/static-similarity-mrl-multilingual-v1`
//! (Apache-2.0, Turkish among its languages): a WordPiece vocabulary whose
//! token vectors are averaged. It was trained with Matryoshka loss, so the
//! first 256 of its 1,024 dimensions still work well; they are stored as
//! int8 with one scale per token (about 28 MB). A message costs well under a
//! millisecond on the processor and never touches the inference engine.
//!
//! The head reads the latest user message *and the reply before it*, so a
//! short "is it good?" after a long plan asks for thinking while the same
//! words after "Reminder set." do not. It is trained by
//! `examples/auto_thinking_build.rs` on `evals/auto_thinking_train.toml`
//! and checked on the held-out `evals/decisions.toml`.
//!
//! Model folder layout (`<model folder>/auto-thinking/`): `vocab.txt` (one
//! token per line) and `embeddings.bin` (see `write_embeddings`), made on
//! the user's machine by `convert_source` from the downloaded original (the
//! original is deleted afterwards). The head ships with the app
//! (`config/auto_thinking_head.json`); a `head.json` in the folder, written
//! by the training example, takes its place for development.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

use crate::thinking::{AutoThinking, AutoThinkingModel};

/// Dimensions kept from the Matryoshka embedding.
pub const DIMS: usize = 256;
/// Dimensions of the unified in-process ONNX MiniLM embedder.
pub const MINILM_DIMS: usize = pivon_memory::ONNX_MINILM_DIMENSION;
const MAGIC: &[u8; 8] = b"PTAT1\0\0\0";
/// Folder name under the model path.
pub const FOLDER: &str = "auto-thinking";
/// The trained head that ships with the app for the 28 MB static model.
const BUNDLED_HEAD: &str = include_str!("../../../config/auto_thinking_head.json");
/// The trained head that ships with the app for the unified ONNX MiniLM model.
const BUNDLED_MINILM_HEAD: &str = include_str!("../../../config/auto_thinking_minilm_head.json");

// ---------------------------------------------------------------------------
// Tokenizer (BERT WordPiece: clean, lowercase, strip accents, split on
// whitespace and punctuation, greedy longest match with "##" pieces)
// ---------------------------------------------------------------------------

pub struct WordPiece {
    vocab: HashMap<String, u32>,
}

impl WordPiece {
    pub fn new(tokens: impl IntoIterator<Item = String>) -> Self {
        let vocab = tokens
            .into_iter()
            .enumerate()
            .map(|(id, token)| (token, id as u32))
            .collect();
        Self { vocab }
    }

    fn normalize(text: &str) -> String {
        use unicode_normalization::char::is_combining_mark;
        use unicode_normalization::UnicodeNormalization;
        let mut cleaned = String::with_capacity(text.len());
        for c in text.chars() {
            if c == '\0' || c == '\u{fffd}' || (c.is_control() && !c.is_whitespace()) {
                continue;
            }
            if is_cjk(c) {
                cleaned.push(' ');
                cleaned.push(c);
                cleaned.push(' ');
            } else if c.is_whitespace() {
                cleaned.push(' ');
            } else {
                cleaned.push(c);
            }
        }
        cleaned
            .to_lowercase()
            .nfd()
            .filter(|c| !is_combining_mark(*c))
            .collect()
    }

    fn words(text: &str) -> Vec<String> {
        let mut words = Vec::new();
        for chunk in text.split_whitespace() {
            let mut current = String::new();
            for c in chunk.chars() {
                if is_punctuation(c) {
                    if !current.is_empty() {
                        words.push(std::mem::take(&mut current));
                    }
                    words.push(c.to_string());
                } else {
                    current.push(c);
                }
            }
            if !current.is_empty() {
                words.push(current);
            }
        }
        words
    }

    /// Token IDs for `text`, without special tokens; unknown words are
    /// left out.
    pub fn encode(&self, text: &str) -> Vec<u32> {
        let mut ids = Vec::new();
        for word in Self::words(&Self::normalize(text)) {
            let chars: Vec<char> = word.chars().collect();
            if chars.len() > 100 {
                continue;
            }
            let mut pieces = Vec::new();
            let mut start = 0;
            let mut known = true;
            while start < chars.len() {
                let mut end = chars.len();
                let mut found = None;
                while start < end {
                    let piece: String = chars[start..end].iter().collect();
                    let piece = if start > 0 {
                        format!("##{piece}")
                    } else {
                        piece
                    };
                    if let Some(id) = self.vocab.get(&piece) {
                        found = Some(*id);
                        break;
                    }
                    end -= 1;
                }
                match found {
                    Some(id) => {
                        pieces.push(id);
                        start = end;
                    }
                    None => {
                        known = false;
                        break;
                    }
                }
            }
            if known {
                ids.extend(pieces);
            }
        }
        ids
    }
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x20000..=0x2A6DF | 0x2A700..=0x2B73F
        | 0x2B740..=0x2B81F | 0x2B820..=0x2CEAF | 0xF900..=0xFAFF | 0x2F800..=0x2FA1F)
}

fn is_punctuation(c: char) -> bool {
    c.is_ascii_punctuation() || (!c.is_alphanumeric() && !c.is_whitespace())
}

// ---------------------------------------------------------------------------
// Embeddings
// ---------------------------------------------------------------------------

/// Int8 token vectors with one scale per token.
pub struct StaticEmbedding {
    tokenizer: WordPiece,
    scales: Vec<f32>,
    values: Vec<i8>,
}

impl StaticEmbedding {
    pub fn load(folder: &Path) -> Result<Self> {
        let vocab = std::fs::read_to_string(folder.join("vocab.txt"))
            .context("auto thinking vocabulary is missing")?;
        let tokens: Vec<String> = vocab.lines().map(str::to_string).collect();
        let bytes = std::fs::read(folder.join("embeddings.bin"))
            .context("auto thinking embeddings are missing")?;
        if bytes.len() < 16 || &bytes[..8] != MAGIC {
            bail!("auto thinking embeddings have an unknown format");
        }
        let rows = u32::from_le_bytes(bytes[8..12].try_into()?) as usize;
        let dims = u32::from_le_bytes(bytes[12..16].try_into()?) as usize;
        if dims != DIMS || rows != tokens.len() || bytes.len() != 16 + rows * 4 + rows * dims {
            bail!("auto thinking embeddings do not match the vocabulary");
        }
        let scales = bytes[16..16 + rows * 4]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| f32::from_le_bytes(*chunk))
            .collect();
        let values = bytes[16 + rows * 4..].iter().map(|b| *b as i8).collect();
        Ok(Self {
            tokenizer: WordPiece::new(tokens),
            scales,
            values,
        })
    }

    /// Mean of the token vectors, L2-normalized, plus the token count.
    /// Text with no known tokens gives zeros.
    pub fn embed(&self, text: &str) -> (Vec<f32>, usize) {
        let ids = self.tokenizer.encode(text);
        let mut sum = vec![0f32; DIMS];
        for id in &ids {
            let row = *id as usize;
            let scale = self.scales[row];
            for (slot, value) in sum
                .iter_mut()
                .zip(&self.values[row * DIMS..(row + 1) * DIMS])
            {
                *slot += *value as f32 * scale;
            }
        }
        let norm = sum.iter().map(|v| v * v).sum::<f32>().sqrt();
        if norm > 0.0 {
            sum.iter_mut().for_each(|v| *v /= norm);
        }
        (sum, ids.len())
    }
}

/// Write int8 embeddings: magic, rows (u32), dims (u32), one f32 scale per
/// row, then rows × dims int8 values. `rows` holds the kept dimensions.
pub fn write_embeddings(path: &Path, rows: &[Vec<f32>]) -> Result<()> {
    let mut out = Vec::with_capacity(16 + rows.len() * (4 + DIMS));
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(rows.len() as u32).to_le_bytes());
    out.extend_from_slice(&(DIMS as u32).to_le_bytes());
    let scales: Vec<f32> = rows
        .iter()
        .map(|row| row.iter().fold(0f32, |m, v| m.max(v.abs())) / 127.0)
        .collect();
    for scale in &scales {
        out.extend_from_slice(&scale.to_le_bytes());
    }
    for (row, scale) in rows.iter().zip(&scales) {
        for value in row {
            let q = if *scale > 0.0 {
                (value / scale).round().clamp(-127.0, 127.0)
            } else {
                0.0
            };
            out.push(q as i8 as u8);
        }
    }
    std::fs::write(path, out)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Head
// ---------------------------------------------------------------------------

/// Classes in head order.
pub const CLASSES: [AutoThinking; 3] =
    [AutoThinking::Off, AutoThinking::Quick, AutoThinking::Chosen];

/// Number of features for the 256-dim static model: message, previous reply,
/// their product, and three sizes (has a previous reply, message length, reply length).
pub const FEATURES: usize = DIMS * 3 + 3;
/// Number of features for the 384-dim ONNX MiniLM model.
pub const MINILM_FEATURES: usize = MINILM_DIMS * 3 + 3;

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
    let mut out = Vec::with_capacity(MINILM_FEATURES);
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

/// Feature vector for a message and the reply before it.
pub fn features(embedding: &StaticEmbedding, message: &str, previous: Option<&str>) -> Vec<f32> {
    let (user, user_tokens) = embedding.embed(message);
    let (reply, _) = previous
        .map(|text| embedding.embed(text))
        .unwrap_or((vec![0.0; DIMS], 0));
    let reply_chars = previous.map(|text| text.chars().count()).unwrap_or(0);
    let mut out = Vec::with_capacity(FEATURES);
    out.extend_from_slice(&user);
    out.extend_from_slice(&reply);
    out.extend(user.iter().zip(&reply).map(|(a, b)| a * b * 8.0));
    out.push(if previous.is_some() { 1.0 } else { 0.0 });
    out.push(((1 + user_tokens) as f32).ln() / 4.0);
    out.push(((1 + reply_chars) as f32).ln() / 8.0);
    out
}

/// A trained softmax head with decision thresholds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Head {
    pub version: u32,
    /// `CLASSES.len()` rows of `FEATURES` weights.
    pub weights: Vec<Vec<f32>>,
    pub bias: Vec<f32>,
    /// Choose the user's level when its probability reaches this.
    pub chosen_threshold: f32,
    /// Skip thinking only when "off" is at least this likely.
    pub off_threshold: f32,
    /// Optional training-set mean vector for mean-centering dense embeddings.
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

    /// Missing thinking on a hard question costs more than thinking on an
    /// easy one, so "off" needs to be clearly ahead and "chosen" wins early.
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

/// The installed Auto model.
pub struct VectorAutoThinking {
    embedding: StaticEmbedding,
    head: Head,
}

impl VectorAutoThinking {
    pub fn load(folder: &Path) -> Result<Self> {
        let embedding = StaticEmbedding::load(folder)?;
        let head: Head = match std::fs::read_to_string(folder.join("head.json")) {
            Ok(text) => serde_json::from_str(&text)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                serde_json::from_str(BUNDLED_HEAD)?
            }
            Err(error) => return Err(error).context("cannot read the auto thinking head"),
        };
        if head.weights.len() != CLASSES.len()
            || head.weights.iter().any(|row| row.len() != FEATURES)
        {
            bail!("auto thinking head does not match this version");
        }
        Ok(Self { embedding, head })
    }
}

impl AutoThinkingModel for VectorAutoThinking {
    fn decide(&self, latest_user_message: &str, previous_reply: Option<&str>) -> AutoThinking {
        self.head.decide(&features(
            &self.embedding,
            latest_user_message,
            previous_reply,
        ))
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
        let head: Head = match std::fs::read_to_string(
            embedder.model_dir().join("auto_thinking_head.json"),
        ) {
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

/// The Auto model folder for a configuration: `auto_thinking_dir`, or
/// `auto-thinking` beside the chat model.
pub fn folder_for(config: &crate::config::PivonConfig) -> std::path::PathBuf {
    if let Some(dir) = &config.auto_thinking_dir {
        return config.resolve_path(dir);
    }
    let model = config.resolve_model_path();
    let model_dir = if model.is_dir() && !config.model_file.is_empty() {
        model.parent().map(Path::to_path_buf)
    } else if model.is_dir() {
        Some(model.clone())
    } else {
        model.parent().map(Path::to_path_buf)
    };
    model_dir.unwrap_or(model).join(FOLDER)
}

/// True when the converted files are present.
pub fn is_installed(folder: &Path) -> bool {
    folder.join("vocab.txt").is_file() && folder.join("embeddings.bin").is_file()
}

/// Load the Auto model once per process and install it. Missing files
/// leave Auto thinking as On. A test-installed model is kept.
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

/// Load the Auto model now (after an install) and install it.
///
/// Prefers the unified in-process ONNX MiniLM embedder when present (sharing
/// the same session used for RAG, tool routing, and workflow matching), and
/// falls back to the legacy 28 MB static encoder otherwise.
pub fn reload_from_config(config: &crate::config::PivonConfig) -> Result<()> {
    if let Some(embedder) = crate::minilm::shared_embedder(config) {
        crate::minilm::set_active_embedder(Some(std::sync::Arc::clone(&embedder)));
        if let Ok(model) = MiniLmAutoThinking::from_embedder(embedder) {
            tracing::info!("Auto thinking model loaded (unified in-process ONNX MiniLM)");
            crate::thinking::set_auto_model(Some(std::sync::Arc::new(model)));
            return Ok(());
        }
    }
    let model = VectorAutoThinking::load(&folder_for(config))?;
    tracing::info!("Auto thinking model loaded (static WordPiece fallback)");
    crate::thinking::set_auto_model(Some(std::sync::Arc::new(model)));
    Ok(())
}

/// Files of the original model that `convert_source` reads, relative to
/// its folder.
pub const SOURCE_TOKENIZER: &str = "0_StaticEmbedding/tokenizer.json";
pub const SOURCE_WEIGHTS: &str = "0_StaticEmbedding/model.safetensors";

/// Convert the original model into the Auto model folder `out`: keep the
/// WordPiece vocabulary and the first `DIMS` dimensions of each token
/// vector, stored as int8. The weights are streamed row by row (the full
/// file is about 435 MB). The folder is written beside `out` and renamed
/// into place, so a failed conversion leaves no half-written model.
/// Returns the number of tokens.
pub fn convert_source(source: &Path, out: &Path) -> Result<usize> {
    use std::io::{BufReader, Read, Seek, SeekFrom};
    let tokenizer: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(source.join(SOURCE_TOKENIZER))
            .context("the original tokenizer is missing")?,
    )?;
    let vocab = tokenizer["model"]["vocab"]
        .as_object()
        .context("the original tokenizer has no WordPiece vocabulary")?;
    let mut tokens = vec![String::new(); vocab.len()];
    for (token, id) in vocab {
        let id = id.as_u64().context("bad token id")? as usize;
        *tokens.get_mut(id).context("token id out of range")? = token.clone();
    }

    let mut file = BufReader::new(
        std::fs::File::open(source.join(SOURCE_WEIGHTS))
            .context("the original weights are missing")?,
    );
    let mut len = [0u8; 8];
    file.read_exact(&mut len)?;
    let header_len = u64::from_le_bytes(len);
    if header_len > 1 << 20 {
        bail!("the original weights have an unexpected header");
    }
    let mut header = vec![0u8; header_len as usize];
    file.read_exact(&mut header)?;
    let header: serde_json::Value = serde_json::from_slice(&header)?;
    let tensor = &header["embedding.weight"];
    let shape: Vec<usize> = serde_json::from_value(tensor["shape"].clone())
        .context("the original weights have no embedding tensor")?;
    if tensor["dtype"] != "F32" || shape.len() != 2 || shape[0] != tokens.len() || shape[1] < DIMS {
        bail!("the original embedding tensor has an unexpected shape");
    }
    let offset = tensor["data_offsets"][0]
        .as_u64()
        .context("the original embedding tensor has no offset")?;
    file.seek(SeekFrom::Start(8 + header_len + offset))?;
    let mut row_bytes = vec![0u8; shape[1] * 4];
    let mut rows = Vec::with_capacity(shape[0]);
    for _ in 0..shape[0] {
        file.read_exact(&mut row_bytes)?;
        rows.push(
            row_bytes[..DIMS * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|chunk| f32::from_le_bytes(*chunk))
                .collect::<Vec<f32>>(),
        );
    }

    let parent = out
        .parent()
        .context("the Auto model folder has no parent")?;
    std::fs::create_dir_all(parent)?;
    let staging = parent.join(format!(".{FOLDER}.{}.part", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    let written = (|| {
        std::fs::write(staging.join("vocab.txt"), tokens.join("\n") + "\n")?;
        write_embeddings(&staging.join("embeddings.bin"), &rows)?;
        // Prove the result loads before it replaces anything.
        VectorAutoThinking::load(&staging)?;
        if out.exists() {
            std::fs::remove_dir_all(out)?;
        }
        std::fs::rename(&staging, out)?;
        Ok::<(), anyhow::Error>(())
    })();
    if written.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    written?;
    Ok(tokens.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokenizer() -> WordPiece {
        WordPiece::new(
            [
                "[UNK]", "is", "it", "good", "?", "iyi", "mi", "kap", "##alı", "##dır", "istanbul",
            ]
            .map(str::to_string),
        )
    }

    #[test]
    fn wordpiece_lowercases_strips_accents_and_splits_pieces() {
        let t = tokenizer();
        assert_eq!(t.encode("Is it GOOD?"), vec![1, 2, 3, 4]);
        // "kapalıdır": accents only on ı which has none to strip; pieces join.
        assert_eq!(t.encode("Kapalıdır"), vec![7, 8, 9]);
        // İstanbul lowercases to i + combining dot, which is stripped.
        assert_eq!(t.encode("İstanbul"), vec![10]);
        // Unknown words are left out.
        assert_eq!(t.encode("iyi mi xyz"), vec![5, 6]);
    }

    #[test]
    fn embeddings_round_trip_and_head_thresholds_favour_thinking() {
        let dir = std::env::temp_dir().join(format!("pivon-auto-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("vocab.txt"), "[UNK]\nhello\nplan\n").unwrap();
        let rows: Vec<Vec<f32>> = (0..3)
            .map(|r| (0..DIMS).map(|d| if d == r { 1.0 } else { 0.0 }).collect())
            .collect();
        write_embeddings(&dir.join("embeddings.bin"), &rows).unwrap();
        let embedding = StaticEmbedding::load(&dir).unwrap();
        let (vector, tokens) = embedding.embed("hello plan");
        assert_eq!(tokens, 2);
        assert!((vector[1] - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.01);
        let head = Head {
            version: 1,
            weights: vec![vec![0.0; FEATURES]; 3],
            bias: vec![0.2, 0.0, 0.0],
            chosen_threshold: 0.35,
            off_threshold: 0.6,
            mean: Vec::new(),
        };
        // Near-even probabilities: chosen (~0.31) misses, off (~0.38) misses.
        assert_eq!(head.decide(&vec![0.0; FEATURES]), AutoThinking::Quick);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn converts_the_original_into_a_loadable_folder() {
        let root = std::env::temp_dir().join(format!("pivon-convert-{}", std::process::id()));
        let source = root.join("source");
        std::fs::create_dir_all(source.join("0_StaticEmbedding")).unwrap();
        std::fs::write(
            source.join(SOURCE_TOKENIZER),
            r#"{"model":{"vocab":{"[UNK]":0,"hello":1,"plan":2}}}"#,
        )
        .unwrap();
        // Three tokens with 300 dimensions; token r has value r+1 in dim r.
        let width = 300;
        let mut data = Vec::new();
        for row in 0..3 {
            for dim in 0..width {
                let value: f32 = if dim == row { row as f32 + 1.0 } else { 0.0 };
                data.extend_from_slice(&value.to_le_bytes());
            }
        }
        let header = format!(
            r#"{{"embedding.weight":{{"dtype":"F32","shape":[3,{width}],"data_offsets":[0,{}]}}}}"#,
            data.len()
        );
        let mut file = (header.len() as u64).to_le_bytes().to_vec();
        file.extend_from_slice(header.as_bytes());
        file.extend_from_slice(&data);
        std::fs::write(source.join(SOURCE_WEIGHTS), file).unwrap();

        let out = root.join("models").join(FOLDER);
        assert_eq!(convert_source(&source, &out).unwrap(), 3);
        assert!(is_installed(&out));
        let embedding = StaticEmbedding::load(&out).unwrap();
        let (vector, tokens) = embedding.embed("plan");
        assert_eq!(tokens, 1);
        assert!((vector[2] - 1.0).abs() < 0.01);
        // The bundled head loads with it.
        VectorAutoThinking::load(&out).unwrap();
        // No staging folder is left behind.
        let leftovers: Vec<_> = std::fs::read_dir(root.join("models")).unwrap().collect();
        assert_eq!(leftovers.len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }
}
