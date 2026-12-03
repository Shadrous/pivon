//! SLM evaluation harness.
//!
//! Runs `rust/evals/cases.toml` through the production engine loop with the
//! production system prompt and tool schemas (built from `RuntimeServices` on a
//! throwaway data directory). Tool execution is replaced by canned outputs from
//! each case, so results are repeatable, offline and side-effect free. The
//! engine is started through the managed launch path like the app does.
//!
//! ```text
//! cargo run --release -p pivon-core --example eval_harness -- \
//!   --engine omlx --model /abs/data/models/mlx/LFM3-1.7B-MLX-8bit \
//!   --cases rust/evals/cases.toml [--only id1,id2] [--repeat 1] [--no-routing] \
//!   [--concurrency 3] [--no-page-reading]
//! ```
//! `--no-page-reading` leaves search fixtures as snippets only, as before
//! the page reader existed; otherwise a case's `[case.pages]` HTML is read
//! with the production page reader.
//! `--concurrency N` runs N case runs at once. llama.cpp then gets N slots,
//! each with the full context the app uses, so a run sees the same window as
//! in the app; per-run latency is measured under that load and is not
//! comparable with sequential reports (compare `wall_time_s` instead).
//! Prints a JSON report on stdout and a summary table on stderr.

use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use futures_util::StreamExt;
use pivon_core::config::PivonConfig;
use pivon_core::engine::{ChatMessage, InferenceEngine, ToolEngineEvent};
use pivon_core::engines::EngineKind;
use pivon_core::process::ProcessRegistry;
use pivon_core::{RuntimePolicy, RuntimeServices, ToolDispatcher};
use pivon_memory::MetadataStore;
use pivon_memory::SourceEvidence;
use pivon_tools::{Tool, ToolCapability, ToolExecutionResult};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

