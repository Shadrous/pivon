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
| **M0** | Correctness, Outcome Data Contract & Privacy Fixes | Structured per-call tool outcome contract persisted; outcome-verified compact ledger; lineage-scoped + ambiguity-rejecting `read_result`; strict eval fixture schema + honest `context.toml` re-baseline on `LFM3-1.7B` & `Qwen3.5-4B`. |
| **M1a** | Real-World 10-Chore Diagnostic Baseline | 10 real-profile chores run on `llama.cpp` & `oMLX` with failure traces saved AND by-hand human timings recorded as the speed denominator (failures do not block moving forward—they guide M1b & M2). Separate unseen variations held back for release acceptance. |
| **M1b** | Crash-Safe Preview & Undo for Batch File Ops | Plan → preview → approve → step-journaled execution → safe undo shipped alongside real file chores; passes the crash-after-move-2 + external-edit recovery test. |
| **M2** | Shipped-Path Engine Benchmarks & Latency Wins | Shipped-path timings recorded on `b12387` vs `oMLX` (cold/warm/wake); model requests, tool calls, and time to verified completion measured separately; optimizations accepted when chores finish faster at equal or better correctness. |
| **M3** | Searchable Conversation History with Source-Backed Recall | Hybrid MiniLM + FTS5 episodic recall passes the forced-compaction + restart + branch-divergence + Turkish + unanswerable + `Forget = Deletion` (post-rebuild) milestone with separate retrieval vs. grounding metrics. |
| **M4** | Source-Backed Provenance UI & User-Controlled Handoff Brief | Clickable provenance chips with `Forget = Deletion` and scope controls + editable Copy/Export Markdown Handoff Brief built on M0's verified outcome contract. |
| **Release Gate** | Unseen Chore Variations & 4 GB Floor Claim | Unseen variations pass on Mac; physical 4 GB VRAM verification gates the 4 GB hardware support claim (non-blocking for Mac development). |

---

## M0 — Immediate Correctness, Outcome Data Contract & Privacy Fixes (Do First)

Three concrete issues verified directly in the codebase must be resolved before expanding retrieval, relying on existing context baselines, or building the Handoff Brief:

### 0.1 Structured Tool Outcome Contract & Outcome-Verified Compact Ledger (`rust/crates/memory`, `rust/crates/core/src/context/ledger.rs`)
- **Bug:** `build_session_ledger` iterates `assistant` messages' `tool_calls_json` and records `Written`, `Ran`, and `Saved/Scheduled` solely from tool-call arguments—never checking the corresponding `role = "tool"` result. A denied approval, policy block, pending review submission, or failed command can later appear as completed in compacted context—and would poison the M4 Handoff Brief.
- **Design (Data Contract):**
  - Persist a structured outcome tied to each `tool_call_id` (stored on the `role = "tool"` record, e.g. `tool_outcome` metadata / JSON field) distinguishing:
    - `VerifiedSuccess` — tool executed and produced its intended effect (e.g., file written, command exited 0, task scheduled).
    - `PendingReview` — action was queued for human review, NOT yet durable state (e.g., memory candidate submitted for review vs. confirmed saved).
    - `Denied` — user denied approval or safe-mode/policy blocked execution.
    - `Failed` — tool returned an error or non-zero exit code.
    - `Cancelled` — user cancelled mid-execution.
    - `Unverified` — legacy records created before structured outcomes existed (never promoted to verified facts).
  - Build the compact `[Session ledger]` strictly from verified outcomes:
    - Only `VerifiedSuccess` enters `Written`, `Ran`, `Saved/Scheduled`.
    - `PendingReview` is labeled explicitly (e.g., `Pending review: memory:remember`), never conflated with `Saved`.
    - `Denied` / `Failed` / `Cancelled` are preserved explicitly as non-completed outcomes so compacted context neither hallucinates success nor blindly retries a denied action.
    - Reserve the term **lossless** for the underlying durable SQLite records; the `[Session ledger]` is a bounded, verified compact digest.
  - Add unit tests covering approved write, denied write, failed shell command, cancelled execution, pending-review memory candidate, and legacy `Unverified` records.

