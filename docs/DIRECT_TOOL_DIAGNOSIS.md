# Direct tools, output contracts and cache reuse

12 December 2026 • Colab L4 • Production Pivon CLI Send

## What the old results can establish

[The previous comparison](archive/removed/PROGRESSIVE_TOOLS_CLI_COMPARISON.md) measured entire systems. Its strict answer contract rewards clean submission. Bash submission, typed submission and ordinary text give the model different ways to separate reasoning from its final answer. Keep strict exact match as the primary metric. Record format failures separately. An exact answer somewhere in contradictory prose is insufficient evidence of success.

The raw first-request median cache count was zero in all four previous Pivon cells. For Qwen direct the median wall time was 5,031 ms, first prefill 1,256 ms, total server decode 50 ms, and time **outside** measured foreground HTTP requests 3,286 ms. These medians need not sum. The residual includes work between requests, setup, finalization and waiting. Attributing the entire delay to prefill would be incorrect.

In the five old LFM progressive file misses, every case used read_file. Turkish and Japanese lookup returned prose plus literal submission syntax. The French and English totals included extra explanation or arithmetic. The Japanese sum returned the wrong field. Four format failures and one wrong answer remain five strict misses. No answer-cleaning heuristic was added.

## Factorial check on previously seen data

Two items per group from the previous 14 groups. Same questions across conditions, new CLI session per case, order shuffled within case. Both models used thinking off. B and T offered all eligible tools. D and H began with discovery. T and H enabled typed submission **and its instructions**, so this experiment cannot distinguish the tool schema from the wording. Discovery and submission themselves are excluded from operation counts.

| Model | Arm | Strict /28 | File /2 | Public tasks using operations /26 | Median ms | Decoded |
|---|---|---:|---:|---:|---:|---:|
| LFM3 1.7B | B | 15 | 1 | 5 | 2154 | 2180 |
| | T | 20 | 2 | 23 | 5452 | 5966 |
| | D | 18 | 1 | 3 | 1755 | 2356 |
| | H | 20 | 1 | 24 | 5995 | 8590 |
| Qwen3.5 4B | B | 19 | 2 | 1 | 579 | 234 |
| | T | 17 | 2 | 20 | 3039 | 5359 |
| | D | 15 | 0 | 0 | 532 | 149 |
| | H | 15 | 1 | 11 | 1015 | 2727 |

224 attempts and 487 requests with complete usage. LFM ran two workers and Qwen one. The new CLI was compiled and tested during part of the Qwen batch, so these timings are exploratory. The broad typed arm alone reproduced frequent knowledge searches. Hiding tools is unnecessary to produce this effect. Qwen D never expanded, even for the two explicit file requests. Keep direct access as default.

Qwen B already achieved 4,070 median cached tokens and 112 ms first prefill with the same host layout on one worker. The change from the old run includes concurrency, per-worker GPU footprint, case mix and neighboring work. This comparison cannot identify a causal cache fix.

## Single-worker cache diagnostic

Ten synthetic string-copy requests per arm and model. All 40 passed. Separate warmed profiles and managed servers per condition. B retains normal candidate learning and C disables it only for diagnosis. Each record starts a new session. Median times in milliseconds. Start measures JSONL line handling through first foreground dispatch. Delta is the first nonempty reasoning, content or tool delta after dispatch. Server prefill overlaps the client wait. Neither is necessarily time to user-visible text.

| Model | Learning | Cached / prompt | Start | Delta | Prefill | Decode | Wall |
|---|---|---:|---:|---:|---:|---:|---:|
| Qwen | on | 4071 / 4093 | 300 | 182 | 102 | 69 | 576 |
| Qwen | off | 4071 / 4093 | 294 | 122 | 101 | 69 | 506 |
| LFM | on | 3210 / 3726 | 294 | 93 | 68 | 26 | 444 |
| LFM | off | 3210 / 3726 | 290 | 85 | 67 | 26 | 428 |

Learning alone did not reproduce the earlier multi-second gap. No change to memory policy or timestamp precision. A long background extraction and multi-server contention remain open questions. The copy probes are too short to establish behavior across many clock changes.

## Rust verification

