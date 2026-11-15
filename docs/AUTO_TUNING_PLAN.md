# Automatic model tuning: feasibility and plan

Status: **phases A–D landed 2026-11-14, plus the conversation-memory choice from phase F.** Phases E, G and the rest of F are open. This document answers one question: can Piertanova look at any model the user picks and run it as fast as the computer allows, without the user understanding the model file? It also records how that was built and what is left.

## Short answer

Yes. Model files describe themselves, so we never have to guess from a filename.

- **GGUF** files start with a metadata header. It holds the architecture, layer count, attention and KV head counts, head sizes, sliding-window layout, shared-KV layers, expert counts (for mixture-of-experts models) and trained context length. A table of every tensor follows, and the gaps between tensor offsets give each tensor's size. Reading this takes the first megabytes of the file, never the weights.
- **MLX folders** carry the same facts in `config.json`.

Those facts, combined with the computer's facts (graphics memory, system memory, CPU cores, unified memory on Macs), are enough to compute launch settings and explain each one in a sentence.

## What landed

| Phase | Where | What it does |
|---|---|---|
| A. Model inspector | `core/src/model_info.rs` | Bounded GGUF header and tensor-table reader (64 MiB header cap, count and string limits) plus an MLX `config.json` reader. Produces per-layer KV layout (sliding window, shared-KV layers, per-layer KV heads), weight bytes split into layer, expert, output and host-only input embeddings, quantization, trained context, and an MTP companion found beside the file. |
| B. Hardware facts | `core/src/hardware.rs` `machine_facts` | NVML free/total VRAM, adding back what our own engine holds; on Apple Silicon, 70% of RAM as the GPU share; RAM total and available, and physical cores via `sysinfo`. Readings that are missing stay `None`. |
| C. Runtime capabilities | `core/src/engine_caps.rs` | Parses `llama-server --help` and `--version` once per binary (cached by path, size and mtime) into flags, KV types and speculative types. |
| D. Planner | `core/src/tuning.rs` | Pure `plan(model, machine, caps, prefs) -> LaunchPlan` with arguments, estimates, a fit class and reasons. Drives the llama.cpp launch (`process.rs`), admission, the Settings context limits and the VRAM estimate. The filename-keyed `ModelVramProfile` is deleted. |
| F (part) | Setup step 3 and Settings | A "Your computer" summary, then how the model will run (fits / fits with tricks / too big, with the reasons). The conversation-memory choice (full, 8-bit, 4-bit) appears in both places, and Settings has a prediction-head switch. |

Strategy order: full GPU → mixture-of-experts expert weights in system RAM (smallest `--n-cpu-moe` that fits) → partial offload → processor only → too big (with the advice to pick a smaller variant).
- For partial offload on a build with `--fit`, llama.cpp's own fitter picks the exact layer split, with `--fit-target` set so our budget holds.
- Otherwise the plan passes explicit `-ngl` and `-fit off`.
- A flag the binary does not list is never passed. If the binary cannot be read at all, the plan uses only `-ngl`, `-c` and `--no-warmup`.

**Accuracy check.** The check used llama.cpp b12387 on the M1, with LFM3 1.7B Q8_0 at 16k context:

| | Predicted | llama.cpp's own breakdown |
|---|---|---|
| Device weights | 1752 MiB | 1752 MiB |
| KV cache, f16 | 207 MiB | 209 MiB |
| Host input embeddings | 265 MiB | 265 MiB |
| Compute buffer | 94 MiB | 84 MiB |

q8_0 KV cut the context memory to 113 MiB, the expected ratio.

For the default Gemma 4 E2B Q4, the header puts device weights at about 1.2 GB and KV at 126 MiB for 16k tokens at f16. The old calibration had counted the full 2.6 GB file plus 512 MiB of KV, so the planner now admits models the old profile refused, while staying inside the same 3.5 GB budget.

## Hybrid models and the Mac budget (2026-11-15)

- **Hybrid layers.** Qwen3.5 mixes linear-attention layers (`ssm_*` tensors, a fixed-size state) with a full-attention layer every fourth block. The inspector now counts KV only for attention layers and adds the recurrent state (state size × inner size plus convolution history, f32). For Qwen3.5-4B at 16k tokens that is 512 MiB of f16 KV instead of 2 GiB, so the model needs about 3.7 GB at 16k tokens with 8-bit KV and runs fully on a 6 GB card under the automatic budget.
- **Budget from the hardware.** There is no fixed budget any more: the earlier 3.5 GB was an example figure that had become a setting. `model_memory_budget_mb` is unset by default, and `tuning::automatic_budget_mb` works it out from the machine. Shared memory (Apple Silicon) gets half of system memory (8 GB on a 16 GB Mac, so a 9B model at 4-bit fits whole). A graphics card gets its total memory minus max(1 GiB, 15%) for the display and other programs: 5 GB on a 6 GB card, 6.75 GB on 8 GB, 20.25 GB on 24 GB. The planner still never goes past the free memory it measures at launch, so games already running are respected. Old configs' `active_vram_budget_mb` is ignored. Settings > Model and engine has a "Model memory budget" stepper with an Automatic reset.

