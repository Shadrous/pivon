# Why the LFM and Qwen comparisons diverged

Follow-up to [Direct tools, output contracts and cache reuse](DIRECT_TOOL_DIAGNOSIS.md). Local baseline branches are named `codex/direct-thinking-baseline`. The product snapshot is 1209e98 and the evaluation snapshot is 2db650a. The latter includes the exact prompt override, software versions and schedules. The winning instruction lives in the evaluator's normal system prompt configuration. A stock install does not automatically select it.

## The missing denominator

I reviewed final outputs, commands, statuses and request counts from all 400 matched thinking-on cases. Strict scores below remain unchanged. A submission marker followed by nothing counts as empty even if the agent status says Submitted.

| Thinking on | Pivon | Adapted mini | Empty mini results | Pivon right on empty | Both compared on nonempty mini |
|---|---:|---:|---:|---:|---:|
| LFM3 | 177 | 148 | 36 | 29 | 148 vs 148 on 164 |
| Qwen3.5 | 172 | 188 | 2 | 1 | 171 vs 188 on 198 |

The 45-case swing in relative advantage is mostly on the comparator side. Pivon drops 5 correct moving from LFM to Qwen. Mini gains 40. Empty results account for 28 of those 45 cases of relative swing when partitioned by each model’s own empty subset. Conditioning on a model outcome is a diagnostic only. Do not discard empty submissions or replace the primary scores.

On LFM, 33 empty submissions ended normally and three ran out of steps. The restricted environment accepts a narrow grammar for echo, ls and cat. In **21 of the 36** empties an earlier rejected shell wrapper contained a simple two-echo command with the expected answer. A later standalone marker could end the task empty. A static check inspected the recorded command strings without executing anything. Crediting those 21 alone would bring mini to 169/200, but a live retry could follow a different trajectory. This is a sensitivity calculation. The actual net lead is valuable evidence of robustness to the chosen protocol. It cannot support advertising a reasoning advantage or an advantage over unrestricted mini.

The evaluator also used different frozen submission wording for LFM and Qwen. Keep the LFM configuration pinned. A fair follow-up should compare both frozen templates on both models, run an isolated real shell or parse only the explicitly allowed literal operations behind a wrapper, and count wrapper rejections and marker-only submissions. Keep all original misses.

## Every Qwen disagreement

18 unique losses and two unique wins produced the 16-case deficit. Manual inspection found ten extra-text misses with the intended answer clearly identified. No fuzzy scoring was added.

| Group | Correct value with extra text | Wrong value or choice |
|---|---|---|
| Files | Four Japanese code lookups and one Turkish sum | None |
| GSM8K | 432 and 417 end in the correct number | 450 reports 3 instead of 4 |
| MMLU | Astronomy and college mathematics explain the correct option | Abstract algebra, high school world history, global facts and sociology |
| Other | ARC Easy 417 includes the option text | COPA 59, OpenBookQA 417 and WinoGrande 432 |

The two wins were ARC Challenge 417 and BoolQ 432. Nine of 18 losses had no executed operation, five used the required file read, and four involved other tools. Both wins involved knowledge search. Mini took one request on all 13 public cases it alone solved. This rules out an explanation based entirely on extra retries or failed file retrieval. Tool definitions can still influence a model that calls no tool.

A one-sided diagnostic credit for the ten clear extra-text misses would take Pivon to 182/200, still six behind. This is not a revised grade. Strict scoring rewards the clean submission channel. The eight remaining wrong answers are a separate problem. The earlier recommendation to start training was premature given the comparator artifact.

## What the model documentation explains

