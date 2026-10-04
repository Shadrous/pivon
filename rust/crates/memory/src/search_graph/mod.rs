pub mod decomposer;
pub mod fanout;
pub mod models;
pub mod providers;
pub mod ranker;
pub mod relevance;

pub use decomposer::QueryDecomposer;
pub use fanout::{rank_search_results, FanoutEngine};
pub use models::{
    AtomicQuery, ProviderStatus, ProviderType, SearchGraphResult, SearchNode, SearchProviderConfig,
    SourceEvidence,
};
pub use providers::{
    parse_unresponsive_engines, DuckDuckGoApiProvider, ProviderSearchReport, RawSearchResult,
    SearchProvider, SearxngProvider, WikipediaProvider,
};
pub use ranker::SearchGraphRanker;
pub use relevance::candidate_relevance;

/// A supported search locale mapped to a Wikipedia language edition.
///
/// Search accepts a language primary subtag plus an optional region subtag,
/// for example `tr` or `tr-TR`. The primary subtag must be in the supported
/// edition list; script subtags and arbitrary BCP 47 extensions are rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchLanguage(String, bool);

impl SearchLanguage {
    /// Parse a supported language code or locale and normalize it to its
    /// lowercase primary language subtag. `None` preserves English defaults.
    pub fn parse(value: Option<&str>) -> anyhow::Result<Self> {
        let Some(value) = value else {
            return Ok(Self::default());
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
            anyhow::bail!("search language must be a supported ISO 639-1/2/3 code, optionally followed by a region (for example 'tr' or 'tr-TR')");
        }
        let primary = primary.to_ascii_lowercase();
        if !SUPPORTED_WIKIPEDIA_LANGUAGES.contains(&primary.as_str()) {
            anyhow::bail!(
                "search language '{primary}' is not a supported Wikipedia language edition"
            );
        }
        Ok(Self(primary, true))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether the caller selected a language explicitly. SearXNG retains its
    /// automatic language behavior when the argument is omitted.
    pub fn is_explicit(&self) -> bool {
        self.1
    }
}

impl Default for SearchLanguage {
    fn default() -> Self {
        Self("en".to_owned(), false)
    }
}

// Explicitly supported editions avoid constructing a plausible-looking host
// for every syntactically valid ISO code, many of which have no Wikipedia.
const SUPPORTED_WIKIPEDIA_LANGUAGES: &[&str] = &[
    "ar", "bg", "bn", "ca", "ceb", "cs", "da", "de", "el", "en", "es", "et", "eu", "fa", "fi",
    "fr", "he", "hi", "hr", "hu", "id", "it", "ja", "ko", "lt", "lv", "ms", "nl", "no", "pl", "pt",
    "ro", "ru", "sk", "sl", "sr", "sv", "th", "tr", "uk", "ur", "vi", "zh",
];

use crate::trust::TrustStore;
use anyhow::Result;
use std::sync::Arc;
use std::time::Instant;
use tracing::info;

/// Admission rule shared by live search evidence and backup validation.
pub fn is_citable_source_url(url: &str) -> bool {
    if url.chars().any(char::is_control) {
        return false;
    }
    reqwest::Url::parse(url).is_ok_and(|parsed| {
        matches!(parsed.scheme(), "http" | "https")
            && parsed.host_str().is_some()
            && parsed.username().is_empty()
            && parsed.password().is_none()
    })
}

/// Stable identifier for a source URL, independent of its provider or result order.
pub fn source_identity(url: &str) -> String {
    use sha2::{Digest, Sha256};
    // URL path and query components are case-sensitive; preserve their bytes.
    // Trimming surrounding whitespace is safe because these are extracted URLs.
    let normalized = url.trim();
    let digest = Sha256::digest(normalized.as_bytes());
    format!(
        "sha256:{}",
        digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    )
}

#[cfg(test)]
mod identity_tests {
    use super::{source_identity, SearchLanguage};

