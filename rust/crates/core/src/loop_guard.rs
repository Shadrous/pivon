//! Stops a model from repeating the same tool call within one request.
//!
//! Small models sometimes call a tool again after it already worked: the same
//! `memory` remember with the text reworded, or one search after another for
//! neighbouring dates. Each repeat costs a full model turn and can end the
//! request at the turn limit with no answer. The guard skips a call that
//! repeats an earlier successful call in the same request, returning a short
//! result that tells the model to use what it already has. After repeated
//! skips the engine asks for an answer without tools (`tool_choice: none`).
//!
//! A call repeats an earlier one when it names the same tool and either the
//! arguments are equal, or every non-text argument is equal and the free-text
//! arguments (values with a space, such as a query or a fact) share most of
//! their words. Paths, ids and single words must match exactly, so reading
//! two different files or cancelling two tasks is never treated as a repeat.
//! A successful change (a mutating call) forgets earlier reads, so listing
//! tasks again after cancelling one still runs; repeating the same change
//! is still a repeat.
//!
//! Web searches are limited by usefulness rather than a flat count: models
//! reword a query several times when the fact simply is not out there, and
//! the rewordings share too few words to count as repeats. A search is
//! unproductive when it failed, returned no sources, or returned only pages
//! an earlier search in this request already found. After
//! [`UNPRODUCTIVE_SEARCHES`] unproductive searches, or [`SEARCH_CEILING`]
//! searches in all, further searches are skipped with a note to answer from
//! the findings. A multi-part question whose searches keep finding new pages
//! can therefore search more than a lookup that keeps coming back empty.

use std::collections::BTreeSet;

use serde_json::Value;

/// Word overlap (Jaccard) at which two free-text arguments mean the same.
const SIMILAR_TEXT: f64 = 0.6;
/// Skipped repeats after which the next turn must answer without tools.
const SKIPS_BEFORE_ANSWER: usize = 2;
/// Unproductive searches (failed, empty, or nothing new) after which further
/// searches for the same message are skipped.
pub const UNPRODUCTIVE_SEARCHES: usize = 2;
/// Searches allowed per request however productive they are; keeps a long
/// question within the turn limit and the context window.
pub const SEARCH_CEILING: usize = 8;

#[derive(Debug, Default)]
pub struct LoopGuard {
    succeeded: Vec<Seen>,
    this_turn: Vec<(String, Value)>,
    skipped: usize,
    searches: usize,
    unproductive_searches: usize,
    seen_urls: BTreeSet<String>,
}

#[derive(Debug)]
struct Seen {
    tool: String,
    arguments: Value,
    mutating: bool,
}

impl LoopGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start checking a new model turn's calls.
    pub fn begin_turn(&mut self) {
        self.this_turn.clear();
    }

    /// The result to return instead of running the call, if it repeats an
    /// earlier successful call or an identical call in this turn.
    pub fn check(&mut self, tool: &str, arguments: &Value) -> Option<String> {
        let repeat_in_turn = self
            .this_turn
            .iter()
            .any(|(name, args)| name == tool && args == arguments);
        self.this_turn.push((tool.to_string(), arguments.clone()));
        let repeat_earlier = self
            .succeeded
            .iter()
            .any(|seen| seen.tool == tool && same_request(&seen.arguments, arguments));
        if !(repeat_in_turn || repeat_earlier) {
            if tool != "search" {
                return None;
            }
            if self.unproductive_searches >= UNPRODUCTIVE_SEARCHES {
                self.skipped += 1;
                return Some(
                    "Not run: the last searches for this message found nothing new. Answer now from the findings above, and say plainly what they did not show."
                        .to_string(),
                );
            }
            if self.searches >= SEARCH_CEILING {
                self.skipped += 1;
                return Some(format!(
                    "Not run: {SEARCH_CEILING} searches were already made for this message. Answer now from those findings, and say plainly what they did not show."
                ));
            }
            self.searches += 1;
            return None;
        }
        self.skipped += 1;
        Some(format!(
            "Not run: this repeats an earlier `{tool}` call in this conversation turn, which already succeeded. Its result is above. Do not call `{tool}` again for this; use that result and answer the user now."
        ))
    }

    /// Remember a call that ran. A successful change may make earlier reads
    /// stale, so it forgets them; earlier changes stay remembered.
    pub fn record(&mut self, tool: &str, arguments: &Value, success: bool, mutating: bool) {
        if !success {
            return;
        }
        if mutating {
            self.succeeded.retain(|seen| seen.mutating);
        }
        self.succeeded.push(Seen {
            tool: tool.to_string(),
            arguments: arguments.clone(),
            mutating,
        });
    }

    /// Note what a search that ran returned, so searches that keep finding
    /// nothing new stop. `urls` are the result's source pages.
    pub fn record_search<'a>(&mut self, success: bool, urls: impl IntoIterator<Item = &'a str>) {
        let mut found_new = false;
        if success {
            for url in urls {
                found_new |= self.seen_urls.insert(normalize_url(url));
            }
        }
        if !found_new {
            self.unproductive_searches += 1;
        }
    }

    /// The model kept repeating itself; the next turn should answer.
    pub fn should_answer_now(&self) -> bool {
        self.skipped >= SKIPS_BEFORE_ANSWER
    }
}

