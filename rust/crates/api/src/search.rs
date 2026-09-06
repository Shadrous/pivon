use anyhow::Result;
use piertanova_core::config::PiertanovaConfig;
use piertanova_memory::{
    IngestionStats, SearchGraphPipeline, SearchGraphResult, SearchResult, TrustRecord, TrustStore,
};
use piertanova_tools::{rag_pipeline_for_store, run_with_public_policy};
use std::path::Path;

fn configured_trust_store() -> Result<TrustStore> {
    #[cfg(test)]
    return TrustStore::open_in_memory();

    #[cfg(not(test))]
    let config = crate::settings::get_config();
    #[cfg(not(test))]
    let db_path = config.resolve_data_dir().join("db").join("piertanova.db");
    #[cfg(not(test))]
    TrustStore::open(db_path)
}

/// Perform RAG semantic vector search over indexed documents.
pub async fn search_knowledge_base(query: String, top_k: usize) -> Result<Vec<SearchResult>> {
    crate::chat::get_runtime_services()?
        .rag_pipeline()
        .search(&query, top_k, 0.0)
        .await
}

#[allow(dead_code)]
async fn search_knowledge_base_with_config(
    query: String,
    top_k: usize,
    config: &PiertanovaConfig,
) -> Result<Vec<SearchResult>> {
    let data_dir = config.resolve_data_dir();
    let store = piertanova_memory::MetadataStore::open(
        &config.resolve_data_dir().join("db").join("piertanova.db"),
    )?;
    let pipeline = rag_pipeline_for_store(&data_dir.join("vectors").join("index.tvec"), store)?;
    pipeline.search(&query, top_k, 0.0).await
}

/// Recursively index a folder of code / markdown documents for RAG grounding.
pub async fn index_folder(path: String) -> Result<IngestionStats> {
    crate::chat::get_runtime_services()?
        .rag_pipeline()
        .index_directory(Path::new(&path))
        .await
}

/// Execute complete Search & Trust Graph pipeline with atomic decomposition, parallel fanout, and trust weighting.
pub async fn execute_deep_search(
    query: String,
    max_subqueries: Option<usize>,
    trust_weight: Option<f64>,
) -> Result<SearchGraphResult> {
    let config = crate::settings::get_config();
    config.require_public_network("deep search")?;
    let pipeline = SearchGraphPipeline::new(configured_trust_store()?);
    let subs = max_subqueries.unwrap_or(3);
    let weight = trust_weight.unwrap_or(config.trust_weight).clamp(0.0, 1.0);
    run_with_public_policy(pipeline.execute(&query, subs, weight), "deep search").await
}

/// Look up the trust score and tier for a given domain or URL.
pub fn get_domain_trust(domain: String) -> Result<TrustRecord> {
    let store = configured_trust_store()?;
    store.get_domain_trust(&domain)
}

/// Record a rating feedback for a domain, updating the score via Bayesian smoothing.
pub fn record_domain_rating(domain: String, rating: f64) -> Result<TrustRecord> {
    let store = configured_trust_store()?;
    store.record_rating(&domain, rating)
}

/// Explicitly set or override a domain's trust score.
pub fn set_domain_trust(domain: String, score: f64, count: Option<i64>) -> Result<TrustRecord> {
    let store = configured_trust_store()?;
    store.set_domain_trust(&domain, score, count)
}

/// List domains from the SQLite trust store with pagination and optional search query.
pub fn list_trusted_domains(
    limit: usize,
    offset: usize,
    search: Option<String>,
) -> Result<Vec<TrustRecord>> {
    let store = configured_trust_store()?;
    store.list_domains(limit, offset, search.as_deref())
}

/// Delete a domain from the trust database.
pub fn delete_trusted_domain(domain: String) -> Result<bool> {
    let store = configured_trust_store()?;
    store.delete_domain(&domain)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TestRoot {
        path: std::path::PathBuf,
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn unique_test_root(label: &str) -> TestRoot {
        static NEXT_ROOT: AtomicU64 = AtomicU64::new(1);
        let path = std::env::temp_dir().join(format!(
            "piertanova-api-{label}-{}-{}",
            std::process::id(),
            NEXT_ROOT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).expect("create unique API test root");
        TestRoot { path }
    }

    #[tokio::test]
    async fn test_search_knowledge_base_empty_query() {
        let root = unique_test_root("search");
        let mut config = crate::settings::get_config();
        config.data_dir = root.path.clone();
        let results = search_knowledge_base_with_config("test query".to_string(), 3, &config)
            .await
            .unwrap_or_else(|error| panic!("isolated RAG search failed: {error:#}"));
        assert!(results.is_empty(), "a fresh isolated index must be empty");
    }

    #[test]
    fn test_trust_api_crud() {
        let store_res = get_domain_trust("doc.rust-lang.org".to_string());
        let record = store_res.unwrap_or_else(|error| panic!("trust lookup failed: {error:#}"));
        assert_eq!(record.trust_score, 10.0);

        let list_res = list_trusted_domains(10, 0, None);
        let list = list_res.unwrap_or_else(|error| panic!("trust listing failed: {error:#}"));
        assert!(!list.is_empty());
    }
}
