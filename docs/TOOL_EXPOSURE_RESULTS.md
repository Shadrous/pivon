# Tool exposure and context admission

12 December 2026 · Pivon `884e3aa` and pivon-evals `29af790`, with working-tree changes

**Keep Direct as the default.** Offer all eligible native and MCP tools in stable order. Keep the existing delayed exposure of `read_result`. Use the managed engine's tokenizer to check tool-heavy requests before rejecting them. Keep hardware-derived budgets, user-selected context, and the full active reply allowance.

## What changed

- Fixed two byte-indexed string slices in the secret scanner. Ordinary multilingual text could panic before any model call. The regression test also checks that scanning still finds the secret after the non-ASCII text.
- The grader checks exact fixture paths relative to the generated workspace or as absolute paths under that root. Other roots and traversal fail. New reports record the root. For the frozen Linux reports, the replay script requires a single consistent generated root when one is present.
- Spreadsheet fixtures declare the permitted spellings of the integer 42817 per locale. The grader uses whole-number boundaries and rejects a different sign, appended digits or a fractional suffix. Other answer checks retain their own semantics.
- Request metrics distinguish estimated input, the local tokenizer count when available, and engine usage. The grader also records offered tools and pre-repair argument validity. The usage journal retains its content-free contract.

## Archive decision

The same Rust grader rescored 1,872 Qwen outcomes from the December 11 screening matrix. Each arm ran three repeats per prompt. “Correct” ignores only the call limit. “Strict” includes it. “All three” counts prompts passing all three strict repeats.

| Exposure | Strict | Correct | All three | Evaluated input tokens per correct run |
|---|---:|---:|---:|---:|
| Direct, 18 native | 330/480 | 346/480 | 93/160 | 1,750 |
| Direct, 12 native | 334/480 | 356/480 | 91/160 | ≥1,500 |
| Direct, 8 native | 337/480 | 359/480 | 93/160 | 1,751 |

One D12 request lacked token telemetry. Ratios use the sum of evaluated prompt tokens across all attempts divided by correct runs. The original D18 score was 289/480. Path equivalence recovered 25 successes and number formatting recovered 32 more.

The predefined language and category checks still rule out both reductions. D12 fell from 9/9 to 6/9 on German implicit MCP tasks. D8 fell from 45/48 to 39/48 on Japanese single-tool tasks and from 42/48 to 38/48 on French ones. D8's entire aggregate advantage disappears outside the 100-tool fixtures, where the old admission check blocked D18 before inference. On the remaining tasks D18 scored 346/444 and D8 scored 343/444.

On the shared scaled MCP subset, D18 scored 51/108. The catalog variants with zero and 16 eager external tools scored 0/108 and 26/108. Adding MiniLM search gave 0/108 and 29/108. These results apply to the tested implementations and synthetic schemas. The previous LFM screen stopped early and is excluded from the comparison.

The four older December 10 reports reproduced 23/24 strict successes for Direct on each model. Names-only discovery scored 15/24 on Qwen and 14/24 on LFM. The older reports had two repeats and preserve recorded evidence checks for outputs they did not store.

## How admission works

For a managed loopback llama-server, the sliding window measures the incremental cost of a schema when its estimate exceeds half the input budget. It compares a fixed placeholder exchange with and without tools. The result is scoped to the current submission and matching schema. The planner reserves the selected completion limit.

Before generation, a text request that only exceeds the estimate because of tools gets a second check. Pivon renders the actual outgoing payload through `/apply-template` and tokenizes the result through `/tokenize` with special-token handling. Admission requires the measured input plus the full generation reserve to fit. The probe has a three-second deadline. Unsupported responses and timeouts leave the original guard in force. Media bypasses the text-only recheck. External servers and oMLX retain the estimator.

## Colab checks on the admission fix

The L4 used llama.cpp b12387 with CUDA 12.8, the pinned Qwen3.5 4B UD-Q4_K_XL and LFM3 1.7B Q8_0 files, 16,384 tokens per slot, a 4,096-token reply reserve, thinking on, three concurrent slots and three repeats. Extras and MiniLM were off. Checksums matched for both GGUFs, the server and the CUDA libraries. The runtime used synthetic fixtures and a disposable profile.

