# Pivon MLX Loop Server

Lightweight OpenAI-compatible loopback server (`127.0.0.1`) that executes curated Pivon Loop Heads (v0.3 `Lfm3LoopCore`: `EntryAlignmentBlock`, `SelectiveGate`, loop-conditioned rank-8 LoRA + `step_mod`, `out_scale`) with per-loop KV + ShortConv cache slots (`cache[layer_idx][loop_idx]`) and bit-exact `num_loops=1` identity.

## Usage

On Apple Silicon, `omlx`'s bundled Python already includes `mlx`, `mlx_vlm`, `safetensors`, `transformers`, `fastapi`, and `uvicorn`:

```sh
"$(brew --prefix omlx)/libexec/bin/python3.11" scripts/mlx_loop_server/server.py \
  --host 127.0.0.1 \
  --port 8000 \
  --model ~/Projects/local-model-storage/mlx/LFM3-1.7B-MLX-8bit \
  --loop-head-dir ~/Projects/local-model-storage/LFM3-1.7B-LoopHead-Preview \
  --api-key <private-token>
```

## Prompt reuse

The server keeps the last chat's cache, so a request that continues it only runs its new tokens. `usage.prompt_tokens_details.cached_tokens` reports how many were reused. Changing `num_loops` starts over. Requests at 1 loop (Pivon's background tasks) neither use nor replace the saved chat.

The cache lives here because this server replaces `omlx serve` while a Loop Head is on, so oMLX's own cache is not running. Remove this server and its cache only once one of Pivon's engines runs Loop Heads natively.

## Endpoints

- `GET /health`: Readiness probe (`{"status": "ok", "loop_head": true, "loop_head_id": ..., "max_loops": 4}`).
- `GET /props`: Loop head capabilities (`loop_head`, `loop_head_id`, `max_loops`, `loop_start`, `loop_end`, `backend`, `model`). Requires `Authorization: Bearer <api-key>` when `--api-key` is set.
- `GET /v1/models`: OpenAI model listing advertising `loop_head`, `loop_head_id`, and `max_loops`. Requires Bearer auth.
- `POST /v1/chat/completions`: Supports `stream: true` (SSE) and `stream: false`, reading `"num_loops"` (default `1`, clamped `1..=max_loops`). Requires Bearer auth.

## Tests

```sh
"$(brew --prefix omlx)/libexec/bin/python3.11" -m unittest discover -s scripts/mlx_loop_server -p "test_*.py" -v
```
