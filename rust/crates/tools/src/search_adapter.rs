use crate::rag::RagSearchTool;
use crate::web_search::{validate_search_language, WebSearchTool};
use crate::{Tool, ToolCapability, ToolExecutionResult};
use anyhow::{Context, Result};
use async_trait::async_trait;
use pivon_memory::TrustStore;
use serde_json::{json, Value};
use std::sync::Arc;

/// One model-facing search tool backed by SearXNG and local page reading.
#[derive(Default)]
pub struct SearchTool {
    inner: WebSearchTool,
}

impl SearchTool {
    pub fn with_default_trust_weight(weight: f64) -> Self {
        Self {
            inner: WebSearchTool::with_default_trust_weight(weight),
        }
    }

    pub fn with_trust_store_and_weight(trust_store: TrustStore, trust_weight: f64) -> Self {
        Self {
            inner: WebSearchTool::with_trust_store_and_weight(trust_store, trust_weight),
        }
    }

    fn parse(args: &Value) -> Result<(String, Option<String>)> {
        let object = args
            .as_object()
            .context("search arguments must be a JSON object")?;
        for field in object.keys() {
            if !matches!(field.as_str(), "query" | "language") {
                anyhow::bail!("unknown search parameter '{field}'");
            }
        }
        let query = object
            .get("query")
            .and_then(Value::as_str)
            .filter(|query| !query.trim().is_empty())
            .context("search query must be a non-empty string")?
            .to_owned();
        let language_value = object
            .get("language")
            .map(|value| value.as_str().context("search language must be a string"))
            .transpose()?;
        let language = validate_search_language(language_value)?;
        Ok((query, language))
    }
}

#[async_trait]
impl Tool for SearchTool {
    fn name(&self) -> &str {
        "search"
    }
    fn description(&self) -> &str {
        "Search the web via SearXNG. If results are thin, call again with a refined query. Optionally set language to an ISO 639 code or locale such as 'tr' or 'tr-TR'; when omitted, SearXNG chooses automatically."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {"type": "string", "description": "Question or search terms."},
                "language": {"type": "string", "description": "Optional language code or locale (for example 'tr', 'en', or 'tr-TR'). When omitted, SearXNG chooses automatically. The query text is always sent unchanged."}
            },
            "required": ["query"],
            "additionalProperties": false
        })
    }
    fn capability(&self, _args: &Value) -> ToolCapability {
        ToolCapability::PublicNetwork
    }
    async fn execute(&self, args: Value) -> Result<String> {
        Ok(self.execute_result(args).await?.output)
    }
    async fn execute_result(&self, args: Value) -> Result<ToolExecutionResult> {
        let (query, language) = Self::parse(&args)?;
        let mut result = self
            .inner
            .execute_result_with_language(json!({"query": query}), language.as_deref())
            .await?;
        if crate::page_reader::enabled() && !result.sources.is_empty() {
            let urls: Vec<String> = result
                .sources
                .iter()
                .map(|source| source.url.clone())
                .collect();
            let excerpts =
                crate::page_reader::read_pages(&urls, &query, crate::page_reader::QUICK_PAGES)
                    .await;
            if !excerpts.is_empty() {
                result.output = crate::page_reader::insert_page_excerpts(&result.output, &excerpts);
            }
        }
        Ok(result)
    }
}

/// The local indexed knowledge base is a separate, explicit concept from web
/// search. The UI/CLI continue to own indexing controls.
pub struct KnowledgeSearchTool {
    inner: RagSearchTool,
}

impl KnowledgeSearchTool {
    pub fn unconfigured() -> Self {
        Self {
            inner: RagSearchTool::default(),
        }
    }

    pub fn new(pipeline: Arc<pivon_memory::RagPipeline>) -> Self {
        Self {
            inner: RagSearchTool::new(pipeline),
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
    fn parameters_schema(&self) -> Value {
        self.inner.parameters_schema()
    }
    fn capability(&self, args: &Value) -> ToolCapability {
        self.inner.capability(args)
    }
    async fn execute(&self, args: Value) -> Result<String> {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let output = self.inner.execute(args).await?;
        if output.starts_with("No relevant indexed documents found") {
            Ok(format!("{output}. The local index may be empty; ask the user to index the intended folder in the app."))
        } else if output.is_empty() {
            Ok(format!("No indexed knowledge found for '{query}'. Ask the user to index the intended folder in the app."))
        } else {
            Ok(output)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_parser_preserves_query_and_normalizes_optional_language() {
        let query = "Atatürk'ün boyu kaçtı";
        let (parsed_query, language) = SearchTool::parse(&json!({
            "query": query,
            "language": "tr-TR"
        }))
        .unwrap();

        assert_eq!(parsed_query, query);
        assert_eq!(language.as_deref(), Some("tr"));
    }

    #[test]
    fn search_parser_keeps_auto_default_and_rejects_invalid_language() {
        let (_, language) = SearchTool::parse(&json!({"query": "query"})).unwrap();
        assert_eq!(language, None);

        assert!(SearchTool::parse(&json!({
            "query": "query",
            "language": "../tr.wikipedia.org"
        }))
        .is_err());
        assert!(SearchTool::parse(&json!({
            "query": "query",
            "language": "tr_TR"
        }))
        .is_err());
        assert!(SearchTool::parse(&json!({
            "query": "query",
            "effort": "deep"
        }))
        .is_err());
    }
}