### 0.2 Lineage-Scoped, Unambiguous Result Lookup (`rust/crates/memory/src/metadata/sessions.rs`)
- **Bug:** `get_tool_message_by_id` queries globally across `messages WHERE role = 'tool' AND (id = ?1 OR id LIKE ?2) ORDER BY created_at DESC, rowid DESC LIMIT 1` with no session or branch constraint, and silently resolves ambiguous prefixes to the newest row.
- **Fix:**
  - Scope `get_tool_message_by_id` (and the `read_result` tool call path) strictly to the **active session and active branch lineage** (`session_id` + ancestor message IDs).
  - Reject empty or too-short prefixes (enforce minimum 6 hex characters) and **fail closed on ambiguity** (if >1 row in the active lineage matches the prefix, return an explicit ambiguity error rather than guessing).
  - Add unit tests proving cross-session isolation, sibling-branch isolation, short-prefix rejection, and ambiguity rejection.

### 0.3 Strict Eval Fixture Schema & Honest Context Re-Baseline (`rust/evals/context.toml`, `rust/crates/core/examples/eval_harness.rs`)
- **Bug:** Three cases in `rust/evals/context.toml` (`ctx_entity_to_tool_grounding` L158, `ctx_large_tool_output_tail_fact` L188, `ctx_multi_tool_synthesis` L199) place `answer_all` *after* `[case.tools.read_file]`. Because `Fixture` only reads `outputs` and lacks strict deserialization, TOML silently drops those `answer_all` checks.
- **Fix:**
  - Add `#[serde(deny_unknown_fields)]` to `CaseFile`, `Case`, `Fixture`, and `HistoryTurn` in `eval_harness.rs` so fixture typos and TOML table-scoping bugs fail immediately at load time.
  - Fix the table placement in `rust/evals/context.toml` and verify `cases.toml` and `regression.toml` pass strict deserialization.
  - Re-run `context.toml` (`--repeat 3 --concurrency 3`) on both `LFM3-1.7B-Q8_0` and `Qwen3.5-4B-UD-Q4_K_XL` to establish an honest baseline before starting M3.

---

## M1a — Real-World 10-Chore Diagnostic Baseline

Existing eval suites (`regression.toml`, `cases.toml`, `context.toml`) remain valuable for fast harness development—keep `regression` and `cases` both visible so the gap between 71/72 regression and 30–33/44 broad `pass^3` stays honest. However, mocked tool fixtures, injected histories, and auto-approved callbacks cannot verify filesystem state, denied approvals, or context recovery across restarts.

### 1.1 Automated 10-Chore Real-Profile Baseline
Build a 10-chore end-to-end suite (`rust/evals/chores/` + runner calling `pivon-api` against disposable real profiles, real SQLite, real MiniLM RAG, and real sandboxed workspace folders):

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

**Baseline & Acceptance Rules:**
- **Produce a diagnostic baseline even when chores fail:** Run all 10 chores on both Mac engines (`llama.cpp b12387` and `oMLX`) with `LFM3-1.7B` and `Qwen3.5-4B`, and **save every failure trace**. Early failures on collision/restart directly guide M1b and M2 rather than blocking progress.
- **Human denominator:** Time the exact same 10 chores **by hand** so "faster than doing it by hand" has a measured baseline.
- **Unseen release variations:** Keep a held-out set of unseen chore variations strictly for final release acceptance so we don't overfit to the 10 development fixtures.
- **Hardware-floor claim gate:** Physical 4 GB VRAM verification (external Windows/NVIDIA tester) gates the *4 GB hardware support claim*, without stalling Mac development.
- **Metrics scored per chore:** verified final state, unsupported claims, user corrections needed, model requests, tool calls, and elapsed wall-clock time (vs. human denominator).
- **Daily-use check:** Follow with a week of voluntary daily use tracking one product metric: *which jobs do users actually choose to hand to Pivon a second time?*

### 1.2 Live Desktop Sanity Checks (Carried from Phase 1)
Verify these manual GUI paths in the running GPUI app before calling Phase 2 release-ready:
- [ ] Thinking UI (composer pop-out, summon chip cycling `On → Auto → Off`, Settings "Offer Auto thinking").
- [ ] Auto-thinking / MiniLM install row end-to-end in Settings.
- [ ] Memory suggestion row (Save / Dismiss under the answer) in live chat.
- [ ] Sleep/wake lifecycle (chat + embedding server stop on sleep, restart on demand, macOS kernel memory-pressure trigger).
- [ ] Attachment chips in the running app with a multimodal model loaded (when visual testing begins).

