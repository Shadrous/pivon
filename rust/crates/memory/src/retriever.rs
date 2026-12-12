use crate::embedder::{EmbeddingBackendStatus, EmbeddingProvider};
use crate::metadata::{Chunk, MetadataStore};
use crate::vector_store::{QuantizationLevel, TurboVecIndex};
use anyhow::{Context, Result};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};
use walkdir::WalkDir;

const DURABLE_LOCK_TIMEOUT: Duration = Duration::from_secs(2);
const DURABLE_LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(10);

/// OS-owned exclusion for the complete metadata/vector publication protocol.
/// The lock file is intentionally separate from the vector artifact so an
/// interrupted replacement cannot remove the coordination object.
struct DurableFileLock {
    file: File,
}

impl DurableFileLock {
    fn acquire(path: &Path) -> Result<Self> {
        Self::acquire_with_timeout(path, DURABLE_LOCK_TIMEOUT)
    }

    fn acquire_with_timeout(path: &Path, timeout: Duration) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create lock directory {:?}", parent))?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .with_context(|| format!("failed to open RAG lock {:?}", path))?;
        let deadline = Instant::now() + timeout;

        loop {
            match file.try_lock_exclusive() {
                Ok(()) => return Ok(Self { file }),
                Err(error) if is_lock_contended(&error) && Instant::now() < deadline => {
                    thread::sleep(DURABLE_LOCK_RETRY_INTERVAL);
                }
                Err(error) if is_lock_contended(&error) => {
                    anyhow::bail!(
                        "retryable RAG storage lock timeout for {:?}: {}",
                        path,
                        error
                    );
                }
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("failed to acquire RAG lock {:?}", path));
                }
            }
        }
    }
}

impl Drop for DurableFileLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

fn is_lock_contended(error: &std::io::Error) -> bool {
    error.kind() == ErrorKind::WouldBlock || matches!(error.raw_os_error(), Some(32 | 33))
}

/// Configuration for the token-bounded text & code chunker.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkerConfig {
    /// Maximum content tokens per chunk (default 116, clamped to embedder's `max_content_tokens()`).
    pub max_chunk_tokens: usize,
    /// Token overlap between successive chunks (default 20, clamped to `< max_chunk_tokens`).
    pub overlap_tokens: usize,
}

impl Default for ChunkerConfig {
    fn default() -> Self {
        Self {
            max_chunk_tokens: 116,
            overlap_tokens: 20,
        }
    }
}

/// Statistics reported after an ingestion run.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IngestionStats {
    pub files_indexed: usize,
    pub files_skipped: usize,
    pub chunks_created: usize,
    pub files_removed: usize,
    pub files_failed: usize,
    pub failures: Vec<String>,
    pub elapsed_ms: u128,
}

/// A matched chunk result from a semantic search query.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResult {
    pub chunk_id: String,
    pub doc_path: String,
    pub chunk_index: usize,
    pub start_line: usize,
    pub end_line: usize,
    pub score: f32,
    pub content: String,
}

/// Full RAG Pipeline integrating TurboVec, SQLite Metadata, and CPU Embedder.
#[derive(Clone)]
pub struct RagPipeline {
    vector_store: Arc<Mutex<TurboVecIndex>>,
    metadata_store: MetadataStore,
    embedder: Arc<dyn EmbeddingProvider>,
    chunker_config: ChunkerConfig,
    vector_path: Option<PathBuf>,
    rebuild_required: Arc<Mutex<Option<String>>>,
    full_rebuild_identity: Arc<Mutex<Option<String>>>,
    local_pending_generation: Arc<Mutex<Option<u64>>>,
    write_lock: Arc<tokio::sync::Mutex<()>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PersistPoint {
    None,
    BeforeVectorReplace,
    AfterVectorReplace,
}

struct StagedDocument {
    doc_id: String,
    path: String,
    sha256_hash: String,
    chunks: Vec<Chunk>,
    embeddings: Vec<Vec<f32>>,
}

/// Normalize an existing source path to a durable, platform-stable identity.
pub fn normalize_document_path(path: &Path) -> Result<String> {
    let canonical = fs::canonicalize(path)
        .with_context(|| format!("Failed to canonicalize document path {:?}", path))?;
    let normalized = canonical.to_string_lossy().replace('\\', "/");
    #[cfg(windows)]
    let normalized = normalized.to_ascii_lowercase();
    Ok(normalized)
}

fn stable_document_id(normalized_path: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(normalized_path.as_bytes());
    format!("doc_path_{:x}", hasher.finalize())
}

impl RagPipeline {
    /// Initialize a new RAG pipeline with persistent or in-memory stores.
    pub fn new<E: EmbeddingProvider + 'static>(
        vector_store_path: Option<&Path>,
        db_path: Option<&Path>,
        embedder: E,
        chunker_config: ChunkerConfig,
    ) -> Result<Self> {
        let metadata_store = if let Some(dp) = db_path {
            MetadataStore::open(dp)?
        } else {
            MetadataStore::open_in_memory()?
        };

        Self::with_metadata_store(vector_store_path, metadata_store, embedder, chunker_config)
    }

