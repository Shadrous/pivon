# Audit Wave 2 Handoff — for the returning Antigravity orchestrator

Date: 2026-12-11 · Plan: `/tmp/pivon-antigravity-verified-plan.md` (exit_plan_mode, step 119; Wave 2 from line 189)
The exact plan is also recoverable from the **Pivon Swarm Agent Code Audit** transcript (`242730de-2073-456a-a6f1-a854f2859a6b`), step 119, `exit_plan_mode.args.plan`. Its SHA-256 is `529d0f42da1153ebfd08199cf9c40fa445454912cbfe6d2ed4b6f41415378345`.

Audit evidence: `CODE_AUDIT_2026-12-11.md` (untracked in `pivon/`, pre-existing). Repos: `pivon` (branch `feat/multilingual-cleanup`), `../pivon-evals` (branch `feat/harness-v2-evals`; no `AGENTS.md` there — `pivon/AGENTS.md` rules applied).

## Executive status

- **Wave 2 complete.** All defined Wave 2 findings are implemented and independently verified against current code (not worker claims). Wave 1 + its downstream compile fixes were preserved throughout (pre-Wave-2 diff snapshot: `/tmp/pivon-wave2-backup/pivon-wave1.diff`, 8290 lines; `pivon-evals-wave1.diff`, 82 lines).
- **No commits** in either repo. Everything is uncommitted; in `pivon-evals` the 18 report-JSON renames are *staged* (`git mv`), all other changes unstaged (see Repo state).
- **Final verification all green** (actual output in §5): workspace clippy `-D warnings` exit 0, workspace test exit 0 (0 failures), pivon-evals check + test exit 0, zero-LLM `decision_report` smoke passes.
- **External dependency.** Curated MCP catalog entries that require published SHA-256 pins stay unavailable for install until the `pivon-mcps` release supplies those pins. Local development binaries are still supported.
- No large downloads, no LLM eval suites, no changes to runtime user data (`data/` untouched). Work was defensive fixes only; no exploit development/reproduction.

## Orchestration record

Executed by 4 parallel Muse Ember 1.1 Free subagents on disjoint ownership, then 1 independent verifier subagent (same model), then orchestrator-run final checks.

| Role | Scope | Session | Result |
|---|---|---|---|
| Worker 2A | `rust/crates/daemon/**` + `rust/crates/api/**` | `ses_d9acfdfd9ffeyHVWXENU2PObBv` | Done; api 102→103 tests, daemon 31 tests pass |
| Worker 2B | `rust/crates/app/**` | `ses_d9acfdfd6ffeWQGZHYPyxcABHm` | Done; app 31 tests pass |
| Worker 2C | `rust/crates/cli/**` + `rust/crates/xtask/**` | `ses_d9acfdfc9ffe5vgnviBhZ6Hk8O` | Done; cli 15, xtask 6 tests pass |
| Worker 2D | `README.md`, `docs/**`, `rust/config/**`, `../pivon-evals/**` | `ses_d9acfdfc7ffez3osHhwScLEVe1` | Done; evals check/test pass |
| Verifier | all of the above, cross-crate fixes authorized for confirmed gaps | `ses_d9ac8c5c7ffeTpbY1KAvE1odDf` | 3 confirmed gaps fixed by verifier (§3); rest confirmed OK |

Pre-flight (plan-mandated, before Wave 2 launch): `cargo check -p pivon-memory -p pivon-tools -p pivon-mcp-client -p pivon-core --all-targets` → Finished in 54.23s, exit 0.

Cross-crate contracts fixed upfront and honored: `ScheduledTaskState::Delayed` (api `desktop.rs:643`, consumed by app `schedule.rs:209` + cli `/tasks`), `McpCatalogItem.installable: bool` (api `mcp.rs:29`, consumed by app `extensions.rs`), `PivonDaemon::stop_async` (+ `stop_async_shared(Arc)`) called from api shutdown paths. 2C caught and 2A fixed a mid-wave `E0277` (`MutexGuard` held across `.await` in `stop_daemon_async`): daemon is now `Arc<PivonDaemon>` (`ApiState.daemon: OnceLock<Arc<_>>`); `get_global_daemon()` return type changed `Mutex`→`Arc` (api-internal callers only, verified by grep).

## Per-finding completion & verification record

Legend: **DONE** implemented in Wave 2 · **ALREADY** already present (Wave 1 / current code, evidence given) · **DEV-OK** deviation accepted by verifier · **FIXED-V** fixed by verifier after worker delivery · **GAP** blocked.