## Your decisions (2026-11-14)

1. **llama.cpp upgraded** to b12387, the v1.0 line released 2026-11-13. On Windows, `scripts/update_llama.ps1` downloads the pinned CUDA 13.5 archives, checks their SHA-256 and build number, and keeps `bin/llama.previous` for rollback. Every file the release allowlists need is still present under the same name. The macOS dev build is in `bin/llama-macos-arm64-b12387/`. Updates stay manual for now; see the ideas below.
2. **Quantized KV is on by default** (8-bit). Setup and Settings let the user pick 4-bit or turn it off.
3. **System-RAM models are offered** like any other. The planner already keeps a 1.5 GB RAM reserve, and the harness sleeps when a game takes the GPU.
4. **Automatic step-down after a crash:** undecided until more is known about the GPU incident. Nothing retries automatically today.

## Keeping the engine current: ideas

The risk with "always latest" is that llama.cpp renames or removes things we rely on. v1.0 removed `--defrag-thold` and the old `--draft-*` spellings. In order of effort:

1. **Pin + one-command update (done).** One tag and its digests live in `update_llama.ps1`. Moving forward means editing three lines, running the script, then the smoke checks below. Rollback is renaming one folder.
2. **Capability-gated arguments (done).** Because the planner reads each binary's `--help`, a newer build that drops a flag degrades to the next-best plan instead of failing to start. A build that adds a flag we know (for example FP8 KV `f8_e4m3`) can be adopted by adding one branch to the planner.
3. **Release watcher.** A small `xtask llama-check` (or a scheduled CI job) lists new `b*` releases with `gh release list`, downloads the Windows and macOS archives into a scratch folder, and runs three checks: `--help` capability diff against the pinned build, a smoke launch of the default model through `engine_bench`, and `eval_harness --repeat 3`. It writes a report with a proposed new pin. A person still approves the bump.
4. **Two channels.** Ship the pinned build as "stable", and let advanced users opt into "latest" in Settings. On start, the latest channel runs the capability probe and a 5-second health launch. If either fails, it falls back to stable for that session and says so. This needs per-channel folders (`bin/llama/`, `bin/llama-latest/`) and the watcher above to fill the second one.
5. **Contract tests on the server API.** The app depends on `/health`, `/v1/chat/completions` streaming, `reasoning_content`, `chat_template_kwargs` and tool calls. A recorded-request suite run against a candidate binary catches protocol changes that `--help` cannot show.

## Still open

- **E. Verify and learn.** After launch, read llama-server's memory breakdown (`-lv 4` prints it before loading) and time a warm-up. Store per-model calibration that later plans prefer over estimates. Out-of-memory step-down waits on decision 4.
- **F. Remaining UI.**
  - Fit labels on catalog entries before download (needs the header of the remote file; the range read used for this document works).
  - An advanced override panel.
  - Larger catalog entries, such as a Qwen3-30B-A3B low-bit build and Gemma MTP companions, once measured.
- **G. Measure.**
  - MTP speculative decoding is wired but off by default. Its gain on Gemma 4, and whether Gemma's companion file works with `--spec-type draft-mtp -md`, are unmeasured.
  - CUDA buffer sizes on the RTX 3060 need a Windows run.
- **Security follow-up: done 2026-11-15.** llama-server allows every CORS origin, so without a key a web page could call the loopback server. Every engine Piertanova starts now gets `--api-key` (when the binary lists the flag): the chat llama-server, the CPU embedding llama-server and oMLX. The key is created once in `engine-api-key` next to the user configuration (0600 on Unix, created by hard-linking a private temporary file so two processes cannot race), so a server adopted from an earlier app process still accepts requests. Chat, summary, memory-candidate, `/tokenize`, health and setup-probe requests send it as a bearer token, only to loopback; launch logs show `--api-key <redacted>`. Checked live on the M1 with b12387: a request with no key or a wrong key gets HTTP 401, the app's own request streams normally. The CORS preflight still answers any origin, but a page cannot read the key.
