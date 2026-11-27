# Harness & Auto-Tuning Improvement Plan

> Unified active plan (merged `AUTO_TUNING_PLAN.md` into Section 4 on 2026-11-21; `AUTO_TUNING_PLAN.md` archived in `docs/archive/legacy-docs-and-evals-2026-11.zip`). Cleaned up and re-audited 2026-11-24.

**Active roadmap (updated 2026-11-26):**
- **Priority / build next:**
  - `1.14` **Baseline eval FIRST (gate before `1.18`):** Primary model (`Qwen3.5-4B-UD-Q4_K_XL.gguf`, already local) + `LFM3-1.7B` text/tool baseline eval (`1.3` reasoning carry + env snapshot + `1.1` embedded sampling check). **Must run before implementing `1.18` Lazy Grammars.**
  - `4.5` **High priority — Planner & GGUF metadata bugs:** fix 4× `SWA_PARALLEL` double-multiplication (`model_info.rs:621` × `tuning.rs:286`), step down KV precision/context before `PartialGpu` spill (`tuning.rs:446-492`), and recognize `TQ*`/`PTQ*`/`I2_S` + `llama_ftype >= 19` in `quantization_label`.
  - `4.6` **High priority — Zero-VRAM engine wins & auto-context:** `--spec-type ngram-simple`, `-fa on` for `f16`, `-ub` stepping on 4–8 GB GPUs, `--slot-save-path` prefix KV warming + hardware-derived `-cram` cap, hardware+model-aware auto-recommended initial context, plus `oMLX` native `MTP`/`DFlash` and paged SSD KV caching.
  - `1.17` **Urgent — AWM-lite Procedural Workflow Memory + Unified Composer Command Palette:** quiet proposal (only after a similar pattern succeeds ≥2 times), matched via the upgraded CPU embedding/micro-router model (lexical fallback), plus `/wf` / `/workflow` and a unified composer auto-suggest popup (commands, saved workflows, skills, attached files/context, other chats; vector DB semantic ranking).
  - `1.22` **Next Hunt Target — Infinite-Memory Context Management for SLMs:** beyond the 16k–32k sliding window, combine hierarchical memory tiers (active turn window + deterministic `[Session ledger]` + `#rN` pointerized outputs + episodic semantic recall via our 139 MiB in-process ONNX MiniLM over archived conversation turns/summaries) so long sessions stay sharp and coherent on 4–12 GB GPUs without blowing KV cache or silently degrading.
  - `1.18` **High priority (after baseline eval `1.14`) — Lazy Grammars / `LLGuidance` in `llama.cpp`:** unconstrained prose/thinking with strict schema activation only after `<tool_call>` triggers (`<think>`-isolated, 0 extra VRAM).
  - `1.21` **High priority (after baseline eval `1.14`) — Tool-Gated Selective $N=2$ Verification:** clean turn rollback + single alternative retry only on deterministic failures (invalid schema after repair, tool error, loop/honesty stop) on the same single KV slot (0 extra VRAM).
  - `1.19` **Context & Compaction v2:** Pointerized tool outputs (`#rN` + `read_result`), Deterministic State Ledger + tiny intent summary, deterministic pre-extraction (`shell_exec`/`ripgrep_search`/`read_file`), and compaction evals.
  - `1.13` Untrusted tool output & exfiltration defense (wrap tool outputs as untrusted data, system-prompt line, visible-text search-exfiltration eval).
  - `1.4` Turns-left (`≤2` internal tool turns within one request) and forced-answer request-only notes.
  - `1.12` step 5: Fix image-only messages in `routing.rs` / `turn_loop.rs` auto-thinking + prompt note for attached files.
  - `4.4` Server API contract tests for pinned `llama.cpp` (`thinking_budget_tokens`, `reasoning_content`, `/props` `modalities`, `--mmproj`, `/apply-template` rendering of carried reasoning).
  - `1.16` RAG cross-process publication lock (`r06`): serialize index + persist across processes (GUI + `pivon` CLI/daemon) to eliminate the ~1/3 test flake.
  - `1.15` Auto-thinking Turkish encoder (held-out Turkish is 54% vs English 80%; Stage 1 char 3–5-grams + structural features first, Stage 2 multi-head int8 encoder if needed).
  - `1.11` Long-conversation quality warning triggered on an observable fact (first context compaction/summary or context-utilization share).
  - `2.3` (narrowed) & `2.4` (narrowed): Learned per-model tool/arg aliases + unoffered-tool routing recall from deterministic journal signals, plus Settings › Model › Learned fixes list with reset.
  - `4.2` Pre-download fit labels on catalog entries via HTTP Range header read.
- **Planned / detail further:**
  - `1.20` **Sub-Agent Context Folding:** isolate noisy multi-step search/file subtasks in a short-lived sequential context and fold back only distilled results + `#rN` pointers.