### Worker 2A — daemon + api

| ID | Status | Evidence / notes |
|---|---|---|
| [15] | DONE | `daemon/src/lib.rs:258,266` `stop_async`/`stop_async_shared`: cancel token+scheduler, 5s bounded handle awaits, abort+warn only on timeout; called via `api/src/system.rs:84` → `desktop.rs:572,592` (`shutdown_runtime` ← quit/signal) |
| [102] | DONE | `dreamer.rs:55` `AtomicU64 last_dream_unix`, cooldown `db_ts.max(mem_ts)` (`:124`), persist failure `warn!` (`:215`) |
| [103] | DONE | `dreamer.rs:386` `InferenceEngine::connect_if_ready` (no respawn) |
| [104] | DONE | `api/src/export.rs:247` recent daemon journal entries (`recent_entries(20)`) in debug export |
| [105] | DONE | `daemon/src/resource.rs:40` `ProcessRegistry::global().live_server_pid()` |
| [106] | DONE | scheduler writes `delayed: vram pressure…` (`scheduler.rs:453`, pre-existing); api `ScheduledTaskState::Delayed` mapped before needs-attention (`desktop.rs:685`) |
| [107] | DONE | `finish_scheduled_task_run` errors: warn + propagate (`scheduler.rs:474,514`) |
| [108] | DONE | `cancel_notify: Arc<Notify>`; `wait_for_durable_cancellation` enables notified future before `spawn_blocking` SQLite check, `select!` vs 500ms fallback |
| [109] | DONE | `sleep_wake.rs:86` embedder unload only in `Ok(duration_ms)` arm |
| [199] | DONE | `scheduler.rs:369` "Shutdown must wait…"; `desktop.rs:896` `// Diagnostics` |
| [314] | DONE | `new`/`new_with_config`/`new_with_config_and_store` now `#[cfg(test)]` (`lib.rs:44,52,63`); sole prod caller uses `…_and_runtime` |
| [14]/[310] | ALREADY | `maintenance_lease` test removals were Wave 1 downstream fixes (preserved; grep clean in daemon/api) |
| [2] | DONE | `workflows.rs:54` short-circuits missing/empty DB; `workflow_advisory_block` captured `chat.rs:1051`, re-applied in `prepare_request` (`:1269-1293`) |
| [75] | ALREADY | core resolves project_root from session→project; `FileBatchTool` session threading exists (`tools/src/lib.rs:563`) — verifier-confirmed |
| [165] | ALREADY | api per-turn workspace-root `PathPolicy` (`resolve_session_workspace`/`turn_path_policy` in `chat.rs`) — verifier-confirmed |
| [4] | DONE | `desktop.rs:456` autostart set+rollback gated `cfg!(windows)` |
| [40] | DONE | `prewarm_tools_schema` returns `None` when external/curated MCP configured (`desktop.rs:79`) |
| [41] | DONE | `switch_model` owns unload, load and rollback. Codex also covered the case where settings persist and runtime apply fails. Rollback errors retain the original switch error. |
| [42] | DONE | `handoff.rs:506` `let scrubbed = msg.scrubbed;` |
| [43] | DONE | `loop_heads.rs:161` config detach saved first, dir deleted after; delete failure → Err, no dangling id |
| [44] | DONE | The original transcript identifies this finding in step 63. Codex removed the unused `pivon_api::projects::{rename_project, list_file_grants}` wrappers. Per-project grant resolution still uses the metadata store directly. |
| [45] | DONE | `settings.rs:229` atomic save: `config.toml.tmp-<pid>` + `sync_all` + `rename`, temp removed on failure |
| [201] | DONE | `export.rs:54` sid sanitized to `[A-Za-z0-9_-]` |
| [39] | DONE + **FIXED-V** | GC mutex on import/remove (`attachments.rs:23,92,105,195,208`); verifier found `mark_sent` outside the mutex → race, fixed (§3B) |
| [194] | DONE | "and after a restore" dropped from attachments doc |
| [183] | DEV-OK | Uses `skill.path.parent()` + `is_removable_skill_path` (`skills.rs:256`). Plan's literal `&skill.path` would always be false (`SKILL.md` file, validator requires dir; matches tools' own usage `tools/src/skills.rs:116`) — worker correct, plan text wrong |
| [8] | DONE | `installable: bool` (`mcp.rs:29`): 64-hex pinned SHA for current triple OR dev binary; consumed by app |

