use crate::Tool;
use anyhow::{bail, Result};
use async_trait::async_trait;
use piertanova_memory::TrustStore;
use serde_json::{json, Value};
use tracing::info;

/// Tool allowing the agent or user to rate domain trustworthiness in SQLite.
pub struct RateSourceTrustTool {
    store: Option<TrustStore>,
}

impl Default for RateSourceTrustTool {
    fn default() -> Self {
        let store = TrustStore::open_default().ok();
        Self { store }
    }
}

impl RateSourceTrustTool {
    pub fn new(store: TrustStore) -> Self {
        Self { store: Some(store) }
    }
}

#[async_trait]
impl Tool for RateSourceTrustTool {
    fn name(&self) -> &str {
        "rate_source_trust"
    }

    fn description(&self) -> &str {
        "Rate the trustworthiness of a web domain or URL on a 1.0 to 10.0 scale, persisting the updated Bayesian trust score into the local SQLite knowledge store."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "domain": {
                    "type": "string",
                    "description": "The domain name or URL to rate (e.g. 'doc.rust-lang.org', 'medium.com')."
                },
                "score": {
                    "type": "number",
                    "description": "The trust rating score between 1.0 (unreliable/spam) and 10.0 (authoritative/verified)."
                },
                "reason": {
                    "type": "string",
                    "description": "Optional brief explanation for why this trust score is assigned."
                }
            },
            "required": ["domain", "score"]
        })
    }

    fn is_mutating(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value) -> Result<String> {
        let domain = args
            .get("domain")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'domain' parameter"))?;

        let score = args
            .get("score")
            .and_then(|v| v.as_f64())
            .ok_or_else(|| anyhow::anyhow!("Missing 'score' parameter"))?;

        if !(1.0..=10.0).contains(&score) {
            bail!("Score must be between 1.0 and 10.0 (got {:.2})", score);
        }

        let reason = args
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("User/Agent evaluation");

        info!(
            "Recording trust rating for '{}': {:.2} ({})",
            domain, score, reason
        );

        let store = match &self.store {
            Some(s) => s.clone(),
            None => TrustStore::open_default()?,
        };

        let updated = store.record_rating(domain, score)?;

        Ok(format!(
            "Successfully updated trust score for `{}`:\n- **New Trust Score**: {:.2}/10\n- **Confidence Tier**: {}\n- **Total Sampled Ratings**: {}\n- **Reason**: {}",
            updated.domain,
            updated.trust_score,
            updated.tier,
            updated.total_ratings,
            reason
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_rate_trust_schema() {
        let tool = RateSourceTrustTool::default();
        assert_eq!(tool.name(), "rate_source_trust");
        assert!(tool.is_mutating());
        let schema = tool.parameters_schema();
        assert!(schema["properties"]["domain"].is_object());
        assert!(schema["properties"]["score"].is_object());
    }
}
