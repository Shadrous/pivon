pub mod decomposer;
pub mod fanout;
pub mod models;
pub mod providers;
pub mod ranker;

pub use decomposer::QueryDecomposer;
pub use fanout::FanoutEngine;
pub use models::{AtomicQuery, ProviderType, SearchGraphResult, SearchNode, SearchProviderConfig};
pub use providers::{
    DuckDuckGoApiProvider, DuckDuckGoHtmlProvider, RawSearchResult, SearchProvider,
    SearxngProvider, WikipediaProvider,
};
pub use ranker::SearchGraphRanker;

use crate::trust::TrustStore;
use anyhow::Result;
use std::sync::Arc;
use std::time::Instant;
use tracing::info;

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
        let start_time = Instant::now();
        info!("Executing Search & Trust Graph for: '{}'", query);

        // 1. Decompose Query into Atomic Facets
        let atomic_queries = QueryDecomposer::decompose(query, max_subqueries);

        // 2. Parallel Multi-Provider Fan-Out
        let raw_nodes = self.fanout.execute(&atomic_queries).await;
        let total_sources = raw_nodes.len();

        // 3. Trust-Weighted Composite Ranking
        let ranked_nodes = SearchGraphRanker::rank_nodes(raw_nodes, trust_weight);

        // 4. Graph Synthesis
        let synthesized_summary = SearchGraphRanker::synthesize_graph(
            query,
            &atomic_queries,
            &ranked_nodes,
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
        })
    }
}
