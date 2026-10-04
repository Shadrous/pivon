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

/// Smooths a score using standard Bayesian estimation:
/// (C * prior + sum(ratings)) / (C + n)
pub fn calculate_bayesian_smoothed_score(
    existing_score: f64,
    existing_ratings_count: i64,
    new_rating: f64,
    prior: f64,
    prior_weight: f64,
) -> (f64, i64) {
    let n = (existing_ratings_count.max(0)) as f64;

    // Recover the raw feedback mass represented by the old smoothed score. This
    // compatibility helper cannot recover any individual legacy ratings; the
    // persistent store therefore keeps explicit legacy priors instead.
    let existing_sum = existing_score * (prior_weight + n) - (prior_weight * prior);
    let new_sum = existing_sum + new_rating;
    let new_count = existing_ratings_count.max(0) + 1;

    (
        calculate_bayesian_score(prior, prior_weight, new_sum, new_count)
            .clamp(MIN_TRUST_SCORE, MAX_TRUST_SCORE),
        new_count,
    )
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
    fn test_bayesian_smoothing_unknown_domain() {
        // First rating on an unrated domain with neutral prior 5.0 and weight 3.0
        // Rating: 9.0 -> (3 * 5.0 + 9.0) / (3 + 1) = 24.0 / 4 = 6.0
        let (score, count) = calculate_bayesian_smoothed_score(
            DEFAULT_NEUTRAL_PRIOR,
            0,
            9.0,
            DEFAULT_NEUTRAL_PRIOR,
            DEFAULT_PRIOR_WEIGHT,
        );
        assert_eq!(score, 6.0);
        assert_eq!(count, 1);
    }

    #[test]
    fn test_bayesian_smoothing_established_domain() {
        // Established domain with 50 ratings at 9.0, receives one 1.0 rating
        let (score, count) = calculate_bayesian_smoothed_score(
            9.0,
            50,
            1.0,
            DEFAULT_NEUTRAL_PRIOR,
            DEFAULT_PRIOR_WEIGHT,
        );
        assert_eq!(count, 51);
        // Should drop slightly but not crash to 1.0
        assert!(score > 8.5);
    }

    #[test]
    fn test_batch_and_incremental_statistics_are_equivalent() {
        let batch = calculate_bayesian_score(DEFAULT_NEUTRAL_PRIOR, DEFAULT_PRIOR_WEIGHT, 11.0, 2);
        let (first, first_count) = calculate_bayesian_smoothed_score(
            DEFAULT_NEUTRAL_PRIOR,
            0,
            10.0,
            DEFAULT_NEUTRAL_PRIOR,
            DEFAULT_PRIOR_WEIGHT,
        );
        let (incremental, second_count) = calculate_bayesian_smoothed_score(
            first,
            first_count,
            1.0,
            DEFAULT_NEUTRAL_PRIOR,
            DEFAULT_PRIOR_WEIGHT,
        );

        assert_eq!(batch, 5.2);
        assert_eq!(incremental, batch);
        assert_eq!(second_count, 2);
    }

    #[test]
    fn test_composite_rank() {
        // High relevance (0.9), low trust (3.0/10 = 0.3), trust_weight 0.4
        // composite = 0.9 * 0.6 + 0.3 * 0.4 = 0.54 + 0.12 = 0.66
        let rank = calculate_composite_rank_score(0.9, 3.0, 0.4);
        assert_eq!(rank, 0.66);
    }
}
