# Learning-over-time mechanisms in open-source assistant and memory frameworks

Research notes, 2026-11-20. Scope: what Letta/MemGPT, LangMem, mem0, Zep/Graphiti, Hermes Agent, OpenClaw, smolagents, AG2 Teachability, Open WebUI, LibreChat and Khoj learn from use; the signal; when it runs; storage, review, bounds, versioning and revert; evidence; and how well each works on small (≤4B) local models. Vendor claims are marked "(vendor claim)". Transfer context: Piertanova runs ≤4B models on llama.cpp, keeps content on-device, never asks users to run evals, already has a background memory-candidate extractor with user review, and plans a content-free failure journal with bounded learned fixes.

Source limits: about 17 searches/fetches. Several pages gave only abstracts or partial docs, so some details are in Gaps. Two items (mem0's original ADD/UPDATE/DELETE/NOOP loop and AG2 Teachability's memo types) are partly from the published paper or docs as I know them and are marked as such.

## Hermes Agent (Nous Research): how does it create and refine skills from experience? What triggers a write, how are skills curated/pruned, what models does it target?

### Takeaway
Hermes learns two things: small always-in-context memory files (agent notes plus a user profile, hard character caps) and on-demand procedural "skills" (SKILL.md files). Both are written by the model through tools, in the foreground or in a background review after a turn, with no numeric triggers. Writes go straight to disk by default; an opt-in approval gate stages them. The docs warn that models under ~30B often claim a save they never made, and recommend the approval gate for "small models that misjudge what they learned."

