//! In-process cross-platform ONNX CPU embedder (`paraphrase-multilingual-MiniLM-L12-v2`).
//!
//! Runs directly inside the Pivon process on CPU (Windows, Linux, macOS) via
//! ONNX Runtime (`ort`) and a Rust Unigram tokenizer, eliminating the ~500-700 MiB
//! `llama-server` CPU embedding process overhead while staying under 200 MiB RSS.
//!
//! A single shared `Arc<OnnxMiniLmEmbedder>` powers:
//! - Local RAG (`EmbeddingProvider`)
//! - Episodic conversation recall
//! - Procedural workflow matching (`1.17`)

use crate::embedder::unigram::UnigramTokenizer;
use crate::embedder::{
    l2_normalize, EmbeddingBackendStatus, EmbeddingError, EmbeddingIdentity, EmbeddingProvider,
};
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use ort::value::Tensor;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tracing::info;

fn ort_environment() -> Result<&'static ort::environment::Environment> {
    static ENV: OnceLock<ort::environment::Environment> = OnceLock::new();
    if let Some(env) = ENV.get() {
        return Ok(env);
    }
    let created = ort::init()
        .with_name("pivon-embedder")
        .build()
        .map_err(|e| anyhow::anyhow!("failed to initialize ONNX Runtime environment: {e}"))?;
    let _ = ENV.set(created);
    ENV.get()
        .ok_or_else(|| anyhow::anyhow!("ONNX Runtime environment unavailable"))
}

/// Output dimensionality of `paraphrase-multilingual-MiniLM-L12-v2`.
pub const ONNX_MINILM_DIMENSION: usize = 384;
/// Canonical model identifier for RAG index identity checks.
pub const ONNX_MINILM_MODEL_NAME: &str = "paraphrase-multilingual-MiniLM-L12-v2";
/// Maximum sequence length (MiniLM-L12-v2's native context window).
const MAX_SEQ_LEN: usize = 128;
/// Maximum content tokens per sequence (excluding BOS `<s>` and EOS `</s>`).
pub const MAX_CONTENT_TOKENS: usize = MAX_SEQ_LEN - 2;
/// Canonical alias for MiniLM's content token limit.
pub const ONNX_MINILM_MAX_CONTENT_TOKENS: usize = MAX_CONTENT_TOKENS;
/// Small batch size keeps peak activation memory low when indexing large documents.
const MAX_BATCH_SIZE: usize = 8;

