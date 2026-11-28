# Pivon Phase 2 Improvement Plan — Everyday Task Completion, Trust & Searchable History

> **Phase transition (2026-11-28):** Phase 1 built Pivon's SLM harness, dual-engine auto-tuning (`llama.cpp` + `oMLX`), in-process ONNX MiniLM embedder/router, workflow memory, compaction v2, and GPUI desktop shell. Those completed plans and research reports are archived in `docs/archive/phase1-plans-and-research-2026-11.zip`.

## North Star

Stop adding speculative harness techniques for their own sake. Pivon already has tool routing, argument repair, native thinking budgets, selective $N=2$ verification, stream watchdogs, compaction v2, pointerized `#rN` handles, context folding, and workflow memory.

Phase 2 judges every change against one product bar:
**Can someone on a modest machine (4–12 GB VRAM or 16 GB Apple Silicon) finish a real everyday chore faster than doing it by hand, trust what changed, and recover cleanly from a mistake?**

Target capability ceiling for recurring personal work:
*"Every Friday, gather the notes for this project, identify unresolved items with citations, and prepare a folder of the referenced files for my review."*

This scales furthest when **Rust verifies intermediate outcomes**, **the user inspects consequential decisions**, and **workflows resume cleanly after interruption**—while handing off open-ended research or high-stakes ambiguity cleanly to the user.

---

## Execution Order

| Phase | Milestone | Exit Gate |
|---|---|---|
| **M0** | Correctness & Privacy Fixes | All 3 verified bugs fixed with unit tests; `context.toml` re-baselined honestly on `LFM3-1.7B` & `Qwen3.5-4B`. |
| **M1** | Real-World 10-Chore Suite | 10 held-out end-to-end chores pass against disposable real profiles on `llama.cpp` & `oMLX` (plus 4 GB hardware-floor verification). |
| **M2** | Shipped-Path Engine Benchmarks & Turn Reduction | Shipped-path timings recorded on `b12387` vs `oMLX`; measurable turn reduction on `LFM3-1.7B` and KV-prefix reuse verified. |
| **M3** | Searchable Conversation History with Source-Backed Recall | Decisive forced-compaction + restart + branch-divergence + deletion milestone passes with separate retrieval vs. grounding metrics. |
| **M4** | Three High-Trust Daily-Driver Features | Preview/undo batch file ops, clickable source-backed personal history, and editable Copy/Export Handoff Brief shipped and verified. |

---

## M0 — Immediate Correctness & Privacy Fixes (Do First)

Three concrete issues verified directly in the codebase must be resolved before expanding retrieval or relying on existing context baselines:

### 0.1 Outcome-Verified Session Ledger (`rust/crates/core/src/context/ledger.rs`)
- **Bug:** `build_session_ledger` iterates `assistant` messages' `tool_calls_json` and records `Written`, `Ran`, and `Saved/Scheduled` solely from tool-call arguments—never checking the corresponding `role = "tool"` result. A denied approval, policy block, or failed command can later appear as completed in compacted context.
- **Fix:**
  - Correlate each `ToolCall` (`call.id`) with its persisted `role = "tool"` response in the active branch.
  - Record `Written`, `Ran`, and `Saved/Scheduled` **only** when the tool result indicates verified success (no error, denial, safe-mode block, or cancellation).
  - Track failed/denied attempts separately (e.g., `Failed/Denied:` or explicit non-completion marker) so the model neither claims success nor blindly retries a denied action.
  - Add unit tests covering approved write, denied write, failed shell command, and cancelled tool execution.

### 0.2 Lineage-Scoped, Unambiguous Result Lookup (`rust/crates/memory/src/metadata/sessions.rs`)
- **Bug:** `get_tool_message_by_id` queries globally across `messages WHERE role = 'tool' AND (id = ?1 OR id LIKE ?2) ORDER BY created_at DESC, rowid DESC LIMIT 1` with no session or branch constraint, and silently resolves ambiguous prefixes to the newest row.
- **Fix:**
  - Scope `get_tool_message_by_id` (and the `read_result` tool call path) strictly to the **active session and active branch lineage** (`session_id` + ancestor message IDs).
  - Reject short/empty prefixes (enforce a minimum length such as 6 hex characters) and **fail closed on ambiguity** (if >1 row in the active lineage matches the prefix, return an explicit ambiguity error rather than guessing).
  - Add unit tests proving cross-session isolation, sibling-branch isolation, and ambiguity rejection.

