# Worker planning observations

## B1 acceptance and coordination (2026-09-22)

Source: coordinator task `01a0c937-feae-7370-b2bb-60989f0d1e04` (about 176.8 minutes) plus current code and independent probes in FINDINGS B1-1–B1-7. Three lanes were launched concurrently, but the coordinator again inferred idle from absent Cargo/Flutter processes and unchanged diffs. It later acknowledged workers had advanced asynchronously just before closure. No active subprocess is not evidence that an agent has stopped reasoning. Use actual task state/worker checkpoint; if interrupted mid-work, preserve the diff and resume that worker rather than automatically converting all lanes into coordinator work. This is an observed workflow failure, not proof of a model-specific quality difference or parallel speedup.

The fresh baseline's 282 Rust tests passed while three narrow probes failed. Daily DST was fixed locally; stale-claim and pause-before-start defects remain for S02. Source review also finds whole acceptance clauses missing, not merely edge cases: task sessions/MCP/lifecycle restoration, remote skill package resources, notifier outcome, root-correct update and UI failure states. Aggregate gates and new DTO fields were treated as completed product flows. This is not evidence of intentional corner-cutting.

New safeguards: before Done, give each card a compact acceptance coverage row in the existing handoff: requirement → production entrypoint → named observable test → unresolved gap. Group related requirements; no new report file or giant checklist. Missing behavior keeps the card open even when suites pass. Test alternate sources and entrypoints: daily versus cron, Local versus URL/repository installs, real partial search nodes versus empty fixtures. Keep injection at external boundaries; a test-only early success return or replacement of the entire executor cannot establish production orchestration. A configured/displayed field requires its actual consumer, not just serialization. Cap coordinator takeover scope to the missing acceptance; retain small cards and parallel independent lanes. No new skill is created.

## Coordinator takeover and parallel batches (2026-09-22)

Source: task `Complete G1 corrections before G2` (`01a0c8ea-f537-7843-8deb-79de2712a0bc`) and its two child histories. The coordinator turn lasted about 68.3 minutes. C04 child `01a0c8eb-a8a0-7450-bfd6-7edc4bb3350f` was interrupted after 400 seconds: it had edited metadata/summarizer/test-feature wiring, run a failing-before/passing-after regression, and reported 18 summarizer and 7 metadata tests passing plus library clippy. Its default-feature wiring still needed attention. The coordinator's claim of no usable result did not distinguish incomplete acceptance from an existing useful patch. C05 child `01a0c8f2-ba37-7353-877e-0f4e537f3046` was interrupted after 244 seconds while actively working through Windows containment. These records do not establish that either child had completed acceptance or that takeover improved quality.

Planning error: the narrow C04 metadata/summary correction and C05 shell correction had disjoint file ownership, yet the plan forced them into a sequence. Artificial edges converted delegation into waiting; short polling timeouts were then treated as failure. Revised rule: only real data/interface dependencies and exclusive file leases block implementation. Before takeover, inspect the partial diff and ask for a checkpoint; retain working edits and name the missing acceptance. Elapsed wait alone is not failure. Do not impose another arbitrary agent deadline.

The index now schedules B1 across scheduling/skills/trust, B2 across memory/Windows/desktop, and B3 across bridge/bundle work before dependent final audit. Three implementation slots may run simultaneously; cards remain bounded child contexts. Coordinator-owned shared insertions and one build/test slot prevent edit/cache collisions without serializing independent domain work. This supersedes the earlier whole-group ordering and two-worker cap. Batch size increases coordinator review load, so retain concise handoffs and transfer only contracts/evidence between card contexts. Measure observed overlap and takeovers in the existing handoff; no claimed speedup or token savings until observed. This is a planning-only pass, not independent certification of the corrected G1 code. No skill is created.

## GPT 6 Luna wave and continuous oversight (2026-09-23)

User-reported implementation model for the latest B1 follow-up is GPT 6 Luna; do not attribute this wave to GPT 5.6 Luna. Actual production-path fixtures, typed process results and schema validation improved. Same-owner cancellation was covered, but independent-owner cancellation was missed (B1D-1); new tests also mutated a shared lifecycle singleton and an ordinary parallel run failed (B1D-2). A nested Result match discarded an exit-observation error (B1D-3, fixed by reviewer with a failing-before/passing-after regression). These are observed composition/ownership errors, not a measured model quality comparison.

Planning lessons: choose the ownership scope from the supported production contract before choosing fixtures; inspect nested results and the final durable status, not merely join/kill success; when introducing real-path tests, inventory their global mutations and isolate the complete fixture. One normal parallel pass can miss a race, so inspect the isolation mechanism instead of requesting repeated green runs as proof. Retain useful prior fixes and reopen only the unmet transition.

The user now wants continuous economical oversight through all remaining batches. The existing index contains the coordinator correction loop; routine defects return to their worker, tiny complete fixes may be local, and shared-file implementation can be leased to a worker rather than making the coordinator a second implementation engine. No new tracking system or skill is created. Final independent review remains separate from implementation and user acceptance. Model selection is supplied by the user's launch prompt, not embedded in card instructions.

## B1 correction confirmation (2026-09-23)

The correction improves claim fencing, package installation, provenance UI and task transcripts. Fresh 311 Rust/47 Flutter tests pass, yet two focused failure probes fail (FINDINGS B1C-2/4). Do not infer deliberate corner cutting or a model/reasoning effect from this sample.

The most costly repeated pattern is a test seam moving above the behavior under review: `run_test_agent_transport` sounds like transport injection but reimplements tool orchestration and applies stricter policy than the production engine. Require the worker to identify exactly which production function executes after injection; the coordinator inspects that route and its strongest assertion before accepting it. Inject bytes/process responses, not permission or completion decisions.

Two related gaps confuse successful wrappers with successful effects: shell Ok contains a failed process exit; notifier Ok means the child started, while delayed failure only logs. For effect cards, record the terminal observable result and assert its propagation to reopened durable state. The cancel button now preserves history but still cannot stop a running effect: exercise the control after effect admission, not just before it. Search schema tests checked outer fields but omitted malformed array entries; include one structurally invalid nested value and one legitimate grouped value.

Keep these concrete cases in S03/S04/T02, not an expanded universal checklist. Reopen only those three cards and retain accepted work. Their independent scheduling, notifier and parser edits can overlap; the coordinator alone integrates the shared scheduler caller. No skill is created yet.

## G1 confirmation evidence (2026-09-22)

Integrated invocation identity and shared summary transport improved; private cross-process and durable-result coverage is materially stronger. Grouping delivered one user handoff, but this sample does not isolate reasoning effort or prove lower usage. The supplied diff includes pre-group C04/C05 work, so its growth cannot all be attributed to the coordinator run.

Fresh 252-test Rust suite passed while two targeted Windows probes failed (FINDINGS G1-1/G1-2). New pattern: a degraded fallback satisfies a superficial success assertion while the intended mechanism never initializes. The shell test's parent marker precedes child creation and its delayed-effect check runs immediately. Require an assertion that the intended backend/containment was acquired, a child-origin readiness signal, and observed child exit. The coordinator should inspect the strongest assertion and failure branch for each claimed invariant before marking Done, rather than relying on the worker's test name or aggregate count.

G1-3 repeats uncertainty-as-certainty at a new boundary: failed process inspection is treated as owner death. For recovery/cleanup cards, explicitly distinguish positive evidence, negative evidence and unavailable evidence. Consult authoritative SDK definitions for narrow OS glue and test real setup failure. Keep these instructions in the owning cards; avoid expanding every future prompt. Preserve working C01–C03 and C04 transport; reopen only the specific ownership/containment gaps. No new skill or report framework is created.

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

## Historical AGENTS checkpoint before Q06 (2026-09-26)

Retained historical milestone narratives and API sketches. Superseded by current AGENTS contracts and the sole Q01–Q07 ledger; these are not executable handoff instructions or fresh acceptance evidence.

## 4. Milestone Roadmap & Technical Contracts

M1–M14 below are historical milestone reports. Their old test counts, architecture descriptions, and hardware timings are not current release acceptance evidence. The B1/B2/B3 status bullets and [current plan](docs/CURRENT_STATUS_IMPLEMENTATION_PLAN.md) supersede them where the implementation has changed. Hardware and performance observations still require the separate [user checklist](docs/USER_ACCEPTANCE.md).

- **✅ M1: Core Inference Loop** — Managed `LlamaServerProcess`, SSE streaming, thinking suppression, CLI chat (`piertanova-cli`).
  *Historical RTX 3060 Mobile observation:* Earlier inference and unload figures were not reproduced by the current release gate; use the target-machine checklist before quoting throughput or timing.
