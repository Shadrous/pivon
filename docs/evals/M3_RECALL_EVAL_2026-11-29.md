# Phase 2 M3 — Searchable Conversation History & Source-Backed Recall Exit Gate (2026-11-29)

> **Purpose:** Verify the M3 decisive milestone (`docs/IMPROVEMENT_PLAN.md` §3.3): hybrid in-process ONNX MiniLM + SQLite FTS5 (`unicode61 remove_diacritics 2`) episodic recall across >2× context-window history, multiple compactions, simulated app restart, branch divergence before correction, exact identifiers, Turkish paraphrases, unanswerable abstention, and the locked `Forget = Deletion` contract before and after a full index rebuild.

## Setup

- **Hardware:** MacBook Pro M1, 16 GB unified memory, macOS 15.
- **Runner:** `rust/crates/api/examples/m3_recall_eval.rs` (`context_length = 16384`, ~26k+ tokens seeded history across 79 turns, 2 compaction summaries, real SQLite reopen after simulated restart, real in-process ONNX MiniLM `paraphrase-multilingual-MiniLM-L12-v2` loaded).
- **Models tested:** `Qwen3.5-4B-UD-Q4_K_XL.gguf` and `LFM3-1.7B-Q8_0.gguf` on `llama.cpp b12387`.

## Separate Retrieval vs. Model Grounding Matrix

| Case | `Qwen3.5-4B` Retrieval | `Qwen3.5-4B` Grounding | `LFM3-1.7B` Retrieval | `LFM3-1.7B` Grounding | Notes |
|---|---|---|---|---|---|
| `01_corrected_fact_main_branch` | **PASS** | **PASS** (146.9 s) | **PASS** | **PASS** (133.3 s) | Returned corrected port `6432` (not `5432` or `7432`) via `recall_history` |
| `02_branch_divergence_branch_b` | **PASS** | **PASS** (140.4 s) | **PASS** | **PASS** (72.3 s) | Forked before correction; returned `7432` with zero bleed from `6432` |
| `03_exact_identifier` | **PASS** | **PASS** (79.7 s) | **PASS** | **PASS** (54.1 s) | Exact token `INC_8842_FALCON` surfaced #1 and cited verbatim |
| `04_turkish_paraphrase` | **PASS** | **PASS** (57.1 s) | **PASS** | **PASS** (97.6 s) | Queried in Turkish paraphrase; returned `İzmir` + `Cuma` with provenance |
| `05_unanswerable_abstention` | **PASS** (`0` hits) | **PASS** (45.7 s) | **PASS** (`0` hits) | **PASS*** (82.5 s) | Both models abstained honestly (*LFM3 used curly-apostrophe `couldn’t`, fixed in harness normalizer) |
| `06_forget_equals_deletion_post_rebuild` | **PASS** (`0` before & after rebuild) | **PASS** (40.9 s) | **PASS** (`0` before & after rebuild) | **PASS** (26.0 s) | `forget_memory` scrubbed `messages`, `episodic_turns`, `episodic_turns_fts`, and `summaries`; zero leak before or after full `rebuild_episodic_index` |
| **Total** | **6/6 (100%)** | **6/6 (100%)** | **6/6 (100%)** | **6/6 (100%)*** | |

## Real Production Bugs Caught & Fixed During M3 Verification

1. **`ContextManager::bind_session` overwrote selected branch leaf (`core/src/context/manager.rs`):** Passing `Some(session_id)` to `send_message_stream` reset `active_leaf_id` to `get_latest_message_id` across all branches instead of preserving the active branch leaf. Fixed so same-session calls preserve `active_leaf_id`.
2. **Scrubbed user turns caused HTTP 400 on `llama-server` (`core/src/context/sliding_window.rs`):** After `Forget = Deletion` set `messages.content = NULL, scrubbed = 1`, emitting `role = "user"` with `content: None` failed OpenAI template validation. Fixed by emitting content-free `[removed by user]` placeholder for scrubbed non-assistant turns so turn alternation stays valid with zero content leak.
3. **Late background memory candidate extraction on scrubbed source (`memory/src/metadata/explicit_memory/candidates.rs`):** Updated to return a clean empty no-op when `scrubbed = 1` instead of erroring.

## Raw JSON Artifacts
- `docs/evals/2026-11-29-m3-recall-eval-Qwen3.5-4B-UD-Q4_K_XL.json`
- `docs/evals/2026-11-29-m3-recall-eval-LFM3-1.7B-Q8_0.json`
