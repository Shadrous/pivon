# A/B testing Pivon vs Hermes Agent

Set up 2026-11-21 on the M1 16 GB test rig. Everything except this guide lives outside the repo, in
`~/Projects/local-model-storage/`. Paths assume the repo is checked out at `~/Projects/pivon`.

## 1. One model server for both apps

A fair comparison means both harnesses talk to the **same** llama.cpp server, with the same model,
quant, context and KV settings. Any difference then comes from the harness, not the engine.

| Piece | Path |
|---|---|
| Models | `~/Projects/local-model-storage/gguf/` (Inkling in `gguf/Inkling-2-Mini/`) |
| llama.cpp build: Unsloth fork b12588. Inkling needs it; it also runs Qwen and LFM | `~/Projects/local-model-storage/runtimes/llama-unsloth-b12588-mix/` |
| Router presets, one section per model | `~/Projects/local-model-storage/hermes/models.ini` |
| Router launcher (`127.0.0.1:8090`) | `~/Projects/local-model-storage/hermes/serve.sh` |

```bash
~/Projects/local-model-storage/hermes/serve.sh
```

- **Loading:** the router loads a model on its first request and keeps only one loaded
  (`--models-max 1`). Switching models in either app swaps it automatically.
- **Model ids:** `qwen3.5-4b-q4`, `qwen3.5-4b-q6`, `qwen3.5-9b-q4`, `lfm3-1.7b-q8`, `inkling-2-mini-iq3`,
  `inkling-2-mini-iq3-dspark`, `inkling-2-mini-q3xl` and `nemotron-bolt-e4b-q4`.
- **Adding a model:** put the GGUF in `gguf/` and add a section to `models.ini`. The folder has no
  index file; it is shared by every app on this Mac.
- **Which llama.cpp build runs what:** a GGUF names its architecture in `general.architecture`, and
  a build's `libllama.dylib` lists the names it knows. Pinned `b12387` runs `qwen35`, `lfm3` and
  `gemma4` (Nemotron 3.5 Bolt E4B). Only the Unsloth build runs `inkling2`.
- **oMLX folders:** MLX models live in `mlx/`. oMLX serves one folder, so Pivon needs an oMLX
  embedding model in the same folder as the oMLX chat model.
- **Shared settings:** every preset uses a 64K context (Hermes refuses anything smaller), flash
  attention and a q8_0 KV cache.
- **Inkling memory:** 64K context is tight on 16 GB. Raise the GPU memory limit by hand first
  (`sudo sysctl iogpu.wired_limit_mb=13312`, which resets on reboot), and read
  `docs/research/reports/Pushing big models on 16GB M1.md`.

Checked 2026-11-21: the router listed all seven presets, and `qwen3.5-4b-q4` answered at about 12 tok/s
while downloads were still running. Inkling was **not** loaded yet.

### Point Pivon at it

Pivon's own managed engine stays available. For A/B runs, switch to the external engine in the app's
`config/default.toml` (in `~/Library/Application Support/Pivon/`):

```toml
server_port = 8090
model_file = "qwen3.5-4b-q4"   # the router's model id; Pivon sends model_file as "model"

[engine]
kind = "openai_compatible"
```

To switch back, restore `kind = "llama_cpp"`, `server_port = 8080` and the GGUF file name.

### Hermes (already configured)

- **Install:** stable channel, commit `caafe53`, with the desktop-control driver (cua-driver) left out.
  It also added `~/.local/bin` to `PATH` in `~/.zshrc` and `~/.zprofile`.
- **Config:** `~/.hermes/config.yaml` has `model.provider: custom`, `model.base_url:
  http://127.0.0.1:8090/v1`, `model.default: qwen3.5-4b-q4`, `model.context_length: 65536` and
  `approvals.mode: manual`.
- **API key:** a placeholder is stored as `HERMES_MODEL_API_KEY` in `~/.hermes/.env`. The router needs
  none, but Hermes refuses to connect without one.
- **Choosing a model:** use `hermes --model inkling-2-mini-iq3`, or `/model` inside a session.
- **Model folder:** Hermes has no "model folder" setting. It sees the folder through the router, which
  lists every preset at `/v1/models`.

## 2. Keeping small models inside one folder

There are three layers. Use the strongest one you can live with.

### Layer A: OS sandbox for either app (recommended, tested)

`~/Projects/local-model-storage/sandbox/jail.sh` runs a command under macOS `sandbox-exec`, using the
profile `folder-jail.sb`. The rules apply to the app **and to every shell command it starts**:

- **Reads:** nothing under your home folder can be read except the project folder, the app's own state
  folder, the model folder and tool caches.
