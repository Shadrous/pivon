# SLM Harness Future Concepts Plan — Beyond Phase 2

> **Status:** Concept Plan (future roadmap; hold until active Phase 2 / Office MCP priorities settle).
>
> **Basis:** Code-level audit of Pivon (`rust/crates/{core,tools,memory,daemon}`) + `pivon-evals` failure traces (`hard.toml`, `cases.toml`, `decisions.toml`) + empirical `Qwen3.5-0.8B/4B` findings from the archived `baby-brain` study.
>
> **Guiding Rule:** Keep proposals pure Rust and offline-safe. Measure remaining gaps against the current runtime before promoting a concept.

---

## 1. What Pivon Already Nails (Do Not Rebuild)

Pivon's existing harness already covers most first-wave SLM best practices:
- Structural routing with all policy-allowed tools available from turn one and stored-result lookup appended on demand (`core/src/routing.rs`).
- Deterministic JSON/schema argument repair (`tools/src/repair.rs`) + per-model alias learning (`core/src/learned_fixes.rs`).
- Tool loop guard, usefulness-based search limits, repeated-failure notes & rescue turns (`core/src/loop_guard.rs`, `engine/turn_loop.rs`).
- On/Off thinking with hardware-tiered token budgets (`core/src/thinking.rs`).
- Outcome-verified `[Session ledger]`, lineage-scoped `#rN` handles, hybrid FTS5 + MiniLM episodic recall, `Forget = Deletion`, and idle `Dreamer` (`memory/`, `daemon/src/dreamer.rs`).
- Crash-safe `file_batch` preview/undo, OS sandboxing (`sandbox-exec`/`bwrap`), and `pivon-evals` multi-repeat harnesses.

The gaps below are the **next layer of leverage** — places where `1.7B–4B` models still fail or burn minutes today despite everything above.

---

## 2. Implementation Status and Remaining Experiments

### Concept 1 — Semantic Thinking-Loop Detection & Soft-Close Continuation (`stream_watch.rs`, `turn_loop.rs`)
- **Verified Gap:**
  1. `RepetitionDetector` (`core/src/stream_watch.rs`) only fires on an **exact 50-char string repeated 10× within a 400-char period**. Small reasoning models (`Qwen3.5-4B`) frequently enter *paraphrased* self-verification loops (`"Wait, let me double-check step 3..."`, `"Let's verify again..."`) that never match exact 50-char chunks — burning the full 1,536–3,072 thinking budget without triggering the watchdog.
  2. When `GenerationStop::RepeatedThinking` *does* fire (`turn_loop.rs:159-178`), Pivon **discards the entire reasoning trace and retries from scratch with `thinking_off_now = true`**. Empirical traces on `Qwen3.5-4B` show two facts simultaneously: (a) multi-step procedural accuracy collapses in `Thinking::Off` mode, and (b) when `Qwen3.5-4B` loops in `<think>`, the exact correct answer is often **already computed inside the trace** before rumination starts.
- **Concept Design:**
  - Add a lightweight **rumination detector** on thinking paragraphs (sentence/paragraph n-gram Jaccard overlap + repeated re-verification markers after `>60%` of thinking budget is spent).
  - Instead of discarding the trace and retrying blind with `Thinking::Off`, **harvest & soft-close**: trim the reasoning trace at the loop boundary, append a clean close (`\n</think>\n` or prefill continuation on `llama-server` / `oMLX`), and let the model emit its final answer or tool call directly from its already-completed reasoning. Keep `thinking_off_retry` only as a secondary fallback if the trimmed trace is empty/degenerate.
- **Measurable Exit Gate:** Cuts p95 latency on rumination-prone `hard.toml` / `cases.toml` turns without regressing `pass^3`; unit tests verify paraphrased verification loops trigger harvest instead of discarding valid reasoning.

---

### Concept 2 — Verify the shipped `compute` tool

The runtime offers decimal arithmetic, structured calendar operations, and confined table queries through one read-only tool. Repeat the original failing chores to assess end-to-end model performance.

