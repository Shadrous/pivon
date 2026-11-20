# Just-in-time evaluation of agent turns: success detection and memory-worthiness

Research date: 2026-11-20. Scope: runtime judgement of whether an assistant/agent turn succeeded, and whether a turn should become a long-term memory note, with emphasis on what a privacy-first local assistant running models of 4B or smaller can do cheaply. Sixteen tool calls; several areas (Zep, A-MEM internals, official OpenAI/Anthropic memory docs, frustration-detection models) were not reached and are listed as gaps.

## Agent success detection: ORMs, PRMs, trajectory judges, self-verification, small vs large judges

### Takeaway
LLM judges of agent trajectories reach about 70% precision against experts on web tasks (AgentRewardBench), 85–87% agreement with a task-specific judge design (WebJudge, including a 7B fine-tuned version), and about 90% when the judge can inspect artifacts (Agent-as-a-Judge). Small *specialized* reward models (ToolRM 1.5B: 81.9% on a function-call reward benchmark) can match or beat 100B+ general judges on a narrow task. Unaided self-verification is unreliable. The main way judges fail is believing the agent's own claim of success.

### Cited Findings
- AgentRewardBench (Apr 2025, v2 Oct 2025): 1,302 web-agent trajectories from 5 benchmarks and 4 agent LLMs, each labelled by an expert for success, side effects and repetitiveness; 12 judges evaluated — [arXiv 2504.08942](https://arxiv.org/html/2504.08942v2)
- AgentRewardBench overall precision/recall/F1 against expert success labels: GPT-4o (accessibility tree) 69.8/83.1/75.9; Claude 3.7 Sonnet 68.8/81.6/74.7; Llama 3.3 67.7/79.0/72.9; Qwen2.5-VL 64.3/89.8/75.0; GPT-4o-mini 61.5/86.1/71.7; NNetNav 52.5/82.4/64.1. "No judge achieves above 70% precision", so about 30% of runs a judge calls successful are actually failures — [arXiv 2504.08942](https://arxiv.org/html/2504.08942v2)
- In the same paper, rule-based (official benchmark) evaluation has the opposite profile: precision 83.8, recall 55.9, F1 67.1. It under-reports success (GPT-4o WebArena: 42.3% expert vs 25.6% rule-based), often because of exact-match strictness, e.g. a correct answer phrased differently — [arXiv 2504.08942](https://arxiv.org/html/2504.08942v2)
- AgentRewardBench judge error categories: grounding mismatch (judge accepts the agent's description of a screen it did not check), misleading agent reasoning (judge accepts the agent's claim of success), missed instruction details (item added to the cart but never bought), and misreading feasibility. The authors say judges "tend to agree with incorrect agent reasoning" — [arXiv 2504.08942](https://arxiv.org/html/2504.08942v2)
- WebJudge (Online-Mind2Web, Apr 2025): average agreement with humans 83.6% (GPT-4o backbone), 85.7% (o4-mini), and 87.0% for the fine-tuned WebJudge-7B; success-rate gap to humans 3.8% for o4-mini. Earlier WebVoyager-style evaluation agreed much less — [arXiv 2504.01382](https://arxiv.org/html/2504.01382v4); [GitHub](https://github.com/OSU-NLP-Group/Online-Mind2Web)
- Agent-as-a-Judge (Oct 2024, ICML 2025): on DevAI (55 AI-development tasks, 365 hierarchical requirements), an agentic judge that inspects the workspace agrees with the human consensus about 90% of the time, against about 70% for LLM-as-a-judge. It is closer to the consensus than individual human judges are, and it cut evaluation from 86 h and $1,297 to about 2 h and $31 — [arXiv 2410.10934](https://arxiv.org/html/2410.10934v2); [ICML poster](https://icml.cc/virtual/2025/poster/45485)
- ToolRM (Sep 2025): outcome reward models for function calling. ToolRM-1.5B scores 81.88% on FC-RewardBench; the paper says frontier LLM judges exceed 80% and that 1.5B "surpasses gpt-oss-120B". The general LLM-judge baselines were 70B–685B. With a ToolRM-14B verifier, best-of-32 lifts Qwen3-0.6B from 39.5% to 64.4%, above greedy Qwen3-32B (63.8%). Note: the abstract says 1.7B–14B, but the body names 1.5B/7B/14B Qwen2.5 variants — [arXiv 2509.11963](https://arxiv.org/html/2509.11963v2)
- A separate ToolRM-named paper (Oct 2025) reports Qwen3-4B/8B-based reward models reaching up to 17.94% higher pairwise accuracy than frontier LLMs and RMs (from search snippet; not verified in full text) — [arXiv 2510.26167](https://arxiv.org/abs/2510.26167v1)
- AgentRM (Feb 2025): explicit reward models beat implicit RMs and LLM-as-judge for guiding agents and improve the base policy by 8.8 points on average across nine tasks (search snippet) — [arXiv 2502.18407](https://export.arxiv.org/pdf/2502.18407)
- Trajectory-level reward modelling benchmark (2026): judge accuracy is fairly stable under 4k tokens of context but drops sharply past 32k, with several evaluators below chance (search snippet) — [arXiv 2604.08178](https://arxiv.org/pdf/2604.08178)
- Intrinsic self-correction (Oct 2023, ICLR 2024): without external feedback, LLMs struggle to correct their own reasoning and sometimes get worse. Earlier reported gains relied on oracle correctness labels. Self-correction helps more with style or appropriateness — [arXiv 2310.01798](https://arxiv.org/abs/2310.01798)
- τ-bench (Jun 2024, ICLR 2025): gpt-4o function calling reached about 61% pass^1 on retail and 35% on airline. pass^8 on retail was under 25%. pass^k requires all k trials to succeed, so one-trial success overstates reliability — [arXiv 2406.12045](https://arxiv.org/abs/2406.12045v1)
- A 2026 paper argues judge error depends on the version of the agent being judged ("frozen judges, moving agents"). It reports that judges accept failures more often when other agents solved the same task (search snippet, not verified) — [arXiv 2609.34198](https://arxiv.org/pdf/2609.34198)

### Inferences
- For a local ≤4B stack, a general-purpose 4B model used as a zero-shot trajectory judge is likely below the about 64–70% precision of the large judges above, and it would inherit their main weakness: trusting the agent's own text. A narrow fine-tuned judge (ToolRM-1.5B, WebJudge-7B) is the only route to frontier-level judgement at small size, and it needs domain training data.
- Judges should look at evidence (tool results, actual state) instead of the assistant's narrative. Agent-as-a-Judge's gain (70% → 90%) came from inspecting artifacts. Piertanova's `honesty.rs` (claims checked against successful calls) and `citations.rs` (answer checked against returned sources) already follow this "check against evidence" pattern deterministically.
- Rules and LLM judges fail in complementary ways (rules: high precision, low recall; LLM judges: high recall, about 70% precision). This argues for using rules to flag certain failures and a model only for uncertain cases.

### Gaps
- No benchmark found that reports agent-trajectory judge accuracy for models under 1B or general 1–4B models. ToolRM-1.5B is the only small-model number, and it is a fine-tuned, function-call-specific reward model, not a general success judge.
- Process reward models for agents (step-level) were not covered in depth; AgentProcessBench lists a LLaMA-3.2-3B entry, but the number was not readable.

## Implicit user feedback as labels

### Takeaway
Implicit feedback (rephrasing, "that's wrong", corrections, clarification requests) is common in multi-turn chats and humans label it fairly consistently (κ 0.60–0.74), but LLM classifiers detect it only moderately well (81% sparse binary, 42–55% dense). Training directly on it can make models worse. Microsoft's SPUR maps such cues to satisfaction with a weighted F1 of about 74–77 on Copilot thumbs labels, and the rubric can be distilled into an embedding model that needs no LLM at inference.

### Cited Findings
- Liu, Zhang and Choi (Jul 2025; ICML 2025 workshop / EMNLP 2025): taxonomy of implicit feedback in WildChat and LMSYS. Positive; negative split into Rephrasing, Make Aware without Correction, Make Aware with Correction, Ask for Clarification; and no feedback — [arXiv 2507.23158](https://arxiv.org/html/2507.23158v2)
- Same paper: feedback grows with turn depth. In dense annotation, LMSYS feedback appeared in 43/74 turn-2 user messages and 24/25 at turn 5+; WildChat 30/34 at turn 2 and 85/86 at turn 5+. Positive feedback is rare, and refusals are under 3% of responses, so negative feedback mostly reflects unsatisfying answers — [arXiv 2507.23158](https://arxiv.org/html/2507.23158v2)
- Same paper: human agreement (two authors, about 54 conversations) Cohen's κ 0.70 binary, 0.74 three-way, 0.60 fine-grained. LLM detection accuracy: sparse binary 81.1%, dense binary 41.6%, dense three-way 55.35% — [arXiv 2507.23158](https://arxiv.org/html/2507.23158v2)
- Same paper: learning from this feedback as given can degrade models. KTO on LMSYS feedback dropped Vicuna-7b on WildBench from 26.0 to 21.33. SFT on feedback-regenerated responses (WildChat) scored 23.38 vs 28.74 for random-data SFT — [arXiv 2507.23158](https://arxiv.org/html/2507.23158v2)
- WildReward (Feb 2026): most WildChat turns (about 76%) are "neutral ambiguity"; error correction is about 14% (search snippet) — [arXiv 2602.08829](https://arxiv.org/pdf/2602.08829v1)
- Microsoft Research (Mar 2025): starting from WildChat conversations where users showed dissatisfaction, it traces back to the prompt that caused the bad answer. Having an LLM rewrite that prompt produced better responses while keeping the user's intent — [arXiv 2503.16789](https://arxiv.org/html/2503.16789v1)
- SPUR (ACL 2024, Microsoft): an LLM explains SAT/DSAT signals in user utterances, these are summarized into rubrics, and the rubrics are used to score. On de-identified Copilot (web) conversations with explicit thumbs, weighted F1 was 77.4 for SPUR (GPT-4), 74.1 for zero-shot GPT-4, 57.0 for the embedding-based ASAP and 17.8 for an RLHF reward model. Rubric items can be distilled into an embedding-based model for use at scale without prompting — [arXiv 2403.12388](https://arxiv.org/html/2403.12388v2); [MSR blog](https://www.microsoft.com/en-us/research/blog/learning-from-interaction-with-microsoft-copilot-web/)
- Same MSR blog: users are more satisfied when they complete or partly complete cognitively complex tasks — [MSR blog](https://www.microsoft.com/en-us/research/blog/learning-from-interaction-with-microsoft-copilot-web/)

### Inferences
- The next user message is the cheapest and strongest after-the-fact success signal. Rephrasing the same request, "no, I meant…", and corrections can be detected with lexical and embedding rules (high overlap with the previous user message, negation or correction cue words), with no generative judge. They label the *previous* turn, so they suit offline learning and eval mining better than live gating.
- Positive feedback is rare and most turns carry no signal, so the absence of complaint is weak evidence of success. Implicit signals give a sparse, high-precision failure label and not much else.
- Label noise is real: human κ of about 0.6–0.74 means a classifier trained on these labels cannot be judged much above that level. Using feedback directly as reward hurt models, so it fits analysis and rule-tuning better than training.

### Gaps
- No source found that quantifies UI signals (regenerate, edit, copy, thumbs, abandonment) as predictors of dissatisfaction in LLM chat. Search-engine and older dialogue literature exists but was not retrieved.
- No specific "user frustration detection" model numbers were retrieved.

## Memory-worthiness: how systems decide what to save, classifiers, accuracy, failure modes

### Takeaway
Production memory systems mostly decide by prompting an LLM, either inside the reply (Letta/MemGPT tools, LangMem "hot path") or in a background extractor (Mem0's ADD/UPDATE/DELETE/NOOP, LangMem managers). No trained, published "is this a durable user fact?" classifier with precision/recall was found. The closest work (2026) is memory *admission control*: A-MAC combines mostly rule-based features with one LLM utility call, and SAGE uses a novelty gate to skip LLM writes. ChatGPT's own memory saves 96% of entries without being asked, 28% contain GDPR personal data, and some memories go beyond what the user said.

### Cited Findings
- Letta (MemGPT): the agent itself decides what goes into core memory, what is archived and what is searched, through memory tools. `core_memory_append/replace` are now legacy; current tools are `memory_insert`, `memory_replace`, `memory_rethink`, `memory_finish_edits` — [Letta docs](https://docs.letta.com/advanced/memory-management); [review](https://zby.github.io/commonplace/agent-memory-systems/reviews/letta/)
- LangMem: two modes. "Hot path": the agent calls manage/search memory tools during the conversation, which adds latency. "Background": a memory manager extracts memories from a finished conversation, can be limited to inserts, and can be given profile/episode schemas. No explicit save criteria beyond the prompt were found — [LangMem conceptual guide](https://langchain-ai.github.io/langmem/concepts/conceptual_guide); [LangMem launch](https://blog.langchain.com/langmem-sdk-launch)
- Mem0 (Apr 2025): an LLM extracts candidate facts; for each, the top-5 similar memories are retrieved and the LLM picks ADD / UPDATE / DELETE / NOOP. It reports +26% relative on LOCOMO LLM-judge over OpenAI memory and 91% lower p95 latency (66.9 vs 52.9 per secondary write-ups; metric naming inconsistent). Mem0's newer research page describes a single-pass ADD-only extraction — [arXiv 2504.19413](https://arxiv.org/abs/2504.19413); [Mem0 research](https://mem0.ai/research-3)
- No per-operation precision/recall for Mem0's extraction step was found (search result note) — [arXiv 2504.19413](https://arxiv.org/abs/2504.19413)
- ChatGPT memory study (Feb 2026; 80 participants, 2,050 memory entries from 65): only about 4% (84) of entries followed an explicit save/forget request (regex-detected, a lower bound), and 96% were created by ChatGPT on its own. 28% contain GDPR personal data; 7% special-category data (61% of those health); 91% of participants had personal data stored; 52% of entries hold psychological (Theory of Mind) content, mostly desires (73%) — [arXiv 2602.01450](https://arxiv.org/html/2602.01450v1)
- Same study, grounding: exact-match rate against the user's text is 84% with full history but only 47% against the current message alone. An LLM judge rated 77% as stated or paraphrased, 14% inferred, 5% weakly supported and 4% unsupported. Failure examples: "bands like Nirvana" became "User likes Nirvana"; a cheap-meals request became a stated diet goal — [arXiv 2602.01450](https://arxiv.org/html/2602.01450v1)
- Same study: open models (Qwen2.5-32B, Gemma3-27B, GPT-OSS-20B; ICL and fine-tuning) reproduced ChatGPT memory extraction at about 60% semantic similarity. Human raters judged 77.8% (FT) / 83.8% (ICL) similar, at 130–390 ms per query. The reproductions stored *more* sensitive content (31.6–35% vs 28%) — [arXiv 2602.01450](https://arxiv.org/html/2602.01450v1)
- A-MAC, Adaptive Memory Admission Control (Mar 2026, ICLR 2026): five interpretable factors (future utility, factual confidence, semantic novelty, temporal recency, content-type prior). Features are extracted by "lightweight rule-based" methods plus one LLM utility assessment. LoCoMo F1 0.583, latency 31% lower than LLM-native memory systems. The content-type prior is the most influential factor — [arXiv 2603.04549](https://arxiv.org/abs/2603.04549)
- SAGE (2026): a novelty gate sends clearly new facts to Add, clearly redundant ones to Noop, and only ambiguous ones to an LLM merge. On A-Mem it skips about 16–18% of LLM write calls across five models (search snippet; full text not readable) — [arXiv 2605.30711](https://arxiv.org/pdf/2605.30711)
- Other write-gating work: salience-scored write-time gating with a learned threshold — [arXiv 2603.15994](https://arxiv.org/html/2603.15994v1); a goal-relevance LLM gate with a bounded episodic buffer — [NeurIPS 2026 listing](https://neurips.cc/virtual/2026/163654). Memory-R1 trains a memory manager with RL rewarded by downstream QA (as summarized in search results; not verified)
- PersistBench (Feb 2026; 500 human-verified samples, 18 models): harms from *using* stored memories. Cross-domain leakage median 53% (GPT-5.2 4.0% to Qwen3-235B-Thinking 91.0%); memory-induced sycophancy median about 97–98%, with 14 models above 95%. Beneficial memory-use failure median 16.5% — [arXiv 2602.01146](https://arxiv.org/html/2602.01146v1)

### Inferences
- The A-MAC finding that the content-type prior matters most supports cheap gates for local use: a rule or embedding check for *what kind* of utterance it is (first-person stable fact or preference vs question, task request or one-off) does most of the work. Novelty against existing memories is an embedding comparison, not a generation.
- Piertanova's current extractor rules (keep only text found in the user's message, grow fragments to sentences, drop questions and single words, user review before saving) directly target the failures seen in ChatGPT: inferred or over-extrapolated memories (14% + 5% + 4% not directly stated) and saving without consent (96% unrequested). The verbatim-grounding rule rules out the "Nirvana" class of error by design.
- Saving is only half the risk: PersistBench shows stored memories cause leakage and sycophancy when used. Scoping (global/project/session) and selective retrieval matter as much as the write gate.

### Gaps
- No published trained classifier for "durable user fact/preference vs not" with precision/recall on real chat data was found; A-MAC reports only end-to-end LoCoMo F1.
- Zep/Graphiti and A-MEM write policies were not retrieved. Official OpenAI and Anthropic memory documentation was not fetched directly; the ChatGPT study accessed OpenAI's Memory FAQ on 23 Jan 2026.
- No quantitative rate of "saved trivia" or "saved questions" was found; the ChatGPT study does not measure them.

## Deterministic failure signals in tool-using loops vs semantic judgement

### Takeaway
Failure taxonomies show many failures are structural (step repetition, ignoring termination conditions, missing or incorrect verification), and rule-based checks have high precision but low recall (AgentRewardBench: 83.8 precision / 55.9 recall). No source quantified what share of agent failures surface-level signals (tool errors, repeats, empty or cut-off answers, unfulfilled claims) explain on their own.

### Cited Findings
- MAST, "Why Do Multi-Agent LLM Systems Fail?" (Mar 2025, NeurIPS 2025): 14 failure modes in 3 groups (system design, inter-agent misalignment, task verification), built from 150 traces and extended to 1,600+ traces over 7 frameworks. Human κ = 0.88. An o1-based LLM annotator agrees with experts at κ = 0.77 (0.79 on unseen systems). Dataset and annotator released — [arXiv 2503.13657](https://arxiv.org/html/2503.13657v3)
- AgentRewardBench experts also label repetitiveness and side effects, and the judge failures include "item added but never purchased" (unfulfilled action), which an evidence check against the action log could catch — [arXiv 2504.08942](https://arxiv.org/html/2504.08942v2)
- Rule-based success checks: precision 83.8, recall 55.9 against experts — [arXiv 2504.08942](https://arxiv.org/html/2504.08942v2)
- τ-bench's pass^k shows the same task flips between success and failure across trials, so a single-run label is noisy — [arXiv 2406.12045](https://arxiv.org/abs/2406.12045v1)

### Inferences
- Deterministic signals are a high-precision failure detector: tool error, identical repeated failure, loop-guard skip, empty or markup-only answer, `finish_reason: length`, repetition stop, honesty correction, citation-out-of-range. When they fire, the turn very likely went wrong. They cannot detect a fluent, wrong answer (the "wrong_answer" class), which needs either evidence comparison or a semantic judge.
- Practical layering for ≤4B: (1) deterministic signals live; (2) next-user-turn implicit feedback (rephrase/correction detection) after the fact; (3) a small fine-tuned judge or user review only for the uncertain rest.

### Gaps
- No study found that measures the share of agent failures explained by surface signals vs needing semantic judgement. Piertanova's own eval harness failure types (missed_call, invalid_arguments, wrong_answer, etc.) could produce this split locally.

## Label noise and human disagreement

### Takeaway
Human agreement bounds what any classifier can reach: about 89% for agent success (AgentRewardBench), κ 0.88 for failure-mode labels (MAST), κ 0.60–0.74 for implicit feedback type. Individual humans can agree with the consensus *less* than a strong judge does (Agent-as-a-Judge). No human-agreement figure for memory-worthiness decisions was found.

### Cited Findings
- AgentRewardBench: 89.3% inter-annotator agreement on success (GPT-4o WebArena trajectories, second annotator) — [arXiv 2504.08942](https://arxiv.org/html/2504.08942v2)
- MAST: human κ = 0.88 on failure modes after iterative refinement; LLM-human κ = 0.77 — [arXiv 2503.13657](https://arxiv.org/html/2503.13657v3)
- Implicit feedback: κ 0.70 binary, 0.74 three-way, 0.60 fine-grained — [arXiv 2507.23158](https://arxiv.org/html/2507.23158v2)
- Agent-as-a-Judge: the agent judge aligns with the human consensus (about 90%) more closely than individual human evaluators do — [arXiv 2410.10934](https://arxiv.org/html/2410.10934v2)
- ChatGPT memory reproduction: human raters judged 77.8–83.8% of open-model memories similar to ChatGPT's, which shows "the right memory" is a fuzzy target, not a single answer — [arXiv 2602.01450](https://arxiv.org/html/2602.01450v1)

### Inferences
- Targets above about 85–90% agreement for success labels, or about 0.7 κ for feedback-type labels, are probably not meaningful. For memory, user review (Save/Dismiss) is effectively the ground-truth label, and logging those decisions would give a local, private dataset for tuning a gate.

### Gaps
- No human-human agreement statistic for "should this be remembered" decisions was found in any source.
