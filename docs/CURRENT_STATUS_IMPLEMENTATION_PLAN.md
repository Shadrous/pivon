# Current-status remediation and completion plan

Status: **implementation in progress; Packets A through D complete; Packet E deterministic slice complete with live gates pending; Packet F next**. Prepared 2026-09-05 for **GPT 5.6 Luna, High reasoning**.

This is the active implementation handoff. It supersedes the execution checklist in `STALE_CODE_IMPLEMENTATION_PLAN.md`; that document records an earlier remediation slice, not proof that the current product is complete. Scope is correctness, truthful behavior, completion of existing promises, and reproducible verification. Competitive strategy and new unrelated features are out of scope.

## 1. Worker instructions: read this first

1. Read `AGENTS.md`, this section, the inventory, and only the next work packet. Read the applicable language skills before code edits. Do not reread the entire repository or prior conversation.
2. Baseline at audit: branch `codex/stale-code-remediation`, commit `d747d0d`, clean tracked tree. Check the actual current state before starting; preserve subsequent user work. This plan does not require reverting or recreating that branch.
3. Work on **one packet at a time**, in dependency order below. A packet may require several commits. Do not attempt the whole plan in one large patch. Do not delegate or create other tasks unless asked.
4. Rust owns configuration, policy, inference, lifecycle, storage, and domain logic. Flutter owns presentation and UI interaction. Windows runner code may own OS event delivery. Generate FRB bindings using the existing generator; never edit generated glue by hand.
5. No production success substitute: failures, unsupported operations, and unavailable measurements must remain distinguishable from success. Do not remove useful capabilities merely to make a grep check pass.
6. Test doubles are expected in deterministic tests. Keep them private/test-scoped; replace production substitutes with real owners and explicit errors. Do not download models, run live hardware tests, or contact public APIs from default unit tests.
7. Never inspect or erase protected conversation/log/model data to debug a test. All destructive verification uses a unique test-owned temporary root. Validate resolved paths before recursive Windows operations. Keep inference under the project's 3.5 GB VRAM budget and embeddings on CPU.
8. Run the smallest relevant check while iterating. Run the affected crate suite at packet completion; use the full gate for shared-contract changes and final completion. Do not repeat expensive FRB generation/release builds for ordinary Dart presentation edits without a bridge change.
9. Update the ledger at the end of this document with exact evidence and the next packet. Update `AGENTS.md` when contracts/status change. Commit verified changes using Conventional Commits as required by repository instructions. Stage explicit paths; exclude generated glue, user data, runtime output, and unrelated edits.
10. If a hardware/manual gate cannot run, complete the deterministic portion, mark **live verification pending**, and proceed to independent work. Do not replace the gate with a mock or claim completion. Ask only when a genuinely unresolved product decision blocks the next step; defaults are specified below.

### Suggested prompt to start the worker

> Implement the next incomplete packet in docs/CURRENT_STATUS_IMPLEMENTATION_PLAN.md using GPT 5.6 Luna on High. Follow AGENTS.md and the plan's fixed decisions, preserve user data, and work sequentially. Read only the packet's listed owners plus necessary callers. Implement, test, update the ledger/contracts, and commit the verified packet. Report completed inventory IDs, exact checks, remaining live gates, and the next packet. Do not mark the full plan complete or launch live GPU benchmarks merely because unit tests pass.

### Evidence baseline (previous review, not rerun for this document)

- `scripts/test_flutter.ps1`: generated bridge, built release API DLL, **37 Flutter tests passed**. Generator emitted a Dart/Rust dependency-version warning; investigate before treating the toolchain as reproducible.
- `dart analyze`, workspace clippy with `-D warnings`, and `scripts/check_bridge_boundary.ps1`: passed.
- Workspace Rust test run: API `search::tests::test_search_knowledge_base_empty_query` failed at `res.is_ok()`; run excluding API: tools `skills::tests::test_skills_reader_fuzzy_language_match` failed at a description assertion. **Both passed in separate isolated reruns.** Root causes remain unproven; do not describe them as fixed or simply increase timeouts.
- No fresh live inference-quality, global-hotkey, GPU-unload, cold-start, gaming-impact, or clean-install acceptance run was performed.

## 2. Inventory: defects, substitutes, and claims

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

## 3. Fixed decisions and boundaries

