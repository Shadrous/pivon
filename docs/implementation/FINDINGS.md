# Confirmation findings and reproduction recipes

Review baseline: `5d5a27a`, 2026-09-05. These findings reopen old packets B-E. Existing passing tests did not cover them. No implementation is performed by this plan rewrite.

The confirmation pass ran 136 Rust tests (22 API, 45 core, 7 daemon, 9 MCP, 33 memory, 20 tools), 37 Flutter tests through `scripts/test_flutter.ps1`, formatting, workspace clippy, Dart analysis and the bridge boundary check successfully. FRB generation still warned about dependency versions. Six additional isolated regression probes failed: REV-2 through REV-7. REV-1, REV-8 and REV-9 are source findings, not claimed runtime reproductions. Earlier packet completion statements describe worker reports, not acceptance of these invariants.

All recipes below must become permanent isolated regression coverage in the owning crate. The review's temporary probe project is not a required input. Use private temporary directories and injected deterministic embedding/process/transport dependencies. Never read repository runtime data or connect to an existing local service to reproduce a failure.

Disposition update (2026-09-08): R03/R04 corrections 1-3 are implemented and covered by commits `7836ccf`, `5122244`, and `ed1a95e`; R06 resolves independent-owner writer/reader coherence in `474b7db`; R07 resolves complete identity-rebuild coverage in `f8a4a94`; R08 resolves verified embedding backend identity in `b715f48`; R09 resolves saved/runtime configuration coordination in `886f8da`. The permanent regressions cover stalled remote inference streams, loopback-to-public inference redirects, immediate MCP shutdown during startup races, fresh online reconnection, cross-process RAG contention, interrupted writers and stale readers, partial identity rebuilds, unidentified embedding listeners, and both configuration save routes. Remaining open recipes are tracked by the active ledger, beginning with R10.

## REV-1: cached MCP and stale offline policy

`rust/crates/mcp-client/src/lib.rs::McpToolWrapper` inherits the Tool trait's LocalOnly default. `api/src/chat.rs` can reuse cached MCP tools while offline. The dispatcher receives a copied policy flag, so an already-created dispatcher does not reliably observe later revocation. Startup filtering alone is insufficient.

Required regression: connect an injected MCP transport while online, cache its tool, construct the dispatcher, disable internet, and attempt both schema exposure and direct dispatch. Assert zero transport calls after revocation. Repeat while an approval is outstanding. Owners: R03/R04.

## REV-2: cancelled unload leaves Unloading permanently

`core/src/process.rs::unload_server` changes state before awaiting the process mutex without a cancellation guard covering that wait. Reproduced by holding the process mutex, polling unload until it suspends, cancelling/dropping unload, then releasing the mutex. The registry stays Unloading.

Use synchronization barriers instead of timing guesses. Verify state convergence and that a later wake/unload completes; repeat cancellation after process ownership transfers. Owners: R02/R11.

## REV-3: metadata changes are invisible to generation detection

`memory/src/retriever.rs::index_file` commits document/chunk changes before durable vector publication. The generation marker changes during persist, not the metadata transaction. Reproduced: index old text and persist; change file, index without persist, drop owner; reopen. The matching generation incorrectly permits old vectors to hydrate newly committed chunk text.

Expected: recovery explicitly required or a coherent old/new generation, never mixed content. Add interruption points before/after each durable boundary and assert same-hash retries recover. Owner: R05.

## REV-4: separate owners overwrite each other's vectors

Two RagPipeline owners opened against the same configured root retain independent snapshots. Reproduced even without overlapping calls: open both; first indexes/persists A; second indexes/persists B; reopen. Metadata contains both, but A's vectors are lost.

Test independent owners, then independent subprocesses. A per-instance mutex does not solve this. The write protocol must lock across owners and refresh/check durable state before mutation. Reader freshness also needs a rule. Owner: R06. Resolved by the bounded OS-owned publication lock, durable-generation refresh, stale-owner rejection and isolated subprocess regressions in `474b7db`; R07 remains responsible for full embedding-space rebuild coverage.

