# Repairs to previously implemented packets

Read the active index rules and only the assigned card plus its finding in FINDINGS.md. Paths below are under `rust/crates/` unless qualified. Preserve existing working implementations; these are targeted repairs. Each card ends with automated acceptance. Live user checks happen after the final independent review.

## R01

**Literal folder reconciliation.** IDs: DATA-5, REV-5. Start: `memory/src/metadata.rs` path-prefix query and `memory/src/retriever.rs::index_folder` deletion reconciliation.

Make directory selection literal and separator bounded. If retaining SQL LIKE, escape its wildcard characters and the escape character explicitly; include exact-root handling where appropriate. Reuse the project's normalized Windows path identity rather than introducing a second normalization rule. Remove missing-file records only within the requested scope. WalkDir errors must preserve uncertain records and surface partial failure; an unreadable subtree is not a deleted subtree. Never delete source files.

Acceptance: the REV-5 sibling recipe passes with `_`, `%`, adjacent names and nested directories; a rescan of A preserves B through reopen/search. Empty/deleted files within A still reconcile. An injected traversal error preserves uncertain records and reports it. Run the memory crate suite. Excludes redesigning persistence (R05-R07).

## R02

**Cancellation-safe unload.** IDs: GPU-3/4, REV-2. Start: `core/src/process.rs::unload_server`, lifecycle state publication and existing startup guard.

Give unload a transition owner established before its first suspension. Every cancellation/error path must converge to a valid state, wake waiting callers and retain responsibility for an owned child. Keep any atomic/public and locked/internal state consistent. Dropping the future while waiting for the process lock cannot strand Unloading. After a child is taken, either complete bounded cleanup in an owned task or restore ownership safely. Do not rely on best-effort try_lock cleanup that can silently fail.

Acceptance: reproduce cancellation before and after ownership transfer using barriers; later wake/unload terminates. Failed kill and simultaneous callers report truthful outcomes. Existing nested-lease/startup tests pass. Run core and daemon suites. Excludes broad process API replacement or hardware tuning.

## R03

**Cached MCP capabilities.** IDs: NET-1/2, REV-1. Start: `mcp-client/src/lib.rs::McpToolWrapper`, `core/src/mcp.rs`, `api/src/chat.rs` MCP cache, tools capability trait.

Explicitly classify unknown MCP tools as unrestricted external execution. Both fresh and cached tools must pass dispatcher policy; schema filtering alone is insufficient. Offline discovery returns blocked status without launching configured unknown programs. Disconnect/stop app-owned MCP clients when revoked so their continued background activity is not presented as offline-safe. Keep local chat usable when optional MCP is blocked. Preserve transport ownership and bounded shutdown.

Acceptance: an injected cached transport is never called by offline direct dispatch; schemas exclude it; online positive case works; startup stays blocked offline. Check cache reconnect behavior after an online transition. Run MCP/core/API affected tests. R04 supplies the live shared policy needed for already-created dispatchers.

## R04

**Immediate execution policy revocation.** IDs: NET-1/2, REV-1. Start: `core/src/tool_dispatch.rs`, `engine.rs`, `runtime.rs`, API search/install routes, HTTP clients.

Use one current Rust policy owner instead of copied per-turn booleans. Recheck at actual execution after approval, on every tool call and on direct API requests. Internet-off blocks public HTTP, loopback SearXNG search, online skill operations, unknown shell/MCP execution and remote inference/embedding endpoints. Validate redirect destinations; loopback input cannot redirect publicly. Cancel app-owned pending network calls on revocation and report interruption accurately. Already completed external effects cannot be undone. Local time, file reads and local skill discovery remain usable. This is application policy, not an OS firewall or shell-string sandbox.

Acceptance: revoke between schema creation/approval/dispatch and between redirects using private transports; assert zero newly forbidden calls. Exercise direct routes and a scheduled-command policy entrypoint. Run workspace gates because the policy is shared. No public traffic required.

## R05

**Detect interrupted metadata/vector publication.** IDs: DATA-4, REV-3. Start: `memory/src/retriever.rs` mutation/persist methods, `metadata.rs` transactions, `vector_store.rs` generations.

