//! Process-wide shared handle for the in-process ONNX MiniLM embedder.
//!
//! One lazy `Arc<OnnxMiniLmEmbedder>` (~139 MiB physical memory) is shared across:
//! - Local RAG (`EmbeddingProvider`)
//! - Auto-thinking classification (`1.15`)
//! - Semantic tool routing (`routing.rs`)
//! - Procedural workflow matching (`1.17`)

use crate::config::PivonConfig;
use pivon_memory::{is_valid_onnx_embedder_dir, OnnxMiniLmEmbedder};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

const ONNX_FOLDER_CANDIDATES: &[&str] = &[
    "embeddings/paraphrase-multilingual-MiniLM-L12-v2",
    "embedding/paraphrase-multilingual-MiniLM-L12-v2-onnx",
    "paraphrase-multilingual-MiniLM-L12-v2-onnx",
    "paraphrase-multilingual-MiniLM-L12-v2",
];

type CacheSlot = Mutex<Option<(PathBuf, Arc<OnnxMiniLmEmbedder>)>>;

fn cache() -> &'static CacheSlot {
    static CACHE: OnceLock<CacheSlot> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn active_slot() -> &'static Mutex<Option<Arc<OnnxMiniLmEmbedder>>> {
    static ACTIVE: OnceLock<Mutex<Option<Arc<OnnxMiniLmEmbedder>>>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(None))
}

/// Locate an installed in-process ONNX MiniLM folder for `config`.
pub fn resolve_onnx_minilm_dir(config: &PivonConfig) -> Option<PathBuf> {
    if let Ok(env_dir) = std::env::var("PIVON_ONNX_EMBEDDER_DIR") {
        let path = PathBuf::from(env_dir);
        if is_valid_onnx_embedder_dir(&path) {
            return Some(path);
        }
    }

    let configured_embedding = config.resolve_embedding_model_path();
    if is_valid_onnx_embedder_dir(&configured_embedding) {
        return Some(configured_embedding);
    }

    let model = config.resolve_model_path();
    let model_dir = if model.is_dir() && !config.model_file.is_empty() {
        model.parent().map(Path::to_path_buf)
    } else if model.is_dir() {
        Some(model.clone())
    } else {
        model.parent().map(Path::to_path_buf)
    };

    if let Some(root) = model_dir {
        for rel in ONNX_FOLDER_CANDIDATES {
            let candidate = root.join(rel);
            if is_valid_onnx_embedder_dir(&candidate) {
                return Some(candidate);
            }
        }
    }

    let auto_dir = crate::auto_thinking::folder_for(config);
    if is_valid_onnx_embedder_dir(&auto_dir) {
        return Some(auto_dir);
    }

    None
}

/// Return (and cache) the shared in-process `OnnxMiniLmEmbedder` for `config`.
pub fn shared_embedder(config: &PivonConfig) -> Option<Arc<OnnxMiniLmEmbedder>> {
    let dir = resolve_onnx_minilm_dir(config)?;
    shared_embedder_at(&dir).ok()
}

/// Return (and cache) the shared in-process `OnnxMiniLmEmbedder` for an explicit folder.
pub fn shared_embedder_at(dir: &Path) -> anyhow::Result<Arc<OnnxMiniLmEmbedder>> {
    let canonical = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let mut guard = cache()
        .lock()
        .map_err(|_| anyhow::anyhow!("ONNX embedder cache mutex poisoned"))?;
    if let Some((cached_path, embedder)) = guard.as_ref() {
        if cached_path == &canonical {
            return Ok(Arc::clone(embedder));
        }
    }
    let embedder = Arc::new(OnnxMiniLmEmbedder::new(&canonical)?);
    *guard = Some((canonical, Arc::clone(&embedder)));
    Ok(embedder)
}

/// Return the currently active process-wide ONNX MiniLM embedder, if installed.
pub fn active_embedder() -> Option<Arc<OnnxMiniLmEmbedder>> {
    active_slot().lock().ok().and_then(|g| g.clone())
}

/// Return the active ONNX MiniLM embedder, lazily installing it from `config` if present on disk.
///
/// Construction is lazy (only validates file paths and directory metadata; the ONNX session
/// is not loaded into RAM until an embedding is actually requested).
pub fn ensure_active_embedder(config: &PivonConfig) -> Option<Arc<OnnxMiniLmEmbedder>> {
    if let Some(active) = active_embedder() {
        return Some(active);
    }
    let embedder = shared_embedder(config)?;
    set_active_embedder(Some(Arc::clone(&embedder)));
    Some(embedder)
}

/// Install or clear the process-wide active ONNX MiniLM embedder.
pub fn set_active_embedder(embedder: Option<Arc<OnnxMiniLmEmbedder>>) {
    if let Ok(mut guard) = active_slot().lock() {
        *guard = embedder;
    }
}

/// Drop the loaded ONNX runtime session for any active or cached MiniLM embedder (e.g. on Sleep).
///
/// Returns `true` if an embedder instance was present and asked to unload.
pub fn unload_active_embedder() -> bool {
    let mut unloaded = false;
    if let Some(active) = active_embedder() {
        active.unload();
        unloaded = true;
    }
    if let Ok(guard) = cache().lock() {
        if let Some((_, cached)) = guard.as_ref() {
            cached.unload();
            unloaded = true;
        }
    }
    unloaded
}
