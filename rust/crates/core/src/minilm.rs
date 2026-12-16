//! Process-wide shared handle for the in-process ONNX MiniLM embedder.
//!
//! One lazy `Arc<OnnxMiniLmEmbedder>` (~139 MiB physical memory) is shared across:
//! - Local RAG (`EmbeddingProvider`)
//! - Episodic conversation recall

use crate::config::PivonConfig;
use pivon_memory::{is_valid_onnx_embedder_dir, OnnxMiniLmEmbedder};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

const ONNX_FOLDER_CANDIDATES: &[&str] = &[
    "embeddings/paraphrase-multilingual-MiniLM-L12-v2",
    "embedding/paraphrase-multilingual-MiniLM-L12-v2-onnx",
    "paraphrase-multilingual-MiniLM-L12-v2-onnx",
    "paraphrase-multilingual-MiniLM-L12-v2",
];

type CacheSlot = Mutex<HashMap<PathBuf, Weak<OnnxMiniLmEmbedder>>>;

fn cache() -> &'static CacheSlot {
    static CACHE: OnceLock<CacheSlot> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn active_slot() -> &'static Mutex<Option<Arc<OnnxMiniLmEmbedder>>> {
    static ACTIVE: OnceLock<Mutex<Option<Arc<OnnxMiniLmEmbedder>>>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(None))
}

/// Locate an installed in-process ONNX MiniLM folder for `config` (unified / RAG role).
pub fn resolve_onnx_minilm_dir(config: &PivonConfig) -> Option<PathBuf> {
    if std::env::var("PIVON_DISABLE_ONNX_EMBEDDER")
        .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true"))
    {
        return None;
    }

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
        for base in std::iter::once(root.as_path()).chain(root.parent()) {
            for rel in ONNX_FOLDER_CANDIDATES {
                let candidate = base.join(rel);
                if is_valid_onnx_embedder_dir(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }

    None
}

/// Return (and cache) the shared in-process `OnnxMiniLmEmbedder` for `config`.
pub fn shared_embedder(config: &PivonConfig) -> Option<Arc<OnnxMiniLmEmbedder>> {
    let dir = resolve_onnx_minilm_dir(config)?;
    shared_embedder_at(&dir).ok()
}

/// Return (and cache weakly) the shared in-process `OnnxMiniLmEmbedder` for an explicit folder.
pub fn shared_embedder_at(dir: &Path) -> anyhow::Result<Arc<OnnxMiniLmEmbedder>> {
    let canonical = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let mut guard = cache()
        .lock()
        .map_err(|_| anyhow::anyhow!("ONNX embedder cache mutex poisoned"))?;
    if let Some(weak) = guard.get(&canonical) {
        if let Some(embedder) = weak.upgrade() {
            return Ok(embedder);
        }
    }
    guard.retain(|_, weak| weak.strong_count() > 0);
    let embedder = Arc::new(OnnxMiniLmEmbedder::new(&canonical)?);
    guard.insert(canonical, Arc::downgrade(&embedder));
    Ok(embedder)
}

/// Return the currently active process-wide ONNX MiniLM embedder, if installed.
pub fn active_embedder() -> Option<Arc<OnnxMiniLmEmbedder>> {
    active_slot().lock().ok().and_then(|g| g.clone())
}

/// Return the active ONNX MiniLM embedder, lazily installing it from `config` if present on disk.
pub fn ensure_active_embedder(config: &PivonConfig) -> Option<Arc<OnnxMiniLmEmbedder>> {
    if let Some(active) = active_embedder() {
        return Some(active);
    }
    let embedder = shared_embedder(config)?;
    set_active_embedder(Some(Arc::clone(&embedder)));
    Some(embedder)
}

/// Preload the in-process ONNX MiniLM embedder ahead of the first user turn
/// so startup absorbs session initialization. No-op when the optional ONNX model
/// is not installed on disk.
pub fn preload_embedders(config: &PivonConfig) {
    let _ = ensure_active_embedder(config);
}

/// Install or clear the process-wide active ONNX MiniLM embedder.
pub fn set_active_embedder(embedder: Option<Arc<OnnxMiniLmEmbedder>>) {
    if let Ok(mut guard) = active_slot().lock() {
        *guard = embedder;
    }
}

/// Drop the loaded ONNX runtime session for every unique live MiniLM embedder
/// at most once (e.g. on Sleep), and prune dead weak cache entries.
pub fn unload_active_embedder() -> bool {
    let mut seen = HashSet::new();
    let mut unique = Vec::new();
    let mut collect = |embedder: Arc<OnnxMiniLmEmbedder>| {
        let ptr = Arc::as_ptr(&embedder) as usize;
        if seen.insert(ptr) {
            unique.push(embedder);
        }
    };

    if let Some(active) = active_embedder() {
        collect(active);
    }
    if let Ok(mut guard) = cache().lock() {
        guard.retain(|_, weak| {
            if let Some(embedder) = weak.upgrade() {
                collect(embedder);
                true
            } else {
                false
            }
        });
    }

    for embedder in &unique {
        embedder.unload();
    }
    !unique.is_empty()
}
