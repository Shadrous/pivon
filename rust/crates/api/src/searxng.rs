//! Thin application facade over the shared core SearXNG process owner.

use piertanova_core::config::PiertanovaConfig;
use piertanova_core::searxng::{self, SearxngStatus};

pub async fn start(config: &PiertanovaConfig) -> SearxngStatus {
    searxng::start_managed_searxng(config).await
}

pub async fn reconcile(config: &PiertanovaConfig) -> SearxngStatus {
    searxng::reconcile_managed_searxng(config).await
}

pub async fn status() -> SearxngStatus {
    searxng::get_managed_searxng_status().await
}

pub async fn shutdown() -> anyhow::Result<()> {
    searxng::stop_managed_searxng().await
}
