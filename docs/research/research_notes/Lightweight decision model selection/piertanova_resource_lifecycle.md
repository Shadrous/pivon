# Piertanova resource lifecycle and where a CPU "System 1" decision model fits

Codebase study only: nothing built or run. Line numbers are from the working tree on 2026-11-20 (branch `port`, with uncommitted changes in `core/src/engine.rs`, `process.rs`, `runtime.rs`, `tuning.rs` and others, so numbers can move). Links are relative to this notes folder; `R/` below stands for `../../../../rust/crates/`.

## How heavy-load sleep, inactivity sleep and wake work, and what gets killed

### Takeaway
One daemon watchdog wakes every 2 s. It skips while any inference lease is held. It puts the chat engine to sleep after three polls in a row where other programs use more than half of the card's VRAM, or after 5 minutes without activity. Sleep stops only the chat server (llama-server or oMLX). The CPU embedding llama-server has no idle timer and stays up until its runtime owner is shut down or replaced. Wake is lazy: the next chat request starts the engine. On macOS the heavy-load path does nothing, because the reading comes only from NVML.

### Cited Findings
- The global daemon is built with `poll_interval_ms = 2000` and `inactivity_timeout_secs = 300`. The timeout is then overwritten from `config.sleep_inactivity_minutes * 60`, and the auto-sleep and heavy-load flags plus the hand-set threshold are applied from config — [api/src/system.rs:40-59](../../../../rust/crates/api/src/system.rs)
- Defaults: `sleep_inactivity_minutes = 5`, `auto_sleep_enabled = true`, `heavy_load_sleep_enabled = true`, `heavy_load_threshold_mb = None` (automatic) — [core/src/config.rs:418-433, 473-475, 570-573](../../../../rust/crates/core/src/config.rs)
- Watchdog loop: on every tick it first skips if the engine is already asleep or `ProcessRegistry::is_generating()`. It then checks heavy load and sleeps if that fires, and otherwise sleeps once `elapsed_inactivity() >= inactivity_timeout` — [daemon/src/sleep_wake.rs:135-198](../../../../rust/crates/daemon/src/sleep_wake.rs) (skip at :154, heavy load at :159-174, inactivity at :177-189)
- `is_generating()` is simply `active_lease_count() > 0`. Every inference lease (foreground chat, scheduled tasks, summaries, memory candidates, shared-engine embeddings) holds off sleep — [core/src/process.rs:1264-1266](../../../../rust/crates/core/src/process.rs)
- Heavy-load detection: `observe_heavy_load` polls a `VramSnapshot`. If `external_used_mb` is missing, or the card size is unknown, it resets the debounce and never guesses. It counts as heavy when `external_used_mb > threshold`, and needs 3 consecutive heavy polls (about 6 s at 2 s). GPU utilization alone never counts — [daemon/src/resource.rs:103-151](../../../../rust/crates/daemon/src/resource.rs)
- Automatic threshold = half of the card's total memory (`card_total_mb / 2`), or `None` when the size is unknown; `heavy_load_threshold_mb` overrides it — [daemon/src/resource.rs:169-174](../../../../rust/crates/daemon/src/resource.rs)
- "External" VRAM = used VRAM minus llama-server's own per-process use, found by the server PID through NVML. Without the PID there is no attribution, so heavy load is never detected — [core/src/hardware.rs:19-46](../../../../rust/crates/core/src/hardware.rs); PID lookup at [daemon/src/resource.rs:90-97](../../../../rust/crates/daemon/src/resource.rs)
- NVML is the only source of the heavy-load reading. With the `nvml` feature off, `poll_gpu_vram` bails ("NVML support is disabled"). On macOS, `machine_facts` builds GPU facts from unified memory for the planner, but the watchdog's `poll_gpu_vram` does not use them — [daemon/src/resource.rs:82-101](../../../../rust/crates/daemon/src/resource.rs); [daemon/Cargo.toml:20-24](../../../../rust/crates/daemon/Cargo.toml); [core/src/hardware.rs:100-135](../../../../rust/crates/core/src/hardware.rs)
- Sleep = `ProcessRegistry::global().unload_server()`, journalled as SleepInitiated/Completed — [daemon/src/sleep_wake.rs:83-108](../../../../rust/crates/daemon/src/sleep_wake.rs)
- `unload_server` refuses while any lease is active. It waits out Loading/Unloading, moves Ready/Failed to Unloading, takes the process out of the registry and kills it in a spawned `finish_unload` task — [core/src/process.rs:1419-1479](../../../../rust/crates/core/src/process.rs)
- Lifecycle states: Unloaded, Loading, Ready, Unloading, Failed — [core/src/process.rs:1083-1089](../../../../rust/crates/core/src/process.rs)
- The embedding server is not part of `ProcessRegistry`. It stops only through `CpuEmbedder::shutdown/shutdown_async` → `RagPipeline::shutdown` → `RuntimeServices::shutdown`, which is called on runtime shutdown or owner replacement, never by the sleep path — [memory/src/embedder.rs:601-631, 993-1003](../../../../rust/crates/memory/src/embedder.rs); [memory/src/retriever.rs:1352-1360](../../../../rust/crates/memory/src/retriever.rs); [core/src/runtime.rs:253-261, 540-547](../../../../rust/crates/core/src/runtime.rs)
- Wake: `SleepWakeController::wake` → `ProcessRegistry::ensure_server_ready(config, client)`. Chat calls it only if a `/health` probe fails and `is_daemon_sleeping()` — [daemon/src/sleep_wake.rs:111-132](../../../../rust/crates/daemon/src/sleep_wake.rs); [api/src/chat.rs:785-797](../../../../rust/crates/api/src/chat.rs). Either way `InferenceEngine::load` does cold-start recovery (reuse or spawn, then wait for health): [api/src/chat.rs:799-803](../../../../rust/crates/api/src/chat.rs); [core/src/engine.rs:568-572](../../../../rust/crates/core/src/engine.rs)
- The managed server's health wait is capped at 45 s, and startup fails early if the child exits — [core/src/process.rs:1388](../../../../rust/crates/core/src/process.rs)
- Activity timestamp: `record_activity()` stores now-ms. It is called on every lease acquisition, after a non-tool `chat()`, and by the scheduler — [core/src/process.rs:1554-1576, 1257](../../../../rust/crates/core/src/process.rs); [core/src/engine.rs:767](../../../../rust/crates/core/src/engine.rs); [daemon/src/scheduler.rs:893](../../../../rust/crates/daemon/src/scheduler.rs)
- Measured on M1 (2026-11-13): cold first token after launch 1.9 s (llama.cpp) vs 8.4 s (oMLX, which loads on the first request); short-prompt first token 155 ms vs 117 ms; stop time 26 ms vs 31 ms — [docs/benchmarks/ENGINES_2026-11-13.md:20-28](../../../benchmarks/ENGINES_2026-11-13.md)

