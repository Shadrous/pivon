# Evidence ledger

These are internal evaluations. Keep each result with its report link, revision, scope, sample size, and limitation. Earlier studies use different builds and cannot be combined into an overall reliability percentage. The [comparison index](../COMPARISONS.md) gives the supersession chain for all ten docs-root reports; this ledger carries only the claims a supporter may repeat, with their qualifications attached.

## What a supporter can verify

| Observation | Test / report (revision) | Scope and sample | Limitation |
|---|---|---|---|
| Both models completed six held-out desktop chores each. | [Agent comparison](../AGENT_COMPARISON.md), 2026-12-12, Pivon 55c02c1, pivon-evals bbd74cc | LFM3 1.7B and Qwen3.5 4B on disposable Linux profiles; the separate original ten chores scored 7/10 and 9/10 (unmapped in the source summary) | Small, historical task sets. No current-build rerun or macOS GUI claim. |
| After restart both models passed six of six retrieval checks. | Same agent comparison, 2026-12-12 (55c02c1 / bbd74cc) | Cases included abstention and deletion; branch separation and deletion held before and after rebuilding | Strict source-grounded answers passed only 4/6 on LFM and 3/6 on Qwen, and some targets were still in context. Retrieval is not answer accuracy. |
| The optimized index found the target first on 60 of 60 exact-ID probes. | [Prompt and memory results](../PROMPT_AND_MEMORY_RESULTS.md), 2026-12-12 (pivon revision not recorded in the report) | Synthetic 50k-record branch, three rounds of 20 probes; the old implementation also found all 60 | A storage/exact-match check, not natural-language recall and not unlimited memory. |
| A 49,999-record full-text rebuild took 4.07-4.77 seconds in two optimized runs, vs 411 seconds for the single earlier control. | Same prompt-and-memory results, 2026-12-12 (revision not recorded in the report) | One control and two optimized runs on the Colab host; rebuild skipped redundant per-row deletes after clearing the index transactionally | Host load overlapped other work. No consumer-device speed promise. |

### LongMemEval retrieval — partial coverage, labelled

Source: [agent comparison](../AGENT_COMPARISON.md), 2026-12-12, Pivon 55c02c1, pivon-evals bbd74cc. Retrieval coverage is partial: only 790 of 1,000 retrieval measurements were saved, and the paired hybrid subset follows dataset order, so do not generalise beyond it.

- Lexical search (all 470 positive questions): at least one relevant session for 447, and all needed sessions for 359. These are retrieval-hit counts, not answer accuracy.
- Paired subset with both measurements (n=272 positive questions): hybrid found at least one required session on 264 vs 254 lexical, and all required sessions on 206 vs 193. Hybrid covered a different, partial subset; finish the missing rows before generalising.

## File-format evidence — development and fresh sets stay separate

Source: [file reply formatting](../FILE_RESPONSE_FORMAT.md), 2026-12-13, production CLI on Colab L4 with pinned llama.cpp b12387; pivon git revision is not recorded in that report (control/after CLI SHA-256 values are listed there). Rows were re-counted in the sibling pivon-evals file reports/format-2026-12-13/attempts.csv (112 attempts: 28 requests x 2 models x 2 arms; strict counts below match the report).

| Suite (strict-scored) | Qwen before to after | LFM before to after |
|---|---:|---:|
| Development/repeat: 5 former misses that informed the change (not held out) | 1/5 to 5/5 | 3/5 to 5/5 |
| Fresh: 20 new records per model/arm, same templates (code lookup and addition, five languages) | 17/20 to 20/20 | 20/20 to 20/20 |

Do not pool these into a headline 25/25: the fresh-only result is the held-out evidence, and the development five are regression cases. Two prose requests and one absent-row request per model were inspected separately and are not strict-scored in the CSV (strict blank), so they are in neither denominator. One separate explanation missed the requested sentence count, and sampling was not seed-locked. This targeted check does not establish general instruction-following, a speed advantage, or exact prose length.

## Agent comparison — denominators and the retraction stay visible

Source: [agent comparison](../AGENT_COMPARISON.md) (2026-12-12, 55c02c1/bbd74cc) as audited by [Qwen and Bonsai](../QWEN_AND_BONSAI.md) (product snapshot 1209e98, pivon-evals 2db650a). A production Pivon CLI configuration and a restricted mini-swe-agent 2.4.6 adapter each attempted 200 cases per model (120 public questions, 40 file tasks, 40 synthetic paired) with thinking enabled, on a Colab L4. Pivon used additional guidance through the ordinary system prompt setting. Typed-submission and progressive arms in the architecture, production-CLI, and direct-diagnosis reports were experimental patches/configurations, distinct from shipped code; progressive tools have since been removed.

| Model | Pivon strict (primary) | Adapted mini strict (primary) |
|---|---:|---:|
| LFM3 1.7B | 177/200 | 148/200 |
| Qwen3.5 4B | 172/200 | 188/200 |

Denominator audit (do not discard empties or replace the primary scores above): adapted mini returned 36 empty LFM answers (29 were cases Pivon answered correctly) and 2 empty Qwen answers. Conditioning on nonempty mini gives 148 vs 148 on the other 164 LFM cases — a diagnostic only. A one-sided diagnostic credit for ten clear extra-text Qwen misses would give Pivon/Qwen 182/200, still behind mini, and is not a revised grade. The second (extraction) scoring was developed after inspecting misses and remains diagnostic.

Selected replay asymmetry: the later Qwen replay used 35 unique cases (30 public, including an 8-item GSM8K subset, plus 5 files). Answer now excludes files, so its denominator is 30 public cases while the other arms are scored out of 35 (public plus files) — never compare those fractions directly. After extraction, stock-prompt Pivon and mini both scored 31/35 on that selected replay; the replay cannot supersede the original 200/model comparison, sampling was not seed-locked, and both agents reversed earlier outcomes on repeats.

The eight-case Bonsai pilot is a compatibility check only (Pivon 7/8 strict, adapted mini 8/8 strict, both 8/8 after the same extraction rule; n=8, A100 — timings are not comparable with the L4 figures). Avoid a head-to-head marketing headline. The most useful next evidence would be repeatable product tasks on independently operated consumer devices, reported per model, build, denominator, and scoring rule.
