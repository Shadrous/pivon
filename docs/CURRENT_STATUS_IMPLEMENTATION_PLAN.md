# Current-status implementation plan

Status: **Through-C02 review complete; R12, C01 and C02 reopened. Next task R12; C03 waits.** Redesigned 2026-09-05 after confirmation of commit `5d5a27a`.

This index replaces the old A-L execution sequence. Packet A's test-isolation work is retained. Packets B-E have useful implementation but are reopened by [confirmation findings](implementation/FINDINGS.md). Do not start old Packet F or redo A from scratch. Historical worker reports remain available in Git at `5d5a27a:docs/CURRENT_STATUS_IMPLEMENTATION_PLAN.md`.

## Worker rules

1. Read repository instructions, this index, your card and only its referenced inventory/finding rows. Use applicable language skills. Inspect `git status` and current source before editing; preserve other work. Avoid loading the whole inventory, all task cards, generated bindings, runtime logs or historical milestone narration.
2. One task per handoff; keep one worker editing the branch at a time. Mark Doing before changes. Find existing owners before introducing abstractions. Follow necessary callers across crates, but do not rewrite an unrelated subsystem. Cards list starting files, not an arbitrary hard file-count limit. Do not launch another agent or session unless explicitly requested.
3. If a card proves too large, split it **before broad edits** into explicit ordered subtask rows with source owners, dependencies and acceptance. Insert children immediately before the parent row, return the parent to Todo, and use it only for final integration acceptance after the children pass. This preserves automatic next-task selection. If approaching context exhaustion, write exact changed files, failing command and next action to the handoff. Do not compact repeatedly to push through an old packet-sized scope.
4. **Rust owns configuration, persistence, policy, inference, lifecycle, tools, retrieval, trust, scheduling and memory.** The API/FRB facade forwards typed operations/DTOs; it is not a second domain engine. Flutter owns presentation. Windows runner owns narrow OS events. No hand-written SSE/tool/search/database fallback in Dart. Generate bridge glue; never hand-edit or commit ignored generated files.
5. **Final production behavior must be real.** No canned answers/vectors, dummy catalogs, fabricated measurements/progress, forced-success errors, dormant duplicate engines, inert promised controls or release-accessible test bypasses. Retain regression tests/doubles only in isolated test/dev builds, absent from the ordinary shipped dependency/configuration path. Real fallback providers, labeled estimates, design constants and historical evidence have legitimate uses.
6. Preserve all protected `data/**` and the tracked API runtime dump; do not read/delete them. Tests use private temporary roots, injected clocks/transports/OS actions. Resolve and validate Windows paths before recursive cleanup. No default tests contact public services, download models, benchmark GPUs, show notifications, change startup or mutate user data.
7. Use targeted tests while iterating, affected suites when finishing and full gates for shared contracts/final release. Fix the cause of failures; do not weaken assertions, add sleeps/retries to hide races, or call an unrun gate passed. Tests must assert behavior, especially each card's failure case.
8. On Done, record exact commands/outcomes and implementation commit in the row, reconcile related inventory dispositions, update AGENTS current contracts when changed, and replace the short handoff below. Update the next-task label at the top of this index and in AGENTS to match the ledger. Stage explicit paths and commit verified changes conventionally. Do not append full logs to AGENTS or reread every subsystem for a status update.
9. Manual acceptance is deferred until **after the user's requested final independent confirmation**. Finish all automated implementation work; pending hardware observations are recorded in [USER_ACCEPTANCE.md](USER_ACCEPTANCE.md), not repeatedly sent to the user per task. Do not claim a timing/quality promise is proven by an injected test.
10. Architecture changes, new unrelated features and competitive positioning are outside these cards. A substantive unresolved design problem gets a concrete handoff for review; a routine implementation choice does not require another permission round.

### Confirmation safeguards (apply to every remaining card)

The R09 confirmation found gaps between individually passing features: partial recovery certified unrelated data, cached identity outlived its artifact, callers guessed idleness, a direct endpoint bypassed the active owner, and initialization raced a save. Smaller cards alone did not prevent these mistakes. Keep the existing task sequence; use these checks inside each card rather than creating another round of repair packets.

