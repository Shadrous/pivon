//! Deterministic-first pre-extraction for local tools (`1.19`).
//!
//! Small models lose accuracy when handed raw ANSI logs, repetitive grep hits,
//! or context-free slices of large files. These pure Rust transforms run
//! before the model sees the output so it reasons over clean signal.

use std::collections::BTreeMap;

/// Strip ANSI CSI/OSC escape sequences from terminal output.
pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        out.push(ch);
    }
    out
}

/// Clean shell output: strip ANSI codes, collapse consecutive identical lines,
/// and when overly long (>4,000 chars), preserve error/traceback lines plus a
/// compact head and tail.
pub fn clean_shell_output(raw: &str) -> String {
    let stripped = strip_ansi(raw);
    let mut collapsed: Vec<String> = Vec::new();
    let mut prev: Option<&str> = None;
    let mut repeat_count = 0usize;

    let flush = |out: &mut Vec<String>, count: &mut usize| {
        if *count > 0 {
            out.push(format!(
                "... (repeated {} more time{})",
                *count,
                if *count == 1 { "" } else { "s" }
            ));
            *count = 0;
        }
    };

    for line in stripped.lines() {
        let trimmed = line.trim_end();
        if prev == Some(trimmed) && !trimmed.is_empty() {
            repeat_count += 1;
        } else {
            flush(&mut collapsed, &mut repeat_count);
            collapsed.push(trimmed.to_string());
            prev = Some(trimmed);
        }
    }
    flush(&mut collapsed, &mut repeat_count);

    let joined = collapsed.join("\n");
    if joined.len() <= 4_000 {
        return joined;
    }

    // Keep head (15 lines), all error/traceback lines (up to 40), and tail (25 lines).
    let total = collapsed.len();
    let head_end = 15.min(total);
    let tail_start = total.saturating_sub(25).max(head_end);
    let mut out: Vec<String> = collapsed[..head_end].to_vec();

    let mut error_lines = Vec::new();
    for (idx, line) in collapsed[head_end..tail_start].iter().enumerate() {
        let lower = line.to_ascii_lowercase();
        if lower.contains("error")
            || lower.contains("failed")
            || lower.contains("panic")
            || lower.contains("traceback")
            || lower.contains("exception")
            || lower.contains("assertion")
        {
            error_lines.push(format!("L{}: {}", head_end + idx + 1, line));
            if error_lines.len() >= 40 {
                break;
            }
        }
    }

    let skipped = tail_start.saturating_sub(head_end);
    if skipped > 0 {
        out.push(format!("... ({skipped} middle lines omitted) ..."));
    }
    if !error_lines.is_empty() {
        out.push("[Key error/failure lines]:".to_string());
        out.extend(error_lines);
    }
    out.extend_from_slice(&collapsed[tail_start..]);
    out.join("\n")
}

/// Group `path:line: text` ripgrep matches by file and cap repetitive hits per
/// file so one noisy file does not drown matches elsewhere.
pub fn compact_ripgrep_matches(matches: &[String], max_per_file: usize) -> String {
    if matches.len() <= max_per_file {
        return matches.join("\n");
    }
    let mut grouped: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut ungrouped: Vec<&str> = Vec::new();
    for item in matches {
        if let Some((path, rest)) = item.split_once(':') {
            grouped.entry(path).or_default().push(rest);
        } else {
            ungrouped.push(item.as_str());
        }
    }
    if grouped.len() <= 1 {
        return matches.join("\n");
    }
    let mut lines = Vec::new();
    for (path, hits) in grouped {
        let total = hits.len();
        lines.push(format!(
            "{path} ({total} match{}):",
            if total == 1 { "" } else { "es" }
        ));
        for hit in hits.iter().take(max_per_file) {
            lines.push(format!("  {hit}"));
        }
        if total > max_per_file {
            lines.push(format!("  ... (+{} more in {path})", total - max_per_file));
        }
    }
    for extra in ungrouped {
        lines.push(extra.to_string());
    }
    lines.join("\n")
}

/// Extract a compact top-level symbol/heading outline for a large file so a
/// sliced `read_file` gives the model the map before the slice.
pub fn extract_file_outline(lines: &[&str], max_items: usize) -> Option<String> {
    if lines.len() < 40 {
        return None;
    }
    let mut items = Vec::new();
    for (idx, raw) in lines.iter().enumerate() {
        let trimmed = raw.trim();
        let is_heading = trimmed.starts_with("# ") || trimmed.starts_with("## ");
        let is_symbol = trimmed.starts_with("pub fn ")
            || trimmed.starts_with("pub async fn ")
            || trimmed.starts_with("fn ")
            || trimmed.starts_with("async fn ")
            || trimmed.starts_with("pub struct ")
            || trimmed.starts_with("struct ")
            || trimmed.starts_with("pub enum ")
            || trimmed.starts_with("enum ")
            || trimmed.starts_with("impl ")
            || trimmed.starts_with("class ")
            || trimmed.starts_with("def ")
            || trimmed.starts_with("export function ")
            || trimmed.starts_with("function ");
        if is_heading || is_symbol {
            let sig: String = trimmed.chars().take(72).collect();
            items.push(format!("L{}: {sig}", idx + 1));
            if items.len() >= max_items {
                break;
            }
        }
    }
    if items.is_empty() {
        return None;
    }
    Some(format!(
        "[File outline ({} lines): {}]",
        lines.len(),
        items.join(" | ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_shell_output_strips_ansi_and_collapses_repeats() {
        let raw = "\x1b[32mCompiling foo\x1b[0m\nwaiting...\nwaiting...\nwaiting...\nDone";
        let cleaned = clean_shell_output(raw);
        assert!(!cleaned.contains("\x1b["));
        assert!(cleaned.contains("Compiling foo"));
        assert!(cleaned.contains("repeated 2 more times"));
        assert!(cleaned.contains("Done"));
    }

    #[test]
    fn compact_ripgrep_groups_by_file_and_caps_noisy_files() {
        let mut hits = Vec::new();
        for i in 1..=12 {
            hits.push(format!("noisy.rs:{i}: match {i}"));
        }
        hits.push("clean.rs:5: match ok".to_string());
        let compacted = compact_ripgrep_matches(&hits, 4);
        assert!(compacted.contains("noisy.rs (12 matches):"));
        assert!(compacted.contains("+8 more in noisy.rs"));
        assert!(compacted.contains("clean.rs (1 match):"));
    }

    #[test]
    fn extract_file_outline_maps_large_files_only() {
        let mut lines = vec!["// filler"; 45];
        lines[2] = "pub struct AuthConfig {";
        lines[20] = "pub fn verify_token(token: &str) -> bool {";
        let outline = extract_file_outline(&lines, 10).unwrap();
        assert!(outline.contains("L3: pub struct AuthConfig"));
        assert!(outline.contains("L21: pub fn verify_token"));
        assert!(extract_file_outline(&lines[..10], 10).is_none());
    }
}