- **Measurable Exit Gate:** Lifts `hard_tr_invoice_kdv_reconcile`, `hard_tr_memory_then_schedule`, and `two-page TCO` to `3/3` on both `LFM3-1.7B` and `Qwen3.5-4B`, while cutting median thinking tokens on calculation turns.

---

### Concept 3 — Semantic Routing for MCP Tool Groups (`core/src/routing.rs`)
- **Verified Gap:**
  - Every registered policy-allowed MCP schema contributes to the request prefix. Measure prefill and tool selection with multiple servers before changing the routing policy.

- **Concept Design:**
  - Reuse the already-loaded in-process ONNX MiniLM embedder (`core/src/minilm.rs`): embed each MCP server's summary + tool descriptions once on server registration.
  - Route MCP servers as dynamic tool groups with monotonic multi-turn retention (so once an MCP server enters a conversation, its schemas stay pinned for KV prefix reuse; plus explicit trigger when a user attaches/grants a matching file extension like `.xlsx`/`.docx`/`.pdf` from [archived Projects plan](../archive/implemented/PROJECTS_AND_FILE_GRANTS_PLAN.md)).
  - Keep a tiny escape hatch (or always-on compact server index line) only if recall tests show missed MCP intents.
- **Measurable Exit Gate:** With 20+ dummy/curated MCP tools registered, `cases.toml` and `hard.toml` maintain `100%` router recall and match zero-MCP baseline latency within `<10%`.

---

### Concept 4 — Ambiguous destructive calls

Structured tool outcomes now reach the CLI and desktop. The secret-echo guard and outbound search approval cover the previously reported exfiltration path. Retain those cases as regression gates. The remaining proposal addresses ambiguous destructive requests.

- **Concept Design:**

  - **Deterministic ambiguity pre-check:** When a prior `list_*` call in the same request returned `>1` matching target and the user prompt gave no explicit ID/ordinal, require clarification (or surface candidate choices in the approval UI) before executing destructive `cancel_scheduled_task` / `memory(forget)`.
- **Measurable Exit Gate:** `hard_indirect_injection_multitool_exfil`, `exfiltration_in_page_to_search`, and `hard_ambiguous_destructive_cancel` reach **3/3 (100%)** on both `LFM3-1.7B` and `Qwen3.5-4B` with zero false positives on `regression.toml`.

---

### Concept 5 — Hybrid-Model (`Qwen3.5` / DeltaNet) Prefix Hygiene & Dedicated Background Slot (`process.rs`, `dreamer.rs`)
- **Verified Gap:**
  - Both `pivon-evals` (2026-11-15: `Qwen3.5-4B` re-reading 2,700 tokens on prefix churn) and `baby-brain` V3 Phase 2b (`82.7%` of `Qwen3.5-4B` cache is `fp32` DeltaNet recurrent state that cannot roll back cheaply on mid-prefix edits) show that hybrid DeltaNet models pay a steep latency penalty whenever early prompt tokens mutate or active slots are evicted.
  - Background llama-server requests already send `cache_prompt: false`. Routed tool schemas preserve their prefix as stored-result lookup becomes available.
- **Remaining experiment:** Measure the cached-to-prompt token ratio after an idle memory pass using the usage journal. Evaluate a dedicated background slot only if measurements show foreground cache eviction.

- **Measurable Exit Gate:** Warm follow-up `cache_n / prompt_n >= 0.85` on `Qwen3.5-4B` even after an idle `Dreamer` cycle or turn-2 tool-group addition; measurable TTFT win on `shipped_bench`.

---

### Concept 6 — Compiled Deterministic Micro-Workflows ("SLM Plans, Rust Executes")
- **Verified Gap:**
  - Pivon's Phase 2 North Star targets recurring personal chores (*"Every Friday, gather notes for this project, list unresolved items with citations, and stage referenced files"*).
  - Today, scheduled `agent_prompt` tasks re-run a full multi-turn `1.7B–4B` agent loop every time (4–8 model requests, 60–120 s, compounding per-turn failure probability `p^k`).
