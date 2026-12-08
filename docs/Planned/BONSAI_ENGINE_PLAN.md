# Bonsai Ternary `llama.cpp` Engine & 27B Bonsai 2.5 Plan

> **Status:** Planned (not yet implemented).  
> **Goal:** Add PrismML's ternary `llama.cpp` fork (`PrismML-Eng/llama.cpp`) as a low-maintenance third managed engine (`EngineKind::BonsaiLlama`) and add SHA-256-pinned **Ternary Bonsai 2.5 27B** presets to Pivon's curated model catalog.

---

## 1. Why This Is Low-Tax in Pivon

`PrismML-Eng/llama.cpp` speaks the exact same `llama-server` CLI, `/health`, `/props`, and OpenAI-compatible SSE contract as upstream `llama.cpp`, and publishes prebuilt binaries on GitHub Releases (macOS Apple Silicon Metal, Windows x64, Linux CPU/CUDA/Vulkan/ROCm).

That means `EngineKind::BonsaiLlama` reuses ~95% of Pivon's existing `LlamaCpp` process lifecycle, thinking-budget, reasoning-carry, and `LoopbackChild` plumbing—only specializing binary management, GGUF quant compatibility checks, and 27B KV-cache sizing.

---

## 2. Engine Architecture (`rust/crates/core/`)

### A. `EngineKind::BonsaiLlama` (`core/src/engines.rs`)
- Add `BonsaiLlama` (`#[serde(rename = "bonsai_llama")]`, display name `"Bonsai llama.cpp"`) to `EngineKind` and `EngineKind::ALL`.
- `is_managed() -> true`, `available_on_this_platform() -> true`, `health_path() -> "/health"`.
- `EngineSettings`: add optional `bonsai_server_path: Option<PathBuf>` (parallel to `server_path` / `omlx_executable`) so users can also point at a local build if desired.
- Managed binary install location: `<data_dir>/engines/bonsai-llama/` (separate from upstream `bin/llama/` so upstream and PrismML builds never overwrite each other).

### B. Ternary Quant Detection & Preflight Compatibility (`core/src/model_info.rs`, `core/src/engines.rs`)
- Upstream `llama.cpp` (`b11556+`, Pivon is on `b12387`) supports Bonsai's **`Q2_0`** (~7.67 GB) files, but **rejects `PTQ1_0` (~5.93 GB) and `PQ2_0`** as unknown tensor types.
- Extend `model_info.rs` GGUF inspection & filename quant-label parsing to recognize `PTQ1_0` and `PQ2_0` (both from GGUF file type / tensor metadata and filename fallback).
- In `engines::check_selection`:
  - If `engine == EngineKind::LlamaCpp` and the selected GGUF uses `PTQ1_0` or `PQ2_0`, return a structured compatibility issue telling the user to switch to **Bonsai llama.cpp** (rather than letting `llama-server` crash on startup).
  - `EngineKind::BonsaiLlama` accepts `PTQ1_0`, `PQ2_0`, and standard GGUFs.

### C. Process Spawn & 27B Memory/KV Sizing (`core/src/process.rs`, `core/src/tuning.rs`)
- Reuse the `LlamaCpp` spawn path in `process.rs`, resolving the `bonsai-llama` binary instead of upstream `llama-server`.
- Always pass explicit `-c <ctx>` and `-fa on` (Bonsai 2.5 27B advertises a 256k native context window; omitting `-c` would exhaust RAM/VRAM).
- Verify `tuning::automatic_budget_mb` + KV-cache estimation for 27B hybrid-attention GGUF headers:
  - `PTQ1_0` weights are ~5.93 GB, so on 16 GB Apple Silicon (~8 GB automatic budget) or 8–12 GB discrete VRAM GPUs, Pivon should pick a safe initial context (e.g. `8192`–`32768`) without OOMing.
  - Keep `pool_max_idle_per_host(0)` and per-profile `--api-key` loopback auth identical to `LlamaCpp`.

