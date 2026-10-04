use crate::search_graph::models::{AtomicQuery, ProviderStatus, SearchNode};
use crate::trust::bayesian::calculate_composite_rank_score;
use std::collections::HashSet;

/// Ranks and synthesizes search graph nodes using trust-weighted scoring.
pub struct SearchGraphRanker;

impl SearchGraphRanker {
    /// Applies composite trust ranking to nodes and sorts descending.
    pub fn rank_nodes(mut nodes: Vec<SearchNode>, trust_weight: f64) -> Vec<SearchNode> {
        for node in &mut nodes {
            node.composite_rank = calculate_composite_rank_score(
                node.relevance_score,
                node.trust_score,
                trust_weight,
            );
            // Explicit user direction is a small bounded ranking input. It is
            // distinct from curated domain priors and historical ratings.
            node.composite_rank = (node.composite_rank
                + f64::from(node.domain_preference.unwrap_or_default()) * 0.08)
                .clamp(0.0, 1.0);
        }

        nodes.sort_by(|a, b| {
            b.composite_rank
                .partial_cmp(&a.composite_rank)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    b.relevance_score
                        .partial_cmp(&a.relevance_score)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| a.url.cmp(&b.url))
                .then_with(|| a.title.cmp(&b.title))
                .then_with(|| a.snippet.cmp(&b.snippet))
                .then_with(|| a.provider.cmp(&b.provider))
        });

