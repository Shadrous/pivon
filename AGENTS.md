# AGENTS.md — Piertanova Developer & Agent Guide

> **Single Source of Truth** for architecture, active milestone state, technical contracts, and coding standards.  
> **Agent Maintenance Rule:** When completing milestones or altering architecture, you MUST update this file's status, contracts, and metrics.

> **Active incident (2026-09-28):** Q07 GPU fault remains unresolved. Two user diagnostic runs completed inference; the second completed four requests and supports clean tray shutdown: immediate/delayed post-exit snapshots and a live review found no matching processes/services/listeners, with all queries successful and untruncated. No relevant Windows events were captured. Original cause, rapid-relaunch stability and VRAM release timing remain unproven. Diagnostics remain at `dist/q07-gpu-diagnostics-20260927`; app binaries/settings are unchanged. Prior Rust 482 passed (one intentional ignore) and release checks remain scoped evidence. No agent-run app/model/GPU reproduction occurred. Follow the [run outcome](docs/CURRENT_STATUS_IMPLEMENTATION_PLAN.md#diagnostic-run-outcome-reviewed-2026-09-28); preserve failed artifacts, dirty source and protected data. No publication or automated GPU retry.

> **UI replacement (2026-11-14, landed, not yet run on Windows):** Flutter and the FRB bridge are gone. The desktop UI is the GPUI crate `rust/crates/app` (binary `piertanova`), restyled with the Latch design system; it calls `piertanova-api` directly and owns no backend functionality. Built and smoke-run on macOS only; Windows window/tray/hotkey behaviour and the release bundle are unverified. See [PORTING_PLAN](docs/PORTING_PLAN.md#ui-replacement-gpui).

---

## 1. Project Mission & Hardware Constraints

**Piertanova** is a privacy-first Windows assistant with local inference and storage, an interactive hotkey GPUI overlay, and reviewed conversation-driven memory. Optional web search, network MCP servers, and online skill sources use app-managed policy. Sleep mode terminates the managed `llama-server.exe`; shutdown timing and reusable GPU memory require separate measurement on the target hardware.

- **Target Rig:** 6 GB VRAM GPU (RTX 3060 Mobile), 16 GB RAM. The configured active inference budget is **3.5 GB**; actual fit depends on the selected model, context, driver, and other workloads.
- **Inference:** User-selected engine over OpenAI-compatible SSE (`127.0.0.1:8080` by default): `bin/llama/llama-server.exe` (llama.cpp b12387, CUDA 13.5) on the Windows target, oMLX/MLX on Apple Silicon, or an external server. See the engine contract in section 4.
- **Primary Model:** `gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf` (2.62 GB, text-only, thinking user-configurable via quick toggle and settings with collapsible reasoning inspection).
- **Embeddings:** `nomic-embed-text-v2` runs on **CPU** through the managed embedding backend; embedding availability is optional for local chat.
- **Web Search Engine:** Optional SearXNG endpoint at `127.0.0.1:8888`, with DuckDuckGo API and Wikipedia Search API fallbacks when online tools are enabled. Availability and resource use depend on the configured local service.

---

## 2. Repository Layout & Path Policies

| Category | Paths | Policy |
|---|---|---|
| **Authoritative** | `rust/crates/*/src`, `rust/config/` | Primary hand-written source code. |
| **External/Vendored** | `bin/llama/` | `llama-server.exe` + CUDA runtime DLLs (b12387, CUDA 13.5). Replace only through `scripts/update_llama.ps1` (pinned tag + SHA-256, keeps `bin/llama.previous`); never hand-edit. macOS dev builds live beside it as `bin/llama-macos-arm64-<build>/`. |
| **Runtime/Protected** | `data/` (`models/`, `vectors/`, `lance/`, `db/`, `logs/`) | User data & model weights. Never commit or wipe in tests. |
| **Generated** | `rust/target/` | Auto-generated. Do not commit or manually edit. |

---

## 3. Environment Bootstrap

If vendored dependencies or models are missing:
- **`bin/llama/`**: `powershell -ExecutionPolicy Bypass -File scripts/update_llama.ps1` downloads `llama-b12387-bin-win-cuda-13.5-x64.zip` + `cudart-llama-bin-win-cuda-13.5-x64.zip` from [llama.cpp releases](https://github.com/ggml-org/llama.cpp/releases), verifies their pinned SHA-256 and build number, and swaps the folder. Upgrading means changing the pins in that script; the release allowlists in `build_release.ps1`/`package_msix.ps1` must still match the archive file names (true for b12387).
- **Model (`data/models/`)**: Download `gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf` from `https://huggingface.co/unsloth/gemma-4-E2B-it-qat-GGUF`.
- **Embeddings (`data/models/`)**: Download `nomic-embed-text-v2-moe.Q4_K_M.gguf` from HuggingFace.

---

## 4. Current State & Runtime Contracts

The [sole ledger](docs/CURRENT_STATUS_IMPLEMENTATION_PLAN.md) owns Q01–Q07 status, released leases and verification. Current source search gates: 34 graph, 22 quick and 70 tools; full Rust 501 passed with one intentional live-package ignore. September 29 search fixes are source-only; see the ledger for verification and packaging boundary. Earlier Flutter/bridge evidence and the 5,216-file portable candidate predate the GPUI replacement and no longer describe the shipped UI. Current source native schemas: 14, JSON 11,285 UTF-8 bytes; live model tokens/quality and GPU behavior remain unmeasured. AGENTS routine context is 110 physical lines (was 469); setup production remains 1,743 lines with tests separated. History lives in [PLANNING_NOTES](docs/implementation/PLANNING_NOTES.md#historical-agents-checkpoint-before-q06-2026-09-26); final product checks remain in [USER_ACCEPTANCE](docs/USER_ACCEPTANCE.md).

- Rust owns inference, context, tool dispatch, approval, cancellation, storage, search/ranking, memory, scheduling, setup and lifecycle. The GPUI app (`rust/crates/app`) renders state and calls `api` modules directly; UI-facing helpers that the old Dart code owned (config merge, context choices/VRAM estimate, setup links, app folders, embedding status, task labels, engine resolutions) live in `api/src/desktop.rs` and `api/src/engine_setup.rs`. App code holds view state only: no inference, storage, policy, process or compatibility logic. Shell pieces: one window per mode (bar, working panel, dock, settings) plus a hidden anchor window, close-to-tray, `global-hotkey` summon, `tray-icon` (Windows/macOS), and a lock-file single instance with summon hand-off (`app/src/shell/`).
- Model tools expose `search(query, effort?: quick|deep, language?: string)`, `memory(action: list|remember|update|forget, action-specific fields)` as one flat schema (no `oneOf`; `scope` is a `global|project|session` string defaulting to global, `key` derived from `text` when omitted, the earlier `{kind}` object still accepted), and separate `knowledge_search`. Every tool call passes deterministic argument repair (`tools/src/repair.rs`) before validation, approval and dispatch, and history stores the repaired call. `core/src/honesty.rs` appends a visible, streamed correction when a final answer claims a save/schedule/cancel/forget that no successful call in that request performed; it never removes model text. `core/src/routing.rs` chooses the tool schemas per request (no tools for small talk and plain arithmetic; core search/knowledge/memory/skills plus cue-matched groups, recently used tools and all MCP tools otherwise; `tool_routing = false` disables it). Routing is not a permission boundary. `core/src/citations.rs` checks final answers against the request's search evidence and only appends: a note for `[n]` markers beyond the returned sources, or, for uncited answers, a Sources line with at most three returned sources that share specific content with the answer. Search language uses a validated supported Wikipedia edition (optional region); omission preserves SearXNG auto/English Wikipedia. Search outcomes distinguish unavailable, incomplete, healthy empty and partial evidence. Indexing remains explicit in app/CLI controls. Remove obsolete schemas rather than adding execution aliases; old stored traces remain readable.
- `Tool::mutation_for_args` validates mixed actions before classifying them. Interactive writes, shell commands, MCP mutations and other mutations require approval regardless of a legacy false confirmation flag; invalid or unknown actions fail closed. Safe mode blocks mutations. Scheduled agent tools retain local read-only scoped authorization; explicitly approved system tasks retain their durable policy.
- Search evidence crosses tool results and stream events separately from model text. `SourceEvidence` is attached to the exact invocation's tool message through nullable `sources_json`, its parent/session graph and generated stream primitives. Fresh invocation UUIDs prevent reused model IDs from mixing provenance. Admission requires citable HTTP(S) URLs; UTF-8 previews obey restore bounds. Branching and backup/restore preserve evidence; old text-only records have no invented sources. Sources starts collapsed alongside Thought Process; protocol IDs/raw traces belong in detail/debug views.
- Explicit user domain preferences replace one normalized up/down value or clear it, idempotently. User API/UI routes own writes; models cannot author preferences. Curated priors, legacy aggregate ratings and current user preferences remain distinct and do not verify citation claims. Both search efforts share relevance/collision/dedup/ranking before caps and use active configured weighting.
- A fresh small environment block supplies date/time, timezone/offset and OS/architecture per turn/run. It is transient, replaced rather than appended, included in request accounting and never persisted as a fake user message. Read-only hardware diagnostics reports observed or unavailable metrics without service startup, shell fallback or fabricated defaults.
- `RuntimeCoordinator` publishes revisioned saved/active owners. Network/trust policy updates immediately; idle-boundary model/embedding/chunk replacement preserves admitted snapshots. Saved data-root changes require restart. Shared OS admission fences prevent database restore while another owner has admitted work; promotion is serialized and downgrade fails closed.
- Request accounting includes serialized messages, tool schemas, framing and effective generation reserve. Sliding windows retain the latest prompt and protocol-complete assistant/tool groups or fail before transport. Explicit memories are separately attributed, scoped and capped; loaded skill bodies count as `skills_tokens`, catalog metadata does not.
- Summarization claims recover only after positive owner death; unknown inspection preserves live claims. Summary inference uses shared policy/redirect/capacity rules. Diagnostics are disabled by default, invocation-correlated, bounded and content-aware; snapshot exports clear only the exported generation.
- Explicit memory supports global/project/session scope, provenance and review states. Candidate extraction requires completed durable turns and user review before admission. Forget/reject scrubs fact content while keeping content-free lineage; deleting source history scrubs pending candidates before removing links. Versioned SQLite backups include related durable rows in one transaction, with validated backward-compatible migration; vectors/models/source files are excluded.
- RAG uses the configured embedding engine (CPU llama.cpp by default) and an OS-owned publication lock. Model/endpoint/dimension/prefix/normalization identity and generation markers are validated. Missing, corrupt, dirty or incompatible indexes require explicit rebuild; embedding failures never produce pseudo-vectors. Status reads do not start embeddings or scan folders.
- Inference engines are pluggable (`core/src/engines.rs`, `[engine]` config): `llama_cpp` (default, GGUF, historical launch arguments), `omlx` (MLX folders, Apple Silicon; headless with per-process `--api-key`, private `--base-path` under the data dir, `HF_HUB_OFFLINE=1`) and `openai_compatible` (user-run, never spawned/adopted/stopped). `model_path`+`model_file` name a GGUF file or an MLX folder (its name is the oMLX model ID). Format is detected from disk; chat and embedding models are checked separately against their engines and an incompatible pair fails with `EngineCompatibilityError` carrying the reason and resolutions (switch engine, add an engine for that role, choose another model); never fall back silently or install an engine without consent. Only llama.cpp may be adopted; on Unix managed engines run in their own process group. Startup fails as soon as the owned child exits instead of waiting out the health timeout. NVML VRAM admission is skipped on macOS (Metal/unified memory; memory admission is porting card P3). Engine comparisons use `core/examples/engine_bench.rs` through the managed launch path; results live in `docs/benchmarks/` (2026-11-13 M1: decode parity, llama.cpp faster startup/prefill, oMLX far better prefix reuse). Model quality uses `core/examples/eval_harness.rs` over `rust/evals/cases.toml` (production prompt and tool schemas, canned tool execution after real argument validation); baselines live in `docs/evals/` and changes should be compared with `--repeat 3` or more. Embeddings follow `engine.embedding_kind`: `llama_cpp` keeps the managed CPU server; `omlx`/`openai_compatible` share the chat server (same engine required; for oMLX the embedding folder must sit beside the chat model) through `SharedEngineAccess`, which starts the chat engine and holds an inference lease per request. Embedding dimension/prefixes come from `EmbeddingProfile` (nomic identity unchanged; EmbeddingGemma prefixes) with optional `engine.embedding_*` overrides; MLX folders use a name/size/JSON fingerprint. An incompatible embedding selection makes RAG unavailable with the issue text and never blocks chat. Setup and Settings share `EngineCard` (`app/src/views/engine.rs`) over `api/src/engine_setup.rs`: engine options/install state, check, save (incompatible selections are returned unsaved with reasons and resolutions for the prompt) and a consented, cancellable oMLX Homebrew install (offline mode refuses it). Setup status reports `engine_kind`/`embedding_engine_kind` and probes non-llama engines without starting them. The curated model catalog in `api/src/setup.rs` is per engine (llama.cpp GGUF files, oMLX MLX folders) and pinned by SHA-256 at fixed repository commits; MLX folders download file by file and resume from verified files. llama.cpp launch settings come from the tuning planner ([AUTO_TUNING_PLAN](docs/AUTO_TUNING_PLAN.md)), never from file names: `core/src/model_info.rs` reads the GGUF header/tensor table or MLX `config.json` (bounded reads; layer, KV/sliding-window/shared-KV layout, expert split, host-only input embeddings), `hardware::machine_facts` samples NVML free VRAM or the Metal share of unified memory plus RAM/cores (missing readings stay `None`), `engine_caps.rs` parses the selected binary's `--help` once per binary, and the pure `tuning::plan` picks full GPU → MoE experts in RAM (`--n-cpu-moe`) → partial offload (llama.cpp `--fit` with a budget margin when the build has it) → CPU → too big, with one plain-language reason per decision. It never passes a flag the binary lacks (unknown binaries get only `-ngl/-c/--no-warmup`), keeps within `active_vram_budget_mb` and available RAM, and admission refuses only "too big". `engine.kv_cache` (`f16`/`q8_0` default/`q4_0`, needs `-fa on`) and `engine.speculative` (MTP companion `mtp-*.gguf` beside the model, off by default, unmeasured) are user choices in setup/Settings; tuning settings are part of the server identity so changes restart the engine. Estimates matched llama.cpp 12387's own breakdown on M1 (LFM3 1.7B: weights 1752/1752 MiB, KV 207/209 MiB); Windows/CUDA buffers, calibration from logs and measured MTP gains are not yet done.
- Managed llama and SearXNG children retain one owner through startup/cancellation/quit. Never adopt or stop a foreign listener; preserve child/listener identity, Windows containment and observed cleanup outcomes. Embedding shutdown is terminal and attempt generations cannot publish or stop replacements. Shutdown timing and reusable GPU memory are separate measurements.
- Public-network policy is shared across CLI/GUI/HTTP/MCP boundaries and rechecked after approval and during pending I/O. Offline transitions cancel owned requests/transports; local tools remain usable. Bundled SearXNG uses private settings/secret and pinned relocatable runtime; startup must not send public requests.
- The release bundle ships `piertanova.exe` (GPUI app, icon embedded by `app/build.rs`) and `piertanova-cli.exe` from `cargo build --release --workspace`; there are no UI DLLs or asset folders. Release/MSIX exact allowlists and a caller-trusted manifest digest reject extras/stale or rechecksummed payloads before packaging. Never distribute runtime dumps or protected models.
- Native incident diagnostics are opt-in through a fresh absolute `PIERTANOVA_DIAGNOSTICS_DIR`; one server-start attempt per app process, bounded/flushed lifecycle/request metadata and fixed native error categories, no captured prompt/response/tool-argument text. The external launcher records relevant Windows events after exit without changing saved configuration. Retain capture for diagnosis; it is not GPU stability acceptance.

---
## 5. Coding Standards & Git Workflow

- **Rust:** Edition 2021/2024. Run `cargo fmt` and `cargo clippy --workspace -- -D warnings`. Use `anyhow` in CLI/apps; explicit typed errors in library crates.
- **UI (GPUI):** Keep views in `app/src/views` and shared widgets in `app/src/components`; colours/spacing come from `app/src/theme.rs` (Latch tokens). Long work goes through `runtime::run`/`runtime::blocking`, never on the UI thread. Anything another surface (CLI, HTTP) could need belongs in `api`, not in the app.
- **Git Commits:** Conventional Commits: `<type>(<scope>): <subject>` (e.g. `feat(tools): implement ripgrep tool`, `fix(core): process kill timeout`). Types: `feat`, `fix`, `refactor`, `docs`, `test`, `chore`.
- **Branching:** `feat/m<number>-<name>` (e.g. `feat/m2-tool-system`).

---

## 6. Build, Test & Run Commands

```powershell
# Build & Test Rust Workspace
cargo build --manifest-path rust/Cargo.toml --workspace
cargo test --manifest-path rust/Cargo.toml --workspace
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings

# Run Interactive CLI Chat
cargo run --manifest-path rust/Cargo.toml -p piertanova-core --bin piertanova-cli

# Run the desktop app (GPUI); add --minimized to start in the tray
cargo run --manifest-path rust/Cargo.toml -p piertanova-app

# Background Service & Autostart Management (M8)
powershell -ExecutionPolicy Bypass -File scripts/install_service.ps1
powershell -ExecutionPolicy Bypass -File scripts/uninstall_service.ps1

# Production release bundle and optional unsigned MSIX (publisherSubject must be the actual package identity)
powershell -ExecutionPolicy Bypass -File scripts/build_release.ps1 -Version "0.5.0" -OutputDir "dist/release-0.5.0"
powershell -ExecutionPolicy Bypass -File scripts/package_msix.ps1 -Version "0.5.0" -OutputDir "dist/release-0.5.0" -BundleDir "dist/release-0.5.0/Piertanova-v0.5.0-win-x64" -SigningMode Unsigned -Publisher $publisherSubject
```

---

## 7. Rules of Engagement for Agents

1. **Keep AGENTS.md Current:** Update milestone checkboxes (`✅`/`⏳`), benchmarks, and contracts when completing a phase.
2. **Retire Superseded Artifacts:** When replacing components, delete dead code, stale configs, and unreferenced tests completely.
3. **Protect Hardware Limits:** Keep embeddings on CPU, use the configured 3.5 GB active inference budget, report unavailable telemetry honestly, and measure shutdown and reusable VRAM separately before making timing claims.
4. **Preserve the Working Baseline:** Stage or commit only explicit, verified task paths when authorized. Do not reset, stash, overwrite, or include unrelated dirty work to make the tree appear clean; record exact source and artifact provenance in the current handoff.
