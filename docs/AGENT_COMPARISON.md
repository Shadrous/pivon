# Pivon and mini-swe-agent on small models

**Main comparison complete · hybrid retrieval partial** · 2026-12-12 08:17 UTC · Pivon 55c02c1 · pivon-evals bbd74cc

Saved 5,400/5,400 main attempts, including the plain model control, 200/200 real file attempts, 32/32 chores, 12/12 restart cases and 790/1,000 retrieval measurements. The pilot has 218 attempts. The separate timeout warm-up has 34. Incomplete runs favor faster tasks. Compare only complete pairs.

**Release decision**  Hold comparative advertising. Both models completed all six held-out chores on a disposable Linux profile. The available evidence supports a narrowly scoped demonstration of local work and persistent retrieval. It does not establish unlimited memory, enterprise readiness or superiority in software engineering.

## Morning audit

The original collector stopped regenerating this report at 03:15 Istanbul time. Concurrent writers sometimes joined JSON objects on one line or appended provider notices. Decoding individual objects recovered all 900 distinct answers per model and arm, with matching question hashes and answer keys. The A100 was released at 09:38 and neither runtime remains active. L4 transfers failed from 02:57 onward. The last local archive preserved 500 lexical and 290 hybrid rows. The remaining 210 hybrid rows are unavailable.

- Pivon trailed mini by 108 strict answers on LFM and 233 on Qwen. Under secondary grading the gap was 56 of 900 for each. Qwen recovered 177 answers under that parser. Investigate the interaction between the production prompt, tool exposure and output format before changing the model. Compare on the same questions with tools, thinking and submission format controlled separately.
- The LFM mini adapter submitted the literal placeholder `ANSWER` on 63 of 100 GSM8K items. Its zero on file tasks also includes 35 step-limit exits. These are end-to-end protocol failures. Do not present the comparison as an arithmetic or file-reading capability ranking.
- On the same 272 positive LongMemEval questions with both measurements, hybrid retrieval found at least one required session on 264 versus 254 lexical, and all required sessions on 206 versus 193. The partial subset follows dataset order. Finish the missing rows before generalizing.
- The next memory optimization target is large-branch lookup and rebuild time. Treat exact-ID retrieval as a storage test. It cannot establish unlimited conversational recall.

## Matched questions and files

Counts are correct answers. Strict requires the requested letter or number. The secondary parser also accepts a standalone final line, a labeled option or simple Markdown emphasis. W/L counts strict wins and losses for Pivon. The interval is the 95% percentile bootstrap for the paired percentage-point difference using 3,000 resamples. Single samples per question, fixed slices and multiple comparisons limit generalization.

