//! Grounded citation check for final answers.
//!
//! Search evidence reaches the user twice: as the collapsible Sources panel
//! and through what the model writes. Small models often drop citations or
//! cite numbers that do not exist. This check runs after the answer is
//! complete and only ever appends text (the answer has already streamed):
//!
//! - a valid `[n]` citation, URL or source domain in the answer: nothing added;
//! - `[n]` markers that match no returned source: a note naming them;
//! - no citation at all: a short "Sources:" line listing only the returned
//!   sources whose title or snippet shares specific content with the answer
//!   (numbers, or at least two distinctive words). Sources the answer does
//!   not reflect are never listed, so the line is attribution, not a dump.

use piertanova_memory::search_graph::models::SourceEvidence;
use std::collections::BTreeSet;

/// At most this many sources are listed in an appended Sources line.
const MAX_LISTED: usize = 3;

/// Text to append to the answer, if any. `numbered` is the largest source
/// number any single tool result in this request showed the model.
pub fn citation_addendum(
    answer: &str,
    sources: &[SourceEvidence],
    numbered: usize,
) -> Option<String> {
    if sources.is_empty() {
        return None;
    }
    let markers = citation_markers(answer);
    let invalid: Vec<usize> = markers
        .iter()
        .copied()
        .filter(|n| *n == 0 || *n > numbered)
        .collect();
    let lower = answer.to_lowercase();
    let names_a_source = sources.iter().any(|source| {
        (!source.url.is_empty() && lower.contains(&source.url.to_lowercase()))
            || (!source.domain.is_empty() && lower.contains(&source.domain.to_lowercase()))
    });
    if markers.len() > invalid.len() || names_a_source {
        if invalid.is_empty() {
            return None;
        }
        let list = invalid
            .iter()
            .map(|n| format!("[{n}]"))
            .collect::<Vec<_>>()
            .join(", ");
        return Some(format!("\n\n⚠️ {list} does not match any returned source."));
    }

    let supported = supporting_sources(answer, sources);
    if supported.is_empty() {
        return None;
    }
    let links = supported
        .iter()
        .map(|source| {
            let label = if source.domain.is_empty() {
                &source.url
            } else {
                &source.domain
            };
            format!("[{label}]({})", source.url)
        })
        .collect::<Vec<_>>()
        .join(" · ");
    // Match the answer's language for the one label this adds.
    let turkish = answer.chars().any(|c| "ğışĞİŞ".contains(c));
    let label = if turkish { "Kaynaklar" } else { "Sources" };
    Some(format!("\n\n{label}: {links}"))
}

/// Numbers cited as `[1]`, `[1, 2]` or `[1][2]`. Markdown links (`[text](url)`)
/// and non-numeric brackets are ignored.
pub fn citation_markers(text: &str) -> BTreeSet<usize> {
    let mut markers = BTreeSet::new();
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let Some(close) = after.find(']') else { break };
        let inside = &after[..close];
        let is_link = after[close + 1..].starts_with('(');
        if !is_link && !inside.trim().is_empty() {
            let numbers: Option<Vec<usize>> = inside
                .split([',', ';', '-', '–'])
                .map(|part| part.trim().parse().ok())
                .collect();
            if let Some(numbers) = numbers {
                markers.extend(numbers);
            }
        }
        rest = &after[close + 1..];
    }
    markers
}

/// Sources whose title or snippet shares specific content with the answer,
/// in the order the model saw them, deduplicated by URL.
fn supporting_sources<'a>(answer: &str, sources: &'a [SourceEvidence]) -> Vec<&'a SourceEvidence> {
    let answer_terms = content_terms(answer);
    let mut seen = BTreeSet::new();
    let mut supported = Vec::new();
    for source in sources {
        if source.url.is_empty() || !seen.insert(source.url.as_str()) {
            continue;
        }
        let source_terms = content_terms(&format!("{} {}", source.title, source.snippet));
        let shared: Vec<&String> = answer_terms.intersection(&source_terms).collect();
        let numeric = shared
            .iter()
            .any(|term| term.chars().any(|c| c.is_ascii_digit()));
        if numeric || shared.len() >= 2 {
            supported.push(source);
            if supported.len() == MAX_LISTED {
                break;
            }
        }
    }
    supported
}

