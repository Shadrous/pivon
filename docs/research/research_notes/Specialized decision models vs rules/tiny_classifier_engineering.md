# Tiny, hyper-specialized text/trajectory classifiers for on-device use

Research date: 2026-11-20. Scope: which model family and training approach gives the best accuracy per unit of effort for small multi-label decisions ("needs reasoning?", "save a memory note?", "did the agent succeed?") inside a Rust desktop app on CPU (Windows 16 GB, M1 16 GB) where an EmbeddingGemma 768-dim embedding server already runs locally. About 21 searches and fetches; many sources were read as abstracts or summaries, not full text, so per-number caveats are noted.

## 1. From scratch vs fine-tuning a small encoder vs a head on frozen embeddings (data needs, accuracy gaps)

### Takeaway
At hundreds of labels, a linear head (logistic regression) on a good frozen embedding, or SetFit (a contrastive fine-tune plus the same logistic head), gets close to fully fine-tuned encoders and can match GPT-4 zero-shot with about 60–75 labels per class. Full fine-tuning of an encoder (DeBERTa-v3, ModernBERT, MiniLM) pulls ahead once you have thousands of clean labels. Training from random init only competes when the data is small and simple (fastText-style bag of n-grams). It is not worth it when a pretrained embedder is already running.

### Cited Findings
- Penalised (ridge) logistic regression on frozen LLM embeddings (Llama2-7B, 4096-dim) averaged about 0.80 accuracy at 100 samples over 17 classification tasks with 2–4 classes, against 0.77 for GPT-4 zero-shot. It reached 0.83 at 400 samples. 60–75 labelled samples per class were usually enough to beat GPT-4. GPT-4 was a statistically clear winner on 3 of 17 tasks, the linear probe on 7 — [Buckmann & Hill, Bank of England / arXiv 2408.03414 (2024/2025)](https://arxiv.org/html/2408.03414v2)
- In the same study, dedicated sentence embedders (bge-large-en-v1.5, 1024-dim; OpenAI ada2) were generally weaker than the probe on Llama2 embeddings, especially at small sample sizes. Llama2-13B and Zephyr-3B gave similar results, so the size of the embedding model mattered little once the head was trained. A 10-dim PCA plus regularised head trained on 30 examples matched GPT-4 on Financial Phrases — [arXiv 2408.03414](https://arxiv.org/html/2408.03414v2)
- Fitting logistic regression on 2,000 frozen BERT representations takes about 0.2 s, against nearly two hours to fine-tune the whole BERT — [arXiv 2402.15613 (2024)](https://arxiv.org/html/2402.15613v1)
- SetFit, with 8 labels per class on Customer Reviews sentiment, is competitive with RoBERTa-large fine-tuned on the full 3k-example training set. It matches T-Few 3B at 8 shots. Training takes 30 s on a V100 (~$0.025), against 11 min on an A100 for T-Few (~$0.70). Its default head is scikit-learn logistic regression — [HF SetFit blog (2022)](https://huggingface.co/blog/setfit); [SetFit docs](https://huggingface.co/docs/setfit/conceptual_guides/setfit)
- On the RAFT few-shot benchmark: T-Few 11B 75.8, human 73.5, SetFit (RoBERTa-large, 355M) 71.3, PET 69.6, SetFit (MPNet, 110M) 66.9, GPT-3 62.7. SetFit beat GPT-3 on 7 of 11 tasks while being about 1600x smaller — [HF SetFit blog](https://huggingface.co/blog/setfit); [SetFit paper arXiv 2209.11055](https://arxiv.org/pdf/2209.11055)
- Distilling a SetFit model into a smaller student gave up to a 123x speed-up (the blog gives no accuracy cost) — [HF SetFit blog](https://huggingface.co/blog/setfit)
- Anecdote: one user got random accuracy from normal fine-tuning at small sample sizes, while SetFit behaved sensibly — [HF forum](https://discuss.huggingface.co/t/few-shot-learning-vs-fine-tuning/41024)
- fastText with domain-specific word embeddings performs equal to or better than BERT when training sets are small, and BERT wins with large training sets — [Edwards et al., COLING 2020](https://aclanthology.org/2020.coling-main.481). BERT did worse than baseline on a very small training set while fastText matched it, and BERT improved quickly with more data — [arXiv 2010.14584](https://arxiv.org/pdf/2010.14584). On a fine-grained social-media task: fastText 69.43%, BERT-base 70.86%, BERT-large 71.34% — [SmokEng arXiv 1910.05598](https://arxiv.org/pdf/1910.05598)
- DeBERTa-v3 beats ModernBERT on accuracy and sample efficiency when both are trained on the same data, while ModernBERT has significantly faster training and inference — [arXiv 2504.08716 / IJCNLP-AACL 2025](https://arxiv.org/html/2504.08716v2)
- ModernBERT-base has 22 layers and 149M parameters; large has 28 layers and 395M. Native 8,192-token context against 512 for most encoders. ModernBERT-large is second only to DeBERTa-v3-large on GLUE — [ModernBERT blog (Dec 2024)](https://huggingface.co/blog/modernbert); [arXiv 2412.13663](https://arxiv.org/html/2412.13663v2)

### Inferences
- For Piertanova, the cheapest strong baseline is ridge or L2-logistic regression on the EmbeddingGemma 768-dim vectors the app already computes. Expect GPT-4-zero-shot-level accuracy on simple 2–4-way decisions at about 50–100 labels per class, if the embedding captures the relevant signal. (Inference: the BoE result used 4096-dim decoder embeddings, which beat 1024-dim sentence embedders. EmbeddingGemma is a sentence embedder, so its probe may land nearer the bge result. Verify on our own data.)
- Sentence embedders are trained for topical similarity. Decisions that hinge on structure ("did the tool call fail?", "is there a pending action?") may not be linearly separable in that space. For such decisions, hand-engineered trajectory features (tool error counts, turn count, finish_reason) concatenated with the embedding will likely help more than a bigger encoder.
- Rough data ladder: under 100 labels, use rules, an LLM, or a head on frozen embeddings. 100–1,000, use a frozen-embedding head or SetFit. 1,000–10,000+, fine-tune DeBERTa-v3-xsmall/small or MiniLM. From scratch only for fastText-like n-gram models when latency must be microseconds and the input is short and lexical.

### Gaps
- No single study compares from-scratch, frozen-head, SetFit and full fine-tuning at matched label counts on agent-trajectory data. The ACL 2024 low-budget study ([2024.insights-1.3](https://aclanthology.org/2024.insights-1.3.pdf)) plots this for 100–900 samples, but I did not extract its numbers.
- No published linear-probe benchmark for EmbeddingGemma on classification decisions of this type was found (MTEB classification scores were not checked).

## 2. Distilling LLM-judge labels into small classifiers; teacher-label noise

### Takeaway
Labels from a strong teacher give near-gold students on easy binary tasks. Labels from a small teacher (3–7B, which is what runs locally) can lose 5–30 accuracy points on harder or multi-class tasks and make training unstable. Cheap fixes (dropping the most uncertain labels) recover little. Replacing labels whose predictions flip across prompt variants, or having humans check them, recovers more.

### Cited Findings
- RoBERTa-base trained on 5k labels from Qwen2.5-Instruct 3B / 7B (three-shot), against gold labels: IMDB 93.33/92.95 vs 93.84; e-commerce 4-class 66.05/92.74 vs 96.26; Manifestos 66.02/71.51 vs 83.56; toxic 86.86/83.89 vs 91.13. Run-to-run agreement on Manifestos (Krippendorff α) fell from 84.3 with gold to 52.7 (3B) and 43.8 (7B) — [Lu & Smith, arXiv 2504.15432 (Apr 2025)](https://arxiv.org/html/2504.15432v1)
- Mitigations in that paper (7B teacher): replacing the 5–25% highest-entropy LLM labels with gold "does not work well" (Manifestos 71.06). A consistency ensemble, which replaces labels that flip across demonstration sets with human labels, reached e-commerce 95.14, Manifestos 81.58 and toxic 89.17, at the cost of multiple teacher runs. The paper says both recover only 60–75% of the gap and do not cure instability or early plateaus — [arXiv 2504.15432](https://arxiv.org/html/2504.15432v1)
- Contrasting result: across 14 tasks, classifiers fine-tuned on LLM (GPT-4-class) labels performed comparably to those fine-tuned on human labels — [Pangakis & Wolken, NLP+CSS 2024](https://aclanthology.org/2024.nlpcss-1.9/)
- RED-CT: BERT on LLM labels, plus confidence-informed sampling for human review and soft labels, beat the raw LLM labels in 7 of 8 tests — [arXiv 2408.08217 (2024)](https://arxiv.org/html/2408.08217v1)
- Confident learning (cleanlab) estimates the joint distribution of noisy and true labels from out-of-sample predicted probabilities and prunes likely label errors. It needs no hyper-parameters by default, beat seven noisy-label methods on CIFAR, and improved Amazon Reviews sentiment classification. The reported downstream gains are "moderate" — [Northcutt et al., arXiv 1911.00068](https://arxiv.org/pdf/1911.00068)
- RouteLLM trained routers (matrix factorisation, a BERT classifier, a causal LLM classifier) on Chatbot Arena human preferences. Data augmentation with GPT-4-judge labels "significantly" improved all architectures: matrix factorisation reached 95% of GPT-4 quality with 26% GPT-4 calls, and 14% with augmentation — [RouteLLM, arXiv 2406.18665 / ICLR 2025](https://arxiv.org/html/2406.18665v4); [LMSYS blog (Jul 2024)](https://lmsys.org/blog/2024-07-01-routellm/)
- Hybrid-LLM trained a BERT router on synthetic preference labels (BARTScore on MixInstruct) — [RouteLLM paper](https://arxiv.org/html/2406.18665v4)

### Inferences
- If Piertanova distils labels from its own local Qwen3.5-4B, expect the Lu & Smith 3B–7B regime: fine on easy binary decisions, risky on nuanced or multi-class ones. Labelling offline with a stronger teacher (a larger model or a frontier API used only at build time, never at decision time) plus a small human-checked gold set is the safer recipe.
- A practical pipeline: (1) teacher labels each example under 3–5 prompt variants; (2) keep unanimous labels, send flips to a human or drop them; (3) run cleanlab on cross-validated head probabilities; (4) keep a human-labelled held-out set of a few hundred for calibration and evaluation. This follows the paper's consistency ensemble, the better of its two fixes.
- The eval harness's existing outcome labels (missed_call, over_calling, no_answer, etc.) are deterministic rather than LLM-judged, so they are a cleaner source for "did the agent succeed?" labels than any teacher.

### Gaps
- No reliable figure was found for how noisy Prometheus-style judge labels are on agent-trajectory success when distilled into a classifier.
- The size of the cleanlab gain for small text classifiers trained on LLM labels was not found.

## 3. Multi-head models, calibration, abstention and fallback

### Takeaway
One shared encoder with several small heads is proven practice: NVIDIA's prompt task and complexity classifier has 8 heads on DeBERTa-v3-base and reaches 0.94–0.997 accuracy per head from about 4k human-labelled prompts. Temperature scaling is the standard cheap fix for transformer over-confidence. Abstention thresholds then send uncertain cases to rules or the LLM.

### Cited Findings
- NVIDIA prompt-task-and-complexity-classifier: DeBERTa-v3-base, mean pooling, 512 tokens, one network with heads for task type (11 classes), creativity, reasoning, contextual knowledge, number of few-shots, domain knowledge, no-label reason and constraint count. Trained on 4,024 human-annotated English prompts. 10-fold CV top-1 accuracy: task 0.981, creativity 0.996, reasoning 0.997, contextual knowledge 0.981, few-shots 0.979, domain knowledge 0.937, constraints 0.991 — [HF model card](https://huggingface.co/nvidia/prompt-task-and-complexity-classifier); [NVIDIA blog](https://developer.nvidia.com/blog/enhance-your-training-data-with-new-nvidia-nemo-curator-classifier-models)
- NVIDIA domain classifier: DeBERTa-v3-base, 26 classes, trained in multiple rounds on Wikipedia and Common Crawl labelled with pseudo-labels and Google Cloud API (i.e. teacher-labelled) — [NGC card](https://catalog.ngc.nvidia.com/orgs/nvidia/teams/nemo/models/domain-classifier); [HF](https://huggingface.co/nvidia/domain-classifier)
- Luna-2 (2026) runs many judge metrics as LoRA adapters or small heads over one shared small decoder model — [arXiv 2602.18583](https://www.arxiv.org/pdf/2602.18583)
- Temperature scaling (one scalar on logits) is "widely effective" for in-domain calibration of BERT/RoBERTa, and BERT improves especially strongly — [Desai & Durrett, Calibration of Pre-trained Transformers, arXiv 2003.07892](https://arxiv.org/pdf/2003.07892)
- Temperature scaling is recommended as a post-hoc uncertainty method, with selective prediction used to avoid uncertain test points — [arXiv 2210.04714 (2022)](https://arxiv.org/pdf/2210.04714v2.pdf). Selective calibration as a separate objective — [Calibrated Selective Classification, arXiv 2208.12084](https://arxiv.org/pdf/2208.12084)
- Example coverage trade-off: in a 2025 medical QA system, a 0.7 threshold cut coverage from 0.541 to 0.100 while raising accuracy on the answered items — [arXiv 2511.16625](https://arxiv.org/pdf/2511.16625)

### Inferences
- Architecture for Piertanova: one shared input representation (EmbeddingGemma vector plus trajectory features), with one logistic head per decision. Each head gets its own temperature (or Platt scaling) fitted on held-out data, and two thresholds: act if p > hi, do not act if p < lo, otherwise fall back to the current rule, or ask the LLM where latency allows. This keeps the classifier advisory and matches the project rule that routing is not a permission boundary.
- Heads on a frozen embedding are independent, so adding a decision means training one more 769-weight vector. There is no shared fine-tuned encoder to re-validate.
- Report coverage and accuracy-at-coverage per head in the eval harness, not just accuracy.

### Gaps
- No direct risk-coverage measurements for small encoders with temperature scaling on short agent decisions were found.

## 4. CPU inference cost, Rust runtimes and file sizes

### Takeaway
A linear head on an existing embedding costs essentially nothing (a 768-element dot product per head). The real cost is the embedding call the app already makes. Small encoders run on CPU in about 1–2 ms for MiniLM-L6 class and tens to hundreds of ms for base-size DeBERTa at 512 tokens. In Rust, `ort` (ONNX Runtime) is the fastest and most proven on CPU; `candle` is pure Rust and simpler to ship but slower in at least one production comparison.

### Cited Findings
- all-MiniLM-L6-v2 single-query latency: about 1–2 ms p50 across sequence lengths with ort fp32 (or llama-cpp-2), on a self-published reproducible harness. ARM NEON fp32 is "very competitive" on Apple Silicon. Treat as indicative — [rust-embedding-bench](https://awesome.ecosyste.ms/projects/github.com%2Fjerrythomas%2Frust-embedding-bench)
- Manticore (production search engine) moved from Candle to ONNX Runtime and found the ONNX path a noticeable improvement on the same MiniLM-L12 weights. ORT's intra-op thread pool spins between dispatches by default, which wastes CPU at low load (relevant for an idle desktop app; configure spinning off) — [Manticore dev.to post](https://dev.to/sanikolaev/14-faster-embeddings-how-we-rebuilt-the-onnx-path-in-manticore-4eom)
- Qdrant's Rust ort cross-encoder on an M4 Max: p99 1.20 ms per document, against 1.64 ms for fastembed and 1.72 ms for sentence-transformers. Only about 1.1x faster than Python at the median on a small reranker — [Qdrant blog](https://qdrant.tech/blog/oxidizing-cross-encoders/)
- On CPU (AMD EPYC 7453), a DeBERTa candidate-selection step took about 916 ms per turn against 186 ms for MiniLM (a retrieval-style task over many candidates, not single classification) — [WebLINX, arXiv 2402.05930](https://arxiv.org/pdf/2402.05930)
- Zero-shot NLI-style DeBERTa classification on CPU scales linearly with labels: 1,714 ms at 5 labels, 6,758 ms at 20, against about 130–140 ms for a single-pass GLiClass — [GLiNER2, arXiv 2507.18546](https://arxiv.org/pdf/2507.18546). Supervised heads avoid the per-label pass.
- ModernBERT's speed depends on Flash Attention and unpadding. On Apple MPS it was slower than DeBERTa-v3 (about 120 vs 150 docs/s), because backends without Flash Attention need padding — [HF discussion](https://huggingface.co/answerdotai/ModernBERT-base/discussions/47)
- Llama Prompt Guard 2 on an A100 at 512 tokens: 22M (DeBERTa-xsmall) 19.3 ms, 86M (mDeBERTa-base) 92.4 ms — [HF model card](https://huggingface.co/meta-llama/Llama-Prompt-Guard-2-22M)
- Positioning: ONNX Runtime for production inference, Candle for serverless, edge and WASM — [dev.to guide](https://dev.to/mayu2008/building-sentence-transformers-in-rust-a-practical-guide-with-burn-onnx-runtime-and-candle-281k). `ort` can also wrap candle or tract as alternative backends ("ort-candle", "ort-tract") — [ort docs](https://docsearch.algolia.com/mcp/docs/repo/pykeio/ort)

### Inferences
- A head on EmbeddingGemma adds microseconds and no new model file (768 floats plus a bias per head, a few KB of JSON/TOML). It can be implemented directly in Rust with no ML crate at all: inference is a dot product plus a sigmoid. Training in-app is a small L-BFGS or gradient-descent loop; `linfa-logistic` or `smartcore` would also work, but neither is needed.
- A separate fine-tuned encoder (e.g. DeBERTa-v3-xsmall, 22M backbone, roughly 70M with embeddings per the HF sidebar) would add a dependency (ort with ONNX Runtime shared libraries, or candle), a model file of roughly 100–300 MB in fp32 (less if quantised), and a second CPU forward pass per decision. That is only worth it if the frozen-embedding head proves inadequate on held-out data.
- The ModernBERT speed advantage mostly disappears on CPU and Metal without Flash Attention, so DeBERTa-v3-xsmall/small or MiniLM are the better small-encoder candidates for this hardware.
- Caveat: the EmbeddingGemma server call (managed CPU llama.cpp) has its own latency, which was not measured here. If a decision must happen before an embedding exists (e.g. the routing decision on a new message), that latency is on the critical path.

### Gaps
- No head-to-head CPU latency for ModernBERT, DeBERTa-v3-small and MiniLM sequence classification on the same machine was found. No tract numbers were found.
- EmbeddingGemma CPU latency per short text on M1 or the Windows target was not found in public sources; measure locally.

## 5. Existing specialized small guard, judge and classifier models and how they were trained

### Takeaway
Production guards split into two families. Fine-tuned encoders (22M–440M: Prompt Guard, NVIDIA classifiers, Luna) are trained on mixes of public, synthetic and red-team data. Fine-tuned small decoders (1.5B–27B: Arch-Router, ShieldGemma, Granite Guardian, Luna-2) lean heavily on synthetic, LLM-generated or active-learning data. For narrow binary or few-way decisions, encoders reach high accuracy at a fraction of the cost.

### Cited Findings
- Prompt Guard 86M: fine-tuned from mDeBERTa-v3-base (86M backbone plus 192M embedding parameters), 3 classes (benign, injection, jailbreak), trained on open-source benign and malicious datasets plus synthetic injections and red-teaming data from earlier versions — [model card mirror](https://huggingface.co/Niansuh/Prompt-Guard-86M); [Azure catalog](https://ai.azure.com/catalog/models/Prompt-Guard-86M)
- Llama Prompt Guard 2: binary; 86M (mDeBERTa-base) and 22M (DeBERTa-xsmall). Modified energy-based loss (cross-entropy plus a penalty on large negative energy for benign prompts) to improve precision on out-of-distribution data. English AUC 0.995 (22M) vs 0.998 (86M); recall at 1% FPR 88.7% vs 97.5%; multilingual AUC 0.942 vs 0.995 — [HF model card](https://huggingface.co/meta-llama/Llama-Prompt-Guard-2-22M)
- Galileo Luna: 440M DeBERTa-v3-large NLI checkpoint fine-tuned with a token-level hallucination head for RAG. Reports beating GPT-3.5 and commercial evaluators with 97% lower cost and 91% lower latency, and handles up to 16k tokens — [arXiv 2406.00975 (2024; COLING 2025 industry)](https://arxiv.org/html/2406.00975v2). Luna-2 (2026) switched to a shared small decoder with LoRA adapters per metric — [arXiv 2602.18583](https://www.arxiv.org/pdf/2602.18583)
- ShieldGemma: Gemma 2 at 2B/9B/27B; training data "primarily synthetic", with active learning to reduce human annotation and identity-category augmentation — [arXiv 2407.21772 (2024)](https://arxiv.org/html/2407.21772v1); [model card](https://ai.google.dev/gemma/docs/shieldgemma/model_card)
- IBM Granite Guardian: 2B and 8B from Granite 3.0; human-annotated data from diverse annotators plus synthetic data for jailbreaks and RAG risks — [arXiv 2412.07724 (Dec 2024)](https://arxiv.org/html/2412.07724v2)
- Arch-Router: 1.5B (Qwen2.5-1.5B base) that matches queries to user-written domain/action policies, trained from a two-phase data-creation pipeline. Reports beating top proprietary LLMs by 7.71% on average, including multi-turn conversations — [arXiv 2506.16655 (Jun 2025)](https://arxiv.org/html/2506.16655v1); [HF](https://huggingface.co/katanemo/Arch-Router-1.5B)
- NVIDIA prompt task and complexity classifier (human labels, 4k prompts, multi-head DeBERTa-v3-base) and domain classifier (pseudo-label and API teacher labels) — see section 3.

### Inferences
- The closest analogue to "needs reasoning?" is NVIDIA's reasoning head (0.997 CV accuracy from about 4k human-labelled prompts on DeBERTa-v3-base). It shows the decision is learnable by a small encoder. Whether a frozen EmbeddingGemma head gets near that is untested.
- Decoder-based guards (1.5B+) would compete with the chat model for memory on a 16 GB machine and are out of scope for per-turn decisions.
- The 22M vs 86M Prompt Guard numbers suggest the smallest encoders lose little on in-distribution English (AUC 0.995 vs 0.998) but more at strict operating points and on shifted inputs. Strict thresholds need the bigger model or a fallback.

### Gaps
- The exact training-set sizes for Prompt Guard, ShieldGemma and Granite Guardian were not found in the sources read.
- No small (<100M) published "did the agent succeed?" trajectory classifier was found. Small reward models were not covered.

## 6. On-device and continual training from user data

### Takeaway
Training or recalibrating a linear head locally on frozen embeddings is cheap (sub-second for thousands of examples) and is the pattern federated and personalised learning research uses for frozen backbones. No source gives a "labels needed before beating the baseline" number for this exact setting. The BoE and SetFit results suggest tens to low hundreds per class.

### Cited Findings
- LR on 2,000 frozen BERT vectors trains in about 0.2 s — [arXiv 2402.15613](https://arxiv.org/html/2402.15613v1)
- Federated and personalised work keeps a frozen backbone and trains only per-client heads: one-vs-all linear probes on precomputed features to limit drift — [OvA-LP, arXiv 2511.05028](https://arxiv.org/pdf/2511.05028v1). Closed-form heads from aggregated statistics, fine-tuned locally without sending sensitive data — [Fed3R, IEEE Access 2025](https://iris.polito.it/retrieve/handle/11583/2998609/929919). With little local data, a linear head may be more appropriate than richer heads — [FiT, ICLR 2023, arXiv 2206.08671](https://arxiv.org/pdf/2206.08671)
- Tens-of-shot thresholds (60–75 per class beating GPT-4) — [arXiv 2408.03414](https://arxiv.org/html/2408.03414v2); 8 per class competitive for SetFit on simple sentiment — [HF SetFit blog](https://huggingface.co/blog/setfit)

### Inferences
- Suggested design: ship a global head trained offline (distilled or human-labelled data), then let the app keep a local residual or recalibration. Refit the temperature or bias first (one or two parameters, safe with tens of local labels). Retrain the full head only after a few hundred local labelled events, and keep the new head only if it beats the shipped head on a held-out slice of the user's own data. Implicit labels come from user actions: Save/Dismiss on memory suggestions, retries, thumbs, cancelled turns.
- This fits the project's privacy rules: vectors and labels stay in the local SQLite store, nothing leaves the machine, and a head is a few KB to version, back up and reset.
- Risk: implicit feedback is biased (users ignore suggestions rather than dismiss them). Treat ignored items as unlabelled, not negative.

### Gaps
- No published on-device study measuring how many user labels a locally retrained text-classification head needs to beat a shipped global head was found.