Four prompts with 100 offered tools covered spreadsheet totals in English and German, a PDF code in French and a sheet owner in Japanese. Four further prompts covered a German file read, French and Japanese follow-ups, and an English question answerable from the prompt.

| Model | First input estimate at 100 tools | Engine input | Reached inference | Strict / correct at 100 tools | Matched tokenizer / engine counts across all turns |
|---|---:|---:|---:|---:|---:|
| Qwen | 14,628–14,653 | 10,912–10,921 | 12/12 | 7/12 · 9/12 | 40/40 |
| LFM | 14,628–14,653 | 9,881–9,895 | 12/12 | 1/12 · 4/12 | 85/85 |

The old estimate would reject all 24 first requests. Three LFM runs reached turn eight with 12,359 to 12,553 input tokens. The new guard rejected those requests because only 12,288 input tokens fit. Successful first-turn admission does not guarantee enough space for every future tool result.

The two models needed different corrections on identical fixtures. The result supports measuring the actual template whenever estimated tool overhead would block a text request. It does not justify a fixed percentage discount, a larger default context, or a smaller generation reserve.
### Sliding-window check

The harness normally calls the engine directly. For a separate check, the Colab build also assembled the French PDF fixture through a fresh in-memory ContextManager before inference. The dispatcher supplied 101 definitions for planning, including the conditional `read_result`. Routing offered 100 to the model. The uncalibrated window rejected all six attempts. The calibrated window admitted all six, planning 11,139 input tokens for Qwen and 10,133 for LFM, each with 4,096 reserved.

An initial check reused stale incremental artifacts after extracting an older source timestamp. It still reserved 5,461 tokens and contained the experimental prompt. That check was excluded. The reported planning numbers come from a forced rebuild of the final source. This exercised the planner and inference engine on Linux CUDA. It did not exercise the full GPUI application or live MCP servers.

## Prompt comparison

The control kept Pivon's existing prompt. In a separate Colab build, the candidate added the following text directly after the first tool-calling instruction.

> If the conversation already supplies the answer, reply directly. For an explicit file path, try the requested operation on that path first. Stop when the results suffice.

| Model and prompt | Strict | Correct | Over budget | Calls | Evaluated input | Batch seconds |
|---|---:|---:|---:|---:|---:|---:|
| Qwen control | 11/24 | 14/24 | 11/24 | 63 | 160,442 | 126 |
| Qwen candidate | 15/24 | 15/24 | 6/24 | 51 | 157,178 | 114 |
| LFM control | 1/24 | 9/24 | 23/24 | 156 | 272,190 | 307 |
| LFM candidate | 4/24 | 10/24 | 20/24 | 142 | 275,500 | 274 |

**Keep the existing prompt for now.** The candidate saved 26 calls across 48 runs and improved strict success from 12 to 19. It added one correct run per model when ignoring budgets. On the English no-tool question, Qwen stayed at 1/3 and LFM stayed at 0/3. On the 100-tool subset LFM made 79 calls versus 76, with strict success moving from 1/12 to 0/12. Qwen's French follow-up fell from 3/3 to 2/3 while its Japanese follow-up gained one success.

The small, deliberately difficult selection cannot establish an overall success rate or the effect of each sentence. The candidate was tested after the control, with no independent holdout. The previous shorter-prompt experiment also lost ground on its holdout. Keep the new wording as a candidate for a broader test.

## Shorter tool definitions, 22 December 2026

All 18 offered tools stay available with shorter descriptions. On LFM3 1.7B an empty chat's request fell from 4,103 to 2,971 tokens. Removed: explanations of self-evident arguments, repeated defaults, `schedule_task`'s `permission_policy` (the task type decides it) and `install_skill`'s `source` and `display_name` (`repo_or_url` already takes a repository, URL or local path). Kept: anything that tells a small model which value to send. Stripping all descriptions lost answers in the [prompt and memory tests](PROMPT_AND_MEMORY_RESULTS.md).

| Thinking off, Mac, llama.cpp | Before | After |
|---|---:|---:|
| LFM3 1.7B, 10 extra tool calls × 2 (text tuned on these) | 12/20 | 20/20 |
| LFM3 1.7B, 13 everyday cases × 2 | 17/26 | 18/26 |
| LFM3 1.7B, 40 other cases × 1 | 23/40 | 23/40 |
| Qwen3.5 4B, the same 10 calls × 1 | 9/10 | 10/10 |
| Qwen3.5 4B, 13 cases × 1 | 10/13 | 11/13 |

