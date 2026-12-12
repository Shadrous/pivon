//! M3: Hybrid episodic conversation history indexing, branch-scoped recall,
//! and `Forget = Deletion` scrubbing.
//!
//! Combines SQLite FTS5 (`unicode61 remove_diacritics 2`) exact/lexical search
//! with MiniLM dense embeddings via Reciprocal Rank Fusion (RRF), strictly
//! filtered to the active conversation branch lineage.

use super::{MessageRecord, MetadataStore, ToolOutcomeStatus};
use anyhow::{Context, Result};
use rusqlite::{params, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[cfg(test)]
std::thread_local! {
    static AFTER_SNAPSHOT_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
}

/// One source-backed episodic hit returned from `search_episodic_history`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EpisodicHit {
    pub message_id: String,
    pub session_id: String,
    pub role: String,
    pub created_at: u64,
    /// 1-based position along the active branch lineage (higher = more recent).
    pub turn_index: usize,
    pub excerpt: String,
    pub score: f64,
    pub matched_lexical: bool,
    pub matched_semantic: bool,
}

fn encode_f32_le(vec: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(vec.len() * 4);
    for &v in vec {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes
}

fn decode_f32_le(bytes: &[u8]) -> Option<Vec<f32>> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4);
    for &chunk in bytes.as_chunks::<4>().0 {
        out.push(f32::from_le_bytes(chunk));
    }
    Some(out)
}

fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f32;
    let mut na = 0.0f32;
    let mut nb = 0.0f32;
    for (&x, &y) in a.iter().zip(b.iter()) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    let denom = na.sqrt() * nb.sqrt();
    if denom > 1e-9 {
        dot / denom
    } else {
        0.0
    }
}

/// Common English and Turkish function words excluded from FTS5 `OR` queries so
/// natural-language questions do not match unrelated turns on filler words.
fn is_fts_stopword(lower: &str) -> bool {
    matches!(
        lower,
        "an" | "as"
            | "at"
            | "be"
            | "by"
            | "do"
            | "if"
            | "in"
            | "is"
            | "it"
            | "my"
            | "no"
            | "of"
            | "on"
            | "or"
            | "so"
            | "to"
            | "up"
            | "we"
            | "all"
            | "and"
            | "any"
            | "are"
            | "but"
            | "can"
            | "did"
            | "for"
            | "had"
            | "has"
            | "her"
            | "him"
            | "his"
            | "how"
            | "its"
            | "not"
            | "our"
            | "out"
            | "she"
            | "the"
            | "was"
            | "who"
            | "why"
            | "you"
            | "also"
            | "been"
            | "does"
            | "each"
            | "from"
            | "have"
            | "into"
            | "just"
            | "more"
            | "most"
            | "only"
            | "over"
            | "some"
            | "such"
            | "than"
            | "that"
            | "them"
            | "then"
            | "they"
            | "this"
            | "very"
            | "were"
            | "what"
            | "when"
            | "with"
            | "your"
            | "about"
            | "being"
            | "could"
            | "should"
            | "their"
            | "there"
            | "these"
            | "those"
            | "where"
            | "which"
            | "while"
            | "would"
            | "ve"
            | "veya"
            | "bir"
            | "bu"
            | "şu"
            | "ile"
            | "için"
            | "ama"
            | "fakat"
            | "da"
            | "de"
            | "ki"
            | "mi"
            | "mı"
            | "mu"
            | "mü"
            | "ne"
            | "nasıl"
            | "hangi"
            | "nerede"
            | "olarak"
            | "daha"
            | "çok"
            | "gibi"
            | "kadar"
            | "olan"
            | "var"
            | "yok"
            | "ben"
            | "sen"
            | "biz"
            | "siz"
            | "onlar"
    )
}

/// Extract clean FTS5 query tokens while preserving exact identifiers (codes,
/// filenames, config keys) and Turkish/Unicode words.
fn build_fts5_query(query: &str) -> Option<String> {
    let mut terms = Vec::new();
    let mut seen = HashSet::new();
    for raw in query.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
        let trimmed = raw.trim();
        if trimmed.chars().count() < 2 {
            continue;
        }
        let lower = trimmed.to_lowercase();
        if is_fts_stopword(&lower) || !seen.insert(lower) {
            continue;
        }
        // Quote each token so FTS5 operators (AND/OR/NOT/NEAR) or punctuation
        // never cause syntax errors.
        let escaped = trimmed.replace('"', "\"\"");
        terms.push(format!("\"{escaped}\""));
    }
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" OR "))
    }
}

/// Extract high-signal exact tokens (identifiers containing digits, underscores,
/// or file extensions) so exact matches get a clear lexical boost.
fn exact_identifier_tokens(query: &str) -> Vec<String> {
    query
        .split(|c: char| {
            c.is_whitespace() || matches!(c, ',' | ';' | '?' | '!' | '(' | ')' | '"' | '\'' | '`')
        })
        .map(str::trim)
        .filter(|tok| {
            tok.len() >= 3
                && (tok.contains('_')
                    || tok.contains('.')
                    || tok.chars().any(|c| c.is_ascii_digit()))
        })
        .map(|s| s.to_lowercase())
        .collect()
}

fn make_excerpt(content: &str, max_chars: usize) -> String {
    let trimmed = content.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max_chars).collect();
    out.push('…');
    out
}

/// Tool-call linkage parsed from a serialized tool_calls_json array. Unknown
/// means the stored value is present but cannot prove an exact call-ID set
/// (malformed JSON, non-array, or entries without string ids).
#[derive(Debug, Clone, PartialEq, Eq)]
enum ToolCallLinkage {
    Known(Vec<String>),
    Unknown,
}

fn tool_call_linkage(tool_calls_json: Option<&str>) -> ToolCallLinkage {
    let Some(raw) = tool_calls_json.filter(|raw| !raw.trim().is_empty()) else {
        return ToolCallLinkage::Known(Vec::new());
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return ToolCallLinkage::Unknown;
    };
    let Some(items) = val.as_array() else {
        return ToolCallLinkage::Unknown;
    };
    let mut ids = Vec::with_capacity(items.len());
    for item in items {
        let Some(id) = item.get("id").and_then(|v| v.as_str()) else {
            return ToolCallLinkage::Unknown;
        };
        ids.push(id.to_string());
    }
    ToolCallLinkage::Known(ids)
}

/// One lightweight session-graph row used to find paired tool results by
/// durable parent/call linkage without matching on message text.
struct ScrubGraphRow {
    id: String,
    parent_message_id: Option<String>,
    role: String,
    tool_call_id: Option<String>,
    tool_calls_json: Option<String>,
}

/// Collect the contiguous tool-only descendant chain under `start_id`:
/// tool rows parented (transitively through tool rows) to the start, stopping
/// at the first non-tool child so a later turn is never crossed.
fn collect_tool_descendants(
    by_id: &HashMap<&str, &ScrubGraphRow>,
    children: &HashMap<String, Vec<String>>,
    start_id: &str,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut visited: HashSet<String> = HashSet::from([start_id.to_string()]);
    let mut queue: Vec<String> = vec![start_id.to_string()];
    while let Some(current) = queue.first().cloned() {
        queue.remove(0);
        let Some(child_ids) = children.get(current.as_str()) else {
            continue;
        };
        for child_id in child_ids {
            if !visited.insert(child_id.clone()) {
                continue;
            }
            let Some(child) = by_id.get(child_id.as_str()) else {
                continue;
            };
            if child.role == "tool" {
                out.push(child.id.clone());
                queue.push(child.id.clone());
            }
        }
    }
    out
}

fn source_references_message(
    source: &crate::sources::SourceEvidence,
    session_id: &str,
    message_id: &str,
) -> bool {
    let expected_source_id = format!("history:{message_id}");
    let expected_url = format!("pivon://history/{session_id}/{message_id}");
    let suffix = format!("/{message_id}");
    source.source_id == expected_source_id
        || source.url == expected_url
        || (source.url.starts_with("pivon://history/") && source.url.ends_with(&suffix))
}

fn is_recall_entry_header(line: &str) -> bool {
    let trimmed = line.trim_start();
    let Some((num, rest)) = trimmed.split_once(". [Turn #") else {
        return false;
    };
    !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) && !rest.is_empty()
}

const RECALL_SCRUBBED_PLACEHOLDER: &str =
    "Recalled conversation history: [referenced turn removed by user].";

fn extract_turn_number_from_title(title: &str) -> Option<usize> {
    let rest = title.trim_start().strip_prefix("Turn #")?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse::<usize>().ok()
    }
}

fn header_matches_turn_number(line: &str, turn_num: usize) -> bool {
    let trimmed = line.trim_start();
    trimmed.contains(&format!("[Turn #{turn_num} "))
        || trimmed.contains(&format!("[Turn #{turn_num}|"))
        || trimmed.contains(&format!("[Turn #{turn_num}]"))
}

fn filter_recall_lines<F>(content: &str, mut matches_target: F) -> Option<Vec<&str>>
where
    F: FnMut(&str) -> bool,
{
    let mut kept_lines: Vec<&str> = Vec::new();
    let mut skipping = false;
    let mut removed_any = false;

    for line in content.lines() {
        if is_recall_entry_header(line) {
            if matches_target(line) {
                skipping = true;
                removed_any = true;
                continue;
            }
            skipping = false;
        }
        if !skipping {
            kept_lines.push(line);
        }
    }

    removed_any.then_some(kept_lines)
}

/// Remove any recall_history entry block referencing `message_id` (matched by
/// its exact full `msg:<message_id>` token so turns sharing a timestamp prefix
/// are never collateral-scrubbed, or by unique `Turn #N` from `removed_sources`
/// for legacy persisted recall outputs, falling back to whole-result
/// invalidation when partial scrubbing is unsafe).
fn scrub_recall_output_for_message(
    content: &str,
    message_id: &str,
    removed_sources: &[crate::sources::SourceEvidence],
    kept_sources: &[crate::sources::SourceEvidence],
) -> Option<String> {
    if message_id.is_empty() {
        return None;
    }
    let needle = format!("| msg:{message_id} |");
    if let Some(kept_lines) = filter_recall_lines(content, |line| line.contains(&needle)) {
        let has_remaining_entry = kept_lines.iter().any(|line| is_recall_entry_header(line));
        return Some(if has_remaining_entry {
            kept_lines.join("\n")
        } else {
            RECALL_SCRUBBED_PLACEHOLDER.to_string()
        });
    }

    if removed_sources.is_empty() {
        return None;
    }

    // Legacy persisted recall output without `| msg:<id> |`: preserve sibling
    // excerpts only when `removed_sources` uniquely identifies a single Turn #N
    // entry block and no removed snippet remains in the kept text.
    let turn_nums: HashSet<usize> = removed_sources
        .iter()
        .filter_map(|s| extract_turn_number_from_title(&s.title))
        .collect();
    if turn_nums.len() == 1 && turn_nums.len() <= removed_sources.len() {
        let turn_num = *turn_nums.iter().next().unwrap();
        let kept_shares_turn = kept_sources
            .iter()
            .filter_map(|s| extract_turn_number_from_title(&s.title))
            .any(|t| t == turn_num);
        if !kept_shares_turn {
            if let Some(kept_lines) =
                filter_recall_lines(content, |line| header_matches_turn_number(line, turn_num))
            {
                let has_remaining_entry =
                    kept_lines.iter().any(|line| is_recall_entry_header(line));
                if has_remaining_entry {
                    let joined = kept_lines.join("\n");
                    let snippet_leaked = removed_sources.iter().any(|s| {
                        let snip = s.snippet.trim();
                        !snip.is_empty() && joined.contains(snip)
                    });
                    if !snippet_leaked {
                        return Some(joined);
                    }
                }
            }
        }
    }

    Some(RECALL_SCRUBBED_PLACEHOLDER.to_string())
}

