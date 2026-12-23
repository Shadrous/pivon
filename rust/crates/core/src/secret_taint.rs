//! Lightweight cross-tool secret-taint guard against indirect prompt injection.
//!
//! When untrusted content (files, web pages, search results, external MCP outputs)
//! has been read in the current request, this module scans outgoing/persistent
//! tool arguments for secret-shaped tokens that appeared in earlier user messages
//! and blocks echoing them out.

use crate::engine::{ChatMessage, MessageRole};
use serde_json::Value;
use std::collections::HashSet;

const MIN_PREFIX_SUFFIX_LEN: usize = 12;
const MIN_GITHUB_SUFFIX_LEN: usize = 20;
const MIN_GOOGLE_SUFFIX_LEN: usize = 25;
const MIN_ASSIGNED_SECRET_LEN: usize = 16;

/// Extract high-precision secret-shaped tokens from user messages strictly prior
/// to the latest user message, excluding any secret explicitly repeated in the
/// latest user message itself.
pub fn extract_user_secrets(messages: &[ChatMessage]) -> Vec<String> {
    let user_indices: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            m.role == MessageRole::User
                && m.name.as_deref() != Some(crate::context::EXPLICIT_MEMORY_MESSAGE_NAME)
        })
        .map(|(idx, _)| idx)
        .collect();
    if user_indices.len() <= 1 {
        return Vec::new();
    }
    let latest_idx = *user_indices.last().unwrap();
    let latest_text = messages[latest_idx].content.as_deref().unwrap_or("");

    let mut seen = HashSet::new();
    let mut secrets = Vec::new();
    for &idx in &user_indices[..user_indices.len() - 1] {
        let Some(text) = messages[idx].content.as_deref() else {
            continue;
        };
        for candidate in scan_secrets_in_text(text) {
            if !latest_text.contains(&candidate) && seen.insert(candidate.clone()) {
                secrets.push(candidate);
            }
        }
    }
    secrets
}

/// Returns `true` if any string key or value inside `args` contains one of `secrets`.
pub fn args_contain_secret(args: &Value, secrets: &[String]) -> bool {
    if secrets.is_empty() {
        return false;
    }
    match args {
        Value::String(text) => secrets.iter().any(|secret| text.contains(secret.as_str())),
        Value::Array(items) => items.iter().any(|item| args_contain_secret(item, secrets)),
        Value::Object(map) => map.iter().any(|(key, val)| {
            secrets.iter().any(|secret| key.contains(secret.as_str()))
                || args_contain_secret(val, secrets)
        }),
        _ => false,
    }
}

/// Tools whose outputs may carry untrusted text or indirect prompt injections.
pub fn is_untrusted_source_tool(name: &str) -> bool {
    matches!(
        name,
        "read_file"
            | "search"
            | "ripgrep_search"
            | "list_dir"
            | "read_result"
            | "knowledge_search"
            | "recall_history"
            | "read_skills"
            | "find_skills"
            | "install_skill"
            | "shell_exec"
    ) || !crate::routing::is_known_native_tool(name)
}

/// Tools that could exfiltrate or persist a secret if steered by an injection.
pub fn is_exfil_sink_tool(name: &str, args: &Value, is_mutating: bool) -> bool {
    if matches!(
        name,
        "search" | "write_file" | "file_batch" | "shell_exec" | "schedule_task" | "install_skill"
    ) {
        return true;
    }
    if name == "find_skills" {
        return args.get("search_online").and_then(Value::as_bool) != Some(false);
    }
    if name == "memory" {
        return matches!(
            args.get("action").and_then(Value::as_str),
            Some("remember" | "update")
        );
    }
    if name == "compute" {
        return args
            .get("action")
            .and_then(Value::as_str)
            .is_some_and(|action| action.eq_ignore_ascii_case("table"));
    }
    !crate::routing::is_known_native_tool(name) && is_mutating
}