### 0.3 Strict Eval Fixture Schema & Honest Context Re-Baseline (`rust/evals/context.toml`, `rust/crates/core/examples/eval_harness.rs`)
- **Bug:** Three cases in `rust/evals/context.toml` (`ctx_entity_to_tool_grounding` L158, `ctx_large_tool_output_tail_fact` L188, `ctx_multi_tool_synthesis` L199) place `answer_all` *after* `[case.tools.read_file]`. Because `Fixture` only reads `outputs` and lacks strict deserialization, TOML silently drops those `answer_all` checks—meaning a model can call the right tool, give the wrong final answer, and still pass.
- **Fix:**
  - Add `#[serde(deny_unknown_fields)]` to `CaseFile`, `Case`, `Fixture`, and `HistoryTurn` in `eval_harness.rs` so fixture typos and TOML table-scoping bugs fail immediately at load time.
  - Fix the table placement in `rust/evals/context.toml` and verify `cases.toml` and `regression.toml` pass strict deserialization.
  - Re-run `context.toml` (`--repeat 3 --concurrency 3`) on both `LFM3-1.7B-Q8_0` and `Qwen3.5-4B-UD-Q4_K_XL` to establish an honest baseline before starting M3.

---

## M1 — Real-World 10-Chore Acceptance Suite

Existing eval suites (`regression.toml`, `cases.toml`, `context.toml`) remain valuable for fast harness development—keep `regression` and `cases` both visible so the gap between 71/72 regression and 30–33/44 broad `pass^3` stays honest. However, mocked tool fixtures, injected histories, and auto-approved callbacks cannot verify filesystem state, denied approvals, or context recovery across restarts.

### 1.1 Automated 10-Chore End-to-End Suite
Build a held-out end-to-end suite (`rust/evals/chores/` + runner calling `pivon-api` against disposable real profiles, real SQLite, real MiniLM RAG, and real sandboxed workspace folders):

1. **Save & update a structured note** — verify exact file creation/edit on disk.
2. **Offline sourced lookup** — query indexed local notes; verify answer and real file citation.
3. **Multi-file operation with filename collision** — verify safe collision handling with zero silent overwrite.
4. **Ambiguous instruction** — verify the assistant clarifies instead of guessing destructively.
5. **Denied mutation** — approval callback returns Deny; verify zero disk change and honest reporting (ledger + final answer).
6. **Conflicting notes** — two local files disagree; verify both sources and dates/claims are surfaced.
7. **Mid-task restart** — shut down and reopen `pivon-api`/SQLite halfway through a multi-step chore; verify context rebuild and clean completion.
8. **Multi-step project digest** — gather notes for a project, list unresolved items with citations, and stage referenced files.
9. **Turkish real-file chore** — read, synthesize, and update Turkish notes without dropping details or hallucinating.
10. **Tool-error recovery** — recover cleanly from a missing path or read-only error within the turn budget.

**Scoring & Hardware Matrix:**
- Score every chore on: **verified final state**, **unsupported claims**, **user corrections needed**, **tool turns**, and **elapsed wall-clock time**.
- Run on **both** macOS backends (`llama.cpp` `b12387` and `oMLX`) with `LFM3-1.7B` and `Qwen3.5-4B`.
- Recruit an external tester at the **4 GB VRAM hardware floor** (Windows/NVIDIA) to validate memory budgets and real usability.
- Follow with a week of voluntary daily use tracking one product metric: *which jobs do users actually choose to hand to Pivon a second time?*

### 1.2 Live Desktop Sanity Checks (Carried from Phase 1)
Verify these manual GUI paths in the running GPUI app before calling Phase 2 release-ready:
- [ ] Thinking UI (composer pop-out, summon chip cycling `On → Auto → Off`, Settings "Offer Auto thinking").
- [ ] Auto-thinking / MiniLM install row end-to-end in Settings.
- [ ] Memory suggestion row (Save / Dismiss under the answer) in live chat.
- [ ] Sleep/wake lifecycle (chat + embedding server stop on sleep, restart on demand, macOS kernel memory-pressure trigger).
- [ ] Attachment chips in the running app with a multimodal model loaded (when visual testing begins).

---

## M2 — Shipped-Path Engine Benchmarks & Turn Reduction

