# Current-status implementation plan

Status: **G1 next: C03 → C04 → C05. C01 remains complete.** The 28 remaining cards are packaged into six coordinator-run groups (2026-09-22); use one user handoff per group.

This index supersedes the old A-L order. Retain completed implementations and regression coverage. Historical command evidence remains in Git, AGENTS historical reports and [FINDINGS.md](implementation/FINDINGS.md); do not load it unless the assigned card references it.

## Worker rules

1. Read repository instructions, this index, your card and only its referenced inventory/finding rows. Use applicable language skills. Inspect `git status` and current source before editing; preserve other work. Avoid loading the whole inventory, all task cards, generated bindings, runtime logs or historical milestone narration.
2. One group per user handoff; one delegated subagent per unfinished card, dispatched when its dependencies are ready. The coordinator owns integration, shared contracts, documentation and commits. Use the group execution rules below instead of the former single-worker prohibition. Workers do not delegate further.
3. Keep each child scoped to its card. If a card proves too large, record ordered checkpoints and resume that child with a compact handoff; split a genuinely distinct invariant in the existing ledger only when needed. Do not create a separate user task or repeatedly reload the full repository. Preserve changed files, failing command and next action before compaction.
4. **Rust owns configuration, persistence, policy, inference, lifecycle, tools, retrieval, trust, scheduling and memory.** The API/FRB facade forwards typed operations/DTOs; it is not a second domain engine. Flutter owns presentation. Windows runner owns narrow OS events. No hand-written SSE/tool/search/database fallback in Dart. Generate bridge glue; never hand-edit or commit ignored generated files.
5. **Final production behavior must be real.** No canned answers/vectors, dummy catalogs, fabricated measurements/progress, forced-success errors, dormant duplicate engines, inert promised controls or release-accessible test bypasses. Retain regression tests/doubles only in isolated test/dev builds, absent from the ordinary shipped dependency/configuration path. Real fallback providers, labeled estimates, design constants and historical evidence have legitimate uses.
6. Preserve all protected `data/**` and the tracked API runtime dump; do not read/delete them. Tests use private temporary roots, injected clocks/transports/OS actions. Resolve and validate Windows paths before recursive cleanup. No default tests contact public services, download models, benchmark GPUs, show notifications, change startup or mutate user data.
7. Workers run failing-before regressions and affected checks; the coordinator runs shared-contract/full gates on the integrated group tree. Consolidate redundant gate runs, not acceptance coverage. Keep ordinary parallel test mode. A failure, later relevant edit or changed binding requires the affected checks again; never hide races with sleeps/retries or weaker assertions.
8. Workers return concise evidence, not ledger edits. Only the coordinator updates card states, inventory, AGENTS and the current handoff, and stages explicit verified task paths. Record exact commands and commits once. Preserve baseline dirty edits; do not include unrelated work in a commit. Mark Done only after integration acceptance; no blanket completion by worker report.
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

## Group execution

The user has authorized this grouped delegation workflow. Run only the selected group, normally the first with unfinished cards. A fresh coordinator per group limits accumulated context; the user need not prompt each card. This groups existing acceptance, not new features or merged giant implementation tasks.

| Group | Outcome / cards | Dependency waves and collision rules |
|---|---|---|
| G1 | Runtime/context closure: C03, C04, C05 | C03 → C04 → C05. Diagnostic DTOs, shared inference and cancellation touch common API/engine/UI files: serialize edits. Later children may inspect their narrow boundaries while the active child implements. Preserve baseline C04/C05 changes. |
| G2 | Scheduling: S01, S02, S03, S04 | S01 → S02 → S03 → S04; parser → durable runs → permissions → delivery/UI. Avoid simultaneous schema/scheduler edits. |
| G3 | Skills and search: K01, K02, K03, T01, T02 | Two independent chains: K01 → K02 → K03 and T01 → T02. Parallelize across chains only after assigning shared factory/bridge/config files to one writer. |
| G4 | Durable memory and restore: M01, M02, M03, M04, M05 | M01 → M02 → M03 → M04 → M05. Schema/scope → injection → controls/export → reviewed candidates → complete restore. Same metadata/API/UI owners make concurrent writes unsafe by default. |
| G5 | Desktop completion: U01, U02, U03, U04, P03, P04 | U01 → P03 (summon then single-instance/startup); U02 → P04 (settings then setup); U03 and U04 have no intra-group feature prerequisite. Parallelize disjoint views/runner work, serialize main.dart, config, bridge and migrations. |
| G6 | Release candidate: P01, P02, P05, P06, P07 | P01 → P02 → P05 → P06 → P07. Bridge provenance → bundle → residue/inventory → current docs → final integrated release gates. |

All earlier groups are prerequisites for the next; within a group the arrows above replace implicit ledger-row ordering. The card ledger remains the single completion record. Completed cards stay closed unless concrete new evidence reopens them. G5 intentionally pulls P03/P04 forward from the old final-release sequence. G6 still depends on them.

