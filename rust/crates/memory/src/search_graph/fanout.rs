use crate::search_graph::models::{AtomicQuery, SearchNode};
use crate::search_graph::providers::{
    DuckDuckGoApiProvider, DuckDuckGoHtmlProvider, RawSearchResult, SearchProvider,
    WikipediaProvider,
};
use crate::trust::store::{normalize_domain, TrustStore};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinSet;
use tracing::{debug, warn};

/// Parallel asynchronous search execution engine.
pub struct FanoutEngine {
    providers: Vec<Arc<dyn SearchProvider>>,
    trust_store: TrustStore,
    timeout: Duration,
}

impl FanoutEngine {
    /// Creates a new FanoutEngine with default providers and the specified trust store.
    pub fn new(trust_store: TrustStore) -> Self {
        let timeout = Duration::from_millis(3500);
        let providers: Vec<Arc<dyn SearchProvider>> = vec![
            Arc::new(DuckDuckGoApiProvider::new(timeout)),
            Arc::new(DuckDuckGoHtmlProvider::new(timeout)),
            Arc::new(WikipediaProvider::new(timeout)),
        ];

        Self {
            providers,
            trust_store,
            timeout,
        }
    }

    /// Creates a FanoutEngine with a custom list of providers.
    pub fn with_providers(
        providers: Vec<Arc<dyn SearchProvider>>,
        trust_store: TrustStore,
    ) -> Self {
        Self {
            providers,
            trust_store,
            timeout: Duration::from_millis(3500),
        }
    }

    /// Executes parallel search across all atomic queries and configured providers.
    pub async fn execute(&self, atomic_queries: &[AtomicQuery]) -> Vec<SearchNode> {
        let mut join_set = JoinSet::new();

        let timeout = self.timeout;
        for atomic in atomic_queries {
            for provider in &self.providers {
                let p = Arc::clone(provider);
                let sub_query = atomic.sub_query.clone();
                let query_weight = atomic.weight;

                join_set.spawn(async move {
                    let res = tokio::time::timeout(timeout, p.search(&sub_query)).await;

                    match res {
                        Ok(Ok(raw_results)) => raw_results
                            .into_iter()
                            .map(|mut r| {
                                r.relevance *= query_weight;
                                r
                            })
                            .collect::<Vec<RawSearchResult>>(),
                        Ok(Err(e)) => {
                            debug!(
                                "Provider '{}' failed for sub-query '{}': {}",
                                p.name(),
                                sub_query,
                                e
                            );
                            Vec::new()
                        }
                        Err(_) => {
                            warn!(
                                "Provider '{}' timed out for sub-query '{}'",
                                p.name(),
                                sub_query
                            );
                            Vec::new()
                        }
                    }
                });
            }
        }

        let mut raw_aggregated = Vec::new();
        while let Some(res) = join_set.join_next().await {
            if let Ok(results) = res {
                raw_aggregated.extend(results);
            }
        }

        // Deduplicate and enrich with Trust metadata
        self.enrich_and_deduplicate(raw_aggregated)
    }

    fn enrich_and_deduplicate(&self, raw: Vec<RawSearchResult>) -> Vec<SearchNode> {
        let mut seen_urls = HashSet::new();
        let mut seen_snippets = HashSet::new();
        let mut nodes = Vec::new();

        for item in raw {
            let normalized_url = item.url.trim().trim_end_matches('/').to_lowercase();
            let snippet_key = item
                .snippet
                .chars()
                .take(60)
                .collect::<String>()
                .to_lowercase();

            if !normalized_url.is_empty() && seen_urls.contains(&normalized_url) {
                continue;
            }
            if seen_snippets.contains(&snippet_key) {
                continue;
            }

            if !normalized_url.is_empty() {
                seen_urls.insert(normalized_url.clone());
            }
            seen_snippets.insert(snippet_key);

            let domain = normalize_domain(&item.url);
            let trust_record = self
                .trust_store
                .get_domain_trust(&domain)
                .unwrap_or_else(|_| crate::trust::TrustRecord::neutral(domain.clone()));

            nodes.push(SearchNode {
                title: item.title,
                snippet: item.snippet,
                url: item.url,
                domain: trust_record.domain,
                provider: item.provider,
                trust_score: trust_record.trust_score,
                trust_tier: trust_record.tier,
                badge_color: trust_record.badge_color,
                relevance_score: item.relevance,
                composite_rank: 0.0, // Computed in Ranker
            });
        }

        nodes
    }
}
