use crate::embedder::{EmbeddingBackendStatus, EmbeddingProvider};
use crate::metadata::{Chunk, MetadataStore};
use crate::vector_store::{QuantizationLevel, TurboVecIndex};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tracing::{debug, info, warn};
use walkdir::WalkDir;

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
    write_lock: Arc<tokio::sync::Mutex<()>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PersistPoint {
    None,
    BeforeVectorReplace,
    AfterVectorReplace,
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
        if publication_state.dirty {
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
                        }
                        idx
                    }
                    Ok(idx) => {
                        rebuild_reason = Some(format!(
                            "vector dimension {} does not match embedder dimension {}",
                            idx.dimension(),
                            dimension
                        ));
                        TurboVecIndex::new(dimension, QuantizationLevel::SQ4)
                    }
                    Err(e) => {
                        warn!("TurboVec index at {:?} requires rebuild: {}", vp, e);
                        rebuild_reason = Some(format!("vector index is corrupt: {e}"));
                        TurboVecIndex::new(dimension, QuantizationLevel::SQ4)
                    }
                }
            } else {
                if metadata_store.count_documents()? > 0 {
                    rebuild_reason = Some("vector index is missing".to_string());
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
            write_lock: Arc::new(tokio::sync::Mutex::new(())),
        })
    }

    /// Save the current vector index to disk if a path is configured.
    pub fn persist(&self) -> Result<()> {
        self.persist_at(PersistPoint::None)
    }

    fn persist_at(&self, interruption: PersistPoint) -> Result<()> {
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
            return Ok(());
        }
        let generation = publication
            .pending_generation
            .unwrap_or(publication.committed_generation.saturating_add(1));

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
        debug!("TurboVec index persisted to {:?}", path);
        Ok(())
    }

    #[cfg(test)]
    fn persist_with_interruption(&self, point: PersistPoint) -> Result<()> {
        self.persist_at(point)
    }

    /// Clear the active index and its exact owned durable file.
    pub fn clear_cache(&self) -> Result<bool> {
        if self.vector_path.is_some() {
            self.metadata_store.mark_vector_dirty()?;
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

        // Update SQLite transactionally. The vector replacement follows this
        // commit; a failed vector write leaves an explicit rebuild-required state.
        self.metadata_store.insert_or_update_document(
            &doc_id,
            &doc_path_str,
            &sha256_hash,
            &chunks,
        )?;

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
        let start = Instant::now();
        let mut stats = IngestionStats::default();
        let mut seen_paths = std::collections::HashSet::new();
        let mut traversal_failed = false;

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
                    match self.index_file(path).await {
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
            if let Err(error) = self.persist() {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CpuEmbedder, DeterministicTestEmbedder, EmbedderConfig, DEFAULT_EMBEDDING_DIMENSION,
    };
    use std::sync::atomic::{AtomicU64, Ordering};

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
        assert_eq!(pipeline.clear_cache().unwrap(), true);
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

        let mut config = EmbedderConfig::default();
        config.endpoint_url = "http://127.0.0.1:8082/v1/embeddings".to_string();
        config.model_name = "different-model".to_string();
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
}
