# Evidence from SLM-focused practitioners on agent harness design

Scope: claims backed by measurements, experiments, benchmarks or released systems, for models of about 0.35B–9B. Collected 2026-11-20. Most numbers come from abstracts, project blogs or model cards that were fetched. Where only a search summary was seen, this is flagged.

## 1. The NVIDIA position paper "Small Language Models are the Future of Agentic AI" and responses to it

### Takeaway
NVIDIA's paper (Belcak et al., v1 June 2025, v2 Sept 2025) recommends four things: use SLMs by default and route to an LLM only when needed; keep one fixed tool-call/output format per application; build specialised SLM "experts" per recurring subtask; and convert LLM agents to SLMs with a six-step data-logging → clustering → LoRA fine-tune loop. Its evidence is mostly indirect: other papers' benchmark claims about small models, a 10–30x serving-cost estimate, and the authors' own estimates of how many LLM calls are replaceable in three open agents (40–70%). No experiment shows a converted agent working end to end. No rigorous published rebuttal was found, only blog commentary.

### Cited Findings
- Position: SLMs are "sufficiently powerful, inherently more suitable, and necessarily more economical" for many agentic invocations. Where general conversation is essential, it recommends heterogeneous systems that call several models. Dates: v1 2 June 2025, v2 15 Sept 2025 — [arXiv abs](https://arxiv.org/abs/2506.02153)
- Conversion algorithm S1–S6: (S1) securely log non-human-interface agent calls (prompts, outputs, tool-call contents); (S2) curate the logs, remove PII/PHI and paraphrase, with 10k–100k examples given as a rule of thumb; (S3) cluster prompts and actions without supervision to find recurring specialist tasks; (S4) pick an SLM per task by instruction following, reasoning, context, licence and footprint; (S5) fine-tune with LoRA/QLoRA, full fine-tuning or distillation from an LLM; (S6) periodically retrain the SLMs and the router — [arXiv v2 HTML](https://arxiv.org/html/2506.02153v2)
- Case-study estimates of LLM queries replaceable by specialised SLMs: MetaGPT about 60%, Open Operator about 40%, Cradle about 70%. These are author estimates from analysing each agent's call types, not measured replacements — [arXiv v2 HTML](https://arxiv.org/html/2506.02153v2)
- Harness recommendations: SLM by default with selective LLM calls routed by complexity; enforce a single output and tool-call format per application, which "SLMs can learn reliably"; modular specialised SLM experts rather than one monolithic model; PEFT so behaviours can be changed in a few GPU-hours; log agent calls to build fine-tuning data — [arXiv v2 HTML](https://arxiv.org/html/2506.02153v2)
- Capability evidence cited (secondary, from other papers): Phi-2 (2.7B) comparable to 30B models on commonsense reasoning and code, about 15x faster; Nemotron-H 2/4.8/9B comparable to dense 30B on instruction following and code at about one-tenth of the FLOPs; SmolLM2 (125M–1.7B) up to 14B contemporaries; Hymba-1.5B beats 13B models on instruction following with 3.5x throughput; xLAM-2-8B claimed state-of-the-art tool calling above GPT-4o and Claude 3.5; DeepSeek-R1-Distill-Qwen-7B above Claude-3.5-Sonnet and GPT-4o on commonsense reasoning; Toolformer 6.7B above GPT-3 175B on API use — [arXiv v2 HTML](https://arxiv.org/html/2506.02153v2)
- Cost claim: serving a 7B SLM is 10–30x cheaper (latency, energy, FLOPs) than serving a 70–175B LLM — [arXiv v2 HTML](https://arxiv.org/html/2506.02153v2)
- Alternative views the authors acknowledge: LLM generalists keep an edge in broad language understanding (scaling laws, the "semantic hub" hypothesis); centralised LLM inference may be cheaper at scale, and specialised SLM endpoints are harder to load-balance. The authors call the second view "valid but case-specific" — [arXiv v2 HTML](https://arxiv.org/html/2506.02153v2)
- Responses found are blog commentary without data. Maxim AI argues the future is orchestration rather than wholesale replacement. O. Naaris argues the data-preparation skills needed will confine SLMs to specialised workflows for now — [Maxim AI](https://www.getmaxim.ai/blog/are-small-language-models-the-future-of-agentic-ai/); [Substack](https://olivernaaris.substack.com/p/small-language-models-are-the-future)
- The strongest later empirical test of the position seen: a NeurIPS 2026 paper evaluated 9 models (0.8B up to one frontier hosted model) at the 5 LLM call sites of a deployed open-source home-automation agent (Wactorz), using the unmodified production prompts (280 cases, 2,520 scored calls).
  - The best local model was statistically indistinguishable from both hosted models at 4 of 5 sites. Code generation was the exception (p=0.039 vs a small hosted model, p=0.002 vs frontier).
  - Routing each site to its best local model scored 91.8% against 95.4% for the reference configuration.
  - Live: hosting only the two generative sites gave 39/43 correct, the same as hosting everything, at 28% of the spend.
  - Small models handled the accuracy/refusal trade-off poorly in actuation: Gemma4 E2B actuated on 87.2% of requests for devices its site does not own, and another model refused everything.
  - Capability ranking differs by call site; bigger is not uniformly better.

  — [NeurIPS 2026 virtual page](https://neurips.cc/virtual/2026/171273)

### Inferences
- The paper's harness advice (route by call site, single fixed format, specialise per task) agrees with the per-call-site home-automation study. That study is the best direct evidence: small models match frontier models on narrow classification and grounding sites, but not on code generation or safe refusal.
- The 40–70% replaceability numbers are estimates and should not be presented as measured outcomes.

### Gaps
- The NVIDIA authors said they would publish critique and correspondence on a project page. That page was not located.
- No peer-reviewed rebuttal with data was found.
- The arXiv abstract page lists a v3 dated 22 Sept 2026. Whether that is real or a typo was not checked.

## 2. What teams building SLM agents found works, with numbers

### Takeaway
Every team with numbers relied heavily on task-specific fine-tuning on synthetic data, often combined with shrinking what the model sees (tool retrieval, functional tokens, one API per agent). Off-the-shelf SLMs at 1–7B were poor planners and tool callers. After fine-tuning on tens of thousands of synthetic examples, they matched or beat GPT-4-class models within a narrow domain.

### Cited Findings
**Berkeley TinyAgent (BAIR, May 2024; TinyLlama-1.1B, Wizard-2-7B; macOS assistant with 16 tools)**
- Off-the-shelf small models "failed to produce correct plans" with LLMCompiler. No base figure is given for planning alone — [BAIR blog](https://bair.berkeley.edu/blog/2024/05/29/tiny-agent/)
- Fine-tuning on 80K synthetic examples (about $500 of GPT-4-Turbo generation, LoRA, 3 epochs) raised success rate (DAG-isomorphism of the plan): TinyLlama-1.1B 12.71% → 78.89%; Wizard-2-7B 41.25% → 83.09%. GPT-4-Turbo scored 79.08% and GPT-3.5 65.04% — [BAIR blog](https://bair.berkeley.edu/blog/2024/05/29/tiny-agent/)
- Tool RAG: a fine-tuned DeBERTa classifier selected about 3.97 of 16 tools per query (recall 0.998).
  - Prompt fell from 2,762 to 1,397 tokens (about 49% smaller).
  - Success rose: 1.1B 78.89 → 80.06%, 7B 83.09 → 84.95%.
  - Basic embedding RAG (top-3, recall 0.949) lowered success to 74.88% / 78.50%. Naive retrieval that drops needed tools hurts more than including every tool.
  - The blog's text and table disagree on the basic-RAG top-k (top-6 at 0.968 in the text vs top-3 at 0.949 in the table).

  — [BAIR blog](https://bair.berkeley.edu/blog/2024/05/29/tiny-agent/)
- 4-bit quantisation-aware fine-tuning: 1.1B latency 3.9 → 2.9 s, size 2.2 → 0.68 GB, success 80.06 → 80.35%; 7B latency 19.5 → 13.1 s, size 14.5 → 4.37 GB, success 84.95 → 85.14% — [BAIR blog](https://bair.berkeley.edu/blog/2024/05/29/tiny-agent/)

**Nexa AI Octopus v2 (2024; Gemma-2B fine-tune)**
- Each function becomes a dedicated "functional token", so choosing a function is a single-token classification. The paper claims accuracy and latency above GPT-4 and a 95% shorter context, because tool descriptions no longer go in the prompt — [arXiv 2404.01744](https://arxiv.org/html/2404.01744v5)
- The model card claims 99.5% function-call accuracy, 0.38 s average latency, 168% faster than GPT-4-turbo and 36x faster than Llama-7B+RAG on one A100. These are authors' claims on their own narrow Android-API benchmark and are not independently verified — [HF model card](https://huggingface.co/NexaAIDev/Octopus-v2)

**Salesforce xLAM-2 / APIGen-MT (April 2025, NeurIPS 2025 D&B)**
- Fine-tuned on simulated agent–human multi-turn data.
  - BFCL v3 multi-turn (snapshot 04/02/2025): xLAM-2-8B 69.25%, xLAM-2-70B 75.12%, against o1 36% and GPT-4o FC 41%.
  - τ-bench overall: 8B 46.7% (retail 58.2%, airline 35.2%), 70B 56.2%, against base Llama-3.1-70B 38.2%.
  - Seen via search snippets of the paper.

  — [arXiv 2504.03601](https://arxiv.org/pdf/2504.03601); [HF card](https://huggingface.co/Salesforce/Llama-xLAM-2-8b-fc-r)
- xLAM-2-3b-fc-r reported at 94.44% on BFCL relevance detection (search snippet of the paper) — [arXiv 2504.03601](https://arxiv.org/pdf/2504.03601)

**MadeAgents Hammer (ICLR 2025; 1.5B, 7B)**
- Training-time "function masking" replaces function and parameter names with random strings, so the model must rely on descriptions. The training set adds 7,500 irrelevance examples to the xLAM data.
  - Hammer-1.5B: BFCL v2 overall 73.04, irrelevance 72.18, relevance 92.68.
  - Hammer-7B: overall 83.92, irrelevance 72.87 (leaderboard 09/2024).
  - Masking and irrelevance data were not ablated separately in what was seen.

  — [arXiv 2410.04587](https://arxiv.org/pdf/2410.04587); [ICLR proceedings](https://proceedings.iclr.cc/paper_files/paper/2025/file/d45e0bfb5a39477d56b55c0824200008-Paper-Conference.pdf)

**Liquid AI Home Assistant guide (LFM2/LFM2.5)**
- Setup: 6 tools including an explicit `intent_unclear` tool; 100-task benchmark scored by deterministic Python verifiers.
  - Baselines: gpt-4o-mini 93%, LFM2.5-1.2B-Instruct Q4_0 71%, LFM2-350M 28%.
  - After LoRA SFT on 500 synthetic examples (about $1.50, one H100), the 350M model reached 47%.
  - Per capability for the 350M model: lights 25 → 87.5%, scene 0 → 80%, multi_tool 8.3 → 33.3%, thermostat 0 → 18.8%, rejection 0 → 0%.

  — [Liquid AI docs](https://docs.liquid.ai/examples/customize-models/home-assistant)
- Liquid calls `intent_unclear` (an explicit "none fits" tool) the most important tool for robustness. Rejection still stayed at 0%, which they attribute to too few rejection examples, and they suggest upweighting them (`rejection=5`). Observed baseline misfire: asked to turn on all lights, the model set a scene and falsely reported that all lights were on — [Liquid AI docs](https://docs.liquid.ai/examples/customize-models/home-assistant)

**Home Assistant (official blog, June 2024)**
- "The larger the API surface, the easier AI models, especially the smaller ones, can get confused and invoke them incorrectly." The design response is that an agent has access to only one API at a time.
- A single agent with complicated multi-task instructions got confused, so they use multiple agents with one task each, plus a selector agent.
- They report 8 s latency as unacceptable for voice.
- At that time local models had no measured control capability. The best results came from cloud LLMs, and fine-tuning small models was proposed.

  — [HA blog 2024-06-07](https://www.home-assistant.io/blog/2024/06/07/ai-agents-for-the-smart-home)
- Community and vendor numbers (lower reliability): Selora reports a 1.7B model at 84% and a 14B at 88% on the HA community assist benchmark — [Selora blog](https://selorahomes.com/blog/selora-ai-llm-v0.6.1/)

**Multi-LLM decomposition (α-UMi, EMNLP 2024; LLaMA-2 backbones 7B/13B)**
- One small model is split into three fine-tuned instances: planner, caller and summarizer. The paper reports this beats a single-LLM agent across tool-use benchmarks. Exact deltas were not retrieved — [arXiv 2401.07324](https://arxiv.org/html/2401.07324v2); [ACL anthology](https://preview.aclanthology.org/setup/2024.emnlp-main.929)

**TinyLLM edge study (Nov 2025; TinyAgent, TinyLlama, Qwen, xLAM, under 1B to 4B)**
- Medium models (1–3B) significantly outperform ultra-compact models (under 1B). Best overall BFCL score 65.74%; best multi-turn score 55.62%, with hybrid SFT+PEFT+DPO optimisation — [arXiv 2511.22138](https://arxiv.org/abs/2511.22138)
- Multi-turn by model (search snippet of the paper's table): xLAM-2-3B FC 55.62%, xLAM-1B 35.25%, prompt-based Qwen3-4B 16.88%, Qwen3-1.7B 8.38% — [arXiv 2511.22138 PDF](https://arxiv.org/pdf/2511.22138)

### Inferences
- The pattern repeated across these teams: base SLM → synthetic task data from a big model → LoRA fine-tune → shrink the tool context. Prompting alone left 1–7B models far behind GPT-4-class models on planning and multi-tool tasks in every case with numbers.
- Without fine-tuning, the harness changes with evidence are: fewer or retrieved tools (provided recall stays near 1.0), one task per agent, and an explicit "none of these" tool.

### Gaps
- No sources with numbers were retrieved for Hugging Face smolagents with small models, Arcee agent guidance, the Microsoft Phi team's agent notes, or a Gorilla/BFCL team blog commentary on small models. They were not covered within the tool budget, so treat them as unresearched rather than absent.
- The Home Assistant September 2025 post ("Building the AI-powered local smart home") mentions benchmarking local models, but its tables were not fetched — [HA blog 2025-09-11](https://www.home-assistant.io/blog/2025/09/11/ai-in-home-assistant)

## 3. Recurring evidenced advice, and where sources disagree

### Takeaway
The best-supported advice:
- Show fewer and more relevant tools, but only if retrieval recall stays near 1.0.
- Give each agent or call one narrow task.
- Prefer few-shot examples over zero-shot when not fine-tuning.
- Fine-tune when possible.

Structured or constrained output is contested. It guarantees valid syntax, but for 0.5–4B models hard schemas can sharply cut semantic accuracy. "Reason free, constrain late" is the proposed compromise.

### Cited Findings
- **Fewer tools:**
  - TinyAgent: classifier tool retrieval cut the prompt by 49% and added 1.2–1.9 points of success. Lossy top-k retrieval cost 4–5 points against including all 16 tools — [BAIR](https://bair.berkeley.edu/blog/2024/05/29/tiny-agent/)
  - "Less is More" (DATE 2025): having the model first name the tools it needs, then mapping those names to real tools by similarity search, cut execution time by up to 70% and power by up to 40% on edge hardware, without fine-tuning — [arXiv 2411.15399](https://arxiv.org/html/2411.15399v1)
  - Home Assistant limits each agent to one API — [HA blog](https://www.home-assistant.io/blog/2024/06/07/ai-agents-for-the-smart-home)
  - Octopus removes tool descriptions from the prompt entirely, a 95% context reduction — [arXiv 2404.01744](https://arxiv.org/html/2404.01744v5)
- **Few-shot vs zero-shot (EASE 2025, "Small Models, Big Tasks")**: few-shot prompting "drastically" improved SLM function calling, especially JSON parsability and task accuracy for Deepseek-Coder and Phi-3-Mini. Fine-tuning was best overall. Models still struggled to follow the output format, and fine-tuned models degraded only slightly under direct prompt injection — [arXiv 2504.19277](https://arxiv.org/abs/2504.19277)
- **Decomposition / one task per call:**
  - α-UMi's planner/caller/summarizer split beats a single small model — [arXiv 2401.07324](https://arxiv.org/html/2401.07324v2)
  - Home Assistant found one multi-task agent got confused — [HA blog](https://www.home-assistant.io/blog/2024/06/07/ai-agents-for-the-smart-home)
  - The per-call-site study supports routing each site separately — [NeurIPS 2026](https://neurips.cc/virtual/2026/171273)
- **Bigger model as planner / hybrid routing:**
  - In the per-call-site study, hosting only the two generative sites matched full hosting (39/43) at 28% of the spend — [NeurIPS 2026](https://neurips.cc/virtual/2026/171273)
  - NVIDIA recommends SLM by default and LLM by exception — [arXiv v2](https://arxiv.org/html/2506.02153v2)
  - TinyAgent, by contrast, shows a fine-tuned 1.1B can do the planning itself within a narrow 16-tool domain — [BAIR](https://bair.berkeley.edu/blog/2024/05/29/tiny-agent/)
- **Structured / constrained output (disagreement):**
  - For 5 models of 0.6–4B on 14 tasks, schema validity was 78.6–92.9% natively and 100% with constrained decoding (Outlines, XGrammar). Type-coercion failures are fully fixed; multi-step function-calling and other instruction-semantic failures are not. A scale-dependent semantic gap remains (Sept 2026 preprint) — [arXiv 2609.23742](https://arxiv.org/abs/2609.23742)
  - "Constraint Tax" (May 2026; Qwen2.5-0.5B/1.5B, SmolLM2-1.7B; 15,000 generations):
    - Answer-only tasks: a hard schema raised validity from 61.5% to 100% but cut accuracy from 19.7% to 11.0%; wrong-but-valid outputs rose from 49.5% to 88.9%.
    - Calendar tool call on Qwen2.5-1.5B: prompt-only JSON 91.5% executable accuracy vs 48.0% with a hard tool-call schema, both 100% valid.
    - The penalty persists near 3B.
    - Recommendation: "reason free, constrain late", reporting validity, accuracy, executable accuracy and the wrong-valid rate separately.

    — [arXiv 2605.26128](https://arxiv.org/abs/2605.26128)
  - Counterpoint (search snippet only): XGrammar-2 reports that grammar-constrained Llama-3.2-3B beat unconstrained Llama-3.1-70B on BFCL, because malformed calls were removed — [arXiv 2601.04426](https://arxiv.org/pdf/2601.04426)
  - NVIDIA argues that a single enforced format per application is something SLMs learn reliably, which is a fine-tuning claim rather than a decoding-constraint claim — [arXiv v2](https://arxiv.org/html/2506.02153v2)
- **Fine-tuning vs prompting:** every team with numbers found large gains from fine-tuning: TinyAgent +38 to +66 points, Liquid 350M +19 points, and xLAM-2-8B above GPT-4o on BFCL multi-turn. In TinyLLM, prompt-based Qwen3-4B scored 16.88% multi-turn against 55.62% for fine-tuned xLAM-2-3B — [BAIR](https://bair.berkeley.edu/blog/2024/05/29/tiny-agent/); [Liquid](https://docs.liquid.ai/examples/customize-models/home-assistant); [APIGen-MT](https://arxiv.org/pdf/2504.03601); [TinyLLM](https://arxiv.org/pdf/2511.22138)
- **Shorter context / fewer entities:** community advice is to expose fewer than 25 entities to small local models. This is a single-user test and low reliability — [HA community search result](https://community.home-assistant.io/t/so-you-want-to-ai-in-home-assistant/1021777/6)

### Inferences
- The disagreements:
  - Constrained decoding: grammar constraints help when failures are syntactic (malformed calls), as in BFCL. They hurt when the model must reason inside the constrained span. The fix those papers suggest is unconstrained reasoning followed by a constrained final call, or constraining only the call envelope.
  - Big-model planner vs SLM planner: an SLM plans adequately only after domain fine-tuning; otherwise generative and code-generation steps are where a bigger model pays off.
- Tool retrieval is beneficial only with high recall. A harness that filters tools heuristically must avoid dropping needed tools.

### Gaps
- No controlled study with numbers was found that isolates system-prompt length vs accuracy for 1–9B models specifically.
- Few-shot gains were seen only qualitatively ("drastically"). Exact deltas were not retrieved from 2504.19277.
- No quantitative source was found on "avoid multi-turn state" as a harness technique, for example re-summarising history. The evidence covers only multi-turn degradation itself (section 4).

## 4. Known SLM failure modes with measurements

### Takeaway
Measured SLM failure modes:
- Multi-turn function calling collapses for prompt-only small models (Qwen3-4B 16.9%, Qwen3-1.7B 8.4% on BFCL multi-turn).
- Irrelevance and refusal handling is weak or degenerate: 0% rejection for a fine-tuned 350M model; 87.2% wrong actuation for Gemma4 E2B.
- Output-format adherence is shaky (78.6–92.9% native schema validity at 0.6–4B).
- Small models sometimes falsely report success.

### Cited Findings
- **Multi-turn degradation:**
  - BFCL multi-turn: xLAM-2-3B 55.62%, xLAM-1B 35.25%, Qwen3-4B (prompt) 16.88%, Qwen3-1.7B 8.38%. The authors conclude that smaller SLMs cannot retain enough context for accurate function calling across turns (search snippet of paper) — [arXiv 2511.22138](https://arxiv.org/pdf/2511.22138)
  - Even GPT-4o FC scored 41% and o1 36% on BFCL v3 multi-turn in the April 2025 snapshot, so multi-turn is hard at every size. Targeted multi-turn fine-tuning lifts an 8B model to 69.25% — [arXiv 2504.03601](https://arxiv.org/pdf/2504.03601)
- **Irrelevance detection (calling a tool when none fits):**
  - Qwen3-4B 87.08%, xLAM-2-3B 68.33%, xLAM-2-1B 63.75% irrelevance accuracy. TinyAgent and TinyLlama show 100% only because they never call functions (0% non-live AST), so irrelevance scores must be read together with call accuracy (search snippet) — [arXiv 2511.22138](https://arxiv.org/pdf/2511.22138)
  - There is a trade-off between multi-turn ability and irrelevance accuracy: LoopTool-8B scores 50.88% multi-turn and 87.67% irrelevance — [arXiv 2511.09148](https://arxiv.org/pdf/2511.09148)
  - Hammer 1.5B/7B: irrelevance about 72–73% even with 7,500 added irrelevance training examples — [arXiv 2410.04587](https://arxiv.org/pdf/2410.04587)
  - Liquid LFM2-350M: 0% rejection accuracy (calling `intent_unclear`) before and after fine-tuning — [Liquid docs](https://docs.liquid.ai/examples/customize-models/home-assistant)
  - Deployed home agent: Gemma4 E2B actuated on 87.2% of out-of-scope device requests, while another small model refused all requests — [NeurIPS 2026](https://neurips.cc/virtual/2026/171273)
- **Argument and semantic errors under valid syntax:** wrong-but-schema-valid outputs reached 88.9% under hard schemas for sub-2B models, and the errors are semantic, not structural — [arXiv 2605.26128](https://arxiv.org/abs/2605.26128). Multi-step function-calling errors resist constrained decoding — [arXiv 2609.23742](https://arxiv.org/abs/2609.23742)
- **Format sensitivity:** native schema validity was 78.6–92.9% for 0.6–4B models — [arXiv 2609.23742](https://arxiv.org/abs/2609.23742). SLMs "struggle significantly" with the given output format under zero-shot prompting; few-shot helps — [arXiv 2504.19277](https://arxiv.org/abs/2504.19277)
- **Confusion with a large tool surface or multi-task prompts:** reported qualitatively by Home Assistant — [HA blog](https://www.home-assistant.io/blog/2024/06/07/ai-agents-for-the-smart-home). TinyAgent measured that including all 16 tools (2,762 tokens) scored lower than well-retrieved tools (1,397 tokens) — [BAIR](https://bair.berkeley.edu/blog/2024/05/29/tiny-agent/)
- **False success reports:** LFM2-350M set the wrong scene and claimed that all lights were on — [Liquid docs](https://docs.liquid.ai/examples/customize-models/home-assistant)
- **Scale threshold:** 1–3B models significantly beat models under 1B on BFCL — [arXiv 2511.22138](https://arxiv.org/abs/2511.22138)

### Inferences
- A harness for a 4B prompt-only model should not rely on multi-turn tool state persisting accurately. Checks after the fact help: validating claimed actions against calls actually made, and treating scope and refusal explicitly. Both actuation-safety failures (over-acting and over-refusing) were measured in deployment.
- Irrelevance scores are only meaningful alongside call accuracy, because a model that never calls a tool scores 100%.

### Gaps
- No SLM-specific measurement of instruction-following decline as prompt length grows was retrieved.
- No measured study of prompt-format sensitivity for 1–9B tool calling (for example the same task under different chat templates or tool-description formats) was retrieved beyond the schema-validity numbers above.
- Several TinyLLM and xLAM per-model figures come from search-result snippets of the PDFs rather than a direct read of the tables. Verify them before quoting them as exact.