- **✅ M2: Tool System** — Unified `Tool` trait, Native tools (`read_file`, `write_file`, `shell_exec`, `ripgrep_search`), Skills reader & finder (`~/.agents/skills/` primary + workspace fallback), MCP stdio client (`rmcp` v3.1.4 SDK, `mcp_servers.json`), human-in-the-loop permission gate, and multi-turn `ToolDispatcher` in `piertanova-core`.
  *Verification:* 100% passing tests in `piertanova-tools`, `piertanova-mcp-client`, `piertanova-core`, and automated CLI multi-turn tool calling loop.
- **✅ M3: RAG Pipeline** — `TurboVec` (2-4 bit scalar-quantized vector index with asymmetric dot product and binary disk persistence) + SQLite/Lance metadata store with SHA-256 incremental document hashing + `nomic-embed-text-v2` CPU embedder (0 bytes GPU VRAM used) + recursive code/markdown chunker + native `rag_search` and `index_folder` agent tools with CLI integration (`/index`, `/rag`).
  *Verification:* 100% passing unit & end-to-end tests in `piertanova-memory` and `piertanova-tools`.
- **✅ M4: Context Manager** — Model-agnostic 16K sliding token window with VRAM-safe budget scaling, asynchronous non-blocking background hierarchical summarization (`tokio::spawn` driving `is_summarizing` pulse state), SQLite branching session trees with parent-pointer message graphs, semantic smart tool truncation (`ripgrep`, `read_file`, `shell_exec`), ephemeral `InjectedMemory` for clean RAG grounding, and persistent CLI chat (`/session`).
  *Verification:* 100% passing unit & integration tests across `piertanova-memory`, `piertanova-core`, and `piertanova-api`.
- **✅ M5: Flutter GUI & Full Tool Parity** — Three-state overlay (`InputBar` → `Working` → `Docked`), Dark Tech aesthetic (`#0A0A0A` obsidian with `#4A9EFF` cyan/blue accent), bespoke vector Piertanova logo with animated particle orbit, interactive expandable action badges ("Pondering...", "Tinkering..."), 100ms-throttled Markdown token streaming maintaining 60 FPS, hardware-aware Safe Context Slider (4K, 8K, 16K [default], 32K [safe limit for 6 GB RTX 3060]), non-blocking FFI tool approval (`tokio::sync::oneshot`), stream cancellation (`CancellationToken`), visual Context Budget Meter with proportional partitioning, Skills Store with manifest security inspection preview, Layered Settings (General, Hardware, Advanced, Experimental), and 100% CLI ↔ GUI tool unification (`get_current_time`, `web_search`, `read_file`, `write_file`, `shell_exec`, `ripgrep_search`, `rag_search`, `index_folder`, `skills_reader`, `skill_finder`) with single-source-of-truth Rust schemas (`get_all_tool_definitions()`), parallel `tokio::task::JoinSet` tool execution, and internet access kill-switch propagation.
  *Verification:* 100% passing tests across all 6 crates in `rust` workspace and full Flutter test suite.
- **✅ M6: Daemon & Resource Monitor** — Background watchdog daemon (`PiertanovaDaemon`), managed process lifecycle, NVML GPU telemetry with unavailable states, resource-pressure detection, Sleep/Wake controls, Windows Run-key autostart, in-memory `AppJournal` telemetry, and Flutter daemon controls. Later ownership and cancellation corrections supersede the original lifecycle implementation.
  *Historical RTX 3060 Mobile observation:* Earlier process-teardown and wake timings did not separate process exit, GPU allocation reuse, and first-token readiness, and were not reproduced in the current gate. Current measured results remain pending the target-machine checklist.
- **✅ M7: Search & Trust Graph** — Atomic query decomposition (<2ms heuristic/NLP clause and entity splitter), multi-provider asynchronous parallel fan-out via `tokio::task::JoinSet` (DuckDuckGo Instant Answer API, DuckDuckGo HTML Lite scraper, Wikipedia summary API, configurable SearXNG), Bayesian source trust scoring (1–10 scale) seeded with ~100 curated authoritative domains and persisted in SQLite `source_trust`, trust-weighted composite ranking ($\alpha \cdot \text{Trust} + (1-\alpha) \cdot \text{Relevance}$), citation synthesis with domain confidence badges, native `deep_search` & `rate_source_trust` tools, enriched `web_search` trust tags, persistent CLI commands (`/trust`, `/deepsearch`), and Flutter GUI Search & Trust Graph management sub-panel with inline color-coded badges. Strict modular layout with all files <300 LOC.
  *Verification:* 100% passing tests across all 6 crates in `rust` workspace and full Flutter test suite.
- **✅ M8: Polish & Packaging** — Unified Data & Privacy hub in Flutter Settings with live storage telemetry (sessions, messages, summaries, chunks, trust domains, scheduled tasks, SQLite DB footprint), 1-click Desktop session debug log exporter (`.md` format with full reasoning/thought streams in collapsible `<details>` blocks and tool execution traces), full database JSON backup exporter, typing-enforced `DELETE` safety confirmation modal for destructive wipes, partition reset APIs, automated Windows Task Scheduler & Registry autostart service installer/uninstaller scripts (`scripts/install_service.ps1`, `scripts/uninstall_service.ps1`), production release bundling pipeline (`scripts/build_release.ps1` with SHA-256 manifest and portable zip), MSIX packaging with `signtool.exe` code signing support (`scripts/package_msix.ps1`), and CLI slash commands (`/export`, `/backup`, `/debuglog`, `/storage`).
  *Verification:* 100% passing tests across all 6 crates in `rust` workspace (88 unit/integration tests passing) and Flutter test suite (33 tests passing). 0 compiler warnings, 0 clippy warnings, 0 dart analyze issues.
- **✅ M9: Agent Skills, Telemetry & Stream Harness** — Dynamic Agent Skills discovery (`~/.agents/skills/`, `.agents/skills`), calibrated context budget telemetry (`system_tokens` factoring 16-tool OpenAI schema footprint), Pre-Tool Text Buffer isolating preliminary monologues during thinking, mandatory language skill check before touching code, live animated action indicator above the text box, and unified `read_skills`/`find_skills`/`install_skill` execution across CLI and Flutter GUI.
  *Verification:* 100% passing tests across all 6 crates and full Flutter test suite. 0 compiler warnings, 0 clippy warnings, 0 dart analyze issues.
- **✅ M10: Production Mock Removal & Concurrency Hardening** — Complete elimination of all hardcoded mocks, synthetic fallback responses, phantom skills manifests, static in-memory trust domains, and hardcoded magic telemetry numbers across Rust and Flutter. Direct SQLite WAL (`PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000;`) multi-process concurrency, live `Stopwatch` elapsed sleep/wake measurement, authentic SQLite storage telemetry, and `#[doc(hidden)]` cross-crate test helper scoping.
  *Verification:* 108 Rust unit tests passing across all 6 workspace crates and 52 Flutter tests passing (100% pass rate). 0 compiler warnings, 0 clippy warnings, 0 dart analyze issues.
- **✅ M11: Robust Tool Call Extraction & Multi-Turn Reasoning Stream** — Complete elimination of reasoning loops and tool call drops for thinking models. Mirrored 5-vector tool extractors in Dart (`_extractEmbeddedToolCalls`) and Rust (`try_extract_embedded_tool_call`) supporting balanced-brace nested JSON, markdown blocks, `call:<name>{...}` syntax, `<tool_call>` XML tags, and thought-embedded tool calls. Safe empty-string (`content: ""`) assistant history sanitization preventing schema rejection, thought block and preamble stripping across turns, universal Turn 0 preamble buffering with 0% token leakage, and desktop autofocus retention across turns.
  *Verification:* 108 Rust unit tests and 54 Flutter unit/integration tests passing (100% pass rate). 0 compiler warnings, 0 clippy warnings, 0 dart analyze issues.
- **✅ M12: SearXNG Native Windows Primary Provider & Search Hardening** — Full integration of SearXNG Native Windows (`http://127.0.0.1:8888`) as primary search provider across Rust backend (`WebSearchTool`, `FanoutEngine`) and Flutter bridge (`_executeWebSearch`), complete removal of brittle tertiary DuckDuckGo HTML scraper fallback, strict empty API answer reporting preventing model hallucinations, and Bayesian domain trust tags.
  *Verification:* 100% passing tests across all 6 crates in `rust` workspace and full Flutter test suite. 0 compiler warnings, 0 clippy warnings, 0 dart analyze issues.
