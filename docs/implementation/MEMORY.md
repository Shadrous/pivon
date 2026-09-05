# Durable conversational memory

This completes the existing conversation-driven-learning promise. It is not model training or surveillance. Explicit memory works without the embedding service; automatic candidate extraction is separately opt-in. Rust paths are under `rust/crates/`.

## M01

**Persistent explicit memories and tools.** IDs: MEM-1. Start: `memory/src/metadata.rs` migrations, core runtime/native tool factory, API/bridge and CLI management.

Add a focused memory store with stable ID, text/key, global/project/session scope, source session/message, created/updated time, provenance and confirmed/candidate/rejected/forgotten state. Define scope identifiers using existing stable session IDs and normalized project roots; no current project means no project-scoped retrieval. Implement remember/list/update/forget through Rust tools and equivalent management routes. Require existing mutation authorization and explicit scope; default user-requested general preferences to global. Updates retain lineage; forgetting removes usable content and invalidates caches without retaining unnecessary sensitive text. No additional vector database or generic knowledge-graph framework.

Acceptance: CRUD across reopen, existing-schema migration, Unicode, invalid scope, unauthorized mutation, source deletion handling and repeated forget. Run memory/tools/API tests plus bridge generation if needed. Injection is M02; UI is M03, so this card does not claim the whole learning feature complete.

## M02

**Bounded scoped memory use.** IDs: MEM-1, CTX-2. Start: context assembly/injected memory, M01 store, request telemetry and CLI/GUI turn setup.

Select a bounded relevant set of confirmed records before each turn using simple SQL/lexical retrieval first. Enforce global/project/session scopes before ranking. Inject records as attributed data below system instructions with separate memory-token accounting and a fixed configurable cap within the overall context budget. Untrusted record content cannot become a system instruction. Corrections and forget invalidate any selection cache immediately; stale snapshots cannot reinject deleted content in subsequent turns. No embedding backend is required for basic preference use.

Acceptance: preference reaches a new session after restart, project/session records do not leak, unrelated records are excluded by bounded retrieval, prompt-like record text stays data, updates/forget affect the next request and budget totals match assembly. Test captured outgoing requests. Run context/memory/API tests.

## M03

**Memory management and data portability.** IDs: MEM-1, DOC-1. Start: Flutter Data & Privacy/memory views, Rust export/storage stats/deletion and CLI controls.

Provide an actual inspect/edit/forget surface with scope, source and confirmation state. Explain conversation deletion versus memory deletion; offer explicit controls for both, with existing destructive confirmation conventions. Include memory in versioned backup/export and storage counts. Export must be a consistent snapshot of related records, including scheduled run and trust state. Existing public routes export JSON; a matching restore route was not found in the inspected API/UI. Keep export wording accurate until M05 implements restoration; do not add an inert Restore button here.

Acceptance: memory actions persist; export includes scope/provenance and all promised durable record types from a consistent snapshot; conversation-only deletion and memory deletion are distinct. Run memory/API and widget checks. Restore implementation and round-trip verification belong to M05.

## M04

**Opt-in conversation-derived candidates.** IDs: MEM-1. Start: completed-turn hook, owned summarization/inference path, memory store and candidate review UI.

Add a persisted default-off extraction setting. After a completed turn, use an owned low-priority local inference lease and strict structured output to propose candidates from user-authored statements only. Keep source links and candidate status; candidates require review before use. Tool/web text, assistant speculation and inferred sensitive traits cannot become confirmed personal facts. Support accept/reject, deduplication and correction/supersession. Forget must prevent queued stale extraction from resurrecting that record; compare source/revision/tombstone state. Cancel/background failure cannot delay or invalidate the foreground answer.

Acceptance: opt-out sends no extraction request; malformed output fails visibly without writing confirmed memory; user-source validation, review, duplicate/correction, stale result after forget and foreground contention. Test with injected inference in tests only. Run workspace/bridge and review-widget checks. Describe learning as reviewed durable memory, not changed model weights.

## M05

**Usable backup restoration.** IDs: MEM-1, DOC-1; completion of the existing full-backup surface. Start: `api/src/export.rs`, metadata backup serialization, bridge/CLI data operations and Flutter Data & Privacy.

Implement a Rust-owned restore operation for the versioned export from M03. Validate size, schema version, record relationships and scope before touching active state. Stage in a private selected destination and publish atomically with rollback; require idle runtime ownership and explicit destructive confirmation before replacing an existing profile. Handle old supported exports through explicit migrations, rejecting unsupported data clearly. Define which artifacts are included: vector cache may require rebuild, while external model/source files are referenced, not falsely claimed backed up. Refresh/restart runtime owners consistently after restore. UI shows validation/progress/result and offers real retry.

Acceptance: backup round-trip of sessions/branches/summaries/trust/tasks/run history/memory; malformed/oversized/version-incompatible input, interrupted publication and existing destination. Failure preserves the original profile. Use temporary roots only; run memory/API/bridge and affected widget tests. Do not weaken confirmation or reuse import data as executable configuration.
