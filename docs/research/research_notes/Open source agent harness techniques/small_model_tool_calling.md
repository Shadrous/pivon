# Reliable tool calling for small models (1B–8B): techniques in open-source harnesses and inference stacks

Research date: 2026-11-20. About 19 tool calls. Wherever a figure comes from a vendor or an aggregator rather than the primary paper, the note says so. Sources I did not open are listed under Gaps and never presented as facts.

## Constrained/grammar decoding for tool calls, and whether it hurts reasoning

### Takeaway
The main stacks constrain only the tool-call region. llama.cpp uses "lazy" grammars that switch on when a trigger string or token appears. vLLM uses structured outputs only for `required` or named tool choice, or for `strict` tools. Free text and reasoning stay unconstrained. The research says tight format constraints can hurt reasoning, and that letting reasoning happen before the constrained span recovers it (CRANE: up to about 10 points).

### Cited Findings
- llama.cpp tool calling needs `--jinja`. A model with a recognised template gets a native handler. Otherwise the server falls back to a "Generic" handler, which the docs say "may consume more tokens and be less efficient than a model's native format". The template can be overridden with `--chat-template-file`, and the docs suggest `--chat-template chatml` for models without a tool template. — [llama.cpp docs/function-calling.md](https://github.com/ggml-org/llama.cpp/blob/master/docs/function-calling.md)
- llama.cpp warns that extreme KV-cache quantization such as `-ctk q4_0` can "substantially degrade" tool-calling performance. This matters for Piertanova's `engine.kv_cache = q4_0` option; q8_0 is the default there. — [llama.cpp function-calling.md](https://github.com/ggml-org/llama.cpp/blob/master/docs/function-calling.md)
- Native handlers listed in the doc: Llama 3.1/3.2/3.3, Functionary v3.1/v3.2, Hermes 2/3, Qwen 2.5 (including Coder), Mistral Nemo, Firefunction v2, Command R7B, DeepSeek R1 (marked work in progress and "reluctant" to call tools) and GPT-OSS (Harmony). Some handlers also extract reasoning. Parallel calls are off by default and turned on with `parallel_tool_calls: true`. — [llama.cpp function-calling.md](https://github.com/ggml-org/llama.cpp/blob/master/docs/function-calling.md)
- How lazy grammars work (PR #9639). A grammar of the form `.* "<tool_call>" constrained` fails because the leading `.*` matches eagerly, and constraining the whole output would block plain answers. So the grammar stays inactive until a trigger word or token appears. Output before the trigger is free; output after it must match the tool schema. Triggers per family: Hermes `<tool_call>`, Mistral Nemo `[TOOL_CALLS]`, Functionary `<function=` / `>>>toolN`, Llama 3.x `<|python_tag|>`, `{"name": "toolN"` and a bare `{"name":`, Firefunction `functools[`. The Generic handler has no lazy grammar: a single JSON schema covers either a tool call or content. With `tool_choice: "required"` the grammar is not lazy. — [llama.cpp PR #9639](https://github.com/ggml-org/llama.cpp/pull/9639)
- The bare `{"name":` trigger was added because "very small Llama 1B/3B models get confused quickly". A Q4_K_M Functionary build was "too dumb for function call", so the tests used Q8_0. — [llama.cpp PR #9639](https://github.com/ggml-org/llama.cpp/pull/9639)
- PR #12034 turned lazy-grammar trigger words into regex trigger patterns. It also fixed Qwen 2.5 Coder support and added `scripts/tool_bench.sh`/`.py` micro-benchmarks. Later fixes are #12291 (broken trigger tokens) and #17048 (dangling pointer with non-empty trigger words). — [commit for #12034 (mirror)](https://cdn04132025.gitlink.org.cn/replica/llama.cpp/commit/669912d9a5bf927312c553332ff997f0a99da8fb); [#12291](https://app.semanticdiff.com/gh/ggerganov/llama.cpp/pull/12291/overview); [#17048](https://app.semanticdiff.com/gh/ggml-org/llama.cpp/pull/17048/overview)
- The llama-server request API takes `json_schema` and `response_format` (`json_schema` wrapper) for grammar-constrained sampling. It also takes `reasoning_format` (`none`, `deepseek`, `deepseek-legacy`, default `auto`), a `--reasoning-budget` (-1 for unlimited, 0 to end thinking immediately, N for a token budget) and `chat_template_kwargs` (for example `{"enable_thinking": false}`). `--skip-chat-parsing` turns off reasoning and tool-call extraction. — [llama.cpp server README](https://raw.githubusercontent.com/ggml-org/llama.cpp/master/tools/server/README.md)
- vLLM: `required` and named `tool_choice` use structured outputs. The docs say this guarantees "a validly-parsable function call - not a high-quality one". Under `auto`, constraints apply only when a tool sets `strict: true` or the server sets `--tool-strict-level`. Otherwise "arguments can occasionally be malformed or violate the schema." `--exclude-tools-when-tool-choice-none` removes the schemas from the prompt when tools are off. — [vLLM tool calling docs](https://docs.vllm.ai/en/latest/features/tool_calling.html)
- "Let Me Speak Freely?" (Tam et al., EMNLP 2024 Industry): format restrictions such as JSON mode and format-restricting instructions cause notable drops in reasoning, and tighter constraints cause more. Constrained decoding can help classification tasks. Parsing errors were not the main cause of the gaps. A two-step "NL-to-Format" approach (answer freely, then convert) keeps the quality of free answers. — [arXiv 2408.02442](https://arxiv.org/abs/2408.02442); [ACL Anthology](https://preview.aclanthology.org/credits/2024.emnlp-industry.91)
- CRANE (ICML 2025) argues that strict grammars hurt because they leave no room for intermediate reasoning. It adds grammar rules that allow free reasoning and switches between unconstrained reasoning and constrained output at delimiters. It reports up to about 10 points higher accuracy than both constrained and unconstrained decoding on GSM-Symbolic and FOLIO. — [arXiv 2502.09061](https://arxiv.org/html/2502.09061v4); [ICML poster](https://icml.cc/virtual/2025/poster/43624)
- JSONSchemaBench (EPFL and Microsoft, January 2025) is 10K real-world JSON schemas used to compare Guidance, Outlines, llama.cpp, XGrammar, OpenAI and Gemini on efficiency, coverage (declared, empirical, compliance) and output quality. A secondary review says Guidance led on compliance and speed; I did not check the tables. — [arXiv 2501.10868](https://arxiv.org/html/2501.10868v3); [repo](https://github.com/guidance-ai/jsonschemabench)
- Qwen recommends against stopword-based tool templates such as ReAct for reasoning models, because "the model may emit stopwords in its thought section". In thinking mode Qwen3 writes `reasoning_content` first and the tool call after it. — [Qwen function calling docs](https://qwen.readthedocs.io/en/latest/framework/function_call.html)

### Inferences
- The common pattern is free reasoning, then a trigger, then a constrained call. Piertanova's engine already uses llama.cpp's Jinja and native parser path. The next lever is making sure the Qwen3.5 and LFM3 templates hit a native handler (with a lazy grammar) rather than "Generic". That is worth checking in server logs ("Chat format: …").
- Forcing `tool_choice: required` is useful when routing is confident that a tool is needed, for example explicit "remind me…" or "search…" cues. It makes the call parseable but not correct, so argument repair and validation still apply.
- The llama.cpp warning about q4_0 KV cache suggests that Piertanova's q4_0 option should carry a tool-reliability caution, or be measured with the eval harness.

### Gaps
- I found no measurement of how lazy grammars change accuracy or the abstain/answer rate for 1–4B models; the PR describes behaviour only.
- No llguidance- or xgrammar-specific small-model tool-calling results were found. Outlines, xgrammar and llguidance docs were not fetched.
- I did not confirm whether llama.cpp's current parser rewrite (newer than PR #9639) has native handlers for Qwen3.5 or LFM3. The function-calling doc's list looked out of date.

## Tool-call parsing robustness (llama.cpp, vLLM, Ollama, LM Studio, lenient parsers)

### Takeaway
Servers ship one parser per model family, and the docs openly list failure modes: arrays sent as strings, calls dropped when parsing fails, poor parallel calls on small models. Lenient "schema-aligned" parsing (BAML) reports large gains for weaker models over strict function-calling APIs. The vendor-reported gpt-4o-mini figure is 19.8% with function calling against 92.4% with SAP.

### Cited Findings
- vLLM ships many parsers (`hermes` for Hermes 2 Pro+, Qwen2.5 and QwQ; `llama3_json`, `pythonic`, `xlam`, `qwen3_xml`, `functiongemma`, `granite4` and more), plus plugin parsers. When streaming, each call is emitted whole once its region parses. If generation stops early, the call is parsed from the partial text. A call that fails to parse is dropped. — [vLLM tool calling](https://docs.vllm.ai/en/latest/features/tool_calling.html)
- Documented small-model failure modes in vLLM: Llama 3.2 1B/3B struggle to use tools; Mistral 7B struggles with parallel calls; Llama models can emit arrays serialised as strings; merged models (Hermes 2 Theta) have degraded tool calls. — [vLLM tool calling](https://docs.vllm.ai/en/latest/features/tool_calling.html)
- Qwen: generation "may not always follow the protocol". Templates that rely on the model staying on track are more fragile than ones built on control tokens. Production code should handle malformed calls and parse them independently. — [Qwen function calling docs](https://qwen.readthedocs.io/en/latest/framework/function_call.html)
- BAML Schema-Aligned Parsing is a Rust core that finds the lowest-cost schema-aware edits to turn output into the schema. It handles comments, trailing or missing commas, unquoted strings, unescaped quotes and newlines, fractions where floats are expected, misnamed or extra keys, a single value where an array is expected, prose before and after the data ("yapping"), picking the best of several candidates, and partial streamed objects. It uses a compact type notation instead of JSON Schema to save prompt tokens. — [BoundaryML blog](https://boundaryml.com/blog/schema-aligned-parsing)
- Vendor-run BFCL results (n=1000 per model; the author acknowledges bias), comparing function-calling API, Python AST and SAP: gpt-4o-mini 19.8 / 51.8 / 92.4%; claude-3-haiku 57.3 / 82.6 / 91.7%; Llama 3.1 8B (AST 60.9%, SAP 76.8%). — [BoundaryML blog](https://boundaryml.com/blog/schema-aligned-parsing)
- llama.cpp's `--skip-chat-parsing` returns everything, including reasoning and tool calls, as raw content. This lets a harness parse the calls itself. — [llama.cpp server README](https://raw.githubusercontent.com/ggml-org/llama.cpp/master/tools/server/README.md)
- Qwen-Agent is Qwen's "canonical" function-calling implementation. It builds templates on top of an OpenAI-compatible API, and vLLM serves Qwen3 with `--tool-call-parser hermes --reasoning-parser deepseek_r1`. — [Qwen docs](https://qwen.readthedocs.io/en/latest/framework/function_call.html)

### Inferences
- Piertanova's repair module already covers much of the SAP list. Candidates SAP has that may be missing: single value to array, fraction to float, nearest key name (fuzzy key match against the schema), choosing among several JSON candidates in one answer, and extracting a call from prose when the server parser did not fire. Worth checking: if llama.cpp fails to parse a call, is it lost or passed through as content? Piertanova strips that markup today; it could repair and run it instead, after approval checks.

### Gaps
- Ollama and LM Studio tool-parsing docs were not fetched in this pass, so I have no sourced claims about them.
- I found no independent (non-vendor) replication of the SAP BFCL figures.

## Tool selection at scale (retrieval, dynamic loading, tool count against accuracy)

### Takeaway
Cutting the tools offered per request improves accuracy and speed. RAG-MCP reports selection accuracy rising from 13.6% to 43.1%. Less-is-More (edge devices) reports up to 70% less execution time and 40% less power. Toolshed's enriched-document retrieval beats BM25 by 46–56 points in Recall@5. A secondary report says keyword matching alone did poorly.

### Cited Findings
- RAG-MCP (Gan & Sun, May 2025) retrieves the relevant MCP servers from an external index before calling the LLM. It reports over 50% fewer prompt tokens and selection accuracy of 43.13% against a 13.62% baseline. — [arXiv 2505.03275](https://arxiv.org/abs/2505.03275)
- Unverified secondary figures for RAG-MCP: keyword-matched retrieval reached only 18.2% ([emergentmind](https://www.emergentmind.com/papers/2505.03275)). The baseline fell from 85% with 5 tools to 45% with 20, while RAG-MCP held above 80% at 50 tools ([alphaXiv overview](https://www.alphaxiv.org/overview/2505.03275v1)).
- Less-is-More (Paramanayakam et al., DATE 2025, November 2024) is a fine-tuning-free method that dynamically selects which tools the model sees on edge hardware. It reports up to 70% lower execution time and 40% lower power, and better agentic success rates (no number in the abstract). — [arXiv 2411.15399](https://arxiv.org/abs/2411.15399)
- Toolshed / Advanced RAG-Tool Fusion (Lumer et al., ICAART 2025) has three phases: enrich tool documents before retrieval, plan and transform the query during retrieval, then rerank and self-reflect afterwards. It reports 46%, 56% and 47% absolute Recall@5 gains over BM25 on ToolE single-tool, ToolE multi-tool and Seal-Tools. — [ICAART paper](https://www.scitepress.org/PublishedPapers/2025/133030); [arXiv 2410.14594](https://www.emergentmind.com/papers/2410.14594)
- Graph RAG-Tool Fusion, which adds tool dependency graphs, reports +71.7% and +22.1% mAP@10 over naive RAG on ToolLinkOS and ToolSandbox. — [arXiv 2502.07223](https://fugumt.com/fugumt/paper_check/2502.07223v1_enmode)
- vLLM can omit tool definitions from the prompt when `tool_choice` is `none`; otherwise they are still injected. — [vLLM docs](https://docs.vllm.ai/en/latest/features/tool_calling.html)

### Inferences
- Piertanova's keyword-cue routing is the cheap end of this range. The literature points to embedding retrieval over enriched tool descriptions as the next step, which matters most when many MCP tools are connected. Today all MCP tools are always offered, which is exactly the "prompt bloat" these papers target. Piertanova already has a CPU EmbeddingGemma server that could embed the tool descriptions.
- Dropping unused tool schemas also cuts prefill time and protects prompt-prefix reuse, as long as the selection stays stable within a conversation.

### Gaps
- No published curve of accuracy against tools offered specifically for 1–4B models was found. The RAG-MCP 5/20/50-tool figures are secondary and the model sizes are unknown.
- MCP client-side filtering (for example per-server allowlists or Claude Desktop's tool toggles) was not researched in this pass.

## Tool description and schema design that helps small models; BFCL and tau-bench findings

### Takeaway
For small models, tool *names* matter more than long descriptions. Renaming tool parts to names familiar from pretraining (PA-Tool) gave up to +17% accuracy and cut hallucinated tool names by 80%. Hammer argues the opposite emphasis at training time: mask names so the model learns from descriptions. On BFCL, small models do well on single calls (Qwen3-4B: 77% simple, 95.5% multiple, 87% irrelevance) but collapse on multi-turn (Qwen3-1.7B: 8–17%, see the table conflict below).

### Cited Findings
- PA-Tool, "Don't Adapt Small Language Models for Tools; Adapt Tool Schemas to the Models" (October 2025, ACL 2026 Main), is training-free. It generates candidate names for tool components and picks the one with the highest "peakedness", a contamination-detection signal for familiarity from pretraining. It reports up to +17% on MetaTool and RoTBench, and 80% fewer "schema misalignment" errors (made-up tool names). Naming alignment beat description enhancement (the EasyTool baseline). — [arXiv 2510.07248](https://arxiv.org/abs/2510.07248); [PDF](https://arxiv.org/pdf/2510.07248)
- Learning to Rewrite Tool Descriptions (Intuit, February 2026) trains a description generator and reports better tool selection and argument generation on unseen tools (StableToolBench, RestBench). One review describes the gain as moderate, about +7%. It does not target small models. — [arXiv 2602.20426](https://arxiv.org/html/2602.20426); [review](https://arxiviq.substack.com/p/learning-to-rewrite-tool-descriptions)
- Hammer (ICLR 2025) uses function masking: during fine-tuning, names are masked so the model attends to descriptions, which reduces errors caused by naming conventions. It adds 7,500 irrelevance examples (cases where no tool should be called) to xLAM-function-calling-60k. Hammer-7B is reported competitive with GPT-4o on BFCL v2. — [arXiv 2410.04587](https://arxiv.org/abs/2410.04587); [ICLR](https://proceedings.iclr.cc/paper_files/paper/2025/hash/d45e0bfb5a39477d56b55c0824200008-Abstract-Conference.html)
- TinyLLM (arXiv 2511.22138) gives BFCL overall scores for small models: xLAM-2-3b-fc-r 65.74% (multi-turn 55.62%), Qwen3-4B (prompt mode) 62.04%, Qwen3-1.7B 55.49%, xLAM-2-1b 53.97%, Qwen3-0.6B 45.76%, TinyLlama/TinyAgent 1.1B about 19.7% (0% on every AST category but 100% irrelevance, meaning they never call). — [arXiv 2511.22138](https://arxiv.org/html/2511.22138v1)
- TinyLLM non-live AST results: Qwen3-4B simple 77.0%, multiple 95.5%, parallel 91.0%, parallel-multiple 90.5%, irrelevance 87.08%; xLAM-2-3b irrelevance 68.33%; Qwen3-1.7B irrelevance 85.42%. xLAM-2-3b multi-turn subcategories: base 69.5%, missing function 56.5%, missing parameter 55.5%, long context 41.0%. **Conflict in the source:** Table I and Table IV disagree on multi-turn scores for Qwen3-4B, Qwen3-1.7B and xLAM-2-1b (the 35.25 / 16.88 / 8.38 values are permuted). — [arXiv 2511.22138](https://arxiv.org/html/2511.22138v1)
- BFCL V4 describes itself as a holistic, agentic evaluation (leaderboard last updated 2025-08-26 at time of fetch). — [BFCL leaderboard](https://gorilla.cs.berkeley.edu/leaderboard)
- Llama models emitting arrays as strings is a documented schema pitfall. — [vLLM docs](https://docs.vllm.ai/en/latest/features/tool_calling.html)

### Inferences
- A cheap, testable idea for Piertanova: try alternative tool and parameter names in the eval harness (for example `search` against `web_search`, `memory` against `remember`) and keep what scores best per model. The fixed tool set is small, so a full grid is feasible. Fine-tuned FC models (xLAM-2) beat general models on multi-turn but are worse at irrelevance (68% against 87%), so the no-tool routing for small talk is still useful even with a specialist model.

### Gaps
- tau-bench small-model findings were not found or fetched in this pass.
- No official BFCL blog with small-model analysis was located; the BFCL V4 blog itself was not fetched.
- I found no controlled study isolating the effect of examples inside tool descriptions, enum use, or the number of optional parameters on 1–8B models.

## Small-model fine-tunes and prompt formats (Hermes, xLAM, Hammer, Qwen-Agent, ToolACE, IFFC)

### Takeaway
Hermes-style `<tool_call>{json}</tool_call>` inside the chat template is the de facto format (Qwen recommends it; vLLM and llama.cpp both parse it). Specialist fine-tunes (xLAM-2, Hammer) improve call accuracy, but they can lose irrelevance detection and self-critique. A newer idea (IFFC, August 2026) hands function calling to a small model running in a plain instruction-following format, reporting gains over both native and prompt-based calling and robustness to quantization.

### Cited Findings
- Qwen3 recommends Hermes-style tool use "to maximize function calling performance", with Qwen-Agent as the reference implementation. — [Qwen docs](https://qwen.readthedocs.io/en/latest/framework/function_call.html)
- Hermes `<tool_call>` is the lazy-grammar trigger in llama.cpp, and vLLM's `hermes` parser covers Hermes 2 Pro+, Qwen2.5 and QwQ. — [llama.cpp PR #9639](https://github.com/ggml-org/llama.cpp/pull/9639); [vLLM docs](https://docs.vllm.ai/en/latest/features/tool_calling.html)
- IFFC, "Small Reasoning Models are Instruction Followers in Function Calling" (August 2026): LLMs reportedly call functions more accurately in a plain user/assistant instruction format than in a tool-calling format. IFFC moves function-calling decisions to a dedicated smaller model in that format. It reports beating native and prompt-based function calling, with the largest gains on reasoning models, and holding accuracy under aggressive quantization. Only the abstract was read. — [arXiv 2608.22472](https://arxiv.org/abs/2608.22472)
- CRITICTOOL (Fudan, 2025): models fine-tuned for tool use score poorly on reflection and correction (often below 34%), against GPT-4o at 69.01%. This suggests tool fine-tuning can hurt self-critique. — [alphaXiv benchmark page](https://alphaxiv.org/benchmarks/fudan-university/critictool)
- xLAM-2-3b-fc-r leads TinyLLM's small-model BFCL table but has the weakest irrelevance among the strong models. — [arXiv 2511.22138](https://arxiv.org/html/2511.22138v1)

### Inferences
- Because Qwen3.5 and LFM3 use their own native formats, the harness wins from fine-tunes come mostly from their data recipes: irrelevance examples, missing-parameter turns and multi-turn cases. These map directly onto eval cases worth adding to `rust/evals/cases.toml`.

### Gaps
- ToolACE, xLAM (paper), NVIDIA and Salesforce model-card details and LFM tool-format docs were not fetched. I make no sourced claims about their methods here.
- IFFC's numbers, models and prompt format were not available from the abstract page.

## Validation-and-retry loops (feeding back errors, retry count, error message design)

### Takeaway
The standard pattern is: validate against the schema before running, apply cheap deterministic fixes, return a structured error to the model, re-validate. Evidence says small and tool-fine-tuned models self-correct poorly, so external signals (validators, a separate critic) beat asking the model to "reflect". No study gives an optimal retry count for 1–8B models.

### Cited Findings
- arXiv 2602.18968 (layered execution with reflective correction, aimed at small LMs) validates tool arguments against schemas before execution. Deterministic repairs run first; then an LLM repair is prompted with the error message, and every repaired call is re-validated. The paper names missing required fields and type and enum errors as common small-LM failures. — [arXiv 2602.18968](https://arxiv.org/pdf/2602.18968)
- ToolCritic (October 2025) uses a separate critic model that detects eight tool-call error types and gives text feedback. It reports up to 13% better tool-calling accuracy on Schema-Guided Dialogue than zero-shot and self-correction baselines, and is motivated by LLMs being poor at spotting their own errors. — [arXiv 2510.17052](https://arxiv.org/html/2510.17052v1)
- "Let Me Speak Freely?": corrective prompting can fix parsing errors, and parse errors were not the main cause of format-related accuracy loss. — [arXiv 2408.02442](https://arxiv.org/abs/2408.02442)
- Speakeasy Gram (vendor docs) validates parameters against the JSON schema before execution and returns the errors so the model can "self-heal" on retry. — [Speakeasy tool call healing](https://www.speakeasy.com/docs/mcp/build/hosting/tool-call-healing.md)
- SAAG (arXiv 2607.18245) compares direct inference, binary feedback and structured feedback with three local sub-4B models over registries of 5, 10 and 15 agents. I did not get the headline numbers. — [alphaXiv SAAG](https://www.alphaxiv.org/abs/2607.18245)
- arXiv 2603.13404 is a controlled study treating the interface specification and the validation feedback as independent variables for error rates and recovery. I did not get the numbers. — [arXiv 2603.13404](https://arxiv.org/pdf/2603.13404)

### Inferences
- Piertanova already has deterministic repair first and some targeted retries (memory ID hints, markup-only retry). The literature supports extending structured validation errors to every tool: which field, what was expected, valid enum values and an example. It also supports limiting to roughly one model-driven retry per call, because small models recover poorly. That limit is a reasonable choice, not a measured optimum.

### Gaps
- No source gave a measured optimal retry count, or compared terse and verbose error messages, for 1–8B models.
- Instructor's retry design (`max_retries`, validation-error reasking) was not fetched in this pass.
- smolagents, LangGraph and Ollama-side retry behaviour were not covered.
