use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MAX_SOURCE_TITLE_BYTES: usize = 2_000;
pub const MAX_SOURCE_SNIPPET_BYTES: usize = 8_000;

pub fn truncate_source_preview(text: &str, max_bytes: usize) -> String {
    let mut end = text.len().min(max_bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Source data retained independently from model-facing search prose.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SourceEvidence {
    pub source_id: String,
    pub url: String,
    pub title: String,
    pub snippet: String,
    pub domain: String,
    pub provider: String,
    pub relevance_score: f64,
    pub rank_score: f64,
    pub domain_prior_score: f64,
    /// Aggregate legacy ratings whose individual origin may be unknown.
    pub legacy_rating_count: i64,
    pub domain_preference: Option<i8>,
    pub preference_available: bool,
}

/// Admission rule shared by live search evidence and backup validation.
pub fn is_citable_source_url(url: &str) -> bool {
    if url.chars().any(char::is_control) {
        return false;
    }
    reqwest::Url::parse(url).is_ok_and(|parsed| {
        matches!(parsed.scheme(), "http" | "https")
            && parsed.host_str().is_some()
            && parsed.username().is_empty()
            && parsed.password().is_none()
    })
}

/// Stable identifier for a source URL, independent of its provider or result order.
pub fn source_identity(url: &str) -> String {
    let normalized = url.trim();
    let digest = Sha256::digest(normalized.as_bytes());
    format!(
        "sha256:{}",
        digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    )
}

#[cfg(test)]
mod tests {
    use super::source_identity;

    #[test]
    fn source_identity_preserves_case_sensitive_path_and_query() {
        assert_ne!(
            source_identity("https://example.com/Foo"),
            source_identity("https://example.com/foo")
        );
        assert_ne!(
            source_identity("https://example.com/page?item=A"),
            source_identity("https://example.com/page?item=a")
        );
        assert_eq!(
            source_identity("https://example.com/page"),
            source_identity(" https://example.com/page ")
        );
    }
}
