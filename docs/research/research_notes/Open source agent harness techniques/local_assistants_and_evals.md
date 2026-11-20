# Local-first assistants: small-model techniques and agent evaluation practices

Research date: 2026-11-20. These notes cover only what Piertanova does not already do: production-prompt offline harness, canned tool outputs, expected tools/args/substrings/max calls, 3 repeats, regression vs hard suites, and GGUF/hardware-derived launch settings. About 25 tool calls were used. Several projects in the brief (Jan, Msty, Khoj, Leon, LocalAI, GPT4All, Goose, OpenHands, promptfoo, DeepEval) were not checked against primary sources in this pass. They are listed under Gaps, not described from memory.

## (a) Small-model techniques in local assistants: prompting, tool exposure, native vs prompt-based tool calling, fallbacks

### Takeaway
The field has largely given up on prompt-based ("legacy/default") tool calling. Open WebUI now calls it unsupported, and LM Studio keeps it only as a lower-quality fallback. The two levers that clearly help small local models drive tools are:
1. **Handle simple commands outside the LLM, deterministically and local-first.** Home Assistant sends a request to the LLM only when its own matcher fails.
2. **Shrink the tool and entity surface per request.** Home Assistant allows one API per agent and advises fewer than 25 exposed entities. The "Less is More" paper uses dynamic tool selection.

Both match directions Piertanova already takes (routing.rs, argument repair). The main new idea is a deterministic intent fast path in front of the model for high-frequency commands such as reminders and memory saves.