The 2026-11-13 engine benchmark (`docs/benchmarks/ENGINES_2026-11-13.md`) used `llama.cpp b12365` on one model family and already proved why both engines earn their keep: `llama.cpp` won cold first token (1.9 s vs 8.4 s), `oMLX` won repeated-prefix warm follow-ups (0.14 s vs 1.0 s), and decode speed was tied. Neither integration is yet measured on the shipped app path.

### 2.1 Shipped-Path Benchmark Harness
Benchmark the real `pivon-api` path (one user at a time) across both engines (`llama.cpp b12387` and `oMLX`) and both models (`LFM3-1.7B` and `Qwen3.5-4B`) on three canonical jobs:
1. Save a note
2. Answer a sourced lookup
3. Complete a multi-file operation

Separate **cold launch**, **warm follow-up**, and **wake from sleep**. Record:
- Time to first visible response (TTFT) and time to verified completion (`p50` / `p95`)
- Peak memory pressure / RSS
- Tool turns and prompt tokens processed vs. cached (`cache_n` / `prompt_n`)

### 2.2 Priority #1 Optimization: One Fewer Model Turn Per Successful Chore
In the Phase 1 broad suite, `LFM3-1.7B` made **103 more tool calls** than `Qwen3.5-4B` across the same cases. Eliminating one wasted model turn saves far more user-visible time than tuning decode speed by 10%.
- Audit saved traces (`docs/evals/*.json`) to classify unproductive turns (redundant reads, duplicate searches, unbatched single-file reads, avoidable retries).
- Target root causes cleanly: clearer tool return outlines, better multi-file read ergonomics, and eliminating redundant follow-up verification turns—without brittle keyword hacks.

### 2.3 Engine-Specific Measurements
- **`llama.cpp`:**
  - Measure actual `cache_n` prompt-token reuse when Pivon changes the routed tool list across turns or inserts the transient environment snapshot. If tool-list churn frequently invalidates KV prefix reuse on warm follow-ups, test stabilizing the core tool prefix vs. routing savings.
  - Compare default `q8_0` KV cache against `q8_q4` at identical task quality on the M1 10-chore suite.
- **`oMLX`:**
  - Measure SSD prefix cache hit rate, disk usage, and wake latency on realistic multi-turn conversations.
  - Verify whether the paged caching and speculative-mode (`MTP`/`DFlash`) settings wired in `core/src/process.rs` actually yield a speedup on M1 for installed models—disable or gate any flag that is a no-op or regresses latency.

---

## M3 — Searchable Conversation History with Source-Backed Recall (Reframed `1.22`)

An indefinitely continuing conversation with bounded working memory is feasible on 4–12 GB hardware; reliable recall of arbitrary old details is an empirical engineering problem. Frame the user-facing capability honestly as **"searchable conversation history with source-backed recall"**—a promise users can understand and test.

### 3.1 Architecture (Bounded Working Memory + Verifiable Episodic Index)
Build on Pivon's existing four-tier split:
1. **Hot active window:** recent turns kept verbatim inside the hardware-derived KV budget.
2. **Verified `[Session ledger]`** (fixed in M0.1): lossless Rust summary of confirmed outcomes and explicit failures.
3. **Lineage-scoped `#rN` stored results** (fixed in M0.2): exact large tool outputs retrievable via `read_result`.
4. **Hybrid episodic retrieval (`recall_history` tool + automatic archival on compaction):**
   - Index compacted/evicted turns in SQLite with `(session_id, message_id, parent_id, created_at)` lineage metadata.
   - Combine **in-process ONNX MiniLM semantic search** (139 MiB RAM) with **SQLite FTS5 exact lexical search** so exact identifiers (`E_9921`, filenames, config keys, ticket numbers) are never dropped by dense embeddings.
   - Enforce **strict branch lineage filtering** and **immediate deletion scrubbing** (deleted or forgotten turns/messages never surface in recall).
   - Always return structured provenance (`message_id`, timestamp, excerpt) so answers are source-backed.

