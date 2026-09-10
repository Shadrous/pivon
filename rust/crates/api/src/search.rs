use anyhow::Result;
use piertanova_core::config::PiertanovaConfig;
use piertanova_memory::{
    IngestionStats, SearchGraphPipeline, SearchGraphResult, SearchResult, TrustRecord, TrustStore,
};
use piertanova_tools::{rag_pipeline_for_store, run_with_public_policy};
use std::path::Path;

fn configured_trust_store() -> Result<TrustStore> {
    TrustStore::from_metadata_store(&crate::chat::get_runtime_services()?.metadata_store())
}

/// Perform RAG semantic vector search over indexed documents.
pub async fn search_knowledge_base(query: String, top_k: usize) -> Result<Vec<SearchResult>> {
    let runtime = crate::chat::get_runtime_services()?;
    runtime.rag_pipeline().search(&query, top_k, 0.0).await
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
    let runtime = crate::chat::get_runtime_services()?;
    runtime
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
    fn trust_routes_keep_the_active_store_until_restart() {
        if !crate::test_support::in_isolated_process(
            "search::tests::trust_routes_keep_the_active_store_until_restart",
        ) {
            return;
        }
        let runtime = crate::chat::get_runtime_services().unwrap();
        let active_store = TrustStore::from_metadata_store(&runtime.metadata_store()).unwrap();
        let original_root = runtime.config().resolve_data_dir();
        let saved_root = unique_test_root("restart-pending");
        let mut config = crate::settings::get_config();
        config.data_dir = saved_root.path.clone();
        crate::settings::save_config(config).unwrap();
        set_domain_trust("review-fixture.invalid".into(), 8.0, Some(2)).unwrap();
        assert_eq!(
            active_store
                .get_domain_trust("review-fixture.invalid")
                .unwrap()
                .trust_score,
            8.0
        );
        record_domain_rating("review-fixture.invalid".into(), 9.0).unwrap();
        assert_eq!(
            get_domain_trust("review-fixture.invalid".into()).unwrap(),
            active_store
                .get_domain_trust("review-fixture.invalid")
                .unwrap()
        );
        assert!(list_trusted_domains(10, 0, Some("review-fixture".into()))
            .unwrap()
            .iter()
            .any(|r| r.domain == "review-fixture.invalid"));
        assert!(delete_trusted_domain("review-fixture.invalid".into()).unwrap());
        assert!(!saved_root.path.join("db/piertanova.db").exists());
        let status = crate::chat::runtime_config_status();
        assert!(status.restart_required);
        assert_eq!(status.active_data_dir, original_root.display().to_string());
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