/// Locate the ONNX model file inside a model directory.
pub fn find_onnx_model_file(dir: &Path) -> Option<PathBuf> {
    for candidate in [
        "model_int8.onnx",
        "model_quantized.onnx",
        "model.onnx",
        "onnx/model_int8.onnx",
        "onnx/model_quantized.onnx",
        "onnx/model.onnx",
    ] {
        let path = dir.join(candidate);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

/// True when `dir` contains both `tokenizer.json` and a supported `.onnx` model file.
pub fn is_valid_onnx_embedder_dir(dir: &Path) -> bool {
    dir.join("tokenizer.json").is_file() && find_onnx_model_file(dir).is_some()
}

struct LoadedOnnxModel {
    session: Session,
    tokenizer: Arc<UnigramTokenizer>,
    expects_token_type_ids: bool,
}

/// Thread-safe, lazily loaded in-process ONNX embedder.
///
/// The ONNX session is loaded on first use and can be dropped via [`Self::unload`]
/// (e.g., when entering Sleep mode) to return RAM to the OS.
pub struct OnnxMiniLmEmbedder {
    model_dir: PathBuf,
    model_path: PathBuf,
    tokenizer_path: PathBuf,
    identity: EmbeddingIdentity,
    model_disk_snapshot: DiskSnapshot,
    tokenizer_disk_snapshot: DiskSnapshot,
    tokenizer: Arc<OnceLock<Arc<UnigramTokenizer>>>,
    state: Arc<Mutex<Option<LoadedOnnxModel>>>,
}

type DiskSnapshot = (u64, Option<std::time::SystemTime>);

fn disk_snapshot(path: &Path) -> DiskSnapshot {
    std::fs::metadata(path)
        .map(|metadata| (metadata.len(), metadata.modified().ok()))
        .unwrap_or((0, None))
}

impl OnnxMiniLmEmbedder {
    /// Create a lazy embedder pointing at `model_dir` (must contain `tokenizer.json`
    /// and `model_int8.onnx` / `model_quantized.onnx` / `model.onnx`).
    pub fn new(model_dir: impl AsRef<Path>) -> Result<Self> {
        let model_dir = model_dir.as_ref().to_path_buf();
        let tokenizer_path = model_dir.join("tokenizer.json");
        if !tokenizer_path.is_file() {
            bail!(
                "ONNX embedder tokenizer missing at {}",
                tokenizer_path.display()
            );
        }
        let model_path = find_onnx_model_file(&model_dir).with_context(|| {
            format!(
                "ONNX embedder model file missing in {}",
                model_dir.display()
            )
        })?;
        let fingerprint = fingerprint_model_dir(&model_dir);
        let identity = EmbeddingIdentity {
            endpoint_url: format!("in-process://onnx/{ONNX_MINILM_MODEL_NAME}"),
            model_name: ONNX_MINILM_MODEL_NAME.to_string(),
            model_fingerprint: fingerprint,
            dimension: ONNX_MINILM_DIMENSION,
            query_prefix: String::new(),
            document_prefix: String::new(),
            pooling: "mean".to_string(),
            normalization: "l2".to_string(),
        };
        let model_disk_snapshot = disk_snapshot(&model_path);
        let tokenizer_disk_snapshot = disk_snapshot(&tokenizer_path);
        Ok(Self {
            model_dir,
            model_path,
            tokenizer_path,
            identity,
            model_disk_snapshot,
            tokenizer_disk_snapshot,
            tokenizer: Arc::new(OnceLock::new()),
            state: Arc::new(Mutex::new(None)),
        })
    }

    pub fn model_dir(&self) -> &Path {
        &self.model_dir
    }

    /// Full embedding identity key for this exact loaded model: model name,
    /// weights+tokenizer fingerprint, dimension, prefixes, pooling, and
    /// normalization. This is the string episodic writers must store and
    /// readers must expect; a bare model name is not an identity.
    pub fn embedding_model_id(&self) -> String {
        self.identity.key()
    }

    /// True when the weights or tokenizer files on disk no longer match the
    /// metadata snapshot captured at construction (replaced, resized, or
    /// missing). Cheap metadata check for cache eviction; the authoritative
    /// content fingerprint is recomputed once per new load in new().
    pub fn is_stale_on_disk(&self) -> bool {
        !self.model_path.is_file()
            || !self.tokenizer_path.is_file()
            || disk_snapshot(&self.model_path) != self.model_disk_snapshot
            || disk_snapshot(&self.tokenizer_path) != self.tokenizer_disk_snapshot
    }

    fn get_or_load_tokenizer(&self) -> Result<&Arc<UnigramTokenizer>> {
        get_or_load_cached_tokenizer(&self.tokenizer, &self.tokenizer_path)
    }

    fn load_model(
        model_path: &Path,
        tokenizer_path: &Path,
        tokenizer_cache: &OnceLock<Arc<UnigramTokenizer>>,
    ) -> Result<LoadedOnnxModel> {
        let tokenizer = Arc::clone(get_or_load_cached_tokenizer(
            tokenizer_cache,
            tokenizer_path,
        )?);

        let threads = std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 2))
            .unwrap_or(2);

        let env = ort_environment()?;
        let session = Session::builder(env)
            .map_err(|e| anyhow::anyhow!("failed to create ONNX session builder: {e}"))?
            .with_execution_providers([ort::ep::CPU::default().with_arena_allocator(false).build()])
            .map_err(|e| anyhow::anyhow!("failed to configure ONNX CPU execution provider: {e}"))?
            .with_optimization_level(GraphOptimizationLevel::Level1)
            .map_err(|e| anyhow::anyhow!("failed to set ONNX optimization level: {e}"))?
            .with_intra_threads(threads)
            .map_err(|e| anyhow::anyhow!("failed to set ONNX intra threads: {e}"))?
            .with_inter_threads(1)
            .map_err(|e| anyhow::anyhow!("failed to set ONNX inter threads: {e}"))?
            .with_memory_pattern(false)
            .map_err(|e| anyhow::anyhow!("failed to configure ONNX memory pattern: {e}"))?
            .with_config_entry("session.disable_prepacking", "1")
            .map_err(|e| anyhow::anyhow!("failed to disable ONNX prepacking: {e}"))?
            .commit_from_file(model_path)
            .map_err(|e| {
                anyhow::anyhow!(
                    "failed to load ONNX model from {}: {e}",
                    model_path.display()
                )
            })?;

        let expects_token_type_ids = session
            .inputs()
            .iter()
            .any(|input| input.name() == "token_type_ids");

        info!(
            "Loaded in-process ONNX embedder {} ({} dims, {} threads)",
            ONNX_MINILM_MODEL_NAME, ONNX_MINILM_DIMENSION, threads
        );
        release_allocator_pressure();

        Ok(LoadedOnnxModel {
            session,
            tokenizer,
            expects_token_type_ids,
        })
    }

    /// Synchronously embed a single text into a 384-dim L2-normalized vector.
    pub fn embed_text_sync(&self, text: &str) -> Result<Vec<f32>> {
        let mut out = self.embed_texts_sync(&[text])?;
        out.pop()
            .ok_or_else(|| anyhow::anyhow!("ONNX embedder returned empty output"))
    }

    /// Synchronously embed a slice of texts in memory-bounded micro-batches.
    pub fn embed_texts_sync(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        embed_texts_with_state(
            &self.state,
            &self.model_path,
            &self.tokenizer_path,
            &self.tokenizer,
            texts,
        )
    }

    /// Drop the loaded ONNX session to release RAM (e.g., on Sleep).
    pub fn unload(&self) {
        if let Ok(mut guard) = self.state.lock() {
            *guard = None;
        }
        release_allocator_pressure();
    }
}

