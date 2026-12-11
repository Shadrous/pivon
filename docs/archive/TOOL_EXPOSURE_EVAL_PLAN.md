# Tool Exposure Eval Plan — how to offer tools to ≤4B models

> Handoff plan, 2026-12-11. Goal: decide with real evidence how Pivon shows its tools to the model.
> Inputs: [prompt-overhead-synthesis.md](../research/prompt-overhead-synthesis.md),
> [tool-schema-overhead.md](../research/tool-schema-overhead.md), and the reports
> `../pivon-evals/reports/evals/archive/2026-12/2026-12-10-v2_route_{qwen,lfm}_{direct,discover}.json`.

## 0. Current position (do not change the default until this plan concludes)

Ship **Direct** exposure: every policy-allowed tool from turn 1, append-only order
(`ToolRoute::ordered_tools`, `rust/crates/core/src/routing.rs`). The research doc's claim that
"on-demand discovery loses 25–29 points" is valid **only for the specific design tested on
2026-12-10** (commit `3a94c5e`, removed in `c752c12`). It does not falsify on-demand or two-tier
exposure in general.

## 1. Why the existing evidence is not conclusive

Audit of the 2026-12-10 `routing_compare` runs:

| # | Problem | Evidence |
|---|---|---|
| 1 | **Tiny sample.** 12 prompts (3 tasks × EN/FR/DE/JA), one target tool per task, `repeat = 2` (reports label it pass^3; it is pass^2). | Fisher exact, task success direct vs discover: Qwen p≈0.06, LFM p≈0.11; only pooled is significant (p≈0.007). |
| 2 | **Strawman on-demand design.** Core = `search`, `knowledge_search`, `memory` only; `read_file`, `list_dir`, etc. were deferred. Catalog in the `discover_tools` description was **names only**. `query` filter was ASCII-lowercase substring over English descriptions → cannot match FR/DE/JA queries (violates AGENTS rule 7). One iteration, built and reverted the same day. | `git show 3a94c5e -- rust/crates/core/src/routing.rs rust/crates/core/src/engine/turn_loop.rs` |
| 3 | **Grader false negatives.** All 6 Direct `native_read` failures are correct answers: `22 décembre 2026`, `2026 年 12 月 22 日`, `2026‑12‑22` (U+2011). Direct is really ≈23/24 on both models, not 20/24. Several discover failures are the same artifact. | `contains_ci` / `answer_all` in `../pivon-evals/src/bin/eval_harness.rs` (~L432, L723–748) |
| 4 | **Call budget biased against discovery.** `max_calls = 3` ignores the discovery hop. Every LFM discover `native_read` failure produced the correct answer and failed only on `over_calling`. | `routing_compare.toml` |
| 5 | **The real signal is MCP + non-English.** Crowded-MCP: Direct 8/8 (Qwen), 7/8 (LFM); discover ≈2/8, 3/8 — mostly FR/DE/JA runs that never reached `mcp_office_read_xlsx`. Consistent with defect #2. | per-case breakdown of the four reports |
| 6 | **Scenarios too easy/narrow.** "Crowded" = 34 tools total and the prompt names "the spreadsheet tool". No 50/100-tool MCP scale, no multi-turn, no multi-tool chains, no `hard.toml`/`cases.toml`, thinking `on` only, `llama_cpp` only. | suite file |
| 7 | **Cost claim is model-dependent.** Prefill-evaluated tokens doubled for LFM (62k→126k) but **halved** for Qwen (67.6k→32.7k, cache hit 71.9%→82.4%). Accuracy is the solid finding, not cost. | `summary.tokens` in reports |
| 8 | **Research doc's own levers are untested.** Lever 1's `hardware_diagnostics` "VRAM cue" and `file_batch` "intent" gates are keyword rules (conflict with AGENTS rules 3 and 7). Store-emptiness gates are structural and acceptable. Lever 7 and experiments E1–E3 were never run. | no reports after 2026-12-10 |

## 2. Constraints for the executing agent

- Models: `Qwen3.5-4B-UD-Q4_K_XL.gguf` and `LFM3-1.7B-Q8_0.gguf` only, on `llama_cpp`, from
  `~/Projects/local-model-storage`. No downloads without asking.
