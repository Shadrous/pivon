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
//! A call repeats an earlier one only when it names the same tool and its
//! arguments are structurally identical: object key order does not matter,
//! but string whitespace, numbers, paths, array order and every other value
//! do. A changed argument (a different path, a one-character edit, a
//! different shell command) is a new request and runs.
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
//!
//! Failing calls are tracked too. A model that gets an error and repeats the
//! same mistake gets one note on the second identical failure, naming the
//! tool and the error, with a way out: fix it, or answer without the tool.
//! Nothing is blocked; the turn limit and the loop guard still apply. Gemini
//! CLI and OpenHands also note first; they stop only when the user can step
//! in, which a hotkey assistant cannot count on.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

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
    /// Identical failures so far, by tool and normalized error.
    failures: BTreeMap<(String, String), usize>,
    /// The tool the harness stopped retrying, with its last error line.
    gave_up: Option<(String, String)>,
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
            .any(|(name, args)| name == tool && same_request(args, arguments));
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

    /// Remember a failed call. Returns how many times this tool has now failed
    /// with the same error in this request; failures the harness caused
    /// (skips, denials, safe mode, cancellation) are not counted and give 0.
    pub fn record_failure(&mut self, tool: &str, output: &str) -> usize {
        if HARNESS_OUTCOMES
            .iter()
            .any(|prefix| output.trim_start().starts_with(prefix))
        {
            return 0;
        }
        let count = self
            .failures
            .entry((tool.to_string(), error_signature(output)))
            .or_default();
        *count += 1;
        *count
    }

    /// The model kept repeating itself, or a tool kept failing the same
    /// way; the next turn should answer.
    pub fn should_answer_now(&self) -> bool {
        self.skipped >= SKIPS_BEFORE_ANSWER || self.gave_up.is_some()
    }

    /// Stop retrying after `tool` failed `FAILURES_BEFORE_ANSWER` times the
    /// same way: the next turn answers with what it has.
    pub fn give_up_on(&mut self, tool: &str, output: &str) {
        if self.gave_up.is_none() {
            self.gave_up = Some((tool.to_string(), first_error_line(output)));
        }
    }

    /// Visible note for the user when a tool was given up on.
    pub fn gave_up_notice(&self) -> Option<String> {
        self.gave_up.as_ref().map(|(tool, error)| {
            format!(
                "\n\n_(Stopped retrying `{tool}`: it failed {FAILURES_BEFORE_ANSWER} times with the same error: {error})_"
            )
        })
    }
}

/// Identical failures after which the model is told it is repeating itself.
pub const FAILURES_BEFORE_NOTE: usize = 3;
/// Identical failures after which the model must answer with what it has.
pub const FAILURES_BEFORE_ANSWER: usize = 5;

/// Results the harness writes itself; they are not the model's mistakes.
const HARNESS_OUTCOMES: [&str; 6] = [
    "Not run:",
    "[Safe Mode Active]",
    "Tool execution was rejected by the user",
    "Tool execution cancelled",
    "Tool cleanup",
    "Tool panic",
];

/// The first line of an error, at most 200 characters.
fn first_error_line(output: &str) -> String {
    let first_line = output.trim().lines().next().unwrap_or("").trim();
    let mut error: String = first_line.chars().take(200).collect();
    if error.len() < first_line.len() {
        error.push('…');
    }
    error
}

/// The note added to the third identical failure of `tool`.
pub fn repeated_failure_note(tool: &str, output: &str) -> String {
    let error = first_error_line(output);
    format!(
        "Note: `{tool}` has now failed three times with the same problem: {error} Repeating the call the same way will fail again. Fix what the error points to, or answer the user without this tool and say what you could not do."
    )
}

/// The note added to the identical failure that ends retries of `tool`.
pub fn repeated_failure_stop_note(tool: &str, output: &str) -> String {
    let error = first_error_line(output);
    format!(
        "Note: `{tool}` has failed {FAILURES_BEFORE_ANSWER} times with the same problem: {error} It will not be called again for this message. Answer the user now with what you have, and say what you could not do and why."
    )
}

/// An error with its specific values removed, so the same mistake made with
/// different values (another date, another wording) counts as the same.
fn error_signature(output: &str) -> String {
    let mut signature = String::new();
    let mut quote: Option<char> = None;
    let mut last_was_digit = false;
    for ch in output.trim().chars().take(400) {
        if let Some(open) = quote {
            if ch == open {
                quote = None;
                signature.push('_');
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '0'..='9' => {
                if !last_was_digit {
                    signature.push('#');
                }
                last_was_digit = true;
                continue;
            }
            c if c.is_whitespace() => {
                if !signature.ends_with(' ') {
                    signature.push(' ');
                }
            }
            c => signature.extend(c.to_lowercase()),
        }
        last_was_digit = false;
    }
    signature
}

/// The same page with or without a trailing slash, fragment or scheme case.
fn normalize_url(url: &str) -> String {
    let url = url.trim();
    let url = url.split('#').next().unwrap_or(url);
    url.trim_end_matches('/').to_lowercase()
}

/// Exact structural JSON equality: same tool arguments, down to string
/// whitespace, number representation, paths and array order. Object key
/// order is irrelevant. No fuzzy text similarity is applied.
fn same_request(earlier: &Value, now: &Value) -> bool {
    match (earlier, now) {
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, value)| b.get(key).is_some_and(|now| same_request(value, now)))
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_request(x, y))
        }
        _ => earlier == now,
    }
}

#[cfg(test)]
mod failure_tests {
    use super::*;