### Cited Findings
**Home Assistant (the strongest example of a small local model driving tools)**
- Local-first pipeline: Assist handles commands first and sends only questions or unrecognized commands to the configured AI. "Turn on the kitchen light" never reaches the LLM. Recent commands are passed to the AI agent so that follow-ups work (e.g. "Add rice" after "Add milk to my shopping list"). The Sept 2025 test rig was gemma3:4b on Ollama. — [HA blog, 2025-09-11](https://www.home-assistant.io/blog/2025/09/11/ai-in-home-assistant)
- The "prefer handling commands locally" setting (Feb 2025) always tries the built-in conversation agent before the LLM, and conversation history is shared with the LLM. — [HA Voice chapter 9, 2025-02-13](https://home-assistant.io/blog/2025/02/13/voice-chapter-9-speech-to-phrase)
- Tool-surface limits: "an AI agent will only have access to one API at a time," because smaller models get confused by larger API surfaces. The default LLM API is built on the intent system and limited to device control and queries. Users choose which entities are exposed. NVIDIA engineers found that one agent with complex multi-task instructions "confused the AI model," so they recommend one agent per task plus a selector agent. — [HA blog, 2024-06-07](https://www.home-assistant.io/blog/2024/06/07/ai-agents-for-the-smart-home/)
- Prompt templating: agent instructions can be a template "rendered on the fly," so live house state goes into the prompt. LLM APIs append a partial prompt telling the model when and how to use their tools. — [HA blog, 2024-06-07](https://www.home-assistant.io/blog/2024/06/07/ai-agents-for-the-smart-home/)
- Community guidance (not official): expose fewer than 25 entities for local experiments; smaller models make more mistakes; only tool-capable models can control HA. — [HA community thread](https://community.home-assistant.io/t/my-journey-to-a-reliable-and-enjoyable-locally-hosted-voice-assistant/944860); [insiderllm guide](https://insiderllm.com/guides/home-assistant-local-llm-guide/) (secondary)
- Structured "AI Tasks": `ai_task.generate_data` takes `instructions`, a `structure` schema and attachments. A default AI Task entity lets users swap the model in one step. — [HA blog, 2025-09-11](https://www.home-assistant.io/blog/2025/09/11/ai-in-home-assistant)
- HA says local models "using 8GB or more of VRAM are nearly keeping up" with cloud models. It gives no numbers. — [HA blog, 2025-09-11](https://www.home-assistant.io/blog/2025/09/11/ai-in-home-assistant)

**Open WebUI**
- Native (Agentic) mode is now the default. Tool definitions go to the provider API as structured parameters, so they "don't invalidate the KV cache between turns". It enables built-in tools (memory, notes, knowledge) and multi-step chaining. — [Open WebUI tools docs](https://docs.openwebui.com/features/extensibility/plugin/tools/)
- The prompt-based mode is now "Legacy" and labeled unsupported: no bug fixes or new features. It injects a long template that changes every turn, which breaks KV caching. Parsing free-text tool requests is fragile for multi-step chaining. It is set via `function_calling: "legacy"` per model, per chat or globally. — [Open WebUI tools docs](https://docs.openwebui.com/features/extensibility/plugin/tools/)
- The docs say models under roughly 30B "often produce malformed JSON or fail multi-step chains". Open WebUI repairs some common argument mistakes before execution. Switching to Legacy is *not* a recommended fallback; the options are a stronger model or offloading tool chats to a cloud model. The docs list a minimum-tier model list (e.g. Qwen 3.6 27B locally). — [Open WebUI tools docs](https://docs.openwebui.com/features/extensibility/plugin/tools/)

**LM Studio**
- Two tool-use tiers:
  - **Native:** LM Studio supports the model's tool format and the chat template handles tools.
  - **Default:** a custom system prompt for models without a tool-capable template.
  - Native "will generally perform better." Smaller or untrained models "may output improperly formatted tool calls." Requires 0.3.6 or later. — [LM Studio tool-use docs](https://lmstudio.ai/docs/advanced/tool-use); [LM Studio OpenAI-compat tools](https://lmstudio.ai/docs/developer/openai-compat/tools)

**Ollama**
- Tool-call parser (2025-05-28): it reads each model's template to learn its tool-call prefix and streams content while suppressing tool tokens. It handles partial prefixes and falls back to bare JSON only at the start of output; JSON that doesn't match the tool format is returned as content. It fixes duplicate calls that older versions emitted when a model referred to an earlier call. Ollama says, anecdotally, that 32k+ context improves tool calling. — [Ollama blog: streaming tool calls](https://ollama.com/blog/streaming-tool)
- Thinking (2025-05-30): a `think` boolean on `/api/chat` and `/api/generate` returns reasoning in a separate `thinking` field. CLI flags: `--think`, `--think=false`, `--hidethinking`. Interactive: `/set think`, `/set nothink`. Launch models: DeepSeek R1, Qwen 3. — [Ollama blog: thinking](https://ollama.com/blog/thinking)

**Aider (coding, but a reference for weak-model handling)**
- Advice for weak or local models:
  - Fall back to the `whole` edit format.
  - Ollama's small default context "silently discards data".
  - Quantized models follow system prompts worse.
  - Above about 25k tokens most models get distracted from the system prompt. — [Aider edit-errors](https://aider.chat/docs/troubleshooting/edit-errors.html)
- Architect/editor split (2024-09-26): one model reasons and a second turns the plan into well-formed edits. Pass-rate gains include:
  - GPT-4o-mini + GPT-4o-mini (whole): 60.2% vs 55.6% solo.
  - GPT-4o pair: 75.2% vs 71.4%.
  - o1-mini + DeepSeek: 71.4% vs 61.1%.
  - Even self-pairing helps. — [Aider architect post](https://aider.chat/2024/09/26/architect.html)

**Research on tool surface for small models**
- "Less is More" (DATE 2025, arXiv 2411.15399): fine-tuning-free dynamic tool selection narrows the tools shown to the model. Models were 1.5B–8B. The abstract reports higher agentic success, up to 70% less execution time and up to 40% less power on edge hardware. — [arXiv 2411.15399](https://arxiv.org/html/2411.15399v1)

### Inferences
- Piertanova's routing.rs already does per-request schema selection. The HA evidence suggests going further: a deterministic matcher, built on the existing honesty and repair grammar, for very common phrasings ("remind me at X to Y", "remember that…"). It would bypass the model entirely and pass the turn as history to the LLM for follow-ups.
- Open WebUI's point that changing injected prompts break KV reuse confirms Piertanova's choice to keep system prompt and schemas byte-stable. Note the tension: per-request tool routing changes the schema set and so also changes the prefix. Measure prefix-cache hit rate by route.
- An architect/editor-style split could map to "small model formats the tool call / large model plans" or the reverse. Aider's evidence is for frontier coding models, not for 1.7B–4B.

### Gaps
- No primary-source detail was gathered on Jan, Msty, Khoj, Leon, LocalAI (grammar-constrained function calling), GPT4All or AnythingLLM's "untooled" agent mode. The AnythingLLM docs URL returned 404.
- No official per-model numbers from the HA Home LLM Leaderboard were found in this pass. One vendor (Selora) self-reports 84% (1.7B) and 88% (14B) on the HA assist benchmark, with a 196-case assist-mini column — [Selora blog](https://selorahomes.com/blog/selora-ai-llm-v0.6.1/). These are unverified vendor claims.

## (b) Model-specific tuning: sampling, templates, thinking toggles, per-model profiles

### Takeaway
Vendors publish mode-specific sampling. Qwen3.5 asks for a high presence penalty (1.5) and temperature 1.0 when thinking. LFM2 asks for low temperature (0.3) and min_p 0.15. Both vendors say not to use greedy decoding (Qwen) and to strip thinking from history. Qwen3.5 dropped the `/think` and `/no_think` soft switches, so thinking is toggled only through `chat_template_kwargs.enable_thinking`. A harness should store these per model and per mode, not globally.

### Cited Findings
- Qwen3.5-4B model card (Feb 2026):
  - Thinking, general: T=1.0, top_p=0.95, top_k=20, min_p=0, presence_penalty=1.5.
  - Thinking, precise coding: T=0.6, presence 0.
  - Instruct (non-thinking), general: T=0.7, top_p=0.8, top_k=20, presence 1.5.
  - Instruct, reasoning: T=1.0. The card gives two inconsistent settings, top_p 1.0/top_k 40/presence 2.0 vs top_p 0.95/top_k 20/presence 1.5. — [Qwen3.5-4B card](https://huggingface.co/Qwen/Qwen3.5-4B)
- Qwen3.5 thinking is on by default and disabled with `chat_template_kwargs: {enable_thinking: false}`. The `/think` and `/nothink` soft switches are *not* supported (unlike Qwen3). Parsers: `--tool-call-parser qwen3_coder`, `--reasoning-parser qwen3`. History should hold only final outputs, not thinking; non-template frameworks must enforce this themselves. The card recommends 128K context or more to preserve thinking quality. — [Qwen3.5-4B card](https://huggingface.co/Qwen/Qwen3.5-4B)
- Qwen3-4B:
  - Thinking: T=0.6, top_p=0.95, top_k=20.
  - Non-thinking: T=0.7, top_p=0.8, top_k=20.
  - "DO NOT use greedy decoding" (degradation and endless repetition).
  - presence_penalty 0–2 against repetition, at some risk of language mixing.
  - Soft switches `/think` and `/no_think` exist, and the latest one wins. — [Qwen3-4B card](https://huggingface.co/Qwen/Qwen3-4B)
- Liquid LFM2 (the closest published card to LFM3 found):
  - Sampling: temperature=0.3, min_p=0.15, repetition_penalty=1.05.
  - Recommended for agentic tasks, extraction and RAG; not for knowledge-intensive tasks or coding.
  - Tool format: JSON tool list between `<|tool_list_start|>`/`<|tool_list_end|>` in the system prompt, Pythonic call list between `<|tool_call_start|>`/`<|tool_call_end|>`, results under the `tool` role.
  - Liquid recommends fine-tuning on narrow use cases (LoRA via Unsloth or TRL, DPO). — [LFM2-1.2B card](https://huggingface.co/LiquidAI/LFM2-1.2B)
- Per-model profiles in harnesses:
  - Open WebUI sets function-calling mode per model, per chat, or globally via `DEFAULT_MODEL_PARAMS`. — [Open WebUI tools docs](https://docs.openwebui.com/features/extensibility/plugin/tools/)
  - Aider points to "advanced model settings" pages for per-model config. Not read in this pass. — [Aider edit-errors](https://aider.chat/docs/troubleshooting/edit-errors.html)

### Inferences
- If Piertanova currently sends one global sampling config, the Qwen3.5 card implies a different config for thinking vs non-thinking. Presence penalty 1.5 is a notable difference from typical defaults, and it interacts with JSON tool-call emission because tool keys repeat. This is worth an A/B in the eval harness with `--repeat 3`.
- Qwen3.5's lack of soft switches means any quick thinking toggle must work through template kwargs or the engine's equivalent (llama.cpp `--reasoning-budget`/chat-template kwargs; oMLX). Writing "/no_think" into the prompt will not work.
- Qwen3.5's 128K-context advice conflicts with a 6 GB VRAM budget. Effective thinking quality at small context should be measured, not assumed.

### Gaps
- No LFM3-specific model card was fetched; LFM2 values are a proxy. Gemma and Phi agent settings were not fetched.
- No independent evidence was found that following vendor sampling settings changes tool-call accuracy for 1.7B–4B models.

## (c) Router / cascade designs

### Takeaway
RouteLLM is the main open evidence. Learned routers cut strong-model calls substantially on chat-style quality (MT Bench: 3.66x cost savings at 50% of the quality gap), but barely beat random on MMLU and GSM8K without augmented training data. Aider's planner/editor split is the best-documented two-model cascade gain. Home Assistant's deterministic-first, LLM-second pipeline is the most relevant "cascade" for a local assistant.

### Cited Findings
- RouteLLM (arXiv 2406.18665, v4 Feb 2025):
  - Router types: similarity-weighted Bradley-Terry, matrix factorization, BERT classifier, Llama-3-8B causal classifier.
  - Training data: about 65k Chatbot Arena pairs, optionally augmented with about 1.5k MMLU gold labels or about 120k GPT-4-judged samples (~$700).
  - GPT-4 vs Mixtral results:
    - MT Bench (MF router): CPT50=13.4% GPT-4 calls (3.66x savings), CPT80=31.3% (2.49x).
    - MMLU: about 35.5% and 70% (1.41x / 1.14x).
    - GSM8K: 33.6% and 63.3% (1.49x / 1.27x).
    - Arena-only routers are near random on MMLU and GSM8K.
  - Routers transfer when the model pair is swapped. — [RouteLLM full paper](https://arxiv.org/html/2406.18665v4); [abstract](https://arxiv.org/abs/2406.18665)
- Aider architect/editor results are listed in section (a). — [Aider](https://aider.chat/2024/09/26/architect.html)
- HA/NVIDIA: a selector agent routes to single-task agents. — [HA blog 2024-06-07](https://www.home-assistant.io/blog/2024/06/07/ai-agents-for-the-smart-home/)
- Open WebUI's fallback for weak local tool calling is to offload tool chats to a cloud model. — [Open WebUI tools docs](https://docs.openwebui.com/features/extensibility/plugin/tools/)

### Inferences
- For Piertanova, a local 1.7B→4B escalation would need a router signal. RouteLLM shows generic preference routers do poorly on reasoning without domain labels. Harness-observable signals are likely better than a learned router: repair failures, loop-guard skips, markup-only answers, and honesty corrections are already computed. "Escalate on failure signal" fits the existing code better than "predict difficulty up front." This is an inference, not measured.

### Gaps
- No 2025–2026 primary sources on speculative cascades or small-planner/large-executor setups specific to local assistants were collected. No data on 1.7B↔4B local cascades was found.

## (d) Evaluation practices: harness testing, judges vs deterministic checks, flakiness, regression gating

### Takeaway
Current practice:
- Deterministic outcome/state checks where possible (tau-bench DB state, BFCL AST/state).
- pass^k to measure consistency.
- Calibrated LLM judges only for open-ended output.
- Capability suites that "graduate" into near-100% regression suites.

Gemini CLI codifies stochastic tolerance as per-test policies (USUALLY_PASSES → ALWAYS_PASSES once nightly data shows stability). Piertanova already has the regression/hard split. What it lacks is pass^k reporting, per-case stability policies, negative "should not call tool" cases at scale, and failure-to-case conversion from real use.

### Cited Findings
- Anthropic, "Demystifying evals for AI agents" (2026-01-09):
  - Grade the final environment *outcome*, not the agent's claim and not a rigid step order; give partial credit for multi-part tasks.
  - Grader tiers: code-based, model-based (calibrated against humans, with an "Unknown" option, one judge per dimension) and human.
  - pass@k vs pass^k: 75% per-trial means about 42% pass^3.
  - Capability evals start low; regression evals sit near 100%; saturated capability evals graduate to regression.
  - Start with 20–50 tasks from real failures, and turn bug or support reports into tasks.
  - Include both "should" and "should not" cases, because one-sided evals cause e.g. over-searching.
  - Start each trial in a clean environment.
  - Read transcripts before trusting scores. — [Anthropic engineering](https://www.anthropic.com/engineering/demystifying-evals-for-ai-agents)
- tau-bench (arXiv 2406.12045, 2024-06-17): an LLM-simulated user and domain API tools with policy docs. Success is judged by comparing the final database state with the annotated goal state. It introduced pass^k; gpt-4o solves fewer than 50% of tasks and has pass^8 below 25% in retail. — [arXiv 2406.12045](https://arxiv.org/abs/2406.12045)
- BFCL v4 (2025-07-17):
  - Weights: Agentic 40% (web search 200 + memory 465 entries), Multi-turn 30% (base, missing function, missing parameter, long context; 200 each), Live 10%, Non-live 10%, Hallucination/irrelevance 10%.
  - Format Sensitivity: 26 prompt/return-format configs × 200 cases.
  - The web-search tool has simulated fetch failures (503/429/403/timeouts).
  - Verification is AST-based or state-transition based; web search is scored by normalized exact match. — [BFCL v4 blog](https://gorilla.cs.berkeley.edu/blogs/15_bfcl_v4_web_search.html)
- Gemini CLI behavioral evals: policies are `ALWAYS_PASSES`, `USUALLY_PASSES` and `USUALLY_FAILS`. New evals must start as USUALLY_PASSES and are promoted only after nightly data proves stability; ALWAYS_PASSES "locks in regression". A validator rejects invalid policies, and a repo agent skill guides writing evals. — [geminicli.com behavioral evals](https://geminicli.com/docs/behavioral-evals/); [skill mirror](https://claudskills.com/skills/behavioral-evals/SKILL.md) (secondary)
- Inspect AI: built-in `model_graded_qa()` (open-ended, with guidance in target) and `model_graded_fact()` (checks that a stated fact is present); built-in scorers report accuracy and stderr. Epoch reducers (pass_at_k, at_least, etc.) are on the Scoring Metrics page, which was not fetched. — [Inspect scorers](https://inspect.aisi.org.uk/scorers.html)
- Home Assistant evals (home-assistant-datasets):
  - Synthetic Home: a YAML-defined home (areas, devices, states) is loaded into a real HA instance so every model faces identical state.
  - Datasets: `assist` (corner cases, medium home), `assist-mini` (few entities, for small models), `intents` (from intent-repo unit tests, very large home).
  - Scoring: pytest against ground-truth actions; human 1–3 ratings (via Doccano) for area summaries.
  - Automation generation is graded like a software benchmark with per-record tests.
  - Feeds the Home LLM Leaderboard. — [allenporter/home-assistant-datasets](https://github.com/allenporter/home-assistant-datasets); [HA blog 2025-09-11](https://www.home-assistant.io/blog/2025/09/11/ai-in-home-assistant); [HA blog 2024-06-07](https://www.home-assistant.io/blog/2024/06/07/ai-agents-for-the-smart-home/)
- Cost/latency tracking: HA reports time-to-first-speech (streaming Piper 0.56 s vs 5.31 s non-streaming). — [HA blog 2025-09-11](https://www.home-assistant.io/blog/2025/09/11/ai-in-home-assistant)

### Inferences
- Run outcome-state grading against a canned in-memory store instead of argument matching alone. Piertanova's canned tools could expose a fake memory and reminder store and compare final state, as tau-bench does. This would accept valid alternate argument forms that `expect_args_any` currently has to enumerate.
- Report pass^3 next to the mean. With 3 repeats already run, pass^3 costs nothing extra and exposes flakiness that a 94–97% mean hides.
- Adopt Gemini-CLI-style per-case policies. Regression cases gate at ALWAYS_PASSES (pass^3 required); hard cases are USUALLY_PASSES/USUALLY_FAILS and tracked over time. Promote cases after stable runs. This answers the "saturated suite" problem.
- Borrow BFCL's categories that the current suites may be thin on: missing-parameter (ask the user rather than guess), missing-function, irrelevance (no tool should be called), format sensitivity, and tool failures injected into canned outputs (e.g. search 503).

### Gaps
- Not verified in this pass: OpenHands' evaluation harness, Goose evals, promptfoo assertions and CI gating, DeepEval metrics, tau2-bench changes, Inspect epoch reducer specifics, and Aider's benchmark methodology (Exercism, two tries, percent well-formed).

## (e) Synthetic test generation and user-feedback loops

### Takeaway
Home Assistant generates synthetic homes and cases with an LLM from seed examples and checks them in. Anthropic recommends converting real user failures into eval tasks. Primary documentation of thumbs-up/down → prompt-improvement loops in local assistants was not obtained in this pass.

### Cited Findings
- home-assistant-datasets uses an LLM to generate data from a small set of seed examples plus a prompt, persists the results, and runs the pipeline through Jupyter notebooks. Synthetic devices are kept in a registry. — [allenporter/home-assistant-datasets](https://github.com/allenporter/home-assistant-datasets)
- Turn bug-tracker and support-queue failures into tasks, require two experts to agree on pass/fail, and provide a reference solution. — [Anthropic engineering](https://www.anthropic.com/engineering/demystifying-evals-for-ai-agents)
- Liquid recommends narrow-task fine-tuning (SFT LoRA, DPO) for small models. This implies captured task data would feed fine-tuning. — [LFM2-1.2B card](https://huggingface.co/LiquidAI/LFM2-1.2B)

### Inferences
- In a privacy-first app, an opt-in local "report this answer" action that saves the request trace (prompt, tool calls and results, with the environment block) as a draft eval case would match Anthropic's failure-to-task loop without any telemetry. Piertanova's diagnostics are already opt-in and content-free by design, so this would need an explicit, separate consent path.
- A seed-plus-LLM generator, like HA's, could expand phrasing variety for existing cases (dates, paraphrases), with a human review step before admission.

### Gaps
- Open WebUI's evaluation/feedback docs (thumbs, arena, Elo leaderboard) returned 404 at the guessed URL and were not verified. No primary sources were obtained on trace-capture feedback loops in Jan, LM Studio, Khoj or AnythingLLM.