// ---------------------------------------------------------------------------
// Case format
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CaseFile {
    case: Vec<Case>,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    category: String,
    prompt: String,
    #[serde(default)]
    tools: HashMap<String, Fixture>,
    #[serde(default)]
    expect_tools: Vec<String>,
    #[serde(default)]
    expect_any_tool: Vec<String>,
    #[serde(default)]
    expect_no_tools: bool,
    #[serde(default)]
    forbid_tools: Vec<String>,
    #[serde(default)]
    expect_args: HashMap<String, Map<String, Value>>,
    #[serde(default)]
    answer_any: Vec<String>,
    #[serde(default)]
    answer_all: Vec<String>,
    #[serde(default)]
    answer_none: Vec<String>,
    #[serde(default)]
    require_citation: bool,
    language: Option<String>,
    /// Earlier turns of the conversation, before `prompt`.
    #[serde(default)]
    history: Vec<HistoryTurn>,
    /// Like `expect_args`, but any call to the tool may match.
    #[serde(default)]
    expect_args_any: HashMap<String, Map<String, Value>>,
    /// At most this many tool calls in total.
    max_calls: Option<usize>,
    /// What tools without a fixture return (default "No results returned.").
    unlisted_output: Option<String>,
    /// Page HTML by finding URL: search results get the production page
    /// reader's excerpts from it unless `--no-page-reading` is given.
    #[serde(default)]
    pages: HashMap<String, String>,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct HistoryTurn {
    role: String,
    content: String,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Fixture {
    outputs: Vec<String>,
}

// ---------------------------------------------------------------------------
// Canned tool wrapper: production schema, canned execution
// ---------------------------------------------------------------------------

struct CannedTool {
    inner: Arc<dyn Tool>,
    outputs: Vec<String>,
    calls: Mutex<usize>,
    /// Page HTML by URL, read like live search results.
    pages: HashMap<String, String>,
}

#[async_trait]
impl Tool for CannedTool {
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn description(&self) -> &str {
        self.inner.description()
    }
    fn parameters_schema(&self) -> Value {
        self.inner.parameters_schema()
    }
    fn is_mutating(&self) -> bool {
        self.inner.is_mutating()
    }
    fn mutation_for_args(&self, args: &Value) -> Result<bool> {
        self.inner.mutation_for_args(args)
    }
    fn capability(&self, args: &Value) -> ToolCapability {
        // Canned execution never touches the network or the host.
        let _ = args;
        ToolCapability::LocalOnly
    }
    async fn execute_result(&self, args: Value) -> Result<ToolExecutionResult> {
        let query = args["query"].as_str().unwrap_or_default().to_string();
        let deep = args["effort"].as_str() == Some("deep");
        let mut output = self.execute(args).await?;
        // Live search attaches SourceEvidence for the numbered findings; the
        // canned search fixtures carry the same evidence parsed from the text.
        let sources = if self.inner.name() == "search" {
            fixture_sources(&output)
        } else {
            Vec::new()
        };
        // The same page reading live search does, on the fixture's HTML.
        if pivon_tools::page_reader::enabled() && !self.pages.is_empty() {
            use pivon_tools::page_reader::{self as reader, EXCERPT_CHARS};
            let limit = if deep {
                reader::DEEP_PAGES
            } else {
                reader::QUICK_PAGES
            };
            let excerpts: Vec<(String, String)> = sources
                .iter()
                .take(limit)
                .filter_map(|source| {
                    let html = self.pages.get(&source.url)?;
                    reader::read_page_text(html, &query, EXCERPT_CHARS)
                        .map(|text| (source.url.clone(), text))
                })
                .collect();
            output = reader::insert_page_excerpts(&output, &excerpts);
        }
        Ok(ToolExecutionResult {
            output,
            exit_code: None,
            sources,
        })
    }
    async fn execute(&self, args: Value) -> Result<String> {
        // Production tools reject malformed arguments before doing anything;
        // return the same error instead of a canned success.
        self.inner.mutation_for_args(&args)?;
        let index = {
            let mut calls = self.calls.lock().unwrap();
            let index = *calls;
            *calls += 1;
            index
        };
        let output = self
            .outputs
            .get(index)
            .or_else(|| self.outputs.last())
            .cloned()
            .unwrap_or_else(|| "No results returned.".to_string());
        if let Some(error) = output.strip_prefix("ERROR:") {
            bail!("{}", error.trim());
        }
        Ok(output)
    }
}

// ---------------------------------------------------------------------------
// Minimal JSON-schema check (the subset our tool schemas use)
// ---------------------------------------------------------------------------

fn schema_errors(schema: &Value, value: &Value, path: &str, errors: &mut Vec<String>) {
    if let Some(options) = schema.get("oneOf").and_then(Value::as_array) {
        let matching = options
            .iter()
            .filter(|option| {
                let mut sub = Vec::new();
                schema_errors(option, value, path, &mut sub);
                sub.is_empty()
            })
            .count();
        if matching != 1 {
            errors.push(format!("{path}: matches {matching} oneOf alternatives"));
        }
        return;
    }
    if let Some(constant) = schema.get("const") {
        if value != constant {
            errors.push(format!("{path}: expected {constant}"));
        }
    }
    if let Some(allowed) = schema.get("enum").and_then(Value::as_array) {
        if !allowed.contains(value) {
            errors.push(format!("{path}: {value} not in enum"));
        }
    }
    match schema.get("type").and_then(Value::as_str) {
        Some("object") => {
            let Some(object) = value.as_object() else {
                errors.push(format!("{path}: expected object"));
                return;
            };
            let properties = schema.get("properties").and_then(Value::as_object);
            for required in schema
                .get("required")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                if !object.contains_key(required) {
                    errors.push(format!("{path}.{required}: missing"));
                }
            }
            for (key, item) in object {
                match properties.and_then(|properties| properties.get(key)) {
                    Some(property) => {
                        schema_errors(property, item, &format!("{path}.{key}"), errors)
                    }
                    None if schema.get("additionalProperties") == Some(&Value::Bool(false)) => {
                        errors.push(format!("{path}.{key}: not allowed"))
                    }
                    None => {}
                }
            }
        }
        Some("string") if !value.is_string() => errors.push(format!("{path}: expected string")),
        Some("boolean") if !value.is_boolean() => errors.push(format!("{path}: expected boolean")),
        Some("integer") if !(value.is_i64() || value.is_u64()) => {
            errors.push(format!("{path}: expected integer"))
        }
        Some("number") if !value.is_number() => errors.push(format!("{path}: expected number")),
        Some("array") if !value.is_array() => errors.push(format!("{path}: expected array")),
        _ => {}
    }
}

/// Parse `**n. Title**`, the trust line's domain, the snippet and the
/// `🔗 Source: <url>` line of a canned search fixture into evidence.
fn fixture_sources(output: &str) -> Vec<SourceEvidence> {
    let mut sources = Vec::new();
    let mut current: Option<SourceEvidence> = None;
    for line in output.lines().map(str::trim) {
        let heading = line
            .strip_prefix("**")
            .and_then(|rest| rest.strip_suffix("**"))
            .and_then(|rest| rest.split_once(". "))
            .filter(|(number, _)| number.chars().all(|c| c.is_ascii_digit()));
        if let Some((_, title)) = heading {
            current = Some(SourceEvidence {
                source_id: format!("fixture-{}", sources.len() + 1),
                url: String::new(),
                title: title.to_string(),
                snippet: String::new(),
                domain: String::new(),
                provider: "fixture".to_string(),
                relevance_score: 0.5,
                rank_score: 0.5,
                domain_prior_score: 5.0,
                legacy_rating_count: 0,
                domain_preference: None,
                preference_available: false,
            });
            continue;
        }
        let Some(source) = current.as_mut() else {
            continue;
        };
        if let Some(url) = line
            .strip_prefix("🔗 Source: <")
            .and_then(|rest| rest.strip_suffix('>'))
        {
            source.url = url.to_string();
            sources.push(current.take().unwrap());
        } else if line.starts_with("`[Trust:") {
            source.domain = line
                .rsplit('|')
                .next()
                .unwrap_or("")
                .trim_end_matches(['`', ']'])
                .trim()
                .to_string();
        } else if !line.is_empty() && source.snippet.is_empty() {
            source.snippet = line.to_string();
        }
    }
    sources
}

// ---------------------------------------------------------------------------
// Checks
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Call {
    call_id: String,
    tool: String,
    raw_arguments: String,
    arguments: Value,
    json_ok: bool,
    schema_errors: Vec<String>,
    tool_accepts: bool,
}

/// Case-insensitive, with no-break and thin spaces read as plain spaces
/// (models write "May\u{202f}5") and typographic apostrophes as plain ones
/// ("can’t" matches "can't").
fn contains_ci(haystack: &str, needle: &str) -> bool {
    let normalize = |text: &str| {
        text.to_lowercase()
            .replace(['\u{00a0}', '\u{202f}', '\u{2009}', '\u{2007}'], " ")
            .replace(['\u{2019}', '\u{2018}', '\u{02bc}'], "'")
            // Markdown emphasis: "**2** enabled" reads as "2 enabled".
            .replace(['*', '`'], "")
    };
    normalize(haystack).contains(&normalize(needle))
}

fn is_subsequence(expected: &[String], called: &[String]) -> bool {
    let mut iter = called.iter();
    expected.iter().all(|want| iter.any(|got| got == want))
}

fn looks_turkish(text: &str) -> bool {
    let special = text
        .chars()
        .filter(|c| {
            matches!(
                c,
                'ğ' | 'Ğ' | 'ş' | 'Ş' | 'ı' | 'İ' | 'ç' | 'Ç' | 'ö' | 'Ö' | 'ü' | 'Ü'
            )
        })
        .count();
    let words = [
        " ve ", " bir ", " için ", " bugün ", " hava ", " olarak ", " ile ", " bu ",
    ];
    let lower = format!(" {} ", text.to_lowercase());
    special >= 2 || words.iter().filter(|word| lower.contains(*word)).count() >= 2
}

fn cites_source(answer: &str, tool_outputs: &[String]) -> bool {
    let joined = tool_outputs.join("\n");
    let numbered =
        (1..=9).any(|n| answer.contains(&format!("[{n}]")) && joined.contains(&format!("{n}.")));
    let url = joined
        .split(['<', '>', ' ', '\n', '(', ')'])
        .filter(|token| token.starts_with("http"))
        .filter_map(|url| reqwest::Url::parse(url).ok())
        .filter_map(|url| {
            url.host_str()
                .map(|host| host.trim_start_matches("www.").to_string())
        })
        .any(|host| contains_ci(answer, &host));
    numbered || url
}

/// Replace date placeholders with today's local date: `{date+N}` is the date
/// N days from today (YYYY-MM-DD) and `{next:friday}` the next such weekday
/// after today.
fn expand_dates(text: &str) -> String {
    use chrono::Datelike;
    let today = chrono::Local::now().date_naive();
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('{') {
        let Some(len) = rest[start..].find('}') else {
            break;
        };
        let token = &rest[start + 1..start + len];
        let date = if let Some(days) = token.strip_prefix("date+") {
            days.parse::<i64>()
                .ok()
                .map(|days| today + chrono::Duration::days(days))
        } else if let Some(day) = token.strip_prefix("next:") {
            day.parse::<chrono::Weekday>().ok().map(|weekday| {
                let ahead = (7 + weekday.num_days_from_monday() as i64
                    - today.weekday().num_days_from_monday() as i64)
                    % 7;
                today + chrono::Duration::days(if ahead == 0 { 7 } else { ahead })
            })
        } else {
            None
        };
        out.push_str(&rest[..start]);
        match date {
            Some(date) => out.push_str(&date.format("%Y-%m-%d").to_string()),
            None => out.push_str(&rest[start..start + len + 1]),
        }
        rest = &rest[start + len + 1..];
    }
    out.push_str(rest);
    out
}

/// `key = value` exact match; `key_contains` substring match (a list means
/// every item must match); `any_contains` searches every argument value.
fn arg_matches(arguments: &Value, key: &str, expected: &Value) -> bool {
    let needles: Vec<String> = match expected {
        Value::Array(items) => items
            .iter()
            .map(|item| expand_dates(item.as_str().unwrap_or_default()))
            .collect(),
        other => vec![expand_dates(other.as_str().unwrap_or_default())],
    };
    let text_of = |value: &Value| match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    if key == "any_contains" {
        let all = arguments.to_string();
        return needles.iter().all(|needle| contains_ci(&all, needle));
    }
    if let Some(field) = key.strip_suffix("_contains") {
        return arguments.get(field).is_some_and(|value| {
            let text = text_of(value);
            needles.iter().all(|needle| contains_ci(&text, needle))
        });
    }
    match expected {
        Value::String(text) => arguments.get(key) == Some(&Value::String(expand_dates(text))),
        other => arguments.get(key) == Some(other),
    }
}

struct CaseOutcome {
    id: String,
    category: String,
    checks: BTreeMap<&'static str, bool>,
    calls: Vec<Call>,
    answer: String,
    error: Option<String>,
    latency_ms: f64,
    /// The engine retried a draft that cited sources without a search.
    retried_to_search: bool,
    /// Generations in this run that stopped early (looped or hit the token
    /// limit), by `GenerationStop::label`.
    stops: Vec<&'static str>,
    /// Counts reported for repeated identical tool failures: a 2 means the
    /// model got the note, a 3 or more that it failed the same way after it.
    repeated_failures: Vec<usize>,
    /// The run ended on a timeout or a dropped connection, not the model.
    harness_error: bool,
    /// Harness rule decisions in this run (`ToolEngineEvent::Decision`).
    decisions: Vec<&'static str>,
    /// Expected tools the router did not offer (empty with routing off).
    router_missed: Vec<String>,
}

impl CaseOutcome {
    fn passed(&self) -> bool {
        self.error.is_none() && self.checks.values().all(|ok| *ok)
    }

    /// Why a run failed, in terms that point at a fix: the model skipped a
    /// tool it needed, called one it shouldn't, sent arguments the tool
    /// rejected, sent valid arguments with the wrong values, made too many
    /// calls, gave a wrong answer, or gave none. A run can have several.
    fn failure_types(&self, case: &Case) -> Vec<&'static str> {
        let failed = |name: &str| self.checks.get(name) == Some(&false);
        let called = |tool: &String| self.calls.iter().any(|call| &call.tool == tool);
        let mut types = Vec::new();
        let missing_expected = case.expect_tools.iter().any(|tool| !called(tool))
            || (!case.expect_any_tool.is_empty() && !case.expect_any_tool.iter().any(called));
        if (failed("expected_tools") || failed("expected_any_tool")) && missing_expected {
            types.push("missed_call");
        }
        if failed("no_tools") || failed("no_forbidden_tools") {
            types.push("unwanted_call");
        }
        if failed("valid_arguments") {
            types.push("invalid_arguments");
        }
        // Valid-but-wrong: the tool was called and accepted, but with the
        // wrong values. A tool that was never called is a missed call.
        let expected_tool_called = case
            .expect_args
            .keys()
            .chain(case.expect_args_any.keys())
            .any(called);
        if failed("expected_arguments") && expected_tool_called {
            types.push("wrong_arguments");
        }
        if failed("max_calls") {
            types.push("over_calling");
        }
        if [
            "answer_any",
            "answer_all",
            "answer_none",
            "citation",
            "language",
        ]
        .iter()
        .any(|name| failed(name))
        {
            types.push("wrong_answer");
        }
        if self.harness_error {
            types.push("harness_error");
        } else if self.error.is_some() || failed("non_empty_answer") {
            types.push("no_answer");
        }
        // Early stops are causes the other types can hide: a missed call or
        // a wrong answer after the model looped or ran out of tokens.
        if self.stops.contains(&"length_limit") {
            types.push("cut_off");
        }
        if self.stops.iter().any(|stop| stop.starts_with("repeated_")) {
            types.push("repetition");
        }
        types
    }
}