    #[test]
    fn source_identity_preserves_case_sensitive_path_and_query() {
        assert_ne!(
            source_identity("https://example.com/Foo"),
            source_identity("https://example.com/foo")
        );
        assert_ne!(
            source_identity("https://example.com/page?item=A"),
            source_identity("https://example.com/page?item=a")
        );
        assert_eq!(
            source_identity("https://example.com/page"),
            source_identity(" https://example.com/page ")
        );
    }

    #[test]
    fn search_language_normalizes_supported_primary_and_region() {
        assert_eq!(SearchLanguage::parse(Some("TR-tr")).unwrap().as_str(), "tr");
        assert_eq!(SearchLanguage::parse(Some("en")).unwrap().as_str(), "en");
        assert_eq!(SearchLanguage::parse(None).unwrap().as_str(), "en");
    }

    #[test]
    fn search_language_rejects_invalid_or_unsupported_editions() {
        for input in ["", "tr_TR", "tr-TR-evil", "../tr", "tr.wikipedia.org", "xx"] {
            assert!(
                SearchLanguage::parse(Some(input)).is_err(),
                "accepted {input:?}"
            );
        }
    }
}

/// High-level coordinator pipeline for Search & Trust Graph operations.
#[derive(Clone)]
pub struct SearchGraphPipeline {
    fanout: Arc<FanoutEngine>,
    trust_store: TrustStore,
}

impl SearchGraphPipeline {
    /// Creates a SearchGraphPipeline with the provided TrustStore.
    pub fn new(trust_store: TrustStore) -> Self {
        let fanout = Arc::new(FanoutEngine::new(trust_store.clone()));
        Self {
            fanout,
            trust_store,
        }
    }

    /// Open default pipeline backed by `data/db/piertanova.db`.
    pub fn open_default() -> Result<Self> {
        let store = TrustStore::open_default()?;
        Ok(Self::new(store))
    }

    /// Access inner trust store.
    pub fn trust_store(&self) -> &TrustStore {
        &self.trust_store
    }

    /// Execute atomic query decomposition, parallel fanout, trust scoring, and graph synthesis.
    pub async fn execute(
        &self,
        query: &str,
        max_subqueries: usize,
        trust_weight: f64,
    ) -> Result<SearchGraphResult> {
        self.execute_with_language(
            query,
            max_subqueries,
            trust_weight,
            &SearchLanguage::default(),
        )
        .await
    }

    /// Execute search using a validated language edition.
    pub async fn execute_with_language(
        &self,
        query: &str,
        max_subqueries: usize,
        trust_weight: f64,
        language: &SearchLanguage,
    ) -> Result<SearchGraphResult> {
        let start_time = Instant::now();
        info!("Executing Search & Trust Graph for: '{}'", query);

        // 1. Decompose Query into Atomic Facets
        let atomic_queries = QueryDecomposer::decompose(query, max_subqueries);

        // 2. Parallel Multi-Provider Fan-Out
        let report = self
            .fanout
            .execute_with_language(&atomic_queries, language)
            .await;

        // 3. Trust-Weighted Composite Ranking
        let ranked_nodes = SearchGraphRanker::rank_and_deduplicate(report.nodes, trust_weight);
        let total_sources = ranked_nodes.len();

        // 4. Graph Synthesis
        let synthesized_summary = SearchGraphRanker::synthesize_graph_with_status(
            query,
            &atomic_queries,
            &ranked_nodes,
            &report.provider_statuses,
            5, // top 5 citations
        );

        let duration_ms = start_time.elapsed().as_millis() as u64;

        Ok(SearchGraphResult {
            root_query: query.to_string(),
            atomic_queries,
            total_sources_queried: total_sources,
            nodes: ranked_nodes,
            synthesized_summary,
            duration_ms,
            provider_statuses: report.provider_statuses,
        })
    }
}
