# Context and stream completion

Paths below are under `rust/crates/` unless qualified. The index ledger owns status. Read only the assigned card and cited findings. Preserve existing fixes; do not repeat historical C2 repair work. Current review: FINDINGS.md C5-1 through C5-6.

## C01

**Valid bounded requests.** IDs: CTX-1/2/4, C5-1. Owners: sliding_window.rs, manager assembly, engine preparation, API/CLI consumers.

Retain `95306dc`: every outgoing payload has session-owned accounting from final messages, schemas and response reserve. Preserve summary/RAG reservations and honest estimates. The remaining defect precedes accounting: history selection can drop the latest prompt or an assistant tool-call envelope.

Select complete protocol groups. Never send an orphan tool result, split a multi-call group, or discard the current prompt to make a request fit. Mandatory-content overflow must return an explicit capacity error through API/CLI before HTTP. Old history may be omitted while remaining eligible for compaction; SQLite records survive. Do not silently truncate user input, increase limits or invent responses.

Acceptance: permanent regressions for a large assistant envelope followed by a small result/new prompt, multi-call boundaries, and an oversized latest prompt. The review reproduced orphan Tool history and a system-only request. Capture real prepared payloads through a private transport: valid groups and correct accounting when fitting, zero sends and an error otherwise. Reopen SQLite to verify preservation. Run core/API, ordinary parallel workspace and affected UI/CLI checks; no real model required.

## C02

**Immutable stream/session ownership.** ID: DATA-6. Retain `9aa32fe`; this review does not reopen the core session/admission correction. Preserve grouped assistant calls before ordered results, failure propagation, admitted-branch continuation and single-active foreground chat with rejected-draft retention. Scheduled work and summaries cannot move foreground selection.

Keep A → B → A buffers and operation generations across normal events, error/close, and delayed history/stats. C03 extends invocation identity without undoing this behavior. Existing production-route, reopened-SQLite and Flutter container tests remain required when these paths change.

## C03

**Accurate bounded diagnostics and tool presentation.** IDs: DATA-6, DOC-2, C5-2/C5-3. Owners: debug.rs, API chat/bridge events, export, Flutter tool state.

Retain `b05ea49`: session/stream isolation, live disable, no automatic prompt dumps, unavailable/evicted states and successful-export-only retirement. Preserve the reviewer fix bounding eviction notices and correcting byte totals after oversized updates.

Carry tool-call IDs through diagnostics, bridge events and Flutter. Two calls to the same tool must retain distinct arguments and match their own results, including reverse completion. Approval/start observations of one call must not duplicate it. Tool name is not invocation identity. Generate bridge glue normally.

Acceptance: two same-name calls, distinct IDs/arguments, reverse completion, denied approval and duplicate observations; inspect both exported and displayed mappings. Test real persisted export data, not the `cfg(test)` in-memory replacement of get_metadata_store. Preserve A/B isolation, failed-write retry and generation-safe export clearing. Bounds include metadata and accounting. Run core/API/Flutter with fresh bridge/DLL. Never inspect the protected dump.

## C04

**G1-3 accepted.** Preserve the integrated transport and live/dead-process tests. Persisted owner inspection distinguishes Alive/Dead/Unknown; unavailable identity evidence never authorizes recovery. Manager-level query-failure and actual-owner-exit regressions pass. Do not redo completed C04 work.

**Summary ownership and shared inference contracts.** IDs: CTX-3/4, C5-4/C5-5. Owners: summarizer.rs, manager construction, metadata claims/recovery, authoritative inference transport.

Retain the working-tree UTF-8 safety, pre-spawn claim, RAII release, attempt-conditional publication, runtime/inference leases, degraded provenance and original messages. Do not reset existing work. Correct in two checkpoints:

1. A new manager must not clear live claims. Recovery must distinguish a dead owner from an active one, including independent CLI/GUI processes. Persisted attempt identity must distinguish processes; a local counter is insufficient. Test a paused A plus second manager/process, actual owner exit/recovery, and old A completing after B. A cannot publish over or release B. Moving unconditional reset to each process startup is not a fix.
2. Replace raw summary HTTP with the shared policy-aware inference path. Cover offline remote rejection, revocation during headers/body waits, loopback-to-public redirects, current configuration and request capacity. Preserve bounded I/O and truthful degraded fallback. Use private transports and nonexistent model artifacts; no public requests/live models.

Acceptance must reach manager construction and summary HTTP, not only claim helpers. Preserve changed/deleted-session rejection, non-blocking foreground work and later retry after failure/cancellation. Run memory/core/API and ordinary parallel gates. If both checkpoints exceed one bounded handoff, split before broad edits using the index rule, not repeated compaction.

## C05

**G1-1/G1-2 accepted.** Preserve typed uncertainty, persisted results and terminal/UI mapping. Windows containment is configured before a suspended command is resumed, setup failure has no taskkill fallback, and active Job Object process IDs provide exit observation. Focused regressions cover direct containment/normal success and descendant cancellation; handles and pipe-reader tasks remain owned through cleanup. No new execution framework.

**Cancellation observes effect termination.** IDs: DATA-6, GPU-3/4, C5-6. Owners: dispatcher, engine tool drain, shell.rs, API terminal/error mapping, Flutter.

Retain working-tree tokens, approval removal, single terminal guard, partial text and complete tool groups. Dropping a future or joining its task does not prove that its OS children or external effects stopped.

Process work needs ownership of the shell and children through observed exit, with bounded cleanup. Surface drain timeout as cleanup incomplete/uncertain and retain cleanup ownership; do not merely log and emit ordinary Cancelled. Preserve completed effects and do not guess non-execution when outcome is unknown. Audit registered tools, especially external MCP cancellation; do not promise rollback.

Acceptance: a private shell spawns a child that signals/writes only in its temporary root. Cancel/timeout must observe both exits and no post-terminal effects. Include completed-plus-running tools, cleanup timeout/failure, late approval and repeated cancel. Assert persisted outcomes, one truthful API terminal event and valid next-request history. DropProbe alone is insufficient. Use OS-owned containment as needed; touch no unrelated processes or user data. Run tools/core/API/Flutter and ordinary parallel gates.
