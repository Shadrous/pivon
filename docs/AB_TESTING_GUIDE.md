# A/B testing Pivon vs Hermes Agent

Set up 2026-11-21 on the M1 16 GB test rig. Everything except this guide lives outside the repo, in
`~/Projects/local-model-storage/`. Paths assume the repo is checked out at `~/Projects/pivon`.

## 1. Model servers

Each app runs its own llama.cpp server on the same GGUF files from
`~/Projects/local-model-storage/gguf/`, and each starts and stops that server itself.

- **Pivon** uses its own managed engine (pinned `b12387`), as in normal use. Point `model_file` at the
  GGUF under test; no config switch is needed.
- **Hermes** uses its built-in runtime (`local_runtime.enabled: true`): its own pinned llama.cpp
  (`b12144`, official ggml release, SHA-checked by Hermes) in router mode, started when Hermes starts
  and stopped when it quits. Open Hermes any way you like (Dock, Spotlight, `hermes`).

- **Engine install (once):** Hermes never downloads its engine silently. Install it from Hermes's
  Local Models pane; until then Hermes reports the local server as unavailable.
- **Models:** Hermes serves every GGUF in `~/.hermes/models`. These are symlinks into
  `local-model-storage/gguf/`, so no file is copied: `Qwen3.5-4B-UD-Q4_K_XL` (default),
  `Qwen3.5-4B-Q6_K`, `Qwen3.5-9B-UD-Q4_K_XL` and `LFM3-1.7B-Q8_0`. To add one, run
  `ln -s ~/Projects/local-model-storage/gguf/<file>.gguf ~/.hermes/models/`.
- **Which llama.cpp build runs what:** a GGUF names its architecture in `general.architecture`, and
  a build's `libllama.dylib` lists the names it knows. Pivon's `b12387` runs `qwen35`, `lfm3` and
  `gemma4` (Nemotron 3.5 Bolt E4B). Hermes's `b12144` can't run `inkling2`, probably not `gemma4`,
  and `lfm3` is unchecked until its engine is installed. Inkling and Nemotron aren't staged for Hermes.
- **Engine difference:** Pivon `b12387` vs Hermes `b12144`. For small models this should matter
  little, but note it in results. For a strictly fair run, compare on a model both builds support.
- **oMLX folders:** MLX models live in `mlx/`. oMLX serves one folder, so Pivon needs an oMLX
  embedding model in the same folder as the oMLX chat model.
- **Inkling (optional, by hand):** `~/Projects/local-model-storage/hermes/serve.sh` still runs the
  Unsloth `b12588` router with the presets in `models.ini`, including Inkling sized for 64K
  (12.9 GB; needs `sudo sysctl iogpu.wired_limit_mb=13312` first). Hermes isn't wired to it.

### Hermes configuration

- **Install:** stable channel, with the desktop-control driver (cua-driver) left out. The desktop app
  reuses the CLI install in `~/.hermes/hermes-agent`.
- **Config:** `~/.hermes/config.yaml` has `model.provider: llamacpp` (no `base_url` or `api_key`: the
  managed server supplies both), `model.default: Qwen3.5-4B-UD-Q4_K_XL`, `model.context_length:
  65536`, `local_runtime: {enabled: true, models_max: 1}` (one resident model, like Pivon) and
  `approvals.mode: manual`.
- **Choosing a model:** `hermes --model LFM3-1.7B-Q8_0`, or `/model` inside a session.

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