## REV-5: folder rescan crosses SQL wildcard boundaries

`memory/src/metadata.rs` builds `WHERE path LIKE ?1` using an unescaped directory prefix. Reproduced by indexing sibling folders `data_a` and `dataXa`, then rescanning the first: underscore matches the other folder and deletion reconciliation removes unrelated metadata/vectors. Source files survive, but retrieval data is lost.

Test literal underscores, percent signs, separator boundaries, neighboring names and failed directory enumeration. Cleanup must affect only positively enumerated scope. Owner: R01.

## REV-6: partial rebuild relabels untouched vector spaces

`memory/src/retriever.rs::index_folder` clears a global rebuild-required flag after one folder scan. Reproduced: index A and B under identity one; reopen with identity two; scan only A. Old B vectors can be persisted under identity two.

Success must prove full document coverage or publish a separately coherent subset while explicitly keeping excluded documents unavailable. Default plan decision is a staged full rebuild of all registered documents. Test a failed/missing B and an unrelated empty folder; neither clears global recovery state. Owner: R07. Resolved by `f8a4a94`: staged rebuilds require complete registered-source coverage, preserve the previous artifact on source/embedding/metadata failure or concurrent change, validate provider output at the pipeline boundary, and publish once only after the staged set is coherent.

## REV-7: any healthy embedding listener is accepted

`memory/src/embedder.rs` returns from startup on health 200 before validating configured executable/model. Reproduced with a private loopback fixture server returning healthy and valid two-dimensional embeddings while configured executable/model paths do not exist. Port health proves neither model identity nor CPU execution. Persisted identity also does not detect replacement of model bytes under the same filename.

Default: reject an unidentified listener. Verify owned process/configuration and model fingerprint; use a fixture server only inside tests. Do not make endpoint adoption a new optional product feature to avoid the fix. Owner: R08. Resolved by `b715f48`: configured artifacts are checked before readiness, only the managed child with its expected arguments can become ready, `/v1/models` must name the configured model, and a cached SHA-256 model fingerprint invalidates same-filename replacement.

## REV-8: saved configuration does not replace runtime owners

`api/src/chat.rs` kept RuntimeServices in a OnceLock. `update_runtime_config` updated context/prompt state but not all captured storage, embedding, chunking, endpoint and trust configuration. Saving a value could diverge from actual runtime behavior.

Test through both configuration save routes and inspect subsequent real owner inputs. Define immediate, next-idle and restart-required changes explicitly; never report inactive values as active. Owners: R09/U02. Resolved for the Rust-owned coordinator by `886f8da`: revisioned active/saved state, immediate policy/trust updates, idle-boundary owner replacement with snapshot retention, failed-replacement preservation, and visible data-root restart status are covered by isolated core/API regressions. Flutter wording/control completion remains U02.

## REV-9: recoverable storage errors became panics

`api/src/system.rs` expects configured storage to be available; daemon initialization has similar assumptions. Fallible RuntimeServices construction is defeated by downstream expect calls.

Open invalid, locked and unwritable temporary storage configurations through public initialization/status routes. Errors must reach GUI/CLI with recovery guidance and no durable-operation success or FFI panic. Owner: R10.

## Additional verification debt

### Through-C02 confirmation (2026-09-10, reviewed HEAD `3214986`)

Review scope: implementations since `90b3111`, including R10/R11/R12/C01/C02 and the selection reload correction. Baseline ordinary parallel workspace tests passed 200 tests. That result did not exercise the failures below. Protected data and real model/GPU services were not used. Reopened cards preserve the useful implementation; C03 waits for R12, C01 and C02 correction. Source-confirmed findings are explicitly distinguished from executed regressions.

Small corrections C2-1/C2-6 and their isolated regressions are committed in `abdf107`.

