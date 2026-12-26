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
//! is still a repeat. A read whose result was since shortened to a pointer
//! may run again a few times, because the model no longer has the text.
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
//! Opening a link that was not tried yet is always worth a try below the ceiling.
//!
//! Failing calls are tracked too. A model that gets an error and repeats the
//! same mistake gets one note on the second identical failure, naming the
//! tool and the error, with a way out: fix it, or answer without the tool.
//! Nothing is blocked; the turn limit and the loop guard still apply. Gemini
//! CLI and OpenHands also note first; they stop only when the user can step
//! in, which a hotkey assistant cannot count on.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::engine::ChatMessage;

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

/// Times one read may run again after its result left the context.
const REREADS: usize = 3;

#[derive(Debug, Default)]
pub struct LoopGuard {
    succeeded: Vec<Seen>,
    this_turn: Vec<(String, Value)>,
    skipped: usize,
    searches: usize,
    unproductive_searches: usize,
    seen_urls: BTreeSet<String>,
    tried_links: BTreeSet<String>,
    /// Identical failures so far, by tool and normalized error.
    failures: BTreeMap<(String, String), usize>,
    /// The tool the harness stopped retrying, with its last error line.
    gave_up: Option<(String, String)>,
    /// Reads allowed again, one entry per time.
    rereads: Vec<(String, Value)>,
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
        let repeat_earlier = self.succeeded.iter().any(|seen| {
            seen.tool == tool
                && same_request(tool, &seen.arguments, arguments)
                && (tool != "search" || opened_link(&seen.arguments) == opened_link(arguments))
        });
        if !(repeat_in_turn || repeat_earlier) {
            if tool != "search" {
                return None;
            }
            let new_link = opened_link(arguments).is_some_and(|link| self.tried_links.insert(link));
            if self.unproductive_searches >= UNPRODUCTIVE_SEARCHES && !new_link {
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

    /// Allow an earlier read again if `messages` no longer hold its full
    /// result. Changes and web searches keep their own limits.
    pub fn allow_lost_read(&mut self, tool: &str, arguments: &Value, messages: &[ChatMessage]) {
        let is_same = |name: &str, args: &Value| name == tool && args == arguments;
        let Some(index) = self
            .succeeded
            .iter()
            .position(|seen| !seen.mutating && is_same(&seen.tool, &seen.arguments))
        else {
            return;
        };
        let reread = self.rereads.iter().filter(|(n, a)| is_same(n, a)).count();
        if tool == "search" || reread >= REREADS || has_full_result(tool, arguments, messages) {
            return;
        }
        self.succeeded.remove(index);
        self.rereads.push((tool.to_string(), arguments.clone()));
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

/// Whether the result of this exact call is still in `messages` as text.
fn has_full_result(tool: &str, arguments: &Value, messages: &[ChatMessage]) -> bool {
    let ids: BTreeSet<&str> = messages
        .iter()
        .flat_map(|message| message.tool_calls.iter().flatten())
        .filter(|call| {
            call.function.name == tool
                && serde_json::from_str::<Value>(&call.function.arguments)
                    .is_ok_and(|args| args == *arguments)
        })
        .map(|call| call.id.as_str())
        .collect();
    messages.iter().any(|message| {
        message
            .tool_call_id
            .as_deref()
            .is_some_and(|id| ids.contains(id))
            && message
                .content
                .as_deref()
                .is_some_and(|text| !crate::context::ledger::is_pointer(text))
    })
}

/// The page a search opens instead of searching, if its query holds a link.
fn opened_link(arguments: &Value) -> Option<String> {
    let query = arguments.get("query")?.as_str()?;
    pivon_tools::page_reader::links(query)
        .first()
        .map(|link| normalize_url(link))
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

/// Tools whose text says what to look up or remember, so a rewording asks for
/// the same thing. Anywhere else (a command, file content) one changed word is
/// a different request.
fn rewording_repeats(tool: &str) -> bool {
    matches!(
        tool,
        "search" | "knowledge_search" | "recall_history" | "memory"
    )
}

fn same_request(tool: &str, earlier: &Value, now: &Value) -> bool {
    if earlier == now {
        return true;
    }
    if !rewording_repeats(tool) {
        return false;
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
        }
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
    fn an_untried_link_opens_after_empty_searches() {
        let mut guard = LoopGuard::new();
        let mut run = |query: &str, urls: &[&str]| {
            guard.begin_turn();
            let arguments = json!({ "query": query });
            let skipped = guard.check("search", &arguments).is_some();
            if !skipped {
                guard.record("search", &arguments, true, false);
                guard.record_search(true, urls.iter().copied());
            }
            skipped
        };
        assert!(!run("museum tickets", &[]));
        assert!(!run("student admission", &[]));
        assert!(run("cheap entry", &[]));
        let (a, b) = ("https://example.org/a", "https://example.org/b");
        assert!(!run(&format!("{a} student ticket price"), &[a]));
        assert!(!run(&format!("{b} student ticket price"), &[b]));
        let dead = "https://example.org/dead";
        assert!(!run(dead, &[]));
        assert!(run(&format!("{dead} once more please"), &[]));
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
    fn a_small_change_to_a_command_or_an_edit_runs() {
        let mut guard = LoopGuard::new();
        for n in 1..=2 {
            let command = json!({"command": format!("cat /x/file{n}.txt")});
            ran(&mut guard, "shell_exec", command);
        }
        for day in ["Monday", "Tuesday"] {
            let write = json!({
                "path": "/notes/todo.txt",
                "content": format!("Renew the passport and call the bank on {day}"),
            });
            guard.begin_turn();
            assert_eq!(guard.check("write_file", &write), None);
            guard.record("write_file", &write, true, true);
        }
        assert!(!guard.should_answer_now());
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

#[cfg(test)]
mod reread_tests {
    use super::*;
    use crate::context::ledger::pointerize_tool_output;
    use crate::engine::{FunctionCall, ToolCall};
    use serde_json::json;

    fn history(result: &str) -> Vec<ChatMessage> {
        let mut call = ChatMessage::assistant("");
        call.tool_calls = Some(vec![ToolCall {
            id: "c1".to_string(),
            call_type: "function".to_string(),
            function: FunctionCall {
                name: "read_file".to_string(),
                arguments: "{\"path\": \"a.py\"}".to_string(),
            },
        }]);
        vec![call, ChatMessage::tool(result, "c1", "read_file")]
    }

    #[test]
    fn a_read_runs_again_only_after_its_text_left_the_context() {
        let args = json!({"path": "a.py"});
        let mut guard = LoopGuard::new();
        guard.record("read_file", &args, true, false);
        guard.begin_turn();
        guard.allow_lost_read("read_file", &args, &history("the text"));
        assert!(guard.check("read_file", &args).is_some());

        let pointer = pointerize_tool_output("abc01234", "read_file", "the text");
        for _ in 0..REREADS {
            guard.begin_turn();
            guard.allow_lost_read("read_file", &args, &history(&pointer));
            assert!(guard.check("read_file", &args).is_none());
            guard.record("read_file", &args, true, false);
        }
        guard.begin_turn();
        guard.allow_lost_read("read_file", &args, &history(&pointer));
        assert!(guard.check("read_file", &args).is_some(), "bounded");
    }

    #[test]
    fn a_change_is_never_repeated_because_its_result_was_shortened() {
        let args = json!({"path": "a.py"});
        let mut guard = LoopGuard::new();
        guard.record("write_file", &args, true, true);
        guard.begin_turn();
        guard.allow_lost_read("write_file", &args, &[]);
        assert!(guard.check("write_file", &args).is_some());
    }
}