- **✅ M13: Anti-Narration System Prompt Alignment & Stateful Streaming Tag Parser** — Complete elimination of simulated waiting hallucinations and tool planning narration in conversational prose. Authoritative anti-narration and anti-waiting directives synchronized across Rust (`config.rs`) and Flutter (`config_model.dart`, `_buildGroundedSystemPrompt`), stateful chunk-sliding `StreamingTagParser` preventing split `<thought>` / `<think>` tag token leakage and reasoning lock, Vector 8 prose-formulated tool extraction, and resilient stream event completion fallback.
  *Verification:* 108 Rust unit tests passing across all 6 workspace crates and 56 Flutter unit/widget tests passing (100% pass rate). 0 compiler warnings, 0 clippy warnings, 0 dart analyze issues.

- **✅ M14: Generated Flutter ↔ Rust API Convergence & Modular Diagnostics** — Production Flutter inference now uses generated `flutter_rust_bridge` 2.13 bindings (`flutter/lib/bridge/generated/`) and a narrow primitive DTO facade (`rust/crates/api/src/bridge.rs`) over the Rust-owned context/tool/approval/cancellation engine. The GUI initializes persisted Rust configuration, allocates exact stream IDs, forwards tool approvals and cancellation, and no longer runs its own production SSE/tool/search loop. Rust diagnostics are isolated in `core/src/debug.rs`, disabled by default, persisted through Settings, and exposed in a dedicated Flutter Debug settings tab/repository. Windows CMake and release packaging place `piertanova_api.dll` beside the executable.
  *Verification:* Live generated-Dart-to-Rust probe answered “What was the height of Atatürk?” with `1.74 m (5 ft 8.5 in)` after a Rust-owned `web_search` tool turn; 109 Rust tests passing across 6 crates; 57 Flutter tests passing; `dart analyze` and clippy clean.

- **✅ Post-M14: Rust Ownership Hardening (automated implementation)** — The generated bridge exposes Rust-owned JSON DTO endpoints for configuration, sessions/messages, context telemetry, tool schemas, hardware/model discovery, scheduling, skills, trust, storage, exports, RAG, memory and destructive data operations. Flutter’s legacy SSE/tool/search/RAG/trust/scheduler/session/hardware fallbacks have been retired; B1/B2/B3 corrections are complete through P07.
  *Historical P07 gate:* Rust workspace 424/424, matched Flutter 129/129, all-target Clippy, static analysis, release builds and independently inspected unsigned package passed. The current post-P07 gate is below; live model/GPU/daemon observations, independent Astra review and user acceptance remain pending.

- **✅ Post-P07 model setup follow-up (2026-09-25)** — The user-test investigation found that configured SearXNG at `127.0.0.1:8888` had no listener; the local optional environment passed an isolated `/healthz` probe but is neither started nor bundled by the app. Nomic v2 was missing and its deletion could not be attributed; the publisher GGUF was restored under protected `data/models/` with exact SHA-256 validation. Setup now offers fixed publisher-backed Gemma and Nomic download/select controls. Rust owns network policy, verified temporary transfer and atomic publication, cancellation, path selection and Nomic filename resolution; Flutter displays typed status/progress through the generated bridge. An independent Luna xhigh source review closed policy, cleanup and config-race findings and found no remaining actionable defect. The dirty baseline and previous release artifacts were preserved.
  *Historical model-setup source gate:* Ordinary parallel Rust workspace 433/433, matched Flutter 135/135 including native bridge smoke, all-target Clippy, rustfmt, full Dart analysis and bridge boundary/fixtures passed. Its first Windows bundle was superseded by the launch correction below.

- **✅ Post-P07 GUI launch and package correction (2026-09-25)** — The user-reported silent exit reproduced with code 1 because the release allowlist omitted Flutter's required `data/app.so`. Builder and MSIX allowlists and a failing-before/passing-after release fixture now require and package it. A live isolated launch exposed a second issue: the daemon journal created `data/logs` under the package working directory. Daemon construction now logs under its configured writable data root; CWD-based default logging is retired, and its package regression runs in an isolated child. Three scheduler tests use private journal roots. An existing cancellation fixture's connection deadline was aligned with its shell tool timeout after a parallel-suite failure. The final source-matched portable GUI opened a responsive window from its bundle, closed cleanly, and created no new package entries. The old portable and MSIX candidates are superseded.
  *Current verification:* Ordinary parallel Rust workspace 434/434, matched Flutter 135/135 including native bridge smoke, all-target Clippy, rustfmt, full Dart analysis, bridge boundary/fixtures, release bundle fixtures and `git diff --check` pass. Ordinary Rust and Flutter Windows release builds, final isolated GUI launch, and a real unsigned MakeAppx package pass. The final artifact paths and hashes are in the [sole current plan](docs/CURRENT_STATUS_IMPLEMENTATION_PLAN.md). No model/GPU/search-quality or independent Astra/user acceptance is implied.

- **✅ Post-P07 live GUI search/setup correction (2026-09-25)** — The user's Atatürk screenshot exposed irrelevant fallback results while separately started optional SearXNG had no listener. The existing local SearXNG environment was started on port 8888 for a current-machine probe, then stopped across an interrupted agent session; a later background restart was rejected by automatic approval review. It remains outside the portable bundle and app lifecycle and is not currently verified running. Direct Rust `web_search` now selects substantive matches before its five-result cap, handles measurement-only height evidence and object-height collisions, and gives truthful empty/outage guidance. Production contextual search and source-rating tools share the active persisted `TrustStore` instead of default neutral tags or an unconfigured rating tool. Setup explains that the managed CPU embedding backend starts only when indexing or semantic search requires it, and distinguishes a refused SearXNG connection from an inconclusive timeout. The screenshot's stated second search was model reasoning prose, not a received tool call; no orchestration defect was proven. Targeted independent Luna review accepted the final source. The new portable GUI and hashes are in the [sole current plan](docs/CURRENT_STATUS_IMPLEMENTATION_PLAN.md); keep the DLL and `data/app.so` beside the EXE.
  *Current verification:* Ordinary parallel Rust workspace 442/442, matched Flutter/native smoke 135/135, all-target Clippy, rustfmt, full Dart analysis, bridge boundary/fixtures, release fixture, `git diff --check`, ordinary Rust and Flutter Windows release builds, isolated packaged-GUI open/clean close, ZIP validation and real unsigned MakeAppx pass. The private release fixture's PowerShell junction cleanup was corrected; one marked temporary root left by the earlier failed fixture could not be cleaned because automatic policy review rejected the removal. Live model/GPU answer quality, user retest and independent Astra review remain pending.

- **✅ Managed SearXNG lifecycle correction (automated implementation complete, 2026-09-26)** — The portable GUI starts bundled SearXNG while internet tools are enabled and stops its owned child on quit, analogous to managed llama. Core process ownership, API/CLI forwarding, Flutter boot/quit/toggle wiring and setup status are implemented. The shared owner uses private per-user settings, a unique secret, child and listener identity checks, offline cancellation, bounded retry and Windows Job Object containment; it never adopts or kills a foreign listener. The relocatable Python/SearXNG runtime passed `/healthz`, `/config` and offline JSON search without system Python on `PATH`; package contents are pinned by canonical digest and strict release/MSIX allowlists. A first packaged-GUI smoke exposed that `/config` exceeded the 64 KiB readiness cap and caused child restart. A real-package Rust probe failed before/passed after raising the bounded cap to 1 MiB, then passed against the final bundle. The bundled default removes the Wikidata engine because it sent a SPARQL request during startup; a relocated fixture using the shipped settings recorded zero outbound startup requests while preserving web search. Ordinary parallel Rust workspace 449/449, real-package probe 1/1, all-target Clippy, rustfmt, matched Flutter 139/139, bridge boundary/fixtures, full Dart analysis, release fixture and diff check pass. Final-source portable ZIP and real unsigned MakeAppx MSIX pass with a trusted builder manifest; artifact paths and hashes are in the [sole current plan](docs/CURRENT_STATUS_IMPLEMENTATION_PLAN.md). Automatic policy review rejected a second background GUI launch, so the final bundle has not been directly GUI-launched; user retest, live model/GPU/search quality and independent Astra review remain pending. Preserve the dirty baseline and protected `data/**`.

- **✅ B1 follow-up confirmation (2026-09-23)** — S01–S04/K01–K03/T01–T02 are Done. S03 now carries cancellation from an independent scheduler through a durable, run-scoped SQLite marker to the owning child, observes cleanup, and persists the terminal result without cancelling a later run. The three daemon tests mutating the process-global lifecycle share a narrow async guard and restore Unloaded state. Preserve the prior actual-dispatch policy, typed shell results, notifier submission, task controls and truthful search corrections. See FINDINGS B1C/B1D and the sole plan ledger.
  *Implementation-worker verification (before the independent B1D review below):* The 2026-09-23 confirmation initially found exit 7 and delayed notifier failures; the follow-up closes those probes with durable regressions. The integrated workspace passes 328 Rust tests (50 API, 109 core, 23 daemon, 10 MCP, 85 memory, 51 tools) and 49 Flutter tests. Workspace formatting/clippy, bridge boundary, `dart analyze`, and `git diff --check` pass. The test script regenerates/builds the matching bridge DLL and retains the known FRB dependency-version warning. Tests use private HTTP, inference, loopback-child and notifier fixtures; no protected runtime data or actual notification visibility was exercised. Independent confirmation, live hardware/daemon checks and user acceptance remain pending.