| ID | Priority / owner | Evidence and consequence | Disposition |
|---|---|---|---|
| C2-1 | P1 / C01 | `core/src/context/sliding_window.rs::assemble` subtracts summary/RAG from the system telemetry partition, then uses that reduced partition with zero summary/RAG inputs to allocate history. Reproduced: 2,115 estimated input tokens + 512 reserve for a 2,048-token context. | Fixed locally by reserving the combined system message for history/compaction decisions; telemetry partitions remain separate. `grounding_is_reserved_before_filling_history` failed before and passes after. Complete source+test diff under 100 lines; C01's remaining C2-3 correction is complete in `95306dc`. |
| C2-2 | P1 / R12 | `memory/src/embedder.rs::complete_startup` validated under the child lock but published Ready after releasing it; shutdown could publish Failed and remove the child between those steps. `backend_status` could clear an exited startup child while its detached starter still ran; a retry created B, but old A's `stop()` took whichever child was current. | Fixed in `7cce5d1`: lifecycle generations bind every readiness/failure/cleanup transition to its attempt, and terminal shutdown is checked under the same lifecycle mutex. Managed fixture regressions cover A-exit/status/B-retry/late-A, shutdown during publication, and retired-owner same-port replacement. Focused embedder suite: 16 passed; ordinary parallel workspace: 205 passed. |
| C2-3 | P1 / C01 | `api/src/chat.rs` called `assemble_context_in` once before entering the engine. `core/src/engine.rs` independently obtained schemas and appended assistant/tool messages before further HTTP requests; those requests did not update the manager's accounting or reapply sliding-window capacity. | Resolved in `95306dc`: every final HTTP payload is accounted at the engine boundary, snapshots are published to the owning session for CLI/GUI telemetry, later tool turns are capacity-checked, schema variation is covered, and mandatory overflow returns an explicit error. The private loopback acceptance independently compares two captured payloads and effective `max_tokens`; real model/GPU/user acceptance remains separate. |
| C2-4 | P1 / C02 | `api/src/chat.rs` persists ToolResult through `record_tool_message_in`, but CallingTool only emits UI/debug events and the final assistant record uses `tool_calls=None`. The grouped assistant envelope exists only in `engine.rs`'s transient messages. Reopening produces tool results whose call IDs have no persisted assistant call. Also, bound `_in` writes advance only their local cursor: an optional-session request with an already populated foreground leaf can leave subsequent continuation on that old leaf. Source-confirmed call paths. | Resolved in `9aa32fe`: `AssistantToolCalls` is emitted before any result; the API event boundary persists the complete call group and ordered results, propagates write failures, and advances only the still-selected foreground continuation. API/core regressions cover multiple calls, rejection, failure before the next turn, SQLite reopen, and follow-up continuity. |
| C2-5 | P1 / C02 | `flutter/lib/main.dart` clears stream buffers on selection away and ignores A's subsequent tokens while B is displayed. Returning to A before completion has lost the accumulated prefix/prompt; completion can skip insertion because `_activePrompt` is empty. Stream `onError` and some stats futures lack selection guards; guarding by session ID alone does not reject A₁ after A → B → A₂. `ContextManager::switch_session` also removes the accounting entry despite the handoff claiming retention. Source-confirmed; no interactive GUI reproduction claimed. | Resolved in `9aa32fe`: the container owns per-session stream buffers/subscriptions, retains all event classes while another session is displayed, orders session mutations, and applies selection generations to delayed history/stats futures. Controlled Flutter container regressions cover A→B→A, durable reload, error/close handling, and delayed selection history. |
| C2-6 | P2 / R10 | `api/src/system.rs::get_global_daemon` constructs and starts before `OnceLock::set`, discarding a losing owner only after side effects can start. A barrier-controlled public-entrypoint regression constructed **4 owners** for four first callers, despite all receiving the same published pointer. | Fixed locally by serializing construction/start/publication and rechecking after the initialization lock. Runtime-coordinator resolution precedes that lock to preserve configuration lock ordering. Regression now observes **1 construction**. Test instrumentation is `cfg(test)`; it verifies the real constructor path, while background service execution remains disabled in API unit tests. Complete source+test diff under 100 lines. |