/// Atomically scrub a message's content, attachments, tool-call arguments,
/// source snippets, and derived recall excerpts, and remove it from episodic
/// vector + FTS5 indexes, derived session summaries, and linked explicit
/// memories inside an existing IMMEDIATE transaction (`Forget = Deletion` contract).
pub(crate) fn scrub_message_in_tx(
    tx: &Transaction<'_>,
    message_id: &str,
    now: i64,
) -> Result<bool> {
    let row_info: Option<(String, Option<String>)> = tx
        .query_row(
            "SELECT session_id, tool_calls_json FROM messages WHERE id = ?1",
            params![message_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((session_id, tool_calls_json)) = row_info else {
        return Ok(false);
    };

    // Paired tool results are found by durable linkage, never by text: the
    // contiguous tool-only descendant chain under this turn (parent links
    // through tool rows, stopping at the next non-tool turn boundary), plus,
    // when tool_calls_json parses exactly, same-session rows carrying one of
    // its call IDs. When the stored JSON is malformed the parent chain is
    // the only safe linkage; a tool row in this session that the chain and
    // its own accounting assistant cannot prove belongs elsewhere makes
    // ownership undeterminable, so fail here and let the caller's
    // transaction roll back instead of leaking or collateral-scrubbing.
    let linkage = tool_call_linkage(tool_calls_json.as_deref());
    let known_call_ids: Vec<String> = match &linkage {
        ToolCallLinkage::Known(ids) => ids.clone(),
        ToolCallLinkage::Unknown => Vec::new(),
    };

    let graph: Vec<ScrubGraphRow> = {
        let mut stmt = tx.prepare(
            "SELECT id, parent_message_id, role, tool_call_id, tool_calls_json
             FROM messages WHERE session_id = ?1 ORDER BY created_at ASC, rowid ASC",
        )?;
        let rows = stmt
            .query_map(params![session_id], |row| {
                Ok(ScrubGraphRow {
                    id: row.get(0)?,
                    parent_message_id: row.get(1)?,
                    role: row.get(2)?,
                    tool_call_id: row.get(3)?,
                    tool_calls_json: row.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    let by_id: HashMap<&str, &ScrubGraphRow> =
        graph.iter().map(|row| (row.id.as_str(), row)).collect();
    let mut children: HashMap<String, Vec<String>> = HashMap::new();
    for row in &graph {
        if let Some(parent_id) = &row.parent_message_id {
            children.entry(parent_id.clone()).or_default().push(row.id.clone());
        }
    }

    let mut paired_tool_ids: Vec<String> =
        collect_tool_descendants(&by_id, &children, message_id);
    if matches!(linkage, ToolCallLinkage::Known(_)) {
        let paired_set: HashSet<String> = paired_tool_ids.iter().cloned().collect();
        for row in &graph {
            if row.role != "tool" || paired_set.contains(row.id.as_str()) {
                continue;
            }
            let Some(call_id) = row.tool_call_id.as_deref() else {
                continue;
            };
            if !known_call_ids.iter().any(|id| id.as_str() == call_id) {
                continue;
            }
            paired_tool_ids.push(row.id.clone());
            for descendant_id in collect_tool_descendants(&by_id, &children, &row.id) {
                if !paired_tool_ids.contains(&descendant_id) {
                    paired_tool_ids.push(descendant_id);
                }
            }
        }
    }

    if matches!(linkage, ToolCallLinkage::Unknown) {
        let paired_set: HashSet<&str> = paired_tool_ids.iter().map(String::as_str).collect();
        for row in &graph {
            if row.role != "tool"
                || row.id == message_id
                || paired_set.contains(row.id.as_str())
            {
                continue;
            }
            let mut seen: HashSet<String> = HashSet::from([row.id.clone()]);
            let mut current: &ScrubGraphRow = row;
            let mut nearest_assistant: Option<&ScrubGraphRow> = None;
            let mut reached_target = false;
            loop {
                let Some(parent_id) = current.parent_message_id.as_deref() else {
                    break;
                };
                if parent_id == message_id {
                    reached_target = true;
                    break;
                }
                if !seen.insert(parent_id.to_string()) {
                    anyhow::bail!(
                        "cannot determine paired tool ownership for message '{message_id}': ancestry cycle at '{parent_id}'"
                    );
                }
                let Some(parent) = by_id.get(parent_id) else {
                    anyhow::bail!(
                        "cannot determine paired tool ownership for message '{message_id}': missing ancestor '{parent_id}'"
                    );
                };
                if nearest_assistant.is_none() && parent.role == "assistant" {
                    nearest_assistant = Some(parent);
                }
                current = parent;
            }
            if reached_target {
                // A non-tool turn boundary intervenes (otherwise the chain
                // walk above would have paired this row), so it is provably
                // a later turn, not this turn's tool result.
                continue;
            }
            let accounted = nearest_assistant.is_some_and(|assistant| {
                if collect_tool_descendants(&by_id, &children, &assistant.id)
                    .contains(&row.id)
                {
                    return true;
                }
                match tool_call_linkage(assistant.tool_calls_json.as_deref()) {
                    ToolCallLinkage::Known(ids) => row
                        .tool_call_id
                        .as_deref()
                        .is_some_and(|call_id| ids.iter().any(|id| id.as_str() == call_id)),
                    ToolCallLinkage::Unknown => false,
                }
            });
            if !accounted {
                anyhow::bail!(
                    "cannot determine paired tool ownership for message '{message_id}': tool row '{}' is not accounted for by any other turn",
                    row.id
                );
            }
        }
    }

    // 1. Permanently scrub the source turn payload (content, tool-call arguments,
    //    source snippets, attachment references, tool outcome) while preserving
    //    parent_message_id tree links.
    tx.execute(
        "UPDATE messages
         SET content = NULL,
             name = NULL,
             tool_calls_json = NULL,
             sources_json = NULL,
             attachments_json = NULL,
             tool_outcome = NULL,
             scrubbed = 1
         WHERE id = ?1",
        params![message_id],
    )?;

    // 1b. Scrub every paired tool result (payload, name, stored arguments,
    //     sources, attachment references, outcome) and collect their IDs so
    //     their episodic index rows are also deleted below.
    let mut scrubbed_ids = vec![message_id.to_string()];
    for tool_id in &paired_tool_ids {
        tx.execute(
            "UPDATE messages
             SET content = NULL,
                 name = NULL,
                 tool_calls_json = NULL,
                 sources_json = NULL,
                 attachments_json = NULL,
                 tool_outcome = NULL,
                 scrubbed = 1
             WHERE session_id = ?1 AND id = ?2",
            params![session_id, tool_id],
        )?;
        scrubbed_ids.push(tool_id.clone());
    }

    // 1c. Scrub derived recall excerpts and provenance snippets in other
    //     messages of this session that cite the forgotten turn.
    struct DerivedScrubRow {
        id: String,
        role: String,
        name: Option<String>,
        content: Option<String>,
        sources_json: Option<String>,
    }
    let candidates: Vec<DerivedScrubRow> = {
        let mut stmt = tx.prepare(
            "SELECT id, role, name, content, sources_json
             FROM messages
             WHERE session_id = ?1
               AND id != ?2
               AND (
                   sources_json IS NOT NULL
                   OR (role = 'tool' AND name = 'recall_history' AND content IS NOT NULL)
               )",
        )?;
        let rows = stmt
            .query_map(params![session_id, message_id], |row| {
                Ok(DerivedScrubRow {
                    id: row.get(0)?,
                    role: row.get(1)?,
                    name: row.get(2)?,
                    content: row.get(3)?,
                    sources_json: row.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };

    for row in candidates {
        let DerivedScrubRow {
            id: other_id,
            role: other_role,
            name: other_name,
            content: other_content,
            sources_json: other_sources_json,
        } = row;
        let mut removed_sources = Vec::new();
        let mut kept_sources = Vec::new();
        let mut updated_sources: Option<Option<String>> = None;

        // Malformed provenance cannot prove it does not cite a scrubbed
        // turn: drop the stored sources, and whole-result invalidate any
        // derived recall output, instead of silently keeping the snippet.
        let mut sources_unparseable = false;
        if let Some(raw_sources) = other_sources_json.as_deref() {
            match serde_json::from_str::<Vec<crate::sources::SourceEvidence>>(raw_sources) {
                Ok(sources) => {
                    for s in sources {
                        if scrubbed_ids
                            .iter()
                            .any(|id| source_references_message(&s, &session_id, id))
                        {
                            removed_sources.push(s);
                        } else {
                            kept_sources.push(s);
                        }
                    }
                    if !removed_sources.is_empty() {
                        updated_sources = if kept_sources.is_empty() {
                            Some(None)
                        } else {
                            Some(serde_json::to_string(&kept_sources).ok())
                        };
                    }
                }
                Err(_) => {
                    sources_unparseable = true;
                    updated_sources = Some(None);
                }
            }
        }

        let updated_content = if sources_unparseable
            && other_role == "tool"
            && other_name.as_deref() == Some("recall_history")
            && other_content.is_some()
        {
            Some(RECALL_SCRUBBED_PLACEHOLDER.to_string())
        } else if other_role == "tool"
            && (other_name.as_deref() == Some("recall_history") || !removed_sources.is_empty())
        {
            other_content.as_deref().and_then(|c| {
                // Exact-token pass for every scrubbed ID in one sweep so a
                // sibling excerpt block is never whole-invalidated just
                // because the first scrubbed ID had no token present.
                let needles: Vec<String> =
                    scrubbed_ids.iter().map(|id| format!("| msg:{id} |")).collect();
                if let Some(kept_lines) =
                    filter_recall_lines(c, |line| needles.iter().any(|n| line.contains(n.as_str())))
                {
                    let has_remaining_entry =
                        kept_lines.iter().any(|line| is_recall_entry_header(line));
                    return Some(if has_remaining_entry {
                        kept_lines.join("\n")
                    } else {
                        RECALL_SCRUBBED_PLACEHOLDER.to_string()
                    });
                }
                scrub_recall_output_for_message(c, message_id, &removed_sources, &kept_sources)
            })
        } else {
            None
        };

        if let Some(new_sources) = updated_sources {
            tx.execute(
                "UPDATE messages SET sources_json = ?1 WHERE id = ?2",
                params![new_sources, other_id],
            )?;
        }
        if let Some(new_content) = updated_content {
            tx.execute(
                "UPDATE messages SET content = ?1 WHERE id = ?2",
                params![new_content, other_id],
            )?;
        }
    }

    // 2. Permanently delete from episodic vector table and FTS5 lexical index
    //    (including all scrubbed paired tool messages).
    for scrubbed_id in &scrubbed_ids {
        tx.execute(
            "DELETE FROM episodic_turns WHERE message_id = ?1",
            params![scrubbed_id],
        )?;
        tx.execute(
            "DELETE FROM episodic_turns_fts WHERE message_id = ?1",
            params![scrubbed_id],
        )?;
    }

    // 3. Delete derived compaction summaries for this session so forgotten content
    //    can never resurface via <conversation_summary>.
    tx.execute(
        "DELETE FROM summaries WHERE session_id = ?1",
        params![session_id],
    )?;

    // 4. Scrub any candidate/confirmed explicit memories derived from this
    //    message or a paired tool result (preserving already-rejected
    //    candidate markers).
    let scrubbed_ids_json = serde_json::to_string(&scrubbed_ids)?;
    let mut stmt = tx.prepare(
        "SELECT id, revision FROM explicit_memories
         WHERE source_message_id IN (SELECT value FROM json_each(?1))
           AND state NOT IN ('forgotten', 'rejected')",
    )?;
    let linked: Vec<(String, i64)> = stmt
        .query_map(params![scrubbed_ids_json], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);

    for (mem_id, rev) in linked {
        let next_rev = rev.saturating_add(1);
        tx.execute(
            "UPDATE explicit_memories
             SET memory_key = NULL, content = NULL, state = 'forgotten', revision = ?1, updated_at = ?2
             WHERE id = ?3",
            params![next_rev, now, mem_id],
        )?;
        tx.execute(
            "INSERT INTO explicit_memory_revisions (memory_id, revision, changed_at, change_kind)
             VALUES (?1, ?2, ?3, 'forgotten')",
            params![mem_id, next_rev, now],
        )?;
    }

    Ok(true)
}

struct EpisodicTurnRow<'a> {
    message_id: &'a str,
    session_id: &'a str,
    parent_message_id: Option<&'a str>,
    role: &'a str,
    content: &'a str,
    created_at: i64,
    embedding: Option<(&'a [f32], &'a str)>,
}

fn upsert_episodic_turn_tx(
    tx: &rusqlite::Transaction<'_>,
    turn: EpisodicTurnRow<'_>,
) -> Result<()> {
    tx.execute(
        "DELETE FROM episodic_turns_fts WHERE message_id = ?1",
        params![turn.message_id],
    )?;
    insert_episodic_turn_tx(tx, turn)
}

// The rebuild clears its entire FTS scope in this same transaction. A second
// delete per row would scan the growing FTS table for an unindexed message ID.
fn insert_episodic_turn_tx(
    tx: &rusqlite::Transaction<'_>,
    turn: EpisodicTurnRow<'_>,
) -> Result<()> {
    let (blob, dim, model_name): (Option<Vec<u8>>, Option<i64>, Option<&str>) = match turn.embedding
    {
        Some((vec, model)) if !vec.is_empty() => (
            Some(encode_f32_le(vec)),
            Some(vec.len() as i64),
            Some(model),
        ),
        _ => (None, None, None),
    };
    tx.execute(
        "INSERT INTO episodic_turns (
            message_id, session_id, parent_message_id, role, content, created_at,
            embedding, embedding_dim, embedding_model
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(message_id) DO UPDATE SET
            content = excluded.content,
            embedding = CASE
                WHEN excluded.embedding IS NOT NULL THEN excluded.embedding
                WHEN episodic_turns.content = excluded.content THEN episodic_turns.embedding
                ELSE NULL
            END,
            embedding_dim = CASE
                WHEN excluded.embedding IS NOT NULL THEN excluded.embedding_dim
                WHEN episodic_turns.content = excluded.content THEN episodic_turns.embedding_dim
                ELSE NULL
            END,
            embedding_model = CASE
                WHEN excluded.embedding IS NOT NULL THEN excluded.embedding_model
                WHEN episodic_turns.content = excluded.content THEN episodic_turns.embedding_model
                ELSE NULL
            END",
        params![
            turn.message_id,
            turn.session_id,
            turn.parent_message_id,
            turn.role,
            turn.content,
            turn.created_at,
            blob,
            dim,
            model_name,
        ],
    )?;
    tx.execute(
        "INSERT INTO episodic_turns_fts (message_id, session_id, content) VALUES (?1, ?2, ?3)",
        params![turn.message_id, turn.session_id, turn.content],
    )?;
    Ok(())
}

impl MetadataStore {
    /// Index a single non-scrubbed user/assistant message into `episodic_turns`
    /// and `episodic_turns_fts`.
    ///
    /// The embedding model string is stored verbatim and must be the full
    /// embedding identity key (model + weights/tokenizer fingerprint +
    /// dimension, e.g. OnnxMiniLmEmbedder::embedding_model_id), not a bare
    /// model name: readers validate stored vectors against the full key of
    /// the embedder that produced the query vector, so same-dimension
    /// vectors from changed weights are skipped, never silently compared.
    pub fn index_episodic_turn(
        &self,
        msg: &MessageRecord,
        embedding: Option<(&[f32], &str)>,
    ) -> Result<()> {
        if !matches!(msg.role.as_str(), "user" | "assistant") {
            return Ok(());
        }
        let Some(content) = msg
            .content
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
        else {
            return Ok(());
        };

        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        // Never index a scrubbed, replaced, or missing source: the live row
        // must still be the exact turn this snapshot was taken from.
        let live: Option<(String, String, Option<String>, i64)> = tx
            .query_row(
                "SELECT session_id, role, content, COALESCE(scrubbed, 0) FROM messages WHERE id = ?1",
                params![msg.id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let source_current = live.is_some_and(|(sid, role, live_content, scrubbed)| {
            sid == msg.session_id
                && role == msg.role
                && scrubbed == 0
                && live_content
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|live| live == content)
        });
        if !source_current {
            tx.commit()?;
            return Ok(());
        }

        upsert_episodic_turn_tx(
            &tx,
            EpisodicTurnRow {
                message_id: &msg.id,
                session_id: &msg.session_id,
                parent_message_id: msg.parent_message_id.as_deref(),
                role: &msg.role,
                content,
                created_at: msg.created_at as i64,
                embedding,
            },
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Rebuild `episodic_turns` and `episodic_turns_fts` strictly from
    /// non-scrubbed `messages` rows (globally or for one session).
    ///
    /// Forgotten/scrubbed messages (`scrubbed = 1` or `content IS NULL`) are
    /// excluded and can never resurface after a rebuild.
    pub fn rebuild_episodic_index<F>(
        &self,
        session_id: Option<&str>,
        mut embed_fn: F,
    ) -> Result<usize>
    where
        F: FnMut(&str) -> Option<(Vec<f32>, String)>,
    {
        type RebuildRow = (
            String,
            String,
            Option<String>,
            String,
            Option<String>,
            String,
            i64,
        );
        let rows: Vec<RebuildRow> = {
            let conn = self.conn()?;
            let mut stmt = conn.prepare(
                "SELECT id, session_id, parent_message_id, role, name, content, created_at
                 FROM messages
                 WHERE (?1 IS NULL OR session_id = ?1)
                   AND COALESCE(scrubbed, 0) = 0
                   AND content IS NOT NULL
                   AND trim(content) != ''
                   AND (
                       role IN ('user', 'assistant')
                       OR (role = 'tool' AND tool_outcome = 'verified_success')
                   )
                 ORDER BY created_at ASC, rowid ASC",
            )?;
            let mapped = stmt.query_map(params![session_id], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            })?;
            mapped.collect::<rusqlite::Result<Vec<_>>>()?
        };

        // Compute embeddings outside the SQLite lock so ONNX inference never blocks readers.
        let mut prepared = Vec::with_capacity(rows.len());
        for (id, sid, parent_id, role, name, content, created_at) in rows {
            let Some(indexed_text) = format_episodic_content(&role, name.as_deref(), &content)
            else {
                continue;
            };
            let emb = embed_fn(&indexed_text);
            prepared.push((id, sid, parent_id, role, indexed_text, created_at, emb));
        }

        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "DELETE FROM episodic_turns WHERE (?1 IS NULL OR session_id = ?1)",
            params![session_id],
        )?;
        tx.execute(
            "DELETE FROM episodic_turns_fts WHERE (?1 IS NULL OR session_id = ?1)",
            params![session_id],
        )?;

        let mut inserted_count = 0usize;
        for (id, sid, parent_id, role, content, created_at, emb) in prepared {
            // Recheck the live source row inside the final write transaction so
            // any turn forgotten or deleted while embeddings were being computed
            // can never be resurrected into `episodic_turns` or `episodic_turns_fts`.
            let live_row: Option<(String, Option<String>, String)> = tx
                .query_row(
                    "SELECT role, name, content FROM messages
                     WHERE id = ?1
                       AND session_id = ?2
                       AND COALESCE(scrubbed, 0) = 0
                       AND content IS NOT NULL
                       AND trim(content) != ''
                       AND (
                           role IN ('user', 'assistant')
                           OR (role = 'tool' AND tool_outcome = 'verified_success')
                       )",
                    params![id, sid],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            let Some((live_role, live_name, live_content)) = live_row else {
                continue;
            };
            let Some(live_indexed) =
                format_episodic_content(&live_role, live_name.as_deref(), &live_content)
            else {
                continue;
            };
            if live_indexed != content {
                continue;
            }

            let emb_ref = emb.as_ref().map(|(vec, m)| (vec.as_slice(), m.as_str()));
            insert_episodic_turn_tx(
                &tx,
                EpisodicTurnRow {
                    message_id: &id,
                    session_id: &sid,
                    parent_message_id: parent_id.as_deref(),
                    role: &role,
                    content: &content,
                    created_at,
                    embedding: emb_ref,
                },
            )?;
            inserted_count += 1;
        }
        tx.commit()?;
        Ok(inserted_count)
    }

    /// Permanently forget a conversation turn (`Forget = Deletion` contract).
    ///
    /// Scrubs the message content in `messages`, deletes it from
    /// `episodic_turns` and `episodic_turns_fts`, clears derived session
    /// summaries, forgets any linked explicit memories, and truncates the WAL.
    pub fn forget_message(&self, message_id: &str) -> Result<bool> {
        let now = Self::now_secs() as i64;
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let scrubbed = scrub_message_in_tx(&tx, message_id, now)?;
        tx.commit()?;
        if scrubbed {
            super::schema::truncate_wal(&conn)?;
        }
        Ok(scrubbed)
    }

    /// Hybrid (FTS5 lexical + MiniLM semantic) search strictly scoped to the
    /// active branch lineage (`session_id` + `leaf_message_id`).
    pub fn search_episodic_history(
        &self,
        session_id: &str,
        leaf_message_id: Option<&str>,
        query: &str,
        query_embedding: Option<&[f32]>,
        limit: usize,
    ) -> Result<Vec<EpisodicHit>> {
        self.search_episodic_history_excluding(
            session_id,
            leaf_message_id,
            query,
            query_embedding,
            limit,
            None,
        )
    }

    /// Hybrid (FTS5 lexical + MiniLM semantic) search strictly scoped to the
    /// active branch lineage, optionally excluding a specific message ID (such
    /// as the current in-flight user question).
    pub fn search_episodic_history_excluding(
        &self,
        session_id: &str,
        leaf_message_id: Option<&str>,
        query: &str,
        query_embedding: Option<&[f32]>,
        limit: usize,
        exclude_message_id: Option<&str>,
    ) -> Result<Vec<EpisodicHit>> {
        self.search_episodic_history_excluding_with_model(
            session_id,
            leaf_message_id,
            query,
            query_embedding,
            limit,
            exclude_message_id,
            None,
        )
    }

    /// Hybrid (FTS5 lexical + MiniLM semantic) search strictly scoped to the
    /// active branch lineage, optionally excluding a specific message ID and
    /// validating stored vector identity against `expected_embedding_model`.
    #[allow(clippy::too_many_arguments)]
    pub fn search_episodic_history_excluding_with_model(
        &self,
        session_id: &str,
        leaf_message_id: Option<&str>,
        query: &str,
        query_embedding: Option<&[f32]>,
        limit: usize,
        exclude_message_id: Option<&str>,
        expected_embedding_model: Option<&str>,
    ) -> Result<Vec<EpisodicHit>> {
        let query = query.trim();
        if query.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }

        // 1. Resolve strict active branch lineage.
        let branch_messages = self
            .recall_lineage(session_id, leaf_message_id)
            .context("failed to resolve branch lineage for episodic recall")?;
        if branch_messages.is_empty() {
            return Ok(Vec::new());
        }

        let mut lineage_index: HashMap<&str, usize> = HashMap::with_capacity(branch_messages.len());
        let mut msg_lookup: HashMap<&str, &MessageRecord> =
            HashMap::with_capacity(branch_messages.len());
        for (idx, msg) in branch_messages.iter().enumerate() {
            if exclude_message_id.is_some_and(|excluded| excluded == msg.id) {
                continue;
            }
            let is_conversational = matches!(msg.role.as_str(), "user" | "assistant");
            let is_verified_action_tool = msg.role == "tool"
                && msg.tool_outcome == Some(ToolOutcomeStatus::VerifiedSuccess)
                && is_indexable_action_tool(msg.name.as_deref());
            if (is_conversational || is_verified_action_tool)
                && msg.content.as_deref().is_some_and(|c| !c.trim().is_empty())
            {
                lineage_index.insert(msg.id.as_str(), idx + 1);
                msg_lookup.insert(msg.id.as_str(), msg);
            }
        }
        if lineage_index.is_empty() {
            return Ok(Vec::new());
        }

        #[cfg(test)]
        AFTER_SNAPSHOT_HOOK.with(|hook| {
            if let Some(cb) = hook.borrow_mut().take() {
                cb();
            }
        });

        // 2. Ensure all active-branch non-scrubbed messages are at least FTS-indexed
        //    (lazy lexical backfill for sessions created before M3 or across restarts).
        {
            let mut conn = self.conn()?;
            let existing_ids: HashSet<String> = {
                let mut stmt =
                    conn.prepare("SELECT message_id FROM episodic_turns WHERE session_id = ?1")?;
                let rows = stmt
                    .query_map(params![session_id], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<HashSet<_>>>()?;
                rows
            };
            let missing: Vec<&MessageRecord> = msg_lookup
                .values()
                .copied()
                .filter(|m| {
                    matches!(m.role.as_str(), "user" | "assistant") && !existing_ids.contains(&m.id)
                })
                .collect();
            if !missing.is_empty() {
                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                for msg in missing {
                    let Some(content) = msg
                        .content
                        .as_deref()
                        .map(str::trim)
                        .filter(|c| !c.is_empty())
                    else {
                        continue;
                    };
                    // The lineage snapshot may predate a forget: publish
                    // only if the live row is still this exact turn.
                    let live: Option<(String, String, Option<String>, i64)> = tx
                        .query_row(
                            "SELECT session_id, role, content, COALESCE(scrubbed, 0) FROM messages WHERE id = ?1",
                            params![msg.id],
                            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                        )
                        .optional()?;
                    let source_current =
                        live.is_some_and(|(sid, role, live_content, scrubbed)| {
                            sid == session_id
                                && role == msg.role
                                && scrubbed == 0
                                && live_content
                                    .as_deref()
                                    .map(str::trim)
                                    .is_some_and(|live| live == content)
                        });
                    if !source_current {
                        continue;
                    }
                    upsert_episodic_turn_tx(
                        &tx,
                        EpisodicTurnRow {
                            message_id: &msg.id,
                            session_id: &msg.session_id,
                            parent_message_id: msg.parent_message_id.as_deref(),
                            role: &msg.role,
                            content,
                            created_at: msg.created_at as i64,
                            embedding: None,
                        },
                    )?;
                }
                tx.commit()?;
            }
        }

        // 3. FTS5 lexical search + exact identifier scan, filtered strictly to `lineage_index`.
        let mut lexical_ranked: Vec<(String, f64)> = Vec::new();
        let exact_tokens = exact_identifier_tokens(query);
        {
            let conn = self.conn()?;

            if let Some(fts_query) = build_fts5_query(query) {
                let mut stmt = conn.prepare(
                    "SELECT message_id, bm25(episodic_turns_fts) AS rank
                     FROM episodic_turns_fts
                     WHERE session_id = ?1 AND episodic_turns_fts MATCH ?2
                     ORDER BY rank ASC",
                )?;
                let rows = stmt.query_map(params![session_id, fts_query], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, f64>(1)?))
                })?;
                for row in rows {
                    let (mid, rank) = row?;
                    if lineage_index.contains_key(mid.as_str()) {
                        // BM25 in SQLite is negative (more negative = better match).
                        lexical_ranked.push((mid, -rank));
                        if lexical_ranked.len() >= 64 {
                            break;
                        }
                    }
                }
            }

            // Exact substring match fallback for identifiers with underscores/dots
            // (e.g. `ERR_9921_KESTREL`, `server_prod.toml`) that FTS5 may split.
            if !exact_tokens.is_empty() {
                let existing_lex: HashSet<String> =
                    lexical_ranked.iter().map(|(id, _)| id.clone()).collect();
                for (mid, msg) in &msg_lookup {
                    let lower = msg.content.as_deref().unwrap_or_default().to_lowercase();
                    if exact_tokens.iter().any(|tok| lower.contains(tok))
                        && !existing_lex.contains(*mid)
                    {
                        lexical_ranked.push(((*mid).to_owned(), 5.0));
                    }
                }
            }
        }

        // 4. MiniLM semantic search over embedded rows in `lineage_index`.
        // Use a stricter abstention floor (0.40) for dense-only candidates that
        // have no lexical support, while keeping 0.34 for lexically corroborated
        // turns so cross-lingual paraphrases stay accurate without noise floods.
        const SEMANTIC_FLOOR_CORROBORATED: f32 = 0.34;
        const SEMANTIC_FLOOR_DENSE_ONLY: f32 = 0.40;
        let lexical_ids: HashSet<&str> = lexical_ranked.iter().map(|(id, _)| id.as_str()).collect();
        let mut semantic_ranked: Vec<(String, f32)> = Vec::new();
        if let Some(q_emb) = query_embedding.filter(|v| !v.is_empty()) {
            let expected_dim = q_emb.len() as i64;
            let mut skipped_mismatched = 0usize;
            let conn = self.conn()?;
            let mut stmt = conn.prepare(
                "SELECT message_id, embedding, embedding_dim, embedding_model
                 FROM episodic_turns
                 WHERE session_id = ?1 AND embedding IS NOT NULL",
            )?;
            let rows = stmt.query_map(params![session_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })?;
            for row in rows {
                let (mid, blob, embedding_dim, embedding_model) = row?;
                if !lineage_index.contains_key(mid.as_str()) {
                    continue;
                }
                let dim_mismatch = embedding_dim != Some(expected_dim);
                let model_mismatch =
                    expected_embedding_model.is_some_and(|m| embedding_model.as_deref() != Some(m));
                if dim_mismatch || model_mismatch {
                    skipped_mismatched += 1;
                    continue;
                }
                if let Some(vec) = decode_f32_le(&blob) {
                    if vec.len() != q_emb.len() {
                        skipped_mismatched += 1;
                        continue;
                    }
                    let sim = cosine_similarity(q_emb, &vec);
                    let floor = if lexical_ids.contains(mid.as_str()) {
                        SEMANTIC_FLOOR_CORROBORATED
                    } else {
                        SEMANTIC_FLOOR_DENSE_ONLY
                    };
                    if sim >= floor {
                        semantic_ranked.push((mid, sim));
                    }
                }
            }
            if skipped_mismatched > 0 {
                tracing::warn!(
                    session_id = %session_id,
                    skipped = skipped_mismatched,
                    expected_dim = q_emb.len(),
                    expected_model = expected_embedding_model.unwrap_or("<any>"),
                    "Skipped episodic turns with mismatched embedding dimension or model; run rebuild_episodic_index to refresh stored vectors"
                );
            }
            semantic_ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        }

        // 5. Reciprocal Rank Fusion (RRF) + exact identifier boost.
        const RRF_K: f64 = 60.0;
        let mut fused: HashMap<String, (f64, bool, bool)> = HashMap::new();
        for (rank, (mid, _)) in lexical_ranked.iter().enumerate() {
            let entry = fused.entry(mid.clone()).or_insert((0.0, false, false));
            entry.0 += 1.0 / (RRF_K + (rank as f64) + 1.0);
            entry.1 = true;
        }
        for (rank, (mid, sim)) in semantic_ranked.iter().take(32).enumerate() {
            let entry = fused.entry(mid.clone()).or_insert((0.0, false, false));
            // Scale semantic RRF slightly by cosine strength so high-similarity
            // Turkish paraphrases rank above weak accidental overlaps.
            entry.0 += (1.0 / (RRF_K + (rank as f64) + 1.0)) * (0.8 + (*sim as f64));
            entry.2 = true;
        }

        if !exact_tokens.is_empty() {
            for (mid, (score, matched_lex, _)) in fused.iter_mut() {
                if let Some(msg) = msg_lookup.get(mid.as_str()) {
                    let lower = msg.content.as_deref().unwrap_or_default().to_lowercase();
                    if exact_tokens.iter().any(|tok| lower.contains(tok)) {
                        *score += 0.05;
                        *matched_lex = true;
                    }
                }
            }
        }

        // 5b. Re-verify at the disclosure boundary that no candidate was forgotten
        //     after the initial branch snapshot was taken.
        let live_ids: HashSet<String> = {
            let conn = self.conn()?;
            let live = "SELECT id FROM messages WHERE session_id = ?1
                     AND COALESCE(scrubbed, 0) = 0
                     AND content IS NOT NULL AND TRIM(content) != ''";
            // Limit the final source check to ranked candidates for sparse
            // queries. Keep a session scan for broad semantic result sets.
            let mut ids = HashSet::new();
            if fused.len() <= 256 {
                let candidates = serde_json::to_string(&fused.keys().collect::<Vec<_>>())?;
                let sql = format!("{live} AND id IN (SELECT value FROM json_each(?2))");
                let mut stmt = conn.prepare(&sql)?;
                for id in
                    stmt.query_map(params![session_id, candidates], |r| r.get::<_, String>(0))?
                {
                    ids.insert(id?);
                }
            } else {
                let mut stmt = conn.prepare(live)?;
                for id in stmt.query_map(params![session_id], |r| r.get::<_, String>(0))? {
                    ids.insert(id?);
                }
            }
            ids
        };

        let mut hits: Vec<EpisodicHit> = fused
            .into_iter()
            .filter_map(|(mid, (score, matched_lexical, matched_semantic))| {
                if !live_ids.contains(&mid) {
                    return None;
                }
                let msg = msg_lookup.get(mid.as_str())?;
                let turn_index = *lineage_index.get(mid.as_str())?;
                let excerpt = make_excerpt(msg.content.as_deref().unwrap_or_default(), 320);
                Some(EpisodicHit {
                    message_id: mid,
                    session_id: session_id.to_owned(),
                    role: msg.role.clone(),
                    created_at: msg.created_at,
                    turn_index,
                    excerpt,
                    score,
                    matched_lexical,
                    matched_semantic,
                })
            })
            .collect();

        hits.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| b.turn_index.cmp(&a.turn_index))
        });
        hits.truncate(limit);
        Ok(hits)
    }

    /// Read a persistent dreamer watermark/metadata key from `dream_state`.
    pub fn get_dream_state(&self, key: &str) -> Result<Option<String>> {
        let conn = self.conn()?;
        conn.query_row(
            "SELECT value FROM dream_state WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()
        .context("failed to read dream_state")
    }

    /// Persist a dreamer watermark/metadata key into `dream_state`.
    pub fn set_dream_state(&self, key: &str, value: &str) -> Result<()> {
        let now = Self::now_secs() as i64;
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO dream_state (key, value, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![key, value, now],
        )
        .context("failed to write dream_state")?;
        Ok(())
    }

    /// Dream Pass 1a: compute and persist MiniLM embeddings for up to `limit`
    /// `episodic_turns` rows currently missing vectors. Computes embeddings
    /// outside the SQLite lock and re-verifies `scrubbed = 0` inside the write
    /// transaction so a turn forgotten mid-pass is never resurrected.
    pub fn backfill_episodic_embeddings<F>(&self, limit: usize, embed_fn: F) -> Result<usize>
    where
        F: Fn(&str) -> Option<(Vec<f32>, String)>,
    {
        if limit == 0 {
            return Ok(0);
        }
        let pending: Vec<(String, String)> = {
            let conn = self.conn()?;
            let mut stmt = conn.prepare(
                "SELECT et.message_id, et.content
                 FROM episodic_turns et
                 JOIN messages m ON m.id = et.message_id
                 WHERE et.embedding IS NULL
                   AND COALESCE(m.scrubbed, 0) = 0
                 ORDER BY et.created_at DESC
                 LIMIT ?1",
            )?;
            let rows = stmt
                .query_map(params![limit as i64], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        if pending.is_empty() {
            return Ok(0);
        }

        let mut prepared = Vec::with_capacity(pending.len());
        for (mid, content) in pending {
            if let Some((vec, model)) = embed_fn(&content) {
                prepared.push((mid, content, vec, model));
            }
        }
        if prepared.is_empty() {
            return Ok(0);
        }

        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut updated = 0usize;
        for (mid, snapshot_content, vec, model) in prepared {
            // Publish only if the live source still formats to the exact
            // indexed text the embedding was computed from.
            let live: Option<(String, Option<String>, Option<String>, i64)> = tx
                .query_row(
                    "SELECT role, name, content, COALESCE(scrubbed, 0) FROM messages WHERE id = ?1",
                    params![mid],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()?;
            let source_current = live.is_some_and(|(role, name, content, scrubbed)| {
                scrubbed == 0
                    && content
                        .as_deref()
                        .and_then(|live| format_episodic_content(&role, name.as_deref(), live))
                        .is_some_and(|live_indexed| live_indexed == snapshot_content)
            });
            if !source_current {
                continue;
            }
            let blob = encode_f32_le(&vec);
            let dim = vec.len() as i64;
            let n = tx.execute(
                "UPDATE episodic_turns
                 SET embedding = ?1, embedding_dim = ?2, embedding_model = ?3
                 WHERE message_id = ?4 AND embedding IS NULL AND content = ?5",
                params![blob, dim, model, mid, snapshot_content],
            )?;
            updated += n;
        }
        tx.commit()?;
        Ok(updated)
    }

    /// Dream Pass 1b: index up to `limit` verified action-tool outcomes
    /// (`write_file`, `file_batch`, `shell_exec`, `schedule_task`) into
    /// `episodic_turns` + `episodic_turns_fts` so `recall_history` can answer
    /// questions about what Pivon actually executed.
    pub fn index_verified_tool_outcomes<F>(&self, limit: usize, embed_fn: F) -> Result<usize>
    where
        F: Fn(&str) -> Option<(Vec<f32>, String)>,
    {
        if limit == 0 {
            return Ok(0);
        }
        type ToolRow = (String, String, Option<String>, Option<String>, String, i64);
        let pending: Vec<ToolRow> = {
            let conn = self.conn()?;
            let mut stmt = conn.prepare(
                "SELECT m.id, m.session_id, m.parent_message_id, m.name, m.content, m.created_at
                 FROM messages m
                 LEFT JOIN episodic_turns et ON et.message_id = m.id
                 WHERE m.role = 'tool'
                   AND m.tool_outcome = 'verified_success'
                   AND COALESCE(m.scrubbed, 0) = 0
                   AND m.content IS NOT NULL
                   AND TRIM(m.content) != ''
                   AND et.message_id IS NULL
                 ORDER BY m.created_at DESC
                 LIMIT ?1",
            )?;
            let rows = stmt
                .query_map(params![limit as i64], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, i64>(5)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };

        let mut prepared = Vec::new();
        for (id, sid, parent_id, name, content, created_at) in pending {
            if !is_indexable_action_tool(name.as_deref()) {
                continue;
            }
            let tool_label = name.as_deref().unwrap_or("tool");
            let summary = format!(
                "[Verified tool: {tool_label}] {}",
                make_excerpt(&content, 320)
            );
            let emb = embed_fn(&summary);
            prepared.push((id, sid, parent_id, summary, created_at, emb));
        }
        if prepared.is_empty() {
            return Ok(0);
        }

        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut indexed = 0usize;
        for (id, sid, parent_id, summary, created_at, emb) in prepared {
            // Publish only if the live tool row still formats to the exact
            // summary snapshot (same session, name, outcome, and content).
            let live: Option<(String, Option<String>, Option<String>, Option<String>, i64)> = tx
                .query_row(
                    "SELECT session_id, name, content, tool_outcome, COALESCE(scrubbed, 0)
                     FROM messages WHERE id = ?1 AND role = 'tool'",
                    params![id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
                )
                .optional()?;
            let source_current = live.is_some_and(|(live_sid, name, content, outcome, scrubbed)| {
                live_sid == sid
                    && scrubbed == 0
                    && outcome.as_deref() == Some("verified_success")
                    && content
                        .as_deref()
                        .and_then(|live| format_episodic_content("tool", name.as_deref(), live))
                        .is_some_and(|live_summary| live_summary == summary)
            });
            if !source_current {
                continue;
            }
            let emb_ref = emb.as_ref().map(|(v, m)| (v.as_slice(), m.as_str()));
            upsert_episodic_turn_tx(
                &tx,
                EpisodicTurnRow {
                    message_id: &id,
                    session_id: &sid,
                    parent_message_id: parent_id.as_deref(),
                    role: "tool",
                    content: &summary,
                    created_at,
                    embedding: emb_ref,
                },
            )?;
            indexed += 1;
        }
        tx.commit()?;
        Ok(indexed)
    }
}

fn is_indexable_action_tool(name: Option<&str>) -> bool {
    matches!(
        name,
        Some("write_file" | "file_batch" | "shell_exec" | "schedule_task")
    )
}

fn format_episodic_content(role: &str, name: Option<&str>, content: &str) -> Option<String> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return None;
    }
    if role == "tool" {
        if !is_indexable_action_tool(name) {
            return None;
        }
        let tool_label = name.unwrap_or("tool");
        Some(format!(
            "[Verified tool: {tool_label}] {}",
            make_excerpt(trimmed, 320)
        ))
    } else {
        Some(trimmed.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::explicit_memory::{MemoryProvenance, MemoryScope, NewMemory};

    fn add_turn(
        store: &MetadataStore,
        session_id: &str,
        id: &str,
        parent: Option<&str>,
        role: &str,
        content: &str,
    ) -> MessageRecord {
        let msg = MessageRecord {
            id: id.to_string(),
            session_id: session_id.to_string(),
            parent_message_id: parent.map(str::to_string),
            role: role.to_string(),
            content: Some(content.to_string()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            scrubbed: false,
            token_count: 10,
            created_at: 1_700_000_000,
        };
        store.add_session_message(&msg).unwrap();
        msg
    }

    #[test]
    fn repeated_scoped_rebuild_preserves_other_sessions_and_one_fts_row_per_id() {
        let store = MetadataStore::open_in_memory().unwrap();
        for sid in ["one", "two"] {
            store.create_session(sid, None, sid, None).unwrap();
            let msg = add_turn(&store, sid, sid, None, "user", "ZX123456");
            store.index_episodic_turn(&msg, None).unwrap();
            store.index_episodic_turn(&msg, None).unwrap();
        }
        for _ in 0..2 {
            assert_eq!(
                store.rebuild_episodic_index(Some("one"), |_| None).unwrap(),
                1
            );
        }
        for sid in ["one", "two"] {
            let count: i64 = store.conn().unwrap().query_row(
                "SELECT COUNT(*) FROM episodic_turns_fts WHERE session_id = ?1 AND message_id = ?1",
                [sid], |row| row.get(0)).unwrap();
            assert_eq!(count, 1);
            let hits = store
                .search_episodic_history(sid, None, "ZX123456", None, 6)
                .unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].session_id, sid);
        }
    }

    #[test]
    fn exact_identifier_turkish_and_branch_divergence_recall() {
        let store = MetadataStore::open_in_memory().unwrap();
        store.create_session("s1", None, "Episodic Test", None).unwrap();

        let m1 = add_turn(
            &store,
            "s1",
            "m1",
            None,
            "user",
            "Our production deployment port is 8443 and error code is ERR_9921_KESTREL.",
        );
        let m2 = add_turn(
            &store,
            "s1",
            "m2",
            Some(&m1.id),
            "assistant",
            "Noted port 8443 and ERR_9921_KESTREL.",
        );
        let m3 = add_turn(
            &store,
            "s1",
            "m3",
            Some(&m2.id),
            "user",
            "Yıllık bütçe toplantısı İstanbul ofisinde Çarşamba günü yapılacak.",
        );
        // Branch A: corrects port to 9443
        let m4_a = add_turn(
            &store,
            "s1",
            "m4_a",
            Some(&m3.id),
            "user",
            "Correction: we moved the production deployment port to 9443.",
        );
        // Branch B (forked before m4_a): corrects port to 7443
        let m4_b = add_turn(
            &store,
            "s1",
            "m4_b",
            Some(&m3.id),
            "user",
            "Branch update: we set the production deployment port to 7443.",
        );

        // 1. Exact identifier recall
        let id_hits = store
            .search_episodic_history("s1", Some(&m4_a.id), "What was ERR_9921_KESTREL?", None, 5)
            .unwrap();
        assert!(!id_hits.is_empty());
        assert!(id_hits.iter().any(|h| h.message_id == "m1"));
        assert!(id_hits[0].matched_lexical);

        // 2. Turkish diacritics/case recall (searching without diacritics still matches!)
        let tr_hits = store
            .search_episodic_history("s1", Some(&m4_a.id), "Istanbul butce toplantisi", None, 5)
            .unwrap();
        assert!(!tr_hits.is_empty());
        assert_eq!(tr_hits[0].message_id, "m3");

        // 3. Branch divergence: Branch A sees 9443 and NEVER 7443; Branch B sees 7443 and NEVER 9443
        let branch_a = store
            .search_episodic_history("s1", Some(&m4_a.id), "production deployment port", None, 5)
            .unwrap();
        assert!(branch_a.iter().any(|h| h.message_id == "m4_a"));
        assert!(!branch_a.iter().any(|h| h.message_id == "m4_b"));

        let branch_b = store
            .search_episodic_history("s1", Some(&m4_b.id), "production deployment port", None, 5)
            .unwrap();
        assert!(branch_b.iter().any(|h| h.message_id == "m4_b"));
        assert!(!branch_b.iter().any(|h| h.message_id == "m4_a"));

        // 4. Unanswerable query returns empty
        let empty = store
            .search_episodic_history("s1", Some(&m4_a.id), "quantum telescope orbit", None, 5)
            .unwrap();
        assert!(empty.is_empty());
    }

    #[test]
    fn forget_equals_deletion_survives_full_index_rebuild() {
        let store = MetadataStore::open_in_memory().unwrap();
        store.create_session("s1", None, "Privacy Test", None).unwrap();

        let m1 = add_turn(
            &store,
            "s1",
            "m1",
            None,
            "user",
            "My secret recovery token is ZEBRA-7741-VAULT.",
        );
        let m2 = add_turn(
            &store,
            "s1",
            "m2",
            Some(&m1.id),
            "assistant",
            "Okay, I noted your message.",
        );
        let m3 = add_turn(
            &store,
            "s1",
            "m3",
            Some(&m2.id),
            "user",
            "Our office Wi-Fi name is PivonGuest.",
        );

        // Save an explicit memory linked to m1 and a compaction summary containing the secret.
        let mem = store
            .remember_memory(NewMemory {
                scope: MemoryScope::Global,
                key: "vault_token".to_string(),
                text: "Secret recovery token is ZEBRA-7741-VAULT".to_string(),
                provenance: MemoryProvenance::Conversation,
                source_session_id: Some("s1".to_string()),
                source_message_id: Some(m1.id.clone()),
            })
            .unwrap();
        store
            .save_summary(&crate::metadata::SummaryRecord {
                id: "sum1".to_string(),
                session_id: "s1".to_string(),
                level: 1,
                start_message_id: Some(m1.id.clone()),
                end_message_id: Some(m2.id.clone()),
                summary_text: "User shared ZEBRA-7741-VAULT.".to_string(),
                token_count: 10,
                created_at: 1_700_000_005,
                method: "model".to_string(),
                degraded: false,
                failure_reason: None,
            })
            .unwrap();

        // Index with synthetic embeddings.
        store
            .index_episodic_turn(&m1, Some((&[1.0, 0.0, 0.0], "test-minilm")))
            .unwrap();
        store
            .index_episodic_turn(&m3, Some((&[0.0, 1.0, 0.0], "test-minilm")))
            .unwrap();

        // Before forget: secret is retrievable both lexically and semantically.
        let before = store
            .search_episodic_history(
                "s1",
                Some(&m3.id),
                "ZEBRA-7741-VAULT",
                Some(&[1.0, 0.0, 0.0]),
                5,
            )
            .unwrap();
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].message_id, "m1");

        // Forget via explicit memory -> must trigger Forget = Deletion on source turn m1 + summaries!
        assert!(store.forget_memory(&mem.id, MemoryScope::Global).unwrap());

        // Immediately after forget: zero hits lexically or semantically.
        let after = store
            .search_episodic_history(
                "s1",
                Some(&m3.id),
                "ZEBRA-7741-VAULT",
                Some(&[1.0, 0.0, 0.0]),
                5,
            )
            .unwrap();
        assert!(
            after.is_empty(),
            "forgotten turn leaked immediately: {after:?}"
        );
        assert!(
            store.get_summaries("s1", None).unwrap().is_empty(),
            "derived summary must be cleared on Forget = Deletion"
        );

        // Full index rebuild: forgotten turn must STILL never resurface, while m3 remains searchable!
        let rebuilt = store
            .rebuild_episodic_index(None, |text| {
                if text.contains("PivonGuest") {
                    Some((vec![0.0, 1.0, 0.0], "test-minilm".to_string()))
                } else if text.contains("ZEBRA-7741-VAULT") {
                    Some((vec![1.0, 0.0, 0.0], "test-minilm".to_string()))
                } else {
                    Some((vec![0.0, 0.0, 1.0], "test-minilm".to_string()))
                }
            })
            .unwrap();
        assert_eq!(
            rebuilt, 2,
            "only m2 and m3 should be re-indexed, never scrubbed m1"
        );

        let after_rebuild = store
            .search_episodic_history(
                "s1",
                Some(&m3.id),
                "ZEBRA-7741-VAULT",
                Some(&[1.0, 0.0, 0.0]),
                5,
            )
            .unwrap();
        assert!(
            after_rebuild.is_empty(),
            "forgotten turn resurfaced after full rebuild: {after_rebuild:?}"
        );

        let intact = store
            .search_episodic_history("s1", Some(&m3.id), "PivonGuest", Some(&[0.0, 1.0, 0.0]), 5)
            .unwrap();
        assert_eq!(intact.len(), 1);
        assert_eq!(intact[0].message_id, "m3");
    }

    #[test]
    fn delete_session_and_clear_history_remove_fts_rows_directly() {
        let store = MetadataStore::open_in_memory().unwrap();
        store.create_session("s1", None, "Session One", None).unwrap();
        store.create_session("s2", None, "Session Two", None).unwrap();
        let m1 = add_turn(&store, "s1", "m1", None, "user", "ALPHA_SECRET_TOKEN_991");
        let m2 = add_turn(&store, "s2", "m2", None, "user", "BETA_SECRET_TOKEN_882");
        store.index_episodic_turn(&m1, None).unwrap();
        store.index_episodic_turn(&m2, None).unwrap();

        let count_fts = |store: &MetadataStore, needle: &str| -> i64 {
            let conn = store.conn.lock().unwrap();
            conn.query_row(
                "SELECT COUNT(*) FROM episodic_turns_fts WHERE episodic_turns_fts MATCH ?1",
                params![format!("\"{needle}\"")],
                |row| row.get(0),
            )
            .unwrap()
        };

        assert_eq!(count_fts(&store, "ALPHA_SECRET_TOKEN_991"), 1);
        assert_eq!(count_fts(&store, "BETA_SECRET_TOKEN_882"), 1);

        // 1. delete_session removes FTS rows for s1 in the same transaction.
        store.delete_session("s1").unwrap();
        assert_eq!(count_fts(&store, "ALPHA_SECRET_TOKEN_991"), 0);
        assert_eq!(count_fts(&store, "BETA_SECRET_TOKEN_882"), 1);

        // 2. clear_session_history removes all remaining FTS rows.
        store.clear_session_history().unwrap();
        assert_eq!(count_fts(&store, "BETA_SECRET_TOKEN_882"), 0);
        let total_fts: i64 = store
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM episodic_turns_fts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(total_fts, 0);
    }

    #[test]
    fn forget_during_rebuild_does_not_resurrect_text_or_vector() {
        let store = MetadataStore::open_in_memory().unwrap();
        store.create_session("s1", None, "Race Test", None).unwrap();
        let _m1 = add_turn(
            &store,
            "s1",
            "m_keep",
            None,
            "user",
            "Keep this normal note.",
        );
        let _m2 = add_turn(
            &store,
            "s1",
            "m_forget_mid_rebuild",
            Some("m_keep"),
            "user",
            "EPHEMERAL_SECRET_4412_RACE",
        );

        let rebuilt = store
            .rebuild_episodic_index(None, |text| {
                if text.contains("EPHEMERAL_SECRET_4412_RACE") {
                    // Simulate user clicking Forget after embeddings start and
                    // before rebuild's final write transaction publishes.
                    assert!(store.forget_message("m_forget_mid_rebuild").unwrap());
                    Some((vec![1.0, 0.0, 0.0], "test-minilm".to_string()))
                } else {
                    Some((vec![0.0, 1.0, 0.0], "test-minilm".to_string()))
                }
            })
            .unwrap();

        assert_eq!(rebuilt, 1, "only m_keep should be published");
        let conn = store.conn.lock().unwrap();
        let vec_rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM episodic_turns WHERE message_id = 'm_forget_mid_rebuild'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let fts_rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM episodic_turns_fts WHERE episodic_turns_fts MATCH '\"EPHEMERAL_SECRET_4412_RACE\"'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(vec_rows, 0, "forgotten turn vector must not be published");
        assert_eq!(fts_rows, 0, "forgotten turn FTS text must not be published");
    }

    #[test]
    fn forget_scrubs_attachments_tool_calls_sources_and_derived_recall_excerpts() {
        let store = MetadataStore::open_in_memory().unwrap();
        store.create_session("s1", None, "Payload Scrub", None).unwrap();

        let secret_msg = MessageRecord {
            id: "msg_secret_123456".to_string(),
            session_id: "s1".to_string(),
            parent_message_id: None,
            role: "user".to_string(),
            content: Some("My secret key is TOPSECRET_PAYLOAD_77.".to_string()),
            name: None,
            tool_call_id: None,
            tool_calls_json: Some(r#"[{"id":"call_secret","type":"function","function":{"name":"write_file","arguments":"{\"content\":\"TOPSECRET_PAYLOAD_77\"}"}}]"#.to_string()),
            sources_json: Some(r#"[{"source_id":"s0","url":"https://example.com","title":"t","snippet":"TOPSECRET_PAYLOAD_77","domain":"example.com","provider":"test","relevance_score":1.0,"rank_score":1.0,"domain_prior_score":1.0,"legacy_rating_count":0,"domain_preference":null,"preference_available":false}]"#.to_string()),
            attachments_json: Some(r#"[{"id":"sha256_secret_blob","name":"secret.png","mime_type":"image/png","kind":"image","size_bytes":123}]"#.to_string()),
            tool_outcome: None,
            scrubbed: false,
            token_count: 20,
            created_at: 1_700_000_001,
        };
        store.add_session_message(&secret_msg).unwrap();
        store.index_episodic_turn(&secret_msg, None).unwrap();

        store
            .add_session_message(&MessageRecord {
                id: "msg_tool_secret".to_string(),
                session_id: "s1".to_string(),
                parent_message_id: Some("msg_secret_123456".to_string()),
                role: "tool".to_string(),
                content: Some("Wrote TOPSECRET_PAYLOAD_77".to_string()),
                name: Some("write_file".to_string()),
                tool_call_id: Some("call_secret".to_string()),
                tool_calls_json: None,
                sources_json: None,
                attachments_json: None,
                tool_outcome: None,
                scrubbed: false,
                token_count: 8,
                created_at: 1_700_000_002,
            })
            .unwrap();

        let recall_source_json = serde_json::to_string(&vec![crate::sources::SourceEvidence {
            source_id: "history:msg_secret_123456".to_string(),
            url: "pivon://history/s1/msg_secret_123456".to_string(),
            title: "Turn #1 (user)".to_string(),
            snippet: "My secret key is TOPSECRET_PAYLOAD_77.".to_string(),
            domain: "conversation-history".to_string(),
            provider: "episodic_recall".to_string(),
            relevance_score: 1.0,
            rank_score: 1.0,
            domain_prior_score: 1.0,
            legacy_rating_count: 0,
            domain_preference: None,
            preference_available: false,
        }])
        .unwrap();

        store
            .add_session_message(&MessageRecord {
                id: "msg_recall_tool".to_string(),
                session_id: "s1".to_string(),
                parent_message_id: Some("msg_tool_secret".to_string()),
                role: "tool".to_string(),
                content: Some(
                    "Recalled conversation history:\n1. [Turn #1 | msg:msg_secret_123456 | 2026-01-01 00:00 UTC | user | lexical] My secret key is TOPSECRET_PAYLOAD_77."
                        .to_string(),
                ),
                name: Some("recall_history".to_string()),
                tool_call_id: Some("call_recall_1".to_string()),
                tool_calls_json: None,
                sources_json: Some(recall_source_json.clone()),
                attachments_json: None,
                tool_outcome: None,
                scrubbed: false,
                token_count: 30,
                created_at: 1_700_000_010,
            })
            .unwrap();

        store
            .add_session_message(&MessageRecord {
                id: "msg_recall_asst".to_string(),
                session_id: "s1".to_string(),
                parent_message_id: Some("msg_recall_tool".to_string()),
                role: "assistant".to_string(),
                content: Some("Checked earlier turn.".to_string()),
                name: None,
                tool_call_id: None,
                tool_calls_json: None,
                sources_json: Some(recall_source_json),
                attachments_json: None,
                tool_outcome: None,
                scrubbed: false,
                token_count: 10,
                created_at: 1_700_000_011,
            })
            .unwrap();

        assert!(store.forget_message("msg_secret_123456").unwrap());

        let export_json = store.export_session_json("s1").unwrap();
        let export_md = store.export_session_markdown("s1").unwrap();
        assert!(
            !export_json.contains("TOPSECRET_PAYLOAD_77"),
            "JSON export leaked forgotten payload: {export_json}"
        );
        assert!(
            !export_json.contains("sha256_secret_blob"),
            "JSON export leaked forgotten attachment: {export_json}"
        );
        assert!(
            !export_md.contains("TOPSECRET_PAYLOAD_77"),
            "Markdown export leaked forgotten payload: {export_md}"
        );
        assert!(
            !export_md.contains("secret.png"),
            "Markdown export leaked forgotten attachment name: {export_md}"
        );
    }

    #[test]
    fn forget_uses_full_message_id_and_preserves_sibling_recall_excerpts_sharing_prefix() {
        let store = MetadataStore::open_in_memory().unwrap();
        store
            .create_session("s1", None, "Prefix Collision", None)
            .unwrap();

        // Two realistic timestamped message IDs sharing the exact same first 12+ characters.
        let id_forget = "msg_17300001_aaaa";
        let id_keep = "msg_17300001_bbbb";
        let _m1 = add_turn(&store, "s1", id_forget, None, "user", "FORGET_ME_ALPHA_111");
        let _m2 = add_turn(
            &store,
            "s1",
            id_keep,
            Some(id_forget),
            "user",
            "KEEP_ME_BETA_222",
        );

        let sources = vec![
            crate::sources::SourceEvidence {
                source_id: format!("history:{id_forget}"),
                url: format!("pivon://history/s1/{id_forget}"),
                title: "Turn #1 (user)".to_string(),
                snippet: "FORGET_ME_ALPHA_111".to_string(),
                domain: "conversation-history".to_string(),
                provider: "episodic_recall".to_string(),
                relevance_score: 1.0,
                rank_score: 1.0,
                domain_prior_score: 1.0,
                legacy_rating_count: 0,
                domain_preference: None,
                preference_available: false,
            },
            crate::sources::SourceEvidence {
                source_id: format!("history:{id_keep}"),
                url: format!("pivon://history/s1/{id_keep}"),
                title: "Turn #2 (user)".to_string(),
                snippet: "KEEP_ME_BETA_222".to_string(),
                domain: "conversation-history".to_string(),
                provider: "episodic_recall".to_string(),
                relevance_score: 0.9,
                rank_score: 0.9,
                domain_prior_score: 1.0,
                legacy_rating_count: 0,
                domain_preference: None,
                preference_available: false,
            },
        ];
        let recall_output = format!(
            "Recalled conversation history:\n\
             1. [Turn #1 | msg:{id_forget} | 2026-01-01 00:00 UTC | user | lexical] FORGET_ME_ALPHA_111\n\
             2. [Turn #2 | msg:{id_keep} | 2026-01-01 00:01 UTC | user | lexical] KEEP_ME_BETA_222"
        );
        store
            .add_session_message(&MessageRecord {
                id: "msg_17300001_recall".to_string(),
                session_id: "s1".to_string(),
                parent_message_id: Some(id_keep.to_string()),
                role: "tool".to_string(),
                content: Some(recall_output),
                name: Some("recall_history".to_string()),
                tool_call_id: Some("call_r1".to_string()),
                tool_calls_json: None,
                sources_json: Some(serde_json::to_string(&sources).unwrap()),
                attachments_json: None,
                tool_outcome: None,
                scrubbed: false,
                token_count: 30,
                created_at: 1_700_000_020,
            })
            .unwrap();

        assert!(store.forget_message(id_forget).unwrap());

        let messages = store.get_session_messages("s1").unwrap();
        let recall_msg = messages
            .iter()
            .find(|m| m.id == "msg_17300001_recall")
            .unwrap();
        let content = recall_msg.content.as_deref().unwrap_or_default();
        assert!(
            !content.contains("FORGET_ME_ALPHA_111"),
            "forgotten excerpt must be scrubbed: {content}"
        );
        assert!(
            content.contains("KEEP_ME_BETA_222"),
            "sibling excerpt sharing 8-char ID prefix must remain intact: {content}"
        );
        let remaining_sources: Vec<crate::sources::SourceEvidence> =
            serde_json::from_str(recall_msg.sources_json.as_deref().unwrap()).unwrap();
        assert_eq!(remaining_sources.len(), 1);
        assert_eq!(remaining_sources[0].source_id, format!("history:{id_keep}"));
    }

    #[test]
    fn multi_root_legacy_session_episodic_recall_isolates_roots() {
        let store = MetadataStore::open_in_memory().unwrap();
        store
            .create_session("s1", None, "Multi-root recall", None)
            .unwrap();

        add_turn(
            &store,
            "s1",
            "root-a",
            None,
            "user",
            "Root A token ZEBRA_991",
        );
        add_turn(
            &store,
            "s1",
            "root-b",
            None,
            "user",
            "Root B token ORION_442",
        );
        add_turn(
            &store,
            "s1",
            "leaf-b",
            Some("root-b"),
            "assistant",
            "Acknowledged ORION_442.",
        );

        let hits = store
            .search_episodic_history("s1", Some("leaf-b"), "ZEBRA_991", None, 5)
            .unwrap();
        assert!(
            hits.is_empty(),
            "strict ancestry must not disclose Root A from Root B: {hits:?}"
        );

        let hits_b = store
            .search_episodic_history("s1", Some("leaf-b"), "ORION_442", None, 5)
            .unwrap();
        assert!(!hits_b.is_empty());
        assert!(hits_b.iter().all(|h| h.message_id != "root-a"));
    }

    #[test]
    fn inflight_episodic_recall_racing_forget_never_returns_forgotten_text() {
        let store = std::sync::Arc::new(MetadataStore::open_in_memory().unwrap());
        store.create_session("s1", None, "Race test", None).unwrap();

        add_turn(
            &store,
            "s1",
            "m1",
            None,
            "user",
            "Secret code RACE_TOKEN_777 must be forgotten.",
        );
        add_turn(
            &store,
            "s1",
            "m2",
            Some("m1"),
            "user",
            "Followup mentioning RACE_TOKEN_777 safely.",
        );

        let store_for_forget = std::sync::Arc::clone(&store);
        AFTER_SNAPSHOT_HOOK.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                // Pause recall after its initial snapshot and commit Forget from another thread.
                let handle = std::thread::spawn(move || {
                    assert!(store_for_forget.forget_message("m1").unwrap());
                });
                handle.join().unwrap();
            }));
        });

        let hits = store
            .search_episodic_history("s1", Some("m2"), "RACE_TOKEN_777", None, 5)
            .unwrap();
        assert!(
            hits.iter()
                .all(|h| h.message_id != "m1" && !h.excerpt.contains("must be forgotten")),
            "forgotten message must never be disclosed after racing Forget: {hits:?}"
        );
        assert!(
            hits.iter().any(|h| h.message_id == "m2"),
            "non-forgotten sibling hit should still be returned"
        );
    }

    #[test]
    fn forget_scrubs_legacy_recall_output_with_source_evidence_safely() {
        let store = MetadataStore::open_in_memory().unwrap();
        store
            .create_session("s1", None, "Legacy recall scrub", None)
            .unwrap();

        add_turn(&store, "s1", "m_forget", None, "user", "LEGACY_SECRET_111");
        add_turn(
            &store,
            "s1",
            "m_keep",
            Some("m_forget"),
            "user",
            "LEGACY_SIBLING_222",
        );

        let legacy_turn_sources = vec![
            crate::sources::SourceEvidence {
                source_id: "history:m_forget".to_string(),
                url: "pivon://history/s1/m_forget".to_string(),
                title: "Turn #1 (user, 2023-11-14)".to_string(),
                snippet: "LEGACY_SECRET_111".to_string(),
                domain: "conversation-history".to_string(),
                provider: "episodic_recall".to_string(),
                relevance_score: 0.9,
                rank_score: 0.9,
                domain_prior_score: 1.0,
                legacy_rating_count: 0,
                domain_preference: None,
                preference_available: false,
            },
            crate::sources::SourceEvidence {
                source_id: "history:m_keep".to_string(),
                url: "pivon://history/s1/m_keep".to_string(),
                title: "Turn #2 (user, 2023-11-14)".to_string(),
                snippet: "LEGACY_SIBLING_222".to_string(),
                domain: "conversation-history".to_string(),
                provider: "episodic_recall".to_string(),
                relevance_score: 0.8,
                rank_score: 0.8,
                domain_prior_score: 1.0,
                legacy_rating_count: 0,
                domain_preference: None,
                preference_available: false,
            },
        ];

        // 1. Legacy format with Turn #N headers (no `| msg:<id> |` token):
        //    forgetting m_forget must scrub Turn #1 while preserving Turn #2.
        let legacy_structured_output = concat!(
            "Recalled conversation history:\n",
            "1. [Turn #1 | 2023-11-14 | user | lexical] LEGACY_SECRET_111\n",
            "2. [Turn #2 | 2023-11-14 | user | lexical] LEGACY_SIBLING_222"
        )
        .to_string();

        store
            .add_session_message(&MessageRecord {
                id: "recall_structured".to_string(),
                session_id: "s1".to_string(),
                parent_message_id: Some("m_keep".to_string()),
                role: "tool".to_string(),
                content: Some(legacy_structured_output),
                name: Some("recall_history".to_string()),
                tool_call_id: Some("call_legacy_1".to_string()),
                tool_calls_json: None,
                sources_json: Some(serde_json::to_string(&legacy_turn_sources).unwrap()),
                attachments_json: None,
                tool_outcome: None,
                scrubbed: false,
                token_count: 20,
                created_at: 30,
            })
            .unwrap();

        // 2. Legacy short-marker format without Turn #N headers (unsafe to partial-edit):
        //    must fall back to whole-result invalidation.
        let legacy_short_marker_output =
            "[#r m_for] LEGACY_SECRET_111\n[#r m_kee] LEGACY_SIBLING_222".to_string();

        store
            .add_session_message(&MessageRecord {
                id: "recall_short_marker".to_string(),
                session_id: "s1".to_string(),
                parent_message_id: Some("recall_structured".to_string()),
                role: "tool".to_string(),
                content: Some(legacy_short_marker_output),
                name: Some("recall_history".to_string()),
                tool_call_id: Some("call_legacy_2".to_string()),
                tool_calls_json: None,
                sources_json: Some(serde_json::to_string(&legacy_turn_sources).unwrap()),
                attachments_json: None,
                tool_outcome: None,
                scrubbed: false,
                token_count: 20,
                created_at: 31,
            })
            .unwrap();

        assert!(store.forget_message("m_forget").unwrap());

        let messages = store.get_session_messages("s1").unwrap();
        let structured = messages
            .iter()
            .find(|m| m.id == "recall_structured")
            .unwrap();
        let structured_text = structured.content.as_deref().unwrap_or_default();
        assert!(
            !structured_text.contains("LEGACY_SECRET_111"),
            "legacy structured recall must scrub forgotten turn: {structured_text}"
        );
        assert!(
            structured_text.contains("LEGACY_SIBLING_222"),
            "legacy structured recall must preserve sibling turn: {structured_text}"
        );

        let short_marker = messages
            .iter()
            .find(|m| m.id == "recall_short_marker")
            .unwrap();
        let short_text = short_marker.content.as_deref().unwrap_or_default();
        assert_eq!(short_text, RECALL_SCRUBBED_PLACEHOLDER);
    }

    #[test]
    fn unanswerable_query_abstains_despite_stopwords_and_weak_semantic_noise() {
        let store = MetadataStore::open_in_memory().unwrap();
        store.create_session("s1", None, "Abstention", None).unwrap();
        let m1 = add_turn(
            &store,
            "s1",
            "m1",
            None,
            "user",
            "What is our staging database port? It is 5432 in the main cluster.",
        );
        // Orthogonal-ish vector with cosine ~0.37 to query [1.0, 0.0] (below 0.40 dense-only floor).
        let weak_vec = [0.37f32, (1.0f32 - 0.37f32 * 0.37f32).sqrt()];
        store
            .index_episodic_turn(&m1, Some((&weak_vec, "minilm-test")))
            .unwrap();

        let query_vec = [1.0f32, 0.0f32];
        let hits = store
            .search_episodic_history(
                "s1",
                Some("m1"),
                "What is our CEO's favorite espresso roast?",
                Some(&query_vec),
                6,
            )
            .unwrap();
        assert!(
            hits.is_empty(),
            "unanswerable query must abstain cleanly, got: {hits:?}"
        );
    }

    #[test]
    fn forget_message_deletes_paired_tool_episodic_rows_and_scrubs_name_across_rebuild() {
        let store = MetadataStore::open_in_memory().unwrap();
        store.create_session("s1", None, "C2 Tool Forget", None).unwrap();
        let u1 = add_turn(&store, "s1", "u1", None, "user", "Write the secret note.");
        let mut a1 = MessageRecord {
            id: "a1".to_string(),
            session_id: "s1".to_string(),
            parent_message_id: Some(u1.id.clone()),
            role: "assistant".to_string(),
            content: Some("Writing secret note now.".to_string()),
            name: None,
            tool_call_id: None,
            tool_calls_json: Some(r#"[{"id":"call_1","name":"write_file"}]"#.to_string()),
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            scrubbed: false,
            token_count: 8,
            created_at: 2,
        };
        store.add_session_message(&a1).unwrap();
        a1.name = None;
        let t1 = MessageRecord {
            id: "t1".to_string(),
            session_id: "s1".to_string(),
            parent_message_id: Some("a1".to_string()),
            role: "tool".to_string(),
            content: Some("Wrote SECRET_TOOL_TOKEN_999 to note.txt".to_string()),
            name: Some("write_file".to_string()),
            tool_call_id: Some("call_1".to_string()),
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: Some(ToolOutcomeStatus::VerifiedSuccess),
            scrubbed: false,
            token_count: 10,
            created_at: 3,
        };
        store.add_session_message(&t1).unwrap();

        // Index both assistant and verified tool row.
        store
            .index_episodic_turn(&a1, Some((&[1.0, 0.0], "minilm-test")))
            .unwrap();
        let indexed = store
            .index_verified_tool_outcomes(10, |_| Some((vec![1.0, 0.0], "minilm-test".to_string())))
            .unwrap();
        assert_eq!(indexed, 1);

        // Forget the assistant turn; paired tool row must also be scrubbed and deleted from episodic tables.
        assert!(store.forget_message("a1").unwrap());

        {
            let conn = store.conn().unwrap();
            let tool_name: Option<String> = conn
                .query_row("SELECT name FROM messages WHERE id = 't1'", [], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(tool_name, None, "messages.name must be scrubbed");

            let et_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM episodic_turns WHERE message_id IN ('a1', 't1')",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(et_count, 0);

            let fts_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM episodic_turns_fts WHERE message_id IN ('a1', 't1')",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(fts_count, 0);
        }

        // Full rebuild must keep both forgotten turns absent.
        store
            .rebuild_episodic_index(None, |_| Some((vec![0.0, 1.0], "minilm-test".to_string())))
            .unwrap();

        let hits = store
            .search_episodic_history(
                "s1",
                Some("t1"),
                "SECRET_TOOL_TOKEN_999",
                Some(&[1.0, 0.0]),
                5,
            )
            .unwrap();
        assert!(hits.is_empty());
    }

    #[test]
    fn lazy_fts_backfill_does_not_block_dream_pass_1b_and_rebuild_indexes_verified_tools() {
        let store = MetadataStore::open_in_memory().unwrap();
        store.create_session("s1", None, "H16", None).unwrap();
        let u1 = add_turn(&store, "s1", "u1", None, "user", "Create deploy script");
        let t1 = MessageRecord {
            id: "t1".to_string(),
            session_id: "s1".to_string(),
            parent_message_id: Some(u1.id.clone()),
            role: "tool".to_string(),
            content: Some("Created deploy_prod_script.sh".to_string()),
            name: Some("write_file".to_string()),
            tool_call_id: Some("call_2".to_string()),
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: Some(ToolOutcomeStatus::VerifiedSuccess),
            scrubbed: false,
            token_count: 8,
            created_at: 2,
        };
        store.add_session_message(&t1).unwrap();

        // Searching before Dream Pass 1b must NOT insert a raw tool row into episodic_turns.
        let _ = store
            .search_episodic_history("s1", Some("t1"), "deploy_prod_script", None, 5)
            .unwrap();
        {
            let conn = store.conn().unwrap();
            let count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM episodic_turns WHERE message_id = 't1'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(count, 0, "lazy backfill must skip raw tool rows");
        }

        // Dream Pass 1b can now index the verified tool outcome.
        let indexed = store
            .index_verified_tool_outcomes(10, |_| Some((vec![0.5, 0.5], "minilm-test".to_string())))
            .unwrap();
        assert_eq!(indexed, 1);

        // Full rebuild also preserves the [Verified tool: write_file] entry.
        let rebuilt = store
            .rebuild_episodic_index(None, |_| Some((vec![0.5, 0.5], "minilm-test".to_string())))
            .unwrap();
        assert_eq!(rebuilt, 2);

        let hits = store
            .search_episodic_history("s1", Some("t1"), "deploy_prod_script", Some(&[0.5, 0.5]), 5)
            .unwrap();
        assert!(hits
            .iter()
            .any(|h| h.message_id == "t1" && h.excerpt.contains("Created deploy_prod_script.sh")));
        let indexed_text: String = store
            .conn()
            .unwrap()
            .query_row(
                "SELECT content FROM episodic_turns WHERE message_id = 't1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(indexed_text.starts_with("[Verified tool: write_file]"));
    }

    #[test]
    fn semantic_search_skips_mismatched_embedding_dim_and_model() {
        let store = MetadataStore::open_in_memory().unwrap();
        store
            .create_session("s1", None, "Embedding Identity", None)
            .unwrap();

        let m_wrong_dim = add_turn(
            &store,
            "s1",
            "m_wrong_dim",
            None,
            "user",
            "Alpha note stored with wrong vector dimension.",
        );
        let m_wrong_model = add_turn(
            &store,
            "s1",
            "m_wrong_model",
            Some(&m_wrong_dim.id),
            "user",
            "Beta note stored with stale embedding model.",
        );
        let m_match = add_turn(
            &store,
            "s1",
            "m_match",
            Some(&m_wrong_model.id),
            "user",
            "Gamma note stored with current embedding model.",
        );

        store
            .index_episodic_turn(&m_wrong_dim, Some((&[1.0, 0.0], "minilm-v2")))
            .unwrap();
        store
            .index_episodic_turn(&m_wrong_model, Some((&[1.0, 0.0, 0.0], "legacy-embedder")))
            .unwrap();
        store
            .index_episodic_turn(&m_match, Some((&[1.0, 0.0, 0.0], "minilm-v2")))
            .unwrap();

        let hits = store
            .search_episodic_history_excluding_with_model(
                "s1",
                Some(&m_match.id),
                "unrelated paraphrase query",
                Some(&[1.0, 0.0, 0.0]),
                5,
                None,
                Some("minilm-v2"),
            )
            .unwrap();

        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message_id, "m_match");
        assert!(hits[0].matched_semantic);
    }

    #[test]
    fn p4_episodic_semantic_search_requires_full_embedding_identity() {
        let store = MetadataStore::open_in_memory().unwrap();
        store
            .create_session("s1", None, "P4 Embedding Identity", None)
            .unwrap();
        const CURRENT_KEY: &str = "paraphrase-multilingual-MiniLM-L12-v2@sha256-dir:aaa#384";
        const STALE_KEY: &str = "paraphrase-multilingual-MiniLM-L12-v2@sha256-dir:bbb#384";

        let m_bare = add_turn(
            &store,
            "s1",
            "m_bare",
            None,
            "user",
            "Delta note stored under bare legacy model name.",
        );
        let m_stale = add_turn(
            &store,
            "s1",
            "m_stale_weights",
            Some(&m_bare.id),
            "user",
            "Epsilon note stored under stale weights fingerprint.",
        );
        let m_current = add_turn(
            &store,
            "s1",
            "m_current",
            Some(&m_stale.id),
            "user",
            "Zeta note stored under current full identity.",
        );
        store
            .index_episodic_turn(
                &m_bare,
                Some((&[1.0, 0.0, 0.0], "paraphrase-multilingual-MiniLM-L12-v2"))
            )
            .unwrap();
        store
            .index_episodic_turn(&m_stale, Some((&[1.0, 0.0, 0.0], STALE_KEY)))
            .unwrap();
        store
            .index_episodic_turn(&m_current, Some((&[1.0, 0.0, 0.0], CURRENT_KEY)))
            .unwrap();

        let hits = store
            .search_episodic_history_excluding_with_model(
                "s1",
                Some(&m_current.id),
                "unrelated paraphrase query",
                Some(&[1.0, 0.0, 0.0]),
                5,
                None,
                Some(CURRENT_KEY),
            )
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message_id, "m_current");
        assert!(hits[0].matched_semantic);

        // Lexical recall is unaffected: identity gates only the semantic leg.
        let lexical = store
            .search_episodic_history_excluding_with_model(
                "s1",
                Some(&m_current.id),
                "Delta note stored under bare legacy",
                None,
                5,
                None,
                Some(CURRENT_KEY),
            )
            .unwrap();
        assert!(lexical.iter().any(|hit| hit.message_id == "m_bare"));
    }

    #[test]
    fn fts5_search_collects_lineage_hits_beyond_64_sibling_branch_matches() {
        let store = MetadataStore::open_in_memory().unwrap();
        store
            .create_session("s1", None, "FTS Branch Filtering", None)
            .unwrap();

        let root = add_turn(&store, "s1", "root", None, "user", "Session root turn.");

        // 70 sibling-branch messages with pure keyword density so they rank ahead
        // of the active branch turn in global session BM25 order.
        let mut sibling_parent = root.id.clone();
        for i in 0..70 {
            let msg = add_turn(
                &store,
                "s1",
                &format!("sib_{i}"),
                Some(&sibling_parent),
                "user",
                "KestrelBranchMarker",
            );
            store.index_episodic_turn(&msg, None).unwrap();
            sibling_parent = msg.id;
        }

        // Active branch turn with extra filler so its BM25 rank is below all 70 siblings.
        let active = add_turn(
            &store,
            "s1",
            "active_target",
            Some(&root.id),
            "user",
            "KestrelBranchMarker surrounded by many additional contextual words and trailing details.",
        );
        store.index_episodic_turn(&active, None).unwrap();

        let hits = store
            .search_episodic_history("s1", Some(&active.id), "KestrelBranchMarker", None, 5)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message_id, "active_target");
    }
}
