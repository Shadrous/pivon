use crate::Tool;
use async_trait::async_trait;
use piertanova_memory::{ChunkerConfig, CpuEmbedder, MetadataStore, RagPipeline};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

/// Schema-only construction deliberately has no implicit storage owner.
pub fn default_rag_pipeline() -> anyhow::Result<Arc<RagPipeline>> {
    anyhow::bail!("RAG storage is not configured for this runtime")
}

/// Build a persistent RAG pipeline using paths resolved by the Rust API.
pub fn rag_pipeline_for_paths(
    vector_path: &Path,
    db_path: &Path,
) -> anyhow::Result<Arc<RagPipeline>> {
    let embedder = CpuEmbedder::default_cpu();
    let chunker = ChunkerConfig::default();

    Ok(Arc::new(RagPipeline::new(
        Some(vector_path),
        Some(db_path),
        embedder,
        chunker,
    )?))
}

/// Build a RAG pipeline around the caller's already-open configured store.
pub fn rag_pipeline_for_store(
    vector_path: &Path,
    metadata_store: MetadataStore,
) -> anyhow::Result<Arc<RagPipeline>> {
    Ok(Arc::new(RagPipeline::with_metadata_store(
        Some(vector_path),
        metadata_store,
        CpuEmbedder::default_cpu(),
        ChunkerConfig::default(),
    )?))
}

/// Tool for querying the local RAG vector knowledge base.
#[derive(Default)]
pub struct RagSearchTool {
    pipeline: Option<Arc<RagPipeline>>,
}

impl RagSearchTool {
    pub fn new(pipeline: Arc<RagPipeline>) -> Self {
        Self {
            pipeline: Some(pipeline),
        }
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

        let pipeline = self
            .pipeline
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("RAG storage is not configured for this runtime"))?;
        let results = pipeline.search(query, top_k, min_score).await?;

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
#[derive(Default)]
pub struct IndexFolderTool {
    pipeline: Option<Arc<RagPipeline>>,
}

impl IndexFolderTool {
    pub fn new(pipeline: Arc<RagPipeline>) -> Self {
        Self {
            pipeline: Some(pipeline),
        }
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

        let pipeline = self
            .pipeline
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("RAG storage is not configured for this runtime"))?;
        let stats = pipeline.index_directory(path).await?;

        Ok(format!(
            "Indexed '{}': {} file(s) indexed ({} chunks created), {} file(s) unchanged/skipped, {} failed in {}ms. Total active vectors: {}.{}",
            path_str,
            stats.files_indexed,
            stats.chunks_created,
            stats.files_skipped,
            stats.files_failed,
            stats.elapsed_ms,
            pipeline.vector_count(),
            if stats.failures.is_empty() {
                String::new()
            } else {
                format!(" Failures: {}", stats.failures.join("; "))
            }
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

        let embedder = piertanova_memory::DeterministicTestEmbedder::new(768);
        let pipeline =
            Arc::new(RagPipeline::new(None, None, embedder, ChunkerConfig::default()).unwrap());

        let index_tool = IndexFolderTool::new(pipeline.clone());
        let search_tool = RagSearchTool::new(pipeline.clone());

        // 1. Run index tool
        let index_res = index_tool
            .execute(json!({ "path": temp_dir.to_str().unwrap() }))
            .await
            .unwrap();
        assert!(index_res.contains("Indexed"));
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
