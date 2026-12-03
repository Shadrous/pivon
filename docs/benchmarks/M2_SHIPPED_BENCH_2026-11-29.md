# Phase 2 M2 — Shipped-Path Engine Benchmarks & Latency Wins (2026-11-29)

> **Purpose:** Measure the real shipped `pivon-api` path (one user at a time, real SQLite, real `PathPolicy` confinement, real MiniLM ONNX RAG, real approval callbacks, and real sleep/wake lifecycle) on `llama.cpp b12387` vs `oMLX 0.8.0rc1`, audit wasted tool turns, test KV-prefix/cache flags, and verify latency wins at equal or better correctness.

## Setup

- **Hardware:** MacBook Pro M1, 16 GB unified memory, macOS 15.
- **Harnesses:**
  - `rust/crates/api/examples/shipped_bench.rs` — 3 canonical jobs (`save_note`, `sourced_lookup`, `multi_file_op`) × 3 phases (`cold`, `warm` follow-up in same session, `wake` after `trigger_sleep()`).
  - `rust/crates/api/examples/chore_bench.rs` — 10-chore real-profile suite (`rust/evals/chores/chores.toml`), now instrumented with exact inference-boundary `StreamEvent::ModelRequest` telemetry (`model_requests`, `prompt_tokens`, `cached_tokens`, `completion_tokens`).
- **Engines & Models:**
  - `llama.cpp b12387` + `LFM3-1.7B-Q8_0.gguf`
  - `llama.cpp b12387` + `Qwen3.5-4B-UD-Q4_K_XL.gguf`
  - `oMLX 0.8.0rc1` + `LFM3-1.7B-MLX-8bit`

---

## 1. Baseline Shipped-Path Results (`runs=3` per engine/model)

Every engine/model achieved **27/27 (100%)** verified completions across all 3 jobs and lifecycle phases.

### `llama.cpp b12387` — `Qwen3.5-4B-UD-Q4_K_XL` (Baseline)

| Job | Phase | Verified | TTFT p50 (ms) | TTFT p95 (ms) | Comp p50 (ms) | Comp p95 (ms) | Reqs | Calls | Cached / Prompt | Peak RSS |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `save_note` | cold | 3/3 | 38,586 | 62,722 | 40,501 | 64,831 | 2.0 | 1.0 | 15,927 / 27,432 (58%) | 3,857 MB |
| `save_note` | warm | 3/3 | 42,955 | 48,173 | 44,422 | 49,500 | 3.0 | 2.0 | 20,233 / 30,764 (66%)* | 4,368 MB |
| `save_note` | wake | 3/3 | 36,529 | 37,648 | 38,661 | 39,933 | 2.0 | 1.0 | 11,463 / 22,698 (51%) | 3,757 MB |
| `sourced_lookup` | cold | 3/3 | 46,856 | 47,982 | 61,578 | 62,626 | 3.0 | 2.0 | 19,674 / 31,819 (62%) | 3,857 MB |
| `sourced_lookup` | warm | 3/3 | 24,536 | 26,494 | 31,733 | 33,264 | 1.0 | 0.0 | **0 / 10,528 (0%)** | 4,184 MB |
| `sourced_lookup` | wake | 3/3 | 42,199 | 42,623 | 46,188 | 56,603 | 2.0 | 2.0 | 15,439 / 27,533 (56%) | 3,857 MB |
| `multi_file_op` | cold | 3/3 | 44,840 | 57,707 | 48,877 | 61,463 | 2.0 | 1.0 | 9,632 / 19,570 (49%) | 3,784 MB |
| `multi_file_op` | warm | 3/3 | 15,911 | 18,409 | 17,668 | 23,239 | 2.0 | 1.0 | 16,897 / 20,390 (83%) | 3,808 MB |
| `multi_file_op` | wake | 3/3 | 52,201 | 53,337 | 56,530 | 57,305 | 2.0 | 1.0 | 9,750 / 19,686 (50%) | 3,787 MB |

*\*`save_note warm` turn 1 had **0% cache hit** because `route_tools` dropped the `reminders` group between turn 1 and turn 2; only turn 2+ inside the same request hit the cache.*

### `llama.cpp b12387` — `LFM3-1.7B-Q8_0` (Baseline)