- **✅ CLI/GUI Capability Parity & Runtime Reasoning** — CLI and GUI now share application-owned MCP configuration discovery and connect the same configured MCP tools into their `ToolDispatcher` instances. CLI management commands cover model discovery/selection/load/offload, thinking and debug controls, live VRAM/autostart status, sleep/wake, trust deletion/reset, vector-cache wiping, and permanent conversation deletion. Destructive CLI operations require the same exact `DELETE` confirmation contract as the GUI. `thinkingLevel` is clamped and applied to every llama-server request through `chat_template_kwargs` and an effective generation budget in both interfaces; the GUI exposes Quick/Balanced/Deep selection.
  *Verification:* 22 API, 39 core, 7 daemon, 9 MCP, 24 memory, and 18 tools Rust tests passing; 37 Flutter tests passing; `dart analyze` and clippy clean.

- **✅ Stale/Static Remediation Slice** — Removed fabricated VRAM/status defaults and active DuckDuckGo HTML scraping, confined resource/MCP/process mocks to test builds, retired the static online skill catalog, made Flutter context and settings telemetry unavailable-aware, aligned Rust/Dart defaults, wired daemon/trust controls through persisted Rust configuration, removed ignored Flutter history/context parameters, connected FRB debug export to Rust-owned live diagnostics, hardened Windows quit/model lifecycle handling so taskbar shutdown unloads the live server and model changes take effect on the next load, and made every GUI boot create a fresh active session while keeping persisted sessions available for explicit Docked-view selection. The tracked runtime dump under `rust/crates/api/data/logs/` remains untouched because it contains captured prompts, paths, and tool schemas and requires an explicit data-cleanup decision.

- **✅ Skills Storage & Expert Prompt Slice** — The base system prompt contains only a short instruction to query the app-managed Skill Storage; it embeds neither a Skills catalog nor filesystem locations. The harness refreshes title, description, version, author, and location metadata from the authoritative skill folders, while full `SKILL.md` bodies are loaded on demand through `read_skills`. Context telemetry and the Flutter meter expose `skills_tokens` only for actually loaded skill output, independently from `system_tokens`. The user-editable system prompt is persisted and applied live from the Experimental settings tab.

- **✅ R12: Embedding lifecycle and status closure** — Managed CPU embedding startup has one detached owner shared by concurrent callers, retains cleanup ownership across caller cancellation, reports Missing/Starting/Ready/Failed without starting from status reads, validates ownership and model fingerprints before and after each child load, and terminates failed, retired, and quit-time embedding children. Each startup child is bound to an attempt generation under the lifecycle mutex, so late completion cannot publish or stop a replacement and shutdown is terminal. Configured chunking/overlap and partial ingestion failures remain Rust-owned and cross the bridge as durable DTO results; the Flutter quit path now shuts down the daemon, MCP transports, inference streams, and embedding runtime.
  *Verification:* `7cce5d1`; 16 focused embedder tests and 205 ordinary parallel Rust workspace tests passed (37 API, 72 core, 7 daemon, 10 MCP, 57 memory, 22 tools; doc-tests 0); workspace clippy, formatting, bridge boundary and diff checks passed. No DTO changed. Live model/GPU telemetry, real listener adoption and user acceptance remain pending.

### Current completion snapshot and historical handoff (2026-09-25)
- **✅ B1/B2/B3 implementation complete through P07:** The preserved dirty working tree at HEAD `a1c9865` implements every card in the [sole plan ledger](docs/CURRENT_STATUS_IMPLEMENTATION_PLAN.md); no reset, stash, commit, protected-data access, signing or install occurred. P02's exact bundle allowlist and caller-supplied builder-manifest digest reject extra, stale-hash and rechecksummed allowed-file mutations before MakeAppx. P05 reconciles all 46 inventory IDs and independently accepts the final unsigned artifact; P06 documentation and [user checklist](docs/USER_ACCEPTANCE.md) match current behavior. P07 passes ordinary parallel Rust workspace 424/424, six named confirmation regressions, all-target Clippy with warnings denied, rustfmt, full `dart analyze`, the 57-file bridge boundary and fixtures, matched Flutter 129/129 including native DLL smoke, ordinary Rust release and Flutter Windows release builds, and final-source portable ZIP/real unsigned Windows SDK MSIX validation. The API DLL matches Rust release, Flutter release and bundle by SHA-256. The signed/installable distribution, live model/GPU/notification/startup observations, independent Astra review and user acceptance remain separate. Exact artifact paths/hashes and gate details are in the ledger. Earlier dated checkpoints below are historical and do not reopen completed cards.
- **Scoped C01 confirmation:** inspected `305221d` and reran five sliding-window tests plus two C01 acceptance tests successfully. The latest correction addresses the prior prompt-loss/orphan-tool failures; C01 remains closed. No source change was made by this grouping pass. The 236-test workspace result below is the implementation worker's prior evidence, not a fresh full-suite run today. No model/GPU/user acceptance was performed. No new feature or architecture layer is authorized by regrouping.