        nodes
    }

    /// Rank all eligible candidates before removing duplicate URLs or snippets.
    /// This ensures a weaker early provider result cannot hide stronger evidence.
    pub fn rank_and_deduplicate(nodes: Vec<SearchNode>, trust_weight: f64) -> Vec<SearchNode> {
        let ranked = Self::rank_nodes(nodes, trust_weight);
        let mut seen_urls = HashSet::new();
        let mut seen_snippets = HashSet::new();
        ranked
            .into_iter()
            .filter(|node| {
                let url_identity = crate::search_graph::source_identity(&node.url);
                if !url_identity.is_empty() && seen_urls.contains(&url_identity) {
                    return false;
                }

                let snippet_key = node
                    .snippet
                    .chars()
                    .take(60)
                    .collect::<String>()
                    .to_lowercase();
                if seen_snippets.contains(&snippet_key) {
                    return false;
                }

                if !url_identity.is_empty() {
                    seen_urls.insert(url_identity);
                }
                seen_snippets.insert(snippet_key);
                true
            })
            .collect()
    }

    /// Synthesizes a structured summary with trust citations.
    pub fn synthesize_graph(
        query: &str,
        atomic_queries: &[AtomicQuery],
        ranked_nodes: &[SearchNode],
        max_citations: usize,
    ) -> String {
        Self::synthesize_graph_with_status(query, atomic_queries, ranked_nodes, &[], max_citations)
    }

    /// Synthesize source findings while distinguishing no matches from provider outage.
    pub fn synthesize_graph_with_status(
        query: &str,
        atomic_queries: &[AtomicQuery],
        ranked_nodes: &[SearchNode],
        provider_statuses: &[ProviderStatus],
        max_citations: usize,
    ) -> String {
        if ranked_nodes.is_empty() {
            let unavailable = provider_statuses
                .iter()
                .filter(|status| !status.available)
                .count();
            if !provider_statuses.is_empty() && unavailable == provider_statuses.len() {
                return format!(
                    "**Search & Trust Graph for:** `{}`\n\nNo source findings are available: all configured search providers were unavailable.",
                    query
                );
            }
            if unavailable > 0 {
                return format!(
                    "**Search & Trust Graph for:** `{}`\n\nSearch coverage incomplete: no eligible source findings were found. Some configured search providers were unavailable; provider errors limited this search, so these results do not establish that information is absent.",
                    query
                );
            }
            return format!(
                "**Search & Trust Graph for:** `{}`\n\nNo source findings matched the query.",
                query
            );
        }

        let mut out = String::new();
        out.push_str(&format!("### 🌐 Search & Trust Graph: `{}`\n\n", query));

        // Facets summary
        if atomic_queries.len() > 1 {
            out.push_str("**Atomic Query Facets:**\n");
            for facet in atomic_queries {
                out.push_str(&format!(
                    "- `[Facet {}]` {}: *\"{}\"*\n",
                    facet.facet_id, facet.intent, facet.sub_query
                ));
            }
            out.push('\n');
        }

        // Top ranked findings with trust badges
        out.push_str(
            "**Source Findings:**\n\n_Ranked by heuristic relevance, the curated/legacy aggregate domain trust score, and explicit user domain preferences. Legacy aggregate ratings may have unknown origin and are not user preferences; none of these scores verifies a claim._\n\n",
        );
        let unavailable = provider_statuses
            .iter()
            .filter(|status| !status.available)
            .map(|status| status.provider.as_str())
            .collect::<Vec<_>>();
        if !unavailable.is_empty() {
            out.push_str(&format!(
                "⚠️ Partial search: some configured search providers were unavailable: {}. Successful source findings are shown below.\n\n",
                unavailable.join(", ")
            ));
        }
        let top_nodes = ranked_nodes.iter().take(max_citations);

        for (idx, node) in top_nodes.enumerate() {
            let domain_display = if node.domain.is_empty() {
                "web".to_string()
            } else {
                node.domain.clone()
            };

            out.push_str(&format!(
                "**{}. {}**  \n`[Trust: {:.1}/10 - {} | {}]`  \n{}\n",
                idx + 1,
                node.title,
                node.trust_score,
                node.trust_tier,
                domain_display,
                node.snippet.trim()
            ));

            out.push_str(&format!(
                "_Provider: {} • Legacy aggregate ratings: {} • Heuristic relevance: {:.2}_\n",
                node.provider, node.feedback_count, node.relevance_score
            ));

            if !node.url.is_empty() {
                out.push_str(&format!("🔗 Source: <{}>\n\n", node.url));
            } else {
                out.push('\n');
            }
        }

        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search_graph::models::ProviderStatus;

    #[test]
    fn test_ranking_prefers_authoritative_when_trust_weighted() {
        let n1 = SearchNode {
            title: "Reddit Thread".to_string(),
            snippet: "Some unofficial advice".to_string(),
            url: "https://reddit.com/r/rust".to_string(),
            domain: "reddit.com".to_string(),
            provider: "DuckDuckGo".to_string(),
            trust_score: 6.5,
            trust_tier: "Community".to_string(),
            badge_color: "#F59E0B".to_string(),
            relevance_score: 0.9,
            composite_rank: 0.0,
            feedback_count: 0,
            domain_prior_score: 6.5,
            domain_preference: None,
            preference_available: true,
        };

        let n2 = SearchNode {
            title: "Rust Official Book".to_string(),
            snippet: "Official specifications".to_string(),
            url: "https://doc.rust-lang.org/book".to_string(),
            domain: "doc.rust-lang.org".to_string(),
            provider: "DuckDuckGo".to_string(),
            trust_score: 10.0,
            trust_tier: "Authoritative".to_string(),
            badge_color: "#22C55E".to_string(),
            relevance_score: 0.85,
            composite_rank: 0.0,
            feedback_count: 0,
            domain_prior_score: 10.0,
            domain_preference: None,
            preference_available: true,
        };

        // Trust weight 0.5: n1 = 0.9*0.5 + 0.65*0.5 = 0.775, n2 = 0.85*0.5 + 1.0*0.5 = 0.925
        let ranked = SearchGraphRanker::rank_nodes(vec![n1, n2], 0.5);
        assert_eq!(ranked[0].domain, "doc.rust-lang.org");
    }

    #[test]
    fn source_summary_is_honest_about_heuristics_and_preserves_url() {
        let node = SearchNode {
            title: "Rust Book".to_string(),
            snippet: "A source-provided snippet".to_string(),
            url: "https://doc.rust-lang.org/book/".to_string(),
            domain: "doc.rust-lang.org".to_string(),
            provider: "SearXNG".to_string(),
            trust_score: 10.0,
            trust_tier: "Authoritative".to_string(),
            badge_color: "#22C55E".to_string(),
            relevance_score: 0.85,
            composite_rank: 0.925,
            feedback_count: 0,
            domain_prior_score: 10.0,
            domain_preference: None,
            preference_available: true,
        };

        let summary = SearchGraphRanker::synthesize_graph_with_status(
            "rust book",
            &[],
            &[node],
            &[ProviderStatus::with_results("SearXNG", 1)],
            5,
        );
        let normalized = summary.to_ascii_lowercase();

        assert!(summary.contains("https://doc.rust-lang.org/book/"));
        assert!(summary.contains("Heuristic relevance"));
        assert!(normalized.contains("curated/legacy aggregate domain trust score"));
        assert!(!normalized.contains("verified"));
        assert!(!normalized.contains("fact-check"));
    }

    #[test]
    fn source_summary_distinguishes_total_outage_partial_failure_and_successful_empty() {
        let outage = SearchGraphRanker::synthesize_graph_with_status(
            "unavailable topic",
            &[],
            &[],
            &[
                ProviderStatus::unavailable("SearXNG"),
                ProviderStatus::unavailable("DuckDuckGo API"),
            ],
            5,
        );
        let partial_node = SearchNode {
            title: "Surviving source".to_string(),
            snippet: "A real source finding survives a provider outage.".to_string(),
            url: "https://fixture.example/surviving-source".to_string(),
            domain: "fixture.example".to_string(),
            provider: "SearXNG".to_string(),
            trust_score: 7.0,
            trust_tier: "Trusted".to_string(),
            badge_color: "#4A9EFF".to_string(),
            relevance_score: 0.8,
            composite_rank: 0.8,
            feedback_count: 2,
            domain_prior_score: 7.0,
            domain_preference: None,
            preference_available: true,
        };
        let partial = SearchGraphRanker::synthesize_graph_with_status(
            "partial topic",
            &[],
            &[partial_node],
            &[
                ProviderStatus::with_results("SearXNG", 1),
                ProviderStatus::unavailable("Wikipedia"),
            ],
            5,
        );
        let partial_empty = SearchGraphRanker::synthesize_graph_with_status(
            "partial empty topic",
            &[],
            &[],
            &[
                ProviderStatus::with_results("DuckDuckGo API", 0),
                ProviderStatus::unavailable("SearXNG"),
            ],
            5,
        );
        let successful_empty = SearchGraphRanker::synthesize_graph_with_status(
            "empty topic",
            &[],
            &[],
            &[ProviderStatus::with_results("DuckDuckGo API", 0)],
            5,
        );

        assert!(outage.contains("all configured search providers were unavailable"));
        assert!(partial.contains("some configured search providers were unavailable"));
        assert!(partial.contains("https://fixture.example/surviving-source"));
        assert!(partial.contains("Successful source findings are shown below"));
        assert!(partial_empty.contains("Search coverage incomplete"));
        assert!(partial_empty.contains("provider errors limited this search"));
        assert!(successful_empty.contains("No source findings matched the query"));
        assert!(!successful_empty.contains("coverage incomplete"));
        assert_ne!(outage, partial);
    }

    #[test]
    fn snippet_rejected_candidate_does_not_reserve_url_across_input_orders() {
        let candidate = |title: &str, url: &str, snippet: &str, relevance_score: f64| SearchNode {
            title: title.to_string(),
            snippet: snippet.to_string(),
            url: url.to_string(),
            domain: "fixture.example".to_string(),
            provider: "fixture".to_string(),
            trust_score: 10.0,
            trust_tier: "Trusted".to_string(),
            badge_color: "#4A9EFF".to_string(),
            relevance_score,
            composite_rank: 0.0,
            feedback_count: 0,
            domain_prior_score: 10.0,
            domain_preference: None,
            preference_available: true,
        };
        let a = candidate("A", "https://fixture.example/a", "Shared snippet", 0.9);
        let b = candidate("B", "https://fixture.example/b", "Shared snippet", 0.8);
        let c = candidate("C", "https://fixture.example/b", "Distinct evidence", 0.7);

        for candidates in [
            [a.clone(), b.clone(), c.clone()],
            [a.clone(), c.clone(), b.clone()],
            [b.clone(), a.clone(), c.clone()],
            [b.clone(), c.clone(), a.clone()],
            [c.clone(), a.clone(), b.clone()],
            [c.clone(), b.clone(), a.clone()],
        ] {
            let selected = SearchGraphRanker::rank_and_deduplicate(candidates.to_vec(), 0.4);
            assert_eq!(
                selected
                    .iter()
                    .map(|node| node.title.as_str())
                    .collect::<Vec<_>>(),
                ["A", "C"]
            );
        }
    }
}
