# SLM evaluation harness

`rust/crates/core/examples/eval_harness.rs` runs the cases in `rust/evals/cases.toml` through the production engine loop:

- production system prompt (`build_grounded_system_prompt`) and the exact production tool schemas from `RuntimeServices::native_tools()`
- the engine started through the managed launch path, like the app
- tool execution replaced by canned per-case outputs, after the real tool's own argument validation (`mutation_for_args`), so invalid calls get the same error the app would return; nothing touches the network or the host

Each case checks tool choice (ordered, any-of, none, forbidden), argument validity (JSON object, schema subset incl. `oneOf`/`const`/`enum`, and the tool's own validator), expected argument values, answer content, source citation (`[n]` or source domain), and answer language. Reports give task success, valid tool-call rate (counted after the engine's deterministic argument repair; `raw_arguments` is the repaired call as stored in history), per-check and per-category rates, latency, and every call with raw arguments.

```bash
cargo build --release -p piertanova-core --example eval_harness --manifest-path rust/Cargo.toml
rust/target/release/examples/eval_harness --engine omlx --model data/models/mlx/LFM3-1.7B-MLX-8bit > report.json
rust/target/release/examples/eval_harness --engine llama_cpp --model /path/LFM3-1.7B-Q8_0.gguf --server bin/llama-macos-arm64-b12365/llama-server > report.json
# --only id1,id2  --repeat N  --cases path
```

Sampling uses the app defaults (temperature 0.7), so single runs vary: two oMLX cases flipped between the first two baseline runs. Compare changes with `--repeat 3` or more.

## Baseline 2026-11-13 (LFM3-1.7B 8-bit, M1, 18 cases, 1 run each)

| | oMLX 0.8.0rc1 | llama.cpp b12365 |
|---|---|---|
| Task success | 13/18 (72%) | 13/18 (72%) |
| Valid tool calls | 17/33 (52%) | 15/33 (45%) |
| Median case latency | 25.9 s | 18.8 s |

Failures, in order of impact:

1. **Memory writes never succeed (0/3 cases on both engines).** The `memory` schema is a top-level `oneOf` with a nested `scope` object. oMLX sends `"scope": "global"` or a JSON string instead of `{"kind": "global"}`; llama.cpp sends `{}` for every memory call (including `list`, so it cannot even read memories). Models retry until the 8-turn limit (multi-step case ends in an error with no answer, 108–132 s).
2. **Claimed success after failed calls.** After every memory write was rejected, oMLX still answered "This has been saved to your global memory." The app shows the user a false confirmation.
3. **Tools for trivial work.** Both engines call `shell_exec` to compute 17 × 23 (in the app this raises a shell approval prompt). An earlier run also tried `curl` via `shell_exec` after search failed offline.
4. **Source citation is inconsistent** (oMLX 1/2, llama.cpp 2/2; varies run to run). The system prompt never asks for citations.
5. **Every turn re-reads ~3–4k tokens** of system prompt and 14 tool schemas; most of each case's 16–30 s is prefill.

Passed reliably on both: search tool choice and argument shape, Turkish query handled in Turkish, offline failure reported honestly, no-tool answers for general knowledge and greetings, hardware, scheduling, task listing, local knowledge, file read, and checking tasks before cancelling.

These map directly to the next steps: tool-call repair and schema simplification (1, 2), honesty checks on tool failures (2), fewer tools per turn and no-tool routing (3, 5), and grounded citations (4).

## Tool-call repair and honesty check 2026-11-14 (same models, 18 cases × 3 runs)

Changes: the `memory` schema is one flat object (`action` enum, `text`, optional `key`, `scope` as a `global|project|session` string defaulting to global; the earlier `{"kind": ...}` object is still accepted); deterministic argument repair before validation/approval/dispatch (`tools/src/repair.rs`: code fences, double-encoded JSON, surrounding text, enum case, string↔bool/number, single string → array, `{"arguments": {...}}` wrappers); tool errors tell the model the call changed nothing; and `core/src/honesty.rs` appends a visible correction when the final answer claims a save/schedule/cancel/forget that no successful call in the request performed.

| | oMLX baseline | oMLX now | llama.cpp baseline | llama.cpp now |
|---|---|---|---|---|
| Task success | 13/18 (72%) | 49/54 (91%) | 13/18 (72%) | 46/54 (85%) |
| Valid tool calls | 17/33 (52%) | 56/56 (100%) | 15/33 (45%) | 54/54 (100%) |
| Memory/argument cases | 0/3 memory writes | 12/12 | 0/3 memory writes | 11/12 |
| Multi-step search → remember | fail (8-turn limit) | 3/3 | fail | 3/3 |
| Median case latency | 25.9 s | 25.0 s | 18.8 s | 19.5 s |

The correction fired once (llama.cpp, `memory_remember_preference#1`): the model answered "I'll remember your preference for short answers" without calling any tool, and the user now sees "⚠️ Correction: nothing was saved to memory; no tool was called for it."

Remaining failures:

1. **`shell_exec` for arithmetic**: `math_no_tool` fails 3/3 on both engines.
2. **Citations**: 4/6 on both; `search_recent_race` and `grounding_fictional_fact` answers sometimes name no source.
3. **llama.cpp skipped tools on 3 runs**: `search_turkish_weather` 2/3 answered without searching (one with invented content), `memory_remember_preference` 1/3 (caught by the correction above).
4. Latency is unchanged: prefill of the prompt and 14 tool schemas still dominates.

Next steps: no-tool routing and fewer tools per turn (1, 4), grounded citations (2).
