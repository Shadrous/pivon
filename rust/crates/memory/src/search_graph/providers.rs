use crate::search_graph::SearchLanguage;
use async_trait::async_trait;
use reqwest::Client;
use serde_json::Value;
use std::time::Duration;
use tracing::debug;

pub fn parse_duckduckgo_topics(topics: &[Value]) -> anyhow::Result<Vec<(String, String)>> {
    fn parse_grouped_or_flat(
        topic: &Value,
        output: &mut Vec<(String, String)>,
    ) -> anyhow::Result<()> {
        let object = topic
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("DuckDuckGo RelatedTopics entry is not an object"))?;
        if let Some(group_topics) = object.get("Topics") {
            if let Some(name) = object.get("Name") {
                if !name.is_string() {
                    anyhow::bail!("DuckDuckGo RelatedTopics group Name is not a string");
                }
            }
            let group_topics = group_topics.as_array().ok_or_else(|| {
                anyhow::anyhow!("DuckDuckGo RelatedTopics group Topics is not an array")
            })?;
            if group_topics.is_empty() {
                anyhow::bail!("DuckDuckGo RelatedTopics group contains no topic entries");
            }
            for child in group_topics {
                parse_grouped_or_flat(child, output)?;
            }
            return Ok(());
        }

        let text = object
            .get("Text")
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "DuckDuckGo RelatedTopics Text is missing or not a non-empty string"
                )
            })?;
        let url = object
            .get("FirstURL")
            .and_then(Value::as_str)
            .filter(|url| !url.trim().is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "DuckDuckGo RelatedTopics FirstURL is missing or not a non-empty string"
                )
            })?;
        output.push((text.to_string(), url.to_string()));
        Ok(())
    }

    let mut parsed = Vec::new();
    for topic in topics {
        parse_grouped_or_flat(topic, &mut parsed)?;
    }
    Ok(parsed)
}

pub fn duckduckgo_optional_string<'a>(
    data: &'a Value,
    field: &str,
) -> anyhow::Result<Option<&'a str>> {
    data.get(field)
        .map(|value| {
            value
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("DuckDuckGo {field} is not a string"))
        })
        .transpose()
}

/// Standard raw search result returned by any search provider backend.
#[derive(Debug, Clone)]
pub struct RawSearchResult {
    pub title: String,
    pub snippet: String,
    pub url: String,
    pub provider: String,
    pub relevance: f64,
}

/// Provider output with health kept separate from usable search findings.
#[derive(Debug, Clone)]
pub struct ProviderSearchReport {
    pub results: Vec<RawSearchResult>,
    pub available: bool,
}

/// Unified interface for search backends
#[async_trait]
pub trait SearchProvider: Send + Sync {
    fn name(&self) -> &str;
    async fn search(&self, query: &str) -> anyhow::Result<Vec<RawSearchResult>>;

    /// Search using an app-validated language edition. Existing providers can
    /// retain their default behavior until they have a locale-aware backend.
    async fn search_with_language(
        &self,
        query: &str,
        _language: &SearchLanguage,
    ) -> anyhow::Result<Vec<RawSearchResult>> {
        self.search(query).await
    }

    /// Return results and provider health separately. Legacy implementations
    /// remain healthy when their existing `search` call succeeds.
    async fn search_report_with_language(
        &self,
        query: &str,
        language: &SearchLanguage,
    ) -> anyhow::Result<ProviderSearchReport> {
        Ok(ProviderSearchReport {
            results: self.search_with_language(query, language).await?,
            available: true,
        })
    }
}

/// 1. DuckDuckGo Instant Answer API Provider
pub struct DuckDuckGoApiProvider {
    client: Client,
    endpoint: String,
}

impl DuckDuckGoApiProvider {
    pub fn new(timeout: Duration) -> Self {
        Self::with_endpoint("https://api.duckduckgo.com/", timeout)
    }

    pub fn with_endpoint(endpoint: impl Into<String>, timeout: Duration) -> Self {
        let client = Client::builder()
            .timeout(timeout)
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36")
            .build()
            .unwrap_or_default();
        Self {
            client,
            endpoint: endpoint.into(),
        }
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
            "{}?q={}&format=json&no_html=1&skip_disambig=1",
            self.endpoint.trim_end_matches('/'),
            encoded
        );

