use crate::{Tool, ToolCapability, ToolExecutionResult};
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use piertanova_memory::search_graph::providers::RawSearchResult;
use piertanova_memory::{
    candidate_relevance, parse_unresponsive_engines, rank_search_results,
    search_graph::SearchLanguage, TrustStore,
};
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

/// Native web search tool powered by SearXNG and supported JSON APIs with structured source evidence.
pub struct WebSearchTool {
    client: Client,
    trust_store: Option<TrustStore>,
    endpoints: SearchEndpoints,
    trust_weight: f64,
}

#[derive(Clone)]
struct SearchEndpoints {
    searxng: String,
    duckduckgo: String,
    wikipedia: String,
}

impl Default for SearchEndpoints {
    fn default() -> Self {
        Self {
            searxng: "http://127.0.0.1:8888/search".to_string(),
            duckduckgo: "https://api.duckduckgo.com/".to_string(),
            wikipedia: "https://en.wikipedia.org/w/api.php".to_string(),
        }
    }
}

fn parse_duckduckgo_topics(topics: &[Value]) -> Result<Vec<(String, String)>> {
    fn parse_grouped_or_flat(topic: &Value, output: &mut Vec<(String, String)>) -> Result<()> {
        let object = topic
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("DuckDuckGo RelatedTopics entry is not an object"))?;
        if let Some(group_topics) = object.get("Topics") {
            if let Some(name) = object.get("Name") {
                if !name.is_string() {
                    bail!("DuckDuckGo RelatedTopics group Name is not a string");
                }
            }
            let group_topics = group_topics.as_array().ok_or_else(|| {
                anyhow::anyhow!("DuckDuckGo RelatedTopics group Topics is not an array")
            })?;
            if group_topics.is_empty() {
                bail!("DuckDuckGo RelatedTopics group contains no topic entries");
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

fn duckduckgo_optional_string<'a>(data: &'a Value, field: &str) -> Result<Option<&'a str>> {
    data.get(field)
        .map(|value| {
            value
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("DuckDuckGo {field} is not a string"))
        })
        .transpose()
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
            endpoints: SearchEndpoints::default(),
            trust_weight: 0.35,
        }
    }
}

impl WebSearchTool {
    pub fn new(client: Client, trust_store: Option<TrustStore>) -> Self {
        Self {
            client,
            trust_store,
            endpoints: SearchEndpoints::default(),
            trust_weight: 0.35,
        }
    }

    /// Builds the default search tool with persisted domain trust data.
    pub fn with_trust_store(trust_store: TrustStore) -> Self {
        Self {
            trust_store: Some(trust_store),
            ..Self::default()
        }
    }

    pub fn with_trust_store_and_weight(trust_store: TrustStore, trust_weight: f64) -> Self {
        Self {
            trust_store: Some(trust_store),
            trust_weight: trust_weight.clamp(0.0, 1.0),
            ..Self::default()
        }
    }