- **Offline means application-enforced network policy, not an OS firewall.** Keep loopback inference/embeddings available. With internet disabled, block app-controlled public HTTP, online skill operations, remote endpoints, and default unrestricted shell/MCP execution. Allow local skill discovery and pure local native tools. Unknown external executables are not assumed offline-safe. If unrestricted tool execution is enabled separately, clearly report that strict offline enforcement is unavailable; never advertise network isolation that is not enforced. Do not implement command-string blocklists as a network sandbox.
- **One configured runtime context:** resolve data/model/service paths once; supply tools with shared RAG/store/policy owners. Avoid a broad dependency-injection framework. Production convenience constructors cannot silently choose CWD data or memory-only stores.
- **Separate foreground UI activity from model use:** cancellation, summarization, scheduled work, and embedding work have identifiable owners. Lifecycle decisions must wait for relevant active leases. Do not serialize unrelated file reads to solve inference ownership.
- **Default durable memory is explicit:** user-requested remember/update/forget operations, editable records, source links, and bounded cross-session injection. Automatic extraction is separately opt-in and produces inspectable candidates; no screen surveillance or model fine-tuning is part of this plan.
- **Model-aware safety:** the 3.5 GB active inference budget remains a constraint, not a reported measurement. Unsupported or uncalibrated model configurations may use conservative CPU fallback or reject GPU load with an explanation. An arbitrary GGUF cannot inherit the default model's verified VRAM claims.
- **Truthful status:** distinguish attempted, accepted, completed, measured, estimated, unavailable, and failed where users make decisions. Do not add seven-state DTOs to every field unnecessarily; use small enums/options at the affected boundary.

## 4. Work packets

Order: **A → B → C → D → E → F → G → H → I → J → K → L**. Local deterministic portions can complete before hardware-dependent gates. Each packet lists the main owners; callers/tests may need narrow updates. `core/src` etc. below mean `rust/crates/<crate>/src`.

### A — Reproducible tests and honest status baseline

IDs: TEST-1, TEST-2, KEEP-1, DOC-1. Owners: failing tests, API settings/chat initialization, skills registry, daemon notification/lifecycle tests, `flutter/test/native_bridge_test.dart`.

1. Reproduce the two failures with the workspace feature set, both alone and together. Add assertion error context first (`expect` with underlying error rather than `is_ok()`); do not edit behavior to satisfy an unknown failure.
2. Replace fixed temporary paths with unique per-test roots whose cleanup owns only those paths. Inject explicit config/store into tested operations. Avoid process-wide environment changes inside parallel tests. Integration executables can set their test root before initialization.
3. Skill lookup should operate on the reader's own discovered snapshot or an injected registry. Tests using custom paths must not replace a production singleton used by another test. Verify fuzzy lookup metadata and full body separately.
4. Remove default-suite requirements for installed user skills, running embeddings/SearXNG, real notifications, active GPU, or populated user databases. Keep native DLL smoke coverage in its own isolated-root test process; make API/daemon constructors usable without automatically starting the scheduler during read-only unit tests.
5. If DB startup contention is reproduced, handle actual SQLite initialization/transaction ordering. A test-wide global lock is not a substitute for fixing production multi-process initialization.
6. Record historical claims as historical. Establish a live test gate separate from unit tests; leave actual hardware metrics pending.

Acceptance: both regressions pass in the same workspace run; run the affected suites several times as a bounded flake reproduction check (e.g. five), then stop. No public-network traffic, notifications, registry writes, or user-data writes are required. Test doubles remain unavailable in ordinary release builds; inspect Cargo feature use, not only `cfg(test)` text.

### B — Configured storage owners and correct deletion/recovery

IDs: DATA-1 through DATA-5, DATA-2 scheduler portion. Owners: `tools/lib.rs`, `tools/rag.rs`, `tools/schedule.rs`, `memory/retriever.rs`, `memory/metadata.rs`, `memory/vector_store.rs`, `api/search.rs`, `api/export.rs`, native tool construction in CLI/API/daemon.

1. Introduce one small Rust runtime-services constructor accepting resolved config, metadata store, shared RAG owner, and policy. Keep core/daemon dependency directions valid. Supply the same RAG Arc to index/search tools and API routes for a runtime instance.
2. Remove implicit CWD database selection from application call sites and silent persistent-to-in-memory fallback. Propagate storage errors through fallible construction; native schema enumeration should not open databases or start services.
3. Correct cache wiping to the exact owned `.tvec` index and any explicitly declared metadata sidecar. Invalidate the active in-memory index and indexing generation; unchanged documents must re-embed after a wipe. Keep source files, conversations, models, and unrelated files intact. Propagate deletion errors instead of returning an incomplete success count.
4. Use stable normalized-path document IDs (or existing durable IDs), with content hash only for change detection. Migrate existing records without losing source associations. Test two identical files at different paths and one file changed to empty. Define deleted-file cleanup during explicit rescan, not opportunistic removal of arbitrary user files.
5. Save indexes via same-directory temporary files and a Windows-compatible atomic replacement; include version/generation metadata. Do not pretend SQLite and a file save are one transaction. Use a committed generation marker and mismatch detection/rebuild state so a crash between them is recoverable.
6. A missing/corrupt/stale index must invalidate hash-based skip eligibility or report rebuild-required. Do not quietly create an empty searchable index with valid-looking SQLite hashes. Serialize index writes and inspect cross-process ownership; a single-process Arc alone does not protect CLI and GUI concurrently.

