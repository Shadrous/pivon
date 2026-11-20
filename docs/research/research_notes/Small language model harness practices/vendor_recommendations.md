# Vendor recommendations for running small language models (0.5B–9B) in agents and assistants

Gathered 2026-11-20 from vendor model cards and docs pages (WebFetch reads of the live pages). "Not stated" means the fetched vendor page gave no recommendation. Version and date notes are as given on each page. One third-party source turned up in passing and is marked as such. Sampling values are the vendor's own. Where a page's code example uses a value it does not recommend, the value is labelled "example only".

## Recommended sampling (and whether it differs for thinking, non-thinking or tool use)

### Takeaway
Vendors disagree sharply. Qwen, Gemma 4, NVIDIA and SmolLM3 recommend stochastic sampling (temperature 0.6–1.0, top_p 0.95, top_k 20–64), and Qwen adds a presence penalty against loops. Liquid AI and Mistral recommend near-greedy decoding (temperature 0.1 or below), and LFM2-Tool recommends fully greedy decoding. Only Qwen, NVIDIA and Liquid give separate presets per mode or task. NVIDIA alone publishes an explicit tool-calling preset.

### Cited Findings
**Qwen3.5 (Feb 2026; 0.8B/2B/4B/9B)**
- Qwen3.5-4B, thinking, general: temperature 1.0, top_p 0.95, top_k 20, min_p 0, presence_penalty 1.5, repetition_penalty 1.0 — [Qwen3.5-4B card](https://huggingface.co/Qwen/Qwen3.5-4B)
- Qwen3.5-4B, thinking, precise coding: temperature 0.6, top_p 0.95, top_k 20, presence_penalty 0.0 — [Qwen3.5-4B card](https://huggingface.co/Qwen/Qwen3.5-4B)
- Qwen3.5-4B, non-thinking, general: temperature 0.7, top_p 0.8, top_k 20, presence_penalty 1.5 — [Qwen3.5-4B card](https://huggingface.co/Qwen/Qwen3.5-4B)
- Qwen3.5-4B, non-thinking, reasoning tasks: the card contradicts itself. Quickstart says temperature 1.0, top_p 0.95, top_k 20, presence_penalty 1.5. Best Practices says temperature 1.0, top_p 1.0, top_k 40, presence_penalty 2.0. The card does not reconcile the two — [Qwen3.5-4B card](https://huggingface.co/Qwen/Qwen3.5-4B)
- Qwen3.5-0.8B: non-thinking text uses temperature 1.0, top_p 1.0, top_k 20, presence_penalty 2.0. Thinking text uses temperature 1.0, top_p 0.95, top_k 20, presence_penalty 1.5. Thinking for vision or precise coding uses temperature 0.6, top_p 0.95, presence_penalty 0.0 — [Qwen3.5-0.8B card](https://huggingface.co/Qwen/Qwen3.5-0.8B)
- presence_penalty may be set between 0 and 2 to reduce endless repetition. Higher values may cause language mixing and slightly lower performance — [Qwen3.5-4B card](https://huggingface.co/Qwen/Qwen3.5-4B)
- No separate sampling preset is given for tool use — [Qwen3.5-4B card](https://huggingface.co/Qwen/Qwen3.5-4B)

**Qwen3 (2025; 0.6B–8B)**
- Thinking: temperature 0.6, top_p 0.95, top_k 20, min_p 0, and "DO NOT use greedy decoding", which can degrade performance and cause endless repetition. Non-thinking: temperature 0.7, top_p 0.8, top_k 20, min_p 0. Presence penalty between 0 and 2 against repetition — [Qwen3-4B card](https://huggingface.co/Qwen/Qwen3-4B)

**Liquid AI**
- LFM3-1.7B (2026), general use (chat, tool use, agents, coding): temperature 0.1, top_k 50, repetition_penalty 1.1. Math/STEM: temperature 1.0, top_p 0.95, top_k 20 — [LFM3-1.7B card](https://huggingface.co/LiquidAI/LFM3-1.7B)
- LFM2.5-1.2B-Instruct: temperature 0.1, top_k 50, repetition_penalty 1.05. top_p and min_p not stated — [LFM2.5-1.2B-Instruct card](https://huggingface.co/LiquidAI/LFM2.5-1.2B-Instruct)
- LFM2-1.2B-Tool: "greedy decoding with temperature=0" — [LFM2-1.2B-Tool card](https://huggingface.co/LiquidAI/LFM2-1.2B-Tool)
- Tool-use doc examples: LFM3 text uses temperature 0.1, top_k 50, repetition_penalty 1.1, max_new_tokens 1024. LFM2/LFM2.5 text uses 0.1, top_k 50, repetition_penalty 1.05, max_new_tokens 256 (do_sample=True) — [Liquid docs: tool use](https://docs.liquid.ai/lfm/key-concepts/tool-use)

**Google Gemma 4 (2026; E2B/E4B)**
- One configuration for all use cases: temperature 1.0, top_p 0.95, top_k 64 — [Gemma 4 model card](https://gemma.ai/models/gemma-4/model-card/)

**Microsoft Phi-4-mini**
- Phi-4-mini-instruct (Feb 2025): no recommendation stated. The examples use greedy decoding (temperature 0, do_sample=False, 500 max tokens) — example only — [Phi-4-mini-instruct card](https://huggingface.co/microsoft/Phi-4-mini-instruct)
- Phi-4-mini-reasoning (Apr 2025): no explicit recommendation. The example uses temperature 0.8, top_p 0.95 and max_new_tokens 32768 — example only — [Phi-4-mini-reasoning card](https://huggingface.co/microsoft/Phi-4-mini-reasoning)

**Hugging Face SmolLM3-3B (2025)**
- temperature 0.6, top_p 0.95 — [SmolLM3-3B card](https://huggingface.co/HuggingFaceTB/SmolLM3-3B)

**IBM Granite 4.0**
- Micro (3B, Oct 2, 2025) and H-1B Nano (Oct 28, 2025): not stated. The examples set only max_new_tokens — [Granite 4.0 Micro card](https://huggingface.co/ibm-granite/granite-4.0-micro); [Granite 4.0 H 1B card](https://huggingface.co/ibm-granite/granite-4.0-h-1b)

**Meta Llama 3.2 1B/3B**
- Not stated on the official prompt-format page — [Llama 3.2 model card & prompt formats](https://dev.meta.ai/llama/docs/model-cards-and-prompt-formats/llama3_2)

**NVIDIA Nemotron**
- NVIDIA-Nemotron-3-Nano-4B (HF Mar 16, 2026): reasoning uses temperature 1.0, top_p 0.95. Tool calling uses temperature 0.6, top_p 0.95. No values are given for reasoning-off — [Nemotron-3-Nano-4B card](https://huggingface.co/nvidia/NVIDIA-Nemotron-3-Nano-4B-BF16)
- Llama-3.1-Nemotron-Nano-4B-v1.1 (older): reasoning-on uses temperature 0.6, top_p 0.95, and reasoning-off uses greedy decoding. This comes from a search-result summary and was not re-read in full — [Nemotron Nano 4B v1.1 card](https://huggingface.co/nvidia/Llama-3.1-Nemotron-Nano-4B-v1.1)

**Mistral Ministral 3 (2512; 3B/8B/14B)**
- temperature below 0.1 for daily-driver and production use, and higher for creative work. The examples use 0.15 — [Ministral-3-8B-Instruct-2512 card](https://huggingface.co/mistralai/Ministral-3-8B-Instruct-2512)

**Salesforce xLAM-2 (1B/3B/8B fc-r)**
- Not stated — [Llama-xLAM-2-8b-fc-r card](https://huggingface.co/Salesforce/Llama-xLAM-2-8b-fc-r)

### Inferences
- Two camps: (a) Qwen, Gemma, NVIDIA and SmolLM3 use high-entropy sampling and rely on presence penalty or top_k to avoid loops; (b) Liquid, Mistral and the older NVIDIA/Phi examples use near-greedy decoding. A harness that serves several families needs per-model sampling profiles, not one global temperature.
- NVIDIA's split (0.6 for tool calls, 1.0 for reasoning) and Qwen's split (0.6 for precise coding) suggest a per-request profile: lower temperature when tools are offered.

### Gaps
- Gemma 3 and Gemma 3n sampling: the vendor pages fetched (prompt formatting, function calling) give none. The Gemma 3 model card was not fetched.
- Granite 4, Llama 3.2, xLAM-2 and Phi-4-mini-instruct publish no sampling recommendation on their cards. IBM's granite docs site was not checked.
- Ministral 3B card not fetched separately. The 8B card covers the 2512 family, but the 3B values may differ.

## Tool-calling format, how to expose tools, and stated weaknesses

### Takeaway
Every vendor ships a native template format, and nearly all say to pass tools through `apply_chat_template(tools=...)` with JSON Schema. Output formats differ: Hermes-style JSON in `<tool_call>` (Qwen3, Granite, SmolLM3 xml_tools), XML-parameter style (Qwen3.5, LFM3 and Nemotron 3 via `qwen3_coder`), Pythonic lists (LFM2/2.5, Llama 3.2, SmolLM3 python_tools) and Gemma 4's own tokens. Mistral and Liquid explicitly advise keeping the tool set small, or deferring tool definitions behind a search tool.

### Cited Findings
- **Qwen3:** "We recommend using Hermes-style tool use for Qwen3 to maximize function calling performance." Stopword-based templates such as ReAct are not recommended for reasoning models, because "the model may output stopwords in the thought section". Tools should be described in JSON Schema. Multiple calls should be iterated "in the order the model generates them". "It is not guaranteed that the model generation will always follow the protocol even with proper prompting or templates... For production code, we should try parsing by ourselves." vLLM: `--tool-call-parser hermes --reasoning-parser deepseek_r1` — [Qwen docs: function calling](https://qwen.readthedocs.io/en/latest/framework/function_call.html)
- **Qwen3.5:** the card says Qwen3.5 "excels in tool calling" and recommends Qwen-Agent. Parser is `qwen3_coder` in vLLM and SGLang, with `--reasoning-parser qwen3` in SGLang — [Qwen3.5-4B card](https://huggingface.co/Qwen/Qwen3.5-4B)
- **LFM3:** tool definitions go in the system prompt inside `<tools>`. Calls use `<tool_call><function=name><parameter=name>` XML, described as "a superset of `qwen3_coder`" — [Liquid docs: tool use](https://docs.liquid.ai/lfm/key-concepts/tool-use)
- **LFM3 harness rules:** `function.arguments` must be a mapping (decode JSON strings first). Keep passing tool schemas on later requests, and keep the assistant's content and reasoning from the current tool-use turn — [LFM3-1.7B card](https://huggingface.co/LiquidAI/LFM3-1.7B)
- **LFM3 large catalogs:** mark tools `defer_loading: True`, keep one always-loaded `search_tools`, and return matches as `tool_reference` parts. "Pass all tools, deferred or not, in `tools` on every request." Benefits named: shorter prompts and a stable, cacheable prompt prefix. "For large tool lists (100+ tools), this can use significant portions of your context window"; include only relevant tools, write concise descriptions, and remove unused tools. Suggested system prompt lines: "If none of your current tools can handle a request, call search_tools." and "Do not claim that an action has completed without a tool result." — [Liquid docs: tool use](https://docs.liquid.ai/lfm/key-concepts/tool-use)
- **LFM3 parallel calls:** LFM3-Audio emitted two `<tool_call>` blocks. For LFM3-Omni, "The first response may contain only one of the requested calls", so loop and regenerate until all calls appear — [Liquid docs: tool use](https://docs.liquid.ai/lfm/key-concepts/tool-use)
- **LFM2/LFM2.5:** Pythonic calls wrapped in `<|tool_call_start|>`…`<|tool_call_end|>` by default. Add "Output function calls as JSON" to the system prompt to get JSON instead — [Liquid docs: tool use](https://docs.liquid.ai/lfm/key-concepts/tool-use); [LFM2.5-1.2B-Instruct card](https://huggingface.co/LiquidAI/LFM2.5-1.2B-Instruct)
- **LFM2-1.2B-Tool:** JSON tool definitions go between `<|tool_list_start|>`/`<|tool_list_end|>` in the system prompt, which "must include every available tool". Results go in `<|tool_response_start|>`/`<|tool_response_end|>` with the tool role. Single-turn and multi-turn are both supported — [LFM2-1.2B-Tool card](https://huggingface.co/LiquidAI/LFM2-1.2B-Tool)
- **Gemma 4:** tokens `<|tool>`/`<tool|>` (definitions), `<|tool_call>`/`<tool_call|>` (calls) and `<|tool_response>`/`<tool_response|>` (results). `<|tool_response>` acts as an extra stop sequence. String values are delimited by the single token `<|"|>` — [Gemma prompt formatting](https://gemma.ai/get-started/prompt-formatting/)
- **Gemma 4 function-calling guide:** Python functions with Google-style docstrings, or JSON schemas. Automatic conversion "can be lossy", so manual schemas are preferred for nested objects. Multiple independent results go as separate `tool_responses` entries. "Always validate function names and arguments before execution". Use an explicit allowlist rather than `globals()` dispatch. Enabling thinking "significantly enhances its function-calling accuracy" — [Gemma function calling](https://gemma.ai/get-started/capabilities/function-calling/)
- **Gemma 1–3:** no system role ("the `system` role or a system turn is not supported"). Put system instructions in the first user turn — [Gemma prompt formatting](https://gemma.ai/get-started/prompt-formatting/)
- **Phi-4-mini-instruct:** tools go as a JSON dump between `<|tool|>`/`<|/tool|>` in the system message. Stated weaknesses: "can sometimes invent function names or URLs"; responses can become repetitive or inconsistent in long conversations ("limiting turns" suggested); limited factual knowledge (pair with search/RAG) — [Phi-4-mini-instruct card](https://huggingface.co/microsoft/Phi-4-mini-instruct)
- **Phi-4-mini-reasoning:** "designed and tested for math reasoning only". Tool use is not mentioned — [Phi-4-mini-reasoning card](https://huggingface.co/microsoft/Phi-4-mini-reasoning)
- **SmolLM3:** `xml_tools` gives JSON inside `<tool_call>`, and `python_tools` gives `<code>fn(...)</code>`. vLLM parser is `hermes` — [SmolLM3-3B card](https://huggingface.co/HuggingFaceTB/SmolLM3-3B)
- **Granite 4.0 (Micro, Nano):** OpenAI function schema, placed by the template into the system prompt in `<tools></tools>`. Output is JSON `{name, arguments}` inside `<tool_call></tool_call>`. If the tool is missing, the model should "notify the user that you do not have the ability to fulfill the request." A default system prompt was added to the template on 2025-10-07 — [Granite 4.0 Micro card](https://huggingface.co/ibm-granite/granite-4.0-micro); [Granite 4.0 H 1B card](https://huggingface.co/ibm-granite/granite-4.0-h-1b)
- **Llama 3.2 1B/3B:** zero-shot custom functions as JSON schemas in the system or user prompt. Output is a Pythonic list, `[func(a=1), func2(...)]`. "the lightweight models do not support built-in tools (Brave Search and Wolfram)" — [Llama 3.2 prompt formats](https://dev.meta.ai/llama/docs/model-cards-and-prompt-formats/llama3_2)
- **Nemotron-3-Nano-4B:** vLLM ≥0.15.1 with `--tool-call-parser qwen3_coder`, `--reasoning-parser nano_v3` (plugin) and `--mamba_ssm_cache_dtype float32` — [Nemotron-3-Nano-4B card](https://huggingface.co/nvidia/NVIDIA-Nemotron-3-Nano-4B-BF16)
- **Ministral 3:** native tool calling with OpenAI-style schemas and `tool_choice="auto"`. Results go as `role: tool` with `tool_call_id`. vLLM `--tool-call-parser mistral`. Keep tools "well-defined" and limited to the minimum the use case needs, so the model is not overloaded — [Ministral-3-8B card](https://huggingface.co/mistralai/Ministral-3-8B-Instruct-2512)
- **xLAM-2:** JSON tool definitions through the chat template. Multi-turn function calling (trained on APIGen-MT). vLLM ≥0.6.5 with a custom `xlam_tool_call_parser.py` plugin. Released "for research purposes only" — [Llama-xLAM-2-8b-fc-r card](https://huggingface.co/Salesforce/Llama-xLAM-2-8b-fc-r)

### Inferences
- Qwen3.5, LFM3 and Nemotron 3 Nano 4B share the `qwen3_coder` XML call format. One parser or repair path in a harness can cover all three. Qwen3, Granite and SmolLM3 share Hermes JSON.
- Qwen's warning that the protocol is not guaranteed supports deterministic parsing and repair of tool calls in the harness.
- Liquid's defer-loading/tool-search pattern and Mistral's "minimum tools" advice both point to per-request tool selection (routing) as a vendor-endorsed practice for small models.

### Gaps
- No vendor states a maximum tool count. Liquid gives only "100+ tools" as a context-cost warning.
- Gemma 3 / 3n prompt-based function-calling guidance was not fetched. The Gemma pages fetched cover Gemma 4 only.
- Explicit statements on parallel calls are missing for most vendors. Llama 3.2's list format and Qwen's ordering note imply multiple calls are possible.

## Thinking and reasoning controls, budgets, and stripping thinking from history

### Takeaway
Vendors with thinking modes (Qwen, Gemma 4, LFM3, SmolLM3, Nemotron) agree on one rule: drop earlier reasoning from multi-turn history. Gemma 4 and LFM3 explicitly say to keep reasoning within the current tool-call chain. No vendor publishes a numeric thinking budget for these small models.

### Cited Findings
- **Qwen3.5:** thinking is on by default (4B). Disable it with `chat_template_kwargs: {"enable_thinking": false}`. The `/think` and `/nothink` soft switches are not officially supported. Historical turns should contain only the final answer, and the official template does this — [Qwen3.5-4B card](https://huggingface.co/Qwen/Qwen3.5-4B)
- **Qwen3.5-0.8B:** non-thinking by default. In thinking mode it "is more prone to entering thinking loops compared to other Qwen3.5 models". The card suggests tuning sampling and using streaming to detect and interrupt runaway output — [Qwen3.5-0.8B card](https://huggingface.co/Qwen/Qwen3.5-0.8B)
- **Qwen3:** `enable_thinking` defaults to True. `/think` and `/no_think` in user or system messages switch the mode, and the latest instruction wins. Soft switches are invalid when `enable_thinking=False`. History should exclude thinking — [Qwen3-4B card](https://huggingface.co/Qwen/Qwen3-4B)
- **Output length:** Qwen3 recommends 32,768 tokens for most queries and 38,912 for complex benchmarks. Qwen3.5 recommends 32,768 and 81,920 respectively — [Qwen3-4B card](https://huggingface.co/Qwen/Qwen3-4B); [Qwen3.5-4B card](https://huggingface.co/Qwen/Qwen3.5-4B)
- **Gemma 4:** thinking is enabled by putting `<|think|>` at the start of the system prompt, and is "designed to be enabled at the conversation level". Strip previous-turn thoughts, but "thoughts must NOT be removed between the function calls". Long-running agents may feed summarized thoughts back as plain text. A "LOW" thinking system instruction cut thinking tokens by about 20% in Google's testing — [Gemma prompt formatting](https://gemma.ai/get-started/prompt-formatting/); [Gemma 4 model card](https://gemma.ai/models/gemma-4/model-card/)
- **LFM3-1.7B:** reasoning is on by default (the template opens `<think>`). `enable_thinking=False` "can be inconsistent, especially for reasoning-heavy tasks". Reasoning before the latest user message is dropped unless `preserve_thinking=True` — [LFM3-1.7B card](https://huggingface.co/LiquidAI/LFM3-1.7B)
- **LFM3-Audio:** "Don't prefill a thinking block for tool calls; the model calls tools without reasoning first." — [Liquid docs: tool use](https://docs.liquid.ai/lfm/key-concepts/tool-use)
- **LFM2.5:** thinking is a separate checkpoint (LFM2.5-1.2B-Thinking), not a switch — [LFM2.5-1.2B-Instruct card](https://huggingface.co/LiquidAI/LFM2.5-1.2B-Instruct)
- **SmolLM3:** thinking is on by default. `/think` or `/no_think` in the system prompt, or `enable_thinking`. The system-prompt flag overrides the kwarg — [SmolLM3-3B card](https://huggingface.co/HuggingFaceTB/SmolLM3-3B)
- **Nemotron-3-Nano-4B:** reasoning is on by default. Turn it off with `enable_thinking=False`, or control it through the system prompt. Reasoning-off may give "a slight decrease in accuracy for harder prompts". History stripping is not stated — [Nemotron-3-Nano-4B card](https://huggingface.co/nvidia/NVIDIA-Nemotron-3-Nano-4B-BF16)
- **Ministral 3:** reasoning is offered as separate checkpoints (Reasoning 2512 at 3B/8B/14B) — [Ministral-3-8B card](https://huggingface.co/mistralai/Ministral-3-8B-Instruct-2512)
- **Phi-4-mini-reasoning:** a separate math-only reasoning model — [Phi-4-mini-reasoning card](https://huggingface.co/microsoft/Phi-4-mini-reasoning)

### Inferences
- The consensus harness rule: keep reasoning within one request's tool loop, and strip it from completed turns in stored history. Gemma 4 and LFM3 say this explicitly, and Qwen's template behaves the same way.
- For sub-1B thinking models, add loop detection or interruption (Qwen's own advice for 0.8B).

### Gaps
- No numeric thinking-token budgets are published for any of these small models. Gemma's "LOW" instruction is the only budget-like lever found.
- Qwen3.5 2B/9B thinking defaults were not checked individually. The 4B card implies on, and the 0.8B card says off.

## Context length and quantization guidance

### Takeaway
Nominal contexts are large (128K–262K), but vendors attach caveats: Qwen says static YaRN hurts short texts, and Qwen3.5 says to keep at least 128K for thinking. Quantization guidance is thin. Most vendors ship BF16 and leave GGUF to the community. Vendor-published quants exist for Liquid (GGUF/MLX/ONNX), Mistral (FP8), xLAM (GGUF) and Meta (4-bit QAT for ExecuTorch, with context cut to 8K).

### Cited Findings
- **Qwen3.5-4B:** 262,144 native, up to 1,010,000 with YaRN. Reduce the window on OOM, but keep at least 128K to preserve thinking. Static YaRN may hurt short texts, so enable it only when needed. No quantization guidance; weights are BF16 — [Qwen3.5-4B card](https://huggingface.co/Qwen/Qwen3.5-4B)
- **Qwen3-4B:** 32,768 native, and 131,072 validated with YaRN. Add `rope_scaling` only when needed — [Qwen3-4B card](https://huggingface.co/Qwen/Qwen3-4B)
- **LFM3-1.7B:** 256K total. Variants published: BF16, FP8, NVFP4, GGUF, 4-bit MLX, ONNX and OpenVINO 4-bit. The 4-bit model needs about 1 GB. Edge benchmarks used Q4_0 GGUF. Needs an LFM3-capable llama.cpp build; use a GGUF with the current chat template or `--chat-template-file` — [LFM3-1.7B card](https://huggingface.co/LiquidAI/LFM3-1.7B)
- **LFM2.5-1.2B-Instruct:** 32,768 context. Official GGUF, ONNX and MLX 8-bit — [LFM2.5-1.2B-Instruct card](https://huggingface.co/LiquidAI/LFM2.5-1.2B-Instruct)
- **LFM2-1.2B-Tool:** context not stated. Official GGUF — [LFM2-1.2B-Tool card](https://huggingface.co/LiquidAI/LFM2-1.2B-Tool)
- **Gemma 4 E2B/E4B:** 128K. Quantization not mentioned on the card — [Gemma 4 model card](https://gemma.ai/models/gemma-4/model-card/)
- **Phi-4-mini-instruct and Phi-4-mini-reasoning:** 128K. No quantization guidance — [Phi-4-mini-instruct card](https://huggingface.co/microsoft/Phi-4-mini-instruct); [Phi-4-mini-reasoning card](https://huggingface.co/microsoft/Phi-4-mini-reasoning)
- **SmolLM3-3B:** config set to 65,536, and 128K with YaRN (factor 2.0) — [SmolLM3-3B card](https://huggingface.co/HuggingFaceTB/SmolLM3-3B)
- **Granite 4.0:** Micro has 128K. Nano 350M has 32K and Nano 1B has 128K. Hybrid "H" variants are Mamba2 with 4 attention layers. No GGUF guidance — [Granite 4.0 Micro card](https://huggingface.co/ibm-granite/granite-4.0-micro); [Granite 4.0 H 1B card](https://huggingface.co/ibm-granite/granite-4.0-h-1b)
- **Llama 3.2 1B/3B:** quantized instruct models (4-bit groupwise weights, 8-bit dynamic activations) have a "reduced context length of 8k" and are "functionally equivalent to the BF16 versions". ExecuTorch is the recommended on-device path — [Llama 3.2 prompt formats](https://dev.meta.ai/llama/docs/model-cards-and-prompt-formats/llama3_2)
- **Nemotron-3-Nano-4B:** 262K. BF16 official, plus an FP8 repo ([FP8 card](https://huggingface.co/nvidia/NVIDIA-Nemotron-3-Nano-4B-FP8), not read in full) — [Nemotron-3-Nano-4B card](https://huggingface.co/nvidia/NVIDIA-Nemotron-3-Nano-4B-BF16)
- **Ministral-3-8B:** 256K (262,144). Instruct ships in FP8 and fits 12 GB VRAM; less if further quantized — [Ministral-3-8B card](https://huggingface.co/mistralai/Ministral-3-8B-Instruct-2512)
- **xLAM-2:** 8B has 128K. 1B and 3B (Qwen-based) default to 32K, extendable to 128K with YaRN. Official GGUF for 8B — [Llama-xLAM-2-8b-fc-r card](https://huggingface.co/Salesforce/Llama-xLAM-2-8b-fc-r)

### Inferences
- No vendor warns against specific GGUF quant levels for these models. Quant choice is left to users, except for Liquid (Q4_0 used in its edge benchmarks) and Meta (QAT 4-bit with 8K context).

### Gaps
- No vendor-published per-quant quality numbers were found for the Qwen3.5, Gemma 4, Granite 4 or Phi-4-mini GGUFs.

## Vendor guidance on system prompts, few-shot examples and harness design

### Takeaway
Explicit harness guidance is rare. Liquid AI gives the most (tool search, defer loading, "don't claim completion without a tool result", named harnesses). Mistral advises a clear environment and use case plus minimal tools. Google advises validating calls and using an allowlist. Microsoft and Liquid say to pair their small models with retrieval for knowledge.

### Cited Findings
- **LFM3:** post-trained for agentic harnesses such as Hermes Agent, Pi and OpenClaw. Not recommended for agentic coding or complex multi-step reasoning. Use retrieval or search for knowledge-heavy tasks — [LFM3-1.7B card](https://huggingface.co/LiquidAI/LFM3-1.7B)
- **LFM2.5-1.2B-Instruct:** recommended for agentic tasks, data extraction and RAG. Not recommended for knowledge-intensive tasks or programming — [LFM2.5-1.2B-Instruct card](https://huggingface.co/LiquidAI/LFM2.5-1.2B-Instruct)
- **Liquid docs:** suggested system-prompt lines "If none of your current tools can handle a request, call search_tools." and "Do not claim that an action has completed without a tool result." — [Liquid docs: tool use](https://docs.liquid.ai/lfm/key-concepts/tool-use)
- **Ministral 3:** define a clear environment and use case, including guidance on how to use tools in agentic systems. The repo ships a `SYSTEM_PROMPT.txt` — [Ministral-3-8B card](https://huggingface.co/mistralai/Ministral-3-8B-Instruct-2512)
- **Gemma 4:** validate function names and arguments; use an explicit tool allowlist — [Gemma function calling](https://gemma.ai/get-started/capabilities/function-calling/)
- **Phi-4-mini:** pair it with a search engine or RAG for facts, and limit conversation turns — [Phi-4-mini-instruct card](https://huggingface.co/microsoft/Phi-4-mini-instruct)
- **Granite 4.0:** few-shot examples may improve non-English outputs — [Granite 4.0 Micro card](https://huggingface.co/ibm-granite/granite-4.0-micro)
- **Qwen:** parse tool calls yourself in production. For benchmarks, standardize output formats (e.g. `\boxed{}`, an `answer` JSON field) — [Qwen docs: function calling](https://qwen.readthedocs.io/en/latest/framework/function_call.html); [Qwen3-4B card](https://huggingface.co/Qwen/Qwen3-4B)
- **NVIDIA:** Nemotron-3-Nano-4B targets edge agentic AI (local voice assistants, NPCs, IoT) and needs use-case-specific testing — [Nemotron-3-Nano-4B card](https://huggingface.co/nvidia/NVIDIA-Nemotron-3-Nano-4B-BF16)
- **Third party (not vendor):** a blog about LFM3 advises running your own evaluation rather than trusting the model card. It is unverified and listed only for context — [aiindigo blog (third party)](https://aiindigo.com/blog/lfm3-1-7b-a-compact-open-model-built-for-agents-and-tool-calling)

### Inferences
- The vendor advice lines up on: few and relevant tools, deterministic validation and parsing of calls, retrieval for facts, and an explicit rule against claiming unperformed actions. All of this sits in the harness, not the model.

### Gaps
- Liquid's "Agent Harnesses" guide is referenced by the LFM3 card but was not fetched.
- IBM granite docs (ibm.com/granite/docs) and Microsoft Learn pages were not checked for extra prompting guidance.
- Gemma 3n and Gemma 3 small-size cards and the LFM2.5 Thinking card were not fetched, so they are not covered in detail.