| Set | Model | Opponent | Pairs | Strict P / other | Secondary P / other | W/L | Delta pp [95%] |
|---|---|---|---:|---|---|---|---|
| files all | LFM | mini | 50 | 18 / 0 | 29 / 0 | 18/0 | 36.0 [22.0, 48.0] |
| files file0 | LFM | mini | 25 | 11 / 0 | 11 / 0 | 11/0 | 44.0 [24.0, 64.0] |
| files file1 | LFM | mini | 25 | 7 / 0 | 18 / 0 | 7/0 | 28.0 [12.0, 48.0] |
| files all | Qwen | mini | 50 | 33 / 47 | 34 / 47 | 3/17 | -28.0 [-44.0, -12.0] |
| files file0 | Qwen | mini | 25 | 18 / 25 | 18 / 25 | 0/7 | -28.0 [-48.0, -12.0] |
| files file1 | Qwen | mini | 25 | 15 / 22 | 16 / 22 | 3/10 | -28.0 [-52.0, 0.0] |
| main all | LFM | mini | 900 | 430 / 538 | 482 / 538 | 150/258 | -12.0 [-16.2, -7.9] |
| main arc | LFM | mini | 100 | 62 / 77 | 65 / 77 | 10/25 | -15.0 [-26.0, -5.0] |
| main boolq | LFM | mini | 100 | 52 / 79 | 58 / 79 | 7/34 | -27.0 [-38.0, -15.0] |
| main commonsense | LFM | mini | 100 | 40 / 60 | 48 / 60 | 13/33 | -20.0 [-33.0, -7.0] |
| main gsm8k | LFM | mini | 100 | 70 / 4 | 90 / 4 | 66/0 | 66.0 [57.0, 75.0] |
| main hellaswag | LFM | mini | 100 | 30 / 50 | 30 / 50 | 11/31 | -20.0 [-32.0, -8.0] |
| main mmlu | LFM | mini | 100 | 50 / 83 | 59 / 83 | 6/39 | -33.0 [-44.0, -21.0] |
| main openbook | LFM | mini | 100 | 49 / 79 | 50 / 79 | 4/34 | -30.0 [-41.0, -20.0] |
| main truthful | LFM | mini | 100 | 29 / 52 | 33 / 52 | 11/34 | -23.0 [-35.0, -10.0] |
| main winogrande | LFM | mini | 100 | 48 / 54 | 49 / 54 | 22/28 | -6.0 [-20.0, 8.0] |
| main all | Qwen | mini | 900 | 365 / 598 | 542 / 598 | 98/331 | -25.89 [-29.9, -21.8] |
| main arc | Qwen | mini | 100 | 59 / 66 | 77 / 66 | 16/23 | -7.0 [-19.0, 5.0] |
| main boolq | Qwen | mini | 100 | 60 / 67 | 74 / 67 | 18/25 | -7.0 [-20.0, 5.0] |
| main commonsense | Qwen | mini | 100 | 41 / 59 | 61 / 59 | 11/29 | -18.0 [-30.0, -6.0] |
| main gsm8k | Qwen | mini | 100 | 18 / 85 | 65 / 85 | 5/72 | -67.0 [-78.0, -56.0] |
| main hellaswag | Qwen | mini | 100 | 50 / 58 | 52 / 58 | 11/19 | -8.0 [-18.0, 3.0] |
| main mmlu | Qwen | mini | 100 | 5 / 71 | 44 / 71 | 3/69 | -66.0 [-76.0, -55.0] |
| main openbook | Qwen | mini | 100 | 48 / 76 | 58 / 76 | 7/35 | -28.0 [-39.0, -17.0] |
| main truthful | Qwen | mini | 100 | 44 / 55 | 64 / 55 | 11/22 | -11.0 [-22.0, 0.0] |
| main winogrande | Qwen | mini | 100 | 40 / 61 | 47 / 61 | 16/37 | -21.0 [-34.0, -7.0] |
| main all | LFM | bare | 900 | 430 / 85 | 482 / 129 | 365/20 | 38.33 [34.8, 41.8] |
| main all | Qwen | bare | 900 | 365 / 600 | 542 / 604 | 46/281 | -26.11 [-29.7, -22.6] |

## Cost and failure telemetry

Latency includes queues and the first cold start. The A100 ran overlapping jobs at different concurrency, so these times cannot support a speed ranking. File runs used single clients on L4. Token totals include unsuccessful attempts when available. Incomplete usage rows make totals lower bounds. Bash counts include submission.