Acceptance: change CWD without changing configured data; index then search through CLI-equivalent/API-equivalent routes; wipe then reindex same text; identical-content files; empty update; corrupt/missing index; interrupted save recovery; failed DB open. All use temporary roots. No destructive test uses `data/`.

### C — One network and execution policy

IDs: NET-1, NET-2; foundations for JOB-2/SKILL-3. Owners: Tool trait/dispatcher, engine execution, API search/skill routes, MCP startup/cache, HTTP-owning tools.

1. Add small capability metadata for local-only, public-network, and unrestricted external execution; `is_mutating` is a separate concern. Argument-dependent routes such as `find_skills(search_online=false)` must retain their local mode.
2. Put enforcement in the common execution/service boundary and filter offered schemas for usability. Test direct dispatch/API calls; callers cannot bypass enforcement by supplying raw tool names or reusing cached tools.
3. Validate configured inference/embedding endpoints as loopback for local-only mode. Enforce public HTTP policy on redirects and service endpoint changes. SearXNG on loopback still performs an online search and must be blocked when internet is disabled.
4. Apply policy at MCP initialization as well as tool dispatch. Unknown stdio programs can access the internet during startup; do not launch them in strict offline mode merely because transport is local. Surface blocked status rather than empty-success discovery.
5. Recheck policy at each tool execution so a settings change affects subsequent work; define cancellation of pending network requests. Preserve explicitly granted permissions without interpreting one approval as permanent global consent.
6. Update README/settings wording to “local inference and storage; optional online tools,” with an accurate description of the offline control.

Acceptance: offline chat, time, file reads and local skill listing work; deep search, online finder/install, direct API search, remote inference config, and unknown external programs cannot start through app routes. Inject transports that count requests and assert zero. Include cached MCP/config-toggle tests and an online positive case.

### D — Real embeddings and consistent RAG identity

IDs: RAG-1 through RAG-3. Owners: `memory/embedder.rs`, RAG factory, config, process lifecycle service, bridge/settings status. Depends on B/C; coordinate lifecycle interfaces with E without creating a second unowned GPU process.

1. Replace unconditional hash fallback with a typed unavailable/protocol error. Inject an embedding trait or narrow client seam for deterministic tests; move hash fixtures behind test scope if still useful.
2. Implement lazy managed embedding server startup using configured model and port, explicit CPU offload (`-ngl 0`), embedding mode, loopback bind, bounded readiness timeout, cancellation, and cleanup. Check actual vendored binary flags using its help/version, not guessed flags. Missing model is a visible setup error; do not download silently.
3. Own embedder process separately from the GPU inference process but under the same application lifecycle. Query a compatible preexisting endpoint only with a validated identity/ownership policy. Do not assert CPU-only execution based solely on port 8081.
4. Validate response length, unique contiguous indices, dimension, finite values, nonempty/valid vectors, and normalization policy before committing any document. Ensure model-specific query/document prefixes or task settings are correct for the chosen embedding model, checked against its official model card during implementation.
5. Persist fingerprint: embedding model identity/version or hash, dimension, preprocessing/task conventions, and quantization/index version. Existing indexes without identity are legacy/unverified: request explicit rebuild, preserve originals until successful replacement, and never mix with new vectors.
6. Expose indexing progress, per-file failures, and backend availability. “Completed” with skipped failures must report partial success. Respect configured chunk size/overlap instead of default construction.

Acceptance: timeout/500/malformed/count mismatch/dimension mismatch/NaN tests; endpoint switching requires rebuild; failed embedding leaves previous document intact; configured port/model used. Opt-in live test indexes a tiny fixture using real nomic CPU embeddings and verifies relevant paraphrase retrieval. Record CPU process arguments and available GPU observations; do not claim 0 GPU bytes if unavailable.

### E — Lifecycle, partial telemetry, and hardware admission

IDs: GPU-1 through GPU-6; related DATA-6 concurrency. Owners: `core/process.rs`, `core/engine.rs`, `daemon/sleep_wake.rs`, `daemon/resource.rs`, API status/settings, bridge DTOs, Flutter hardware/settings views.