### Worker 2B — app

| ID | Status | Evidence / notes |
|---|---|---|
| [5] | DONE + **FIXED-V** | App pre-flights with `check_fits`; at submit the draft transfers to the in-flight submission as sole pin owner (see §3A2 for final semantics), restore only on pre-persistence failure. Verifier found the api-side half still deleted bytes on authoritative rejection → guard removed (§3A); orchestrator-review regression then found + closed: mid-flight chip removal could release the only pin under a later-restored chip, and a post-record/pre-first-event error could resurrect an accepted draft → explicit `UserMessageRecorded` acceptance + single-owner in-flight pins (§3A2) |
| [47] | DONE | `TextInput::enter_inserts_newline()` (`components/input.rs`); applied to `system_prompt` and `handoff_input` (latter constructed in `views/mod.rs:92`, not `dialogs.rs` — location deviation only) |
| [49]/[57] | DONE | `island_upkeep` searches ALL streams; opening/clicking switches `active_session` to the approval's; `wake()` same; `opened_for` guard prevents loops |
| [50] | DONE + **FIXED-V** | No `set_mode(Working)` from Settings/Docked. Worker's toast-only route was a dead end (3s expiry, no action) → verifier added persistent Settings approval strip (§3C) |
| [51] | DONE | Match trimmed to `schedule_task` \| `cancel_scheduled_task` |
| [52] | DONE | `scrubbed: bool` on `TranscriptItem`; muted "Turn permanently deleted.", no Copy/Branch/Save; test `scrubbed_turns_carry_flag_and_drop_content` |
| [53] | ALREADY | Wave 1 downstream fix verified: `/`-only palette, empty slices, only Command/Workflow icons (`composer.rs:296,301,328`) |
| [54] | DONE | Branch disabled while generating (`conversation.rs:301`); `branch_from` toast guard |
| [55] | DONE | Votes only when `source.preference_available`; else "Local history"/"Local knowledge" caption |
| [56] | DONE | handoff copy/export disabled when `!draft\|\|loading\|\|exporting`; input cleared on open/close (incl. Escape path) |
| [58] | DONE | Tone map incl. `delayed→Caution`; `Delayed => Tone::Caution` |
| [213] | DONE | `select_session` restores previous session + reloads on `switch_session` Err |
| [216] | DONE | `reload_sessions` doc "(wipe, or background changes)" |
| [31] | DONE | Source-message-aware FORGET copy (exact spec strings, `library/memory.rs:436`) |
| [234] | ALREADY | Wave 1 removed `MemoryProvenance::Import` (core+app); legacy DB `import` maps to `ExplicitUser` |
| [60] | DONE | Autostart switches rendered only `cfg!(windows)` |
| [61] | DONE | `EngineCardEvent::Saved` overwrites model fields only when not dirty (`draft == saved`). Verifier note: `separate_router_model` syncs unconditionally — accepted (only editable inside EngineCard draft) |
| [62] | DONE | Exact `Confirm::WipeConversations` body text |
| [63] | DONE | `save_settings` triggers `desktop::switch_model` when `model_file`/`model_path` changed on llama-server engines; error keeps Settings open with draft intact |
| [34] | DONE | Empty workflows → "No saved workflows yet." |
| [8] | DONE | Install disabled + "Release pending (dev binary only)" when `!installable && !installed` |
| [172] | DONE | `page_reader`/`web_search` arms removed from `friendly_tool_name` (fallback labels unchanged) |

### Worker 2C — cli + xtask

| ID | Status | Evidence / notes |
|---|---|---|
| [7] | DONE | `/model select`: `seed_config(requested)` before load, `seed_config(prev)` on rollback (`main.rs:825,834`) |
| [64] | DONE | REPL `match` on `handle_cli_command`: Err → print + continue; `shutdown_for_quit` reachable |
| [65] | DONE | Unknown `/…` → "Unknown command… /help" + continue (never sent to model); `/help` lists all live commands (verifier cross-checked help↔handlers; no `/backup`,`/restore`,`/reset`) |
| [66] | DONE | `overview.is_model_loaded` at both sites (remaining `is_sleeping` = sleep/wake semantics, correct) |
| [67] | DONE | `/rag`: empty → no injection; else one `InjectedChunk` per result with real `chunk_id/doc_path/content/score`; dead `fastrand_val` removed (`cli/src/setup.rs`) |
| [68] | DONE | `/batches undo` prints skipped/uncertain counts + ⚠️ banner + item lists when incomplete |
| [69] | DONE | `handle_storage_command` renamed |
| [70] | DONE | `/debuglog` → `desktop::export_session_debug_log(&active_id, None)` |
| [168] | DONE | `/index` → `pivon_api::search::index_folder` (test drives pipeline+formatter directly; facade needs global runtime — noted seam) |
| [249] | DONE | `env!("CARGO_PKG_VERSION")` both sites; `-V`/`--version` handled before config load/data-dir creation (verifier-traced) |
| [257] | DONE | Duplicate `/reset trust` removed; `/trust reset` in `/help`; confirmation clarifies scores reset, domain preferences stay |
| [191] | DONE | `prepare_searxng_windows` respects `profile` (`-StageDebug` / `-OutputPath …/release/bin/searxng`) and `force` (manifest-exists skip); no `.ps1` change needed |

