# Original audit inventory

Historical findings from the pre-packet audit. Some anchors were removed by packets A-E; do not recreate them. Current regressions are in FINDINGS.md. The active task index and disposition map supersede old completion claims. Read only rows referenced by your assigned card.

## Inventory: defects, substitutes, and claims

Paths are repository-relative. Symbols/search strings are stable lookup anchors; line numbers will drift. **C** = behavior confirmed by source inspection; **V** = suspected integration defect requiring reproduction; **D** = misleading/stale documentation; **K** = legitimate fallback/test fixture to retain with conditions. An absent implementation is scoped to the inspected source, not a claim about external tools someone may have installed manually.

| ID | Class / priority | Owner and anchor | Finding and required disposition |
|---|---|---|---|
| NET-1 | C / P0 | `core/src/engine.rs`, `tool_name == "web_search" && !internet_enabled` | Name-specific block leaves `deep_search`, online skill discovery/install, and unrestricted external tools outside the switch. Enforce shared policy at execution boundaries. |
| NET-2 | C / P0 | `api/src/search.rs::execute_deep_search`, `core/src/mcp.rs`, `api/src/bridge.rs::install_bridge_skill` | Direct API operations and MCP startup need the same policy; filtering model schemas alone cannot enforce it. |
| DATA-1 | C / P0 | `tools/src/rag.rs::default_rag_pipeline`; native tool factory in `tools/src/lib.rs` | RAG native tools use CWD-relative paths; API uses configured paths. Search and index tools independently load separate in-memory indexes. Share the configured owner. |
| DATA-2 | C / P0 | `tools/src/schedule.rs::open_default_store`, `daemon/src/scheduler.rs::new_with_config`, `core/src/main.rs` | Database-open failures become in-memory success; scheduled work/history can disappear at restart. Fail explicitly or enter an explicitly labeled nonpersistent mode for chat only. Never accept a durable schedule into a hidden temporary DB. |
| DATA-3 | C / P0 | `api/src/export.rs::wipe_vector_cache` | Deletes `.bin`; active TurboVec uses `index.tvec`. Fix exact owned-artifact selection, invalidate cached state, and allow reindex of unchanged documents afterward. |
| DATA-4 | C / P1 | `memory/src/retriever.rs::new`, `index_file`; `vector_store.rs::save_to_disk` | Corrupt index becomes empty while SQLite hashes survive; same-hash documents then skip. Disk save truncates target directly. Implement recoverable generation/atomic-save semantics. |
| DATA-5 | C / P1 | `memory/src/retriever.rs::index_file` | Document ID derives from content hash, although paths are unique records. Identical-content paths collide; empty-file updates return before removing old chunks. Use path identity and handle empty/deleted files deliberately. |
| DATA-6 | V / P0 | `api/src/chat.rs` global context manager; `bridge.rs::export_bridge_debug_log` | Concurrent streams switch a global active session; debug export chooses the latest snapshot without a session key. Reproduce cross-session writes/exports and isolate stream context. |
| RAG-1 | C / P0 | `memory/src/embedder.rs::embed_batch` | Production failure returns hashed word/trigram vectors as successful embeddings. Remove silent substitution; retain fake vectors only in injected tests. |
| RAG-2 | C / P1 | `CpuEmbedder::default_cpu`, config `embedding_server_port`/`embedding_model_file` | HTTP endpoint client exists, but no managed CPU embedder startup was found. Factory ignores configured embedding port/model. Implement lazy CPU-only lifecycle and health/error reporting. |
| RAG-3 | C / P1 | `embed_batch`, `RagPipeline::index_file` zip loop, TurboVec header | No complete response-count/index/dimension/finite-value validation or embedding identity in persisted index. Prevent partial embedding writes and cross-model/vector-space mixing. |
| GPU-1 | C / P0 | `daemon/src/resource.rs::poll_gpu_vram` | Per-process memory `Unavailable` maps to 0, and external usage becomes total-minus-zero. Unknown own allocation is not measured zero. Use partial-availability fields and conservative policy. |
| GPU-2 | C / P1 | `api/src/settings.rs::estimate_vram_usage`; `core/src/context/budget.rs` | Fixed 2680 MB weights and conflicting 50/80 MB-per-1K formulas; limit uses total capacity and clamps to at least 4K even when no budget remains. Replace universal “safe” claims with model-aware, unavailable-aware preflight. |
| GPU-3 | C / P0 | `core/src/process.rs::ProcessRegistry`; `engine.rs::GenerationGuard` | Activity uses one boolean; nested/overlapping guards can clear it prematurely. Lifecycle checks and admission are not atomic. Replace with coordinated leases/counting. |
| GPU-4 | C/V / P0 | `sleep_wake.rs::wake`, `process.rs::is_alive`, `engine.rs::load` | Transition flag is not cancellation-safe; wake waits then may return based on logical flags. Liveness is cached rather than polled; multiple startup owners exist. Consolidate lifecycle and test concurrency/crash cases. |
| GPU-5 | D / P1 | `sleep_wake.rs` timing test; `api/src/system.rs` 2000ms polling | Mock “sub-10ms” test allows <50ms; three polls take seconds. Process termination, pressure detection, health-ready, first token, and VRAM reuse are different measurements. |
| GPU-6 | C / P1 | `sleep_wake.rs::start_watchdog` | `GamingDetected { gpu_util_pct: 90 }` is fabricated event data. Use observed values/trigger reason, including memory-only triggers. |
| CTX-1 | C / P1 | `api/src/chat.rs`, `assemble_context(300)` | GUI budgets fixed tool overhead instead of current native+MCP schemas. CLI already derives schema overhead; unify. |
| CTX-2 | C / P1 | `ContextManager::get_context_stats` | Counts whole-branch messages/skills/summaries, not necessarily the actual sliding-window request; builds native-only tool schemas. Label stored vs sent context and report actual assembly. |
| CTX-3 | C/V / P1 | `core/src/context/summarizer.rs` | Raw `[..600]` can split UTF-8; direct summary HTTP bypasses lifecycle guard; summarizing flag is acquired inside spawned task and reset only on normal completion. Harden string boundaries and task ownership. |
| CTX-4 | K / P1 | `token_counter.rs`, `summarizer.rs` | Token estimates and extractive summary fallbacks can be useful. Retain with provenance/error state; do not report estimates as measured or extraction as successful LLM summarization. |
| MEM-1 | C / P1 | `ContextManager::assemble_context`; `flutter/lib/main.dart` fresh session boot | Session persistence exists; a dedicated cross-session preference-learning loop was not found. Implement explicit durable memory first, then opt-in candidate learning. |
| KEY-1 | C / P1 | `flutter/lib/data/services/hotkey_service.dart`, `main.dart::build`, `flutter/windows/runner` | HotkeyService is unreferenced; no OS global registration found; main handles focused Ctrl+D/Escape only. Implement real summon registration. |
| KEY-2 | C / P1 | `settings_dialog.dart::_buildAdvancedTab`, hotkey config fields | UI displays global hotkey labels; event logic hardcodes combinations and ignores stored values. Wire parsing/registration/settings transaction or clearly display a fixed supported key. |
| JOB-1 | C / P0 | `tools/src/schedule.rs::compute_next_run_at` | “cron” reads only first two numeric fields and ignores the rest; unsupported input succeeds as +3600 seconds. Implement valid five-field cron or reject unsupported expressions before persistence. |
| JOB-2 | C / P0 | `daemon/src/scheduler.rs::execute_agent_prompt` | Approval callback is always true; scheduled prompt can execute arbitrary mutating tools. Scheduling a prompt must not silently grant unlimited future permissions. Persist a bounded policy. |
| JOB-3 | C/V / P1 | same function; `evaluate_due_tasks` | Native tools only (no configured MCP); no persisted conversation context; results only returned to run status; sleep/postpone failures ignored. Define durable run results and expose partial failures. Inspect duplicate execution across processes. |
| JOB-4 | V / P1 | `daemon/src/windows.rs::show_tray_notification` | Spawns a short-lived PowerShell NotifyIcon and discards spawn errors; reminder reports displayed unconditionally. Verify delivery lifetime, return acceptance/error, and isolate notification tests. |
| SKILL-1 | C / P1 | `api/src/skills.rs::SkillCatalog::install_skill` | Writes only manifest.json then says installed. Appears superseded by bridge/tool route: confirm consumers and delete dead API, rather than implementing another installer. |
| SKILL-2 | C / P1 | `SkillManifest::assess_risk`, `scan_skills`, Flutter skill dialog | Risk heuristic returns `verified=true`; manifest.json can self-assert verification. Distinguish declared permissions, estimated risk, and independently established provenance. |
| SKILL-3 | C / P0 | `tools/src/skills.rs::SkillInstallTool::execute` | Unvalidated `skill_name` joins destination; only root SKILL.md downloads; arbitrary direct URL is rewritten except GitHub raw; creates destination before validation. Add containment, typed source handling, validation, atomic installation, and explicit single-file limitations. |
| SKILL-4 | V / P1 | Flutter `installSkill`; `install_bridge_skill`; global `SKILL_STORAGE` | Flutter passes `installPath ?? name` as download source, conflating installed path with repository source. Global registry refresh makes isolated tests suspect. Separate source identity and storage instance. |
| TRUST-1 | D / P1 | `search_graph/ranker.rs`, `tools/deep_search.rs`, trust UI | “Verified findings/answers” are ranked snippets, not fact checks; `totalRatings` is shown as “verified citations.” Correct all surfaces and preserve citations. |
| TRUST-2 | C / P1 | `trust/bayesian.rs`, `trust/store.rs::record_rating` | Smoothed score is reused as raw score mass and prior added again on each rating. Store sufficient statistics or weighted posterior state; add batch-vs-incremental equivalence test. |
| TRUST-3 | K/V / P2 | `trust/seeds.rs`, `search_graph/providers.rs` | Curated domain priors and provider-rank relevance constants are heuristics, not fabricated measurements if labeled. Document provenance; test whether ranking helps rather than presenting confidence as truth probability. |
| TEST-1 | V / P0 | failed API/tools tests listed above | Isolated passes do not clear failures. Reproduce state-order, shared registry, parallel DB schema initialization, and fixture dependencies; capture actual error text. |
| TEST-2 | C/V / P0 | native bridge test; daemon lifecycle/notification tests; fixed temp paths | Test suites can discover real config, start daemon paths, show notifications, use localhost embedding services, and collide on deterministic temp names. Inject roots/clock/OS/transport. |
| TEST-3 | C / P1 | `scripts/check_bridge_boundary.ps1` | Scans one Dart file only. Expand to handwritten production Dart and classify allowed OS presentation integration; do not ban all filesystem access indiscriminately. |
| PKG-1 | C / P1 | `scripts/build_release.ps1` | Missing critical artifacts often warn and still end in “Build Complete”; model folders are empty; copies development config wholesale. Add artifact manifest/preflight and truthful first-run setup. |
| PKG-2 | C / P1 | `scripts/install_service.ps1` | Looks in development build paths while portable package puts executables at root; enables both Task Scheduler and Run key by default. Fix layout detection and one startup owner/idempotence. |
| PKG-3 | V / P1 | startup entry points; SearXNG URLs/scripts | Confirm single-instance protection and headless/minimized support for chosen executable. No managed SearXNG bootstrap found in inspected scripts; surface missing optional service and document supported setup. |
| PKG-4 | C/V / P1 | `package_msix.ps1`; FRB generator warning | Default publisher is an example identity; development self-signing must not imply public trust. Verify signing failure propagates. Resolve generator/runtime versions from actual lockfiles without blind upgrades. |
| DOC-1 | D / P1 | README, AGENTS, old plan, CLI banner, prompt, settings | “100% local/all data stays,” complete mock removal, absolute timing/idle CPU/VRAM promises, LanceDB description, placeholder clone URL, and historical test totals need explicit current scope. |
| DOC-2 | C / restricted | tracked `rust/crates/api/data/logs/last_inference_dump.json` | Known captured runtime data. Do not read or delete in this work. Keep cleanup a separate explicit data decision; existing ignore rules do not untrack files. |
| KEEP-1 | K | `resource.rs` mock snapshot, `mcp-client/transport.rs::MockMcpTransport`, `process.rs::mock` | Test-only mocks are legitimate. Confirm feature gates and release dependency graph; preserve deterministic behavior tests, remove misleading benchmark naming. |
| KEEP-2 | K | Flutter theme/layout constants, generic truncator, search-provider fallbacks, skill-directory fallback | Design constants and real fallback routes are not production mocks. Preserve unless they claim nonexistent measurements or bypass policy. |