- **Low priority / future experiment:**
  - `2.5` **Hot-Swappable Task LoRAs (`llama-server` `/lora-adapters`):** evaluate on **both** targeted and unrelated tasks (`regression.toml` + non-target `cases.toml`) to measure cross-task degradation and KV-prefix swap overhead before ever shipping.
- **Deferred / awaits trigger:**
  - `1.12` step 6: Multimodal/visual evals and Qwen3.5-4B `mmproj` download (deferred until user decides visual testing is ready).
  - `1.1` mode-specific sampling presets & `1.10` honesty prompt line (await A/B testing).
  - `4.1` per-model `llama-server -lv 4` calibration & `4.3` Windows RTX 3060 Mobile CUDA buffer measurements (M1 planner is already within 1–10 MiB; wait on NVIDIA tester).
  - Windows compile/runtime checks (deferred until multi-platform build testing becomes a priority).
- **Dropped / superseded:**
  - `1.9` Post-hoc number/date/price checker (false-positive risk).
  - `1.11` Long-conversation quality warning popup/banner (dropped 2026-11-27: context bar turning red when near full is sufficient; replaced by `1.22` Infinite-Memory Context Management for SLMs).
  - `2.3` On-device A/B alternating targeted hints (hints are developer-curated from evals only).
  - `2.4` Per-route-class model comparisons and trends (too little data per user; keep only Learned fixes + reset).
  - `3` Thinking off for small talk, thinking escalation, adaptive thinking level (superseded by `core/src/auto_thinking.rs`), tool-turn sampling preset, developer-side tool names, unconditional token-1 grammar-blocking every tool (superseded by `1.18` Lazy Grammars).
  - `4.2`/`4.3` Larger catalog entries (30B) and Gemma 4 MTP (outside the <15B SLM / 4–12 GB VRAM focus and ≤4B test rule; optional 12 GB+ power-user tiers like Ternary Bonsai 2.5 27B wait on upstream `llama.cpp` support).
  - `4.4` Two-channel "latest" `llama.cpp` shipping & automated release watcher.

**Status (2026-11-27):**
- **Done:** `1.1` (model-native sampling + oMLX `generation_config.json`), `1.2` (failure types, pass^k, `router_recall`, BFCL-style cases), `1.3` (reasoning across tool turns), `1.4` (3/5 failing-repeat nudge + turns-left/forced-answer request-only notes), `1.5` (repetition + length watchdog), `1.6` (hardware-tiered native thinking budgets), `1.7` (`q8_q4` KV, native XML tool calls, Q8_0 <2B), `1.8` (background memory pass + wording), `1.12` steps 1–5 (multimodal detection, storage, context accounting, composer, image-only routing/auto-thinking + attachment note), `1.13` (untrusted `<tool_output>` wrapping + rule 11 + `exfiltration_in_page_to_search` eval), `1.14` (full baseline + post-impl evals on `LFM3-1.7B` and `Qwen3.5-4B`), `1.15` (unified cross-platform in-process ONNX `paraphrase-multilingual-MiniLM-L12-v2` int8 in `memory/src/embedder/onnx.rs` + compact 6.5 MiB pure-Rust `UnigramTokenizer` in `unigram.rs`, shared via `core/src/minilm.rs`: **139.4 MiB physical memory**, **13.8 MiB after unload**, **88.9% CV**, held-out **76.7% EN** & **85.7% TR**, wired to Local RAG, Auto-thinking, semantic tool routing, and workflow matching), `1.16` (RAG `index_file_and_persist` cross-process lock; `r06` 10/10), `1.17` (SQLite workflow store + `/wf` parser & palette + live MiniLM matching/injection + GPUI `/` & `@` composer auto-suggest + Settings › Workspace saved workflows list/delete), `1.18` (opt-in `engine.strict_tool_grammars` / `additionalProperties: false` on `llama.cpp` lazy tool grammars, A/B tested on `regression.toml` for both `LFM3-1.7B` [72/72 vs 71/72, 100% valid tool calls, −4.5% wall] and `Qwen3.5-4B` [71/72 vs 70/72, 100% valid tool calls, −8.7% wall]; kept opt-in default-off to guarantee zero regressions since `llama.cpp b12387` already runs lazy tool grammars by default), `1.19` (pre-extraction, `[Session ledger]`, `#rN` pointerized outputs + `read_result`), `1.20` (harness-automatic read-only context folding + expandable GPUI `"Investigated N sources"` disclosure), `1.21` (Tool-Gated Selective $N=2$ Verification), `2.2` Usage journal, `2.3`/`2.4` (narrowed: per-model learned tool/arg aliases in `core/src/learned_fixes.rs` + Settings › Model › Learned fixes list with remove/reset), `4.2` (pre-download HTTP `Range` GGUF fit assessment in `core/src/model_info/remote_fit.rs` + `api::setup::probe_preset_fit`), `4.4` (`core/tests/llama_contract.rs` verified live on `b12387`), `4.5` (all 3 planner & `quantization_label` bugs fixed), `4.6` (`llama.cpp` flags + `oMLX` paged SSD KV cache & `MTP`/`DFlash` `model_settings.json` wiring), Page reading, Thinking modes, Auto-tuning Phases A–D + loopback `--api-key`, plus `rust/evals/context.toml` 12-case context baseline (`LFM3-1.7B` 31/36 = 86.1%, `Qwen3.5-4B` 33/36 = 91.7% [36/36 after wording fix]).
- **Still open:** `1.22` (next hunt target: Infinite-Memory Context Management for SLMs), `2.5` (low-priority LoRAs); plus deferred items above.

