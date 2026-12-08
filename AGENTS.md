# AGENTS.md — Pivon Developer & Agent Guide

> Concise source of truth for architecture, hardware constraints, runtime contracts, and agent working rules. Update this file whenever architecture or contracts change.

## 1. Mission, Hardware & Models

**Pivon** is a privacy-first local AI desktop assistant written in pure Rust with a GPUI frontend (`rust/crates/app`), local inference/storage, and reviewed conversation-driven memory. Optional web search, network MCP servers, and online skills are gated by app-managed network policy.

- **Target Hardware:** Consumer GPUs with 4–12 GB VRAM (minimum 4 GB VRAM) and Apple Silicon Macs, bringing daily agentic intelligence to SLMs under 15B (larger rigs can use Pivon too, though <15B SLMs are the focus). Initial context is auto-recommended from hardware specs cross-checked against model size/architecture, and user-overridable in setup and Settings.
- **Current Test Rig:** M1 MacBook Pro, 16 GB unified memory (macOS/Metal via `llama.cpp` and `oMLX`). Windows/CUDA runtime checks wait for external NVIDIA testers.
- **Memory Limits:** Always derived from observed hardware (`tuning::automatic_budget_mb`: half of unified RAM on macOS, or GPU VRAM minus `max(1 GiB, 15%)` on discrete GPUs), never hardcoded example numbers. Missing hardware telemetry is reported as unavailable, never zero or fabricated.
- **Inference Engines:** Pluggable OpenAI-compatible SSE (`core/src/engines.rs`): `llama_cpp` (pinned `b12387`), `bonsai_llama` (minimal `llama-server`-only PrismML fork `prism-b12335-2a9effa` sharing `llama_cpp`'s lifecycle via `EngineKind::is_llama_server()`, installed to `<data_dir>/engines/bonsai-llama/`), `omlx` (Apple Silicon MLX), or external `openai_compatible`.
- **Chat Models:** Primary `Qwen3.5-4B-UD-Q4_K_XL.gguf`, lighter `LFM3-1.7B-Q8_0.gguf` (8-bit for <2B tool reliability), optional `Qwen3.5-9B`, optional larger-tier `Ternary-Bonsai-2.5-27B` (`PTQ1_0`/`PQ2_0` on `bonsai_llama`, `Q2_0` on `llama_cpp`), and MLX 4-bit equivalents. Agent testing is limited to models ≤4B.
- **Embeddings & Micro-Router:** Unified in-process `paraphrase-multilingual-MiniLM-L12-v2` (384-dim int8 ONNX via `ort` + compact pure-Rust Unigram tokenizer, ~139 MiB physical RAM, cross-platform CPU on Windows/Linux/macOS; `memory/src/embedder/onnx.rs`, shared via `core/src/minilm.rs`) as the sole production embedder powering Local RAG, Auto-thinking (`1.15`), semantic tool routing, and workflow matching (`1.17`)—no CPU `llama-server` embedder or separate static Auto-thinking encoder. Optional for local chat; never falls back to pseudo-vectors.
- **Web Search:** Optional one-click managed SearXNG (`127.0.0.1:8888`, `core/src/searxng.rs`, or user-supplied SearXNG URL) via `web_search` (`tools/src/web_search.rs`) and built-in `page_reader` (`tools/src/page_reader.rs`); no DuckDuckGo/Wikipedia fallbacks or `search_graph`.

## 2. Repository Layout

| Path | Role | Policy |
|---|---|---|
| `rust/crates/{core,memory,tools,daemon,mcp-client,api,app,cli}` | Workspace source | Rust owns all logic; `app` holds view state only (no inference, storage, policy, or process logic). |
| `rust/config/` | Embedded config | Default app/prompt configuration. Evals, benchmarks, and harnesses live in the sibling `../pivon-evals` repo. |
| `docs/` | Active & planned docs | Active: [`IMPROVEMENT_PLAN.md`](docs/IMPROVEMENT_PLAN.md), [`DREAMING_PLAN.md`](docs/DREAMING_PLAN.md), [`BONSAI_ENGINE_PLAN.md`](docs/BONSAI_ENGINE_PLAN.md), [`USER_ACCEPTANCE.md`](docs/USER_ACCEPTANCE.md). Planned future specs live in `docs/Planned/` ([`PROJECTS_AND_FILE_GRANTS_PLAN.md`](docs/Planned/PROJECTS_AND_FILE_GRANTS_PLAN.md)); archived plans/research live in `docs/archive/*.zip`. |
| `bin/llama/` | Vendored `llama-server` binaries | Update only via `scripts/update_llama.ps1` (pinned tag + SHA-256). macOS dev builds live in `bin/llama-macos-arm64-<build>/`. |
| `data/` | User runtime data & weights | Never commit or wipe in tests. Local test models live in `~/Projects/local-model-storage`. |

## 3. Core Runtime Contracts

- **UI & Shell:** GPUI 0.2 (`rust/crates/app`, Bead tokens in `theme.rs`) and the CLI (`rust/crates/cli`) both drive interactive turns and lifecycle actions through the shared headless `pivon-api` facade (`api/src/chat.rs`, `api/src/desktop.rs`, `api/src/export.rs`, `api/src/system.rs` — no duplicated turn, backup, restore, or vector-wipe orchestration). Scheduled tasks share `pivon_tools::schedule::create_scheduled_task` across chat and `pivon_api::system::schedule_task`, surfaced in the GUI **Scheduled Tasks** tab (`ScheduleView`) and CLI `/tasks`. File-batch inspection/undo (`list_file_batches`, `get_file_batch`, `undo_file_batch`) is surfaced via a startup crash-recovery banner (for interrupted batches), Settings > Data and backup, and CLI `/batches`. Long work runs via `runtime::run`/`runtime::blocking`, never on the UI thread. On macOS the floating surfaces are one borderless island window fused to the top, left or right screen edge (`latch_position`, `island_along`; never the bottom): it rests as a dot or activity pill, grows to the summon card (the composer in a thin black rim, holding the Think/Web/model chips and the sleep, window and settings buttons; sized to its measured content, so it grows with the draft and the inline model list) and the conversation stage (grow curve overshoots, retract does not), and a drag lifts it free and merges it with the nearest edge on release (`shell/mod.rs`, geometry in `shell/placement.rs`, AppKit calls in `shell/native.rs`). The island is always black (`Theme::island`); history and settings are normal windows following the OS appearance. When another app takes focus the island (a panel with `hidesOnDeactivate` off) rests on top (`edge_handle_enabled`, default on) or drops to normal level; only a pending approval opens it by itself. The last-used model loads at launch (`desktop::preload_model`); the model chip switches models at once (`desktop::switch_model`, which falls back to the previous model if the new one cannot start); a new conversation reuses an empty untitled one (`chat::open_empty_session`). Mode changes present on the next run-loop pass, never inside the triggering event, and a window is made key only while macOS reports Pivon active (`Shell::focus`; GPUI 0.2 deadlocks on a window becoming key in an inactive app). Settings explain only risky options, through a hover "?" (`components::hint`); `detail_row` keeps visible captions for values and destructive actions. Panics are appended to `<data_dir>/logs/app-panic.log` and stop the managed services. Other OSes reopen the window per surface. Ctrl-C/SIGTERM run `desktop::shutdown_for_signal` so no engine is orphaned. Windows/Linux shell, tray, and hotkey behavior are unverified on target OSes.
- **Inference & Harness (`core`):**
  - Turn pipeline: single `InferenceEngine::execute_turn(TurnRequest, TurnHooks)` entry point (`core/src/engine/mod.rs`, 5 linear stages in `core/src/engine/turn_loop.rs`).
  - Prompt prefix reuse: transient environment snapshot (date/time, upcoming 7 days, TZ, OS) is sent as its own app-only exchange (block, then "Noted.") one exchange before the latest user message (so the latest always follows a real reply, never the "Noted." that small models then question), in outgoing requests only; never persisted and never appended to the user's words (small models answer it instead). With thinking off, a stray `</think>` makes the stream parser retract the draft before it (`StreamChunkEvent::Retract`).
  - Reasoning carry: on managed engines a tool-call turn's thinking returns as `reasoning_content` on that assistant message for the later turns of the same request only (`engine/helpers.rs`); never stored.
  - Multimodal input (`core/src/attachments/`): accepted image/audio/video kinds come from the model's own files (GGUF `mmproj*.gguf` beside the model → planner adds `--mmproj`, confirmed via `/props`; MLX processor files; `external_modalities` for external engines; oMLX has no video). Costs come from projector/processor numbers; drafts that cannot fit are refused, old attachments drop before old text, unreadable ones become `[image: name]` placeholders.
  - Tool loop safeguards: deterministic argument repair (`tools/src/repair.rs`), monotonic multi-turn tool routing (`core/src/routing.rs`, preserving KV prefix across warm follow-ups, not a permission boundary), outbound-search prompt-injection guard (`blocked_unrequested_outbound_search`), inference-boundary request telemetry (`ToolEngineEvent::ModelRequest`), loop guard (`core/src/loop_guard.rs`), repeated-failure note at 3 identical errors and forced answer at 5, stream repetition/length watchdog (`core/src/stream_watch.rs`), grounded citations (`core/src/citations.rs`), and honesty correction (`core/src/honesty.rs`).
  - Thinking: `On` (default), `Off`, or `Auto` (`core/src/thinking.rs`, `core/src/auto_thinking.rs` — uses the shared in-process ONNX MiniLM runtime when installed and falls back cleanly to `On` when absent). Hardware-tiered token budgets enforced natively on `llama.cpp` and `oMLX`. Summaries and memory candidates run with thinking off.
  - Sampling: omit sampling fields by default so engines use model-native metadata (`general.sampling.*` / `generation_config.json`); per-model overrides live in Settings > Advanced.
  - Usage journal: content-free request telemetry in `data/db/usage-journal.db` (outside backups, 90-day retention).
- **Security & Policy:**
  - `Tool::mutation_for_args` fails closed; interactive writes, shell commands, and MCP mutations require user approval; safe mode blocks mutations.
  - Project-folder confinement (`confine_tools`, default on; `project_folder` defaults to `<data_dir>/workspace/`): `read_file`, `write_file`, `ripgrep_search`, `shell_exec`, and daemon scheduled tasks (`system_command` and `agent_prompt`) enforce `PathPolicy` (`tools/src/path_policy.rs`), blocking traversal/symlinks outside root and always blocking secrets (`.env*`, `.ssh`, private keys, keychains) even inside root. On macOS (`sandbox-exec`) and Linux (`bwrap`), `shell_exec` and scheduled `system_command` run inside an OS sandbox with writes confined to the project folder and network denied offline (allowing sandboxed `shell_exec` offline); Windows and unconfined setups remain blocked offline (`UnrestrictedExternal`).
  - Public-network policy is enforced across CLI/GUI/HTTP/MCP and rechecked on redirects and during pending I/O; `offline_safe` curated MCP servers remain usable offline.
  - MCP tools never replace a native tool of the same name (`ToolDispatcher::register_external`), and servers without a `cwd` start in the project folder. The dev `rust/config/mcp_servers.json` lists no servers (release bundles never ship it).
  - Managed loopback engines (`llama-server`, `oMLX`) use a private per-profile `--api-key` sent only to managed loopback endpoints (never external servers) and redacted from logs; inference clients keep `pool_max_idle_per_host(0)` for `llama-server`.
  - Managed children (`llama-server`, SearXNG) share `LoopbackChild` (`core/src/loopback_child.rs`), retain a single owner, and never adopt or stop a foreign listener.
- **Storage, Memory & RAG (`memory`):**
  - Explicit memories (`global`/`project`/`session`) require user review before admission; background candidate extraction (`conversation_memory_learning_enabled`, default on) proposes verbatim quotes only. **Forget = Deletion**: forgetting a memory or conversation turn (`forget_memory` / `forget_message`) permanently scrubs `messages.content`/`messages.name` (`scrubbed = 1`, preserved across backups), deletes from `episodic_turns` (including paired `role = 'tool'` rows), `episodic_turns_fts`, derived `summaries`, and linked memories so forgotten content never resurfaces before or after a full index rebuild.
  - Episodic conversation recall (`memory/src/metadata/episodic.rs`, `tools/src/recall_history.rs`): hybrid SQLite FTS5 (`unicode61 remove_diacritics 2`) + in-process ONNX MiniLM RRF strictly scoped to the active branch lineage, emitting `pivon://history/<session_id>/<message_id>` `SourceEvidence` for clickable provenance chips (`app/src/views/conversation.rs`) and deterministic offline Markdown Handoff Briefs (`api/src/handoff.rs`, grounded strictly on `ToolOutcomeStatus::VerifiedSuccess`). `rebuild_episodic_index` is exposed as an explicit maintenance action in Settings > Data and backup and CLI `/memory rebuild` (distinct from `Dreamer` backfill).
  - Backups & attachments: v0.6-only portable snapshots (`ValidatedBackup` single-pass parse with `#[serde(deny_unknown_fields)]` and `UniqueJson`, no legacy v0.5 migration). Attachments are content-addressed (SHA-256) under `<data_dir>/attachments/`, referenced by `messages.attachments_json`, copied beside backups as `<backup>.attachments/` (alongside saved workflows in the full backup payload), removed when no message or draft references them, and never shown to memory candidates.
  - Search evidence (`SourceEvidence`, `memory/src/sources.rs`) travels separately from model text via `sources_json` with fresh invocation UUIDs.
  - RAG validates embedding model/dimension/generation identity (the phantom embedding engine/port config surface is removed); incompatible or dirty indexes require explicit rebuild.
  - Sleep mode unloads the chat server and ONNX MiniLM session (restartable on demand). While awake and idle (`dream_enabled`, default on; `daemon/src/dreamer.rs`, live-updated via `PivonDaemon::update_dreamer_config`), `Dreamer` runs bounded, preemptible background memory passes (episodic vector backfill, verified tool-outcome indexing, semantic candidate dedup, warm-LLM `NOOP` reconciliation via `InferenceEngine::chat_background` with `Thinking::Off`) without waking a sleeping engine, resetting inactivity, or auto-approving unreviewed memories.
  - Brand mark ("Pivoted P"): `scripts/generate_icons.py` generates `app/assets/app_icon.{png,ico}`, `scripts/dev_bundle_macos.sh` builds `AppIcon.icns`, and `app/src/shell/tray.rs` renders the matching SDF template mark for the macOS menu bar and obsidian badge elsewhere.

## 4. Build, Test & Eval Commands

```sh
# Build, test, and lint workspace
cargo build --manifest-path rust/Cargo.toml --workspace
cargo test --manifest-path rust/Cargo.toml --workspace
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings

# macOS: wrap the debug GUI as rust/target/debug/Pivon.app (bundle id dev.pivon.app) for Spotlight and UI automation
scripts/dev_bundle_macos.sh

# Run desktop app (add --minimized for tray) or CLI
cargo run --manifest-path rust/Cargo.toml -p pivon-app
cargo run --manifest-path rust/Cargo.toml -p pivon-cli

# Run SLM evals (batch concurrency 3; see docs/evals/README.md)
cargo run --manifest-path rust/Cargo.toml -p pivon-core --example eval_harness -- --repeat 3 --concurrency 3
```

## 5. Working Rules for Agents

1. **No large downloads without asking.** Store local test models in `~/Projects/local-model-storage`.
2. **Test only ≤4B models** and batch eval runs (never run full evals per minor fix).
3. **Don't over-force model behavior** with brittle keyword rules; prefer clean schemas, feedback notes, and measurable harness improvements.
4. **Keep code modular:** Avoid god-files and inline test bloat; keep production files focused and put large test suites in sibling `tests.rs` files.
5. **Commit only when asked** (and after any requested review). Use Conventional Commits (`feat|fix|refactor|docs|test|chore(<scope>): <subject>`).
6. **Keep `AGENTS.md` short and current:** Retire dead code and superseded docs completely instead of accumulating banners or multi-thousand-word paragraphs.
