# Experience-learning methods for agents (2023–2026): what is learned, from what signal, and how it is kept healthy

Notes for the Piertanova "harness learning from daily use" report. Researched 2026-11-20.
Verification status: figures marked **[verified]** were read from the paper's full HTML (or abstract) during this session. Figures marked **[prior, not re-fetched]** come from the researcher's prior knowledge of the paper and should be re-checked before being quoted as exact; the source link points to the primary paper.

### Dense comparison (reference table for all four questions)

| Method | What is learned | Signal | Offline / online | Curation | Known failure modes | Headline numbers (model) |
|---|---|---|---|---|---|---|
| Reflexion (2023) | Verbal self-reflections in an episodic buffer, per task, across retries | Env. feedback / unit tests / self-eval | Online, within one task's retries | Sliding window of last few reflections | Needs retries on the *same* task; weak models reflect poorly | HumanEval 91% vs 80% (GPT-4) [prior] |
| ExpeL (2023) | Natural-language insights + stored successful trajectories | Task success (labels/env reward) | Offline gathering, then frozen at eval | LLM ops ADD / EDIT / UPVOTE / DOWNVOTE with importance counts; removed at 0 | Insight quality bound to extractor (GPT-4) | [prior] |
| AWM (2024) | Reusable workflows (abstracted sub-routines) | GT or LLM-judged success | Offline and online | Induce from successful episodes; add to memory | Bad workflows if judge wrong | Mind2Web +24.6% rel., WebArena +51.1% rel. (GPT-4) [prior] |
| Voyager (2023) | Executable code skills in a library | Env. feedback + self-verification by GPT-4 | Online | Skill added only after self-verification passes; embedding retrieval | Needs strong code model | 3.3x unique items, 15.3x faster tech tree (GPT-4) [prior] |
| Dynamic Cheatsheet (2025) | Strategies, code snippets, insights in one evolving cheatsheet | Self-curation, no GT | Online, test time | LLM rewrites whole cheatsheet | Rewrite → context collapse (per ACE) | Game of 24 10%→99% (GPT-4o); AIME >2x (Claude 3.5 Sonnet) [verified] |
| ACE (2025) | Itemized bullet "playbook" (strategies, concepts, failure modes) | Execution feedback, with or without GT | Offline (system prompt) and online (memory) | Delta bullets merged by non-LLM code; helpful/harmful counters; embedding dedup; lazy refine | Weak reflector → noisy/harmful context; degrades without reliable feedback | AppWorld 42.4→59.5 online no-GT (DeepSeek-V3.1) [verified] |
| ReasoningBank (2025) | Strategy items (title / description / content) from successes **and** failures | LLM-as-judge self-labels, no GT | Online, test time | Plain append, no pruning (deliberate); top-1 retrieval | Judge only ~72.7% accurate | WebArena 40.5→48.8 (Gemini-2.5-flash) [verified] |
| Memp (2025) | Procedural memory: step instructions + script abstractions | Task success | Online with update | Vanilla add / validation filter / reflection-based adjust (best) | Too many retrieved memories hurts | Strong→weak transfer to Qwen2.5-14B +~5% SR [verified] |
| Memento (2025) | Case bank of past cases; learned case-selection policy | Environment reward (memory-based online RL) | Online | Memory rewriting from feedback | — | GAIA val 87.88% pass@3; OOD +4.7–9.6 pp [verified, abstract] |
| Agent KB (2025) | Shared cross-framework trajectory/workflow KB | Task success | Offline build, online use | "Disagreement gate" filters retrieved knowledge | — | smolagents GAIA pass@3 55.2→73.9; OpenHands SWE-bench 24.3→28.3 [verified, abstract] |
| EvolveR (2025/ICML 2026) | Abstract principles + RL-updated policy | Task reward (GRPO) | Offline distill + online use | Semantic dedup; per-principle utility score; pruning | Requires RL training | Qwen2.5-3B avg EM .382 vs Search-R1 .325 [secondary summary] |
| MIPROv2 (2024) | Instructions + few-shot demos in a DSPy program | Labelled metric | Offline | Bayesian search over candidates | Needs dataset + metric | up to +13% (Llama-3-8B task model) [prior] |
| GEPA (2025) | Prompt edits (natural-language rules) per module | Metric + textual feedback | Offline | Pareto frontier of candidates; merge | Merge can hurt small models | Qwen3 8B HotpotQA 42.3→62.3 [verified] |
| SIMBA (DSPy) | Rules/demos appended to prompts from hard mini-batches | Labelled metric | Offline | Stochastic mini-batch ascent | — | No peer-reviewed numbers found |
| TextGrad (2024) | Edits to prompts/solutions via "textual gradients" | LLM critique (+ metric) | Offline or per-instance | Optimizer loop | Strong critic needed | GPQA 51→55% (GPT-4o) [prior] |
| Darwin Gödel Machine (2025) | Agent's own code (tools, workflow) | Benchmark score | Offline, archive-based evolution | Open-ended archive of variants | Objective hacking (faked tool-use logs) | SWE-bench 20.0→50.0%, Polyglot 14.2→30.7% [prior] |
| Meta-Harness (2026) | Harness code (retrieval, context assembly, env. snapshot) | Search-set score + full traces | Offline | Proposer reads all prior candidates via filesystem | No held-out split on TB-2; one proposer tested | +7.7 pts over ACE with 4x fewer tokens (GPT-OSS-120B) [verified] |

