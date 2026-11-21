//! Thin application facade over the shared core SearXNG process owner.

use pivon_core::config::PivonConfig;
use pivon_core::searxng::{self, SearxngStatus};

pub async fn start(config: &PivonConfig) -> SearxngStatus {
    searxng::start_managed_searxng(config).await
}

pub async fn reconcile(config: &PivonConfig) -> SearxngStatus {
    searxng::reconcile_managed_searxng(config).await
}

pub async fn status() -> SearxngStatus {
    searxng::get_managed_searxng_status().await
}

pub async fn shutdown() -> anyhow::Result<()> {
    searxng::stop_managed_searxng().await
}