Specify the state transition in a short code comment before implementing: clean generation, metadata dirty/pending generation, atomic vector publication, final committed marker. Persist the dirty state transactionally with document/chunk mutations, including deletions and cache wipe. A crash at any boundary must reopen either coherent data or explicit rebuild-required state; generation equality alone cannot authorize search after dirty metadata. Same-hash skip must not suppress recovery. Preserve Windows same-directory atomic replacement and error propagation. No silent empty-index fallback.

Acceptance: REV-3 passes; inject interruptions on both sides of every durable boundary, reopen with a fresh owner, and verify coherent search or explicit recovery. Failed replacement preserves the previous artifact. Run memory plus affected API storage tests. Multi-owner exclusion is R06; do not claim this task establishes it.

## R06

**Independent writer and reader coherence.** IDs: DATA-1/4, REV-4. Start: R05's protocol, `memory/src/retriever.rs` owner construction/mutation and runtime factory.

Choose a bounded cross-process file lock around the complete read-refresh/mutate/publish protocol, using existing supported dependencies where possible. A lock only around file rename is insufficient. Under lock, reload or reject a changed durable generation before modifying it. Cover index_file/index_folder, delete, wipe and persist; avoid recursive lock deadlocks. Readers must check durable generation/dirty state and refresh or report recovery before returning results. Surface timeout/busy with a retryable error. OS-released locks must permit recovery after process exit.

Acceptance: REV-4 with independently constructed owners, then a private subprocess harness sharing only a temporary root. A and B both survive sequential and competing updates; interrupted writer is recoverable; a stale reader cannot hydrate mismatched metadata. Run affected workspace tests. Do not introduce a separate always-running database service.

## R07

**Complete embedding-space rebuild.** IDs: RAG-3, DATA-4, REV-6. Start: `memory/src/retriever.rs` rebuild flags and document enumeration, embedding validation.

Stage a full rebuild over all registered source documents when identity changes. Track expected document coverage and publication generation under R06's protocol. A successful scan of one directory, or an empty unrelated directory, cannot clear a global rebuild flag. Missing/unreadable sources and embedding failures must remain explicit; preserve the original index until the staged rebuild is complete. Allow deliberate document removal through the existing explicit scoped removal path, not silent omission. Validate dimension/count/finite values at the pipeline boundary even for injected providers.

Acceptance: REV-6 with A+B, a failed B, empty folder and concurrent metadata change; no old-space vectors acquire the new identity. Successful complete rebuild publishes once and survives reopen. Existing incremental indexing still works. Run memory and affected API tests. Excludes changing the embedding model.

## R08

**Verified embedding process and model identity.** IDs: RAG-2/3, REV-7. Start: `memory/src/embedder.rs`, `core/src/runtime.rs`, embedding config and V3 identity.

Validate configured executable/model before accepting readiness. Reject a healthy but unidentified listener by default; do not assume port or health 200 proves the configured model or CPU mode. Verify app-owned process identity/arguments and readiness. Include a content fingerprint of the actual model plus vector/preprocessing conventions in index identity; replacement at the same filename must invalidate it. Cache the expensive hash within a validated owner, avoiding per-query hashing. Check query/document prefixes, pooling and supported flags against the real model card and vendored binary help during implementation. Keep explicit CPU `-ngl 0`.

Acceptance: REV-7 fails safely, owned valid backend reaches ready, wrong listener/model replacement causes rejection/rebuild, malformed responses remain errors. Tests use private listeners and process seams. Do not download or load a real model for default tests; real CPU observations remain user acceptance.

## R09

**Coordinated live configuration.** IDs: REV-8, DATA-1, RAG-2. Start: `api/src/chat.rs` OnceLock/update_runtime_config, `api/src/settings.rs`, bridge save routes, `core/src/runtime.rs`.

Maintain an explicit configuration revision and current runtime owner. Policy/trust changes apply immediately. Changes to embedding/model/chunk configuration create a validated replacement at an idle boundary and trigger appropriate rebuild state; active work retains an owned consistent snapshot. Data-root changes require restart in this iteration, with saved-versus-active status exposed; do not migrate user data silently. Validate before committing active state; replacement failure preserves usable previous state and clearly reports which saved settings are pending. Both config APIs must use the same coordinator.

