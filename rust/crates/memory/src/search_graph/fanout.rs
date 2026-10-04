use crate::search_graph::candidate_relevance;
use crate::search_graph::models::{AtomicQuery, ProviderStatus, SearchNode};
use crate::search_graph::providers::{
    DuckDuckGoApiProvider, RawSearchResult, SearchProvider, SearxngProvider, WikipediaProvider,
};
use crate::search_graph::ranker::SearchGraphRanker;
use crate::search_graph::SearchLanguage;
use crate::trust::store::{normalize_domain, TrustStore};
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

#[derive(Debug)]
pub struct FanoutReport {
    pub nodes: Vec<SearchNode>,
    pub provider_statuses: Vec<ProviderStatus>,
}

impl FanoutEngine {
    /// Creates a new FanoutEngine with default providers and the specified trust store.
    pub fn new(trust_store: TrustStore) -> Self {
        let timeout = Duration::from_millis(3500);
        let providers: Vec<Arc<dyn SearchProvider>> = vec![
            Arc::new(SearxngProvider::default_local()),
            Arc::new(DuckDuckGoApiProvider::new(timeout)),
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
        self.execute_with_status(atomic_queries).await.nodes
    }

    /// Execute fan-out while retaining provider health separately from source findings.
    pub async fn execute_with_status(&self, atomic_queries: &[AtomicQuery]) -> FanoutReport {
        self.execute_with_language(atomic_queries, &SearchLanguage::default())
            .await
    }

    /// Execute fan-out using one validated language across locale-aware providers.
    pub async fn execute_with_language(
        &self,
        atomic_queries: &[AtomicQuery],
        language: &SearchLanguage,
    ) -> FanoutReport {
        let mut join_set = JoinSet::new();

        let timeout = self.timeout;
        for atomic in atomic_queries {
            for provider in &self.providers {
                let p = Arc::clone(provider);
                let provider_name = p.name().to_string();
                let sub_query = atomic.sub_query.clone();
                let query_weight = atomic.weight;
                let language = language.clone();

                join_set.spawn(async move {
                    let res = tokio::time::timeout(
                        timeout,
                        p.search_report_with_language(&sub_query, &language),
                    )
                    .await;

                    match res {
                        Ok(Ok(report)) => (
                            provider_name,
                            report.available,
                            report
                                .results
                                .into_iter()
                                .filter_map(|mut result| {
                                    let relevance = candidate_relevance(
                                        &sub_query,
                                        &result.title,
                                        &result.snippet,
                                    )?;
                                    result.relevance = relevance * query_weight;
                                    Some(result)
                                })
                                .collect::<Vec<RawSearchResult>>(),
                        ),
                        Ok(Err(e)) => {
                            debug!(
                                "Provider '{}' failed for sub-query '{}': {}",
                                p.name(),
                                sub_query,
                                e
                            );
                            (provider_name, false, Vec::new())
                        }
                        Err(_) => {
                            warn!(
                                "Provider '{}' timed out for sub-query '{}'",
                                p.name(),
                                sub_query
                            );
                            (provider_name, false, Vec::new())
                        }
                    }
                });
            }
        }

        let mut raw_aggregated = Vec::new();
        let mut provider_statuses = std::collections::BTreeMap::<String, ProviderStatus>::new();
        while let Some(res) = join_set.join_next().await {
            if let Ok((provider, available, results)) = res {
                let status = provider_statuses
                    .entry(provider.clone())
                    .or_insert_with(|| {
                        if available {
                            ProviderStatus::with_results(provider.clone(), 0)
                        } else {
                            ProviderStatus::unavailable(provider.clone())
                        }
                    });
                status.available &= available;
                status.result_count += results.len();
                raw_aggregated.extend(results);
            }
        }

        FanoutReport {
            nodes: self.enrich_candidates(raw_aggregated),
            provider_statuses: provider_statuses.into_values().collect(),
        }
    }

    fn enrich_candidates(&self, raw: Vec<RawSearchResult>) -> Vec<SearchNode> {
        let mut nodes = Vec::new();

        for item in raw {
            if !crate::search_graph::is_citable_source_url(&item.url) {
                continue;
            }
            let domain = normalize_domain(&item.url);
            let trust_record = self
                .trust_store
                .get_domain_trust(&domain)
                .unwrap_or_else(|_| crate::trust::TrustRecord::neutral(domain.clone()));
            let (domain_preference, preference_available) = self
                .trust_store
                .get_domain_preference(&domain)
                .map(|preference| (preference.map(|value| value.preference), true))
                .unwrap_or((None, false));
            let domain_prior_score = self
                .trust_store
                .get_domain_prior_score(&domain)
                .ok()
                .flatten()
                .unwrap_or(trust_record.trust_score);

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
                feedback_count: trust_record.total_ratings,
                domain_prior_score,
                domain_preference,
                preference_available,
            });
        }

        nodes
    }
}