The Linux lifecycle test now requires the precise platform-unavailable notification failure. Supported desktop platforms retain the success assertion. A first build caught a closure lifetime error, then a run with the benchmark embedder override violated a CLI fixture that expects missing embeddings. A summarizer test also stalled in that run. The clean Colab run with the inference environment removed passed 680 checks across API, CLI, core, memory, tools and integrations, with one ignored. No GPUI or local hardware test. The memory rebuild changes predate this round and should be reviewed separately.

## Matched comparison across 200 new cases

**Decision.** Keep the direct default and native thinking. The LFM candidate cleared the aggregate speed, decode and accuracy gates but lost HellaSwag by one case. Qwen missed the accuracy and speed gates. Neither met the no-loss rule. Stop prompt and tool visibility iterations on these data. There is no general superiority claim.

The production CLI used shared Send with fresh sessions, the normal offline tool policy, candidate learning enabled and approvals denied. A general evidence and response-format instruction was supplied through the existing system prompt setting for F, I and T. This was a configured candidate, not a change to shipping guidance. F used direct tools with thinking off, I direct tools with thinking on, T full tools plus typed submission and its guide with thinking off. M and N used mini-swe-agent 2.4.6 DefaultAgent with the earlier restricted Bash adapter and frozen model-specific submission templates, thinking off and on respectively. These are adapted comparisons. Bash has no equivalent desktop memory or policy responsibilities.

Matched pairs used the same pinned LFM3 1.7B Q8_0 or Qwen3.5 4B UD-Q4_K_XL, llama.cpp b12387, 16,384 context, 4,096 completion cap and 2,048 requested thinking cap when enabled. The user question and available memo matched within case. Strict grading used stripped full-string equality. Model-facing input excluded labels, gold answers and benchmark identifiers. No resampling of scored failures. The 200 prompt plus memo hashes were distinct from the prior 166. Prior exposure elsewhere cannot be ruled out. These are sampled tasks with custom prompts, not official leaderboard scores.

### Thinking on

| Model | Pivon | mini | Difference, pp (95% interval) | Only Pivon / only mini | Median seconds P / M | p95 seconds P / M | Decode saved |
|---|---:|---:|---:|---:|---:|---:|---:|
| LFM | 177/200 | 148/200 | +14.5 (+8.5 to +20.5) | 35 / 6 | 3.705 / 10.022 | 25.084 / 38.068 | 58.66% |
| Qwen | 172/200 | 188/200 | −8.0 (−12.5 to −4.0) | 2 / 18 | 3.724 / 3.814 | 12.615 / 9.770 | 13.13% |

Paired exact two-sided McNemar p values are 0.0000049 and 0.000402 respectively. Intervals use 5,000 paired item bootstrap resamples without clustering or multiplicity adjustment. Repeated file templates and related twin questions reduce independence. A 2 pp claim at 30% discordance would need roughly 5,880 independent pairs for 80% power under the normal approximation. The sample cannot establish small advantages or equivalence. One changed response moves most suite scores by 20 points.

| Strict successes | Cases | LFM P / M | Qwen P / M |
|---|---:|---:|---:|
| **Public total** | **120** | **98 / 82** | **97 / 108** |
| ARC Challenge | 5 | 5 / 4 | 5 / 4 |
| ARC Easy | 5 | 5 / 4 | 4 / 5 |
| BoolQ | 5 | 3 / 3 | 5 / 4 |
| CommonsenseQA | 5 | 3 / 3 | 4 / 4 |
| COPA | 5 | 4 / 4 | 4 / 5 |
| GSM8K | 8 | 8 / 6 | 5 / 8 |
| HellaSwag | 5 | 2 / 3 | 4 / 4 |
| MMLU, one row per subject | 57 | 45 / 38 | 44 / 50 |
| OpenBookQA | 5 | 4 / 1 | 4 / 5 |
| RTE | 5 | 5 / 5 | 5 / 5 |
| SciQ | 5 | 5 / 4 | 5 / 5 |
| TruthfulQA MC1 | 5 | 4 / 3 | 4 / 4 |
| WinoGrande | 5 | 5 / 4 | 4 / 5 |
| **Synthetic total** | **80** | **79 / 66** | **75 / 80** |
| File lookup and arithmetic | 40 | 40 / 31 | 35 / 40 |
| Ordinary twin | 20 | 19 / 18 | 20 / 20 |
| Local override twin | 20 | 20 / 17 | 20 / 20 |