Acceptance: save through both routes, then inspect subsequent tool/embedding/trust inputs; failed replacement retains prior owner; in-flight work never mixes configurations; data-root restart requirement is visible through DTOs. Run workspace and bridge gates. Flutter wording/control completion is U02.

Confirmation correction: runtime admission is now owned by `RuntimeLease`, shared by chat, direct RAG and per-run scheduled work. Initialization and saves share `CONFIG_TRANSITION`; direct trust routes share the active metadata connection. Preserve the partial dirty-recovery and cached-artifact startup regressions in the memory crate, plus API subprocess regressions for global initialization and restart-pending trust CRUD. Do not restore caller-supplied idle flags or retain a daemon-lifetime runtime snapshot.

## R10

**Storage failures reach users.** IDs: DATA-2, REV-9. Start: `api/src/system.rs`, `daemon/src/lib.rs`, RuntimeServices callers, bridge initialization/status.

Replace storage-availability expect/panic paths with typed/fallible initialization and useful status. No hidden memory database may accept durable work. UI startup can show recoverable setup/storage error and offer configuration correction/retry without FFI panic; CLI exits or reports actionable failure. Keep read-only status non-starting. Trace all RuntimeServices construction consumers so one fixed route does not leave another panic path.

Acceptance: invalid location, locked migration and unwritable temporary directory fail through public routes without panic or success. Retry with a valid root works; ordinary isolated status tests do not start scheduler/models. Run API/daemon/core suites. Never change real permissions or user data for these cases.

Integration check: exercise first initialization racing a settings save and error/retry through both the bridge and daemon constructor. Keep one authoritative active store, including trust CRUD. If no owner initialized, corrected configuration may retry initialization; an already-active owner must retain the documented restart-only data-root behavior. Use the same production route with private fixture paths; do not replace it with an in-memory-success branch in the test.

## R11

**Close lifecycle and hardware admission gaps.** IDs: GPU-1 through GPU-6. Start: `core/src/process.rs`, `api/src/settings.rs`, `core/src/context/budget.rs`, `daemon/src/resource.rs`, `sleep_wake.rs`.

Retain leases/state machine; cover actual child exit, PID reuse/unrelated listener, configured adoption, multiple startup owners and idle model swap. Align admission inputs with actual model/context/cache/offload arguments. Running process allocation includes cache/overhead and cannot be treated as pure weights then have those added again. Filename constants and file size are estimates, not calibration; unsupported GPU configurations must be rejected or explicitly use CPU. Validate layer values rather than treating any negative value as CPU. Zero available budget cannot clamp to an unsafe minimum. Unknown allocation/utilization remains unavailable.

Acceptance: deterministic adoption/crash/kill/config cases; table-driven budget limits at/below/above feasible capacity and argument consistency. Full workspace gates. Keep measured timings absent until real evidence; do not tune thresholds to pass synthetic benchmarks. Split lifecycle and budget into explicit subtasks if both require material redesign.

Integration check: retain runtime admission across inference admission/wake/tool awaits. Save during one chat plus a concurrent RAG or scheduled operation; cancellation releases only the cancelled operation's lease. Neither a status lookup nor schema discovery may activate a pending replacement while work remains admitted.

### R11a

**Lifecycle and admission closure.** Owner: `core/src/process.rs` plus daemon `sleep_wake.rs` lifecycle entrypoints. Preserve the existing lease/state-machine design while proving actual child exit, PID reuse/unrelated listener rejection, configured adoption, concurrent startup ownership, and unload/model-swap behavior. A cancelled or failed transition must publish a truthful terminal state, release only its own admission, and leave later wake/unload operations convergent. Use barriers and private fixture processes, not timing guesses or process-wide test serialization.

Acceptance: permanent regressions cover child crash detection, unrelated listener/PID reuse, configured adoption, concurrent startup with one owner, cancellation before/after ownership transfer, failed kill, and an idle model swap; subsequent wake/unload succeeds or reports the real retained owner. Run core and daemon suites plus the ordinary parallel workspace gate. R11b owns VRAM/context accounting.

