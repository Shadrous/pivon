# Context and Long-Term Memory Techniques in Open-Source Agent Harnesses (for small models / small windows)

Research date: 2026-11-20. Scope: what is beyond Piertanova's current design (sliding window with protocol-complete tool groups, token accounting, background summarization, byte-stable prefix with the environment block moved into the latest user message, scoped explicit memories, `memory` tool, user-reviewed memory candidates). Every claim below has a URL; claims fetched only via search-result summaries (not the primary page) are marked "(secondary)".

## 1. Context compaction: how harnesses compact context, and masking vs summarization evidence

### Takeaway
The strongest published evidence (JetBrains, SWE-bench Verified) says plain observation masking (replace old tool outputs with a placeholder, keep the agent's reasoning/actions) halves cost and matches LLM summarization on solve rate; a hybrid (mask first, summarize rarely) is cheapest. Production harnesses converge on two layers: cheap tool-output pruning that protects the most recent tool outputs, plus a threshold-triggered handoff summary that keeps recent user messages verbatim and triggers rarely so prefix caching survives between compactions.

### Cited Findings
- **JetBrains study ("The Complexity Trap", arXiv 2508.21433, v1 2025-08-29, v3 2025-10-27):** compared observation masking vs LLM summarization in SWE-agent on SWE-bench Verified across five model configurations, plus a generality check on OpenHands. Masking "halves cost relative to the raw agent" and matches or slightly exceeds summarization solve rate. The v3 hybrid cuts cost a further 7% vs masking and 11% vs summarization. — [arXiv 2508.21433](https://arxiv.org/abs/2508.21433)
- The JetBrains Research blog write-up (Dec 2025) returned HTTP 403 in this session, so its trajectory-elongation details (summaries hiding failure signals, making agents run longer) were not verified here. — [JetBrains blog](https://blog.jetbrains.com/research/2025/12/efficient-context-management/)
- **OpenHands LLM-summarizing condenser (blog 2025-04-09):** once history passes a threshold, older events are replaced with a summary of user goals, progress, remaining work, critical files and failing tests; recent events stay intact. Because it triggers only at a set size, prompt caching keeps working between condensations. Results on a SWE-bench Verified subset: ~54% solved vs 53% baseline, up to 2x lower per-turn cost; cost grows linearly instead of quadratically. Trade-off: extra turns spent condensing. — [OpenHands blog](https://openhands.dev/blog/openhands-context-condensensation-for-more-efficient-ai-agents)
- OpenHands SDK `LLMSummarizingCondenser` takes `max_size` (trigger, example 10 events) and `keep_first` (events always kept, example 2: system prompt and first user message); custom condensers extend `RollingCondenser`/`CondenserBase`. The docs page documents only this condenser; the other OpenHands condensers (observation masking, amortized forgetting, recent events, LLM attention, structured summary, browser output, pipeline) were not confirmed from primary pages in this session. — [OpenHands SDK docs](https://docs.openhands.dev/sdk/guides/context-condenser)
- **Codex CLI:** manual `/compact`; auto-compaction when usage exceeds `model_auto_compact_token_limit` (model-dependent defaults, e.g. 180k/244k). New history = initial context + recent user messages (up to ~20k tokens) + a summary produced by a "CONTEXT CHECKPOINT COMPACTION" handoff prompt; a prefix tells the next model to build on prior work. Uses a 95% `effective_context_window_percent`, retries with backoff, and warns that repeated compactions reduce accuracy. Source files: `codex-rs/core/src/compact.rs`, `codex-rs/core/templates/compact/`. — [badlogic gist, 2025-12-02 (secondary compilation of source)](https://gist.github.com/badlogic/cd2ef65b0697c4dbe2d13fbecb0a0a5f)
- Newer Codex versions reportedly compact server-side into an opaque encrypted blob for OpenAI models; sources disagree. — [Daniel Vaughan, 2026-04-14 (secondary)](https://codex.danielvaughan.com/2026/04/14/context-compaction-deep-dive-codex-cli-claude-code-opencode/)
- **OpenCode:** auto-compaction when tokens exceed context limit minus output limit; a hidden compaction agent writes a summary message and then a "Continue if you have next steps" message is added. Separately, **tool-output pruning** scans backward, protects the last 40k tokens of tool output (`PRUNE_PROTECT`) and only prunes when more than 20k tokens are prunable (`PRUNE_MINIMUM`) — batching prunes so the cache is not invalidated every turn. — [badlogic gist](https://gist.github.com/badlogic/cd2ef65b0697c4dbe2d13fbecb0a0a5f)
- **Claude Code:** manual `/compact` with optional instructions; auto-compaction near ~95% capacity; summary covers accomplishments, work in progress, files, next steps and user constraints. — [badlogic gist](https://gist.github.com/badlogic/cd2ef65b0697c4dbe2d13fbecb0a0a5f)
- **Amp (Sourcegraph):** no auto-compaction; "handoff" (a secondary model extracts what is relevant to a user-stated next goal into a fresh thread), fork, edit/restore, and thread references. — [badlogic gist](https://gist.github.com/badlogic/cd2ef65b0697c4dbe2d13fbecb0a0a5f)
- **Gemini CLI:** reported 50% default compression threshold, ~30% tail preserved verbatim, structured 7-section XML summary, two passes (summarize then self-critique). Single secondary source; not verified against source code. — [Daniel Vaughan (secondary)](https://codex.danielvaughan.com/2026/04/14/context-compaction-deep-dive-codex-cli-claude-code-opencode/)
- **Anthropic guidance (2025-09-29):** compaction should be tuned for recall first, then precision; keep architectural decisions and unresolved bugs, drop redundant tool output; "tool result clearing" is the lightest form of compaction. — [Anthropic engineering](https://www.anthropic.com/engineering/effective-context-engineering-for-ai-agents)
- **Aider repo map:** a ranked map of files and key symbols sent with each request; graph ranking over file dependency edges; `--map-tokens` default 1k; the map grows substantially when no files are in the chat. — [Aider docs](https://aider.chat/docs/repomap.html)

### Inferences
- For Piertanova, the cheapest step beyond the current sliding window is observation masking inside the kept window: replace old `search`/`knowledge_search` tool results with a stub (title + URL list or "result elided; N sources") while keeping assistant tool calls and final answers. That matches the JetBrains result and Manus's "restorable compression" (below), and the evidence (`sources_json`) is already stored separately so the stub can be restored.
- Batch masking (OpenCode's protect/minimum thresholds) rather than masking a little every turn; each mask edit invalidates the llama.cpp KV cache from that point, so infrequent large prunes preserve prefix reuse.
- Keep recent user messages verbatim across a summary (Codex keeps ~20k tokens of them; at 16K context, a proportional budget would be a few hundred to ~2k tokens).
- Repeated summaries degrade accuracy (Codex warning); prefer masking first and summarizing only when masking is insufficient (the JetBrains hybrid).

### Gaps
- JetBrains blog numbers (exact solve rates, trajectory elongation) could not be fetched (403).
- Primary source for Gemini CLI `chatCompression` threshold, Cline's context truncation and Goose's auto-compact were not fetched; only a secondary source for Gemini CLI.
- Aider's chat-history summarization (`--max-chat-history-tokens`, weak model summarizer) is not documented on the repo-map page; not verified here.
- No study found testing masking vs summarization specifically with 1.7B–4B models or 16K windows; all evidence is from frontier-model coding agents.

## 2. Context engineering principles from practitioners, and which are adoptable locally

### Takeaway
Manus, Chroma and Anthropic agree: performance degrades as context grows even on trivial tasks, so keep context small and high-signal; keep the prefix stable and append-only for cache hits; constrain tools by masking rather than removing; push bulky content to external storage with restorable references; and recite goals at the end of context. Most of these are directly adoptable in a local llama.cpp harness, and some (logit masking, prefill) are easier locally than via hosted APIs.

### Cited Findings
- **Manus (Yichao "Peak" Ji, 2025-07-18):** KV-cache hit rate is "the single most important metric"; average input:output ratio ~100:1; cached vs uncached input is 10x cheaper on Claude Sonnet; typical task ~50 tool calls. Rules: no precise timestamps in the system prompt; append-only context; deterministic serialization (JSON key order can break caching); explicit cache breakpoints; session-ID routing for self-hosted prefix caching. — [Manus blog](https://manus.im/blog/Context-Engineering-for-AI-Agents-Lessons-from-Building-Manus)
- **Manus "mask, don't remove":** adding/removing tools mid-loop invalidates the cache and confuses the model when earlier turns reference tools now undefined. Manus masks token logits via a state machine and uses response prefill for Auto/Required/Specified function-calling modes; consistent tool-name prefixes (`browser_`, `shell_`) let it restrict to a tool group. — [Manus blog](https://manus.im/blog/Context-Engineering-for-AI-Agents-Lessons-from-Building-Manus)
- **Manus file system as memory / restorable compression:** drop page content but keep its URL, drop document text but keep its path. — [Manus blog](https://manus.im/blog/Context-Engineering-for-AI-Agents-Lessons-from-Building-Manus)
- **Manus recitation:** the agent rewrites a `todo.md`, putting goals at the end of context to counter lost-in-the-middle and goal drift over ~50 calls. — [Manus blog](https://manus.im/blog/Context-Engineering-for-AI-Agents-Lessons-from-Building-Manus)
- **Manus keep errors in:** leave failed actions and stack traces in context so the model updates and avoids repeating them. — [Manus blog](https://manus.im/blog/Context-Engineering-for-AI-Agents-Lessons-from-Building-Manus)
- **Manus few-shot ruts:** repetitive action/observation pairs cause drift (20-resume batch example); add controlled variation in serialization and phrasing. — [Manus blog](https://manus.im/blog/Context-Engineering-for-AI-Agents-Lessons-from-Building-Manus)
- **Chroma "Context Rot" (2025-07-14):** 18 LLMs (GPT-4.1, Claude 4, Gemini 2.5, Qwen3 incl. Qwen3-8B). Lower question–needle similarity degrades faster with length; one distractor already hurts and four compound it; shuffled haystacks beat logically ordered ones across all 18 models; on LongMemEval, focused prompts (~300 tokens) scored significantly higher than full prompts (~113k tokens) for all models; even repeating words degrades with length (25–10,000 words). — [Chroma research](https://www.trychroma.com/research/context-rot)
- **Anthropic (2025-09-29):** smallest set of high-signal tokens; system prompt at the "right altitude"; token-efficient, minimally overlapping tools; just-in-time retrieval via lightweight references; structured note-taking outside the window (NOTES.md, Pokémon example across thousands of steps); sub-agents returning 1,000–2,000-token summaries; file-based memory tool (beta with Sonnet 4.5). — [Anthropic engineering](https://www.anthropic.com/engineering/effective-context-engineering-for-ai-agents)

### Inferences
- Piertanova already follows the stable-prefix rule; routing (`core/src/routing.rs`) that changes the tool schema set per request conflicts with Manus's "mask, don't remove" for cache reuse whenever the selected set changes between messages. A local alternative is to keep a fixed schema set and constrain via llama.cpp grammar/logit restrictions, or to only vary tools at session boundaries. This is a measurable trade-off (fewer schema tokens for a small model vs. cache hits), worth an eval.
- Chroma's distractor finding argues against injecting many loosely relevant memories or search snippets for a 4B model: fewer, more relevant items beat more items.
- Recitation is cheap: append a short "current goal / open steps" line near the end of the request for multi-step tool loops (request-only, like the environment block), which does not break the prefix.
- Keeping failed tool calls and their error messages (rather than removing them) is consistent with the existing loop guard's short "use the earlier result" messages.

### Gaps
- No primary measurement of Manus-style logit masking vs. tool removal on small local models was found.
- Chroma tested Qwen3-8B among others but did not isolate small-model behaviour in the summary obtained.

## 3. Long-term memory systems: what to store, update/conflict resolution, retrieval, benchmarks and critiques

### Takeaway
Systems split into (a) agent-editable pinned memory (Letta/MemGPT core memory blocks plus archival search), (b) extract-then-reconcile pipelines (mem0: LLM extracts candidate facts and decides ADD/UPDATE/DELETE/NOOP against retrieved similar memories), (c) temporal knowledge graphs (Zep/Graphiti), and (d) self-linking notes (A-MEM). Benchmark claims on LoCoMo are heavily disputed; a plain filesystem agent (74%) and full-context baselines (~73%) match or beat dedicated memory products, and LongMemEval shows ~30% accuracy drops for assistants on sustained interactions, with knowledge updates and temporal reasoning as hard categories.

### Cited Findings
- **mem0 paper (arXiv 2504.19413, 2025-04-28):** dynamically extracts, consolidates and retrieves salient facts; graph variant adds relations. On LoCoMo: 26% relative LLM-judge gain over OpenAI memory; graph variant ~2% higher than base; vs full context, 91% lower p95 latency and >90% token savings. — [arXiv 2504.19413](https://arxiv.org/abs/2504.19413)
- The ADD/UPDATE/DELETE/NOOP reconciliation step is described in the full paper; not confirmed from the abstract page fetched in this session. — [arXiv 2504.19413](https://arxiv.org/abs/2504.19413)
- **Zep/Graphiti (arXiv 2501.13956, 2025-01-20):** temporally aware knowledge graph engine; DMR 94.8% vs MemGPT 93.4%; LongMemEval accuracy up to +18.5% and 90% lower latency vs baselines. — [arXiv 2501.13956](https://arxiv.org/abs/2501.13956)
- **Zep's critique of mem0:** Zep claims it beats mem0 by ~10% on mem0's own benchmark and that mem0 ran Zep's searches sequentially; Zep corrected its own score to 75.14% ± 0.17; a full-context baseline (~73% J) beat mem0's best graph setup (~68% J). mem0's CTO countered that Zep's real score is 58.44% because Zep included the adversarial category. — [Zep blog](https://blog.getzep.com/lies-damn-lies-statistics-is-mem0-really-sota-in-agent-memory/) (secondary summary; primary page not opened)
- An independent audit reports the LoCoMo LLM judge accepts up to 63% of deliberately wrong answers. — [locomo-audit (secondary)](https://github.com/dial481/locomo-audit)
- **Letta filesystem benchmark (Aug 2025):** an agent with conversation histories in files, grep + semantic file search + open/close, using gpt-4o-mini, scored 74.0% on LoCoMo vs mem0's reported 68.5% best graph variant. — [Letta research](https://www.letta.com/research/); [Letta blog source copy](https://github.com/lhl/agentic-memory/blob/main/benchmarks/sources/letta-blog-benchmarking.md) (secondary)
- **Letta memory blocks:** core memory is a set of editable, individually persisted blocks (with `block_id`) pinned in the context window at all times. **Sleep-time compute:** background agents reflect on conversation history and rewrite memory blocks ("learned context"); Letta Code calls it "dreaming" (`/sleeptime`). — [Letta memory blocks](https://www.letta.com/blog/memory-blocks/); [letta-code](https://github.com/letta-ai/letta-code) (secondary summary)
- **A-MEM (arXiv 2502.12110, 2025-02-17, rev. 2025-10-08):** each memory becomes a note with contextual description, keywords and tags; links are generated to similar past notes; adding a memory can update existing notes' descriptions ("memory evolution"); evaluated on six foundation models. — [arXiv 2502.12110](https://arxiv.org/abs/2502.12110)
- **LongMemEval (arXiv 2410.10813, ICLR 2025):** 500 questions across information extraction, multi-session reasoning, temporal reasoning, knowledge updates and abstention; ~30% accuracy drop for commercial assistants and long-context LLMs; proposed optimizations: session decomposition (value granularity), fact-augmented key expansion (index by extracted facts), time-aware query expansion. — [arXiv 2410.10813](https://arxiv.org/abs/2410.10813)
- **2026 benchmarks on memory updating/forgetting:** Memora finds frequent reuse of obsolete memories and failures to reconcile evolving memories; AlpsBench finds memory updating hits a ceiling even for the strongest models; PerMem-Bench proposes session-level storage gating (skip memory writes for transient sessions). — [Memora arXiv 2604.20006](https://arxiv.org/html/2604.20006v1); [AlpsBench](https://www.alphaxiv.org/abs/2603.26680.md); [PerMem-Bench](https://arxiv.org/pdf/2605.25535.pdf) (all via search summaries)

### Inferences
- Piertanova's user-reviewed candidate pipeline is a stricter version of mem0's extract step; what it lacks relative to mem0/Zep is an explicit reconcile step: when a candidate arrives, retrieve similar saved memories and propose UPDATE/supersede instead of a second ADD. This addresses the knowledge-update weakness LongMemEval and Memora highlight. Zep's temporal validity (keep the old fact with an end date) maps onto existing "content-free lineage".
- LongMemEval's "fact-augmented key expansion" and "time-aware query expansion" are cheap to adopt in the existing RAG index for conversation history (index extracted facts + timestamps alongside chunks).
- Given the LoCoMo disputes and the filesystem/full-context results, Piertanova should not adopt a graph memory product on benchmark grounds; simple, inspectable stores with good retrieval are competitive.
- PerMem-Bench's storage gating mirrors a simple heuristic: don't extract candidates from small-talk/one-off sessions (routing already detects small talk).

### Gaps
- LangMem (LangChain), Cognee, Khoj and Open WebUI memory were not researched from primary sources in this session (tool-call budget). From general knowledge (unverified here): Open WebUI injects user-saved memories via retrieval; LangMem offers hot-path memory tools plus background extraction with "semantic/episodic/procedural" types. Treat as leads only.
- Absolute mem0 LoCoMo scores and its reconcile prompt were not confirmed from the primary paper body.
- No LoCoMo/LongMemEval results specific to 1.7B–4B models were found.

## 4. Memory injection: always vs retrieved, how much, formatting, small-model evidence

### Takeaway
Two patterns dominate: always-pinned small memory (Letta core blocks, Claude Code CLAUDE.md loaded upfront) and per-query retrieval of a few items (mem0, Zep, archival memory, just-in-time tools). Evidence (Chroma distractors, LongMemEval focused vs full, PersistBench leakage/sycophancy) says injecting less, more relevant memory is better and that injected memories can actively harm unrelated answers. No small-model-specific evidence was found.

### Cited Findings
- Letta pins core memory blocks in context at all times and leaves the rest in searchable archival storage. — [Letta memory blocks](https://www.letta.com/blog/memory-blocks/)
- Claude Code loads CLAUDE.md upfront and retrieves everything else just in time via glob/grep (hybrid). — [Anthropic engineering](https://www.anthropic.com/engineering/effective-context-engineering-for-ai-agents)
- Focused ~300-token prompts beat ~113k-token full histories on LongMemEval for all 18 models; a single distractor reduces accuracy. — [Chroma research](https://www.trychroma.com/research/context-rot)
- mem0's retrieval-based injection used >90% fewer tokens than full context on LoCoMo. — [arXiv 2504.19413](https://arxiv.org/abs/2504.19413)
- **PersistBench (arXiv 2602.01146, 2026):** identifies cross-domain leakage (injecting long-term memories where inappropriate) and memory-induced sycophancy; across 18 frontier and open-weight models, most had >90% failure on the sycophancy test. — [PersistBench](https://arxiv.org/html/2602.01146) (via search summary)
- PersonaMem (2025): frontier models reached only ~50% on multiple-choice personalization tasks. — [search summary listing](https://arxiv.org/html/2604.20006v1) (secondary; PersonaMem primary not opened)

### Inferences
- For Piertanova's 16K window and 4B model: keep a tiny always-on block (a handful of high-confidence global memories, capped tokens), and retrieve project/session memories per query with a strict top-k and similarity floor; skip memory injection entirely for routes classified as small talk/arithmetic (matching the "no tools" route).
- Put injected memories in a clearly delimited, labelled block with provenance/date so the model can treat them as background, and instruct it to use them only when relevant (mitigates PersistBench leakage). Place the retrieved block in the request-only area (like the environment block) so the system prompt prefix stays byte-identical.
- Memory text that varies per query must not go in the system prompt, or KV reuse is lost.

### Gaps
- No controlled study found on optimal injected-memory count or format for 1–4B models.
- Exact injection formats used by Open WebUI/mem0 integrations were not verified here.

## 5. Local-specific: KV cache reuse in llama.cpp / MLX and harness designs that exploit it

### Takeaway
llama-server provides prompt caching on by default, chunk reuse via KV shifting (`--cache-reuse`), a RAM prompt cache that stores idle slots (`--cache-ram`, `--cache-idle-slots`), context checkpoints (needed for SWA/recurrent models where the cache cannot be truncated arbitrarily), slot save/restore to disk, and slot selection by prompt similarity. Harnesses exploit these by keeping an append-only, byte-stable prefix and pruning infrequently.

### Cited Findings
- `--cache-prompt` default enabled; `/completion` `cache_prompt` default true — only the differing suffix is processed; logits may not be bit-identical across batch sizes. — [llama.cpp server README](https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md)
- `--cache-reuse N` (default 0, disabled): minimum chunk size to reuse via KV shifting, requires prompt caching; per-request `n_cache_reuse`. This lets the server reuse matching chunks after an edited region instead of reprocessing everything after the first difference. — [llama.cpp server README](https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md)
- `--cache-ram N` (MiB, help text says default 8192) and `--cache-idle-slots` (default enabled, requires cache-ram): idle slot states are saved to a RAM prompt cache when a new task arrives. — [llama.cpp server README](https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md)
- `--ctx-checkpoints`/`--swa-checkpoints N` (default 32 per slot) and `--checkpoint-min-step` (default 8192 tokens): context checkpoints for models whose cache cannot be partially reused; `--swa-full` (default false) uses a full-size SWA cache. — [llama.cpp server README](https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md)
- `--slot-save-path` enables saving slot KV cache to disk (endpoints not visible in the fetched portion of the README). — [llama.cpp server README](https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md)
- `--slot-prompt-similarity` (default 0.10) chooses which slot a request reuses; `id_slot` pins a request to a slot; `-np` parallel slots (default auto) with unified KV. — [llama.cpp server README](https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md)
- `--context-shift` (default disabled) and `--keep N`/`n_keep` (tokens of initial prompt kept when shifting). — [llama.cpp server README](https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md)
- Manus: for self-hosted engines enable prefix caching and route a session consistently to the same worker (session IDs). — [Manus blog](https://manus.im/blog/Context-Engineering-for-AI-Agents-Lessons-from-Building-Manus)
- OpenHands: trigger condensation only at a threshold so caching works between condensations. — [OpenHands blog](https://openhands.dev/blog/openhands-context-condensensation-for-more-efficient-ai-agents)

### Inferences
- Hybrid Qwen3.5 (recurrent `ssm_*` layers) cannot roll back recurrent state to an arbitrary prefix; reuse after an edit depends on context checkpoints. Mid-history edits (masking an old tool result, inserting a summary) therefore cost more than on pure-attention models; schedule edits rarely and close to the end, and consider placing the summary at a fixed position right after the system prompt so only one rewrite point exists.
- `--slot-save-path` + slot restore could persist a session's processed prefix across sleep mode (engine is terminated on sleep), making the first message after wake cheaper. Needs measurement on M1 (disk size of a 16K KV for a 4B model at q8_0).
- Pin each conversation to a slot (`id_slot`) when running more than one slot so background summarization/candidate extraction requests don't evict the chat slot's cache; or rely on `--cache-ram` idle-slot caching (verify it is active in the pinned b12387 build).
- `--cache-reuse` with a modest chunk size (e.g. 256) could recover much of the cache after a mid-history mask edit on attention-only models; effect on hybrid models unknown.

### Gaps
- Slot save/restore endpoint details and behaviour for hybrid/recurrent models were not visible in the fetched README section.
- MLX/oMLX prefix-cache mechanics were not researched in this session; the project's own benchmark (docs/benchmarks, 2026-11-13) already records oMLX's stronger prefix reuse.
- No published harness found that uses llama.cpp slot persistence for conversational assistants.
