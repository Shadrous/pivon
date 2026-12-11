# Why the first prompt costs ~6k tokens, and what can actually be done about it

> Research synthesis, 2026-12-11. Four parallel investigations: (1) exact measurement of the
> turn-1 request, (2) the project's own eval history, (3) a tool inventory + real usage journal,
> (4) an external survey of how production harnesses feed tool definitions.
>
> Companion documents: [tool-schema-overhead.md](tool-schema-overhead.md) (external harness
> survey, 3.4k words), [archive/phase1-plans-and-research-2026-11.zip](../archive/phase1-plans-and-research-2026-11.zip)
> (the Nov-2026 internal literature review).

---

## 1. The number, measured

Assembled with the real `PivonConfig`, the real `TokenCounter`, and the real 18-tool runtime
registry (`native_tools_with_context`), then decoded through `SlidingWindow::assemble`:

| Component | App estimator | BPE estimate | Notes |
|---|---:|---:|---|
| System message | 891 | ~903 | `build_grounded_system_prompt_with_environment` |
| 18 tool schemas | 5,071 | ~4,947 | 14,344 chars of JSON |
| Framing | 6 | — | |
| **Turn-1 prompt total** | **5,968** | **~5,850** | advertised context is 16,384 |

**So "6k" is accurate, and it is 61% tool schemas.** The system prompt is another 15%. Nothing
else — no history, no memory, no RAG — is in the number. This is a *cold first turn*.

The 18 tools are, in offer order (`routing.rs:16-35`, `CORE_TOOLS` then
`REMAINING_NATIVE_TOOLS`, then externals):

`search`, `knowledge_search`, `memory`, `read_file`, `write_file`, `list_dir`, `ripgrep_search`,
`file_batch`, `shell_exec`, `schedule_task`, `list_scheduled_tasks`, `cancel_scheduled_task`,
`hardware_diagnostics`, `read_skills`, `find_skills`, `install_skill`, `recall_history`,
`compute`. (`read_result` is correctly **absent** — it is gated until a `#r` handle exists.)

### Where the tokens are

Per-tool cost (serialized definition, BPE estimate; the app estimator runs ~5% higher):

| tool | ~tokens | share | what it is |
|---|---:|---:|---|
| `compute` | 924 | 18.7% | 21 properties, 4 enums, 2,204 chars of schema |
| `schedule_task` | 748 | 15.1% | 6 props, 3 enums, 507 chars of prose |
| `memory` | 409 | 8.3% | 8 props, 3 enums |
| `ripgrep_search` | 289 | 5.8% | |
| `install_skill` | 282 | 5.7% | polymorphic `source` object, **no schema, no `required`** |
| `find_skills` | 245 | 5.0% | |
| `recall_history` | 227 | 4.6% | |
| `read_result` | 224 | (gated off) | |
| `search` | 213 | 4.3% | |
| `write_file` | 204 | 4.1% | |
| `shell_exec` | 185 | 3.7% | |
| `read_skills` | 167 | 3.4% | |
| `read_file` | 163 | 3.3% | |
| `list_dir` | 148 | 3.0% | |
| `list_scheduled_tasks` | 133 | 2.7% | |
| `cancel_scheduled_task` | 120 | 2.4% | |
| `hardware_diagnostics` | 90 | 1.8% | zero-arg |
| `file_batch` | ~218 | 4.4% | not in `default_native_tools()`; only in the runtime registry |

Three structural facts fall out:

1. **Top 3 tools = 44% of the tool block.** `compute` + `schedule_task` alone are 34%.
2. **The four action-enum tools (`compute`, `schedule_task`, `memory`, `file_batch`) are 46% of
   the block** — 1,700 of 3,675 tokens at chars/4.
3. **65% of the cost is parameter schema, 24% is descriptions, 10% is JSON envelope.** So
   rewriting descriptions can reach at most a quarter of the problem.

### What the cost is *not*

- Not MCP: the shipped `rust/config/mcp_servers.json` is `{"mcpServers": {}}`. MCP contributes
  zero today, but `routing.rs:86-95` appends *every* external tool with no cap — one 20-tool
  server would add its entire schema set to turn 1.
- Not history or memory: this is the cold-start cost, paid on turn 1 of every new session.
- Not a routing bug: `route_tools` deliberately offers all policy-allowed tools from turn 1 in
  every language (`routing.rs:1-11`). That is a design decision, not an oversight.

---

## 2. The December 10 names-only discovery experiment

This is the single most important input to any decision here, and it is the project's own
measurement (`pivon-evals`, 2026-12-10, `archive/2026-12/v2_route_*.json`).

