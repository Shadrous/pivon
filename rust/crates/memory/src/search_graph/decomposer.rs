use crate::search_graph::models::AtomicQuery;
use regex::Regex;

/// Fast heuristic and NLP query decomposer.
/// Breaks complex multi-aspect questions into independent atomic search facets in <2ms.
pub struct QueryDecomposer;

impl QueryDecomposer {
    /// Decomposes a user query into 1 to `max_subqueries` targeted AtomicQuery facets.
    pub fn decompose(raw_query: &str, max_subqueries: usize) -> Vec<AtomicQuery> {
        let trimmed = raw_query.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }

        let max_limit = max_subqueries.clamp(1, 6);
        let mut facets = Vec::new();

        // 1. Check for Comparative Patterns (e.g. "X vs Y", "compare X and Y", "difference between X and Y")
        if let Some(comp_queries) = Self::try_decompose_comparison(trimmed) {
            for (idx, (sub_q, intent, weight)) in comp_queries.into_iter().enumerate() {
                facets.push(AtomicQuery {
                    facet_id: idx + 1,
                    sub_query: sub_q,
                    intent,
                    weight,
                });
                if facets.len() >= max_limit {
                    return facets;
                }
            }
            return facets;
        }

        // 2. Check for Multi-Aspect / Conjunction Patterns (e.g. "pricing and benchmarks as well as architecture")
        if let Some(aspect_queries) = Self::try_decompose_aspects(trimmed) {
            for (idx, (sub_q, intent, weight)) in aspect_queries.into_iter().enumerate() {
                facets.push(AtomicQuery {
                    facet_id: idx + 1,
                    sub_query: sub_q,
                    intent,
                    weight,
                });
                if facets.len() >= max_limit {
                    return facets;
                }
            }
            if !facets.is_empty() {
                return facets;
            }
        }

        // 3. Fallback: Primary Root Query + Target Specific Clarification
        facets.push(AtomicQuery {
            facet_id: 1,
            sub_query: trimmed.to_string(),
            intent: "Primary Direct Search".to_string(),
            weight: 1.0,
        });

        if max_limit > 1 && trimmed.split_whitespace().count() >= 3 {
            // Generate focused documentation / technical summary facet
            let cleaned = trimmed
                .replace("how to ", "")
                .replace("what is ", "")
                .replace("explain ", "");
            facets.push(AtomicQuery {
                facet_id: 2,
                sub_query: format!("{} documentation overview", cleaned.trim()),
                intent: "Technical Documentation / Reference".to_string(),
                weight: 0.8,
            });
        }

        facets
    }

    fn try_decompose_comparison(query: &str) -> Option<Vec<(String, String, f64)>> {
        static VS_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
        let vs_re = VS_RE.get_or_init(|| {
            Regex::new(r"(?i)^(?:compare\s+)?(.+?)\s+(?:vs\.?|versus|compared\s+to|difference\s+between)\s+(.+?)(?:\s+in\s+(\d{4}))?$")
                .expect("comparison regex must compile")
        });

        if let Some(caps) = vs_re.captures(query) {
            let entity_a = caps.get(1)?.as_str().trim();
            let entity_b = caps.get(2)?.as_str().trim();
            let year = caps.get(3).map(|m| m.as_str().trim());

            let year_suffix = match year {
                Some(y) => format!(" {}", y),
                None => String::new(),
            };

            let mut results = Vec::new();
            results.push((
                format!("{} overview specifications{}", entity_a, year_suffix),
                format!("Entity Profile: {}", entity_a),
                0.9,
            ));
            results.push((
                format!("{} overview specifications{}", entity_b, year_suffix),
                format!("Entity Profile: {}", entity_b),
                0.9,
            ));
            results.push((
                format!(
                    "{} vs {} comparison benchmarks{}",
                    entity_a, entity_b, year_suffix
                ),
                "Direct Comparative Analysis".to_string(),
                1.0,
            ));

            return Some(results);
        }

        None
    }

    fn try_decompose_aspects(query: &str) -> Option<Vec<(String, String, f64)>> {
        // Match conjunction separators like "and", "as well as", ";", "including"
        if !query.contains(" and ") && !query.contains(" as well as ") && !query.contains(';') {
            return None;
        }

        let parts: Vec<&str> = if query.contains(';') {
            query
                .split(';')
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect()
        } else if query.contains(" as well as ") {
            query
                .split(" as well as ")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect()
        } else {
            query
                .split(" and ")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect()
        };

        if parts.len() < 2 {
            return None;
        }

        // Primary entity usually comes in part 0
        let base_subject = parts[0];
        let mut results = Vec::new();

        results.push((
            query.to_string(),
            "Synthesized Holistic Query".to_string(),
            1.0,
        ));

        for (idx, part) in parts.iter().enumerate() {
            let sub_query = if idx == 0 {
                part.to_string()
            } else if part.split_whitespace().count() <= 3 {
                format!("{} {}", base_subject, part)
            } else {
                part.to_string()
            };

            results.push((sub_query, format!("Aspect Facet: {}", part), 0.85));
        }

        Some(results)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_decompose_comparison_vs() {
        let facets = QueryDecomposer::decompose("RTX 4070 vs RX 7800 XT in 2026", 3);
        assert_eq!(facets.len(), 3);
        assert!(facets[0].sub_query.contains("RTX 4070"));
        assert!(facets[1].sub_query.contains("RX 7800 XT"));
        assert!(facets[2].sub_query.contains("comparison"));
    }

    #[test]
    fn test_decompose_conjunction() {
        let facets = QueryDecomposer::decompose(
            "Rust async runtime performance as well as memory overhead",
            3,
        );
        assert!(facets.len() >= 2);
        assert_eq!(facets[0].intent, "Synthesized Holistic Query");
    }

    #[test]
    fn test_decompose_simple_query() {
        let facets = QueryDecomposer::decompose("how to build sqlite in rust", 2);
        assert_eq!(facets.len(), 2);
        assert_eq!(facets[0].sub_query, "how to build sqlite in rust");
        assert!(facets[1].sub_query.contains("documentation overview"));
    }
}
