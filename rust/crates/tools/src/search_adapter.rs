use crate::deep_search::DeepSearchTool as DeepSearchExecutor;
use crate::rag::RagSearchTool;
use crate::web_search::WebSearchTool;
use crate::{Tool, ToolCapability, ToolExecutionResult};
use anyhow::{Context, Result};
use async_trait::async_trait;
use piertanova_memory::{SearchGraphPipeline, SearchLanguage, TrustStore};
use serde_json::{json, Value};
use std::sync::Arc;

/// One model-facing search concept. Search effort is a small choice; all
/// provider/ranking controls remain owned by the Rust search pipeline.
pub struct SearchTool {
    quick: WebSearchTool,
    deep: DeepSearchExecutor,
    trust_weight: f64,
}

impl Default for SearchTool {
    fn default() -> Self {
        Self {
            quick: WebSearchTool::default(),
            deep: DeepSearchExecutor::with_default_trust_weight(0.35),
            trust_weight: 0.35,
        }
    }
}

impl SearchTool {
    pub fn with_default_trust_weight(weight: f64) -> Self {
        Self {
            quick: WebSearchTool::default(),
            deep: DeepSearchExecutor::with_default_trust_weight(weight),
            trust_weight: weight.clamp(0.0, 1.0),
        }
    }

    pub fn with_trust_store_and_weight(trust_store: TrustStore, trust_weight: f64) -> Self {
        Self {
            quick: WebSearchTool::with_trust_store_and_weight(trust_store.clone(), trust_weight),
            deep: DeepSearchExecutor::new_with_weight(
                SearchGraphPipeline::new(trust_store),
                trust_weight,
            ),
            trust_weight: trust_weight.clamp(0.0, 1.0),
        }
    }

    fn parse(args: &Value) -> Result<(String, bool, SearchLanguage)> {
        let object = args
            .as_object()
            .context("search arguments must be a JSON object")?;
        for field in object.keys() {
            if !matches!(field.as_str(), "query" | "effort" | "language") {
                anyhow::bail!("unknown search parameter '{field}'");
            }
        }
        let query = object
            .get("query")
            .and_then(Value::as_str)
            .filter(|query| !query.trim().is_empty())
            .context("search query must be a non-empty string")?
            .to_owned();
        let deep = match object.get("effort") {
            None => false,
            Some(Value::String(value)) if value == "quick" => false,
            Some(Value::String(value)) if value == "deep" => true,
            Some(_) => anyhow::bail!("search effort must be 'quick' or 'deep'"),
        };
        let language_value = object
            .get("language")
            .map(|value| value.as_str().context("search language must be a string"))
            .transpose()?;
        let language = SearchLanguage::parse(language_value)?;
        Ok((query, deep, language))
    }
}

#[async_trait]
impl Tool for SearchTool {
    fn name(&self) -> &str {
        "search"
    }
    fn description(&self) -> &str {
        "Search the web quickly or conduct deeper multi-source research. Use the default quick effort for simple lookups; choose deep for broad or multi-part questions. Optionally set language to a supported Wikipedia edition such as 'tr' or locale such as 'tr-TR'. When omitted, SearXNG chooses automatically and Wikipedia uses English."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {"type": "string", "description": "Question or search terms."},
                "effort": {"type": "string", "enum": ["quick", "deep"], "description": "Optional research depth; defaults to quick."},
                "language": {"type": "string", "description": "Optional supported language edition (for example 'tr', 'en', or 'tr-TR'). When omitted, SearXNG chooses automatically and Wikipedia uses English. The query text is always sent unchanged."}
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
        let (query, deep, language) = Self::parse(&args)?;
        let mut result = if deep {
            self.deep
                .execute_result_with_language(
                    json!({"query": query, "trust_weight": self.trust_weight}),
                    &language,
                )
                .await?
        } else {
            self.quick
                .execute_result_with_language(json!({"query": query}), &language)
                .await?
        };
        if crate::page_reader::enabled() && !result.sources.is_empty() {
            let urls: Vec<String> = result
                .sources
                .iter()
                .map(|source| source.url.clone())
                .collect();
            let limit = if deep {
                crate::page_reader::DEEP_PAGES
            } else {
                crate::page_reader::QUICK_PAGES
            };
            let excerpts = crate::page_reader::read_pages(&urls, &query, limit).await;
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

    pub fn new(pipeline: Arc<piertanova_memory::RagPipeline>) -> Self {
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
        let (parsed_query, deep, language) = SearchTool::parse(&json!({
            "query": query,
            "effort": "deep",
            "language": "tr-TR"
        }))
        .unwrap();

        assert_eq!(parsed_query, query);
        assert!(deep);
        assert_eq!(language.as_str(), "tr");
        assert!(language.is_explicit());
    }

    #[test]
    fn search_parser_keeps_english_default_and_rejects_unsupported_language() {
        let (_, deep, language) = SearchTool::parse(&json!({"query": "query"})).unwrap();
        assert!(!deep);
        assert_eq!(language.as_str(), "en");
        assert!(!language.is_explicit());

        assert!(SearchTool::parse(&json!({
            "query": "query",
            "language": "../tr.wikipedia.org"
        }))
        .is_err());
        assert!(SearchTool::parse(&json!({
            "query": "query",
            "language": "xx"
        }))
        .is_err());
    }
}