    /// Initialize a RAG pipeline using an already-open metadata store.
    pub fn with_metadata_store<E: EmbeddingProvider + 'static>(
        vector_store_path: Option<&Path>,
        metadata_store: MetadataStore,
        embedder: E,
        chunker_config: ChunkerConfig,
    ) -> Result<Self> {
        Self::with_metadata_store_provider(
            vector_store_path,
            metadata_store,
            Arc::new(embedder),
            chunker_config,
        )
    }

    pub fn with_metadata_store_provider(
        vector_store_path: Option<&Path>,
        metadata_store: MetadataStore,
        embedder: Arc<dyn EmbeddingProvider>,
        chunker_config: ChunkerConfig,
    ) -> Result<Self> {
        let dimension = embedder.dimension();
        let embedding_identity = embedder.identity().key();
        let publication_state = metadata_store.get_vector_publication_state()?;
        let durable_generation = publication_state.committed_generation;
        let mut rebuild_reason = None;
        let mut full_rebuild_identity = None;
        if publication_state.dirty {
            full_rebuild_identity = Some(embedding_identity.clone());
            rebuild_reason = Some(format!(
                "metadata/vector publication is incomplete (pending generation {:?})",
                publication_state.pending_generation
            ));
        }

        let vector_store = if let Some(vp) = vector_store_path {
            if vp.exists() {
                match TurboVecIndex::load_from_disk(vp) {
                    Ok(idx) if idx.dimension() == dimension => {
                        info!(
                            "Loaded existing TurboVec index ({} vectors, generation {}) from {:?}",
                            idx.len(),
                            idx.generation(),
                            vp
                        );
                        if idx.generation() != durable_generation {
                            rebuild_reason = Some(format!(
                                "vector generation {} does not match committed metadata generation {}",
                                idx.generation(), durable_generation
                            ));
                        }
                        if idx.embedding_identity() != Some(embedding_identity.as_str()) {
                            rebuild_reason = Some(
                                "vector index embedding identity differs from the configured backend"
                                    .to_string(),
                            );
                            full_rebuild_identity = Some(embedding_identity.clone());
                        }
                        idx
                    }
                    Ok(idx) => {
                        rebuild_reason = Some(format!(
                            "vector dimension {} does not match embedder dimension {}",
                            idx.dimension(),
                            dimension
                        ));
                        full_rebuild_identity = Some(embedding_identity.clone());
                        TurboVecIndex::new(dimension, QuantizationLevel::SQ4)
                    }
                    Err(e) => {
                        warn!("TurboVec index at {:?} requires rebuild: {}", vp, e);
                        rebuild_reason = Some(format!("vector index is corrupt: {e}"));
                        full_rebuild_identity = Some(embedding_identity.clone());
                        TurboVecIndex::new(dimension, QuantizationLevel::SQ4)
                    }
                }
            } else {
                if metadata_store.count_documents()? > 0 {
                    rebuild_reason = Some("vector index is missing".to_string());
                    full_rebuild_identity = Some(embedding_identity.clone());
                }
                TurboVecIndex::new(dimension, QuantizationLevel::SQ4)
            }
        } else {
            TurboVecIndex::new(dimension, QuantizationLevel::SQ4)
        };

        Ok(Self {
            vector_store: Arc::new(Mutex::new(vector_store)),
            metadata_store,
            embedder,
            chunker_config,
            vector_path: vector_store_path.map(|p| p.to_path_buf()),
            rebuild_required: Arc::new(Mutex::new(rebuild_reason)),
            full_rebuild_identity: Arc::new(Mutex::new(full_rebuild_identity)),
            local_pending_generation: Arc::new(Mutex::new(None)),
            write_lock: Arc::new(tokio::sync::Mutex::new(())),
        })
    }

    fn durable_lock_path(&self) -> Option<PathBuf> {
        self.vector_path.as_ref().map(|path| {
            let mut lock_path = path.as_os_str().to_os_string();
            lock_path.push(".lock");
            PathBuf::from(lock_path)
        })
    }

    async fn acquire_durable_lock(&self) -> Result<Option<DurableFileLock>> {
        let Some(path) = self.durable_lock_path() else {
            return Ok(None);
        };
        tokio::task::spawn_blocking(move || DurableFileLock::acquire(&path))
            .await
            .context("RAG storage lock task failed")?
            .map(Some)
    }

    fn acquire_durable_lock_sync(&self) -> Result<Option<DurableFileLock>> {
        match self.durable_lock_path() {
            Some(path) => DurableFileLock::acquire(&path).map(Some),
            None => Ok(None),
        }
    }

    fn set_rebuild_reason(&self, reason: impl Into<String>) -> Result<()> {
        let mut state = self
            .rebuild_required
            .lock()
            .map_err(|_| anyhow::anyhow!("failed to update vector rebuild state"))?;
        *state = Some(reason.into());
        Ok(())
    }

    fn set_full_rebuild_identity(&self, identity: impl Into<String>) -> Result<()> {
        let mut state = self
            .full_rebuild_identity
            .lock()
            .map_err(|_| anyhow::anyhow!("failed to update full rebuild state"))?;
        *state = Some(identity.into());
        Ok(())
    }

    fn full_rebuild_identity(&self) -> Result<Option<String>> {
        self.full_rebuild_identity
            .lock()
            .map_err(|_| anyhow::anyhow!("failed to inspect full rebuild state"))
            .map(|state| state.clone())
    }

    fn validate_embedding_batch(
        &self,
        embeddings: &[Vec<f32>],
        expected_count: usize,
        label: &str,
    ) -> Result<()> {
        if embeddings.len() != expected_count {
            anyhow::bail!(
                "{label} embedding count mismatch: expected {}, got {}",
                expected_count,
                embeddings.len()
            );
        }
        for (index, embedding) in embeddings.iter().enumerate() {
            if embedding.len() != self.embedder.dimension() {
                anyhow::bail!(
                    "{label} embedding dimension mismatch at index {index}: expected {}, got {}",
                    self.embedder.dimension(),
                    embedding.len()
                );
            }
            if embedding.is_empty() || embedding.iter().any(|value| !value.is_finite()) {
                anyhow::bail!(
                    "{label} embedding at index {index} is empty or contains non-finite values"
                );
            }
            let norm = embedding
                .iter()
                .map(|value| value * value)
                .sum::<f32>()
                .sqrt();
            if !norm.is_finite() || norm < 1e-8 {
                anyhow::bail!("{label} embedding at index {index} has zero or invalid norm");
            }
        }
        Ok(())
    }

    fn refresh_for_read_locked(&self) -> Result<()> {
        let Some(path) = &self.vector_path else {
            return Ok(());
        };

        let publication = self.metadata_store.get_vector_publication_state()?;
        if publication.dirty {
            self.set_full_rebuild_identity(self.embedder.identity().key())?;
            let reason = format!(
                "metadata/vector publication is incomplete (pending generation {:?})",
                publication.pending_generation
            );
            self.set_rebuild_reason(reason.clone())?;
            anyhow::bail!("RAG index requires rebuild: {reason}");
        }

        let expected_identity = self.embedder.identity().key();
        if path.exists() {
            let needs_reload = {
                let current = self
                    .vector_store
                    .lock()
                    .map_err(|_| anyhow::anyhow!("failed to lock vector store"))?;
                current.dimension() != self.embedder.dimension()
                    || current.generation() != publication.committed_generation
                    || current.embedding_identity() != Some(expected_identity.as_str())
            };

            if needs_reload {
                let loaded = TurboVecIndex::load_from_disk(path).map_err(|error| {
                    let reason = format!("vector index is corrupt or unreadable: {error}");
                    let _ = self.set_full_rebuild_identity(expected_identity.clone());
                    let _ = self.set_rebuild_reason(reason.clone());
                    anyhow::anyhow!("{reason}")
                })?;
                if loaded.dimension() != self.embedder.dimension() {
                    let reason = format!(
                        "vector dimension {} does not match embedder dimension {}",
                        loaded.dimension(),
                        self.embedder.dimension()
                    );
                    self.set_full_rebuild_identity(expected_identity.clone())?;
                    self.set_rebuild_reason(reason.clone())?;
                    anyhow::bail!("RAG index requires rebuild: {reason}");
                }
                if loaded.generation() != publication.committed_generation {
                    let reason = format!(
                        "vector generation {} does not match committed metadata generation {}",
                        loaded.generation(),
                        publication.committed_generation
                    );
                    self.set_rebuild_reason(reason.clone())?;
                    anyhow::bail!("RAG index requires rebuild: {reason}");
                }
                if loaded.embedding_identity() != Some(expected_identity.as_str()) {
                    let reason =
                        "vector index embedding identity differs from the configured backend";
                    self.set_full_rebuild_identity(expected_identity.clone())?;
                    self.set_rebuild_reason(reason)?;
                    anyhow::bail!("RAG index requires rebuild: {reason}");
                }
                *self
                    .vector_store
                    .lock()
                    .map_err(|_| anyhow::anyhow!("failed to lock vector store"))? = loaded;
            }
        } else if self.metadata_store.count_documents()? > 0 {
            let reason = "vector index is missing";
            self.set_full_rebuild_identity(expected_identity)?;
            self.set_rebuild_reason(reason)?;
            anyhow::bail!("RAG index requires rebuild: {reason}");
        }

        if let Ok(mut state) = self.rebuild_required.lock() {
            *state = None;
        }
        // Another owner may have completed recovery since this owner observed
        // dirty metadata. A verified clean generation also retires that latch.
        if let Ok(mut identity) = self.full_rebuild_identity.lock() {
            *identity = None;
        }
        Ok(())
    }

    fn prepare_for_mutation_locked(&self) -> Result<()> {
        self.refresh_for_read_locked()?;
        if let Some(reason) = self
            .rebuild_required
            .lock()
            .map_err(|_| anyhow::anyhow!("failed to inspect vector rebuild state"))?
            .clone()
        {
            anyhow::bail!("cannot mutate RAG index before recovery: {reason}");
        }
        Ok(())
    }

    fn remember_local_pending_generation(&self) -> Result<()> {
        let pending_generation = self
            .metadata_store
            .get_vector_publication_state()?
            .pending_generation;
        let mut local_pending = self
            .local_pending_generation
            .lock()
            .map_err(|_| anyhow::anyhow!("failed to update local publication state"))?;
        *local_pending = pending_generation;
        Ok(())
    }

    /// Save the current vector index to disk if a path is configured.
    pub fn persist(&self) -> Result<()> {
        let _durable_lock = self.acquire_durable_lock_sync()?;
        self.persist_at_locked(PersistPoint::None)
    }

    fn persist_at_locked(&self, interruption: PersistPoint) -> Result<()> {
        let Some(path) = &self.vector_path else {
            return Ok(());
        };
        if self
            .rebuild_required
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to inspect vector rebuild state"))?
            .is_some()
        {
            anyhow::bail!("cannot persist RAG index before a complete embedding rebuild")
        }

        let publication = self.metadata_store.get_vector_publication_state()?;
        if !publication.dirty {
            if let Ok(mut local_pending) = self.local_pending_generation.lock() {
                *local_pending = None;
            }
            return Ok(());
        }
        let generation = publication
            .pending_generation
            .unwrap_or(publication.committed_generation.saturating_add(1));
        let local_pending = self
            .local_pending_generation
            .lock()
            .map_err(|_| anyhow::anyhow!("failed to inspect local publication state"))?
            .to_owned();
        if local_pending != Some(generation) {
            let reason = format!(
                "durable publication generation {generation} was not prepared by this owner"
            );
            self.set_rebuild_reason(reason.clone())?;
            anyhow::bail!("RAG index requires rebuild: {reason}");
        }

        // Publication protocol: metadata is committed dirty/pending first;
        // the vector file is then atomically replaced; only after that durable
        // boundary is the SQLite marker cleared and the generation committed.
        {
            let mut lock = self
                .vector_store
                .lock()
                .map_err(|_| anyhow::anyhow!("Failed to lock vector store for persist"))?;
            lock.set_embedding_identity(self.embedder.identity().key());
            lock.set_generation(generation);
            if interruption == PersistPoint::BeforeVectorReplace {
                if let Ok(mut state) = self.rebuild_required.lock() {
                    *state = Some("vector publication interrupted before replacement".to_string());
                }
                anyhow::bail!("interrupted before vector publication");
            }
            if let Err(error) = lock.save_to_disk(path) {
                if let Ok(mut state) = self.rebuild_required.lock() {
                    *state = Some(format!("vector publication failed: {error}"));
                }
                return Err(anyhow::anyhow!(
                    "failed to publish vector index {:?}: {error}",
                    path
                ));
            }
        }
        if interruption == PersistPoint::AfterVectorReplace {
            if let Ok(mut state) = self.rebuild_required.lock() {
                *state = Some("vector publication interrupted after replacement".to_string());
            }
            anyhow::bail!("interrupted after vector publication");
        }

        if let Err(error) = self.metadata_store.commit_vector_generation(generation) {
            if let Ok(mut state) = self.rebuild_required.lock() {
                *state = Some(format!("vector publication commit failed: {error}"));
            }
            return Err(error);
        }
        if let Ok(mut local_pending) = self.local_pending_generation.lock() {
            *local_pending = None;
        }
        debug!("TurboVec index persisted to {:?}", path);
        Ok(())
    }

    #[cfg(test)]
    fn persist_with_interruption(&self, point: PersistPoint) -> Result<()> {
        let _durable_lock = self.acquire_durable_lock_sync()?;
        self.persist_at_locked(point)
    }

    /// Clear the active index and its exact owned durable file.
    pub fn clear_cache(&self) -> Result<bool> {
        let _durable_lock = self.acquire_durable_lock_sync()?;
        if self.vector_path.is_some() {
            self.metadata_store.mark_vector_dirty()?;
            if let Ok(mut local_pending) = self.local_pending_generation.lock() {
                *local_pending = None;
            }
        }
        let removed = if let Some(path) = &self.vector_path {
            if path.exists() {
                fs::remove_file(path)
                    .with_context(|| format!("Failed to remove vector index {:?}", path))?;
                true
            } else {
                false
            }
        } else {
            false
        };
        self.vector_store
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to lock vector store for cache wipe"))?
            .clear();
        if let Ok(mut state) = self.rebuild_required.lock() {
            *state = Some("vector index was explicitly wiped".to_string());
        }
        Ok(removed)
    }

    /// Compute SHA-256 hex string for a given text.
    pub fn compute_sha256(content: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(content.as_bytes());
        format!("{:x}", hasher.finalize())
    }

    /// Split a document into token-bounded, line-aware passages matched to the embedder's context limit.
    pub fn chunk_document(&self, doc_path: &str, content: &str) -> Vec<Chunk> {
        if content.trim().is_empty() {
            return Vec::new();
        }

        let effective_max = self
            .chunker_config
            .max_chunk_tokens
            .min(self.embedder.max_content_tokens())
            .max(1);
        let effective_overlap = self
            .chunker_config
            .overlap_tokens
            .min(effective_max.saturating_sub(1));

        let mut chunks = Vec::new();
        let mut current_segments: Vec<ChunkSegment<'_>> = Vec::new();

        for (idx, line) in content.lines().enumerate() {
            let line_num = idx + 1;
            for seg in self.decompose_line(line, line_num, effective_max) {
                if !current_segments.is_empty() {
                    let mut candidate = current_segments.clone();
                    candidate.push(seg);
                    let candidate_text = join_segments(&candidate);
                    if self.embedder.count_content_tokens(&candidate_text) > effective_max {
                        self.emit_chunk(doc_path, &current_segments, &mut chunks);
                        current_segments =
                            self.compute_overlap_segments(&current_segments, effective_overlap);
                        while !current_segments.is_empty() {
                            let mut with_next = current_segments.clone();
                            with_next.push(seg);
                            if self
                                .embedder
                                .count_content_tokens(&join_segments(&with_next))
                                <= effective_max
                            {
                                break;
                            }
                            current_segments.remove(0);
                        }
                    }
                }
                current_segments.push(seg);
            }
        }

        if !current_segments.is_empty() {
            self.emit_chunk(doc_path, &current_segments, &mut chunks);
        }

        chunks
    }

    fn emit_chunk(&self, doc_path: &str, segments: &[ChunkSegment<'_>], chunks: &mut Vec<Chunk>) {
        let chunk_text = join_segments(segments);
        if chunk_text.trim().is_empty() {
            return;
        }
        let start_line = segments.first().map(|s| s.line_num).unwrap_or(1);
        let end_line = segments.last().map(|s| s.line_num).unwrap_or(start_line);
        let chunk_idx = chunks.len();
        let chunk_id = format!("{}:c{}", doc_path, chunk_idx);
        let token_count = self.embedder.count_content_tokens(&chunk_text).max(1);

        chunks.push(Chunk {
            id: chunk_id,
            chunk_index: chunk_idx,
            content: chunk_text,
            start_line,
            end_line,
            token_count,
        });
    }

    fn decompose_line<'a>(
        &self,
        line: &'a str,
        line_num: usize,
        effective_max: usize,
    ) -> Vec<ChunkSegment<'a>> {
        if self.embedder.count_content_tokens(line) <= effective_max {
            return vec![ChunkSegment {
                text: line,
                line_num,
                join_with_space: true,
            }];
        }

        let mut segments = Vec::new();
        for sentence in split_sentences(line) {
            if self.embedder.count_content_tokens(sentence) <= effective_max {
                segments.push(ChunkSegment {
                    text: sentence,
                    line_num,
                    join_with_space: true,
                });
            } else {
                for word in sentence.split_whitespace() {
                    if self.embedder.count_content_tokens(word) <= effective_max {
                        segments.push(ChunkSegment {
                            text: word,
                            line_num,
                            join_with_space: true,
                        });
                    } else {
                        segments.extend(self.split_word_by_chars(word, line_num, effective_max));
                    }
                }
            }
        }
        segments
    }

    fn split_word_by_chars<'a>(
        &self,
        word: &'a str,
        line_num: usize,
        effective_max: usize,
    ) -> Vec<ChunkSegment<'a>> {
        let mut out = Vec::new();
        let mut rest = word;
        let mut first = true;
        while !rest.is_empty() {
            if self.embedder.count_content_tokens(rest) <= effective_max {
                out.push(ChunkSegment {
                    text: rest,
                    line_num,
                    join_with_space: first,
                });
                break;
            }
            let boundaries: Vec<usize> = rest.char_indices().map(|(i, _)| i).collect();
            let mut lo = 1usize;
            let mut hi = boundaries.len();
            let mut best = 1usize;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let end = boundaries[mid];
                if self.embedder.count_content_tokens(&rest[..end]) <= effective_max {
                    best = mid;
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            let split_at = boundaries.get(best).copied().unwrap_or(rest.len());
            out.push(ChunkSegment {
                text: &rest[..split_at],
                line_num,
                join_with_space: first,
            });
            rest = &rest[split_at..];
            first = false;
        }
        out
    }

    fn compute_overlap_segments<'a>(
        &self,
        previous: &[ChunkSegment<'a>],
        effective_overlap: usize,
    ) -> Vec<ChunkSegment<'a>> {
        if effective_overlap == 0 || previous.is_empty() {
            return Vec::new();
        }

        let mut rollback_rev: Vec<ChunkSegment<'a>> = Vec::new();
        for seg in previous.iter().rev() {
            let mut candidate = rollback_rev.clone();
            candidate.push(*seg);
            candidate.reverse();
            if self
                .embedder
                .count_content_tokens(&join_segments(&candidate))
                <= effective_overlap
            {
                rollback_rev.push(*seg);
            } else {
                break;
            }
        }

        if !rollback_rev.is_empty() {
            rollback_rev.reverse();
            return rollback_rev;
        }

        // The trailing segment alone exceeds `effective_overlap`; roll back trailing words from it.
        let last = previous[previous.len() - 1];
        let mut word_starts = Vec::new();
        let mut in_word = false;
        for (idx, ch) in last.text.char_indices() {
            if ch.is_whitespace() {
                in_word = false;
            } else if !in_word {
                in_word = true;
                word_starts.push(idx);
            }
        }

        let mut chosen_start = None;
        for &start in word_starts.iter().rev() {
            if self.embedder.count_content_tokens(&last.text[start..]) <= effective_overlap {
                chosen_start = Some(start);
            } else {
                break;
            }
        }

        chosen_start
            .map(|start| {
                vec![ChunkSegment {
                    text: &last.text[start..],
                    line_num: last.line_num,
                    join_with_space: true,
                }]
            })
            .unwrap_or_default()
    }

    /// Index a single file with incremental SHA-256 hash checking.
    pub async fn index_file(&self, path: &Path) -> Result<Option<usize>> {
        let _write_guard = self.write_lock.lock().await;
        let _durable_lock = self.acquire_durable_lock().await?;
        self.prepare_for_mutation_locked()?;
        self.index_file_locked(path).await
    }

    /// Index a single file and persist the vector index under one
    /// cross-process publication lock, serializing competing writers across
    /// the full index -> persist cycle.
    pub async fn index_file_and_persist(&self, path: &Path) -> Result<Option<usize>> {
        let _write_guard = self.write_lock.lock().await;
        let _durable_lock = self.acquire_durable_lock().await?;
        self.prepare_for_mutation_locked()?;
        let indexed = self.index_file_locked(path).await?;
        if indexed.is_some() {
            self.persist_at_locked(PersistPoint::None)?;
        }
        Ok(indexed)
    }

    async fn index_file_locked(&self, path: &Path) -> Result<Option<usize>> {
        if !path.exists() || !path.is_file() {
            anyhow::bail!("Path {:?} is not a readable file", path);
        }

        let content = fs::read_to_string(path)
            .with_context(|| format!("Failed to read text from {:?}", path))?;

        let doc_path_str = normalize_document_path(path)?;
        let sha256_hash = Self::compute_sha256(&content);
        let doc_id = stable_document_id(&doc_path_str);

        // Check if file is unchanged
        let existing = self.metadata_store.get_document(&doc_path_str)?;
        if let Some(existing) = &existing {
            let vector_present = content.trim().is_empty()
                || self
                    .vector_store
                    .lock()
                    .map_err(|_| anyhow::anyhow!("Failed to lock vector store"))?
                    .contains_prefix(&format!("{}:", doc_id));
            let rebuild_required = self
                .rebuild_required
                .lock()
                .map_err(|_| anyhow::anyhow!("Failed to inspect vector rebuild state"))?
                .is_some();
            if !rebuild_required
                && existing.sha256_hash == sha256_hash
                && existing.id == doc_id
                && vector_present
            {
                debug!("Skipping unchanged file: {}", doc_path_str);
                return Ok(None);
            }
        }

        info!("Indexing file: {}", doc_path_str);

        // Chunk document
        let chunks = self.chunk_document(&doc_id, &content);
        let old_chunk_ids = if existing.is_some() {
            self.metadata_store
                .get_chunk_ids_for_document(&doc_path_str)?
        } else {
            Vec::new()
        };

        // Generate CPU embeddings in batch
        let embeddings = if chunks.is_empty() {
            Vec::new()
        } else {
            let texts: Vec<&str> = chunks.iter().map(|c| c.content.as_str()).collect();
            self.embedder.embed_documents(&texts).await?
        };
        self.validate_embedding_batch(&embeddings, chunks.len(), "document")?;

        // Update SQLite transactionally. The vector replacement follows this
        // commit; a failed vector write leaves an explicit rebuild-required state.
        self.metadata_store.insert_or_update_document(
            &doc_id,
            &doc_path_str,
            &sha256_hash,
            &chunks,
        )?;
        self.remember_local_pending_generation()?;

        // Update vector store
        let vector_update = {
            let mut lock = self
                .vector_store
                .lock()
                .map_err(|_| anyhow::anyhow!("Failed to lock vector store"))?;

            // Remove any old chunks for this document
            for old_chunk_id in old_chunk_ids {
                lock.remove(&old_chunk_id);
            }
            let prefix = format!("{}:", doc_id);
            lock.remove_where(|id| id.starts_with(&prefix));

            // Add new embeddings
            for (chunk, emb) in chunks.iter().zip(embeddings) {
                lock.add(&chunk.id, &emb)?;
            }
            Ok::<(), anyhow::Error>(())
        };
        if let Err(error) = vector_update {
            if let Ok(mut state) = self.rebuild_required.lock() {
                *state = Some(format!(
                    "vector update failed while indexing {doc_path_str}: {error}"
                ));
            }
            return Err(error);
        }

        Ok(Some(chunks.len()))
    }

    /// Check if a file path is a supported text/code file for indexing.
    fn is_indexable_file(path: &Path) -> bool {
        const INDEXABLE_EXTENSIONS: &[&str] = &[
            "rs", "dart", "md", "txt", "toml", "json", "yaml", "yml", "py", "js", "ts", "jsx",
            "tsx", "c", "cpp", "h", "hpp", "sql", "sh", "ps1", "html", "css", "xml",
        ];

        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            INDEXABLE_EXTENSIONS.contains(&ext.to_lowercase().as_str())
        } else {
            false
        }
    }

    /// Check if a directory entry below `scan_root` belongs to an ignored directory.
    fn is_ignored_dir(scan_root: &Path, entry_path: &Path) -> bool {
        const IGNORED_NAMES: &[&str] = &[
            ".git",
            "target",
            "node_modules",
            ".dart_tool",
            "build",
            "dist",
            "bin",
            ".gemini",
            "vendor",
            "deps",
            ".idea",
            ".vscode",
        ];

        let Ok(relative) = entry_path.strip_prefix(scan_root) else {
            return false;
        };
        relative.components().any(|comp| {
            matches!(comp, std::path::Component::Normal(_))
                && IGNORED_NAMES.contains(&comp.as_os_str().to_string_lossy().as_ref())
        })
    }

    /// Index all eligible files within a directory recursively.
    pub async fn index_directory(&self, dir_path: &Path) -> Result<IngestionStats> {
        if !dir_path.exists() || !dir_path.is_dir() {
            anyhow::bail!("Path {:?} is not a directory", dir_path);
        }

        info!("Starting directory indexing: {:?}", dir_path);

        let normalized_dir = normalize_document_path(dir_path)?;
        self.index_directory_entries(dir_path, &normalized_dir, WalkDir::new(dir_path))
            .await
    }

    async fn index_directory_entries<I>(
        &self,
        scan_root: &Path,
        normalized_dir: &str,
        entries: I,
    ) -> Result<IngestionStats>
    where
        I: IntoIterator<Item = walkdir::Result<walkdir::DirEntry>>,
    {
        let _write_guard = self.write_lock.lock().await;
        let _durable_lock = self.acquire_durable_lock().await?;
        let entries = entries.into_iter().collect::<Vec<_>>();
        // Recovery is global: a successful scan of one folder cannot certify
        // vectors belonging to other registered folders after an interruption.
        if self.vector_path.is_some() && self.metadata_store.get_vector_publication_state()?.dirty {
            self.set_full_rebuild_identity(self.embedder.identity().key())?;
        }
        if let Err(error) = self.refresh_for_read_locked() {
            self.set_rebuild_reason(error.to_string())?;
            self.set_full_rebuild_identity(self.embedder.identity().key())?;
        }
        if self.full_rebuild_identity()?.is_some() {
            return self.rebuild_embedding_space(scan_root, entries).await;
        }
        let start = Instant::now();
        let mut stats = IngestionStats::default();
        let mut seen_paths = std::collections::HashSet::new();
        let mut traversal_failed = false;

        let publication = self.metadata_store.get_vector_publication_state()?;
        let recovering_dirty_publication = publication.dirty
            || self
                .rebuild_required
                .lock()
                .map_err(|_| anyhow::anyhow!("failed to inspect vector rebuild state"))?
                .is_some();
        if !recovering_dirty_publication {
            self.prepare_for_mutation_locked()?;
        }

        for entry_result in entries {
            let entry = match entry_result {
                Ok(entry) => entry,
                Err(error) => {
                    traversal_failed = true;
                    stats.files_failed += 1;
                    let path = error.path().map_or_else(
                        || "<unknown path>".to_string(),
                        |path| path.display().to_string(),
                    );
                    stats
                        .failures
                        .push(format!("Failed to walk {path}: {error}"));
                    continue;
                }
            };
            let path = entry.path();

            if entry.file_type().is_dir() {
                if Self::is_ignored_dir(scan_root, path) {
                    continue;
                }
            } else if entry.file_type().is_file() {
                if Self::is_ignored_dir(scan_root, path) {
                    continue;
                }

                if Self::is_indexable_file(path) {
                    let normalized = match normalize_document_path(path) {
                        Ok(normalized) => normalized,
                        Err(error) => {
                            traversal_failed = true;
                            stats.files_failed += 1;
                            stats.failures.push(format!(
                                "Failed to establish document identity for {}: {error}",
                                path.display()
                            ));
                            continue;
                        }
                    };
                    seen_paths.insert(normalized);
                    match self.index_file_locked(path).await {
                        Ok(Some(chunk_count)) => {
                            stats.files_indexed += 1;
                            stats.chunks_created += chunk_count;
                        }
                        Ok(None) => {
                            stats.files_skipped += 1;
                        }
                        Err(e) => {
                            warn!("Error indexing file {:?}: {}", path, e);
                            stats.files_failed += 1;
                            stats.failures.push(format!("{}: {e}", path.display()));
                        }
                    }
                }
            }
        }

        // An explicit rescan also removes records for files deleted since the
        // previous scan, but only within the requested directory. A traversal
        // error leaves part of the scope uncertain, so no record is treated as
        // deleted until a complete enumeration succeeds.
        if !traversal_failed {
            for document in self
                .metadata_store
                .list_documents_under_path(normalized_dir)?
            {
                if !seen_paths.contains(&document.path) || !Path::new(&document.path).is_file() {
                    let chunk_ids = self
                        .metadata_store
                        .delete_document_by_path(&document.path)?;
                    self.remember_local_pending_generation()?;
                    let mut lock = self
                        .vector_store
                        .lock()
                        .map_err(|_| anyhow::anyhow!("Failed to lock vector store"))?;
                    for chunk_id in chunk_ids {
                        lock.remove(&chunk_id);
                    }
                    stats.files_removed += 1;
                }
            }
        }

        if stats.files_failed == 0 {
            let rebuild_reason = self
                .rebuild_required
                .lock()
                .map_err(|_| anyhow::anyhow!("Failed to inspect vector rebuild state"))?
                .clone();
            if rebuild_reason.is_some() {
                if let Ok(mut state) = self.rebuild_required.lock() {
                    *state = None;
                }
            }
            if let Err(error) = self.persist_at_locked(PersistPoint::None) {
                if let Some(reason) = rebuild_reason {
                    if let Ok(mut state) = self.rebuild_required.lock() {
                        *state = Some(reason);
                    }
                }
                return Err(error);
            }
        }
        stats.elapsed_ms = start.elapsed().as_millis();

        info!(
            "Indexing complete: {} files indexed ({} chunks), {} skipped in {}ms",
            stats.files_indexed, stats.chunks_created, stats.files_skipped, stats.elapsed_ms
        );

        Ok(stats)
    }

    async fn rebuild_embedding_space(
        &self,
        scan_root: &Path,
        entries: Vec<walkdir::Result<walkdir::DirEntry>>,
    ) -> Result<IngestionStats> {
        let start = Instant::now();
        let mut stats = IngestionStats::default();
        let mut scanned_paths = std::collections::BTreeMap::new();

        for entry_result in entries {
            let entry = match entry_result {
                Ok(entry) => entry,
                Err(error) => {
                    stats.files_failed += 1;
                    let path = error.path().map_or_else(
                        || "<unknown path>".to_string(),
                        |path| path.display().to_string(),
                    );
                    stats
                        .failures
                        .push(format!("Failed to walk {path}: {error}"));
                    continue;
                }
            };
            let path = entry.path();
            if !entry.file_type().is_file()
                || Self::is_ignored_dir(scan_root, path)
                || !Self::is_indexable_file(path)
            {
                continue;
            }
            match normalize_document_path(path) {
                Ok(normalized) => {
                    scanned_paths.insert(normalized, path.to_path_buf());
                }
                Err(error) => {
                    stats.files_failed += 1;
                    stats.failures.push(format!(
                        "Failed to establish document identity for {}: {error}",
                        path.display()
                    ));
                }
            }
        }

        if stats.files_failed > 0 {
            stats.elapsed_ms = start.elapsed().as_millis();
            return Ok(stats);
        }

        let publication = self.metadata_store.get_vector_publication_state()?;
        let baseline_generation = publication.committed_generation;
        let baseline_pending_generation = publication.pending_generation;
        let registered_documents = self.metadata_store.list_documents()?;
        let mut staged_documents = Vec::with_capacity(registered_documents.len());
        let mut registered_paths = std::collections::HashSet::new();

        // Multi-root recovery (P4): the scan that triggered this rebuild may
        // cover only one previously authorized folder while the index holds
        // documents from several. Enumerate every other root present in
        // this index (derived from the parent directory of each registered
        // document outside the triggering scan) and fold those scans into
        // the same complete scan, so ONE consistent replacement generation
        // is staged and published once. A missing root or traversal failure
        // on any enumerated root is reported and aborts publication below,
        // leaving the last-good generation intact.
        let enumerated_roots: std::collections::BTreeSet<PathBuf> = registered_documents
            .iter()
            .filter(|document| !scanned_paths.contains_key(&document.path))
            .filter_map(|document| Path::new(&document.path).parent().map(Path::to_path_buf))
            .collect();
        for enumerated_root in &enumerated_roots {
            if !enumerated_root.is_dir() {
                continue;
            }
            for entry_result in WalkDir::new(enumerated_root) {
                let entry = match entry_result {
                    Ok(entry) => entry,
                    Err(error) => {
                        stats.files_failed += 1;
                        let path = error.path().map_or_else(
                            || "<unknown path>".to_string(),
                            |path| path.display().to_string(),
                        );
                        stats
                            .failures
                            .push(format!("Failed to walk {path} under {}: {error}", enumerated_root.display()));
                        continue;
                    }
                };
                let path = entry.path();
                if !entry.file_type().is_file()
                    || Self::is_ignored_dir(enumerated_root, path)
                    || !Self::is_indexable_file(path)
                {
                    continue;
                }
                match normalize_document_path(path) {
                    Ok(normalized) => {
                        scanned_paths.entry(normalized).or_insert_with(|| path.to_path_buf());
                    }
                    Err(error) => {
                        stats.files_failed += 1;
                        stats.failures.push(format!(
                            "Failed to establish document identity for {}: {error}",
                            path.display()
                        ));
                    }
                }
            }
        }

        // Every registered source must be present in this complete scan. A
        // missing or unrelated directory is a recovery failure, not evidence
        // that the document should be silently removed.
        for document in &registered_documents {
            registered_paths.insert(document.path.clone());
            let Some(source_path) = scanned_paths.get(&document.path) else {
                stats.files_failed += 1;
                stats.failures.push(format!(
                    "Registered source is outside the complete rebuild scan or unavailable: {}",
                    document.path
                ));
                continue;
            };
            match self
                .stage_source_document(source_path, &document.path, &document.id)
                .await
            {
                Ok(staged) => staged_documents.push(staged),
                Err(error) => {
                    stats.files_failed += 1;
                    stats.failures.push(format!("{}: {error}", document.path));
                }
            }
        }

        // New files discovered by the complete scan become registered only
        // after every existing document has staged successfully.
        for (path, source_path) in scanned_paths {
            if registered_paths.contains(&path) {
                continue;
            }
            let doc_id = stable_document_id(&path);
            match self
                .stage_source_document(&source_path, &path, &doc_id)
                .await
            {
                Ok(staged) => staged_documents.push(staged),
                Err(error) => {
                    stats.files_failed += 1;
                    stats
                        .failures
                        .push(format!("{}: {error}", source_path.display()));
                }
            }
        }

        if stats.files_failed > 0 {
            stats.elapsed_ms = start.elapsed().as_millis();
            return Ok(stats);
        }

        // The source files and metadata must still describe the staged space
        // before any durable metadata mutation begins.
        for staged in &staged_documents {
            let content = match fs::read_to_string(&staged.path) {
                Ok(content) => content,
                Err(error) => {
                    stats.files_failed += 1;
                    stats.failures.push(format!(
                        "failed to reread staged source {}: {error}",
                        staged.path
                    ));
                    continue;
                }
            };
            let current_hash = Self::compute_sha256(&content);
            if current_hash != staged.sha256_hash {
                stats.files_failed += 1;
                stats.failures.push(format!(
                    "source changed while staging the complete rebuild: {}",
                    staged.path
                ));
            }
        }
        let current_publication = self.metadata_store.get_vector_publication_state()?;
        let current_documents = self.metadata_store.list_documents()?;
        if current_publication.dirty != publication.dirty
            || current_publication.pending_generation != baseline_pending_generation
            || current_publication.committed_generation != baseline_generation
            || current_documents.len() != registered_documents.len()
            || current_documents
                .iter()
                .zip(&registered_documents)
                .any(|(current, baseline)| {
                    current.id != baseline.id
                        || current.path != baseline.path
                        || current.sha256_hash != baseline.sha256_hash
                })
        {
            stats.files_failed += 1;
            stats.failures.push(
                "metadata changed while staging the complete embedding rebuild; retry required"
                    .to_string(),
            );
        }
        if stats.files_failed > 0 {
            stats.elapsed_ms = start.elapsed().as_millis();
            return Ok(stats);
        }

        let identity = self
            .full_rebuild_identity()?
            .unwrap_or_else(|| self.embedder.identity().key());
        let mut staged_vector =
            TurboVecIndex::new(self.embedder.dimension(), QuantizationLevel::SQ4);
        staged_vector.set_embedding_identity(identity);
        let mut chunks_created = 0;
        for staged in &staged_documents {
            for (chunk, embedding) in staged.chunks.iter().zip(&staged.embeddings) {
                staged_vector.add(&chunk.id, embedding)?;
                chunks_created += 1;
            }
        }

        for staged in &staged_documents {
            self.metadata_store.insert_or_update_document(
                &staged.doc_id,
                &staged.path,
                &staged.sha256_hash,
                &staged.chunks,
            )?;
            self.remember_local_pending_generation()?;
        }
        if staged_documents.is_empty() {
            self.metadata_store.mark_vector_dirty()?;
            self.remember_local_pending_generation()?;
        }

        *self
            .vector_store
            .lock()
            .map_err(|_| anyhow::anyhow!("failed to replace staged vector store"))? = staged_vector;
        let previous_reason = self
            .rebuild_required
            .lock()
            .map_err(|_| anyhow::anyhow!("failed to inspect vector rebuild state"))?
            .clone();
        if let Ok(mut state) = self.rebuild_required.lock() {
            *state = None;
        }
        if let Err(error) = self.persist_at_locked(PersistPoint::None) {
            self.set_full_rebuild_identity(self.embedder.identity().key())?;
            if previous_reason.is_some() {
                if let Ok(mut state) = self.rebuild_required.lock() {
                    *state = previous_reason;
                }
            }
            return Err(error);
        }
        if let Ok(mut state) = self.full_rebuild_identity.lock() {
            *state = None;
        }

        stats.files_indexed = staged_documents.len();
        stats.chunks_created = chunks_created;
        stats.elapsed_ms = start.elapsed().as_millis();
        info!(
            "Complete embedding rebuild published: {} files ({} chunks) in {}ms",
            stats.files_indexed, stats.chunks_created, stats.elapsed_ms
        );
        Ok(stats)
    }

    async fn stage_source_document(
        &self,
        source_path: &Path,
        normalized_path: &str,
        doc_id: &str,
    ) -> Result<StagedDocument> {
        let actual_path = normalize_document_path(source_path)?;
        if actual_path != normalized_path {
            anyhow::bail!("source path identity changed from {normalized_path} to {actual_path}");
        }
        let content = fs::read_to_string(source_path)
            .with_context(|| format!("failed to read source {:?}", source_path))?;
        let chunks = self.chunk_document(doc_id, &content);
        let embeddings = if chunks.is_empty() {
            Vec::new()
        } else {
            let texts = chunks
                .iter()
                .map(|chunk| chunk.content.as_str())
                .collect::<Vec<_>>();
            self.embedder.embed_documents(&texts).await?
        };
        self.validate_embedding_batch(&embeddings, chunks.len(), "rebuild document")?;
        Ok(StagedDocument {
            doc_id: doc_id.to_string(),
            path: normalized_path.to_string(),
            sha256_hash: Self::compute_sha256(&content),
            chunks,
            embeddings,
        })
    }

    /// Semantic search across the indexed knowledge base with score threshold.
    pub async fn search(
        &self,
        query: &str,
        top_k: usize,
        min_score: f32,
    ) -> Result<Vec<SearchResult>> {
        if query.trim().is_empty() {
            return Ok(Vec::new());
        }

        let _durable_lock = self.acquire_durable_lock().await?;
        self.refresh_for_read_locked()?;

        if let Ok(state) = self.rebuild_required.lock() {
            if let Some(reason) = state.as_deref() {
                anyhow::bail!("RAG index requires rebuild: {}", reason);
            }
        }

        let index_is_empty = self
            .vector_store
            .lock()
            .map_err(|_| anyhow::anyhow!("Failed to lock vector store"))?
            .is_empty();
        if index_is_empty {
            return Ok(Vec::new());
        }

        // 1. Embed query on CPU
        let query_vec = self.embedder.embed_query(query).await?;
        self.validate_embedding_batch(std::slice::from_ref(&query_vec), 1, "query")?;

        // 2. Query TurboVec
        let hit_scores = {
            let lock = self
                .vector_store
                .lock()
                .map_err(|_| anyhow::anyhow!("Failed to lock vector store"))?;
            lock.search(&query_vec, top_k, min_score)
        };

        if hit_scores.is_empty() {
            return Ok(Vec::new());
        }

        // 3. Hydrate matching chunk metadata from SQLite
        let mut results = Vec::with_capacity(hit_scores.len());
        for (chunk_id, score) in hit_scores {
            if let Some(chunk_meta) = self.metadata_store.get_chunk(&chunk_id)? {
                results.push(SearchResult {
                    chunk_id,
                    doc_path: chunk_meta.doc_path,
                    chunk_index: chunk_meta.chunk_index,
                    start_line: chunk_meta.start_line,
                    end_line: chunk_meta.end_line,
                    score,
                    content: chunk_meta.content,
                });
            }
        }

        Ok(results)
    }

    /// Full identity key of the embedder that owns this pipeline (model,
    /// weights+tokenizer fingerprint, dimension, prefixes, pooling,
    /// normalization). Episodic readers key reuse by this value.
    pub fn embedding_identity_key(&self) -> String {
        self.embedder.identity().key()
    }

    /// Number of vectors indexed.
    pub fn vector_count(&self) -> usize {
        self.vector_store
            .lock()
            .map(|v| v.len())
            .unwrap_or_default()
    }

    /// Report embedding backend readiness without starting a managed process.
    pub async fn embedding_backend_status(&self) -> EmbeddingBackendStatus {
        self.embedder.backend_status().await
    }

    /// Stop the managed embedding backend owned by this pipeline.
    pub async fn shutdown(&self) {
        self.embedder.shutdown_async().await;
    }

    /// Request immediate termination of the managed embedding backend.
    ///
    /// This synchronous hook is used while swapping runtime owners, where the
    /// coordinator cannot hold its state mutex across an async await.
    pub fn shutdown_now(&self) {
        self.embedder.shutdown();
    }
}

