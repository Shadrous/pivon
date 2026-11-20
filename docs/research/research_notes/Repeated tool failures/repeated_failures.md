# What harnesses do when a model repeats a failing tool call (research notes, 2026-11-20)

Question: after a model repeats the same failing tool call, do harnesses tell the model, block the call, force an answer, or stop?

Method: I read the current source on GitHub `main` (fetched 2026-11-20) for each project below. Cline's task loop has moved and was not re-read this time.

## Per project

### Gemini CLI: note first, stop on the second loop
- **Source:** `packages/core/src/services/loopDetectionService.ts` and `packages/core/src/core/client.ts`.
- **Detection:** 5 identical consecutive tool calls (`TOOL_CALL_LOOP_THRESHOLD = 5`), repeating streamed content, or an LLM check after 30 turns.
- **First detection in a prompt:** `_recoverFromLoop` sends the model feedback and continues: "System: Potential loop detected. Details: … Please take a step back and confirm you're making forward progress… Avoid repeating the same tool calls or responses without new results."
- **Second detection in the same prompt:** emits `LoopDetected` and ends the turn.
- **The detection counts identical calls, not errors.**

### OpenHands (software-agent-sdk): nudge once, then hand back to the user
- **Source:** `openhands-sdk/openhands/sdk/conversation/stuck_detector.py` and `impl/local_conversation.py`.
- **Thresholds (defaults):** `action_error = 3`, `action_observation = 4`, `monologue = 3`, `alternating_pattern = 6`.
- **At the 3rd identical action/error pair:** `get_action_error_nudge` sends one message, once per streak. Two wordings:
  - Validation failures: "Your calls to `X` have failed validation 3 times without resolving the failing fields. Latest error: … Correct the invalid or missing fields or try a different approach before calling this tool again."
  - The same error each time: "You've called `X` with the same arguments 3 times in a row and gotten the same error each time… either correct the arguments or try a different approach."
- **One more repeat past the threshold:** the conversation turns `STUCK` and the run stops for the user.
- **Changes since earlier versions:** older OpenHands stopped at once. The nudge step was added later. It also treats failing validation as the same failure even when the values change.

### Roo Code: block and ask the user
- **Source:** `src/core/tools/ToolRepetitionDetector.ts`.
- **Detection:** 3 consecutive identical calls (same name and canonical parameters; `limit = 3`).
- **Outcome:** `allowExecution: false` and asks the user ("mistake_limit_reached"). The counter resets so that the user's guidance can unstick it.
- **No model-facing note.** Roo is an interactive IDE agent with a user present.

### Goose: deny the repeated call; the model continues
- **Source:** `crates/goose/src/tool_monitor.rs` (`RepetitionInspector`).
- **Detection:** identical consecutive calls beyond `max_repetitions`, which is configurable and unlimited when unset.
- **Outcome:** an `InspectionAction::Deny` with "Tool 'X' has exceeded maximum repetitions". The denial goes back to the model as the call's result. The model isn't forced to answer and can still call other tools.

### Aider: retry with the error, at most 3 times
- **Source:** `aider/coders/base_coder.py`.
- **Mechanism:** lint, test and edit-format errors go back to the model as a "reflection", with `max_reflections = 3`.
- **Outcome:** after that, "Only 3 reflections allowed, stopping." There is no special wording for repeats.

### smolagents and OpenAI Agents SDK: errors back to the model, a step cap
- **smolagents** (`agents.py`): tool errors are logged into memory as the step's observation. At `max_steps`, `provide_final_answer` asks the model for a final answer from its memory. There is no repeat detection.
- **OpenAI Agents SDK** (`tool.py`, `run.py`): `default_tool_error_function` returns "An error occurred while running the tool." to the model. `max_turns` raises `MaxTurnsExceeded` unless an error handler is set. There is no repeat detection.

## Summary

| Project | Counts | First response | Hard response |
|---|---|---|---|
| Gemini CLI | 5 identical calls | Note to model, continue | Second loop in a prompt: end turn |
| OpenHands | 3 identical errors | One note to model | One more repeat: stop for user |
| Roo Code | 3 identical calls | — | Block, ask user |
| Goose | configurable | — | Deny that call, model continues |
| Aider | 3 reflections | Error to model | Stop |
| smolagents / OpenAI Agents | — | Error to model | Step or turn cap |

- **Nobody forces an immediate answer as the first reaction to repeats.** The two harnesses with model-facing notes, Gemini CLI and OpenHands, both note first and stop only if the repeat continues after the note.
- **Where they stop, they hand back to a user who is watching.** OpenHands, Roo, Gemini and Aider all do. A hotkey assistant has no one watching mid-request, so our equivalent of "stop" is "answer with what you have", which the loop guard already does.
- **No project published how often the note alone fixes the loop.** Whether the note is enough is something to measure ourselves.

## Decision (2026-11-20)

Piertanova notes the third identical failure and, at the fifth, asks for an answer with `tool_choice: none` and shows the user a "Stopped retrying" line. Every repeat is counted in eval reports so the thresholds can be revisited.
