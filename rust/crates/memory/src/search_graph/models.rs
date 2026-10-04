use serde::{Deserialize, Serialize};

pub const MAX_SOURCE_TITLE_BYTES: usize = 2_000;
pub const MAX_SOURCE_SNIPPET_BYTES: usize = 8_000;

fn source_preview(text: &str, max_bytes: usize) -> String {
    let mut end = text.len().min(max_bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Source data retained independently from model-facing search prose.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SourceEvidence {
    pub source_id: String,
    pub url: String,
    pub title: String,
    pub snippet: String,
    pub domain: String,
    pub provider: String,
    pub relevance_score: f64,
    pub rank_score: f64,
    pub domain_prior_score: f64,
    /// Aggregate legacy ratings whose individual origin may be unknown.
    pub legacy_rating_count: i64,
    pub domain_preference: Option<i8>,
    pub preference_available: bool,
}

/// Type of search provider backend
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProviderType {
    DuckDuckGoApi,
    Wikipedia,
    Searxng,
    CustomHttp,
}

/// Provider configuration entry
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchProviderConfig {
    pub provider_type: ProviderType,
    pub name: String,
    pub endpoint: Option<String>,
    pub api_key: Option<String>,
    pub enabled: bool,
    pub timeout_ms: u64,
}

impl Default for SearchProviderConfig {
    fn default() -> Self {
        Self {
            provider_type: ProviderType::DuckDuckGoApi,
            name: "DuckDuckGo Instant Answer".to_string(),
            endpoint: None,
            api_key: None,
            enabled: true,
            timeout_ms: 3500,
        }
    }
}

/// An atomic decomposed sub-query facet
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AtomicQuery {
    pub facet_id: usize,
    pub sub_query: String,
    pub intent: String,
    pub weight: f64,
}

/// A search result node with domain attribution and trust metadata
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SearchNode {
    pub title: String,
    pub snippet: String,
    pub url: String,
    pub domain: String,
    pub provider: String,
    pub trust_score: f64,
    pub trust_tier: String,
    pub badge_color: String,
    pub relevance_score: f64,
    pub composite_rank: f64,
    /// Count of persisted aggregate ratings with unknown provenance, excluding curated prior strength.
    pub feedback_count: i64,
    pub domain_prior_score: f64,
    pub domain_preference: Option<i8>,
    pub preference_available: bool,
}

impl SearchNode {
    pub fn source_evidence(&self) -> SourceEvidence {
        SourceEvidence {
            source_id: crate::search_graph::source_identity(&self.url),
            url: self.url.clone(),
            title: source_preview(&self.title, MAX_SOURCE_TITLE_BYTES),
            snippet: source_preview(&self.snippet, MAX_SOURCE_SNIPPET_BYTES),
            domain: self.domain.clone(),
            provider: self.provider.clone(),
            relevance_score: self.relevance_score,
            rank_score: self.composite_rank,
            domain_prior_score: self.domain_prior_score,
            legacy_rating_count: self.feedback_count,
            domain_preference: self.domain_preference,
            preference_available: self.preference_available,
        }
    }
}

/// Availability and result count for one configured provider in a fan-out.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProviderStatus {
    pub provider: String,
    pub available: bool,
    pub result_count: usize,
}

impl ProviderStatus {
    pub fn with_results(provider: impl Into<String>, result_count: usize) -> Self {
        Self {
            provider: provider.into(),
            available: true,
            result_count,
        }
    }

    pub fn unavailable(provider: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            available: false,
            result_count: 0,
        }
    }
}

/// Result of a complete Search Graph execution
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SearchGraphResult {
    pub root_query: String,
    pub atomic_queries: Vec<AtomicQuery>,
    pub total_sources_queried: usize,
    pub nodes: Vec<SearchNode>,
    pub synthesized_summary: String,
    pub duration_ms: u64,
    pub provider_statuses: Vec<ProviderStatus>,
}
