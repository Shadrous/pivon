# Agent loop control in open-source harnesses (loop detection, verification, planning, reasoning budgets, retries, action design)

Research date: 2026-11-20. Source code was read from each project's default branch on that date unless a date is given. Piertanova already has: a skip-repeat loop guard with `tool_choice: none` forcing, a usefulness-based search budget, an honesty check for claimed actions, a retry for citing without searching, and per-level thinking budgets. These notes focus on what goes beyond that.

## Loop/stuck detection: what patterns do harnesses detect, and how do they recover?

### Takeaway
Every major harness detects exact repeats of the same tool call (canonical JSON, thresholds 3–5). The more advanced ones add four things Piertanova lacks. (1) Cycle detection for A-B-A-B patterns: OpenHands alternating pattern, Gemini CLI cycles of length 1–5. (2) Same-action-same-error streaks, with a specific corrective nudge that names the failing tool and error before a hard stop (OpenHands). (3) Detection of repeated streamed text ("chanting") inside one response (Gemini CLI). (4) An LLM judge for semantic loops on long runs (Gemini CLI). Recovery is almost always staged: a soft nudge first (a "step back and rethink" message injected as feedback), then a hard stop or ask-the-user.

### Cited Findings
**OpenHands (software-agent-sdk, V1 SDK; the old `openhands/controller/stuck.py` path in the main repo no longer exists)**
- `StuckDetector` in `openhands-sdk/openhands/sdk/conversation/stuck_detector.py` checks five scenarios. Its docstring lists (1) repeating action-observation, (2) repeating action-error cycles, (3) agent monologue, meaning repeated messages without user input, (4) alternating action-observation patterns, and (5) context-window error loops. Scenario 5 currently returns `False` with a TODO. It scans only events since the last user message, up to `MAX_EVENTS_TO_SCAN_FOR_STUCK_DETECTION = 20` — [stuck_detector.py](https://github.com/OpenHands/software-agent-sdk/blob/main/openhands-sdk/openhands/sdk/conversation/stuck_detector.py)
- The default thresholds (`StuckDetectionThresholds` in `openhands-sdk/openhands/sdk/conversation/types.py`) are action_observation=4, action_error=3, monologue=3 and alternating_pattern=6. All are configurable. — [types.py](https://github.com/OpenHands/software-agent-sdk/blob/main/openhands-sdk/openhands/sdk/conversation/types.py)
- The alternating check takes the last 6 actions and 6 observations and requires `action[i] == action[i+2]` and `obs[i] == obs[i+2]`, which is an [A,B,A,B,A,B] pattern. Equality ignores IDs and metrics and compares source, thought and arguments. For invalid calls it compares the validated arguments. — [stuck_detector.py](https://github.com/OpenHands/software-agent-sdk/blob/main/openhands-sdk/openhands/sdk/conversation/stuck_detector.py)
- Monologue detection counts consecutive agent `MessageEvent`s with no user message in between. Condensation summaries do not break the run. Any action or observation does. — [stuck_detector.py](https://github.com/OpenHands/software-agent-sdk/blob/main/openhands-sdk/openhands/sdk/conversation/stuck_detector.py)
- Action-error streaks count parallel calls in one response as a single attempt ("the model sees their errors together"). For validation failures, two errors count as "the same" if they fail on the same fields. A guard (`_invalid_calls_share_response`) keeps several invalid calls inside one response from looking like a loop before the model has seen any error. — [stuck_detector.py](https://github.com/OpenHands/software-agent-sdk/blob/main/openhands-sdk/openhands/sdk/conversation/stuck_detector.py)
- **Graduated recovery (issue #4331):** `get_action_error_nudge()` fires once when the streak first reaches the threshold (3). The hard STUCK state fires only "one repeat past the threshold". The nudge text is specific:
  - for validation failures: "Your calls to `X` have failed validation 3 times without resolving the failing fields. Latest error: …. Correct the invalid or missing fields or try a different approach before calling this tool again."
  - otherwise: "You've called `X` with the same arguments 3 times in a row and gotten the same error each time: … Repeating the exact same call again will not work — review the error message and either correct the arguments or try a different approach."
  - The integration test is named "4 identical failing calls: nudge after the 3rd, hard STUCK after the 4th", and a second test covers "recovers after nudge when model self-corrects" — [stuck_detector.py](https://github.com/OpenHands/software-agent-sdk/blob/main/openhands-sdk/openhands/sdk/conversation/stuck_detector.py); [test_stuck_detector_nudge.py](https://github.com/OpenHands/software-agent-sdk/blob/main/tests/sdk/conversation/local/test_stuck_detector_nudge.py)
- The nudge is de-duplicated per error event (`_last_nudged_error_event_id`). An empty or reasoning-only response that adds no new action therefore does not re-fire it. — [stuck_detector.py](https://github.com/OpenHands/software-agent-sdk/blob/main/openhands-sdk/openhands/sdk/conversation/stuck_detector.py)

**Gemini CLI (`packages/core/src/services/loopDetectionService.ts`)**
- Tool-call loops: each call is hashed (SHA-256 of name plus JSON args). The service looks for repeating cycles of length 1–5 in the last 25 calls and flags one when a cycle repeats `TOOL_CALL_LOOP_THRESHOLD = 5` times — [loopDetectionService.ts](https://github.com/google-gemini/gemini-cli/blob/main/packages/core/src/services/loopDetectionService.ts)
- Content "chanting" loops work on streamed text:
  - A sliding 50-character window (`CONTENT_CHUNK_SIZE = 50`) is hashed, and hash hits are confirmed by exact match.
  - A loop needs `CONTENT_LOOP_THRESHOLD = 10` occurrences of one chunk, with an average gap of at most 250 characters between them.
  - History is capped at `MAX_HISTORY_LENGTH = 5000`.
  - Detection is skipped inside code blocks. Tracking resets on tables, lists, headings and dividers, and when a tool call arrives — [loopDetectionService.ts](https://github.com/google-gemini/gemini-cli/blob/main/packages/core/src/services/loopDetectionService.ts)
- LLM-based loop check:
  - It starts only after `LLM_CHECK_AFTER_TURNS = 30`. The first interval is 10 turns, then it adapts between 5 and 15 as `round(5 + 10*(1-confidence))`, so higher suspicion means more frequent checks.
  - The checker gets the last 20 history entries plus the original user request.
  - `LOOP_DETECTION_SYSTEM_PROMPT` defines an unproductive state as at least 5 repetitive actions with no forward progress. It states that batch work across different files and retries with varied arguments are *not* loops.
  - The output is JSON (`unproductive_state_analysis`, `unproductive_state_confidence`). A loop needs confidence ≥ 0.9 from the `loop-detection` model, confirmed by a second `loop-detection-double-check` model when that model is available — [loopDetectionService.ts](https://github.com/google-gemini/gemini-cli/blob/main/packages/core/src/services/loopDetectionService.ts)
- Recovery, in `packages/core/src/core/client.ts`:
  - On the first detection (count==1), the stream is cut and `_recoverFromLoop` clears the flag and sends: "System: Potential loop detected. Details: …. Please take a step back and confirm you're making forward progress. If not, take a step back, analyze your previous actions and rethink how you're approaching the problem. Avoid repeating the same tool calls or responses without new results."
  - On a second detection (count>1), the turn is aborted with a `LoopDetected` event.
  - The session is also capped at `MAX_TURNS = 100` — [client.ts](https://github.com/google-gemini/gemini-cli/blob/main/packages/core/src/core/client.ts)
- "Next speaker" check: after a turn ends without tool calls, `checkNextSpeaker` (in `utils/nextSpeakerChecker.ts`) asks an LLM whether the model or the user should speak next. If the answer is "model", the harness sends "Please continue." This catches answers that stopped early mid-task. — [client.ts](https://github.com/google-gemini/gemini-cli/blob/main/packages/core/src/core/client.ts)

**Roo Code**
- `ToolRepetitionDetector` (`src/core/tools/ToolRepetitionDetector.ts`) serializes name+params with `safe-stable-stringify` and counts only *consecutive* identical calls. The default limit is 3, so the 4th identical call is blocked; 0 disables the check. On detection it resets its own state and returns `allowExecution: false` with an `askUser` payload (`mistake_limit_reached`), which hands control to the user. There are no per-tool exemptions — [ToolRepetitionDetector.ts](https://github.com/RooCodeInc/Roo-Code/blob/main/src/core/tools/ToolRepetitionDetector.ts)
- The limit is shared with `consecutiveMistakeLimit` (`DEFAULT_CONSECUTIVE_MISTAKE_LIMIT = 3` in `packages/types/src/provider-settings.ts`). Task.ts builds the detector with that limit, so tool errors and repetitions use one user-configurable budget — [Task.ts](https://github.com/RooCodeInc/Roo-Code/blob/main/src/core/task/Task.ts); [provider-settings.ts](https://github.com/RooCodeInc/Roo-Code/blob/main/packages/types/src/provider-settings.ts)

**Cline (new SDK, `sdk/packages/core/src/runtime/safety/loop-detection.ts`)**
- Consecutive identical calls (key-sorted JSON signature) use a two-stage threshold: `softThreshold: 3` returns "Detected 3 consecutive identical calls to `X`; consider trying a different approach.", and `hardThreshold: 5` returns "…stopping to avoid a loop." — [loop-detection.ts](https://github.com/cline/cline/blob/main/sdk/packages/core/src/runtime/safety/loop-detection.ts)

**Goose (repo moved to aaif-goose/goose)**
- Goose runs tool calls through a `ToolInspectionManager` (`crates/goose/src/tool_inspection.rs`), and a `RepetitionInspector` is one of its inspectors. Its test `test_repetition_inspector_denies_after_exceeding_and_resets_on_param_change` builds `RepetitionInspector::new(Some(2))`: calls beyond the max identical count are denied, and the counter resets when parameters change. Repetition is handled as a permission decision, not as a message to the model — [repetition_inspector_tests.rs](https://github.com/aaif-goose/goose/blob/main/crates/goose/tests/repetition_inspector_tests.rs); [tool_inspection.rs](https://github.com/aaif-goose/goose/blob/main/crates/goose/src/tool_inspection.rs)

**smolagents**
- No loop detector. It relies on `max_steps` (default 20) and periodic re-planning; see the planning and turn-limit sections — [agents.py](https://github.com/huggingface/smolagents/blob/main/src/smolagents/agents.py)

### Inferences
- Piertanova skips *successful* repeats, but nothing targets **failing** repeats (same call, same error). OpenHands' threshold of 3, with a nudge that names the tool, the error and the failing fields, plus a hard stop at 4, carries over directly. It fits small models well, because they often retry an invalid call unchanged.
- A cycle detector (A-B-A-B over a window of about 25 calls, as Gemini CLI and OpenHands do) would catch search→fetch→search→fetch oscillation, which a "same as an earlier call" check misses when arguments differ slightly. Piertanova's 60% word-overlap rule already covers part of this.
- Gemini CLI's 50-character streaming chunk detector is cheap, runs in-stream, and targets degenerate repetition, which is a known small-model and long-thinking failure (s1 also notes repetition loops when thinking is forced too long). It could cut a runaway thinking or answer stream early. It skips code blocks and resets on lists and tables to avoid false positives.
- An LLM loop judge is unlikely to pay off for Piertanova. It starts only after 30 turns, and Piertanova's requests are short. With a 4B model it would also cost a full extra inference.
- The "next speaker" check is a cheap pattern to borrow without an LLM: Piertanova could check heuristically for answers like "I will now search…" that end with no tool call.

### Gaps
- Codex CLI (`openai/codex`, codex-rs): no dedicated loop-detection module turned up in the file tree (searches for "loop" and "stuck" names found nothing obvious). It appears to rely on model behavior and user interruption. Not confirmed.
- OpenCode: older versions had a `doom_loop` permission (asking the user after repeated identical calls), but the current permissions docs say `doom_loop` "is not a current V2 Core permission action" ([opencode permissions](https://opencode.ai/docs/permissions/)). The current threshold or replacement could not be located because the repo moved to anomalyco/opencode and its tree is large.
- Continue and Aider: no loop detectors found. Aider bounds its reflection loop (see below). Continue was not inspected.
- Goose's default repetition limit (whether it is `None`, meaning off, by default) was not confirmed.

## Self-verification and feedback loops: which help, which hurt (especially for small models)?

### Takeaway
Verification grounded in **external, deterministic signals** (linters, tests, validators, tool errors) consistently helps and is used in production harnesses (SWE-agent lint guardrail: +3.0 points; Aider auto-lint with up to 3 reflections; smolagents `final_answer_checks`). **Intrinsic** self-critique ("check your answer" with no new information) does not reliably help and can hurt (Huang et al., ICLR 2024). For small models, reflection helps mainly when it is trained in or driven by concrete error text. Piertanova's honesty, citation and repair checks are already of the "external deterministic" kind. Expanding them is better supported than adding LLM self-critique turns.

### Cited Findings
- SWE-agent ablation (SWE-bench Lite, GPT-4 Turbo, Table 3). Edit with lint guardrail: 18.0% resolved. Without linting: 15.0%. No edit command: 10.3% — [SWE-agent paper](https://arxiv.org/html/2405.15793v3)
- SWE-agent failure analysis:
  - 51.7% of trajectories had at least one failed edit.
  - The chance of eventual edit success drops from 90.5% to 57.2% after a single failed edit.
  - A prominent failure mode is that "models repeatedly edit the same code snippet", usually after an edit introduced a syntax error, which is what the guardrail blocks — [SWE-agent paper](https://arxiv.org/html/2405.15793v3)
- Aider lints edited files by default (`--no-auto-lint` turns it off). It runs the user's tests after each edit only with `--auto-test`. On a non-zero exit it feeds the output back so the model can fix the errors — [Aider lint/test docs](https://aider.chat/docs/usage/lint-test.html)
- Aider caps that feedback loop: `max_reflections = 3` in `aider/coders/base_coder.py`, then warns "Only 3 reflections allowed, stopping." — [base_coder.py](https://github.com/Aider-AI/aider/blob/main/aider/coders/base_coder.py)
- smolagents `final_answer_checks`:
  - Each check is called as `check(final_answer, memory, agent=agent)` before a final answer is accepted.
  - A falsy result or an exception becomes an `AgentError` stored on the step, and the loop *continues*, so the model sees the failure and tries again.
  - Tool argument and execution errors are likewise fed back with hints ("Please try again or use another tool") instead of aborting — [agents.py](https://github.com/huggingface/smolagents/blob/main/src/smolagents/agents.py)
- "Large Language Models Cannot Self-Correct Reasoning Yet" (Huang et al., ICLR 2024, arXiv 2310.01798): LLMs "struggle to self-correct their responses without external feedback", and performance "at times… even degrades after self-correction" — [arXiv 2310.01798](https://arxiv.org/abs/2310.01798)
- A structured-reflection paper (arXiv 2509.18847, 2025) notes that prompt-only self-reflection often fails to catch subtle errors. It trains a reflect→call→answer pattern and reports gains in multi-turn tool-call success, error recovery and redundant-call reduction on BFCL v3 and its own Tool-Reflection-Bench — [arXiv 2509.18847](https://arxiv.org/html/2509.18847v3)
- ReflectEvo (arXiv 2505.16475) reports that reflection learning through SFT/DPO "significantly boosts" the reasoning of small language models (training, not prompting) — [arXiv 2505.16475](https://arxiv.org/pdf/2505.16475v1)
- ToolReflection (REALM 2025 workshop) improves self-correction after tool error messages by fine-tuning on self-generated error→correction examples — [ToolReflection, REALM 2025](https://preview.aclanthology.org/landing_page/2025.realm-1.14.pdf)
- Gemini CLI's loop-recovery message and OpenHands' nudge are "reflection" prompts that fire only on a *detected* problem, never unconditionally — [client.ts](https://github.com/google-gemini/gemini-cli/blob/main/packages/core/src/core/client.ts); [stuck_detector.py](https://github.com/OpenHands/software-agent-sdk/blob/main/openhands-sdk/openhands/sdk/conversation/stuck_detector.py)
- The s1 paper shows a "self-check" that does help: appending "Wait" when a reasoning model tries to stop can lead it to double-check and fix wrong steps. Two forced continuations raised AIME24 from 50.0% to 53.3% — [s1 paper](https://arxiv.org/html/2501.19393)

### Inferences
- Pattern for Piertanova: keep adding **deterministic validators that trigger targeted retries**, smolagents-style final-answer checks. Examples: dates in an answer contradicting the environment block; a reminder answer with no scheduled task; a number in the answer that appears in no tool result. Each check should give the model specific error text, not ask "are you sure?".
- Cap feedback loops at about 3 rounds, as Aider and OpenHands do, then degrade gracefully.
- Unconditional "review your answer" turns with a 1.7B–4B model are not supported by the evidence (Huang et al.). They double latency and risk changing correct answers.

### Gaps
- Reflexion (arXiv 2303.11366) and Self-Refine (arXiv 2303.17651) abstracts were not re-fetched this session. Their headline numbers (Reflexion's HumanEval pass@1 gain, Self-Refine's average improvement) should be checked at [Reflexion](https://arxiv.org/abs/2303.11366) and [Self-Refine](https://arxiv.org/abs/2303.17651) before quoting. Both used large models, and Self-Refine's critiques are intrinsic, which Huang et al. dispute.
- No direct controlled study was found of prompt-only reflection in 1–4B models on *tool-use* tasks. The search turned up only training-based approaches.

## Planning: plan tools, plan-then-execute vs ReAct, evidence for small models

### Takeaway
Open-source harnesses implement planning in two ways: periodic plan or re-plan steps (smolagents `planning_interval`), and plan or todo tools and modes (Claude Code-style TodoWrite clones, Cline/Roo plan-vs-act modes). Only smolagents' mechanism was verified in source here. No source found here gives strong evidence that explicit planning helps 1–4B models on short assistant tasks. For Piertanova's short requests (usually 1–3 tool calls), planning steps likely cost more than they return, except for explicit multi-step requests.

### Cited Findings
- smolagents `planning_interval`:
  - A planning step runs at step 1 and then every N steps.
  - The initial plan uses the `planning.initial_plan` template ("Here are the facts I know and the plan of action…", stop sequence `<end_plan>`).
  - Updates summarize memory (`summary_mode=True`) and pass `remaining_steps = max_steps - step` into the update prompt ("I still need to solve the task I was given…").
  - The plan is stored as a `PlanningStep` in memory — [agents.py](https://github.com/huggingface/smolagents/blob/main/src/smolagents/agents.py)
- Passing `remaining_steps` into re-planning makes the model aware of its budget, an alternative to silently forcing at the last turn — [agents.py](https://github.com/huggingface/smolagents/blob/main/src/smolagents/agents.py)
- SWE-agent found that a demonstration trajectory in the prompt contributes +1.7 points (18.0 vs 16.3 without one). This is a form of procedural guidance — [SWE-agent paper](https://arxiv.org/html/2405.15793v3)

### Inferences
- A cheap carry-over for Piertanova is smolagents' "remaining steps" signal. Telling the model in a request-only note that, for example, it has 2 tool turns left could replace or soften abrupt `tool_choice: none` forcing.
- Plan steps fit Piertanova's routing well for requests that the router classifies as multi-step (several distinct sub-asks) and for scheduled agent runs. They do not fit small talk or single lookups.

### Gaps
- Cline Plan/Act mode, OpenHands' task tracker tool, OpenCode's `todowrite` tool and Claude Code-style TodoWrite clones were not verified in source in this session (out of call budget). Their designs should be checked before citing.
- No empirical comparison of plan-then-execute vs ReAct for 1–4B models was found in this session.

## Reasoning/thinking budgets: setting and adapting effort; thinking eating the budget

### Takeaway
The proven way to enforce a thinking budget is **budget forcing**: at the limit, inject an end-of-thinking text plus a "answer now" phrase. To extend thinking, suppress the end and append "Wait". Qwen3 uses exactly this with a specific stop phrase that the model was trained to handle through mode fusion. Telling the model a token budget in the prompt does not work, because models cannot count tokens. Thinking helps math, code and STEM but slightly hurts retrieval-style tasks (Qwen3 on RULER), which argues for turning thinking down or off on retrieval and lookup turns.

### Cited Findings
- s1 budget forcing (arXiv 2501.19393, v1 2025-01-31):
  - Max limit: append the end-of-thinking delimiter, optionally followed by "Final Answer:".
  - Min limit: suppress the delimiter and append "Wait".
  - s1-32B, trained on 1,000 examples (s1K), exceeds o1-preview by up to 27% on MATH and AIME24. Budget forcing scales AIME24 from 50% to 57% — [s1 abstract](https://arxiv.org/abs/2501.19393)
- s1 Table 3 (AIME24) compares control methods:
  - Budget forcing: 100% control, 56.7.
  - Token-conditional prompting ("think for N tokens"): 40% control, *negative* scaling, 40.0. Models cannot count tokens.
  - Step-conditional: 60% control, 36.7.
  - Class-conditional ("think short/long"): 50% control, 36.7.
  - Rejection sampling: inverse scaling.
  - "Wait" beat "Hmm" and "Alternatively" as the continuation string — [s1 paper](https://arxiv.org/html/2501.19393)
- s1 limits: gains flatten after about 6 forced continuations, and suppressing the end-of-thinking delimiter too often causes repetitive loops — [s1 paper](https://arxiv.org/html/2501.19393)
- Qwen3 (arXiv 2505.09388):
  - The mode is chosen with `/think` and `/no_think` flags in user or system messages; in multi-turn chat the last flag wins. Developers can also send an empty think block or use `enable_thinking=False`.
  - When thinking reaches a user-defined budget, generation is halted and this text is inserted: "Considering the limited time by the user, I have to give the solution based on the thinking directly now.\n</think>.\n\n". The model then answers from its partial reasoning. The report says this ability "emerges" from Thinking Mode Fusion rather than being trained explicitly — [Qwen3 report](https://arxiv.org/html/2505.09388)
- Qwen3 reports "scalable and smooth performance improvements correlated to the allocated thinking budget" on math, coding and STEM (Qwen3-235B-A22B) — [Qwen3 report](https://arxiv.org/html/2505.09388)
- In thinking mode, Qwen3's long-context retrieval (RULER) "slightly degrades". The authors suggest thinking content "does not provide significant benefits for these retrieval tasks". Thinking mode did improve BFCL v3 (function calling) after later training stages — [Qwen3 report](https://arxiv.org/html/2505.09388)

### Inferences
- If Piertanova's thinking budget currently just truncates thinking with `max_tokens`, or relies on a prompt hint, switching to Qwen3's documented stop phrase plus `</think>` gives a graceful answer instead of a cut-off. This would be implemented by streaming, counting thinking tokens, then stopping and resuming the generation with that injected text, using a raw completion or prefill. For Qwen3.5 the exact phrase should be checked against its chat template and model card, which were not checked here.
- Adaptive per-turn effort is supported by the evidence:
  - Little or no thinking on tool-result summarization and retrieval turns (the RULER degradation).
  - More thinking on date arithmetic, multi-step reasoning and the first planning turn.
  - Piertanova's router already classifies requests and could choose the thinking level per turn.
- Do not use s1's "Wait" extension with a 4B model by default. It costs latency and can cause loops. It may be worth testing in the eval harness on the reasoning-over-results cases.
- A streaming repetition detector (Gemini CLI style) is a natural companion to thinking budgets: cut thinking that is chanting, then inject the stop phrase.

### Gaps
- Not found: how open-source harnesses (Codex CLI `model_reasoning_effort`, OpenCode or Goose variants, Cline thinking budget settings) *adapt* effort per request. All appear to expose a static user setting, but this was not verified in source this session.
- No 2025–2026 study of adaptive thinking budgets specifically for 1–4B models was fetched.

## Turn limits, error recovery, retry policies, final-answer forcing, graceful degradation

### Takeaway
Harnesses combine a hard turn cap (Gemini CLI 100 turns; smolagents 20 steps), error-as-observation feedback (smolagents, Aider), bounded retries (Aider 3 reflections; Roo and Cline about 3 mistakes, then ask the user), and a **final-answer synthesis call** when the cap is hit (smolagents `provide_final_answer`). The synthesis call is a separate request with a dedicated prompt over the memory. That differs from Piertanova's `tool_choice: none` approach.

### Cited Findings
- smolagents: when `max_steps` (default 20) runs out without a final answer, `_handle_max_steps_reached` calls `provide_final_answer(task)`. This makes a separate model call: a `final_answer.pre_messages` system prompt, the memory messages without the system prompt, and a `final_answer.post_messages` user message. The step is recorded with `AgentMaxStepsError`, and run state becomes `max_steps_error` — [agents.py](https://github.com/huggingface/smolagents/blob/main/src/smolagents/agents.py)
- smolagents feeds tool, parse and execution errors back as step errors and keeps going. Only `AgentGenerationError` (the model call itself failing) aborts the run. CodeAgent keeps partial printed output from a failed execution as observations — [agents.py](https://github.com/huggingface/smolagents/blob/main/src/smolagents/agents.py)
- Gemini CLI caps turns at `MAX_TURNS = 100`. When loop detection fires with only one bounded turn left, it emits `MaxSessionTurns` instead of attempting recovery. API retries go through `retryWithBackoff` in `utils/retry.js` — [client.ts](https://github.com/google-gemini/gemini-cli/blob/main/packages/core/src/core/client.ts)
- Roo Code shares `consecutiveMistakeLimit` (default 3) between tool mistakes and repetition, then escalates to the user — [Task.ts](https://github.com/RooCodeInc/Roo-Code/blob/main/src/core/task/Task.ts); [ToolRepetitionDetector.ts](https://github.com/RooCodeInc/Roo-Code/blob/main/src/core/tools/ToolRepetitionDetector.ts)
- Aider stops after 3 reflections with a visible warning — [base_coder.py](https://github.com/Aider-AI/aider/blob/main/aider/coders/base_coder.py)
- SWE-agent context management: keeping only the last 5 observations in full (older ones collapsed) scored 18.0% vs 15.0% with the full history — [SWE-agent paper](https://arxiv.org/html/2405.15793v3)

### Inferences
- Piertanova's `tool_choice: none` forcing is equivalent to smolagents' final-answer call but cheaper, since it reuses the prompt cache. smolagents adds a dedicated "summarize what you found and answer" instruction, which Piertanova could add as a request-only note when forcing.
- Collapsing older tool results (SWE-agent: last 5 kept in full) may help small models more than large ones, given their weaker long-context use. Piertanova could shorten older search results within one request. This should be measured in the eval harness, because it interacts with prompt-cache reuse.
- OpenHands-style escalation (nudge, then stop, then user) is a better fit for scheduled or background runs than Roo's immediate ask-user, since there is no user present.

### Gaps
- Retry-backoff parameters (attempt counts, delays) for Gemini CLI `retry.ts` and Codex CLI were not extracted.

## Edit/action formats: what transfers to a non-coding assistant?

### Takeaway
Across Aider, SWE-agent and CodeAct the lessons are consistent:
- Use action formats the model already knows (familiar).
- Avoid escaping and fragile details like line numbers or exact counts (simple).
- Accept imperfect input and repair it (flexible).
- Return compact, summarized, bounded observations.
- Make error messages actionable.

Interface design moved SWE-agent's results by 3–8 points, which is comparable to changing models.

### Cited Findings
- Aider's edit-format principles (2023-12-21): familiar (formats the model has seen a lot, like `git diff`), simple (no escaping, no line numbers), high level (rewrite whole blocks), flexible (accept imperfect diffs and apply them with several strategies). Unified diffs cut GPT-4 Turbo "laziness" sharply: benchmark score 20% → 61%, and tasks with lazy comments 12 → 4 — [Aider unified diffs](https://aider.chat/2023/12/21/unified-diffs.html)
- SWE-agent ACI ablations (SWE-bench Lite, GPT-4 Turbo):
  - Summarized search 18.0% vs iterative search 12.0% vs no search tools 15.7%.
  - File viewer window of 100 lines 18.0% vs 30 lines 14.3% vs full file 12.7%.
  - Lint guardrail +3.0 points; edit command vs none +7.7 points — [SWE-agent paper](https://arxiv.org/html/2405.15793v3)
- CodeAct (ICML 2024, arXiv 2402.01030): using executable Python as the action space "outperforms widely used alternatives (up to 20% higher success rate)" across 17 LLMs — [CodeAct](https://arxiv.org/abs/2402.01030)
- smolagents implements both styles: `CodeAgent` (code actions) and `ToolCallingAgent` (JSON tool calls). Error hints are tailored to each, for example "Make sure to provide correct code blobs." for code — [agents.py](https://github.com/huggingface/smolagents/blob/main/src/smolagents/agents.py)

### Inferences
- What transfers to Piertanova:
  1. "Flexible" is Aider's version of Piertanova's deterministic argument repair, which validates the approach.
  2. "Summarized search" beating "iterative" suggests returning one compact ranked digest per search call rather than encouraging page-by-page fetches.
  3. The "window" result says observation size has a sweet spot. Full pages hurt, and too-small snippets hurt too.
  4. Actionable errors that list the valid options (Piertanova's memory-ID listing) match SWE-agent's guardrail philosophy.
- CodeAct is likely a poor fit for a 1.7B–4B assistant. It needs a sandbox and a model strong at code, and Piertanova's approval model is built around typed tool calls. This is inference, not tested.

### Gaps
- Aider's newest edit-format leaderboard numbers for small local models were not fetched. They would show which formats small models handle; see the [Aider leaderboards](https://aider.chat/docs/leaderboards/).
- CodeAct's results for the smallest models were not checked; the abstract gives only the aggregate "up to 20%".