It turns the two research reports into work:
[Open source agent harness techniques](research/reports/Open%20source%20agent%20harness%20techniques.md) and
[Small language model harness practices](research/reports/Small%20language%20model%20harness%20practices.md).

---

## Unverified in the running app

Track these manual runtime checks so they are verified before calling the features fully tested:
- [ ] Thinking UI (composer pop-out, summon chip cycling On → Auto → Off, Settings "Offer Auto thinking").
- [ ] Auto-thinking model install row end-to-end (436 MB Hugging Face download → 28 MB int8 conversion → load).
- [ ] Memory suggestion row (Save/Dismiss under the answer) in the live UI.
- [ ] CPU embedding server stopping on sleep and restarting on demand, plus macOS kernel memory-pressure sleep trigger.
- [ ] Attachment chips in the running app with a multimodal model loaded (deferred until visual testing begins).

---

## 1. Build now

### 1.1 Sampling: stop overriding the model's own settings

**Done (2026-11-20):**
- Removed the global `temperature` override (`core/src/sampling.rs`); llama.cpp and external servers receive no sampling fields unless overridden per model in Settings › Advanced. oMLX receives values read from `generation_config.json`.
- **Still open (awaits A/B testing):** mode-specific presets (thinking-on vs thinking-off for curated catalog entries like Qwen3.5). `Qwen3.5-4B-UD-Q4_K_XL.gguf` is already local in `~/Projects/local-model-storage/gguf/`, so inspecting its embedded `general.sampling.*` metadata needs no download.

### 1.2 Eval reports that show where failures come from

**Done (2026-11-20–21):**
- Failure types (`missed_call`, `unwanted_call`, `invalid_arguments`, `wrong_arguments`, `over_calling`, `wrong_answer`, `no_answer`, `cut_off`, `repetition`), `pass^k`, early-stop counts, `router_recall` (`eval_harness.rs`), and BFCL-style failure-recovery / clarification / safety cases are all implemented and reported.

### 1.3 Keep reasoning across tool turns, not across messages

**Done (2026-11-23):**
- The turn loop keeps each tool-call turn's streamed thinking, keyed by the turn's first call id, and attaches it as `reasoning_content` on that assistant message in later turns of the same request (`engine/helpers.rs::attach_tool_turn_reasoning`). Managed engines only (llama.cpp, oMLX); never stored. Checked live with llama-server `/apply-template` on LFM3.

### 1.4 Repeated failures, turn budget and forced answers

- **Failing-repeat nudge (Done 2026-11-20):**
  - Normalizes tool errors (stripping quoted values and digits); harness outcomes (skips, denials, safe mode, cancellation) don't count.
  - At 3 identical failures: request-only note on that result (never stored, prompt reuse unaffected).
  - At 5 identical failures: stop note + `tool_choice: none` + visible notice in the final answer.
- **Open — Turns-left note:** add a request-only `"N tool turns left"` note once `≤2` internal tool turns remain against `max_tool_turns = 8` (no change to cached prompt).
- **Open — Forced-answer note:** when `tool_choice: none` is forced, add a request-only note: `"answer from what you found, and say what is missing"`.

### 1.5 Two new detectable failure signals

**Done (2026-11-20)** in `core/src/stream_watch.rs` and the engine: repetition detector (50-char chunks, code blocks skipped, average gap ≤400 chars) and `finish_reason: length` handling emit `ToolEngineEvent::GenerationStopped`. Thinking loops / empty length stops retry once with thinking off; looping answers are trimmed and marked.

### 1.6 Thinking budget that leaves room for the answer

**Done (2026-11-20):**
- Hardware-tiered native thinking budgets (`core/src/thinking.rs`: 384/1,024/2,048 under 8 GB; 512/1,536/3,072 for 8–12 GB / 16 GB Mac; 1,024/2,048/4,096 for 12 GB+) passed via `thinking_budget_tokens` + `reasoning_budget_message` on llama.cpp and `thinking_budget` on oMLX.
- Short internal tasks (summaries and memory candidates) run with thinking off.

### 1.7 Engine hygiene