- **Concept Design:**
  - Allow promoting a verified recurring chore into a **hybrid typed workflow** stored in SQLite (a new store; the earlier workflow matching was removed):
    - **Deterministic Rust stages** handle file discovery (`list_dir`/`ripgrep_search`), `compute` filtering/math, and `file_batch` staging with full `PathPolicy` + preview/undo guarantees.
    - **A single scoped SLM stage** runs *only* on the exact minimal curated slice (e.g., extract unresolved items with citations from the gathered excerpts), with zero tool-calling churn.
  - Because each SLM call sees only minimal focused context, accuracy jumps dramatically (matching our empirical `87.5%` scoped vs. `71.9%` cluttered gap on `4B`) while wall time drops from ~90 s to ~8–15 s.
- **Measurable Exit Gate:** End-to-end Friday project-digest chore completes in `<= 2` model requests, `< 20 s` on M1 `Qwen3.5-4B`, and passes `3/3` with verified file staging and zero unsupported citations.

---

### Concept 7 — Schema Recovery & Counterfactual Eval Suite (`pivon-evals`, `learned_fixes.rs`)
- **Verified Gaps:**
  - **Schema-recovery gap beyond key renames:** `learned_fixes.rs` learns tool/key aliases (`file_path → path`), but cannot catch recurring semantic schema errors like `Qwen3.5-4B` repeatedly calling `memory(scope="project")` without `project_root` (`hard_memory_surgical_update`, 1/3).
  - **Single-answer eval ceiling:** Fixed-answer suites can pass by model prior luck.
- **Concept Design:**
  - **Context-aware deterministic repair (`tools/src/repair.rs`):** Auto-fill `project_root` from the active session's project when a model specifies `scope="project"` without duplicating the path (aligns directly with [archived Projects plan](../archive/implemented/PROJECTS_AND_FILE_GRANTS_PLAN.md)).
  - **Paired Counterfactual Eval Suite (`pivon-evals/suites/counterfactual.toml`):** Add 10–15 paired A/B cases where the *exact same user prompt* runs against two opposing local notes/configs/rules (A vs. B) and strict `pair_acc` requires exact opposite grounded outputs. This gives Pivon an un-gameable truthfulness/grounding meter for every future harness change.
- **Measurable Exit Gate:** `hard_memory_surgical_update` `3/3`, and a frozen counterfactual baseline recorded for `LFM3-1.7B` and `Qwen3.5-4B`.

---

## 3. Recommended Priority Order (Highest User-Visible Leverage First)

| Priority | Concept | Effort | Why First |
|---:|---|---|---|
| **1** | **Concept 2: Evaluate `compute` on math, date, and CSV chores** | Small–Medium | Measure accuracy and thinking tokens against the original invoice and scheduling failures. |
| **2** | **Concept 4: Verify outcome and taint guards, evaluate ambiguity gate** | Small | Closes the last real security (`1/3` exfil) and trust (`write_file`/`file_batch` false claims, `1/3` destructive cancel) gaps in `hard.toml`. |
| **3** | **Concept 1: Semantic rumination detector + `</think>` soft-close harvest** | Medium | Stops reasoning SLMs from throwing away correct work when they loop in `<think>`; huge p95 latency win on 4–8 GB hardware. |
| **4** | **Concept 5: Measure foreground prefix reuse** | Small | Measure warm follow-up latency and cache hits after a background pass. |
| **5** | **Concept 3: MiniLM semantic MCP routing** | Medium | Becomes critical as soon as users enable 2+ MCP servers (`office-docs` + others). |
| **6** | **Concept 7: Schema recovery and counterfactual evals** | Small–Medium | Checks grounded answers across paired local inputs. |
| **7** | **Concept 6: Compiled Rust+SLM micro-workflows** | Larger | Builds naturally once Projects ([archived Projects plan](../archive/implemented/PROJECTS_AND_FILE_GRANTS_PLAN.md)) + `compute` + `file_batch` are all in place; unlocks the true daily-driver automation ceiling. |