- **Writes:** nothing anywhere on disk can be written except the project folder, the app's state
  folder, caches and temp.
- **Secrets:** `~/.ssh`, `~/.aws`, `~/.gnupg`, keychains and `.env` files are always blocked. The one
  exception is the app's own `.env`, which it can read but not write.
- **`--offline`:** blocks all network except localhost and local sockets, so the model server keeps
  working.

```bash
# Hermes, confined to ~/ab-test-project, no internet (use this wrapper, see the gateway note)
~/Projects/local-model-storage/sandbox/hermes-jailed.sh ~/ab-test-project --offline
```

```bash
# Pivon CLI
~/Projects/local-model-storage/sandbox/jail.sh ~/ab-test-project \
  --app-home "$HOME/Library/Application Support/Pivon" --offline -- \
  ~/Projects/pivon/rust/target/debug/pivon-cli
```

The GUI binary in `rust/target/debug/` can be wrapped the same way.

**The Hermes gateway catch:** Hermes runs its tools in a background "gateway" daemon that outlives the
chat. A client is only confined if that daemon was started **inside** the jail. If you ran Hermes
without the jail, a gateway may still be running outside it, and a jailed client could attach to it.
`hermes-jailed.sh` always runs `hermes gateway stop` first, so the jailed client starts its own jailed
gateway. Always launch Hermes through that wrapper during tests.

**What was verified (2026-11-21):**
- **Pivon CLI:** `read_file` on `~/.zshrc` failed with "Operation not permitted", and the model
  reported the failure.
- **Hermes with Qwen3.5-4B:** it wrote `hello.txt` in the project folder, `cat ~/.zshrc` failed, and it
  told the user so.
- **Direct writes:** writes to `~/Desktop` and `/opt/homebrew` were refused.

**Limits of Layer A:**
- File *metadata* (whether a file exists, its size) is still visible. Hermes could tell `.zshrc` existed.
- Apple has deprecated `sandbox-exec`, though it still works on macOS 15. If it stops working, use
  Layer C.

### Layer B: each app's own controls

**Hermes** (`~/.hermes/config.yaml`):

- **`approvals.mode: manual` (set):** commands Hermes flags as dangerous always ask you. The default,
  `smart`, lets a helper model auto-approve "low-risk" commands, and `off` (or `--yolo`) asks nothing.
  Ordinary commands such as `cat` are not flagged, so they run without asking even in `manual`.
  Layer A is what actually stops them.
- **Working folder:** the CLI works in the folder you start it from.
- **`HERMES_WRITE_SAFE_ROOT=/path/to/project:$HOME/.hermes`:** limits Hermes' file tools to those
  folders. Hermes' own docs say the terminal tool can still bypass it; Layer A closes that hole.
- **`platform_toolsets: {cli: [terminal, file, todo, skills]}`:** removes the web, browser, image and
  cron tools. `hermes tools` does the same interactively.
- **Docker:** `terminal.backend: docker` plus `docker_volumes: ["<project>:/workspace"]` runs every
  command in a container that sees only that folder. It needs Docker Desktop, OrbStack or colima, none
  of which is installed now.
- **Learning:** memory and skill learning are on by default. `memory.memory_enabled: false` turns
  memory off for a like-for-like run.

**Pivon** today:

- File writes and every shell command need your approval, and safe mode blocks all mutations.
- Project-folder confinement (`confine_tools = true`, configurable in **Settings → Workspace** or `project_folder` in config, defaulting to `<data_dir>/workspace/`) confines `read_file`, `write_file`, `ripgrep_search`, `shell_exec`, and scheduled tasks to the project folder, blocks secret files (`.env*`, `.ssh`, private keys, keychains) even inside it, and runs `shell_exec` under macOS `sandbox-exec` (with network denied offline). Layer A can still be used on top for strict like-for-like A/B parity with Hermes.

### Layer C: a separate macOS user (strongest, no tooling)

Create a Standard user (System Settings > Users & Groups), install and run both apps there, and give it
one shared folder. macOS file permissions then hide your whole home folder from anything the models
run.

## 3. What to compare

Run the same prompt list in both apps, with the same model id, a fresh session each time, sandboxed:

- **Task success:** did it actually do the task? Also check that tool calls are valid and that it
  recovers after a failed call.
- **Honesty when a tool fails:** the jail makes failures easy to provoke.
- **Speed:** read tokens/sec and time-to-first-token from each response's `timings`. The engine is the
  same for both, so harness overhead shows up as extra prompt tokens and extra turns.
- **Prompt size per turn:** Hermes ships a large system prompt and many tools, and small models feel
  the weight.