C2-3 through C2-5 are resolved by `95306dc` and `9aa32fe`; their implementation regressions pass. R11 remains Done; no new R11-specific defect was established in this pass. Timing, GPU allocation, real listener adoption and user acceptance are still unverified.

Planning observations from this and previous confirmation passes are maintained in [PLANNING_NOTES.md](PLANNING_NOTES.md). These are review notes for a future planning skill, not another execution plan.

Correction checks: `cargo test --manifest-path rust/Cargo.toml -p piertanova-core grounding_is_reserved_before_filling_history --quiet` and `cargo test --manifest-path rust/Cargo.toml -p piertanova-api simultaneous_first_daemon_access_constructs_one_owner --quiet` passed after failing on old behavior. The initial full run of the new daemon test inherited a data-root override changed by another parallel test and failed/hung at its barrier; that fixture now explicitly removes the inherited override in its child process and initializes the shared runtime before admitting barrier participants. No suite serialization was added. The corrected `cargo test --manifest-path rust/Cargo.toml --workspace --quiet` passed **202** tests (37 API, 72 core, 7 daemon, 10 MCP, 54 memory, 22 tools; doc-tests 0). `cargo clippy --manifest-path rust/Cargo.toml --workspace -- -D warnings`, `cargo fmt --manifest-path rust/Cargo.toml --all -- --check`, `powershell -ExecutionPolicy Bypass -File scripts/check_bridge_boundary.ps1`, `powershell -ExecutionPolicy Bypass -File scripts/test_flutter.ps1` (**38** reported passed after fresh bindings/release DLL), `dart analyze` in Flutter and `git diff --check` passed. The existing FRB dependency-version warning remains; all-target test-lint debt remains P07. These checks validate the small corrections, not acceptance of the reopened cards.

### R06–R09 confirmation corrections (2026-09-08)

The post-R09 review reproduced partial dirty recovery publishing old vectors with new text (old query matched new content at 0.985), confirmed cached fingerprints surviving same-path model replacement, and found caller-guessed idle state, trust routes using the saved root, and a save/initialization race. The ordinary parallel API suite failed although the serialized suite passed.

The correction in this handoff uses complete recovery coverage for dirty publications, retires stale recovery flags after another owner publishes a verified clean generation, validates model fingerprints before and after each child load, replaces idle booleans with operation leases, acquires daemon runtime services per scheduled run, shares active metadata with trust CRUD, and serializes first initialization with saves. Per-turn options cannot activate pending owner configuration.

Permanent regressions: `partial_rescan_cannot_certify_another_folders_interrupted_update`, `changed_or_late_installed_model_cannot_start_under_cached_identity`, `owner_replacement_waits_for_idle_and_preserves_snapshot`, `cancelling_admitted_work_releases_pending_runtime_replacement`, `save_during_initialization_cannot_publish_stale_configuration`, `trust_routes_keep_the_active_store_until_restart`, and the strengthened two-route bridge test. Global API tests run in private subprocesses; local serialization tests inject their policy rather than inheriting concurrent global toggles. No production mock or test-only success path was added.

Fresh ordinary parallel workspace tests: 178 passed (26 API, 60 core, 7 daemon, 10 MCP, 53 memory, 22 tools; doc-tests 0). Full command evidence is in the current handoff. The optional broader `clippy --workspace --all-targets -- -D warnings` exposed existing test-code lint debt (including standard mutex guards across awaits, default-field reassignment, range assertions and test-module placement); ordinary workspace clippy passes. P07 must resolve that broader gate, not describe it as clean. GPU/model-service/user acceptance remains unverified.

R11 must distinguish running process allocation from model-weight estimates before adding KV cache; filename-based constants are not calibration evidence. R12's attempt-owned embedding completion and cleanup is corrected in `7cce5d1`. Context, scheduling, skills, trust, hotkey, packaging and durable memory findings remain in the original inventory and have new task cards. No fresh live GPU, inference-quality, global-hotkey or clean-install acceptance evidence exists from this review.