fn get_or_load_cached_tokenizer<'a>(
    cache: &'a OnceLock<Arc<UnigramTokenizer>>,
    tokenizer_path: &Path,
) -> Result<&'a Arc<UnigramTokenizer>> {
    if let Some(tok) = cache.get() {
        return Ok(tok);
    }
    let loaded = Arc::new(UnigramTokenizer::from_tokenizer_json(tokenizer_path)?);
    let _ = cache.set(loaded);
    cache
        .get()
        .ok_or_else(|| anyhow::anyhow!("ONNX tokenizer cache unavailable"))
}

fn embed_texts_with_state(
    state: &Mutex<Option<LoadedOnnxModel>>,
    model_path: &Path,
    tokenizer_path: &Path,
    tokenizer_cache: &OnceLock<Arc<UnigramTokenizer>>,
    texts: &[&str],
) -> Result<Vec<Vec<f32>>> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let mut guard = state
        .lock()
        .map_err(|_| anyhow::anyhow!("ONNX embedder mutex poisoned"))?;
    if guard.is_none() {
        *guard = Some(OnnxMiniLmEmbedder::load_model(
            model_path,
            tokenizer_path,
            tokenizer_cache,
        )?);
    }
    let loaded = guard.as_mut().expect("just initialized");

    let mut results = Vec::with_capacity(texts.len());
    for chunk in texts.chunks(MAX_BATCH_SIZE) {
        let batch_vecs = run_batch(loaded, chunk)?;
        results.extend(batch_vecs);
    }
    release_allocator_pressure();
    Ok(results)
}

/// Ask the platform allocator to return freed temporary buffers (such as ONNX
/// protobuf parsing arenas and per-call activation buffers) to the OS immediately.
fn release_allocator_pressure() {
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
        }
        unsafe {
            malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
        }
    }
    #[cfg(target_os = "linux")]
    {
        extern "C" {
            fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        unsafe {
            let _ = malloc_trim(0);
        }
    }
}