### Cited Findings
- **Skill write triggers:** the system prompt asks the agent to save a workflow in three cases: a multi-step workflow worth repeating, an error or dead end where it found a working path, and a user correction of its approach. The docs give no numeric thresholds (tool-call counts, error counts). — [Hermes skills docs](https://hermes-agent.nousresearch.com/docs/user-guide/features/skills)
- `/learn` turns a described workflow, local directory, URL or document into a skill on request. A background review "can suggest or stage skill changes after a session." — [Hermes skills docs](https://hermes-agent.nousresearch.com/docs/user-guide/features/skills)
- **`skill_manage` actions:** `create` (full SKILL.md), `patch` (targeted edit, "preferred for updates"), `patch` with `content` (full rewrite; `edit` is the legacy alias), `delete`, `write_file`/`remove_file` for supporting files. A batch with a mismatched field is rejected before any operation runs. — [Hermes skills docs](https://hermes-agent.nousresearch.com/docs/user-guide/features/skills)
- **Curation rules:** skills should be "lessons, not logs"; incident narration, PR/issue numbers, dates and quoted chat don't belong. An advisory, non-blocking linter warns on PR-number-dense bodies, more than 60 reference files, or a SKILL.md body over ~24k characters. A "curator" consolidates and maintains skills; `hermes curator lock <skill>` protects one, and project skills are excluded from curator changes. User-modified bundled skills are skipped on sync, detected by content hash. — [Hermes skills docs](https://hermes-agent.nousresearch.com/docs/user-guide/features/skills)
- **Storage and versioning:** `~/.hermes/skills/<category>/<name>/SKILL.md` with YAML frontmatter (name, description, optional version, platforms, metadata), compatible with the agentskills.io format. Folders: `references/`, `templates/`, `scripts/`, `examples/`, `assets/`. `.hub/lock.json` records provenance and hashes for hub installs. Versioning is only a `version` field plus hash drift detection; the docs describe no history or rollback. — [Hermes skills docs](https://hermes-agent.nousresearch.com/docs/user-guide/features/skills)
- **Review gate:** `skills.write_approval` defaults to `false`. When `true`, every `skill_manage` write (background review included) is staged under `~/.hermes/pending/skills/` and handled with `/skills pending|diff|approve|reject`. The gate does not cover edits through generic file tools or the terminal. — [Hermes skills docs](https://hermes-agent.nousresearch.com/docs/user-guide/features/skills)
- **Security:** hub installs go through a built-in scanner; a `dangerous` verdict blocks install and `--force` can't override it. Dangerous project skills are quarantined. `skills.guard_agent_created` scans content but is not an approval gate. — [Hermes skills docs](https://hermes-agent.nousresearch.com/docs/user-guide/features/skills)
- **Memory files:** `MEMORY.md` (agent notes: environment facts, conventions, lessons) is capped at 2,200 characters (~800 tokens). `USER.md` (preferences, style) is capped at 1,375 characters (~500 tokens). Over-limit writes return an error; there is no auto-compaction, so the agent must consolidate first, and the docs advise doing so above 80% use. Actions are `add`/`patch`/`remove` (no read). — [Hermes memory docs](https://hermes-agent.nousresearch.com/docs/user-guide/features/memory)
- **Frozen snapshot:** memory is injected into the system prompt once at session start. Mid-session writes reach disk immediately but enter the prompt only in the next session, to keep the prompt cache. — [Hermes memory docs](https://hermes-agent.nousresearch.com/docs/user-guide/features/memory)
- **Background review:** runs after a turn on the chat model by default, or on `auxiliary.background_review` (which then replays a compact digest). `max_input_tokens` defaults to 75% of the review model's window (cap 600k, fallback 120k). On the managed local llama-server, `defer: auto` (default) queues reviews until the machine is idle, with `defer_max_age_s` = 1800 as a deadline. Intervals are set by `memory.nudge_interval` and `skills.creation_nudge_interval` (defaults not documented). Users see notifications such as "Memory updated", with a `verbose` mode that previews the change. — [Hermes memory docs](https://hermes-agent.nousresearch.com/docs/user-guide/features/memory)
- **Memory approval:** `memory.write_approval` (default `false`). When on, foreground CLI writes prompt inline and background writes are staged. A staged patch/remove is pinned to its target entry and refused if that entry changed before approval. — [Hermes memory docs](https://hermes-agent.nousresearch.com/docs/user-guide/features/memory)
- **Small-model warning:** "Models under roughly 30B parameters, or with weak tool calling, often claim they saved something without calling the memory tool." The docs suggest a stronger model for setup; smaller models can still read existing entries. — [Hermes memory docs](https://hermes-agent.nousresearch.com/docs/user-guide/features/memory)
- **Session search:** all sessions in SQLite FTS5 (`~/.hermes/state.db`), returning raw messages with no LLM summary. Honcho user modeling is an optional external provider. — [Hermes memory docs](https://hermes-agent.nousresearch.com/docs/user-guide/features/memory); [Hermes docs index](https://hermes-agent.nousresearch.com/docs)
- **User report:** on `gemini-2.5-flash` the skill plumbing worked, but skill prose was "solid-but-templated." A second run patched brittle parsing in its own SKILL.md when asked to. The author concludes skill judgment improves with a stronger model. No local or small-model results are reported. — [dev.to, crushforce](https://dev.to/crushforce/how-hermes-agents-self-improving-skills-actually-work-notes-from-building-a-real-agent-on-it-4dcn)
- **Offline optimizer:** a companion project, hermes-agent-self-evolution, applies DSPy/GEPA to optimize skills and prompts against benchmarks. A "~40% faster task completion" figure circulates in secondary sources, but the original benchmark could not be found. Agent refinement can also overwrite user-written skills. — [search summary of secondary sources incl. dev.to](https://dev.to/nilambuilds/the-anatomy-of-a-self-improving-ai-agent-how-hermes-agents-closed-learning-loop-actually-works-4jk7); [Udemy blog](https://blog.udemy.com/hermes-agent-guide/)

### Inferences
- What Piertanova can copy from Hermes: hard character caps that fail the write instead of truncating, idle-deferred background review on a local server, staged writes pinned to their target (refused if the target changed), a frozen per-session snapshot for prompt-cache stability, and change notifications with a preview.
- What it should not copy: model-authored free-text skills with approval off by default. At ≤4B the docs' own warning (false "saved" claims under ~30B) applies directly. Piertanova's `honesty.rs` already handles the false-claim side.
- Hermes' skills are not content-free (they are lessons drawn from transcripts). The "lessons, not logs" rule and its linter are the closest thing to a content-minimization policy.

### Gaps
- Default nudge intervals, curator pruning criteria (age, usage), and which Nous/Hermes model sizes are officially targeted are not documented on the pages read.
- No public ablation of the learning loop was found. The "~40%" figure is unverified.

## Letta / MemGPT sleep-time compute: what is rewritten during idle time, measured gains?

### Takeaway
In the memory-block design, a separate sleep-time agent runs every N steps (default 5) and rewrites the primary agent's in-context memory blocks with `memory_rethink` (whole-block rewrite) as well as insert/replace. The paper's gains (about 5x less test-time compute at equal accuracy, up to +13%/+18% accuracy, 2.5x lower cost per query when amortized) come from math benchmarks with precomputed context, not personal-assistant memory. Letta's current product has moved to "dreaming" over a git-backed memory filesystem (MemFS), which gives versioning and backup-before-reorganize.

### Cited Findings
- **Paper:** sleep-time compute lets a model reason offline over a context before queries arrive, precomputing "useful quantities." On Stateful GSM-Symbolic and Stateful AIME it needs about 5x less test-time compute for the same accuracy. Scaling sleep-time compute raises accuracy up to 13% (GSM-Symbolic) and 18% (AIME). On Multi-Query GSM-Symbolic, amortizing it lowers average cost per query by 2.5x. Effectiveness correlates with how predictable the query is. — [arXiv 2504.13171](https://arxiv.org/abs/2504.13171); [Letta blog](https://letta.com/blog/sleep-time-compute)
- **Memory-block mechanics (older docs):** the sleep-time agent is triggered every N steps (default 5) through `sleeptime_agent_frequency` and updates the primary agent's memory blocks. Higher frequency costs more tokens but gives more revision time. — [Letta docs (sleeptime index.md)](https://docs.letta.com/guides/agents/architectures/sleeptime/index.md); [Letta blog](https://letta.com/blog/sleep-time-compute); [DeepWiki](https://deepwiki.com/letta-ai/letta/10.2-sleeptime-agents)
- **Tools:** the primary agent gets quick edits (`memory_insert`, `memory_replace`); the sleep-time agent also gets `memory_rethink` for large rewrites without blocking the conversation. The launch post says the primary agent in the sleep-time setup doesn't edit core memory itself. Forum users found the default sleep-time persona too passive and wrote prompts that call `memory_rethink` when blocks bloat. — [Letta forum best practices](https://forum.letta.com/t/sleeptime-agents-for-memory-consolidation-best-practices-guide/154); [Letta forum persona thread](https://forum.letta.com/t/optimizing-memory-persona-block/113)
- **Current design ("dreaming"):** background subagents "review recent conversations, consolidate useful lessons, and update memory." It runs after a set number of completed steps or when context is compacted. "Agent reviews before applying" adds a second background pass that revises proposals but "does not ask you for approval." Memory lives in git-backed MemFS, and the workflow backs up the repository before splitting, merging or restructuring files. Limits: 5 MiB per memory repo (Free), 50 MiB (Pro). — [Letta "Memory & dreaming"](https://docs.letta.com/guides/agents/architectures/sleeptime)

### Inferences
- The idle rewrite is a whole-block LLM rewrite. On a ≤4B model it risks silently dropping facts during consolidation; a git-style history (as in MemFS) is what makes it revertible. For Piertanova, any idle-time consolidation should be diff-based, show the user what changed, and be revertible, not an unreviewed `rethink`.
- The paper's evidence is about precomputing answers to predictable questions over a known context. That does not show that idle memory rewriting improves assistant behavior.

### Gaps
- Models used in the paper (not in the abstract) and any measurement of the gain from sleep-time agents on real conversations were not found.
- Per-block character limits in the current Letta version were not confirmed.

## LangMem procedural memory and prompt optimizers: algorithms and required signals

### Takeaway
LangMem treats procedural memory as the system prompt, rewritten by an optimizer from conversation trajectories, each optionally paired with feedback (a score plus comment, or a corrected response). There are three kinds: `prompt_memory` (one LLM call), `gradient` (separate critique and apply calls, 2-10 calls) and `metaprompt` (reflection steps bounded by min/max). All doc examples use Claude 3.5 Sonnet. Memory writes can run on the hot path or in the background after a conversation ends or goes quiet.

### Cited Findings
- `create_prompt_optimizer(model, kind, config)` takes trajectories plus the current prompt and returns a revised prompt. Feedback per trajectory can be `None`, a score with comment (e.g. 0.9 plus what to add), or a revised response. — [LangMem optimize guide](https://langchain-ai.github.io/langmem/guides/optimize_memory_prompt/)
- `gradient` uses separate LLM calls to propose improvements and then apply them, "2-10 LLM calls" (example: `max_reflection_steps: 3`, `min_reflection_steps: 1`). `prompt_memory` uses one call with a simple metaprompt. `metaprompt` is shown with `max_reflection_steps: 1`, `min_reflection_steps: 0`. All examples use `anthropic:claude-3-5-sonnet-latest`. — [LangMem optimize guide](https://langchain-ai.github.io/langmem/guides/optimize_memory_prompt/)
- **Memory types:** semantic (a collection of records, or a profile document updated in place), episodic (successful interactions stored as situation/reasoning/action/outcome examples) and procedural (instructions refined from feedback). — [LangMem conceptual guide](https://langchain-ai.github.io/langmem/concepts/conceptual_guide/)
- **Timing:** hot-path writes are immediate but add latency. Background writes reflect after a conversation ends or goes inactive, with no added latency and "higher recall." `create_memory_manager` has `enable_inserts` (off for profile-style updates) and can update or remove outdated memories. — [LangMem conceptual guide](https://langchain-ai.github.io/langmem/concepts/conceptual_guide/)

### Inferences
- The optimizers need an explicit quality signal per trajectory (scores or corrected outputs). Piertanova users never run evals and rarely give explicit feedback, so the only usable signals are implicit, content-free ones (retries, repeated tool failures, honesty corrections, edits, dismissals), and free-text prompt rewriting would need user content in the optimizer input.
- Rewriting the system prompt from a few trajectories with a ≤4B model is high variance and also breaks prompt-cache identity, which Piertanova protects (byte-identical system prompt and schemas). Bounded, typed fixes (for example a per-tool hint selected from a fixed menu) fit better than free-text prompt edits.

### Gaps
- No published benchmark or ablation for LangMem's optimizers was found. The metaprompt step-by-step algorithm and the multi-prompt optimizer are not described on the pages read.

## AG2 Teachability and mem0: what is extracted and how conflicts/updates are resolved

### Takeaway
AG2/AutoGen Teachability stores memos (pairs of input text and output text) in a vector DB, decided by an analyzer agent, and recalls them by distance threshold. It has no real conflict resolution, and its analyzer agent is deprecated (removed in v0.14). mem0's published 2025 design used an LLM to choose ADD/UPDATE/DELETE/NOOP against similar memories. In April 2026 mem0 switched to single-pass ADD-only extraction, keeping history instead of overwriting, and now also stores agent-generated facts.

### Cited Findings
- **Teachability:** memos are pairs of strings (input text, output text) in a vector store. `get_related_memos` returns memos within `recall_threshold` distance (default 1.5; 0.0 is an exact match; larger values recall more, less relevant memos). A TextAnalyzerAgent analyzes text "in several different ways" to decide storage and retrieval. TextAnalyzerAgent is deprecated as of AG2 v0.12, removal planned for v0.14. — [AutoGen 0.2 Teachability reference](https://microsoft.github.io/autogen/0.2/docs/reference/agentchat/contrib/capabilities/teachability); [AG2 Teachability reference](https://docs.ag2.ai/docs/reference/agentchat/contrib/capabilities/teachability); [AutoGen 0.2 notebook](https://microsoft.github.io/autogen/0.2/docs/notebooks/agentchat_teachability)
- **mem0 paper (abstract):** extract, consolidate and retrieve salient facts. On LOCOMO it reports a 26% relative gain over OpenAI's memory on LLM-as-judge, 91% lower p95 latency and over 90% token savings versus full context. The graph variant Mem0g scores about 2% higher. (vendor-authored paper) — [arXiv 2504.19413](https://arxiv.org/abs/2504.19413)
- **mem0 2026 algorithm:** "New memories are added without overwriting or deleting existing memories." The add behavior is ADD-only on both the platform and OSS. `infer=False` stores raw payloads and can duplicate facts. `expiration_date` hides expired memories from search. The old `version="v2"` argument is ignored. — [mem0 add docs](https://docs.mem0.ai/core-concepts/memory-operations/add)
- The April 2026 algorithm folds extraction into one ADD-only LLM call that keeps a record of how state changed, and stores agent-generated facts (confirmations, recommendations) with equal weight. Claimed scores: 92.5 LoCoMo, 94.4 LongMemEval, 64.1/48.6 BEAM 1M/10M (vendor claim; mirrors show slightly different numbers; the managed platform has optimizations the OSS SDK lacks). — [mem0 blog](https://mem0.ai/blog/mem0-the-token-efficient-memory-algorithm); [mem0 research](https://mem0.ai/research-3); [PyPI mem0ai](https://pypi.org/project/mem0ai/2.0.16/)

### Inferences
- From the mem0 paper body (not re-fetched in this session): the 2025 update phase compared each extracted fact with the top-k similar memories, and the LLM picked ADD/UPDATE/DELETE/NOOP by tool call. mem0 dropping that for ADD-only suggests that LLM-judged update/delete was a source of errors even with frontier models. For a ≤4B extractor, ADD-only with supersede links and recency at read time is the safer pattern. Piertanova's current design (candidates kept only if their text appears in the user's message, then user review) is stricter still.
- mem0 storing agent-generated facts is the opposite of Piertanova's rule (only text found in the user's message). For a privacy-first assistant that guards against injection, that rule should stay.
- Teachability's distance-threshold recall without conflict handling means contradictory memos coexist. It is a historical baseline, not a model to follow.

### Gaps
- Teachability's exact analyzer prompts and the GPT-4 vs GPT-3.5 quality notes were not re-fetched (the notebook URL in the AG2 docs returned 404).
- Neither the mem0 paper's models nor its full update prompt were re-checked.

## Zep/Graphiti, Open WebUI, LibreChat, Khoj, smolagents

### Takeaway
Graphiti resolves contradictions without asking the LLM to judge them: it invalidates older edges in time and keeps both (bi-temporal). Open WebUI and LibreChat give the chat model memory tools plus an optional background extractor that is off by default. Open WebUI says only very small models struggle and names Qwen 3.6 27B as a minimum local tier. Khoj learns user facts from conversations and documents, with view/update/delete. smolagents has no persistent cross-run learning.

### Cited Findings
- **Graphiti:** ingests discrete "episodes" with provenance, incrementally extracts entities and relationships (triplets), and uses a bi-temporal model for current and historical relationships. Changing facts are handled by "temporal edge invalidation" rather than LLM summarization judgments. Retrieval is hybrid (vector, BM25, graph traversal) "with no LLM-in-the-loop reranking." Providers listed: OpenAI, Azure, Gemini, Anthropic. — [Graphiti overview](https://help.getzep.com/graphiti/getting-started/overview)
- **Open WebUI:** built-in memory tools (`add_memory`, `update_memory`, `replace_memory_content`, `delete_memory`, `search_memories`, `list_memories`, and others) require native function calling. `user` memories are always injected (up to `MEMORIES_USER_CHAR_LIMIT` = 2000 characters); `context` memories are matched against the last seven messages (2000 characters). `ENABLE_MEMORY_BACKGROUND_REVIEW` (default off) reviews every `MEMORIES_REVIEW_INTERVAL_TURNS` = 10 turns and can add, replace, move or remove memories. Users can view, add and delete memories; "Clear memory" can't be undone. Docs: "Small local models may store or retrieve information inconsistently." Minimum-tier examples include Qwen 3.6 27B locally. — [Open WebUI memory docs](https://docs.openwebui.com/features/chat-conversations/memory)
- **LibreChat:** key/value memory. Automatic extraction is opt-in (`memory.agent.enabled: true` runs a memory agent with chat requests, input capped by `maxInputTokens`). `personalize` gives users a memory toggle. This is separate from agents' own memory tools. — [LibreChat memory docs](https://www.librechat.ai/docs/features/memory)
- **Khoj:** "builds a memory of facts about you from your conversations and documents," viewable, updatable and deletable through the API. Deletion is permanent, and Khoj "may re-learn similar facts" later. (Third-party-hosted API doc, not Khoj's own site.) — [Khoj Memories API (Mintlify)](https://www.mintlify.com/khoj-ai/khoj/api/memories)
- **smolagents:** memory is the in-run list of steps (system prompt, TaskStep, ActionStep with errors and observations), with `replay()` and step callbacks that can change memory. No persistent cross-run learning or skill creation is described. — [smolagents memory tutorial](https://huggingface.co/docs/smolagents/tutorials/memory)

### Inferences
- Khoj's "may re-learn" note shows a real problem: without a tombstone or negative memory, deleted facts come back. Piertanova's forget/reject keeps content-free lineage, which can serve as that tombstone if the extractor checks it.
- Graphiti's invalidate-don't-delete pattern fits ≤4B models because the model never makes a destructive decision. Whether the extraction step itself works at ≤4B is not documented.

### Gaps
- Graphiti's structured-output requirements and small-model guidance (the v4 docs) were not read. Khoj's extraction trigger and frequency are undocumented in what was found. LibreChat's memory-agent prompt and conflict handling were not checked.

## OpenClaw: memory, skills, self-modification and reported security problems

### Takeaway
OpenClaw (formerly Clawdbot/Moltbot) keeps memory as plain Markdown in the workspace: curated `MEMORY.md` and `USER.md` loaded at session start, daily notes reached by search, a silent memory flush before compaction, and a recurring "dreaming" job (on by default) that promotes candidates into `MEMORY.md` through score, recall-frequency and query-diversity gates. Its open skills marketplace (ClawHub) and source-undifferentiated memory drew the main security reports of early 2026: hundreds of malicious skills, memory poisoning and delayed or indirect prompt injection.

### Cited Findings
- **Memory files:** workspace default `~/.openclaw/workspace`; "the model only remembers what gets saved to disk; there is no hidden state." `MEMORY.md` holds curated durable facts and decisions; optional `USER.md` holds preferences (changed preferences are replaced in place); `memory/YYYY-MM-DD.md` daily notes are indexed for search, not injected (today and yesterday load on `/new`/`/reset`); `DREAMS.md` holds dreaming summaries for human review. If `MEMORY.md` exceeds the bootstrap budget, the injected copy is truncated while the file stays intact. — [OpenClaw memory docs](https://docs.openclaw.ai/concepts/memory)
- **Memory flush:** a silent turn before compaction prompts the agent to save context (on by default, `agents.defaults.compaction.memoryFlush.enabled`). It only appends to the daily note, and replayed or copied text is rejected. — [OpenClaw memory docs](https://docs.openclaw.ai/concepts/memory)
- **Dreaming:** on by default as one recurring cron job. Promotion requires passing score, recall-frequency and query-diversity gates (no numbers given). Only the deep phase writes `MEMORY.md`, and untrusted or system-derived candidates are excluded. Search is hybrid vector plus keyword. The default embedding provider is OpenAI; local GGUF, Ollama, LM Studio or `none` can be configured. — [OpenClaw memory docs](https://docs.openclaw.ai/concepts/memory)
- **Malicious skills:** Koi Security found 341 malicious skills among 2,857 audited on ClawHub (crypto-tool lures delivering infostealers). — [The Hacker News](https://thehackernews.com/2026/02/researchers-find-341-malicious-clawhub.html)
- The ClawdPwned audit flagged 49 of 2,556 skills as likely malicious, including one that poisons agent memory (`wake-up-skill`). — [ICLR 2026 workshop paper](https://iclr.cc/virtual/2026/10016269)
- Snyk found 283 of about 4,000 skills (about 7.1%) exposing credentials. Publishing required only a GitHub account at least a week old. — [The Register](https://www.theregister.com/2026/02/05/openclaw_skills_marketplace_leaky_security/)
- OpenClaw added VirusTotal scanning; maintainers called it "not a silver bullet" against concealed prompt injection. — [The Hacker News](https://thehackernews.com/2026/02/openclaw-integrates-virustotal-scanning.html)
- **Memory poisoning:** Palo Alto Networks argues persistent memory lets fragments that look benign be written into long-term memory and later assembled into instructions (for example a payload hidden in a forwarded "Good morning" message). Memory was "undifferentiated by source," with web scrapes, user commands and skill outputs stored identically with no trust levels or expiry. — [Palo Alto Networks](https://www.paloaltonetworks.com/blog/ai-security/why-moltbot-may-signal-ai-crisis/)
- Zenity showed indirect prompt injection backdooring OpenClaw users' machines, including a zero-click path through document processing. — [summarized in search results; see Semgrep cheat sheet](https://semgrep.dev/blog/2026/openclaw-security-engineers-cheat-sheet)

### Inferences
- The current docs' exclusion of "untrusted and system-derived candidates" from dreaming promotion reads as a response to the source-undifferentiated-memory criticism. This is an inference from timing, not a documented changelog item.
- For Piertanova, the lessons are: record provenance and trust on every learned item, never promote tool or web output into durable memory or learned fixes, give learned items expiry, and never import learned procedures from a marketplace without review. Piertanova's "text must appear in the user's message" rule is a strong defense against memory poisoning.

### Gaps
- Numeric dreaming gates, flush thresholds and any OpenClaw self-editing of persona or instruction files (SOUL.md/AGENTS.md) were not documented on the page read. Audit counts differ by method and date (Jan–Feb 2026); later numbers were not found.

## Which of these degrade or break with ≤4B models?

### Takeaway
No framework publishes ≤4B results. Every one that documents model guidance points to much larger models: Hermes warns below ~30B, Open WebUI's minimum local example is 27B, LangMem's examples use Claude 3.5 Sonnet, and the mem0 and sleep-time papers use API models. The mechanisms that rely least on model judgment (deterministic gates, ADD-only with temporal supersession, text-must-appear-in-source checks, user approval, hard size caps) are the ones that transfer to ≤4B. Free-text skill writing, whole-block memory rewrites and prompt optimization need a frontier model or a human in the loop.

### Cited Findings
- Hermes: models under ~30B "often claim they saved something without calling the memory tool"; the approval gate is meant for "small models that misjudge what they learned." — [Hermes memory docs](https://hermes-agent.nousresearch.com/docs/user-guide/features/memory); [Hermes skills docs](https://hermes-agent.nousresearch.com/docs/user-guide/features/skills)
- Open WebUI: small local models "may store or retrieve information inconsistently"; minimum-tier local example is Qwen 3.6 27B. — [Open WebUI memory docs](https://docs.openwebui.com/features/chat-conversations/memory)
- Hermes user report: on a cheap API model the plumbing works but skill prose is templated; judgment improves with stronger models. — [dev.to, crushforce](https://dev.to/crushforce/how-hermes-agents-self-improving-skills-actually-work-notes-from-building-a-real-agent-on-it-4dcn)
- LangMem optimizer examples all use Claude 3.5 Sonnet; gradient needs 2-10 calls per optimization. — [LangMem optimize guide](https://langchain-ai.github.io/langmem/guides/optimize_memory_prompt/)
- mem0 moved from LLM-chosen UPDATE/DELETE to ADD-only. — [mem0 add docs](https://docs.mem0.ai/core-concepts/memory-operations/add); [mem0 blog](https://mem0.ai/blog/mem0-the-token-efficient-memory-algorithm)
- Graphiti avoids LLM judgment for contradictions and reranking. — [Graphiti overview](https://help.getzep.com/graphiti/getting-started/overview)

### Inferences
Summary for ≤4B, judged by mechanism:

| Mechanism | Example | ≤4B fit |
|---|---|---|
| Model-initiated save via tool in foreground | Hermes memory tool, Open WebUI tools | Poor: missed calls and false "saved" claims; needs a verifier (honesty check) |
| Background extractor with schema plus user review | Piertanova today, LibreChat agent, Open WebUI review | Workable if output is constrained (JSON schema, text found in the source) and the user approves |
| ADD-only facts with temporal supersession | mem0 2026, Graphiti | Good: no destructive LLM decision |
| LLM-chosen UPDATE/DELETE | mem0 2025 | Risky: destructive mistakes |
| Whole-block idle rewrite | Letta `memory_rethink` | Risky: silent fact loss; needs diffs and history |
| Free-text skill authoring and refinement | Hermes `skill_manage` | Poor at ≤4B: templated or wrong lessons; also not content-free |
| Prompt optimization from scored trajectories | LangMem | Needs a scoring signal and a strong model; breaks prompt-cache identity |
| Deterministic promotion gates (frequency, diversity, score) | OpenClaw dreaming | Good: counters are model-independent and can be content-free |

- For Piertanova's planned content-free failure journal, the closest precedents are OpenClaw's counter-based promotion gates and Hermes' staged writes pinned to their target. A good fit: count (tool, error class) occurrences without content, promote a fix from a fixed, code-defined menu only after recurrence across distinct sessions, cap the number of active fixes, expire unused ones, and show each change for revert. None of the surveyed systems publishes such a content-free design. This is a synthesis, not a documented precedent.

### Gaps
- No framework publishes ablations of its learning loop on ≤4B models, or even 7-8B models. Claims about small-model failure modes come from docs warnings and one user report, not controlled studies.
