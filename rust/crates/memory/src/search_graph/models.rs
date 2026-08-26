use serde::{Deserialize, Serialize};

/// Type of search provider backend
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProviderType {
    DuckDuckGoApi,
    DuckDuckGoHtml,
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
}
