# Worker planning observations

Owner: independent reviewer/planning agent. Purpose: preserve evidence for a future **Plan creation for 5.6 Luna worker agents** skill requested by the user. No skill is created now. Execution state belongs only to CURRENT_STATUS_IMPLEMENTATION_PLAN.md; these notes contain no model recommendation or implementation prompt.

The user reports that several workers exhausted their context within a packet. Repository evidence supports the failure patterns below, but does not establish that they are unique to a particular model or caused by context compaction. Treat proposed causes as planning hypotheses, not measured model characteristics.

| Observed pattern | Repository evidence | Planning safeguard |
|---|---|---|
| A helper satisfies a contract while the real caller bypasses it. | R09 owner snapshots escaped admitted lifetimes; C01 tests the assembled window while the engine adds further requests. | Name the production entrypoint and final consumer in each card. Require a captured external effect: HTTP payload, reopened SQLite content or child termination. Keep helper tests, but do not use them as end-to-end acceptance. |
| Persistence is tested after writing, not after continuing from the saved state. | C02 persists tool results without the assistant call group; bound writes may leave the optional-session foreground continuation stale. | Require save → reopen → next real operation, including relational/protocol validity. Check the complete transaction rather than one record or count. |
| Stable entity identity is mistaken for operation identity. | C02 session-ID guards cannot reject an older A fetch after A → B → A; R12 old startup cleanup can target a replacement child. | Record owner ID plus attempt/selection generation. Explicitly test old completion after replacement, success, failure and cancellation. |
| Local accounting refactors leave downstream arithmetic unchanged. | C01 separates summary/RAG partitions but allocates history using only the reduced system partition. | Test conservation and capacity separately, with all relevant partitions nonzero and inputs at/over the limit. Trace every consumer of a renamed/redefined quantity. |
| Shared returned identity hides duplicate side effects. | R10 all first callers receive the same OnceLock pointer, but four constructors ran before publication. | Count actual construction/start/dispatch effects under a deterministic barrier; final pointer equality is insufficient. Include lock order in the correction. |
| A single event path is patched while adjacent paths remain unowned. | C02 guards normal stream events but leaves `onError`, delayed stats and return-to-session behavior inconsistent. | Enumerate event/future classes before editing; use a small transition matrix covering start, switch-away, return, terminal, error and disposal. |
| Completion prose claims more than the test proves. | C01 handoff says actual requests but defers payload capture; C02 claims accounting survives switching while switch deletes it. | For each claim give a named test and observable assertion. Label source inspection, isolated runtime tests and hardware evidence separately; do not defer safe scripted integration tests to user acceptance. |

For future plan design, prefer one invariant with a short transaction trace over a broad file-edit checklist. Give the worker starting files, a concrete failing scenario, the required observable result and adjacent behavior to preserve. Put the strongest integration regression early, before broad edits. Require a checkpoint containing current invariant, changed files, exact failing command and next action when context is tight; do not depend on conversational recall.

Do not turn this into an exhaustive checklist pasted into every card. Select the applicable failure transitions, keep one authoritative handoff, and split oversized work before implementation. A passing retry or serialized suite must never replace a reproducible ordinary parallel result.

Evidence baseline: prior R06–R09 confirmation in FINDINGS.md and through-C02 review of `3214986` on 2026-09-10. Update these observations only when a later review supplies concrete new evidence; do not automatically attribute every defect to worker capability.

## Through-C05 observations (2026-09-11)

Review base: committed `5bbc227` plus the pre-existing C04/C05 working tree. Existing attempt ownership, payload accounting and session buffers improved; the new defects are mostly contracts lost when composing those features. Baseline 229 tests passed; four separate probes still failed. See C5 findings for evidence levels and exact inputs.