- Before editing, write three short handoff lines: **invariant**, **owner and entrypoints**, **failure transition**. Identify both the direct API route and tool/daemon caller where applicable. Starting files are navigation aids, not acceptance boundaries.
- Add a regression that fails on the old behavior before fixing it. Exercise the transition with an existing owner and a fresh owner. Storage tests need A+B in separate folders, interrupted publication, partial rescan and reopen; assert actual returned content and preserved unrelated data, not just counts/status flags.
- Treat cached identity as a contract with an invalidation event. Cover missing-at-construction then installed, same-path replacement before lazy start, and restart of the same owner. Unknown identity cannot authorize real work. Do not add per-query full-file hashing.
- Runtime work acquires a `RuntimeLease` from `RuntimeCoordinator::services()` and retains it through its final await/tool call. Scheduled work acquires per run, not when the daemon is created. Never replace admission with stream counts or caller-supplied `idle` booleans. Saves and initial publication share `settings::CONFIG_TRANSITION`; preserve its lock order. Test cancellation and a save paused at initialization.
- Saved settings describe user intent; active settings/metadata belong to the runtime owner. Trace every affected consumer before claiming a live setting or restart-only change is complete. Test trust/settings through their real route using private storage, not a `cfg(test)` replacement of the behavior under review.
- Run the ordinary parallel workspace test command for shared changes. A serialized pass is diagnostic evidence only. Inject isolated policy for local tests; use private subprocesses for intentional global/OnceLock tests. Do not repair races by weakening assertions, retries, sleeps or blanket test serialization.
- Completion evidence must include the failing-before recipe, passing-after regression, affected production callers and exact gate outcomes. Do not equate a status DTO assertion with proof that execution uses that state. If context gets tight, preserve these four facts and the next action in the existing handoff instead of re-reading the whole project.

These integration checks belong to the existing cards and do not add handoffs.

### Through-C02 safeguards

The review of `3214986` found that helper correctness still did not prove complete transactions. Apply the relevant checks below to the assigned card; do not expand every card into a whole-project audit.

- Write a short operation trace from entrypoint to final effect, then **the next operation** (send → tool turns → persist → reopen → send again). Test full protocol/relational groups, not just individual records or counts.
- Separate stable entity identity from attempt identity. Cover A → B → A selection, startup A failing after retry B, and a completion arriving after shutdown/deletion. A late operation may mutate only the generation it owns.
- Inventory asynchronous outputs: normal events, errors, close/terminal callbacks and delayed history/stats/export futures. Keep stream-owned data while another session is displayed. A guard on one callback does not establish ownership of the whole flow.
- For token/resource partition changes, assert both conservation and capacity using nonzero components at the boundary. Follow every budget consumer; observe the final HTTP payload and effective reserve on later tool turns, not only initial assembly.
- Observe construction/start/execution effects before publication. A shared returned pointer or final Ready status does not prove only one owner ran. If `cfg(test)` suppresses the effect under review, use a fixture at the process/transport boundary rather than replacing the owner logic.
- Give subprocess tests an explicit private environment. Process separation alone does not prevent inheriting another parallel test's data-root override. Never fix fixture contamination by serializing the whole suite.
- Map each completion claim to a named regression and observable assertion. Distinguish source inspection, isolated execution and hardware evidence. Safe scripted payload/SQLite/UI interleaving checks are worker gates, not user acceptance work.

## Execution ledger

Resume any Doing row first; otherwise choose the **first row whose state is not Done**. Keep at most one Doing row. The repository handoff is authoritative; do not depend on conversation memory. Run sequentially in table order; preceding rows are the default dependencies. A user-assigned later task may run only after its actual prerequisites are Done. States: Ready/Todo, Doing, Done, Blocked (with concrete missing prerequisite). No task may be marked Done with a failing required automated check. Add bounded discovered-defect rows before P07 rather than hiding unfinished code behind a TODO.

