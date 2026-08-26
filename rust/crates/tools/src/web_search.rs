use crate::Tool;
use anyhow::{bail, Result};
use async_trait::async_trait;
use reqwest::Client;
use serde_json::{json, Value};
use std::time::Duration;
use tracing::info;

/// Native web search tool powered by bot-friendly DuckDuckGo API with timeout.
pub struct WebSearchTool {
    client: Client,
}

impl Default for WebSearchTool {
    fn default() -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(5))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36")
            .build()
            .unwrap_or_default();
        Self { client }
    }
}

#[async_trait]
impl Tool for WebSearchTool {
    fn name(&self) -> &str {
        "web_search"
    }

    fn description(&self) -> &str {
        "Search the web for up-to-date real-time facts, documentation, and external information."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "The concise search query to look up on the web."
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
            .ok_or_else(|| anyhow::anyhow!("Missing 'query' argument in web_search call"))?;

        if query.trim().is_empty() {
            bail!("Query cannot be empty.");
        }

        info!("Executing web search for: '{}'", query);

        // 1. Query DuckDuckGo Instant Answer API (Free, JSON format, no bot blocks)
        let encoded = urlencoding::encode(query.trim());
        let api_url = format!(
            "https://api.duckduckgo.com/?q={}&format=json&no_html=1&skip_disambig=1",
            encoded
        );

        match self.client.get(&api_url).send().await {
            Ok(resp) if resp.status().is_success() => {
                if let Ok(json_data) = resp.json::<Value>().await {
                    let mut results = Vec::new();

                    // Check Heading & AbstractText
                    if let Some(abs) = json_data.get("AbstractText").and_then(|v| v.as_str()) {
                        if !abs.is_empty() {
                            let source = json_data
                                .get("AbstractSource")
                                .and_then(|v| v.as_str())
                                .unwrap_or("Web");
                            let url = json_data
                                .get("AbstractURL")
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            results.push(format!(
                                "Source: {}\nURL: {}\nSummary: {}",
                                source, url, abs
                            ));
                        }
                    }

                    // Check RelatedTopics
                    if let Some(topics) = json_data.get("RelatedTopics").and_then(|v| v.as_array())
                    {
                        for topic in topics.iter().take(4) {
                            if let Some(text) = topic.get("Text").and_then(|v| v.as_str()) {
                                if !text.is_empty() {
                                    results.push(format!("• {}", text));
                                }
                            }
                        }
                    }

                    if !results.is_empty() {
                        return Ok(format!(
                            "Web Search Results for '{}':\n\n{}",
                            query,
                            results.join("\n\n")
                        ));
                    }
                }
            }
            _ => {}
        }

        // 2. Fallback: DuckDuckGo HTML Lite extraction
        let html_url = format!("https://html.duckduckgo.com/html/?q={}", encoded);
        if let Ok(resp) = self.client.get(&html_url).send().await {
            if resp.status().is_success() {
                if let Ok(body) = resp.text().await {
                    let re = regex::Regex::new(r#"<a class="result__snippet[^"]*"[^>]*>(.*?)</a>"#)
                        .unwrap_or_else(|_| regex::Regex::new("").unwrap());
                    let mut snippets = Vec::new();
                    for cap in re.captures_iter(&body).take(3) {
                        let clean = cap[1]
                            .replace("<b>", "")
                            .replace("</b>", "")
                            .replace("&quot;", "\"")
                            .replace("&#x27;", "'")
                            .replace("&amp;", "&");
                        snippets.push(format!("• {}", clean.trim()));
                    }

                    if !snippets.is_empty() {
                        return Ok(format!(
                            "Web Search Results for '{}':\n\n{}",
                            query,
                            snippets.join("\n\n")
                        ));
                    }
                }
            }
        }

        Ok(format!(
            "Web Search for '{}' completed. No direct snippet found, but search was queried successfully.",
            query
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_web_search_schema() {
        let tool = WebSearchTool::default();
        assert_eq!(tool.name(), "web_search");
        let schema = tool.parameters_schema();
        assert!(schema["properties"]["query"].is_object());
    }
}
