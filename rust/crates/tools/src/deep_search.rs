use crate::Tool;
use anyhow::{bail, Result};
use async_trait::async_trait;
use piertanova_memory::SearchGraphPipeline;
use serde_json::{json, Value};
use tracing::info;

/// Native Deep Search & Trust Graph Tool.
/// Decomposes complex queries into atomic facets, fans out in parallel across search backends,
/// evaluates Bayesian domain trust scores, and synthesizes a verified research graph with citations.
pub struct DeepSearchTool {
    pipeline: Option<SearchGraphPipeline>,
}

impl Default for DeepSearchTool {
    fn default() -> Self {
        let pipeline = SearchGraphPipeline::open_default().ok();
        Self { pipeline }
    }
}

impl DeepSearchTool {
    pub fn new(pipeline: SearchGraphPipeline) -> Self {
        Self {
            pipeline: Some(pipeline),
        }
    }
}

#[async_trait]
impl Tool for DeepSearchTool {
    fn name(&self) -> &str {
        "deep_search"
    }

    fn description(&self) -> &str {
        "Perform comprehensive multi-source deep research: decomposes complex questions into atomic search facets, queries backends in parallel, and applies Bayesian source trust scoring (1-10) for verified answers with citations."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "The complex question, topic, or comparison to research deeply."
                },
                "max_subqueries": {
                    "type": "integer",
                    "description": "Maximum number of atomic sub-queries to decompose into (1-5, default: 3)."
                },
                "trust_weight": {
                    "type": "number",
                    "description": "Ranking bias toward trusted authoritative sources (0.0 = pure relevance, 1.0 = pure trust, default: 0.35)."
                }
            },
            "required": ["query"]
        })
    }

    fn is_mutating(&self) -> bool {
        false
    }

    async fn execute(&self, args: Value) -> Result<String> {
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'query' parameter for deep_search"))?;

        if query.trim().is_empty() {
            bail!("Search query cannot be empty.");
        }

        let max_subqueries = args
            .get("max_subqueries")
            .and_then(|v| v.as_u64())
            .unwrap_or(3) as usize;

        let trust_weight = args
            .get("trust_weight")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.35);

        info!(
            "Executing deep_search for: '{}' (subqueries: {}, trust_weight: {:.2})",
            query, max_subqueries, trust_weight
        );

        let pipeline = match &self.pipeline {
            Some(p) => p.clone(),
            None => SearchGraphPipeline::open_default()?,
        };

        let result = pipeline
            .execute(query.trim(), max_subqueries, trust_weight)
            .await?;

        Ok(result.synthesized_summary)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_deep_search_schema() {
        let tool = DeepSearchTool::default();
        assert_eq!(tool.name(), "deep_search");
        let schema = tool.parameters_schema();
        assert!(schema["properties"]["query"].is_object());
        assert!(schema["properties"]["max_subqueries"].is_object());
        assert!(schema["properties"]["trust_weight"].is_object());
    }
}