    #[test]
    fn the_same_mistake_with_other_values_counts_as_one_failure() {
        let mut guard = LoopGuard::new();
        let first = "Invalid `when`: could not parse \"tomorrow 9am\" as a time (got 2 parts).";
        let second = "Invalid `when`: could not parse \"09:00 next day\" as a time (got 3 parts).";
        assert_eq!(guard.record_failure("schedule_task", first), 1);
        assert_eq!(guard.record_failure("schedule_task", first), 2);
        assert_eq!(
            guard.record_failure("schedule_task", second),
            FAILURES_BEFORE_NOTE
        );
        // Another tool or another error is counted apart.
        assert_eq!(guard.record_failure("memory", first), 1);
        assert_eq!(
            guard.record_failure("schedule_task", "Missing required field `description`."),
            1
        );
        let note = repeated_failure_note("schedule_task", second);
        assert!(note.contains("`schedule_task` has now failed three times"));
        assert!(note.contains("could not parse"));
    }

    #[test]
    fn giving_up_asks_for_an_answer_and_tells_the_user() {
        let mut guard = LoopGuard::new();
        assert!(!guard.should_answer_now());
        assert!(guard.gave_up_notice().is_none());
        guard.give_up_on("schedule_task", "Invalid `when`: no time given.\ndetails");
        assert!(guard.should_answer_now());
        let notice = guard.gave_up_notice().unwrap();
        assert!(notice.contains("Stopped retrying `schedule_task`"));
        assert!(notice.contains("5 times"));
        assert!(notice.contains("no time given."));
        assert!(!notice.contains("details"));
        let note = repeated_failure_stop_note("schedule_task", "Invalid `when`.");
        assert!(note.contains("Answer the user now"));
    }

    #[test]
    fn harness_outcomes_are_not_model_failures() {
        let mut guard = LoopGuard::new();
        for _ in 0..3 {
            assert_eq!(
                guard.record_failure(
                    "memory",
                    "Tool execution was rejected by the user. Please inform the user."
                ),
                0
            );
            assert_eq!(guard.record_failure("search", "Not run: this repeats…"), 0);
            assert_eq!(
                guard.record_failure("shell_exec", "Tool execution cancelled by the user."),
                0
            );
            assert_eq!(
                guard.record_failure(
                    "write_file",
                    "[Safe Mode Active] Mutating tool execution was skipped."
                ),
                0
            );
        }
    }

    #[test]
    fn identical_failures_warn_at_three_and_stop_at_five() {
        let mut guard = LoopGuard::new();
        let output = "Invalid when: could not parse the date.";
        for expected in 1..FAILURES_BEFORE_ANSWER {
            assert_eq!(guard.record_failure("schedule_task", output), expected);
        }
        assert_eq!(
            guard.record_failure("schedule_task", output),
            FAILURES_BEFORE_ANSWER
        );
        assert!(repeated_failure_note("schedule_task", output)
            .contains("has now failed three times"));
        assert!(repeated_failure_stop_note("schedule_task", output)
            .contains("Answer the user now"));
    }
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
    fn reworded_memory_runs_and_identical_calls_are_skipped() {
        let mut guard = LoopGuard::new();
        ran(
            &mut guard,
            "memory",
            json!({"action": "remember", "text": "My birthday is on May 3."}),
        );
        // A reworded fact is a different request under exact equality.
        ran(
            &mut guard,
            "memory",
            json!({"action": "remember", "text": "User's birthday is on May 3."}),
        );
        guard.begin_turn();
        assert!(guard
            .check(
                "memory",
                &json!({"action": "remember", "text": "My birthday is on May 3."})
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
    fn exact_structural_equality_decides_repeats() {
        let mut guard = LoopGuard::new();
        // Object key order is irrelevant: a reordered duplicate is skipped.
        ran(&mut guard, "write_file", json!({"path": "/n.txt", "content": "hi"}));
        guard.begin_turn();
        assert!(guard
            .check("write_file", &json!({"content": "hi", "path": "/n.txt"}))
            .is_some());
        // A changed shell argument executes.
        ran(&mut guard, "shell_exec", json!({"command": "ls -la /tmp"}));
        ran(&mut guard, "shell_exec", json!({"command": "ls -la /var"}));
        // A one-character write edit executes.
        ran(
            &mut guard,
            "write_file",
            json!({"path": "/n.txt", "content": "Renew passport"}),
        );
        ran(
            &mut guard,
            "write_file",
            json!({"path": "/n.txt", "content": "Renew passporu"}),
        );
        // String whitespace, numbers and array order all matter.
        ran(&mut guard, "memory", json!({"text": "a b"}));
        ran(&mut guard, "memory", json!({"text": "a  b"}));
        ran(&mut guard, "compute", json!({"value": 1}));
        ran(&mut guard, "compute", json!({"value": 2}));
        ran(&mut guard, "batch", json!({"items": [1, 2]}));
        ran(&mut guard, "batch", json!({"items": [2, 1]}));
        // A true duplicate (including nested arrays) is skipped.
        guard.begin_turn();
        assert!(guard
            .check("batch", &json!({"items": [1, 2]}))
            .is_some());
    }

    #[test]
    fn neighbouring_date_search_with_a_different_query_runs() {
        let mut guard = LoopGuard::new();
        ran(
            &mut guard,
            "search",
            json!({"query": "İstanbul hava durumu bugün 15 Kasım 2026", "language": "tr"}),
        );
        // Exact equality: a different date is a different request. URL-level
        // dedup stays separate, in record_search.
        ran(
            &mut guard,
            "search",
            json!({"query": "İstanbul hava durumu 14 Kasım 2026", "language": "tr"}),
        );
        guard.begin_turn();
        assert!(guard
            .check(
                "search",
                &json!({"query": "İstanbul hava durumu bugün 15 Kasım 2026", "language": "tr"})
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
