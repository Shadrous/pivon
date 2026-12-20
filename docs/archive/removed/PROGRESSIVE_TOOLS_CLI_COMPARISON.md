# Progressive tools in the production Pivon CLI

12 December 2026 · Colab · follow-up to [the Pi-inspired experiment](../../PI_HARNESS_INVESTIGATION.md)

**Keep progressive tools opt-in.** The production implementation improved strict accuracy on LFM3 1.7B and tied adapted mini on the combined sample. On Qwen3.5 4B the gain over default Pivon remains uncertain. Both models used more time and more tokens than default Pivon. The next experiment should isolate typed submission from tool exposure.

## What was tested

The app and CLI use the same Rust Send API. Both Pivon conditions here run the actual [pivon-cli](https://github.com/Shadrous/pivon/blob/0ad4425/rust/crates/cli/src/main.rs) binary, configured through TOML. Its [JSON lines input](https://github.com/Shadrous/pivon/blob/0ad4425/rust/crates/cli/src/jsonl.rs) starts a new session per record, denies approval requests and returns the API answer, model request metrics and operation events. The caller supplies only a prompt. It never supplies a benchmark ID, gold answer, extra system message, tool schema or action handler. The external driver owns fixture preparation, ordering, timing and grading. There is no evaluation version of the Rust inference loop.

| Condition | Interface |
|---|---|
| B | Pivon default. All 16 routed offline tools initially available. |
| P | The same executable with progressive_tools enabled. Four initially visible operations, a discovery action and a typed submission action. |
| M | Contextual reference using mini-swe-agent 2.4.6 DefaultAgent, LiteLLM and the restricted local Bash environment from the previous comparison. |

P starts with read_file, list_dir, ripgrep_search and compute when permitted. Stored results retain their existing structural gate. Discovery requests the allowed routed definitions on the next model call and lasts only for that request. The model can answer directly. A typed answer flows through normal finalization. Mixed control and execution calls are rejected. A forced text turn, including after denial, does not require an action. The optional feature lives in Advanced settings and defaults off. It changes instructions, visible operations and completion together, so the comparison measures their combined effect.

## Results

| Model | Condition | Exact /166 | Accuracy | Median time | Median first input | All input | Decoded | Requests |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| LFM | B | 95 | 57.2% | 1.41 s | 3,772 | 852,746 | 10,783 | 221 |
| LFM | P | 115 | 69.3% | 5.48 s | 1,616 | 1,656,959 | 47,008 | 605 |
| LFM | M | 115 | 69.3% | 11.72 s | 197 | 191,504 | 162,806 | 330 |
| Qwen | B | 105 | 63.3% | 5.03 s | 4,138 | 786,837 | 2,402 | 188 |
| Qwen | P | 114 | 68.7% | 6.10 s | 1,929 | 1,005,969 | 26,835 | 462 |
| Qwen | M | 123 | 74.1% | 2.42 s | 402.5 | 206,249 | 19,461 | 386 |

## Correct answers by suite

| Suite | N | LFM B | LFM P | LFM M | Qwen B | Qwen P | Qwen M |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| ARC-Challenge | 12 | 8 | 9 | 9 | 9 | 10 | 8 |
| ARC-Easy | 12 | 7 | 12 | 10 | 10 | 11 | 10 |
| BoolQ | 12 | 7 | 9 | 5 | 7 | 10 | 6 |
| COPA | 12 | 8 | 7 | 12 | 9 | 10 | 11 |
| CommonsenseQA | 12 | 8 | 6 | 8 | 7 | 5 | 8 |
| GSM8K | 12 | 11 | 12 | 7 | 1 | 9 | 10 |
| HellaSwag | 12 | 2 | 5 | 4 | 6 | 5 | 6 |
| MMLU | 12 | 6 | 9 | 9 | 8 | 10 | 8 |
| Memo files | 10 | 3 | 5 | 4 | 8 | 9 | 9 |
| OpenBookQA | 12 | 6 | 8 | 10 | 8 | 7 | 9 |
| RTE | 12 | 5 | 9 | 10 | 8 | 4 | 8 |
| SciQ | 12 | 10 | 9 | 10 | 9 | 10 | 12 |
| TruthfulQA MC1 | 12 | 6 | 6 | 7 | 7 | 9 | 8 |
| WinoGrande | 12 | 8 | 9 | 10 | 8 | 5 | 10 |

## Paired differences

| Progressive relative to | P alone correct | Reference alone correct | Accuracy change | 95% interval | Exact p |
|---|---:|---:|---:|---:|---:|
| LFM default | 39 | 19 | +12.05 pp | +3.01 to +20.48 | 0.0119 |
| LFM mini | 28 | 28 | 0 pp | −8.43 to +8.43 | 1 |
| Qwen default | 34 | 25 | +5.42 pp | −3.61 to +14.46 | 0.298 |
| Qwen mini | 23 | 32 | −5.42 pp | −14.46 to +3.01 | 0.281 |

Each row compares the same 166 tasks on one model. The tests are exploratory and unadjusted. Per-suite counts are too small for claims of superiority. The public-only totals excluding files were 92/110/111 on LFM and 97/105/114 on Qwen for B/P/M out of 156. Mini hit limits or repeated format errors on 12 LFM and 14 Qwen attempts. All Pivon attempts returned answers, which were graded exactly as received.

## Why the smaller initial prompt cost more

Progressive mode reduced median first-call input by 57% on LFM and 53% on Qwen. Across all calls it consumed 94% and 28% more input respectively, including cached tokens. LFM went from 221 to 605 requests and Qwen from 188 to 462. On the public questions, the number of tasks that triggered native operations rose from 27 to 135 for LFM and from 3 to 96 for Qwen. Progressive LFM ran 129 project searches and 93 directory listings. Progressive Qwen ran 182 searches and 50 listings. These questions supplied no project material. The expanded tool set appeared in 54 LFM and eight Qwen attempts. The extra activity also raised tail latency. The 95th percentile went from 8.73 to 22.11 seconds for LFM and 8.45 to 15.51 seconds for Qwen.

LFM matched mini’s aggregate score at 53% lower median time and 71% fewer decoded tokens. Qwen fell short of mini on both speed and accuracy. Neither result supports an overall lead across models.

## MMLU and next experiment

The previous submission conflict was removed. All Pivon MMLU attempts returned an answer, including the LFM progressive case with a denied approval. LFM improved from 6 to 9 correct and Qwen from 8 to 10 on this slice, yet nine LFM and seven Qwen progressive questions triggered operations. The earlier astronomy-heavy sample is not comparable. Every correct file answer had a recorded read. LFM progressive still missed five file answers, including three multiline responses.

The next paired test should keep all four conditions inside the production Send API. Cross default versus progressive tool exposure with ordinary versus typed completion while holding the surrounding instruction fixed. Retain text fallback on forced turns. Track unnecessary operations separately from correct use of memory, file grants, writes and scheduled tasks. Include cases where a hidden tool is genuinely required. Use new held-out questions, and require a measured latency improvement and preserved tool coverage before promoting a default.

## Fairness and scope

- The primary comparison is P against B. Each worker uses isolated profiles and the same working directory for its pair. Each actor has a separate one-slot server, a fresh conversation per question, one unscored warm-up, no enabled online access for Pivon, the same user task and identical fixture bytes. Both profiles keep normal memory learning and journaling. Conversations are separate, while caches and profile state can persist. The two workers run concurrently. Actor order is randomized deterministically within each task. Timings include the interaction and exclude setup, initial model load and fixture preparation.
- Each model runs llama.cpp b12387 on an L4 with the same GGUF across actors, 16,384 context tokens, 4,096 maximum generated tokens per request, native sampling and thinking off. Generations are single samples. No identical random sampling stream is assumed. Scores require exact equality after trimming outer whitespace. A correct answer buried in an explanation gets no credit. Errors and retries count. Positive percentage point differences favor P. The intervals use 5,000 paired bootstrap resamples by question. The two-sided exact test uses discordant pairs.
- M receives the same questions and files. Its submission template was selected before this run from the earlier development results, using the explicit command example for Qwen and the placeholder-free template for LFM. M has an eight-step limit and restricted output, listing and file reads. Differences in allowed tools, policies, prompts and shell submission prevent a capability-matched third-party comparison. No upstream Pi or SWE-bench score is implied.
- The public sample consists of 12 questions per split. MMLU uses one question from each of twelve subjects. RTE and COPA use the validation window starting at zero. Other public splits use rows 400–499 before seeded selection. Choice order is shuffled. These are diagnostic samples, not official leaderboard runs or guaranteed unseen training data. PIQA and MathQA endpoints returned HTTP 404 and were excluded. The ten synthetic cases cover lookup and addition in English, German, French, Turkish and Japanese. The study does not evaluate long-term memory accuracy or write approvals.

## Reproducibility and caveats

- Four L4 runtimes saved 250, 227, 482 and 37 attempts. After each release the driver resumed by verified per-worker position, preserving completed rows. Server caches and disposable profiles restarted. Excluding the one task per model that spanned VMs leaves 165 tasks each. B/P/M scores are 94/115/114 for LFM and 105/114/122 for Qwen. Corresponding median times are 1.445/5.489/11.894 and 5.024/6.105/2.431 seconds. The first CPU warm-up was stopped before scoring. CUDA was then checked before scoring. These are concurrent Linux measurements, not desktop throughput guarantees.
- All four builds verified the same 180 scoped source files. Only the remote workspace membership excluded GPUI and xtask. The CLI debug binary SHA-256 was `66dd8d95859142a0a9d15af438ffef663d77e4a6f982d6ba052b9668c2d8170c` on every VM. The measured dataset manifest SHA-256 was `0f5403e609aa831d9269937380b8562cae8734d5c9a5e2488e3ffef84fad8e1c`. All 996 attempt keys were unique with matching question and fixture hashes, grades recomputed from raw answers, 2,192 requests and no missing token metrics.
- Colab Rust checks for core, API, CLI and tools counted 576 passed, one ignored and one failed, including integration tests. All three new progressive tests passed. The API reminder lifecycle check expected success but got failure both in the suite and on isolated retry. The notification backend in daemon/src/windows.rs returns Unsupported on Linux. The GPUI toggle was not built or exercised on macOS. No local inference was run.
- The sibling pivon-evals repository contains scripts/wide-cli-2026-12-12 and reports/wide-cli-2026-12-12. The reports include per-attempt and per-request CSVs, paired differences, suite summaries, source and dataset manifests, checksums and the audit log. Raw snapshots remain in the private archive. No benchmark claims have been published.