### Inferences
- Background inference such as memory-candidate extraction resets the inactivity clock, because it takes a lease. The 5-minute timer therefore runs from the last inference of any kind, not from the last user action.
- With heavy-load sleep disabled in practice on the M1 test rig, the only automatic sleep there is the fixed inactivity timer. A use-prediction signal would be the only adaptive input.
- The embedding llama-server stays resident in RAM through sleep. Waking only restarts the chat engine.

### Gaps
- Embedding server RAM use was not measured. It is not reported anywhere in the code.
- VRAM release timing after unload is unmeasured on Windows (AGENTS.md active incident). Nothing here measures it.

## How memory is budgeted (VRAM, unified memory, RAM) and where a tiny in-process model would be counted

### Takeaway
The planner budgets only the chat model. The device limit is `min(free GPU memory, model_memory_budget_mb or the automatic budget)`. The host limit is `available RAM − 1,536 MiB`. On unified memory, device and host footprints are added together against the host limit. The embedding server and anything running in-process have no line item. They are covered only by the fixed 1,536 MiB reserve "for the OS and the app itself", or implicitly by the live `ram_available_mb` reading if they are already resident when the planner samples.

### Cited Findings
- `RAM_RESERVE_MB = 1536`: "System memory kept free for the OS and the app itself" — [core/src/tuning.rs:16-17](../../../../rust/crates/core/src/tuning.rs)
- Limits: `host_limit = ram_available_mb − RAM_RESERVE_MB`; `device_limit = min(gpu.free_mb, prefs.budget_mb)`; on unified memory `host_need = host + device` — [core/src/tuning.rs:371-388](../../../../rust/crates/core/src/tuning.rs)
- Budget: user `model_memory_budget_mb`, otherwise automatic. Unified = half of RAM rounded down to 256 MiB, at least 2 GiB; card = total − max(1 GiB, 15%) — [core/src/tuning.rs:567-613](../../../../rust/crates/core/src/tuning.rs)
- Machine facts are sampled with sysinfo. On Apple Silicon the GPU total is 70% of RAM (Metal working-set share) and free = available RAM. On a discrete card free VRAM includes the server's own use — [core/src/hardware.rs:94-135](../../../../rust/crates/core/src/hardware.rs). A 3 s cached copy is used for UI estimates: [core/src/hardware.rs:137-156](../../../../rust/crates/core/src/hardware.rs)
- The planner order is full GPU → MoE experts in RAM → partial offload (`--fit` with margin) → CPU → too big; launch args always end with `--no-warmup` — [core/src/tuning.rs:295-546](../../../../rust/crates/core/src/tuning.rs) (`--no-warmup` at :546; `-np` slots at :359-363, :519)
- No thread-count flag (`-t`) is passed to the chat server, so llama.cpp picks its own default. `physical_cores` is collected but no launch argument uses it — grep of [core/src/tuning.rs](../../../../rust/crates/core/src/tuning.rs) and [core/src/process.rs](../../../../rust/crates/core/src/process.rs) found no `-t`/threads argument; [core/src/hardware.rs:106](../../../../rust/crates/core/src/hardware.rs)
- No ML inference crate is in the workspace: `ort`, `candle-*`, `tract-*`, `tokenizers`, `fastembed`, `llama-cpp-2` and `safetensors` are all absent from `Cargo.lock`. `sysinfo 0.31` and `nvml-wrapper 0.10` are present — [rust/Cargo.lock](../../../../rust/Cargo.lock); [core/Cargo.toml:24-25](../../../../rust/crates/core/Cargo.toml)