fn run_batch(loaded: &mut LoadedOnnxModel, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
    let encoded: Vec<Vec<i64>> = texts
        .iter()
        .map(|text| loaded.tokenizer.encode(text, MAX_SEQ_LEN))
        .collect();

    let batch_size = encoded.len();
    let seq_len = encoded.iter().map(Vec::len).max().unwrap_or(0);
    if seq_len == 0 {
        return Ok(vec![vec![0.0; ONNX_MINILM_DIMENSION]; batch_size]);
    }

    // Pad ID for XLM-RoBERTa / MiniLM is 1 (`<pad>`).
    let mut input_ids = vec![1_i64; batch_size * seq_len];
    let mut attention_mask = vec![0_i64; batch_size * seq_len];
    let token_type_ids = if loaded.expects_token_type_ids {
        Some(vec![0_i64; batch_size * seq_len])
    } else {
        None
    };

    for (row, ids) in encoded.iter().enumerate() {
        let offset = row * seq_len;
        for (col, &id) in ids.iter().enumerate() {
            input_ids[offset + col] = id;
            attention_mask[offset + col] = 1;
        }
    }

    let shape = [batch_size, seq_len];
    let ids_tensor = Tensor::from_array((shape, input_ids))
        .map_err(|e| anyhow::anyhow!("failed to create input_ids tensor: {e}"))?;
    let mask_tensor = Tensor::from_array((shape, attention_mask.clone()))
        .map_err(|e| anyhow::anyhow!("failed to create attention_mask tensor: {e}"))?;

    let outputs = if let Some(tt_ids) = token_type_ids {
        let tt_tensor = Tensor::from_array((shape, tt_ids))
            .map_err(|e| anyhow::anyhow!("failed to create token_type_ids tensor: {e}"))?;
        loaded
            .session
            .run(ort::inputs![
                "input_ids" => ids_tensor,
                "attention_mask" => mask_tensor,
                "token_type_ids" => tt_tensor
            ])
            .map_err(|e| EmbeddingError::Protocol(format!("ONNX inference failed: {e}")))?
    } else {
        loaded
            .session
            .run(ort::inputs![
                "input_ids" => ids_tensor,
                "attention_mask" => mask_tensor
            ])
            .map_err(|e| EmbeddingError::Protocol(format!("ONNX inference failed: {e}")))?
    };

    let (out_shape, data) = outputs[0]
        .try_extract_tensor::<f32>()
        .map_err(|e| EmbeddingError::Protocol(format!("ONNX output extraction failed: {e}")))?;

    let dims: &[i64] = out_shape;
    if dims.len() == 2
        && dims[0] as usize == batch_size
        && dims[1] as usize == ONNX_MINILM_DIMENSION
    {
        // Already pooled [batch, hidden]
        let mut pooled = Vec::with_capacity(batch_size);
        for row in 0..batch_size {
            let slice = &data[row * ONNX_MINILM_DIMENSION..(row + 1) * ONNX_MINILM_DIMENSION];
            pooled.push(l2_normalize(slice));
        }
        return Ok(pooled);
    }

    if dims.len() != 3
        || dims[0] as usize != batch_size
        || dims[1] as usize != seq_len
        || dims[2] as usize != ONNX_MINILM_DIMENSION
    {
        bail!(
            "unexpected ONNX output tensor shape {:?} (expected [{batch_size}, {seq_len}, {ONNX_MINILM_DIMENSION}])",
            dims
        );
    }

    // Mean pooling over non-padding tokens using attention_mask, then L2 normalize.
    let mut pooled = Vec::with_capacity(batch_size);
    for row in 0..batch_size {
        let mut sum = vec![0.0_f32; ONNX_MINILM_DIMENSION];
        let mut mask_sum = 0.0_f32;
        for col in 0..seq_len {
            let m = attention_mask[row * seq_len + col] as f32;
            if m <= 0.0 {
                continue;
            }
            mask_sum += m;
            let base = (row * seq_len + col) * ONNX_MINILM_DIMENSION;
            for (slot, &val) in sum
                .iter_mut()
                .zip(&data[base..base + ONNX_MINILM_DIMENSION])
            {
                *slot += val * m;
            }
        }
        if mask_sum > 0.0 {
            for slot in &mut sum {
                *slot /= mask_sum;
            }
        }
        pooled.push(l2_normalize(&sum));
    }

    Ok(pooled)
}

fn hash_file_into(hasher: &mut Sha256, path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return true,
            Ok(read) => hasher.update(&buffer[..read]),
            Err(_) => return false,
        }
    }
}

