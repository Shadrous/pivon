# Google Harness² (Harness^2) and learning over time in Google's open-source agent tooling

Research date: 2026-11-20. The main source is the paper PDF itself (arXiv 2610.14224v1). I extracted its full text and read the method, experiments, appendices B to G and the prompts in appendix H. I also read the official repo README, the Gemini CLI source and docs, and the ADK docs. Secondary blog coverage was used only to find these sources. Claims I could not verify in a primary source are marked **[unverified]**.

## 1. What exactly is Harness², and how does it work?

### Takeaway
Harness² is a real paper with open-source code. Its title is "Harness^2: Recursive Agent Harnessing for an Open World", by Google Cloud AI Research and Northwestern University, arXiv 2610.14224, posted 9 Oct 2026, repo github.com/google-research/harness2. Its improvement is **online at test time over a stream of tasks**, with no ground-truth labels, and it works on two levels. (1) For each task, a strong editor model proposes edits to a file-based harness, *runs* them on the same task and composes only the edits that the execution evidence supports. (2) After each task, it writes the adopted harness and an evidence-backed EXPERIENCE.md into a growing library that guides later edits. The model weights, the stage prompts and the decision rule never change. Only the library evolves.

### Cited Findings
- **Identity:** the title is "Harness^2: Recursive Agent Harnessing for an Open World". The authors are Ruiyao Xu (Northwestern; the work was done as a Google intern), Yanfei Chen, Zhongying CuiZhu, Bhavana Dalvi Mishra, Yifei Ming, Han Yu, Rujun Han, Chen-Yu Lee and Tomas Pfister (Google Cloud AI Research). It is arXiv 2610.14224v1 [cs.AI], dated 9 Oct 2026 (the PDF header says 2026-10-12), under CC BY 4.0. Project site: harness2.github.io. — [arXiv abs](https://arxiv.org/abs/2610.14224); [PDF](https://arxiv.org/pdf/2610.14224)
- It is not a DeepMind release. The repo uses Apache 2.0 and states "This is not an officially supported Google product". It includes a local demo that needs no model credentials (`harness2-demo`) plus the `harness2-setup`/`harness2`/`harness2-judge`/`harness2-report` commands. Models are configured through Vertex AI, OpenCode is the default executor and Codex is selected with `--substrate cx`. — [GitHub google-research/harness2](https://github.com/google-research/harness2)
- **Definitions:** the paper defines "harnessing" as optimizing the runtime scaffolding around a frozen model. Recursive agent harnessing couples two loops. *Task-level recursion* refines the current execution harness. *Harnessing-level recursion* updates the "improvement harness", meaning the mechanism that does the refining. — [PDF §1–2.1](https://arxiv.org/pdf/2610.14224)
- **Search space:** K = 8 file-mounted components, so every edit is a diff. The file-level decomposition is taken from AHE (Lin et al. 2026, "Agentic harness engineering") and extended by one component. The components are:
  - C1 `systemprompt.md`, always on
  - C2 `guardrails.md`, always on
  - C3 `LongTermMEMORY.md` with durable domain facts, always on
  - C4 `tool_descriptions/tool_guidance.md`, always on
  - C5 subagents `sub_agents/<n>/AGENT.md`, called through the task tool
  - C6 skills `skills/<n>/SKILL.md` plus scripts, loaded only when invoked
  - C7 scripts `scripts/<name>.py`, run through bash
  - C8 middleware plugin `plugin/<name>.ts`, which "hooks every tool call, outside the model's discretion"

  Tool *code* and the model are not edited. Only guidance, procedures, helper scripts and middleware are. — [PDF Fig. 2, Table 5](https://arxiv.org/pdf/2610.14224)
- **The contrastive Propose–Probe–Compose step:**
  - **Propose:** run a reference execution of the current harness, which "reveals how the harness behaves, not whether its deliverable is correct". Then propose two scoped candidates. The *invariant* candidate targets agentic deficiencies such as planning, tool use, context management and delegation. The *domain-specific* candidate targets domain knowledge, procedures and constraints. Library components may be reused, but task facts must be checked against the current task's evidence.
  - **Probe:** run each candidate on the same task under matched model and environment settings. The trajectory and deliverable are compared with the reference, giving a "behavioral contrast".
  - **Compose:** read the reference, the candidates, their diffs and all the evidence. Then merge the supported edits, revise conflicting ones, adopt one candidate or keep the current harness. "Each decision is tied to a concrete observation rather than a presumed score gain."

  — [PDF §2.2.1](https://arxiv.org/pdf/2610.14224)
- **Parallel recursion (budget k):** run k reference executions, then k invariant and k domain candidates. k independent composer sessions each see the full pool, and each composes and executes one successor. This is a single population update, so k sets its width, not its depth. **Sequential recursion:** chain k contrastive steps, carrying all the evidence forward. With k > 1, an agentic selector compares *anonymized deliverables* against the task request and source materials and picks one existing output without seeing which harness made it. The paper says the adopted harness H* reflects "adoption rather than verified optimality". — [PDF §2.2.2](https://arxiv.org/pdf/2610.14224)
- **Harnessing-level recursion:** after each task, a Reflector reviews the whole improvement record. "Lessons are retained only when supported by execution contrasts; selecting an output alone does not establish transferability." Each library entry holds the full adopted executable harness plus an EXPERIENCE.md giving the situation it applies to, the lessons and the supporting evidence. An index lists every entry and is inspected on demand. "When evidence is insufficient, reflection adds no new experience entry." Every task starts again from the common base harness H0, so earlier components are reused only through Propose and never inherited automatically. — [PDF §2.3, App. D.2](https://arxiv.org/pdf/2610.14224)
- **Signals:** the only signals are execution trajectories and deliverables, judged by the editor, composer and selector models. "A guard refuses to hand over any working directory that contains a grader verdict, rubric, or score." Every improver prompt states that no rubric, answer key or score exists in its context. — [PDF App. D.2, App. H](https://arxiv.org/pdf/2610.14224)
- **How the prompts treat evidence (appendix H):**
  - The k base rollouts are "draws from ONE distribution". A failure that repeats across them is real; "A defect in 1/k is noise".
  - An edit earns its place only when "a SPECIFIC MOMENT in a trajectory shows the mechanism".
  - The downside is judged "as heavily as the upside". Any edit linked to a rollout that produced nothing is treated as UNSAFE.
  - "KEEP_BASE is a real answer… Adaptation that the evidence does not argue for is a regression: it costs context and buys nothing."
  - The editor picks "the cheapest effective component". Always-on files cost context on every call, while skills and subagents cost nothing until invoked. A plugin "acts inside the loop, so it cannot be ignored".

  — [PDF App. H prompts](https://arxiv.org/pdf/2610.14224)
- **Roles:** the editor, composer, selector and reflector are Claude Opus 4.8 (Anthropic) running as agentic sessions under OpenCode at high reasoning effort. Evidence is handed over as files in a workspace, not inlined in prompts. — [PDF §3.1, App. D.2](https://arxiv.org/pdf/2610.14224)

### Inferences
- The method is "online" only in the sense of a deployment stream of tasks. Each task is still re-executed several times (reference plus probes plus successor) before its deliverable is returned. It does not learn passively from a user's single run.
- Two design choices are the conceptual core: (a) contrastive *matched-condition* probing in place of a verifier, and (b) the asymmetry where the library keeps lessons, the base harness is never mutated and every new task restarts from H0. That asymmetry is itself a strong rollback and blast-radius guard.

### Gaps
- No accompanying blog post on the Google Research or Google Cloud blog was found or checked. The repo was summarized from its README only, without reading the code.

## 2. Reported results, models, cost, and small models

### Takeaway
One step (k=1) improves both executors on all three benchmarks, by up to +11.5 on WorkBuddy-Bench (GLM-5 under OpenCode), +4.5 on JobBench and +11.8 percentage points on LAB Partial. Parallel recursion at k=5 adds about 3 to 7 more points. Compute is reported in millions of tokens per task. The paper calls itself Pareto-efficient against its baselines, but that is still far heavier than a single run. No model smaller than the frontier and near-frontier class (GLM-5, Gemini 3.5 Flash, Opus) was tested, so there is no evidence for small models.

### Cited Findings
- **Executors:** Gemini 3.5 Flash and GLM-5, frozen, under the stock OpenCode and Codex harnesses, which gives four configurations. **Benchmarks:**
  - WorkBuddy-Bench (Code/Web/Office): deterministic checks plus LLM/VLM judge, with Gemini 3.5 Flash as judge.
  - JobBench: 65 tasks with a frozen 31/34 split, reported on the 34 test tasks and judged by Opus 4.8 against a hidden rubric.
  - Harvey LAB legal: a 100-task held-out test set, judged by Claude Sonnet 4.6, reporting per-criterion "Partial".

  Results are means over 3 streams with shuffled task order. Rollouts are capped at 200 turns and 3,600 s. — [PDF §3.1, App. B, D.1](https://arxiv.org/pdf/2610.14224)
- **WorkBuddy average:**

  | Executor + harness | Base | Harness² (k=1) | + recursion (k=5) |
  |---|---|---|---|
  | Gemini + OpenCode | 72.4 | 77.5 | +3.3 |
  | Gemini + Codex | 74.5 | 77.5 | +2.9 |
  | GLM-5 + OpenCode | 64.2 | 75.7 (+11.5) | +3.9 |
  | GLM-5 + Codex | 64.4 | 75.3 | +3.0 |

  A GLM-5 executor with an improved harness beats Gemini 3.5 Flash on its base harness. — [PDF Table 1, §3.2](https://arxiv.org/pdf/2610.14224)
- **JobBench and LAB (OpenCode):**

  | Executor | JobBench base → Harness² | LAB Partial base → Harness² |
  |---|---|---|
  | Gemini | 31.5 → 36.0 | 79.9 → 81.9 |
  | GLM-5 | 20.6 → 24.2 | 59.6 → 71.4 (+11.8) |

  On LAB Partial under Codex with Gemini, the offline Meta-Harness baseline leads. — [PDF Table 2](https://arxiv.org/pdf/2610.14224)
- **Baselines:**
  - ReasoningBank (retrieved strategy memory, harness fixed) falls up to 6.6 points *below* base on coding.
  - Harness Scaling (per-task revision without carried state) underperforms base in 7 of 12 pairs.
  - Meta-Harness (offline search on a training split) is strong but uses more compute than Harness² at k=5 for lower performance.

  — [PDF §3.2, §4](https://arxiv.org/pdf/2610.14224)
- **"Weaker executors benefit more"** on WorkBuddy and LAB: GLM-5 gains more than Gemini. — [PDF §3.2](https://arxiv.org/pdf/2610.14224)
- **Same model as both executor and editor (k=2, OpenCode):** "All five models, from GLM-5 to Claude Opus 5, improve on every benchmark". GLM-5 gains +13.7 on LAB, and Opus 5 gains +3.3/+5.5/+3.0. — [PDF §4, Fig. 8](https://arxiv.org/pdf/2610.14224)
- **Cross-model transfer:** a harness refined for Gemini 3.5 Flash, applied unchanged, raises GLM-5 Code from 58.5 to 75.8 (+17.3). Gemini 3.7 Flash gains +0.3 on Code and +6.4 on Office, and Opus 4.8 gains +2.6/+1.1. — [PDF App. E.3](https://arxiv.org/pdf/2610.14224)
- **Ablations (WorkBuddy/JobBench, k=1):** without the library 74.4/34.2 (vs 77.5/36.0), without scoping 74.6/32.3, without composition 75.9/34.1. Component ablations of the improved harness on WorkBuddy show skills worth 5.3 points, scripts 3.7 and the prompt group 1.5. — [PDF Table 3, Table 6](https://arxiv.org/pdf/2610.14224)
- **Library value:** editing directly without execution evidence or the library *degrades* results (Code 73.4 → 63.2, Web 69.9 → 65.0). A library built at k=5 lets those direct edits gain without probing. A JobBench library transferred to WorkBuddy adds +0.6/+0.5/+2.9. Library provenance appears in 22 to 47% of modified files, but only 2 to 10% keep at least half their lines from an entry, so the library is mostly adapted, not copied. — [PDF §4, Fig. 7, Fig. 10](https://arxiv.org/pdf/2610.14224)
- **Tool reliability:** the tool-error rate falls on every benchmark, for example JobBench from 14.4% to 9.1% and WorkBuddy from 0.8% to 0.5%. — [PDF Table 7](https://arxiv.org/pdf/2610.14224)
- **Example edits from the case studies:**
  - Guardrails: "inventory ALL supplied files" and "reopen every produced file with scripts/verify_outputs.py".
  - Tool guidance: "websearch may time out: retry ONCE, not many reworded variants" and "Do not search the web for facts already in the workspace".
  - A plugin that appends a warning to tool results after a fixed number of calls with no artifact produced.
  - A JobBench case went from 43.1 to 77.8.

  — [PDF Fig. 9, App. E.7](https://arxiv.org/pdf/2610.14224)
- **Cost:** compute is plotted in total millions of tokens per task, with both execution and improvement counted, roughly in the 10¹ to 10² M-token range on JobBench, read from the axis of Fig. 6. With Gemini under OpenCode, going from k=1 to k=5 raises the gain from 4.5 to 7.5 on JobBench and from 5.1 to 8.4 on WorkBuddy. The limitations section notes that extra executions and editor sessions add inference cost. — [PDF Fig. 6, App. F](https://arxiv.org/pdf/2610.14224)
- **"4 to 20 full agent runs per task"** comes from secondary coverage and is **[unverified]** as a figure stated in the paper. It is consistent with the mechanics: at k=1 there is 1 reference, 2 probes and 1 successor; at k=5 there are 5 references, 10 probes and 5 successors, plus editor sessions. — [i-scoop](https://www.i-scoop.eu/harness2-google/)
- **Small models:** none were tested. The README covers only Vertex AI models and the two executors. — [GitHub README](https://github.com/google-research/harness2); [PDF](https://arxiv.org/pdf/2610.14224)

### Inferences
- The loop needs several full re-executions per task plus a frontier editor. That is impossible for Piertanova to run on-device, on demand, on a 4B model. The *artifacts* it produces (guardrails, tool guidance, middleware nudges, helper scripts) are what transfer.
- "Weaker executors benefit more" fits the hypothesis that small models gain most from a better harness. Note, though, that the weakest executor tested is GLM-5, a large open model.

### Gaps
- There are no dollar costs and no exact per-task token table, only the log-scale plot.
- There is no evidence on models of 4B or less, or on local inference.

## 3. Safeguards: held-out evaluation, regression gates, rollback

### Takeaway
Harness² has no numeric regression gate during deployment, because it has no scores at test time. Its safeguards are structural:
- matched-condition contrasts
- KEEP_BASE as the default outcome
- edits from non-delivering rollouts treated as unsafe
- an invalid harness falling back to the previous one
- blind selection
- evidence-only lessons
- every task restarting from H0

Evaluation is on held-out test splits. The README itself warns that executors have unrestricted network access, so public rubrics could leak.

### Cited Findings
- The composer may "preserve the current harness". The prompts call KEEP_BASE "a real answer, not a failure" and treat any edit linked to a rollout that produced nothing as UNSAFE. — [PDF §2.2.1, App. H](https://arxiv.org/pdf/2610.14224)
- **Validator fallback:** a session that returns an invalid tree is retried once with the validator's message. Examples of invalid trees are a skill with no trigger sentence, a script that does not compile, or a helper a skill invokes but does not ship. If it fails again, "the stage inherits the tree it started from, and the fallback is recorded". — [PDF App. D.2](https://arxiv.org/pdf/2610.14224)
- **No inherited execution harness:** "The next task starts from the common execution harness H0". Only the library carries forward. — [PDF §2.3](https://arxiv.org/pdf/2610.14224)
- **Held-out splits:** JobBench uses a frozen 31/34 train/test split. LAB uses a 100-task held-out test set plus a 24-task dev set used only by Meta-Harness. The training halves are used only by Meta-Harness. The leave-one-out re-run (WorkBuddy 77.5 → 79.4, JobBench 36.0 → 37.7) is flagged as an offline reuse analysis, "not an estimate of online gains". — [PDF App. B, Fig. 11](https://arxiv.org/pdf/2610.14224)
- **Failure analysis:** there were 9 regressions in 3 groups.
  1. Blind selection picked a weaker candidate, for example 55 chosen over 95.
  2. An incorrect premise spread across candidates, costing 2 to 11 points.
  3. Outcome variability and missing judge verdicts made attribution hard.

  The authors propose better selection, probes that challenge shared assumptions, and repeated executions. — [PDF App. E.6](https://arxiv.org/pdf/2610.14224)
- **Stated limitations:** cost, and the fact that behavioral contrasts "remain sensitive to execution variability and shared model biases. They do not guarantee correctness". **Future work:** consolidating the library and revising outdated experience as it grows (the library is append-only), and adaptive recursion or early stopping. — [PDF App. F, G](https://arxiv.org/pdf/2610.14224)
- **README safety note:** executor network access is unrestricted and Codex runs with its sandbox disabled. Public benchmark rubrics may be online, so the README advises configuring network restrictions. — [GitHub README](https://github.com/google-research/harness2)
- Secondary coverage claims that "an agent in one validation run downloaded the grading rubric from the internet". The paper text has no such incident (grep found none). It is **[unverified]**, and probably a retelling of the README warning. — [i-scoop](https://www.i-scoop.eu/harness2-google/)

### Inferences
- Harness² lacks any rollback after deployment. The library only grows, and nothing retires a lesson that later hurts. Piertanova's planned bounded fixes should add what it lacks: expiry, counters and revert-on-harm.

### Gaps
- There is no long-stream drift study and no library-size or retrieval-quality analysis beyond the provenance figures.

## 4. Closest related work (in case "harness^2" means something else)

### Takeaway
The name matches this paper exactly. The neighbouring 2026 papers it cites form the "harness RSI" family. The most relevant for transfer are Meta-Harness (offline search with a margin gate), AHE (an observability-driven harness), Adaptive auto-harness (open-ended streams) and Continual Harness.

### Cited Findings
- Cited as related:
  - Meta-Harness (Lee et al., COLM 2026): offline search, accepts a candidate only if it beats the frontier by a margin of 0.01, and distils every candidate into a lessons file.
  - Recursive Harness Self-Improvement (arXiv 2607.15524)
  - AHE, Agentic harness engineering (arXiv 2604.25850)
  - TTHE, Test-time harness evolution (2607.08124)
  - Adaptive auto-harness (2606.01770)
  - Continual Harness (2605.09998)
  - Harness continual learning, HCL (2608.19013)
  - MemoHarness (2607.14159)
  - HELIX (2608.13951)
  - ReasoningBank

  — [PDF §5, App. C, references](https://arxiv.org/pdf/2610.14224)
- Search also surfaced Harness-R1 (2608.02276), Harness-Zero (2609.24974), AutoSaddler (2608.23041) and Hierarchical Self-Improvement (2608.08466). I did not read these. — [search results; arXiv](https://arxiv.org/pdf/2608.23041)

### Inferences
- Of all these, Meta-Harness's "accept only if it beats the frontier by a margin on a fixed set" gate is the template closest to Piertanova's developer-side eval suite.

### Gaps
- None of the related papers were read beyond how Harness² describes them.

## 5. What Gemini CLI persists or learns across sessions

### Takeaway
The only learned, cross-session behaviour in Gemini CLI is memory. There are explicit `save_memory` facts appended to `~/.gemini/GEMINI.md`, and an experimental, off-by-default **Auto Memory**. Auto Memory mines idle local transcripts and drafts memory patches and SKILL.md files into an inbox for **user review**. Loop detection, model fallback and routing, and checkpointing are fixed rules or per-session state. They do not learn.

### Cited Findings
- **`save_memory(fact)`:** appends one natural-language fact to the global `~/.gemini/GEMINI.md` (configurable file name), under a `## Gemini Added Memories` section. The docs advise against saving temporary task details. `/memory refresh` reloads the memory after manual edits. — [geminicli.com memory tool](https://geminicli.com/docs/tools/memory); [memory-management tutorial](https://www.geminicli.com/docs/cli/tutorials/memory-management)
- **GEMINI.md discovery:** context files are loaded hierarchically. The file name can be a list such as `["AGENTS.md","CONTEXT.md","GEMINI.md"]`. — [GEMINI.md docs](https://geminicli.com/docs/cli/gemini-md/)
- **Auto Memory (experimental):**
  - **Source and timing:** it reads local transcripts in `~/.gemini/tmp/<project>/chats/` as a background task at session startup. A session is eligible only after 3 h idle and at least 10 user messages. The current, trivial and sub-agent sessions are skipped, and lock and state files prevent overlapping runs and repeat scans.
  - **Output:** unified-diff `.patch` memory updates and `SKILL.md` drafts, written to a project-local inbox. It creates items "only with strong evidence", so many runs produce nothing.
  - **Boundaries:** it cannot edit active memory, settings, credentials or project GEMINI.md, and patches are validated.
  - **Review:** `/memory inbox` promotes, applies, discards or rejects items. Drafts are never auto-loaded.
  - **Privacy and quality:** transcript excerpts are sent to the configured model (a preview Flash model) with instructions to redact secrets.
  - **Settings:** enabled with `"experimental": {"autoMemory": true}`, off by default.

  The same page notes that Gemini CLI was replaced by Antigravity CLI on 18 June 2026 for unpaid-tier and Google One users. — [Auto Memory docs](https://geminicli.com/docs/cli/auto-memory/)
- **Loop detection (`loopDetectionService.ts`), with detection rules that are fixed and not learned:**
  - **(1) Tool-call cycles:** each call is keyed by a SHA-256 of name plus args. A loop is a cycle of length 1 to 5 repeated `TOOL_CALL_LOOP_THRESHOLD`=5 times.
  - **(2) Content "chanting":**
    - 50-character chunks (`CONTENT_CHUNK_SIZE`) over a 5,000-character buffer.
    - A loop needs 10 occurrences with an average gap of at most 250 characters.
    - It also needs at most 5 unique periods between occurrences.
    - Code fences, tables, lists, headings and tool calls reset tracking.
  - **(3) LLM check:**
    - Starts after 30 turns in one prompt, then every 10 turns, adaptive between 5 and 15 as `round(5 + 10·(1−confidence))`.
    - Sends the last 20 history entries to a `loop-detection` model, with a `loop-detection-double-check` model for confirmation.
    - Flags a loop only at confidence of at least 0.9 from both.
  - **After detection:** the service only reports. `clearDetection()` permits a recovery turn while keeping the count. It can be disabled per session or globally.

  — [gemini-cli loopDetectionService.ts](https://raw.githubusercontent.com/google-gemini/gemini-cli/main/packages/core/src/services/loopDetectionService.ts)
- **Model routing and fallback:**
  - **Fallback:** `ModelAvailabilityService` falls back on quota or server errors, prompting by default, and the switch lasts for the turn or the session.
  - **Internal utility calls** silently fall back from flash-lite to flash to pro.
  - **Defaults and precedence:** the default model is `auto`. Precedence runs from `--model` to `GEMINI_MODEL` to `model.name` to an experimental local Gemma router (`gemini gemma setup`) to the default.
  - **No learning:** the docs describe no learned routing.

  — [Model routing docs](https://geminicli.com/docs/cli/model-routing/)
- **Checkpointing:** off by default (`general.checkpointing.enabled`). Before any approved file-modifying tool runs, it saves a Git snapshot in a shadow repo `~/.gemini/history/<project_hash>` plus the conversation and the pending tool call as JSON. `/restore` reverts both and re-proposes the call. — [Checkpointing docs](https://geminicli.com/docs/cli/checkpointing/)

### Inferences
- Gemini CLI's loop detector and Piertanova's `stream_watch` share the same chunk heuristic: 50 characters, 10 repeats. Piertanova allows a 400-character average gap where Gemini CLI allows 250, and Gemini CLI adds a "≤ 5 unique periods" filter and resets on markdown structure. Those two additions could lower false positives.
- Auto Memory is the closest Google analogue to Piertanova's planned journal: offline, idle-time, evidence-thresholded, drafted into an inbox and applied only after user review. Piertanova must keep the extraction model local, whereas Auto Memory sends excerpts to Gemini.

### Gaps
- The classifier and numerical-classifier routing strategy internals were not checked in the source, since the docs page did not describe them.
- Jules was not researched. No learning-over-time feature for it was found within budget.

## 6. What ADK persists or learns across sessions; ADK evaluation and optimization

### Takeaway
ADK separates per-conversation `Session` state from a searchable long-term `MemoryService`. Vertex AI Memory Bank does LLM-based extraction and consolidation, in the cloud. ADK also ships `adk eval` and a developer-run `adk optimize` (GEPA or a simple critique-and-rewrite loop) that rewrites only root-agent and skill instructions against eval sets. Validation is not held out by default.

### Cited Findings
- **MemoryService API:**
  - `add_session_to_memory` ingests a completed session.
  - `add_events_to_memory` adds incremental events.
  - `add_memory` adds explicit `MemoryEntry` facts.
  - `search_memory` queries the store.
- **Implementations:**
  - `InMemoryMemoryService`: keyword match, not persistent.
  - `VertexAiMemoryBankService`: LLM extraction and consolidation with semantic search. `custom_metadata={"enable_consolidation": True}` merges new entries with related memories.
  - `VertexAiRagMemoryService`: vector retrieval over full conversations.
- **Retrieval tools:** `load_memory` (the agent decides when) and `preload_memory` (every turn).
- **Automatic saving:** done through an `after_agent_callback` calling `add_session_to_memory()`, or a Plugin `AfterRunCallback` in Go.

— [ADK memory docs](https://adk.dev/sessions/memory/)
- **Evaluation:**
  - **Formats:** `*.test.json` unit tests, `*.evalset.json` multi-turn sets, and `adk conformance` replay against recorded baselines.
  - **Ground-truth metrics:** `tool_trajectory_avg_score` (default threshold 1.0) and `response_match_score` (ROUGE-1, default 0.8).
  - **LLM-judged metrics:** rubric-based ones plus `hallucinations_v1` and `safety_v1`. Efficiency metrics are reported but never pass or fail a case.
  - **Other features:** user simulation. Evals run through `adk eval`, pytest `AgentEvaluator.evaluate` or the web UI.

  — [ADK evaluate docs](https://adk.dev/evaluate/)
- **Optimization:**
  - **Optimizers and scope:** `GEPARootAgentPromptOptimizer` and `GEPARootAgentOptimizer`, both experimental. The second also rewrites instructions of skills supplied through a `SkillToolset`. `SimplePromptOptimizer` loops execute, evaluate, critique, rewrite. None of them touch sub-agents or tools.
  - **Defaults:** `max_metric_calls`=100, minibatch 3. The optional validation set falls back to the train set.
  - **Output:** the original agent is not modified, and the CLI prints the optimized instructions.
  - **CLI:** `adk optimize <agent> --sampler_config_file_path …`.

  — [ADK optimize docs](https://adk.dev/optimize/)

### Inferences
- `adk optimize` is offline, developer-side optimization driven by evals. It maps onto Piertanova's eval harness, not onto anything the user runs.

### Gaps
- Session state prefixes (`user:`, `app:`, `temp:`) were not covered on the fetched page, so they are not verified here.

## 7. Ideas that transfer to Piertanova (≤4B, local, content-free, users never run evals)

### Takeaway
Do not port the Harness² loop. It needs repeated re-execution, a frontier editor and content-rich evidence. Port its *editing discipline* and its *artifact types*. Run any Harness²-style loop developer-side over Piertanova's eval suite, and on-device keep only small, bounded fixes learned from content-free counters.

### Inferences (each grounded in the findings above)
1. **Developer-side Harness² over `rust/evals/`.** Use a frontier editor offline to propose *invariant* edits (procedure, tool use) and *domain* edits (search, memory, reminders) as separate diffs to the system prompt, tool descriptions and the hint library. Probe each with `eval_harness --repeat 3` under matched settings, compose only edits that a named trajectory moment supports, and gate on `regression.toml` plus a Meta-Harness-style margin. Each idea comes from a source:
   - Scoping is worth 2.9 to 3.7 points in the Harness² ablation.
   - "A defect in 1/k is noise" matches the existing pass^k practice.
2. **Default to KEEP_BASE, and treat empty output as the worst outcome.** Any learned fix linked to a no-answer or cut-off turn is reverted immediately. This mirrors the "UNSAFE" rule, and Piertanova's `no_answer` and `cut_off` failure types already exist.
3. **Restart from H0 and keep lessons separately.** The on-device journal should never mutate the base prompt or schemas. Learned fixes live in a separate bounded overlay (aliases, routing recall, hints). Each fix carries a small evidence record, the content-free counterpart of EXPERIENCE.md: which counter fired, how often, and when it last helped. Fixes are retrieved per request and can be dropped wholesale.
4. **Prefer the cheapest effective component.** Harness² keeps always-on text minimal and pushes procedures into on-demand skills or scripts and *middleware that "cannot be ignored"*. For small models this argues for deterministic hooks over prompt text, a pattern Piertanova already follows with repair, loop guard and notes. The Harness² plugin that "appends a warning to tool results after N calls without an artifact" matches Piertanova's repeated-failure and search-budget notes exactly.
5. **Validator plus fall back to previous.** Every learned fix must pass a deterministic validator: a well-formed alias, a known tool, size limits. Otherwise it is discarded and the previous state kept, with the fallback recorded.
6. **Add what Harness² lacks.** Harness² names library consolidation and revising outdated experience as future work. Piertanova's overlay should have caps, expiry, decay and automatic revert when a fix's own counters worsen. A user-visible list, like Gemini CLI's `/memory inbox`, would allow review.
7. **Copy Auto Memory's eligibility gating for journal mining:**
   - mine only idle, completed sessions, never the active one
   - set a minimum session size
   - use lock and state files so nothing is scanned twice
   - require strong evidence to emit anything
   - produce drafts, never live edits
   - keep the extraction model local, unlike Gemini CLI
8. **Tool-guidance edits that small models benefit from, taken from Harness² case studies:**
   - "retry ONCE, not many reworded variants"
   - "do not search the web for facts already in the workspace"
   - "reopen and verify what you wrote"

   These are candidates for the hint library and for eval cases.
9. **Refine the loop detector with Gemini CLI's checks.** Add Gemini CLI's "≤ 5 unique periods" filter and reset on markdown structure to `stream_watch`. Consider tool-cycle detection with period 2 to 5, which catches A-B-A-B alternation that the current equal-call skip may miss. Treat an LLM-judged loop check as too costly for 4B models.
10. **Expect transfer across models but verify it.** Harness² harnesses moved between executors with gains that varied widely (+0.3 to +17.3). A prompt or hint set tuned on Qwen3.5-4B should be re-checked on LFM3 1.7B before shipping.

### Gaps
- Whether a ≤4B model can act as its *own* editor is untested. Harness²'s smallest same-model editor was GLM-5.
- Content-free signals (counters with no trajectories) are far weaker than the full trajectories Harness² reads. No source tests harness learning from content-free telemetry alone.