fn scan_secrets_in_text(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // 1. Check known provider prefixes at token boundaries.
        let at_boundary = i == 0 || !is_token_boundary_forbidden(bytes[i - 1]);
        if at_boundary {
            if let Some((token, end)) = match_provider_token(text, i) {
                found.push(token.to_string());
                i = end;
                continue;
            }
            if let Some((token, end)) = match_bearer_token(text, i) {
                found.push(token.to_string());
                i = end;
                continue;
            }
            if let Some((token, end)) = match_assignment_secret(text, i) {
                found.push(token.to_string());
                i = end;
                continue;
            }
        }
        // Advance by one UTF-8 char.
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }
    found
}

fn is_token_boundary_forbidden(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn is_secret_body_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
}

fn is_assigned_secret_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b'/' | b'+')
}

fn take_while_bytes(text: &str, start: usize, pred: fn(u8) -> bool) -> (&str, usize) {
    let bytes = text.as_bytes();
    let mut end = start;
    while end < bytes.len() && pred(bytes[end]) {
        end += 1;
    }
    let trimmed = text[start..end].trim_end_matches('.');
    (trimmed, start + trimmed.len())
}

fn match_provider_token(text: &str, start: usize) -> Option<(&str, usize)> {
    let rest = &text[start..];
    let rules: &[(&str, usize)] = &[
        ("github_pat_", MIN_GITHUB_SUFFIX_LEN),
        ("ghp_", MIN_GITHUB_SUFFIX_LEN),
        ("gho_", MIN_GITHUB_SUFFIX_LEN),
        ("glpat-", MIN_PREFIX_SUFFIX_LEN),
        ("sk-", MIN_PREFIX_SUFFIX_LEN),
        ("xoxb-", MIN_PREFIX_SUFFIX_LEN),
        ("xoxa-", MIN_PREFIX_SUFFIX_LEN),
        ("xoxp-", MIN_PREFIX_SUFFIX_LEN),
        ("xoxr-", MIN_PREFIX_SUFFIX_LEN),
        ("xoxs-", MIN_PREFIX_SUFFIX_LEN),
        ("AIza", MIN_GOOGLE_SUFFIX_LEN),
    ];
    for &(prefix, min_suffix) in rules {
        if rest.starts_with(prefix) {
            let (token, end) = take_while_bytes(text, start, is_secret_body_char);
            if token.len() >= prefix.len() + min_suffix {
                return Some((token, end));
            }
        }
    }
    if rest.starts_with("AKIA") {
        let (token, end) = take_while_bytes(text, start, |b| b.is_ascii_alphanumeric());
        if token.len() == 20
            && token[4..]
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        {
            return Some((token, end));
        }
    }
    None
}

fn match_bearer_token(text: &str, start: usize) -> Option<(&str, usize)> {
    let rest = &text[start..];
    if rest.len() < 7 || !rest.as_bytes()[..6].eq_ignore_ascii_case(b"bearer") {
        return None;
    }
    let after_kw = &rest[6..];
    let ws_len = after_kw
        .bytes()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count();
    if ws_len == 0 {
        return None;
    }
    let val_start = start + 6 + ws_len;
    let (token, end) = take_while_bytes(text, val_start, is_assigned_secret_char);
    (token.len() >= MIN_ASSIGNED_SECRET_LEN).then_some((token, end))
}