### Inferences
- A 2M–150M model running in-process (int8 ONNX is about 2–150 MB on disk, plus activations) would fit inside the 1,536 MiB reserve on paper. But that reserve already has to cover the app, the GPUI windows and the separate embedding server (310 MB GGUF plus buffers), and nothing tracks it. The clean change is a named `aux_models_mb` term subtracted from `host_limit` (and, on unified memory, counted in `host_need`) next to `RAM_RESERVE_MB`. A heads-only design (logistic heads on EmbeddingGemma vectors) adds kilobytes and needs no new term.
- Because the chat server picks its own thread count, an in-process encoder running at the same time as decode would compete for performance cores. On CPU-only or partial-offload plans this slows tokens per second. A decision step that runs before the first model call, while the chat server is idle, avoids that contention.

### Gaps
- Real RSS of the embedding llama-server and of an ONNX MiniLM/DeBERTa-xsmall session were not measured.

## Cold start of the embedding backend, reusing it for per-message decisions, and oMLX sharing

### Takeaway
The llama.cpp embedding backend is a separate CPU llama-server (`-ngl 0`, `--no-warmup`). It starts lazily on the first embed call, with a 10 s readiness timeout, and then stays up. Once warm, reusing it for a per-message embedding costs one loopback HTTP call with a bearer token and takes no inference lease. With oMLX or an external server, embeddings go to the chat server through `SharedEngineAccess`. Every embed call then runs `ensure_server_ready` (which can wake a sleeping engine) and holds an inference lease. Per-message decision embeddings on that path would hold off sleep, count as activity, and make background memory extraction skip or yield.