        let resp = self.client.get(&url).send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("DuckDuckGo API returned status {}", resp.status());
        }

        let json_data: Value = resp.json().await?;
        let mut results = Vec::new();

        // Check Heading & AbstractText
        let abstract_text = json_data.get("AbstractText");
        let has_abstract = abstract_text.is_some();
        let has_related_topics = json_data.get("RelatedTopics").is_some();
        if !has_abstract && !has_related_topics {
            anyhow::bail!("DuckDuckGo response is missing AbstractText and RelatedTopics");
        }
        let abstract_text = duckduckgo_optional_string(&json_data, "AbstractText")?;
        let heading = duckduckgo_optional_string(&json_data, "Heading")?;
        duckduckgo_optional_string(&json_data, "AbstractSource")?;
        duckduckgo_optional_string(&json_data, "AbstractURL")?;
        let topics = json_data
            .get("RelatedTopics")
            .map(|value| {
                value
                    .as_array()
                    .ok_or_else(|| anyhow::anyhow!("DuckDuckGo RelatedTopics is not an array"))
            })
            .transpose()?;
        let parsed_topics = parse_duckduckgo_topics(topics.map_or(&[], Vec::as_slice))?;

        if let Some(abs) = abstract_text {
            if !abs.is_empty() {
                let heading = heading.unwrap_or(query);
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
        for (idx, (text, first_url)) in parsed_topics.into_iter().take(3).enumerate() {
            results.push(RawSearchResult {
                title: format!("Topic {}", idx + 1),
                snippet: text,
                url: first_url,
                provider: self.name().to_string(),
                relevance: 0.85,
            });
        }

        Ok(results)
    }
}

/// 2. Wikipedia Summary Provider
pub struct WikipediaProvider {
    client: Client,
    endpoint: String,
}

impl WikipediaProvider {
    pub fn new(timeout: Duration) -> Self {
        Self::with_endpoint("https://en.wikipedia.org/w/api.php", timeout)
    }

    pub fn with_endpoint(endpoint: impl Into<String>, timeout: Duration) -> Self {
        let client = Client::builder()
            .timeout(timeout)
            .user_agent("Pivon/1.0 (local-ai-assistant; contact@pivon.local)")
            .build()
            .unwrap_or_default();
        Self {
            client,
            endpoint: endpoint.into(),
        }
    }
}

#[async_trait]
impl SearchProvider for WikipediaProvider {
    fn name(&self) -> &str {
        "Wikipedia"
    }

    async fn search(&self, query: &str) -> anyhow::Result<Vec<RawSearchResult>> {
        self.search_with_language(query, &SearchLanguage::default())
            .await
    }

    async fn search_with_language(
        &self,
        query: &str,
        language: &SearchLanguage,
    ) -> anyhow::Result<Vec<RawSearchResult>> {
        let encoded = urlencoding::encode(query.trim());
        let endpoint = localized_wikipedia_endpoint(&self.endpoint, language)?;
        let url = format!(
            "{}?action=query&list=search&srsearch={}&utf8=1&format=json&srlimit=2",
            endpoint.trim_end_matches('/'),
            encoded
        );

        let resp = self.client.get(&url).send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("Wikipedia API returned status {}", resp.status());
        }

        let json_data: Value = resp.json().await?;
        let mut results = Vec::new();

        let Some(search_items) = json_data
            .pointer("/query/search")
            .and_then(|v| v.as_array())
        else {
            anyhow::bail!("Wikipedia response is missing query.search array");
        };

        for item in search_items {
            let title = item.get("title").and_then(|v| v.as_str()).unwrap_or("");
            let snippet_raw = item.get("snippet").and_then(|v| v.as_str()).unwrap_or("");
            let snippet = clean_wikipedia_snippet(snippet_raw);

            if !title.is_empty() && !snippet.is_empty() {
                let page_url = wikipedia_article_url(language.as_str(), title);
                results.push(RawSearchResult {
                    title: title.to_string(),
                    snippet,
                    url: page_url,
                    provider: self.name().to_string(),
                    relevance: 0.95,
                });
            }
        }

        Ok(results)
    }
}

