# Tiny embedding backbones for a CPU "System 1" decision classifier

Scope: the smallest text embedders that could feed small linear/MLP heads (thinking need and depth, tool groups, memory-worthiness, dissatisfaction) on CPU with zero VRAM, ideally under ~10 ms and ~100 MB RAM, English + Turkish required. Research date 2026-11-20. Note on method: the live MTEB leaderboard could not be queried per language from this environment, so MASSIVE tr-TR numbers per model are mostly a gap (see below).

## 1. Static / distilled embeddings (Model2Vec, Sentence Transformers static, WordLlama)

### Takeaway
Static embeddings are the only family that clearly fits "<10 ms, <100 MB, CPU, zero VRAM" with room to spare. English potion models match or beat all-MiniLM-L6-v2 on MTEB *classification* (71.7 vs 69.25) while losing ~4 points on pair classification; the two multilingual static models (potion-multilingual-128M, static-similarity-mrl-multilingual-v1) reach ~87–96% of multilingual-e5-small on classification/pair classification. Only static-similarity-mrl-multilingual-v1 explicitly lists Turkish.

### Cited Findings
**English Model2Vec (potion-base family, distilled from bge-base-en-v1.5)**
- Parameter counts: potion-base-2M 1.8M, potion-base-4M 3.7M, potion-base-8M 7.5M (32M model also exists) — [MinishLab model2vec README / PyPI](https://github.com/MinishLab/model2vec); [PyPI model2vec 0.6.0](https://www.pypi.org/project/model2vec/0.6.0)
- Average MTEB: 2M 47.55 (85.21% of all-MiniLM-L6-v2), 4M 50.01 (89.63%), 8M 51.32, 32M 52.83; all-MiniLM-L6-v2 55.80 in the same table — [potion-base-4M card](https://huggingface.co/minishlab/potion-base-4M); [potion-base-2M README](https://huggingface.co/tokiers/potion-base-2M/blob/main/README.md)
- English MTEB results table (Avg / Classification / PairClassification): all-MiniLM-L6-v2 55.93 / 69.25 / 82.37; potion-base-32M 52.13 / **71.70** / 78.17; potion-base-8M 51.08 / **70.34** / 76.62; M2V_base_output 47.96 / 66.84 / 74.90; GloVe-300d 45.82 / 62.73 / 72.48 — [Model2Vec results README](https://github.com/MinishLab/model2vec/blob/main/results/README.md)
- Retrieval: all-MiniLM-L6-v2 42.92, potion-retrieval-32M 35.06, static-retrieval-mrl-en-v1 34.95, potion-base-32M 32.67 — [Model2Vec results README](https://github.com/MinishLab/model2vec/blob/main/results/README.md)
- On-disk size: "best model is just ~30 MB on disk, smallest just ~8 MB"; newer releases are 50% of original size and "can be quantized to int8 to be 25% of the size, without loss of performance" (vendor claim) — [PyPI model2vec](https://www.pypi.org/project/model2vec/0.6.0)

**Multilingual Model2Vec: potion-multilingual-128M**
- Hub lists ~0.1B params (F32), 256-dim output, "trained on 101 languages"; Turkish not named on the card — [potion-multilingual-128M card](https://huggingface.co/minishlab/potion-multilingual-128M)
- MMTEB: Mean(Task) 47.31, Mean(TaskType) 40.40, **Classification 52.36**, **PairClassification 71.39**, MultilabelClassification 15.95, STS 61.23, Retrieval 37.86; reaches 90.86% of LaBSE (52.07 mean; LaBSE classification 54.60, pairclass 75.97) — [card](https://huggingface.co/minishlab/potion-multilingual-128M); [results README](https://github.com/MinishLab/model2vec/blob/main/results/README.md)

**Sentence Transformers static models (blog published 2025-01-15)**
- static-retrieval-mrl-en-v1: 107,419 sentences/s on CPU vs all-MiniLM-L6-v2 1,739, bge-small-en-v1.5 888, gte-tiny 1,752, all-mpnet-base-v2 270 (NanoBEIR encode benchmark) — [HF blog: static embeddings](https://huggingface.co/blog/static-embeddings)
- static-similarity-mrl-multilingual-v1: ~125x faster on CPU and ~10x on GPU than multilingual-e5-small; relative to multilingual-e5-small averaged over evaluated languages: STS 92.3%, **Pair classification 95.52%**, **Classification 86.52%** — [HF blog](https://huggingface.co/blog/static-embeddings); [model card](https://huggingface.co/sentence-transformers/static-similarity-mrl-multilingual-v1)
- Architecture is a single `EmbeddingBag(105879, 1024, mode='mean')`, Matryoshka-trained at 1024/512/256/128/64/32; 51 languages listed **including `tr`**; tokenizer bert-base-multilingual-uncased; card says not intended for retrieval — [model card](https://huggingface.co/sentence-transformers/static-similarity-mrl-multilingual-v1)
- MMTEB: static-similarity-mrl-multilingual-v1 Mean(Task) 47.24, Classification 48.60, PairClassification 74.34 (vs potion-multilingual-128M 52.36 / 71.39) — [Model2Vec results README](https://github.com/MinishLab/model2vec/blob/main/results/README.md)

**Classifier heads on static embeddings (Model2Vec benchmark)**
- Across 14 datasets with 1000 training examples each: model2vec + logistic regression avg 77.9, model2vec full fine-tune 79.2, SetFit (all-MiniLM-L6-v2 based) 82.6; throughput 17,925 / 24,744 / 716 samples/s; full fine-tune "35x faster than setfit on CPU" — [Model2Vec results / PR #186](https://github.com/MinishLab/model2vec/pull/186/files)
- Another table in the same results page: tfidf 93,718, fasttext 96,288, model2vec+logreg 32,869, model2vec full finetune 81,018, setfit 1,010, minilm full finetune 274 samples/s — [results README](https://github.com/MinishLab/model2vec/blob/main/results/README.md)

### Inferences
- RAM estimate (my arithmetic, not a published figure): static-similarity-mrl-multilingual-v1 at full 1024 dims is ~108M floats ≈ 430 MB f32; truncated to 256 dims ≈ 27M floats ≈ 108 MB f32 or ≈ 27 MB int8; to 128 dims ≈ 14 MB int8. potion-multilingual-128M (~128M F32 values at 256 dims ⇒ ~500k-token vocab) is ≈ 500 MB f32 / ≈ 128 MB int8 unless the vocabulary is trimmed. So the multilingual static models fit under 100 MB only after truncation/int8 (and, for potion, possibly vocabulary trimming to EN+TR tokens).
- Latency: a static model is a tokenizer pass plus a mean of a few dozen rows; at ~100k sentences/s reported for the English static model, per-message cost is dominated by tokenization and is well under 1 ms. This leaves the whole ~10 ms budget for heads and even a second backbone.
- The ~4–8 point classification gap to a 100M transformer (86.5% of mE5-small) is averaged over generic MTEB tasks; short-intent tasks with a trained head may sit closer, but this was not found measured.
- Pair classification is relevant for "dissatisfaction" (compare previous answer and next user message); static-similarity-mrl-multilingual-v1 is stronger there (74.34) than potion-multilingual (71.39).

### Gaps
- No published per-model on-disk MB for potion-multilingual-128M or static-similarity-mrl-multilingual-v1; sizes above are computed.
- Whether potion-multilingual-128M's 101 languages include Turkish is implied, not stated on the card.
- WordLlama: not researched in depth (tool budget); no classification or Turkish data collected.
- potion-base-2M/4M classification-subscore numbers were not found (only averages).

## 2. Small transformer embedders (params, int8 size, CPU latency)

### Takeaway
Among transformers that cover Turkish, multilingual-e5-small (118M; int8 ≈ 120 MB) is the baseline that static models are measured against, with roughly 8–18 ms per short query on a server CPU (unit inferred). granite-embedding-97m-multilingual-r2 (May 2026, 384 dims, Turkish in its 52 trained languages) beats mE5-small on retrieval at similar throughput but publishes no classification scores. EmbeddingGemma-300M is the quality leader in this class and is already in the project, but it is ~2–3x larger and Google only claims <200 MB RAM and 15–22 ms on EdgeTPU.

### Cited Findings
- **multilingual-e5-small**: 118M params — [Granite R2 blog](https://huggingface.co/blog/ibm-granite/granite-embedding-multilingual-r2). Elastic's optimized (quantized, traced) build on Intel CPU: 0–50 chars 0.0181 → 0.00826, 50–100 chars 0.0275 → 0.0164, 100–150 chars 0.0366 → 0.0237 (unit unstated; consistent with seconds, i.e. ~8 ms for very short input after optimization); retrieval quality change mostly marginal (e.g. de +0.001, ru −0.006, ar −0.008 NDCG@10; Yoruba −0.073 outlier) — [elastic/multilingual-e5-small-optimized](https://huggingface.co/elastic/multilingual-e5-small-optimized)
- Turkish-trimmed vocab variants exist: alphaedge-ai/multilingual-e5-small-tur-32768 (no TR-MTEB scores on card) — [card](https://huggingface.co/alphaedge-ai/multilingual-e5-small-tur-32768)
- **granite-embedding-97m-multilingual-r2** (blog 2026-05-14): 97M params, 384 dims, 12 layers, pretrained on 200+ languages, explicit retrieval training on 52 languages incl. Turkish; MTEB Multilingual Retrieval 60.3 vs mE5-small 50.9 vs EmbeddingGemma-300m 62.5; "comparable throughput" to mE5-small; no Matryoshka on 97M; no classification scores; speeds measured on H100 only — [Granite R2 blog](https://huggingface.co/blog/ibm-granite/granite-embedding-multilingual-r2)
- Older granite-embedding-107m-multilingual covers only 12 languages (en, de, es, fr, ja, pt, ar, cs, it, ko, nl, zh) — **no Turkish**; superseded by R2 — [IBM model card](https://jp-tok.dataplatform.cloud.ibm.com/docs/content/wsj/analyze-data/fm-granite-107m-multilingual-model-card.html?context=wx); [Granite Embedding paper](https://arxiv.org/html/2502.20204v1)
- **EmbeddingGemma-300M** (paper 2025-09-24): ~308M params, 100+ languages, 768 dims with MRL to 512/256/128. MTEB Multilingual v2 mean: 768d 61.15, 512d 60.71, 256d 59.68, 128d 58.23; English v2: 69.67 / 69.18 / 68.37 / 66.66. QAT at 768d: Q8_0 60.93, Q4_0 60.62, mixed 60.69 (multilingual). No classification sub-scores on card — [google/embeddinggemma-300m](https://huggingface.co/google/embeddinggemma-300m)
- EmbeddingGemma: "<15 ms (256 input tokens) on EdgeTPU" and "sub-200MB RAM" with QAT — [Google Developers Blog](https://developers.googleblog.com/en/introducing-embeddinggemma/); current docs say <22 ms and describe EmbeddingGemma 2 (270M base, 8k context) — [ai.google.dev](https://ai.google.dev/gemma/docs/embeddinggemma)
- **English-only small transformers** (no Turkish): all-MiniLM-L6-v2 1,739 sent/s, bge-small-en-v1.5 888 sent/s, gte-tiny 1,752 sent/s on CPU (same benchmark where the English static model hit 107k) — [HF static embeddings blog](https://huggingface.co/blog/static-embeddings)
- **mmBERT-small** (Sept 2025 encoder, not an embedder by itself): 140M total params, 42M non-embedding, hidden 384, 22 layers, 1800+ languages; Turkish-trimmed variants 61–65% smaller exist — [mmBERT-small card](https://huggingface.co/jhu-clsp/mmBERT-small); [mmBERT paper](https://arxiv.org/abs/2509.06888); [alphaedge-ai/mmBERT-small-tur-16384](https://huggingface.co/alphaedge-ai/mmBERT-small-tur-16384)

### Inferences
- Most of a multilingual small transformer's parameters are the embedding table (mmBERT-small: 98M of 140M). Trimming the vocabulary to English+Turkish (as the alphaedge variants do) is the main lever to get a 100M-class multilingual transformer near ~50 MB int8 while keeping compute per token unchanged.
- On a 4–8 core laptop CPU, a 12-layer 384-dim encoder for a ~20-token message should land near the low tens of ms with ONNX int8, i.e. at or slightly over the 10 ms target; the static models are 1–2 orders faster. This must be measured on the M1 and a low-end x86 box.
- Piertanova already runs EmbeddingGemma 2 Q8_0 (310 MB) on CPU through llama.cpp for RAG. Reusing that server for the classifier costs no extra RAM when it is already loaded, but it is optional, lazily started and its per-request HTTP + 300M-forward latency will exceed 10 ms; it is a poor fit for an always-on System 1 path.

### Gaps
- No measured CPU latency per short query for granite-97m-r2, mmBERT-small, arctic-embed-xs/s, gte-small or EmbeddingGemma on a laptop CPU was found.
- Snowflake arctic-embed-xs/s, jina-embeddings-v3/v4 small, nomic, Qwen3-Embedding-0.6B, Ettin and paraphrase-multilingual-MiniLM-L12-v2 were not researched within the tool budget. Qwen3-Embedding-0.6B (600M) is in any case outside the size target.
- No dedicated mmBERT-based sentence-embedding model with published MTEB classification scores was found.

## 3. Does Matryoshka truncation or int8/binary quantization hurt classification much?

### Takeaway
For classification, dimension cuts are cheap and bit-width cuts below ~4 bits are expensive: 8-bit (int8) costs essentially nothing, binary/1-bit costs a lot. Matryoshka truncation to 256 dims costs ~1.5 points of overall MMTEB on EmbeddingGemma and <0.6% STS for the static multilingual model at 4x reduction.

### Cited Findings
- "Classification tends to place greater importance on bit-width than on dimensionality"; 8–32-bit settings degrade only slightly even at two dimensions, while 1–4-bit settings underperform even at 3584 dims; Qwen3-Embedding-8B head truncation: classification 89.51 → 89.26 at 1/128 size, 88.62 at 1/1024; robustness to truncation seen also in non-Matryoshka high-dim models (paper 2026-05-31; English MTEB; large models only; no pair classification) — [Kisako et al., arXiv:2606.01074](https://arxiv.org/html/2606.01074v1)
- Smaller (1024-dim) E5-large needed far more budget to keep 99% of classification (e.g. 1024 dims × 2 bits with head truncation) — [arXiv:2606.01074](https://arxiv.org/html/2606.01074v1)
- static-similarity-mrl-multilingual-v1: 2x/4x dimension reduction costs 0.15% / 0.56% on English STS; static-retrieval-mrl-en-v1 512 dims costs 1.47% NDCG@10 — [HF static embeddings blog](https://huggingface.co/blog/static-embeddings)
- EmbeddingGemma: multilingual MTEB 61.15 (768) → 59.68 (256) → 58.23 (128); Q4_0 QAT only −0.53 at 768 — [model card](https://huggingface.co/google/embeddinggemma-300m)
- Low-bit (BitNet-style) embeddings: classification, pair classification and STS are more stable than retrieval — [BitNet Text Embeddings, arXiv:2606.25674](https://arxiv.org/pdf/2606.25674)
- Model2Vec claims int8 quantization of the embedding table "without loss of performance" — [PyPI model2vec](https://www.pypi.org/project/model2vec/0.6.0)

### Inferences
- Use int8 tables/weights freely; avoid binary embeddings as classifier input. Truncating static-similarity-mrl-multilingual-v1 to 256 (or 128) dims is the cheapest way to hit the RAM target; the published STS loss suggests classification loss of about a point, but verify on our own labelled set.
- Smaller base models are less robust to compression than the 4k-dim models in the paper, so the safe defaults for tiny backbones are int8 + moderate truncation (≥128 dims), not extreme settings.

### Gaps
- No source measured classification (as opposed to STS/retrieval) under truncation for the tiny static or 100M multilingual models specifically.

## 4. Classification gap static vs 20–100M transformer on short-intent tasks (Banking77, MASSIVE incl. tr-TR, emotion, toxicity)

### Takeaway
Aggregate evidence: English static models are on par with all-MiniLM-L6-v2 on MTEB classification (which includes Banking77, MASSIVE, Emotion, ToxicConversations) but ~4–6 points behind on pair classification; multilingual static models reach 86.5% of multilingual-e5-small on classification and 95.5% on pair classification. With trained heads (1k examples), Model2Vec+logreg trails a SetFit MiniLM by ~4.7 points (77.9 vs 82.6) at ~25x throughput. Per-language MASSIVE tr-TR numbers for these models were not found.

### Cited Findings
- English MTEB classification: potion-base-8M 70.34, potion-base-32M 71.70 vs all-MiniLM-L6-v2 69.25; pair classification 76.62 / 78.17 vs 82.37 — [Model2Vec results README](https://github.com/MinishLab/model2vec/blob/main/results/README.md)
- Multilingual: static-similarity-mrl-multilingual-v1 = 86.52% (classification) and 95.52% (pair classification) of multilingual-e5-small — [model card](https://huggingface.co/sentence-transformers/static-similarity-mrl-multilingual-v1)
- MMTEB classification: LaBSE 54.60, potion-multilingual-128M 52.36, static-similarity-mrl-multilingual-v1 48.60 — [results README](https://github.com/MinishLab/model2vec/blob/main/results/README.md)
- Trained-head comparison: logreg 77.9 / full fine-tune 79.2 / SetFit-MiniLM 82.6 (14 datasets, 1k examples each); on tweet_sentiment_extraction fine-tune 62.65 vs logreg 64.96 — [Model2Vec PR #186](https://github.com/MinishLab/model2vec/pull/186/files)
- Original MTEB paper's multilingual table shows a Turkish row for MASSIVE intent with paraphrase-multilingual-MiniLM-L12 ≈ 59.9 and LaBSE ≈ 43.9 (as extracted via search; table labelling looked inconsistent, treat cautiously) — [MTEB paper](https://arxiv.org/pdf/2210.07316)
- MASSIVE covers 51 languages including Turkish (validation and test splits) — [MMTEB paper](https://arxiv.org/html/2502.13595v4)
- Turkish-specific benchmarks now exist: TR-MTEB (Findings of EMNLP 2025, 26 datasets, six task types, plus Turkish embedding models trained on 34.2M pairs) — [TR-MTEB](https://research.itu.edu.tr/en/publications/tr-mteb-a-comprehensive-benchmark-and-embedding-model-suite-for-t/); [HF trmteb](https://huggingface.co/trmteb); TR-TEB (LREC 2026) — [ACL Anthology](https://aclanthology.org/2026.lrec-1.862/)

### Inferences
- For the decision heads (few labels, short messages, trainable on our own data), the realistic gap between a multilingual static backbone and mE5-small is likely a few accuracy points; a fine-tuned static model (Model2Vec full fine-tune, ~80k samples/s) narrows it further. The dissatisfaction head, which is closer to pair classification, loses least.
- Turkish quality is the biggest uncertainty: the static models use multilingual WordPiece vocabularies where Turkish agglutinative forms fragment into many subwords, which hurts bag-of-tokens averaging more than attention models. A small Turkish eval set (e.g. MASSIVE tr-TR intent with a logreg head) should decide between backbones.

### Gaps
- MASSIVE tr-TR intent accuracy for potion-multilingual-128M, static-similarity-mrl-multilingual-v1, multilingual-e5-small, granite-97m-r2 and EmbeddingGemma was not found; it is computable locally with `mteb` (`MassiveIntentClassification`, subset `tr`).
- Banking77/Emotion/Toxicity per-task numbers for static models were not extracted separately.

## 5. Newer 2025–2026 tiny embedders and overall ranking

### Takeaway
New in 2025–2026: potion-multilingual-128M (Model2Vec, 101 languages), Sentence Transformers static models (Jan 2025), EmbeddingGemma (Sept 2025) and EmbeddingGemma 2 (270M base), mmBERT encoders (Sept 2025) with community Turkish-trimmed variants, and granite-embedding-97m-multilingual-r2 (May 2026, Turkish included). None of the new transformer embedders beats static models on the ms/MB axis.

### Cited Findings
- EmbeddingGemma 2: 270M-parameter base, 8,192-token context — [ai.google.dev](https://ai.google.dev/gemma/docs/embeddinggemma)
- Granite R2 97M/311M (2026-05-14), Turkish among 52 trained languages; 311M has MRL down to 128 dims (Multilingual Retrieval 65.2 → 64.7 at 256, 63.7 at 128) — [Granite R2 blog](https://huggingface.co/blog/ibm-granite/granite-embedding-multilingual-r2)
- mmBERT (arXiv Sept 2025), 1800+ languages, outperforms previous multilingual encoders on classification and retrieval — [mmBERT paper](https://arxiv.org/abs/2509.06888)

### Ranked comparison (quality per MB and per ms; EN+TR required)

| Rank | Backbone | Type | Params / est. RAM (int8) | Est. CPU latency, short msg | Turkish | Classification evidence |
|---|---|---|---|---|---|---|
| 1 | **potion-multilingual-128M** (256d) | static | ~128M values; ~128 MB int8, less with EN+TR vocab trim (computed) | <1 ms (inferred) | implied (101 langs), not listed | MMTEB class 52.36, pairclass 71.39 |
| 2 | **static-similarity-mrl-multilingual-v1** truncated to 256d | static | ~27 MB int8 at 256d, ~14 MB at 128d (computed) | <1 ms; ~125x faster than mE5-small | **listed** | MMTEB class 48.60, pairclass 74.34; 86.5% / 95.5% of mE5-small |
| 3 | multilingual-e5-small (int8, optionally TR-trimmed) | 12-layer transformer | 118M; ~120 MB int8 | ~8 ms (0–50 chars) to ~24 ms (100–150 chars) on Intel CPU, Elastic | yes (vendor trims exist) | reference model; static models scored relative to it |
| 4 | granite-embedding-97m-multilingual-r2 | 12-layer transformer, 384d | 97M | similar to mE5-small (vendor) | listed (52 langs) | retrieval > mE5-small; no classification scores |
| 5 | EmbeddingGemma-300M / 2 (already loaded for RAG) | 300M transformer | <200 MB claimed with QAT; project ships 310 MB Q8_0 | 15–22 ms on EdgeTPU (vendor); CPU unmeasured | 100+ langs | best overall MMTEB (61.15) |
| EN-only | potion-base-8M / 4M / 2M | static | 7.5M / 3.7M / 1.8M; ~8–30 MB | <1 ms | no | EN class 70.34 (8M), above MiniLM 69.25 |

### Recommendation
- **Primary: potion-multilingual-128M** (int8, optionally vocabulary-trimmed to EN+TR tokens) — highest multilingual classification score among sub-ms backbones, 256 dims already, fits the heads cheaply. Confirm Turkish quality locally before committing.
- **Runner-up: static-similarity-mrl-multilingual-v1 truncated to 256 (or 128) dims** — explicitly covers Turkish, smallest footprint after truncation, better pair classification (useful for the dissatisfaction head). If Turkish evals favour it, swap ranks.
- **Escalation tier:** multilingual-e5-small int8 (or granite-97m-r2) only for heads where the static model's accuracy is insufficient; reuse of the already-running EmbeddingGemma server is an opportunistic option, not the System 1 path.

### Inferences
- Both static options are pure lookup + mean pooling and could be implemented in Rust without an ML runtime (a tokenizer from `tokenizers` plus an int8 matrix), which fits the app's no-extra-process constraint.
- Practical next step: compute MASSIVE tr-TR and en-US intent accuracy with a logistic-regression head for ranks 1–3 on the M1 and time per-message latency on a 4-core x86 CPU.

### Gaps
- Ettin-based embedders, WordLlama, arctic-embed-xs/s, jina v3/v4 small, nomic and Model2Vec updates after mid-2025 were not covered due to tool budget.
- No independent (non-vendor) laptop-CPU latency measurements for any of the transformer candidates were found.