### Cited Findings
- Managed embedding launch args: `-m <model> --embedding -ngl 0 --pooling <p> --embd-normalize 2 --host --port --no-warmup` plus `--api-key` when the binary lists it — [memory/src/embedder.rs:569-599](../../../../rust/crates/memory/src/embedder.rs); key gate at [core/src/runtime.rs:107-110](../../../../rust/crates/core/src/runtime.rs)
- Readiness timeout 10 s, port `config.embedding_server_port`, host 127.0.0.1 — [core/src/runtime.rs:89-121](../../../../rust/crates/core/src/runtime.rs)
- Lazy start: `CpuEmbedder::ensure_ready` → `ManagedEmbeddingServer::ensure_ready`, which spawns or reuses an owned child, with startup gates and attempt generations — [memory/src/embedder.rs:275-300, 893-904](../../../../rust/crates/memory/src/embedder.rs). "Status reads do not start embeddings" — AGENTS.md §4
- Shutdown is terminal: once `shutdown_requested` is set, `ensure_ready` bails with "recreate the runtime owner" — [memory/src/embedder.rs:284-288, 601-623](../../../../rust/crates/memory/src/embedder.rs)
- oMLX/external: embeddings use the chat server's `/v1/embeddings`. `ChatEngineEmbeddingAccess::acquire` calls `ensure_server_ready` then `acquire_inference_lease` and holds the lease for one request — [core/src/runtime.rs:124-180](../../../../rust/crates/core/src/runtime.rs); trait at [memory/src/embedder.rs:94-97](../../../../rust/crates/memory/src/embedder.rs)
- Lease effects: acquiring one calls `record_activity()` — [core/src/process.rs:1256-1257](../../../../rust/crates/core/src/process.rs). Memory-candidate extraction skips if `active_lease_count() != 0` at its start, and abandons its own run if the count rises above 1 while it runs — [core/src/memory_candidates.rs:243-271, 313-320](../../../../rust/crates/core/src/memory_candidates.rs)
- The oMLX embedding folder must sit beside the chat model and use the same engine. An incompatible embedding selection makes RAG unavailable but never blocks chat — [core/src/runtime.rs:129-142](../../../../rust/crates/core/src/runtime.rs); AGENTS.md §4
- Prior research estimate: a frozen logistic head on a 768-d EmbeddingGemma vector is a dot product; the cost is the embedding call. MiniLM-L6 runs at about 1–2 ms on CPU with ort — [research_notes/Specialized decision models vs rules/tiny_classifier_engineering.md:76-97](../Specialized%20decision%20models%20vs%20rules/tiny_classifier_engineering.md); [reports/Specialized decision models vs rules.md:9-13](../../reports/Specialized%20decision%20models%20vs%20rules.md)