    fn parse_searxng_candidates(&self, body: &[u8], query: &str) -> Result<Vec<RawSearchResult>> {
        let data: Value = serde_json::from_slice(body).context("invalid SearXNG JSON")?;
        let items = data
            .get("results")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow::anyhow!("SearXNG response is missing results array"))?;
        let mut valid = 0;
        let mut results = Vec::new();
        for item in items {
            let title = item.get("title").and_then(Value::as_str).unwrap_or("");
            let snippet = item.get("content").and_then(Value::as_str).unwrap_or("");
            let url = item.get("url").and_then(Value::as_str).unwrap_or("");
            if !snippet.trim().is_empty() {
                valid += 1;
                if let Some(relevance) = candidate_relevance(query, title, snippet) {
                    results.push(RawSearchResult {
                        title: title.to_owned(),
                        snippet: snippet.to_owned(),
                        url: url.to_owned(),
                        provider: "SearXNG".to_owned(),
                        relevance,
                    });
                }
            }
        }
        if !items.is_empty() && valid == 0 {
            bail!("SearXNG results array contains no valid findings");
        }
        Ok(results)
    }

    fn parse_duckduckgo_candidates(
        &self,
        body: &[u8],
        query: &str,
    ) -> Result<Vec<RawSearchResult>> {
        let data: Value = serde_json::from_slice(body).context("invalid DuckDuckGo JSON")?;
        if data.get("AbstractText").is_none() && data.get("RelatedTopics").is_none() {
            bail!("DuckDuckGo response is missing AbstractText and RelatedTopics");
        }
        let abstract_text = duckduckgo_optional_string(&data, "AbstractText")?;
        let heading = duckduckgo_optional_string(&data, "Heading")?.unwrap_or("DuckDuckGo result");
        let _abstract_source = duckduckgo_optional_string(&data, "AbstractSource")?;
        let abstract_url = duckduckgo_optional_string(&data, "AbstractURL")?.unwrap_or("");
        let topics = data
            .get("RelatedTopics")
            .map(|value| {
                value
                    .as_array()
                    .map(Vec::as_slice)
                    .ok_or_else(|| anyhow::anyhow!("DuckDuckGo RelatedTopics is not an array"))
            })
            .transpose()?
            .unwrap_or(&[]);
        let mut output = Vec::new();
        if let Some(snippet) = abstract_text.filter(|value| !value.trim().is_empty()) {
            if let Some(relevance) = candidate_relevance(query, heading, snippet) {
                output.push(RawSearchResult {
                    title: heading.to_owned(),
                    snippet: snippet.to_owned(),
                    url: abstract_url.to_owned(),
                    provider: "DuckDuckGo API".to_owned(),
                    relevance,
                });
            }
        }
        for (text, url) in parse_duckduckgo_topics(topics)? {
            if let Some(relevance) = candidate_relevance(query, "", &text) {
                output.push(RawSearchResult {
                    title: text.clone(),
                    snippet: text,
                    url,
                    provider: "DuckDuckGo API".to_owned(),
                    relevance,
                });
            }
        }
        Ok(output)
    }

    fn parse_wikipedia_candidates(
        &self,
        body: &[u8],
        query: &str,
        language: &str,
    ) -> Result<Vec<RawSearchResult>> {
        let data: Value = serde_json::from_slice(body).context("invalid Wikipedia JSON")?;
        let items = data
            .get("query")
            .and_then(|query| query.get("search"))
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow::anyhow!("Wikipedia response is missing query.search array"))?;
        let mut valid = 0;
        let mut results = Vec::new();
        for item in items {
            let title = item.get("title").and_then(Value::as_str).unwrap_or("");
            let snippet = item
                .get("snippet")
                .and_then(Value::as_str)
                .unwrap_or("")
                .replace("<span class=\"searchmatch\">", "")
                .replace("</span>", "")
                .replace("&quot;", "\"")
                .replace("&#039;", "'")
                .replace("&amp;", "&");
            if !title.is_empty() && !snippet.is_empty() {
                valid += 1;
                if let Some(relevance) = candidate_relevance(query, title, &snippet) {
                    let url = format!(
                        "https://{}.wikipedia.org/wiki/{}",
                        language,
                        urlencoding::encode(title)
                    );
                    results.push(RawSearchResult {
                        title: title.to_owned(),
                        snippet,
                        url,
                        provider: "Wikipedia".to_owned(),
                        relevance,
                    });
                }
            }
        }
        if !items.is_empty() && valid == 0 {
            bail!("Wikipedia search array contains no valid findings");
        }
        Ok(results)
    }
}

#[async_trait]
impl Tool for WebSearchTool {
    fn name(&self) -> &str {
        "web_search"
    }

    fn description(&self) -> &str {
        "Search the web for current facts, documentation, and external information. Treat provider failures as incomplete coverage; a more specific query does not repair provider connectivity."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Concise search terms for the web lookup."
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
        Ok(self.execute_result(args).await?.output)
    }

    async fn execute_result(&self, args: Value) -> Result<ToolExecutionResult> {
        self.execute_result_with_language(args, &SearchLanguage::default())
            .await
    }
}