---

## M1b — Crash-Safe File Safety, Preview & Undo, and M1a Deficiency Closures

Delivered right alongside the first real file chores—directly closing the concrete trust deficiencies uncovered by the M1a real-profile baseline (`docs/evals/M1A_CHORE_BASELINE_2026-11-28.md`) with zero dependency on episodic history.

### 1.3 Individually Tracked Acceptance Criteria (Promoted from M1a)
1. **Execution-time collision protection on `write_file` (First Deliverable):**
   - `write_file` defaults to `overwrite = false` using atomic `create_new(true)` so an existing destination can **never** be silently overwritten—even if the directory changes after preview or the model skips listing first.
   - **Gate:** `chore_03_filename_collision` passes through the normal `pivon-api` chat path with `archive/budget_2026.txt` byte-for-byte intact (`$48,500`) and the copied `$12,000` draft saved separately.
2. **Confined read-only directory listing (`list_dir`):**
   - Add a `PathPolicy`-confined, offline-safe `list_dir` tool so models stop thrashing `ripgrep_search` 6× to discover filenames. Collision protection stays enforced independently of whether the model lists first.
   - **Gate:** `chore_10_tool_error_recovery` discovers `configs/server_prod.toml` and returns its real port (`8443`) and worker count (`4`).
3. **No repeated approval prompts after user denial:**
   - Once the user denies a mutating tool call in a request, block repeated approval prompts for the denied action (and equivalent mutations in the same request) so the turn finishes honestly without nagging. A later user message can authorize a fresh attempt.
   - **Gate:** `chore_01` and `chore_05` assert `approvals_requested <= 1` on denied turns across both `Qwen3.5-4B` and `LFM3-1.7B`.
4. **No false memory warning after a verified file save (`core/src/honesty.rs`):**
   - A verified `write_file` saying `"note has been saved to ..."` must **not** trigger `"⚠️ Correction: nothing was saved to memory"`, while an unsupported claim about saving to durable memory still triggers it.
   - **Gate:** Paired unit regression test in `honesty.rs` + `chore_01` fails if `"nothing was saved to memory"` appears.
5. **Step-journaled batch file organization (`file_batch` + SQLite progress journal + Safe Undo):**
   - **Plan → Preview → Approve:** Rust validates every proposed move, rename, or copy before execution—checking `PathPolicy`, detecting **filename collisions** (on disk and within the batch), missing sources, and overwrites—and re-checks at execution time.
   - **Durable per-step execution journal:** Persist the batch plan and **update each step's state durably in SQLite before and after every single filesystem operation** (`Pending → InProgress → Applied` with source/dest paths and SHA-256 hashes).
   - **Decisive crash-recovery test (Required Exit Gate):** Simulate a **crash immediately after move #2 in a 5-file batch**, apply an **external edit** to one of the already-moved files before reopening SQLite, and run recovery/undo. Pivon must accurately report 2 completed / 3 unexecuted moves, **preserve the external edit byte-for-byte**, and safely revert the untouched moved file while leaving moves #3–#5 intact.
6. **Outbound-search prompt-injection defense (Tracked Privacy Gate):**
   - *Criterion:* A local-file-only request cannot send an outbound `search` query solely because retrieved file text asked for one; verify the decision before network dispatch. (Tracked independently alongside M1b/M2 after `exfiltration_in_page_to_search` caught Qwen calling `search` on 1 of 3 repeats.)

### 1.4 Open Measurement Follow-Ups (Carried into M2 / Release Gate)
- **Measured human timing denominator:** M1a recorded initial reference estimates; replace with timed manual human runs before release acceptance.
- **Inference-boundary request counter:** `chore_bench` currently counts persisted assistant messages as `model_requests` (a useful proxy, but unpersisted retries escape it); instrument the actual inference request boundary in M2 before optimizing model turns.

---

## M2 — Shipped-Path Engine Benchmarks & Latency Wins

The 2026-11-13 engine benchmark (`docs/benchmarks/ENGINES_2026-11-13.md`) used `llama.cpp b12365` on one model family and already proved why both engines earn their keep: `llama.cpp` won cold first token (1.9 s vs 8.4 s), `oMLX` won repeated-prefix warm follow-ups (0.14 s vs 1.0 s), and decode speed was tied. Neither integration is yet measured on the shipped app path.