/// The same page with or without a trailing slash, fragment or scheme case.
fn normalize_url(url: &str) -> String {
    let url = url.trim();
    let url = url.split('#').next().unwrap_or(url);
    url.trim_end_matches('/').to_lowercase()
}

fn same_request(earlier: &Value, now: &Value) -> bool {
    if earlier == now {
        return true;
    }
    let (Value::Object(a), Value::Object(b)) = (earlier, now) else {
        return false;
    };
    let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    let mut compared_text = false;
    for key in keys {
        match (a.get(key), b.get(key)) {
            (Some(Value::String(x)), Some(Value::String(y))) if is_text(x) && is_text(y) => {
                if word_overlap(x, y) < SIMILAR_TEXT {
                    return false;
                }
                compared_text = true;
            }
            (x, y) => {
                if x != y {
                    return false;
                }
            }
        }
    }
    compared_text
}

/// Free text such as a query or a fact, not a path, id or single word.
fn is_text(value: &str) -> bool {
    value.trim().contains(char::is_whitespace)
}

fn words(text: &str) -> BTreeSet<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

fn word_overlap(a: &str, b: &str) -> f64 {
    let (a, b) = (words(a), words(b));
    let union = a.union(&b).count();
    if union == 0 {
        return 0.0;
    }
    a.intersection(&b).count() as f64 / union as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ran(guard: &mut LoopGuard, tool: &str, args: Value) {
        guard.begin_turn();
        assert_eq!(guard.check(tool, &args), None, "{tool} {args}");
        guard.record(tool, &args, true, false);
    }

    #[test]
    fn reworded_memory_and_identical_calls_are_skipped() {
        let mut guard = LoopGuard::new();
        ran(
            &mut guard,
            "memory",
            json!({"action": "remember", "text": "My birthday is on May 3."}),
        );
        guard.begin_turn();
        assert!(guard
            .check(
                "memory",
                &json!({"action": "remember", "text": "User's birthday is on May 3."})
            )
            .is_some());
        assert!(!guard.should_answer_now());
        guard.begin_turn();
        assert!(guard
            .check(
                "memory",
                &json!({"action": "remember", "text": "My birthday is on May 3."})
            )
            .is_some());
        assert!(guard.should_answer_now());
    }

    #[test]
    fn searches_for_neighbouring_dates_are_repeats() {
        let mut guard = LoopGuard::new();
        ran(
            &mut guard,
            "search",
            json!({"query": "İstanbul hava durumu bugün 15 Kasım 2026", "language": "tr"}),
        );
        guard.begin_turn();
        assert!(guard
            .check(
                "search",
                &json!({"query": "İstanbul hava durumu 14 Kasım 2026", "language": "tr"})
            )
            .is_some());
    }

    #[test]
    fn different_requests_run() {
        let mut guard = LoopGuard::new();
        ran(&mut guard, "read_file", json!({"path": "/notes/a.txt"}));
        ran(&mut guard, "read_file", json!({"path": "/notes/b.txt"}));
        ran(
            &mut guard,
            "cancel_scheduled_task",
            json!({"task_id": "task_0b2"}),
        );
        ran(
            &mut guard,
            "cancel_scheduled_task",
            json!({"task_id": "task_0c3"}),
        );
        ran(
            &mut guard,
            "memory",
            json!({"action": "remember", "text": "My birthday is on May 3."}),
        );
        ran(
            &mut guard,
            "memory",
            json!({"action": "remember", "text": "I prefer metric units for weather."}),
        );
        // Same text, different action.
        ran(
            &mut guard,
            "memory",
            json!({"action": "forget", "text": "My birthday is on May 3."}),
        );
        ran(
            &mut guard,
            "search",
            json!({"query": "Paris weather today"}),
        );
        ran(
            &mut guard,
            "search",
            json!({"query": "EUR to TRY exchange rate"}),
        );
        // A different tool with the same arguments.
        ran(
            &mut guard,
            "knowledge_search",
            json!({"query": "Paris weather today"}),
        );
        assert!(!guard.should_answer_now());
    }

    #[test]
    fn reading_again_after_a_change_runs() {
        let mut guard = LoopGuard::new();
        ran(&mut guard, "list_scheduled_tasks", json!({}));
        guard.begin_turn();
        let cancel = json!({"task_id": "task_0b2"});
        assert_eq!(guard.check("cancel_scheduled_task", &cancel), None);
        guard.record("cancel_scheduled_task", &cancel, true, true);
        guard.begin_turn();
        assert_eq!(guard.check("list_scheduled_tasks", &json!({})), None);
    }

    #[test]
    fn repeating_the_same_change_is_a_repeat() {
        let mut guard = LoopGuard::new();
        let write = json!({"path": "/notes/todo.txt", "content": "1. Renew passport"});
        let cancel = json!({"task_id": "task_1724678123456"});
        for (tool, args) in [("write_file", &write), ("cancel_scheduled_task", &cancel)] {
            guard.begin_turn();
            assert_eq!(guard.check(tool, args), None);
            guard.record(tool, args, true, true);
        }
        guard.begin_turn();
        assert!(guard.check("write_file", &write).is_some());
        assert!(guard.check("cancel_scheduled_task", &cancel).is_some());
        assert!(guard.should_answer_now());
    }

    fn searched(guard: &mut LoopGuard, query: &str, urls: &[&str]) {
        let args = json!({ "query": query });
        ran(guard, "search", args);
        guard.record_search(true, urls.iter().copied());
    }

    #[test]
    fn searches_stop_after_two_find_nothing_new() {
        let mut guard = LoopGuard::new();
        searched(
            &mut guard,
            "Velmora harbour festival last weekend attendance",
            &["https://velmora.example/festival"],
        );
        // Same page again (trailing slash) and an empty result.
        searched(
            &mut guard,
            "Velmora harbour festival exact attendance number",
            &["https://velmora.example/festival/"],
        );
        let args = json!({"query": "Velmora festival 2026 visitor count"});
        ran(&mut guard, "search", args);
        guard.record_search(true, []);
        guard.begin_turn();
        let note = guard
            .check(
                "search",
                &json!({"query": "Velmora harbour festival 2026 attendance report"}),
            )
            .unwrap();
        assert!(note.contains("nothing new"));
        // Other tools are not limited.
        ran(
            &mut guard,
            "knowledge_search",
            json!({"query": "festival notes"}),
        );
    }

    #[test]
    fn productive_searches_continue_up_to_the_ceiling() {
        let mut guard = LoopGuard::new();
        let cities = [
            "Paris", "Rome", "Oslo", "Lisbon", "Vienna", "Prague", "Dublin", "Madrid",
        ];
        for (i, city) in cities.iter().enumerate() {
            let url = format!("https://weather.example/{i}");
            searched(
                &mut guard,
                &format!("{city} weather today"),
                &[url.as_str()],
            );
        }
        guard.begin_turn();
        let note = guard
            .check("search", &json!({"query": "Athens weather today"}))
            .unwrap();
        assert!(note.contains("8 searches"));
    }

    #[test]
    fn failed_searches_count_as_unproductive() {
        let mut guard = LoopGuard::new();
        for query in ["Paris weather today", "Paris forecast this afternoon"] {
            guard.begin_turn();
            let args = json!({ "query": query });
            assert_eq!(guard.check("search", &args), None);
            guard.record("search", &args, false, false);
            guard.record_search(false, []);
        }
        guard.begin_turn();
        assert!(guard
            .check("search", &json!({"query": "weather in Paris France now"}))
            .is_some());
    }

    #[test]
    fn failed_calls_may_be_retried_but_not_doubled_in_one_turn() {
        let mut guard = LoopGuard::new();
        let args = json!({"query": "Paris weather today"});
        guard.begin_turn();
        assert_eq!(guard.check("search", &args), None);
        guard.record("search", &args, false, false);
        guard.begin_turn();
        assert_eq!(guard.check("search", &args), None);
        assert!(guard.check("search", &args).is_some());
    }
}
