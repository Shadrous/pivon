use async_trait::async_trait;
use reqwest::Client;
use serde_json::Value;
use std::time::Duration;
use tracing::debug;

/// Standard raw search result returned by any search provider backend.
#[derive(Debug, Clone)]
pub struct RawSearchResult {
    pub title: String,
    pub snippet: String,
    pub url: String,
    pub provider: String,
    pub relevance: f64,
}

/// Unified interface for search backends
#[async_trait]
pub trait SearchProvider: Send + Sync {
    fn name(&self) -> &str;
    async fn search(&self, query: &str) -> anyhow::Result<Vec<RawSearchResult>>;
}

/// 1. DuckDuckGo Instant Answer API Provider
pub struct DuckDuckGoApiProvider {
    client: Client,
}

impl DuckDuckGoApiProvider {
    pub fn new(timeout: Duration) -> Self {
        let client = Client::builder()
            .timeout(timeout)
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36")
            .build()
            .unwrap_or_default();
        Self { client }
    }
}

#[async_trait]
impl SearchProvider for DuckDuckGoApiProvider {
    fn name(&self) -> &str {
        "DuckDuckGo API"
    }

    async fn search(&self, query: &str) -> anyhow::Result<Vec<RawSearchResult>> {
        let encoded = urlencoding::encode(query.trim());
        let url = format!(
            "https://api.duckduckgo.com/?q={}&format=json&no_html=1&skip_disambig=1",
            encoded
        );

        let resp = self.client.get(&url).send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("DuckDuckGo API returned status {}", resp.status());
        }

        let json_data: Value = resp.json().await?;
        let mut results = Vec::new();

        // Check Heading & AbstractText
        if let Some(abs) = json_data.get("AbstractText").and_then(|v| v.as_str()) {
            if !abs.is_empty() {
                let heading = json_data
                    .get("Heading")
                    .and_then(|v| v.as_str())
                    .unwrap_or(query);
                let abs_url = json_data
                    .get("AbstractURL")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                results.push(RawSearchResult {
                    title: heading.to_string(),
                    snippet: abs.to_string(),
                    url: abs_url.to_string(),
                    provider: self.name().to_string(),
                    relevance: 1.0,
                });
            }
        }

        // Check RelatedTopics
        if let Some(topics) = json_data.get("RelatedTopics").and_then(|v| v.as_array()) {
            for (idx, topic) in topics.iter().take(3).enumerate() {
                if let Some(text) = topic.get("Text").and_then(|v| v.as_str()) {
                    let first_url = topic.get("FirstURL").and_then(|v| v.as_str()).unwrap_or("");
                    if !text.is_empty() {
                        results.push(RawSearchResult {
                            title: format!("Topic {}", idx + 1),
                            snippet: text.to_string(),
                            url: first_url.to_string(),
                            provider: self.name().to_string(),
                            relevance: 0.85,
                        });
                    }
                }
            }
        }

        Ok(results)
    }
}

/// 2. DuckDuckGo HTML Lite Scraper Provider
pub struct DuckDuckGoHtmlProvider {
    client: Client,
}

impl DuckDuckGoHtmlProvider {
    pub fn new(timeout: Duration) -> Self {
        let client = Client::builder()
            .timeout(timeout)
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36")
            .build()
            .unwrap_or_default();
        Self { client }
    }
}

#[async_trait]
impl SearchProvider for DuckDuckGoHtmlProvider {
    fn name(&self) -> &str {
        "DuckDuckGo HTML"
    }

    async fn search(&self, query: &str) -> anyhow::Result<Vec<RawSearchResult>> {
        let encoded = urlencoding::encode(query.trim());
        let url = format!("https://html.duckduckgo.com/html/?q={}", encoded);

        let resp = self.client.get(&url).send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("DuckDuckGo HTML returned status {}", resp.status());
        }

        let body = resp.text().await?;
        let mut results = Vec::new();

