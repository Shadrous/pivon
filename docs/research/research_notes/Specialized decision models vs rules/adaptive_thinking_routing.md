# Adaptive thinking: per-prompt think/no-think and reasoning-budget decisions (focus: ≤4B local models)

Research date: 2026-11-20. Paper dates are from arXiv submission IDs or the pages themselves.

## 1. What published work decides reasoning on/off or budget, and with what router architecture and size?

### Takeaway
There are four families. (a) The model routes itself after RL training (Thinkless, AdaptThink): the first emitted token picks the mode, so there is no extra router. (b) External text classifiers (ModernBERT intent classifier in the vLLM Semantic Router; Arch-Router 1.5B, a generative Qwen2.5-1.5B fine-tune). (c) Linear probes on the model's own hidden state (Self-Route). (d) Vendor systems: GPT-5's trained router, and Claude's adaptive thinking, which is model-internal and steered by an `effort` setting. Qwen3's hybrid mode does not decide by itself. It switches on user flags and a budget, with thinking on by default.

### Cited Findings
**Self-routing (one model, trained to pick its mode)**
- Thinkless (NUS, May 2025, NeurIPS 2025) is RL training in which the model's first output token is `<short>` or `<think>`. It uses Decoupled GRPO, which splits the control-token loss from the response loss to avoid mode collapse. It cuts long-chain use by 50–90% on MATH-500, Minerva Algebra and GSM8K. — [arXiv 2505.13379](https://arxiv.org/abs/2505.13379)
- The Thinkless base model is DeepSeek-R1-Distill-Qwen-1.5B. Checkpoints are public (Vinnnf/Thinkless-1.5B-RL-DeepScaleR). — [arXiv HTML](https://arxiv.org/html/2505.13379v2); [HF model](https://huggingface.co/Vinnnf/Thinkless-1.5B-RL-DeepScaleR)
- AdaptThink (Tsinghua, May 2025, EMNLP 2025) is an RL algorithm with a constrained objective that favours NoThinking (the model emits an empty think block) as long as accuracy does not fall below the reference. Importance sampling keeps each batch half Thinking, half NoThinking. Base models: DeepSeek-R1-Distill-Qwen-1.5B and 7B. Code and models are at THU-KEG/AdaptThink. — [arXiv 2505.13417](https://arxiv.org/html/2505.13417v1); [ACL Anthology](https://aclanthology.org/2025.emnlp-main.184)
- A related trained approach is AdaThinking-E (Aug 2026), which uses entropy at the mode-switch token as an RL reward signal. — [arXiv 2608.26141](https://arxiv.org/html/2608.26141)

**Hybrid thinking models with manual control**
- Qwen3 (May 2025) puts thinking and non-thinking modes in one model. The user selects with `/think` and `/no_think`, and the model thinks by default. — [Qwen3 Technical Report](https://arxiv.org/abs/2505.09388)
- Qwen3's "Thinking Mode Fusion" produced an emergent ability to answer from incomplete thinking, which enables a budget cutoff. The report says this was not explicitly trained. Accuracy rises consistently and smoothly as the thinking budget grows. — [Qwen3 Technical Report](https://arxiv.org/html/2505.09388v1); [Qwen3 blog](https://qwenlm.github.io/blog/qwen3/)

**External routers**
- vLLM Semantic Router "When to Reason" (IBM Research and others, Oct 2025, NeurIPS 2025 workshop) fine-tunes ModernBERT for multi-task intent classification (category, PII, jailbreak). Inference runs in Rust through Hugging Face Candle on CPU or GPU. The router sends simple factual queries to non-reasoning mode and reasoning-heavy categories to CoT mode. — [arXiv 2510.08731](https://arxiv.org/pdf/2510.08731)
- Arch-Router (Katanemo, Jun 2025) fine-tunes Qwen2.5-1.5B to output a policy name from user-defined route descriptions. It reports 93.17% overall routing accuracy and is over 28× faster than its closest competitor, though commercial-model latencies were OpenRouter snapshots. Latency is low mainly because the output is just a short policy name. — [arXiv 2506.16655](https://arxiv.org/html/2506.16655v1); [VentureBeat](https://venturebeat.com/ai/new-1-5b-router-model-achieves-93-accuracy-without-costly-retraining); [HF](https://huggingface.co/katanemo/Arch-Router-1.5B)
- OptimalThinkingBench (Aug 2025) prompts Arch-Router to label each query simple or complex. Simple queries go to non-thinking mode and complex ones to thinking mode on Qwen3 models. — [arXiv 2508.13141](https://arxiv.org/html/2508.13141v1)
- RouteLLM (LMSYS, Jun 2024, ICLR 2025) routes between models, not modes, but the architectures carry over. It trains on Chatbot Arena human preference data and compares similarity-weighted ranking, matrix factorization (the recommended default), a BERT classifier and an LLM classifier. — [arXiv 2406.18665](https://arxiv.org/html/2406.18665v2); [GitHub](https://github.com/lm-sys/RouteLLM)
- "Think When Needed" (Jan 2026, SIGIR 2026) adds a lightweight plug-and-play router head that uses only pre-generation signals (task features plus model-aware difficulty signals) to choose Think or Non-Think per instance. Operating points can be picked from a validation Pareto frontier. — [arXiv 2601.18146](https://www.arxiv.org/abs/2601.18146)
- Surveys list router-based approaches that sample answers in both fast and slow modes and use pass rates to train a classifier. — [Survey arXiv 2507.09662](https://arxiv.org/html/2507.09662)

**Vendor systems**
- GPT-5 (2025) is a fast model (gpt-5-main) plus a reasoning model (gpt-5-thinking) behind a real-time router. The router weighs conversation type, complexity, tool needs and explicit intent ("think hard about this"). It is trained continuously on real signals: users switching models, preference rates and measured correctness. — [OpenAI, Introducing GPT-5](https://openai.com/index/introducing-gpt-5/); [GPT-5 System Card](https://arxiv.org/abs/2601.03267)
- In Claude's adaptive thinking, the model itself judges each request's complexity and decides whether to think and how much. `effort` (low/medium/high/xhigh/max) is soft guidance. There is no thinking token budget, and `max_tokens` is the hard cap. In tool loops, the first request after new user input usually carries most of the reasoning, and follow-ups that only process tool results can skip thinking. Thinking per request tends to fall as a conversation grows. — [Claude docs: Steering thinking](https://platform.claude.com/docs/en/build-with-claude/adaptive-thinking)
- The same docs say per-message prompt steering ("Please think hard…" / "Answer directly without deliberating.") is wording-sensitive and unreliable on some models. Some models kept thinking despite "answer directly" at medium effort and above. They also note that changing effort between requests can invalidate the prompt cache. — [Claude docs](https://platform.claude.com/docs/en/build-with-claude/adaptive-thinking)

### Inferences
- For a local Qwen3.5-4B, the cheapest options are an external router (rules or a small classifier) driving the existing thinking on/off and budget controls, or a hidden-state probe. Self-routing needs RL fine-tuning of the chat model itself, which is out of reach for an app that ships stock GGUF weights.
- A 1.5B generative router (Arch-Router class) next to a 4B chat model on 6 GB VRAM or a 16 GB Mac roughly doubles the model memory and adds a prefill-plus-decode step per message. An encoder classifier (ModernBERT-base, about 150M) on CPU fits much better. The parameter count comes from general knowledge, not a cited source here.
- The Claude docs note about cache invalidation matches Piertanova's design concern: changing the system prompt per request breaks prefix reuse, so a per-request thinking switch should change only request parameters (thinking budget or enable flag), not the system prompt.

### Gaps
- I did not confirm whether Qwen3.5 (as opposed to Qwen3) has any self-routing or "auto" thinking mode. No source checked.
- The ModernBERT variant and size in the vLLM Semantic Router paper were not stated in the extracted text.
- GPT-5's router architecture and size are not public.

## 2. How much labeled data, and how were labels produced?

### Takeaway
Labels almost always come from running the target model in both modes and checking correctness, from preference data, or from benchmark category labels. Data sizes range from about 10K items (Self-Route, vLLM router) to about 40K RL prompts plus about 100K SFT pairs (Thinkless), and 43K examples for Arch-Router.

### Cited Findings
- Thinkless warm-up: paired long and short answers per prompt. Long answers come from DeepSeek-R1-671B (open datasets) and short answers from Qwen2.5-Math-1.5B-Instruct. Warm-up sets compared: OpenR1 (about 97K), OpenThoughts-114K and OpenThoughts-1M. Going from 114K to 1M improved MATH-500 long-chain accuracy by only about 1%. RL used DeepScaleR (about 40K verifiable math problems), with reward from answer correctness. — [arXiv HTML 2505.13379v2](https://arxiv.org/html/2505.13379v2)
- AdaptThink: RL on DeepScaleR (about 40K math problems) with a correctness reward, math only. — [arXiv 2505.13417](https://arxiv.org/html/2505.13417v1)
- Self-Route: Gradient-10K, built by measuring each question's accuracy under the general (short-CoT) model across five difficulty levels. Label = whether the short-CoT model answers correctly within a token budget τ. The authors stress the "dense difficulty gradient": training on data without it caused a significant accuracy drop from wrong boundary detection. — [arXiv 2505.20664](https://arxiv.org/pdf/2505.20664)
- vLLM Semantic Router: MMLU-Pro (about 12K samples across about 14 domains) for category intent, plus about 50K Presidio PII examples and jailbreak datasets for its other heads. Reasoning on/off is assigned per category, not learned per query from correctness. — [arXiv 2510.08731](https://arxiv.org/pdf/2510.08731)
- Arch-Router: Qwen2.5-1.5B fine-tuned on a curated set of 43,000 examples. — [VentureBeat](https://venturebeat.com/ai/new-1-5b-router-model-achieves-93-accuracy-without-costly-retraining)
- RouteLLM: Chatbot Arena human preference labels, with optional augmentation from judge-labelled data. Augmentation halved the strong-model calls needed for 95% of GPT-4 quality on MT-Bench (26% → 14%). — [LMSYS blog](https://lmsys.org/blog/2024-07-01-routellm/)
- GPT-5's router is trained on live user signals (model switches, preference rates, measured correctness). — [OpenAI](https://openai.com/index/introducing-gpt-5/)

### Inferences
- For Piertanova, the realistic labelling recipe is Self-Route/survey style: run Qwen3.5-4B with thinking off and on over an eval set, and label "no-think suffices" where the no-think answer is correct. The existing `rust/evals/cases.toml` harness already has pass/fail checking. A few thousand labelled prompts per model is likely the minimum given the Self-Route ablation, but this is an inference, not a measured figure.
- Labels are model-specific: the "no-think suffices" boundary moves with model capability (Self-Route frames it as the model's capability boundary), so a router trained for Qwen3.5-4B would need relabelling for LFM3 1.7B.

### Gaps
- No paper found reports a learning curve for a think/no-think classifier (accuracy vs number of labels).

## 3. Results: token/latency savings vs accuracy drop, and out-of-distribution generalization

### Takeaway
Reported token savings are 30–65% at about 0–2 points of accuracy cost on in-domain math. Several RL methods even gain accuracy, because over-long thinking hurts small models. External routers fall well short of oracle routing (8–13 points on OptimalThinkingBench), and the smallest model (Qwen3-1.7B) gains least from routing. Out-of-distribution evidence is thin: mostly math-trained methods tested on MMLU.

### Cited Findings
- Thinkless (1.5B), Pass@1 / tokens / % thinking vs always-think DeepSeek-R1-1.5B:
  - GSM8K: 0.8418 / 624 / 13.3%, vs 0.8347 / 1919 / 100%
  - MATH-500: 0.8184 / 2555 / 51.6%, vs 0.8608 / 5675 / 100%
  - Minerva Algebra: 0.9459 / 1144 / 25.9%, vs 0.9577 / 3029
  - AIME24: 0.2733 / 7099 / 100%, vs 0.2800 / 18063
  - Total tokens fall by about 55–67%, but MATH-500 loses about 4 points.
  - A separate Qwen2.5-7B router baseline used fewer tokens on some tasks but lost accuracy on AIME (0.1667) and MATH-500.
  - No latency measured.
  - Validated on math only.
  — [arXiv HTML 2505.13379v2](https://arxiv.org/html/2505.13379v2)
- AdaptThink, accuracy and length change vs the original thinking model:
  - 1.5B GSM8K: 79.0 → 83.1, length −50.9%, 86.9% NoThinking
  - 1.5B MATH500: 80.6 → 82.0, length −63.5%, 76.8% NoThinking
  - 1.5B AIME24: 29.4 → 31.0, length −44.7%, 40.4% NoThinking
  - Averages: 1.5B +2.4 points / −53.0% length; 7B +2.3 points / −40.1%
  - OOD MMLU: 1.5B 35.7 → 42.2 with −38.8% length; 7B 63.4 → 63.6 with −31.9% length (about 16% NoThinking in both)
  - The motivating observation: on MATH500 Levels 1–3, NoThinking matched Thinking, and slightly beat it at Level 1, with much shorter output.
  — [arXiv 2505.13417](https://arxiv.org/html/2505.13417v1)
- Self-Route (Qwen2.5-7B/32B, Qwen3-8B think vs no_think): token use −30% to −55% vs the reasoning models, with under 2% accuracy loss (under 1% average on Qwen2.5-7B/32B). On Qwen3-8B hybrid, tokens fell about 31–54% depending on dataset. — [arXiv 2505.20664](https://arxiv.org/pdf/2505.20664)
- vLLM Semantic Router on MMLU-Pro: +10.24 accuracy points (58.57% vs 48.33%, p < 0.01), latency −47.1% and tokens −48.5% vs "direct vLLM inference". Gains exceed 20 points in business and economics, with smaller gains in engineering and CS. The extracted text does not make clear which direct mode was the baseline, so read with care. — [arXiv 2510.08731](https://arxiv.org/pdf/2510.08731)
- OptimalThinkingBench, router (Arch-Router prompted simple/complex) vs best single mode vs oracle, F1:
  - Qwen3-1.7B: 34.0 vs 32.2 vs 42.5
  - Qwen3-8B: 45.8 vs 34.7 vs 56.7
  - Qwen3-32B: 46.2 vs 37.0 vs 58.9
  - Qwen3-235B: 43.1 vs 33.7 vs 55.6
  - For Qwen3-1.7B, the router cut overthinking tokens from about 753 to about 194 but lowered UnderthinkingBench accuracy to 22.1%, vs 28.1% for always-think.
  - Without thinking, Qwen3-1.7B scored only 7.6% on UnderthinkingBench, vs 28.1% with thinking.
  — [arXiv 2508.13141](https://arxiv.org/html/2508.13141v1)
- Think When Needed (ranking task): example result +6.3% NDCG@10 with −49.5% tokens on MovieLens with Qwen3-4B. — [arXiv 2601.18146](https://www.arxiv.org/abs/2601.18146)
- RouteLLM (model routing): matrix factorization reached 95% of GPT-4 quality with 26% GPT-4 calls (about 48% cheaper than random routing), or 14% with augmented data. The README claims up to 85% cost reduction. Savings are relative to a random router, not always-strong. — [LMSYS blog](https://lmsys.org/blog/2024-07-01-routellm/); [GitHub](https://github.com/lm-sys/RouteLLM)
- HRBench (May 2026) compared prompt-based selection, external routing and speculative execution across six hybrid models (Qwen3.5-2B to Kimi-K2.5) and four training regimes, reimplementing 12+ prior methods:
  - Prompt-based methods often give favourable token-accuracy trade-offs.
  - Routing gives steadier cost reduction.
  - Speculative methods raise accuracy at higher token cost.
  - The best strategy depends on model scale and domain.
  - No numbers were on the abstract page.
  — [arXiv 2605.28398](https://arxiv.org/abs/2605.28398)

### Inferences
- At the 1.7B scale the router's upside is smallest and its main risk is underthinking: it wrongly skips thinking on hard prompts. A conservative gate (skip thinking only when very confident the prompt is trivial) suits a ≤4B model better than a symmetric classifier.
- AdaptThink's MMLU gain for 1.5B (+6.5) suggests that small distilled reasoners often think themselves into wrong answers on knowledge questions. This is consistent with the vLLM router's larger gains on knowledge-heavy domains.
- Almost all results are math benchmarks. Piertanova's traffic (assistant chat, tool calls, search) is out of distribution for every trained router found.

### Gaps
- No study found measured think/no-think routing on tool-calling or agentic traffic for ≤4B models, or measured wall-clock latency on consumer hardware.
- The HRBench numeric results and its Qwen3.5-2B findings were not retrieved (abstract page only).

## 4. Do probes on hidden states or first-token entropy predict when thinking helps? Is this available via llama.cpp?

### Takeaway
Yes, with moderate accuracy. Linear probes on the last-token hidden state predict short-CoT success well enough to cut 30–55% of tokens (Self-Route), and pre-generation probes on 7–8B models reach roughly 60–76% accuracy at predicting CoT success. llama.cpp exposes final-layer embeddings (pooling `last`/`none`) and per-token top-N probabilities, but intermediate-layer hidden states were not found in the server API.

### Cited Findings
- Self-Route uses a "pre-inference" step: the general model writes a short trajectory under a token budget τ. A linear classifier (logistic, cross-entropy loss) on the hidden vector of the final token, at a chosen layer, predicts whether short-CoT will be correct. Hidden states from several layers were compared. — [arXiv 2505.20664](https://arxiv.org/pdf/2505.20664)
- "Knowing Before Saying" (May 2025) trains per-layer probes on prompt representations from the initial forward pass, before any reasoning tokens, to predict CoT success. Models: Llama-3.1-8B and Mistral-7B. The companion repo reports about 60–76% probe accuracy from initial-token representations. — [arXiv 2505.24362](https://arxiv.org/pdf/2505.24362); [GitHub anum94/CoTpred](https://github.com/anum94/CoTpred)
- Linear probes on hidden states can predict a model's outcome distribution during generation without sampling more tokens. — [arXiv 2511.04527](https://arxiv.org/html/2511.04527v1)
- Entropy signals in the literature mostly decide when to stop thinking, not whether to start (see section 6). Mode-choice methods that use entropy are trained (AdaThinking-E uses mode-switch-token entropy as an RL signal). — [arXiv 2608.26141](https://arxiv.org/html/2608.26141)
- "Think or Not?" (NeurIPS 2025) notes that no-think mode can give higher final confidence than vanilla thinking, and proposes entropy-based halting. — [NeurIPS 2025 paper](https://proceedings.neurips.cc/paper_files/paper/2025/file/04185b5ae2d450ef39bd53c0ec4802cb-Paper-Conference.pdf)
- What llama.cpp server documents:
  - `--pooling {none,mean,cls,last,rank}` for embeddings.
  - `n_probs` on `/completion`: "the probabilities of top N tokens for each generated token".
  - `--reasoning-budget N`: −1 unrestricted, 0 immediate end, N > 0 budget.
  - No intermediate-layer hidden-state endpoint was found in the README sections read.
  — [llama.cpp server README](https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md)

### Inferences
- A llama.cpp-compatible probe is possible in principle: run the chat GGUF in embedding mode with `--pooling last` to get the final-layer last-token vector, then apply a logistic regression. But this means a second llama-server instance or a mode switch on the 4B model, and final-layer features are probably weaker than the mid-layer features the papers pick. That is an inference: the papers sweep layers and do not show final-layer results being best.
- A cheaper proxy that llama.cpp supports today: generate the first few no-think answer tokens with `n_probs`/logprobs and gate on their entropy. No paper found validates this as a think/no-think gate for ≤4B models, so it would need Piertanova's own eval.
- Self-Route's pre-inference step costs extra generated tokens before the real answer. On M1 at 4B that is small compared with a thinking trace, but not free.

### Gaps
- Whether `/v1/chat/completions` in llama.cpp b12387 returns `logprobs`/`top_logprobs` was not confirmed from the README sections retrieved.
- No probe results were found for Qwen3.5-4B or other ≤4B hybrid models.
- Exact probe accuracy (AUROC) for Self-Route was not extracted.

## 5. Do simple features (prompt length, math/code/multi-step cues) match trained routers? Any heuristic-vs-trained ablations?

### Takeaway
No direct ablation was found comparing keyword or length heuristics against trained think/no-think routers. Indirect evidence: category-level routing (a classifier, but deciding per domain rather than per query) already captured large gains on MMLU-Pro. A prompted "simple vs complex" judge beat the best fixed mode but left 8–13 points to the oracle. HRBench found prompt-based selection often competitive with routers. Vendors use per-request model judgment rather than rules.

### Cited Findings
- The vLLM Semantic Router decides reasoning on/off per predicted category, i.e. a coarse topic feature, and reports +10.2 points with −48.5% tokens on MMLU-Pro. — [arXiv 2510.08731](https://arxiv.org/pdf/2510.08731)
- A difficulty-based simple/complex router improves over single modes but "falls well short of an oracle router". — [OptimalThinkingBench](https://arxiv.org/html/2508.13141v1)
- AdaptThink's motivating data shows difficulty level, not domain alone, determines when NoThinking suffices (MATH Levels 1–3 vs 4–5). — [arXiv 2505.13417](https://arxiv.org/html/2505.13417v1)
- HRBench: training-free prompt-based mode selection often gives favourable token-accuracy trade-offs, routing is steadier, and the best choice depends on scale and domain. — [arXiv 2605.28398](https://arxiv.org/abs/2605.28398)
- The GPT-5 router uses features including conversation type, complexity, tool needs and explicit user intent ("think hard"), which shows explicit cue words are a used signal. — [OpenAI](https://openai.com/index/introducing-gpt-5/)
- Claude docs: a tool loop's follow-up requests that only process tool results typically skip thinking. This is a structural rule (turn position) that a harness can apply without any classifier. — [Claude docs](https://platform.claude.com/docs/en/build-with-claude/adaptive-thinking)

### Inferences
- For Piertanova, structural rules are well supported:
  - no thinking on tool-result follow-up turns, or only a small budget
  - no thinking for small talk and plain arithmetic, which `core/src/routing.rs` already detects for tool routing
  - honour explicit user cues ("think", "step by step")
  
  A trained classifier would mainly add value for the ambiguous middle, where difficulty within a domain matters, and that needs model-specific correctness labels.
- Because routing misses hurt small models asymmetrically (underthinking, section 3), rules should default to the current thinking-on setting and only turn thinking off for clearly trivial classes.

### Gaps
- No published ablation was found comparing keyword/length heuristics against a trained BERT/probe think/no-think router on the same data.

## 6. Early-exit / dynamic stopping of thinking as an alternative to deciding upfront

### Takeaway
Training-free early exit is mature and well suited to local engines that already stream thinking. DEER-style trial answers with a confidence threshold, and entropy-based stopping, report 19–80% shorter traces, often with equal or better accuracy. Some later variants target small reasoning models specifically. This avoids the risk of wrongly skipping thinking on a hard prompt.

### Cited Findings
- DEER (Apr 2025, ICLR 2026):
  - Mechanism: at reasoning-transition points (e.g. "Wait"), induce a trial answer and score its confidence. Exit if confidence is above a threshold (default 0.95 in the code).
  - Results: sequences 19–80% shorter, accuracy +0.3 to +5.0 points.
  - About 75% of samples have a "pearl" point where exiting early gives a correct answer.
  - For Qwen3, the authors switched to a geometric-mean confidence and required a closing think tag after the trial answer, because Qwen3 was overconfident.
  — [arXiv 2504.15895](https://arxiv.org/html/2504.15895v3); [GitHub mirror](https://github.com/strategist922/DEER); [ICLR slides](https://iclr.cc/media/iclr-2026/Slides/10009830.pdf)
- Think Just Enough (Oct 2025) uses sequence- or token-level entropy as a confidence signal to stop reasoning. It reports 25–50% compute savings, with the threshold set from a few examples (no retraining). A variant has the model self-report confidence at "Wait" markers. — [arXiv 2510.08146](https://arxiv.org/html/2510.08146v1); [HYU NLP Lab](https://galsang.github.io/hyu-nlp-publications/papers/think-just-enough.html)
- EntroCut (Jan 2026) is training-free, entropy-guided truncation of CoT aimed at small-scale reasoning models. — [arXiv 2601.22617](https://arxiv.org/html/2601.22617)
- REFRAIN is training-free early stopping with a bandit-based adaptive threshold. — [ResearchGate](https://www.researchgate.net/publication/396458301_Stop_When_Enough_Adaptive_Early-Stopping_for_Chain-of-Thought_Reasoning/fulltext/68edc99602d6215259bb7be2/Stop-When-Enough-Adaptive-Early-Stopping-for-Chain-of-Thought-Reasoning.pdf)
- "When to Continue Thinking" (May 2025) proposes adaptive thinking-mode switching. — [arXiv 2505.15400](https://arxiv.org/pdf/2505.15400)
- A follow-up "semantic-preserving early exit" (May 2026) reuses DEER's confidence signal and 0.95 threshold. — [arXiv 2605.17672](https://arxiv.org/pdf/2605.17672)
- Qwen3's budgeted thinking degrades smoothly when cut off, since the model can answer from incomplete thinking, so hard budget cutoffs are a viable crude form of early exit. — [Qwen3 Technical Report](https://arxiv.org/html/2505.09388v1)

### Inferences
- Piertanova already has per-level thinking budgets (512/1,536/4,096) and a repetition watchdog (`stream_watch.rs`). Entropy- or confidence-based early exit would require per-token logprobs from the engine during streaming, plus a way to inject `</think>` and resume. On llama.cpp that likely means the raw `/completion` endpoint with `n_probs`, not the chat endpoint. That is an inference, not confirmed for b12387.
- Combined design supported by the literature: cheap upfront rules for the clear cases (no-think for trivial or tool-follow-up turns), keep thinking on by default otherwise, and use confidence-based early exit to cut over-long traces. This avoids training a router and the underthinking risk.

### Gaps
- No independent replication of DEER's gains was found. Results are the authors' own.
- No early-exit results were found specifically for Qwen3.5-4B, or on llama.cpp/oMLX deployments.
- DEER-style trial answers add extra decode steps and need prompt manipulation mid-generation. No latency figures for consumer hardware were found.
