# Pivon Dreaming Plan — Idle-Time Memory Optimization

**Goal.** Whenever Pivon is open in the background, awake (not sleeping), and the machine is idle, run lightweight, preemptible background memory passes ("dreaming") so recall stays sharp, summaries stay bounded, and interactive chat pays **zero** consolidation latency.

Inspired by **Letta/MemGPT Sleep-Time Compute**, **Hindsight (Retain/Recall/Reflect)**, **Zep Graphiti** superseding facts, and **Mem0** `ADD`/`UPDATE`/`NOOP` reconciliation — distilled to fit Pivon's **pure-Rust + SQLite + ONNX MiniLM + ≤4B local SLM** constraints.

---

## 1. Hard Guardrails (Non-Negotiable)

1. **Never wake a sleeping engine.** Dreaming runs **only** while the engine is already loaded and idle (`!sleep_wake.is_sleeping()`), or for CPU-only MiniLM passes before sleep. It never starts `llama-server`/`oMLX` on its own.
2. **Instant foreground preemption.** The moment the user starts a turn (or `ProcessRegistry::global().is_generating()` becomes true), the active dream pass cancels via `CancellationToken` before its next step and yields the engine immediately.
3. **Respect hardware & gaming pressure.** Never start a dream cycle if `ResourceMonitor::observe_heavy_load()` reports GPU/memory pressure or if `elapsed_inactivity() < dream_idle_delay` (default **60 s**).
4. **Preserve `Forget = Deletion` & user review.**
   - Dreaming **never** auto-approves explicit memories. Proposed updates/merges enter the existing `PendingReview` queue with verbatim source provenance.
   - Every SQLite write re-checks `COALESCE(scrubbed, 0) = 0` inside its transaction so a turn forgotten mid-dream can never be resurrected.
5. **100% local & offline, `Thinking::Off`.** All LLM dream passes run locally with thinking disabled and strict token budgets.
6. **Zero bloat.** One focused module (`rust/crates/daemon/src/dreamer.rs`, ~250–350 lines) plugged into the existing `PivonDaemon` / `SleepWakeController` watchdog — no new crates, no graph DB, no fallback stacks.

---

## 2. Lifecycle & Trigger Timing

Plugs directly into `SleepWakeController::start_watchdog` ([sleep_wake.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/daemon/src/sleep_wake.rs)):

```
User stops typing (t = 0s)
  │
  ├── 0s .. 60s:   Grace window (user may send a warm follow-up immediately)
  ├── 60s .. 240s: Dream window (engine warm & idle, no heavy load, dirty watermark > 0)
  │                  └─ Run at most 1 bounded dream cycle per cooldown (e.g. 5 min)
  │                  └─ Does NOT reset user inactivity timer (so auto-sleep still fires!)
  └── 300s+:       Normal auto-sleep unloads engine + MiniLM (unchanged)
```

- **Critical detail:** Dreaming must **not** call `record_activity()`, so a background dream never prevents `inactivity_timeout` from putting the machine to sleep on schedule.
- **When auto-sleep is disabled** (user keeps Pivon warm in the background): dreaming runs at most once per cooldown (default **5 minutes**) and only when the `dream_state` watermark sees new unindexed/unconsolidated turns, so an idle daemon burns **0% CPU/GPU** once caught up.

---

## 3. The 4 Dream Passes (Ordered Cheap → Warm-LLM)

Each pass is idempotent, resumable, and strictly capped per cycle:

### Pass 1 — Episodic Vector Backfill & Verified Tool-Outcome Indexing *(CPU / MiniLM only)*
- **Problem solved:** Turns backfilled lazily after restart or schema migration lack MiniLM embeddings; verified tool actions (`write_file`, `file_batch`, `shell_exec`) aren't searchable in `recall_history`.
- **Work (max 25 rows/cycle):**
  1. Embed `episodic_turns` rows where `embedding IS NULL` (re-checking `scrubbed = 0` inside the write transaction).
  2. Index concise, deterministic summaries of `ToolOutcomeStatus::VerifiedSuccess` tool messages (e.g., `"Written file: notes/plan.md"`, `"Moved 3 files via file_batch"`) into `episodic_turns_fts` + MiniLM so `recall_history` can answer *"which file did we edit yesterday?"*.

### Pass 2 — Pending Memory Deduplication & Conflict Clustering *(CPU / MiniLM only)*
- **Problem solved:** Over weeks of daily use, background candidate extraction accumulates near-duplicate pending suggestions and conflicting facts in the same scope.
- **Work (max 20 candidates/cycle):**
  1. Compute MiniLM cosine similarity between `pending_review` memories and existing `approved` / `pending_review` memories in the same scope (`global` / `project` / `session`).
  2. Auto-collapse exact/near-duplicate pending candidates (`sim >= 0.92`, identical scope) while keeping the newest source provenance.
  3. Flag high-overlap pairs (`0.72 <= sim < 0.92`) as reconciliation candidates for Pass 3.

