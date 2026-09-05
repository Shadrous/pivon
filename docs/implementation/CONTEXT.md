# Context and stream completion

Paths are under `rust/crates/` unless qualified. Read only the assigned card and applicable inventory rows. Depends on the repairs. Keep all context and execution ownership in Rust.

## C01

**Actual request accounting.** IDs: CTX-1/2/4. Start: `api/src/chat.rs`, `core/src/context/manager.rs`, sliding window/budget, dispatcher schema enumeration, CLI assembly, Flutter context meter.

Derive tool overhead from exactly the enabled native+MCP schemas captured for that request, sorted deterministically. Remove fixed `assemble_context(300)` assumptions. Return partition counts with the assembled request: system, tool schemas, included history, summaries, loaded skills, injected RAG and generation reserve; M02 later adds durable memory. Distinguish stored history from the sent window. Include framing estimates and label token estimates honestly. Telemetry must not instantiate storage-backed tools or start optional services merely to enumerate schemas. Use one calculation for CLI/GUI.

Acceptance: capture outgoing requests with small/large MCP schema sets and truncated history; displayed totals describe those requests, not the full branch. No schema/status call starts models or DB fallback owners. Run context/API tests plus affected Flutter meter tests. Keep design constants; remove fabricated telemetry only.

## C02

**Immutable stream/session ownership.** IDs: DATA-6. Start: `api/src/chat.rs` stream admission, `core/src/context/manager.rs` record/switch/branch methods, engine callbacks and Flutter session selection.

Implement explicit single-active-foreground-chat admission as the initial supported contract. Bind each admitted stream to immutable session and branch identifiers for its entire lifetime, including tool results and final persistence. Changing the displayed session must not redirect writes. A second send returns a useful busy result without losing its draft. Scheduled work and summaries own independent session context and must not mutate the foreground active-session pointer. Do not solve this by globally serializing unrelated storage reads.

Acceptance: two overlapping sends, a session switch and branch creation during streaming cannot cross-write. Cancellation releases admission; failure releases admission; delayed callbacks retain original identity. Reload sessions from SQLite to validate persistence. Run core/API and affected Flutter tests; preserve fresh-on-boot session behavior.

## C03

**Session-correct diagnostics.** IDs: DATA-6, DOC-2 protected boundary. Start: `core/src/debug.rs`, `api/src/bridge.rs::export_bridge_debug_log`, export API and Flutter debug repository.

Key retained diagnostics by stream and session. Export of A includes only A's selected conversation/diagnostics, never the latest global stream B. Bound memory by records/bytes with explicit eviction/unavailable state. Keep debug disabled by default and respect live setting changes. Clear only the intended snapshot after successful export; failed export preserves retry data. Separate generic operational errors from captured prompt/reasoning content. Do not add automatic production prompt dumps.

Acceptance: interleaved A/B snapshots and export contents, eviction, debug-off, failed write then retry. Use synthetic private fixtures; never inspect the tracked `rust/crates/api/data/logs/last_inference_dump.json`. Run API/core export tests. No export format redesign beyond truthful selection and necessary metadata.

## C04

**Owned summarization.** IDs: CTX-3/4. Start: `core/src/context/summarizer.rs`, manager spawn site, lifecycle leases and summary metadata.

Use character-boundary-safe truncation. Claim summarization ownership before spawning; release on success, failure, cancellation and panic/task termination through an appropriate guard/owned cleanup. Recover stale persisted summarizing flags on restart. Route inference through the current configured lifecycle lease. Ignore stale completion for changed/deleted sessions. Keep extractive fallback only with explicit method/degraded provenance; do not report it as successful model summarization or discard original messages on failure.

Acceptance: multibyte text crossing the old 600-byte boundary, simultaneous summary triggers, cancelled/failed HTTP, restart with stale flag, deleted session and configuration change. Later summarization can proceed; foreground remains responsive. Run core/API suites. Do not add an always-running summary model.

## C05

**Cancellation completes owned work.** IDs: DATA-6, GPU-3/4; completion polish. Start: `core/src/engine.rs` tool JoinSet/approval/stream waits, tool process/HTTP owners, API cancellation and Flutter subscriptions.

Propagate cancellation while tools execute, not only while waiting for the model. Cancel and await owned tasks/processes with bounded cleanup. Emit exactly one terminal stream event and persist the truthful partial outcome. Approval cancellation removes pending requests; late approval cannot execute work. A completed irreversible effect must remain reported as completed despite later cancellation. Flutter must release subscriptions, restore input/focus appropriately and preserve partial text without fabricating an answer or success.

Acceptance: cancel during approval, HTTP stream, concurrent tools and spawned command; no owned work continues after reported cleanup completion. Test late callback/late approval and repeated cancel. Do not require rolling back an already committed tool effect. Run core/API/tools plus relevant Flutter tests and boundary check.
