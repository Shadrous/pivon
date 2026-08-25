use crate::Tool;
use async_trait::async_trait;
use piertanova_memory::{ChunkerConfig, CpuEmbedder, RagPipeline};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Default paths for RAG vector index and metadata database.
pub fn default_rag_pipeline() -> Arc<RagPipeline> {
    let base_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let vector_path = base_dir.join("data").join("vectors").join("index.tvec");
    let db_path = base_dir.join("data").join("db").join("piertanova.db");

    let embedder = CpuEmbedder::default_cpu();
    let chunker = ChunkerConfig::default();

    Arc::new(
        RagPipeline::new(Some(&vector_path), Some(&db_path), embedder, chunker).unwrap_or_else(
            |_| {
                RagPipeline::new(
                    None,
                    None,
                    CpuEmbedder::default_cpu(),
                    ChunkerConfig::default(),
                )
                .expect("Failed to initialize fallback in-memory RagPipeline")
            },
        ),
    )
}

/// Tool for querying the local RAG vector knowledge base.
pub struct RagSearchTool {
    pipeline: Arc<RagPipeline>,
}

impl Default for RagSearchTool {
    fn default() -> Self {
        Self::new(default_rag_pipeline())
    }
}

impl RagSearchTool {
    pub fn new(pipeline: Arc<RagPipeline>) -> Self {
        Self { pipeline }
    }
}

#[async_trait]
impl Tool for RagSearchTool {
    fn name(&self) -> &str {
        "rag_search"
    }

    fn description(&self) -> &str {
        "Search indexed project knowledge base, codebase, and documentation using semantic vector similarity."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Natural language or keyword search query."
                },
                "top_k": {
                    "type": "integer",
                    "description": "Maximum number of matched snippets to return (default: 5)."
                },
                "min_score": {
                    "type": "number",
                    "description": "Minimum similarity score between 0.0 and 1.0 (default: 0.15)."
                }
            },
            "required": ["query"]
        })
    }

    fn is_mutating(&self) -> bool {
        false
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<String> {
        let query = args["query"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Missing 'query' parameter"))?;

        let top_k = args["top_k"].as_u64().unwrap_or(5) as usize;
        let min_score = args["min_score"].as_f64().unwrap_or(0.15) as f32;

        let results = self.pipeline.search(query, top_k, min_score).await?;

        if results.is_empty() {
            return Ok(format!(
                "No relevant indexed documents found for query: '{}'",
                query
            ));
        }

        let mut output = format!(
            "Found {} relevant snippet(s) for query: '{}'\n\n",
            results.len(),
            query
        );

        for (i, res) in results.iter().enumerate() {
            output.push_str(&format!(
                "--- [Result #{}] {} (Lines {}-{}, Score: {:.2}) ---\n{}\n\n",
                i + 1,
                res.doc_path,
                res.start_line,
                res.end_line,
                res.score,
                res.content
            ));
        }

        Ok(output.trim_end().to_string())
    }
}

/// Tool to index a workspace or folder into the local RAG knowledge base.
pub struct IndexFolderTool {
    pipeline: Arc<RagPipeline>,
}

impl Default for IndexFolderTool {
    fn default() -> Self {
        Self::new(default_rag_pipeline())
    }
}

impl IndexFolderTool {
    pub fn new(pipeline: Arc<RagPipeline>) -> Self {
        Self { pipeline }
    }
}

#[async_trait]
impl Tool for IndexFolderTool {
    fn name(&self) -> &str {
        "index_folder"
    }

    fn description(&self) -> &str {
        "Index a directory into the local RAG knowledge base. Automatically chunks text/code files and extracts CPU embeddings."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to the directory to index."
                }
            },
            "required": ["path"]
        })
    }

    fn is_mutating(&self) -> bool {
        true
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<String> {
        let path_str = args["path"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Missing 'path' parameter"))?;

        let path = Path::new(path_str);
        if !path.exists() {
            anyhow::bail!("Path does not exist: {}", path_str);
        }

        let stats = self.pipeline.index_directory(path).await?;

        Ok(format!(
            "Successfully indexed '{}': {} file(s) indexed ({} chunks created), {} file(s) unchanged/skipped in {}ms. Total active vectors: {}.",
            path_str,
            stats.files_indexed,
            stats.chunks_created,
            stats.files_skipped,
            stats.elapsed_ms,
            self.pipeline.vector_count()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[tokio::test]
    async fn test_rag_tools_execution() {
        let temp_dir = std::env::temp_dir().join("piertanova_rag_tools_test");
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        let code_file = temp_dir.join("engine.rs");
        fs::write(
            &code_file,
            "pub struct InferenceEngine;\nimpl InferenceEngine {\n    pub fn run(&self) {}\n}\n",
        )
        .unwrap();

        let embedder = CpuEmbedder::default_cpu();
        let pipeline =
            Arc::new(RagPipeline::new(None, None, embedder, ChunkerConfig::default()).unwrap());

        let index_tool = IndexFolderTool::new(pipeline.clone());
        let search_tool = RagSearchTool::new(pipeline.clone());

        // 1. Run index tool
        let index_res = index_tool
            .execute(json!({ "path": temp_dir.to_str().unwrap() }))
            .await
            .unwrap();
        assert!(index_res.contains("Successfully indexed"));
        assert!(index_res.contains("1 file(s) indexed"));

        // 2. Run search tool
        let search_res = search_tool
            .execute(json!({ "query": "InferenceEngine struct run", "top_k": 3 }))
            .await
            .unwrap();
        assert!(search_res.contains("InferenceEngine"));

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