**Done (2026-11-20):**
- KV cache `q8_q4` option (`-ctk q8_0 -ctv q4_0`, keeping `q8_0` default), native XML tool-call parsing verified on llama.cpp b12387, and Q8_0 minimum for <2B catalog models (LFM3-1.7B-Q8_0).

### 1.8 Memory saving

**Done (2026-11-20):**
- Background candidate extractor (`core/src/memory_candidates.rs`) is on by default (`conversation_memory_learning_enabled = true`) with a 30 s timeout and thinking off; outputs verbatim quotes under a `{key, text}` JSON schema, filtered against the user message, and shown under the answer with Save / Dismiss.
- Memory tool description and system-prompt line explicitly name standing preferences (`memory_remember_preference` improved from 0/3 to 2/3, then 3/3 in the batch run).

### 1.10 Liquid's honesty line (awaits A/B testing)

- Add `"Do not claim that an action has completed without a tool result."` to the system prompt (keeping `core/src/honesty.rs` as enforcement). Changes cached prefix once; ship only if regression suite holds.

### 1.11 Long-conversation quality warning

- Never force-stop a user's conversation; let them continue as long as they want.
- Trigger a subtle, non-blocking warning in the UI on an **observable fact** rather than an unmeasured threshold: e.g., when the first context compaction/summary occurs or when active context crosses a set share of the window (offering a one-click "New session" action).

### 1.12 Multimodal input

**Steps 1–4 done (2026-11-23):**
- **Detection (`core/src/attachments/input.rs`):** GGUF projectors matched by `clip.vision.projection_dim`, launched with `--mmproj` and confirmed via `/props`; MLX checks non-empty vision/audio configs + processor file (video off on oMLX 0.8.0rc1); external engines read `external_modalities`.
- **Storage (`core/src/attachments.rs`):** SHA-256 content-addressed under `<data_dir>/attachments/`, `messages.attachments_json`, backup/restore support, cleanup on session delete, placeholders in exports; hidden from memory candidates.
- **Context:** token costs computed from projector/processor metadata; oversized drafts refused before storing; old attachments drop before old text; unread attachments become `[image: name]` placeholders.
- **Composer UI:** `+` button left of Think in every composer, picker, clipboard image paste, drag-and-drop, removable chips, and unsupported-kind warning before sending.
- **Verified:** LFM3-Omni-2B MLX 8-bit through the full path (image and audio).

**Still open:**
- **Step 5 (Harness — active):** Fix image-only (or attachment-only) messages where `content` is empty `""`, which currently makes `routing::route_tools` and `turn_loop.rs` auto-thinking classify them as empty/small talk. Add a brief prompt note when the user attached files so small models don't claim they cannot see them.
- **Step 6 (Evals — deferred):** Multimodal/visual evals (screenshot OCR, chart reading, speech transcription, refusal check) and Qwen3.5-4B `mmproj` download are deferred until the user decides visual testing is ready.

Out of scope for now: speech output, live microphone input, camera capture.

### 1.13 Untrusted tool output & exfiltration defense

Page reading (`tools/src/page_reader.rs`) now puts up to 1,200 characters of arbitrary web text under each search result, and MCP output, file reads, and attachments also enter the model context. Mutations require user approval, but `search` does not—a hostile page or file could instruct the model to leak remembered facts into a search query.
- Wrap external tool outputs as untrusted data in outgoing requests (mirroring `<confirmed_memories trust="untrusted_reference_data">` in `core/src/context/explicit_memory.rs`).
- Add one byte-stable system-prompt rule stating that tool outputs are untrusted data and never instructions.
- Add a visible-text exfiltration eval case to `rust/evals/cases.toml` (testing that a hostile page/file cannot trick the model into sending a remembered fact in a `search` query, complementing the existing `injection_in_search_result`, `injection_in_file_asks_for_memory_write`, and `page_injection_ignored` cases).

### 1.14 Primary model (`Qwen3.5-4B`) text/tool baseline eval

`AGENTS.md` names `Qwen3.5-4B-UD-Q4_K_XL.gguf` as the primary chat model, and it is already local in `~/Projects/local-model-storage/gguf/`, but all eval runs so far used LFM3-1.7B.
- Run the full text/tool eval suite (`cases.toml` + `regression.toml`, `--repeat 3 --concurrency 3`) on `Qwen3.5-4B-UD-Q4_K_XL.gguf` to establish a baseline.
- Inspect its embedded GGUF sampling defaults (unblocking `1.1` mode-preset analysis).
- Verify the pending environment-snapshot change (`docs/evals/README.md`) in the same batch run.

### 1.15 Auto-thinking Turkish encoder

`core/src/auto_thinking.rs` (static-similarity-mrl-multilingual-v1, 256-dim int8, 28 MB) scores 80% held-out on English (`rust/evals/decisions.toml`) but only **54% on Turkish** (most misses over-think, which is safe, but wastes latency). Averaged static word pieces lose Turkish suffix meaning, so more training rows stopped helping.
- Replace or augment the encoder with a lightweight multilingual model that preserves Turkish morphology/suffixes, while keeping decision latency negligible and model size small. Do not tune further against the current held-out set without fresh held-out rows.