/// Strip Wikipedia search highlight markup and decode common HTML entities.
pub fn clean_wikipedia_snippet(raw: &str) -> String {
    raw.replace("<span class=\"searchmatch\">", "")
        .replace("</span>", "")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&amp;", "&")
}

/// Build the canonical Wikipedia article URL for `language` and `title`.
pub fn wikipedia_article_url(language: &str, title: &str) -> String {
    format!(
        "https://{}.wikipedia.org/wiki/{}",
        language,
        urlencoding::encode(title)
    )
}

pub fn localized_wikipedia_endpoint(
    endpoint: &str,
    language: &SearchLanguage,
) -> anyhow::Result<String> {
    let mut url = reqwest::Url::parse(endpoint)?;
    if url.host_str() == Some("en.wikipedia.org") {
        url.set_host(Some(&format!("{}.wikipedia.org", language.as_str())))?;
    }
    Ok(url.to_string())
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

    async fn search_report(
        &self,
        query: &str,
        language: &SearchLanguage,
    ) -> anyhow::Result<ProviderSearchReport> {
        let encoded = urlencoding::encode(query.trim());
        let clean_base = self.endpoint.trim_end_matches('/');
        let mut url = format!("{}/search?q={}&format=json", clean_base, encoded);
        if language.is_explicit() {
            url.push_str("&language=");
            url.push_str(&urlencoding::encode(language.as_str()));
        }

        let resp = self.client.get(&url).send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("SearXNG returned status {}", resp.status());
        }

        let json_data: Value = resp.json().await?;
        let unavailable_engines = parse_unresponsive_engines(&json_data);
        let mut results = Vec::new();
        let Some(items) = json_data.get("results").and_then(Value::as_array) else {
            anyhow::bail!("SearXNG response is missing results array");
        };

        for item in items.iter().take(4) {
            let title = item.get("title").and_then(Value::as_str).unwrap_or("");
            let content = item.get("content").and_then(Value::as_str).unwrap_or("");
            let item_url = item.get("url").and_then(Value::as_str).unwrap_or("");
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
        debug!(
            "SearXNG retrieved {} results for '{}'",
            results.len(),
            query
        );
        Ok(ProviderSearchReport {
            results,
            available: unavailable_engines.is_ok_and(|engines| engines.is_empty()),
        })
    }
}

/// Parse bounded, sanitized SearXNG engine health metadata without retaining
/// backend exception details.
pub fn parse_unresponsive_engines(data: &Value) -> anyhow::Result<Vec<String>> {
    let Some(value) = data.get("unresponsive_engines") else {
        return Ok(Vec::new());
    };
    let engines = value
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("SearXNG unresponsive_engines is not an array"))?;
    let mut names = Vec::new();
    for engine in engines.iter().take(5) {
        let name = engine
            .as_array()
            .and_then(|parts| parts.first())
            .and_then(Value::as_str)
            .or_else(|| engine.get("engine").and_then(Value::as_str))
            .or_else(|| engine.get("name").and_then(Value::as_str))
            .ok_or_else(|| {
                anyhow::anyhow!("SearXNG unresponsive_engines contains an invalid entry")
            })?;
        let bounded = name
            .chars()
            .filter(|character| !character.is_control())
            .take(64)
            .collect::<String>()
            .trim()
            .to_owned();
        names.push(if bounded.is_empty() {
            "<unnamed>".to_owned()
        } else {
            bounded
        });
    }
    Ok(names)
}

#[async_trait]
impl SearchProvider for SearxngProvider {
    fn name(&self) -> &str {
        "SearXNG"
    }

    async fn search(&self, query: &str) -> anyhow::Result<Vec<RawSearchResult>> {
        self.search_with_language(query, &SearchLanguage::default())
            .await
    }

    async fn search_with_language(
        &self,
        query: &str,
        language: &SearchLanguage,
    ) -> anyhow::Result<Vec<RawSearchResult>> {
        Ok(self.search_report(query, language).await?.results)
    }