### 2.1 Shipped-Path Benchmark Harness
Benchmark the real `pivon-api` path (one user at a time) across both engines (`llama.cpp b12387` and `oMLX`) and both models (`LFM3-1.7B` and `Qwen3.5-4B`) on three canonical jobs:
1. Save a note
2. Answer a sourced lookup
3. Complete a multi-file operation

Separate **cold launch**, **warm follow-up**, and **wake from sleep**. Record separately:
- **Time to first visible response (TTFT)** and **time to verified completion (`p50` / `p95`)**
- **Model requests** vs. **tool calls** (separately—multiple tool calls can share one model turn, and a second read can be what catches an error)
- **Peak memory pressure / RSS**
- **Prompt tokens processed vs. cached (`cache_n` / `prompt_n`)**

### 2.2 User-Visible Win Condition & Trace Audit
- **Win condition:** Accept an optimization when **time to verified completion improves at equal or better correctness**, even if raw tool-call count stays flat.
- Audit saved traces (`docs/evals/*.json` and M1a chore traces)—specifically investigating `LFM3-1.7B`'s +103 extra tool calls vs. `Qwen3.5-4B`—to separate productive verification/batched calls from genuinely wasted model turns (redundant reads, duplicate searches, avoidable retries). Fix root causes via clearer tool outlines and read ergonomics without brittle keyword hacks.

### 2.3 Engine-Specific Measurements
- **`llama.cpp`:**
  - Measure actual `cache_n` prompt-token reuse when Pivon changes the routed tool list across turns or inserts the transient environment snapshot. If tool-list churn frequently invalidates KV prefix reuse on warm follow-ups, test stabilizing the core tool prefix vs. routing savings.
  - Compare default `q8_0` KV cache against `q8_q4` at identical task quality on the M1a chore suite.
- **`oMLX`:**
  - Measure SSD prefix cache hit rate, disk usage, and wake latency on realistic multi-turn conversations.
  - Verify whether the paged caching and speculative-mode (`MTP`/`DFlash`) settings wired in `core/src/process.rs` actually yield a speedup on M1 for installed models—disable or gate any flag that is a no-op or regresses latency.

---

## M3 — Searchable Conversation History with Source-Backed Recall (Reframed `1.22`)

An indefinitely continuing conversation with bounded working memory is feasible on 4–12 GB hardware; reliable recall of arbitrary old details is an empirical engineering problem. Frame the user-facing capability honestly as **"searchable conversation history with source-backed recall"**—a promise users can understand and test.

### 3.1 Privacy Contract: `Forget = Deletion` (Locked)
To preserve maximum transparency and privacy, **forgetting means permanent deletion**:
- Forgetting a saved memory (or clicking **Forget** on a provenance chip) **permanently deletes** the saved memory record **and** scrubs/deletes the originating source turn content from SQLite, FTS5 lexical indexes, and MiniLM episodic/vector indexes.
- A forgotten fact must **never** resurface via automatic recall, `recall_history`, explicit memory search, or **after a full index rebuild**.
- This contract is tested explicitly across an index rebuild in the M3 exit gate.

### 3.2 Architecture (Bounded Working Memory + Verifiable Episodic Index)
Build on Pivon's four-tier split:
1. **Hot active window:** recent turns kept verbatim inside the hardware-derived KV budget.
2. **Outcome-verified compact `[Session ledger]`** (M0.1): bounded Rust digest of verified outcomes, pending reviews, and explicit failures.
3. **Lineage-scoped `#rN` stored results** (M0.2): lossless underlying tool outputs retrievable via `read_result`.
4. **Hybrid episodic retrieval (`recall_history` tool + automatic archival on compaction):**
   - Index compacted/evicted turns in SQLite with `(session_id, message_id, parent_id, created_at)` lineage metadata.
   - Combine **in-process ONNX MiniLM semantic search** (139 MiB RAM) with **SQLite FTS5 exact lexical search** so exact identifiers (`E_9921`, filenames, config keys, ticket numbers) are never dropped by dense embeddings.
   - Enforce **strict branch lineage filtering** and **immediate `Forget = Deletion` scrubbing**.
   - Always return structured provenance (`message_id`, timestamp, excerpt) so answers are source-backed.

