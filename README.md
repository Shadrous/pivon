# Piertanova

Piertanova is a Windows desktop assistant with local model inference and local data storage. Its Flutter interface calls a Rust application runtime through `flutter_rust_bridge`. Web search, networked MCP servers, and online skill sources are optional and controlled by **Settings → GENERAL → Internet / Web Search Tools**.

The checked-in product version is **0.5.0**. A full backup is a separate data format: current exports use **JSON format 0.6.0**. These numbers describe different things.

## What runs locally

- Rust owns inference requests, context assembly, tool dispatch and approval, sessions and branches, explicit memory, scheduled tasks, model and daemon lifecycle, search policy, and durable application data.
- The default inference backend is a configured `llama-server` on `127.0.0.1:8080`, using an OpenAI-compatible streaming API. The default model filename is `gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf`; the actual model and runtime paths are configurable.
- SQLite stores sessions, messages, summaries, explicit memories, search trust data, task definitions and run history, and indexing metadata. TurboVec stores the binary vector index under the application data directory. Indexed source files remain at their original paths.
- The CPU embedding model and backend are needed for semantic indexing and retrieval. They are optional for local chat. The portable Windows bundle includes a managed SearXNG search service; search and MCP programs remain optional for local chat.
- Saved memories can have global, project, or session scope. Confirmed global memories and memories for the active session can be added to a request within the configured memory token cap. Project memories are stored and manageable, but are not automatically included until an active project is selected. Conversation-derived suggestions are opt-in, off by default, and require review before they become durable memories.

Local operation depends on the configured endpoints. Prompts sent to a remote inference endpoint, enabled web search, online skill source, or networked MCP server may leave the machine. The offline setting blocks the app’s managed online routes; it is not an operating-system firewall.

## Windows and resources

The Windows package metadata targets x64 Windows Desktop with minimum version `10.0.17763.0` (Windows 10 version 1809). The setup screen describes 6 GB VRAM as the target and an active inference budget of up to 3.5 GB. Those values guide configuration; they are not a measured minimum or a guarantee that a selected model, context, driver, and other GPU workloads will fit. The default context is 16,384 tokens and model choices affect resource use.

The app reports VRAM and lifecycle telemetry when available. A missing reading is unavailable, not zero. Sleep requests termination of the managed inference server and reports its observed shutdown duration; elapsed shutdown time does not prove that every GPU allocation has been released. No universal VRAM, idle CPU, wake-time, or game-performance figure is promised here. Measure those on the target machine using the checklist in [docs/USER_ACCEPTANCE.md](docs/USER_ACCEPTANCE.md).

## Build from source

Clone the verified repository, prepare the pinned SearXNG build inputs, and build the Windows release bundle with PowerShell:

```powershell
git clone https://github.com/Shadrous/piertanova.git
Set-Location piertanova
git clone https://github.com/Shadrous/searxng-windows.git bin\searxng
git -C bin\searxng checkout --detach 2664e5018252a114cb6f0717e974b57ec1f9408d
& C:\Python314\python.exe -m venv bin\searxng\.venv
& bin\searxng\.venv\Scripts\python.exe -m pip install --requirement scripts\searxng_runtime_requirements.txt
powershell -ExecutionPolicy Bypass -File .\scripts\build_release.ps1 -Version "0.5.0" -OutputDir "dist/release-0.5.0"
```