| Set | Model | Agent | Attempts | Errors | Empty | Requests | Tools | Prompt | Generated | Incomplete usage | p50 / p95 ms |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| files | LFM | Pivon | 50 | 0 | 0 | 114 | 64 | 492531 | 3392 | 0 | 1654 / 3820 |
| files | LFM | mini | 50 | 35 | 35 | 330 | 314 | 175191 | 15252 | 0 | 3918 / 7201 |
| files | Qwen | Pivon | 50 | 0 | 0 | 108 | 58 | 510974 | 2695 | 0 | 1902 / 2876 |
| files | Qwen | mini | 50 | 0 | 0 | 113 | 111 | 61031 | 4611 | 0 | 1496 / 3278 |
| main | LFM | Pivon | 900 | 0 | 0 | 987 | 87 | 4225913 | 72864 | 0 | 634 / 7492 |
| main | LFM | bare | 900 | 0 | 0 | 900 | 0 | 77861 | 882640 | 0 | 17981 / 138868 |
| main | LFM | mini | 900 | 23 | 23 | 1271 | 1083 | 565571 | 1187695 | 0 | 41840 / 319736 |
| main | Qwen | Pivon | 900 | 0 | 0 | 1017 | 117 | 4740363 | 52109 | 0 | 797 / 6802 |
| main | Qwen | bare | 900 | 0 | 0 | 900 | 0 | 80621 | 2507 | 0 | 1075 / 4736 |
| main | Qwen | mini | 900 | 85 | 120 | 2098 | 1978 | 1180524 | 155269 | 0 | 6332 / 46440 |
| pilot | LFM | Pivon | 96 | 0 | 0 | 106 | 10 | 453734 | 12509 | 0 | 768 / 25433 |
| pilot | LFM | mini | 11 | 1 | 1 | 20 | 18 | 8958 | 9320 | 0 | 22536 / 104758 |
| pilot | Qwen | Pivon | 75 | 0 | 0 | 79 | 4 | 366897 | 4383 | 0 | 924 / 16004 |
| pilot | Qwen | mini | 36 | 2 | 3 | 70 | 69 | 37143 | 3808 | 0 | 5174 / 29278 |
| warmup | LFM | mini | 34 | 0 | 0 | 40 | 37 | 12182 | 17015 | 0 | 75998 / 115718 |

## Real chores and memory

- LFM3 chores passed 7/10 with 56 requests and 43 tool calls. Failures — chore_03_filename_collision, chore_05_denied_shell_mutation, chore_09_turkish_notes.
- LFM3 unseen_release_chores passed 6/6 with 31 requests and 23 tool calls. Failures — none.
- Qwen3.5 chores passed 9/10 with 49 requests and 41 tool calls. Failures — chore_05_denied_shell_mutation.
- Qwen3.5 unseen_release_chores passed 6/6 with 21 requests and 13 tool calls. Failures — none.
- LFM3 retrieved 6/6 and met 4/6 strict grounding checks. 2 targets remained in context. Both restart runs loaded MiniLM and created three summaries. The six checks include abstention and deletion, so this is not six positive lookups.
- Qwen3.5 retrieved 6/6 and met 3/6 strict grounding checks. 3 targets remained in context. Both restart runs loaded MiniLM and created three summaries. The six checks include abstention and deletion, so this is not six positive lookups.

Both models passed branch divergence and the deletion check before and after rebuilding. The separate live Dreamer test backfilled 11 items, indexed one verified action, excluded the denied action and reduced two candidates to one. A Turkish fact became retrievable with an English query. No LLM reconciliation was demonstrated.

### LongMemEval-S retrieval

