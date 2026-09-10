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

/// Configuration for the recursive text & code chunker.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkerConfig {
    /// Maximum character length per chunk (default 1500 chars ~ 375-500 tokens).
    pub max_chunk_chars: usize,
    /// Character overlap between successive chunks (default 200 chars ~ 50 tokens).
    pub overlap_chars: usize,
}

impl Default for ChunkerConfig {
    fn default() -> Self {
        Self {
            max_chunk_chars: 1500,
            overlap_chars: 200,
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
    let mut normalized = canonical.to_string_lossy().replace('\\', "/");
    #[cfg(windows)]
    {
        normalized = normalized.to_ascii_lowercase();
    }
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

    /// Initialize a pipeline with an injected embedding provider.
    pub fn with_embedding_provider(
        vector_store_path: Option<&Path>,
        db_path: Option<&Path>,
        embedder: Arc<dyn EmbeddingProvider>,
        chunker_config: ChunkerConfig,
    ) -> Result<Self> {
        let metadata_store = if let Some(dp) = db_path {
            MetadataStore::open(dp)?
        } else {
            MetadataStore::open_in_memory()?
        };
        Self::with_metadata_store_provider(
            vector_store_path,
            metadata_store,
            embedder,
            chunker_config,
        )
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

    fn with_metadata_store_provider(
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

    /// Split a document into line-aware chunks respecting paragraphs and code boundaries.
    pub fn chunk_document(&self, doc_path: &str, content: &str) -> Vec<Chunk> {
        if content.trim().is_empty() {
            return Vec::new();
        }

        let lines: Vec<&str> = content.lines().collect();
        let mut chunks = Vec::new();

        let max_chars = self.chunker_config.max_chunk_chars;
        let overlap = self.chunker_config.overlap_chars;

        let mut current_chunk_lines: Vec<&str> = Vec::new();
        let mut current_char_count = 0;
        let mut start_line = 1;

        for (idx, line) in lines.iter().enumerate() {
            let line_num = idx + 1;
            let line_len = line.len() + 1; // including newline

            if current_char_count + line_len > max_chars && !current_chunk_lines.is_empty() {
                // Conclude current chunk
                let chunk_text = current_chunk_lines.join("\n");
                let end_line = line_num - 1;
                let chunk_idx = chunks.len();
                let chunk_id = format!("{}:c{}", doc_path, chunk_idx);
                let approx_tokens = chunk_text.split_whitespace().count() * 4 / 3;

                chunks.push(Chunk {
                    id: chunk_id,
                    chunk_index: chunk_idx,
                    content: chunk_text,
                    start_line,
                    end_line,
                    token_count: approx_tokens.max(1),
                });

                // Compute overlap rollback
                let mut overlap_chars = 0;
                let mut rollback_lines: Vec<&str> = Vec::new();

                for rev_line in current_chunk_lines.iter().rev() {
                    if overlap_chars + rev_line.len() <= overlap {
                        overlap_chars += rev_line.len() + 1;
                        rollback_lines.push(*rev_line);
                    } else {
                        break;
                    }
                }

                rollback_lines.reverse();
                start_line = end_line.saturating_sub(rollback_lines.len()) + 1;
                current_chunk_lines = rollback_lines;
                current_char_count = overlap_chars;
            }

            current_chunk_lines.push(*line);
            current_char_count += line_len;
        }

        // Add trailing chunk
        if !current_chunk_lines.is_empty() {
            let chunk_text = current_chunk_lines.join("\n");
            let end_line = lines.len();
            let chunk_idx = chunks.len();
            let chunk_id = format!("{}:c{}", doc_path, chunk_idx);
            let approx_tokens = chunk_text.split_whitespace().count() * 4 / 3;

            chunks.push(Chunk {
                id: chunk_id,
                chunk_index: chunk_idx,
                content: chunk_text,
                start_line,
                end_line,
                token_count: approx_tokens.max(1),
            });
        }

        chunks
    }

    /// Index a single file with incremental SHA-256 hash checking.
    pub async fn index_file(&self, path: &Path) -> Result<Option<usize>> {
        let _write_guard = self.write_lock.lock().await;
        let _durable_lock = self.acquire_durable_lock().await?;
        self.prepare_for_mutation_locked()?;
        self.index_file_locked(path).await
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

    /// Check if a directory entry should be ignored.
    fn is_ignored_dir(entry_path: &Path) -> bool {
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

        entry_path
            .components()
            .any(|comp| IGNORED_NAMES.contains(&comp.as_os_str().to_string_lossy().as_ref()))
    }

    /// Index all eligible files within a directory recursively.
    pub async fn index_directory(&self, dir_path: &Path) -> Result<IngestionStats> {
        if !dir_path.exists() || !dir_path.is_dir() {
            anyhow::bail!("Path {:?} is not a directory", dir_path);
        }

        info!("Starting directory indexing: {:?}", dir_path);

        let normalized_dir = normalize_document_path(dir_path)?;
        self.index_directory_entries(&normalized_dir, WalkDir::new(dir_path))
            .await
    }

    async fn index_directory_entries<I>(
        &self,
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
            return self.rebuild_embedding_space(entries).await;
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
                if Self::is_ignored_dir(path) {
                    continue;
                }
            } else if entry.file_type().is_file() {
                if Self::is_ignored_dir(path) {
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
                || Self::is_ignored_dir(path)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CpuEmbedder, DeterministicTestEmbedder, EmbedderConfig, DEFAULT_EMBEDDING_DIMENSION,
    };
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use tokio::sync::Notify;

    fn test_root(label: &str) -> PathBuf {
        static NEXT_ROOT: AtomicU64 = AtomicU64::new(1);
        let root = std::env::temp_dir().join(format!(
            "piertanova-memory-{label}-{}-{}",
            std::process::id(),
            NEXT_ROOT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    struct IdentityTestEmbedder {
        inner: DeterministicTestEmbedder,
        model_name: String,
        fail_marker: Option<String>,
    }

    impl IdentityTestEmbedder {
        fn new(model_name: &str) -> Self {
            Self {
                inner: DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
                model_name: model_name.to_string(),
                fail_marker: None,
            }
        }

        fn failing_on(mut self, marker: &str) -> Self {
            self.fail_marker = Some(marker.to_string());
            self
        }
    }

    #[async_trait::async_trait]
    impl EmbeddingProvider for IdentityTestEmbedder {
        fn dimension(&self) -> usize {
            self.inner.dimension()
        }

        fn identity(&self) -> crate::embedder::EmbeddingIdentity {
            let mut identity = self.inner.identity();
            identity.model_name = self.model_name.clone();
            identity
        }

        async fn embed_documents(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
            if self
                .fail_marker
                .as_deref()
                .is_some_and(|marker| texts.iter().any(|text| text.contains(marker)))
            {
                anyhow::bail!("injected embedding failure for staged source");
            }
            self.inner.embed_documents(texts).await
        }

        async fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
            self.inner.embed_query(text).await
        }
    }

    struct GatedIdentityTestEmbedder {
        inner: IdentityTestEmbedder,
        started: Arc<Notify>,
        release: Arc<Notify>,
        entered: AtomicBool,
    }

    #[async_trait::async_trait]
    impl EmbeddingProvider for GatedIdentityTestEmbedder {
        fn dimension(&self) -> usize {
            self.inner.dimension()
        }

        fn identity(&self) -> crate::embedder::EmbeddingIdentity {
            self.inner.identity()
        }

        async fn embed_documents(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
            if !self.entered.swap(true, Ordering::SeqCst) {
                self.started.notify_one();
                self.release.notified().await;
            }
            self.inner.embed_documents(texts).await
        }

        async fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
            self.inner.embed_query(text).await
        }
    }

    #[tokio::test]
    async fn test_rag_pipeline_end_to_end() {
        let temp_dir = test_root("end-to-end");

        let doc1 = temp_dir.join("architecture.md");
        fs::write(
            &doc1,
            "# Architecture\nPiertanova is a local AI assistant.\nIt uses TurboVec for high performance vector storage.\nVRAM recovery is sub-10ms.",
        )
        .unwrap();

        let doc2 = temp_dir.join("recipe.txt");
        fs::write(
            &doc2,
            "Recipe for chocolate cookies:\nMix flour, sugar, butter and cocoa powder.\nBake at 180C for 15 minutes.",
        )
        .unwrap();

        let embedder = DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION);
        let chunker = ChunkerConfig {
            max_chunk_chars: 200,
            overlap_chars: 30,
        };

        let pipeline = RagPipeline::new(None, None, embedder, chunker).unwrap();

        let stats = pipeline.index_directory(&temp_dir).await.unwrap();
        assert_eq!(stats.files_indexed, 2);
        assert!(stats.chunks_created >= 2);
        assert_eq!(pipeline.vector_count(), stats.chunks_created);

        // Search for architectural terms
        let hits = pipeline
            .search("Piertanova TurboVec memory architecture", 3, 0.0)
            .await
            .unwrap();
        assert!(!hits.is_empty());
        assert!(hits[0].content.contains("Piertanova"));

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn packet_b_uses_path_identity_and_replaces_empty_documents() {
        let root = test_root("identity-empty");
        let left = root.join("left.txt");
        let right = root.join("right.txt");
        fs::write(&left, "identical content for two distinct paths").unwrap();
        fs::write(&right, "identical content for two distinct paths").unwrap();

        let pipeline = RagPipeline::new(
            None,
            None,
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        let stats = pipeline.index_directory(&root).await.unwrap();
        assert_eq!(stats.files_indexed, 2);
        assert_eq!(pipeline.metadata_store.count_documents().unwrap(), 2);

        fs::write(&left, "").unwrap();
        assert_eq!(pipeline.index_file(&left).await.unwrap(), Some(0));
        assert_eq!(pipeline.metadata_store.count_chunks().unwrap(), 1);
        assert_eq!(pipeline.vector_count(), 1);
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn packet_b_wipe_forces_unchanged_content_to_reembed() {
        let root = test_root("wipe-reindex");
        let source = root.join("source.txt");
        let vectors = root.join("vectors").join("index.tvec");
        let db = root.join("db").join("piertanova.db");
        fs::write(&source, "content that must be re-embedded after cache wipe").unwrap();

        let pipeline = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        pipeline.index_directory(&root).await.unwrap();
        assert!(vectors.exists());
        assert!(pipeline.clear_cache().unwrap());
        assert!(!vectors.exists());
        assert_eq!(pipeline.vector_count(), 0);
        let stats = pipeline.index_directory(&root).await.unwrap();
        assert_eq!(stats.files_indexed, 1);
        assert!(vectors.exists());
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn packet_b_missing_or_corrupt_index_reports_rebuild_required() {
        let root = test_root("recovery");
        let source = root.join("source.txt");
        let vectors = root.join("vectors").join("index.tvec");
        let db = root.join("db").join("piertanova.db");
        fs::write(&source, "durable source content").unwrap();

        let pipeline = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        pipeline.index_directory(&root).await.unwrap();
        drop(pipeline);

        fs::remove_file(&vectors).unwrap();
        let missing = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        assert!(missing.search("durable source", 3, 0.0).await.is_err());

        fs::write(&vectors, b"corrupt").unwrap();
        let corrupt = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        assert!(corrupt.search("durable source", 3, 0.0).await.is_err());
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn partial_rescan_cannot_certify_another_folders_interrupted_update() {
        for reopen in [false, true] {
            let root = test_root("partial-dirty-recovery");
            let a = root.join("a");
            let b = root.join("b");
            fs::create_dir_all(&a).unwrap();
            fs::create_dir_all(&b).unwrap();
            let source = a.join("one.md");
            fs::write(&source, "OLD apple orchard red fruit").unwrap();
            fs::write(b.join("two.md"), "OTHER ocean blue water").unwrap();
            let db = root.join("fixture.db");
            let vectors = root.join("fixture.tvec");
            let open = || {
                RagPipeline::new(
                    Some(&vectors),
                    Some(&db),
                    DeterministicTestEmbedder::new(64),
                    ChunkerConfig::default(),
                )
                .unwrap()
            };
            let writer = open();
            writer.index_directory(&a).await.unwrap();
            writer.index_directory(&b).await.unwrap();
            let stale = open();
            fs::write(&source, "NEW spacecraft lunar rocket").unwrap();
            writer.index_file(&source).await.unwrap();
            drop(writer);
            let reader = if reopen {
                drop(stale);
                open()
            } else {
                stale
            };
            let observer = open();
            assert!(observer.search("old content", 1, 0.0).await.is_err());
            let durable_before = fs::read(&vectors).unwrap();
            let partial = reader.index_directory(&b).await.unwrap();
            assert!(partial.files_failed > 0);
            assert_eq!(fs::read(&vectors).unwrap(), durable_before);
            assert!(
                reader
                    .metadata_store
                    .get_vector_publication_state()
                    .unwrap()
                    .dirty
            );
            assert!(reader
                .search("OLD apple orchard red fruit", 10, 0.0)
                .await
                .is_err());
            assert_eq!(reader.index_directory(&root).await.unwrap().files_failed, 0);
            let hits = reader
                .search("NEW spacecraft lunar rocket", 10, 0.9)
                .await
                .unwrap();
            assert!(hits
                .iter()
                .any(|hit| hit.content == "NEW spacecraft lunar rocket"));
            assert!(
                !reader
                    .metadata_store
                    .get_vector_publication_state()
                    .unwrap()
                    .dirty
            );
            assert_eq!(observer.index_directory(&b).await.unwrap().files_failed, 0);
            drop(observer);
            drop(reader);
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[tokio::test]
    async fn r05_interrupted_publication_requires_rebuild_and_recovers() {
        let root = test_root("publication-recovery");
        let source = root.join("source.txt");
        let vectors = root.join("vectors").join("index.tvec");
        let db = root.join("db").join("metadata.db");
        fs::write(&source, "initial durable content").unwrap();

        let pipeline = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        pipeline.index_directory(&root).await.unwrap();
        assert!(
            !pipeline
                .metadata_store
                .get_vector_publication_state()
                .unwrap()
                .dirty
        );

        // A metadata commit without the matching vector publication must not
        // hydrate the old vector file after the owner is reopened.
        fs::write(&source, "metadata is newer than the vector artifact").unwrap();
        pipeline.index_file(&source).await.unwrap();
        let dirty = pipeline
            .metadata_store
            .get_vector_publication_state()
            .unwrap();
        assert!(dirty.dirty);
        assert!(dirty.pending_generation.is_some());
        drop(pipeline);

        let reopened = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        assert!(reopened.search("metadata is newer", 3, 0.0).await.is_err());
        reopened.index_directory(&root).await.unwrap();
        assert!(
            !reopened
                .metadata_store
                .get_vector_publication_state()
                .unwrap()
                .dirty
        );

        // Failure before replacement leaves the previous durable artifact
        // intact while the dirty marker still forces recovery on reopen.
        let previous_artifact = fs::read(&vectors).unwrap();
        fs::write(&source, "before replacement interruption").unwrap();
        reopened.index_file(&source).await.unwrap();
        assert!(reopened
            .persist_with_interruption(PersistPoint::BeforeVectorReplace)
            .is_err());
        assert_eq!(fs::read(&vectors).unwrap(), previous_artifact);
        drop(reopened);

        let before_recovery = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        assert!(before_recovery
            .search("before replacement", 3, 0.0)
            .await
            .is_err());
        before_recovery.index_directory(&root).await.unwrap();

        // Failure after atomic replacement but before the final SQLite marker
        // is also recoverable and is never treated as a clean generation.
        fs::write(&source, "after replacement interruption").unwrap();
        before_recovery.index_file(&source).await.unwrap();
        assert!(before_recovery
            .persist_with_interruption(PersistPoint::AfterVectorReplace)
            .is_err());
        drop(before_recovery);

        let final_owner = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        assert!(final_owner
            .search("after replacement", 3, 0.0)
            .await
            .is_err());
        final_owner.index_directory(&root).await.unwrap();
        let results = final_owner
            .search("after replacement", 3, 0.0)
            .await
            .unwrap();
        assert!(!results.is_empty());
        assert!(
            !final_owner
                .metadata_store
                .get_vector_publication_state()
                .unwrap()
                .dirty
        );

        // A cache wipe is a durable invalidation boundary too: a fresh owner
        // must rebuild rather than silently treating the missing artifact as
        // an empty, clean index.
        assert!(final_owner.clear_cache().unwrap());
        assert!(
            final_owner
                .metadata_store
                .get_vector_publication_state()
                .unwrap()
                .dirty
        );
        drop(final_owner);

        let wiped_owner = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        assert!(wiped_owner
            .search("after replacement", 3, 0.0)
            .await
            .is_err());
        wiped_owner.index_directory(&root).await.unwrap();
        assert!(
            !wiped_owner
                .metadata_store
                .get_vector_publication_state()
                .unwrap()
                .dirty
        );

        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn packet_b_rescan_removes_deleted_sources() {
        let root = test_root("deleted-source");
        let source = root.join("source.md");
        fs::write(&source, "source to delete").unwrap();
        let pipeline = RagPipeline::new(
            None,
            None,
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        pipeline.index_directory(&root).await.unwrap();
        fs::remove_file(&source).unwrap();
        let stats = pipeline.index_directory(&root).await.unwrap();
        assert_eq!(stats.files_removed, 1);
        assert_eq!(pipeline.metadata_store.count_documents().unwrap(), 0);
        assert_eq!(pipeline.vector_count(), 0);
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn r01_literal_rescan_preserves_sibling_after_reopen() {
        let root = test_root("literal-rescan");
        let folder_a = root.join("data_a");
        let folder_x = root.join("dataXa");
        let source_a = folder_a.join("alpha.txt");
        let source_x = folder_x.join("beta.txt");
        let vectors = root.join("state").join("index.tvec");
        let db = root.join("state").join("metadata.db");
        fs::create_dir_all(&folder_a).unwrap();
        fs::create_dir_all(&folder_x).unwrap();
        fs::write(&source_a, "alpha source").unwrap();
        fs::write(&source_x, "beta sibling source").unwrap();
        let normalized_source_a = normalize_document_path(&source_a).unwrap();
        let normalized_source_x = normalize_document_path(&source_x).unwrap();

        let first = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        first.index_directory(&folder_a).await.unwrap();
        first.index_directory(&folder_x).await.unwrap();
        drop(first);

        fs::remove_file(&source_a).unwrap();
        let reopened = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        let stats = reopened.index_directory(&folder_a).await.unwrap();
        assert_eq!(stats.files_removed, 1);
        assert!(reopened
            .metadata_store
            .get_document(&normalized_source_x)
            .unwrap()
            .is_some());

        let results = reopened
            .search("beta sibling source", 5, -1.0)
            .await
            .unwrap();
        assert!(results
            .iter()
            .any(|result| result.doc_path == normalized_source_x));
        assert!(!results
            .iter()
            .any(|result| result.doc_path == normalized_source_a));
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn r01_traversal_error_preserves_uncertain_records() {
        let root = test_root("traversal-error");
        let source = root.join("source.txt");
        fs::write(&source, "source that must remain on uncertain rescan").unwrap();
        let normalized_source = normalize_document_path(&source).unwrap();
        let pipeline = RagPipeline::new(
            None,
            None,
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        pipeline.index_directory(&root).await.unwrap();
        fs::remove_file(&source).unwrap();

        let missing = root.join("missing-subtree");
        let traversal_error = WalkDir::new(&missing)
            .into_iter()
            .next()
            .expect("missing root produces a traversal result")
            .expect_err("missing root produces a traversal error");
        let entries = WalkDir::new(&root)
            .into_iter()
            .chain(std::iter::once(Err(traversal_error)));
        let stats = pipeline
            .index_directory_entries(&normalize_document_path(&root).unwrap(), entries)
            .await
            .unwrap();

        assert_eq!(stats.files_removed, 0);
        assert_eq!(stats.files_failed, 1);
        assert!(stats
            .failures
            .iter()
            .any(|failure| failure.contains("Failed to walk")));
        assert!(pipeline
            .metadata_store
            .get_document(&normalized_source)
            .unwrap()
            .is_some());
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn packet_d_embedding_identity_requires_rebuild() {
        let root = test_root("embedding-identity");
        let source = root.join("source.md");
        let vectors = root.join("vectors").join("index.tvec");
        let db = root.join("db").join("piertanova.db");
        fs::write(&source, "embedding identity must be stable").unwrap();

        let first = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        first.index_directory(&root).await.unwrap();
        drop(first);

        let config = EmbedderConfig {
            endpoint_url: "http://127.0.0.1:8082/v1/embeddings".to_string(),
            model_name: "different-model".to_string(),
            ..Default::default()
        };
        let second = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            CpuEmbedder::new(config),
            ChunkerConfig::default(),
        )
        .unwrap();
        let error = second.search("stable", 3, 0.0).await.unwrap_err();
        assert!(error.to_string().contains("embedding identity"));
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn r07_identity_rebuild_requires_complete_coverage_and_preserves_old_index() {
        let root = test_root("complete-rebuild");
        let folder_a = root.join("a");
        let folder_b = root.join("b");
        let unrelated = root.join("unrelated");
        let source_a = folder_a.join("a.txt");
        let source_b = folder_b.join("b.txt");
        let vectors = root.join("state").join("index.tvec");
        let db = root.join("state").join("metadata.db");
        fs::create_dir_all(&folder_a).unwrap();
        fs::create_dir_all(&folder_b).unwrap();
        fs::create_dir_all(&unrelated).unwrap();
        fs::write(&source_a, "alpha rebuild source").unwrap();
        fs::write(&source_b, "beta rebuild source").unwrap();

        let initial = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            IdentityTestEmbedder::new("space-one"),
            ChunkerConfig::default(),
        )
        .unwrap();
        initial.index_directory(&root).await.unwrap();
        let old_artifact = fs::read(&vectors).unwrap();
        drop(initial);

        let partial = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            IdentityTestEmbedder::new("space-two"),
            ChunkerConfig::default(),
        )
        .unwrap();
        let partial_stats = partial.index_directory(&folder_a).await.unwrap();
        assert!(partial_stats.files_failed > 0);
        assert_eq!(fs::read(&vectors).unwrap(), old_artifact);
        assert!(partial.search("alpha rebuild", 3, 0.0).await.is_err());

        let unrelated_stats = partial.index_directory(&unrelated).await.unwrap();
        assert!(unrelated_stats.files_failed > 0);
        assert_eq!(fs::read(&vectors).unwrap(), old_artifact);

        fs::remove_file(&source_b).unwrap();
        let missing_stats = partial.index_directory(&root).await.unwrap();
        assert!(missing_stats.files_failed > 0);
        assert_eq!(fs::read(&vectors).unwrap(), old_artifact);
        fs::write(&source_b, "beta rebuild source").unwrap();

        let failing = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            IdentityTestEmbedder::new("space-two").failing_on("beta rebuild"),
            ChunkerConfig::default(),
        )
        .unwrap();
        let failed_embedding = failing.index_directory(&root).await.unwrap();
        assert!(failed_embedding.files_failed > 0);
        assert_eq!(fs::read(&vectors).unwrap(), old_artifact);

        let rebuilt = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            IdentityTestEmbedder::new("space-two"),
            ChunkerConfig::default(),
        )
        .unwrap();
        let stats = rebuilt.index_directory(&root).await.unwrap();
        assert_eq!(stats.files_failed, 0);
        assert_eq!(stats.files_indexed, 2);
        assert_ne!(fs::read(&vectors).unwrap(), old_artifact);
        let loaded = TurboVecIndex::load_from_disk(&vectors).unwrap();
        assert!(loaded
            .embedding_identity()
            .is_some_and(|identity| identity.contains("space-two")));
        drop(rebuilt);

        let reopened = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            IdentityTestEmbedder::new("space-two"),
            ChunkerConfig::default(),
        )
        .unwrap();
        assert!(!reopened
            .search("alpha rebuild", 3, 0.0)
            .await
            .unwrap()
            .is_empty());
        assert!(!reopened
            .search("beta rebuild", 3, 0.0)
            .await
            .unwrap()
            .is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn r07_concurrent_metadata_change_aborts_staged_rebuild() {
        let root = test_root("rebuild-concurrent-change");
        let source_a = root.join("a.txt");
        let source_b = root.join("b.txt");
        let vectors = root.join("state").join("index.tvec");
        let db = root.join("state").join("metadata.db");
        fs::write(&source_a, "alpha concurrent source").unwrap();
        fs::write(&source_b, "beta concurrent source").unwrap();

        let initial = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            IdentityTestEmbedder::new("space-one"),
            ChunkerConfig::default(),
        )
        .unwrap();
        initial.index_directory(&root).await.unwrap();
        let old_artifact = fs::read(&vectors).unwrap();
        drop(initial);

        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let rebuilding = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            GatedIdentityTestEmbedder {
                inner: IdentityTestEmbedder::new("space-two"),
                started: started.clone(),
                release: release.clone(),
                entered: AtomicBool::new(false),
            },
            ChunkerConfig::default(),
        )
        .unwrap();
        let rebuilding_task = {
            let pipeline = rebuilding.clone();
            let root = root.clone();
            tokio::spawn(async move { pipeline.index_directory(&root).await.unwrap() })
        };
        started.notified().await;

        let external = MetadataStore::open(&db).unwrap();
        let normalized_b = normalize_document_path(&source_b).unwrap();
        external
            .insert_or_update_document(
                &stable_document_id(&normalized_b),
                &normalized_b,
                &RagPipeline::compute_sha256("external metadata change"),
                &[],
            )
            .unwrap();
        release.notify_one();

        let stats = rebuilding_task.await.unwrap();
        assert!(stats.files_failed > 0);
        assert_eq!(fs::read(&vectors).unwrap(), old_artifact);
        assert!(rebuilding.search("alpha concurrent", 3, 0.0).await.is_err());
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn r07_rejects_invalid_injected_embedding_at_pipeline_boundary() {
        let root = test_root("invalid-rebuild-embedding");
        let source = root.join("source.txt");
        fs::write(&source, "invalid embedding source").unwrap();
        let vectors = root.join("state").join("index.tvec");
        let db = root.join("state").join("metadata.db");

        let valid = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            IdentityTestEmbedder::new("space-one"),
            ChunkerConfig::default(),
        )
        .unwrap();
        valid.index_directory(&root).await.unwrap();
        let old_artifact = fs::read(&vectors).unwrap();
        drop(valid);

        struct InvalidProvider;
        #[async_trait::async_trait]
        impl EmbeddingProvider for InvalidProvider {
            fn dimension(&self) -> usize {
                DEFAULT_EMBEDDING_DIMENSION
            }

            fn identity(&self) -> crate::embedder::EmbeddingIdentity {
                let mut identity =
                    DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION).identity();
                identity.model_name = "space-two".to_string();
                identity
            }

            async fn embed_documents(&self, _texts: &[&str]) -> Result<Vec<Vec<f32>>> {
                Ok(vec![vec![f32::NAN; DEFAULT_EMBEDDING_DIMENSION]])
            }

            async fn embed_query(&self, _text: &str) -> Result<Vec<f32>> {
                Ok(vec![f32::NAN; DEFAULT_EMBEDDING_DIMENSION])
            }
        }

        let invalid = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            InvalidProvider,
            ChunkerConfig::default(),
        )
        .unwrap();
        let stats = invalid.index_directory(&root).await.unwrap();
        assert!(stats.files_failed > 0);
        assert_eq!(fs::read(&vectors).unwrap(), old_artifact);
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn r06_independent_owners_refresh_before_mutating() {
        let root = test_root("independent-owners");
        let source_a = root.join("a.txt");
        let source_b = root.join("b.txt");
        let vectors = root.join("state").join("index.tvec");
        let db = root.join("state").join("metadata.db");
        fs::write(&source_a, "alpha owner content").unwrap();
        fs::write(&source_b, "beta owner content").unwrap();

        // The deterministic provider is deliberately test-only; no configured
        // model or executable path is consulted by this isolated fixture.
        let first = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        let second = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();

        first.index_file(&source_a).await.unwrap();
        let stale_persist = second.persist().unwrap_err();
        assert!(stale_persist.to_string().contains("requires rebuild"));
        first.persist().unwrap();

        let stale_reader_results = second.search("alpha owner", 5, -1.0).await.unwrap();
        assert!(stale_reader_results
            .iter()
            .any(|result| result.doc_path == normalize_document_path(&source_a).unwrap()));

        // `second` was opened before A published. Its mutation must refresh A
        // under the cross-process lock instead of overwriting A's vectors.
        second.index_file(&source_b).await.unwrap();
        second.persist().unwrap();
        assert_eq!(second.metadata_store.count_documents().unwrap(), 2);

        let reopened = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        assert!(reopened
            .search("alpha owner", 5, -1.0)
            .await
            .unwrap()
            .iter()
            .any(|result| result.doc_path == normalize_document_path(&source_a).unwrap()));
        assert!(reopened
            .search("beta owner", 5, -1.0)
            .await
            .unwrap()
            .iter()
            .any(|result| result.doc_path == normalize_document_path(&source_b).unwrap()));
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn r06_competing_directory_owners_serialize_full_publication() {
        let root = test_root("competing-owners");
        let folder_a = root.join("folder-a");
        let folder_b = root.join("folder-b");
        let vectors = root.join("state").join("index.tvec");
        let db = root.join("state").join("metadata.db");
        fs::create_dir_all(&folder_a).unwrap();
        fs::create_dir_all(&folder_b).unwrap();
        fs::write(folder_a.join("a.txt"), "concurrent alpha content").unwrap();
        fs::write(folder_b.join("b.txt"), "concurrent beta content").unwrap();

        let first = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        let second = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();

        let (first_result, second_result) = tokio::join!(
            first.index_directory(&folder_a),
            second.index_directory(&folder_b)
        );
        first_result.unwrap();
        second_result.unwrap();

        let reopened = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        assert_eq!(reopened.metadata_store.count_documents().unwrap(), 2);
        assert_eq!(reopened.vector_count(), 2);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn r06_process_lock_timeout_is_retryable_and_process_exit_releases() {
        let root = test_root("process-lock");
        let lock_path = root.join("state").join("index.tvec.lock");
        let ready_path = root.join("ready");
        let release_path = root.join("release");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "retriever::tests::r06_lock_child_holds_until_process_exit",
                "--nocapture",
            ])
            .env("PIERTANOVA_R06_CHILD_LOCK", &lock_path)
            .env("PIERTANOVA_R06_CHILD_READY", &ready_path)
            .env("PIERTANOVA_R06_CHILD_RELEASE", &release_path)
            .spawn()
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready_path.exists() && Instant::now() < deadline {
            thread::yield_now();
        }
        assert!(
            ready_path.exists(),
            "child process did not acquire RAG lock"
        );

        let timeout_error =
            match DurableFileLock::acquire_with_timeout(&lock_path, Duration::from_millis(75)) {
                Ok(_) => panic!("a competing RAG writer unexpectedly acquired the lock"),
                Err(error) => error,
            };
        assert!(timeout_error.to_string().contains("retryable"));

        fs::write(&release_path, b"exit").unwrap();
        assert!(child.wait().unwrap().success());
        let recovered = DurableFileLock::acquire_with_timeout(&lock_path, Duration::from_secs(1));
        assert!(recovered.is_ok(), "OS-released RAG lock did not recover");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn r06_private_subprocess_harness_preserves_shared_root_updates() {
        let runtime = tokio::runtime::Runtime::new().unwrap();

        let sequential_root = test_root("subprocess-sequential");
        fs::write(sequential_root.join("a.txt"), "subprocess alpha content").unwrap();
        fs::write(sequential_root.join("b.txt"), "subprocess beta content").unwrap();
        assert!(spawn_r06_pipeline_child(&sequential_root, "a")
            .wait()
            .unwrap()
            .success());
        assert!(spawn_r06_pipeline_child(&sequential_root, "b")
            .wait()
            .unwrap()
            .success());
        let sequential = RagPipeline::new(
            Some(&sequential_root.join("state").join("index.tvec")),
            Some(&sequential_root.join("state").join("metadata.db")),
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        assert_eq!(sequential.metadata_store.count_documents().unwrap(), 2);

        let competing_root = test_root("subprocess-competing");
        fs::write(competing_root.join("a.txt"), "competing alpha content").unwrap();
        fs::write(competing_root.join("b.txt"), "competing beta content").unwrap();
        let mut child_a = spawn_r06_pipeline_child(&competing_root, "a");
        let mut child_b = spawn_r06_pipeline_child(&competing_root, "b");
        assert!(child_a.wait().unwrap().success());
        assert!(child_b.wait().unwrap().success());
        let competing = RagPipeline::new(
            Some(&competing_root.join("state").join("index.tvec")),
            Some(&competing_root.join("state").join("metadata.db")),
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        assert_eq!(competing.metadata_store.count_documents().unwrap(), 2);
        assert_eq!(competing.vector_count(), 2);

        let interrupted_root = test_root("subprocess-interrupted");
        let interrupted_source = interrupted_root.join("source.txt");
        fs::write(&interrupted_source, "interrupted subprocess content").unwrap();
        assert!(spawn_r06_pipeline_child(&interrupted_root, "interrupt")
            .wait()
            .unwrap()
            .success());
        let interrupted = RagPipeline::new(
            Some(&interrupted_root.join("state").join("index.tvec")),
            Some(&interrupted_root.join("state").join("metadata.db")),
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        assert!(runtime
            .block_on(interrupted.search("interrupted subprocess", 3, 0.0))
            .is_err());
        runtime
            .block_on(interrupted.index_directory(&interrupted_root))
            .unwrap();
        assert!(!runtime
            .block_on(interrupted.search("interrupted subprocess", 3, 0.0))
            .unwrap()
            .is_empty());

        let _ = fs::remove_dir_all(sequential_root);
        let _ = fs::remove_dir_all(competing_root);
        let _ = fs::remove_dir_all(interrupted_root);
    }

    fn spawn_r06_pipeline_child(root: &Path, role: &str) -> std::process::Child {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "retriever::tests::r06_pipeline_child_updates_shared_root",
                "--nocapture",
            ])
            .env("PIERTANOVA_R06_PIPELINE_ROOT", root)
            .env("PIERTANOVA_R06_PIPELINE_ROLE", role)
            .spawn()
            .unwrap()
    }

    #[test]
    fn r06_pipeline_child_updates_shared_root() {
        let Ok(root) = std::env::var("PIERTANOVA_R06_PIPELINE_ROOT") else {
            return;
        };
        let role = std::env::var("PIERTANOVA_R06_PIPELINE_ROLE").unwrap();
        let root = PathBuf::from(root);
        let source = root.join(match role.as_str() {
            "b" => "b.txt",
            "interrupt" => "source.txt",
            _ => "a.txt",
        });
        let vectors = root.join("state").join("index.tvec");
        let db = root.join("state").join("metadata.db");
        let pipeline = RagPipeline::new(
            Some(&vectors),
            Some(&db),
            DeterministicTestEmbedder::new(DEFAULT_EMBEDDING_DIMENSION),
            ChunkerConfig::default(),
        )
        .unwrap();
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(pipeline.index_file(&source))
            .unwrap();
        if role == "interrupt" {
            std::process::exit(0);
        }
        pipeline.persist().unwrap();
    }

    #[test]
    fn r06_lock_child_holds_until_process_exit() {
        let Ok(lock_path) = std::env::var("PIERTANOVA_R06_CHILD_LOCK") else {
            return;
        };
        let ready_path = PathBuf::from(std::env::var("PIERTANOVA_R06_CHILD_READY").unwrap());
        let release_path = PathBuf::from(std::env::var("PIERTANOVA_R06_CHILD_RELEASE").unwrap());
        let _lock = DurableFileLock::acquire(Path::new(&lock_path)).unwrap();
        fs::write(ready_path, b"ready").unwrap();
        while !release_path.exists() {
            thread::yield_now();
        }
        // Deliberately bypass Drop so the operating system, rather than the
        // test helper, proves that a dead writer cannot strand the lock.
        std::process::exit(0);
    }
}