| Task | Outcome | State | Commit / exact checks / remaining issue |
|---|---|---|---|
| [R01](implementation/REPAIRS.md#r01) | Literal folder reconciliation | Done | `4b591fc`; `cargo test --manifest-path rust/Cargo.toml -p piertanova-memory` (36 passed), `cargo fmt --manifest-path rust/Cargo.toml --all -- --check`, `cargo clippy --manifest-path rust/Cargo.toml -p piertanova-memory -- -D warnings`, `git diff --check`; no live hardware or user acceptance checks run. |
| [R02](implementation/REPAIRS.md#r02) | Cancellation-safe unload | Done | `56790de`; `cargo test --manifest-path rust/Cargo.toml -p piertanova-core` (49 passed), `cargo test --manifest-path rust/Cargo.toml -p piertanova-daemon` (7 passed), `cargo fmt --manifest-path rust/Cargo.toml --all -- --check`, `cargo clippy --manifest-path rust/Cargo.toml -p piertanova-core -p piertanova-daemon -- -D warnings`, `git diff --check`; no live hardware or user acceptance checks run. |
| [R03](implementation/REPAIRS.md#r03) | Cached MCP capabilities | Done | Baseline `fa2c6eb`; correction 1 commit `7836ccf` covers both stalled remote inference streaming paths with nonexistent model/executable fixtures. Workspace tests: 154 passed (23 API, 55 core, 7 daemon, 10 MCP, 37 memory, 22 tools; doc-tests 0); workspace clippy, formatting, bridge boundary, and `git diff --check` passed; no live hardware, public network, MCP service, or user acceptance checks run. |
| [R04](implementation/REPAIRS.md#r04) | Immediate policy revocation | Done | Baseline `3c30df2`; correction 2 `5122244` validates inference redirect destinations, and correction 3 `ed1a95e` immediately shuts down app-owned MCP resources across startup races and reconnection. Workspace tests: 154 passed (23 API, 55 core, 7 daemon, 10 MCP, 37 memory, 22 tools; doc-tests 0); workspace clippy, formatting, bridge boundary, and `git diff --check` passed; no live hardware, public network, MCP service, or user acceptance checks run. |
| [R05](implementation/REPAIRS.md#r05) | Interrupted publication recovery | Done | `3ed14f0`; workspace tests: 151 passed (23 API, 53 core, 7 daemon, 9 MCP, 37 memory, 22 tools; doc-tests 0); `cargo fmt --manifest-path rust/Cargo.toml --all -- --check`; `cargo clippy --manifest-path rust/Cargo.toml --workspace -- -D warnings`; `powershell -ExecutionPolicy Bypass -File scripts/check_bridge_boundary.ps1`; `git diff --check`; no live hardware, public network, MCP service, or user acceptance checks run. |
| [R06](implementation/REPAIRS.md#r06) | Independent writers and readers | Done | `474b7db`; bounded OS file locking now covers RAG refresh/mutate/publish, independent owners reload clean generations, stale readers refresh or report recovery, and subprocess tests cover contention, interruption and lock release. Focused `cargo test --manifest-path rust/Cargo.toml -p piertanova-memory r06_ -- --nocapture` (6 passed); workspace tests 160 passed (23 API, 55 core, 7 daemon, 10 MCP, 43 memory, 22 tools; doc-tests 0); workspace clippy, formatting, bridge boundary and `git diff --check` passed; no live hardware or user acceptance checks run.  Confirmation corrections: see current handoff and FINDINGS.md. |
| [R07](implementation/REPAIRS.md#r07) | Complete vector-space rebuild | Done | `f8a4a94`; staged complete rebuilds now enumerate every registered source before replacing the vector artifact, preserve the prior index on missing/unreadable/embedding/metadata failures, validate injected embeddings at the pipeline boundary, and recover dirty interrupted publications without relabeling old-space vectors. Focused `cargo test --manifest-path rust/Cargo.toml -p piertanova-memory retriever::tests::r -- --nocapture` (12 passed); serialized workspace `cargo test --manifest-path rust/Cargo.toml --workspace -j 1 -- --test-threads=1` (163 tests passed: 23 API, 55 core, 7 daemon, 10 MCP, 46 memory, 22 tools; doc-tests 0); `cargo fmt --manifest-path rust/Cargo.toml --all -- --check`; `cargo clippy --manifest-path rust/Cargo.toml --workspace -- -D warnings`; `powershell -ExecutionPolicy Bypass -File scripts/check_bridge_boundary.ps1`; `git diff --check`; no live hardware, public network, MCP service, or user acceptance checks run.  Confirmation corrections: see current handoff and FINDINGS.md. |
| [R08](implementation/REPAIRS.md#r08) | Embedding backend identity | Done | `b715f48`; managed readiness now validates configured executable/model artifacts before startup, accepts only an app-owned child with the expected command arguments, confirms `/health` plus `/v1/models` identity, and persists a cached SHA-256 model fingerprint with pooling and preprocessing conventions. Focused `cargo test --manifest-path rust/Cargo.toml -p piertanova-memory embedder::tests -- --nocapture` (11 passed); serialized workspace `cargo test --manifest-path rust/Cargo.toml --workspace -j 1 -- --test-threads=1` (168 tests passed: 23 API, 55 core, 7 daemon, 10 MCP, 51 memory, 22 tools; doc-tests 0); `cargo fmt --manifest-path rust/Cargo.toml --all -- --check`; `cargo clippy --manifest-path rust/Cargo.toml --workspace -- -D warnings`; `powershell -ExecutionPolicy Bypass -File scripts/check_bridge_boundary.ps1`; `git diff --check`; no live hardware, model download, public network, MCP service, or user acceptance checks run.  Confirmation corrections: see current handoff and FINDINGS.md. |
| [R09](implementation/REPAIRS.md#r09) | Coordinated live configuration | Done | `886f8da`; Rust `RuntimeCoordinator` now revision-tracks saved versus active owners, applies policy/trust immediately, swaps embedding/model/chunk owners only at idle boundaries while preserving `Arc` snapshots, retains the prior owner after validated replacement failure, and exposes data-root restart status through a bridge JSON DTO. Focused regressions: 4 core coordinator tests and 1 API test covering both typed/JSON save routes; serialized workspace `cargo test --manifest-path rust/Cargo.toml --workspace -j 1 -- --test-threads=1` (173 tests passed: 24 API, 59 core, 7 daemon, 10 MCP, 51 memory, 22 tools; doc-tests 0); `cargo fmt --manifest-path rust/Cargo.toml --all -- --check`; workspace `cargo clippy --manifest-path rust/Cargo.toml --workspace -- -D warnings`; `powershell -ExecutionPolicy Bypass -File scripts/check_bridge_boundary.ps1`; `powershell -ExecutionPolicy Bypass -File scripts/test_flutter.ps1` (37 Flutter tests passed; FRB generator retained its dependency-version warning); `dart analyze` (no issues); `git diff --check`; no live hardware, model download, public network, MCP service, or user acceptance checks run.  Confirmation corrections: see current handoff and FINDINGS.md. |
| [R10](implementation/REPAIRS.md#r10) | Fallible storage initialization | Done | Through-C02 correction `abdf107` closes C2-6 concurrent daemon construction; 202 ordinary parallel workspace tests pass. Prior implementation `7971f5d`; daemon/scheduler and API runtime initialization now propagate typed SQLite/storage errors, status reports recoverable storage failures without starting scheduler/model services, config-save retry uses the shared durable owner, and tool/schedule routes no longer fall back to hidden stores. Isolated API regressions cover invalid/non-directory roots, exclusive SQLite locks, unwritable targets, bridge error/retry, and non-starting status. Workspace tests: 182 passed (30 API, 60 core, 7 daemon, 10 MCP, 53 memory, 22 tools; doc-tests 0); workspace clippy `-D warnings`; formatting; bridge boundary; `scripts/test_flutter.ps1` (37 passed; existing FRB dependency warning); `dart analyze`; `git diff --check`. Hardware/user acceptance and P07 all-target test-lint debt remain pending. |
| [R11a](implementation/REPAIRS.md#r11a) | Lifecycle and admission closure | Done | `348e04e`; verified owned child/adopted identity, actual child-exit detection, PID/argument reuse rejection, idle replacement admission and cancellation/failed-unload convergence. Targeted process tests: 13 passed; daemon tests: 7 passed; ordinary parallel workspace tests: 186 passed (30 API, 64 core, 7 daemon, 10 MCP, 53 memory, 22 tools; doc-tests 0); workspace clippy, formatting, bridge boundary and diff checks passed. No live model/GPU/user-acceptance check run. |
| [R11b](implementation/REPAIRS.md#r11b) | Hardware/context budget closure | Done | `88d123b`; Rust now distinguishes CPU, partial, and full GPU offload, rejects negative `-ngl`, scales estimated GPU weights by offloaded layers, keeps estimates separate from measured process allocation, and uses one profile-based context-budget calculation. Zero/unknown/unsupported/infeasible budgets remain unavailable. Targeted tests: 11 core config, 5 core budget, 6 API settings; ordinary parallel workspace tests: 192 passed (33 API, 67 core, 7 daemon, 10 MCP, 53 memory, 22 tools; doc-tests 0); workspace clippy, formatting, bridge boundary, and diff checks passed. No live GPU/model or user-acceptance check run. |
| [R11](implementation/REPAIRS.md#r11) | Lifecycle and admission integration acceptance | Done | `7652945`; direct RAG and embedding-status paths retain their `RuntimeLease` across awaits, while the production status/schema regression proves pending runtime replacement stays inactive during admitted work and activates only after the last operation releases. Multi-operation cancellation proves one cancelled task cannot release another task's admission. Focused regressions: 6 core runtime tests and 1 isolated API integration test; ordinary parallel workspace tests: 194 passed (34 API, 68 core, 7 daemon, 10 MCP, 53 memory, 22 tools; doc-tests 0); workspace clippy, formatting, bridge boundary, and diff checks passed. No live model/GPU or user-acceptance check run. |
| [R12](implementation/REPAIRS.md#r12) | Embedding cleanup and status | Todo | Reopened at `3214986`: C2-2 requires attempt-owned readiness publication/cleanup after shutdown, child exit and retry. Preserve `a8d5909`; see the correction acceptance in R12. |
| [C01](implementation/CONTEXT.md#c01) | Actual request accounting | Todo | Reopened at `3214986`: C2-3 requires per-HTTP-request accounting/capacity, including later tool turns. C2-1 summary/RAG history-capacity regression is fixed in `abdf107`. Preserve `8f94f06`; scripted payload capture is an automated prerequisite. |
| [C02](implementation/CONTEXT.md#c02) | Stream and session ownership | Todo | Reopened at `3214986`: C2-4/C2-5 require complete persisted tool-call groups, continuation correctness, independent stream buffers and operation-generation guards. Preserve admission and binding from `8f94f06`/`1b14281`; use the two ordered correction stages in C02. |
| [C03](implementation/CONTEXT.md#c03) | Session-correct diagnostics | Todo | |
| [C04](implementation/CONTEXT.md#c04) | Owned summarization | Todo | |
| [C05](implementation/CONTEXT.md#c05) | Owned cancellation | Todo | |
| [S01](implementation/SCHEDULING.md#s01) | Real schedule parsing | Todo | |
| [S02](implementation/SCHEDULING.md#s02) | Durable run claims/results | Todo | |
| [S03](implementation/SCHEDULING.md#s03) | Scheduled permissions | Todo | |
| [S04](implementation/SCHEDULING.md#s04) | Reminders and task controls | Todo | |
| [K01](implementation/SKILLS_SEARCH.md#k01) | Single installer/source identity | Todo | |
| [K02](implementation/SKILLS_SEARCH.md#k02) | Contained complete installation | Todo | |
| [K03](implementation/SKILLS_SEARCH.md#k03) | Skill provenance and controls | Todo | |
| [T01](implementation/SKILLS_SEARCH.md#t01) | Bayesian rating state | Todo | |
| [T02](implementation/SKILLS_SEARCH.md#t02) | Truthful search results | Todo | |
| [U01](implementation/DESKTOP.md#u01) | Global summon | Todo | |
| [U02](implementation/DESKTOP.md#u02) | Coherent settings | Todo | |
| [U03](implementation/DESKTOP.md#u03) | Chat and session polish | Todo | |
| [U04](implementation/DESKTOP.md#u04) | Knowledge/task/skills polish | Todo | |
| [M01](implementation/MEMORY.md#m01) | Explicit memory store/tools | Todo | |
| [M02](implementation/MEMORY.md#m02) | Scoped bounded injection | Todo | |
| [M03](implementation/MEMORY.md#m03) | Memory UI and portability | Todo | |
| [M04](implementation/MEMORY.md#m04) | Reviewed candidate learning | Todo | |
| [M05](implementation/MEMORY.md#m05) | Validated backup restoration | Todo | |
| [P01](implementation/RELEASE.md#p01) | Bridge and architecture gate | Todo | |
| [P02](implementation/RELEASE.md#p02) | Safe release bundle | Todo | |
| [P03](implementation/RELEASE.md#p03) | Startup and single instance | Todo | |
| [P04](implementation/RELEASE.md#p04) | First-run setup | Todo | |
| [P05](implementation/RELEASE.md#p05) | Production residue audit | Todo | |
| [P06](implementation/RELEASE.md#p06) | Current docs and user checklist | Todo | |
| [P07](implementation/RELEASE.md#p07) | Final automated gate | Todo | |

## Checks

From the repository root, substitute the affected crate during iteration:

```powershell
cargo test --manifest-path rust/Cargo.toml -p piertanova-memory
cargo fmt --manifest-path rust/Cargo.toml --all -- --check
cargo test --manifest-path rust/Cargo.toml --workspace
cargo clippy --manifest-path rust/Cargo.toml --workspace -- -D warnings
powershell -ExecutionPolicy Bypass -File scripts/check_bridge_boundary.ps1
powershell -ExecutionPolicy Bypass -File scripts/test_flutter.ps1
git diff --check
```

Run `dart analyze` from `flutter/`. Use `flutter build windows --release` from `flutter/` for native/packaging changes and P07. P02 supplies bundle preflight/fixture checks; P07 requires them too. Bridge-changing tasks use the supported Flutter script to keep Dart and the DLL matched. Pure widget iterations can use targeted Flutter tests once the native artifacts are current. Inspect test isolation after changing initialization paths. P01 must preserve isolated bridge tests while removing test-only environment behavior from the shipped build; a test-feature DLL and ordinary release DLL must have distinct verified build provenance.

Baseline details and six failing recipes are in FINDINGS.md. They are previous review evidence, not checks rerun while writing these documents. Original 46 findings and their task mapping are in [INVENTORY.md](implementation/INVENTORY.md).

## Current handoff

```text
Task: Through-C02 confirmation at 3214986; R12, C01 and C02 reopened; C03 waits.
Fixed in abdf107: C2-1 reserves summary/RAG before history; C2-6 serializes daemon construction/publication. Both failing-before regressions pass after correction, each complete fix under 100 changed lines. Detailed evidence and commands are in FINDINGS.md.
Checks: ordinary parallel workspace tests 202 passed (37/72/7/10/54/22); workspace clippy, formatting, bridge boundary, Dart analysis and diff checks passed. Fresh bridge/DLL Flutter script reports 38 passed; existing FRB dependency warning remains. The first new daemon test inherited another test's data-root override; explicit child environment isolation corrected it before the passing parallel rerun.
Next invariant: only the current non-retired embedding attempt may publish readiness or clean up its child.
Owner/entrypoints: memory/src/embedder.rs, ensure_ready/backend_status/shutdown and runtime retirement.
Failure transition: A exits, status reports failure, B starts, A completes late; also shutdown between validation and Ready publication. Follow R12 correction acceptance, then C01/C02. Hardware/user acceptance remain pending; protected data untouched.
```

Replace this block after each task (aim under 150 words): task/IDs, behavior, commit, exact checks, unresolved failure, next task/files. Use a small follow-up documentation commit if recording the implementation hash would otherwise require a self-referential commit.

## Completion contract

All 42 task cards, any inserted subtasks, migrations, actual UI flows, no-production-substitute audit and final automated gates must pass. Every original finding needs a verified disposition, including retained test-only behavior and the explicitly protected dump. Do not cut an existing promised feature merely to call the plan finished.

At P07 report **Implementation complete; independent confirmation and user acceptance pending.** A polished release candidate is the implementation target. Production readiness and measured GPU/performance/inference-quality claims require the subsequent independent review and real user results; the worker must not certify those from passing tests.
