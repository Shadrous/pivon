# File reply formatting

13 December 2026 • Production CLI • Colab L4

## Change

Four Japanese code lookups in the [earlier replay](QWEN_AND_BONSAI.md) returned a sentence around the right code even when the user asked for the code alone. The assistant now gets a short reminder to honor the requested format after a batch of verified file reads. For a value-only request the reminder asks for the value without surrounding markup or explanation, provided the value was found.

The runtime uses the tool type and verified outcome. It does not inspect the user's language or match wording. The reminder goes after the untrusted result in the next outgoing request. It is absent from stored history, mixed batches, failed reads, forced answers and typed submission. It does not truncate streamed answers, scrape numbers out of replies or change approval policy.

## Comparison design

Two production CLI builds from the same working tree with only the three core formatting files changed. The control hash matches the previous Qwen replay. The external driver starts a new session per input, uses the ordinary system prompt with all eligible tools, denies approvals and keeps memory learning enabled. Same B/F input and file hashes, randomized within-pair order, two workers, thinking enabled, 2,048 requested reasoning tokens and a 4,096 output ceiling. The two pinned GGUFs are Qwen3.5 4B UD-Q4_K_XL and LFM3 1.7B Q8_0 on llama.cpp b12387.

Strict grading compares trimmed answers against the expected value. Cases include the five former Qwen misses and twenty new synthetic records using the same English, German, French, Turkish and Japanese templates for code lookup and arithmetic. Two requests for explanations and one absent row are inspected separately. This is a targeted regression check. It cannot establish general instruction following, and it does not update the old agent benchmark scores.

## Results

| Model and build | Former misses /5 | Fresh /20 | Combined /25 | All 28 requests, median wall time |
|---|---:|---:|---:|---:|
| Qwen before | 1 | 17 | 18 | 6.003 s |
| Qwen after | 5 | 20 | 25 | 5.248 s |
| LFM before | 3 | 20 | 23 | 4.683 s |
| LFM after | 5 | 20 | 25 | 4.554 s |

The six Japanese lookup misses in the Qwen control added text to correct codes. The other miss returned several fields after using search instead of read_file. The changed run used read_file, so that difference cannot be attributed to the post-read reminder alone. LFM's two control misses were Japanese lookups. Both models retrieved every scored value in the changed run. The prior LFM comparison used extra system guidance, whereas this run used stock guidance.

All four conditions reported that the missing ID was absent. All eight prose responses contained the two requested source values. One changed Qwen reply used one sentence instead of two, and another speculated about a migration. The reminder improves value-only replies on these fixtures. It does not guarantee exact prose length or factual explanations. Sampling was not seed-locked. One pass per case and model does not establish a speed advantage.

## Verification

112 completed CLI attempts. The Colab run passed 682 checks across core, memory, API, tools, CLI and integrations with one ignored. The scoped formatting check found 61 existing differences in both source trees with identical proposed edits. GPUI, packaging and the historical agentic suites were outside this run.

The sibling evaluation repository holds `reports/format-2026-12-13` and `scripts/format-2026-12-13`. The private archive holds the two scoped source bundles, run records and checksums.

| Build | SHA-256 of CLI |
|---|---|
| Control | `ac4997592938dda2918ef868789544717b90bcea758a437ccfcd11e775d7c485` |
| File reminder | `f8c02a769cfc5b902314acd7b5ba4167029374e237f5d0beeed79242c95a40c1` |
