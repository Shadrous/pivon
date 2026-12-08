//! Bayesian trust score smoothing and adjustment module.
//! Uses a neutral prior (5.0) with an adjustable confidence weight to ensure
//! single anomalous ratings do not violently skew domain reputations.

pub const DEFAULT_NEUTRAL_PRIOR: f64 = 5.0;
pub const DEFAULT_PRIOR_WEIGHT: f64 = 3.0;
pub const MIN_TRUST_SCORE: f64 = 1.0;
pub const MAX_TRUST_SCORE: f64 = 10.0;

/// Calculates the posterior mean from its persisted sufficient statistics.
pub fn calculate_bayesian_score(
    prior_score: f64,
    prior_weight: f64,
    feedback_sum: f64,
    feedback_count: i64,
) -> f64 {
    let count = feedback_count.max(0) as f64;
    let denominator = prior_weight + count;
    let score = (prior_score * prior_weight + feedback_sum) / denominator;
    (score * 100.0).round() / 100.0
}

/// Calculate composite rank score by blending relevance (0.0 to 1.0) with normalized trust (0.1 to 1.0)
pub fn calculate_composite_rank_score(
    relevance_score: f64,
    trust_score: f64,
    trust_weight: f64,
) -> f64 {
    let clamped_trust_weight = trust_weight.clamp(0.0, 1.0);
    let rel_weight = 1.0 - clamped_trust_weight;

    let normalized_trust = (trust_score.clamp(MIN_TRUST_SCORE, MAX_TRUST_SCORE)) / 10.0;
    let clamped_rel = relevance_score.clamp(0.0, 1.0);

    let composite = (clamped_rel * rel_weight) + (normalized_trust * clamped_trust_weight);
    (composite * 1000.0).round() / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_composite_rank() {
        // High relevance (0.9), low trust (3.0/10 = 0.3), trust_weight 0.4
        // composite = 0.9 * 0.6 + 0.3 * 0.4 = 0.54 + 0.12 = 0.66
        let rank = calculate_composite_rank_score(0.9, 3.0, 0.4);
        assert_eq!(rank, 0.66);
    }
}