| New observation | Evidence | Smaller, stronger planning instruction |
|---|---|---|
| A necessary check is treated as sufficient. | C01 payload fits only because the latest user prompt disappeared; a tool-result suffix fits without its call envelope. | Assert semantic validity AND capacity. Name content that must survive and what happens when it cannot fit. |
| Recovery is implemented as reset. | Constructing another manager clears a live summary claim. | Show two simultaneous owners before testing a dead-owner restart. Define the evidence that authorizes recovery. |
| New entrypoints reuse ownership but omit adjacent contracts. | Summary HTTP acquires leases but bypasses foreground policy/redirect handling. | List shared contracts for each new I/O entrypoint; reuse the existing path and test one adversarial transition through it. |
| Awaitable lifetime is confused with effect lifetime. | C05's DropProbe proves future destruction, not shell-child exit; timeout is logged before ordinary cancellation reporting. | Define the observable effect boundary. Test child exit, durable outcome and timeout uncertainty. |
| Entity labels are reused as occurrence keys. | Two read_file calls become one diagnostic item. | Use two identical names with different IDs/arguments and reverse completion order. |
| Bounds omit auxiliary state and mutation transitions. | Eviction notices grow; oversized mutation reports zero bytes while 100,036 bytes remain. | Bound metadata too; assert retained-state accounting after growth, eviction and clearing. |
| Plan state is updated in the index but not the cards. | C01/C02 cards still said reopened at 3214986 after ledger completion. | Keep status in the ledger; cards describe current contracts, not stale narrative. |

Planning change now: compress completed ledger evidence to commit references, replace accumulated safeguard sections with one small evidence checklist, and give each reopened card owner → retained behavior → exact remaining failure → observable acceptance. Carry only applicable lessons into S02/S03. Archive evidence in FINDINGS/Git rather than making every worker reread it.

We do not yet have a controlled comparison demonstrating a model-specific error rate or optimal card size. The proposed future skill should teach these evidence-backed planning constraints, not claim that more prose or a larger test count guarantees completion. No skill has been created.

## C01 follow-up and grouped execution (2026-09-22)

The user reports the latest pass used higher reasoning effort and took about 21 minutes versus approximately 15 previously. This is a single uncontrolled observation: the task and much more specific correction brief changed too; no token/quota measurement is available. Do not infer a causal improvement or cost ratio from elapsed time. Model recommendations and the user-facing execution prompt remain outside the worker plan.

Scoped inspection of `305221d` found that mandatory-prompt reservation, protocol-unit selection and fallible propagation now address the two concrete C01 failures. Fresh commands: `cargo test --manifest-path rust/Cargo.toml -p piertanova-core context::sliding_window::tests --quiet` (5 passed) and `cargo test --manifest-path rust/Cargo.toml -p piertanova-core c01_ --quiet` (2 passed). No new C01 blocker was established; this is not a full independent release review. Compared to its parent, the three changed Rust files add approximately 161 net lines before their test modules and 456 inside test modules. This classification excludes docs and is not a whole-repository size measurement.

The zero-send overflow test reaches ContextManager and observes an unused listener, rather than invoking the full public API; source propagation and the payload-capture companion provide supporting evidence. Keep distinguishing what a test executes from its broad name/description. Do not demand another whole-repository rewrite when the scoped contract is now satisfied.

Planning adjustment: keep small card contexts but let one coordinator dispatch the whole group, one child per card. This attacks repeated human handoffs and repeated discovery without asking one implementation context to absorb several subsystems. Concurrency is bounded by file ownership and dependencies, not the number of cards. The coordinator alone integrates, regenerates, runs consolidated gates and updates shared status. The index now maps every remaining card into six groups; no second execution ledger is introduced.

Next evidence to collect from normal group handoffs: elapsed group time, any known usage, reopened defects, shared-file conflicts and production/test/doc growth. Use the existing handoff, not a benchmark framework. More workers can increase total token use even when they reduce waiting. Scope reduction is a separate user decision; grouping alone cannot shrink the product's feature set.