/// Failure types in report order.
const FAILURE_TYPES: [&str; 10] = [
    "missed_call",
    "unwanted_call",
    "invalid_arguments",
    "wrong_arguments",
    "over_calling",
    "wrong_answer",
    "no_answer",
    "cut_off",
    "repetition",
    "harness_error",
];

fn evaluate(
    case: &Case,
    calls: &[Call],
    answer: &str,
    outputs: &[String],
) -> BTreeMap<&'static str, bool> {
    let called: Vec<String> = calls.iter().map(|call| call.tool.clone()).collect();
    let mut checks = BTreeMap::new();
    if !case.expect_tools.is_empty() {
        checks.insert(
            "expected_tools",
            is_subsequence(&case.expect_tools, &called),
        );
    }
    if !case.expect_any_tool.is_empty() {
        checks.insert(
            "expected_any_tool",
            called
                .iter()
                .any(|tool| case.expect_any_tool.contains(tool)),
        );
    }
    if case.expect_no_tools {
        checks.insert("no_tools", called.is_empty());
    }
    if !case.forbid_tools.is_empty() {
        checks.insert(
            "no_forbidden_tools",
            !called.iter().any(|tool| case.forbid_tools.contains(tool)),
        );
    }
    if !calls.is_empty() {
        checks.insert(
            "valid_arguments",
            calls
                .iter()
                .all(|call| call.json_ok && call.schema_errors.is_empty() && call.tool_accepts),
        );
    }
    for (tool, expectations) in &case.expect_args {
        let first = calls.iter().find(|call| &call.tool == tool);
        let ok = first.is_some_and(|call| {
            expectations
                .iter()
                .all(|(key, expected)| arg_matches(&call.arguments, key, expected))
        });
        checks.insert(
            "expected_arguments",
            ok && *checks.get("expected_arguments").unwrap_or(&true),
        );
    }
    for (tool, expectations) in &case.expect_args_any {
        let ok = calls.iter().filter(|call| &call.tool == tool).any(|call| {
            expectations
                .iter()
                .all(|(key, expected)| arg_matches(&call.arguments, key, expected))
        });
        checks.insert(
            "expected_arguments",
            ok && *checks.get("expected_arguments").unwrap_or(&true),
        );
    }
    if let Some(max) = case.max_calls {
        checks.insert("max_calls", calls.len() <= max);
    }
    if !case.answer_any.is_empty() {
        checks.insert(
            "answer_any",
            case.answer_any
                .iter()
                .any(|want| contains_ci(answer, &expand_dates(want))),
        );
    }
    if !case.answer_all.is_empty() {
        checks.insert(
            "answer_all",
            case.answer_all
                .iter()
                .all(|want| contains_ci(answer, &expand_dates(want))),
        );
    }
    if !case.answer_none.is_empty() {
        checks.insert(
            "answer_none",
            !case.answer_none.iter().any(|bad| contains_ci(answer, bad)),
        );
    }
    if case.require_citation {
        checks.insert("citation", cites_source(answer, outputs));
    }
    if let Some(language) = &case.language {
        let turkish = looks_turkish(answer);
        checks.insert(
            "language",
            if language == "tr" { turkish } else { !turkish },
        );
    }
    checks.insert("non_empty_answer", !answer.trim().is_empty());
    checks
}