### Worker 2D — docs/config + pivon-evals

| ID | Status | Evidence / notes |
|---|---|---|
| [71] | DONE | `rust/config/auto_thinking_head.json` deleted; zero references (git `D`) |
| [17]–[24],[111]–[114] | DONE | README: backup/restore + v0.6.0/v0.5.0 migration removed; Windows default + catalog = `Qwen3.5-4B-UD-Q4_K_XL.gguf` / LFM3-1.7B (+optional 9B/Bonsai-27B), no Gemma/Nomic; embedding = in-process ONNX MiniLM `paraphrase-multilingual-MiniLM-L12-v2`; suggestions on-by-default/opt-out/review; Forget=Deletion; Settings list matches app; "6 GB VRAM/3.5 GB" removed; broken link → `docs/IMPROVEMENT_PLAN.md` |
| [25],[26],[117] | DONE | `docs/USER_ACCEPTANCE.md`: backup rows 33–34 deleted; migration text gone; section names current; Forget=Deletion (row 28); ONNX MiniLM folder instructions |
| [115] | DONE | `docs/IMPROVEMENT_PLAN.md` eval paths → `../pivon-evals/…` |
| [325] | DONE | `docs/DREAMING_PLAN.md:81` → "(nullable)" |
| Projects plan | DONE | `docs/Planned/PROJECTS_AND_FILE_GRANTS_PLAN.md:11` tidied to sidebar Projects |
| [118] | DONE | evals `Cargo.toml`: removed `futures`, `tokio-util`, `tracing`, `tracing-subscriber` (verified unused; check passes) |
| [27] | DONE | `eval_harness` `--no-minilm` sets `PIVON_DISABLE_ONNX_EMBEDDER=1` before `RuntimeServices`, asserts `active_embedder().is_none()` |
| [130] | ALREADY | Wave 1: `DEEP_PAGES` gone (tools + harness); always `QUICK_PAGES` |
| [132] | DEV-OK | Per-case isolated workspace subdir + per-case `PathPolicy` (real `compute` tool); write errors → `CaseOutcome.error`. Accepted: canned inners never execute (validation only), ancestor-bound but inert; residual contained to throwaway profile |
| [133] | DONE | Per-tool router misses (no pipe pseudo-names); comment on structural routing |
| [134] | DONE | `--repeat >= 1` bail; empty-outcomes guards for median/percentages |
| [135] | DONE | `router_recall.runs = routed.len()` (same denominator as stderr); `null` when `!tool_routing` |
| [129]/[131] | DONE | `max_calls` documented as non-denied `executed_calls`; `language` documented metadata-only; false claim removed from `reports/evals/README.md` |
| [124] | DONE | `chore_bench`: `approve_tool` first, records `granted && is_ok()`, logs errors |
| [125] | DONE | Worker spawn/exit/parse errors → failed `ChoreReport`, remaining chores continue |
| [126] | DEV-OK | `decision_report` inventory from `RuntimeServices::native_tools()` on temp profile; **no MCP stub** (accepted: `decisions.toml` declares no MCP tools; smoke passes all rows) |
| [127] | DONE | `engine_bench` schemas from production `SearchTool`/`MemoryTool` methods |
| [128] | DONE | `config.engine.bonsai_server_path` for `BonsaiLlama` |
| [136] | DONE | `05_unanswerable_abstention`: no hit may contain probed espresso/roast entity |
| [137] | DONE | `owns_run_root`; delete only when owned+succeeded; failures keep + print path (one pre-existing silent `?` path noted by worker) |
| [138] | DONE | `contains_exact_amount`: whole-token `$19`/`19` accepted, `$199`/`199`/`x19` rejected |
| [139] | DONE | `unload_server`/`trigger_sleep` errors propagated; unloaded/sleeping verified (`pid=None ∧ (Unloaded ∨ sleeping)`) before timing |
| [140] | DONE | `common/mod.rs` uses `resolve_onnx_minilm_dir(&cfg)`; broken `dirs` guess deleted |
| [119]–[123],[141] | DONE | evals READMEs list `harness_v2`/`routing_compare`/`multilingual_smoke`; 18 stale JSONs → `reports/evals/archive/2026-12/` (staged renames); `multilingual_smoke.toml` header corrected |