### Inferences
- Reusing the embedding server, llama.cpp kind: the first decision after app start pays the embedding server's cold start (process spawn plus loading a 310 MB GGUF on CPU with no warmup; up to 10 s timeout, real value unmeasured). Afterwards each decision costs one HTTP round trip plus a short CPU embedding of the user message, probably tens of ms for a short prompt (unmeasured). It does not touch the lease or sleep logic. Pre-starting the embedding server at app start, or at wake, would hide the cold start.
- Reusing it, oMLX/external kind: every decision takes a lease on the chat server. That is acceptable on the foreground path, where chat wakes the engine anyway. It is harmful for a post-turn gate (it races memory extraction's "lease count must be 1" check) and for any background prediction (it would wake a sleeping engine and reset the inactivity clock). A post-turn or background decision on oMLX should therefore use an in-process model, or a lease-free path. An in-process ONNX/candle encoder, or heads on a pure-Rust static embedding (model2vec-style), avoids all of this. The cost is a new dependency and the RAM described above.
- An in-process model removes the cold start and the lease coupling entirely. It is the only option that also works under offline or external-engine setups where RAG embeddings are unavailable.

### Gaps
- No measurement of the embedding server's cold-start time or warm single-query latency on M1 exists in the repo.

## Request-path integration points and their latency budget

### Takeaway
There are clean insertion points for each decision. Thinking level/budget goes into the per-turn `config_override` block in `send_message_stream_to_emitter` (`api/src/chat.rs:732-738`), before the engine loads. Tool groups go at `routing::route_tools` (`core/src/engine.rs:1145-1160`), which is computed once per request. The memory gate goes in `extract_completed_user_message`, just before it takes a lease (`core/src/memory_candidates.rs:220-243`). Dissatisfaction goes right after the new user message is recorded (`api/src/chat.rs:723-730`), when the previous assistant turn is still in the assembled context. On a warm engine the budget is small: short-prompt first token is about 120–155 ms, so a decision should stay at or below roughly 10–30 ms. On a cold or sleeping engine the decision can run in parallel with `InferenceEngine::load` (1.9–8.4 s) at no visible cost.

### Cited Findings
- Entry point and order: admit foreground (one at a time) → runtime lease → bind session → record user message → clone config and apply per-turn `disable_thinking`, `thinking_level`, `internet_enabled` → validate → build dispatcher (native plus MCP) → assemble the sliding window with the full tool schema → `/health` probe → wake → `InferenceEngine::load` → `chat_with_tools_..._with_request_preparation` → store the assistant message → `Completed` → enqueue memory candidates — [api/src/chat.rs:681-1020](../../../../rust/crates/api/src/chat.rs) (override at :732-738, context assembly at :768-773, wake/load at :785-803, memory enqueue at :1001-1007)
- Context assembly accounts with `dispatcher.openai_tools_definitions()`, i.e. all tools, not the routed subset — [api/src/chat.rs:768-773](../../../../rust/crates/api/src/chat.rs)
- Tool routing: deterministic and run once per request; "The set is fixed for the whole request". It is on when `config.tool_routing`, and it logs reason and counts — [core/src/routing.rs:1-18, 185-225](../../../../rust/crates/core/src/routing.rs); call site [core/src/engine.rs:1143-1160](../../../../rust/crates/core/src/engine.rs). Its no-tool rule `is_small_talk` is at [core/src/routing.rs:276](../../../../rust/crates/core/src/routing.rs)
- Thinking is read from `self.config` on every turn: `thinking_this_turn = !disable_thinking && !thinking_off_now`. It selects `generation_request_fields()` (thinking budget) and `effective_max_tokens()` and `chat_template_kwargs()`, or the thinking-off variants — [core/src/engine.rs:1252-1278](../../../../rust/crates/core/src/engine.rs)
- Budget per level 1/2/3 = 512/1,536/4,096 tokens, capped by `effective_max_tokens − answer_room`; answer room = half of `max_tokens`, at least 512; completion share is a quarter of context up to 4k, otherwise a third — [core/src/config.rs:656-697](../../../../rust/crates/core/src/config.rs); default level 2 at :457-459
- The only automatic thinking change today is reactive: a looping or limit-hit turn without an answer is retried once with thinking off — [core/src/engine.rs:1183-1186](../../../../rust/crates/core/src/engine.rs)
- The foreground generation holds a lease for the whole request (`GenerationGuard`) — [core/src/engine.rs:418-428, 1137](../../../../rust/crates/core/src/engine.rs)
- Memory candidates: spawned after `Completed`. They return early if disabled, if the source is empty or over `MAX_SOURCE_BYTES`, if the server is non-loopback or busy, or on lease failure; otherwise they make one LLM call with a 30 s timeout and thinking off — [core/src/memory_candidates.rs:21, 170-272](../../../../rust/crates/core/src/memory_candidates.rs). The earlier report puts this at 1–7 s per message with LFM3 on M1 — [reports/Specialized decision models vs rules.md:49](../../reports/Specialized%20decision%20models%20vs%20rules.md)
- Environment block moved into the latest user message so the system prompt and tool schemas stay byte-identical for prefix reuse — AGENTS.md §4; [core/src/engine.rs:2063-2091](../../../../rust/crates/core/src/engine.rs)

### Inferences
- Thinking decision: set `config.thinking_level` / `disable_thinking` in the override block. Better, add a separate `thinking_decision` field to the override, so the user's explicit choice stays distinguishable and is never silently overruled. Changing thinking per request does not break prompt-prefix reuse: the budget is a request field, and `enable_thinking` changes only the generation-prompt suffix. A per-turn decision, for example a minimal budget on tool-result follow-up turns, would need a hook in the turn loop near `engine.rs:1252`, because thinking is currently uniform across turns apart from the retry.
- Tool-group decision: `route_tools` is the natural seam. A learned head could add groups to the rule output (union) but should never remove core tools, keeping "exclusion is the risky direction". Changing the tool set between messages already happens and costs a re-prefill of the schema part. The head must stay deterministic within a request.
- Memory gate: insert after the source checks (`memory_candidates.rs:232`) and before the lease (`:243`). A "no durable fact" verdict returns `NoCandidates` and saves a full LLM call, and its lease, per message. It runs in a background task, so a 50–100 ms model is affordable here, as long as it does not take a chat-server lease (see oMLX above).
- Dissatisfaction: score the new user message against the previous assistant message right after `record_user_message_in` (`chat.rs:727`). Use the result as a journal label only, or to nudge this request (for example raise thinking or force search). It should not block the request.
- Run decisions concurrently with the health probe and `InferenceEngine::load` (`chat.rs:785-803`) so their latency is hidden on cold starts.

### Gaps
- No measured end-to-end overhead budget exists in the docs. The 120–155 ms first-token figure is for a short prompt with a warm cache, not for a full production request.

## Could the decision model inform resource management, and which hooks exist?

### Takeaway
Yes, but there is no predictive hook today. Sleep is a fixed inactivity timer plus a reactive VRAM debounce. Wake is lazy on the next request. Engine replacement happens only at idle boundaries (RuntimeCoordinator) or when the lease count is zero. The useful levers are three. First, pre-warm the engine (and the embedding server) when a request is predicted. Second, stretch or shorten the inactivity timeout based on predicted next use. Third, pick a lower thinking level or smaller completion reserve under memory pressure. All of these can go through existing APIs (`set_inactivity_timeout`, `ensure_server_ready`, per-request config) without new lifecycle states.

### Cited Findings
- Adjustable at runtime: `SleepWakeController::set_inactivity_timeout`, `set_auto_sleep_enabled`, `set_heavy_load_sleep_enabled`; `ResourceMonitor::set_vram_pressure_threshold_mb` — [daemon/src/sleep_wake.rs:41-75](../../../../rust/crates/daemon/src/sleep_wake.rs); [daemon/src/resource.rs:58-62](../../../../rust/crates/daemon/src/resource.rs). Applied from config in [api/src/system.rs:51-59, 77-80](../../../../rust/crates/api/src/system.rs)
- `ensure_server_ready` is idempotent with a single owner: concurrent callers wait on one starter; Ready with the same identity returns immediately; a different identity is replaced only with zero leases — [core/src/process.rs:1270-1300](../../../../rust/crates/core/src/process.rs)
- RuntimeCoordinator publishes revisioned saved/active owners and applies a pending replacement "only at idle". `maintenance_lease` blocks admissions for restore — [core/src/runtime.rs:380-531](../../../../rust/crates/core/src/runtime.rs)
- The context budget reserves the completion share for the deepest thinking setting (`completion_ceiling`), so the KV/context plan does not depend on the per-request level — AGENTS.md §4 (`ContextBudget::from_config`)
- Tuning settings are part of the server identity, so changing them restarts the engine — AGENTS.md §4
- Journal events exist for sleep, wake, gaming detection and inactivity (`JournalEventType`) — [daemon/src/sleep_wake.rs:84-188](../../../../rust/crates/daemon/src/sleep_wake.rs). The earlier report notes that outcome records (thinking level used, routing decision, retries) are not yet stored — [reports/Specialized decision models vs rules.md:57, 71](../../reports/Specialized%20decision%20models%20vs%20rules.md)

### Inferences
- Pre-warm: the hotkey summon or the user starting to type in the bar is a stronger and cheaper wake signal than any model. Calling `ensure_server_ready` from the bar's focus/typing event would hide most of the 1.9–8.4 s cold start. A classifier adds little here.
- Keep-loaded vs sleep: a small time-of-day/next-use predictor (not a text model; features from a content-free journal) could call `set_inactivity_timeout` adaptively, for example shorten it when the next use is predicted to be hours away. It must still give way to heavy-load sleep. On a 6 GB card the VRAM release matters more than any prediction, and release timing is unmeasured (AGENTS.md incident).
- Downshifting heavy requests: because context and KV are sized for the deepest setting, predicting "deep thinking" does not change memory use. It changes only latency. Predicting long context is not needed either, since accounting already measures it exactly before transport. So the resource-side value of a text classifier is mostly in skipping LLM calls (memory gate, needless thinking), not in memory planning.
- An in-process decision model must never take an inference lease. If it did, it would hold off sleep (`is_generating`) and reset the inactivity clock.

### Gaps
- No telemetry exists on inter-request gaps or usage patterns to judge whether adaptive sleep would help.

## Existing mentions of lightweight classifiers or in-process inference crates

### Takeaway
None in the product docs (PORTING_PLAN, AUTO_TUNING_PLAN, HARNESS_IMPROVEMENT_PLAN) and none in the dependency graph. The only discussion is in the research notes and report on specialized decision models. They recommend rules first, then frozen logistic heads on EmbeddingGemma vectors, tried in shadow mode after instrumentation, and list `ort` as the fastest Rust CPU runtime with `candle` as the simpler pure-Rust option.

### Cited Findings
- Report headline: "Keep rules in charge; add frozen heads where language varies". Decision table: tool-group recall → rules plus an additive frozen head; memory gate → rules plus a head that only skips the extractor; thinking → structural rules now, a conservative head later only if evals prove it — [reports/Specialized decision models vs rules.md:1-28](../../reports/Specialized%20decision%20models%20vs%20rules.md)
- Staged plan: Stage 0 instrument (journal with reason codes), Stage 1 refine rules, Stage 2 frozen heads in shadow — [reports/Specialized decision models vs rules.md:71-75](../../reports/Specialized%20decision%20models%20vs%20rules.md)
- Engineering notes: shared encoder with several small heads (NVIDIA multi-head DeBERTa); ort vs candle; ModernBERT's speed advantage mostly gone on CPU/Metal without Flash Attention — [research_notes/Specialized decision models vs rules/tiny_classifier_engineering.md:57-97](../Specialized%20decision%20models%20vs%20rules/tiny_classifier_engineering.md)
- Thinking-routing notes: an external router (rules or a small classifier) driving the existing on/off and budget controls is the cheapest option for local Qwen3.5-4B. A 1.5B generative router roughly doubles model memory — [research_notes/Specialized decision models vs rules/adaptive_thinking_routing.md:35-36](../Specialized%20decision%20models%20vs%20rules/adaptive_thinking_routing.md)
- Dissatisfaction cues treated as weak suspicion flags (SPUR, rephrase, regenerate, stop) — [research_notes/Harness learning from daily use/on_device_adaptation.md:19-25](../Harness%20learning%20from%20daily%20use/on_device_adaptation.md)
- `Cargo.lock` has no ort/candle/tract/tokenizers/fastembed/llama-cpp-2 entries (grep of `name = "..."` lines) — [rust/Cargo.lock](../../../../rust/Cargo.lock)

### Inferences
- Design sketch, in order of preference:
  1. **Heads-only System 1 (no new dependency):** EmbeddingGemma vector from the existing embedder → per-decision logistic heads in Rust (TOML weights). Foreground thinking/tools decisions run in parallel with `InferenceEngine::load`. The memory gate runs in the candidate task before the lease. On oMLX, use it only on the foreground path, because embeddings take a lease there. Pre-start the llama.cpp embedding server at app start or wake.
  2. **In-process encoder (2M–150M, `ort` or `candle`):** a new `core/src/decision.rs` owning a lazily loaded session, never touching `ProcessRegistry` leases. Add an `aux_models_mb` line to the tuning host limit. Limit intra-op threads to 1–2 so it does not starve llama-server. Unload it on sleep, adding a call next to `unload_server` in `SleepWakeController::sleep`, if its RAM matters on 16 GB machines.
  3. **Resource hooks:** adaptive `set_inactivity_timeout` and focus-triggered `ensure_server_ready` driven by a content-free journal, not by the text model.
- Every decision should log a reason code into the journal (Stage 0), so shadow evaluation is possible before any head changes behaviour.

### Gaps
- No product doc mentions an auxiliary model RAM budget or a decision-model dependency policy (offline, MSIX allowlist). Adding `ort` would add a native ONNX Runtime library, which must pass the release/MSIX exact allowlists (AGENTS.md §4). That impact is not assessed in the docs.
