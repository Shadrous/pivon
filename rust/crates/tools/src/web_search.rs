use crate::{Tool, ToolCapability};
use anyhow::{bail, Result};
use async_trait::async_trait;
use piertanova_memory::{normalize_domain, TrustRecord, TrustStore};
use reqwest::Client;
use serde_json::{json, Value};
use std::time::Duration;
use tracing::info;

fn redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        let source_is_loopback = attempt.previous().first().is_some_and(is_loopback_url);
        if source_is_loopback && !is_loopback_url(attempt.url()) {
            return attempt.error("loopback endpoint cannot redirect to public host");
        }
        if !crate::ToolExecutionPolicy::current().allows(ToolCapability::PublicNetwork) {
            return attempt.error("public request revoked by application policy");
        }
        attempt.follow()
    })
}

fn is_loopback_url(url: &reqwest::Url) -> bool {
    match url.host_str() {
        Some("localhost") => true,
        Some(host) => host
            .parse::<std::net::IpAddr>()
            .map(|address| address.is_loopback())
            .unwrap_or(false),
        None => false,
    }
}

/// Native web search tool powered by SearXNG and supported JSON APIs with Bayesian domain trust ratings.
pub struct WebSearchTool {
    client: Client,
    trust_store: Option<TrustStore>,
}

impl Default for WebSearchTool {
    fn default() -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(5))
            .user_agent("Piertanova/1.0 (local-ai-assistant)")
            .redirect(redirect_policy())
            .build()
            .unwrap_or_default();
        Self {
            client,
            trust_store: None,
        }
    }
}

impl WebSearchTool {
    pub fn new(client: Client, trust_store: Option<TrustStore>) -> Self {
        Self {
            client,
            trust_store,
        }
    }

    fn format_trust_tag(&self, url: &str) -> String {
        let domain = normalize_domain(url);
        if domain.is_empty() {
            return String::new();
        }

        let record = self
            .trust_store
            .as_ref()
            .and_then(|s| s.get_domain_trust(&domain).ok())
            .unwrap_or_else(|| TrustRecord::neutral(domain));

        format!(
            " `[Trust: {:.1}/10 - {} | {}]`",
            record.trust_score, record.tier, record.domain
        )
    }
}

#[async_trait]
impl Tool for WebSearchTool {
    fn name(&self) -> &str {
        "web_search"
    }

