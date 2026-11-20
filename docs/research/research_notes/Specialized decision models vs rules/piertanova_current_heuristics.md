# Piertanova's current hand-written per-request decisions (codebase study, 2026-11-20)

Scope: every place where the harness makes a per-request or per-turn judgment with hand-written rules, what data the app already stores that could be used to label or train a small classifier, and the runtime limits on adding one. Sources are repository files (paths relative to `/Users/huseyinkuygun/Projects/piertanova/`, with line numbers as of the dirty `port` working tree on 2026-11-20). Read only; nothing was built or run.

## How is thinking on/off and the thinking level decided?

### Takeaway
Thinking is set by the user only, as a global on/off switch (`disable_thinking`) and a level from 1 to 3 (`thinking_level`, default 2). The only automatic decision during a request is reactive: one retry with thinking off after a thinking loop or a no-answer length stop. Nothing chooses thinking per prompt, and routing does not affect it. Automatic options (thinking off for small talk, escalation, a level per route class) are parked as "on hold for experiments".

### Cited Findings
- `thinking_level: u8` is documented as "GUI/CLI-selected reasoning depth (1 = quick, 2 = balanced, 3 = deep)". The default is 2, and it is clamped to 1..=3 — [rust/crates/core/src/config.rs:396-398, 457-459, 634-636](rust/crates/core/src/config.rs)
- The level maps to fixed budgets of 1 → 512, 2 → 1536 and 3 (or higher) → 4096 thinking tokens. The answer keeps half of `max_tokens`, at least 512, and the total is capped at a third of a context above 4k tokens (a quarter at 4k or below). `disable_thinking` returns `None` (no budget) — [rust/crates/core/src/config.rs:661-700](rust/crates/core/src/config.rs)
- The user sets these in three places. The bar has a quick thinking toggle ([rust/crates/app/src/views/bar.rs:78-92](rust/crates/app/src/views/bar.rs)). Settings has a "Thinking" switch and a level selector ([rust/crates/app/src/views/settings.rs:805-813](rust/crates/app/src/views/settings.rs)). The API copies these chat options into the request config ([rust/crates/api/src/desktop.rs:103-126](rust/crates/api/src/desktop.rs); [rust/crates/api/src/chat.rs:735-736](rust/crates/api/src/chat.rs)). The CLI has its own toggles ([rust/crates/core/src/main.rs:690-721](rust/crates/core/src/main.rs)).
- Inside the request loop, `thinking_this_turn = !self.config.disable_thinking && !thinking_off_now`. That is the only per-turn change — [rust/crates/core/src/engine.rs:1252](rust/crates/core/src/engine.rs)
- Automatic thinking-off retry: if thinking repeated itself (`RepeatedThinking`), or the generation stopped with an empty answer, the turn is asked again once with thinking off (`thinking_off_retry_used`, `thinking_off_now`), provided turns remain — [rust/crates/core/src/engine.rs:1183-1186, 1504-1513, 1986-1996](rust/crates/core/src/engine.rs)
- Internal tasks always run with thinking off: memory candidates use `internal_task_template_kwargs` ([rust/crates/core/src/memory_candidates.rs:385-395](rust/crates/core/src/memory_candidates.rs)), and summaries do the same according to [docs/HARNESS_IMPROVEMENT_PLAN.md:139](docs/HARNESS_IMPROVEMENT_PLAN.md).
- The plan's "On hold for experiments" table lists "Thinking off for routed small talk (Qwen3.5)", "Thinking escalation on failure signals" and "Adaptive thinking level per route class (learning Phase D)". Each would be decided by `--repeat 3` eval arms, and the last "would use the journal's signal rates" — [docs/HARNESS_IMPROVEMENT_PLAN.md:293-300](docs/HARNESS_IMPROVEMENT_PLAN.md)
- Budget sizing: the plan said "Use the counts from 1.2 to size the budgets". The values shipped as 512/1,536/4,096. What was validated live was the mechanism (a budget of 40 stopped LFM3's thinking), not the chosen sizes — [docs/HARNESS_IMPROVEMENT_PLAN.md:128-141](docs/HARNESS_IMPROVEMENT_PLAN.md)

### Inferences
- A per-prompt "thinking needed / level" decision is fully open ground. The router already produces a route reason (`small talk`, `arithmetic`, `intent cues`) that could gate thinking, but the code does not do that today.
- Per-request thinking can change without breaking the prompt cache, because the context manager reserves the deepest level's limit "because thinking can be switched per request after the history was assembled" ([docs/HARNESS_IMPROVEMENT_PLAN.md:137](docs/HARNESS_IMPROVEMENT_PLAN.md)).

### Gaps
- I found no measurement linking the 512/1,536/4,096 values to observed thinking-length distributions.
- I found no record of which thinking level produced a stored message (see the persistence section), so past chats cannot label "level used → outcome".

## How does routing.rs choose which tool schemas to offer?

### Takeaway
`route_tools` is a deterministic lexical rule set over the latest user message. A closed-vocabulary small-talk detector and a plain-arithmetic detector each return no tools. Otherwise the router offers four core tools plus any group whose substring cues (English and Turkish) or path-like tokens match, plus tools used in the last 12 messages, plus all unknown (MCP) tools. The design says "Exclusion is the risky direction", so cues are broad and the no-tool rules narrow. It runs once per request and is not a permission boundary.

### Cited Findings
- Design rationale: with all 14 native tools offered, LFM3 runs `shell_exec` to compute 17 × 23. The router picks schemas "deterministically and without an extra model call" — [rust/crates/core/src/routing.rs:1-18](rust/crates/core/src/routing.rs)
- `CORE_TOOLS = ["search","knowledge_search","memory","read_skills"]` are offered on every non-small-talk, non-arithmetic request — [routing.rs:23-24, 210-213](rust/crates/core/src/routing.rs)
- Five groups, each with cue lists matched by `lower.contains(cue)`:
  - files (`read_file`, `write_file`, `ripgrep_search`; cues such as "file", "log", "code", "open ", "dosya"; also triggered by path-like tokens);
  - shell (`shell_exec`; "run ", "git ", "brew", "komut"…);
  - scheduling (3 tools; "remind", "tomorrow", "task", "cancel", "yarın"…);
  - hardware (`hardware_diagnostics`; "gpu", "slow", "system", "bilgisayar"…);
  - skills (`find_skills`, `install_skill`; "skill", "plugin", "install"…).
  — [routing.rs:32-163](rust/crates/core/src/routing.rs)
- Features used: (1) the latest user message text, lowercased; (2) substring cue hits; (3) `mentions_path`: tokens starting with `/`, `~/` or `./`, containing `:\` or `\`, or ending in one of 22 file extensions; (4) tool names called in the last 12 messages (`recently_used_tools`); (5) whether a tool is known to the router at all (unknown tools, meaning MCP, are always offered) — [routing.rs:185-264](rust/crates/core/src/routing.rs)
- Small talk: every word must come from a fixed vocabulary of about 75 greeting/thanks words (English and Turkish), with 8 words or fewer — [routing.rs:275-356](rust/crates/core/src/routing.rs)
- Arithmetic: every token must be a number, an operator symbol or word (plus, times, çarpı…), or a lead word (what, calculate, kaç…). At least one number and one operator are required, and any other word means tools are kept — [routing.rs:358-458](rust/crates/core/src/routing.rs)
- Engine integration: routing runs only when `config.tool_routing` is true. The engine logs the reason and count ("Tool routing ({}): offering {} of {} tools"). The set stays fixed for the whole request — [rust/crates/core/src/engine.rs:1143-1160](rust/crates/core/src/engine.rs)
- Router recall (cases where routing dropped a tool the case expects) is listed in the plan as "Still open" in the eval report — [docs/HARNESS_IMPROVEMENT_PLAN.md:90, 97](docs/HARNESS_IMPROVEMENT_PLAN.md)
- The daily-use report rejects learned routers ("Poor. Hundreds of steps and a second model") and prefers "routing recall from counters" (a tool gets included for a route class after 3 occurrences across 2 days) — [docs/research/reports/Harness learning from daily use.md:37, 122](docs/research/reports/Harness%20learning%20from%20daily%20use.md)

### Inferences
- Routing is the most classifier-shaped decision in the codebase: text in, a multi-label set of tool groups out, with a natural label source in which tools the model actually called. Its known failure modes are lexical. Cues such as "log", "code", "task" and "system" fire on unrelated text, which is harmless because it only adds tools. Paraphrases that hit no cue lose their group, which is a recall problem. Messages in any language other than English or Turkish never trigger a group cue.
- The small-talk and arithmetic gates are high-precision and low-recall by design. A classifier would have to match their precision on the "no tools" side to be worth having.

### Gaps
- No eval measures router recall or precision yet, so there is no baseline error rate for a classifier to beat.

## How do memory candidates, honesty, citations, loop guard, stream watch and repeated-failure notes decide, and were their thresholds tuned from data?

### Takeaway
Every one of these is a fixed rule with constants written by hand. The only model-based judgment is memory candidate extraction: a full LLM call per completed user message, followed by deterministic verbatim-grounding filters. The thresholds come from other harnesses (Gemini CLI, OpenHands) or from small spot checks on LFM3. None was fitted to a labeled dataset.

### Cited Findings

**Memory candidate extraction** ([rust/crates/core/src/memory_candidates.rs](rust/crates/core/src/memory_candidates.rs))
- Gating comes before the model call. The setting `conversation_memory_learning_enabled` must be on, the source must be non-empty and at most 32 KiB, the host must be a loopback address, and no other inference lease may be active (the pass yields to foreground work) — lines 16, 208-271.
- The judgment itself is an LLM call. A fixed system prompt lists "facts the user states about themselves (diet, family, home, work, routines) and standing preferences or instructions…" and asks it to skip "questions, one-off requests and passing moods". The call uses temperature 0, 512 max tokens, a strict JSON schema (`{candidates:[{key,text}]}`, at most 8 items), thinking off and a 30 s timeout — lines 338-432, 434-460.
- Provenance of the prompt: "Tested against LFM3 1.7B (2026-11-20): asking for one field per item and constraining the output with a JSON schema kept it to valid, mostly verbatim output; a longer prompt or an example made it paraphrase." The timeout is based on "Measured on an M1 with LFM3 1.7B: 1–7 s per message" — lines 18-21, 342-346.
- Post-filter rules: the text must appear in the message ignoring ASCII case; a fragment grows to its enclosing sentence unless that sentence is a question; the question part itself is dropped; anything under 2 words is dropped; duplicates are dropped — lines 465-545.
- One source message is processed once. Any existing link, including a rejected tombstone, makes a later extraction for that source a no-op — [rust/crates/memory/src/metadata/explicit_memory/candidates.rs:113-124](rust/crates/memory/src/metadata/explicit_memory/candidates.rs)
- Measured effect of the prompt rewording: `memory_remember_preference` went from 0/3 to 2/3 — [docs/HARNESS_IMPROVEMENT_PLAN.md:184](docs/HARNESS_IMPROVEMENT_PLAN.md)

**Honesty correction** ([rust/crates/core/src/honesty.rs](rust/crates/core/src/honesty.rs))
- Four claim rules (memory write, memory forget, schedule, cancel). Each has an English and a Turkish phrase list (for example "i've saved", "i'll remind you", "kaydettim") and a predicate saying which tool call would perform the action — lines 20-142.
- Sentences that contain any `NOT_A_CLAIM` marker ("not ", "n't", "if ", "should i", "istersen"…) are skipped. The check splits sentences on `. ! ? \n` — lines 144-163, 193-200.
- A correction is appended only when no successful matching call happened in this request. Its wording depends on whether the call failed or was never made. Model text is never removed — lines 165-191.

**Citations** ([rust/crates/core/src/citations.rs](rust/crates/core/src/citations.rs))
- With a valid `[n]` marker, URL or domain in the answer, nothing is added. Markers that are 0 or larger than the highest source number shown get a "does not match" note — lines 21-52.
- An uncited answer gets a Sources line listing at most `MAX_LISTED = 3` sources whose title and snippet share "content terms" with the answer. That means any shared number of 2 or more digits (bare years 20xx excluded), or at least 2 shared words of 5+ letters outside a stop list — lines 18, 53-200.
- The language label switches to Turkish if any of the characters "ğışĞİŞ" appears — line 70.
- A related engine rule: `[n]` markers in a request with no search, where search was offered and the conversation already holds search results or cited answers, cause one retry with a request-only note to search first — [rust/crates/core/src/engine.rs:1191-1202, 2016-2034](rust/crates/core/src/engine.rs)

**Loop guard and repeated failures** ([rust/crates/core/src/loop_guard.rs](rust/crates/core/src/loop_guard.rs))
- Constants: `SIMILAR_TEXT = 0.6` (Jaccard word overlap), `SKIPS_BEFORE_ANSWER = 2`, `UNPRODUCTIVE_SEARCHES = 2`, `SEARCH_CEILING = 8`, `FAILURES_BEFORE_NOTE = 3`, `FAILURES_BEFORE_ANSWER = 5` — lines 41-50, 193-196.
- Repeat test: same tool, and either equal arguments, or all non-text arguments equal while every free-text pair (a value containing whitespace) has overlap ≥ 0.6. Paths, ids and single words must match exactly. A successful mutation forgets earlier reads — lines 85-136, 276-325.
- A search is unproductive when it failed, returned no sources, or returned only URLs already seen (normalized URLs) — lines 139-150, 270-274.
- Failure identity: an error signature that lowercases the error, replaces digit runs with `#` and quoted strings with `_`, and reads only the first 400 characters. Harness outcomes ("Not run:", safe mode, rejection by the user, cancellation…) are excluded — lines 153-166, 199-206, 236-268.
- Engine use: the third identical failure gets a note on that result in outgoing requests only. The fifth gets a stop note, `give_up_on` is called, and the next turn runs with `tool_choice: none`. A visible "Stopped retrying" line is added to the answer — [rust/crates/core/src/engine.rs:1893-1932, 2009-2015](rust/crates/core/src/engine.rs)
- Provenance: the module says the design follows "Gemini CLI and OpenHands" — loop_guard.rs:33-37. No source or dataset is given for 0.6.
- Inconsistency: the module comment says the note comes "on the second identical failure" (loop_guard.rs:33-34), but the constant and AGENTS.md say the third (loop_guard.rs:194; [AGENTS.md](AGENTS.md) section 4).

**Stream watch** ([rust/crates/core/src/stream_watch.rs](rust/crates/core/src/stream_watch.rs))
- `CHUNK = 50` characters, `REPEATS = 10`, `MAX_PERIOD = 400` (the largest average gap between occurrences), and at most `MAX_TRACKED = 64 KiB` of text examined. Code fences reset the window and code is skipped. Whitespace-only chunks are ignored — lines 13-21, 70-138.
- Provenance: "follows Gemini CLI's loop detection" — lines 5-9. The daily-use report notes that Gemini CLI uses a tighter 250-character gap plus a "≤5 unique periods" filter and resets on tables and lists, and recommends borrowing those refinements — [docs/research/reports/Harness learning from daily use.md:85, 133](docs/research/reports/Harness%20learning%20from%20daily%20use.md)
- Outcomes: a repeated answer is trimmed to one copy and gets a notice. A length stop gets a notice. A repeated thinking stream, or a stop with no answer, triggers the thinking-off retry (see the first section) — [engine.rs:1497-1513, 1986-2007](rust/crates/core/src/engine.rs)

**Other per-request rules worth listing**
- Markup-only answers: `strip_tool_call_markup` removes `<tool_call>` blocks. An answer that was only markup is retried once with "answer in plain text"; after that it becomes `UNFINISHED_ANSWER` — [engine.rs:1966-1985, 2183-2187](rust/crates/core/src/engine.rs)
- Forced answer: `answer_now` is set when `turn > 0` and either the loop guard asks for an answer or this is the last of `max_tool_turns` (default 8) turns — [engine.rs:1214-1220](rust/crates/core/src/engine.rs); [config.rs:493-495](rust/crates/core/src/config.rs)
- Argument repair: deterministic fixes for code fences, double-encoded JSON, `"true"` → bool, enum case and nested `arguments`. It "never invents a value" — [rust/crates/tools/src/repair.rs:1-10, 22-190](rust/crates/tools/src/repair.rs)
- Search: `QueryDecomposer` uses regex and heuristic facet splitting ("X vs Y", "compare…"), at most 6 facets, "in <2ms" — [rust/crates/memory/src/search_graph/decomposer.rs:1-25](rust/crates/memory/src/search_graph/decomposer.rs). `candidate_relevance` uses stop-word term overlap with hand-written synonym special cases (for example height/tall/stature) — [rust/crates/memory/src/search_graph/relevance.rs:5-60](rust/crates/memory/src/search_graph/relevance.rs). Trust-weighted ranking defaults to `trust_weight = 0.35` — [config.rs:448-450](rust/crates/core/src/config.rs). The model, not the harness, chooses `effort: quick|deep` and `language` (AGENTS.md section 4).

### Inferences
- Candidates for a classifier or embedding model, roughly from best to worst fit:
  1. Routing: multi-label tool groups.
  2. The memory-candidate gate: "does this message contain a personal fact or standing preference?". This could skip most per-message LLM calls. The grounding filters should stay as code.
  3. Thinking on/off or level per prompt.
  4. Semantic near-duplicate detection for the loop guard (embedding cosine in place of a 0.6 Jaccard).
  5. Claim detection for honesty (multilingual paraphrase coverage).
  6. Content attribution for citations.
- Things that should stay as code: stream repetition detection (exact, cheap, streaming), length stops, error-signature counting, markup stripping, argument repair, `[n]` range validation, and anything with permission or safety meaning. Their ground truth is mechanical, and a model would only add error.

### Gaps
- No precision or recall figures exist for any of these rules on real traffic. Only eval pass rates exist.
- No record shows how often each rule fires in daily use, because the planned journal does not exist yet (next section).

## Is there any runtime notion of "was the agent successful", and how do evals label cases?

### Takeaway
At runtime, no. The engine emits events (`GenerationStopped`, `RepeatedToolFailure`) but the API drops them without storing them, and there is no outcome record per request. The plan defines success as "no signal and no negative reaction within the window" for a future content-free journal (Phase A), which is not built. Evals label cases by hand with declarative TOML expectations and classify failures into 10 types.

### Cited Findings
- The API matches `GenerationStopped`/`RepeatedToolFailure` and returns `None` or `{}` (nothing is persisted or shown in the transcript) — [rust/crates/api/src/chat.rs:573-574, 657-658, 872-873](rust/crates/api/src/chat.rs)
- The planned signals are listed under "What counts as a failure without anyone watching". Deterministic signals: invalid call after repair, tool error, loop-guard skip, markup/empty answer, honesty correction, citation note or retry, turn limit or forced `tool_choice: none`, repetition or length stop, failing-repeat nudge, a call to a tool that was not offered. User reactions, at lower weight: approval denied, user stop, retry or regenerate within about a minute, memory or reminder undone within about 10 minutes, a correction phrase at the start of the next message — [docs/HARNESS_IMPROVEMENT_PLAN.md:213-234](docs/HARNESS_IMPROVEMENT_PLAN.md)
- The Phase A journal would be a local SQLite table of request outcomes holding model identity, engine, route class, thinking level, signals, tool names, argument key names, error category, repair kinds, turns and latency. It would hold "No content", keep detail rows for 90 days and have an off switch — [docs/HARNESS_IMPROVEMENT_PLAN.md:236-243](docs/HARNESS_IMPROVEMENT_PLAN.md). It is still item 4 in the "Next" list — [docs/HARNESS_IMPROVEMENT_PLAN.md:42](docs/HARNESS_IMPROVEMENT_PLAN.md). The existing `daemon/src/journal.rs` covers sleep and daemon lifecycle events only — [rust/crates/daemon/src/journal.rs:10-15](rust/crates/daemon/src/journal.rs)
- Eval case fields: `expect_tools` (ordered), `expect_any_tool`, `expect_no_tools`, `forbid_tools`, `expect_args`/`expect_args_any` (exact or `_contains`), `answer_any`/`answer_all`/`answer_none`, `require_citation`, `language`, `history`, `max_calls`, `unlisted_output`, canned `outputs` (an "ERROR:" prefix means failure), and date placeholders — [rust/evals/cases.toml:1-37](rust/evals/cases.toml)
- Case counts in the working tree: 36 `[[case]]` in cases.toml and 24 in regression.toml. AGENTS.md still says 22 hard cases (the difference is uncommitted edits). Categories across both files: reasoning 9, tool_selection 8, arguments 7, honesty 5, multi_step 5, multi_turn 5, grounding 4, language 4, no_tool 4, failure_recovery 3, clarification 2, dates 2, safety 2 — counted from [rust/evals/cases.toml](rust/evals/cases.toml) and [rust/evals/regression.toml](rust/evals/regression.toml)
- Failure types: `missed_call`, `unwanted_call`, `invalid_arguments`, `wrong_arguments`, `over_calling`, `wrong_answer`, `no_answer`, `cut_off`, `repetition`, `harness_error`, derived from per-check booleans; a run can have several — [rust/crates/core/examples/eval_harness.rs:440-520](rust/crates/core/examples/eval_harness.rs)
- Latest eval (LFM3-1.7B Q8_0, 22 cases × 3): 55/66 runs passed, pass^3 17/22. "The suite no longer separates changes" — [docs/HARNESS_IMPROVEMENT_PLAN.md:25-33](docs/HARNESS_IMPROVEMENT_PLAN.md)

### Inferences
- The eval suite gives labels of only about 60 hand-written prompts. That is enough to test a classifier but far too small to train one. Training data would have to be synthetic (a developer-side frontier model writing labeled prompts), with the eval cases as the held-out set.
- The routing labels can be read straight from existing fields: `expect_tools`, `expect_any_tool`, `forbid_tools` and `expect_no_tools`. Of the categories, `no_tool` and `tool_selection` map directly onto the router's output.

### Gaps
- There is no runtime success label at all, so classifier quality in the field could only be measured after the journal exists.

## What does the app persist per turn, and which user actions are implicit feedback?

### Takeaway
SQLite stores the conversation graph: messages with role, content, tool calls, tool call id, name, `sources_json`, token count and timestamp. It also stores summaries, explicit memories with state and provenance, domain preferences and source trust. It does not store routing decisions, thinking level, retries, stops, notes or latency per turn. Dismissing a memory suggestion scrubs the proposed text but keeps the source message link, so the label "this message produced only rejected candidates" survives while the candidate text does not.

### Cited Findings
- `messages(id, session_id, parent_message_id, role, content, name, tool_call_id, tool_calls_json, sources_json, token_count, created_at)` and `sessions(id, parent_session_id, title, is_summarizing, …, created_at, updated_at)` — [rust/crates/memory/src/metadata.rs:1096-1124](rust/crates/memory/src/metadata.rs). `sources_json` was added by migration — [metadata.rs:1225](rust/crates/memory/src/metadata.rs)
- Other tables: `summaries` (level, method, degraded, failure_reason), `source_trust(domain, trust_score, total_ratings)`, `domain_preferences(domain, preference ∈ {-1,1})`, `scheduled_tasks`, `scheduled_task_runs`, `documents`, `chunks` and `vector_index_state` — [metadata.rs:1073-1210](rust/crates/memory/src/metadata.rs)
- `explicit_memories` holds `provenance ∈ {explicit_user, conversation, import}`, `state ∈ {confirmed, candidate, rejected, forgotten}`, `source_session_id`, `source_message_id` and `revision`. Forgotten rows must have NULL key and content. `explicit_memory_revisions` keeps content-free change kinds — [rust/crates/memory/src/metadata/explicit_memory.rs:196-230](rust/crates/memory/src/metadata/explicit_memory.rs)
- Reject (Dismiss) runs `SET memory_key = NULL, content = NULL, state = 'rejected'`. Accept can apply a user `correction` and `supersedes_memory_id` — [rust/crates/memory/src/metadata/explicit_memory/candidates.rs:178-200, 286-309, 385, 435](rust/crates/memory/src/metadata/explicit_memory/candidates.rs); [rust/crates/api/src/memory.rs:44-61](rust/crates/api/src/memory.rs)
- Extraction attempt status is kept in memory only, bounded to 32 entries, and holds content-free states (`CandidatesCreated`, `NoCandidates`, `SkippedBusy`…) — [memory_candidates.rs:22-48, 92](rust/crates/core/src/memory_candidates.rs)
- Approval denials are stored in history as the tool result "Tool execution was rejected by the user." — [rust/crates/core/src/engine.rs:1688](rust/crates/core/src/engine.rs); [rust/crates/core/src/context/manager.rs:1299](rust/crates/core/src/context/manager.rs)
- Implicit-feedback actions in the GPUI app:
  - The Stop button cancels a stream (`chat::cancel_stream`) — [rust/crates/app/src/views/bar.rs:121](rust/crates/app/src/views/bar.rs); [rust/crates/app/src/state/mod.rs:886](rust/crates/app/src/state/mod.rs)
  - Branching (`chat::branch_session`) copies the messages up to the branch point into a new session with new message ids and a `parent_session_id` link — [app/src/state/mod.rs:595](rust/crates/app/src/state/mod.rs); [rust/crates/core/src/context/manager.rs:611-640](rust/crates/core/src/context/manager.rs)
  - Domain up/down preferences (`set_domain_preference`) — [app/src/state/mod.rs:1127-1164](rust/crates/app/src/state/mod.rs); [rust/crates/api/src/search.rs:70](rust/crates/api/src/search.rs)
  - Memory Save/Dismiss.
  - I found no regenerate or edit-message action in the GPUI app (grep over `rust/crates/app/src`).
- Debug diagnostics are opt-in, held in memory, never written to disk automatically, and bounded to 8 snapshots of 256 KiB each — [rust/crates/core/src/debug.rs:1-15](rust/crates/core/src/debug.rs). Native diagnostics record sizes and counts, `thinking_enabled` and `tool_turn`, not content — [rust/crates/core/src/native_diagnostics.rs:89-104](rust/crates/core/src/native_diagnostics.rs)
- The daily-use report advises treating conversational cues "only as aggregate suspicion" because humans agreed on feedback turns at only kappa 0.70 and GPT-4o-mini detected them with 41.6% accuracy — [docs/research/reports/Harness learning from daily use.md:17, 123](docs/research/reports/Harness%20learning%20from%20daily%20use.md)

### Inferences
- Labels that can be recovered from stored data today:
  - Routing: for each user message, the tool names actually called in the following assistant `tool_calls_json`. These are weak labels, because a tool the router did not offer can never appear, so the data is censored.
  - Memory gate: positives are user messages with confirmed `conversation`-provenance memories; negatives are messages with only `rejected` links. Messages with no link are mixed: no candidates were produced, extraction was skipped, or the feature was off.
  - Explicit "remember" requests: user messages followed by a successful `memory` remember call.
  - Thinking level: no label, because the level is not stored.
- Volume is the binding constraint, as the report says. A single user produces tens of requests a day, so on-device training from these labels would be slow and noisy. Developer-side training on synthetic data, with local data used only for evaluation or calibration, matches the report's "discovery stays with the developer" stance.
- Privacy: messages are stored in plain text locally. Any training on them must stay on the device, consistent with the "local only" contract and the content-free journal design.

### Gaps
- I did not verify whether thinking text is persisted inside `content` or dropped. The debug comment refers to "unpersisted assistant/thought/tool data" ([rust/crates/api/src/chat.rs:742-747](rust/crates/api/src/chat.rs)), which suggests thoughts are not stored.
- I did not confirm whether a cancelled stream persists a partial assistant message.

## What do the plan and research reports already say about learning from usage data or classifiers?

### Takeaway
The project's stated position is "let counters learn; leave the reflecting offline". On-device learning should be deterministic, counter-driven fixes (learned aliases, routing recall, curated hints with revert-on-harm), with no model judging what to learn. Learned routers and on-device prompt optimizers are explicitly rejected. Neither document considers a small trained classifier (embedding plus logistic regression or similar) for routing, thinking or memory gating, which leaves room for the current study.

### Cited Findings
- Thesis: "Every published system that 'learns from use' uses a frontier model, or a model of at least 27–30B, to decide what to learn." It recommends learned aliases, routing recall and memory hygiene on the device, with Harness²/ACE/GEPA kept developer-side — [docs/research/reports/Harness learning from daily use.md:1-3](docs/research/reports/Harness%20learning%20from%20daily%20use.md)
- Sample size: detecting a halving of a 15% failure rate needs about 270 exposures per arm, which would take "three to four months" per user for a reminder-scoped hint (the author's own arithmetic) — same file, lines 40-48.
- "Rejected for Piertanova: … learned model routers" — line 136. The learned-router row cites ParetoBandit/RouteLLM: "Poor. Hundreds of steps and a second model; routing recall counters fit better" — line 37.
- The plan's guardrail: "Every adjustment comes from a fixed, enumerable kind (alias, routing inclusion, library hint, and later the thinking level), never a free-form change." Learning never changes approval, safe mode, network policy or permissions — [docs/HARNESS_IMPROVEMENT_PLAN.md:275-281](docs/HARNESS_IMPROVEMENT_PLAN.md)
- Routing recall (plan 2.3 item 2) stores "the tool and the class, not the words" — [docs/HARNESS_IMPROVEMENT_PLAN.md:260](docs/HARNESS_IMPROVEMENT_PLAN.md)
- Overlay discipline: learned state is kept separate from the byte-identical prompt prefix, reset on any model, engine, prompt or schema change, and reverted immediately near `no_answer`/`cut_off` — [Harness learning from daily use.md:78-79, 119](docs/research/reports/Harness%20learning%20from%20daily%20use.md)

### Inferences
- A classifier trained offline by the developer (frozen weights, shipped with the app, evaluated with `eval_harness`) is consistent with the report's split, since discovery happens offline and the device only consumes. It does not conflict with the rejection of learned routers, which was aimed at online bandits that pick a model. Any per-user online fine-tuning of such a classifier would face the same sample-size objection.
- The plan's routing "route class" (small talk, memory, reminder, search, notes, files, other) is already a classifier output space ([docs/HARNESS_IMPROVEMENT_PLAN.md:239](docs/HARNESS_IMPROVEMENT_PLAN.md)). The same class could key the journal, the thinking level and the hints.

### Gaps
- Neither document evaluates embedding-based intent classification or reports any accuracy or latency number for it.

## What are the runtime limits on adding a classifier?

### Takeaway
A classifier has to be Rust-only and fully local. It must fit beside a chat model that already takes the hardware-derived memory budget (5 GB of a 6 GB card, or 8 GB of a 16 GB Mac). It must add little latency to a hotkey assistant and must not change the cached system prompt or tool schemas. The CPU embedding server (EmbeddingGemma, 768 dimensions) is the obvious feature extractor, but it starts on demand for RAG rather than running all the time, and it shares a process lifecycle with the indexing code.

### Cited Findings
- The embedding server is llama-server started with `--embedding -ngl 0 --pooling … --embd-normalize 2 --no-warmup` (CPU only, L2-normalized) — [rust/crates/memory/src/embedder.rs:569-599](rust/crates/memory/src/embedder.rs). It is started lazily through `ensure_ready` — [embedder.rs:275](rust/crates/memory/src/embedder.rs). It runs on its own port (`embedding_server_port`) — [rust/crates/core/src/runtime.rs:90-117](rust/crates/core/src/runtime.rs)
- EmbeddingGemma profile: 768 dimensions, query prefix "task: search result | query: ", document prefix "title: none | text: " — [embedder.rs:102-125](rust/crates/memory/src/embedder.rs). Runtime embeddings are used only by the RAG retriever (`embed_query`/`embed_documents`) — [rust/crates/memory/src/retriever.rs:772, 1260, 1302](rust/crates/memory/src/retriever.rs)
- On oMLX or an external server, embeddings share the chat server through `SharedEngineAccess`, which takes an inference lease per request. An incompatible embedding selection makes RAG unavailable and never blocks chat ([AGENTS.md](AGENTS.md) section 4).
- Hardware: the target is Windows laptops with 6 GB VRAM and 16 GB RAM. The model budget is the card's memory minus max(1 GiB, 15%) on discrete GPUs, or half of system memory on shared memory. The test rig is an M1 with 16 GB. Embeddings must stay on the CPU ([AGENTS.md](AGENTS.md) sections 1, 4, 7 rule 3).
- Prompt-cache constraint: the system prompt and tool schemas must stay byte-identical across turns. Environment data and notes travel in request-only areas ([AGENTS.md](AGENTS.md) section 4; [rust/crates/core/src/engine.rs:1173-1191](rust/crates/core/src/engine.rs)). Note that routing already changes the tool schema set between requests, so the cached prefix is reused only within a request or between requests with the same route.
- Contention: background memory extraction refuses to run while any inference lease is active — [memory_candidates.rs:247-271](rust/crates/core/src/memory_candidates.rs). This shows the existing policy that auxiliary model work yields to foreground chat.
- Privacy: candidate inference is "strictly local" (loopback only) — [memory_candidates.rs:235-242](rust/crates/core/src/memory_candidates.rs). The project stores no prompt or response text in diagnostics ([AGENTS.md](AGENTS.md) section 4).
- Language: the rules cover English and Turkish (cue lists, honesty phrases, citation labels), for example [routing.rs:52-56](rust/crates/core/src/routing.rs) and [honesty.rs:72-77](rust/crates/core/src/honesty.rs).

### Inferences
- An embedding classifier needs one `embed_query` call per user message. On a cold start that also means starting the CPU embedding server (it is launched with `--no-warmup`), and any new model in the request path adds that latency. A classifier would need either a warm, always-on embedder or its own tiny in-process model (for example a Rust ONNX or candle runtime). Both are new dependencies the codebase does not have today. This is an inference, not a measurement.
- Rule-first with a classifier fallback fits the "exclusion is risky" stance. Keep the high-precision rules (small talk, arithmetic, path detection) and let a classifier only add groups, so a bad prediction costs prefill time, not a missing tool.
- Multilingual coverage is where a multilingual embedding model has a structural advantage over the English and Turkish cue lists.

### Gaps
- I found no measured latency for one EmbeddingGemma query on the M1 CPU, and no measured cold-start time for the embedding server, in the repository docs.
- I found no RAM figure for the running CPU embedding server alongside the chat model.