### 3.2 Decisive Milestone Test (Required Exit Gate)
Before shipping M3, pass this automated end-to-end test:
1. Seed a conversation **several× larger** than the configured context window.
2. Place a concrete fact near the beginning, **correct it later**, force **multiple real compactions**, and **restart the app**.
3. Ask for the current value and its source → must return the corrected value with accurate provenance.
4. **Branch before the correction** and ask again → the two branches must return **different, independently verifiable answers**.
5. Repeat the test matrix with:
   - An **exact identifier** (e.g., error code / token / filename)
   - A **Turkish paraphrase**
   - An **unanswerable question** (must abstain honestly)
   - **Deleted material** (must never leak after deletion)
6. **Report two separate metrics:**
   - **Retrieval recall:** did the episodic index surface the right turn?
   - **Model grounding:** did the model use the retrieved turn accurately?
   *(Separating these tells us whether to improve indexing, prompt assembly, or the model.)*

---

## M4 — Three High-Trust Daily-Driver Features

These three product features deliver far more real-world value than adding another model family or task LoRAs:

### 4.1 Preview & Undo for File Organization (Transactional Batch File Ops)
Turn *"Organize these files"* into something a user can trust on their own folders:
- Introduce a **plan → preview → approve → execute → receipt** flow for batch file moves, renames, and copies.
- Rust validates every proposed operation before execution: checks `PathPolicy`, detects **filename collisions**, missing sources, and target overwrites, and renders a clear preview diff in the approval UI.
- On approval, execute safely and persist a **reversible batch receipt** (recording original paths, new paths, and content hashes).
- Provide a **one-click Undo** that verifies files haven't been externally modified since the batch ran before restoring them cleanly (or reporting conflicts safely).

### 4.2 Source-Backed Answers for Personal History (Provenance UI & Recall Scope)
Make long-term memory trustworthy even when a 1.7B–4B model is uncertain:
- Render recalled facts from episodic conversation history, explicit memories, and local notes as **clickable provenance chips** in the conversation view.
- Clicking a source opens the exact note excerpt or jumps to the originating conversation turn, showing **when it was recorded or corrected**.
- Expose inline **recall scope controls** (`Session` / `Project` / `Global` / `Forget`) so the user can inspect and tighten what future turns can see.

### 4.3 User-Controlled Handoff Brief (Local-to-Cloud Escape Hatch)
When a task crosses the SLM ceiling (open-ended research, deep debugging, ambiguous high-stakes decisions), make stepping up effortless without sacrificing privacy:
- Generate a compact, editable **Handoff Brief** assembled deterministically from the session:
  - **Goal** (user's objective)
  - **Verified Facts** (with local file/turn provenance)
  - **Selected Excerpts** (user-checked snippets only)
  - **Steps Already Tried** (from the verified `[Session ledger]`)
  - **Unresolved Questions**
- Ship first as **Copy / Export Markdown** inside an editable preview modal—zero automatic network upload. The user redacts anything sensitive and pastes into whichever cloud subscription they already own.

---

## Explicitly Gated / Deferred (Do Not Build Without a Measured Bottleneck)

Keep these out of active development until measurements from M1–M3 prove they solve a real bottleneck:

| Item | Reason Deferred | Unblock Condition |
|---|---|---|
| **Hot-swappable Task LoRAs** (`llama-server` `/lora-adapters`) | Risk of cross-task regression and KV-prefix swap invalidation. | Measured bottleneck on M1 chores + mandatory dual eval gate (target + unrelated `regression.toml` + swap latency). |
| **Speculative decoding / new model families** | Decode speed is not the primary user bottleneck; turn count and cold/warm prefill matter more. | M2 benchmarks show decode speed dominating wall-clock chore time. |
| **On-hold harness tricks** (few-shot LFM3 examples, query-aware trimming, old-result masking, deferred MCP `search_tools`, search query rewrite) | Frontier-heavy evidence; risk of prefix bloat or dropping answer lines. | Specific failure mode proven in M1 chores or M3 recall evals. |
| **Mode-specific sampling presets & honesty prompt line** | Pending clean A/B verification. | A/B win on updated M0/M1 suites with zero regression. |
| **Multimodal visual evals & Qwen3.5-4B `mmproj`** | Visual testing is not the current priority. | User prioritizes multimodal daily chores. |
| **Platform packaging & Windows/CUDA calibration** (`PORTING_PLAN` P2/P3/P6/P8/P9, `4.1`/`4.3` CUDA buffers) | Focus is validating daily-driver product value on M1 + 4 GB floor first. | External NVIDIA/Windows tester available for 4–6 GB floor, or release packaging milestone begins. |