1. Replace `set_generating(bool)` with RAII counted leases or a central admission controller. Count all inference work including nested calls, scheduler, and summary requests. Sleep must acquire lifecycle exclusion and atomically reject/defer while leases exist. Never hold a synchronous mutex across `.await`.
2. Make startup/sleep one coordinated state machine: unloaded/loading/ready/unloading/failed. Prefer async mutex + notifications over independent atomic flags and polling loops. Multiple wake callers await one result. Cancellation/error always releases transition ownership; child processes cannot be orphaned.
3. Check actual process exit/health and distinguish alive from ready. Adopt only the configured process with sufficient executable/endpoint identity, accounting for PID reuse; do not kill unrelated listeners. Unify `InferenceEngine::load` and daemon wake. State reads cannot report unloaded merely because `try_lock` failed.
4. Represent total-GPU and own-process memory availability separately. If own allocation is unknown, external allocation is also unknown, not total-minus-zero. Clear debounce on failed samples, and avoid presenting unattributed utilization as confirmed gaming. Return observed trigger data instead of fixed 90%.
5. Replace fixed-weight estimators with supported-model metadata/calibrated estimates, actual free capacity, explicit overhead reserves, and configured active-budget ceiling. Zero feasible budget means no GPU admission, not a 4K minimum. A model file's size is only an estimate; running allocation is not pure model weight. Do not apply Q4/Q8 cache estimates if process arguments do not actually select that cache mode.
6. Expose estimated vs measured and sampling time/error. Replace “100% GPU VRAM freed,” “Wake Up (<1s),” and permanent sub-10ms labels with actual state/measurement. Scope recovery to the app's allocation, not memory held by Windows/games.
7. Rename mock timing tests to lifecycle-state tests. Define separate hardware measurements in L; never tune thresholds by weakening an assertion until it passes.

Acceptance: overlapping/nested leases, simultaneous wakes, cancelled startup, process crash, failed kill, stale flag, unrelated listener, missing per-process VRAM, GPU capacity below model need, and config/model swap. Use fake processes/clock for deterministic tests. Live validation remains separate.

### F — Accurate context and safe stream/session ownership

IDs: CTX-1 through CTX-4, DATA-6. Owners: API chat/debug bridge, context manager/sliding window/budget/token counter/summarizer, engine cancellation and tool loop, CLI assembly.

1. Derive tool overhead from exactly the registered/enabled native+MCP schema snapshot. Sort definitions deterministically. Share calculation between CLI/GUI; remove `assemble_context(300)` and schema construction that instantiates storage-backed tools for telemetry.
2. Return actual assembled partition totals alongside assembly. Distinguish history size from sent-window tokens; count only included skills/summaries. Mark heuristic counts as estimates and account for chat framing/generation reserve. Do not sum all historical summaries and call it the current prompt.
3. Bind each stream to an immutable session/branch identity throughout persistence and callbacks. The simplest acceptable first implementation is explicit single-active-chat admission with a useful busy error; otherwise use per-session state. Do not let a background scheduler/summary inherit the foreground active session.
4. Key debug snapshots by stream+session. Exporting session A cannot append session B's active reasoning. Bound retained diagnostic memory and clear the intended snapshot only after successful export. Preserve debug-off behavior.
5. Use UTF-8-safe truncation for previews. Claim the summarization job before spawning; release on cancellation/error. Run inference through E's lease owner; refresh model/config when it changes. Keep extractive fallback only with method/provenance status. Do not delete original messages because summary generation failed.
6. Inspect cancellation while JoinSet tools run, not only while waiting for model/approval. Cancel/await owned work and report externally irreversible work accurately; no orphan writes after a “Cancelled” event. Add only bounded mechanisms needed for the existing tools.

Acceptance: large MCP schema changes prompt budget; sliding-window partitions equal the sent request; two sessions cannot cross-write/export; Unicode near 600-byte boundary; summary cancellation/error restores state; tool cancellation does not fabricate completion. Test request/stream outputs rather than internal struct equality only.

### G — Scheduling that means what it says

IDs: JOB-1 through JOB-4; DATA-2. Owners: tools scheduling parser, daemon scheduler/windows notification, metadata scheduled tasks/run records, API and Flutter task display. Depends on B/C/E/F.

1. Use a maintained cron parser compatible with the promised five-field syntax; verify semantics in official documentation. No expression-to-hour fallback. Reject invalid/unsupported expressions, zero interval, overflow, and inappropriate past one-shot times before persistence. Inject a clock; define local timezone, DST ambiguity and missed-run behavior explicitly (default: one catch-up run, then next future occurrence; no unbounded replay).
2. Persist run identity/status/result/error independently of the task's recurrence fields. Claim due work atomically so two app instances cannot execute the same run. A restart must not blindly replay an uncertain non-idempotent OS command; mark interrupted/needs-review instead. Test recurrence and max_runs consistently.
3. Replace `|_t, _a| true` with a persisted bounded permission policy. Default scheduled agents may use approved local reads; undeclared mutations/unrestricted tools become needs-approval/deferred, not silently permitted. A scheduled `system_command` authorizes the exact stored command and schedule, not arbitrary future generated shell commands. Display that distinction at creation.
4. Use the common tool/services factory, network policy, and configured MCP rules. Persist transcript/result and expose a place to inspect it; do not report an empty callback execution as useful delivered work.
5. Restore prior lifecycle state rather than always sleeping a model another user is using. Record sleep/postpone/persistence errors. Schedule polling should use live updated config and proper cancellation.
6. Replace fire-and-forget notification reporting with an OS notifier seam that can report acceptance/failure. Ensure the Windows notification object lives long enough. “Notification submitted” is the strongest claim available without actual display acknowledgment. Tests inject the notifier.

