# Pivon Codebase Simplification Plan

**Goal.** Make Pivon readable, single-path, and maintainable again without weakening its core product or safety contracts.

**Current baseline (2026-12-03):** **209 `.rs` files · 110,877 lines** (75,894 production · 29,949 tests · 5,034 examples).
**Target reduction:** **~10,000–16,000+ net lines removed** and **~20–30 fewer files**, cutting out parallel fallback stacks first so we never waste time refactoring code we are deleting.

## Guiding Principles

1. **One implementation per capability — no fallback stacks.**
   - **Embeddings & Auto-thinking:** In-process ONNX MiniLM (`paraphrase-multilingual-MiniLM-L12-v2`) only. When MiniLM is not yet downloaded, RAG is unavailable (never pseudo-vectors) and Auto-thinking falls back cleanly to `Thinking::On`.
   - **Web Search:** One-click Download + auto-configured managed SearXNG (or a user-supplied SearXNG URL) + `web_search` + `page_reader`. No DuckDuckGo/Wikipedia fallbacks, and no separate deep-search (`search_graph`) engine.
   - **Interactive Chat:** One turn pipeline in `pivon-api` shared by GPUI and CLI.
   - **Backups:** Current v0.6 format only; no legacy v0.5 migration layer.
2. **Delete before refactoring.** Remove retired subsystems and dead code before reorganizing surviving modules.
3. **Flatten abstractions; do not split files just to shrink file length.** Every phase should reduce total complexity and file count, not scatter thin wrappers across more files.
4. **Preserve all safety & runtime contracts.** Project-folder confinement, OS sandboxing, Forget = Deletion, private loopback keys, single-owner managed processes, and offline network policy stay intact.

---

## Phase 0 — Pin Baseline & Close 5 Pre-Refactor Contract Gaps

Keep these targeted correctness checks from the initial audit before deleting or moving code:

1. **Strict branch ancestry for disclosure:** Verify `MetadataStore::get_branch_messages` ([sessions.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/memory/src/metadata/sessions.rs)) on a legacy multi-root session; add an exact-ancestry query for recall/stored-result disclosure if scope widens.
2. **External readiness credential check:** Verify [process.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/core/src/process.rs) `is_healthy` and [api/src/chat.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/api/src/chat.rs) preflight never send managed loopback bearer keys to external engines and always obey offline policy.
3. **In-flight recall racing Forget:** Add a test pausing episodic recall ([episodic.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/memory/src/metadata/episodic.rs)) after snapshot, committing Forget, and verifying no stale text is returned.
4. **Prior recall output scrubbing:** Ensure old persisted recall results with short markers + structured `SourceEvidence` are scrubbed cleanly on Forget ([recall_history.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/tools/src/recall_history.rs), [episodic.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/memory/src/metadata/episodic.rs)).
5. **Restore malformed-shape & commit-window check:** Fix `as_array().unwrap()` on v0.6 `messages` in [restore.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/memory/src/metadata/restore.rs) and characterize the workflow-store commit step in [api/src/export.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/api/src/export.rs).

**Gate:** `cargo test --manifest-path rust/Cargo.toml --workspace --locked` and `cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets --locked -- -D warnings`.

---

## Phase 1 — Retire Redundant Fallback Subsystems (Immediate Cuts)

Execute in this order — each item is an independent, self-contained PR/patch:

### 1.1 Delete `search_graph` Deep Search & DDG/Wikipedia Fallbacks (~3,200–3,800 lines, −8 files)
- **Remove:** entire `rust/crates/memory/src/search_graph/` directory (`mod.rs`, `providers.rs`, `fanout.rs`, `ranker.rs`, `decomposer.rs`, `models.rs`, `relevance.rs` — **2,420 lines**).
- **Remove:** DuckDuckGo & Wikipedia fallback providers from [tools/src/web_search.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/tools/src/web_search.rs), [tools/src/search_adapter.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/tools/src/search_adapter.rs), and [api/src/search.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/api/src/search.rs).
- **Remove:** deep-search tool registration, config/UI toggles, and citation/protocol branches exclusively for `deep_search` across `core`, `api`, and `app` (keep historical tool names readable in existing transcripts).
- **Keep:** single `web_search` (SearXNG JSON API) + `page_reader`. If results are thin, the model simply calls `web_search` again with a refined query.