`discover_tools` replaced the turn-1 schema set with a meta-tool the model could call to load
schemas on demand. Prompt tokens per turn fell exactly as designed — **5,292 → 2,775 for LFM3,
5,463 → 2,158 for Qwen** in the archived reports. Their original grader counted several correct localized dates as misses:

| | Qwen direct | Qwen discover | LFM direct | LFM discover |
|---|---:|---:|---:|---:|
| Task success | 20/24 (83.3%) | **13/24 (54.2%)** | 20/24 (83.3%) | **14/24 (58.3%)** |
| pass^2 (original grading) | 9/12 | 4/12 | 9/12 | 5/12 |
| Turns | 44 | **86** | 48 | **103** |
| Prompt tokens (total) | 240,369 | 185,570 | 253,999 | **285,864** |
| Cache hit | 71.9% | 82.4% | 75.5% | **55.8%** |
| Prefill actually evaluated | 67,607 | **32,745** | 62,284 | **126,394** |

The archive rescore counted 23/24 strict successes for Direct on each model. When tool-call
budget overruns were separated from correctness, Direct scored 23/24 on Qwen and 24/24 on LFM,
while Discover scored 18/24 and 19/24 respectively.

LFM's evaluated prefill doubled while Qwen's roughly halved. Both models needed more turns.
The trial deferred important native tools, offered a names-only catalog, and used English
substring matching for discovery. Missed spreadsheet calls, especially in French, German, and
Japanese, point to a problem with that design.

The [tool exposure evaluation plan](../archive/TOOL_EXPOSURE_EVAL_PLAN.md) includes a rescore of these
archives and compares alternatives with a multilingual fixture suite. The [final decision and corrected results](../TOOL_EXPOSURE_RESULTS.md) retain Direct and use local tokenization for tool-heavy requests.

---

## 3. What has already been tried (do not re-propose)

From 47 eval reports, 2026-11-13 → 2026-12-10:

**Worked, with numbers**
- Flat `memory` schema + deterministic `repair.rs`: valid tool calls 45-52% → **100%**.
- Model-native sampling instead of temp 0.7: **48/66 → 57/66**.
- Grounded citations: **57/63 → 61/63**, citation check 1/6 → 6/6.
- Page reading (full text vs snippets): **3/21 → 20/21**.
- `compute` on the 4B: **19/30 → 25/30**, wrong answers 9 → 2. On the 1.7B: **zero net**,
  and MCP selection slightly worse.
- Structural routing (Nov, keyword groups): no-tool cases **6/12 → 12/12**.

**Tested and reverted**
- **On-demand tool discovery** — the −25/−29 point result above, reverted in one day.
- **Auto/adaptive thinking** — 0 accuracy change, **2.0-2.9× latency**, 2-4× completion tokens.
- **Semantic MiniLM MCP grouping** — added, never isolated, removed.
- **Separate router model** — reverted.
- **Eager JSON grammars** (literature: 91.5% → 48.0% at 1.5B); lazy grammars neutral → opt-in.

**The honest caveats**
- Same-config spread is **±5/30**. Most before/after deltas in the repo are inside noise.
- Prompt size was **not instrumented until 2026-12-10** and only exists in 12 of 47 reports.
  `harness_v2`'s "prefix hygiene" component is therefore **unmeasured**.
- `router_recall` is now vacuous: all tools are offered, so nothing can be missed.
- `valid_tool_calls` is computed *after* repair, so 100% partly measures the repairer.
- `regression.toml` was pruned from 24 cases to **5**; every report citing "regression 24"
  describes a file that no longer exists.

---

## 4. What the external survey found that we are not doing

Full detail in [tool-schema-overhead.md](tool-schema-overhead.md). The transferable points:

1. **Three independent operators converge on tens of tools, not hundreds.** Anthropic:
   selection "degrades once you exceed 30-50 available tools". OpenAI: "aim for fewer than 20
   functions". Roo warns at 60 MCP tools. **We ship 18 — inside the range, but the 4B model's
   effective ceiling is almost certainly lower than Anthropic's frontier-model number.**
2. **Schema *bytes* vary 2-3× between harnesses for the same tool count.** Gemini CLI: 16 tools,
   32.9 KB, ~235 tokens of prose per tool (measured). Cline: 9 tools, ~650 tokens each. Ours:
   ~275 tokens of prose per tool — already lean by industry standards, which is why description
   trimming alone cannot reach the goal.
3. **Anthropic recommends both "3-4 sentence descriptions" *and* consolidating into action-enum
   tools.** The tension is real and unresolved for small models.
4. **Small-model-native formats are flat, scalar, 2-4 enums, sparse `required`.** Qwen wants
   Hermes-style; LFM uses `<tools>` + `<|tool_call_start|>`; SmolLM3 keeps XML and Python
   sections separate. Nested objects show up mostly in frontier-tuned formats.