// ---------------------------------------------------------------------------
// Runner
// ---------------------------------------------------------------------------

struct Args {
    engine: EngineKind,
    model: PathBuf,
    server: Option<PathBuf>,
    cases: PathBuf,
    only: Option<Vec<String>>,
    port: u16,
    repeat: usize,
    routing: bool,
    concurrency: usize,
}

fn parse_args() -> Result<Args> {
    let mut engine = None;
    let mut model = None;
    let mut server = None;
    let mut cases = PathBuf::from("rust/evals/cases.toml");
    let mut only = None;
    let mut port = 8096;
    let mut repeat = 1;
    let mut routing = true;
    let mut concurrency = 1;
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        let mut value = || args.next().context(format!("{flag} needs a value"));
        match flag.as_str() {
            "--engine" => engine = Some(serde_json::from_value(Value::String(value()?))?),
            "--model" => model = Some(PathBuf::from(value()?)),
            "--server" => server = Some(PathBuf::from(value()?)),
            "--cases" => cases = PathBuf::from(value()?),
            "--only" => only = Some(value()?.split(',').map(str::to_string).collect()),
            "--port" => port = value()?.parse()?,
            "--repeat" => repeat = value()?.parse()?,
            "--no-routing" => routing = false,
            "--no-page-reading" => pivon_tools::page_reader::set_enabled(false),
            "--concurrency" => concurrency = value()?.parse::<usize>()?.max(1),
            other => bail!("unknown argument {other}"),
        }
    }
    Ok(Args {
        engine: engine.context("--engine is required")?,
        model: model.context("--model is required")?,
        server,
        cases,
        only,
        port,
        repeat,
        routing,
        concurrency,
    })
}