### 1.2 Drop Legacy `ManagedEmbeddingServer` (`llama-server` CPU Embedder Fallback) (~1,100–1,400 lines)
- **Remove:** `ManagedEmbeddingServer`, `ManagedEmbeddingServerConfig`, `ManagedEmbeddingProcess`, `StartupGate`, `unload_idle_embedding_servers`, `embeddinggemma` catalog/setup entries, and HTTP `CpuEmbedder` child-process lifecycle in [memory/src/embedder.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/memory/src/embedder.rs) and [memory/src/embedder/tests.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/memory/src/embedder/tests.rs).
- **Clean up callers:** [api/src/desktop.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/api/src/desktop.rs), [api/src/engine_setup.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/api/src/engine_setup.rs), [api/src/setup/catalog.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/api/src/setup/catalog.rs), [cli/src/setup.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/cli/src/setup.rs), [core/src/config.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/core/src/config.rs), [core/src/runtime.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/core/src/runtime.rs), [daemon/src/sleep_wake.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/daemon/src/sleep_wake.rs).
- **Keep:** in-process ONNX MiniLM ([embedder/onnx.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/memory/src/embedder/onnx.rs) + [unigram.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/memory/src/embedder/unigram.rs)) as the sole production embedder, plus `DeterministicTestEmbedder` under `#[cfg(test)]`.

### 1.3 Drop Legacy 28 MB Static Auto-Thinking Encoder Fallback (~600–900 lines, −2 files)
- **Remove:** the static 28 MB binary model loader/downloader/converter in [core/src/auto_thinking.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/core/src/auto_thinking.rs), [api/src/setup/auto_thinking.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/api/src/setup/auto_thinking.rs), and [core/examples/auto_thinking_build.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/core/examples/auto_thinking_build.rs).
- **Simplify UI/Settings:** remove the separate Auto-thinking model download widget in [app/src/views/settings/](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/app/src/views/settings/widgets.rs); Auto-thinking uses the shared ONNX MiniLM runtime when installed and falls back to `Thinking::On` when absent.

### 1.4 Drop Legacy v0.5 Backup Migration & Simplify `restore.rs` (~650–900 lines)
- **Remove:** `LEGACY_FULL_BACKUP_VERSION`, `LegacyBackupV05` structs, `check_v05_shape`, `migrate_v05`, and v0.5-only tests in [restore.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/memory/src/metadata/restore.rs) and [restore/tests.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/memory/src/metadata/restore/tests.rs).
- **Replace manual key arrays:** delete the ~260 lines of `*_KEYS` / `check_v06_shape` / `check_object_keys*` in favor of `#[serde(deny_unknown_fields)]` on the v0.6 deserialization structs (keep `UniqueJson` for duplicate-key protection and the 64 MiB limit).
- **Single-pass parse pipeline:** parse and validate the backup once into an opaque `ValidatedBackup` passed through summary, staging, and workflow extraction. Trim Rust checks that duplicate SQLite `FOREIGN KEY` / `NOT NULL` constraints enforced on the staged DB.

### 1.5 Delete Proven Dead Code & Merge Tiny Pass-Through Files (~450–650 lines, −8 to −12 files)
- **Delete:** `SmartTruncator` ([smart_truncator.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/core/src/context/smart_truncator.rs), 214 lines) and unused workflow/default-store/RAG constructors & wrappers.
- **Merge tiny (<60-line) glue files** back into their parent modules (e.g., `api/src/searxng.rs`, `api/src/learned_fixes.rs`, `memory/src/net.rs`, `memory/src/trust/mod.rs`, `api/src/setup/mod.rs`) where they add indirection without owning a distinct boundary.

---

## Phase 2 — Unify Duplicate Owners (Chat, Engine, Process Lifecycle, Storage)

### 2.1 One Interactive Turn Path (`pivon-api`) (~300–450 lines)
- Migrate CLI `--prompt` and interactive loop in [cli/src/main.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/cli/src/main.rs) (currently a **1,258-line `run_cli`**) onto `pivon-api`'s turn driver with a thin terminal approval/stream adapter.
- Delete CLI's duplicated request assembly, tool event collection, and persistence branches.
- Break `run_cli` into clean subcommand dispatchers.
- Deduplicate `ContextManager` record creation/insert/index/advance in [context/manager.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/core/src/context/manager.rs).

### 2.2 Collapse `InferenceEngine` & Flatten `turn_loop.rs` (~400–650 lines)
- Replace the 6 telescoping `chat*` methods in [core/src/engine/mod.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/core/src/engine/mod.rs) with **one** `execute_turn(TurnRequest, TurnHooks)` entry point (plus a thin 10-line `chat_simple` helper if still needed for summaries/memory extraction).
- Decompose the **1,292-line** function in [turn_loop.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/core/src/engine/turn_loop.rs) into 5 readable, linear stage functions (~100–180 lines each):
  1. `prepare_turn_request` (context, prefix, routing, budget)
  2. `stream_model_completion` (HTTP/SSE, `</think>` retraction, watchdog, single request-outcome accounting)
  3. `admit_tool_calls` (routing, local-to-web guard, approval)
  4. `execute_and_reduce_tools` (one unified join reducer for normal + cancellation drain)
  5. `finalize_turn` (citations, honesty check, return)