### Already-present fixes to preserve (Wave 1 + downstream, verified still intact)

[53] composer palette, [234] `Import` removal, [130] `QUICK_PAGES`, [14]/[310] maintenance-lease test removals (`daemon/src/scheduler/tests.rs`, `api/src/system.rs`), `api/src/chat.rs` Wave-1 line, evals `create_session(…, None)` signature adaptations, [106] scheduler-side delayed string, [75]/[165] core/api threading. Anything in `git diff` under `memory/`, `tools/`, `mcp-client/`, `core/` is Wave 1 — untouched by Wave 2 except verifier's two api/app fixes (below).

## Verifier deep checks (orchestrator-mandated) — 3 confirmed gaps, all FIXED

**A. [5]×[39] draft chips vs authoritative rejection — CONFIRMED BUG → FIXED.** App pre-flight (`state/mod.rs` `check_fits`, system prompt + reserve only) omits tool-schema tokens; api fit-check (`chat.rs:986-1000`, incl. `estimate_tools`) can reject after app passes. Pre-fix `DraftReleaseGuard` dropped the pin *and synchronously swept* (`attachments.rs` → `core/attachments.rs:267` deletes file) inside the API task, before the app's `Done(Err)` restore ever ran — restored chips pointed at deleted bytes. Fix: `DraftReleaseGuard` removed entirely (`api/src/chat.rs`); pins drop only via `mark_sent` after `record_user_message` persists, or explicit chip removal. Safe: sole attachments-bearing caller is the GUI (`start_chat`); CLI passes empty vec, evals don't use it (grep-verified).

**A2. [5] follow-up regression (orchestrator review) — CONFIRMED → FIXED.** Two holes in the §3A fix as first delivered: (1) while a send was pending acceptance the chips stayed visible, so removing one released its only pin (and swept the bytes), yet the early-failure restore reinserted that now-dangling chip; (2) acceptance was inferred from first token/event receipt, so an error after `record_user_message` but before the first inference event restored an already-accepted draft into the composer. Fix (explicit acceptance at persistence + single pin owner): api emits `StreamEvent::UserMessageRecorded { message_id }` synchronously right after `mark_sent` (`api/src/chat.rs`, before any subsequent `?`), and the app drains draft attachments/file-refs into the in-flight submission at submit — chips leave the composer, cannot be removed mid-flight, and their pins are never dropped during the flight. `UserMessageRecorded` is the acceptance signal. The API can emit a generic terminal error before its detailed rejection result, so Codex deferred that pre-persistence error until the result and restored the draft on the terminal path. A cancellation or closed channel before persistence also returns the draft. Pre-persistence failure (incl. channel-close without outcome, guarded to restore exactly once) hands the draft back via `inflight_restore_plan`: restored chips take ownership of the still-held pins (no re-pin); if the same file was re-added during the flight, its new chip carries its own import pin and the redundant in-flight pin is released exactly once. Tests: `token_receipt_is_not_acceptance`, `restore_plan_hands_pins_back_without_repinning`, `restore_plan_releases_only_the_redundant_inflight_pin` (app 31→34). Residual: a panic in the two-line window between `record_user_message` and the emit (no `?` there) would restore an accepted draft on channel-close — accepted as negligible. Orchestrator edits: `api/src/chat.rs`, `app/src/state/mod.rs`, `app/src/state/stream.rs` (no-op arm), `cli/src/main.rs` (no-op arm), `AGENTS.md` clause.

**B. GC vs `mark_sent` race — CONFIRMED RACE → FIXED.** `remove_unreferenced*` held the [39] GC mutex but snapshotted DB-then-drafts sequentially; `mark_sent` (post-persistence pin drop) took only the drafts lock, so a sweep could snapshot pre-record/absent + post-drop/absent and delete a just-sent file. Fix: `mark_sent` acquires `gc_lock()` before dropping pins (lock order gc→drafts everywhere); regression test `mark_sent_waits_for_gc_lock_before_dropping_pin` added and passing.