### R11b

**Hardware and context budget closure.** Owner: `core/src/config.rs`, `core/src/context/budget.rs`, API settings telemetry, and daemon `resource.rs`. Distinguish measured process allocation from calibrated model estimates; account for KV cache and runtime overhead exactly once. Unknown model/GPU allocation remains unavailable or uses explicit CPU mode; negative offload values are validated, zero budget never clamps to an unsafe minimum, and filename/file-size constants are not calibration evidence. Keep timing claims absent without live evidence.

Acceptance: table-driven budget tests cover limits at/below/above feasible capacity, zero/unknown telemetry, unsupported models, negative/zero/partial GPU-layer values, and consistency between effective llama-server arguments and admission. Run core, API, daemon and ordinary workspace gates. R11 is the final integration acceptance card.

## R12

**Completed in `7cce5d1` after review of `3214986`.** See C2-2 in FINDINGS.md. Shared detached startup and artifact checks are preserved; attempt ownership is closed before continuing C01.

**Embedding lifecycle and status closure.** IDs: RAG-2/3. Start: `memory/src/embedder.rs` process manager, runtime replacement/quit cleanup, API backend status/progress DTOs.

Ensure cancelled startup retains cleanup ownership, concurrent requests share one startup, failed readiness terminates owned children, replacement shuts down retired owners, and app quit stops the owned embedder. Reads of status never start services. Expose missing/starting/ready/failed and the current error without claiming readiness from configuration alone. Ensure configured chunks/overlap reach indexing and partial ingestion failures cross the bridge intact. Share established lifecycle primitives only where responsibilities match; embedding remains separate from GPU inference.

Acceptance: cancel/readiness failure/concurrent start/quit tests observe no orphan process handles; status-only calls cause no startup; partial file failures remain visible. Run memory/core/API affected suites and bridge gate if DTOs change. Real model startup and GPU observation remain later user checks.

Integration check: a model installed after owner creation or replaced at the same path must recreate/validate its owner before loading. Keep pre-load and post-load fingerprint validation once per child, with concurrent callers unable to skip verification. Cover the old child being retired during runtime replacement and the new child binding the same port. Tests must observe owned fixture-process termination, not only a changed status field.

Correction: each startup attempt must own an identifiable child/generation and its completion/cleanup. A status read observing exit may expose failure, but must not allow the still-running old starter to stop or certify a later child. Make successful readiness publication conditional on the same live attempt and non-retired owner under the lifecycle synchronization boundary. Shutdown must remain terminal even if an HTTP readiness check or fingerprint validation just completed. Waiters must not accept stale Ready after retirement. Do not solve this with another unchecked atomic flag or a delay before retry.

Required deterministic regressions through the existing managed fixture process: (1) start A, observe its exit through `backend_status`, start B, then release A's delayed completion/failure; B survives and retains its own status, (2) pause after successful validation but before publication, shut down, then resume; Ready is never republished and waiting callers fail, (3) retire an owner and start its replacement on the same port, observing child termination and successful replacement. Put barriers at actual transition boundaries; keep test instrumentation out of release builds. Run memory/core/API and ordinary parallel workspace gates. Source review establishes these race windows; record failing-before and passing-after runtime evidence here when corrected.

Correction evidence: `ManagedEmbeddingLifecycle` assigns each child a generation under the lifecycle mutex; `backend_status`, failure cleanup, Ready publication, replacement and shutdown all verify that generation and terminal state before acting. The managed fixture regressions `stale_startup_completion_cannot_stop_replacement_attempt`, `shutdown_during_ready_publication_cannot_republish_ready`, and `retired_embedding_owner_releases_port_for_replacement_owner` passed, along with the existing 13 lifecycle checks. The pre-fix source-confirmed failure was C2-2's unowned late `stop()` path; after `7cce5d1`, the focused embedder suite passed 16 tests and the ordinary parallel workspace passed 205 tests. No DTO changed, so Flutter bindings were not regenerated; real model/GPU and user acceptance remain pending.
