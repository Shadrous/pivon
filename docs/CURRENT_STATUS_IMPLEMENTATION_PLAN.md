# Current-status implementation plan

Status: **C01 complete; C03, C04 and C05 remain reopened; C03 next. S01 waits.** C01 correction completed 2026-09-21 while preserving the existing C04/C05 working tree.

This index supersedes the old A-L order. Retain completed implementations and regression coverage. Historical command evidence remains in Git, AGENTS historical reports and [FINDINGS.md](implementation/FINDINGS.md); do not load it unless the assigned card references it.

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

### Evidence rules

For the assigned card, write three short lines before editing: **invariant; owner/entrypoints; failing transition**. Then select the applicable checks below. This replaces the accumulated R09/C02 safeguard lists; it is not a demand to audit the whole project per card.

- **Complete transaction:** test entrypoint → side effect → persistence → reopen → next operation. Check required content and complete protocol groups as well as counts/capacity. If mandatory content cannot fit, fail explicitly.
- **Owner and attempt:** distinguish session/resource identity from invocation/generation. Test repeated names with different IDs, A → B → A and late A completion after B. Cached artifacts require invalidation evidence; recovery requires evidence of owner death, not a blanket reset.
- **Shared contracts:** every new I/O entrypoint inherits existing policy, redirects, admission, configuration, capacity and error semantics. Trace its real consumer. Runtime work retains RuntimeLease through its final await; save/initial publication retain CONFIG_TRANSITION lock order. Never substitute stream counts or caller-guessed idleness.
- **Effect lifetime:** observe child exit, durable outcome or external acknowledgement. A dropped future, shared pointer or Ready flag alone is insufficient. Cleanup timeout must preserve ownership and truthful uncertainty. Include errors/close events and delayed UI futures, not only normal callbacks.
- **Independent owners:** use separate owners/processes when the contract crosses those boundaries. Give fixtures explicit private environments; avoid inherited data-root overrides. Preserve live claims and unrelated data. Existing storage cards retain full-coverage and literal-path recovery rules.
- **Bounds and arithmetic:** include auxiliary metadata in retention rules. Assert conservation after growth/eviction/clear AND semantic validity/capacity at boundaries; compare to observable retained data or final HTTP payload.
- **Evidence over counts:** first add the failing regression at the production boundary, then fix. Tests may substitute transport/process boundaries, never the ownership behavior under review. Ordinary parallel gates remain required; no retries, sleeps or serialization to hide failures. State source-only risks and hardware limits separately.

A handoff needs changed files, exact failing/passing command, remaining acceptance and next action. Keep status only in the ledger; remove stale imperative wording from completed cards. Split oversized work before broad edits rather than repeated context compaction.

## Execution ledger

Resume any Doing row first; otherwise choose the **first row whose state is not Done**. Keep at most one Doing row. The repository handoff is authoritative; do not depend on conversation memory. Run sequentially in table order; preceding rows are the default dependencies. A user-assigned later task may run only after its actual prerequisites are Done. States: Ready/Todo, Doing, Done, Blocked (with concrete missing prerequisite). No task may be marked Done with a failing required automated check. Add bounded discovered-defect rows before P07 rather than hiding unfinished code behind a TODO.

| Task | Outcome | State | Commit / exact checks / remaining issue |
|---|---|---|---|
| [R01](implementation/REPAIRS.md#r01) | Literal folder reconciliation | Done | 4b591fc |
| [R02](implementation/REPAIRS.md#r02) | Cancellation-safe unload | Done | 56790de |
| [R03](implementation/REPAIRS.md#r03) | Cached MCP capabilities | Done | fa2c6eb, 7836ccf |
| [R04](implementation/REPAIRS.md#r04) | Immediate policy revocation | Done | 3c30df2, 5122244, ed1a95e |
| [R05](implementation/REPAIRS.md#r05) | Interrupted publication recovery | Done | 3ed14f0 |
| [R06](implementation/REPAIRS.md#r06) | Independent writers and readers | Done | 474b7db |
| [R07](implementation/REPAIRS.md#r07) | Complete vector-space rebuild | Done | f8a4a94 |
| [R08](implementation/REPAIRS.md#r08) | Embedding backend identity | Done | b715f48 |
| [R09](implementation/REPAIRS.md#r09) | Coordinated live configuration | Done | 886f8da |
| [R10](implementation/REPAIRS.md#r10) | Fallible storage initialization | Done | abdf107, 7971f5d |
| [R11a](implementation/REPAIRS.md#r11a) | Lifecycle and admission closure | Done | 348e04e |
| [R11b](implementation/REPAIRS.md#r11b) | Hardware/context budget closure | Done | 88d123b |
| [R11](implementation/REPAIRS.md#r11) | Lifecycle and admission integration acceptance | Done | 7652945 |
| [R12](implementation/REPAIRS.md#r12) | Embedding cleanup and status | Done | 7cce5d1 |
| [C01](implementation/CONTEXT.md#c01) | Valid bounded requests | Done | `0808b90`; 236 workspace tests, focused C01 acceptance, clippy, formatting, diff and CLI checks pass; C03 next. |
| [C02](implementation/CONTEXT.md#c02) | Stream and session ownership | Done | 9aa32fe |
| [C03](implementation/CONTEXT.md#c03) | Invocation-correct diagnostics | Todo | C5-3: tool-call identity through export/UI; C5-2 bounds fixed in `fa2f7a0`. |
| [C04](implementation/CONTEXT.md#c04) | Summary claims and policy | Todo | C5-4/5: preserve working-tree implementation; correct live-owner recovery and shared inference contracts. |
| [C05](implementation/CONTEXT.md#c05) | Observed cancellation cleanup | Todo | C5-6: preserve working-tree implementation; observe child/effect termination and surface cleanup uncertainty. |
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
Task: C01 complete; C03 next, then C04/C05 before S01.
Baseline: 5bbc227 plus pre-existing C04/C05 working-tree edits; preserve those edits.
Implemented in `0808b90`: SlidingWindow now selects assistant tool-call envelopes with all matching results as atomic units, skips orphan/incomplete tool records, reserves the latest user prompt, and returns an explicit capacity error when mandatory content cannot fit. ContextManager propagates the error before engine/API/CLI HTTP entry. Added private-transport accounting, zero-send overflow, and SQLite-reopen acceptance regressions.
Next invariant: every diagnostic tool record carries invocation identity end-to-end, including same-name calls that complete out of order.
Owner/entrypoints: C03 diagnostic recorder → bridge/export DTOs → Flutter display. Preserve the working-tree C04/C05 implementation and use their active cards after C03.
Checks: 236 ordinary parallel Rust tests (41/99/7/10/57/22), focused C01 tests, workspace clippy, formatting, diff checks, and `piertanova-cli` check pass. No bridge/UI files changed; Flutter/bridge checks were not rerun. Hardware, live model and user acceptance remain pending.
```

Replace this block after each task, keeping only current evidence, unresolved acceptance and the next action. Completed command history belongs in Git/FINDINGS rather than every ledger row.

## Completion contract

All 42 task cards, any inserted subtasks, migrations, actual UI flows, no-production-substitute audit and final automated gates must pass. Every original finding needs a verified disposition, including retained test-only behavior and the explicitly protected dump. Do not cut an existing promised feature merely to call the plan finished.

At P07 report **Implementation complete; independent confirmation and user acceptance pending.** A polished release candidate is the implementation target. Production readiness and measured GPU/performance/inference-quality claims require the subsequent independent review and real user results; the worker must not certify those from passing tests.
