# Harness & Auto-Tuning Improvement Plan

> Unified active plan (merged `AUTO_TUNING_PLAN.md` into Section 4 on 2026-11-21; `AUTO_TUNING_PLAN.md` archived in `docs/archive/legacy-docs-and-evals-2026-11.zip`).

**Viability audit (2026-11-21, confirmed with user) — active roadmap:**
- **Priority / worth building:**
  - `1.3` **(Top priority)** Carry `reasoning_content` across tool turns within one request (vendor-recommended for Qwen3.5/LFM3/Gemma 4; zero storage cost).
  - `1.4` Turns-left (`≤2` internal tool turns within one request) and forced-answer request-only notes (prevents wasted final tool turns).
  - `1.11` Long-conversation quality warning: let users keep chatting indefinitely, but show a non-blocking warning once a conversation passes a turn/compaction threshold that answer quality drops measurably (suggesting a fresh session).
  - `4.2` Pre-download fit labels on catalog entries via HTTP Range header read (prevents multi-GB downloads that won't fit).
  - `4.1` Per-model calibration from `llama-server -lv 4` actual memory breakdown & warm-up timing (no hurry, solid addition — especially for Windows/CUDA GPUs and new architectures).
  - `2.3` (narrowed) Learned per-model tool/arg aliases + routing recall from the existing usage journal (hints stay developer-curated from our own evals, never auto-toggled on user machines).
- **Awaits testing / deferred until measured:**
  - `1.1` Mode-specific sampling presets & `1.10` honesty prompt line (await A/B testing).
  - `4.3` MTP speculative decoding & Windows RTX 3060 CUDA buffer measurements.
  - `4.4` Server API contract tests when bumping the `llama.cpp` pin.
- **Dropped / superseded:**
  - `1.9` Post-hoc number/date/price checker: **dropped** (unacceptable false-positive risk).
  - `2.3` On-device A/B alternating targeted hints: **dropped** (hints are eval-driven only).
  - `3` "Thinking off for small talk" & "adaptive thinking level": **superseded** by `core/src/auto_thinking.rs`.
  - `4.4` Two-channel "latest" `llama.cpp` shipping & automated release watcher: **dropped** (non-issue with `scripts/llama_runtime.lock.json` + `cargo xtask prepare-runtimes`).

**Status (2026-11-21):**
- **Done:** `1.1` (default model-native sampling + oMLX `generation_config.json`), `1.2` (failure types, pass^k), `1.4` (3/5 failing-repeat nudge), `1.5` (repetition + length watchdog), `1.6` (hardware-tiered native thinking budgets), `1.7` (`q8_q4` KV, native XML tool calls, Q8_0 <2B), `1.8` (background memory pass + wording), Page reading, Thinking modes (On/Off/Auto + int8 Auto model), `2.2` Usage journal, Auto-tuning Phases A–D + hardware-derived budgets + loopback `--api-key`.
- **Still open:** items marked viable above (`1.3`, `1.4` turns-left/forced-answer, `2.3` aliases/routing recall, `2.4` health view, `4.1`–`4.4`).

It turns the two research reports into work:
[Open source agent harness techniques](research/reports/Open%20source%20agent%20harness%20techniques.md) and
[Small language model harness practices](research/reports/Small%20language%20model%20harness%20practices.md).

Three groups:
1. **Build now.** Strong evidence or a plain bug, low risk.
2. **Learning from daily use.** A background loop that records the model's natural failures and applies bounded, reversible fixes by itself.
3. **On hold for experiments.** Promising, but the evidence conflicts or depends on our own measurements.

Dropped after review: capturing failing requests as eval cases for users, and automatic per-model tool-name selection through evals. Users never run evals.

---

## Handoff for the next agent (2026-11-20)

**Where things stand**
- **Branch:** `port`.
- **Latest eval** (LFM3-1.7B Q8_0, llama.cpp b12387, 22 cases × 3): 55/66 and pass^3 17/22, against 57/66 and 19/22 for the baseline. Median case time fell from 52.5 s to 38.2 s, and the whole run from 74 to 49 minutes. Details are in `docs/evals/README.md`.
- **Tests:** full Rust 617 pass with 1 intentional ignore. The `memory` r06 competing-subprocess test still fails about one run in three (see below). Clippy is clean on macOS.
- **Not verified:**
  - The memory suggestion row (Save/Dismiss under the answer) builds but hasn't been checked in the running app.
  - The Windows target hasn't been compiled since the `cfg` gating.
  - Qwen3.5-4B GGUF isn't in `~/Projects/local-model-storage`, so only LFM3 was evaluated. Ask before downloading: the connection is metered.

**Done after the handoff (2026-11-20, evening):**
- **Evals run 3 at a time:** `--concurrency 3` with `engine.parallel_slots`, so each llama.cpp slot has the full 16k context.
- **Time limit:** inference requests now time out after 150 s.
- **14 much harder cases.**
- **New baseline** (LFM3, 36 × 3): 86/108, pass^3 26/36, 43 min (`docs/evals/README.md`).
- **Research report** on learning from daily use: [Harness learning from daily use](research/reports/Harness%20learning%20from%20daily%20use.md).

**Fixed after the baseline (2026-11-20, late):**
- **Rescue turn:** a forced answer written as a tool call gets one more turn without tools.
- **Two prompt rules:** personal facts come from notes and memory; ambiguous changes need a question first.
- **Silence-based 150 s limit,** instead of a limit on the whole reply.
- **Broken streams** are now errors.

Details are in `docs/evals/README.md`.

**Accepted batch (decided 2026-11-20; combines this plan, [Harness learning from daily use](research/reports/Harness%20learning%20from%20daily%20use.md), [Specialized decision models vs rules](research/reports/Specialized%20decision%20models%20vs%20rules.md) and [Lightweight decision model selection](research/reports/Lightweight%20decision%20model%20selection.md))**

User decisions:
- Built-in page reading, not Firecrawl.
- Turkish preferred for decision models, all languages welcome.
- No developer-side optimization loop on a cloud model API.
- Learned fixes (aliases, hints) are shelved until this batch is tested.
- No Qwen3.5-4B download yet.
- One eval run for the whole batch, not one per change.
- Auto thinking uses the vector model only, never fixed rules: "Is it good?" can follow heavy work.

Status:
1. **Page reading: done.** `tools/src/page_reader.rs`:
   - After each search, reads the top pages (2 for quick, 3 for deep): public HTTP(S) only, 6 s timeout, 2 MiB cap.
   - Keeps the readable blocks: drops nav/header/footer/scripts/hidden elements/cookie notices; table rows become "a | b".
   - Puts up to 1,200 characters of query-matching passages under each finding as "Page text".
   - Controlled by `search_page_reading` (default on).
   - Eval cases: 7 `page_reading` cases with `[case.pages]` HTML; the harness runs the same reader, and `--no-page-reading` turns it off.
   - Snippets-only baseline: 3/21 runs, pass^3 1/7 (`docs/evals/2026-11-20-page7-snippets-only-…json`).
   - Not yet measured with the reader. Live fetching is untested against real sites.
2. **Thinking modes: done.** On (default), Off, Auto.
   - Settings: an "Offer Auto thinking" switch removes Auto entirely.
   - The composer's thinking pop-out holds the mode and "Thinking Level:".
   - The summon bar is too short for a menu, so there the chip steps On → Auto → Off.
   - Three token presets by graphics memory (`core/src/thinking.rs`), set automatically; the user can set their own in Settings:
     - under 8 GB: 384/1,024/2,048;
     - 8–12 GB, including a 16 GB Mac: 512/1,536/3,072;
     - 12 GB and up: 1,024/2,048/4,096.
   - UI built and compiled, not yet looked at in the running app.
3. **Auto thinking model: built, first version.** `core/src/auto_thinking.rs`:
   - Embedding: static-similarity-mrl-multilingual-v1 (Apache-2.0), first 256 dims as int8, 27.5 MB plus vocabulary. Own WordPiece tokenizer; 0.011 ms per decision.
   - Head: a softmax head over the message, the reply before it and their product; it chooses off, Quick or the chosen level.
   - Training: `examples/auto_thinking_build.rs` on `rust/evals/auto_thinking_train.toml` (424 rows: tr 276, en 148). Thresholds come from 5-fold CV against a cost table where under-thinking costs most.
   - Results after the Turkish rows (2026-11-21): CV 85%. Held-out `rust/evals/decisions.toml` (58 rows): en 80% (was 77%), tr 54% (was 57%). Two held-out messages got Quick instead of the chosen level; none had thinking turned off when they needed it. Most Turkish misses think more than needed (Quick wanted, chosen level given), the safe direction.
   - Limit: averaged static word pieces lose Turkish suffix meaning, so more rows stopped helping. The next step is a better encoder, not more tuning against the held-out set, which has now been looked at several times and is optimistic.
   - Shipping (decided 2026-11-21, the legally simplest route): the app downloads the Apache-2.0 original from Hugging Face on the user's machine (pinned commit, SHA-256 per file, 436 MB, with consent in Settings), converts it to 28 MB, deletes the original and loads it. Only our trained head ships (`rust/config/auto_thinking_head.json`, embedded).
   - Without the model folder, Auto thinks as On.
4. **Usage journal: done.**
   - Content-free records in `data/db/usage-journal.db`, written per request by the API from `ToolEngineEvent::Decision` codes and other events; memory Save/Dismiss counted.
   - 90-day detail rows, then daily counts. Settings switch `usage_journal_enabled`.
   - Router recall is in eval reports; `examples/decision_report.rs` scores routing on the held-out set.
5. **Resource and loop fixes: partly done.**
   - Done: the planner tells a busy machine from a model that is too big (`busy`, "Not enough free memory right now"), and free memory on macOS is read from VM statistics.
   - Done 2026-11-21: sleep stops the CPU embedding server and the next request starts it again (idle-only, restartable); macOS heavy-load sleep uses the kernel memory-pressure level; the planner sets aside memory for helper models not loaded yet (`tuning::aux_host_mb`, replacing the planned `aux_models_mb`).
   - Not done:
     - a rescue-turn eval case (it can't be triggered on purpose);
     - the A-B-A-B and stricter repetition detectors (repeat skips and failure counts already cover them).
6. **Full eval: done 2026-11-21** (`docs/evals/README.md`, "Batch run").
   - Page reading 3/21 → 20/21.
   - Hard suite 80% → 89%.
   - Regression 72/72 after checker fixes.

**Next**
- Look at the thinking UI and the Auto model install row in the running app; run the install once end to end (436 MB download).
- Check the embedding sleep/restart and the memory-pressure trigger with the real servers.
- Then the shelved learned fixes (2.3), reading the journal.

**Known problems outside this plan**
- **Competing RAG indexing (r06 test):** a second process that indexes while another has an unpersisted publication gets "requires rebuild". Failing closed is documented behaviour, but a live owner could be waited on instead. This needs a decision about the publication lock (`memory/src/retriever.rs`).
- **Open auto-tuning phases:** Windows/CUDA buffer estimates, calibration from logs, and measured MTP gains ([AUTO_TUNING_PLAN](AUTO_TUNING_PLAN.md)).
- **Windows checks:** window, tray and hotkey behaviour of the GPUI app and the release bundle wait for an outside NVIDIA tester.

**Working rules from the user**
- No large downloads without asking.
- Models live in `~/Projects/local-model-storage`.
- Test only models of 4B or less.
- Limits come from hardware, not from example numbers.
- No eval run per small fix.
- Don't force behaviour on models more than needed.
- Commit only when asked, and not before a review the user said they would do.

---

## 1. Build now

### 1.1 Sampling: stop overriding the model's own settings

**Finding (checked 2026-11-20).** Model files already carry the vendor's recommended sampling:
- The LFM3 GGUF holds `general.sampling.temp = 0.1`, `general.sampling.top_k = 50` and `general.sampling.penalty_repeat = 1.1`.
- llama-server b12387 reads them. `/props` on a server started with no sampling flags reported temperature 0.1, top_k 50 and repeat_penalty 1.1, with llama.cpp's own top_p 0.95 and min_p 0.05.
- The MLX folder's `generation_config.json` has the same values. This is the standard Hugging Face file vendors fill in.

Pivon sends `temperature: 0.7` on every request, which overrides all of this. LFM3 has been running at 7× its recommended temperature.

**Plan.**
- **Default: send no sampling fields.** `temperature` becomes optional in the config. When unset, requests omit it, and llama.cpp applies the file's settings (or its own defaults when the file has none).
- **oMLX.** Check whether oMLX applies `generation_config.json` itself. If it doesn't, Pivon reads that file (it already reads `config.json`) and sends its values.
- **External servers** (`openai_compatible`): send nothing. The server owner decides.
- **Advanced settings.** Temperature, top_p, top_k, min_p, presence penalty and repeat penalty, each showing "Model default" until set. Store them per model, so a value set for LFM3 doesn't follow you to Qwen. Show the file's values as the placeholder so people can see what "default" means.
- **Mode-specific presets** (Qwen3.5 recommends different values with thinking on and off). A file holds only one set. For curated catalog models only, the catalog entry may carry a thinking-on and a thinking-off preset taken from the model card. First check which set the Unsloth Qwen3.5 GGUF embeds; that needs the download, which is on hold on the current connection.
- **Eval.** Rerun the LFM3 hard suite with the model's own settings against 0.7. This is the cheapest likely win on the list.

**Done (2026-11-20).**
- The `temperature` setting is gone; old configs that still have it load and ignore it.
- `core/src/sampling.rs` sends nothing to llama.cpp or external servers unless the user overrides a field. oMLX doesn't apply `generation_config.json` (its defaults are repeat penalty 1.0 and top_k 0), so Pivon reads the file and sends its values.
- Settings › Advanced has a per-model Sampling card: six fields, each showing "Model default (x)" from the GGUF header or the MLX file.
- Still open: the mode-specific presets.

### 1.2 Eval reports that show where failures come from

- **Failure types.** Break each run into missed call, wrong tool, invalid arguments, valid-but-wrong arguments, over-calling, a tool called on a should-not case, and empty or cut-off answer. The harness already records the per-check data.
- **pass^3** per case and per suite, next to the mean. A case counts only when all three runs pass.
- **Router recall.** Count cases where routing left out a tool the case expects.
- **Cut-off thinking.** Count thinking turns that end on the token limit. This is needed for 1.6.
- **New cases.** Add should-not-call cases, missing-parameter cases and injected tool failures (BFCL v4 categories).

**Done (2026-11-20).**
- Failure types: `missed_call`, `unwanted_call`, `invalid_arguments`, `wrong_arguments`, `over_calling`, `wrong_answer`, `no_answer`, plus `cut_off` and `repetition` from 1.5.
- pass^k, and early-stop counts over all runs (including passing runs that looped).
- Still open: router recall and the new cases.

### 1.3 Keep reasoning across tool turns, not across messages

- Carry `reasoning_content` on assistant tool-call messages for the later turns of the same request only. Stored history stays without it, as today.
- Check that the Qwen3.5 and LFM3 templates render it, and that prompt reuse still holds.
- Source: the LFM3 and Gemma 4 vendor guidance.

### 1.4 Repeated failures, turn budget and forced answers

- **Failing-repeat nudge.** Done 2026-11-20, decided with the user after the research ([notes](research/research_notes/Repeated%20tool%20failures/repeated_failures.md)):
  - **Same failure:** the same tool with the same error, its quoted values and digits removed, so a model that changes the date format but sends an invalid `when` again still counts. Harness outcomes (skips, denials, safe mode, cancellation) don't count.
  - **Third identical failure:** a request-only note rides on that result in every later request (never stored, prompt reuse unaffected): name the tool and the error, fix it or answer without the tool.
  - **Fifth identical failure:** a stop note on that result, the next turn goes out with `tool_choice: none`, and the answer ends with a visible line for the user: "Stopped retrying `tool`: it failed 5 times with the same error: …".
  - **Why these numbers:** Gemini CLI notes at 5 identical calls and ends the turn on a second loop; OpenHands notes at 3 identical errors and stops at the next. Nobody forces an answer first. The user chose 3 and 5 so the model sees the note early but is not cut off quickly.
  - **Counting:** the eval report counts runs that failed the same way twice, got the note, failed after it and were stopped (`repeated_failure_notes`). The daily-use journal (2.2) should count the same.
- **Turns-left note.** Add "N tool turns left" to the request-only area once two or fewer remain.
- **Forced-answer note.** When `tool_choice: none` is forced, add "answer from what you found, and say what is missing".

### 1.5 Two new detectable failure signals

These feed 1.4 and section 2:
- **Repetition detector** on the streamed thinking and answer: the same 50-character chunk 10 times, skipping code blocks (Gemini CLI's rule). Stop generation and record it.
- **Token-limit stop** (`finish_reason: length`) on a thinking or answer turn.

**Done (2026-11-20)** in `core/src/stream_watch.rs` and the engine. Both stops raise `ToolEngineEvent::GenerationStopped`, and the eval counts them.
- **Repetition rule.** Copies count only when their average gap is at most 400 characters. Code blocks are skipped. When a loop is found, the stream is dropped, which also stops the server.
- **Thinking loops,** or a turn that ends at the limit with no answer: asked again once with thinking off. If that fails too, the reply is "I couldn't finish this answer…".
- **An answer that loops** is trimmed to one copy of the passage and marked "(Stopped here: the answer started repeating itself.)".
- **An answer cut off at the limit** is kept and marked as cut off.

### 1.6 Thinking budget that leaves room for the answer

- Thinking levels 1 and 2 cap the *whole* completion at 1,024 or 2,048 tokens, so long reasoning can leave no answer.
- **Fix.** Give thinking turns a larger `max_tokens`. When the thinking budget is reached, end thinking with a stop-thinking phrase (Qwen3's documented mechanism) so an answer always follows.
- Use the counts from 1.2 to size the budgets.

**Done (2026-11-20).**
- **Native budget.** llama.cpp b12387 takes a per-request `thinking_budget_tokens` and `reasoning_budget_message`. Both were checked against the running server. With 800 tokens and no budget, LFM3 thought for all 800 tokens and gave no answer. With a budget of 40, it stopped thinking and answered.
- **Budgets by level:** 512, 1,536 and 4,096 thinking tokens. The answer gets half of `max_tokens` (at least 512) on top.
- **Context cap.** The total stays within the share of the context window that the context manager reserves (a third above 4k tokens). With the default 16k context, the completion limits are 2,560, 3,584 and 5,461 tokens, and deep thinking gets 3,413.
- **Reserve.** The manager reserves the deepest setting's limit, because thinking can be switched per request after the history was assembled. A small context shrinks the thinking budget, not the answer.
- **oMLX** takes a per-request `thinking_budget` and forces the end-of-thinking tag itself, with no message. Checked live: with 800 tokens and no budget, LFM3 MLX thought for all 800; with a budget of 40 it stopped at 39 and answered.
- **External servers** get the larger limit only. A cut-off there is reported (1.5), not prevented.
- **Short internal tasks** (summaries and memory candidates) now run with thinking off. Their fixed 512-token limits were being spent on reasoning before any JSON appeared.

### 1.7 Engine hygiene

- **KV cache.** Replace the `q4_0` KV option with K `q8_0` / V `q4_0` (the K cache is the fragile half), or label `q4_0` as reducing tool reliability. Keep `q8_0` as the default.
- **Tool-call format.** Qwen3.5 and LFM3 write tool calls in an XML style, not Hermes JSON. Confirm llama.cpp b12387 parses them natively, not through its Generic fallback, and that repair converts the text values to the schema types.
- **Quantization by size.** Don't offer 4-bit builds of models under about 2B for tool use. Keep LFM3 at Q8_0 (Q6_K minimum).

**Done (2026-11-20).**
- **KV cache.** The 4-bit option is now 8-bit keys with 4-bit values (`q8_q4`, launched as `-ctk q8_0 -ctv q4_0`, about 40% of f16). Old configs saying `q4_0` load as it.
- **Tool calls.** In b12387, Jinja is on by default. The LFM3 template reports native tool-call support (`supports_tool_calls`), and calls arrive as structured `tool_calls`. Repair already converts text values to the schema types.
- **Catalog.** LFM3 is Q8_0 (1.85 GB, SHA-256 checked against the local file).

### 1.8 Memory saving: what other assistants do (replaces the forced save cue)

Forcing a tool call on "remember that…" was dropped: the harness shouldn't push the model that hard, and false saves would annoy people. Instead, a short survey of how others get memorable facts saved ([notes](research/research_notes/Memory%20saving%20practices/memory_saving.md)).

**Findings.**
- **About half put "when to save" in the prompt or the tool description.**
  - Open WebUI's `add_memory` tool says to save "stable preferences, goals, projects, relationships, habits, and standing instructions". Standing instructions are named outright.
  - Goose: "Save proactively", but confirm with the user first.
  - Gemini CLI: example phrasings in its save tool.
  - Cline: a memory bank the model maintains by rule.
- **Projects that care about recall add a background pass.** A separate model call reads the finished turn and proposes or writes memories:
  - LibreChat: a memory agent on every turn, keyword-conservative.
  - mem0's extraction pipeline.
  - Khoj.
  - Open WebUI's optional reviewer, every 10 turns.
  - Codex CLI: from idle chats.
  - Letta: sleep-time "dreaming".
  - LangMem argues the hot path "adds one more obstacle" and that background extraction recalls more (a vendor claim). DyadMem (arXiv 2610.03020) finds that even frontier models capture memories poorly when they have to decide on their own.
- **Nobody found forces a call by keyword.** LibreChat lists trigger phrases, but its agent still decides.

**What we already have.** The candidate extractor (`core/src/memory_candidates.rs`) is exactly the background pass:
- It reads each completed user message and proposes verbatim quotes, and the user reviews them before anything is saved.
- It is off by default (`conversation_memory_learning_enabled = false`).
- It had the thinking bug from 1.6: a 512-token limit with thinking on, plus a 5-second timeout. Fixed for thinking. The timeout still needs a check on the test machine.

**Done (2026-11-20): options 1 and 2.**
- **Background pass.** The pass is on by default and its timeout is 30 s (it took 1–7 s per message on the M1).
  - **Output:** `{key, text}` under a JSON schema. The longer prompt and an example both made LFM3 paraphrase.
  - **Prompt:** names facts about the user and standing preferences.
  - **Filtering:** only text found in the message is kept. A fragment grows to its sentence, questions and single words are dropped, and one bad item no longer throws away the batch.
  - **Display:** suggestions show under the answer with Save and Dismiss.
- **Wording.** The memory tool and the prompt line now name standing preferences. `memory_remember_preference` went from 0/3 to 2/3.

**Options as written, best first.**
1. **Make the background pass work and turn it on by default.** Check that it finishes on the M1 within its timeout, show the candidate right after the turn ("Save this? I prefer short answers"), and name "standing preferences or instructions about how to answer" as a target in its prompt. The model's chat turn is untouched, and nothing is saved without the user.
2. **Reword the memory tool description and one system-prompt line,** as Open WebUI does: standing instructions belong in memory, and "remember / from now on / always…" means save as well as follow. Check with the `memory_remember_preference` eval case and the should-not cases. This changes the cached prefix once.
3. **A separate memory-decision call per turn** (LibreChat). Folded into 1: it is the same call with a different prompt.
4. **The model offers to save** (Goose style). It is the weakest option, because it depends on the same model noticing what it already missed.

### 1.9 ~~Number check~~ (dropped 2026-11-21)
Dropped: unacceptable false-positive risk across multilingual rounding, units, and date formats.

### 1.10 Liquid's honesty line (awaits A/B testing)

- Add "Do not claim that an action has completed without a tool result." to the system prompt. The honesty check stays as the enforcement.
- This changes the cached prefix once. Ship only if the regression suite holds.

### 1.11 Long-conversation quality warning (new 2026-11-21)

- Never force-stop a user's conversation; let them continue as long as they want.
- Once a session crosses a turn or context-compaction threshold where small-model answer quality measurably degrades, show a subtle, non-blocking warning in the UI noting that quality drops in long threads and offering a one-click "New session" action.

---

## 2. Learning from daily use

**Goal.** The harness notices where the current model fails during normal use and applies small fixes by itself, without the user running anything. It works only from failures it can detect, and every fix it makes is bounded, visible and reversible.

### 2.1 What counts as a failure without anyone watching

**Deterministic signals.** These are certain:
- A tool call still invalid after repair.
- A tool error.
- A loop-guard skip.
- A markup-only or empty answer.
- An honesty correction.
- A citation note or citation retry.
- The turn limit reached, or `tool_choice: none` forced.
- Repetition stopped, or a token-limit stop (1.5, now emitted as `GenerationStopped`).
- A failing-repeat nudge (1.4).
- A call to a tool that wasn't offered.

**User reactions.** These are implied and noisier, so they get a lower weight:
- An approval prompt denied.
- Generation stopped by the user.
- The same request retried or regenerated within about a minute.
- A reminder or memory created and then cancelled, forgotten or edited within about ten minutes.
- A correction at the start of the next message ("no,", "I meant", "that's wrong", "hayır", "yanlış").

**Success.** A request that ends with no signal and no negative reaction within the window. Confidently wrong answers that nobody reacts to stay invisible; nothing here can catch those.

### 2.2 Phase A: the journal (content-free)

- **Storage.** A local SQLite table of request outcomes, holding:
  - Model identity (file name and size, or catalog ID), engine, date, route class (small talk, memory, reminder, search, notes, files, other), thinking level.
  - Signals fired, the tool names involved, argument *key* names, error category, repair kinds applied, turns used, latency.
- **No content.** No prompts, answers, argument values or results. This matches the diagnostics contract.
- **Retention.** Detail rows for 90 days, then daily counts.
- **Off switch.** In Settings. Learning stops with it.

### 2.3 Phase B: learned fixes

All three types follow the same rules:
- They apply only after enough evidence: at least 3 occurrences across at least 2 days, with no conflicting evidence.
- They are listed in Settings › Model › Learned fixes, each with a reset.
- They are kept per model, so switching models starts clean.
- They turn themselves off if the signal they target doesn't drop.

**1. Name aliases.** This is how per-model tool names happen with no evals. The pattern:
- The model calls a tool or argument that doesn't exist (`web_search`, `date`).
- It gets the error.
- On the retry it calls an existing one (`search`, `schedule_expr`) with otherwise equal arguments, and that call succeeds.

The pair is recorded. Once it passes the rules above, the alias is applied in the repair layer before validation, for that model only. Aliases can only point to tools and arguments that exist, and approval still applies to mutations. In effect the model shows us which names it prefers by the mistakes it makes.

**2. Routing recall.** The pattern: the model tries a tool that routing didn't offer for that route class, or a request fails and the user's retry needed a tool from another group. That tool is then included for that route class with this model. It stores the tool and the class, not the words.

**3. Targeted hints from a fixed library.** Each signal type has one curated, request-only hint. Examples:
- Empty reminder payload: "Put the reminder message in payload".
- Memory update without an ID: "Use the memory_id from list".
- Repeated off-topic searches: "Search once; answer from the findings".

A hint switches on for a model when its signal rate, over requests where the tool was offered, crosses a threshold. While it is on, the harness alternates requests with and without it. If the rate doesn't drop, the hint switches off. Hints are never generated by a model. They go in the request-only area, so prompt reuse is unaffected.

### 2.4 Phase C: model health view

- **Settings › Model › Health:** per model, how often each signal fires per route class, which learned fixes are on, and how things trend.
- **Comparisons:** where two models have enough data in the same class, a plain note such as "Qwen3.5-4B handled reminders with fewer errors here".
- **Optional, manual, content-free export of these counts** for the developer, to inform curated defaults. Never automatic.

### 2.5 Guardrails

- Learning never changes approval, safe mode, network policy, permissions or the tool set the user allowed.
- Every adjustment comes from a fixed, enumerable kind (alias, routing inclusion, library hint, and later the thinking level), never a free-form change.
- It is local only.
- A user's own data is small (tens of requests a day), so thresholds are counts over weeks, not rates over days.
- Learned state survives restarts and backups. Reset is per fix and per model.

### 2.6 What it cannot do

- It cannot see confidently wrong answers that nobody reacts to.
- It cannot invent new repairs or prompts. It can only choose from fixed options.
- It needs some weeks of use before it does anything.

The eval suite stays the place where the developer checks that the fixed options are good.

---

## 3. On hold for experiments

| Experiment | Why it's on hold | What would decide it |
|---|---|---|
| Thinking off for routed small talk (Qwen3.5) | Good evidence that thinking wastes tokens on simple queries, but no small-model measurement | Hard and regression suites, `--repeat 3`: pass^3 holds, small-talk latency drops |
| Thinking escalation on failure signals (Qwen3.5; LFM3 from the lowest level, since its off switch is unreliable) | The failures thinking prevents often trip no signal | Three arms (always on / off + escalate / on + small talk off); adopt if it keeps most of the gain at well under 2.4× latency |
| Adaptive thinking level per route class (learning Phase D) | Depends on the two rows above | Only after the experiments pick a direction; it would use the journal's signal rates |
| A tool-turn sampling preset (T 0.6, presence 0, NVIDIA style) | Only NVIDIA publishes one; untested elsewhere | A/B once 1.1 exists |
| Grammar-constrained vs free arguments | Sources conflict: 100% valid calls vs a 91.5% → 48% drop in usable calls | Argument-heavy cases, counting valid-but-wrong separately |
| One or two few-shot tool examples for LFM3 | Supported only qualitatively; grows the cached prefix | pass^3 on the hard suite |
| Query-aware trimming of long tool results | Not new; risk of dropping the answer line | Long-output cases plus a "needle dropped" counter |
| Masking old tool results within a request | Frontier evidence only | Prompt tokens and pass rate on multi-search cases |
| `search_tools` with deferred loading for MCP | Matters only with many MCP tools | A many-tool test setup |
| Search: standalone query rewrite, year for time cues, near-duplicate query blocking | Mostly frontier evidence | Search cases and the unproductive-search count |
| Proposing an update when a new memory resembles a saved one | Memory benchmarks are disputed | Memory cases with an outdated fact |
| Developer-side tool names for a few curated models | Mostly covered by learned aliases (2.3) | Revisit if aliases show a consistent pattern across models |
| Keeping every tool in the prompt and blocking calls with a grammar | The small-model evidence favours showing fewer tools | Only for many-tool MCP setups |

---

---

## 4. Auto-tuning & engine lifecycle (merged from `AUTO_TUNING_PLAN.md`)

**Already landed (Phases A–D + part of F, 2026-11-14–15):**
- GGUF header/tensor inspector (`core/src/model_info.rs`, including hybrid SSM/attention models like Qwen3.5) and MLX `config.json` reader.
- Hardware telemetry (`core/src/hardware.rs`), runtime capability probe (`core/src/engine_caps.rs`), pure launch planner (`core/src/tuning.rs`, hardware-derived `automatic_budget_mb`, `q8_0` KV default), and per-profile loopback `--api-key` auth.
- Accuracy check on M1 (`LFM3-1.7B-Q8_0`, 16K context): predicted device weights 1,752 MiB vs actual 1,752 MiB; KV 207 vs 209 MiB; compute buffer 94 vs 84 MiB.

### 4.1 Phase E: Verify & learn (solid addition, no hurry)
- Parse `llama-server -lv 4` actual memory breakdown after launch and time a warm-up; store per-model calibration for later plans (especially helpful for Windows/CUDA GPUs and new model architectures).
- Automatic OOM step-down waits on more GPU incident data.

### 4.2 Phase F: Remaining UI (viable UX win)
- Pre-download fit labels on catalog entries (via HTTP Range read of the GGUF header) so users know before downloading whether a model fits their hardware.
- Larger curated catalog entries (e.g. Qwen3-30B-A3B low-bit, Gemma MTP companions) once measured.

### 4.3 Phase G: Measure (conditional — waits on benchmarks / NVIDIA tester)
- Measure MTP speculative decoding (`--spec-type draft-mtp -md`) on Gemma 4 before promoting it from off-by-default.
- Measure CUDA compute buffer sizes on RTX 3060 Mobile (6 GB VRAM) on Windows.

### 4.4 Engine pin hygiene
- **Keep:** server API contract tests (`/health`, `/v1/chat/completions` streaming, `reasoning_content`, `chat_template_kwargs`, `thinking_budget_tokens`, tool calls) to run when bumping `scripts/llama_runtime.lock.json`.
- **Deferred/dropped:** automated release watcher and two-channel ("latest") shipping; manual pin updates via `scripts/llama_runtime.lock.json` + `cargo xtask prepare-runtimes` are sufficient.

---

## Suggested order

1. `1.3` reasoning across tool turns (top priority), `1.4` turns-left/forced-answer notes, and `1.11` long-conversation quality warning.
2. `4.2` pre-download fit labels on catalog entries and `4.1` per-model calibration from `llama-server -lv 4`.
3. `2.3` learned per-model aliases & routing recall (eval-driven hints only), then `2.4` model health view.
4. `1.1` mode-specific presets / `1.10` honesty line (after A/B testing), plus `4.3` measurements and `4.4` server API contract tests.
