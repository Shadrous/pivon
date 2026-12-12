use crate::{Tool, ToolCompletion, ToolExecutionResult};
use async_trait::async_trait;
use pivon_memory::RagPipeline;
use serde_json::json;
use std::sync::Arc;

/// Tool for querying the local indexed knowledge base.
#[derive(Default)]
pub struct KnowledgeSearchTool {
    pipeline: Option<Arc<RagPipeline>>,
}

impl KnowledgeSearchTool {
    pub fn unconfigured() -> Self {
        Self::default()
    }

    pub fn new(pipeline: Arc<RagPipeline>) -> Self {
        Self {
            pipeline: Some(pipeline),
        }
    }
}

#[async_trait]
impl Tool for KnowledgeSearchTool {
    fn name(&self) -> &str {
        "knowledge_search"
    }

    fn description(&self) -> &str {
        "Search locally indexed project knowledge, code and documentation. If the index is missing or empty, ask the user to index the intended folder in the app."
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
                    "description": "Maximum number of matched snippets to return (default: 5, range: 1..=20)."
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
        Ok(self.execute_result(args).await?.output)
    }

    async fn execute_result(
        &self,
        args: serde_json::Value,
    ) -> anyhow::Result<ToolExecutionResult> {
        let query = args["query"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Missing 'query' parameter"))?;

        let top_k = args["top_k"].as_u64().unwrap_or(5).clamp(1, 20) as usize;
        let min_score = args["min_score"]
            .as_f64()
            .filter(|v| v.is_finite())
            .unwrap_or(0.15)
            .clamp(0.0, 1.0) as f32;

        let pipeline = self
            .pipeline
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("RAG storage is not configured for this runtime"))?;
        let results = pipeline.search(query, top_k, min_score).await?;

        if results.is_empty() {
            return Ok(ToolExecutionResult::with_completion(
                format!(
                    "No relevant indexed documents found for query: '{query}'. The local index may be empty; ask the user to index the intended folder in the app."
                ),
                ToolCompletion::CompletedEmpty,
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

        Ok(ToolExecutionResult::with_completion(
            output.trim_end().to_string(),
            ToolCompletion::ConcreteSuccess,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pivon_memory::ChunkerConfig;
    use std::fs;

    #[tokio::test]
    async fn test_rag_tools_execution() {
        let temp_dir = std::env::temp_dir().join("pivon_rag_tools_test");
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        let code_file = temp_dir.join("engine.rs");
        fs::write(
            &code_file,
            "pub struct InferenceEngine;\nimpl InferenceEngine {\n    pub fn run(&self) {}\n}\n",
        )
        .unwrap();

        let embedder = pivon_memory::DeterministicTestEmbedder::new(768);
        let pipeline =
            Arc::new(RagPipeline::new(None, None, embedder, ChunkerConfig::default()).unwrap());

        let stats = pipeline.index_directory(&temp_dir).await.unwrap();
        assert_eq!(stats.files_indexed, 1);

        let search_tool = KnowledgeSearchTool::new(pipeline.clone());
        let search_res = search_tool
            .execute(json!({ "query": "InferenceEngine struct run", "top_k": 3 }))
            .await
            .unwrap();
        assert!(search_res.contains("InferenceEngine"));
        let hit = search_tool
            .execute_result(json!({ "query": "InferenceEngine struct run", "top_k": 3 }))
            .await
            .unwrap();
        assert_eq!(hit.completion, Some(ToolCompletion::ConcreteSuccess));
        let unindexed = KnowledgeSearchTool::new(Arc::new(
            RagPipeline::new(
                None,
                None,
                pivon_memory::DeterministicTestEmbedder::new(768),
                ChunkerConfig::default(),
            )
            .unwrap(),
        ));
        let empty = unindexed
            .execute_result(json!({ "query": "zzzqqq-no-such-symbol-anywhere" }))
            .await
            .unwrap();
        assert_eq!(empty.completion, Some(ToolCompletion::CompletedEmpty));
        assert!(
            KnowledgeSearchTool::unconfigured()
                .execute(json!({ "query": "anything" }))
                .await
                .is_err(),
            "unconfigured RAG must stay an error, not a completed-empty lookup"
        );

        // Verify top_k and min_score clamping do not panic or error on out-of-range inputs.
        let clamped_res = search_tool
            .execute(json!({ "query": "InferenceEngine", "top_k": 500, "min_score": -10.0 }))
            .await
            .unwrap();
        assert!(clamped_res.contains("InferenceEngine"));

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