- **G1 correction accepted: C04/G1-3 then C05/G1-1/G1-2; C01–C03 remain complete.** The supplied working-tree implementation was preserved. C04 now treats failed owner inspection as Unknown and recovers only after positive owner death. C05 establishes effective Windows containment before resume and observes active process IDs for exit. Permanent focused regressions and the integrated gates pass by coordinator report; the planning-only pass did not rerun them. The initial B1 confirmation reopened S03/S04/T02; the follow-up is recorded above and in the active ledger. Close S03 B1D-1/2 before continuing through B2/B3 under the current oversight procedure.
- **Fixed in `fa2f7a0`:** diagnostic eviction notices are capped at 32 recent sessions and byte accounting remains accurate after oversized mutation/eviction. Complete correction including two failing-before/passing-after tests: 69 changed lines. Older notices become Unavailable rather than growing indefinitely.
- **C01 correction (`305221d`):** `SlidingWindow` now selects protocol-complete assistant/tool groups, retains the latest user prompt as mandatory content, and fails explicitly when the prompt or final request cannot fit. Private transport tests compare serialized payload accounting, assert zero sends on overflow, and reopen SQLite to verify history preservation. C03 must carry invocation IDs across diagnostics, bridge, export and Flutter; names cannot correlate concurrent same-tool calls. C04 must recover only dead owners, preserve live claims across manager/process initialization, and use shared policy/redirect/capacity rules for summary inference. C05 must observe shell/child termination and expose cleanup uncertainty rather than treating future drop or drain timeout as completed cleanup.
- **Current B1 evidence:** B1D-1's private two-owner child regression failed before/passed after, including reopened terminal result and distinct replacement run. B1D-2's three lifecycle fixtures passed concurrently. Ordinary parallel daemon 25/25 and workspace 332/332 Rust tests, formatting, production workspace clippy and diff check passed; bounded independent source review found no actionable S03 defect. The matched Flutter 49-test pass is prior worker evidence. All-target clippy test-code lint debt remains P07; boundary script is blocked by this environment's inaccessible bundled `rg.exe` and belongs to P01. Hardware and final independent review remain pending.
- **✅ B2 integrated implementation accepted (2026-09-24)** — All eleven B2 cards and early P01 are Done in the preserved dirty tree. Ordinary parallel Rust workspace tests pass 424/424 (API 72, core 133 library + 6 CLI, daemon 26, MCP 10, memory 122, tools 55). Production workspace clippy with warnings denied, rustfmt, full `dart analyze`, the 57-file bridge boundary and fixtures, and diff check pass. The matched Flutter script regenerates FRB without the dependency warning, builds the isolated feature DLL, and passes 133/133 Flutter tests including native smoke. Ordinary Rust release workspace build and Flutter Windows release build pass; the latter produces the executable and API DLL side by side after Developer Mode was re-enabled. No live model/GPU, notification visibility, real startup registration, hardware benchmark, independent Astra review or user acceptance was exercised. P02/P05/P06/P07 remain under the sole plan ledger.
- **Historical B2 implementation checkpoint (superseded by the accepted gate above):** M01, M02, M03 and U02 are accepted in the working tree. M01 stores explicit memories with global/project/session scope, provenance, confirmation state and content-free revision lineage; forget erases fact content. Shared runtime tools, configured Rust API/bridge routes and CLI management use that store. Mutating tools require engine approval; a rejected real-tool request leaves the reopened store unchanged. Focused memory 93/93, tools 3/3 and approval/API regressions pass. M02 admits fresh confirmed global and exact-session memory under a bounded token cap; M03 exports the 0.6.0 portable SQLite snapshot and exposes privacy controls; U02 handles settings transactions. U01/P03 remain in Review pending matched Windows gates. P04 typed Flutter startup/settings wiring and guarded official links are source-ready; its two rendered setup files pass within U04's combined 41/41 Flutter gate. M04 candidate learning is in Review after regenerated bridge, candidate memory 5/5, core 4/4, API 3/3, config 1/1, Flutter 19/19 and targeted analysis/format/diff. M05 restore is in Review; its revised memory suite passes 120/120, including cross-process admission, fail-closed quarantine, typed post-commit result, parser and wipe→backup→restore regressions. Core independent-owner refusal preserves original rows/vector generation; isolated API file restore and focused core/daemon/API/CLI gates pass. U03 chat/session is in Review after focused Flutter 18/18, API lib/bin 1/1 each, memory 1/1 and targeted analysis; leaf candidate deletion and bounded 100-run SQL history regressions now pass 1/1 each. U04 knowledge/task/skills polish is in Review: API skill 5/5, bridge history 1/1, C01 window 6/6 and combined rendered Flutter 41/41 pass. P01's isolated feature DLL and normal-release test-bypass removal are source-ready; exact Flutter FRB pin, warning-free regeneration and matched gates are underway. The newly exposed memory/setup clippy lints and C01 internal arity were corrected, with C01 tests 6/6; workspace clippy rerun remains. Re-run the matched full Rust/Flutter and Windows gates on coherent B2 source before integrated acceptance. The sole execution ledger and current leases are in `docs/CURRENT_STATUS_IMPLEMENTATION_PLAN.md`.
- **M02 scoped memory accepted in the working tree:** Every API/CLI inference request selects fresh confirmed global and exact-session records by latest-user relevance; project records remain excluded until an explicit active-project identity exists. A persisted `explicit_memory_token_cap` defaults to 512 (max 4096; zero disables) and round-trips through Rust BridgeConfig and Dart. Memory is one named ephemeral user-role reference message after trusted system instructions, never in durable conversation history; window and telemetry count its framed cost once. API and both CLI paths refresh it after tool turns, including forget/update, while CLI persistence slices by durable message count. Core context 50/50, captured two-request HTTP role/forget/accounting 1/1, CLI boundary 1/1, Rust config 12/12, API routes 1/1 each and Dart config 6/6 pass; P03 save-time JSON cap validation passes 1/1. Independent correction recheck found no source defect. Batch-wide integration remains pending.
- **U02 settings accepted in the working tree:** Settings retains drafts on failed saves, rebases external Rust updates, reports saved/active divergence and unavailable runtime status, and serializes quick-control and dialog saves. The root transaction applies Windows registration/hotkey changes with readback, compensation and truthful partial-failure errors. Startup hotkey registration no longer blocks session creation. Focused settings widgets 8/8, stream/session 4/4 and concurrent registry reconciliation 1/1 pass; independent review's race defect was corrected. The full Flutter suite later passed 64 cases but hit an obsolete fixed tool count, replaced by a 2/2 passing native-bridge name check. Matched suite and Windows build remain batch gates.
- **M03 export/privacy accepted in the working tree:** Full backup format 0.6.0 reads sessions, messages, summaries, scheduled tasks and runs (including cancellation marker), trust sufficient statistics, explicit memories/tombstones and content-free revisions from one SQLite read transaction. Legacy 0.5.0 restore is M05's migration target; vector cache, external source and model files are not claimed as backed up. Data & Privacy exposes exact-scope memory inspect/edit/FORGET separately from conversation DELETE; a rendered wipe refreshes memory and counts while preserving global/project records and removing session records/source links. Storage telemetry rejects absent memory counts. Focused Rust export 4/4, API storage/export 1/1 each, corrected Flutter widgets 10/10, targeted analyze/format/diff pass; independent review found no snapshot defect and its UI findings were corrected. M05 restore and batch-wide gates remain.
- **Retained runtime contracts:** R01–R11 repairs remain implemented. RuntimeServices uses complete recovery coverage, coherent independent-owner storage publication and stable embedding identity. RuntimeCoordinator leases cover chat, direct RAG, embedding-status and scheduled operation lifetimes; settings saves and first publication share CONFIG_TRANSITION. Active trust/storage owners survive restart-only data-root changes. Initialization errors reach callers without hidden success stores.
- **R12 remains complete (`7cce5d1`):** embedding lifecycle publication/cleanup belongs to the current child attempt under the lifecycle lock; retirement is terminal and late A cannot stop/publish B. Preserve artifact validation, non-starting status, cancellation-safe detached startup and quit cleanup.
- **C01 complete:** `95306dc` request-boundary accounting remains intact, and correction `305221d` makes pre-request history selection protocol-aware. Final payloads retain the current prompt and complete tool groups or fail explicitly before HTTP; private transport and SQLite-reopen regressions cover the boundary.
- **C02 remains complete (`9aa32fe`):** admitted streams persist grouped calls then ordered results to their bound branch; persistence errors abort; foreground continuation is conditional on the admitted session. Flutter retains per-session stream state and selection generations. Preserve this while extending invocation identity in C03.
- **C03 complete (working-tree G1 integration):** session/stream diagnostics remain bounded and explicitly unavailable/evicted, debug capture stops on live disable, successful export retires only the intended generation, and no automatic prompt dumps are written. Invocation IDs now survive same-name concurrent calls, reverse completion, bridge mapping, persisted export, and Flutter display. The protected historical dump remains untouched.
- **C04/C05 retained work:** Preserve process-instance claims, conditional publication, shared policy-aware summary transport, cancellation tokens, partial text, complete tool groups and typed uncertainty through persistence/API/UI. C04 distinguishes Unknown owner state from dead owners. C05 establishes containment before resume, rejects setup failure without taskkill fallback, and observes active Job Object process IDs for process-tree exit.
- **Planning safeguards:** [review notes](docs/implementation/PLANNING_NOTES.md) record the inspected G1 coordinator/child histories and premature takeover pattern; no skill exists yet. The index is the sole execution ledger. Children receive one card plus narrow contracts/allowlists; independent lanes start concurrently. Inspect intended-mechanism evidence and preserve partial work before takeover. Current restructuring changes docs only; G1 correction metrics are worker-reported, not fresh independent confirmation.
- **Completion contract:** finish production behavior and remove shipped substitutes/test bypasses while retaining isolated regression tests. Only after every card and automated gate passes report “Implementation complete; independent confirmation and user acceptance pending.” Do not equate test doubles with hardware/performance evidence or defer safe automated integration tests to the user.

#### Historical packet implementation reports

The B-E contracts and completion claims below record previous worker reports. They are not current acceptance of the invariants reopened above. Use the active task ledger for remaining work; historical counts are not the current test total.