Acceptance: cron `*/5`, weekday restrictions, invalid expressions, DST edge, zero interval, missed run, restart, two schedulers, denied mutation, network off, wake failure, result persistence, notification failure. No test powers off/reboots the machine or registers real recurring OS actions.

### H — Skill installation and provenance

IDs: SKILL-1 through SKILL-4. Owners: tools skill discovery/install/registry, API skill catalog/bridge, Flutter skill models/repository/dialog.

1. Trace all installer consumers. Delete the manifest-only API if superseded; otherwise route it through the actual installer. Do not leave two functions with incompatible meanings of installed.
2. Separate `source` (repository/ref/URL), `install_path`, and display name. Installed local directory is not a download URL. For existing installed entries, offer inspect/update only when source metadata exists; do not invent a repository from the name.
3. Validate source types and destination names. Reject absolute names, separators, `..`, reserved/invalid Windows names, symlink escapes, and overwrite collisions. Resolve containment under a task-selected skill root before writing. Honor network policy and bounded download size/time.
4. Download to temporary staging, validate SKILL.md/frontmatter/content, record source/ref/hash, then atomically install. Empty/error HTML cannot be installed as a skill. Failure must leave prior content untouched and no phantom installed directory.
5. Support explicit single-file skills first. If referenced local resources are absent, label incomplete and reject installation as ready-to-use. Repository package installation should include the selected skill directory/resources without executing scripts. Do not treat a repository of many skills as one root SKILL.md.
6. Replace bool verification inference with honest provenance status. Self-authored `verified: true` is untrusted metadata; low estimated risk does not prove safety. Preserve declared permissions separately and show missing permissions as unknown, not “none required.” Refresh only the appropriate registry instance after success.

Acceptance: valid single-file skill, nested package/resources, bad HTML, no SKILL.md, traversal/absolute path, offline request, failed update, existing install without source, self-asserted verified flag, and deterministic concurrent discovery tests.

### I — Search quality and trust semantics

IDs: TRUST-1 through TRUST-3. Owners: trust schema/store/bayesian, search providers/fanout/ranker, deep-search schemas, Flutter trust badges/settings.

1. Replace “verified citations” with “ratings” or the exact underlying quantity; rename results as sources/findings ranked by domain reputation. Do not label search snippets as independently checked assertions.
2. Correct Bayesian updates: persist raw rating sum/count with one prior, or equivalent sufficient posterior statistics. Existing smoothed scores cannot reconstruct historical raw ratings exactly. Migrate by preserving the current score as an explicitly labeled legacy prior; do not invent historical individual ratings. Keep curated seed prior strength separate from user-feedback count.
3. Update atomically in SQLite so concurrent ratings do not overwrite each other. Reject nonfinite/out-of-range data at boundaries, normalize domains consistently, and preserve user feedback during ordinary startup.
4. Surface per-provider failures/partial results so “no findings” differs from all services down. SearXNG local endpoint availability is not proof that the search stayed offline. Keep genuine DuckDuckGo/Wikipedia fallbacks under C's policy.
5. Keep current relevance heuristics labeled; do not add another reranker/model just for completeness. Add a small curated query/result evaluation fixture to assess ranking changes. A domain score does not establish truth probability for an individual claim.

Acceptance: incremental updates equal batch calculation, result order independent of rating insertion order where intended, migrated score preserved, concurrent updates retained, displayed rating counts match data, provider outage reported, URLs/citations survive wording changes.

### J — Real global hotkeys and coherent settings

IDs: KEY-1, KEY-2; part PKG-3. Owners: Windows runner message loop/channel, Flutter main/window service/hotkey service, persisted config/settings.

1. Implement Windows `RegisterHotKey`/`WM_HOTKEY` through the existing native window integration if suitable. Prefer the narrow existing channel over a second application backend. Verify official Windows semantics before implementation.
2. Parse persisted supported combinations into modifiers/key code; register summon when the app starts, including minimized startup. Route event to restore/show overlay and request focus. Unregister on exit. Report conflicts or denied registration visibly.
3. Hotkey changes are transactional: register replacement successfully before persisting/displaying it as active, or restore the prior binding. Keep configured vs active state distinguishable on failure.
4. Decide dock scope explicitly: default is app-local Ctrl+D, summon is global. Keep the existing config values authoritative and use honest labels. Remove unused HotkeyService if its logic is replaced; no second hardcoded matcher remains.
5. Handle duplicate app launches by forwarding summon to the existing instance or refusing with a clear result; coordinate with K's startup configuration. Do not steal focus periodically or imply exclusive-fullscreen overlays work without a live test.