impl WebSearchTool {
    pub(crate) async fn execute_result_with_language(
        &self,
        args: Value,
        language: &SearchLanguage,
    ) -> Result<ToolExecutionResult> {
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
        let mut findings: Vec<RawSearchResult> = Vec::new();
        let mut unavailable = Vec::new();
        let mut responsive = 0usize;

        let searx_url = if language.is_explicit() {
            format!(
                "{}?q={}&format=json&language={}",
                self.endpoints.searxng,
                encoded,
                language.as_str()
            )
        } else {
            format!("{}?q={}&format=json", self.endpoints.searxng, encoded)
        };
        match crate::send_public_request(self.client.get(&searx_url), self.name()).await {
            Err(error) if crate::is_policy_revoked(&error) => return Err(error),
            Err(error) => unavailable.push(format!("SearXNG ({error})")),
            Ok(resp) if !resp.status().is_success() => {
                unavailable.push(format!("SearXNG (HTTP {})", resp.status()));
            }
            Ok(resp) => match crate::read_public_response_body(resp, self.name()).await {
                Err(error) if crate::is_policy_revoked(&error) => return Err(error),
                Err(error) => unavailable.push(format!("SearXNG ({error})")),
                Ok(body) => match self.parse_searxng_candidates(&body, query) {
                    Ok(results) => {
                        let data: Value =
                            serde_json::from_slice(&body).context("invalid SearXNG JSON")?;
                        match parse_unresponsive_engines(&data) {
                            Ok(engines) if engines.is_empty() => responsive += 1,
                            Ok(engines) => unavailable.push(format!(
                                "SearXNG (unresponsive engines: {})",
                                engines.join(", ")
                            )),
                            Err(error) => unavailable.push(format!("SearXNG ({error})")),
                        }
                        findings.extend(results);
                    }
                    Err(error) => unavailable.push(format!("SearXNG ({error})")),
                },
            },
        }

        let api_url = format!(
            "{}?q={}&format=json&no_html=1&skip_disambig=1",
            self.endpoints.duckduckgo, encoded
        );
        match crate::send_public_request(self.client.get(&api_url), self.name()).await {
            Err(error) if crate::is_policy_revoked(&error) => return Err(error),
            Err(error) => unavailable.push(format!("DuckDuckGo API ({error})")),
            Ok(resp) if !resp.status().is_success() => {
                unavailable.push(format!("DuckDuckGo API (HTTP {})", resp.status()));
            }
            Ok(resp) => match crate::read_public_response_body(resp, self.name()).await {
                Err(error) if crate::is_policy_revoked(&error) => return Err(error),
                Err(error) => unavailable.push(format!("DuckDuckGo API ({error})")),
                Ok(body) => match self.parse_duckduckgo_candidates(&body, query) {
                    Ok(results) => {
                        responsive += 1;
                        findings.extend(results);
                    }
                    Err(error) => unavailable.push(format!("DuckDuckGo API ({error})")),
                },
            },
        }

        let wiki_url = format!(
            "{}?action=query&list=search&srsearch={}&utf8=1&format=json",
            self.endpoints.wikipedia.replace(
                "en.wikipedia.org",
                &format!("{}.wikipedia.org", language.as_str())
            ),
            encoded
        );
        match crate::send_public_request(self.client.get(&wiki_url), self.name()).await {
            Err(error) if crate::is_policy_revoked(&error) => return Err(error),
            Err(error) => unavailable.push(format!("Wikipedia ({error})")),
            Ok(resp) if !resp.status().is_success() => {
                unavailable.push(format!("Wikipedia (HTTP {})", resp.status()));
            }
            Ok(resp) => match crate::read_public_response_body(resp, self.name()).await {
                Err(error) if crate::is_policy_revoked(&error) => return Err(error),
                Err(error) => unavailable.push(format!("Wikipedia ({error})")),
                Ok(body) => {
                    match self.parse_wikipedia_candidates(&body, query, language.as_str()) {
                        Ok(results) => {
                            responsive += 1;
                            findings.extend(results);
                        }
                        Err(error) => unavailable.push(format!("Wikipedia ({error})")),
                    }
                }
            },
        }

        findings
            .retain(|finding| piertanova_memory::search_graph::is_citable_source_url(&finding.url));
        if !findings.is_empty() {
            let trust_store = match &self.trust_store {
                Some(store) => store.clone(),
                None => TrustStore::open_in_memory()?,
            };
            let ranked = rank_search_results(findings, trust_store, self.trust_weight);
            let sources = ranked
                .iter()
                .take(5)
                .map(|node| node.source_evidence())
                .collect::<Vec<_>>();
            let rendered = ranked
                .iter()
                .take(5)
                .map(|node| {
                    format!(
                        "• **{}**\n  {}\n  URL: {}",
                        node.title, node.snippet, node.url
                    )
                })
                .collect::<Vec<_>>();
            let mut output = format!(
                "Search Results for '{}':\n\n{}",
                query,
                rendered.join("\n\n")
            );
            if !unavailable.is_empty() {
                output.push_str(&format!(
                    "\n\n⚠️ Partial search: some configured providers or engines reported errors: {}. Available source findings are shown above.",
                    unavailable.join(", ")
                ));
            }
            return Ok(ToolExecutionResult {
                output,
                exit_code: None,
                sources,
            });
        }
        if responsive == 0 {
            return Ok(ToolExecutionResult::text(format!(
                "Search unavailable for '{}': all configured providers failed ({}).",
                query,
                unavailable.join(", ")
            )));
        }
        if !unavailable.is_empty() {
            return Ok(ToolExecutionResult::text(format!(
                "Search coverage incomplete for '{}': no eligible source findings were found. Some configured providers or engines reported errors: {}; provider errors limited this search, so these results do not establish that information is absent.",
                query,
                unavailable.join(", ")
            )));
        }
        Ok(ToolExecutionResult::text(format!(
            "No source findings matched '{}' in this search.",
            query
        )))
    }
}

#[cfg(test)]
mod tests;