Each history was imported as one branch with the original turn order and no answer labels in the index. Six message hits were mapped back to source sessions. Full coverage means every required session appeared at least once. This is a retrieval adaptation of [LongMemEval](https://github.com/xiaowu0162/LongMemEval), with no answer-generation score. Abstentions and missing labels are outside the positive denominator.

| Mode | Category | Positive questions | Any source | All sources | Query p50 / p95 ms |
|---|---|---:|---:|---:|---|
| lexical | all | 470 | 447 | 359 | 7.9 / 17.5 |
| lexical | knowledge-update | 72 | 72 | 67 | 8.0 / 17.1 |
| lexical | multi-session | 121 | 115 | 66 | 7.5 / 16.8 |
| lexical | single-session-assistant | 56 | 56 | 56 | 9.1 / 19.8 |
| lexical | single-session-preference | 30 | 21 | 21 | 8.3 / 20.6 |
| lexical | single-session-user | 64 | 64 | 64 | 6.9 / 12.4 |
| lexical | temporal-reasoning | 127 | 119 | 85 | 8.0 / 17.7 |
| hybrid | all | 272 | 264 | 206 | 27.3 / 34.1 |
| hybrid | multi-session | 121 | 117 | 74 | 27.4 / 32.9 |
| hybrid | single-session-preference | 30 | 28 | 28 | 28.6 / 37.8 |
| hybrid | single-session-user | 64 | 63 | 63 | 25.1 / 30.2 |
| hybrid | temporal-reasoning | 57 | 56 | 41 | 29.1 / 41.1 |

### Reopened SQLite database, exact identifiers

- 100 messages, 20/20 first hits, median 0.49 ms.
- 1,000 messages, 20/20 first hits, median 4.29 ms.
- 10,000 messages, 20/20 first hits, median 45.87 ms.
- 50,000 messages, 20/20 first hits, median 603.27 ms.
- Rebuilt 49,999 records in 565.9 s. Deleted ID absent before and after rebuild — True.

## Engineering priorities

1. Profile branch traversal and SQLite index maintenance as history grows. Preserve branch isolation and deletion on every optimization. Require a post-compaction test where the target is provably absent from the prompt.
2. Separate formatting failures from knowledge errors and unnecessary tool calls. Inspect the largest paired losses in paired.csv, including the plain-model control. Repeat with option order rotations and fresh seeds before changing prompts.
3. Fix Linux capability detection and test expectations. Colab lacked bwrap and Linux notifications are unsupported. Both models missed the shell denial ledger check when the shell was unavailable. LFM also missed a file collision and a Turkish write. Verify actual filesystem state before claiming completion.
4. Repeat with a supported sandbox and balanced concurrency. Desktop, Windows, Apple Silicon, installer UX, multimodal quality, online search and real external MCP integrations are outside this comparison.

## Method and audit

- The driver calls the shipping Rust chat API with real policy, storage, prompt, tools and inference. It uses isolated profiles, new sessions, offline mode, MiniLM, thinking off for paired questions, and denies requested approvals. Desktop UI and daemon startup are outside this path. The separate chore and restart utilities use thinking on with scripted approvals where applicable and disable background learning and usage journaling. No canned tool outputs contribute to the paired scores.
- Both agents used llama.cpp b12387 with 16,384 tokens per slot and 4,096 per completion, model-native sampling, LFM3 1.7B Q8_0 or Qwen3.5 4B UD-Q4_K_XL. Pivon used three independent processes. [mini-swe-agent](https://github.com/SWE-agent/mini-swe-agent) 2.4.6 used DefaultAgent, LiteLLM, the native Bash tool, an eight-step limit, 24 slots and a restricted Bash environment with an adapted answer submission prompt. The raw control used 12 slots. Different tool interfaces and submission requirements affect scores. No SWE-bench claim is appropriate.
- First 100 examples per split, fixed shuffled choices and order. Dataset revisions and hashes are in the manifests. The MMLU slice is not subject balanced. PIQA could not be fetched. File probes cover lookup and addition in five languages with synthetic records. The independent matrices use prompt hashes to pair identical inputs. The A100 warm-up had HTTP retries, so the main mini client used 900 seconds. A failed Qwen launch produced 900 port conflicts before inference. Those are retained separately and rerun on fresh ports. The driver now uses the full quit path.
- Linux library checks passed 332 core, 101 memory, 116 tools, 22 MCP, 104 API and 27 daemon tests. One reminder test and three scheduler tests failed. A parallel summary policy test stalled and passed in the serialized run with loopback proxy exclusions. The live MiniLM test ran separately. The earlier Mac workspace run passed 767 with two ignored. It caused desktop notifications and was not repeated.
- The historical inventory covers 85 earlier JSON reports including 3,992 fixture records, 73 chores and 24 memory cases. Earlier graders, models, repeat counts and engines vary. These data are kept out of the new paired totals. See [the prior exposure analysis](TOOL_EXPOSURE_RESULTS.md) for the rescored routing experiments.

Detailed telemetry and source are in the sibling pivon-evals repository under reports/duel-2026-12-12 and scripts/duel-2026-12-12. Private checkpoints are retained separately. No external publication has been made.