- **Packet A verification:** Commit `f61d728` completed TEST-1, TEST-2, KEEP-1, and DOC-1. Workspace Rust tests passed reproducibly (22 API, 39 core, 7 daemon, 9 MCP, 24 memory, 18 tools), the two prior regressions passed in five exact reruns, clippy and formatting passed, and `scripts/test_flutter.ps1` passed all 37 Flutter tests using an isolated temporary data root. FRB generation still emits a dependency-version warning; GPU/hotkey/clean-install/timing gates remain pending.
- **Test-isolation contract:** API read-only status tests use an in-memory scheduler store and do not start the daemon scheduler; native bridge tests set `PIERTANOVA_TEST_DATA_DIR` before library initialization; custom-path skill readers use private discovered snapshots; release builds do not enable test-only mocks.
- **Packet B storage contract:** `RuntimeServices` resolves the configured data directory once and owns one shared `MetadataStore`/`RagPipeline` pair for API, CLI, and daemon tool construction. Durable database/index failures are surfaced; schema-only tools have no implicit CWD or memory store. TurboVec writes use versioned generations and same-directory replacement, while metadata mutations transactionally mark a pending/dirty publication, the vector artifact is atomically replaced, and the final marker commit establishes a clean generation. Missing/corrupt/stale/dirty indexes report rebuild-required, and cache wipes invalidate the active owner. Document IDs are normalized-path based; content hashes only control change detection and never suppress recovery. R06 additionally requires a bounded OS-owned lock across refresh, mutation and publication for independent owners; readers reload changed clean generations or report recovery before hydration. R07 additionally stages all registered sources when embedding identity changes, validates count/dimension/finite/norm at the pipeline boundary, and publishes one coherent replacement only after complete coverage and stable metadata/source hashes.
- **R01 verification:** Commit `4b591fc` makes folder metadata queries literal and separator-bounded by escaping SQL `LIKE` wildcards, and skips deletion reconciliation when `WalkDir` or normalized identity discovery is uncertain. The memory suite passes 36 tests, plus formatting, memory clippy with `-D warnings`, and `git diff --check`; live hardware and user acceptance remain deferred.
- **Packet B verification:** Commits `b2ca445` and `6f931c0` added isolated temporary-root coverage for path identity, empty updates, deleted-source rescans, wipe/reindex, and corrupt/missing index recovery, with native Windows atomic replacement APIs for durable index files. Workspace Rust tests passed with 22 API, 39 core, 7 daemon, 9 MCP, 28 memory, and 18 tools tests; clippy and formatting are clean; bridge boundary check passed. Cross-process write contention and true interrupted-process recovery remain live/follow-up gates.
- **Packet C verification:** Commit `13920e7` added `ToolCapability` metadata and a shared dispatcher policy that blocks public-network and unrestricted-external tools offline, preserves `find_skills(search_online=false)`, filters unusable schemas, and rechecks arguments at dispatch. Direct deep-search and remote skill-install API routes enforce the same setting; configured MCP stdio programs are not started offline; non-loopback inference hosts are rejected offline. README, default prompt, and settings wording now describe local inference/storage with optional online tools. Checks passed: workspace `cargo test` (22 API, 43 core, 7 daemon, 9 MCP, 28 memory, 20 tools), `cargo fmt --all -- --check`, workspace clippy `-D warnings`, `scripts/check_bridge_boundary.ps1`, `scripts/test_flutter.ps1` (37 Flutter tests), and `dart analyze`. FRB generation emitted the existing dependency-version warning. Live/manual network-positive, remote-endpoint, and inference-quality checks remain pending.
- **Packet D embedding contract:** `CpuEmbedder` is a real loopback OpenAI-compatible client with strict unavailable/protocol errors, model-card `search_document:`/`search_query:` prefixes, count/index/dimension/finite/norm validation, and no production pseudo-vector fallback. `RuntimeServices` lazily owns a separately managed llama-server embedding process using the configured model/port, `--embedding`, `-ngl 0`, explicit pooling/normalization, loopback binding, readiness timeout, and process cleanup; configured chunk sizes/overlap are passed into the pipeline. Readiness validates configured executable/model artifacts, the owned child command, health and `/v1/models` identity. `EmbeddingProvider` is injectable for test-only deterministic vectors. TurboVec V3 persists embedding identity (endpoint, model, SHA-256 model fingerprint, dimension, prefixes, pooling and normalization); legacy/mismatched indexes require rebuild, and ingestion reports per-file failures without persisting partial rebuilds. The bridge exposes non-starting embedding backend status and RAG progress/failures through existing DTO routes.
- **Packet E lifecycle contract:** ProcessRegistry owns Unloaded/Loading/Ready/Unloading/Failed state, counted InferenceLease RAII admission, coordinated startup/unload, and configured-process adoption. VRAM ownership fields are optional when per-process attribution is unavailable, samples carry timestamps, and heavy-load debounce emits observed attributed pressure rather than fabricated utilization. The configured model budget is 3500 MB; unsupported GPU model configurations are rejected unless CPU layers are selected. GUI status displays lifecycle and telemetry availability without permanent timing or VRAM-freeing claims. Deterministic checks passed with 22 API, 45 core, 7 daemon, 9 MCP, 33 memory, 20 tools Rust tests and 37 Flutter tests; FRB generation retains the existing dependency-version warning.
- **R06 verification:** Commit `474b7db` adds a bounded `fs2` OS-owned lock over RAG refresh/mutation/publication, reloads changed clean generations before writes, rejects stale owners attempting to publish dirty state, refreshes readers or reports recovery, and covers sequential/competing independent owners, stale readers, interrupted writers, retryable lock timeout and process-exit lock release with private temporary fixtures. Workspace tests passed: 23 API, 55 core, 7 daemon, 10 MCP, 43 memory, and 22 tools; formatting, workspace clippy with `-D warnings`, the bridge boundary check, and `git diff --check` passed. Live hardware and user acceptance remain deferred.
- **R07 verification:** Commit `f8a4a94` adds complete staged embedding-space rebuilds over registered documents, explicit coverage/source/embedding/concurrent-metadata failure handling that preserves the prior durable index, pipeline-boundary embedding validation, and dirty-publication recovery compatibility. Focused R07/R06/R05 memory regressions passed (12); serialized workspace tests passed: 23 API, 55 core, 7 daemon, 10 MCP, 46 memory, and 22 tools (163 total; doc-tests 0). Formatting, workspace clippy, the bridge boundary check, and `git diff --check` passed. Live hardware and user acceptance remain deferred.
- **R08 verification:** Commit `b715f48` validates configured embedding artifacts before startup, requires an app-owned child with the expected command arguments, confirms health plus configured `/v1/models` identity, and caches a streamed SHA-256 model fingerprint with pooling/prefix/normalization conventions in the persisted identity. Focused embedder regressions passed (11); serialized workspace tests passed: 23 API, 55 core, 7 daemon, 10 MCP, 51 memory, and 22 tools (168 total; doc-tests 0). Formatting, workspace clippy, the bridge boundary check, and `git diff --check` passed. Live hardware, model download and user acceptance remain deferred.
- **R09 verification:** Commit `886f8da` replaces the immutable API runtime owner with a revisioned Rust `RuntimeCoordinator`, routes typed and JSON saves through one settings path, applies internet/trust changes immediately, swaps embedding/model/chunk owners only at idle boundaries while preserving active `Arc` snapshots, retains the prior owner after validated replacement failure, and exposes saved-versus-active data-root restart status through a bridge JSON DTO. Four focused core coordinator regressions and one two-route API regression passed; serialized workspace tests passed: 24 API, 59 core, 7 daemon, 10 MCP, 51 memory, and 22 tools (173 total; doc-tests 0). Formatting, workspace clippy, the bridge boundary check, and `git diff --check` passed. `scripts/test_flutter.ps1` passed all 37 Flutter tests after fresh FRB generation and a matching release DLL build; the existing dependency-version warning remained. `dart analyze` reported no issues. Live hardware, model download, public network, MCP service and user acceptance remain deferred.
- **R02 verification:** Commit `56790de` guards unload before its first await, delegates owned-process cleanup to a detached task that publishes terminal state after cancellation, and restores live ownership after failed termination. Core (49) and daemon (7) suites, formatting, affected clippy with `-D warnings`, and `git diff --check` passed; live hardware and user acceptance remain deferred.
- **R03 verification:** Commit `fa2c6eb` classifies unknown MCP wrappers as unrestricted external, blocks cached MCP schemas and direct dispatch offline, and explicitly stops cached app-owned transports on revocation. MCP client (9), core (51), and API (23) tests, formatting, affected clippy with `-D warnings`, and `git diff --check` passed; live hardware, public network, MCP service, and user acceptance remain deferred.
- **R04 verification:** Commit `3c30df2` replaces copied per-dispatch policy flags with a shared atomic policy owner, rechecks tool/API/scheduled execution after revocation, cancels app-owned public HTTP/deep-search operations, rejects unsafe loopback redirects, and blocks remote inference while offline. Workspace tests passed: 23 API, 53 core, 7 daemon, 9 MCP, 36 memory, and 22 tools tests; formatting, workspace clippy with `-D warnings`, the bridge boundary check, and `git diff --check` passed. Live hardware, public network, MCP service, and user acceptance remain deferred.
- **R05 verification:** Commit `3ed14f0` adds transactional dirty/pending vector publication markers, atomic vector replacement with final clean-generation commit, explicit rebuild-required handling after interruptions, deletion/cache-wipe invalidation, and same-hash recovery behavior. Workspace tests passed: 23 API, 53 core, 7 daemon, 9 MCP, 37 memory, and 22 tools tests; formatting, workspace clippy with `-D warnings`, the bridge boundary check, and `git diff --check` passed. Live hardware, public network, MCP service, and user acceptance remain deferred.
- **R03 correction 1 verification:** Commit `7836ccf` makes both Rust inference streaming paths wrap the pending event read in live policy cancellation, including a stalled remote stream. The isolated regression uses a private fixture server and nonexistent model/executable paths; core tests passed (54), affected clippy, workspace formatting, and `git diff --check` passed. Live hardware, public network, MCP service, and user acceptance remain deferred.
- **R04 correction 2 verification:** Commit `5122244` adds a policy-aware inference redirect policy that rejects loopback-to-public forwarding before the destination receives a request. The isolated redirect regression uses private listeners, a hostname resolved only to a test listener, offline policy, and nonexistent model/executable paths; core tests passed (55), workspace clippy, formatting, and `git diff --check` passed. Live hardware, public network, MCP service, and user acceptance remain deferred.
- **R04 correction 3 verification:** Commit `ed1a95e` adds synchronous policy-revocation hooks, registers MCP transports before handshake, drains pending stdio requests, clears the API cache immediately, and prevents revocation races from re-caching stopped tools. Focused MCP startup/reconnection and API immediate-cache regressions pass; workspace tests passed: 23 API, 55 core, 7 daemon, 10 MCP, 37 memory, and 22 tools; workspace clippy, formatting, bridge boundary, and `git diff --check` passed. Live hardware, public network, MCP service, and user acceptance remain deferred.
- **Claims awaiting implementation or fresh evidence:** cross-session preference learning, global summon registration, and end-to-end GPU lifecycle/resource timings. Earlier milestone metrics above are historical records, not newly reproduced measurements. Unit tests do not establish live GPU timing, gaming impact, process-argument/GPU observations, or inference quality.
- **Protected data:** the tracked API runtime dump remains untouched; this documentation handoff does not authorize deleting it. Update the active plan ledger and current-status section as verified task cards land; do not mark the roadmap complete from documentation changes alone.