### Coordinator procedure

1. Inspect Git status and record the baseline in the current handoff. Identify uncommitted work before delegation. Default to the current workspace with explicit file ownership; a checkout from HEAD alone would omit the existing C04/C05 edits. Never reset/stash/discard that work or copy protected data to seed a worker.
2. Keep at most two implementation children active, within actual tool capacity. Spawn each card's child just in time with only its card, finding IDs, prerequisites, allowed files and acceptance. Do not fork the whole review history. Assign one writer per shared file; workers request ownership expansion before editing another card's files. Sequential cards still get separate child contexts automatically, without another user prompt. No nested delegation.
3. Track active child/card, file ownership, fixed interface decisions and next wave in the existing handoff. The coordinator makes cross-card signature/schema decisions before dependent edits. Independent read-only investigation may overlap implementation; it must not mutate shared test/build artifacts.
4. A worker returns: changed files; failing-before/passing-after evidence; affected checks; unresolved acceptance. Target under 250 words, link to relevant code, no full logs or new report files. It does not commit, regenerate global bridge artifacts, update shared plan files or run whole-repository gates concurrently with another worker. The coordinator schedules those operations when writers are quiescent.
5. Review each result at its production boundary. Use Review for implemented cards awaiting integration; a dependent child may start only after the coordinator accepts the prerequisite interface and focused evidence. Reuse existing children for corrections. Run shared gates once on the quiescent integrated group, regenerate/build the bridge once after the final interface change, and retest after material corrections. Card-specific acceptance and P07's additional checks remain mandatory.
6. Mark group cards Done only after integration succeeds, update current contracts and commit only verified scoped changes. Report the group's result, exact checks, unresolved risks and next group; stop before starting another group. If context is exhausted, preserve one resumable handoff instead of asking the user to dispatch individual cards. If subagent tools are unavailable, state that limitation and process the group sequentially without claiming delegation occurred.

### Scope and growth control

Finish the existing promises. No new agent framework, second orchestration engine, generic plugin system, duplicate database owner, model/reranker, or wholesale UI redesign. Prefer existing implementations and focused helpers; remove superseded production paths in the same change. Reuse fixture setup when it avoids duplication, without replacing real acceptance with mocked ownership. Do not delete useful tests to achieve a line-count target. Grouping reduces handoffs and repeated setup; it does not itself reduce feature scope or guarantee lower token use.

At group completion report net handwritten production, test and documentation growth separately, plus any new dependency and why it is necessary. Exclude generated output, vendors, models and runtime data. Do not add a tracking subsystem for these counts. Defer optional additions outside the cards; removing an existing promised feature requires an explicit user scope decision.

## Execution ledger

Resume the active group/Doing cards from the handoff; otherwise select the earliest unfinished group. Start only dependency-ready children. Several Doing rows are allowed only for disjoint authorized file ownership. States: Todo, Doing, Review (implementation awaiting integration), Done, Blocked (concrete prerequisite). The coordinator owns state transitions. Do not mark Done with failed/unrun required checks. Add discovered acceptance gaps to the existing owning card where possible; do not silently expand scope.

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
| [C01](implementation/CONTEXT.md#c01) | Valid bounded requests | Done | `305221d`; 236 workspace tests reported by worker; 2026-09-22 scoped review reran five window and two C01 acceptance tests successfully; retained closed. |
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
Group: G1 next; children C03 → C04 → C05; no child launched by this planning pass.
Baseline: c5fd1f7 plus the existing uncommitted C04/C05 source/UI/tests; preserve them.
Retained: C01 correction 305221d passes this scoped review (five window + two acceptance tests). No new C01 blocker established; no full release certification.
Next child: C03, invocation identity through diagnostic recorder → bridge/export → Flutter. Read CONTEXT.md C03 and FINDINGS.md C5-3 only beyond ordinary repository instructions.
Coordinator: assign file ownership, serialize shared API/engine/main.dart edits, review each child result, integrate and run group gates, then mark cards Done together and stop before G2.
Current active children/file leases: none. Source code was not changed by the grouping pass.
Remaining: C03/C04/C05 acceptance remains open; hardware/live-model/user acceptance deferred. Model selection advice and copyable user prompt are outside this plan.
```

Replace this block at each checkpoint; retain only active children/file ownership, contract decisions, exact evidence and the next action. Card details and historical evidence remain in their existing files.

## Completion contract

All 42 task cards, any inserted subtasks, migrations, actual UI flows, no-production-substitute audit and final automated gates must pass. Every original finding needs a verified disposition, including retained test-only behavior and the explicitly protected dump. Do not cut an existing promised feature merely to call the plan finished.

At P07 report **Implementation complete; independent confirmation and user acceptance pending.** A polished release candidate is the implementation target. Production readiness and measured GPU/performance/inference-quality claims require the subsequent independent review and real user results; the worker must not certify those from passing tests.
