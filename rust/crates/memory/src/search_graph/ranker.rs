use crate::search_graph::models::{AtomicQuery, SearchNode};
use crate::trust::bayesian::calculate_composite_rank_score;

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
        }

        nodes.sort_by(|a, b| {
            b.composite_rank
                .partial_cmp(&a.composite_rank)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        nodes
    }

    /// Synthesizes a structured summary with trust citations.
    pub fn synthesize_graph(
        query: &str,
        atomic_queries: &[AtomicQuery],
        ranked_nodes: &[SearchNode],
        max_citations: usize,
    ) -> String {
        if ranked_nodes.is_empty() {
            return format!(
                "**Search & Trust Graph for:** `{}`\n\nNo verified results found across configured search backends.",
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
        out.push_str("**Verified Source Findings:**\n\n");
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
        };

        // Trust weight 0.5: n1 = 0.9*0.5 + 0.65*0.5 = 0.775, n2 = 0.85*0.5 + 1.0*0.5 = 0.925
        let ranked = SearchGraphRanker::rank_nodes(vec![n1, n2], 0.5);
        assert_eq!(ranked[0].domain, "doc.rust-lang.org");
    }
}