These runs are small. They show no loss, not a general gain. `native_tool_definitions_stay_small` keeps the size in check.

## A note to stop looking things up, 26 December 2026

**Not shipped.** After three successful lookups in a request, the newest result carried one extra line saying that it was time to answer. Two wordings were tried on 24 held-out cases in English, German, French, Turkish and Japanese, written before any result was seen (three repeats, concurrency 3, thinking on, Mac, llama.cpp).

| 72 runs per cell | Without the note | First wording | Second wording |
|---|---:|---:|---:|
| LFM3 1.7B, calls per run | 4.79 | 4.81 | 4.36 |
| LFM3 1.7B, strict passes | 39 | 37 | 41 |
| LFM3 1.7B, passes ignoring the call limit | 54 | 53 | 55 |
| Qwen3.5 4B, calls per run | 3.19 | 3.43 | 3.14 |
| Qwen3.5 4B, strict passes | 51 | 52 | 52 |
| Qwen3.5 4B, passes ignoring the call limit | 57 | 56 | 58 |

- First wording: "If the results above answer the question, answer now. If they show it cannot be found, say so. Otherwise, make only the call that is still needed."
- Second wording: "Stop here and write the answer, unless a fact the user asked for is still missing. Do not look up the same thing again with another tool. If it cannot be found, say so."

The note reached 39 to 48 of the 72 runs in each test. The first wording changed nothing. The second saved 31 calls on LFM (p = 0.12), but 20 of them came from one German case whose question can be read two ways. Without that case 11 remain (p = 0.50). Questions whose answer cannot be found, where LFM wanders most, stayed at 6.5 calls. LFM's Turkish passes ignoring the call limit went from 10 to 8 of 15, which is within noise.

With three runs per case, only a large effect would show. A small one is not ruled out. The `cases` and `hard` regression suites were not run, because nothing was left to ship. The suite, reports and comparison script are on the `test/enough-note` branch of `pivon-evals`.

## Recommended route

Prefer Qwen3.5 4B for tool-heavy work when the hardware budget permits. Retain LFM3 1.7B for lower-memory setups. The current evidence supports neither a model-specific tool list nor a new discovery layer.

The next experiment should isolate the direct-file instruction on held-out multilingual tasks. Include known paths, genuinely unknown paths, prompts that require no tools, denied writes and multi-step work. Score unnecessary mutations, first correct tool, calls after a sufficient result, and strict success separately. Reject a change that suppresses necessary searches, weakens approval behavior or repeats the language-specific losses above. Keep the current prompt and permissions as controls.

## Reproduction and verification

Run these commands from the sibling `pivon-evals` checkout with the matching Pivon changes. `MODEL` names one pinned GGUF and `SERVER` names the CUDA b12387 launcher. The live run emits JSON on stdout.

```sh
cargo build --locked --bin eval_harness
python3 scripts/rescore_exposure.py > /tmp/exposure-replay.json
cmp /tmp/exposure-replay.json reports/evals/2026-12-12-exposure-rescore.json
target/debug/eval_harness --engine llama_cpp --model "$MODEL" --server "$SERVER" \
  --cases suites/tool_exposure.toml --repeat 3 --concurrency 3 --thinking on --no-minilm \
  --only xlsx_total_mcp_scale_100_en,xlsx_total_mcp_scale_100_de,pdf_code_mcp_scale_100_fr,sheet_owner_mcp_scale_100_ja,read_followup_fr,read_followup_ja,choose_status_en,incident_note_de
```

The frozen reports are under `pivon-evals/reports/evals/archive/2026-12/`. The corrected breakdown is in `reports/evals/2026-12-12-exposure-rescore.json`. The two-model comparison and the separate planning checks use `reports/evals/2026-12-12-context-*`. Across the 96 comparison runs and six final planning runs, all 277 measured input counts matched engine usage exactly. Replaying the six live reports locally reproduced every case check. The repeated archive replay was byte-identical. Generation uses model defaults and can vary across repeats.

Local verification passed workspace compilation and strict Clippy across all targets, 332 core tests (one ignored), 105 API tests and four grader tests. The eval repository passed its all-target check and the harness passed strict Clippy. Cargo warned about future Rust compatibility in `block` and `proc-macro-error2`.