Acceptance: deterministic parser/registration-failure/channel tests; manual Windows check from Notepad/browser, minimized app, changed binding, conflict, quit/restart, and second launch. In-game/fullscreen behavior is separately documented as tested or unsupported.

### K — Packaging, first run, and documentation truth

IDs: PKG-1 through PKG-4, DOC-1, TEST-3. Owners: release/install/uninstall/MSIX scripts, config template, README/AGENTS, boundary script, startup UI.

1. Validate canonical distribution path containment before any cleanup, including malicious/accidental absolute OutputDir/version traversal. Fail when required GUI/CLI/DLL/runtime/config artifacts are missing or incompatible. Skip-build switches must validate preexisting artifacts rather than allow incomplete success.
2. Build from an explicit distributable config template/allowlist. Do not package locally edited user prompts, absolute user paths, credentials, or MCP commands from development config. Models remain external unless a separately authorized distribution policy says otherwise.
3. Resolve portable-root executables before development paths in installer; default to exactly one startup registration. Make install/uninstall idempotent and restrict removal to app-owned entries. Check `--minimized` is supported by the actual chosen executable. A logon task is not a Windows Service; name it accurately.
4. First-run status must identify inference model/runtime, embedding model/service, SearXNG, and optional MCP dependencies independently. Local chat remains usable with optional search/RAG unavailable. Provide real setup instructions; no “ready” label based on directory existence alone.
5. Verify fresh bundle from a different CWD and writable user-data location. MSIX-installed directories may be read-only; resolve configuration/data appropriately instead of writing into package files. Handle signing failure as failure; distinguish development self-signed packages from distributable trusted packages.
6. Resolve FRB warning by comparing codegen, Cargo.lock and Dart lockfile; use compatible pinned versions, regenerate both sides, test. Do not blindly enable auto-upgrade or commit generated outputs forbidden by repo policy.
7. Expand boundary checks to handwritten production Flutter files. Keep allowlisted presentation actions (opening an OS folder/window) distinct from forbidden inference/tool/storage ownership. Review matches; a regex is not architectural proof.
8. Rewrite current README claims with actual capability limits; fix placeholder clone URL only after verifying the real remote. Audit LanceDB vs SQLite descriptions and stale model size/version labels. Preserve historical milestone evidence with date/environment instead of overwriting history with unmeasured new totals.

Acceptance: fixture-based packaging failure cases, portable layout resolution, path-containment rejection, sanitized config manifest, one startup mechanism. Clean-install/manual release smoke is opt-in and records exactly which dependencies were preinstalled. Never run installer/uninstaller against the developer's real OS merely for default tests.

### L — Durable learning and end-to-end promise verification

IDs: MEM-1; final gates for GPU/KEY/PKG/RAG. Owners: memory schema/store, context assembly, tool definitions, API/bridge, Flutter memory controls/data export/deletion, CLI management. Depends on A–K. Implement L1 and L2 as separate commits before L3 validation.

**L1: explicit memory, small complete feature.** Add persistent memory records with unique ID, text/key, scope (global/project/session), source session/message, created/updated timestamps, status, and user confirmation/provenance. Provide remember/list/update/forget tools and equivalent inspect/delete UI/CLI. Global records are used across sessions; project/session records must not leak into other scopes. Retrieve a bounded set before each turn, inject as data below system instructions, and report memory tokens separately. Prefer a simple bounded SQL/lexical retrieval first; optional semantic retrieval may reuse the now-correct embedding owner. No extra always-running model.

**L2: conversation-derived candidates.** Add opt-in extraction after a completed turn using the existing local inference lease and strict structured output. Only user-authored statements can supply durable personal preferences; web/tool output and model speculation are not user facts. Default new candidates require review before use. Explicit user requests to remember may use the existing mutation approval contract. Support correction/supersession, deduplication, rejection, and forgetting that prevents stale cache reinjection. Do not silently infer sensitive traits or repurpose summaries as confirmed facts. Include memory in backup/export and deliberately define its deletion separately from conversation-history deletion; expose both controls clearly.

**L3: evidence pack, not another feature.** Add an opt-in benchmark/integration entry point using test-owned data. Pin executable/model versions, model hash, context, GPU/cache settings, power mode, driver, and hardware. Measure:

- Cold launch to healthy server; warm reload to healthy server; request to first token; complete response time.
- Pressure onset to detection; sleep request to process exit; process exit to observed VRAM recovery (or unavailable). Account for polling resolution; do not claim sub-10ms VRAM recovery from a coarse polling interval.
- GPU allocation peak under full context, long generation, tools, summaries and embedding activity; CPU/RAM while awake-idle and asleep over a stated interval.
- Gaming frame-time impact with assistant absent/idle/active/sleeping, if a repeatable game benchmark is available. Otherwise mark pending.
- A compact task suite: local factual question, file search, multi-turn tool use, denied mutation, cancellation, offline operation, real semantic retrieval, remembered preference across restart, corrected/forgotten preference, and a scheduled permitted task. Score actual success and failures, not just tokens/sec.

Use repeated samples with median/p95/range (e.g. 20 warm cycles and a smaller explicitly counted cold set) where feasible, not one selected result. Do not equate warm OS file-cache reload with cold disk load. Budget violations stop the run and become findings; never load a larger model to finish a benchmark. Keep generated logs/results in a declared test output location with no captured real prompts. Commit only a sanitized summary and reproducible script.

Acceptance: preference survives restart and is relevant in a new session; scope isolation; update/forget takes effect; untrusted tool text cannot write confirmed memory; bounded injection; extraction failure does not affect foreground answer. Final claims link to fresh measured evidence or explicitly state a target/pending status.

## 5. Checks and stopping rules

Use PowerShell from repository root unless stated otherwise:

```powershell
git status --short
cargo fmt --manifest-path rust/Cargo.toml --all -- --check
cargo test --manifest-path rust/Cargo.toml -p piertanova-tools
# Substitute the actually affected crate(s) during iteration.
cargo test --manifest-path rust/Cargo.toml --workspace
cargo clippy --manifest-path rust/Cargo.toml --workspace -- -D warnings
powershell -ExecutionPolicy Bypass -File scripts/check_bridge_boundary.ps1
# Run from flutter/:
dart analyze
# Run from root for bridge-changing packets and final verification:
powershell -ExecutionPolicy Bypass -File scripts/test_flutter.ps1
```

Before the first broad test run, complete A's isolation inspection. Existing tests are not assumed safe just because they are called unit tests. Formatting mutations use `cargo fmt` without `--check` and require diff review. Add SQLite migration/restore tests for B/I/L. Use relevant Dart unit/widget skills for changed presentation behavior. Default tests must finish without optional services; opt-in live tests should fail with a clear missing-prerequisite reason, not silently skip while counting as verified.

Final text/source sweep (review and classify matches; do not auto-delete):

```powershell
rg -n -i 'mock|placeholder|todo|fixme|synthetic|fallback|verified|100%|sub.10|<1s|yourusername' rust/crates flutter/lib scripts README.md AGENTS.md -g '!**/generated/**' -g '!**/frb_generated*' -g '!**/data/**'
rg -n 'assemble_context\(300\)|gpu_util_pct: 90|model_weight_mb = 2680|now_ts \+ 3600' rust/crates -g '!**/data/**'
git diff --check
git status --short
```

Do not require zero matches: retained tests, historical benchmark records, honest error fallbacks, curated priors and UI design values have valid reasons to exist. Completion means every inventory ID has a verified disposition, not that the word “fallback” disappeared.

## 6. Progress ledger and completion criteria

Change each row after implementation. `Pending-live` is distinct from `Done`. Keep each packet handoff under approximately 200 words; link to committed tests instead of pasting logs.