    fn description(&self) -> &str {
        "Search the web for up-to-date real-time facts, documentation, and external information with domain trust ratings. If initial results are incomplete or ambiguous, you may call this tool multiple times with refined keywords."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "The concise search query to look up on the web. Can be reformulated across turns with more specific keywords if initial results are ambiguous."
                }
            },
            "required": ["query"]
        })
    }

    fn is_mutating(&self) -> bool {
        false
    }

    fn capability(&self, _args: &Value) -> ToolCapability {
        ToolCapability::PublicNetwork
    }

    async fn execute(&self, args: Value) -> Result<String> {
        let policy = crate::ToolExecutionPolicy::current();
        if !policy.allows(ToolCapability::PublicNetwork) {
            return Err(policy.blocked_error(self.name(), ToolCapability::PublicNetwork));
        }

        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'query' argument in web_search call"))?;

        if query.trim().is_empty() {
            bail!("Query cannot be empty.");
        }

        info!("Executing web search for: '{}'", query);
        let encoded = urlencoding::encode(query.trim());

        // 1. Primary: SearXNG Native Windows Instance (127.0.0.1:8888)
        let searx_url = format!("http://127.0.0.1:8888/search?q={}&format=json", encoded);
        match crate::send_public_request(self.client.get(&searx_url), self.name()).await {
            Err(error) if crate::is_policy_revoked(&error) => return Err(error),
            Ok(resp) => {
                if resp.status().is_success() {
                    match crate::read_public_response_body(resp, self.name()).await {
                        Err(error) if crate::is_policy_revoked(&error) => return Err(error),
                        Ok(body) => {
                            if let Ok(json_data) = serde_json::from_slice::<Value>(&body) {
                                if let Some(items) =
                                    json_data.get("results").and_then(|v| v.as_array())
                                {
                                    let mut results = Vec::new();
                                    for item in items.iter().take(5) {
                                        let title = item
                                            .get("title")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("");
                                        let content = item
                                            .get("content")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("");
                                        let url =
                                            item.get("url").and_then(|v| v.as_str()).unwrap_or("");

                                        if !content.is_empty() {
                                            let trust_tag = self.format_trust_tag(url);
                                            results.push(format!(
                                                "• **{}**{}\n  {}\n  URL: {}",
                                                title, trust_tag, content, url
                                            ));
                                        }
                                    }

                                    if !results.is_empty() {
                                        return Ok(format!(
                                            "Search Results for '{}':\n\n{}",
                                            query,
                                            results.join("\n\n")
                                        ));
                                    }
                                }
                            }
                        }
                        Err(_) => {}
                    }
                }
            }
            Err(_) => {}
        }

        // 2. Secondary Fallback A: DuckDuckGo Instant Answer API (Free, JSON format, no bot blocks)
        let api_url = format!(
            "https://api.duckduckgo.com/?q={}&format=json&no_html=1&skip_disambig=1",
            encoded
        );

        match crate::send_public_request(self.client.get(&api_url), self.name()).await {
            Err(error) if crate::is_policy_revoked(&error) => return Err(error),
            Ok(resp) => {
                if resp.status().is_success() {
                    match crate::read_public_response_body(resp, self.name()).await {
                        Err(error) if crate::is_policy_revoked(&error) => return Err(error),
                        Ok(body) => {
                            if let Ok(json_data) = serde_json::from_slice::<Value>(&body) {
                                let mut results = Vec::new();

                                // Check Heading & AbstractText
                                if let Some(abs) =
                                    json_data.get("AbstractText").and_then(|v| v.as_str())
                                {
                                    if !abs.is_empty() {
                                        let source = json_data
                                            .get("AbstractSource")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("Web");
                                        let url = json_data
                                            .get("AbstractURL")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("");
                                        let trust_tag = self.format_trust_tag(url);
                                        results.push(format!(
                                            "**Source**: {}{}\n**URL**: {}\n**Summary**: {}",
                                            source, trust_tag, url, abs
                                        ));
                                    }
                                }

                                // Check RelatedTopics
                                if let Some(topics) =
                                    json_data.get("RelatedTopics").and_then(|v| v.as_array())
                                {
                                    for topic in topics.iter().take(4) {
                                        if let Some(text) =
                                            topic.get("Text").and_then(|v| v.as_str())
                                        {
                                            if !text.is_empty() {
                                                let first_url = topic
                                                    .get("FirstURL")
                                                    .and_then(|v| v.as_str())
                                                    .unwrap_or("");
                                                let trust_tag = self.format_trust_tag(first_url);
                                                results.push(format!("• {}{}", text, trust_tag));
                                            }
                                        }
                                    }
                                }

                                if !results.is_empty() {
                                    return Ok(format!(
                                        "Search Results for '{}':\n\n{}",
                                        query,
                                        results.join("\n\n")
                                    ));
                                }
                            }
                        }
                        Err(_) => {}
                    }
                }
            }
            Err(_) => {}
        }

        // 3. Secondary Fallback: Wikipedia Full Search API
        let wiki_search_url = format!(
            "https://en.wikipedia.org/w/api.php?action=query&list=search&srsearch={}&utf8=1&format=json",
            encoded
        );
        match crate::send_public_request(self.client.get(&wiki_search_url), self.name()).await {
            Err(error) if crate::is_policy_revoked(&error) => return Err(error),
            Ok(resp) => {
                if resp.status().is_success() {
                    match crate::read_public_response_body(resp, self.name()).await {
                        Err(error) if crate::is_policy_revoked(&error) => return Err(error),
                        Ok(body) => {
                            if let Ok(json_data) = serde_json::from_slice::<Value>(&body) {
                                if let Some(search_list) = json_data
                                    .get("query")
                                    .and_then(|q| q.get("search"))
                                    .and_then(|s| s.as_array())
                                {
                                    let mut results = Vec::new();
                                    for item in search_list.iter().take(5) {
                                        let title = item
                                            .get("title")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("");
                                        let snippet = item
                                            .get("snippet")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("");
                                        let clean_snippet = snippet
                                            .replace("<span class=\"searchmatch\">", "")
                                            .replace("</span>", "")
                                            .replace("&quot;", "\"")
                                            .replace("&#039;", "'")
                                            .replace("&amp;", "&");
                                        if !title.is_empty() && !clean_snippet.is_empty() {
                                            let wiki_url = format!(
                                                "https://en.wikipedia.org/wiki/{}",
                                                urlencoding::encode(title)
                                            );
                                            let trust_tag = self.format_trust_tag(&wiki_url);
                                            results.push(format!(
                                                "• **{}**{}\n  {}",
                                                title, trust_tag, clean_snippet
                                            ));
                                        }
                                    }
                                    if !results.is_empty() {
                                        return Ok(format!(
                                            "Search Results for '{}':\n\n{}",
                                            query,
                                            results.join("\n\n")
                                        ));
                                    }
                                }
                            }
                        }
                        Err(_) => {}
                    }
                }
            }
            Err(_) => {}
        }

        Ok(format!(
            "No search results found for '{}'. Consider refining your search keywords or using broader terms.",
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