    async fn search_report_with_language(
        &self,
        query: &str,
        language: &SearchLanguage,
    ) -> anyhow::Result<ProviderSearchReport> {
        self.search_report(query, language).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search_graph::fanout::FanoutEngine;
    use crate::search_graph::models::{AtomicQuery, ProviderStatus};
    use crate::search_graph::ranker::SearchGraphRanker;
    use crate::trust::store::TrustStore;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn response_server(body: &'static str) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind private provider fixture");
        let address = listener.local_addr().expect("fixture address");
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept provider request");
            let mut request = [0_u8; 4096];
            let _ = socket.read(&mut request).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(), body
            );
            socket
                .write_all(response.as_bytes())
                .await
                .expect("write provider fixture response");
        });
        (format!("http://{address}"), task)
    }

    async fn response_server_with_request(
        body: &'static str,
    ) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind private provider fixture");
        let address = listener.local_addr().expect("fixture address");
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept provider request");
            let mut request = [0_u8; 4096];
            let size = socket.read(&mut request).await.expect("read request");
            let request = String::from_utf8_lossy(&request[..size]).into_owned();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(), body
            );
            socket
                .write_all(response.as_bytes())
                .await
                .expect("write provider fixture response");
            request
        });
        (format!("http://{address}"), task)
    }

    #[tokio::test]
    async fn searxng_receives_explicit_language_and_keeps_query_intact() {
        let (endpoint, server) = response_server_with_request(r#"{"results":[]}"#).await;
        let provider = SearxngProvider::new(endpoint, Duration::from_secs(1));
        provider
            .search_with_language(
                "Atatürk'ün boyu kaçtı",
                &SearchLanguage::parse(Some("tr-TR")).unwrap(),
            )
            .await
            .unwrap();
        let request = server.await.unwrap();
        assert!(request.contains("language=tr"));
        assert!(request.contains("q=Atat%C3%BCrk%27%C3%BCn%20boyu%20ka%C3%A7t%C4%B1"));
    }

    #[tokio::test]
    async fn omitted_searxng_language_keeps_automatic_default() {
        let (endpoint, server) = response_server_with_request(r#"{"results":[]}"#).await;
        let provider = SearxngProvider::new(endpoint, Duration::from_secs(1));
        provider.search("query unchanged").await.unwrap();
        let request = server.await.unwrap();
        assert!(!request.contains("language="));
    }

    #[tokio::test]
    async fn searxng_engine_failure_marks_provider_unavailable_but_keeps_findings() {
        let body = r#"{"results":[{"title":"fixture query","content":"fixture query finding","url":"https://fixture.example/source"}],"unresponsive_engines":[["engine-one","private exception"]]}"#;
        let (endpoint, server) = response_server(body).await;
        let engine = FanoutEngine::with_providers(
            vec![Arc::new(SearxngProvider::new(
                endpoint,
                Duration::from_secs(1),
            ))],
            TrustStore::open_in_memory().unwrap(),
        );

        let report = engine
            .execute_with_language(
                &[AtomicQuery {
                    facet_id: 0,
                    sub_query: "fixture query".to_owned(),
                    intent: "fixture".to_owned(),
                    weight: 1.0,
                }],
                &SearchLanguage::default(),
            )
            .await;

        assert_eq!(report.nodes.len(), 1);
        assert_eq!(
            report.provider_statuses,
            vec![ProviderStatus {
                provider: "SearXNG".to_owned(),
                available: false,
                result_count: 1,
            }]
        );
        server.await.expect("provider fixture task");
    }

    #[tokio::test]
    async fn searxng_engine_failure_without_findings_is_not_a_successful_empty_search() {
        let (endpoint, server) = response_server(
            r#"{"results":[],"unresponsive_engines":[["engine-one","private exception"]]}"#,
        )
        .await;
        let provider = SearxngProvider::new(endpoint, Duration::from_secs(1));
        let report = provider
            .search_report_with_language("query", &SearchLanguage::default())
            .await
            .unwrap();

        assert!(report.results.is_empty());
        assert!(!report.available);
        server.await.expect("provider fixture task");
    }

    #[test]
    fn unresponsive_engine_names_are_bounded_and_control_free() {
        let names = parse_unresponsive_engines(&serde_json::json!({
            "unresponsive_engines": [["\n\t", "private failure"]]
        }))
        .unwrap();
        assert_eq!(names, vec!["<unnamed>"]);
    }

    #[tokio::test]
    async fn wikipedia_uses_language_edition_for_article_links_and_defaults_to_english() {
        let body = r#"{"query":{"search":[{"title":"Mustafa Kemal Atatürk","snippet":"Türk asker ve devlet adamı."}]}}"#;
        let (endpoint, server) = response_server(body).await;
        let provider = WikipediaProvider::with_endpoint(endpoint, Duration::from_secs(1));
        let turkish = provider
            .search_with_language(
                "Atatürk'ün boyu kaçtı",
                &SearchLanguage::parse(Some("tr-TR")).unwrap(),
            )
            .await
            .unwrap();
        assert!(turkish[0].url.starts_with("https://tr.wikipedia.org/wiki/"));
        server.await.unwrap();

        let (endpoint, server) = response_server(body).await;
        let provider = WikipediaProvider::with_endpoint(endpoint, Duration::from_secs(1));
        let english = provider.search("Atatürk height").await.unwrap();
        assert!(english[0].url.starts_with("https://en.wikipedia.org/wiki/"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn http_200_missing_searx_results_is_a_provider_error() {
        let (endpoint, server) = response_server(r#"{"unexpected": []}"#).await;
        let provider = SearxngProvider::new(endpoint, Duration::from_secs(1));

        let error = provider
            .search("malformed")
            .await
            .expect_err("malformed HTTP-200 body must not be an empty success");
        assert!(error.to_string().contains("missing results array"));
        server.await.expect("provider fixture task");
    }

    #[tokio::test]
    async fn valid_empty_searx_results_are_an_available_empty_search() {
        let (endpoint, server) = response_server(r#"{"results": []}"#).await;
        let provider = SearxngProvider::new(endpoint, Duration::from_secs(1));

        assert!(provider
            .search("valid empty")
            .await
            .expect("valid empty response is successful")
            .is_empty());
        server.await.expect("provider fixture task");
    }

    #[tokio::test]
    async fn http_200_missing_duckduckgo_schema_is_a_provider_error() {
        let (endpoint, server) = response_server(r#"{"unexpected": []}"#).await;
        let provider = DuckDuckGoApiProvider::with_endpoint(endpoint, Duration::from_secs(1));

        let error = provider
            .search("malformed")
            .await
            .expect_err("malformed HTTP-200 body must not be an empty success");
        assert!(error.to_string().contains("missing AbstractText"));
        server.await.expect("provider fixture task");
    }

    #[tokio::test]
    async fn malformed_duckduckgo_topic_payload_is_a_provider_error() {
        let (endpoint, server) = response_server(
            r#"{"AbstractText":"","RelatedTopics":[{"Text":17,"FirstURL":false}]}"#,
        )
        .await;
        let provider = DuckDuckGoApiProvider::with_endpoint(endpoint, Duration::from_secs(1));

        let error = provider
            .search("malformed")
            .await
            .expect_err("wrong topic field types must not become an empty success");
        assert!(error.to_string().contains("RelatedTopics"));
        server.await.expect("provider fixture task");
    }

    #[tokio::test]
    async fn malformed_only_nested_duckduckgo_topics_are_a_provider_error() {
        let (endpoint, server) = response_server(
            r#"{"AbstractText":"","RelatedTopics":[{"Name":"Docs","Topics":[{"Text":false,"FirstURL":"https://example.test"}]}]}"#,
        )
        .await;
        let provider = DuckDuckGoApiProvider::with_endpoint(endpoint, Duration::from_secs(1));

        let error = provider
            .search("malformed")
            .await
            .expect_err("malformed-only nested topics must not become an empty success");
        assert!(error.to_string().contains("RelatedTopics"));
        server.await.expect("provider fixture task");
    }

    #[tokio::test]
    async fn wrong_typed_duckduckgo_fields_are_provider_errors() {
        for body in [
            r#"{"AbstractText":false,"RelatedTopics":[]}"#,
            r#"{"AbstractText":"","RelatedTopics":false}"#,
        ] {
            let (endpoint, server) = response_server(body).await;
            let provider = DuckDuckGoApiProvider::with_endpoint(endpoint, Duration::from_secs(1));

            assert!(provider
                .search("wrong types")
                .await
                .expect_err("wrongly typed DuckDuckGo fields must fail")
                .to_string()
                .contains("DuckDuckGo"));
            server.await.expect("provider fixture task");
        }
    }

    #[tokio::test]
    async fn wrong_typed_duckduckgo_metadata_are_provider_errors() {
        for body in [
            r#"{"AbstractText":"","RelatedTopics":[],"Heading":7}"#,
            r#"{"AbstractText":"","RelatedTopics":[],"AbstractSource":[]}"#,
            r#"{"AbstractText":"","RelatedTopics":[],"AbstractURL":null}"#,
        ] {
            let (endpoint, server) = response_server(body).await;
            let provider = DuckDuckGoApiProvider::with_endpoint(endpoint, Duration::from_secs(1));

            assert!(provider
                .search("wrong metadata types")
                .await
                .expect_err("wrongly typed metadata must fail")
                .to_string()
                .contains("DuckDuckGo"));
            server.await.expect("provider fixture task");
        }
    }

    #[tokio::test]
    async fn grouped_duckduckgo_topics_preserve_findings_and_urls() {
        let (endpoint, server) = response_server(
            r#"{"AbstractText":"","RelatedTopics":[{"Name":"Docs","Topics":[{"Text":"Nested finding","FirstURL":"https://docs.example/nested"}]}]}"#,
        )
        .await;
        let provider = DuckDuckGoApiProvider::with_endpoint(endpoint, Duration::from_secs(1));

        let results = provider
            .search("grouped")
            .await
            .expect("valid grouped response");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].snippet, "Nested finding");
        assert_eq!(results[0].url, "https://docs.example/nested");
        server.await.expect("provider fixture task");
    }

    #[tokio::test]
    async fn valid_empty_duckduckgo_response_is_an_available_empty_search() {
        let (endpoint, server) = response_server(r#"{"AbstractText":"","RelatedTopics":[]}"#).await;
        let provider = DuckDuckGoApiProvider::with_endpoint(endpoint, Duration::from_secs(1));

        assert!(provider
            .search("empty")
            .await
            .expect("valid empty response")
            .is_empty());
        server.await.expect("provider fixture task");
    }

    struct UnavailableProvider;

    #[async_trait]
    impl SearchProvider for UnavailableProvider {
        fn name(&self) -> &str {
            "Unavailable fixture"
        }

        async fn search(&self, _query: &str) -> anyhow::Result<Vec<RawSearchResult>> {
            anyhow::bail!("fixture outage")
        }
    }

    #[tokio::test]
    async fn real_duckduckgo_provider_keeps_grouped_url_and_partial_outage_status() {
        let (endpoint, server) = response_server(
            r#"{"AbstractText":"","RelatedTopics":[{"Name":"Docs","Topics":[{"Text":"Nested finding","FirstURL":"https://docs.example/nested"}]}]}"#,
        )
        .await;
        let trust_store = TrustStore::open_in_memory().expect("in-memory trust store");
        let engine = FanoutEngine::with_providers(
            vec![
                Arc::new(DuckDuckGoApiProvider::with_endpoint(
                    endpoint,
                    Duration::from_secs(1),
                )),
                Arc::new(UnavailableProvider),
            ],
            trust_store,
        );
        let report = engine
            .execute_with_status(&[AtomicQuery {
                facet_id: 0,
                sub_query: "Nested finding".to_string(),
                intent: "test".to_string(),
                weight: 1.0,
            }])
            .await;
        let summary = SearchGraphRanker::synthesize_graph_with_status(
            "partial fixture",
            &[],
            &SearchGraphRanker::rank_nodes(report.nodes.clone(), 0.5),
            &report.provider_statuses,
            5,
        );

        assert_eq!(report.nodes.len(), 1);
        assert!(summary.contains("https://docs.example/nested"));
        assert!(summary.contains("some configured search providers were unavailable"));
        assert!(report
            .provider_statuses
            .iter()
            .any(|status| { status.provider == "Unavailable fixture" && !status.available }));
        server.await.expect("provider fixture task");
    }

    #[tokio::test]
    async fn http_200_missing_wikipedia_schema_is_a_provider_error() {
        let (endpoint, server) = response_server(r#"{"query": {}}"#).await;
        let provider = WikipediaProvider::with_endpoint(endpoint, Duration::from_secs(1));

        let error = provider
            .search("malformed")
            .await
            .expect_err("malformed HTTP-200 body must not be an empty success");
        assert!(error.to_string().contains("missing query.search"));
        server.await.expect("provider fixture task");
    }
}