---

## 3. One-Click Engine Install & Curated Models (`rust/crates/api/`)

### A. Managed Binary Downloader (`api/src/engine_setup.rs`)
- Pin a verified `PrismML-Eng/llama.cpp` release tag + per-platform archive URLs & SHA-256 checksums (macOS arm64 Metal, Windows x64, Linux x64/arm64).
- Mirror the existing `llama.cpp` / `oMLX` one-click install flow in `engine_setup.rs` (gated by `internet_enabled`, SHA-256 verified before extraction).
- Note: check Windows GPU (CUDA/Vulkan) availability on the target PrismML release tag before pinning; clearly surface CPU vs GPU acceleration in Engine diagnostics (`native_diagnostics.rs`).

### B. Curated 27B Bonsai 2.5 Presets (`api/src/setup/catalog.rs`)
Pin exact Hugging Face commit SHA, byte size, and SHA-256 from `prism-ml/Ternary-Bonsai-2.5-27B-GGUF`:
1. **`Ternary-Bonsai-2.5-27B-PTQ1_0.gguf`** (~5.93 GB, `EngineKind::BonsaiLlama`) — primary curated 27B ternary quant; smallest footprint, fits 8–12 GB VRAM / 16 GB Macs.
2. **`Ternary-Bonsai-2.5-27B-PQ2_0.gguf`** *(if published in the repo & distinct from `PTQ1_0`)* — optional 2-bit packed variant for `EngineKind::BonsaiLlama`.
3. *(Optional / verify before adding)*:
   - **`Ternary-Bonsai-2.5-27B-Q2_0.gguf`** (~7.67 GB) — works on upstream `EngineKind::LlamaCpp` (`b12387`) for users who don't want to download a second engine binary.
   - **`prism-ml/Ternary-Bonsai-2.5-27B-mlx-2bit`** — optional `EngineKind::Omlx` preset if verified compatible with Pivon's pinned `oMLX` version.
   - Optional vision `mmproj` companion file (Pivon's existing sibling `mmproj*.gguf` detector in `core/src/attachments/` handles it automatically once present).

---

## 4. UI & Diagnostics Touchpoints (`rust/crates/app/`, `rust/crates/cli/`)

- **Settings → Model / Engine (`app/src/views/settings/model.rs`, `app/src/views/engine.rs`):** Expose **Bonsai llama.cpp** in the engine selector with one-click install/status, matching `llama.cpp` and `oMLX`.
- **Island model chip (`app/src/views/island.rs`):** Add `PTQ1_0` and `PQ2_0` to `model_variant` / `short_model_name` parsing so the chip displays cleanly (e.g. `Bonsai 2.5 27B · PTQ1_0`).
- **Setup (`app/src/views/setup.rs`):** Surface Bonsai 2.5 27B as an optional larger-tier curated preset (auto-gating recommendation on `automatic_budget_mb >= ~7.5 GiB` so 4–6 GB VRAM machines still default to `Qwen3.5-4B` / `LFM3-1.7B`).
- **CLI (`rust/crates/cli/`):** Ensure engine selection and error hints handle `EngineKind::BonsaiLlama` cleanly.

---

## 5. Verification Checklist (When Implementing)
1. Fetch and pin exact `PrismML-Eng/llama.cpp` release tag + SHA-256s and `prism-ml/Ternary-Bonsai-2.5-27B-GGUF` commit + SHA-256s.
2. Unit tests: `EngineKind::BonsaiLlama` serde round-trip, `PTQ1_0`/`PQ2_0` detection in `model_info.rs`, preflight rejection on upstream `LlamaCpp` with switch-engine guidance, `island.rs` chip label formatting, and `tuning.rs` context clamping on 27B headers.
3. Live smoke test on M1 16 GB Mac (user-approved download, stored in `~/Projects/local-model-storage`): startup, `/health`, `/props`, streaming, thinking budget, and basic tool-call reliability.