- Batch runs: `--repeat 3 --concurrency 3`. Do not rerun full suites per minor fix.
- All runtime decisions must be language-independent (structured args, outcomes, store state,
  file types, MiniLM similarity) — **no keyword/cue lists**.
- Extras rule packs (Settings > Extensions, commit `c2dc464`) must be **uninstalled/disabled** for
  every run so they do not narrow the tool list.
- Any new exposure mode lands behind a config flag defaulting to Direct; remove it again if it
  loses. Commit only when asked; Conventional Commits.
- Write results to `../pivon-evals/reports/evals/` and a short findings section at the end of
  this file. Update `AGENTS.md` only if the default changes.

## 3. Phases

### Phase A — Fix measurement (no model runs)

1. **Grader normalization** in `eval_harness.rs` `contains_ci`: NFKC-normalize both sides; map
   U+2010–U+2015 and U+2212 to `-`; map NBSP/narrow NBSP/thin space to ASCII space; collapse
   whitespace. Unit-test it.
2. **Locale-aware expected answers via the suite, not code:** convert date checks in
   `routing_compare.toml` (and any other suite using fixed dates) from `answer_all` to
   `answer_all_groups` with per-language alternatives (e.g. `2026-12-22`, `22 décembre 2026`,
   `22. Dezember 2026`, `2026年12月22日`, `2026 年 12 月 22 日`).
3. **Re-score tool:** add a small bin (or `--rescore <report.json>` mode) that re-grades stored
   answers/calls against the current suite without running a model. Re-score the four
   `v2_route_*` reports and record corrected numbers here.
4. **Separate "correct but inefficient" from "wrong":** report `max_calls` violations as their own
   metric (`over_budget`) and add `task_success_ignoring_budget` to `summary`.
5. **Instrumentation** (synthesis E3): per request record `tools_offered` (names), tool-block
   tokens, system tokens, history tokens, engine-reported `prompt_tokens`, `cached_tokens`,
   `prompt_evaluated_tokens`. Calibrate `TokenCounter::estimate_tools` against engine numbers on
   one cold turn and note the error.
6. **Fix the `pass_all_repeats` label** so it reflects the actual `repeat` (pass^k).

**Exit:** grader unit tests pass; re-scored Direct ≈23/24 confirmed or refuted.

### Phase B — Build a broader suite `suites/tool_exposure.toml`

Keep EN/FR/DE/JA for every case (add TR if cheap). Minimum 30 distinct prompts × 4 languages:

| Category | What it tests | Notes |
|---|---|---|
| `no_tool` | over-calling | reuse chat cases |
| `native_single` | `read_file`, `list_dir`, `ripgrep_search`, `write_file` (approval), `compute`, `schedule_task`, `recall_history` | prompts must **not** name the tool |
| `native_chain` | 2–3 tools (e.g. `ripgrep_search` → `read_file` → `compute`) | measures discovery cost compounding |
| `mcp_implicit` | external tool needed, prompt does not say "spreadsheet tool" | e.g. "What's the Engineering total in Q4_budget.xlsx?" |
| `mcp_scale_34 / _60 / _100` | same tasks with 16 / 42 / 82 synthetic external tools incl. near-duplicate distractors (`office_read_xlsx` vs `sheets_read_range` vs `csv_read`) | via `[[case.external_tools]]` |
| `multi_turn` | follow-up that needs a newly relevant tool on turn 2–3 | use `chore_bench` if `eval_harness` lacks multi-turn |

Every case sets `max_calls` = minimal path + 1, and arm-specific budgets are **not** used —
budget overruns are reported via `over_budget` (Phase A.4), not as task failure.

### Phase C — Arms to compare

| Arm | Turn-1 offer | Later turns | Implementation |
|---|---|---|---|
| **D18** (control) | all 18 native + all external | append-only | current default |
| **D12** | 18 minus store-empty gates (scheduling list/cancel, `knowledge_search`, skills trio) — structural only | gated tools appear when the store becomes non-empty (append) | `--disable-tool` for the static version; real predicate later |
| **D8** | `read_file`, `write_file`, `list_dir`, `ripgrep_search`, `shell_exec`, `search`, `memory`, `compute` | none | `--disable-tool` |
| **T2** (fair two-tier) | all native tools + first N externals; remaining externals listed in a **catalog with one-line descriptions** | calling a catalogued name **auto-activates** it (no separate discover hop); activated schemas append at the tail | new eval-only `tool_exposure = "tiered"` flag |
| **T2-search** | as T2, plus a `find_tools(query)` that ranks the catalog by **MiniLM similarity** (multilingual), never ASCII matching | same | same flag, variant |

