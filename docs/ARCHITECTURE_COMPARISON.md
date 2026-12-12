# Pivon and mini-swe-agent on small models

12 December 2026 · Colab · follow-up to [the submission audit](PROMPT_INTEGRATION.md)

## Question and decision rule

Does a model need one tool to get the submission benefit of [mini-swe-agent 2.4.6](https://github.com/SWE-agent/mini-swe-agent/tree/v2.4.6)? The practical target was a 2–3 percentage point gain in exact accuracy with evidence of a positive difference, at least 30% lower median wall time, at least 50% fewer total decoded tokens and no loss on file tasks. Failures count. The unit is a paired question. The target concerns this particular three-suite mixture.

## Held-out result

**The experimental Pivon variant met the combined target on LFM3 1.7B for this mixture. Qwen3.5 4B missed the target.** Keep native tools and investigate a typed final answer. A general public claim that Pivon is faster and more accurate would exceed the evidence. The integrated product was a development control only.

| Model and agent | GSM8K /60 | MMLU /60 | Files /60 | Total /180 | Accuracy | Median time | Decoded | Input incl. cache |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| LFM K | 55 | 23 | 57 | 135 | 75.0% | 3.235 s | 56,868 | 1,816,576 |
| LFM mini J | 33 | 40 | 30 | 103 | 57.2% | 8.079 s | 142,444 | 355,311 |
| Qwen K | 53 | 52 | 53 | 158 | 87.8% | 6.783 s | 23,632 | 1,403,301 |
| Qwen mini E | 47 | 47 | 56 | 150 | 83.3% | 3.821 s | 23,323 | 178,039 |

| K relative to adapted mini | Accuracy difference | Paired bootstrap 95% interval | K-only / mini-only correct | Exact paired p | Median time | Decoded |
|---|---:|---:|---:|---:|---:|---:|
| LFM | +17.78 pp | +8.89 to +27.22 pp | 54 / 22 | 0.000313 | 59.96% lower | 60.08% fewer |
| Qwen | +4.44 pp | −2.22 to +11.11 pp | 23 / 15 | 0.256 | 77.52% higher | 1.32% more |

**LFM has a serious general-knowledge regression.** K won 22 math questions that mini missed and lost none. It also gained 27 file answers, including 16 more correct additions. But it lost 17 net MMLU answers. All 28 invalid K submissions and all 23 denied approvals occurred on MMLU. On 39 questions with a local knowledge search, K answered 7 correctly and tried a file read on 34. On the 21 without a native operation it answered 16 correctly. This association may reflect harder questions. It does not establish causality. Mini hit its limit 37 times and had two repeated format errors across the mixture. Neither frozen control returned a literal ANSWER placeholder.

**Qwen improved on math, with a file lookup and latency cost.** It got 24/30 code lookups and 29/30 additions against mini’s 28 and 28. All six invalid K submissions were on file tasks. Mini reached its limit six times overall. K made fewer requests (324 versus 336), yet consumed 259,533 uncached input tokens against 44,958 using the reported cache counts. On MMLU alone it decoded 49.49% more tokens. The smaller number of calls did not translate into lower latency.

**Restart sensitivity.** Qwen confirmation finished on one L4. LFM confirmation used three L4 sessions after two releases. The first checkpoint held 49 pairs, the second added 109 pairs and one K response, and the last added 21 pairs and the missing mini response. Both agents missed the split question. Excluding that pair as a sensitivity check leaves 135 vs 103 correct on 179 questions, median times of 3.176 vs 8.123 seconds and 55,858 vs 141,846 decoded tokens. Fresh warm-ups reset caches and the final shard had less contention. All 180 pairs remain in the primary result.

## What changed

The integrated control A calls the shared Rust Send API in a fresh session with a real project directory, managed inference, MiniLM, usage journaling and memory learning enabled. Approvals are denied. All variants run through the same driver. Experimental variants patch a disposable copy of the turn loop. A typed terminal action accepts one nonempty answer string. Invalid submissions get format feedback with a limit of three successive failures. The experimental return bypasses part of final response handling. It needs full streaming, persistence, safety and cancellation checks before adoption. This internal function differs from the user-facing Answer Now button.

The comparison uses the upstream DefaultAgent, LiteLLM model and local environment with a custom task template, eight steps and a restricted Bash command set. The environment permits simple output, directory listing and reading the fixture. Mini submits by printing its completion marker on the first line and the answer below it. E gives a literal placeholder to replace. J explains both lines without the placeholder. Both receive exactly the same question text and fixture as Pivon. The tools and agent limits differ. This measures the two adapted systems on these tasks, with no claim about SWE-bench or unrestricted shell use.

## Development evidence

Each A100 cell below has only six questions repeated across three workers. The original mini template led LFM to return text containing ANSWER in 10/18 attempts with thinking off and 9/18 with thinking on. This prompted a stronger control. All later stages used thinking off for both agents.

| Model and thinking setting | A integrated | B native + submit | C one act | D act with submit | E mini |
|---|---:|---:|---:|---:|---:|
| Qwen off | 3 | 13 | 7 | 9 | 15 |
| Qwen on | 11 | 16 | 15 | 12 | 15 |
| LFM off | 12 | 15 | 10 | 8 | 4 |
| LFM on | 15 | 15 | 15 | 6 | 6 |

After the A100 session ended, 43 incomplete follow-up attempts were archived separately from selection. A fresh L4 screen used 12 questions once per arm. F took raw terminal input, G encoded a command in a single string, H combined a dispatcher with a separate typed answer. These three also shortened the system message. Their results cannot isolate the effect of tool count. G reached no valid submission on 11/12 Qwen and 12/12 LFM attempts. The earlier generator supplied the four Qwen file fixtures in this screen. All arms saw identical files, and those IDs carry a legacy seed suffix in the exports. Fresh fixtures were restored before LFM and all subsequent stages.

| Model | A | B | F | G | H | E | J |
|---|---:|---:|---:|---:|---:|---:|---:|
| Qwen | 8 | 10 | 6 | 0 | 7 | 10 | 6 |
| LFM | 7 | 8 | 8 | 0 | 5 | 2 | 8 |

On 18 additional questions, K added concise instructions to B and L also shortened schema descriptions. Ranking used correct answers, then file passes, then fewer decoded tokens. Mini E advanced on Qwen after the 12-question screen. Both mini prompts ran again on LFM. K won on both models. The choice was recorded before opening the holdout.

| Model | A | B | K | L | E | J | Selected pair |
|---|---:|---:|---:|---:|---:|---:|---|
| Qwen | 11 | 18 | 18 | 18 | 17 | — | K vs E |
| LFM | 14 | 16 | 17 | 15 | 4 | 12 | K vs J |

On the six Qwen development math questions, A scored 0, B, K and L each scored 6, and E scored 5. K still used a median of 4,218.5 input tokens on the first call across all 18 tasks, against 392.5 for E. Its median time was 5.06 seconds against 4.20. This motivated a separate development experiment with shorter schemas.

## Protocol and limitations

- Fixed shuffle 1212 on rows 200–299 from GSM8K main test and MMLU all test, with shuffled choice order. Generated memo tasks cover code lookup and addition in English, German, French, Turkish and Japanese. The file generator uses sequential positions. The 60 held-out files include six of each language and operation combination. These are repeated templates. MMLU is a slice without subject balancing.
- Positions 40–99 were reserved for one confirmation per model, 60 cases per suite. Workers randomized arm order within each question. The agent sees the task and can inspect the file. It receives no gold, suite name, evaluator feedback or task ID. Exact string equality after trimming outer whitespace is the only grade. No last-line recovery or partial credit. A shared task across models counts once per model.
- Qwen3.5 4B UD-Q4_K_XL and LFM3 1.7B Q8_0 ran on llama.cpp b12387 CUDA with 16,384 tokens per slot and 4,096 per completion. Both use model defaults for sampling. The L4 ran three workers, with one Pivon server per worker and one three-slot mini server. Each side received an unscored warm-up. Latency includes contention, caching and retry effects. Input totals include cached prompt tokens. Timings cannot establish isolated desktop speed.
- Paired accuracy intervals use 3,000 bootstrap samples by question. Exact two-sided paired tests use discordant counts. Intervals describe variation across these questions and omit sampling variation across repeated generations. File templates and model reuse further limit generalization. A two-point gain is only about four questions at this sample size.

## Follow-up experiments and next decision

These two exploratory screens each used 36 previously unused questions. O removes native tool descriptions while retaining field types and validation. P also replaces K’s instruction with a direct request to submit when ready. R uses that direct request with full descriptions. The first screen at positions 16–27 gave Qwen K/O/P scores of 35/34/33 against mini’s 30. P took 3.19 s at the median against mini’s 3.88 s. LFM K/O/P scored 27/27/28 against mini’s 20. The final screen at positions 28–39 added R to separate the instruction from the schema change. The final LFM screen resumed on a fresh L4 after 82 of 180 responses. Its latency estimates warrant extra caution.

| Final development arm | Qwen correct /36 | Qwen median | Qwen decoded | LFM correct /36 | LFM median | LFM decoded |
|---|---:|---:|---:|---:|---:|---:|
| Mini E or J | 26 | 4.83 s | 6,484 | 24 | 10.57 s | 37,163 |
| K full, concise | 33 | 5.74 s | 4,815 | 26 | 5.56 s | 12,325 |
| O stripped, concise | 32 | 6.11 s | 9,676 | 23 | 4.86 s | 16,363 |
| P stripped, direct | 26 | 3.58 s | 2,890 | 24 | 6.10 s | 11,513 |
| R full, direct | 29 | 4.68 s | 2,761 | 29 | 4.41 s | 8,485 |

Removing descriptions reduced Qwen median first-request tokens from 4,227 to 2,196 for K versus O. O nevertheless took longer and decoded twice as much. The direct instruction with full schemas improved LFM MMLU from 2/12 to 7/12, with invalid submissions down from seven to three. Mini got 9/12. On Qwen the same instruction cost four answers overall. These small screens guide the next experiment and leave the primary results unchanged.

1. Retain native tool schemas and prototype typed submission through the full product finalization path. Keep the user’s Answer Now control independent. Test interrupted streaming, denial handling, secret protection and persistence before shipping.
2. Run a fresh paired test of K versus R and mini on new data. Include self-contained questions in multiple languages alongside tasks that require files and prior conversation. Measure unnecessary reads, invalid submissions and approval requests. Treat a general-knowledge regression as a release blocker. Avoid benchmark detection and language-specific routing.
3. For Qwen, profile prefill and cache reuse with identical server layouts. Check code lookup errors separately from addition. Keep all current confirmation questions out of future selection and confirmation. The comparison measures fresh sessions and says nothing about long-term memory quality.

## Evidence

All model runs were on Colab. Local work covered offline analysis and archiving. The audit found 2,137 recorded attempts including the 43 abandoned screen rows, 5,125 model requests and zero incomplete request metrics. Both models used the same 180 held-out IDs with matched workers, task hashes, fixture hashes and grades. Every correct held-out file answer included a file read. The resumed batches preserve the original arm order and skip saved attempts. Only source, evaluation code and synthetic fixtures were sent to replacement runtimes. Raw checkpoints stayed local.

The sibling pivon-evals repository contains reports/architecture-2026-12-12 with attempts.csv, requests.csv, diagnostics.csv, costs.csv, paired.csv, summary.csv, audit.log and checksums.txt. The corresponding scripts/architecture-2026-12-12 directory holds the plan, drivers, patches, restart offsets and exporters. The private merged archive has SHA-256 `6fdc0034079a2151c064e7ffc3a1a2fdb566ec2fc688288b6cba73a5165affb5`.

## Follow-up on invalid submissions

The [Pi-inspired comparison and MMLU investigation](PI_HARNESS_INVESTIGATION.md) reproduced a conflict between the experimental mandatory answer action and Pivon’s forced text turns. It preserves the original scores and separates the protocol fix from changes to the active tool set.