### Pass 3 — Superseding Fact Reconciliation (`ADD` / `UPDATE` / `NOOP`) *(Warm LLM, `Thinking::Off`)*
- **Problem solved:** When a user updates a preference or project fact (`staging port 5432` → `6432`), flat memory stores keep both active and confuse 1.7B–4B models.
- **Work (max 3 candidate pairs/cycle):**
  1. Given a newer `pending_review` memory and its nearest existing `approved` memory from Pass 2, ask the warm local model (tiny JSON schema, `Thinking::Off`, max 128 tokens) to classify:
     - `NOOP` (already captured) → dismiss redundant pending duplicate
     - `UPDATE` (supersedes older fact) → annotate pending candidate with `supersedes_memory_id` so the user's review UI shows *"Update existing memory: `5432` → `6432`?"*
     - `ADD` (distinct fact) → leave as standalone pending candidate
  2. When the user approves an `UPDATE` candidate, atomically mark the old memory superseded (or replace it with a revision entry) while preserving `Forget = Deletion` semantics.

### Pass 4 — Pre-Compaction & Bounded Executive Summary Hygiene *(Warm LLM, `Thinking::Off`)*
- **Problem solved:**
  - Compaction currently triggers *during* an interactive turn, adding latency right when the user is waiting.
  - Level-2 executive summaries currently have no hard token cap and can bloat enough to trigger `Context capacity exceeded`.
- **Work (max 1 session/cycle):**
  1. Check the active/most-recent session: if live uncompacted tokens exceed **75%** of the compaction threshold, run the existing `Summarizer` ahead of time during idle so the next interactive turn starts fast.
  2. Enforce a hard **600-token cap** on Level-2 summaries (trimming/re-distilling oversized L2 summaries while older detail remains in `episodic_turns` for `recall_history`).

---

## 4. Minimal Storage & Config Changes

- **SQLite (`memory/src/metadata/schema.rs`):**
  - `dream_state(key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at INTEGER NOT NULL)` — tracks last processed message/memory watermarks and last cycle timestamp.
  - Add nullable `supersedes_memory_id TEXT` column to `explicit_memories` (nullable, backward-compatible with v0.6 backups via `#[serde(default)]`).
- **Config (`core/src/config.rs`):**
  - `dream_enabled: bool` (default `true`)
  - `dream_idle_secs: u64` (default `60`)
  - `dream_cooldown_secs: u64` (default `300`)
- **Observability (`daemon/src/journal.rs`):**
  - `JournalEventType::DreamCycleCompleted { embedded: usize, deduped: usize, reconciled: usize, compacted: bool, duration_ms: u64 }` — content-free telemetry only.

---

## 5. Phased Implementation Roadmap

| Phase | Scope | Exit Gate |
| --- | --- | --- |
| **D1 — Idle Harness & CPU Passes** | `daemon/src/dreamer.rs`, `dream_state` table, watchdog hook, foreground preemption, **Pass 1** (episodic vector backfill + verified tool-outcome indexing) & **Pass 2** (MiniLM duplicate collapse). | Unit tests prove: never wakes sleeping engine, cancels immediately on foreground generation, never runs under heavy load, never resurrects forgotten turns, and indexes verified tool outcomes cleanly. |
| **D2 — Warm-LLM Reconciliation & Pre-Compaction** | `supersedes_memory_id` column + review-UI approval path, **Pass 3** (`ADD`/`UPDATE`/`NOOP` reconciliation with `Thinking::Off`), **Pass 4** (pre-compaction + 600-token L2 cap). | Tests prove: superseding updates preserve user review gate, `Forget = Deletion` scrubs linked revisions, L2 cap prevents `Context capacity exceeded` in long sessions, and `m3_recall_eval` stays 6/6 retrieval (and tests bounded L2 eviction cleanly). |
| **D3 — UI Polish & Eval** | Single toggle in Settings > General ("Optimize memory while idle"), review card diff display for `UPDATE` memories (`old → new`), and one live macOS smoke pass confirming auto-sleep still fires on schedule. | Full workspace `fmt` + `clippy -- -D warnings` + `cargo test --locked` + live idle → dream → sleep journal trace. |

---

## 6. Post-D1 Polish Backlog (Hold Until Live Daily-Use Observation)

Passes 1–3, the `dream_state` watermark table, the ~600-token live summary cap, and the Settings > General toggle are shipped (`48594b6`). Hold these follow-ups until live background usage shows they earn their complexity:

1. **Idle pre-compaction (Pass 4):** Trigger `ContextManager::summarize_background` when uncompacted tokens cross 75% of budget during the awake-and-idle window, eliminating interactive compaction stalls on long threads.
2. **Superseded memory diff card (`old → new`):** Add nullable `supersedes_memory_id` on `explicit_memories` so when Pass 3 identifies a conflicting update (`5432` → `6432`), the Memory review UI displays a side-by-side update prompt instead of two separate cards.
3. **Subtle island indicator / journal view:** Surface `JournalEventType::DreamCycleCompleted` counters in the runtime diagnostics view so users can see when background optimization ran without interrupting focus.
4. **Live trace check:** Confirm over a real workday that `Dreamer` runs cleanly in the 60s–300s idle window, never delays auto-sleep, and stays at 0% CPU once watermarks are caught up.