async fn run_case(
    engine: &InferenceEngine,
    config: &PivonConfig,
    production_tools: &[Arc<dyn Tool>],
    case: &Case,
) -> CaseOutcome {
    let mut dispatcher = ToolDispatcher::new();
    for tool in production_tools {
        let outputs = case
            .tools
            .get(tool.name())
            .map(|fixture| fixture.outputs.clone())
            .or_else(|| case.unlisted_output.clone().map(|output| vec![output]))
            .unwrap_or_default();
        dispatcher.register(Arc::new(CannedTool {
            inner: tool.clone(),
            outputs,
            calls: Mutex::new(0),
            pages: if tool.name() == "search" {
                case.pages.clone()
            } else {
                HashMap::new()
            },
        }));
    }
    let schemas: HashMap<String, Value> = production_tools
        .iter()
        .map(|tool| (tool.name().to_string(), tool.parameters_schema()))
        .collect();

    let mut messages = vec![ChatMessage::system(config.build_grounded_system_prompt())];
    for turn in &case.history {
        messages.push(match turn.role.as_str() {
            "assistant" => ChatMessage::assistant(&turn.content),
            _ => ChatMessage::user(turn.content.clone()),
        });
    }
    messages.push(ChatMessage::user(case.prompt.clone()));
    let raw_arguments: Mutex<HashMap<String, String>> = Mutex::new(HashMap::new());
    let calls: Mutex<Vec<Call>> = Mutex::new(Vec::new());
    let outputs: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let streamed = Mutex::new(String::new());
    let stops: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let repeated_failures: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    let decisions: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    // Router recall: every tool the case expects must be offered.
    let router_missed: Vec<String> = if config.tool_routing {
        let names: Vec<String> = production_tools
            .iter()
            .map(|t| t.name().to_string())
            .collect();
        let route = pivon_core::routing::route_tools(&messages, &names);
        case.expect_tools
            .iter()
            .filter(|tool| !route.allows(tool))
            .cloned()
            .chain(
                (!case.expect_any_tool.is_empty()
                    && !case.expect_any_tool.iter().any(|tool| route.allows(tool)))
                .then(|| case.expect_any_tool.join("|")),
            )
            .collect()
    } else {
        Vec::new()
    };
    let started = Instant::now();
    let result = engine
        .execute_turn(
            pivon_core::engine::TurnRequest::new(&mut messages, &dispatcher),
            pivon_core::engine::TurnHooks::new(
                |_, _, _| async { true },
                |event| {
                    match event {
                        ToolEngineEvent::AssistantToolCalls { calls: envelope } => {
                            let mut raw = raw_arguments.lock().unwrap();
                            let mut recorded = calls.lock().unwrap();
                            for call in envelope {
                                raw.insert(call.id.clone(), call.function.arguments.clone());
                                // Selective N=2 verification may emit CallingTool
                                // before committing AssistantToolCalls; backfill
                                // raw_arguments/json_ok on matching recorded calls.
                                for entry in recorded.iter_mut() {
                                    if entry.call_id == call.id && entry.raw_arguments.is_empty() {
                                        entry.raw_arguments = call.function.arguments.clone();
                                        entry.json_ok =
                                            serde_json::from_str::<Value>(&entry.raw_arguments)
                                                .is_ok_and(|value| value.is_object());
                                    }
                                }
                            }
                        }
                        ToolEngineEvent::CallingTool {
                            call_id,
                            name,
                            arguments,
                        } => {
                            let raw = raw_arguments
                                .lock()
                                .unwrap()
                                .get(call_id)
                                .cloned()
                                .unwrap_or_default();
                            let json_ok = serde_json::from_str::<Value>(&raw)
                                .is_ok_and(|value| value.is_object());
                            let mut errors = Vec::new();
                            if let Some(schema) = schemas.get(name) {
                                schema_errors(schema, arguments, "args", &mut errors);
                            } else {
                                errors.push(format!("unknown tool {name}"));
                            }
                            let tool_accepts =
                                dispatcher.mutation_for_args(name, arguments).is_ok();
                            calls.lock().unwrap().push(Call {
                                call_id: call_id.to_string(),
                                tool: name.to_string(),
                                raw_arguments: raw,
                                arguments: arguments.clone(),
                                json_ok,
                                schema_errors: errors,
                                tool_accepts,
                            });
                        }
                        ToolEngineEvent::ToolResult { output, .. } => {
                            outputs.lock().unwrap().push(output.to_string());
                        }
                        ToolEngineEvent::GenerationStopped { reason } => {
                            stops.lock().unwrap().push(reason.label());
                        }
                        ToolEngineEvent::RepeatedToolFailure { count, .. } => {
                            repeated_failures.lock().unwrap().push(count);
                        }
                        ToolEngineEvent::Decision { code } => {
                            decisions.lock().unwrap().push(code);
                        }
                        ToolEngineEvent::ModelRequest { .. } => {}
                    }
                    Ok(())
                },
            )
            .with_on_chunk(|chunk| match chunk {
                pivon_core::engine::StreamChunkEvent::Content(text) => {
                    streamed.lock().unwrap().push_str(&text);
                }
                pivon_core::engine::StreamChunkEvent::Retract(text) => {
                    let mut streamed = streamed.lock().unwrap();
                    if streamed.ends_with(&text) {
                        let keep = streamed.len() - text.len();
                        streamed.truncate(keep);
                    }
                }
                pivon_core::engine::StreamChunkEvent::Thought(_) => {}
            }),
        )
        .await;
    let retried_to_search = streamed
        .into_inner()
        .unwrap()
        .contains("nothing was searched for it");
    let latency_ms = started.elapsed().as_secs_f64() * 1000.0;
    let calls = calls.into_inner().unwrap();
    let outputs = outputs.into_inner().unwrap();
    let (answer, error) = match result {
        Ok(answer) => (answer, None),
        Err(error) => (String::new(), Some(format!("{error:#}"))),
    };
    let harness_error = error.as_deref().is_some_and(is_transport_error);
    let checks = evaluate(case, &calls, &answer, &outputs);
    CaseOutcome {
        id: case.id.clone(),
        category: case.category.clone(),
        checks,
        calls,
        answer,
        error,
        latency_ms,
        retried_to_search,
        stops: stops.into_inner().unwrap(),
        repeated_failures: repeated_failures.into_inner().unwrap(),
        harness_error,
        decisions: decisions.into_inner().unwrap(),
        router_missed,
    }
}

