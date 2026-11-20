# Rules vs learned classifiers vs hybrids for LLM-harness decision logic

Research date: 2026-11-20. Scope: production decision logic in an assistant harness (tool routing, "should this search/retry/save", guard decisions), single-user privacy-first local install with small personal datasets. Classic papers cited for principles; 2020–2026 for LLM-era material. Dates are given for each source where known.

## Weak supervision and programmatic labeling (Snorkel, data programming, skweak): do rules-as-labelers beat the rules alone?

### Takeaway
Weak supervision is the best-documented way to turn hand-written rules into a model that generalizes past them: labeling functions (LFs) are combined into probabilistic labels, then used to train an end model. Reported results are large improvements over prior heuristic approaches and near hand-labeled quality. But the method needs a large *unlabeled* corpus and a reasonably sized LF set, which a single personal install may not have.

### Cited Findings
- Snorkel applies LFs to unlabeled data, learns a generative model of LF accuracies/correlations without ground truth, and trains a discriminative end model on the resulting probabilistic labels — [Ratner et al., Snorkel, VLDB 2017 / arXiv 1711.10160](https://arxiv.org/pdf/1711.10160)
- Across VA and FDA collaborations plus four open datasets, Snorkel reported an average 132% improvement in predictive performance over prior heuristic approaches and came within an average 3.60% of models trained on large hand-curated training sets. Note: the 132% figure is measured against *prior heuristic approaches*, not a clean per-LF baseline — [Ratner et al., VLDB Journal 2019/2020](https://pmc.ncbi.nlm.nih.gov/articles/PMC7075849/)
- Snorkel DryBell (Google, 2018) produced classifiers of comparable quality to ones trained on up to tens of thousands of hand-labeled examples; organizational resources that could not be served in production (used only as labelers) added an average 52% improvement to the weakly supervised classifiers — [Bach et al., Snorkel DryBell, arXiv 1812.00417](https://arxiv.org/pdf/1812.00417v1). This "non-servable signal" point matters: rules can use information at labeling time that the deployed model never sees.
- BOXWRENCH benchmark (NeurIPS 2024 D&B, arXiv Jan 2025): on more realistic tasks (many classes, imbalance, domain expertise), supervised learning "requires substantial amounts (1000+) of labeled examples to match WS in many settings" — [Zhang et al., Stronger Than You Think](https://arxiv.org/abs/2501.07727). Same paper reports GPT-4o-generated LFs had higher coverage but lower precision than human LFs, and an LLM baseline did poorly on domain-knowledge tasks (per search summary of the PDF) — [arXiv 2501.07727 PDF](https://arxiv.org/pdf/2501.07727)
- skweak (ACL 2021 demo): spaCy-integrated toolkit; LFs can be heuristics, gazetteers, ML models or crowd annotations; aggregation by an HMM generative model (or majority vote) that estimates each LF's accuracy and confusion matrix; demonstrated on NER and sentiment — [Lison, Barnes, Hubin, arXiv 2104.09683](https://arxiv.org/pdf/2104.09683)
- "Language Models in the Loop" (2022): turning code LFs into prompts for an LM (T0++) improved weakly supervised models by an average 7.1 percentage points on WRENCH versus hand-written LFs and zero-shot distillation — [Smith et al., arXiv 2205.02318](https://arxiv.org/pdf/2205.02318)
- Vendor claim (Snorkel AI, treat as marketing): plain LLM distillation rarely yields production-grade models and the student is bounded by the teacher; in a banking example prompt engineering got PaLM 2 to F1 69, and a simple keyword rule was added to close the gap — [Snorkel AI blog, LLM distillation guide](https://snorkel.ai/blog/llm-distillation-demystified-a-complete-guide/)

### Inferences
- For a harness, the live LLM (or a larger offline LLM during development) can itself serve as one labeling function alongside regexes/keyword rules; WS-style aggregation is the principled way to combine "rule says X, LLM says Y".
- The Snorkel recipe assumes thousands-to-millions of unlabeled examples. A single install likely has hundreds to low thousands of relevant events per month (see data-volume section), so WS is more plausibly a *developer-side* tool (run over synthetic + opt-in logs to train a shipped model) than an on-device per-user learner.
- "Non-servable" signal is directly relevant: rules at labeling time can look at what happened *after* a decision (did the user retry, did a tool fail, did the user press Dismiss) that is not available at decision time.

### Gaps
- No clean published "end model minus best single LF" numbers were found in the sources reviewed; the 132% figure is versus prior heuristic systems.
- No independent head-to-head of GPT-4-class label distillation vs. hand LFs on agent/harness decisions was found.

## Rule mining from logs and the rules-vs-BERT gap on narrow tasks

### Takeaway
On narrow, well-specified decisions, interpretable rule models can match black boxes (CORELS vs COMPAS; Ab3P vs BERT on abbreviation detection). On open-vocabulary intent detection, fine-tuned encoders usually win clearly, and few-shot encoders reach ~85% on 77-class Banking77 with 10 examples per class. No clean keyword-vs-BERT benchmark on CLINC150/Banking77 was found.

### Cited Findings
- CORELS (KDD 2017 / JMLR 2018): branch-and-bound learning of certifiably optimal rule lists. On ProPublica recidivism data, rule lists had mean test accuracy 0.665 (sd 0.018) vs. the proprietary COMPAS scores at 0.660 (sd 0.019); authors claim parity with random forests and question the need for black boxes. Single dataset; targets "large (not massive)" problems — [Angelino et al., arXiv 1704.01701](https://arxiv.org/pdf/1704.01701)
- "Better than BERT but Worse than Baseline" (Baidu, May 2021): on abbreviation definition identification, the rule-based Ab3P baseline beats BERT-SQuAD; reranking with hand-designed features (character match, cross-document frequency) improves BERT but still does not reach Ab3P — [Liu, Huang, Cai, Church, arXiv 2105.05915](https://arxiv.org/abs/2105.05915)
- Requirements-causality detection (CiRA, 2021): rule-based baseline ~65% accuracy vs best BERT ~82%; rules could not separate causal (F1 66%) from non-causal (F1 64%) — [arXiv 2112.08265](https://arxiv.org/pdf/2112.08265) (via search summary)
- TU Wien thesis (2023) on user intent classification: BERT beat SVM and was only slightly ahead of a hybrid rule-plus-ML system; rules did well on some intents and poorly on others — [Kurteshi, TU Wien 2023](https://repositum.tuwien.at/bitstream/20.500.12708/176569/1/Kurteshi%20Mal%20-%202023%20-%20Graph-based%20methods%20for%20user%20intent%20classification.pdf)
- Banking77 10-shot (77 intents, 10 examples each): reported accuracies cluster around 82–87% (DualEncoder 85.19, ConvBERT 85.95, DNNC 86.71, TE 82.51), vs ~93.8% with full data; sampling procedures differ between papers — [Casanueva et al. 2020, arXiv 2003.04807](https://ar5iv.labs.arxiv.org/html/2003.04807); [comparison table, arXiv 2109.05782](https://arxiv.org/pdf/2109.05782.pdf)
- SetFit (Hugging Face/Intel, Sept 2022): with 8 examples per class it typically outperforms PERFECT, ADAPET and fine-tuned vanilla transformers; on RAFT (50 training examples per task) SetFit-RoBERTa-large (355M) scored 71.3 vs GPT-3's 62.7 — [Hugging Face SetFit blog](https://huggingface.co/blog/setfit); [Tunstall et al., arXiv 2209.11055](https://arxiv.org/pdf/2209.11055v1.pdf)
- Small-corpus result: an LSTM beat BERT on a small dataset — [arXiv 2009.05451](https://arxiv.org/pdf/2009.05451)
- Tool routing (Sept 2026 preprint): a TF-IDF classifier trained on the same labeled experience beat every LLM routing arm by 48 points on a math proxy and 26 points on StableToolBench (3,180 tools); the authors discount this because the benchmark held labeled queries for every "unseen" tool (and test queries verbatim before filtering), so it measures query classification, not routing to unlabeled tools — [Chakraborty, Trieu, Gupta, arXiv 2609.06815](https://arxiv.org/abs/2609.06815)
- Practitioner blog (April 2026, not peer-reviewed): rule matching rated low accuracy but highest controllability and <1 ms latency; recommends rules → BERT → LLM fallback — [curtisnewbie blog](https://curtisnewbie.github.io/learning/2026/04/22/ai-intent-recognition.html)

### Inferences
- Harness decisions in Piertanova (e.g. "is this small talk / plain arithmetic", "does the answer claim a save that didn't happen", "is this search unproductive") are narrow and largely structural — closer to Ab3P/CORELS territory than to 77-way open intent. Rules are likely to stay competitive there, and they win on latency and auditability.
- Where the decision is open-vocabulary (cue-matched tool group routing on free text), a small encoder classifier (SetFit-style, or the already-shipped EmbeddingGemma + logistic regression/kNN) is the likely upgrade path; 8–10 examples per class is the regime where those methods are documented to work.
- The 2026 routing preprint is a warning for eval design: a cheap lexical classifier looks great when train/test share near-duplicate queries; the harness's eval cases should contain held-out phrasings and unseen tools before crediting any learned router.
- Decision trees/RIPPER/CORELS-style learners are a natural "rules from data" middle step: they output rules a developer can read, review and hand-edit, keeping the code-as-rules property.

### Gaps
- No peer-reviewed keyword/regex baseline numbers on CLINC150 or Banking77 were found; the size of the rules-vs-encoder gap on standard intent benchmarks is therefore unquantified here.
- RIPPER-specific modern comparisons were not retrieved.

## Hybrid cascades: rules first, model for ambiguity, LLM fallback

### Takeaway
Cascades are well supported: a cheap stage handles most traffic and escalates only when a scorer is not confident. FrugalGPT and the 2026 Switchcraft tool-call router show large cost cuts at equal or better accuracy, both relying on a small trained scorer/classifier (DistilBERT). Guardrail stacks that add LLM calls cost latency (NeMo Guardrails ~3x a plain call in 2023).

### Cited Findings
- FrugalGPT (Stanford, 2023; TMLR 2024): calls LLMs sequentially from cheapest to most expensive and stops when a scorer (fine-tuned DistilBERT) judges the answer satisfactory; claims matching GPT-4 with up to 98% cost reduction, or +4% accuracy at equal cost — [Chen, Zaharia, Zou, arXiv 2305.05176](https://arxiv.org/abs/2305.05176). Per-dataset savings were 98.3%, 73.3% and 59.2%, so 98% is a best case — [DeepLearning.AI The Batch](https://www.deeplearning.ai/the-batch/frugalgpt-a-method-to-cut-ai-costs-and-maintain-quality)
- Switchcraft (Microsoft Research, May 2026, v2 Oct 2026): a calibrated DistilBERT (66M) classifier picks the cheapest model likely to produce a correct tool call, or abstains; 78.3% accuracy (86.4% counting correct abstentions) vs 75.6% for the best single model, at 59% lower cost; on a held-out benchmark it matches or beats every single model at 5–7x lower cost; beats kNN, MIRT, heuristic and random routers — [Agarwal et al., arXiv 2605.07112](https://arxiv.org/abs/2605.07112). (Search-result summaries quoted different figures, 82.9% / 84% cost; the abstract figures above are from the arXiv page.)
- NeMo Guardrails (NVIDIA, 2023 paper): dialog rails do user-canonical-form generation, next step, and bot message; latency and cost about 3x a normal bot call because the chain is sequential — [Rebedea et al., arXiv 2310.10501](https://arxiv.org/pdf/2310.10501). Docs recommend at least three samples per intent in the vector store and a similarity threshold for non-exact matches; results labeled "preliminary" — [NeMo Guardrails evaluation docs](https://docs.nvidia.com/nemo/guardrails/latest/evaluation/evaluate-guardrails). An NVIDIA blog reports the first guardrail layer adds about 0.5 s average latency and later layers little — [NVIDIA developer blog](https://developer.nvidia.com/blog/measuring-the-effectiveness-and-performance-of-ai-guardrails-in-generative-ai-applications/)
- BoundaryRouter (ICLR 2026 workshop): training-free router deciding between direct LLM answer and full agent execution from a small seed set of experience — [OpenReview PDF](https://openreview.net/pdf/9d6af4ee2dda2b1f005464ffa1c3782554ec36e7.pdf) (via search summary; details not verified)

### Inferences
- In a local app the "cost" axis is latency and VRAM/compute contention, not dollars; a cascade of regex (<1 ms) → embedding classifier (EmbeddingGemma on CPU, tens of ms) → ask the 4B chat model (seconds) maps directly onto the FrugalGPT pattern.
- The key enabling component in both FrugalGPT and Switchcraft is a *calibrated* confidence/abstain signal. A harness classifier stage should expose a confidence and a threshold, defaulting to the rule outcome (or the current safe behaviour) when unsure.
- Escalating to an extra LLM call per turn is expensive on a 4B local model (NeMo's 3x is a cautionary number); LLM fallback should be reserved for rare ambiguous cases, not a default rail.
- Safety-relevant decisions (approval, mutation classification) should stay deterministic and fail closed; AGENTS.md already says routing "is not a permission boundary", consistent with keeping learned parts out of permission logic.

### Gaps
- No published cascade results specific to small (≤4B) local models or on-device latency budgets were found.

## Maintainability, failure modes and testing

### Takeaway
Google's guidance is explicit: launch without ML, measure first, keep heuristics simple, and switch to ML when a heuristic becomes complex and data exists; heuristics then become features. ML brings entanglement (CACE), hidden feedback loops, and data dependencies that rules avoid, so ML must earn its place on a regression eval.

### Cited Findings
- Rules of ML (Zinkevich, Google): Rule #1 "Don't be afraid to launch a product without machine learning" ("If machine learning is not absolutely required for your product, don't use it until you have data"); Rule #2 "First, design and implement metrics"; Rule #3 "Choose machine learning over a complex heuristic" ("A simple heuristic can get your product out the door. A complex heuristic is unmaintainable"); Rule #7 "Turn heuristics into features, or handle them externally"; Rule #14 start with an interpretable model; Rule #16 plan to launch and iterate; Rule #26 look for patterns in measured errors and create features; Rule #36 avoid feedback loops with positional features — [Rules of Machine Learning](https://developers.google.com/machine-learning/guides/rules-of-ml)
- Hidden Technical Debt (Sculley et al., NIPS 2015): ML risk factors include boundary erosion, entanglement, hidden feedback loops, undeclared consumers, data dependencies, configuration issues and external-world change; CACE "Changing Anything Changes Everything" applies to features, hyperparameters, sampling and data selection; improving a component can worsen system accuracy if remaining errors correlate with other components — [NeurIPS 2015 paper](https://proceedings.neurips.cc/paper/2015/file/86df7dcfd896fcaf2674f757a2463eba-Paper.pdf)
- Shadow mode: a shadow system does its work, logs every decision, then returns the default as if switched off, testing on recent real examples without acting — [Lathia, Shadow mode deployments, 2020](https://nlathia.github.io/2020/07/Shadow-mode-deployments.html). Uber reports shadow testing in over 75% of its critical online use cases — [Uber engineering blog](https://www.uber.com/bh/en/blog/raising-the-bar-on-ml-model-deployment-safety/)

### Inferences
- Piertanova's existing design already follows Rules #1/#2: deterministic modules (`routing.rs`, `loop_guard.rs`, `honesty.rs`, `citations.rs`, `stream_watch.rs`) plus an eval harness with pass^k and failure-type counts (per AGENTS.md). Per Rule #3 the trigger to consider ML is when one of these modules accumulates many special cases (e.g. the honesty phrasing list, the routing cue lists) and the eval shows residual errors the rules can't fix cleanly.
- Per Rule #7, the best first ML step is usually to keep the rules and feed their outputs as features to a small model (or use the model only on cases no rule fires on), not to replace them.
- Feedback-loop risk specific to a harness: if a learned router hides a tool, the model never calls it, so logs never show that tool being useful (the same mechanism as Rule #36's positional bias). Mitigations: keep a rule-based floor (core tools always offered, recently used tools), and occasionally log the counterfactual (shadow decision) rather than acting on it.
- Rules are unit-testable per case; a learned component needs the regression suite (`rust/evals/regression.toml`) and repeat runs (`--repeat 3`) as its test, plus pinned model files so CACE changes are visible in review.

### Gaps
- No quantitative study comparing maintenance cost of rule systems vs ML classifiers over time was found.

## Data volume reality: per-user learning vs shipped models, federated/opt-in options

### Takeaway
No source gives labeled-example rates for single-user assistant apps. Evidence on on-device personalization consistently says small per-user data overfits; workable patterns are a shared model trained elsewhere plus light per-user adaptation (a small head, thresholds, or a kNN memory). Federated learning with differential privacy works in production at Gboard scale but needs a large population; it is a poor fit for a small-user privacy-first app.

### Cited Findings
- On-device training on a user's small local dataset "will incur severe overfitting"; augmenting with similar cloud-side data mitigated it in A/B tests (recommenders, 2022) — [CoDA, arXiv 2201.10382](https://arxiv.org/pdf/2201.10382)
- Federated evaluation of on-device personalization (2019): personalization gains varied by user; with high learning rates/small batches a large share of users got worse; best learning rate depends on how much user data exists — [Wang et al., arXiv 1910.10252](https://arxiv.org/pdf/1910.10252)
- Per-user activity models trained only on own data often lacked examples for some labels, forcing trivial constant classifiers — [Vaizman et al., arXiv 1609.06354](https://arxiv.org/pdf/1609.06354)
- Few-shot on-device adaptation that trains a shared representation and updates only lightweight classifier layers per user (MobileHCI 2025) — [arXiv 2508.15413](https://arxiv.org/pdf/2508.15413v2) (via search summary)
- Vendor result (Qualcomm, not peer-reviewed): local adaptation from a few user examples improved wake-word outlier detection by up to 30% — [Qualcomm OnQ blog, 2021](https://www.qualcomm.com/news/onq/2021/10/28/enabling-device-learning-scale)
- Gboard: first production LM with formal DP guarantee Feb 2022 (DP-FTRL); 20+ Gboard LMs trained with ρ-zCDP ρ∈(0.2, 2), two also with secure aggregation, pretraining on public data used to make it work; maintaining utility with strong privacy is hard "especially when training population size is small" — [Xu et al., ACL Industry 2023, arXiv 2305.18465](https://arxiv.org/abs/2305.18465v2); Feb 2024 launches with ε ≤ 1 — [Google Research blog](https://research.google/blog/advances-in-private-training-for-production-on-device-language-models/)

### Inferences
- Rough order-of-magnitude for one Piertanova user (inference, not sourced): if a user sends tens of messages a day, each harness decision point (route, search-or-not, retry, memory suggestion Save/Dismiss) produces at most a few hundred to a couple of thousand events per month, and only a small fraction carry a usable label (explicit Save/Dismiss on memory suggestions, retries/regenerates, tool failures, manual corrections). That is enough for thresholds, per-user priors and kNN-over-embeddings memories; not enough to train or fine-tune a classifier from scratch, and far below the 1000+ gold labels BOXWRENCH says WS replaces.
- Implicit labels already exist in the product: memory suggestion Save/Dismiss (AGENTS.md), tool failure/repair outcomes, loop-guard skips, honesty corrections, domain up/down preferences. These are the natural per-user signals for light adaptation (e.g. per-user acceptance threshold for memory candidates).
- Recommended split: ship a model (or rule set) trained/tuned developer-side on synthetic data, the eval cases, and any explicit opt-in shares; per-user learning is limited to calibration (thresholds, priors, few-shot exemplars) that cannot regress far and can be reset.
- Federated learning is not realistic for a small privacy-first user base (DP utility collapses with small populations per Gboard authors; plus infrastructure). An opt-in "export this anonymized decision trace" button feeding developer-side eval cases is the lower-risk telemetry path, consistent with the app's local-only defaults.

### Gaps
- No published per-user labeled-event rates for desktop/local LLM assistants were found; the volume estimate above is an inference to be checked against Piertanova's own logs (counts of decisions and explicit feedback per week).
- No study of opt-in telemetry participation rates for privacy-first local apps was found.

## Active learning and edge-case collection (disagreement logging, human review)

### Takeaway
Standard practice is to run the candidate model in shadow beside the incumbent, log disagreements, label disputed cases, and promote when disagreement is low or the candidate wins on the labeled disagreements; uncertainty/margin sampling picks which cases to review. In a single-user app the "labeler" is mostly the developer reviewing opt-in or synthetic traces, with the user as an occasional implicit labeler.

### Cited Findings
- Patent (not peer-reviewed): compute disagreement rate between current and candidate models; promote when below a threshold; when high, send disputed cases for ground-truth labeling and compare accuracy on them — [USPTO shadow-testing patent](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/12664484)
- Active learning loop: logged production inferences feed a labeling queue chosen by entropy (uncertainty) or margin sampling; warns of sampling bias and recommends keeping held-out evaluation data outside the loop — [Alibaba Cloud blog](https://alibabacloud.com/blog/active-learning-feedback-loops-for-production-machine-learning-systems-on-alibaba-cloud_603300)
- Uber runs candidates in parallel on identical live inputs and logs outputs for comparison — [Uber engineering blog](https://www.uber.com/bh/en/blog/raising-the-bar-on-ml-model-deployment-safety/)
- LLM pseudo-label selection: choose samples where the teacher is confident and the student uncertain — [arXiv 2411.08028](https://arxiv.org/pdf/2411.08028v2) (via search summary)

### Inferences
- Staged pipeline suitable for Piertanova (synthesis, not from a single source):
  1. Rules only, with metrics (current state). Every rule decision logged locally with a reason code (already partly done via `ToolEngineEvent`s).
  2. Mine misses from evals and local logs; refine rules; when a rule set grows special cases, fit an interpretable learner (decision tree / rule list) to propose rules a developer reviews.
  3. Shadow model: a small classifier (embedding + logistic regression, or SetFit-style) runs beside the rule, never acts, logs disagreements locally. Disagreements and low-margin cases become candidate eval cases (opt-in export only).
  4. Cascade: rule decides when it fires confidently; model decides the residual when calibrated confidence is above threshold; otherwise fall back to current behaviour or ask the chat model. Promotion gated on the regression suite with `--repeat 3`, and on the disagreement set labelled by the developer.
  5. Per-user calibration only (thresholds/priors/exemplars), resettable; no per-user training from scratch.
- Keep a held-out eval split that never feeds training, per the Alibaba warning and the 2026 routing-benchmark leakage finding.

### Gaps
- No published case study of shadow-model disagreement logging inside an LLM agent harness (as opposed to classic ML services) was found.
