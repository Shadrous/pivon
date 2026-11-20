# Alternatives to embedding + linear head for a tiny "System 1" decider

Research date: 2026-11-20. Scope: CPU-only, ideally under 100–300 MB RAM and under 20 ms per decision, English and Turkish. Decisions: thinking needed and how much, which tool groups to offer, whether a turn is worth a memory note, whether the user signalled dissatisfaction, and simple just-in-time checks.

## Do fine-tuned tiny encoders beat frozen-embedding probes, and what do they cost?

### Takeaway
Yes, usually by a clear margin, and the margin is largest with few labels. A fine-tuned 17–32M encoder (Ettin) beats older tiny encoders on GLUE. On intent tasks, fine-tuning BERT gives about +6 to +16 points over a frozen-BERT probe. However, a frozen *sentence* encoder trained for the purpose (USE, ConveRT) closes almost all of that gap. So "frozen general embedding + head" is the weakest option, while "frozen good sentence encoder + head" comes within about 1 point of full fine-tuning. For Turkish, the multilingual options are mmBERT-small (140M total, 42M non-embedding) or a vocabulary-trimmed Turkish variant of it. No Turkish classification numbers were found for either.

### Cited Findings
- Ettin-Enc-17M (7 layers, hidden size 256) scores a GLUE average of 79.2 (SST-2 91.2, MNLI 79.5), ahead of BERT-mini (76.4) and TinyBERT (77.0). Ettin-Enc-32M (10 layers, hidden size 384) scores 83.5 (SST-2 92.0, MNLI 83.4), above DistilBERT (81.5, a larger 68–82M model). The suite has 17M/32M/68M/150M/400M/1B sizes. The paper is arXiv 2507.11412 (July 2025, ICLR 2026) — [Ettin paper](https://arxiv.org/pdf/2507.11412); [model card](https://huggingface.co/jhu-clsp/ettin-encoder-32m); [HF blog](https://huggingface.co/blog/ettin)
- Intent detection accuracy, frozen BERT vs fine-tuned BERT (Casanueva et al. 2020, Table 3) — [Efficient Intent Detection with Dual Sentence Encoders](https://ar5iv.labs.arxiv.org/html/2003.04807):

  | Method | Banking77 10-shot | Banking77 full | CLINC150 10-shot | CLINC150 full | HWU64 10-shot | HWU64 full |
  |---|---|---|---|---|---|---|
  | Frozen BERT + head | 67.55 | 87.19 | 80.16 | 91.79 | 72.61 | 85.77 |
  | Fine-tuned BERT | 83.42 | 93.66 | 91.93 | 96.93 | 84.86 | 92.10 |
  | Frozen USE | 84.23 | 92.81 | 90.85 | 95.06 | 83.75 | 91.25 |
  | Frozen ConveRT | 83.32 | 93.01 | 92.62 | 97.16 | 82.65 | 91.24 |
  | Frozen USE + ConveRT | 85.19 | 93.36 | 93.26 | 97.16 | 85.83 | 92.62 |

- In the same paper, CPU throughput was 2.4 sentences/s for BERT-Large, 53.5 for USE and 58.3 for ConveRT, on a 2.3 GHz dual-core i5 with batches of 15. ConveRT is 59 MB. Training on Banking77 10-shot took 65–73 s on CPU for the frozen-encoder setups, versus 567 s on TPU for fine-tuned BERT — [same source](https://ar5iv.labs.arxiv.org/html/2003.04807)
- SetFit, which adds contrastive fine-tuning of a sentence encoder before a logistic-regression head, is reported as more sample-efficient and less variable than standard fine-tuning. It is competitive with PEFT/PET methods in few-shot settings — [SetFit paper](https://arxiv.org/pdf/2209.11055). A separate paper reports SetFit at 8 shots/class reaching 77.9% on Banking77 and 85.9% on CLINC150, and 82.6% on Banking77 at 16 shots — [arXiv 2311.06102](https://arxiv.org/pdf/2311.06102.pdf)
- mmBERT-small has 140M parameters in total but only 42M outside the embeddings. mmBERT-base has 307M total and 110M non-embedding. Training covered 60 languages in pre-training, 110 in mid-training and 1,833 in the decay phase. The authors claim it is 2–4x more efficient than previous multilingual encoders (Flash Attention 2, unpadding, 8,192-token context) and that it beats XLM-R on XNLI. The exact XNLI numbers were only available as an image (Sept 2025) — [mmBERT blog](https://huggingface.co/blog/mmbert); [paper](https://arxiv.org/html/2509.06888v1)
- Community Turkish-trimmed checkpoints exist: "mmBERT-small-tur", a vocabulary-reduced version that is 65.49% smaller than mmBERT-small. Its card shows no benchmark scores — [alphaedge-ai/mmBERT-small-tur-16384](https://huggingface.co/alphaedge-ai/mmBERT-small-tur-16384)
- Turkish-specific tiny-to-medium BERT models have been trained and evaluated (2023) — [Developing and Evaluating Tiny to Medium-Sized Turkish BERT Models](https://arxiv.org/pdf/2307.14134)
- CPU latency reference points (not controlled benchmarks):
  - Int8 dynamic ONNX Runtime at batch size 1 on a Ryzen 7 5800H: 6.1 ms p50, versus 24.8 ms in FP32. The model was unnamed — [search summary of arXiv 2602.00899](https://arxiv.org/pdf/2602.00899)
  - MiniLM-L6 (22M) listed at 7.62 ms p50 on desktop — same source
  - A Rust embedding benchmark found that naive dynamic int8 quantization dropped cosine similarity to 0.961 against the reference, so int8 quantization needs per-model validation — [rust-embedding-bench](https://awesome.ecosyste.ms/projects/github.com%2Fjerrythomas%2Frust-embedding-bench)
- Fine-tuned encoders versus prompted frontier LLMs (Feb 2026): the encoders were within about 1.6 points of, or better than, GPT-4o/Claude Sonnet 4.5 on macro F1. Examples: AG News, RoBERTa 94.63 vs best LLM 91.35; DBPedia, BERT 99.40 vs 98.83. The encoders were also 25–380x cheaper, and their p50 latency was lower — [arXiv 2602.06370](https://arxiv.org/html/2602.06370)

### Inferences
- The ranking for accuracy per MB/ms on short-prompt classification is probably:
  1. a fine-tuned 17–32M encoder with several heads
  2. a frozen purpose-trained sentence encoder plus heads, about 1 point behind at full data
  3. a frozen general embedding plus a head, which can be 6–16 points behind, worst at 10-shot
- The size of the gap depends on how good the frozen embedding is. If the current plan uses a strong embedding model (for example EmbeddingGemma, which the app already loads), the gap to fine-tuning will be closer to the USE/ConveRT row than the frozen-BERT row.
- Ettin-17M at int8 should be roughly 17–20 MB of weights, with English-only vocabulary. Turkish requires a multilingual vocabulary. For mmBERT-small, most of the 140M is embedding tables (98M), so trimming the vocabulary to English+Turkish could bring it near a 42M-core plus small embeddings, as the community Turkish checkpoint shows. This is not benchmarked.
- One shared encoder with several heads (thinking level, tool groups, memory-worthiness, dissatisfaction) costs one forward pass. The NVIDIA classifier (next section) is a working example of that pattern.

### Gaps
- I found no Turkish classification accuracy for mmBERT-small, Ettin (English-only) or multilingual MiniLM.
- I found no published int8 ONNX CPU latency for Ettin-17M/32M or mmBERT-small at batch size 1 on a low-end CPU.
- I did not confirm the following sizes from primary sources in this session: DeBERTa-v3-xsmall total size (the Prompt Guard 2 card lists 70.8M total for a 22M-backbone model, which suggests about 48M sits in embeddings), ELECTRA-small, BERT-tiny/mini and multilingual MiniLM.
- I did not find full Ettin GLUE per-task tables (they are in Appendix A of the paper).

## Do tiny decoders fine-tuned as classifiers or forced-choice deciders work better?

### Takeaway
There is little evidence that they do. Gemma 3 270M is officially positioned for fine-tuned classification and routing, but Google publishes no accuracy numbers. The only routing number found is a self-reported 89.4% for a FunctionGemma-270M LoRA on a 7-way task, at 180 MB and 132 ms. That is roughly 10x slower and larger than a tiny encoder, for no demonstrated accuracy gain. Of its 270M parameters, 170M are embeddings (256k vocabulary), which inflates memory.

### Cited Findings
- Gemma 3 270M has about 170M embedding parameters and about 100M transformer parameters, with a 256k vocabulary. Google ships INT4 QAT checkpoints. In Google's test, INT4 used 0.75% of a Pixel 9 Pro battery for 25 conversations. Recommended uses are sentiment analysis, entity extraction, query routing, text classification and compliance checks. Released Aug 14, 2025. No accuracy figures are given — [Google Developers Blog](https://developers.googleblog.com/en/introducing-gemma-3-270m/)
- A FunctionGemma 270M LoRA routing e-commerce queries across 7 agents reports 89.4% accuracy and macro F1 89 on 1,883 test examples, at 180 MB and 132 ms. These results are self-reported and unverified — [HF model card](https://huggingface.co/scionoftech/functiongemma-e-commerce-tool-calling/blob/main/README.md)
- The Ettin study trained paired encoders and decoders on identical data. It found encoders better for classification and retrieval at the same size, and decoders better for generation — [Ettin paper](https://arxiv.org/pdf/2507.11412); [HF blog](https://huggingface.co/blog/ettin)
- The H2O-Danube3 report (2024) says fine-tuned Qwen2-0.5B and Danube3-500M classify well on IMDB and scientific text, without an encoder baseline — [arXiv 2407.09276](https://arxiv.org/pdf/2407.09276)
- Distilling an 8B guard teacher into small students (Aug 2026):
  - Setup: about 97k prompts from 24 public datasets, teacher-labelled into 7 safety categories
  - Students covered lexical, shallow, encoder and generative types
  - Students matched the teacher within confidence intervals on adversarial text
  - The encoder student ran at about 24 ms per request on CPU
  - The smallest generative student had a 3.8% false-alarm rate on harmless prompts, versus 4.8% for the teacher

  — [arXiv 2608.21570](https://arxiv.org/abs/2608.21570)

### Inferences
- A single-token forced-choice decision from a 135–360M decoder still has to process the whole prompt plus an instruction prefix. On a low-end CPU this is plausibly tens to over a hundred milliseconds, which is consistent with the 132 ms self-report. That misses the 20 ms target.
- Decoders make sense only if the decider must emit structured output (for example a list of tool groups as text) or must generalize from instructions without labelled data. Neither seems to apply here.
- The 2608.21570 recipe (a large teacher labels about 100k prompts; small encoder and lexical students reach teacher parity at about 24 ms on CPU) is the closest published template for the distillation plan.

### Gaps
- I found no published fine-tuned classification accuracy for SmolLM2-135M/360M, Qwen3-0.6B or LFM2-350M.
- I found no measured llama.cpp CPU latency for a one-token classification with these models.
- The per-student sizes and F1 in 2608.21570 were not visible on the abstract page.

## Do existing small classifiers already cover some of these decisions?

### Takeaway
Partly, but none fits as is. The NVIDIA prompt-task-and-complexity-classifier is the closest functional match: one DeBERTa-v3-base with 8 heads, including a "reasoning" head. But it is about 200M parameters in FP32, English-only, trained on only 4,024 prompts and under the NVIDIA Open Model License. Prompt Guard 2 22M shows that a DeBERTa-xsmall multi-language classifier is viable, but it covers prompt injection, not routing, and is under the Llama 4 license. vLLM Semantic Router uses base-size ModernBERT classifiers that take 9–14 ms each on GPU, which is too heavy for low-end CPU.

### Cited Findings
- **NVIDIA prompt-task-and-complexity-classifier**
  - Architecture: DeBERTa-v3-base backbone, 0.2B parameters, FP32 safetensors
  - Heads: task_type (11 classes), creativity_scope, reasoning, contextual_knowledge, number_of_few_shots, domain_knowledge, no_label_reason, constraint_ct
  - 10-fold top-1 accuracy: task 0.981, reasoning 0.997, creativity 0.996, constraints 0.991, domain knowledge 0.937
  - Training data: 4,024 human-annotated English prompts. English only. NVIDIA Open Model License, commercial use allowed.

  — [HF card](https://huggingface.co/nvidia/prompt-task-and-complexity-classifier); [NGC](https://catalog.ngc.nvidia.com/orgs/nvidia/nemo/models/prompt-task-and-complexity-classifier)
- The Hugging Face card (v1.1) and the NGC page describe the task list and complexity scheme somewhat differently — [NGC](https://catalog.ngc.nvidia.com/orgs/nvidia/nemo/models/prompt-task-and-complexity-classifier)
- **Llama Prompt Guard 2 22M**
  - Architecture: DeBERTa-v3-xsmall backbone, 22M backbone parameters, 70.8M total
  - Results: AUC 0.995 in English and 0.942 multilingual (8 languages, without Turkish); recall 88.7% at 1% false-positive rate
  - Latency: 19.3 ms on an A100 at 512 tokens
  - Lacks multilingual pretraining. Llama 4 Community License ("Built with Llama" attribution).

  — [HF card](https://huggingface.co/meta-llama/Llama-Prompt-Guard-2-22M)
- **vLLM Semantic Router**
  - Uses ModernBERT classifiers for intent, jailbreak and PII, run in parallel, with LoRA adapters over ModernBERT-base/RoBERTa-base/BERT-base
  - GPU classification takes 9–14 ms per classifier for prompts of 512 tokens or fewer
  - Training data includes MMLU-Pro (about 12k samples across about 14 domains) and Presidio PII (about 50k token-level examples)
  - Routing cut response latency by 47.1% on MMLU-Pro with Qwen3-30B

  — [When to Reason: Semantic Router for vLLM](https://arxiv.org/pdf/2510.08731); [arXiv 2603.12646](https://arxiv.org/pdf/2603.12646); [HF org](https://huggingface.co/llm-semantic-router); [Red Hat](https://developers.redhat.com/index%2Ephp/articles/2025/09/11/vllm-semantic-router-improving-efficiency-ai-reasoning)
- Learned routers do not always help: a 2026 paper reports dynamic LLM routers are "often misguided" — [arXiv 2610.02762](https://arxiv.org/pdf/2610.02762)

### Inferences
- The NVIDIA classifier's near-perfect heads were trained and tested on 4k prompts from one annotation scheme. Expect lower accuracy on assistant traffic. Its reasoning head could serve as a teacher signal for English, but not as a shipped Turkish component.
- No permissively licensed, multilingual (Turkish-capable), sub-100 MB classifier for "needs thinking / tool group / memory-worthy / dissatisfaction" was found. The decider will need to be trained.

### Gaps
- I did not retrieve the size or license of RouteLLM's BERT router or Katanemo's smaller routers. The Arch-Router size (1.5B) is as stated in the task.
- I found no CPU latency for the NVIDIA classifier.

## How should a 20–100M student be distilled from a large teacher for multi-task routing?

### Takeaway
Use a large model (or the user's 4B/9B chat model offline) to label tens of thousands of prompts, then fine-tune one small encoder with one head per decision. The published guard-distillation recipe used about 97k teacher-labelled prompts for 7 classes and reached teacher parity on CPU. The intent literature shows strong results from 10 examples per class (with a good sentence encoder or SetFit) up to full datasets of 10k+.

### Cited Findings
- About 97k teacher-labelled prompts from 24 datasets, then students down to encoder size at about 24 ms CPU, matching an 8B teacher within confidence intervals — [arXiv 2608.21570](https://arxiv.org/abs/2608.21570)
- The NVIDIA classifier reached about 0.94–0.997 per-head accuracy with 8 heads on one shared encoder, from only 4,024 labelled prompts — [HF card](https://huggingface.co/nvidia/prompt-task-and-complexity-classifier)
- With 10 examples per class, frozen USE+ConveRT reached 85.2% on Banking77 (77 classes) and 93.3% on CLINC150. Full data (about 100+ per class) gave 93.4% and 97.2% — [Casanueva et al.](https://ar5iv.labs.arxiv.org/html/2003.04807)
- SetFit at 8–16 shots per class reached 77.9–82.6% on Banking77 — [arXiv 2311.06102](https://arxiv.org/pdf/2311.06102.pdf)
- A Bank of England working paper (2025) found that penalised logistic regression on a small LLM's embeddings equals or beats a large LLM in the "tens-of-shot" regime across 17 sentence-classification tasks — [BoE working paper](https://www.bankofengland.co.uk/-/media/boe/files/working-paper/2025/improving-text-classification-logistic-regression-llms-tens-of-shot-classifiers.pdf)

### Inferences
- Coarse heads (yes/no thinking, 3–4 thinking levels, memory-worthy yes/no, dissatisfaction yes/no) are low-class-count tasks. A few thousand teacher-labelled examples per head, balanced across English and Turkish, is likely enough for a fine-tuned encoder. Tool-group selection is multi-label and will need more, with representative coverage of each group.
- Labelling once and training several heads on the same prompts is cheap, because the teacher can emit all labels in one call.

### Gaps
- I found no paper that directly measures sample counts per head for multi-task prompt routing in a non-English language.

## Is the already-loaded chat model a zero-memory alternative?

### Takeaway
It can work, but only while the model is awake, and not for free in latency. Linear probes on a 7–8B model's hidden states roughly match fine-tuned 100M BERTs on pattern tasks, and they win on knowledge-heavy tasks such as hallucination detection. Zero-shot forced-choice answers from the model are clearly worse than both. Probes can predict difficulty and reasoning length before generation. Because the probe reads the prompt prefill the chat model computes anyway, it adds little cost when the chat model is running. It fails entirely when the model is asleep or unloaded.

### Cited Findings
- Accuracy (%), fine-tuned BERT-like models (about 100–125M) vs hidden-state probes on Qwen2.5-7B/LLaMA-3-8B vs zero-shot querying (May 2025):

  | Dataset | Fine-tuned BERT-like | Best probe (SAPLMA) | Zero-shot LLM |
  |---|---|---|---|
  | Implicit hate base | 87.4–89.6 | 83.2 | 72.8 |
  | LegalText | 93.3–96.0 | 92.3 | 80.3 |
  | MaliciousCode | 99.3–99.7 | 99.7 | 96.1 |
  | Hallucination | 65.2–75.7 | 89.3 | 85.7 |

  The paper concludes: "BERT-like models excel in pattern-driven tasks, while LLMs dominate those requiring deep semantics or world knowledge" — [arXiv 2505.18215](https://arxiv.org/html/2505.18215v1)
- Linear probes on pre-generation activations predict whether the model will solve a problem. Probe-guided routing matched high-compute accuracy at 40% lower cost. Probe reliability falls with extended test-time compute (Feb 2026, ICLR 2026) — [LLMs Encode Their Failures](https://arxiv.org/html/2602.09924)
- Lightweight predictors on intermediate hidden states estimate the number of reasoning tokens a problem needs before generation, used to allocate token budgets — [Predictive Scheduling](https://arxiv.org/html/2602.01237)
- Problem difficulty is linearly decodable from final-token representations. Response length is a misleading difficulty proxy — [arXiv 2510.05969](https://arxiv.org/pdf/2510.05969v2). Human-rated difficulty is strongly linearly decodable from activations, LLM-rated difficulty much less so — [arXiv 2510.18147](https://arxiv.org/pdf/2510.18147.pdf)
- Probes on activations came close to fine-tuned models on ESG classification (0.922 vs 0.934; 0.864 vs 0.897) — [arXiv 2608.07208](https://arxiv.org/pdf/2608.07208)
- Caveat: first-token probes in multi-label output mainly capture the first label — [arXiv 2505.17510](https://arxiv.org/pdf/2505.17510)

### Inferences
- For the "how much thinking" decision specifically, a probe on the chat model's own prefill is the best-supported option in the literature. It measures the model's own difficulty, not a proxy.
- llama-server does not expose hidden states over its OpenAI-compatible API. Probing would need the llama.cpp embeddings endpoint (pooled last-layer states, a separate pass) or a custom build, and oMLX would need its own path. The "zero extra memory" saving costs an extra prefill unless the prompt cache is reused.
- Decisions needed while the model sleeps (memory-worthiness after the fact, dissatisfaction in the next message, whether to wake the model at all) still need a standalone tiny model or rules. A hybrid seems natural: a tiny encoder for always-on decisions, and an optional probe on the chat model for thinking budget.

### Gaps
- I found no measurements on a 4B model, or on Qwen3.5-4B, of probe accuracy for thinking-needed or tool-group decisions.
- I found no published latency for llama.cpp's embedding/hidden-state extraction on the same server.

## How far behind are non-neural baselines (fastText, TF-IDF + LR, char n-grams)?

### Takeaway
On short-text classification, fine-tuned BERT is typically only 1–2 points ahead of fastText, and the two are often tied on long text. fastText degrades less with small training sets. At about 1–5 MB and sub-millisecond inference, fastText or char n-gram + LR gives by far the best accuracy per MB/ms, and is a strong first stage or fallback. It is weak on the deeper semantic decisions (whether something is worth remembering, implicit dissatisfaction).

### Cited Findings
- Fine-grained tweet classification: fastText 69.43%, BERT-base 70.86%, BERT-large 71.34% — [SmokEng](https://arxiv.org/pdf/1910.05598)
- Safeguarding reports: BERT beat fastText on short sentences, but on long sentences the difference was under 1%. BERT is more sensitive to training-set size than fastText or linear baselines — [arXiv 2010.14584](https://arxiv.org/pdf/2010.14584)
- Contextual BERT embeddings beat fastText embeddings on all tasks in a 2024 Marathi study (news, sentiment, hate speech) — [arXiv 2411.17661](https://arxiv.org/html/2411.17661v1)
- An informal healthcare chatbot comparison preferred fastText over BERT for medical intent classification. Numbers were not visible and the source is a blog — [Medium/Zana](https://medium.com/zana-ai/language-models-for-intent-classification-in-healthcare-chatbots-bert-or-fasttext-7370b65cee0b)
- The guard-distillation study included lexical and shallow students in its fleet. Students as a group matched the 8B teacher on adversarial text, but per-student numbers were not visible — [arXiv 2608.21570](https://arxiv.org/abs/2608.21570)

### Inferences
- A cascade is likely the best choice for accuracy per ms:
  1. rules and fastText or char n-gram LR for clear cases: small talk, arithmetic, explicit "wrong", "yanlış", "not what I asked"
  2. a fine-tuned tiny encoder only when confidence is low
- Char n-grams handle Turkish agglutination better than word-level fastText without subword features. fastText's subword n-grams partly address this.

### Gaps
- I found no published fastText or char n-gram numbers on CLINC150/Banking77-style intent sets, or on Turkish intent data, in this session.
- I found no direct measurement of fastText model size after quantization (`-qnorm`, `cutoff`) for a multi-head setup. The 1–5 MB range is a common expectation, not verified here.
