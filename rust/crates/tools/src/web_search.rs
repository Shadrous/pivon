use crate::{Tool, ToolCapability, ToolCompletion, ToolExecutionResult};
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use pivon_memory::sources::{
    is_citable_source_url, source_identity, truncate_source_preview, MAX_SOURCE_SNIPPET_BYTES,
    MAX_SOURCE_TITLE_BYTES,
};
use pivon_memory::{
    calculate_composite_rank_score, normalize_domain, SourceEvidence, TrustRecord, TrustStore,
};
use reqwest::Client;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::time::Duration;
use tracing::info;

/// Validate an optional ISO 639-1/2/3 language code (with optional region) for SearXNG.
fn validate_search_language(value: Option<&str>) -> Result<Option<String>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let mut parts = value.split('-');
    let primary = parts.next().unwrap_or_default();
    let region = parts.next();
    if parts.next().is_some()
        || !(primary.len() == 2 || primary.len() == 3)
        || !primary.bytes().all(|byte| byte.is_ascii_alphabetic())
        || region.is_some_and(|part| {
            !(part.len() == 2 && part.bytes().all(|byte| byte.is_ascii_alphabetic())
                || part.len() == 3 && part.bytes().all(|byte| byte.is_ascii_digit()))
        })
    {
        bail!(
            "search language must be a valid ISO 639-1/2/3 code, optionally followed by a region (for example 'tr' or 'tr-TR')"
        );
    }
    Ok(Some(primary.to_ascii_lowercase()))
}

struct RawSearchResult {
    title: String,
    snippet: String,
    url: String,
    relevance: f64,
}

struct RankedFinding {
    title: String,
    snippet: String,
    url: String,
    relevance_score: f64,
    rank_score: f64,
    evidence: SourceEvidence,
}

/// One model-facing web search tool backed by SearXNG, source trust scoring,
/// and local page reading.
pub struct SearchTool {
    client: Client,
    trust_store: Option<TrustStore>,
    searxng_endpoint: String,
    trust_weight: f64,
}

impl Default for SearchTool {
    fn default() -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(5))
            .user_agent("Pivon/1.0 (local-ai-assistant)")
            .redirect(crate::public_network_redirect_policy())
            .build()
            .expect("failed to build hardened search HTTP client");
        Self {
            client,
            trust_store: None,
            searxng_endpoint: "http://127.0.0.1:8888/search".to_string(),
            trust_weight: 0.35,
        }
    }
}

impl SearchTool {
    pub fn with_trust_store_and_weight(trust_store: TrustStore, trust_weight: f64) -> Self {
        Self {
            trust_store: Some(trust_store),
            trust_weight: trust_weight.clamp(0.0, 1.0),
            ..Self::default()
        }
    }

