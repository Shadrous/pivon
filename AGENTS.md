# AGENTS.md — Piertanova Developer & Agent Guide

> **Single Source of Truth** for architecture, active milestone state, technical contracts, and coding standards.  
> **Agent Maintenance Rule:** When completing milestones or altering architecture, you MUST update this file's status, contracts, and metrics.

---

## 1. Project Mission & Hardware Constraints

**Piertanova** is a 100% local, privacy-first AI assistant with an interactive hotkey Flutter overlay, conversation-driven learning, and sub-10ms VRAM recovery (Sleep mode terminates `llama-server.exe` to free 100% GPU VRAM for gaming/heavy tasks; wakes in <1s).

- **Target Rig:** 6 GB VRAM GPU (RTX 3060 Mobile), 16 GB RAM. Active VRAM budget: **<3.5 GB** (model ~2.6 GB + 16K KV cache).
- **Inference:** Subprocess `bin/llama/llama-server.exe` (CUDA 13.3) via OpenAI-compatible SSE streaming (`127.0.0.1:8080`).
- **Primary Model:** `gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf` (2.62 GB, text-only, thinking user-configurable via quick toggle and settings with collapsible reasoning inspection).
- **Embeddings:** `nomic-embed-text-v2` (~80 MB GGUF) run strictly on **CPU** (zero VRAM footprint).
- **Web Search Engine:** SearXNG Native Windows (Waitress WSGI on `127.0.0.1:8888`, ~80 MB RAM overhead, **0 MB GPU VRAM** CPU-only). Secondary fallbacks: DuckDuckGo API & Wikipedia Search API.

---

## 2. Repository Layout & Path Policies

| Category | Paths | Policy |
|---|---|---|
| **Authoritative** | `rust/crates/*/src`, `rust/config/`, `flutter/lib/` | Primary hand-written source code. |
| **External/Vendored** | `bin/llama/` | `llama-server.exe` + CUDA runtime DLLs (b10615). Do not edit. |
| **Runtime/Protected** | `data/` (`models/`, `vectors/`, `lance/`, `db/`, `logs/`) | User data & model weights. Never commit or wipe in tests. |
| **Generated** | `rust/target/`, `flutter/lib/bridge/generated/` | Auto-generated. Do not commit or manually edit. |

---

## 3. Environment Bootstrap