### Technical Code Contracts

```rust
// 1. Unified Tool Trait (rust/crates/tools/src/lib.rs)
#[async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn parameters_schema(&self) -> serde_json::Value; // JSON Schema for OpenAI tools API
    fn is_mutating(&self) -> bool { false }           // Safety gate tag
    fn capability(&self, args: &serde_json::Value) -> ToolCapability;
    fn shutdown(&self) {}                             // Release app-owned external resources
    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<String>;
}

// Shared execution policy contract (rust/crates/tools/src/lib.rs):
// production dispatchers clone ToolExecutionPolicy::current(), whose atomic
// internet flag is updated by persisted configuration. Dispatch and direct
// HTTP/API boundaries recheck it after approval and while pending operations
// are in flight; local-only tools remain available offline.
// Remote inference stream reads use the same live policy cancellation boundary,
// and its reqwest redirect policy validates destinations before forwarding.
// App-owned MCP transports register before handshake; policy revocation invokes
// synchronous shutdown hooks, drains pending stdio requests, and invalidates
// cached wrappers so online reconnection creates fresh resources.

// RAG durable publication uses a bounded OS-owned file lock across refresh,
// metadata/vector mutation and final generation commit. Independent owners
// reload clean generations before mutation; dirty or mismatched state reports
// recovery, and readers refresh under the same lock before hydrating results.

// 2. Tool Dispatcher Contract (rust/crates/core/src/tool_dispatch.rs)
pub struct ToolDispatcher {
    tools: std::collections::HashMap<String, std::sync::Arc<dyn Tool>>,
}
impl ToolDispatcher {
    pub fn register(&mut self, tool: std::sync::Arc<dyn Tool>);
    pub fn openai_tools_definitions(&self) -> serde_json::Value;
    pub async fn dispatch(&self, name: &str, args: serde_json::Value) -> anyhow::Result<String>;
}
```

```json
// 3. MCP Server Configuration (rust/config/mcp_servers.json)
{
  "mcpServers": {
    "git": { "command": "uvx", "args": ["mcp-server-git", "--repository", "."] },
    "filesystem": { "command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem", "."] }
  }
}
```