    pub fn with_default_trust_weight(trust_weight: f64) -> Self {
        Self {
            trust_weight: trust_weight.clamp(0.0, 1.0),
            ..Self::default()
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
            let has_citable_title = is_citable_source_url(url) && !title.trim().is_empty();
            if !snippet.trim().is_empty() || has_citable_title {
                valid += 1;
                if let Some(relevance) = candidate_relevance(query, title, snippet) {
                    results.push(RawSearchResult {
                        title: title.to_owned(),
                        snippet: snippet.to_owned(),
                        url: url.to_owned(),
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

    fn rank_and_deduplicate(&self, raw: Vec<RawSearchResult>) -> Result<Vec<RankedFinding>> {
        let trust_store = match &self.trust_store {
            Some(store) => store.clone(),
            None => TrustStore::open_in_memory()?,
        };
        let mut ranked = Vec::new();
        for item in raw {
            if !is_citable_source_url(&item.url) {
                continue;
            }
            let domain = normalize_domain(&item.url);
            let trust_record = trust_store
                .get_domain_trust(&domain)
                .unwrap_or_else(|_| TrustRecord::neutral(domain.clone()));
            let (domain_preference, preference_available) = trust_store
                .get_domain_preference(&domain)
                .map(|pref| (pref.map(|v| v.preference), true))
                .unwrap_or((None, false));
            let domain_prior_score = trust_store
                .get_domain_prior_score(&domain)
                .ok()
                .flatten()
                .unwrap_or(trust_record.trust_score);
            let rank_score = (calculate_composite_rank_score(
                item.relevance,
                trust_record.trust_score,
                self.trust_weight,
            ) + f64::from(domain_preference.unwrap_or_default()) * 0.08)
                .clamp(0.0, 1.0);
            let evidence = SourceEvidence {
                source_id: source_identity(&item.url),
                url: item.url.clone(),
                title: truncate_source_preview(&item.title, MAX_SOURCE_TITLE_BYTES),
                snippet: truncate_source_preview(&item.snippet, MAX_SOURCE_SNIPPET_BYTES),
                domain: trust_record.domain,
                provider: "SearXNG".to_owned(),
                relevance_score: item.relevance,
                rank_score,
                domain_prior_score,
                legacy_rating_count: trust_record.total_ratings,
                domain_preference,
                preference_available,
            };
            ranked.push(RankedFinding {
                title: item.title,
                snippet: item.snippet,
                url: item.url,
                relevance_score: item.relevance,
                rank_score,
                evidence,
            });
        }

        ranked.sort_by(|a, b| {
            b.rank_score
                .partial_cmp(&a.rank_score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    b.relevance_score
                        .partial_cmp(&a.relevance_score)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| a.url.cmp(&b.url))
                .then_with(|| a.title.cmp(&b.title))
                .then_with(|| a.snippet.cmp(&b.snippet))
        });

        let mut seen_urls = HashSet::new();
        let mut seen_snippets = HashSet::new();
        Ok(ranked
            .into_iter()
            .filter(|finding| {
                let url_id = &finding.evidence.source_id;
                if !url_id.is_empty() && seen_urls.contains(url_id) {
                    return false;
                }
                // Snippet dedup only applies to an actually present
                // snippet. Title-only results have an empty (or
                // whitespace-only) snippet, whose key would be ""/blank
                // for every such result, dropping distinct sources
                // against each other. Distinct non-empty URLs are
                // therefore deduplicated on URL alone in that case;
                // the first-60-chars snippet key still removes true
                // (non-empty snippet) duplicates across distinct URLs.
                let snippet_is_empty = finding.snippet.trim().is_empty();
                let snippet_key: String = finding
                    .snippet
                    .chars()
                    .take(60)
                    .collect::<String>()
                    .to_lowercase();
                if !snippet_is_empty && seen_snippets.contains(&snippet_key) {
                    return false;
                }
                if !url_id.is_empty() {
                    seen_urls.insert(url_id.clone());
                }
                if !snippet_is_empty {
                    seen_snippets.insert(snippet_key);
                }
                true
            })
            .collect())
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
        let (query, language) = Self::parse(&args)?;
        let mut result = self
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

impl SearchTool {
    pub(crate) async fn execute_result_with_language(
        &self,
        args: Value,
        language: Option<&str>,
    ) -> Result<ToolExecutionResult> {
        let policy = crate::ToolExecutionPolicy::current();
        if !policy.allows(ToolCapability::PublicNetwork) {
            return Err(policy.blocked_error(self.name(), ToolCapability::PublicNetwork));
        }

        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'query' argument in search call"))?;

        if query.trim().is_empty() {
            bail!("Query cannot be empty.");
        }

        info!("Executing web search for: '{}'", query);
        let encoded = urlencoding::encode(query.trim());
        let mut findings: Vec<RawSearchResult> = Vec::new();
        let mut unavailable = Vec::new();
        let mut responsive = 0usize;

        let searx_url = match language {
            Some(lang) => format!(
                "{}?q={}&format=json&language={}",
                self.searxng_endpoint, encoded, lang
            ),
            None => format!("{}?q={}&format=json", self.searxng_endpoint, encoded),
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

        let ranked = self.rank_and_deduplicate(findings)?;
        if !ranked.is_empty() {
            let sources = ranked
                .iter()
                .take(5)
                .map(|finding| finding.evidence.clone())
                .collect::<Vec<_>>();
            let rendered = ranked
                .iter()
                .take(5)
                .map(|finding| {
                    format!(
                        "• **{}**\n  {}\n  URL: {}",
                        finding.title, finding.snippet, finding.url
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
                completion: Some(search_completion(
                    ranked.len(),
                    responsive,
                    unavailable.is_empty(),
                )),
            });
        }
        if responsive == 0 {
            return Ok(ToolExecutionResult::with_completion(
                format!(
                    "Search unavailable for '{}': all configured providers failed ({}).",
                    query,
                    unavailable.join(", ")
                ),
                search_completion(0, responsive, unavailable.is_empty()),
            ));
        }
        if !unavailable.is_empty() {
            return Ok(ToolExecutionResult::with_completion(
                format!(
                    "Search coverage incomplete for '{}': no eligible source findings were found. Some configured providers or engines reported errors: {}; provider errors limited this search, so these results do not establish that information is absent.",
                    query,
                    unavailable.join(", ")
                ),
                search_completion(0, responsive, unavailable.is_empty()),
            ));
        }
        Ok(ToolExecutionResult::with_completion(
            format!("No source findings matched '{}' in this search.", query),
            search_completion(0, responsive, unavailable.is_empty()),
        ))
    }
}

/// Classify one web-search invocation from its observed provider coverage.
/// Findings with full coverage are a concrete success; findings with some
/// provider errors are partial; zero findings after provider errors are
/// unavailable (not a valid empty lookup); zero findings with full coverage
/// are a completed-empty lookup.
fn search_completion(found: usize, responsive: usize, unavailable_empty: bool) -> ToolCompletion {
    if found > 0 {
        if unavailable_empty {
            ToolCompletion::ConcreteSuccess
        } else {
            ToolCompletion::Partial
        }
    } else if responsive == 0 || !unavailable_empty {
        ToolCompletion::Unavailable
    } else {
        ToolCompletion::CompletedEmpty
    }
}

fn parse_unresponsive_engines(data: &Value) -> Result<Vec<String>> {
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

fn terms(text: &str) -> HashSet<String> {
    const STOP: &[&str] = &[
        "a", "an", "and", "are", "as", "at", "be", "been", "being", "by", "can", "could", "did",
        "do", "does", "for", "from", "had", "has", "have", "he", "her", "his", "how", "i", "in",
        "is", "it", "its", "of", "on", "or", "she", "that", "the", "their", "them", "there",
        "these", "they", "this", "those", "to", "was", "we", "were", "what", "when", "where",
        "which", "who", "why", "will", "with", "would", "you", "your",
    ];
    let mut result = HashSet::new();
    let mut token = String::new();
    let mut push = |token: &mut String| {
        if token.chars().count() > 1 && !STOP.contains(&token.as_str()) {
            result.insert(token.clone());
        }
        token.clear();
    };
    for character in text.chars().flat_map(char::to_lowercase) {
        let character = match character {
            'ı' => 'i',
            'ç' => 'c',
            'ğ' => 'g',
            'ö' => 'o',
            'ş' => 's',
            'ü' => 'u',
            _ => character,
        };
        if character.is_alphanumeric() {
            token.push(character);
        } else {
            push(&mut token);
        }
    }
    push(&mut token);
    result
}

fn candidate_relevance(query: &str, title: &str, snippet: &str) -> Option<f64> {
    let query_terms = terms(query);
    if query_terms.is_empty() {
        return Some(1.0);
    }
    let text = format!("{title} {snippet}");
    let result_terms = terms(&text);
    let matches = query_terms
        .iter()
        .filter(|term| result_terms.contains(*term))
        .count();
    let required = if query_terms.len() == 1 {
        1
    } else {
        2.max(query_terms.len().div_ceil(2))
    };
    (matches >= required).then_some(matches as f64 / query_terms.len() as f64)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod completion_tests {
    use super::*;

    #[test]
    fn search_completion_distinguishes_hit_partial_unavailable_and_empty() {
        assert_eq!(
            search_completion(3, 1, true),
            ToolCompletion::ConcreteSuccess
        );
        assert_eq!(search_completion(3, 1, false), ToolCompletion::Partial);
        assert_eq!(search_completion(0, 0, false), ToolCompletion::Unavailable);
        assert_eq!(search_completion(0, 1, false), ToolCompletion::Unavailable);
        assert_eq!(
            search_completion(0, 1, true),
            ToolCompletion::CompletedEmpty
        );
        assert_eq!(search_completion(0, 0, true), ToolCompletion::Unavailable);
    }

    fn raw_result(title: &str, snippet: &str, url: &str, relevance: f64) -> RawSearchResult {
        RawSearchResult {
            title: title.to_string(),
            snippet: snippet.to_string(),
            url: url.to_string(),
            relevance,
        }
    }

    #[test]
    fn title_only_results_with_distinct_urls_are_not_deduped_on_empty_snippet() {
        // Regression: every empty snippet keyed to "", so the second and
        // later title-only sources were dropped as "duplicates".
        let ranked = SearchTool::default()
            .rank_and_deduplicate(vec![
                raw_result("Alpha", "", "https://a.example/1", 0.9),
                raw_result("Beta", "", "https://b.example/2", 0.8),
                raw_result("Gamma", "   ", "https://c.example/3", 0.7),
            ])
            .expect("dedup succeeds");
        assert_eq!(ranked.len(), 3);
        let urls: std::collections::HashSet<&str> =
            ranked.iter().map(|f| f.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://a.example/1",
                "https://b.example/2",
                "https://c.example/3"
            ]
            .into_iter()
            .collect()
        );
    }

    #[test]
    fn true_duplicates_still_removed_by_url_and_nonempty_snippet() {
        let ranked = SearchTool::default()
            .rank_and_deduplicate(vec![
                // Same URL twice: deduped on URL, stronger (sorted first) kept.
                raw_result("Stronger same-url", "unique one", "https://same.example/x", 0.9),
                raw_result("Weaker same-url", "unique two", "https://same.example/x", 0.8),
                // Distinct URLs, identical non-empty snippet: still a
                // true duplicate via the snippet key.
                raw_result(
                    "Syndicated A",
                    "identical syndicated snippet text",
                    "https://d.example/story",
                    0.85,
                ),
                raw_result(
                    "Syndicated B",
                    "identical syndicated snippet text",
                    "https://e.example/story",
                    0.75,
                ),
            ])
            .expect("dedup succeeds");
        assert_eq!(ranked.len(), 2);
        let same = ranked
            .iter()
            .find(|f| f.url == "https://same.example/x")
            .expect("same-url finding kept");
        assert_eq!(same.title, "Stronger same-url");
        assert!(ranked.iter().any(|f| f.url == "https://d.example/story"));
        assert!(!ranked.iter().any(|f| f.url == "https://e.example/story"));
    }

    #[test]
    fn missing_url_results_stay_uncited() {
        // Missing/invalid URLs are filtered in rank_and_deduplicate before
        // any SourceEvidence is built, and execute builds `sources` only
        // from ranked findings, so no citation can be fabricated for them.
        let ranked = SearchTool::default()
            .rank_and_deduplicate(vec![
                raw_result("Bad", "", "", 1.0),
                raw_result("Bad 2", "some snippet", "javascript:alert(1)", 1.0),
            ])
            .expect("dedup succeeds");
        assert!(ranked.is_empty());
    }
}