        // Extract snippets via regex
        let snippet_re = regex::Regex::new(r#"<a class="result__snippet[^"]*"[^>]*>(.*?)</a>"#)
            .unwrap_or_else(|_| regex::Regex::new("").unwrap());
        let url_re =
            regex::Regex::new(r#"<a class="result__url"[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#)
                .unwrap_or_else(|_| regex::Regex::new("").unwrap());

        let snippets: Vec<String> = snippet_re
            .captures_iter(&body)
            .take(4)
            .map(|c| {
                c[1].replace("<b>", "")
                    .replace("</b>", "")
                    .replace("&quot;", "\"")
                    .replace("&#x27;", "'")
                    .replace("&amp;", "&")
                    .trim()
                    .to_string()
            })
            .collect();

        let urls: Vec<String> = url_re
            .captures_iter(&body)
            .take(4)
            .map(|c| c[1].trim().to_string())
            .collect();

        for (i, snippet) in snippets.into_iter().enumerate() {
            let u = urls.get(i).cloned().unwrap_or_default();
            results.push(RawSearchResult {
                title: format!("Result {}", i + 1),
                snippet,
                url: u,
                provider: self.name().to_string(),
                relevance: 0.8,
            });
        }

        Ok(results)
    }
}

/// 3. Wikipedia Summary Provider
pub struct WikipediaProvider {
    client: Client,
}

impl WikipediaProvider {
    pub fn new(timeout: Duration) -> Self {
        let client = Client::builder()
            .timeout(timeout)
            .user_agent("Piertanova/1.0 (local-ai-assistant; contact@piertanova.local)")
            .build()
            .unwrap_or_default();
        Self { client }
    }
}

#[async_trait]
impl SearchProvider for WikipediaProvider {
    fn name(&self) -> &str {
        "Wikipedia"
    }

    async fn search(&self, query: &str) -> anyhow::Result<Vec<RawSearchResult>> {
        let encoded = urlencoding::encode(query.trim());
        let url = format!(
            "https://en.wikipedia.org/w/api.php?action=query&list=search&srsearch={}&utf8=1&format=json&srlimit=2",
            encoded
        );

        let resp = self.client.get(&url).send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("Wikipedia API returned status {}", resp.status());
        }

        let json_data: Value = resp.json().await?;
        let mut results = Vec::new();

        if let Some(search_items) = json_data
            .pointer("/query/search")
            .and_then(|v| v.as_array())
        {
            for item in search_items {
                let title = item.get("title").and_then(|v| v.as_str()).unwrap_or("");
                let snippet_raw = item.get("snippet").and_then(|v| v.as_str()).unwrap_or("");
                let snippet = snippet_raw
                    .replace("<span class=\"searchmatch\">", "")
                    .replace("</span>", "")
                    .replace("&quot;", "\"")
                    .replace("&#039;", "'")
                    .replace("&amp;", "&");

                if !title.is_empty() && !snippet.is_empty() {
                    let page_url = format!(
                        "https://en.wikipedia.org/wiki/{}",
                        urlencoding::encode(title)
                    );
                    results.push(RawSearchResult {
                        title: title.to_string(),
                        snippet,
                        url: page_url,
                        provider: self.name().to_string(),
                        relevance: 0.95,
                    });
                }
            }
        }

        Ok(results)
    }
}

/// 4. SearXNG / Custom Endpoint Provider
pub struct SearxngProvider {
    client: Client,
    endpoint: String,
}

impl SearxngProvider {
    pub fn new(endpoint: String, timeout: Duration) -> Self {
        let client = Client::builder()
            .timeout(timeout)
            .build()
            .unwrap_or_default();
        Self { client, endpoint }
    }

    pub fn default_local() -> Self {
        Self::new(
            "http://127.0.0.1:8888".to_string(),
            Duration::from_millis(3500),
        )
    }
}

#[async_trait]
impl SearchProvider for SearxngProvider {
    fn name(&self) -> &str {
        "SearXNG"
    }

    async fn search(&self, query: &str) -> anyhow::Result<Vec<RawSearchResult>> {
        let encoded = urlencoding::encode(query.trim());
        let clean_base = self.endpoint.trim_end_matches('/');
        let url = format!("{}/search?q={}&format=json", clean_base, encoded);

        let resp = self.client.get(&url).send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("SearXNG returned status {}", resp.status());
        }

        let json_data: Value = resp.json().await?;
        let mut results = Vec::new();

        if let Some(items) = json_data.get("results").and_then(|v| v.as_array()) {
            for item in items.iter().take(4) {
                let title = item.get("title").and_then(|v| v.as_str()).unwrap_or("");
                let content = item.get("content").and_then(|v| v.as_str()).unwrap_or("");
                let item_url = item.get("url").and_then(|v| v.as_str()).unwrap_or("");

                if !content.is_empty() {
                    results.push(RawSearchResult {
                        title: title.to_string(),
                        snippet: content.to_string(),
                        url: item_url.to_string(),
                        provider: self.name().to_string(),
                        relevance: 0.85,
                    });
                }
            }
        }

        debug!(
            "SearXNG retrieved {} results for '{}'",
            results.len(),
            query
        );
        Ok(results)
    }
}
