# Inference settings for small language models (0.5B–9B): measured evidence

Collected 2026-11-20. Each source is labelled **[peer-reviewed]** (conference/journal), **[preprint]** (arXiv, not reviewed), **[workshop]** (NeurIPS workshop poster), **[vendor]** (model maker or quantizer documentation) or **[community]** (GitHub discussion, blog, Reddit).

## Weight quantization: are small models hurt more, and by how much at each quant level?

### Takeaway
Yes. Across several studies, smaller models lose more at 4 bits. On Qwen3, 8-bit is effectively lossless at every size. 4-bit costs 0.6B about 3–5 MMLU points and 8B about 1–5 points, depending on the method. 3 bits and below collapses at 4B and under. Tool calling shows the same size dependence: Q4_K_M/NF4 hurts Qwen3 0.6B–1.7B (more missed calls, more wrong arguments) but leaves Qwen3 4B–8B nearly unchanged. Mixed-precision ("dynamic") GGUF quants cut KLD a lot at 2–3 bits and only a little at 4 bits.

### Cited Findings
**General accuracy vs size**
- [preprint, May 2025] Qwen3 per-group (g128) weight-only quantization. MMLU at FP16 → 8-bit GPTQ → 4-bit GPTQ → 4-bit AWQ → 3-bit AWQ:
  - 0.6B: 47.1 → 47.0 → 44.0 → 42.1 → 25.0
  - 1.7B: 60.0 → 59.9 → 55.7 → 52.5 → 26.7
  - 4B: 69.7 → 69.7 → 67.6 → 64.1 → 31.5
  - 8B: 74.7 → 74.7 → 73.4 → 69.3 → 33.2

  Wiki2 PPL for 4B: 13.7 at FP16, 13.5 at 4-bit GPTQ, 18.1 at 4-bit AWQ. The authors report that 14B loses about 1 MMLU point at 4-bit GPTQ while 0.6B loses about 10 (the table above shows a smaller gap for 0.6B GPTQ, about 3 points; the 10-point figure is the authors' text). They also find that Qwen3 degrades more than LLaMA3 at 3 bits and below. — [Zheng et al., "An Empirical Study of Qwen3 Quantization", arXiv 2505.02214](https://arxiv.org/html/2505.02214v1)
- [peer-reviewed, IJCAI 2025] Instruction-tuned models from 1B to 405B under GPTQ, AWQ, SmoothQuant and FP8: "smaller models can suffer severe accuracy drops at 4-bit quantization, while 70B-scale models maintain stable performance". FP8 was the most robust option, and AWQ generally beat GPTQ for weight-only quantization. Quantized models "often struggle with instruction-following and hallucination detection", and quantization tends to amplify a model's existing weaknesses. — [Lee et al., arXiv 2409.11055](https://arxiv.org/abs/2409.11055v3); [IJCAI 2025 proceedings](https://www.ijcai.org/proceedings/2025/0902.pdf)
- [peer-reviewed, ACL 2025] Full Llama-3.1 family: INT4 weight-only (W4A16) is "more competitive than expected, rivaling 8-bit". Per-size breakdown not checked. — [ACL 2025 long 1304](https://preview.aclanthology.org/landing_page/2025.acl-long.1304.pdf)

**Tool calling vs quantization (small models)**
- [workshop, NeurIPS 2026 SLM-Agents] BFCL single-turn, greedy decoding, 600 generations, FP16 vs NF4:
  - Qwen3-1.7B: missed required tool calls rose from 6.0% to 17.3% (−11.3 pp; 95% CI [−17.3, −6.0]; McNemar p=0.0001), in every task category.
  - Qwen3-4B: 7.3% missed calls under both FP16 and NF4.
  - Aggregate accuracy moved only a few points, and for 4B it moved in the wrong direction (nominally higher under NF4).
  - The size interaction is significant (p=0.006). 13 of the 26 NF4 misses were answered correctly at FP16.

  Conclusion: quantization damage shows up as lost tool-calling discipline, not lost knowledge, so 4-bit safety should be validated per checkpoint. — ["Compression Breaks Discipline", Roshaan et al.](https://neurips.cc/virtual/2026/171153)
- [workshop, NeurIPS 2026 SLM-Agents] BFCL v4 multi-turn, 6 small models at F16, Q8_0, Q5_K_M and Q4_K_M GGUF. Four of the six were at a floor or limited by output format.
  - xLAM-2-3B: task accuracy fell from 58.00% to 51.75% at Q4_K_M, while per-call success held.
  - Qwen3-1.7B: task accuracy fell from 14.50% to 8.75%, and the wrong-argument rate rose from 20.8% to 26.9%. More of the failures were "error-free but wrong" trajectories that no runtime signal caught.
  - Both drops are significant (paired McNemar, Bonferroni). Gemma-3-4B-it showed a small significant effect (9 of 400 tasks). — ["Same Quantization, Different Failures", Singh](https://neurips.cc/virtual/2026/171271)
- [preprint, ~Aug 2026] BFCL V3 non-live, FP16 → Q4_K_M, accuracy change in points (prompt-based "IFFC" method):
  - Qwen3-0.6B: no-think 62.3% → 16.8% (−45.5); think 76.4% → 69.2% (−7.2)
  - Qwen3-1.7B: no-think −2.3; think +0.1
  - Qwen3-4B: no-think 91.9% → 91.0%; think 94.1% → 93.5%
  - Qwen3-8B: no-think −1.0; think +0.2
  - Gemma-3 4B: 81.9% → 60.4% (−21.5)

  The authors read thinking mode as partly compensating for quantization error in the smallest models. — [Taheri et al., "Small Reasoning Models are Instruction Followers in Function Calling", arXiv 2608.22472](https://arxiv.org/pdf/2608.22472)
- [community] Qwen3-0.6B under llama.cpp GGUF on a 4 GB GPU (BFCL, 3 seeds, bootstrap): the degradation is a quantization effect, not a serving-engine artifact, and model family predicts quality better than size. Details not verified beyond the search summary. — [DEV Community](https://dev.to/happynood/does-quantization-break-tool-calling-i-measured-it-on-a-4gb-laptop-gpu-bfcl-3-seeds-bootstrap-185l)

**GGUF quant types, imatrix and Unsloth Dynamic**
- [vendor, Unsloth, 2025] Gemma 3 27B MMLU 5-shot by quant: Q8_0 71.60, Q6_K 71.87, Q5_K_M 71.77, Q4_K_M 71.23, Q4_K_XL 71.47, Q3_K_M 70.70, Q2_K_XL 68.70, IQ2_XXS 59.20, IQ1_S 41.87.
  - Mean KLD, standard → Dynamic 2.0: Q4_K_XL 0.0249 → 0.0237; Q3_K_XL 0.0878 → 0.0806; Q2_K_XL 0.2297 → 0.2209; IQ1_S 1.036 → 0.973.
  - The text claims Q2_K_XL cuts KLD "around 7.5%", but the table gives about 3.8%.
  - Unsloth warns that calibrating on Wikipedia-like data overfits PPL scores.
  - Gemma 3 QAT replication, MMLU: 1B 26.12%, 4B 55.13%, 12B 67.07% (BF16 67.15%). — [Unsloth Dynamic 2.0 GGUFs](https://unsloth.ai/docs/basics/unsloth-dynamic-2.0-ggufs)
- [vendor, Unsloth, Feb–Mar 2026] Qwen3.5 GGUF benchmarks (table apparently from 35B-A3B, not small sizes):
  - Q4 class: Unsloth Q4_K_M mean KLD 0.0192 (PPL 6.605); UD-Q4_K_XL 0.0137; bartowski Q4_K_M 0.0182; AesSedai Q4_K_M 0.0096 (largest file).
  - Low bits, UD vs bartowski: IQ3_XXS 0.0501 vs 0.0851; Q3_K_M 0.0324 vs 0.0585; Q2_K_XL 0.097 vs 0.156; IQ2_XXS 0.185 vs 0.346.
  - Sensitive tensors in hybrid models: `ssm_out` ("dramatically increases KLD"), `attn_*`, and MXFP4 on attn_gate/attn_q/ssm_alpha/ssm_beta.
  - The 2026-03-05 requant cut UD-Q4_K_XL max KLD from 5.894 to 2.877.
  - The Qwen3.5-9B chart is image-only, and no 0.8B/2B/4B numbers are published as text. — [Unsloth Qwen3.5 GGUF benchmarks](https://unsloth.ai/docs/models/qwen3.5/gguf-benchmarks.md)
- [community, llama.cpp PR #7412, May 2024, model not stated] Weight-only quant KLD vs FP16 at FP16 KV: q8_0 0.0014, q6_K 0.0055, Q5_K_M 0.0108, Q4_K_M 0.0313, q4_0 0.0717. Q4_0 has more than twice the KLD of Q4_K_M. — [llama.cpp PR 7412](https://github.com/ggerganov/llama.cpp/pull/7412)

### Inferences
- For 4B-class models (Piertanova's Qwen3.5-4B UD-Q4_K_XL), the measured 4-bit tool-calling penalty is about 1 point or less on Qwen3-4B. At 1.7B and below (LFM3 1.7B tier), the risk of 4-bit tool-calling damage is measurable, and Q5_K_M/Q6_K/Q8_0 may be worth the memory.
- Aggregate accuracy hides the shift in failure types (missed calls, wrong arguments). Evals should count those categories, not just pass rate.
- Avoid legacy Q4_0 weights. K-quant and imatrix/dynamic quants have lower KLD at the same size.

### Gaps
- No published text KLD numbers for Qwen3.5 0.8B–9B GGUFs (the 9B chart is an image).
- No direct study of Qwen3.5 (hybrid SSM) tool calling under quantization found. Evidence is from Qwen3, xLAM and Gemma 3.
- No peer-reviewed IQ-quant vs K-quant comparison on small models found. The model behind the llama.cpp PR table is not stated.

## KV-cache quantization (q8_0, q4_0): measured effects, especially at long context and on tool calling

### Takeaway
q8_0 KV is close to lossless in KLD measurements. The K cache is far more sensitive than the V cache, so q4_0 K is the costly choice and q8_0-K with q4_0-V is a middle option. No rigorous measurement of KV quantization on tool calling or long context at small model sizes was found. The long-context evidence is anecdotal and conflicting.

### Cited Findings
- [community, llama.cpp PR #7412, May 2024, Johannes Gaessler, model/context not stated] KLD vs f16 baseline (format weights/K/V):
  - f16/q8_0/q8_0: 0.00098 (ΔPPL 0.0046)
  - f16/q8_0/q4_0: 0.0051
  - f16/f16/q4_0: 0.0050
  - f16/q4_0/f16: 0.0329
  - f16/q4_0/q4_0: 0.0365 (ΔPPL 0.209), more than Q4_K_M weights alone (0.0313)

  Quotes: "The K cache seems to be much more sensitive to quantization than the V cache"; "no significant quality loss from using q8_0 instead of FP16 for the KV cache". A q4_0 V cache was more precise than q6_K weights. — [llama.cpp PR 7412](https://github.com/ggerganov/llama.cpp/pull/7412)
- [community, 2026] Qwen 3.6 27B: PPL stays within 0.01 of bf16 through q4_0 KV, but q4_0 tail KLD is 32% worse than q5_0. The post says llama.cpp now applies rotation before quantizing KV (not independently verified). — [bittide write-up](https://bittide.aicompass.dev/article/ce4e78c5-e5a8-4678-8345-3246b1da5052)
- [community] Output text similarity to f16 (a different metric from KLD), one model, one context: q8_0 81.6%, q4_0 8.3%. — [InventiveHQ](https://inventivehq.com/blog/kv-cache-quantization-quality-benchmark)
- [community, Reddit, Dec 2024] Conflicting anecdotes: q4 KV gave "basically garbage" output on long RAG contexts for one user, while another ran Llama 8B with Q4 KV at 8k context without problems. — [r/LocalLLaMA thread](https://lr.in.psf.lt/r/LocalLLaMA/comments/1h62u1p/ollama_has_merged_in_kv_cache_quantisation/m0cvl9g/?context=3)

### Inferences
- Piertanova's default of `q8_0` KV matches the measured near-lossless point. If `q4_0` is offered, it should come with a warning, or the option should be asymmetric (K q8_0, V q4_0).
- Hybrid models (Qwen3.5) keep KV only on attention layers, so the memory saved by KV quantization is smaller and the quality trade is less worth making.

### Gaps
- No peer-reviewed or controlled measurement of KV quantization on tool-call accuracy or long-context retrieval for 0.5B–9B models. A tool-calling + KV-quant benchmark page (techyon, Qwen3.6-35B-A3B) could not be fetched (connection refused).
- The model in the PR 7412 table is unknown, and it predates current llama.cpp KV handling.

## Sampling: temperature, min_p/top_p, greedy vs sampled, repetition penalties

### Takeaway
Temperatures from 0 to 1 have no significant effect on multiple-choice problem-solving accuracy. The benefits claimed for min-p are disputed by a re-analysis. Vendors of hybrid reasoning models (Qwen3/3.5) tell users not to use greedy decoding in thinking mode because it causes repetition, and recommend a presence penalty, with a warned cost of language mixing. Tool-calling studies on small models typically use greedy decoding. No measured study of sampling settings specific to small-model tool calling was found.

### Cited Findings
- [peer-reviewed, Findings of EMNLP 2024] 9 LLMs × 5 prompting techniques, temperature 0.0–1.6 on MCQ benchmark problems: "changes in temperature from 0.0 to 1.0 do not have a statistically significant impact on LLM performance for problem-solving tasks", across models, prompts and domains. Code generation was noted as a possible exception in other work. — [Renze & Guven, arXiv 2402.05201](https://arxiv.org/html/2402.05201v3)
- [peer-reviewed, ICLR 2025] min-p reportedly beats top-p on GPQA, GSM8K and AlpacaEval Creative across model families and sizes, with the largest gains at high temperature. — [Nguyen et al., arXiv 2407.01082](https://arxiv.org/html/2407.01082v8)
- [preprint, 2025] Re-analysis: one third of the human-evaluation data (basic sampling) was omitted. Controlling for hyperparameter count, min-p "does not surpass baseline samplers". min-p also received more tuning, and the reporting picked the better min-p score and the worse top-p score. — [arXiv 2506.13681](https://arxiv.org/html/2506.13681v2)
- [vendor, Qwen3 model card] "DO NOT use greedy decoding, as it can lead to performance degradation and endless repetitions" (thinking mode). Thinking: T 0.6, top-p 0.95, top-k 20, min-p 0. Non-thinking: T 0.7, top-p 0.8, top-k 20. Presence penalty 0–2 reduces repetition, but higher values may cause language mixing and slightly lower performance. — [Qwen/Qwen3-4B](https://huggingface.co/Qwen/Qwen3-4B)
- [vendor, Qwen3 tech report, May 2025] Evaluation settings: thinking T 0.6/top-p 0.95/top-k 20; non-thinking T 0.7/top-p 0.8/top-k 20 with presence penalty 1.5; max output 32,768 tokens. — [Qwen3 Technical Report, arXiv 2505.09388](https://arxiv.org/html/2505.09388v1)
- [vendor, Qwen3.5-4B model card] Thinking general: T 1.0, top-p 0.95, top-k 20, presence 1.5. Thinking precise coding: T 0.6, presence 0. Non-thinking general: T 0.7, top-p 0.8, top-k 20, presence 1.5. repetition_penalty is 1.0 throughout. The card gives conflicting values for non-thinking reasoning in two places. Output length about 32k tokens, up to 81,920 for hard math/code. — [Qwen/Qwen3.5-4B](https://huggingface.co/Qwen/Qwen3.5-4B)
- [workshop, NeurIPS 2026] Small-model BFCL quantization audits used "identical greedy decoding". — [Roshaan et al.](https://neurips.cc/virtual/2026/171153)

### Inferences
- For a thinking-by-default Qwen3.5-4B, the vendor settings (T 1.0/0.6, top-k 20, presence 1.5) are the best documented defaults. Greedy decoding on tool turns risks thinking loops. Whether presence 1.5 hurts JSON argument fidelity has not been measured.

### Gaps
- No controlled study of temperature, min_p or presence penalty on tool-call accuracy for models under 9B.
- Vendor repetition warnings are qualitative; no loop-rate numbers were published.

## Thinking / test-time compute at 0.5B–9B: gains, costs, when it hurts, adaptive approaches

### Takeaway
On reasoning benchmarks, thinking mode gives large gains at small sizes (Qwen3-4B AIME'24 25.0 → 73.8). On instruction following and tool calling the gains are small to moderate (IFEval 81.2 → 81.9; BFCL 57.6 → 65.9). On simple queries, thinking models spend 1,400–1,600 tokens and score far worse on combined accuracy-and-efficiency metrics. Learned routers between thinking and non-thinking modes improved F1 by 10–25 points over either single mode but stay well below an oracle.

### Cited Findings
- [vendor, Qwen3 tech report, May 2025] Thinking vs non-thinking:

  | Model | AIME'24 | MATH-500 | IFEval | Arena-Hard | BFCL v3 |
  |---|---|---|---|---|---|
  | 0.6B | 10.7 vs 3.4 | 77.6 vs 55.2 | 59.2 vs 54.5 | – | 46.4 vs 44.1 |
  | 1.7B | 48.3 vs 13.4 | – | 72.5 vs 68.2 | – | 56.6 vs 52.2 |
  | 4B | 73.8 vs 25.0 | 97.0 vs 84.8 | 81.9 vs 81.2 | 76.6 vs 66.2 | 65.9 vs 57.6 |
  | 8B | 76.0 vs 29.1 | – | 85.0 vs 83.0 | – | 68.1 vs 60.2 |

  Thinking budget: performance rises smoothly with budget (shown for 235B only). The budget is enforced by halting thinking and inserting a stop-thinking instruction, an ability that emerged from mode fusion rather than explicit training. General RL (stage 4) lowered thinking-mode AIME'24 83.8 → 81.4 and LiveCodeBench 68.4 → 65.7, while raising ToolUse 63.3 → 85.5 and IFEval 73.0 → 85.0 (flagship model). — [Qwen3 Technical Report](https://arxiv.org/html/2505.09388v1)
- [preprint, ~Aug 2026] BFCL V3 under a prompt-based function-calling method, no-think vs think:
  - Live: 0.6B 22.9 vs 57.7; 1.7B 65.0 vs 72.8; 4B 74.6 vs 86.7; 8B 74.5 vs 83.3
  - Non-live: 0.6B 62.3 vs 76.5; 4B 91.9 vs 94.1; 8B 93.8 vs 94.9

  Gains shrink with size. — [arXiv 2608.22472](https://arxiv.org/pdf/2608.22472)
- [preprint, Meta FAIR/CMU, v2 Oct 2025] OptimalThinkingBench, 33 models:
  - Simple queries: Qwen3 thinking models used about 1,370–1,630 thinking tokens. Qwen3-8B thinking scored AUC_OAA 16.3, against about 94–97 for non-thinking models.
  - Hard queries: Qwen3-14B rose from 14.0% (non-thinking) to 52.4% (thinking).
  - A trained mode router improved F1 for Qwen3-1.7B (24.2 → 35.1) and 8B (24.3 → 49.1), with 8B thinking tokens down to about 900. The oracle router reached 43.9 (1.7B) and 63.7 (8B).
  - AdaptThink on R1-Distill-Qwen-7B: F1 24.5 → 38.3, simple-query tokens down 82% (1,172 → 211), accuracy −0.7.
  - L1 length control on Qwen3-8B: tokens −45%, F1 24.3 → 28.5.
  - 5 of 6 efficiency methods cut hard-task accuracy by up to 13 points. — [Aggarwal et al., arXiv 2508.13141](https://arxiv.org/html/2508.13141v2)
- [preprint, 2025] Reasoning models are poorly calibrated on very easy problems (the DUMB500 set) and overspend tokens. — [ThoughtTerminator, arXiv 2504.13367](https://arxiv.org/pdf/2504.13367)
- [preprint, 2025] On missing-premise questions, reasoning models produce much longer responses without detecting the missing premise better, while non-reasoning models flag it faster. — [arXiv 2504.06514](https://arxiv.org/html/2504.06514v1)
- [preprint, 2025] CoThink (an instruct model outlines, a reasoning model expands) cut tokens by 21.1% on GSM8K/MATH500/AIME24. — [arXiv 2505.22017](https://arxiv.org/html/2505.22017v1)
- [preprint, 2025] Much overthinking comes from "self-doubt", where the model re-verifies answers that are already correct. A prompting fix gave significant token savings (not quantified here). — [arXiv 2505.23480](https://arxiv.org/pdf/2505.23480)

### Inferences
- Thinking by default for Qwen3.5-4B is backed by reasoning and BFCL gains, but small talk and simple lookups cost about 1.5k tokens per turn for no accuracy gain. Per-request routing (as Piertanova already does for tool schemas) or a thinking budget would address the measured cost.
- Thinking also appears to soften quantization damage on tool calling for the smallest models (0.6B: −7.2 with thinking vs −45.5 without).

### Gaps
- Phi-4-mini-reasoning, SmolLM3 and DeepSeek-R1 distills at 1.5B were not covered in detail. Budget-forcing (s1) results are on 32B, not small models.
- No measured thinking-budget curve for models of 9B or under was found (Qwen3's curve is 235B only).
- No Qwen3.5-specific thinking vs non-thinking tables were retrieved.

## MLX vs llama.cpp quantization quality for small models

### Takeaway
The evidence is thin and community-only. At equal bits it suggests rough parity on PPL and MMLU-Pro. One KLD measurement favours mixed-precision MLX over Q4_K_M, and uniform MLX 4-bit can fail badly on some tasks.

### Cited Findings
- [community, Reddit, Dec 2024] Llama-3.2-3B MMLU-Pro: MLX 4-bit vs GGUF Q4_K_M differ by 0.05 points overall ("probably a wash"). — [r/LocalLLaMA](https://reddit.birdcat.cafe/r/LocalLLaMA/comments/1hgj0t6/mmlu_pro_mlx4bit_vs_ggufq4_k_m)
- [community, 2026] Qwen 3.6-27B wikitext-2 PPL: Q4_K_M 5.42 vs UD-MLX 4-bit 5.41. Mean KLD at about 4 bpw: UD-MLX 0.0042, nvfp4 0.0061, oQ4 0.0078, Q4_K_M 0.0123. — [specpicks KLD comparison](https://specpicks.com/reviews/llm-quantization-formats-kld-comparison-2026)
- [community] OCR VLM on a Mac: uniform MLX 4-bit gave 123.61% character error rate (CER) with 7 of 24 pages looping, against 20.86% for mixed-precision 4-bit and 15.64% for GGUF Q4_K_M. — [DEV Community](https://dev.to/vimal_nakrani/i-tested-quantized-unlimited-ocr-on-mac-4-bit-was-not-the-sweet-spot-f2k)

### Inferences
- For oMLX catalog builds, prefer mixed-precision/dynamic MLX quants over uniform 4-bit. This is weakly supported.

### Gaps
- No peer-reviewed or controlled MLX vs GGUF comparison on 0.5B–9B models covering KLD or tool calling.