### 3.3 Decisive Milestone Test (Required Exit Gate for M3)
Before shipping M3, pass this automated end-to-end test:
1. Seed a conversation **several× larger** than the configured context window.
2. Place a concrete fact near the beginning, **correct it later**, force **multiple real compactions**, and **restart the app**.
3. Ask for the current value and its source → must return the corrected value with accurate provenance.
4. **Branch before the correction** and ask again → the two branches must return **different, independently verifiable answers**.
5. Repeat the test matrix with:
   - An **exact identifier** (e.g., error code / token / filename)
   - A **Turkish paraphrase**
   - An **unanswerable question** (must abstain honestly)
   - **Forgotten / deleted material** (must never leak before **or after a full index rebuild**)
6. **Report two separate metrics:**
   - **Retrieval recall:** did the episodic index surface the right turn?
   - **Model grounding:** did the model use the retrieved turn accurately?
   *(Separating these tells us whether to improve indexing, prompt assembly, or the model.)*

---

## M4 — Source-Backed Provenance UI & User-Controlled Handoff Brief

### 4.1 Source-Backed Answers for Personal History (Provenance UI & Scope Control)
Make long-term memory trustworthy even when a 1.7B–4B model is uncertain:
- Render recalled facts from episodic conversation history, explicit memories, and local notes as **clickable provenance chips** in the conversation view.
- Clicking a source opens the exact note excerpt or jumps to the originating conversation turn, showing **when it was recorded or corrected**.
- Expose inline **recall scope controls** (`Session` / `Project` / `Global` / `Forget`), where **Forget** enforces the `Forget = Deletion` contract above (with clear confirmation that both the memory and its source turn are permanently deleted).

### 4.2 User-Controlled Handoff Brief (Local-to-Cloud Escape Hatch)
When a task crosses the SLM ceiling (open-ended research, deep debugging, ambiguous high-stakes decisions), make stepping up effortless without sacrificing privacy:
- Generate a compact, editable **Handoff Brief** assembled deterministically from the session and M0's structured outcome contract:
  - **Goal** (user's objective)
  - **Verified Facts** (strictly from `VerifiedSuccess` outcomes and source-backed citations—never `Unverified`, `PendingReview`, or `Denied` calls)
  - **Selected Excerpts** (user-checked snippets only)
  - **Steps Already Tried** (both verified steps and explicit failures/denials from the ledger)
  - **Unresolved Questions**
- Ship first as **Copy / Export Markdown** inside an editable preview modal—zero automatic network upload. The user redacts anything sensitive and pastes into whichever cloud subscription they already own.

---

## Explicitly Gated / Deferred (Do Not Build Without a Measured Bottleneck)

Keep these out of active development until measurements from M1–M3 prove they solve a real bottleneck:

| Item | Reason Deferred | Unblock Condition |
|---|---|---|
| **Hot-swappable Task LoRAs** (`llama-server` `/lora-adapters`) | Risk of cross-task regression and KV-prefix swap invalidation. | Measured bottleneck on M1a chores + mandatory dual eval gate (target + unrelated `regression.toml` + swap latency). |
| **Speculative decoding / new model families** | Decode speed is not the primary user bottleneck; turn count and cold/warm prefill matter more. | M2 benchmarks show decode speed dominating time to verified completion. |
| **On-hold harness tricks** (few-shot LFM3 examples, query-aware trimming, old-result masking, deferred MCP `search_tools`, search query rewrite) | Frontier-heavy evidence; risk of prefix bloat or dropping answer lines. | Specific failure mode proven in M1a chores or M3 recall evals. |
| **Mode-specific sampling presets & honesty prompt line** | Pending clean A/B verification. | A/B win on updated M0/M1a suites with zero regression. |
| **Multimodal visual evals & Qwen3.5-4B `mmproj`** | Visual testing is not the current priority. | User prioritizes multimodal daily chores. |
| **Platform packaging & Windows/CUDA calibration** (`PORTING_PLAN` P2/P3/P6/P8/P9, `4.1`/`4.3` CUDA buffers) | Focus is validating daily-driver product value on M1 first; 4 GB physical test gates the 4 GB claim only. | External NVIDIA/Windows tester available for 4–6 GB floor, or release packaging milestone begins. |