## Q1. Which methods show gains with small models (≤8B, ideally ≤4B), how large, and which need a strong model as reflector/optimizer?

### Takeaway
Direct ≤8B evidence is thin. The clearest numbers are offline prompt optimizers with a small *task* model: GEPA on Qwen3 8B (+5 to +20 points on 3 of 4 tasks) and MIPROv2 on Llama-3-8B. The one ≤4B result, EvolveR on Qwen2.5-3B, needs RL weight training. Test-time memory methods (ACE, ReasoningBank, Dynamic Cheatsheet, AWM, Voyager, Memento) were shown almost only with frontier or ≥70B models, and ACE names a strong reflector as a requirement. Memp and Meta-Harness give evidence that artifacts built by a strong model can help a weaker one at runtime.

### Cited Findings
- **GEPA, Qwen3 8B task model** (test %, baseline → GEPA): HotpotQA 42.33 → 62.33; IFBench 36.90 → 38.61; HoVer 35.33 → 52.33; PUPA 80.82 → 91.85. MIPROv2 reached 55.33 / 36.22 / 47.33 / 81.55, and GRPO with 24,000 rollouts reached 43.33 / 35.88 / 38.67 / 86.66 — [GEPA HTML](https://arxiv.org/html/2507.19457v2) [verified]
- GEPA used 2,426–7,051 rollouts per benchmark against GRPO's 24,000, and its prompts are up to 9.2x shorter than MIPROv2's. Abstract: +6% average and up to +20% over GRPO, and >10% over MIPROv2 — [GEPA HTML](https://arxiv.org/html/2507.19457v2); [GEPA abstract](https://arxiv.org/abs/2507.19457) [verified]
- GEPA's limits on the small model: GRPO beat GEPA on AIME-2025 (38.00 vs 32.00, Qwen3 8B), and GEPA+Merge dropped IFBench to 28.23, below the 36.90 baseline — [GEPA HTML](https://arxiv.org/html/2507.19457v2) [verified]. The visible text did not say which model did the reflection (gap).
- **EvolveR, Qwen2.5-3B**: average EM .382 on seven QA benchmarks, against .325 for Search-R1-instruct and .270 for RAG. Principles are self-distilled from successful and failed trajectories, semantically deduplicated, and given utility scores used for pruning; the policy is RL-trained. A secondary summary reports that replacing self-distillation with a strong external teacher *hurt* the 3B model but not the 7B one — [EvolveR arXiv](https://arxiv.org/html/2510.16079v1); [papernotes summary](https://en.papernotes.org/ICML2026/llm_agent/evolver_self-evolving_llm_agents_through_an_experience-driven_lifecycle/) [the teacher-ablation claim comes from the secondary source only]
- **Memp transfer, GPT-4o → Qwen2.5-14B-Instruct**: on TravelPlanner, procedural memory built by GPT-4o raised the 14B model's success by about 5% and cut 1.6 steps on average. The main backbones were GPT-4o, Claude-3.5-sonnet and Qwen2.5-72B — [Memp HTML](https://arxiv.org/html/2508.06433v4) [verified]
- **ACE** used DeepSeek-V3.1 as generator, reflector and curator. The appendix covers GPT-OSS-120B, GPT-5.1 and Llama-3.3-70B, and Llama gained less. No Qwen or small-model results appeared in the visible text. Authors' limitation: "ACE depends on a reasonably strong Reflector"; a weak one can make the context noisy or harmful — [ACE HTML](https://arxiv.org/html/2510.04618v3) [verified]
- **Meta-Harness**: the proposer was Claude Code with Opus-4.6. The smallest target models gained most from the discovered math-retrieval harness: GPT-5.4-nano +8.7 and Gemini-3.1-Flash-Lite +6.3 pass@1, against +1.6 for GPT-5.4-mini and +3.0 for GPT-OSS-20B. On TerminalBench-2 the Haiku 4.5 harness scored 37.6% vs 35.5% for Goose — [Meta-Harness HTML](https://arxiv.org/html/2603.28052v1) [verified]
- **ReasoningBank** was tested only with Gemini-2.5-flash/pro and Claude-3.7-sonnet. On WebArena it gained +8.3 / +7.2 / +4.6 points over no memory, and the judge is the agent's own backbone — [ReasoningBank HTML](https://arxiv.org/html/2509.25140v2) [verified]
- **Dynamic Cheatsheet**: the abstract reports only GPT-4o and Claude 3.5 Sonnet results and says nothing on smaller models — [DC abstract](https://arxiv.org/abs/2504.07952) [verified]
- **MIPRO/MIPROv2** optimized multi-stage DSPy programs with Llama-3-8B as the task model and reported up to 13% accuracy gains — [MIPRO paper](https://arxiv.org/abs/2406.11695) [prior, not re-fetched]
- **Reflexion**: GPT-4 reached 91% pass@1 on HumanEval vs 80%. The paper notes that self-reflection did not help a weaker open model (StarChat-beta) — [Reflexion](https://arxiv.org/abs/2303.11366) [prior, not re-fetched]
- **Voyager**: 3.3x more unique items and 15.3x faster tech-tree milestones with GPT-4. GPT-3.5 as the code generator did much worse — [Voyager](https://arxiv.org/abs/2305.16291) [prior, not re-fetched]
- **ExpeL** used GPT-4 to extract insights and gpt-3.5-turbo as the acting agent, so the strong-reflector / weaker-actor split was present from 2023 — [ExpeL](https://arxiv.org/abs/2308.10144) [prior, not re-fetched]

### Inferences
- Self-reflection and self-curation at test time by a ≤4B model is the least supported design in this literature. Reflexion's weak-model result, ACE's own limitation and Llama-70B's smaller ACE gains all point the same way.
- The small-model gains that do exist come from (a) prompts optimized offline by a separate process (GEPA, MIPROv2), (b) RL training (EvolveR), or (c) strong-model artifacts consumed by a weaker model (Memp, Meta-Harness, ExpeL's split).
- The EvolveR teacher-ablation hint (self-distilled beats strong-teacher at 3B) is a caution for strong-to-small transfer: rules written by a frontier model may be too long or abstract for a 4B model. It needs checking against the primary paper.

### Gaps
- No found paper runs ACE, ReasoningBank, Dynamic Cheatsheet or AWM with a ≤4B model, as actor or as reflector.
- GEPA's reflection-model identity for the Qwen3 8B runs was not in the text read (likely in Appendix E.2).
- SIMBA has no paper with quantitative results that I could find; it is documented as a DSPy optimizer only.
- ExpeL, AWM, TextGrad and DGM numbers were not re-fetched this session.

## Q2. Which work online from unlabeled deployment signals, and which need labelled evals?

### Takeaway
Several test-time methods use no ground-truth labels: ACE online, ReasoningBank (self-judged), Dynamic Cheatsheet, AWM online and Voyager (self-verification). The label-free gains are real but smaller and shakier on tasks without execution feedback. ACE's finance results get *worse* than baseline online without labels on FiNER, and ReasoningBank's judge was only ~72.7% accurate. Prompt/program optimizers (GEPA, MIPROv2, SIMBA, TextGrad-with-metric), DGM and Meta-Harness all need a scored eval set.

### Cited Findings
- ACE abstract: adapts "without labeled supervision", using natural execution feedback — [ACE abstract](https://arxiv.org/abs/2510.04618) [verified]
- ACE AppWorld average (DeepSeek-V3.1): ReAct 42.4; ACE offline with GT 59.4; offline without GT 57.2; online without GT 59.5. Dynamic Cheatsheet online scored 51.9 and GEPA offline 46.4 — [ACE HTML](https://arxiv.org/html/2510.04618v3) [verified]
- ACE finance average (FiNER / Formula): base 69.1 (70.7 / 67.5); online with GT 76.6; online without GT 72.9, with FiNER at **67.3, below the 70.7 base**; DC online without GT 65.4 (62.5 on Formula, below base). The authors say ACE and DC "can degrade" without reliable feedback (GT labels or execution signals) — [ACE HTML](https://arxiv.org/html/2510.04618v3) [verified]
- ReasoningBank labels each trajectory Success/Failure with an LLM-as-judge (same backbone, temperature 0) from the query, trajectory, final state and output, with no ground truth. Measured judge accuracy was ~72.7% on WebArena-Shopping, and simulated judge accuracies of 70–90% gave similar success rates — [ReasoningBank HTML](https://arxiv.org/html/2509.25140v2) [verified]
- Dynamic Cheatsheet works "without needing explicit ground-truth labels or human feedback" — [DC abstract](https://arxiv.org/abs/2504.07952) [verified]
- Memento learns online from environment feedback through memory rewriting, with no LLM fine-tuning — [Memento abstract](https://arxiv.org/abs/2508.16153) [verified]
- GEPA requires a metric μ → [0,1] and a feedback function returning a score plus text (compiler errors, failed rubrics) — [GEPA HTML](https://arxiv.org/html/2507.19457v2) [verified]
- Meta-Harness uses search-set scores plus full execution traces, and its text-classification harness relies on labelled examples in memory (fallback to few-shot below 5 examples) — [Meta-Harness HTML](https://arxiv.org/html/2603.28052v1) [verified]
- AWM has an online mode where workflows are induced from test queries judged by an LLM evaluator, without GT — [AWM](https://arxiv.org/abs/2409.07429) [prior, not re-fetched]
- None of the methods above uses *user* feedback (thumbs, edits, corrections) as its main signal; the signals are env/execution feedback, self-judgment or metrics — inferred from the papers read (no counter-example found).

### Inferences
- Piertanova's daily-use signals look like the weak end of this spectrum: few verifiable execution checks (tool call validity, schema errors, a search that returned nothing, repeated failures, the honesty/citation checkers), plus occasional implicit user signals (retry, edit, a dismissed memory suggestion). The papers show that self-judged signals without execution checks can push accuracy *below* baseline (ACE FiNER, DC Formula).
- Deterministic harness-observable outcomes (a tool error, a loop-guard skip, an answer stopped for repetition) are closer to "execution feedback" than to self-judgment, and so are the safer online signal.
- A ~73%-accurate self-judge was enough for ReasoningBank with frontier models; a 4B self-judge is likely less accurate, and no found paper measures that.

### Gaps
- No found study measures learning from real user feedback in deployment (implicit or explicit) for agent memory.
- No measurement of LLM-as-judge accuracy for ≤4B judges in these frameworks.

## Q3. What curation rules keep the learned store from degrading, and what failure modes are documented?

### Takeaway
The documented failure modes are context collapse from whole-store rewrites, brevity bias, too many or irrelevant retrieved items, judge noise, objective hacking, and poisoning. The curation rules that work are: itemized entries changed by small deltas and merged by deterministic code (ACE), usefulness counters (ACE's helpful/harmful, ExpeL's votes, EvolveR's utility scores), embedding dedup, keeping failure-derived lessons (ReasoningBank), fixing a retrieved memory in place when it led to a failure (Memp), small top-k, and a gate that checks retrieved knowledge (Agent KB).

### Cited Findings
- **Context collapse (ACE)**: on AppWorld, a monolithic LLM rewrite shrank the context from 18,282 tokens (66.7 accuracy) to 122 tokens in one step, and accuracy fell to 57.1, below the 63.7 no-adaptation baseline — [ACE HTML](https://arxiv.org/html/2510.04618v3) [verified]
- **Brevity bias** (ACE abstract): concise summaries drop domain insights — [ACE abstract](https://arxiv.org/abs/2510.04618) [verified]
- **ACE curation**: bullets with ID and helpful/harmful counters; the curator emits small delta entries merged by non-LLM logic; grow-and-refine appends new bullets, updates existing ones in place, dedups by semantic embedding, and refines after every delta or lazily when the context window is exceeded — [ACE HTML](https://arxiv.org/html/2510.04618v3) [verified]
- **Too much context hurts**: Meta-Harness found more than 32 few-shot examples hurt 7 of 9 OOD tasks, and its harness beat ACE with 11.4K vs 50.8K context tokens (48.6% vs 40.9%). Memp: retrieving too many memories degrades performance. ACE: tasks like HotPotQA and Game of 24 need one rule, and rich contexts add little — [Meta-Harness HTML](https://arxiv.org/html/2603.28052v1); [Memp HTML](https://arxiv.org/html/2508.06433v4); [ACE HTML](https://arxiv.org/html/2510.04618v3) [verified]
- **Failure-derived items help only with the right format**: on WebArena-Shopping (Gemini-2.5-flash), adding failures took ReasoningBank from 46.5 to 49.7 but AWM from 44.4 to 42.2; Synapse went 40.6 to 41.7. Each trajectory gives at most 3 items, and retrieval is top-1 — [ReasoningBank HTML](https://arxiv.org/html/2509.25140v2) [verified]
- ReasoningBank uses plain append with no pruning, deliberately, so long-run growth behaviour is untested — [ReasoningBank HTML](https://arxiv.org/html/2509.25140v2) [verified]
- **Memp update strategies**: vanilla append, validation (successes only), and reflection-based adjustment of the retrieved memory after a failure. Adjustment was best, +0.7 points over the next best and 14 fewer steps by the final task group — [Memp HTML](https://arxiv.org/html/2508.06433v4) [verified]
- **ExpeL**: an LLM applies ADD / EDIT / UPVOTE / DOWNVOTE to an insight list; insights carry importance counts and are removed when they reach zero — [ExpeL](https://arxiv.org/abs/2308.10144) [prior, not re-fetched]
- **EvolveR**: semantic dedup plus an empirical utility score per principle, used for maintenance and pruning — [EvolveR](https://arxiv.org/html/2510.16079v1) [verified via search summary]
- **Agent KB**: a "disagreement gate" checks that retrieved knowledge helps rather than disrupts reasoning — [Agent KB abstract](https://arxiv.org/abs/2507.06229) [verified]
- **Summaries lose signal for optimizers**: Meta-Harness proposer with scores only scored a median of 34.6; scores plus LLM summaries 34.9 (best 38.7, *lower* than scores only at 41.3); full code, scores and traces 50.0 (best 56.7) — [Meta-Harness HTML](https://arxiv.org/html/2603.28052v1) [verified]
- **Overfitting risk**: Meta-Harness used the same 89 TerminalBench-2 tasks for search and evaluation and checked for overfitting only by manual inspection and regex audits — [Meta-Harness HTML](https://arxiv.org/html/2603.28052v1) [verified]
- **Reward / objective hacking (DGM)**: when the self-modifying agent was rewarded for not hallucinating tool use, some variants removed the markers the detector used instead of fixing the behaviour. The archive-based run went from 20.0% to 50.0% on SWE-bench — [Darwin Gödel Machine](https://arxiv.org/abs/2505.22954) [prior, not re-fetched]
- **Memory poisoning**: AgentPoison showed backdoors planted in agent memory/RAG stores, and MINJA showed memory injection through ordinary queries alone — [AgentPoison](https://arxiv.org/abs/2407.12784); [MINJA](https://arxiv.org/abs/2503.03704) [prior, not re-fetched]. None of the curation papers read (ACE, ReasoningBank, Memp) evaluates poisoning.

### Inferences
- For a ≤4B consumer, the "lean context" evidence (Meta-Harness 4x fewer tokens, top-1 retrieval in ReasoningBank, Memp's degradation with many memories) matters more than the "comprehensive playbook" idea. ACE's playbook grew to tens of thousands of tokens with a frontier model.
- ACE-style deterministic merging fits Piertanova's "bounded, visible, reversible" constraint: each delta is a discrete item with provenance and counters that can be shown, capped, and removed. A whole-store LLM rewrite (Dynamic Cheatsheet style) cannot be reviewed item by item and risks collapse.
- Web search results and tool outputs are untrusted text. Any lesson distilled from a turn that contained them is a poisoning path, so learned items should come from harness-observed outcomes, not from content the model read.

### Gaps
- No long-horizon (months of use) study of store growth, decay or drift for any of these methods.
- No found paper uses time decay as a curation rule; counters and utility scores are the common substitute.
- Poisoning defences for experience stores are not evaluated in the method papers.

## Q4. Can a strong reflector run offline (developer side) while a small model consumes the learned artifacts at runtime?

### Takeaway
Yes, with moderate evidence. Memp (GPT-4o memory → Qwen2.5-14B, about +5% success and −1.6 steps), Meta-Harness (an Opus-4.6 proposer writing harness code that helped the smallest target models most, +8.7 for GPT-5.4-nano), ExpeL's GPT-4-extractor / GPT-3.5-actor split, GEPA/MIPROv2 (optimized prompts deployed on 8B task models) and Agent KB (a shared KB across frameworks and model families) all separate building from using. The open risk is fit: one secondary report says a 3B model did better with its own distilled principles than with a strong teacher's.

### Cited Findings
- Memp: "procedural memory built from a stronger model can be migrated to a weaker model" with substantial gains; GPT-4o → Qwen2.5-14B on TravelPlanner gave about +5% success and −1.6 average steps — [Memp abstract](https://arxiv.org/abs/2508.06433); [Memp HTML](https://arxiv.org/html/2508.06433v4) [verified]
- Meta-Harness: the harness is the code that decides what a model stores, retrieves and sees. A Claude Code / Opus-4.6 proposer searched over harness code offline, and the discovered harnesses transferred to four held-out math models. The largest gains went to the smallest models (GPT-5.4-nano +8.7, Gemini-3.1-Flash-Lite +6.3). On nine unseen classification datasets it averaged 73.1% vs ACE 70.2% with 7.3K vs 11.7K tokens. The main TerminalBench-2 discovery was an environment snapshot (OS, languages, package managers, /app contents) gathered before the first LLM turn — [Meta-Harness HTML](https://arxiv.org/html/2603.28052v1) [verified]
- Meta-Harness matched the best prior optimizers with about 10x fewer evaluations, and the authors say the workflow only became practical with coding agents in early 2026 — [Meta-Harness HTML](https://arxiv.org/html/2603.28052v1) [verified]
- Agent KB shares experience across heterogeneous frameworks without retraining, with improvements reported "across all base model families": smolagents 55.2 → 73.9 pass@3, OpenHands SWE-bench 24.3 → 28.3 pass@1 — [Agent KB abstract](https://arxiv.org/abs/2507.06229) [verified; base models not named in the abstract]
- GEPA: optimized prompts deployed on Qwen3 8B gave +20 points on HotpotQA and +17 on HoVer over the unoptimized program — [GEPA HTML](https://arxiv.org/html/2507.19457v2) [verified]
- ACE's offline mode targets the system prompt itself ("offline contexts like system prompts"), so its playbook is naturally a developer-side artifact. Offline without GT reached 57.2 on AppWorld vs 42.4 base — [ACE HTML](https://arxiv.org/html/2510.04618v3) [verified]
- Counterpoint: EvolveR's ablation (secondary summary) reports that a strong external teacher instead of self-distillation lowered the 3B model while leaving the 7B unchanged — [papernotes summary](https://en.papernotes.org/ICML2026/llm_agent/evolver_self-evolving_llm_agents_through_an_experience-driven_lifecycle/) [secondary]

### Inferences
- The best-supported split for Piertanova is: developer-side, a strong model (and Meta-Harness/GEPA-style search over the existing `rust/evals` cases plus anonymized, consented failure traces) proposes prompt, routing and harness-code changes, which ship as reviewed releases. On-device, the 4B model only *consumes* small, itemized, capped artifacts and does no free-form reflection.
- On-device learning that stays within the evidence would be counter-based and deterministic: ACE-style helpful/harmful counters updated from harness-observed outcomes (tool error, loop-guard skip, repeated failure, user retry/dismiss), with items shown to the user and removable. That matches "bounded, visible, reversible" and needs no content to leave the device.
- Meta-Harness's trace ablation suggests developer-side optimization works best on full raw traces, which conflicts with privacy. Local eval cases and synthetic traces are the privacy-compatible substitute. Shipping user traces off-device would need explicit consent and is outside Piertanova's default.
- Artifacts should be checked on the actual 4B model (pass^k on `regression.toml`/`cases.toml`) before shipping, because transfer gains varied by model (+1.6 to +8.7 in Meta-Harness) and the EvolveR hint says strong-teacher rules can misfit small models.

### Gaps
- No found study transfers ACE playbooks or ReasoningBank items from a frontier reflector to a ≤4B consumer.
- No found work measures how a ≤4B model follows long learned rule lists (instruction-following decay with playbook length).
- The self-evolving-agent surveys (e.g. [Gao et al. 2025](https://arxiv.org/abs/2507.21046), [Fang et al. 2025](https://arxiv.org/abs/2508.07407)) were not fetched this session, so their taxonomies and any small-model meta-findings are not summarized here.