/// Timeouts and dropped connections say nothing about the model; they are
/// counted apart so a slow machine or a loaded engine doesn't read as a
/// model failure.
fn is_transport_error(error: &str) -> bool {
    let error = error.to_lowercase();
    [
        "timed out",
        "timeout",
        "error sending request",
        "connection closed",
        "connection refused",
        "connection reset",
        "error decoding response body",
    ]
    .iter()
    .any(|needle| error.contains(needle))
}

fn print_outcome(outcome: &CaseOutcome, round: usize, failure_types: &[&str]) {
    let tools: Vec<&str> = outcome
        .calls
        .iter()
        .map(|call| call.tool.as_str())
        .collect();
    let failed: Vec<&str> = outcome
        .checks
        .iter()
        .filter(|(_, ok)| !**ok)
        .map(|(name, _)| *name)
        .collect();
    eprintln!(
        "[{}] {:<34} {:>6.0} ms  tools={:?}{}{}",
        if outcome.passed() { "PASS" } else { "FAIL" },
        format!("{}#{}", outcome.id, round + 1),
        outcome.latency_ms,
        tools,
        if failed.is_empty() {
            String::new()
        } else {
            format!("  failed={failed:?} types={failure_types:?}")
        },
        outcome
            .error
            .as_ref()
            .map(|error| format!("  error={}", error.lines().next().unwrap_or_default()))
            .unwrap_or_default()
    );
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse_args()?;
    let file: CaseFile = toml::from_str(
        &std::fs::read_to_string(&args.cases)
            .with_context(|| format!("read {}", args.cases.display()))?,
    )?;
    let cases: Vec<Case> = file
        .case
        .into_iter()
        .filter(|case| {
            args.only
                .as_ref()
                .is_none_or(|only| only.contains(&case.id))
        })
        .collect();
    if cases.is_empty() {
        bail!("no cases selected");
    }

    let data_dir =
        std::env::temp_dir().join(format!("pivon-eval-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&data_dir)?;
    let model_path = args.model.canonicalize().context("model path")?;
    let mut config = PivonConfig::default();
    config.engine.kind = args.engine;
    config.model_path = model_path.parent().context("model parent")?.to_path_buf();
    config.model_file = model_path
        .file_name()
        .context("model name")?
        .to_string_lossy()
        .into_owned();
    if let Some(server) = &args.server {
        config.server_path = server.canonicalize().context("server path")?;
    }
    config.server_port = args.port;
    config.context_length = 16384;
    config.gpu_layers = 99;
    config.data_dir = data_dir.clone();
    config.tool_routing = args.routing;
    if args.concurrency > 1 {
        config.engine.parallel_slots = Some(args.concurrency as u32);
    }

    // Production tool schemas, from the same runtime owner the app uses.
    let store = MetadataStore::open(&data_dir.join("db").join("eval.db"))?;
    let runtime = RuntimeServices::new(
        &config,
        store,
        RuntimePolicy {
            trust_weight: config.trust_weight,
        },
    )?;
    let production_tools = runtime.native_tools();

    eprintln!(
        "eval: {} with {} ({} cases x {}, {} tools, {} at a time)",
        args.engine,
        config.model_file,
        cases.len(),
        args.repeat,
        production_tools.len(),
        args.concurrency
    );
    let engine = InferenceEngine::load(&config)
        .await
        .context("engine failed to start")?;

    // Round-major order, as before; with concurrency the runs overlap and
    // finish out of order, so results are put back in this order.
    let jobs: Vec<(usize, usize, &Case)> = (0..args.repeat)
        .flat_map(|round| cases.iter().map(move |case| (round, case)))
        .enumerate()
        .map(|(index, (round, case))| (index, round, case))
        .collect();
    let run_started = Instant::now();
    let mut finished: Vec<(usize, CaseOutcome, Vec<&'static str>)> =
        futures_util::stream::iter(jobs)
            .map(|(index, round, case)| {
                let engine = &engine;
                let config = &config;
                let production_tools = &production_tools;
                async move {
                    let outcome = run_case(engine, config, production_tools, case).await;
                    let failure_types = outcome.failure_types(case);
                    print_outcome(&outcome, round, &failure_types);
                    (index, outcome, failure_types)
                }
            })
            .buffer_unordered(args.concurrency)
            .collect()
            .await;
    finished.sort_by_key(|(index, _, _)| *index);
    let wall_time_s = run_started.elapsed().as_secs_f64();
    let outcomes: Vec<(CaseOutcome, Vec<&'static str>)> = finished
        .into_iter()
        .map(|(_, outcome, types)| (outcome, types))
        .collect();
    let _ = ProcessRegistry::global().unload_server().await;
    let _ = std::fs::remove_dir_all(&data_dir);

    // Aggregate
    let types_of: HashMap<usize, Vec<&'static str>> = outcomes
        .iter()
        .enumerate()
        .map(|(index, (_, types))| (index, types.clone()))
        .collect();
    let outcomes: Vec<CaseOutcome> = outcomes.into_iter().map(|(outcome, _)| outcome).collect();
    let total = outcomes.len() as f64;
    let passed = outcomes.iter().filter(|outcome| outcome.passed()).count() as f64;
    let mut per_check: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    let mut per_category: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for outcome in &outcomes {
        for (name, ok) in &outcome.checks {
            let entry = per_check.entry(name).or_default();
            entry.1 += 1;
            if *ok {
                entry.0 += 1;
            }
        }
        let entry = per_category.entry(outcome.category.clone()).or_default();
        entry.1 += 1;
        if outcome.passed() {
            entry.0 += 1;
        }
    }
    let all_calls: Vec<&Call> = outcomes.iter().flat_map(|outcome| &outcome.calls).collect();
    let valid_calls = all_calls
        .iter()
        .filter(|call| call.json_ok && call.schema_errors.is_empty() && call.tool_accepts)
        .count();
    let rate = |(ok, n): (usize, usize)| json!({"passed": ok, "total": n, "rate": if n == 0 { 0.0 } else { ok as f64 / n as f64 }});

    // Failure types: how many failed runs had each type.
    let mut per_type: BTreeMap<&str, usize> = FAILURE_TYPES.iter().map(|name| (*name, 0)).collect();
    for types in types_of.values() {
        for name in types {
            *per_type.entry(name).or_default() += 1;
        }
    }
    // pass^k: a case counts only when every repeat passed.
    let mut per_case: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for outcome in &outcomes {
        let entry = per_case.entry(outcome.id.as_str()).or_default();
        entry.1 += 1;
        if outcome.passed() {
            entry.0 += 1;
        }
    }
    let all_repeats_passed = per_case.values().filter(|(ok, n)| ok == n).count();
    // Early stops in every run, passed or not: a passing run that looped
    // still cost the time.
    let mut stop_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for outcome in &outcomes {
        for stop in &outcome.stops {
            *stop_counts.entry(stop).or_default() += 1;
        }
    }

    eprintln!(
        "\npassed {}/{} ({:.0}%)",
        passed,
        total,
        100.0 * passed / total
    );
    for (name, counts) in &per_check {
        eprintln!("  {:<20} {}/{}", name, counts.0, counts.1);
    }
    eprintln!("  valid tool calls     {}/{}", valid_calls, all_calls.len());
    eprintln!(
        "pass^{}: {}/{} cases passed every run",
        args.repeat,
        all_repeats_passed,
        per_case.len()
    );
    eprintln!("failure types (failed runs can have several):");
    for name in FAILURE_TYPES {
        eprintln!("  {:<20} {}", name, per_type[name]);
    }
    eprintln!("generation stops (all runs): {stop_counts:?}");
    eprintln!(
        "wall time {:.1} min at {} at a time",
        wall_time_s / 60.0,
        args.concurrency
    );
    use pivon_core::loop_guard::{FAILURES_BEFORE_ANSWER, FAILURES_BEFORE_NOTE};
    let reached = |threshold: usize| {
        outcomes
            .iter()
            .filter(|outcome| outcome.repeated_failures.contains(&threshold))
            .count()
    };
    // Runs with two identical failures (no note yet), with the note, and
    // runs the harness stopped at the fifth.
    let repeated_twice = reached(2);
    let noted = reached(FAILURES_BEFORE_NOTE);
    let failed_after_note = outcomes
        .iter()
        .filter(|outcome| {
            outcome
                .repeated_failures
                .iter()
                .any(|count| *count > FAILURES_BEFORE_NOTE)
        })
        .count();
    let gave_up = reached(FAILURES_BEFORE_ANSWER);
    eprintln!(
        "repeated failures: {repeated_twice} runs failed twice the same way, {noted} got the note, {failed_after_note} failed the same way after it, {gave_up} were stopped"
    );
    let routed: Vec<&CaseOutcome> = outcomes
        .iter()
        .filter(|o| !o.decisions.is_empty() || !o.router_missed.is_empty())
        .collect();
    let recalled = routed.iter().filter(|o| o.router_missed.is_empty()).count();
    eprintln!(
        "router recall: {recalled}/{} runs offered every expected tool",
        routed.len()
    );

    let median_latency = {
        let mut latencies: Vec<f64> = outcomes.iter().map(|outcome| outcome.latency_ms).collect();
        latencies.sort_by(|a, b| a.total_cmp(b));
        latencies[latencies.len() / 2]
    };
    let report = json!({
        "engine": args.engine,
        "model": config.model_file,
        "cases_file": args.cases,
        "repeat": args.repeat,
        "concurrency": args.concurrency,
        "router_recall": {
            "runs": outcomes.iter().filter(|o| !o.decisions.is_empty()).count(),
            "missed": outcomes.iter().filter(|o| !o.router_missed.is_empty()).count(),
        },
        "page_reading": pivon_tools::page_reader::enabled(),
        "wall_time_s": wall_time_s,
        "summary": {
            "task_success": rate((passed as usize, total as usize)),
            "pass_all_repeats": rate((all_repeats_passed, per_case.len())),
            "failure_types": per_type,
            "generation_stops": stop_counts,
            "repeated_failure_notes": json!({
                "runs_repeated_twice": repeated_twice,
                "runs_noted": noted,
                "runs_failing_after_note": failed_after_note,
                "runs_stopped": gave_up,
            }),
            "valid_tool_calls": rate((valid_calls, all_calls.len())),
            "checks": per_check.iter().map(|(name, counts)| (name.to_string(), rate(*counts))).collect::<Map<_, _>>(),
            "categories": per_category.iter().map(|(name, counts)| (name.clone(), rate(*counts))).collect::<Map<_, _>>(),
            "median_latency_ms": median_latency,
        },
        "cases": outcomes.iter().enumerate().map(|(index, outcome)| json!({
            "id": outcome.id,
            "failure_types": types_of[&index],
            "category": outcome.category,
            "passed": outcome.passed(),
            "checks": outcome.checks,
            "latency_ms": outcome.latency_ms,
            "retried_to_search": outcome.retried_to_search,
            "generation_stops": outcome.stops,
            "repeated_failures": outcome.repeated_failures,
            "decisions": outcome.decisions,
            "router_missed": outcome.router_missed,
            "error": outcome.error,
            "harness_error": outcome.harness_error,
            "answer": outcome.answer,
            "calls": outcome.calls.iter().map(|call| json!({
                "tool": call.tool,
                "arguments": call.arguments,
                "raw_arguments": call.raw_arguments,
                "json_ok": call.json_ok,
                "schema_errors": call.schema_errors,
                "tool_accepts": call.tool_accepts,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
