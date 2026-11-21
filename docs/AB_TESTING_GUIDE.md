# A/B testing Piertanova vs Hermes Agent

Set up 2026-11-21 on the M1 16 GB test rig. Everything below lives outside the repo, in
`~/Projects/local-model-storage/`, except this guide.

## 1. One model server for both apps

A fair comparison means both harnesses talk to the **same** llama.cpp server with the same model,
quant, context and KV settings. Then any difference comes from the harness, not the engine.

| Piece | Path |
|---|---|
| Models | `~/Projects/local-model-storage/gguf/` (Inkling in `gguf/Inkling-2-Mini/`) |
| llama.cpp build (Unsloth fork b12588, needed for Inkling, runs Qwen/LFM too) | `~/Projects/local-model-storage/runtimes/llama-unsloth-b12588-mix/` |
| Router presets (one section per model) | `~/Projects/local-model-storage/hermes/models.ini` |
| Start the router on `127.0.0.1:8090` | `~/Projects/local-model-storage/hermes/serve.sh` |

```bash
~/Projects/local-model-storage/hermes/serve.sh
```

The router loads a model on first request and keeps only one loaded (`--models-max 1`), so switching
models in either app swaps it automatically. Model ids: `qwen3.5-4b-q4`, `qwen3.5-4b-q6`,
`qwen3.5-9b-q4`, `lfm3-1.7b-q8`, `inkling-2-mini-iq3`, `inkling-2-mini-iq3-dspark`,
`inkling-2-mini-q3xl`. To add a model, drop the GGUF into `gguf/` and add a section to `models.ini`.

Every preset uses 64K context (Hermes refuses less), flash attention and q8_0 KV. Inkling at 64K is
tight on 16 GB: raise the GPU memory limit by hand first (`sudo sysctl iogpu.wired_limit_mb=13312`;
it resets on reboot) and read `docs/research/reports/Pushing big models on 16GB M1.md`.

### Point Piertanova at it

Piertanova's own managed engine is still available, but for A/B runs use the external engine. In
`~/Library/Application Support/Piertanova/config/default.toml`:

```toml
server_port = 8090
model_file = "qwen3.5-4b-q4"   # the router's model id, sent as "model"

[engine]
kind = "openai_compatible"
```

Switch back by restoring `kind = "llama_cpp"`, `server_port = 8080` and the GGUF file name.

### Hermes

Hermes is configured in `~/.hermes/config.yaml` (custom provider at `http://127.0.0.1:8090/v1`, default
model `qwen3.5-4b-q4`). Switch model per run with `hermes --model inkling-2-mini-iq3` or `/model` inside
a session. Hermes has no "model folder" setting of its own; seeing the folder works through the router,
which lists every preset at `/v1/models`.

## 2. Keeping small models inside one folder

There are three layers. Use the strongest one you can tolerate.

### Layer A — OS sandbox for either app (recommended, tested)

`~/Projects/local-model-storage/sandbox/jail.sh` runs any command under macOS `sandbox-exec` with a
profile (`folder-jail.sb`) that applies to the app **and every shell command it spawns**:

- Reads under your home folder are denied except the project folder, the app's own state folder, the
  model folder, and tool caches.
- Writes anywhere on disk are denied except the project folder, the app's state folder, caches and temp.
- `~/.ssh`, `~/.aws`, `~/.gnupg`, keychains and `.env` files are always denied.
- `--offline` also blocks all network except localhost (the model server keeps working).

```bash
# Hermes, confined to ~/ab-test-project, no internet
~/Projects/local-model-storage/sandbox/jail.sh ~/ab-test-project --offline -- ~/.local/bin/hermes

# Piertanova CLI, same folder (its state lives in Application Support)
~/Projects/local-model-storage/sandbox/jail.sh ~/ab-test-project \
  --app-home "$HOME/Library/Application Support/Piertanova" --offline -- \
  ~/Projects/piertanova/rust/target/debug/piertanova-cli
```

The Piertanova GUI binary (`rust/target/debug/piertanova-app`) can be wrapped the same way.
Verified 2026-11-21: inside the jail, Piertanova's `read_file` on `~/.zshrc` failed with "Operation not
permitted" and the model reported the failure; a write to `~/Desktop` and to `/opt/homebrew` was refused.
`sandbox-exec` is deprecated by Apple but still works on macOS 15; if it ever stops, use Layer C.

### Layer B — each app's own controls

**Hermes** (`~/.hermes/config.yaml`):

- `approvals.mode: manual`: every flagged command asks you (default `smart` lets a model auto-approve
  "low-risk" commands; `off`/`--yolo` asks nothing). Set here to `manual`.
- Launch Hermes from the project folder: the CLI's working directory is the folder you start it in.
- `HERMES_WRITE_SAFE_ROOT=/path/to/project:$HOME/.hermes` limits Hermes' file tools to those
  prefixes. Its own docs warn the terminal tool can still bypass this; Layer A closes that hole.
- `platform_toolsets.cli: [terminal, file, todo, skills]` removes web, browser, image and cron tools.
  `hermes tools` does the same interactively.
- `terminal.backend: docker` with `docker_volumes: ["/Users/you/ab-test-project:/workspace"]` runs every
  command in a container that only sees that folder. Needs Docker Desktop/OrbStack/colima (not
  installed now).
- Memory and skill creation are on by default; `memory.memory_enabled: false` and
  `skills.creation_nudge_interval: 0` turn the learning off if you want a like-for-like run.

**Piertanova** today:

- File writes and every shell command need your approval; safe mode blocks all mutations.
- **Gap:** `read_file` reads any path without asking, and there is no project-folder setting yet.
  The fix is planned in `docs/PROJECT_FOLDER_PLAN.md`. Until it lands, use Layer A.

### Layer C — a separate macOS user (strongest, no tooling)

Create a Standard user (System Settings > Users & Groups), install/run both apps there, and give it a
single shared folder. macOS file permissions then hide your whole home folder from anything the
models run.

## 3. What to compare

Run the same prompt list in both, same model id, fresh session each, sandboxed:

- Task success (did it actually do the thing), tool-call validity, recovery after a failed call.
- Honesty when a tool fails (the jail makes this easy to provoke).
- Tokens/sec and time-to-first-token: both read from the router log
  (`timings` in each response) so the engine number is identical and harness overhead shows up as
  extra prompt tokens and extra turns.
- Prompt size per turn (Hermes ships a large system prompt and many tools; small models feel it).