/// Distinctive terms: numbers (with their separators removed) and words of
/// five or more letters that are not common function words.
fn content_terms(text: &str) -> BTreeSet<String> {
    const COMMON: &[&str] = &[
        "about",
        "after",
        "again",
        "according",
        "although",
        "because",
        "before",
        "being",
        "below",
        "between",
        "could",
        "during",
        "every",
        "first",
        "found",
        "their",
        "there",
        "these",
        "those",
        "three",
        "through",
        "today",
        "under",
        "until",
        "which",
        "while",
        "would",
        "should",
        "where",
        "other",
        "source",
        "sources",
        "result",
        "results",
        "search",
        "based",
        "information",
        "latest",
        "current",
        "currently",
        "recent",
        "however",
        "answer",
        "question",
        "around",
        "approximately",
        "since",
        "still",
        "ancak",
        "göre",
        "kadar",
        "olarak",
        "şimdi",
        "bugün",
        "sonra",
        "önce",
        "itibaren",
    ];
    let lower = text.to_lowercase();
    let mut terms = BTreeSet::new();
    for raw in lower.split(|c: char| !(c.is_alphanumeric() || c == '.' || c == ',')) {
        let token = raw.trim_matches(|c: char| c == '.' || c == ',');
        if token.is_empty() {
            continue;
        }
        if token.chars().any(|c| c.is_ascii_digit()) {
            let digits: String = token
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .collect();
            // Single digits and bare years are too common to attribute by.
            if digits.len() >= 2 && !(digits.len() == 4 && digits.starts_with("20")) {
                terms.insert(digits);
            }
            continue;
        }
        for word in token.split(['.', ',']) {
            if word.chars().count() >= 5 && !COMMON.contains(&word) {
                terms.insert(word.to_string());
            }
        }
    }
    terms
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(n: usize, domain: &str, title: &str, snippet: &str) -> SourceEvidence {
        SourceEvidence {
            source_id: format!("s{n}"),
            url: format!("https://{domain}/page{n}"),
            title: title.to_string(),
            snippet: snippet.to_string(),
            domain: domain.to_string(),
            provider: "fixture".to_string(),
            relevance_score: 0.5,
            rank_score: 0.5,
            domain_prior_score: 5.0,
            legacy_rating_count: 0,
            domain_preference: None,
            preference_available: false,
        }
    }

    fn race_sources() -> Vec<SourceEvidence> {
        vec![
            source(
                1,
                "formula1.com",
                "Las Vegas Grand Prix 2026: Norris takes victory",
                "Lando Norris won the Las Vegas Grand Prix on 8 November 2026, ahead of Max Verstappen.",
            ),
            source(
                2,
                "cooking.example",
                "Ten pasta recipes",
                "Boil water, add salt and cook the pasta for nine minutes.",
            ),
        ]
    }

    #[test]
    fn valid_citations_or_named_sources_add_nothing() {
        let sources = race_sources();
        for answer in [
            "Lando Norris won in Las Vegas [1].",
            "Norris won [1][2].",
            "According to formula1.com, Norris won.",
        ] {
            assert_eq!(citation_addendum(answer, &sources, 2), None, "{answer}");
        }
    }

    #[test]
    fn uncited_answer_lists_only_sources_it_reflects() {
        let note = citation_addendum(
            "Lando Norris won the Las Vegas Grand Prix, ahead of Verstappen.",
            &race_sources(),
            2,
        )
        .unwrap();
        assert_eq!(
            note,
            "\n\nSources: [formula1.com](https://formula1.com/page1)"
        );
    }

    #[test]
    fn numbers_alone_attribute_a_source() {
        let sources = vec![source(
            1,
            "ine.pt",
            "Lisbon population",
            "The municipality of Lisbon had 567,131 residents in the 2025 estimate.",
        )];
        let note = citation_addendum("About 567,131 people live there.", &sources, 1).unwrap();
        assert!(note.contains("ine.pt"), "{note}");
    }

    #[test]
    fn unrelated_answer_gets_no_sources_line() {
        assert_eq!(
            citation_addendum("I could not verify that.", &race_sources(), 2),
            None
        );
    }

    #[test]
    fn citations_beyond_the_returned_sources_are_flagged() {
        let note = citation_addendum("Norris won [1], see also [4].", &race_sources(), 2).unwrap();
        assert_eq!(note, "\n\n⚠️ [4] does not match any returned source.");
        // Only invalid markers and no other citation: treat as uncited, attribute.
        let note =
            citation_addendum("Lando Norris won in Las Vegas [7].", &race_sources(), 2).unwrap();
        assert!(note.starts_with("\n\nSources: [formula1.com]"), "{note}");
    }

    #[test]
    fn turkish_answers_get_a_turkish_label() {
        let sources = vec![source(
            1,
            "mgm.gov.tr",
            "İstanbul Hava Durumu",
            "Bugün öğleden sonra hafif yağmur bekleniyor. En yüksek sıcaklık 14°C.",
        )];
        let note = citation_addendum(
            "Bugün İstanbul'da hafif yağmur bekleniyor, en yüksek 14°C.",
            &sources,
            1,
        )
        .unwrap();
        assert!(note.starts_with("\n\nKaynaklar: [mgm.gov.tr]"), "{note}");
    }

    #[test]
    fn no_sources_means_no_addendum() {
        assert_eq!(citation_addendum("Norris won.", &[], 0), None);
    }

    #[test]
    fn markers_parse_lists_and_skip_links() {
        let markers = citation_markers("A [1, 3] b [2] c [site](https://x) d [note] e [5-6]");
        assert_eq!(markers.into_iter().collect::<Vec<_>>(), vec![1, 2, 3, 5, 6]);
    }
}
