//! Process-wide shared handle for the in-process ONNX MiniLM embedder.
//!
//! One lazy `Arc<OnnxMiniLmEmbedder>` (~139 MiB physical memory) is shared across:
//! - Local RAG (`EmbeddingProvider`)
//! - Episodic conversation recall
//! - Procedural workflow matching (`1.17`)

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

fn active_router_slot() -> &'static Mutex<Option<Arc<OnnxMiniLmEmbedder>>> {
    static ACTIVE_ROUTER: OnceLock<Mutex<Option<Arc<OnnxMiniLmEmbedder>>>> = OnceLock::new();
    ACTIVE_ROUTER.get_or_init(|| Mutex::new(None))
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

/// Locate the ONNX MiniLM folder for workflow matching.
///
/// Uses `config.effective_router_model_path()` when `separate_router_model` is
/// enabled with a distinct valid ONNX folder; otherwise shares `resolve_onnx_minilm_dir`.
pub fn resolve_router_minilm_dir(config: &PivonConfig) -> Option<PathBuf> {
    if let Some(router_path) = config.effective_router_model_path() {
        if is_valid_onnx_embedder_dir(&router_path) {
            return Some(router_path);
        }
    }
    resolve_onnx_minilm_dir(config)
}

/// Return (and cache) the shared in-process `OnnxMiniLmEmbedder` for `config`.
pub fn shared_embedder(config: &PivonConfig) -> Option<Arc<OnnxMiniLmEmbedder>> {
    let dir = resolve_onnx_minilm_dir(config)?;
    shared_embedder_at(&dir).ok()
}

/// Return (and cache) the routing `OnnxMiniLmEmbedder` (same `Arc` as RAG unless distinct).
pub fn router_embedder(config: &PivonConfig) -> Option<Arc<OnnxMiniLmEmbedder>> {
    let dir = resolve_router_minilm_dir(config)?;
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
            if !embedder.is_stale_on_disk() {
                return Ok(embedder);
            }
            guard.remove(&canonical);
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
/// Re-resolves like the router twin: a stale active instance (config now
/// points elsewhere, or the weights/tokenizer on disk were replaced) is
/// replaced by the freshly shared embedder, and a resolution failure clears
/// the active slot instead of returning the stale instance unconditionally.
pub fn ensure_active_embedder(config: &PivonConfig) -> Option<Arc<OnnxMiniLmEmbedder>> {
    let Some(embedder) = shared_embedder(config) else {
        set_active_embedder(None);
        return None;
    };
    set_active_embedder(Some(Arc::clone(&embedder)));
    Some(embedder)
}

/// Return the active routing ONNX MiniLM embedder, lazily installing it from `config`.
/// Shares the exact same `Arc` as `ensure_active_embedder` when unified or same-path.
/// Clears any stale active router when resolution fails.
pub fn ensure_active_router_embedder(config: &PivonConfig) -> Option<Arc<OnnxMiniLmEmbedder>> {
    let Some(embedder) = router_embedder(config) else {
        set_active_router_embedder(None);
        return None;
    };
    set_active_router_embedder(Some(Arc::clone(&embedder)));
    if config.effective_router_model_path().is_none() && active_embedder().is_none() {
        set_active_embedder(Some(Arc::clone(&embedder)));
    }
    Some(embedder)
}

/// Preload the in-process ONNX MiniLM embedder(s) ahead of the first user turn
/// so startup absorbs session initialization. No-op when the optional ONNX model
/// is not installed on disk.
pub fn preload_embedders(config: &PivonConfig) {
    let _ = ensure_active_embedder(config);
    let _ = ensure_active_router_embedder(config);
}

/// Install or clear the process-wide active ONNX MiniLM embedder.
pub fn set_active_embedder(embedder: Option<Arc<OnnxMiniLmEmbedder>>) {
    if let Ok(mut guard) = active_slot().lock() {
        *guard = embedder;
    }
}

/// Install or clear the process-wide active routing ONNX MiniLM embedder.
pub fn set_active_router_embedder(embedder: Option<Arc<OnnxMiniLmEmbedder>>) {
    if let Ok(mut guard) = active_router_slot().lock() {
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
    if let Ok(guard) = active_router_slot().lock() {
        if let Some(router) = guard.as_ref() {
            collect(Arc::clone(router));
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn fake_model_dir(weights: &[u8]) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "pivon-minilm-fake-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("tokenizer.json"), "{}").unwrap();
        std::fs::write(dir.join("model_int8.onnx"), weights).unwrap();
        dir
    }

    fn config_for(dir: &Path) -> PivonConfig {
        let mut config = PivonConfig::default();
        config.embedding_model_file = dir.to_string_lossy().into_owned();
        config.model_path = std::env::temp_dir().join("pivon-minilm-no-models");
        config
    }

    #[test]
    fn shared_embedder_at_evicts_stale_cached_instance() {
        let dir = fake_model_dir(b"weights-stale-a");
        let first = shared_embedder_at(&dir).unwrap();
        assert!(Arc::ptr_eq(&first, &shared_embedder_at(&dir).unwrap()));
        std::fs::write(dir.join("model_int8.onnx"), b"weights-stale-replaced-longer").unwrap();
        let second = shared_embedder_at(&dir).unwrap();
        assert!(!Arc::ptr_eq(&first, &second));
        assert!(!second.is_stale_on_disk());
        set_active_embedder(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_active_embedder_reresolves_and_replaces_stale_active() {
        let dir_a = fake_model_dir(b"weights-active-a");
        let dir_b = fake_model_dir(b"weights-active-b");
        let stale = shared_embedder_at(&dir_a).unwrap();
        set_active_embedder(Some(Arc::clone(&stale)));
        let ensured = ensure_active_embedder(&config_for(&dir_b)).expect("dir_b resolves");
        assert!(!Arc::ptr_eq(&stale, &ensured));
        let active = active_embedder().expect("active published");
        assert!(Arc::ptr_eq(&active, &ensured));
        assert_eq!(
            ensured.model_dir(),
            dir_b.canonicalize().unwrap().as_path()
        );
        set_active_embedder(None);
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn ensure_active_embedder_clears_active_when_resolution_fails() {
        let dir_a = fake_model_dir(b"weights-active-a");
        let stale = shared_embedder_at(&dir_a).unwrap();
        set_active_embedder(Some(stale));
        let missing = std::env::temp_dir().join("pivon-minilm-missing-model-dir");
        assert!(ensure_active_embedder(&config_for(&missing)).is_none());
        assert!(active_embedder().is_none());
        let _ = std::fs::remove_dir_all(&dir_a);
    }
}