#[derive(Clone, Copy)]
struct ChunkSegment<'a> {
    text: &'a str,
    line_num: usize,
    join_with_space: bool,
}

fn join_segments(segments: &[ChunkSegment<'_>]) -> String {
    let mut out = String::new();
    let mut prev_line: Option<usize> = None;
    for seg in segments {
        if let Some(prev) = prev_line {
            if seg.line_num != prev {
                out.push('\n');
            } else if seg.join_with_space && !out.is_empty() {
                out.push(' ');
            }
        }
        out.push_str(seg.text);
        prev_line = Some(seg.line_num);
    }
    out
}

/// Split a line at sentence boundaries (`. `, `? `, `! ` or punctuation followed by whitespace).
fn split_sentences(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if matches!(bytes[i], b'.' | b'?' | b'!') {
            let after_punct = i + 1;
            if let Some(next_ch) = line[after_punct..].chars().next() {
                if next_ch.is_whitespace() {
                    let piece = line[start..after_punct].trim();
                    if !piece.is_empty() {
                        out.push(piece);
                    }
                    let mut ws_end = after_punct;
                    for ch in line[after_punct..].chars() {
                        if ch.is_whitespace() {
                            ws_end += ch.len_utf8();
                        } else {
                            break;
                        }
                    }
                    start = ws_end;
                    i = ws_end;
                    continue;
                }
            }
        }
        i += 1;
    }
    if start < line.len() {
        let tail = line[start..].trim();
        if !tail.is_empty() {
            out.push(tail);
        }
    }
    if out.is_empty() && !line.trim().is_empty() {
        out.push(line.trim());
    }
    out
}

#[cfg(test)]
mod tests;
