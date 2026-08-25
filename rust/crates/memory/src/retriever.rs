use crate::embedder::CpuEmbedder;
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
    embedder: CpuEmbedder,
    chunker_config: ChunkerConfig,
    vector_path: Option<PathBuf>,
}

impl RagPipeline {
    /// Initialize a new RAG pipeline with persistent or in-memory stores.
    pub fn new(
        vector_store_path: Option<&Path>,
        db_path: Option<&Path>,
        embedder: CpuEmbedder,
        chunker_config: ChunkerConfig,
    ) -> Result<Self> {
        let dimension = embedder.dimension();

        let vector_store = if let Some(vp) = vector_store_path {
            if vp.exists() {
                match TurboVecIndex::load_from_disk(vp) {
                    Ok(idx) => {
                        info!(
                            "Loaded existing TurboVec index ({} vectors) from {:?}",
                            idx.len(),
                            vp
                        );
                        idx
                    }
                    Err(e) => {
                        warn!(
                            "Failed to load TurboVec index from {:?}: {}. Creating new index.",
                            vp, e
                        );
                        TurboVecIndex::new(dimension, QuantizationLevel::SQ4)
                    }
                }
            } else {
                TurboVecIndex::new(dimension, QuantizationLevel::SQ4)
            }
        } else {
            TurboVecIndex::new(dimension, QuantizationLevel::SQ4)
        };

        let metadata_store = if let Some(dp) = db_path {
            MetadataStore::open(dp)?
        } else {
            MetadataStore::open_in_memory()?
        };

        Ok(Self {
            vector_store: Arc::new(Mutex::new(vector_store)),
            metadata_store,
            embedder,
            chunker_config,
            vector_path: vector_store_path.map(|p| p.to_path_buf()),
        })
    }

    /// Save the current vector index to disk if a path is configured.
    pub fn persist(&self) -> Result<()> {
        if let Some(ref path) = self.vector_path {
            let lock = self
                .vector_store
                .lock()
                .map_err(|_| anyhow::anyhow!("Failed to lock vector store for persist"))?;
            lock.save_to_disk(path)?;
            debug!("TurboVec index persisted to {:?}", path);
        }
        Ok(())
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
        if !path.exists() || !path.is_file() {
            anyhow::bail!("Path {:?} is not a readable file", path);
        }

        let content = fs::read_to_string(path)
            .with_context(|| format!("Failed to read text from {:?}", path))?;

        let doc_path_str = path.to_string_lossy().to_string();
        let sha256_hash = Self::compute_sha256(&content);

        // Check if file is unchanged
        if let Some(existing_hash) = self.metadata_store.get_document_hash(&doc_path_str)? {
            if existing_hash == sha256_hash {
                debug!("Skipping unchanged file: {}", doc_path_str);
                return Ok(None);
            }
        }

        info!("Indexing file: {}", doc_path_str);

        // Chunk document
        let chunks = self.chunk_document(&doc_path_str, &content);
        if chunks.is_empty() {
            return Ok(Some(0));
        }

        // Generate CPU embeddings in batch
        let texts: Vec<&str> = chunks.iter().map(|c| c.content.as_str()).collect();
        let embeddings = self.embedder.embed_batch(&texts).await?;

        // Update vector store
        {
            let mut lock = self
                .vector_store
                .lock()
                .map_err(|_| anyhow::anyhow!("Failed to lock vector store"))?;

            // Remove any old chunks for this document
            let prefix = format!("{}:", doc_path_str);
            lock.remove_where(|id| id.starts_with(&prefix));

            // Add new embeddings
            for (chunk, emb) in chunks.iter().zip(embeddings) {
                lock.add(&chunk.id, &emb)?;
            }
        }

        // Update metadata store
        let doc_id = format!("doc_{}", &sha256_hash[..12]);
        self.metadata_store.insert_or_update_document(
            &doc_id,
            &doc_path_str,
            &sha256_hash,
            &chunks,
        )?;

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
        let start = Instant::now();
        let mut stats = IngestionStats::default();

        if !dir_path.exists() || !dir_path.is_dir() {
            anyhow::bail!("Path {:?} is not a directory", dir_path);
        }

        info!("Starting directory indexing: {:?}", dir_path);

        for entry in WalkDir::new(dir_path).into_iter().filter_map(|e| e.ok()) {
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
                        }
                    }
                }
            }
        }

        self.persist()?;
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

        // 1. Embed query on CPU
        let query_vec = self.embedder.embed(query).await?;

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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_rag_pipeline_end_to_end() {
        let temp_dir = std::env::temp_dir().join("piertanova_rag_pipeline_test");
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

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

        let embedder = CpuEmbedder::default_cpu();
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
}