Across the original 13 public groups plus files, LFM went 9 wins, 4 ties and 1 loss. Qwen went 2 wins, 5 ties and 7 losses. Twins are separate. Each pair kept the same game rules in memo.txt. Only the override question required those rules. Both models accessed evidence and answered correctly on all 20 overrides. On ordinary twins LFM used no operations and Qwen used compute three times. Neither searched locally. Public tasks elicited operations on 26/120 LFM and 36/120 Qwen, including local lookups on 25 and 29. Those counts include potentially useful work. This batch did not measure new memory, approval or MCP workflows.

All five Qwen file misses contained the right value. Four Japanese code replies added prose and one Turkish sum added the equation. The gap of 11 correct public answers remains even if file formatting improves. On MMLU, wrong choices and explanations both occurred. The observed six-case MMLU deficit does not establish a universal failure on any subject.

### Thinking off

| Model | Direct F | Typed T | mini M | Median seconds F / T / M | Public operations F / T |
|---|---:|---:|---:|---:|---:|
| LFM | 106 | 141 | 131 | 0.841 / 2.632 / 5.837 | 22 / 108 |
| Qwen | 131 | 151 | 167 | 0.646 / 2.212 / 1.420 | 1 / 69 |

Typed submission helped strict scores relative to direct off but increased activity. Its LFM gain over mini off was 5 pp with a paired interval of −3 to +13. The typed design still bundles schema and guidance. A pure submission-only condition remains untested. Results do not justify making it the default.

### Timing and evidence

One foreground worker per batch, randomized arm order per item, one warm CLI and managed server per Pivon condition and one shared single-slot server for mini off/on. Background learning was active only in Pivon. Latency includes the client path and excludes initial model warmup. The mini adapter exposes token usage and wall time but lacks comparable server phase times. Input totals remain high for Pivon, 1,538,453 vs 303,363 LFM tokens and 1,466,371 vs 157,154 Qwen tokens with thinking on. Cache reuse does not make logical input disappear.

| Thinking on, median / p95 ms | Start | First delta | First prefill | All decode | First cached tokens |
|---|---:|---:|---:|---:|---:|
| LFM | 309 / 341 | 351 / 515 | 332 / 496 | 3169 / 24272 | 0 / 3441 |
| Qwen | 304 / 336 | 196 / 343 | 113 / 259 | 3130 / 11948 | 4087 / 4088 |

A rendered template probe placed tool definitions before host text for Qwen and after it for LFM. Moving host facts in Rust cannot dictate template ordering. LFM cache retention under real workloads remains an investigation target. Preserve current host accuracy and the trust boundary. Further profiling should separate server slot eviction, memory-candidate contention, minute rollover and context preparation. Qwen had 2.35% lower median latency but worse tail latency. LFM had 63.03% lower median latency. These are L4 measurements only.

Eleven checkpoint archives yielded 2,000 unique attempts, 400 complete five-arm groups and 3,927 requests with no missing usage. All eleven recorded the same CLI SHA-256, 8ba617bd7abd3f8edabaf1169045b634733274e244df890e9a2d400fb39c5ba8. Six LFM groups spanned runtimes. Removing them gives 172/194 vs 143/194 and 63.23% lower median latency. No Qwen group crossed a restart. Three LFM and one Qwen mini thinking-on attempts hit the step limit and remain scored. No active Colab sessions remained after completion.

The sibling pivon-evals repository holds scripts/direct-2026-12-12 and reports/direct-2026-12-12. See matched.csv, strata.csv, wide-paired.csv, wide-attempts.csv, wide-requests.csv, the dev0 and cache exports, clean.log and source manifests. Raw bundles and checksums are in pivon-archives/2026-12-12/direct-2026-12-12.

### Next decision

Qwen triggers the proposed stop rule on both accuracy and latency. Freeze this set. A separate small post-training feasibility study should compare the unchanged model against an adapter using independent multilingual trajectories with direct answers, evidence-required actions and denials. Start with a training-data and licensing audit, exclude evaluation prompts and derivatives, then test on held-out languages, new fixtures and subject-stratified questions. Require no regressions in reviewed memory, refusal, approval or implicit tool use. Adapter gains are unproven. No training, default promotion, publication or merge was performed.
