# On-device harness adaptation from implicit usage signals

Scope: how a local assistant (Piertanova: ≤4B models, tens of requests per user per day, no content leaving the device, no labelled evals) can adapt its harness from implicit signals. Evidence quality is marked as **[High]** (peer-reviewed with controlled measurement), **[Medium]** (peer-reviewed or preprint with partial/indirect measurement, or vendor research with numbers), or **[Low]** (practitioner blog, code without measurements, secondary reporting). Searches ran 2026-11-20; most sources are 2024–2026.

## How noisy are implicit signals, and which correlate with real failures?

### Takeaway
In-conversation feedback (rephrasing, "no, I meant", corrections, frustration) is common and is a usable *detector* of bad turns, but it is noisy, mostly negative, rarely says what was wrong, and is a weak *training* signal. No study I found measured regeneration-button presses, user edits or user stops directly against ground-truth failure for LLM chat; the best-validated behavioral proxy (accept rate) comes from code completion.

### Cited Findings
- Liu, Zhang and Choi (EMNLP 2025) densely annotated 109 conversations / 443 user turns from LMSYS and WildChat: implicit feedback makes up more than half of user utterances at later turns; positive feedback is rare and negative feedback dominates. Types: positive, rephrasing, "make aware" (with or without correction), ask for clarification. **[Medium]** — [Liu et al., arXiv 2507.23158](https://arxiv.org/html/2507.23158v2); [ACL Anthology](https://aclanthology.org/2025.emnlp-main.133)
- Same study: human inter-annotator agreement on whether a turn is feedback was only Cohen's kappa 0.70 (binary), 0.60 for fine-grained type, so even humans disagree about the signal. **[Medium]** — [arXiv 2507.23158](https://arxiv.org/html/2507.23158v2)
- Automatic detection is unreliable on dense data: GPT-4o-mini reached 41.6% accuracy, 35.9% recall, 61.1% precision on the densely annotated set (81.1% accuracy on a sparse set). **[Medium]** — [arXiv 2507.23158](https://arxiv.org/html/2507.23158v2)
- Refusals explain little of the negative feedback (under 3% of responses), so most negative feedback targets unsatisfying answers. **[Medium]** — [arXiv 2507.23158](https://arxiv.org/html/2507.23158v2)
- As a learning signal it is weak: regenerations conditioned on the user's feedback beat from-scratch regenerations only 48% (LMSYS) / 44% (WildChat) of the time; SFT on feedback-conditioned data helped on MT-Bench but hurt on the harder WildBench, where training on random strong-model data worked best. The authors call the results "mixed". (The fetched table values were partly garbled; check the PDF before quoting exact training scores.) **[Medium]** — [arXiv 2507.23158](https://arxiv.org/html/2507.23158v2)
- Weak models' follow-up responses after negative feedback beat their own originals only 58% (LMSYS) / 74% (WildChat) of the time, so a correction from the user does not mean the next turn is fixed. **[Medium]** — [arXiv 2507.23158](https://arxiv.org/html/2507.23158v2)
- Don-Yehiya, Choshen and Abend found naturally occurring feedback in as many as 30% of chats in manual annotation (101 feedback cases in 300 conversations), more common in newer datasets than older chatbot data. **[Medium]** — [arXiv 2407.10944](https://arxiv.org/html/2407.10944v2)
- Prevalence depends heavily on definition: WildFeedback reports dissatisfaction far more often than satisfaction (about 12% vs 5%), and a later paper cites WildFeedback as finding feedback in about 3.89% of ~1.02M ChatGPT conversations. **[Medium]** — [WildFeedback, arXiv 2408.15549](https://www.arxiv.org/pdf/2408.15549v1); [DRIFT, arXiv 2510.02341](https://arxiv.org/pdf/2510.02341); [arXiv 2602.01405 (citing)](https://arxiv.org/html/2602.01405v1)
- Microsoft's SPUR (ACL 2024) learns satisfaction/dissatisfaction rubrics from user utterances; on Bing Copilot data with explicit thumbs as ground truth, weighted F1 was 77.4 (SPUR, GPT-4) vs 74.1 zero-shot GPT-4, 57.0 embedding-based, 17.8 RLHF reward model. Rubrics can be distilled into an embedding classifier to avoid LLM calls. **[Medium]** — [arXiv 2403.12388](https://arxiv.org/html/2403.12388v2); [Microsoft Research blog](https://www.microsoft.com/en-us/research/blog/learning-from-interaction-with-microsoft-copilot-web/)
- Microsoft's Copilot work names frustration and switching topics after a mistake as dissatisfaction cues, and finds satisfaction rises with task completion, most for complex "create" tasks. **[Medium]** — [Microsoft Research blog](https://www.microsoft.com/en-us/research/blog/learning-from-interaction-with-microsoft-copilot-web/)
- Code completion: acceptance rate of shown suggestions was the best predictor of perceived productivity among tested metrics (2,631 survey responses matched to usage), better than persistence of accepted code; the authors caution it may not tell the whole story and the study is correlational. **[Medium]** — [Ziegler et al., arXiv 2205.06537](https://arxiv.org/abs/2205.06537v1); [CACM](https://cacm.acm.org/research/measuring-github-copilots-impact-on-productivity)

### Inferences
- For Piertanova, signals with mechanical ground truth (tool validation error, repeated identical failure, loop-guard skip, generation stopped for repetition/length, empty-answer retry, honesty correction fired, citation mismatch note) are far less noisy than conversational ones and need no content to record. They should be the primary failure journal entries.
- Conversational cues ("no, I meant", immediate rephrase, regenerate, user stop mid-stream, abandon) are best treated as weak, per-event *suspicion* flags that only count in aggregate, never as labels for a single turn. Detecting them content-free implies a local classifier (rule-based phrase list or tiny embedding model) whose output, not the text, is stored.
- A regenerate press or a stop is ambiguous (wanted a different style, changed mind, answer was too long). Pair it with a mechanical signal before acting on it.

### Gaps
- No published study found that quantifies regeneration-button, user-edit, or user-stop events against ground-truth answer failure in LLM chat products. ChatGPT/Gemini/Claude do not publish such correlations.
- No study measured implicit-signal reliability for small (≤4B) local models specifically.

## Which bandit/selection methods fit tens of events per day, and what minimum counts?

### Takeaway
At tens of events per day, Beta-Bernoulli Thompson sampling (or plain alternating A/B with a Bayesian/always-valid stop rule) over a handful of arms is the realistic choice; contextual bandits and LinUCB routers in the literature assume hundreds to thousands of observations. No source gives an authoritative minimum count; published systems use forced burn-ins of ~20 pulls per arm and adaptation horizons of hundreds of steps.

### Cited Findings
- Prompt selection has been formulated as a multi-armed bandit where prompt variants are arms (survey). **[Medium]** — [arXiv 2505.13355](https://arxiv.org/html/2505.13355v1)
- OPTS (ACL Findings 2025): among explicit selection mechanisms for prompt-design strategies inside EvoPrompt, the Thompson-sampling variant gave the best overall results. Offline optimization setting, not live users. **[Medium]** — [arXiv 2503.01163](https://arxiv.org/pdf/2503.01163); [ACL Anthology](https://aclanthology.org/2025.findings-acl.1070)
- Prompt Duel Optimizer treats label-free prompt optimization as a dueling bandit with Double Thompson Sampling over LLM-judge pairwise preferences under a limited judge budget. **[Medium]** — [arXiv 2510.13907](https://arxiv.org/pdf/2510.13907v1)
- Discounted Thompson sampling (Beta posteriors, discount γ decays counts so stale arms regain variance; γ = 1 with Beta(1,1) recovers standard TS) handles drift; theory is limited (sub-optimal arm probability derived only for two arms). **[Medium]** — [Raj & Kalyani, arXiv 1707.09727](https://arxiv.org/pdf/1707.09727); [PMC review](https://www.ncbi.nlm.nih.gov/pmc/articles/PMC11765042/)
- A 2026 variant (e-ATS) keeps both full-history and discounted Beta states and only lets the discounted state steer choices once an anytime-valid e-process authorizes it, a conservative design for drift. **[Low–Medium, recent preprint]** — [arXiv 2610.03646](https://arxiv.org/pdf/2610.03646)
- ParetoBandit (LinUCB router): newly added arms get a 20-pull forced-exploration burn-in; a cold-started model reached sustained adoption in ~142 steps; forgetting γ = 0.997 gives an e-folding time of ~333 steps; the operator-facing knob is an adaptation horizon of 500 requests. Offline prior from 8,374 examples. **[Medium, preprint]** — [arXiv 2604.00136](https://arxiv.org/html/2604.00136v1)
- There is no regret-bound analysis for TS with uninformative priors (noted by a 2025 paper surfaced in the same search). **[Low, secondary]** — [PMC review](https://www.ncbi.nlm.nih.gov/pmc/articles/PMC11765042/)

### Inferences
- With ~30 relevant events/day and a failure base rate of, say, 10–20%, telling apart a hint that halves failures needs on the order of a few hundred exposures per arm; this is a judgment from standard binomial arithmetic, not a cited figure. That is weeks per user. So per-user learning should be limited to (a) very large effects (a tool-name alias that converts a guaranteed validation error into success) or (b) priors shipped from offline evals (Piertanova's eval harness) that the local bandit only adjusts.
- Prefer two-arm on/off alternation per hint (the planned "alternating on/off") with Beta-Bernoulli posteriors over mechanical outcomes. Randomize per request, not per day, to avoid confounding with topic drift.
- Context features (route group, model file, thinking level) should be stratification keys with separate counters, not a linear contextual model, given the sample sizes.
- Use discounting with a long horizon (hundreds of events) or reset counters on model/engine/prompt version change instead of aggressive decay.

### Gaps
- No source states a recommended minimum sample size for bandits at tens of events/day; interleaving literature (search ranking) was not found to apply to single-answer chat and was not covered by results.

## Safe rollout and automatic reversion

### Takeaway
Always-valid sequential tests (mSPRT / e-processes) are the established way to peek continuously without inflating false positives; at small n the exact mixture form should be used rather than normal approximations. Guardrail-specific guidance at tiny scale was not found.

### Cited Findings
- Always-valid p-values let you act whenever data arrives while keeping inference valid at any stopping time; naive peeking with fixed-horizon tests inflated Type I error over two-fold even at ~10,000 samples. **[High]** — [Johari, Pekelis, Walsh, arXiv 1512.04922](https://arxiv.org/pdf/1512.04922)
- Large-sample (normal) approximations to mSPRT may reject too often at low sample sizes; the exact mixture test keeps its error guarantees. **[Medium]** — [arXiv 2406.16523](https://arxiv.org/pdf/2406.16523v2)
- ParetoBandit detected a silent ~18% quality degradation and rerouted, with a recovery ratio of 0.975, using forgetting plus variance inflation for stale arms (capped). **[Medium, preprint]** — [arXiv 2604.00136](https://arxiv.org/html/2604.00136v1)
- e-ATS gates adaptive behavior behind an anytime-valid e-process, an example of "minimum evidence before change". **[Low–Medium]** — [arXiv 2610.03646](https://arxiv.org/pdf/2610.03646)

### Inferences
- Asymmetric rule for Piertanova: adopting a learned fix needs strong evidence (e.g. posterior probability of improvement high *and* a minimum count), while reverting needs only moderate evidence of harm on any guardrail (failure-journal rate, empty answers, user stops). Guardrails are the mechanical signals listed above.
- Version every learned fix and reset or re-test on model, engine, prompt or schema change, since evidence from one model does not transfer.

### Gaps
- No source found on guardrail design for single-user, tens-per-day experimentation; multiple-metric sequential testing at tiny n is unaddressed in the results.

## Does retrieving the user's own past successful tool calls as few-shot examples help small models?

### Takeaway
Reusing an agent's own successful trajectories as in-context examples gives large gains in research benchmarks, and few-shot examples are the largest single lever for small models' tool use in one 2026 study; but no controlled study isolates *the user's own* past calls for ≤4B models, and some successful trajectories hurt when retrieved.

### Cited Findings
- Self-generated in-context examples (NeurIPS 2025): simply storing successful trajectories and retrieving them by KNN raised ALFWorld 73%→89%, Wordcraft 55%→64%, InterCode-SQL 75%→79%; curation by measured usefulness reached 91–93% on ALFWorld (figures differ across versions). Some successful trajectories hurt because they succeeded despite bad decisions. Small-model results not reported. **[Medium–High]** — [Sarukkai et al., arXiv 2505.00234](https://arxiv.org/pdf/2505.00234); [NeurIPS abstract](https://papers.nips.cc/paper_files/paper/2025/hash/5d1f02132ef51602adf07000ca5b6138-Abstract-Conference.html); [project page](https://vsanimator.github.io/self_improvement)
- Related: ExpeL extracts natural-language insights plus examples from experience; CoPS selects distribution-matched experiences with a pessimism criterion; RetroAgent balances similarity, historical utility and exploration in retrieval. **[Medium]** — [ExpeL, arXiv 2308.10144](https://arxiv.org/html/2308.10144v3); [CoPS, arXiv 2410.16670](https://arxiv.org/pdf/2410.16670); [RetroAgent, arXiv 2603.08561](https://arxiv.org/pdf/2603.08561v5)
- Meta-Tool (ACL Findings 2026) on small language models: few-shot examples contributed +21.5% to tool-use performance vs +5.0% for structured documentation, and a hypernetwork adding LoRA adapters gave no measurable gain beyond few-shot prompting. **[Medium]** — [ACL Anthology 2026.findings-acl.492](https://aclanthology.org/2026.findings-acl.492.pdf)
- LangChain practitioner test: three dynamically selected (semantic-similarity) examples vs larger static sets for tool calling; gains varied by model family. **[Low]** — [LangChain blog](https://blog.langchain.com/few-shot-prompting-to-improve-tool-calling-performance)
- Dynamic *tool* retrieval (not examples) improved function-calling success 23–104% over static retrievers (Qualcomm). **[Medium, indirect]** — [arXiv 2512.17052](https://arxiv.org/pdf/2512.17052.pdf)

### Inferences
- For Piertanova, retrieved examples can be stored as *structure only* (tool name, argument keys/shape, maybe redacted values) to stay content-light, but the strongest evidence is for full trajectories; this is a trade-off to test in the eval harness before shipping.
- Use only trajectories with mechanical success and no later negative signal, cap at 1–3 examples (context budget on 4B models), and gate the feature itself behind the on/off alternation so it can be reverted if it raises over-calling.
- Watch for over-calling: examples of tool calls bias small models toward calling tools; Piertanova's `unwanted_call`/`over_calling` eval categories are the right guardrails.

### Gaps
- No controlled study of user-own-history few-shot retrieval for ≤4B models; no study of privacy-reduced (structure-only) exemplars.

## Privacy-preserving local telemetry

### Takeaway
The industry pattern is: keep raw content local, record coarse categorical events, and only (optionally, opt-in) export aggregates under differential privacy. For a strictly local system the main need is content-free event schemas, not DP.

### Cited Findings
- Apple (2025): for opt-in Device Analytics users, differentially private methods surface popular prompts/patterns, with rare prompts guaranteed not to be surfaced; for summarization/Genmoji, devices compare local data to synthetic variants and send only which variant is closest. **[Medium, vendor]** — [Apple ML Research](https://machinelearning.apple.com/research/differential-privacy-aggregate-trends)
- Microsoft's Copilot satisfaction research used fully de-identified consumer data with sensitive information scrubbed, restricted researcher access and IRB review — i.e. content still left the device. **[Medium, vendor]** — [Microsoft Research blog](https://www.microsoft.com/en-us/research/blog/learning-from-interaction-with-microsoft-copilot-web/)
- SPUR rubrics can be distilled into an embedding model for scalable scoring without LLM prompting, a route to an on-device dissatisfaction detector. **[Medium]** — [arXiv 2403.12388](https://arxiv.org/html/2403.12388v2)

### Inferences
- Piertanova's content-free failure journal (event type, tool name, error category, route group, model id, thinking level, harness version, timestamps bucketed) matches this pattern; tool names from MCP servers can be user-identifying and may need hashing.
- Any future cross-user learning (shipping better priors) would need opt-in export of aggregates with DP or the Apple "closest synthetic variant" approach.

### Gaps
- No found standard for local-only LLM assistant telemetry schemas.

## LLM routers that learn from usage, and whether they work locally

### Takeaway
Routers exist in two families: offline-trained classifiers (RouteLLM, Arch-Router) and online bandit routers (ParetoBandit, OrcaRouter, PILOT, BaRP). The bandit routers' decision step is microseconds on CPU, but they rely on embedding features and hundreds of interactions, so on a single local user they are only plausible with offline priors.

### Cited Findings
- RouteLLM (ICLR 2025) trains strong/weak routers on Chatbot Arena preference data; reports >2x cost reduction on MMLU/MT-Bench with little quality loss, generalizes to unseen model pairs; augmenting with ~1,500 samples (<2% of data) improved routing. Open-source framework. **[Medium–High]** — [arXiv 2406.18665](https://arxiv.org/html/2406.18665v4); [LMSYS blog](https://lmsys.org/blog/2024-07-01-routellm)
- Arch-Router: Qwen2.5-1.5B fine-tuned on 43k examples to map a query to user-written policies (each policy → model); reports 93.17% routing score, new models added without retraining; overlapping policy descriptions confuse it. Weights on Hugging Face under the Katanemo license. **[Medium]** — [arXiv 2506.16655](https://arxiv.org/html/2506.16655v1); [Hugging Face](https://huggingface.co/katanemo/Arch-Router-1.5B)
- ParetoBandit: LinUCB over a 26-dim context (MiniLM embedding + PCA), 9.8 ms end-to-end routing on CPU including embedding, 22.5 µs decision, ~22,000 req/s per core; described as open source (repo/license not confirmed in the excerpt read). **[Medium, preprint]** — [arXiv 2604.00136](https://arxiv.org/html/2604.00136v1)
- Other online routers: OrcaRouter (LinUCB, hybrid offline–online), PILOT (LinUCB with evolving embeddings, budgets), BaRP (multi-objective contextual bandit), SLARouter (sparse one-sided feedback), dueling-feedback routing. Open-source status mostly unconfirmed. **[Low–Medium]** — [OrcaRouter, arXiv 2605.30736](https://arxiv.org/pdf/2605.30736); [BaRP, arXiv 2510.07429](https://arxiv.org/html/2510.07429v1); [Dueling feedback, arXiv 2510.00841](https://arxiv.org/html/2510.00841)

### Inferences
- For Piertanova's "routing recall" (which tool groups to offer), a learned router is overkill; counting route misses (a needed tool group was not offered, inferred from a later request turn or a mechanical miss) per cue and widening recall is a better fit. Model routing between two local models would also need a second model loaded, which conflicts with 6 GB / 16 GB budgets.
- Arch-Router's policy-matching idea (route by user-readable descriptions, no retraining) transfers conceptually but a 1.5B extra model per request is expensive on the target rig.

### Gaps
- Did not verify RouterBench or Not Diamond capabilities, nor ParetoBandit's repository and license.

## Open-source harnesses with per-model learned adaptation or online prompt selection

### Takeaway
No mainstream open-source assistant harness was found that does per-model learned adaptation or online prompt selection from live usage; there are small projects and research systems that store lessons from failures or successful trajectories.

### Cited Findings
- Gloamy (small Rust agent runtime) stores a "lesson" when a tool call failed and a later call succeeded, only if the turn succeeded, with deduplication; no measurements published. **[Low]** — [docs.rs gloamy lesson.rs](https://docs.rs/crate/gloamy/0.1.7/source/src/agent/lesson.rs)
- dirge-agent (Rust) injects tool-use exemplars chosen by keyword matching and none for unrelated tasks; no accuracy data. **[Low]** — [docs.rs dirge-agent exemplars.rs](https://docs.rs/crate/dirge-agent/0.19.27/source/src/agent/exemplars.rs)
- IBM trajectory-informed memory (2026) extracts learnings from clean successes, inefficient successes, failure-then-recovery and complete failures and injects them into prompts; open-source release not confirmed. **[Medium, preprint]** — [arXiv 2603.10600](https://arxiv.org/html/2603.10600v1)
- Agent Workflow Memory turns successful trajectories into reusable workflows (web navigation); WISE-Flow induces workflows including recovery paths from logs. **[Low–Medium]** — [Arize overview](https://arize.com/resources/self-improving-agents/); [WISE-Flow, arXiv 2601.08158](https://arxiv.org/pdf/2601.08158)
- A 2026 survey covers self-improvement in agentic systems including tool governance and adapting to execution failures. **[Medium]** — [arXiv 2607.13104](https://arxiv.org/pdf/2607.13104)

### Inferences
- Gloamy's fail→success pattern maps directly onto Piertanova's planned name aliases: when a model calls `web_search` (invalid) then `search` (valid) in the same request, record the pair content-free and, after a threshold, add it to deterministic argument/name repair (`tools/src/repair.rs`) for that model file. Deterministic repairs need far less evidence than prompt hints because they cannot make a previously valid call invalid.

### Gaps
- Did not confirm repositories/licenses for Agent Workflow Memory, IBM's system or ParetoBandit; did not check DSPy, Letta or LangSmith for online (as opposed to offline) prompt selection.