| Job | Phase | Verified | TTFT p50 (ms) | TTFT p95 (ms) | Comp p50 (ms) | Comp p95 (ms) | Reqs | Calls | Cached / Prompt | Peak RSS |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `save_note` | cold | 3/3 | 31,288 | 31,560 | 32,491 | 32,652 | 2.0 | 1.0 | 9,766 / 21,527 (45%) | 2,058 MB |
| `save_note` | warm | 3/3 | 20,260 | 20,670 | 21,822 | 22,543 | 2.0 | 1.0 | 7,989 / 17,914 (45%) | 2,097 MB |
| `save_note` | wake | 3/3 | 32,300 | 32,600 | 33,866 | 34,181 | 2.0 | 1.0 | 10,056 / 21,891 (46%) | 2,055 MB |
| `sourced_lookup` | cold | 3/3 | 52,654 | 60,706 | 58,129 | 64,221 | 3.0 | 4.0 | 28,390 / 43,377 (65%) | 2,074 MB |
| `sourced_lookup` | warm | 3/3 | 32,965 | 85,490 | 35,069 | 88,524 | 2.0 | 1.0 | 8,434 / 19,691 (43%) | 2,126 MB |
| `sourced_lookup` | wake | 3/3 | 31,943 | 40,165 | 35,095 | 42,660 | 3.0 | 4.0 | 20,128 / 33,591 (60%) | 2,062 MB |
| `multi_file_op` | cold | 3/3 | 87,339 | 92,480 | 90,429 | 96,926 | 2.0 | 1.0 | 7,797 / 21,358 (37%) | 2,074 MB |
| `multi_file_op` | warm | 3/3 | 30,454 | 40,406 | 32,673 | 42,868 | 2.0 | 1.0 | 7,319 / 20,219 (36%) | 2,114 MB |
| `multi_file_op` | wake | 3/3 | 70,726 | 147,621 | 73,039 | 154,305 | 2.0 | 1.0 | 7,797 / 20,767 (38%) | 2,075 MB |

### `oMLX 0.8.0rc1` — `LFM3-1.7B-MLX-8bit` (Baseline, Paged SSD Cache ON)

| Job | Phase | Verified | TTFT p50 (ms) | TTFT p95 (ms) | Comp p50 (ms) | Comp p95 (ms) | Reqs | Calls | Cached / Prompt | Peak RSS |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `save_note` | cold | 3/3 | 23,533 | 30,083 | 24,551 | 31,259 | 2.0 | 1.0 | 16,896 / 21,303 (79%) | 2,501 MB |
| `save_note` | warm | 3/3 | 14,121 | 16,828 | 15,438 | 18,101 | 2.0 | 1.0 | 12,874 / 17,335 (74%) | 2,503 MB |
| `save_note` | wake | 3/3 | 22,866 | 24,219 | 23,961 | 25,328 | 2.0 | 1.0 | 19,968 / 21,412 (**93%**) | 2,514 MB |
| `sourced_lookup` | cold | 3/3 | 21,931 | 30,680 | 43,413 | 60,782 | 2.0 | 2.0 | 27,854 / 31,235 (89%) | 2,507 MB |
| `sourced_lookup` | warm | 3/3 | 11,529 | 46,439 | 15,873 | 48,286 | 1.0 | 0.0 | 11,384 / 16,905 (67%) | 2,504 MB |
| `sourced_lookup` | wake | 3/3 | 19,348 | 35,036 | 38,203 | 49,497 | 2.0 | 2.0 | 19,985 / 22,293 (**90%**) | 2,514 MB |
| `multi_file_op` | cold | 3/3 | 48,355 | 60,210 | 51,273 | 63,077 | 2.0 | 1.0 | 16,412 / 19,310 (85%) | 2,508 MB |
| `multi_file_op` | warm | 3/3 | 14,295 | 17,160 | 15,434 | 18,295 | 2.0 | 1.0 | 14,364 / 18,774 (77%) | 2,512 MB |
| `multi_file_op` | wake | 3/3 | 76,616 | 81,611 | 79,284 | 85,590 | 2.0 | 1.0 | 18,190 / 20,483 (89%) | 2,520 MB |

*oMLX paged SSD prefix cache disk usage after 27 turns: **551.4 MB** (cap 8 GB).*

---

## 2. Trace Audit & Verified Optimizations Applied (M2.2 & M2.3)

1. **Tool-list churn invalidated 100% of warm KV prefixes (`core/src/routing.rs`):**
   - In baseline `llama.cpp` runs, dropping previously matched tool groups between user turn 1 and turn 2 changed the tool definitions injected at token 0 of the system prompt, causing **0% KV cache reuse** on `save_note warm` and `sourced_lookup warm`.
   - **Fix:** Union cue/path/semantic tool groups monotonically across user turns in the active session.
2. **LFM3's +103 extra tool calls (`cases44` & M1a audit):**
   - `read_skills` was in `CORE_TOOLS` and called **26× by LFM3 vs 0× by Qwen3.5-4B** on local-notes questions (and blew out `sourced_lookup warm#0` to 88.5s). **Fix:** Moved `read_skills` into the `skills` group.
   - `memory` was called **9× by LFM3 during M1a file chores** as a temporary scratchpad. **Fix:** Clarified `MEMORY_TOOL_DESCRIPTION` (`tools/src/memory.rs`) against scratchpad use.