Run T2/T2-search with N = 0 and N = 16 on the `mcp_scale_*` categories; on native categories
T2 is identical to D18 and can be skipped.

### Phase D — Run

Per arm × model: `tool_exposure.toml`, `--repeat 3 --concurrency 3`, thinking `on`. Then the
winning arm and D18 once more with thinking `off`. Then `hard.toml` + `cases.toml` for D18 vs the
winner only. Estimate wall time first from the 2026-12-10 runs and report it before starting.

### Phase E — Decide

Metrics per arm, broken down by category **and language**: task success, success ignoring budget,
`missed_call`, `unwanted_call`, `wrong_arguments` (pre-repair, separately), over-budget rate,
turns, prompt / cached / evaluated tokens, median latency.

Decision rules:

1. An arm may replace D18 only if, on both models, task success is not worse by a statistically
   significant margin (two-sided Fisher p < 0.05 on pooled repeats) **and** no single language
   drops more than 1 run in 12 vs D18 in any category.
2. Among arms passing rule 1, prefer the lowest **prompt-evaluated tokens per successful task**
   (not turn-1 tokens).
3. D12 adoption additionally requires the gate predicates to be purely structural (store state,
   file presence/type, `#r` handles).
4. T2 is adopted only for the external/MCP tier and only if it beats D18 on `mcp_scale_60/100`;
   if D18 does not degrade at 100 tools, keep D18 and revisit when real MCP usage grows.
5. If nothing passes, D18 stays and the research doc's "on-demand falsified" wording is narrowed
   to the tested design.

## 4. Deliverables

- Grader fixes + re-score tool + instrumentation (pivon-evals), with unit tests.
- `suites/tool_exposure.toml`.
- Eval-only `tool_exposure` flag in `pivon-core` (default `direct`), with routing unit tests for
  append-only ordering and auto-activation.
- Reports in `../pivon-evals/reports/evals/` named `YYYY-MM-DD-exposure_<arm>_<model>.json`.
- A **Findings** section appended below: corrected 2026-12-10 numbers, results table, decision,
  and follow-ups. Update `prompt-overhead-synthesis.md` §2/§9 wording to match.

## 5. December 11 findings

The [December 12 report](../TOOL_EXPOSURE_RESULTS.md) contains the corrected scores, live context checks and final decision.

### December 10 archive rescore

All four archived runs were rescored on a Colab CPU using the same answer checks as the
updated live harness. The archive contains two repeats per prompt. Correct localized dates
now pass, and exceeding the tool-call budget is tracked separately.

| Model | Old arm | Original strict | Corrected strict | Correct ignoring budget | Over budget | pass² |
|---|---|---:|---:|---:|---:|---:|
| Qwen3.5 4B | Direct | 20/24 | 23/24 | 23/24 | 0/24 | 11/12 |
| Qwen3.5 4B | Discover | 13/24 | 15/24 | 18/24 | 4/24 | 5/12 |
| LFM3 1.7B | Direct | 20/24 | 23/24 | 24/24 | 1/24 | 11/12 |
| LFM3 1.7B | Discover | 14/24 | 14/24 | 19/24 | 10/24 | 5/12 |

The budget-independent difference is 5 successes in 24 on each model. This estimate applies
to the names-only discovery design tested on December 10. Archived checks that depend on tool
outputs retain their originally recorded results because those outputs were unavailable.

### New comparison

The final fixture suite has 31 distinct prompts in each of English, French, German, and
Japanese. The three scaled MCP fixtures reuse identical prompts at each tool count, for
160 cases total. The screening matrix has 3,744 runs across both models, before confirmation
and holdouts. The historical Colab comparison suggested 7–12 hours on an L4 for the expanded
matrix. This estimate omits runtime allocation and model setup. The MiniLM comparison uses public Sentence Transformers ONNX weights and tokenizer
verified against published hashes. These files differ from the local MiniLM files.


