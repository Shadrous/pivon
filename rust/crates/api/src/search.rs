use anyhow::Result;
use piertanova_core::config::PiertanovaConfig;
use piertanova_memory::{
    DomainPreference, IngestionStats, SearchGraphPipeline, SearchGraphResult, SearchResult,
    TrustRecord, TrustStore,
};
use piertanova_tools::{rag_pipeline_for_store, run_with_public_policy};
use std::path::Path;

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
    let runtime = crate::chat::get_runtime_services()?;
    let config = crate::settings::get_config();
    config.require_public_network("deep search")?;
    let trust_store = TrustStore::from_metadata_store(&runtime.metadata_store())?;
    let pipeline = SearchGraphPipeline::new(trust_store);
    let subs = max_subqueries.unwrap_or(3);
    let weight = trust_weight.unwrap_or(config.trust_weight).clamp(0.0, 1.0);
    run_with_public_policy(pipeline.execute(&query, subs, weight), "deep search").await
}

/// Look up the trust score and tier for a given domain or URL.
pub fn get_domain_trust(domain: String) -> Result<TrustRecord> {
    let runtime = crate::chat::get_runtime_services()?;
    let store = TrustStore::from_metadata_store_for_domain_preferences(&runtime.metadata_store())?;
    store.get_domain_trust(&domain)
}

/// Return only explicitly user-set domain preferences, without synthesizing neutral or curated entries.
pub fn get_domain_preferences() -> Result<Vec<DomainPreference>> {
    let runtime = crate::chat::get_runtime_services()?;
    let store = TrustStore::from_metadata_store_for_domain_preferences(&runtime.metadata_store())?;
    store.list_domain_preferences()
}

/// Replace or clear the explicit user preference for one normalized domain.
pub fn set_domain_preference(
    domain: String,
    preference: Option<i8>,
) -> Result<Option<DomainPreference>> {
    let runtime = crate::chat::get_runtime_services()?;
    let store = TrustStore::from_metadata_store(&runtime.metadata_store())?;
    store.set_domain_preference(&domain, preference)
}

/// Record a rating feedback for a domain, updating the score via Bayesian smoothing.
pub fn record_domain_rating(domain: String, rating: f64) -> Result<TrustRecord> {
    let runtime = crate::chat::get_runtime_services()?;
    let store = TrustStore::from_metadata_store(&runtime.metadata_store())?;
    store.record_rating(&domain, rating)
}

/// Explicitly set or override a domain's trust score.
pub fn set_domain_trust(domain: String, score: f64, count: Option<i64>) -> Result<TrustRecord> {
    let runtime = crate::chat::get_runtime_services()?;
    let store = TrustStore::from_metadata_store(&runtime.metadata_store())?;
    store.set_domain_trust(&domain, score, count)
}

/// List domains from the SQLite trust store with pagination and optional search query.
pub fn list_trusted_domains(
    limit: usize,
    offset: usize,
    search: Option<String>,
) -> Result<Vec<TrustRecord>> {
    let runtime = crate::chat::get_runtime_services()?;
    let store = TrustStore::from_metadata_store(&runtime.metadata_store())?;
    store.list_domains(limit, offset, search.as_deref())
}

/// Delete a domain from the trust database.
pub fn delete_trusted_domain(domain: String) -> Result<bool> {
    let runtime = crate::chat::get_runtime_services()?;
    let store = TrustStore::from_metadata_store(&runtime.metadata_store())?;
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

    #[test]
    fn deep_search_api_serializes_provider_outcomes_for_ui_consumers() {
        let result = SearchGraphResult {
            root_query: "fixture query".to_string(),
            atomic_queries: Vec::new(),
            total_sources_queried: 1,
            nodes: Vec::new(),
            synthesized_summary:
                "No source findings matched; some configured search providers were unavailable."
                    .to_string(),
            duration_ms: 0,
            provider_statuses: vec![
                piertanova_memory::search_graph::models::ProviderStatus::with_results("SearXNG", 0),
                piertanova_memory::search_graph::models::ProviderStatus::unavailable("Wikipedia"),
            ],
        };

        let json = serde_json::to_value(result).expect("search DTO serializes");
        assert_eq!(json["provider_statuses"][0]["available"], true);
        assert_eq!(json["provider_statuses"][0]["result_count"], 0);
        assert_eq!(json["provider_statuses"][1]["available"], false);
        assert!(json["synthesized_summary"]
            .as_str()
            .expect("summary string")
            .contains("providers were unavailable"));
    }
}