/// Fingerprint a model directory once per embedder construction (never per
/// query): file names+sizes plus streamed contents of every .json and
/// .onnx entry, including a weights file resolved under the onnx/ subdir.
/// Hashing the weights means a same-size swapped model produces a different
/// identity instead of silently reusing vectors from the previous model.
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
        if name.ends_with(".json") || name.ends_with(".onnx") {
            if !hash_file_into(&mut hasher, &path.join(name)) {
                return "unavailable".to_string();
            }
        }
    }
    if let Some(model_path) = find_onnx_model_file(path) {
        if model_path.parent() != Some(path) {
            if let Ok(metadata) = std::fs::metadata(&model_path) {
                if metadata.is_file() {
                    let relative = model_path
                        .strip_prefix(path)
                        .unwrap_or(&model_path)
                        .to_string_lossy()
                        .replace('\\', "/");
                    hasher.update(relative.as_bytes());
                    hasher.update(metadata.len().to_le_bytes());
                    if !hash_file_into(&mut hasher, &model_path) {
                        return "unavailable".to_string();
                    }
                }
            }
        }
    }
    format!("sha256-dir:{:x}", hasher.finalize())
}

#[async_trait]
impl EmbeddingProvider for OnnxMiniLmEmbedder {
    fn dimension(&self) -> usize {
        ONNX_MINILM_DIMENSION
    }

    fn max_content_tokens(&self) -> usize {
        MAX_CONTENT_TOKENS
    }

    fn count_content_tokens(&self, text: &str) -> usize {
        match self.get_or_load_tokenizer() {
            Ok(tok) => tok.count_tokens(text, usize::MAX),
            Err(_) => text.split_whitespace().count(),
        }
    }

    fn identity(&self) -> EmbeddingIdentity {
        self.identity.clone()
    }

    async fn backend_status(&self) -> EmbeddingBackendStatus {
        if self.model_path.is_file() && self.tokenizer_path.is_file() {
            EmbeddingBackendStatus::Ready
        } else {
            EmbeddingBackendStatus::Missing(format!(
                "ONNX embedder files missing in {}",
                self.model_dir.display()
            ))
        }
    }

    fn shutdown(&self) {
        self.unload();
    }

    async fn shutdown_async(&self) {
        self.unload();
    }

    async fn embed_documents(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let owned: Vec<String> = texts.iter().map(|s| (*s).to_string()).collect();
        let state = Arc::clone(&self.state);
        let model_path = self.model_path.clone();
        let tokenizer_path = self.tokenizer_path.clone();
        let tokenizer_cache = Arc::clone(&self.tokenizer);
        tokio::task::spawn_blocking(move || {
            let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
            embed_texts_with_state(
                &state,
                &model_path,
                &tokenizer_path,
                &tokenizer_cache,
                &refs,
            )
        })
        .await
        .context("ONNX embed_documents task panicked")?
    }

    async fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        let mut vecs = self.embed_documents(&[text]).await?;
        vecs.pop()
            .ok_or_else(|| anyhow::anyhow!("ONNX embed_query returned empty output"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn fake_model_dir(weights: &[u8]) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "pivon-onnx-fingerprint-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("tokenizer.json"), "{}").unwrap();
        std::fs::write(dir.join("model_int8.onnx"), weights).unwrap();
        dir
    }

    #[test]
    fn fingerprint_rejects_same_size_changed_weights() {
        let weights_a = b"weights-aaaaaaaa";
        let weights_b = b"weights-bbbbbbbb";
        assert_eq!(weights_a.len(), weights_b.len());
        let dir = fake_model_dir(weights_a);
        let first = OnnxMiniLmEmbedder::new(&dir).unwrap();
        let first_id = first.embedding_model_id();
        std::fs::write(dir.join("model_int8.onnx"), weights_b).unwrap();
        let second = OnnxMiniLmEmbedder::new(&dir).unwrap();
        assert_eq!(first.dimension(), second.dimension());
        assert_eq!(first.identity().model_name, second.identity().model_name);
        assert_ne!(
            first.identity().model_fingerprint,
            second.identity().model_fingerprint
        );
        assert_ne!(first_id, second.embedding_model_id());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fingerprint_is_stable_when_unchanged_and_stale_detects_replacement() {
        let dir = fake_model_dir(b"weights-stable");
        let first = OnnxMiniLmEmbedder::new(&dir).unwrap();
        let again = OnnxMiniLmEmbedder::new(&dir).unwrap();
        assert_eq!(
            first.identity().model_fingerprint,
            again.identity().model_fingerprint
        );
        assert!(!first.is_stale_on_disk());
        std::fs::write(dir.join("model_int8.onnx"), b"weights-replaced-longer").unwrap();
        assert!(first.is_stale_on_disk());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