If vendored dependencies or models are missing:
- **`bin/llama/`**: Extract `llama-b10615-bin-win-cuda-13.3-x64.zip` + `cudart-llama-bin-win-cuda-13.3-x64.zip` from [llama.cpp releases](https://github.com/ggml-org/llama.cpp/releases).
- **Model (`data/models/`)**: Download `gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf` from `https://huggingface.co/unsloth/gemma-4-E2B-it-qat-GGUF`.
- **Embeddings (`data/models/`)**: Download `nomic-embed-text-v2-moe.Q4_K_M.gguf` from HuggingFace.

---

## 4. Milestone Roadmap & Technical Contracts

- **✅ M1: Core Inference Loop** — Managed `LlamaServerProcess`, SSE streaming, thinking suppression, CLI chat (`piertanova-cli`).  
  *Benchmarks on RTX 3060:* 1,084 prompt tok/s, 115 gen tok/s, 2.6 GB VRAM active, sub-10ms unload.
- **✅ M2: Tool System** — Unified `Tool` trait, Native tools (`read_file`, `write_file`, `shell_exec`, `ripgrep_search`), Skills reader & finder (`~/.agents/skills/` primary + workspace fallback), MCP stdio client (`rmcp` v3.1.4 SDK, `mcp_servers.json`), human-in-the-loop permission gate, and multi-turn `ToolDispatcher` in `piertanova-core`.  
  *Verification:* 100% passing tests in `piertanova-tools`, `piertanova-mcp-client`, `piertanova-core`, and automated CLI multi-turn tool calling loop.
- **✅ M3: RAG Pipeline** — `TurboVec` (2-4 bit scalar-quantized vector index with asymmetric dot product and binary disk persistence) + SQLite/Lance metadata store with SHA-256 incremental document hashing + `nomic-embed-text-v2` CPU embedder (0 bytes GPU VRAM used) + recursive code/markdown chunker + native `rag_search` and `index_folder` agent tools with CLI integration (`/index`, `/rag`).  
  *Verification:* 100% passing unit & end-to-end tests in `piertanova-memory` and `piertanova-tools`.
- **✅ M4: Context Manager** — Model-agnostic 16K sliding token window with VRAM-safe budget scaling, asynchronous non-blocking background hierarchical summarization (`tokio::spawn` driving `is_summarizing` pulse state), SQLite branching session trees with parent-pointer message graphs, semantic smart tool truncation (`ripgrep`, `read_file`, `shell_exec`), ephemeral `InjectedMemory` for clean RAG grounding, and persistent CLI chat (`/session`).  
  *Verification:* 100% passing unit & integration tests across `piertanova-memory`, `piertanova-core`, and `piertanova-api`.
- **✅ M5: Flutter GUI & Full Tool Parity** — Three-state overlay (`InputBar` → `Working` → `Docked`), Dark Tech aesthetic (`#0A0A0A` obsidian with `#4A9EFF` cyan/blue accent), bespoke vector Piertanova logo with animated particle orbit, interactive expandable action badges ("Pondering...", "Tinkering..."), 100ms-throttled Markdown token streaming maintaining 60 FPS, hardware-aware Safe Context Slider (4K, 8K, 16K [default], 32K [safe limit for 6 GB RTX 3060]), non-blocking FFI tool approval (`tokio::sync::oneshot`), stream cancellation (`CancellationToken`), visual Context Budget Meter with proportional partitioning, Skills Store with manifest security inspection preview, Layered Settings (General, Hardware, Advanced, Experimental), and 100% CLI ↔ GUI tool unification (`get_current_time`, `web_search`, `read_file`, `write_file`, `shell_exec`, `ripgrep_search`, `rag_search`, `index_folder`, `skills_reader`, `skill_finder`) with single-source-of-truth Rust schemas (`get_all_tool_definitions()`), parallel `tokio::task::JoinSet` tool execution, and internet access kill-switch propagation.  
  *Verification:* 100% passing tests across all 6 crates in `rust` workspace and full Flutter test suite.
- **✅ M6: Daemon & Resource Monitor** — Background watchdog daemon (`PiertanovaDaemon`), centralized `ProcessRegistry` singleton in `piertanova-core` with RAII `GenerationGuard` protection, NVML GPU VRAM polling with per-process subtraction & 3-poll debounce (`ResourceMonitor`), sub-10ms hard process termination (`SleepWakeController`) freeing 100% of GPU VRAM (0 MB active) for gaming/heavy tasks, <1s fast wake on prompt dispatch, Windows autostart registry service (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Piertanova` with `--minimized`), in-memory circular `AppJournal` telemetry with anomaly disk logging (`data/logs/daemon.log`), and Flutter GUI integration (Daemon & Sleep Settings Tab, live GPU VRAM segmented allocation meter, title bar sleep toggle badge, and `--minimized` boot support).  
  *Benchmarks on RTX 3060:* Sub-10ms hard unload (<6ms measured teardown, 0 MB GPU VRAM active), <350ms wake startup, 0% CPU idle footprint, 100% passing tests across all 6 crates and Flutter suite.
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

- **⏳ Post-M14: Rust Ownership Hardening** — The generated bridge now exposes Rust-owned JSON DTO endpoints for complete configuration, sessions/messages, context telemetry, tool schemas, hardware/model discovery, scheduling, skills, trust, storage, exports, RAG, and destructive data operations. Flutter’s legacy SSE/tool/search/RAG/trust/scheduler/session/hardware fallbacks have been retired; the remaining work is to continue expanding native integration coverage and complete live daemon/status validation.
  *Current verification:* C03 is complete; 39 API, 79 core, 7 daemon, 10 MCP, 57 memory, and 22 tools Rust tests pass in the latest ordinary parallel workspace run (214 total; doc-tests 0); 40 Flutter tests and Dart analysis pass. Rust-owned session-correct diagnostics now use bounded in-memory snapshots with explicit eviction/unavailability and no automatic prompt dumps. Live model/GPU telemetry, real listener adoption, and user acceptance remain pending.

- **✅ CLI/GUI Capability Parity & Runtime Reasoning** — CLI and GUI now share application-owned MCP configuration discovery and connect the same configured MCP tools into their `ToolDispatcher` instances. CLI management commands cover model discovery/selection/load/offload, thinking and debug controls, live VRAM/autostart status, sleep/wake, trust deletion/reset, vector-cache wiping, and permanent conversation deletion. Destructive CLI operations require the same exact `DELETE` confirmation contract as the GUI. `thinkingLevel` is clamped and applied to every llama-server request through `chat_template_kwargs` and an effective generation budget in both interfaces; the GUI exposes Quick/Balanced/Deep selection.
  *Verification:* 22 API, 39 core, 7 daemon, 9 MCP, 24 memory, and 18 tools Rust tests passing; 37 Flutter tests passing; `dart analyze` and clippy clean.

- **✅ Stale/Static Remediation Slice** — Removed fabricated VRAM/status defaults and active DuckDuckGo HTML scraping, confined resource/MCP/process mocks to test builds, retired the static online skill catalog, made Flutter context and settings telemetry unavailable-aware, aligned Rust/Dart defaults, wired daemon/trust controls through persisted Rust configuration, removed ignored Flutter history/context parameters, connected FRB debug export to Rust-owned live diagnostics, hardened Windows quit/model lifecycle handling so taskbar shutdown unloads the live server and model changes take effect on the next load, and made every GUI boot create a fresh active session while keeping persisted sessions available for explicit Docked-view selection. The tracked runtime dump under `rust/crates/api/data/logs/` remains untouched because it contains captured prompts, paths, and tool schemas and requires an explicit data-cleanup decision.

- **✅ Skills Storage & Expert Prompt Slice** — The base system prompt contains only a short instruction to query the app-managed Skill Storage; it embeds neither a Skills catalog nor filesystem locations. The harness refreshes title, description, version, author, and location metadata from the authoritative skill folders, while full `SKILL.md` bodies are loaded on demand through `read_skills`. Context telemetry and the Flutter meter expose `skills_tokens` only for actually loaded skill output, independently from `system_tokens`. The user-editable system prompt is persisted and applied live from the Experimental settings tab.

- **✅ R12: Embedding lifecycle and status closure** — Managed CPU embedding startup has one detached owner shared by concurrent callers, retains cleanup ownership across caller cancellation, reports Missing/Starting/Ready/Failed without starting from status reads, validates ownership and model fingerprints before and after each child load, and terminates failed, retired, and quit-time embedding children. Each startup child is bound to an attempt generation under the lifecycle mutex, so late completion cannot publish or stop a replacement and shutdown is terminal. Configured chunking/overlap and partial ingestion failures remain Rust-owned and cross the bridge as durable DTO results; the Flutter quit path now shuts down the daemon, MCP transports, inference streams, and embedding runtime.
  *Verification:* `7cce5d1`; 16 focused embedder tests and 205 ordinary parallel Rust workspace tests passed (37 API, 72 core, 7 daemon, 10 MCP, 57 memory, 22 tools; doc-tests 0); workspace clippy, formatting, bridge boundary and diff checks passed. No DTO changed. Live model/GPU telemetry, real listener adoption and user acceptance remain pending.

### Current audit and implementation handoff (2026-09-11)

- **Through-C03 implementation after review at `3214986`: R12 is corrected; C01, C02, and C03 are complete.** Small verified corrections in `abdf107` reserve combined summary/RAG tokens before allocating history and serialize daemon construction/start/publication (coordinator initialization precedes the daemon lock). R12's generation-owned completion/cleanup correction is in `7cce5d1`; C01 is complete in `95306dc`, C02 in `9aa32fe`, and C03 in `b05ea49` with CLI wording follow-up `5123836`. [Findings](docs/implementation/FINDINGS.md) distinguish executed regressions from source review; [planning observations](docs/implementation/PLANNING_NOTES.md) preserve evidence for a future skill without creating one.
- **C02/C03 correction verification:** C02 and C03 pass 214 ordinary parallel Rust tests (39 API, 79 core, 7 daemon, 10 MCP, 57 memory, 22 tools); the fresh bridge/DLL Flutter script reports 40 passed. Workspace clippy, formatting, Dart analysis, bridge boundary and `git diff --check` pass. The existing FRB dependency warning and P07 all-target lint debt remain. Real hardware/model/user acceptance remain pending; protected data untouched. C03 covers session/stream diagnostic isolation, bounded eviction, live disable, and failed-export retry without reading the protected runtime dump.

- **R06–R12 confirmation corrections:** complete dirty-publication recovery requires all registered sources; verified clean refresh retires stale recovery state. Embedding owners validate their cached fingerprint before and after each child load, rejecting missing-at-construction or replaced artifacts. `RuntimeCoordinator::services()` returns a `RuntimeLease`; chat, direct RAG, embedding-status reads and scheduled runs retain admission through completion/cancellation. The daemon stores the coordinator, not a permanent owner snapshot. First runtime publication and settings saves share `CONFIG_TRANSITION`; trust API routes share the active metadata connection until a data-root restart. Storage/runtime initialization and scheduler construction now propagate failures, status is non-starting and unavailable-aware, and corrected settings retry the same durable owner. R12's reopened attempt ownership is corrected in `7cce5d1`; the implementation plan requires transition regressions, production-entrypoint coverage and ordinary parallel test gates. R11 integration is complete in `7652945`; C02's prior implementation was corrected in `9aa32fe` after preserving the useful admission/binding work from `8f94f06`/`1b14281`. No extra repair packets were added.
- **Correction verification:** ordinary parallel Rust workspace tests: 200 passed (36 API, 71 core, 7 daemon, 10 MCP, 54 memory, 22 tools); Flutter: 39 passed after fresh FRB/DLL generation; formatting, ordinary workspace clippy, Dart analysis, bridge boundary and diff checks pass. Existing FRB dependency warning remains. Broader all-target clippy test-lint debt is explicitly assigned to P07. Hardware, real listener adoption and user acceptance remain pending; protected data is untouched.


- **✅ Current-status remediation — C03 complete; C04 next:** [Worker implementation plan](docs/CURRENT_STATUS_IMPLEMENTATION_PLAN.md) contains the active sequential task cards and compact implementation handoff. R01 literal folder reconciliation is complete in `4b591fc`, R02 cancellation-safe unload in `56790de`, R03/R04 confirmation corrections in `7836ccf`, `5122244`, and `ed1a95e`, R05 interrupted publication recovery in `3ed14f0`, R06 independent writer/reader coherence in `474b7db`, R07 complete vector-space rebuild in `f8a4a94`, R08 verified embedding process/model identity in `b715f48`, R09 coordinated live configuration in `886f8da`, R10 fallible storage initialization in `7971f5d`, R11a lifecycle/admission identity hardening in `348e04e`, R11b hardware/context budget closure in `88d123b`, R11 lifecycle/admission integration in `7652945`, R12 attempt ownership in `7cce5d1`, C01 request-boundary accounting in `95306dc`, C02 stream/session ownership in `9aa32fe`, and C03 session-correct diagnostics in `b05ea49`. Packet A's isolation work is retained. The old A-L execution order and “Packet F next” instruction are superseded. Keep Rust domain ownership; one task per handoff, with automatic tests completed by the worker.
- **C02 contract:** The engine emits and the API persists a complete assistant tool-call envelope before ordered tool results; callback persistence failures abort the turn before a terminal success. Stream-bound Rust contexts advance the foreground continuation only when their admitted session remains selected. Flutter retains per-session token/thought/tool/terminal/error/close state, orders session mutations, and uses selection generations to reject stale history/stats completions. C02's isolated API/core and Flutter container regressions pass; live model/GPU and user acceptance remain pending.
- **C03 contract:** Rust diagnostics are bounded in memory, keyed by immutable session/stream generations, explicitly report eviction/unavailability, stop capturing after a live debug disable, and never write automatic prompt dumps. The bridge export selects only the requested session, preserves a snapshot after failed writes, and clears only the successfully exported generation; Flutter resolves settings exports to the selected Rust session. C03's core and bridge/export regressions pass; live model/GPU and user acceptance remain pending.
- **✅ C01 / C2-3 completion (`95306dc`):** Final serialized inference payloads are accounted at every HTTP boundary, including enabled schemas, framing, summary/RAG/skill partitions, included history, and effective response reserve. Rust publishes each snapshot to the stream-owned session used by CLI/GUI telemetry and rejects capacity overflow before sending, including later tool turns. The private loopback acceptance captures real tool-turn payloads and schema variation; 207 ordinary parallel Rust tests, workspace clippy, formatting, bridge boundary, 38 Flutter tests, Dart analysis, and `git diff --check` pass. Real model/GPU and user acceptance remain pending.
- **Confirmation evidence at `5d5a27a`:** 136 Rust tests (22 API, 45 core, 7 daemon, 9 MCP, 33 memory, 20 tools), 37 Flutter tests, formatting, clippy, Dart analysis and the existing bridge boundary check passed. Six additional isolated regression probes failed: cancelled unload, interrupted metadata/vector publication, independent writers, wildcard folder cleanup, partial identity rebuild and acceptance of an unidentified embedding listener. R03/R04 corrections 1-3, R05, R06, R07, R08, R09 and R10 now address stalled inference revocation, redirect validation, immediate MCP shutdown/reconnection, interrupted metadata/vector publication, independent writer/reader coherence, complete identity-rebuild coverage, verified embedding process/model identity, coordinated live configuration, and recoverable storage initialization; remaining lifecycle/budget and context/ownership work is tracked in the active ledger. [Findings and reproducible recipes](docs/implementation/FINDINGS.md) define the current evidence; passing old suites does not close these defects.
- **Completion contract:** finish real production behavior and remove shipped substitutes/test bypasses; retain isolated regression tests. After all cards and automated gates pass, report “Implementation complete; independent confirmation and user acceptance pending.” The user will request another independent review and then perform the [user acceptance checks](docs/USER_ACCEPTANCE.md). Do not defer ordinary implementation tests to the user or claim hardware promises verified from test doubles.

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

## 5. Coding Standards & Git Workflow

- **Rust:** Edition 2021/2024. Run `cargo fmt` and `cargo clippy --workspace -- -D warnings`. Use `anyhow` in CLI/apps; explicit typed errors in library crates.
- **Flutter / Dart:** Follow Effective Dart. Run `dart analyze` and `flutter test`. Use `flutter_rust_bridge_codegen generate` for bindings.
- **Git Commits:** Conventional Commits: `<type>(<scope>): <subject>` (e.g. `feat(tools): implement ripgrep tool`, `fix(core): process kill timeout`). Types: `feat`, `fix`, `refactor`, `docs`, `test`, `chore`.
- **Branching:** `feat/m<number>-<name>` (e.g. `feat/m2-tool-system`).

---

## 6. Build, Test & Run Commands

```powershell
# Build & Test Rust Workspace
cargo build --manifest-path rust/Cargo.toml --workspace
cargo test --manifest-path rust/Cargo.toml --workspace
cargo clippy --manifest-path rust/Cargo.toml --workspace -- -D warnings

# Run Interactive CLI Chat
cargo run --manifest-path rust/Cargo.toml -p piertanova-core --bin piertanova-cli

# Run Flutter Frontend (M5+)
flutter_rust_bridge_codegen generate --config-file flutter_rust_bridge.yaml
cargo build --manifest-path rust/Cargo.toml -p piertanova-api --release
cd flutter && flutter run -d windows

# Supported bridge-safe Flutter test entry point
powershell -ExecutionPolicy Bypass -File scripts/test_flutter.ps1

# Rust/Flutter ownership boundary check
powershell -ExecutionPolicy Bypass -File scripts/check_bridge_boundary.ps1

# Background Service & Autostart Management (M8)
powershell -ExecutionPolicy Bypass -File scripts/install_service.ps1
powershell -ExecutionPolicy Bypass -File scripts/uninstall_service.ps1

# Production Release & MSIX Packaging (M8)
powershell -ExecutionPolicy Bypass -File scripts/build_release.ps1 -Version "0.5.0"
powershell -ExecutionPolicy Bypass -File scripts/package_msix.ps1 -Version "0.5.0"
```

---

## 7. Rules of Engagement for Agents

1. **Keep AGENTS.md Current:** Update milestone checkboxes (`✅`/`⏳`), benchmarks, and contracts when completing a phase.
2. **Retire Superseded Artifacts:** When replacing components, delete dead code, stale configs, and unreferenced tests completely.
3. **Protect Hardware Limits:** Never exceed 3.5 GB VRAM; keep embeddings strictly on CPU; preserve sub-10ms unload.
4. **Commit Working Builds:** Always commit your verified, tested, and formatted changes to Git upon completing milestones or major tasks (`git add`, conventional commits) to ensure the repository working tree remains clean, reproducible, and milestone-tracked.