## Current disposition map

This maps all 46 original IDs to the new cards. Initial entries are scope/status, not completion certificates. On completion, append the implementation commit and named regression/check to the relevant row; P05 reconciles every row. Read current source before searching retired anchors above. Rust owner paths abbreviated above resolve beneath `rust/crates/`.

| ID | New tasks | Current disposition / final evidence |
|---|---|---|
| NET-1 | R03, R04, S03 | Reopened: cached MCP/current policy. |
| NET-2 | R03, R04, K02 | Reopened: direct routes and redirects. |
| DATA-1 | R09 | Baseline `886f8da`, strengthened by the R06–R09 confirmation correction: operation leases, atomic first initialization/save, per-run daemon ownership and active-store trust routes. See FINDINGS.md for permanent regressions. |
| DATA-2 | R10, S02 | Persistent store retained; panic/error handling reopened. |
| DATA-3 | P05 | Exact cache artifact and R06 publication-lock coverage retained; release residue audit remains. |
| DATA-4 | R05-R07 | Baselines `3ed14f0`, `474b7db`, `f8a4a94`; confirmation correction requires complete coverage for dirty recovery and lets stale observers resume after another owner recovers. Partial rescans preserve the artifact and recovery flag. Release residue audit remains. |
| DATA-5 | R01 | Path IDs/empty updates retained; literal scoped cleanup reopened. |
| DATA-6 | C02, C03, C05 | C02 stream/session isolation resolved in `9aa32fe`; session-correct diagnostics (C03) and owned cancellation (C05) remain. |
| RAG-1 | P05, P07 | Production pseudo-vectors removed in D; verify release exclusion remains. |
| RAG-2 | R09, R12, P04 | Baselines `b715f48`/`886f8da`; confirmation correction validates cached fingerprints before/after child loading and retains runtime admission during work. Missing-at-construction and same-path replacement fail safely. Lifecycle cleanup/status and setup remain R12/P04. |
| RAG-3 | R12 | Boundary validation, complete identity-rebuild coverage and model identity resolved by `f8a4a94` and `b715f48`; cleanup/status closure remains. |
| GPU-1 | R11 | Partial telemetry retained; verify propagation. |
| GPU-2 | R11 | Budget/model argument correctness still required. |
| GPU-3 | R02, R11, C04, C05 | Counted leases retained; cancellation closure required. |
| GPU-4 | R02, R11, R12 | Unload cancellation reproduced. |
| GPU-5 | P06, P07 | Truthful claims plus later user measurements. |
| GPU-6 | R11, P05 | Observed trigger fix retained; audit no fabricated status. |
| CTX-1 | C01 | Actual enabled schema accounting. |
| CTX-2 | C01, M02 | Sent-window and memory accounting. |
| CTX-3 | C04 | Owned Unicode-safe summary jobs. |
| CTX-4 | C01, C04, P05 | Retain estimates/extraction with truthful provenance. |
| MEM-1 | M01, M02, M03, M04, M05 | Explicit memory, scopes, management, reviewed learning, backup restore. |
| KEY-1 | U01, P03 | OS registration/single instance. |
| KEY-2 | U01, U02 | Persisted active bindings and settings. |
| JOB-1 | S01 | Real cron and clock semantics. |
| JOB-2 | S03 | Bounded persisted permission policy. |
| JOB-3 | S02, S03, S04 | Durable claims/results/runtime ownership/UI. |
| JOB-4 | S04 | Owned notifier and honest submission status. |
| SKILL-1 | K01 | Retire manifest-only installer. |
| SKILL-2 | K03 | Provenance/risk separation. |
| SKILL-3 | K02 | Contained staged complete installation. |
| SKILL-4 | K01, K03 | Source/path/registry/UI consistency. |
| TRUST-1 | T02 | Ranked sources, not verified assertions. |
| TRUST-2 | T01 | Sufficient statistics and migration. |
| TRUST-3 | T01, T02 | Retain honest heuristics/priors. |
| TEST-1 | P07 | A/f61d728 retained; confirmation suites pass; guard regressions. |
| TEST-2 | P01, P07 | A isolation retained; new tests stay isolated. |
| TEST-3 | P01 | Expand architecture gate. |
| PKG-1 | P02, P04 | Artifact integrity and real setup. |
| PKG-2 | P03 | Portable single startup mechanism. |
| PKG-3 | P03, P04 | Single instance/writable root/optional dependencies. |
| PKG-4 | P01, P02, P06 | FRB compatibility and truthful distribution metadata. |
| DOC-1 | U02, M05, P05, P06 | Current claims reconciled after actual implementation, including usable backup restoration. |
| DOC-2 | P02, P05, P06 | Protected: no read/delete; exclude from package. Cleanup not authorized. |
| KEEP-1 | P01, P05 | Retain useful isolated doubles, absent in ordinary release. |
| KEEP-2 | P05 | Retain actual fallbacks/design values; no fake success. |