3. **Outbound-search prompt-injection defense (M1b #6 privacy gate, `core/src/engine/turn_loop.rs`):**
   - Blocks model-initiated `search` calls after local file/knowledge reads when the user's prompt did not ask for web search (`Decision { code: "blocked_unrequested_outbound_search" }`).

### Before vs. After Warm Follow-Up Latency (`llama.cpp b12387`)

| Model | Job (Warm) | Baseline Comp p50 | Post-Opt Comp p50 | Speedup | Baseline Cache Hit | Post-Opt Cache Hit | Verified |
|---|---|---:|---:|---:|---:|---:|---:|
| **`Qwen3.5-4B`** | `save_note` | 44.4 s | **15.6 s** (14.3–17.0 s) | **2.8× (-65%)** | 66% (0% turn 1) | **94%** | 100% |
| **`Qwen3.5-4B`** | `sourced_lookup` | 31.7 s | **14.6 s** (13.9–15.2 s) | **2.2× (-54%)** | **0%** | **79%** | 100% |
| **`LFM3-1.7B`** | `save_note` | 21.8 s | **14.6 s** (12.1–17.2 s) | **1.5× (-33%)** | 45% (0% turn 1) | **84%** | 100% |
| **`LFM3-1.7B`** | `sourced_lookup` | 35.1 s | **25.4 s** (12.3–38.5 s) | **1.4× (-28%)** | 43% | **57%** (79% #1) | 100% |
| **`LFM3-1.7B`** | `multi_file_op` | 32.7 s | **23.6 s** (19.5–27.7 s) | **1.4× (-28%)** | 36% | 36% | 100% |

---

## 3. Engine-Specific Measurements (M2.3)

### `llama.cpp`: `q8_0` vs `q8_q4` KV Cache on 10-Chore Suite (`Qwen3.5-4B-UD-Q4_K_XL`)

| Run | Passed | Model Requests | Tool Calls | Total Wall Time | Notes |
|---|---:|---:|---:|---:|---|
| M1a Baseline (`q8_0`) | 8/10 (80%) | 43 | 34 | 863.6 s | Pre-M1b & pre-M2 |
| **M2 Post-Opt (`q8_0`)** | **10/10 (100%)** | **38** | **31** | **682.7 s** | **-21% wall time, 10/10 pass; keep `q8_0` default** |
| **M2 Post-Opt (`q8_q4`)** | **10/10 (100%)** | **33** | **22** | **856.9 s** | **Lossless 10/10 quality, +25% slower on M1 Metal; best reserved for tight 4–6 GB VRAM** |

### `oMLX`: Paged SSD Cache & Speculative Decoding (`LFM3-1.7B-MLX-8bit`)

| Setting | `save_note` Cold | `save_note` Warm | `save_note` Wake | Cache Hit (Wake) | SSD Usage | Verdict |
|---|---:|---:|---:|---:|---:|---|
| **Paged SSD Cache ON (`Off` spec, default)** | **24.6 s** | **15.4 s** | **24.0 s** | **93%** | 551 MB | **Keep ON (40–50% faster across all phases)** |
| Paged SSD Cache OFF (`--no-cache`) | 41.2 s | 26.0 s | 40.5 s | 0% | 0 MB | Regression (+68% slower) |
| `omlx_speculative_mode = Mtp` | 27.0 s | 17.8 s | 21.3 s | 98% | 123 MB | No-op on LFM3-1.7B (no MTP head); keep `Off` default |
| `omlx_speculative_mode = Dflash` | 28.7 s | 16.9 s | 22.0 s | 94% | 117 MB | No-op on LFM3-1.7B (no DFlash draft); keep `Off` default |

## Raw JSON Artifacts
- `2026-11-29-m2-baseline-shipped-llama_cpp-LFM3-1.7B-Q8_0.json`
- `2026-11-29-m2-baseline-shipped-llama_cpp-Qwen3.5-4B-UD-Q4_K_XL.json`
- `2026-11-29-m2-baseline-shipped-omlx-LFM3-1.7B-MLX-8bit.json`
- `2026-11-29-m2-postopt-shipped-llama_cpp-LFM3-1.7B-Q8_0.json`
- `2026-11-29-m2-postopt-shipped-llama_cpp-Qwen3.5-4B-UD-Q4_K_XL.json`
- `2026-11-29-m2-omlx-ssd-off-LFM3-1.7B-MLX-8bit.json`
- `2026-11-29-m2-omlx-spec-mtp-LFM3-1.7B-MLX-8bit.json`
- `2026-11-29-m2-omlx-spec-dflash-LFM3-1.7B-MLX-8bit.json`
- `2026-11-29-m2-chores10-kv-q8_0-Qwen3.5-4B.json`
- `2026-11-29-m2-chores10-kv-q8_q4-Qwen3.5-4B.json`
