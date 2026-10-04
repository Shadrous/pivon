use regex::Regex;
use std::collections::HashSet;
use std::sync::OnceLock;

fn terms(text: &str) -> HashSet<String> {
    const STOP: &[&str] = &[
        "a", "an", "and", "are", "as", "at", "be", "been", "being", "by", "can", "could", "did",
        "do", "does", "for", "from", "had", "has", "have", "he", "her", "his", "how", "i", "in",
        "is", "it", "its", "of", "on", "or", "she", "that", "the", "their", "them", "there",
        "these", "they", "this", "those", "to", "was", "we", "were", "what", "when", "where",
        "which", "who", "why", "will", "with", "would", "you", "your",
    ];
    let mut result = HashSet::new();
    let mut token = String::new();
    let mut push = |token: &mut String| {
        if token.chars().count() > 1 && !STOP.contains(&token.as_str()) {
            result.insert(match token.as_str() {
                "heights" | "tall" | "stature" => "height".to_owned(),
                _ => token.clone(),
            });
        }
        token.clear();
    };
    for character in text.chars().flat_map(char::to_lowercase) {
        let character = match character {
            'ı' => 'i',
            'ç' => 'c',
            'ğ' => 'g',
            'ö' => 'o',
            'ş' => 's',
            'ü' => 'u',
            _ => character,
        };
        if character.is_alphanumeric() {
            token.push(character);
        } else {
            push(&mut token);
        }
    }
    push(&mut token);
    result
}

fn paired_human_height(text: &str) -> bool {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(
        r"(?is)(?:\b(?:1[.,][2-9]\d?|2[.,][0-3]\d?)\s*(?:m|meters?|metres?)\s*\(\s*[4-7]\s*(?:ft|feet|foot)\s*(?:[0-9]|1[01])(?:[.,]\d+)?\s*(?:in|inches?)\s*\)|\b(?:12\d|1[3-9]\d|2[0-3]\d)\s*cm\s*\(\s*[4-7]\s*(?:ft|feet|foot)\s*(?:[0-9]|1[01])(?:[.,]\d+)?\s*(?:in|inches?)\s*\)|\b[4-7]\s*(?:ft|feet|foot)\s*(?:[0-9]|1[01])(?:[.,]\d+)?\s*(?:in|inches?)\s*\(\s*(?:1[.,][2-9]\d?|2[.,][0-3]\d?)\s*(?:m|meters?|metres?)\s*\)|\b[4-7]\s*(?:ft|feet|foot)\s*(?:[0-9]|1[01])(?:[.,]\d+)?\s*(?:in|inches?)\s*\(\s*(?:12\d|1[3-9]\d|2[0-3]\d)\s*cm\s*\))"
    ).expect("valid paired human height expression")).is_match(text)
}

/// Return a match fraction for a candidate, or `None` when it fails the shared
/// relevance and human-height/object-collision checks.
pub fn candidate_relevance(query: &str, title: &str, snippet: &str) -> Option<f64> {
    let query_terms = terms(query);
    if query_terms.is_empty() {
        return Some(1.0);
    }
    let text = format!("{title} {snippet}");
    let result_terms = terms(&text);
    let measurement = paired_human_height(&text);
    if query_terms.contains("height") {
        const OBJECTS: &[&str] = &[
            "airport",
            "bridge",
            "building",
            "bust",
            "dam",
            "mask",
            "monument",
            "runway",
            "sculpture",
            "statue",
            "tower",
            "viaduct",
        ];
        let query_object = OBJECTS.iter().any(|term| query_terms.contains(*term));
        let result_object = OBJECTS.iter().any(|term| result_terms.contains(*term));
        let has_signal = result_terms.contains("height") || measurement;
        if !has_signal || (result_object && !query_object) {
            return None;
        }
    }
    let matches = query_terms
        .iter()
        .filter(|term| result_terms.contains(*term) || (**term == "height" && measurement))
        .count();
    let required = if query_terms.len() == 1 {
        1
    } else {
        2.max(query_terms.len().div_ceil(2))
    };
    (matches >= required).then_some(matches as f64 / query_terms.len() as f64)
}