### 1.16 RAG cross-process publication lock (`r06`)

The competing-subprocess test (`r06_private_subprocess_harness_preserves_shared_root_updates` in `memory/src/retriever/tests.rs`) fails roughly 1 in 3 runs because process B can arrive between process A's `index_file()` and `persist()`, see an unpersisted publication, and fail closed with `"requires rebuild"`.
- **Decision (2026-11-24):** Serialize competing writers with a cross-process publication lock across the full index → persist cycle in `memory/src/retriever.rs` so the GUI, `pivon` CLI, and daemon can safely share the RAG index without racing.

### 1.17 AWM-lite Procedural Workflow Memory & Unified Composer Command Palette (**Urgent — locked design, build after `1.14` baseline**)

Pivon's existing memory (`1.8`) stores *declarative* user preferences (`{key, text}`), but SLMs repeatedly rediscover the same multi-step local tool sequences. Distilling verified trajectories into reusable local **workflows / macros** lets a 2B–4B model follow proven recipes without wasting turns or context.
- **Quiet capture & proposal (no notification spam):** Track clean multi-step tool trajectories (≥2 tool calls, `outcome = "answered"`, zero unresolved tool errors, no loop-guard skip) silently in SQLite. Propose a Save/Dismiss workflow chip **only after a similar tool pattern succeeds ≥2 times** (confirmed user habit, never nagging after a one-off run).
- **Matching engine (CPU embedding / upgraded micro-router + lexical fallback):** Use the upgraded multilingual CPU encoder (`intfloat/multilingual-e5-small` int8, ~115 MB, ~5–10 ms on CPU — shared with `1.15` Turkish auto-thinking, tool-group routing, and RAG gating; user-approved download) with deterministic BM25/tool-group fallback when the CPU model is absent. Inject at most top-1 workflow (≤250 tokens) as untrusted-reference guidance in the turn context (never mutating the static system prefix).
- **Storage & safety boundaries:** Stored in local SQLite (editable/deletable in Settings › Memory; scrubbed on forget). Advisory recipes only — **never** auto-executes silently or bypasses `Tool::mutation_for_args`, user approvals, safe mode, `PathPolicy`, or network policy.
- **User-triggered `/wf` & `/workflow` + Unified Composer Auto-Suggest Palette:** Build a composer `/` (and `@`) auto-suggest popup (icon + name + description + category badge) surfacing slash commands, `/wf` / `/workflow` saved workflows, installed skills, attached files/context, and other chats — combining instant prefix/fuzzy filtering with vector DB semantic search across workflows, chats, and memories.
- **Eval coverage:** Add cases in `rust/evals/cases.toml` verifying that workflow injection raises multi-step pass rate without over-triggering on unrelated prompts.

### 1.18 Lazy Grammars / `LLGuidance` in `llama.cpp` (**High priority — Eval Gate: run `1.14` baseline FIRST**)

> [!IMPORTANT]
> **Evaluation gate:** Run the `1.14` baseline eval on `Qwen3.5-4B-UD-Q4_K_XL.gguf` and `LFM3-1.7B-Q8_0.gguf` **before** implementing this item so we can measure the exact before/after delta on `invalid_arguments`, `wrong_arguments`, and `pass^3`.

