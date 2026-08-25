use anyhow::Result;
use piertanova_memory::{IngestionStats, SearchResult};
use piertanova_tools::default_rag_pipeline;
use std::path::Path;

/// Perform RAG semantic vector search over indexed documents.
pub async fn search_knowledge_base(query: String, top_k: usize) -> Result<Vec<SearchResult>> {
    let pipeline = default_rag_pipeline();
    pipeline.search(&query, top_k, 0.0).await
}

/// Recursively index a folder of code / markdown documents for RAG grounding.
pub async fn index_folder(path: String) -> Result<IngestionStats> {
    let pipeline = default_rag_pipeline();
    pipeline.index_directory(Path::new(&path)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_search_knowledge_base_empty_query() {
        let res = search_knowledge_base("test query".to_string(), 3).await;
        assert!(res.is_ok());
    }
}