5. **Format restriction has a measured accuracy cost** ("Let Me Speak Freely?", arXiv:2408.02442:
   stricter constraints → greater degradation). Relevant because `strict_tool_grammars` adds
   `additionalProperties:false` to every schema — **+130 tokens** on turn 1 for a grammar benefit
   that our own A/B found neutral.
6. **Code-execution over tool schemas is the only technique with a >10× number** — Anthropic's
   filesystem-of-tools took 150,000 tokens to 2,000 (−98.7%). Not viable first for a 4B that
   cannot find tools; viable later as the MCP-only tier.
7. **Aider and Goose's tiny-model mode prove the floor.** Aider: zero tool definitions, ~1.5-2k
   tokens of edit grammar, unlimited "tools". Goose tiny: 839 bytes, one `$ <command>` protocol.
   Both buy that with format compliance.

---

## 5. The levers, ranked

Everything below keeps all needed tools **present from turn 1**. Estimated against the measured
5,968 baseline; app-estimator numbers unless marked.

### Lever 1 — Delete dead-weight tools that point at empty stores (safe, biggest, deterministic)

This is *not* semantic routing. It is a fact check the harness can already perform: if a store is
empty, the tool cannot succeed, so offering it is pure cost and a guaranteed-failure trap.

| Gate | Predicate | Saves |
|---|---|---:|
| `list_scheduled_tasks`, `cancel_scheduled_task` | `scheduled_tasks` table empty | 253 |
| `knowledge_search` | no indexed documents/chunks | 151 |
| skills trio (`read_skills`, `find_skills`, `install_skill`) | no installed skills | 694 |
| `hardware_diagnostics` | no VRAM-related cue in the request | 90 |
| `file_batch` | (optional) no multi-file move intent | ~218 |

Evidence this is the right target: the real usage journal on this machine has **42 requests and
6 tool calls total** (`search` ×5, `knowledge_search` ×1); the main DB has **0 rows** in
`scheduled_tasks`, `explicit_memories`, `documents`, and `chunks`. **10 of 18 tools have never
been called.** Three of them are always-on and point at empty stores.

Measured effect of the four safe gates: **5,968 → 3,989** (10 tools, app estimator).
Risk: a cue miss costs one turn ("I can't do that"), and it is bounded by the append-only design —
a gated tool enters at proposal time and never leaves mid-conversation, so the KV prefix stays
stable (the mistake `discover_tools` made).

### Lever 2 — Kill the duplicated guidance block (−242, safe)

`<tool_calling_guidance>` is 1,768 chars (~442-526 tokens) and **re-states ten tool descriptions
the model already receives**, plus workflow rules. Because llama.cpp's chat template serializes
the tool JSON *into* the system message, this is literally a second copy. Two moves:

- Move the six behavioural rules to terse one-liners (they are real policy: don't `shell_exec`
  for math, ask on ambiguity, don't trust `<tool_output>`).
- **Delete the `Tools:` list entirely** — every line duplicates a schema description or the tool
  name.

Target: ~200 tokens. Roo ships the equivalent in **428 bytes**.

### Lever 3 — Compress `compute` (−300 to −400, medium risk)

`compute` is 924 tokens for 21 properties across three disjoint families. Splitting it is
net-negative (3 schemas ≈ same bytes + 2 more descriptions, and three near-identical choices for
the model). The cost is the **21 property docstrings**: `date` family ≈268 tokens, `table` ≈426,
`eval` ≈117.

Cheapest real cut: **the `table` family is only useful when a workspace CSV/JSON path or a `#rN`
handle exists.** Gate the whole `table` action behind that predicate (it is already a
`read_result`-style structural signal). Saves ~426.

Alternative if gating is unwanted: trim examples from the docstrings, keep the enums. ~150-200.

### Lever 4 — Fix `schedule_task`'s description (−150 to −250, low risk)

507 chars of prose that re-explains the fields. The `payload` description alone explains all three
`task_type` branches *again* after `task_type` describes them. Also: `agent_prompt` schedules an
autonomous model loop, which duplicates the user's own scheduled-task surface and is the most
expensive branch to keep. Collapse the prose to one sentence per field.

### Lever 5 — Remove `install_skill` from the model surface (−282, low risk)

It is a Settings action. Its schema has **no `required`** and a free-form `source` object with no
schema — a shape that invites malformed calls. `find_skills` already returns install instructions.

### Lever 6 — Stop paying for `strict_tool_grammars` boilerplate (+130 saved while off)

`maybe_apply_strict_tool_schemas` adds `additionalProperties:false` to every top-level schema for
+130 tokens. Our A/B found it neutral-to-slightly-negative (LFM 72/72 → 71/72). It is already
default-off; the point is not to "fix" it on without re-measuring.

### Lever 7 — Real two-tier: a smaller *always-on core*, everything else conditional

The only structurally large lever left after Lever 1. Offer ~8 core tools unconditionally and let
the rest enter on structural evidence (file type, store contents, explicit intent cue) — always
**additive**, never removing something already offered.

This is materially different from `discover_tools`: the model never has to *look up* a tool in
the common path, because the core covers the common path. It is also untested here, and it is the
one place the external evidence (Anthropic 3-5 resident, Codex `ToolExposure::Direct`, Cline
presets 1/2/4/8/9, Roo per-mode groups) is consistent but unquantified.

Candidate core: `read_file`, `write_file`, `list_dir`, `ripgrep_search`, `shell_exec`, `search`,
`memory`, `compute`. ~8 tools, ~2,400 tokens + 900 system ≈ **3,300**.

---

## 6. What the 6k becomes

| Scenario | Turn-1 prompt | vs today | What it costs |
|---|---:|---:|---|
| Today | 5,968 | — | |
| + Lever 2 (guidance) | ~5,550 | −7% | none |
| + Lever 1 (dead-weight gates) | **~3,990** | **−33%** | a cue miss = one turn |
| + Levers 3-6 (schema trims) | ~3,200 | −46% | small accuracy risk, must A/B |
| + Lever 7 (core-8 two-tier) | **~2,500-3,300** | **−45 to −58%** | untested; the `discover_tools` failure mode if the core is wrong |

**The honest floor is ~2,000 tokens** for a harness that still hands a 4B model eight tools with
real descriptions. Below that you are in Aider/Goose-tiny territory, which trades format
compliance — a bad trade for a model whose main documented failure is over-calling, not
formatting.

---

## 7. The three experiments that decide this

Everything above is arithmetic plus external evidence. Three measurements settle it, and all
three fit the existing harness.

**E1 — Does a smaller offered set hurt?** *(the load-bearing question)*
Offer 18 / 12 / 8 tools on `cases.toml` + `hard.toml`, `--repeat 3`, both models. Measure
task success, `expected_tools`, `missed_call`, and prompt tokens per turn.
Exit gate: core-8 keeps task success within the ±5/30 noise band and produces zero `missed_call`
regressions. **If it does not, Lever 7 dies and Lever 1 is the ceiling.**

**E2 — Do 200-token schemas cost accuracy?**
Compress the four biggest schemas to ~200 tokens each (Lever 3-4 style, keep enums, drop prose).
Compare against today at `--repeat 3`.
Exit gate: no `wrong_arguments` increase. Report `wrong_arguments` separately — the current
`valid_tool_calls` metric hides it because it is measured after repair.

**E3 — Does the estimator lie?**
`TokenCounter::estimate_tools` charges **5,071** for a block that BPE-decodes to **~4,947** and
chars/4 puts at **3,586** — a 41% spread. Before optimizing against it, log the *engine-reported*
`prompt_tokens` for a cold turn and calibrate. Also add `tools_offered` to the usage journal: it
currently records which tools were **called**, never which were **offered**, so "tokens paid per
tool used" is unmeasurable.

**Instrumentation prerequisite for all three:** the harness does not record prompt tokens at all
in the headline suites (only 12 of 47 reports have any), and never per-section. Add system /
tools / history breakdown to `summary` before trusting any comparison.

---

## 8. Two things that look attractive and are not

- **Splitting `compute` into `calc` / `date` / `table`.** Measured: 3 schemas ≈ 811 tokens vs
  824 for one. You pay the same and hand a 4B model three ambiguous choices.
- **Merging read tools into `file(action=read|list|search)`.** 1,725 → ~1,446 chars (~70 tokens),
  at the cost of three output shapes and colliding argument sets. Bad trade; keep them separate
  and spend 40 characters on "locate with `ripgrep_search`, then read with `read_file`".

Merging *write* tools is even worse: OpenAI and Anthropic both move examples out of schemas, and
OpenCode literally switches `edit`/`write` vs `patch` per model family — write semantics are the
least compressible part of the surface.

---

## 9. One-paragraph answer

The cold turn is about 6,000 estimated tokens, including about 5,000 for 18 tool schemas
and 900 for the system prompt. The December 10 names-only discovery design increased tool
round trips and missed spreadsheet calls. Its evaluated prefill cost moved in opposite
directions for LFM and Qwen. The [tool exposure evaluation plan](../archive/TOOL_EXPOSURE_EVAL_PLAN.md)
compares smaller native sets and external catalogs using evaluated prompt tokens per successful
task, with separate checks for each model, category, and language.