### Cold prompt calibration and preflight

The same Qwen prompt was sent once per fresh engine with and without the 18 native schemas.
Both requests had zero cached tokens. The engine reported 4,933 tokens with schemas and 865
without them. The 4,068-token difference includes the model's template markup. Pivon's tool
estimator reported 5,206 tokens, 1,138 more than the engine delta (28.0% higher). This is one
Qwen cold turn.

At 100 tools the initial Direct LFM case hit the app's 16,384-token context limit before
inference. Its estimated input was 14,653 tokens and the response reserve was 4,096. The
tiered MiniLM Qwen preflight with the same fixture reached inference but missed the target.
These are preflight observations. The comparison keeps the same context and reserve across arms.

The new French follow-up exposed a UTF-8 panic in the secret scanner. The branch switches
its fixed-length ASCII keyword checks to byte comparisons. Colab's targeted French
and Japanese follow-up requests completed without the panic. Colab also passed the two
grader unit tests and six routing unit tests.

### Path grading sensitivity

The recorded native file cases use fixed fixture filenames. Some model calls used absolute
paths rooted in the temporary workspace shown by the harness. The primary grader compares
the literal argument. The sensitivity audit also accepts the same relative target under
that generated workspace. In Qwen's native-tool arms, budget-independent successes changed
from 289 to 314 for D18, 293 to 328 for D12, and 294 to 325 for D8, out of 480 each. D12
and D8 still failed the category and language gate on the adjusted results.

The four Qwen catalog variants scored 0, 17, 0, and 20 of 108, respectively, in the
order T2/0, T2/16, T2-search/0, and T2-search/16. Direct scored 31/108 on the same
scaled subset and rejected all 36 requests at the 100-tool size under the configured
context budget. Qwen registered zero deferred activations across the catalog variants.
It made zero `find_tools` calls across the 180 runs where that schema was offered.
The tested llama.cpp parser generator creates tool-call rules from the schemas supplied
with the request. That constrains what exact-name activation can accomplish with this
implementation. [Pinned parser source](https://github.com/ggml-org/llama.cpp/blob/b12387/common/chat-auto-parser-generator.cpp)

The scaled MCP tools use synthetic outputs and a common lightweight schema. The runs
measure offered-tool selection and context behavior under this fixture mix. Live MCP
servers introduce different argument schemas, permissions, outputs, and latency.

### Verified decision and stopping point

**Keep Direct.** Every alternative failed at least one of Qwen's category and language
checks, so no candidate could satisfy the rule requiring both models to pass. Qwen
completed 1,872 runs on the final suite, including all seven exposure arms. The LFM
baseline was stopped at the user's request after 107 of its 480 case outcomes appeared
in the log. The completed reports contain the Qwen screen and the LFM preflight. The LFM
arm comparisons, thinking-off confirmation, and holdouts were outside the stopping point.

| Qwen arm | Correct ignoring call budget | Evaluated prompt tokens per correct task |
|---|---:|---:|
| D18 | 289/480 | 2,095 |
| D12 | 293/480 | ≥1,823, with one request missing token telemetry |
| D8 | 294/480 | 2,138 |
| D18, scaled MCP subset | 31/108 | See the individual report |
| T2/0 | 0/108 | — |
| T2/16 | 17/108 | 32,072 |
| T2-search/0 | 0/108 | — |
| T2-search/16 | 20/108 | ≥28,288, with one request missing token telemetry |

For example, D12 lost three of nine German implicit-MCP runs and two of nine English
60-tool runs versus Direct. D8 lost seven of 48 French and six of 48 Japanese
native-single runs. The temporary-workspace path sensitivity audit left both arms
outside the language and category threshold. The catalog arms tested exact-name
activation and MiniLM lookup in this harness and did not establish a result for other
deferral designs.

The review worktrees retain Direct, the grader and measurement changes, the suite, and
the UTF-8 fix. The losing catalog code was removed from the review source and preserved
as reversible patches alongside the experiment reports. The worktrees remain unmerged.

The cleaned Direct-only checkout passed both grader tests on Colab. The targeted
French and Japanese live cases had already exercised the UTF-8 fix. The separate
post-cleanup scanner unit-test job was stopped while compiling its dependencies
when the Colab runtimes were released.
