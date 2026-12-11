# How production harnesses feed tool definitions — and how they keep them cheap

Scope note: this builds past the internal Nov-2026 review. Everything below is external
evidence; the one internal fact used is the failed `discover_tools` experiment (Qwen3.5-4B
83.3% → 54.2%, LFM3-1.7B 83.3% → 58.3%, prefill tokens doubled, cache hit 75.5% → 55.8%),
which is treated as a hard constraint rather than a hypothesis.

Token figures marked **(measured)** are mine: bytes of the actual wire payload ÷ 4 (±15%);
prose-only figures are description strings only, excluding JSON punctuation and keys.

---

## 1. Claude Code / Anthropic

**Tool count.** Claude Code's public tools reference documents ~20 built-in tools
(Agent, AskUserQuestion, Bash, Edit, EndConversation, EnterWorktree, Glob, Grep, LSP, Monitor,
NotebookEdit, PowerShell, Read, SendFeedback, Task, WebFetch, WebSearch, Write, plus `REPL`
for Code Mode and skills). [tools reference](https://code.claude.com/docs/en/tools-reference.md)

**Schema size.** Anthropic never publishes it, but the MCP side is quantified: a five-server
setup (GitHub, Slack, Sentry, Grafana, Splunk) is **~55k tokens of definitions** — ~11k per
server — and "tool search typically reduces this by over 85 percent, loading only the 3–5 tools
Claude needs" ([tool search](https://docs.claude.com/en/docs/agents-and-tools/tool-use/tool-search-tool)).
Same page, the accuracy claim that matters most for a 4B harness: **"Claude's ability to pick
the right tool degrades once you exceed 30–50 available tools."**

**Mechanisms.**
- `defer_loading: true` per tool + one always-loaded search tool (regex or BM25). Critically,
  **you still send every definition on every request**; deferral only controls what enters
  context. Anthropic: "Keep your 3–5 most frequently used tools non-deferred" — an explicit
  two-tier core/long-tail design, not full discovery.
- Cache interaction: `cache_control` on the last tool caches the whole tool prefix; deferred
  tools are appended *inline as `tool_reference` blocks*, so "the prefix is untouched, so prompt
  caching is preserved." Conversely, **"Modifying tool definitions" invalidates the entire cache**
  (tools → system → messages)
  ([tool use with prompt caching](https://docs.claude.com/en/docs/agents-and-tools/tool-use/tool-use-with-prompt-caching)).
- `input_examples` cost: "about 100 [tokens] for an example with a few flat values and about 200
  for one with nested objects", recommended only for "complex inputs, nested objects, or
  format-sensitive parameters" ([define tools](https://docs.claude.com/en/docs/agents-and-tools/tool-use/define-tools)).
- Description guidance is aggressive: "Aim for at least 3–4 sentences for each tool description,
  more if the tool is complex" — *and*, on the same page, "Consolidate related operations into
  fewer tools… group them into a single tool with an action parameter."
- Code Mode: Claude Code now has a `REPL` tool where Claude "writes a piece of JavaScript that
  makes the tool calls" ([code mode](https://code.claude.com/docs/en/code-mode.md)).
- Tool *output* capped at 25,000 tokens by default
  ([writing effective tools](https://www.anthropic.com/engineering/writing-tools-for-agents)).

**What they gave up.** Deferral adds a discovery turn (Anthropic's own words: "one extra turn to
look up a tool"); `input_examples` and long descriptions are paid every request; the 3–4-sentence
description rule is directly opposed to shaving tokens; and MCP tools are opaque blobs whose
schemas the host cannot compress.

---

## 2. OpenAI

- Hard soft-limit: **"Aim for fewer than 20 functions available at the start of a turn at any one
  time."** And explicitly: definitions "count against the model's context limit and are billed as
  input tokens. If you run into token limits, we suggest limiting the number of functions loaded
  up front, shortening descriptions where possible, or using tool search so deferred tools are
  loaded only when needed" ([function calling guide](https://platform.openai.com/docs/guides/function-calling)).
- `strict: true` is recommended always; it is structured-outputs under the hood and requires
  every property `required` and `additionalProperties: false`. So strict mode **adds** tokens
  (boilerplate) in exchange for grammar-constrained decoding.
- Native channel beats in-prompt schemas: "we observed a **2% increase in SWE-bench Verified pass
  rate** when using API-parsed tool descriptions versus manually injecting the schemas into the
  system prompt" ([GPT-4.1 prompting guide](https://cookbook.openai.com/examples/gpt4-1_prompting_guide)).
- But examples belong *outside* the schema: "create an `# Examples` section in your system prompt
  and place the examples there, rather than adding them into the 'description' field, which should
  remain thorough but relatively concise" (same guide). Note the tension with Anthropic, which
  pushes detail *into* the description.
- `parallel_tool_calls: false` restricts to zero-or-one call — a behaviour lever, not a token one.
- Responses API persists reasoning across tool calls; no documented schema-size reduction.

---

## 3. Open-source harnesses (the best evidence)

### Cline — 9 tools, native JSON, presets
Current SDK: `read_files`, `search_codebase`, `run_commands`, `fetch_web_content`, `apply_patch`,
`editor`, `skills`, `ask_question`, `submit_and_exit`, plus `spawn_agent`/`agent_teams`.
Presets gate them: **act = 9, plan = 8, search = 2, minimal = 1, yolo = 4**
([presets.ts](https://github.com/cline/cline/blob/HEAD/sdk/packages/core/src/extensions/tools/presets.ts)).
Schemas are native JSON Schema (zod → JSON Schema) with no XML in the prompt.
Measured: **~5.9k tokens of description prose across 9 tools** (~650/tool) — the most
description-heavy per tool of anything surveyed. The prompt itself is lean (~3.7 KB) and pushes
parallel tool calls and "don't announce, act"
([act.ts](https://github.com/cline/cline/blob/HEAD/sdk/packages/shared/src/prompt/system/act.ts)).

### Roo Code — native-only, mode filtering, 60-tool MCP ceiling
The shared tool-use section is **428 bytes** and reads, in full: *"You have access to a set of
tools… Use the provider-native tool-calling mechanism. **Do not include XML markup or examples.**
You must call at least one tool per assistant response."*
([tool-use.ts](https://github.com/RooCodeInc/Roo-Code/blob/HEAD/src/core/prompts/sections/tool-use.ts)).
That is the decisive datapoint on the XML-vs-native question: the biggest XML-prompt lineage
abandoned XML in favour of native function calling, and moved all per-tool detail into schemas.
- Tools: ~20 native (`read_file`, `search_files`, `list_files`, `codebase_search`, `apply_diff`,
  `write_to_file`, `execute_command`, `read_command_output`, `use_mcp_tool`,
  `access_mcp_resource`, `ask_followup_question`, `attempt_completion`, `switch_mode`,
  `new_task`, `update_todo_list`, `run_slash_command`, `skill`, …), grouped into
  read/edit/command/mcp/modes
  ([shared/tools.ts](https://github.com/RooCodeInc/Roo-Code/blob/HEAD/src/shared/tools.ts)).
- Dynamic gating is per **mode**, not per query: `filterNativeToolsForMode` drops whole groups,
  and for Gemini it instead passes *all* tools plus `allowedFunctionNames` so history stays
  coherent ([build-tools.ts](https://github.com/RooCodeInc/Roo-Code/blob/HEAD/src/core/task/build-tools.ts)).
- `MAX_MCP_TOOLS_THRESHOLD = 60`, with a UI warning above it
  ([types/mcp.ts](https://github.com/RooCodeInc/Roo-Code/blob/HEAD/packages/types/src/mcp.ts)).
- One measured schema: `read_file` = 7.5 KB of TS (~1.9k tokens) for a single tool.

### Gemini CLI — 16 declarations, per-model families, measured size
`coreTools` is **16 tools** (read_file, write_file, edit, glob, grep, ls, shell, web_search,
web_fetch, read_many_files, write_todos, get_internal_docs, ask_user, enter/exit_plan_mode,
read/list_mcp_resources, activate_skill, update_topic). The declarations file is
**32,928 bytes → ≈8.2k tokens measured** for the whole set, of which **15,037 chars (≈3.8k
tokens) is description prose** — ~235 tokens of prose per tool
([gemini-3.ts](https://github.com/google-gemini/gemini-cli/blob/HEAD/packages/core/src/tools/definitions/model-family-sets/gemini-3.ts)).
Two families exist (`gemini-3`, `default-legacy`) with per-model overrides
([modelFamilyService.ts](https://github.com/google-gemini/gemini-cli/blob/HEAD/packages/core/src/tools/definitions/modelFamilyService.ts)) —
i.e. schema text is treated as a *model-specific* artifact, not a constant.

### OpenCode — per-model tool policy
`model-policy.ts` hides tools by model capability, not by retrieval: GPT-5+ gets `patch` and
loses `edit`/`write`; every other model gets `edit`/`write` and loses `patch`; in full code mode
`glob`, `grep`, `webfetch` are hidden because "Code Mode programs search and fetch through shell
and their `fetch` global, so these tools only add noise"
([model-policy.ts](https://github.com/sst/opencode/blob/HEAD/packages/core/src/tool/model-policy.ts)).
~20 tool plugins under `packages/core/src/tool/plugin/`.

### Goose — Code Mode (3 meta-tools) and a tiny-model mode with **no schemas at all**
- Code Mode replaces all extension tools with `list_functions`, `get_function_details`,
  `execute_javascript`; "Every LLM call includes the 3 meta-tool definitions, plus any tool
  definitions previously discovered"
  ([code mode](https://block.github.io/goose/docs/guides/managing-tools/code-mode)).
- `tiny_model_system.md` is **839 bytes** and defines one protocol: start a line with `$` to run
  a shell command. The tool list is rendered as `- name: description` lines, not JSON Schema
  ([tiny_model_system.md](https://github.com/block/goose/blob/HEAD/crates/goose/src/prompts/tiny_model_system.md),
  [tool_emulation.rs](https://github.com/block/goose/blob/HEAD/crates/oi-kit-local-inference/src/tool_emulation.rs)).
  This is the most radical overhead cut found anywhere: zero schemas, ~250 tokens.
- `toolshim` exists because local models emit text tool calls; a separate interpreter model
  parses them ([tool shim](https://block.github.io/goose/docs/guides/tool-shim)).

---

## 4. Aider — no tool schemas, one edit grammar

Aider sends **no tool definitions**. Editing is a text protocol (SEARCH/REPLACE blocks, whole
file, or unified diff), described once in the system prompt plus a worked example
([edit formats](https://aider.chat/docs/more/edit-formats.html),
[editblock_prompts.py](https://github.com/Aider-AI/aider/blob/HEAD/aider/coders/editblock_prompts.py)).
Cost: ~1.5–2k tokens of format rules + one multi-block example, i.e. roughly the size of two
schemas, for unlimited "tools".

What it gives up is format compliance, and Aider documents the failure modes per model family:
`diff-fenced` exists because "the Gemini family … often fail to conform to the fencing approach";
`udiff` existed for GPT-4 Turbo because other formats triggered "lazy coding" (elided code).
Repo map is a separate, explicitly budgeted cost: `--map-tokens` **defaults to 1k tokens**
([repomap](https://aider.chat/docs/repomap.html)) — a useful precedent for "one knob, one budget".

---

## 5. Codex CLI, and the MCP ecosystem

**Codex** encodes the two-tier design in its type system: `ToolExposure::{Direct, Deferred,
DeferredModelOnly}`, `ToolMode::{CodeMode, CodeModeOnly}`, a `ToolSpec::ToolSearch` variant, and
`Namespace` grouping; MCP servers get their own namespaces with generated descriptions and a
per-server exposure mode ([spec_plan.rs](https://github.com/openai/codex/blob/HEAD/codex-rs/core/src/tools/spec_plan.rs),
[mcp_tool_exposure.rs](https://github.com/openai/codex/blob/HEAD/codex-rs/core/src/mcp_tool_exposure.rs)).
Core tools stay direct (shell + `apply_patch` + plan/update); third-party and MCP tools are
deferred behind search. Codex also has a Code Mode where tools are reached from a JS runtime.

**MCP patterns that recur:**
1. *Namespacing* — `server__tool` / `mcp__server__tool`, so names disambiguate without prose.
   Anthropic reports prefix-vs-suffix naming has "non-trivial effects on our tool-use evaluations"
   ([writing tools](https://www.anthropic.com/engineering/writing-tools-for-agents)).
2. *Server-level gating* — Cline/Roo per-server enable toggles; in Cline's and Roo's UI a disabled
   server "won't load or appear"; Roo warns at 60 enabled MCP tools.
3. *Code-as-interface* — Anthropic's filesystem-of-tools approach turned **150,000 tokens into
   2,000 (−98.7%)** by letting the agent `ls` a `servers/` directory and read only the tool files
   it needs, optionally with a `search_tools(detail_level=…)` tool
   ([code execution with MCP](https://www.anthropic.com/engineering/code-execution-with-mcp)).
   Goose, Codex and Claude Code all now ship variants of this.
4. *Meta-tool discovery* — `list_functions` / `get_function_details` / `tool_search`. Works for
   frontier models; see §9 for why it failed here.

---

## 6. Research: what the measurements actually say

- **Context rot / attention budget.** "As the number of tokens in the context window increases,
  the model's ability to accurately recall information from that context decreases"; the goal is
  "the smallest possible set of high-signal tokens"
  ([context engineering](https://www.anthropic.com/engineering/effective-context-engineering-for-ai-agents)).
  Also: "One of the most common failure modes we see is bloated tool sets that cover too much
  functionality or lead to ambiguous decision points about which tool to use."
- **Tool sprawl is a selection problem, not just a size problem.** Anthropic's 30–50 tool
  degradation threshold; OpenAI's <20 soft limit; Roo's 60 MCP warning. Three independent
  operators converge on tens, not hundreds.
- **Format restriction itself costs accuracy.** "We observe a significant decline in LLMs
  reasoning abilities under format restrictions… stricter format constraints generally lead to
  greater performance degradation"
  ([Let Me Speak Freely?, arXiv:2408.02442](https://arxiv.org/abs/2408.02442)). Relevant because
  `strict: true` and heavy enums/`required` lists are exactly "stricter format".
- **Manus: mask, don't remove.** "Unless absolutely necessary, avoid dynamically adding or
  removing tools mid-iteration" — tool definitions sit near the front of context, so any change
  "will invalidate the KV-cache for all subsequent actions and observations", and referring to
  now-undefined tools "often leads to schema violations or hallucinated actions". Their fix is
  logit masking plus **consistent action-name prefixes** (`browser_*`, `shell_*`) so a whole group
  can be masked without changing the schema text. Also: average input:output ratio ≈100:1
  ([Manus](https://manus.im/blog/Context-Engineering-for-AI-Agents-Lessons-from-Building-Manus)).
  This is the closest external corroboration of the failed `discover_tools` result.
- **Local models specifically.** "Local LLMs consistently underperform… struggling with both tool
  selection from large tool sets and accurate argument generation for complex parameter
  structures"; the fix proposed is *hierarchical orchestration to restrict the number of tools
  required for selection* plus decoupled selection/argument adapters (+46% on Qwen-2.5-7B)
  ([AgentFlux, arXiv:2510.00229](https://arxiv.org/abs/2510.00229)).

---

## 7. Small models (≤4B): which format they actually handle

- **Qwen**: "We recommend using **Hermes-style** tool use for Qwen3 to maximize function calling
  performance"; the chat template injects the JSON tool list into the system prompt and the model
  emits `<tool_call>{"name":…, "arguments":…}</tool_call>`; stopword/ReAct-style templates are
  explicitly discouraged for reasoning models
  ([Qwen function calling](https://qwen.readthedocs.io/en/latest/framework/function_call.html)).
- **Liquid LFM**: definitions go in the system prompt between `<tools>`/`</tools>`; calls are
  `<|tool_call_start|>[fn(arg="x")]<|tool_call_end|>` (Pythonic by default, JSON on request). LFM
  documents deferred loading *in the chat template*: `"defer_loading": True` leaves the definition
  out of the system prompt while the tool stays in `tools`, one always-loaded `search_tools`
  returns matches as `tool_reference` parts rendered as `<additional_tools>`
  ([LFM tool use](https://docs.liquid.ai/lfm/key-concepts/tool-use)).
- **SmolLM3**: the template carries **two** tool sections, "XML Tools and Python Tools"; "this
  specific categorization proved beneficial in our experiments for the model's accurate
  interpretation of tool definitions in each format"
  ([SmolLM3](https://huggingface.co/blog/smollm3)).
- **Goose's tiny-model mode** is the existence proof that a 1–2B model can work with *no* schemas
  at all when the action space is one shell — but that only holds because the "schema" collapsed
  to `$ <command>`.

Convergent answer to "flat vs nested, enums, required vs optional": every small-model-native
format above is **flat, single-level, string-and-scalar argument maps**, with `required` used
sparingly and enums kept to 2–4 values. Nested objects appear only in frontier-tuned formats
(Anthropic `input_examples` nested case costs ~2× a flat example). AgentFlux names "complex
parameter structures" as the specific local-model failure. There is no published ablation
isolating "enum vs free string for 4B models"; the strongest available proxies are
format-restriction degradation (2408.02442) and the flat Hermes/LFM templates that small models
are actually trained on.

---

## 8. Comparison table

| Harness | Tools offered | Def. cost (approx) | Key mechanism | What they gave up |
|---|---|---|---|---|
| Claude Code | ~20 built-in + MCP | unpublished; MCP ≈11k/server | native JSON; `defer_loading` + 3–5 always-on; `REPL`/Code Mode; 25k output cap | one discovery turn; long descriptions; MCP schemas opaque |
| Anthropic API | user-defined | 55k for 5 servers | tool_search (regex/BM25), `cache_control` on last tool, `input_examples` 100–200 tok | discovery turn; must still *send* all defs |
| OpenAI | <20 recommended | strict mode adds boilerplate | native tools + `strict`; tools billed as input; tool search for deferral | strict requires all-required + `additionalProperties:false` |
| Cline | 9 (presets 1–9) | ~5.9k desc. prose / 9 tools | native JSON; presets; mode gating | very verbose descriptions |
| Roo | ~20, mode-filtered | `read_file` ≈1.9k alone | native-only ("Do not include XML"); mode groups; 60-MCP warning | whole groups vanish per mode; no XML fallback for weak models |
| Gemini CLI | 16 | 32.9 KB ≈8.2k (**measured**) | per-model families (`gemini-3` vs legacy) | duplicated declaration sets to maintain |
| OpenCode | ~20 plugins | per-tool, small | model policy hides edit/write vs patch; code-mode hides glob/grep/webfetch | per-model policy matrix |
| Codex CLI | core few + deferred MCP | namespaced | `ToolExposure` direct/deferred, namespaces, ToolSearch, Code Mode | discovery turn for long tail |
| Goose | all extensions, or 3 | 3 meta-tools; tiny mode 839 B | Code Mode; `$`-protocol for tiny models; toolshim | code-mode loses images/binary |
| Aider | 0 | ~1.5–2k prompt + 1k repo map | edit-format grammar instead of tools | format compliance; per-model format zoo |

---

## 9. Synthesis — techniques that cut first-prompt tokens *without* removing tools

Ranked by evidence strength. Each is compatible with "keep the offer set constant", which the
failed experiment shows is mandatory for these models.

**1. Make each schema smaller in bytes (strong, directly measured).**
The spread between harnesses is 2–3×: Gemini's 16 tools ≈8.2k tokens vs Cline's 9 tools ≈5.9k
tokens of prose. Concretely: cap description prose at ~200–250 tokens/tool (Gemini's ~235 is the
observed production median; Anthropic's "3–4 sentences" lands in the same range when written
tightly); keep parameter counts at 3–5 (Gemini `read_file` has 3; Codex `shell` has `cmd` +
`workdir` + `timeout_ms`); drop `input_examples` unless a tool is nested or format-sensitive
(100–200 tokens each, [define tools](https://docs.claude.com/en/docs/agents-and-tools/tool-use/define-tools));
and drop enums with >4 values in favour of a described string, since stricter constraints
measurably hurt (§6). For a 6k-token budget this alone is the 1.5–2× lever.

**2. One tool per verb-group with an action enum — but only for read-only families (medium).**
Anthropic states consolidation "reduce[s] selection ambiguity" and recommends `create_pr` /
`review_pr` / `merge_pr` → one tool with an action parameter
([define tools](https://docs.claude.com/en/docs/agents-and-tools/tool-use/define-tools)). Every
surveyed harness independently converged on a tiny verb set: Claude Code ~20, Gemini 16, Cline 9,
Codex core ≈2–4. Counter-evidence: no published controlled study for ≤4B, and enum branches make
one description cover N behaviours, which is where small models confuse arguments. Practical
compromise visible in the wild (Cline, Gemini CLI): merge *similar-read* tools (`read_file` +
`read_many_files`) and keep *write/edit* separate, because edit semantics differ per model family
(OpenCode literally switches `edit`/`write` vs `patch` per model).

**3. Two-tier: always-on core + deferred long tail, with the *core* tier sized to the model
(medium-strong).** Anthropic: "Keep your 3–5 most frequently used tools non-deferred." Codex:
`ToolExposure::Direct` vs `Deferred`. Cline: act/plan/search/minimal presets. Roo: per-mode
groups. This is materially different from full discovery and is the design most likely to survive
the internal failure: the model never needs a discovery turn for the tools it uses 90% of the
time, so `discover_tools` only fires for MCP/long-tail. The measured evidence for the *split* is
absent; the measured evidence for *full* deferral on 4B is your own −29/−25 pts.

**4. Co-locate rules with the tool, keep one short global section (medium).**
Roo's global tool-use block is 428 bytes and the rest lives in per-tool schemas; Gemini CLI
likewise has a ~4.6 KB general system prompt and per-tool descriptions; Aider is the opposite pole
— one ~2k-token grammar block, zero schemas. No published A/B for small models, but the
"schema-is-the-prompt" fact matters for local inference: llama.cpp chat templates serialize the
tool JSON *into* the system message (Qwen/Hermes, LFM `<tools>`), so a separate "tool usage guide"
is a second copy of information the schema already carries. Duplicated rules are the cheapest
thing to cut — there is no format-compliance gain from saying it twice.

**5. Namespace and prefix action names (medium, cheap).** Anthropic: namespacing "can help
delineate boundaries between lots of tools", and prefix-vs-suffix choice measurably changes
evaluation results ([writing tools](https://www.anthropic.com/engineering/writing-tools-for-agents)).
Manus goes further: consistent `browser_*` / `shell_*` prefixes let them mask whole groups at
decode time without touching the schema text — the only technique found that reduces the *effective*
action space while keeping the prompt byte-identical and the KV cache warm.

**6. Cache the prefix and never reorder (strong, mechanical).** `cache_control` on the last tool;
"Modifying tool definitions → entire cache" invalidated; deferred tools append inline so the
prefix survives ([prompt caching](https://docs.claude.com/en/docs/agents-and-tools/tool-use/tool-use-with-prompt-caching)).
Manus: keep the prefix byte-stable, no timestamps at the top, deterministic JSON key order. For a
local engine this is prefill time, and your own numbers (75.5% → 55.8% hit rate when tools moved)
show how expensive a moving prefix is. This is also the argument *against* per-turn tool routing
as implemented: `ToolRoute::ordered_tools` append-only ordering is the right instinct; anything
that inserts or reorders mid-prefix is not.

**7. Compress via code-execution for the long tail (strong evidence, high engineering cost).**
Anthropic 150k → 2k tokens (−98.7%); Goose 3 meta-tools; Codex and Claude Code both ship Code
Mode. Not viable as a first step for a 4B model that already fails to *find* tools, but viable as
the MCP-only tier later: expose one `run_js`/`run_shell` over MCP servers rather than 50 schemas.

**8. Do not rely on retrieval to replace schemas (negative evidence, strong).** Internal: −29 pts
(4B), −25 pts (1.7B), prefill doubled. External corroboration: Manus abandoned dynamic tool
add/remove for cache and confusion reasons; AgentFlux still needs hierarchical restriction plus
fine-tuning; Anthropic's own deferral keeps 3–5 tools resident and depends on a model that can
search well. If retrieval is used at all, it must be *additive* (append a discovered tool after
the core block) and never subtractive.

---

## 10. Direct answers to the five questions

1. **Cheaper schemas without fewer schemas:** short descriptions (~200–250 tokens, 3–5 params),
   no `input_examples` unless nested, minimal enums, `additionalProperties:false` only where it
   buys grammar (it costs tokens and strictness has a measured accuracy cost), flat parameter
   maps, and verb-grouped tools where branches are homogeneous. Measured spread today: ~235
   tokens of prose/tool (Gemini) vs ~650 (Cline).
2. **Static prompt vs schema:** the split is real for frontier APIs (OpenAI moves examples to
   `# Examples` in the system prompt; Anthropic pushes detail into descriptions) but collapses
   for local models, where the template renders the schema into the system prompt anyway. Keep
   one global paragraph (Roo's is 428 bytes) and put everything else in the tool.
3. **Two-tier core+deferred:** Anthropic (3–5 resident), Codex (`Direct`/`Deferred`), Cline
   presets, Roo modes. No published measurement of the split's accuracy effect; the failure mode
   to avoid is deferring anything the model needs in the common path.
4. **Consolidation:** Anthropic recommends it explicitly; Claude Code (20), Gemini (16), Cline
   (9), Codex (≈4) all sit far below Roo's ~20. No ≤4B ablation exists; the mechanism (fewer
   ambiguous choices) is well supported, the exact N is not.
5. **MCP at 50+ tools:** namespacing, per-server opt-in/gating, a 60-tool UI warning (Roo), and
   ultimately code-execution or tool-search for the server tier. Cost anchor: ~11k tokens per
   MCP server (Anthropic's 55k/5).