The pinned commit comes from [searxng-windows](https://github.com/Shadrous/searxng-windows), a native Windows port of SearXNG; it is not in upstream `searxng/searxng`. The SearXNG source checkout, x64 CPython 3.14.4 at `C:\Python314`, and its pinned virtual environment are build inputs only; the release script validates them and bundles a relocatable runtime that does not need a system Python installation. The release bundle also depends on the Rust and Flutter Windows toolchains. On Windows, enable Developer Mode if Flutter reports that it cannot create plugin symlinks. Launch `piertanova.exe` from its assembled bundle and keep the adjacent DLLs, `data/app.so`, and `bin/searxng` with it. The release script reports missing artifacts and refuses to overwrite an output folder that is not marked as its own bundle; choose a fresh `-OutputDir` to retain an older package. Model weights are not implied by a successful code build.

For a GUI development build without repackaging, run `flutter build windows --debug` from `flutter/`, then run `scripts/prepare_searxng_runtime.ps1 -StageFlutterDebug` from the repository root. Launch the Debug `piertanova.exe` beside the staged `bin/searxng` tree.

To build and run the Rust CLI separately:

```powershell
Set-Location rust
cargo run -p piertanova-core --bin piertanova-cli -- --help
cargo run -p piertanova-core --bin piertanova-cli
```

The CLI accepts `--config <path.toml>` for a specific configuration file and `--prompt <text>` for a single prompt. The interactive command list is shown at startup. The GUI is the primary setup flow.

## First run

On a new or incomplete profile, Piertanova opens **Set up Piertanova**. Local chat needs a compatible `llama-server` executable and an inference `.gguf` model. Enter their full paths in **llama-server executable** and **Inference model file (.gguf)**, then choose **Save paths and recheck**. Use **Retry status check** after correcting a file or service. Setup probes inspect files and configured local endpoints; they do not load a model or benchmark it.

The **Preselected model downloads** section can download and select the default Gemma 4 E2B QAT model and the Nomic v2 CPU embedding model. It shows transfer progress, verifies each file against its publisher SHA-256, and preserves an existing file if verification fails. An installed preset can be verified and selected without downloading it. The default model is published in the [Gemma 4 E2B QAT GGUF repository](https://huggingface.co/unsloth/gemma-4-E2B-it-qat-GGUF). The setup screen links to the [llama.cpp Windows releases](https://github.com/ggml-org/llama.cpp/releases), but a binary’s presence alone does not establish runtime or driver compatibility.

For retrieval, provide a CPU embedding model in **CPU embedding model full path (.gguf)**. The configured default filename is `nomic-embed-text-v2-moe.Q4_K_M.gguf`; setup links to the [Nomic embedding model repository](https://huggingface.co/nomic-ai/nomic-embed-text-v2-moe-GGUF). A configured CPU embedding backend is needed as well. Failure or absence here leaves local chat available while semantic retrieval is unavailable.

Search needs internet tools enabled. The portable Windows bundle starts its included SearXNG service at `http://127.0.0.1:8888` when the app opens, stops its owned child when the app closes or internet tools are disabled, and reports startup or port conflicts in Setup. Local chat remains available when search is offline or unavailable. Interactive CLI uses the same managed service. MCP tools require a valid app-managed MCP configuration and any configured programs; their status appears separately in setup. The **SETUP** tab in **Settings** can recheck paths and service state. Setup also provides the [SearXNG documentation](https://docs.searxng.org/admin/installation.html) and [MCP server guide](https://ts.sdk.modelcontextprotocol.io/v2/get-started/first-server).

The first-run screen also lists each dependency’s configured, installed, running, and ready observations. `Unknown`, `Blocked offline`, or `Unavailable` is not a successful readiness check. If local chat is ready while an optional service is missing, local chat can still be used.

## Settings and controls

Open **Settings** from the desktop title bar. The current tabs are **GENERAL**, **HARDWARE & MODEL**, **DAEMON & SLEEP**, **SEARCH & TRUST**, **DATA & PRIVACY**, **ADVANCED**, **EXPERIMENTAL**, **DEBUG**, and **SETUP**.

- **HARDWARE & MODEL** lists detected hardware, available models, and the configured context. **DAEMON & SLEEP** controls sleep behavior and scheduled tasks. GPU readings may be unavailable on unsupported or inaccessible hardware.
- **SEARCH & TRUST** manages explicit domain preferences. Up/down/clear replaces one current preference and synchronizes Sources cards for that domain. Curated priors and legacy aggregate ratings of unknown origin remain distinct; none verifies a claim. Sources starts collapsed beside reasoning in live and reopened turns, with safe links and short evidence previews.
- Model tools use `search` with quick/deep effort, `memory` with validated actions, separate `knowledge_search`, and read-only `hardware_diagnostics`. Indexing remains an explicit app/CLI action. Interactive model mutations always require approval; a legacy confirmation-off configuration cannot disable it.
- **GENERAL** contains **Internet / Web Search Tools**. Turning this off blocks app-managed web search, online skills, and external MCP services; local inference and local storage remain separate.
- **DATA & PRIVACY** shows storage counts, saved memories, backup and restore controls, cache and trust resets, and conversation deletion. **Forget** removes the selected memory from future recall; it does not erase the source conversation. The forget confirmation asks for `FORGET`; conversation deletion asks for `DELETE`. The **Suggest memories from completed conversations** setting is in the **CONVERSATION SUGGESTIONS** section and is off by default; suggestions remain unused until accepted.
- **EXPERIMENTAL** contains context overrides and the user-editable system prompt. **DEBUG** controls diagnostic capture and export.

Context token counts in the meter are estimates from Rust’s request accounting. The displayed context limit is the configured limit; the usage estimate is not an observation of a model’s private tokenizer state.

## Data, backups, and upgrades

By default, mutable configuration and app data are stored under `%LOCALAPPDATA%\Piertanova\`. The configuration file is `config\default.toml`; the SQLite database and vector cache are beneath `data\`. The GUI’s **Open App Data Folder** button reveals the active data location. An explicitly configured absolute data directory takes precedence.

Before an upgrade, use **DATA & PRIVACY → Export Full Backup (JSON)** and keep the resulting file outside the app data folder. The export is a consistent SQLite snapshot in full-backup format **0.6.0** containing conversation sessions and branches, messages, summaries, explicit memories and their scope/revision records, trust statistics, explicit domain preferences, structured source evidence on tool messages, scheduled tasks, and task run history. The restore screen validates a selected JSON file before import and displays counts. **Restore Backup** replaces those backed-up records after you type `DELETE` exactly. Imported scheduled tasks are disabled until reviewed.

The snapshot does not contain the model files, application configuration, external source documents, indexed document/chunk records, or TurboVec vector cache. Source files are not modified by restore. Reconfigure any missing paths after an upgrade and re-index sources if retrieval is needed. Format **0.5.0** backups are accepted as a legacy input and migrated during restore; new exports use **0.6.0**. Product version **0.5.0** is independent of both backup-format numbers.

The CLI also provides `/backup`, `/restore validate <backup.json>`, and `/restore <backup.json>`. Restore requires the same exact `DELETE` confirmation. If the app reports that restore committed but runtime refresh did not finish, close and reopen the app before using memory or vector search; do not repeat the import.

## Flutter checks

Run the bridge-boundary and Flutter test script from the repository root:

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\test_flutter.ps1
```

This script checks the handwritten Dart/Rust bridge boundary, regenerates supported bindings, builds the test-only native bridge, and runs Flutter tests. It uses private test data paths. For the current implementation status and exact Rust, Flutter, and Windows build results, see [AGENTS.md](AGENTS.md) and [docs/CURRENT_STATUS_IMPLEMENTATION_PLAN.md](docs/CURRENT_STATUS_IMPLEMENTATION_PLAN.md).

## License

Licensed under Apache 2.0. See [LICENSE-APACHE](LICENSE-APACHE).