### 2.3 Shared `LoopbackChild` Primitive & Slimmed One-Click SearXNG (~700–1,100 lines)
- Extract a compact, well-tested `LoopbackChild` utility in `core` owning: spawn, bounded stderr ring buffer, port conflict check, listener-owner verification, health-poll with cancellation, and guaranteed reap/shutdown.
- Rebase [core/src/process.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/core/src/process.rs) (currently 1,831 prod lines) and [core/src/searxng.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/core/src/searxng.rs) (currently 1,260 prod lines) onto `LoopbackChild`.
- **SearXNG UX preserved & simplified:** users click **Download** once (auto-installs and writes a clean generated `settings.yml` with a fresh secret key and loopback port — replacing the hand-rolled YAML string-patching routines), and Pivon starts/stops it automatically when web search is enabled. Target `searxng.rs` at **~300–450 lines** instead of 1,604.

### 2.4 Storage, File Batch & Examples Deduplication (~450–600 lines)
- **Storage ([memory/src/metadata/](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/memory/src/metadata/)):** add one private `MetadataStore::conn()` lock helper; share rusqlite row mappers across `sessions.rs`, `export.rs`, `scheduler.rs`; share the transaction-local episodic + FTS write across live index, rebuild, and backfill in [episodic.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/memory/src/metadata/episodic.rs).
- **File batch ([tools/src/file_batch.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/tools/src/file_batch.rs)):** decode operations once at the boundary, pass the staged plan directly to execution, and consolidate repeated undo journal writes.
- **Bench/eval examples:** share disposable profile + MiniLM discovery helper across `chore_bench`, `shipped_bench`, and `m3_recall_eval`.

---

## Phase 3 — Flatten Desktop UI & Setup Boilerplate (~600–1,200 lines)

Only after Phases 1–2 shrink the backend surface:

1. **Desktop state ([app/src/state/mod.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/app/src/state/mod.rs), 1,869 lines):**
   - Share transcript append in `commit_stream`, unify single-path file/folder picker helpers, and share tool disclosure labels.
   - Group remaining handlers cleanly by domain (session/stream, config/desktop, provenance/handoff) with one owner for handoff buffer/excerpt sync.
2. **Setup & probing ([api/src/setup/probe.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/api/src/setup/probe.rs) 1,319 lines, [app/src/views/setup.rs](file:///Users/huseyinkuygun/Projects/pivon/rust/crates/app/src/views/setup.rs) 1,051 lines):**
   - Remove all `embeddinggemma` and static Auto-thinking probe/download branches.
   - Simplify setup into 3 crisp cards/steps: **Chat Engine/Model**, **Local Memory (MiniLM)**, and **Web Search (One-click SearXNG Download)**.
   - Collapse redundant DTO mirroring between `api/src/setup/` and `app/src/views/setup.rs`.
3. **Update [AGENTS.md](file:///Users/huseyinkuygun/Projects/pivon/AGENTS.md)** to reflect the simplified single-path architecture.

---

## Estimated Impact Summary

| Phase | Est. Net LOC Removed | File Delta | Primary Readability Win |
| --- | ---: | ---: | --- |
| Phase 0 — Contract pins | ~0 (adds ~150 test lines) | 0 | Prevents regressions before major cuts |
| Phase 1 — Retire fallbacks & dead code | **~6,000–7,650** | **−18 to −22** | Eliminates `search_graph`, DDG/Wiki, CPU embedder server, static Auto-thinking, v0.5 restore |
| Phase 2 — Unify owners & flatten loops | **~1,850–2,800** | **−2 to −5** | Eliminates 1,292-line turn loop, 1,258-line CLI loop, 6x `chat*` wrappers, 2x process managers |
| Phase 3 — Flatten UI & Setup | **~600–1,200** | **−2 to −4** | Cleaner `AppState`, simpler 3-step Setup, less DTO glue |
| **Total** | **~8,450–11,650+ prod/test** | **−22 to −31 files** | **Single clear reading path per feature** |

---

## Verification & Guardrails

- **Per-step checks:** `cargo fmt --manifest-path rust/Cargo.toml --all -- --check`, `cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets --locked -- -D warnings`, and `cargo test --manifest-path rust/Cargo.toml --workspace --locked`.
- **Behavioral gates after Phase 1 & Phase 2:**
  - Run the ≤4B eval batch (`eval_harness --repeat 3 --concurrency 3`) and M3 recall eval once after Phase 2 to confirm no regression in completion, tool calls, or recall grounding.
  - Smoke-test in the bundled macOS GPUI app: one-click SearXNG download + search + `page_reader`, MiniLM RAG + Auto-thinking, approval/undo, Forget = Deletion, and Cmd+Q clean child shutdown.
- **Anti-bloat rule going forward:** No new fallback engine/provider without retiring the old one, and flag any new orchestration function over ~200 lines during review.