```sql
// 4. Core SQLite Schema (data/db/piertanova.db)
CREATE TABLE IF NOT EXISTS documents (id TEXT PRIMARY KEY, path TEXT UNIQUE, sha256_hash TEXT, chunk_count INTEGER, updated_at INTEGER);
CREATE TABLE IF NOT EXISTS chunks (id TEXT PRIMARY KEY, doc_id TEXT, chunk_index INTEGER, content TEXT, start_line INTEGER, end_line INTEGER, token_count INTEGER, created_at INTEGER);
CREATE TABLE IF NOT EXISTS sessions (id TEXT PRIMARY KEY, parent_session_id TEXT, title TEXT NOT NULL, is_summarizing INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS messages (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, parent_message_id TEXT, role TEXT NOT NULL, content TEXT, name TEXT, tool_call_id TEXT, tool_calls_json TEXT, token_count INTEGER NOT NULL, created_at INTEGER NOT NULL, FOREIGN KEY(session_id) REFERENCES sessions(id) ON DELETE CASCADE);
CREATE TABLE IF NOT EXISTS summaries (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, level INTEGER NOT NULL, start_message_id TEXT, end_message_id TEXT, summary_text TEXT NOT NULL, token_count INTEGER NOT NULL, created_at INTEGER NOT NULL, FOREIGN KEY(session_id) REFERENCES sessions(id) ON DELETE CASCADE);
CREATE TABLE IF NOT EXISTS scheduled_tasks (id TEXT PRIMARY KEY, task_type TEXT NOT NULL, schedule_type TEXT NOT NULL, schedule_expr TEXT NOT NULL, next_run_at INTEGER NOT NULL, payload TEXT NOT NULL, description TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1, created_at INTEGER NOT NULL, last_run_at INTEGER, last_status TEXT, run_count INTEGER NOT NULL DEFAULT 0, max_runs INTEGER);
CREATE INDEX IF NOT EXISTS idx_tasks_next_run ON scheduled_tasks(enabled, next_run_at);
CREATE TABLE IF NOT EXISTS source_trust (domain TEXT PRIMARY KEY, trust_score REAL NOT NULL, total_ratings INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS vector_index_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    generation INTEGER NOT NULL,
    pending_generation INTEGER,
    dirty INTEGER NOT NULL DEFAULT 0
);

// 5. TurboVec & RAG Pipeline Contracts (rust/crates/memory/)
pub struct TurboVecIndex {
    dimension: usize,
    quant_level: QuantizationLevel, // SQ4 (4-bit) / SQ2 (2-bit)
}
impl TurboVecIndex {
    pub fn add(&mut self, id: impl Into<String>, vector: &[f32]) -> anyhow::Result<()>;
    pub fn search(&self, query: &[f32], top_k: usize, min_score: f32) -> Vec<(String, f32)>;
    pub fn save_to_disk(&self, path: &std::path::Path) -> anyhow::Result<()>;
    pub fn load_from_disk(path: &std::path::Path) -> anyhow::Result<Self>;
}
// Production embeddings are loopback OpenAI-compatible CPU requests; request
// failures are errors, never successful pseudo-vectors. `EmbeddingProvider` is
// injectable only for deterministic tests. TurboVec V3 persists endpoint/model/
// dimension/prefix/normalization identity and legacy or mismatched indexes
// require an explicit rebuild before search or durable replacement. Metadata
// changes and deletions transactionally set `vector_index_state.dirty` with a
// pending generation; vector artifacts are replaced atomically, and only the
// final marker commit clears dirty state. Dirty or missing/corrupt artifacts
// require explicit rebuild and must never hydrate as a clean empty index.

// 6. Context Manager & Sliding Window Contracts (rust/crates/core/src/context/)
pub struct ContextManager { ... }
impl ContextManager {
    pub fn create_session(&self, title: Option<&str>, parent_session_id: Option<&str>) -> anyhow::Result<SessionRecord>;
    pub fn switch_session(&self, session_id: &str) -> anyhow::Result<SessionRecord>;
    pub fn branch_from_message(&self, message_id: &str, new_title: Option<&str>) -> anyhow::Result<SessionRecord>;
    pub fn record_user_message(&self, content: &str) -> anyhow::Result<MessageRecord>;
    pub fn record_assistant_message(&self, content: Option<&str>, tool_calls: Option<&[ToolCall]>) -> anyhow::Result<MessageRecord>;
    pub fn record_tool_message(&self, content: &str, tool_call_id: &str, name: &str) -> anyhow::Result<MessageRecord>;
    pub fn inject_knowledge(&self, chunk: InjectedChunk);
    pub fn assemble_context(&self, tools_token_overhead: usize) -> anyhow::Result<AssembledContext>;
    pub fn get_session_tree(&self, session_id: &str) -> anyhow::Result<Vec<SessionTreeNode>>;
    pub fn get_context_stats(&self) -> anyhow::Result<ContextStats>;
}

// 7. API Layer & FFI Bridge Contracts (rust/crates/api/src/)
pub async fn send_message_stream<F>(
    message: String,
    session_id: Option<String>,
    on_event: F,
) -> anyhow::Result<String>
where
    F: FnMut(StreamEvent) + Send;

pub fn approve_tool(request_id: String, approved: bool) -> anyhow::Result<()>;
pub fn cancel_stream(stream_id: u64) -> anyhow::Result<()>;
pub fn get_hardware_profile() -> HardwareProfile;
pub fn estimate_vram_usage(context_length: usize, kv_quant: &str) -> usize;
pub fn validate_context_length(length: usize, allow_override: bool) -> anyhow::Result<()>;
pub fn get_config() -> PiertanovaConfig;
pub fn save_config(config: PiertanovaConfig) -> anyhow::Result<()>;
pub fn scan_skills() -> Vec<SkillManifest>;
pub fn list_scheduled_tasks(enabled_only: bool) -> anyhow::Result<Vec<ScheduledTaskRecord>>;
pub fn schedule_task(task_type: &str, schedule_type: &str, schedule_expr: &str, payload: &str, description: &str) -> anyhow::Result<String>;
pub fn cancel_scheduled_task(task_id: &str) -> anyhow::Result<bool>;

// 8. Core process lifecycle contract (rust/crates/core/src/process.rs)
pub enum LifecycleState { Unloaded, Loading, Ready, Unloading, Failed }
pub struct InferenceLease; // counted RAII admission; drop releases one lease
impl ProcessRegistry {
    pub fn lifecycle_state(&self) -> LifecycleState;
    pub fn active_lease_count(&self) -> usize;
    pub async fn acquire_inference_lease(&self) -> anyhow::Result<InferenceLease>;
    pub async fn ensure_server_ready(&self, config: &PiertanovaConfig, client: &reqwest::Client) -> anyhow::Result<u64>;
    pub async fn unload_server(&self) -> anyhow::Result<u64>;
}

// 8. Daemon, NVML Resource Monitor & Sleep/Wake Contracts (rust/crates/daemon/)
pub struct VramSnapshot {
    pub total_mb: u64,
    pub used_mb: u64,
    pub free_mb: u64,
    pub external_used_mb: Option<u64>,
    pub llama_server_used_mb: Option<u64>,
    pub gpu_utilization_pct: Option<u32>,
    pub sampled_at_unix_ms: u64,
}

pub struct ResourceMonitor {
    poll_interval: std::time::Duration,
    vram_pressure_threshold_mb: u64,
}
impl ResourceMonitor {
    pub fn new(poll_interval_ms: u64, vram_pressure_threshold_mb: u64) -> Self;
    pub fn poll_gpu_vram(&self) -> anyhow::Result<VramSnapshot>;
    pub fn observe_heavy_load(&self) -> anyhow::Result<Option<HeavyLoadObservation>>;
    pub fn is_gaming_or_heavy_load(&self) -> bool;
}

pub struct SleepWakeController {
    inactivity_timeout: std::time::Duration,
    last_activity: std::sync::Arc<std::sync::atomic::AtomicI64>,
}
impl SleepWakeController {
    pub async fn sleep(&self) -> anyhow::Result<u64>;
    pub async fn wake(&self) -> anyhow::Result<u64>;
    pub fn record_activity(&self);
    pub fn is_sleeping(&self) -> bool;
}

// 9. Task Scheduler Contract (rust/crates/daemon/src/scheduler.rs)
pub struct TaskScheduler {
    store: MetadataStore,
    sleep_wake: Option<Arc<SleepWakeController>>,
    journal: Arc<AppJournal>,
}
impl TaskScheduler {
    pub fn new(store: Option<MetadataStore>, sleep_wake: Option<Arc<SleepWakeController>>, journal: Option<Arc<AppJournal>>) -> Self;
    pub fn start(self: Arc<Self>) -> Option<tokio::task::JoinHandle<()>>;
    pub async fn evaluate_due_tasks(&self) -> anyhow::Result<usize>;
    pub async fn execute_task(&self, task: &ScheduledTaskRecord) -> anyhow::Result<String>;
}

// 10. Windows Startup & Tray Contracts (rust/crates/daemon/src/windows.rs)
pub fn set_autostart_registry(enabled: bool, start_minimized: bool) -> anyhow::Result<()>;
pub fn is_autostart_enabled() -> bool;

// 11. Search & Trust Graph Contracts (rust/crates/memory/)
pub struct SearchGraphPipeline {
    fanout: Arc<FanoutEngine>,
    trust_store: TrustStore,
}
impl SearchGraphPipeline {
    pub fn new(trust_store: TrustStore) -> Self;
    pub fn open_default() -> anyhow::Result<Self>;
    pub async fn execute(&self, query: &str, max_subqueries: usize, trust_weight: f64) -> anyhow::Result<SearchGraphResult>;
}

pub struct TrustStore { ... }
impl TrustStore {
    pub fn open(db_path: impl AsRef<Path>) -> anyhow::Result<Self>;
    pub fn open_default() -> anyhow::Result<Self>;
    pub fn get_domain_trust(&self, raw_domain: &str) -> anyhow::Result<TrustRecord>;
    pub fn record_rating(&self, raw_domain: &str, new_rating: f64) -> anyhow::Result<TrustRecord>;
    pub fn set_domain_trust(&self, raw_domain: &str, score: f64, count: Option<i64>) -> anyhow::Result<TrustRecord>;
    pub fn list_domains(&self, limit: usize, offset: usize, search: Option<&str>) -> anyhow::Result<Vec<TrustRecord>>;
    pub fn delete_domain(&self, raw_domain: &str) -> anyhow::Result<bool>;
}

// 12. Data Portability, Debug Logging & Packaging Contracts (rust/crates/api/src/export.rs)
pub struct StorageStats {
    pub document_count: usize,
    pub chunk_count: usize,
    pub session_count: usize,
    pub message_count: usize,
    pub summary_count: usize,
    pub trust_domain_count: usize,
    pub scheduled_task_count: usize,
    pub database_size_bytes: u64,
}

pub fn export_debug_log_to_desktop(session_id: Option<&str>, in_memory_messages: Option<&[Value]>, active_thought: Option<&str>) -> anyhow::Result<String>;
// The generated bridge supplies Rust-owned active diagnostics when available;
// Flutter passes only the persisted session identifier.
pub fn export_full_backup_to_file(dest_path: Option<&Path>) -> anyhow::Result<PathBuf>;
pub fn get_storage_stats() -> anyhow::Result<StorageStats>;
pub fn wipe_vector_cache() -> anyhow::Result<usize>;
pub fn reset_trust_scores() -> anyhow::Result<usize>;
pub fn clear_all_conversations() -> anyhow::Result<()>;

// 13. Configured runtime storage/configuration contract (rust/crates/core/src/runtime.rs)
pub struct RuntimeServices {
    metadata_store: MetadataStore,
    rag_pipeline: std::sync::Arc<piertanova_memory::RagPipeline>,
    policy: RuntimePolicy,
}
impl RuntimeServices {
    pub fn new(config: &PiertanovaConfig, metadata_store: MetadataStore, policy: RuntimePolicy) -> anyhow::Result<Self>;
    pub fn metadata_store(&self) -> MetadataStore;
    pub fn rag_pipeline(&self) -> std::sync::Arc<piertanova_memory::RagPipeline>;
    pub fn native_tools(&self) -> Vec<std::sync::Arc<dyn Tool>>;
}
pub struct RuntimeCoordinator { /* revisioned saved/active owner */ }
pub struct RuntimeConfigStatus { /* saved-versus-active and restart state DTO */ }
// Policy/trust changes apply immediately; storage/embedding/model/chunk
// replacement occurs at an idle boundary and existing Arc snapshots remain
// coherent. Data-root changes are saved but require restart.

// 14. Generated Flutter bridge contract (rust/crates/api/src/bridge.rs)
pub fn allocate_bridge_stream_id() -> u64;
pub async fn start_chat_stream(
    stream_id: u64,
    message: String,
    session_id: Option<String>,
    options: BridgeChatOptions,
    sink: StreamSink<BridgeStreamEvent>,
) -> anyhow::Result<String>;
pub fn approve_bridge_tool(request_id: String, approved: bool) -> anyhow::Result<()>;
pub fn cancel_bridge_stream(stream_id: u64) -> anyhow::Result<()>;
pub fn get_bridge_config() -> BridgeConfig;
pub fn save_bridge_config(config: BridgeConfig) -> anyhow::Result<()>;
pub fn get_debug_mode() -> bool;
pub fn set_debug_mode(enabled: bool) -> anyhow::Result<()>;
pub async fn get_bridge_system_status() -> BridgeSystemStatus;
pub fn get_bridge_vram_snapshot() -> BridgeVramSnapshot;
pub async fn trigger_bridge_sleep() -> anyhow::Result<u64>;
pub async fn trigger_bridge_wake() -> anyhow::Result<u64>;
```

---
