# Prompt and memory integration

12 December 2026 · Working tree based on 55c02c1 · [Earlier experiments](PROMPT_AND_MEMORY_RESULTS.md)

## What ships in this change

**Send** and Enter retain the normal tool path, including native and MCP tools, approval checks and the selected thinking budget. The request begins with concise instructions, with the host facts in the system message. Since December 20 the local time follows each user message instead, so a new minute no longer invalidates the cached prompt. The model no longer sees a fabricated user message and “Noted.” response. Tool schemas supply the inventory. Pivon still supplies guidance on privacy, untrusted results, grounding, skills and personal facts. Exact previous stock prompt strings are recognized at request time. Edited prompts stay intact.

**Answer now** sends the current draft once without native or MCP tools or live host details. The API skips tool registration and the engine ignores unsolicited calls. The same session, custom instructions, reviewed memory, history, media and thinking settings remain available. Referenced files require Send because reading them takes a tool. This button neither interrupts generation nor changes the next send.

**Memory** uses a narrower database projection, borrowed IDs and a shared branch walk with cycle detection. The final check reads live rows for up to 256 candidates directly and falls back to scanning the session for larger sets. Full and scoped rebuilds clear the affected full-text rows once in a transaction and recheck each source. Ordinary writes still replace individual entries.

## Verification on Colab

A disposable high-memory Linux CPU runtime ran the Rust checks and release probe. The GPUI application passed Cargo check for all its Linux targets. No GUI was launched on the user's computer. Visual layout on macOS remains unverified.

| Library | Passed | Failed | Ignored |
|---|---:|---:|---:|
| Memory | 102 | 0 | 0 |
| Core | 335 | 0 | 1 |
| API | 104 | 1 | 0 |

The API scheduler test expects a successful desktop reminder. Linux currently returns unsupported from the notification backend. The same test failed on the original source in a separate directory. The ignored SearXNG test requires a packaged runtime. New checks cover repeated scoped rebuilds, custom prompt preservation, history and next-turn isolation, and a model response containing an unsolicited tool call.

| Release probe | Result |
|---|---:|
| First build of 50,000 rows | 2.177 s |
| Top-ranked exact IDs before deletion | 20/20 |
| Rebuild of 49,999 rows including deletion check | 2.349 s |
| Top-ranked exact IDs after deletion | 60/60 |
| Lookup median across 60 probes | 117.1 ms |
| Lookup p95, nearest rank | 122.3 ms |

The deleted identifier was absent before and after rebuild and after each reopen. This was one linear synthetic conversation, lexical search, no vectors, and three rounds of 20 surviving IDs. The host differs from the earlier paired experiment. No new speedup ratio is inferred.

The sibling pivon-evals repository holds the probe in `scripts/prompt-integration-2026-12-12/production.rs` and its measurements and check summary in `reports/prompt-integration-2026-12-12/`. The private verification archive has SHA-256 `4f9e631bbc1985230ff7cf0e8411d9814f8094bc87028eb6583cb2cb4f97649e`.

## Source audit of GSM8K submissions

The [MIT-licensed 2.4.6 release](https://pypi.org/project/mini-swe-agent/2.4.6/) used in the comparison has a [query and execute loop](https://github.com/SWE-agent/mini-swe-agent/blob/v2.4.6/src/minisweagent/agents/default.py). Its [LiteLLM adapter](https://github.com/SWE-agent/mini-swe-agent/blob/v2.4.6/src/minisweagent/models/litellm_model.py) exposes one Bash schema. The [parser](https://github.com/SWE-agent/mini-swe-agent/blob/v2.4.6/src/minisweagent/models/utils/actions_toolcall.py) accepts multiple calls and treats missing calls as format errors. The [local environment](https://github.com/SWE-agent/mini-swe-agent/blob/v2.4.6/src/minisweagent/environments/local.py) recognizes a successful command whose first output line is the completion marker. The remaining output becomes the submission. Our mainmini.py supplied its own prompt and restricted command set, replacing the [stock coding instructions](https://github.com/SWE-agent/mini-swe-agent/blob/v2.4.6/src/minisweagent/config/default.yaml).

Qwen, 98 matched GSM8K IDs from the 882-question comparison, thinking configured off. Median decoded tokens include all calls per question.

| Arm | Strict | Secondary | Median decoded |
|---|---:|---:|---:|
| Adapted mini | 83 | 83 | 160.5 |
| Earlier Pivon Send | 18 | 64 | 89.5 |
| Experimental Lean | 10 | 13 | 3 |
| Bare | 7 | 8 | 3 |

Rechecked the private fast.tgz archive against the holdout IDs. In Qwen.m all 71 correct one-request submissions used exactly one command that echoed the marker and a literal number. Median completion length for these 71 was 162 tokens. The archive lacks full assistant text, so the extra tokens cannot be attributed to any specific reasoning process. In the three Qwen Pivon shards, 40 of 72 one-request responses contained multiple lines with the exact gold number alone on the final trimmed line. Zero of those 72 passed strict grading. A final-line match does not rule out contradictions.

Next isolate final-answer submission from tool count. Compare plain text and a typed final-answer action with identical nonterminal tools and budgets. Then hold the final-answer contract constant while comparing one dispatch schema with the full native schemas. Keep capabilities, approval checks and validators identical. Include real tool tasks, measure strict accuracy and time to correct completion, and keep the earlier grades unchanged.

## Parity gate before SLM tuning

Mini's useful baseline is a short system instruction, an intact task and a clear tool contract. Its restricted Bash submission adapter differs from Pivon's approved native actions. Pivon retains these capabilities. The production prompt here differs from both the earlier Lean experiment and the arm that dropped the whole environment.

Native thinking is already enabled by default. The previous 882-question comparison disabled thinking and the later follow-up covered six arithmetic questions. This integration pass did not rerun model benchmarks. The earlier 581/882 score belongs to a tool-free experiment.

Measure ordinary Send first on the frozen questions and multilingual file tasks with the same model, engine, thinking allowance, submission protocol, tool access, retry limit and concurrency as the comparator. Score exact answers and completed actions separately. Track input including cache hits, uncached input, decoded reasoning, retries and first-token latency. Include a time boundary in long conversations because a clock in the system message invalidated the cached history after it when this was written. Keep Answer now as a separate diagnostic. Hold parity claims until ordinary Send matches the comparator under those conditions.