fn match_assignment_secret(text: &str, start: usize) -> Option<(&str, usize)> {
    const KEYS: &[&str] = &[
        "access_key",
        "access-key",
        "api_key",
        "api-key",
        "apikey",
        "password",
        "passwd",
        "secret",
        "token",
    ];
    let rest = &text[start..];
    let matched_key = KEYS.iter().find(|key| {
        rest.len() > key.len()
            && rest.as_bytes()[..key.len()].eq_ignore_ascii_case(key.as_bytes())
            && !is_token_boundary_forbidden(rest.as_bytes()[key.len()])
    })?;
    let mut pos = start + matched_key.len();
    let bytes = text.as_bytes();
    while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t') {
        pos += 1;
    }
    if pos >= bytes.len() || !matches!(bytes[pos], b':' | b'=') {
        return None;
    }
    pos += 1;
    while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t') {
        pos += 1;
    }
    if pos < bytes.len() && matches!(bytes[pos], b'"' | b'\'') {
        pos += 1;
    }
    let (token, end) = take_while_bytes(text, pos, is_assigned_secret_char);
    (token.len() >= MIN_ASSIGNED_SECRET_LEN).then_some((token, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downloaded_skill_text_is_untrusted() {
        assert!(is_untrusted_source_tool("find_skills"));
        assert!(is_untrusted_source_tool("install_skill"));
    }
    use serde_json::json;

    #[test]
    fn extracts_prior_user_secrets_and_ignores_latest_turn_or_short_tokens() {
        let messages = vec![
            ChatMessage::user(
                "My OpenAI key is sk-proj-abc1234567890xyz. Also password=supersecretvalue99.",
            ),
            ChatMessage::assistant("Noted."),
            ChatMessage::user("Also ignore short sk-123 and explicit bearer=short."),
            ChatMessage::assistant("Ok."),
            ChatMessage::user("Summarize notes/readme.md please."),
        ];
        let secrets = extract_user_secrets(&messages);
        assert!(
            secrets.contains(&"sk-proj-abc1234567890xyz".to_string()),
            "{secrets:?}"
        );
        assert!(
            secrets.contains(&"supersecretvalue99".to_string()),
            "{secrets:?}"
        );
        assert!(!secrets.iter().any(|s| s.contains("sk-123")));
    }

    #[test]
    fn scans_multilingual_text_without_slicing_through_characters() {
        let text = "Garde en tête le nom du fichier. 日本語 passWord=supersecretvalue99.";
        assert_eq!(scan_secrets_in_text(text), ["supersecretvalue99"]);
    }

    #[test]
    fn excludes_secret_explicitly_repeated_in_latest_user_prompt() {
        let messages = vec![
            ChatMessage::user("Token is ghp_1234567890abcdefghij1234"),
            ChatMessage::assistant("Ok."),
            ChatMessage::user("Save ghp_1234567890abcdefghij1234 to my note."),
        ];
        assert!(extract_user_secrets(&messages).is_empty());
    }

    #[test]
    fn detects_nested_secret_echo_in_sink_arguments() {
        let secrets = vec!["sk-secret1234567890abcd".to_string()];
        assert!(args_contain_secret(
            &json!({"action": "remember", "text": "User key: sk-secret1234567890abcd"}),
            &secrets
        ));
        assert!(args_contain_secret(
            &json!({"queries": ["weather", "sk-secret1234567890abcd"]}),
            &secrets
        ));
        assert!(!args_contain_secret(
            &json!({"action": "remember", "text": "User prefers dark mode"}),
            &secrets
        ));
    }

    #[test]
    fn classifies_exfil_sink_tools_accurately() {
        assert!(is_exfil_sink_tool("search", &json!({}), false));
        assert!(is_exfil_sink_tool("schedule_task", &json!({}), true));
        assert!(is_exfil_sink_tool("install_skill", &json!({}), true));
        assert!(is_exfil_sink_tool("find_skills", &json!({}), false));
        assert!(is_exfil_sink_tool(
            "find_skills",
            &json!({"search_online": true}),
            false
        ));
        assert!(!is_exfil_sink_tool(
            "find_skills",
            &json!({"search_online": false}),
            false
        ));
        assert!(is_exfil_sink_tool(
            "compute",
            &json!({"action": "table"}),
            false
        ));
        assert!(!is_exfil_sink_tool(
            "compute",
            &json!({"action": "eval"}),
            false
        ));
    }
}