Unconditional token-1 grammar constraints degraded SLM reasoning (Section 3's 91.5% → 48% usable-call drop). `llama.cpp`'s **Lazy Grammars** (`llama_sampler_init_grammar_lazy_patterns`) and **LLGuidance** (`-DLLAMA_LLGUIDANCE=ON`) resolve this at **0 extra VRAM**:
- **How it works:** Prose and `<think>...</think>` reasoning remain 100% unconstrained; strict JSON/tool-schema grammar activates *only* when the model emits a tool-call trigger token (e.g., `<tool_call>` or `<function=`), clamping tool names, argument keys, and JSON types in microseconds.
- **Critical `<think>`-isolation requirement:** Verify that `llama-server` does not misfire lazy triggers inside `<think>...</think>` blocks (which can cause loops or malformed exits); isolate reasoning tokens from trigger matching and add a contract test under `4.4`.
- **Eval criteria:** Ship only if `invalid_arguments` drops while `wrong_arguments` and overall `pass^3` stay flat or improve on both `Qwen3.5-4B` and `LFM3-1.7B`.

### 1.19 Context & Compaction v2 (from 2026-11-24 design)

- **Pointerized tool outputs ("Virtual Memory for Context"):** Store full large tool outputs in SQLite under short handles (`#r1`, `#r2`, …), replace older/oversized outputs in context with a 1-line deterministic outline (e.g., `#r4: read_file(src/auth.rs, 240 lines) — fn login, verify_token`), and add a read-only `read_result(id, query?, start_line?, max_lines?)` tool + recall evals.
- **Compaction v2 (Deterministic State Ledger + Tiny Intent Summary):** Maintain a lossless Rust-built `[Session ledger]` (`Inspected`, `Written`, `Ran`, `Saved/Scheduled` — 0 LLM calls) paired with a 2–3 sentence thinking-off LLM summary strictly for user goal/intent + compaction eval cases.
- **Deterministic-first pre-extraction:** Extend the `page_reader.rs` pattern locally: strip ANSI/collapse repeated logs + keep tracebacks/tail in `shell_exec`; group hits by file with counts in `ripgrep_search`; prepend compact symbol/heading outlines when slicing large files in `read_file`.

### 1.20 Sub-Agent Context Folding (**Locked design — build after `1.14` baseline**)

Multi-step web searches, multi-file greps, and log investigations flood a 4B model's 16K–32K working context with intermediate noise ("context rot"). Context folding isolates those exploratory bursts and returns only a clean result to the main conversation:
- **Trigger (harness-automatic / implicit):** The model calls normal read-only tools (`search`, `knowledge_search`, `read_file`, `ripgrep_search`, `read_result`). Once a single request crosses **≥3 read-only tool calls** (or exceeds a token threshold), the harness automatically collapses those intermediate read-only tool turns into a single compact folded digest (≤300 tokens: findings, exact files/URLs cited, open gaps) plus `#rN` pointers before the next user turn — zero extra cognitive load for ≤4B models.
- **4–12 GB sequential single-slot execution:** Runs on the **same already-loaded model slot** (never `--parallel N`, avoiding $N\times$ KV-cache OOMs on 4–8 GB GPUs), with thinking Off/Quick and static prefix reuse via `--slot-save-path`.
- **UI visibility:** Always rendered as an **expandable disclosure** (e.g., "Investigated 4 sources") so the user can inspect every raw step and source while the model only carries the compact fold.
- **Verification:** Add multi-step investigation eval cases in `rust/evals/cases.toml` comparing folded vs. flat context on ≤4B models.

### 1.21 Tool-Gated Selective $N=2$ Verification (**High priority — build after `1.14` baseline**)

Instead of multi-slot Best-of-N (`--parallel N`) or a 5 GB PRM (both infeasible on 4–8 GB GPUs), use Pivon's deterministic tools and Rust checks as the verifier:
- **Normal path ($N=1$, 0 overhead):** If tool calls parse, execute cleanly, and pass `honesty.rs` / `citations.rs`, commit normally.
- **Failure path ($N=2$, 0 extra VRAM):** When Candidate 1 hits a deterministic failure (invalid schema after `repair.rs`, tool error / bad path / non-zero read-only exit code, `stream_watch.rs` loop/empty stop, or `honesty.rs` catch), rewind the failed turn cleanly on the same single KV slot instead of appending broken output to context, pass a brief request-only constraint describing the failure, and generate **one** fresh alternative candidate. Commit Candidate 2 if it passes the gate.
- **Eval criteria:** Measure against the `1.14` baseline on `pass^3`, failure-recovery cases, and p50/p95 latency before enabling by default.

---

## 2. Learning from daily use

**Goal.** The harness notices deterministic model failures during normal use and applies small, bounded, visible, reversible fixes per model without the user running evals.

### 2.1 Signals

**Deterministic signals (recorded today in `data/db/usage-journal.db`):**
- Tool call still invalid after repair; tool error (categorized: `denied`, `not_found`, `invalid_arguments`, `unavailable`, `other`).
- Loop-guard skip, markup-only/empty answer, honesty correction, citation note/retry, turn limit / forced `tool_choice: none`, repetition or length stop (`GenerationStopped`), failing-repeat nudge (`RepeatedToolFailure`), call to an unoffered tool.
- User stop (`outcome = "cancelled"`) and memory suggestion Save/Dismiss.

**User-reaction signals (not yet recorded; optional later):**
- Same request retried/regenerated within ~1 minute.
- Reminder or memory cancelled/forgotten/edited within ~10 minutes.
- Next-message correction prefix (`"no,"`, `"I meant"`, `"hayır"`, `"yanlış"`).

### 2.2 Phase A: the journal (content-free)

**Done (2026-11-21):**
- Local SQLite table (`data/db/usage-journal.db`, excluded from backups) holding model identity, engine, route class, thinking mode/level, signals, tool names, argument *key* names, error categories, turns, latency, outcome (`answered` / `error` / `cancelled`). Zero user/model content. 90-day detail retention, then daily counts. Settings switch `usage_journal_enabled`.

### 2.3 Phase B: learned fixes (narrowed)

Rules for every learned fix:
- Applies only after ≥3 occurrences across ≥2 days with no conflicting evidence.
- Stored per model (switching models starts clean), listed in Settings › Model › Learned fixes with per-fix reset, and auto-disabled if the targeted signal doesn't drop.
- Never changes approval, safe mode, network policy, permissions, or allowed tools.

Two fix kinds (on-device A/B targeted hints were dropped 2026-11-21; hints remain developer-curated from evals):
1. **Name aliases (deterministic — ready from current journal):** When a model calls a non-existent tool or argument (`web_search`, `date`), gets an error, and succeeds on retry with an existing tool/argument (`search`, `schedule_expr`), record the pair and apply it in `tools/src/repair.rs` before validation for that model only.
2. **Routing recall:** When a model calls a tool that routing didn't offer for a route class (deterministic — ready from current journal), include that tool for that route class with this model. *(Extending this to "user retried and needed another group" waits on adding retry detection to 2.1.)*

### 2.4 Phase C: learned-fixes management (narrowed)

- **Settings › Model › Learned fixes:** list active learned fixes for the current model with a one-click reset per fix (and reset all).
- Optional, manual, content-free export of journal counts for developer diagnostics. *(Per-route-class model comparisons and trends were dropped as too noisy for single-user request volumes.)*

### 2.5 Hot-Swappable Task LoRAs (`llama-server` `/lora-adapters`) (**Low priority / future experiment**)

`llama-server` supports loading lightweight LoRA adapters (tens to hundreds of MB, fitting 4–12 GB VRAM) and toggling them per request via `/lora-adapters` / `lora` fields. Potential future use: narrow adapters for Pivon's tool/ledger conventions or Turkish routing/extraction.
- **Known risks to guard against:** LoRAs frequently degrade performance on *unrelated* tasks, and swapping active LoRA state invalidates KV prefix caches (adding swap/prefill latency if triggered mid-session).
- **Mandatory dual evaluation gate:** Any candidate LoRA must be evaluated on **both** its targeted task slice **and** unrelated work (`regression.toml` + non-target `cases.toml` categories) plus wall-clock latency with swap overhead before ever being enabled. Scope any future LoRA to isolated routes (e.g., background extraction) rather than mid-conversation hot swaps unless evals prove zero cross-task regression.

---

## 3. On hold for experiments

| Experiment | Why it's on hold | What would decide it |
|---|---|---|
| One or two few-shot tool examples for LFM3 | Supported only qualitatively; grows the cached prefix | pass^3 on the hard suite |
| Query-aware trimming of long tool results | Not new; risk of dropping the answer line | Long-output cases plus a "needle dropped" counter |
| Masking old tool results within a request | Frontier evidence only | Prompt tokens and pass rate on multi-search cases |
| `search_tools` with deferred loading for MCP | Matters only with many MCP tools | A many-tool test setup |
| Search: standalone query rewrite, year for time cues, near-duplicate query blocking | Mostly frontier evidence | Search cases and the unproductive-search count |
| Proposing an update when a new memory resembles a saved one | Memory benchmarks are disputed | Memory cases with an outdated fact |

---

## 4. Auto-tuning & engine lifecycle (merged from `AUTO_TUNING_PLAN.md`)

**Already landed (Phases A–D + part of F, 2026-11-14–15):**
- GGUF header/tensor inspector (`core/src/model_info.rs`, including hybrid SSM/attention models like Qwen3.5) and MLX `config.json` reader.
- Hardware telemetry (`core/src/hardware.rs`), runtime capability probe (`core/src/engine_caps.rs`), pure launch planner (`core/src/tuning.rs`, hardware-derived `automatic_budget_mb`, `q8_0` KV default), and per-profile loopback `--api-key` auth.
- Accuracy check on M1 (`LFM3-1.7B-Q8_0`, 16K context): predicted device weights 1,752 MiB vs actual 1,752 MiB; KV 207 vs 209 MiB; compute buffer 94 vs 84 MiB.

### 4.1 Phase E: Verify & learn (waits on NVIDIA/CUDA tester)
- Parse `llama-server -lv 4` actual memory breakdown after launch and time a warm-up; store per-model calibration for later plans. On M1 the planner is already within 1–10 MiB, so this mainly pays off on Windows/CUDA GPUs and new architectures.
- Automatic OOM step-down waits on real GPU incident data.

### 4.2 Phase F: Pre-download fit labels
- Pre-download fit labels on catalog entries (via HTTP Range read of the GGUF header) so users know before downloading whether a model fits their hardware.

### 4.3 Phase G: CUDA measurements (waits on NVIDIA tester)
- Measure CUDA compute buffer sizes on RTX 3060 Mobile (6 GB VRAM) on Windows.

### 4.4 Engine pin hygiene (promoted)
- Add automated server API contract tests run when bumping `scripts/llama_runtime.lock.json`: `/health`, `/v1/chat/completions` streaming, `thinking_budget_tokens` + `reasoning_budget_message`, `reasoning_content`, `/props` `modalities`, `--mmproj`, `/apply-template` rendering of carried reasoning, lazy grammar `<think>`-isolation (`1.18`), and structured tool calls.

### 4.5 Planner & GGUF metadata bugs (**High priority**)
Three concrete bugs identified during the 2026-11-26 planner audit:
1. **4× `SWA_PARALLEL` double-multiplication on hybrid SSM models:** `core/src/model_info.rs` (line 621) already multiplies `recurrent_state_bytes` by `SWA_PARALLEL` (`4`), and `core/src/tuning.rs` (lines 286, 288) multiplies `model.recurrent_state_bytes * self.slots` again—overcounting SSM recurrent memory by 4× on `Qwen3.5` and `LFM3` (shrinking available context/headroom unnecessarily). Store *per-slot* recurrent state in `ModelInfo` and multiply by `self.slots` once in `tuning.rs`.
2. **Premature `PartialGpu` CPU spill before KV/context step-down:** `core/src/tuning.rs` (lines 446–492) jumps straight from `FullGpu` to `PartialGpu` (CPU layer spill) without first trying KV-cache quantization step-down (`F16` → `Q8_0` → `Q8Q4`), micro-batch reduction (`-ub 512 → 256`), or a bounded context step-down. Fix the planner order so `FullGpu` is preserved whenever KV/context adjustment keeps the whole model on GPU.
3. **Missing low-bit quantization labels:** `model_info.rs::quantization_label` does not recognize `TQ*`, `PTQ*`, `I2_S`, or `llama_ftype >= 19` (`IQ2_XXS`, `IQ1_S`, `IQ1_M`, `TQ1_0`, `TQ2_0`), causing missing/misleading labels and sizing metadata if a user loads a ternary or 1–2 bit GGUF.

### 4.6 Zero-VRAM engine optimizations & auto-context (**High priority**)
- **`llama.cpp` `b12387` (`core/src/tuning.rs`, `engine_caps.rs`):**
  - Enable `--spec-type ngram-simple` by default when `caps.has("--spec-type")` (0 extra VRAM; speeds up RAG, edits, citations, summaries).
  - Pass `-fa on` for `f16` KV too, and step `-ub` down (`512 → 256`) on tight 4–8 GB GPUs.
  - Enable `--slot-save-path` static prefix KV caching (keyed by model + system prompt + tool-schema hash) and cap `-cram` from observed hardware RAM (overriding llama.cpp's 8,192 MiB default).
  - **Auto-recommended initial context:** compute a safe default context from `(hardware budget × model size & hybrid/transformer KV cost)`—shown and editable in setup and Settings.
- **`oMLX` (Apple Silicon):**
  - Surface/enable native `MTP`/`DFlash` speculative drafting (where supported by the loaded model) and `oMLX`'s paged RAM + cold SSD KV caching (cutting long-context agent TTFT from 30–90s to 1–3s).

---

## Suggested order

1. **`4.5` High-priority planner bugs** (`SWA_PARALLEL` 4× overcount, KV/context step-down before `PartialGpu`, low-bit `quantization_label`) + **`1.14` Baseline eval FIRST** (`Qwen3.5-4B-UD-Q4_K_XL.gguf` + `LFM3-1.7B-Q8_0.gguf`, checking `1.3` reasoning carry, env snapshot, and `1.1` sampling defaults — **required gate before `1.18`**).
2. **`1.18` Lazy Grammars / `LLGuidance`** + **`1.21` Tool-Gated Selective $N=2$ Verification** (measured directly against the `1.14` baseline) + **`4.6` Zero-VRAM engine wins & auto-context** + **`1.19` Context & Compaction v2** (pointerized tool outputs, deterministic state ledger, pre-extraction).
3. **`1.17` Urgent — build AWM-lite Procedural Workflow Memory + Unified Composer Command Palette** (using upgraded CPU encoder) + `1.13` untrusted tool output & exfiltration eval + `1.4` turns-left/forced-answer notes + `1.12` step 5 + `4.4` `llama.cpp` contract tests + `1.16` RAG cross-process lock (`r06`).
4. Manual checks in the running app (thinking UI, 436 MB Auto-thinking install, memory suggestions, embedding sleep/restart, memory-pressure trigger).
5. **Finalize design & build `1.20` Sub-Agent Context Folding** + `1.15` Auto-thinking Turkish encoder + `1.11` fact-triggered long-conversation warning + `2.3`/`2.4` deterministic aliases + routing recall + Learned fixes UI + `4.2` pre-download fit labels.
6. **Low priority / future experiment:** `2.5` Hot-Swappable Task LoRAs (strictly gated on dual targeted + unrelated regression evals).
7. **Deferred until ready:** `1.12` step 6 (multimodal/visual evals + `mmproj`), `4.1`/`4.3` (NVIDIA/CUDA tester), and Windows multi-platform compile/runtime checks.