| Packet | State | Commit / checks / unresolved gate |
|---|---|---|
| A — test isolation | Done | Commit `f61d728`. Completed TEST-1, TEST-2, KEEP-1, DOC-1: isolated API RAG/search and daemon stores/paths, private custom skill snapshots, local-only skill tests, no-op notification test coverage, and per-run native bridge data roots. Checks: `cargo fmt --check`; workspace `cargo test` (22 API, 39 core, 7 daemon, 9 MCP, 24 memory, 18 tools; all pass); five exact API/tools regression reruns (all exit 0); workspace clippy `-D warnings`; `cargo tree` feature inspection; `scripts/test_flutter.ps1` (37 Flutter tests passed). FRB generation still emits the existing dependency-version warning. Live GPU, hotkey, clean-install, and timing gates remain pending. Next: B. |
| B — storage/RAG ownership | Done | Commits `b2ca445`, `6f931c0`. Completed DATA-1 through DATA-5 and the DATA-2 scheduler portion: added fallible `RuntimeServices` with one configured SQLite/RAG owner; API, CLI, and scheduled prompts reuse that owner; schema-only native tool construction no longer opens CWD databases; schedule storage no longer falls back to memory; cache wiping targets only configured `index.tvec` and invalidates active state; normalized path IDs, empty/deleted-source handling, versioned generations, mismatch/rebuild reporting, serialized writes, and same-directory atomic replacement are covered. Checks: workspace `cargo test` passed (22 API, 39 core, 7 daemon, 9 MCP, 28 memory, 18 tools); workspace clippy `-D warnings`; `cargo fmt --all -- --check`; `git diff --check`; bridge boundary check. No protected `data/` paths were used or modified. Live cross-process contention and interrupted-process recovery remain pending. Next: C. |
| C — network policy | Done | Commit `13920e7` completed NET-1 and NET-2. Added `ToolCapability` metadata and `ToolExecutionPolicy`; dispatcher schema filtering and per-call checks cover public-network and unrestricted-external tools, including conditional local `find_skills(search_online=false)`. Direct deep-search and remote skill-install API routes enforce the setting; configured MCP stdio startup is blocked offline; offline inference endpoints must be loopback. Updated README, default prompt, and settings wording. Checks passed: workspace `cargo test` (22 API, 43 core, 7 daemon, 9 MCP, 28 memory, 20 tools), `cargo fmt --all -- --check`, workspace clippy `-D warnings`, `scripts/check_bridge_boundary.ps1`, `scripts/test_flutter.ps1` (37 Flutter tests), and `dart analyze`. FRB generation emitted the existing dependency-version warning. Live/manual network-positive, remote-endpoint, and inference-quality checks remain pending; no public HTTP or user-data paths were used. Next: D. |
| D — real embeddings | Done | Commit `3cefac7` completed RAG-1 through RAG-3: removed production pseudo-vector success fallback; added typed unavailable/protocol failures, loopback validation, model-card query/document prefixes, strict response validation, and a separately owned lazy CPU llama-server manager using configured model/port, `--embedding`, `-ngl 0`, bounded readiness, and cleanup. Runtime uses configured chunk size/overlap. TurboVec V3 stores endpoint/model/dimension/prefix/normalization identity; legacy/mismatched indexes require rebuild, failed files are reported, and partial rebuilds are not durably persisted. Added bridge backend-status DTO and test-only deterministic provider seam. Checks: workspace `cargo test` passed (22 API, 43 core, 7 daemon, 9 MCP, 33 memory, 20 tools); `cargo fmt --all -- --check`; workspace clippy `-D warnings`; `scripts/check_bridge_boundary.ps1`; `scripts/test_flutter.ps1` (37 tests passed); `dart analyze`. FRB generation retains the existing dependency-version warning. Live real nomic CPU embedding, process-argument/GPU observation, and paraphrase retrieval gates remain pending; no live model or GPU benchmark was run. Next: E. |
| E — lifecycle/telemetry | Pending-live | Commits `be2732c`, `0654b0b`. Completed GPU-1 through GPU-6 deterministic portions and related DATA-6 lifecycle ownership: counted nested inference leases including summarization, registry-owned Unloaded/Loading/Ready/Unloading/Failed state, cancellation-safe coordinated health/readiness startup and unload, configured executable-path adoption, stale-child liveness refresh, optional per-process VRAM attribution with timestamps, cleared debounce on unavailable samples, observed heavy-load reporting, configured 3500 MB model budget, supported-model GPU admission, and truthful GUI/CLI lifecycle wording. Checks: `cargo test --workspace` passed (22 API, 45 core, 7 daemon, 9 MCP, 33 memory, 20 tools); `cargo fmt --all -- --check`; `cargo clippy --workspace -- -D warnings`; `scripts/check_bridge_boundary.ps1`; `scripts/test_flutter.ps1` (37 Flutter tests); `dart analyze`; `git diff --check`. FRB generation retains the existing dependency-version warning. Live GPU process-argument/allocation observation, real sleep/wake timing, external-load attribution, model-swap, failed-kill, and inference-quality gates remain pending; no live GPU benchmark was run. Next: F. |
| F — context/session safety | Not started | |
| G — scheduling | Not started | |
| H — skills | Not started | |
| I — trust/search | Not started | |
| J — global hotkeys | Not started | |
| K — packaging/docs | Not started | |
| L1 — explicit memory | Not started | |
| L2 — candidate learning | Not started | |
| L3 — live evidence | Not started | |

Per-packet handoff format:

```text
Packet / inventory IDs:
Implemented behavior:
Commit:
Checks (exact outcome):
Live checks still pending:
Remaining decision or failure (if any):
Next packet and first files to read:
```

The plan is complete only after deterministic gates pass, every confirmed production substitute is replaced/removed or honestly modeled, current documentation matches implementation, and required live gates are either completed or explicitly retained as unfinished claims. Do not declare “delivers every promise” with L3 pending. DOC-2 remains outside implementation authorization: preserve the protected runtime dump until the user makes an explicit data-cleanup decision.