/// Enrich and fully rank provider candidates before a caller applies a result cap.
pub fn rank_search_results(
    raw: Vec<RawSearchResult>,
    trust_store: TrustStore,
    trust_weight: f64,
) -> Vec<SearchNode> {
    let engine = FanoutEngine::with_providers(Vec::new(), trust_store);
    SearchGraphRanker::rank_and_deduplicate(engine.enrich_candidates(raw), trust_weight)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search_graph::models::ProviderStatus;
    use async_trait::async_trait;

    struct FixtureProvider {
        provider: &'static str,
        results: Option<Vec<RawSearchResult>>,
    }

    struct LanguageFixtureProvider(Arc<std::sync::Mutex<Option<String>>>);

    #[async_trait]
    impl SearchProvider for LanguageFixtureProvider {
        fn name(&self) -> &str {
            "Language fixture"
        }

        async fn search(&self, _query: &str) -> anyhow::Result<Vec<RawSearchResult>> {
            Ok(Vec::new())
        }

        async fn search_with_language(
            &self,
            query: &str,
            language: &SearchLanguage,
        ) -> anyhow::Result<Vec<RawSearchResult>> {
            *self.0.lock().unwrap() = Some(format!("{}|{}", query, language.as_str()));
            Ok(Vec::new())
        }
    }

    #[async_trait]
    impl SearchProvider for FixtureProvider {
        fn name(&self) -> &str {
            self.provider
        }

        async fn search(&self, _query: &str) -> anyhow::Result<Vec<RawSearchResult>> {
            self.results
                .clone()
                .ok_or_else(|| anyhow::anyhow!("fixture provider unavailable"))
        }
    }

    fn query() -> AtomicQuery {
        AtomicQuery {
            facet_id: 0,
            sub_query: "fixture query".to_string(),
            intent: "fixture".to_string(),
            weight: 1.0,
        }
    }

    #[tokio::test]
    async fn fanout_propagates_normalized_language_without_rewriting_query() {
        let received = Arc::new(std::sync::Mutex::new(None));
        let engine = FanoutEngine::with_providers(
            vec![Arc::new(LanguageFixtureProvider(received.clone()))],
            TrustStore::open_in_memory().unwrap(),
        );
        engine
            .execute_with_language(
                &[AtomicQuery {
                    facet_id: 0,
                    sub_query: "Atatürk'ün boyu kaçtı".to_owned(),
                    intent: "fixture".to_owned(),
                    weight: 1.0,
                }],
                &SearchLanguage::parse(Some("tr-TR")).unwrap(),
            )
            .await;
        assert_eq!(
            received.lock().unwrap().as_deref(),
            Some("Atatürk'ün boyu kaçtı|tr")
        );
    }

    fn source(url: &str) -> RawSearchResult {
        RawSearchResult {
            title: "Fixture query source".to_string(),
            snippet: "Fixture snippet".to_string(),
            url: url.to_string(),
            provider: "SearXNG".to_string(),
            relevance: 0.8,
        }
    }

    #[tokio::test]
    async fn fanout_keeps_provider_health_separate_from_source_results() {
        let store = TrustStore::open_in_memory().expect("in-memory trust store");
        let engine = FanoutEngine::with_providers(
            vec![
                Arc::new(FixtureProvider {
                    provider: "SearXNG",
                    results: Some(vec![source("https://fixture.example/source")]),
                }),
                Arc::new(FixtureProvider {
                    provider: "Wikipedia",
                    results: None,
                }),
            ],
            store,
        );

        let report = engine.execute_with_status(&[query()]).await;

        assert_eq!(report.nodes.len(), 1);
        assert_eq!(report.provider_statuses.len(), 2);
        assert_eq!(
            report.provider_statuses,
            vec![
                ProviderStatus::with_results("SearXNG", 1),
                ProviderStatus::unavailable("Wikipedia"),
            ]
        );
    }

    #[tokio::test]
    async fn fanout_distinguishes_valid_empty_from_unavailable() {
        let store = TrustStore::open_in_memory().expect("in-memory trust store");
        let engine = FanoutEngine::with_providers(
            vec![
                Arc::new(FixtureProvider {
                    provider: "SearXNG",
                    results: Some(Vec::new()),
                }),
                Arc::new(FixtureProvider {
                    provider: "Wikipedia",
                    results: None,
                }),
            ],
            store,
        );

        let report = engine.execute_with_status(&[query()]).await;

        assert!(report.nodes.is_empty());
        assert_eq!(
            report.provider_statuses,
            vec![
                ProviderStatus::with_results("SearXNG", 0),
                ProviderStatus::unavailable("Wikipedia"),
            ]
        );
    }

    #[tokio::test]
    async fn fanout_rejects_uncitable_links_from_any_provider() {
        let engine = FanoutEngine::with_providers(
            vec![Arc::new(FixtureProvider {
                provider: "custom",
                results: Some(
                    [
                        "",
                        "not a URL",
                        "file:///fixture",
                        "https://user:secret@example.com/answer",
                    ]
                    .into_iter()
                    .map(source)
                    .collect(),
                ),
            })],
            TrustStore::open_in_memory().unwrap(),
        );
        let report = engine.execute_with_status(&[query()]).await;
        assert!(report.nodes.is_empty());
        assert!(report.provider_statuses[0].available);
    }

    #[tokio::test]
    async fn fanout_source_dedup_preserves_case_sensitive_url_paths() {
        let store = TrustStore::open_in_memory().expect("in-memory trust store");
        let engine = FanoutEngine::with_providers(
            vec![Arc::new(FixtureProvider {
                provider: "SearXNG",
                results: Some(vec![
                    RawSearchResult {
                        snippet: "First case-sensitive path result".to_owned(),
                        ..source("https://fixture.example/Foo")
                    },
                    RawSearchResult {
                        snippet: "Second case-sensitive path result".to_owned(),
                        ..source("https://fixture.example/foo")
                    },
                ]),
            })],
            store,
        );

        let report = engine.execute_with_status(&[query()]).await;
        let deduplicated = SearchGraphRanker::rank_and_deduplicate(report.nodes, 0.0);
        let urls = deduplicated
            .iter()
            .map(|node| node.url.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            urls,
            vec!["https://fixture.example/Foo", "https://fixture.example/foo"]
        );
    }

    #[tokio::test]
    async fn deep_fanout_keeps_strongest_same_url_candidate_independent_of_input_order() {
        let weak = RawSearchResult {
            title: "Rust ownership".to_owned(),
            snippet: "Rust basics".to_owned(),
            url: "https://rust.example/ownership".to_owned(),
            provider: "Fixture".to_owned(),
            relevance: 0.8,
        };
        let strong = RawSearchResult {
            title: "Rust ownership and borrowing".to_owned(),
            snippet: "Borrowing rules in Rust".to_owned(),
            url: weak.url.clone(),
            provider: "Fixture".to_owned(),
            relevance: 0.8,
        };
        for candidates in [vec![weak.clone(), strong.clone()], vec![strong, weak]] {
            let engine = FanoutEngine::with_providers(
                vec![Arc::new(FixtureProvider {
                    provider: "Fixture",
                    results: Some(candidates),
                })],
                TrustStore::open_in_memory().unwrap(),
            );
            let report = engine
                .execute_with_status(&[AtomicQuery {
                    facet_id: 0,
                    sub_query: "Rust ownership borrowing".to_owned(),
                    intent: "fixture".to_owned(),
                    weight: 0.5,
                }])
                .await;

            let selected = SearchGraphRanker::rank_and_deduplicate(report.nodes, 0.0);
            assert_eq!(selected.len(), 1);
            assert_eq!(selected[0].title, "Rust ownership and borrowing");
            assert_eq!(selected[0].snippet, "Borrowing rules in Rust");
            let evidence = selected[0].source_evidence();
            assert_eq!(evidence.snippet, "Borrowing rules in Rust");
            assert_eq!(selected[0].relevance_score, 0.5);
        }
    }

    #[test]
    fn quick_ranking_applies_preference_before_equal_snippet_dedup_and_cap() {
        let candidates = || {
            vec![
                RawSearchResult {
                    title: "Rust ownership guide".to_owned(),
                    snippet: "Same Rust ownership snippet shared by two domains.".to_owned(),
                    url: "https://alpha.example/rust".to_owned(),
                    provider: "Fixture".to_owned(),
                    relevance: 0.8,
                },
                RawSearchResult {
                    title: "Rust ownership manual".to_owned(),
                    snippet: "Same Rust ownership snippet shared by two domains.".to_owned(),
                    url: "https://beta.example/rust".to_owned(),
                    provider: "Fixture".to_owned(),
                    relevance: 0.8,
                },
                RawSearchResult {
                    title: "Rust overview".to_owned(),
                    snippet: "A separate Rust overview snippet.".to_owned(),
                    url: "https://gamma.example/rust".to_owned(),
                    provider: "Fixture".to_owned(),
                    relevance: 0.7,
                },
            ]
        };
        let preferred_store = TrustStore::open_in_memory().unwrap();
        preferred_store
            .set_domain_preference("beta.example", Some(1))
            .unwrap();
        let preferred = rank_search_results(candidates(), preferred_store, 0.0);
        assert_eq!(preferred.first().unwrap().url, "https://beta.example/rust");
        assert_eq!(
            preferred.iter().take(1).next().unwrap().url,
            "https://beta.example/rust"
        );

        let reversed_store = TrustStore::open_in_memory().unwrap();
        reversed_store
            .set_domain_preference("beta.example", Some(1))
            .unwrap();
        let reversed = rank_search_results(
            candidates().into_iter().rev().collect(),
            reversed_store,
            0.0,
        );
        assert_eq!(reversed.first().unwrap().url, "https://beta.example/rust");

        let tie_store = TrustStore::open_in_memory().unwrap();
        let tied = rank_search_results(candidates(), tie_store, 0.0);
        let reversed_tie_store = TrustStore::open_in_memory().unwrap();
        let reversed_tied = rank_search_results(
            candidates().into_iter().rev().collect(),
            reversed_tie_store,
            0.0,
        );
        assert_eq!(tied[0].url, "https://alpha.example/rust");
        assert_eq!(tied[0].url, reversed_tied[0].url);
    }
}