* [LiquidAI LFM3-1.7B](https://huggingface.co/LiquidAI/LFM3-1.7B) is text-only. Its 24 blocks combine 13 short gated convolutions, five local attention layers and six global layers. Liquid describes agentic mid-training, supervised fine-tuning, reinforcement learning with a length cost, distillation from six specialists and a final stage in real agent environments. Its card warns that disabling reasoning can be inconsistent. This makes agent familiarity plausible. It does not identify the cause of a particular shell command.
* [Qwen3.5-4B](https://huggingface.co/Qwen/Qwen3.5-4B) is a post-trained multimodal model. Its text stack has eight repeats of three gated DeltaNet layers and one gated attention layer, each with a feed-forward block. Thinking is enabled by default. The card distinguishes sampling for general and precise reasoning. Our comparison used native server defaults with identical settings within each model pair. The experiment did not control training, model size, tokenizer, quantization or template across models. LFM used Q8_0, Qwen UD-Q4_K_XL. No paired higher-precision result isolates quantization damage.
* [PrismML’s card](https://huggingface.co/prism-ml/Ternary-Bonsai-2.5-27B-GGUF) identifies Qwen3.8-27B as the parent. The 64 language blocks mix linear and full attention, with SwiGLU, rotary positions and RMS normalization. A separate vision tower is unused here. The values are ternary, with one half-precision scale per 128 weights and paired Hadamard rotations. The compact PTQ1_0 representation averages 1.76 bits per weight. Stock Q2_0 repacks the same ternary model. It requires the matching rotation support, available in stock llama.cpp from b11556. The card recommends disabling the default min-p floor, allows medium or xhigh effort and warns about short decode limits.
* The [Bonsai 2.5 paper](https://github.com/PrismML-Eng/Bonsai-demo/blob/main/bonsai-2-5-27b-whitepaper.pdf), [Bonsai 2 paper](https://github.com/PrismML-Eng/Bonsai-demo/blob/main/bonsai-2-27b-whitepaper.pdf) and [release announcement](https://prismml.com/news/bonsai-2-5-27b) describe improved agent performance with unchanged format. I found no disclosed recipe establishing a one-bit quantization followed by a recovery training stage. The vendor reports better coding and multi-turn execution. A single released checkpoint cannot establish the effect or order of training stages.

## Product scoring decision

We used a valid format test for an overly broad claim. Industry practice depends on the task. [EleutherAI’s GSM8K implementation](https://github.com/EleutherAI/lm-evaluation-harness/blob/main/lm_eval/tasks/gsm8k/gsm8k.yaml) exposes separate strict and flexible extraction filters. [OpenAI’s MMLU implementation](https://github.com/openai/simple-evals/blob/main/mmlu_eval.py) extracts and normalizes an answer before scoring. [SWE-bench Verified](https://openai.com/index/introducing-swe-bench-verified/) applies the patch and runs tests. Our custom prompts and samples remain internal comparisons.

I applied a single post-hoc parser to all 2,000 saved final answers. It cannot see the expected answer. It accepts a unique letter indicated as an option, a standalone final number, an explicit result after a simple addition, or a unique five-digit code for our generated code-lookup task. It does not evaluate unevaluated expressions, use discarded commands as answers or credit empty results. It may miss unconventional phrasing or accept a misleading explanation. This is a sensitivity check informed by these misses. Freeze the rules before collecting new data.

| Thinking on | Strict | Extracted | Empty |
|---|---:|---:|---:|
| Pivon LFM | 177 | 177 | 0 |
| mini LFM | 148 | 148 | 36 |
| Pivon Qwen | 172 | 182 | 0 |
| mini Qwen | 188 | 188 | 2 |

Qwen has the highest extracted score of the Pivon configurations. LFM has the highest strict score and handles the sampled file requests particularly well. The five-answer difference between them in either direction does not warrant automatic model routing.

For release decisions keep the full direct tool set and native thinking. Keep Answer now optional. Make approval, confinement and deletion failures release blockers. For file and memory tasks require evidence of the correct source and check outcomes independently of prose. For questions measure answer correctness, then format adherence separately. Count empty submissions, tool denials, timeouts and unsupported commands by cause. Keep all attempts in the primary denominator. Report median and p95 time to completion. Avoid claiming superiority over mini, launching a training project or changing the default model based on this sample.

## Bonsai 2.5 product check

After the original Qwen disagreement audit, I started the requested larger-model exception on a Colab A100 40 GB while the Qwen repeatability check continued on a separate L4. H100 allocation was rejected. The 7,673,194,848-byte catalog Q2_0 passed the pinned SHA-256 check. Both sides ran b12387 with thinking enabled, 16K context, 2,048 requested thinking tokens and 4,096 maximum output. This is the product configuration, with no speculative decoding or special vendor sampling override. It tests practical compatibility, not peak vendor performance. All model downloads and inference stayed on Colab.

The eight cases were the two lowest prompt hashes in each of MMLU, GSM8K and file tasks, plus the first English twin pair. All prompts and memo hashes matched the earlier cases. Pivon scored 7/8 strict and adapted mini 8/8. Both scored 8/8 under the same extraction rule. Pivon returned the Japanese lookup code 50346 in a full sentence. Both read all three required sources. The pilot comprised 25 foreground requests with complete usage. Median times were 3.289 and 5.324 seconds, with 1,495 and 3,409 total decoded tokens respectively. Do not compare these A100 timings with the L4 figures or promote a 27B default from eight trials.

## Qwen repeatability check completed 13 December

The L4 replay selected all 20 original disagreements, all eight math items and ten shared public successes in prompt-hash order, giving 35 unique cases. The CLI now accepts an optional boolean `answer_only` to call the desktop Answer now path. Normal sends are unchanged. Each arm used the original matched thinking settings. Answer now skipped files. Two identical binary hashes covered 127 attempts before a runtime release and eight after, giving 135 attempts and 217 foreground requests with complete usage. Colab checks across CLI, core, tools and integrations passed 473 with one ignored. No Mac tests.

| Arm | Public strict /30 | GSM8K subset /8 | Files strict /5 | Public median |
|---|---:|---:|---:|---:|
| Direct with extra guidance | 25 | 6 | 1 | 5.375 s |
| Stock prompt direct | 26 | 8 | 1 | 6.404 s |
| Answer now with guidance | 27 | 8 | excluded | 16.505 s |
| Adapted mini | 26 | 8 | 5 | 6.188 s |

After extraction the stock prompt and mini both scored 31/35. This selected replay cannot supersede the original comparison. Repeating the **unchanged** direct candidate reversed 10 of 18 losses and surrendered one earlier win. Mini reversed both earlier losses and lost four earlier successes. Sampling was not seed-locked. The four Japanese format misses persisted with either direct prompt. Answer now changed the system message and available tools together, so it does not isolate schema tokens. It used 33,992 decoded tokens for 30 requests. Automatic routing to it would be a poor latency bet.

**Release recommendation.** Keep the existing direct defaults and native thinking. Do not roll the extra evaluation prompt into the app. Fix the repeated file-response formatting issue with a language-independent final-output contract and test on fresh multilingual files before promotion. Do not strip prose automatically from normal conversation. Preserve file provenance outside the answer string. Prioritize validating real workflows over another broad benchmark.

The sibling pivon-evals reports and scripts are under qwen-bonsai-2026-12-12, with raw checkpoints under pivon-archives/2026-12-12 of the same name. The Desktop review pack has a separate Follow-up folder. The earlier snapshot is unchanged.

### Audit note

The two archived replay bundles, `diagnose/records-first.tgz` (127 rows) and `diagnose/records.tgz` (8 rows), independently record the same CLI SHA-256 in binary.log, `ac4997592938dda2918ef868789544717b90bcea758a437ccfcd11e775d7c485`. This is the control in the [later file comparison](FILE_RESPONSE_FORMAT.md). Its archived source lacks the file reminder. The 10 reversals mean previously failed Pivon answers became strict passes. They do not mean ten new head-to-head wins. Both agents can succeed on a repeat.

The original 28-case empty-submission decomposition is descriptive. Only 21 empty submissions have a documented wrapped correct command. The three-way interaction of sampling, submission instructions and the restricted shell was not isolated. In particular, omitting sampling overrides does not equalize models. One GGUF can supply defaults while another falls back to the serving engine. The runs did not log all effective values or lock seeds. Future causal comparisons should record the resolved settings and cross the submission templates.