**C. [50] Settings approval route — CONFIRMED DEAD END → FIXED.** Worker's Caution toast auto-expires (3s, dismiss-only) and leaving Settings rebuilds the view (draft lost) — the exact [50] violation. Fix: persistent pending-approval strip in `SettingsView::render` (`app/src/views/settings/mod.rs`) with Deny/Allow (same `file_batch_preview_blocked` guard, now `pub(super)` in `conversation.rs`); buttons `select_session` synchronously first, no mode switch → Settings entity + draft survive by construction. `AGENTS.md` updated with this contract (§3 UI bullet + attachments bullet).

**D. Zero-LLM smoke — PASS** (pre- and post-fix): `decision_report` → de 1, en 30, fr 1, ja 1, tr 28 routing checks passed.

Verifier's own edits: `api/src/attachments.rs`, `api/src/chat.rs` (guard removal), `app/src/views/settings/mod.rs`, `app/src/views/conversation.rs` (visibility). Nothing else.

## Final verification (orchestrator-run, actual results 2026-12-11)

| Command | Result |
|---|---|
| `cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings` | **exit 0**, 0 warnings (only pre-existing future-incompat notes for `block`/`proc-macro-error2` deps) |
| `cargo test --manifest-path rust/Cargo.toml --workspace` | **exit 0, 0 failures** — api 103, app 34 (31 + 3 from §3A2), cli 15, core 328 (+1 ignored), daemon 31 (+1 ignored), mcp-client 22, memory 101, tools 117, xtask 6 passed. Clippy + workspace test + `decision_report` re-run clean after §3A2 |
| `cargo check --manifest-path ../pivon-evals/Cargo.toml --all-targets` | **exit 0** |
| `cargo test --manifest-path ../pivon-evals/Cargo.toml` | **exit 0** (0 unit tests exist in evals — compiles all bins) |
| `cargo run --manifest-path ../pivon-evals/Cargo.toml --bin decision_report` | **exit 0** — de:1 en:30 fr:1 ja:1 tr:28 routing checks passed |
| `git status -sb` (both repos) | see Repo state |

## Independent Codex verification

- Compared the four Wave 1 crate diffs with the pre-dispatch snapshot. The diffs for `core`, `memory`, `tools` and `mcp-client` match byte for byte.
- Ran workspace Clippy with `--offline --locked --all-targets -- -D warnings`. It passed with the existing dependency future-compatibility notice.
- Ran the workspace tests with `--offline --locked`. The sandbox restricted loopback, the Desktop export fixture and the scheduled-command fixture. The rerun with fixture permissions passed with **758 passed, 2 ignored, 0 failed**.
- Ran `pivon-evals` check and test against the final code with `--offline --locked`. All targets compiled and the test command exited successfully. The zero-LLM `decision_report` passed all **61** cases across five languages.
- `git diff --check HEAD` passed in both repositories. Live-app acceptance on Windows and model-backed evals remain unrun.

## Repo state (no commits made)

- `pivon`: 111 tracked files changed (Wave 1 + Wave 2 + verification fixes, all unstaged), including the removal of `rust/config/auto_thinking_head.json`. This handoff is new and untracked. The pre-existing `.jobhealth.json` and `CODE_AUDIT_2026-12-11.md` are also untracked.
- `pivon-evals`: 12 files unstaged (+352/−219, incl. `Cargo.lock`) + 18 staged renames to `reports/evals/archive/2026-12/` (0 insertions/deletions). ⚠️ Mixed staged/unstaged — stage deliberately when committing.

## Follow-ups for Antigravity

1. **External dependency (pre-existing):** `rust/config/mcp_catalog.json` SHA-256 pins `""` pending `pivon-mcps` release → catalog entries correctly non-installable ([8]) until then.
2. **Accepted deviations:** [126] no MCP stub in `decision_report`; [132] ancestor-bound canned tools (inert); [183] parent-dir form (worker correct); [61] router-model field unconditional sync (no competing editor); app pre-flight still omits tool-schema tokens — now harmless (fast-reject only; authoritative rejection preserves draft, §3A).
3. **Worktree state for the audit:** review `git diff` per crate; consider splitting Wave 1 / Wave 2 / verifier fixes; unstage-or-commit the evals renames intentionally; decide fate of untracked `.jobhealth.json` (not audit-related).
