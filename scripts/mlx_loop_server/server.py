"""OpenAI-compatible loopback HTTP/SSE server for Pivon Loop Heads."""

from __future__ import annotations

import argparse
import hmac
import json
import sys
import threading
import time
import uuid
from pathlib import Path
from typing import Any, Dict, Iterator, List, Optional, Sequence, Union

from fastapi import FastAPI, Header, HTTPException, Request
from fastapi.responses import JSONResponse, StreamingResponse

from lfm3_mlx_loop import LoadedLoopRuntime, clamp_num_loops, load_loop_runtime

LOOPBACK_HOSTS = frozenset({"127.0.0.1", "localhost", "::1"})


def validate_loopback_host(host: str) -> str:
    normalized = host.strip().lower()
    if normalized not in LOOPBACK_HOSTS:
        raise ValueError(
            f"Refusing non-loopback host {host!r}; mlx_loop_server must bind strictly to 127.0.0.1/localhost/::1"
        )
    return host.strip()


def _verify_bearer(authorization: Optional[str], api_key: Optional[str]) -> None:
    if not api_key:
        return
    if not authorization or not authorization.startswith("Bearer "):
        raise HTTPException(status_code=401, detail="Missing or invalid Bearer token")
    token = authorization[len("Bearer "):]
    if not hmac.compare_digest(token.encode("utf-8"), api_key.encode("utf-8")):
        raise HTTPException(status_code=401, detail="Invalid API key")


def _normalize_stops(stop: Optional[Union[str, Sequence[str]]]) -> List[str]:
    if not stop:
        return []
    if isinstance(stop, str):
        return [stop] if stop else []
    return [s for s in stop if isinstance(s, str) and s]


def _apply_stop_sequences(text: str, stop: Optional[Union[str, Sequence[str]]]) -> tuple[str, bool]:
    stops = _normalize_stops(stop)
    if not stops:
        return text, False
    earliest: Optional[int] = None
    for s in stops:
        idx = text.find(s)
        if idx != -1 and (earliest is None or idx < earliest):
            earliest = idx
    if earliest is not None:
        return text[:earliest], True
    return text, False


def _extract_tool_calls(text: str) -> tuple[str, List[Dict[str, Any]]]:
    """Parse `<tool_call>...</tool_call>` or `<|tool_call_start|>...<|tool_call_end|>` blocks."""
    import re

    tool_calls: List[Dict[str, Any]] = []
    patterns = [
        (r"<tool_call>\s*(.*?)\s*</tool_call>", re.DOTALL),
        (r"<\|tool_call_start\|>\s*(.*?)\s*<\|tool_call_end\|>", re.DOTALL),
    ]
    cleaned = text
    for pattern, flags in patterns:
        matches = list(re.finditer(pattern, cleaned, flags))
        if not matches:
            continue
        for match in matches:
            raw_inner = match.group(1).strip()
            try:
                payload = json.loads(raw_inner)
            except Exception:
                continue
            if not isinstance(payload, dict):
                continue
            fn = payload.get("function") if isinstance(payload.get("function"), dict) else payload
            name = fn.get("name") or fn.get("tool_name")
            if not isinstance(name, str) or not name:
                continue
            args = fn.get("arguments")
            if args is None:
                args = fn.get("parameters", {})
            args_str = args if isinstance(args, str) else json.dumps(args)
            tool_calls.append(
                {
                    "id": f"call_{uuid.uuid4().hex[:12]}",
                    "type": "function",
                    "function": {"name": name, "arguments": args_str},
                }
            )
        if tool_calls:
            cleaned = re.sub(pattern, "", cleaned, flags=flags).strip()
            break
    return cleaned, tool_calls


def create_app(runtime: LoadedLoopRuntime, api_key: Optional[str] = None) -> FastAPI:
    app = FastAPI(title="Pivon MLX Loop Server", version="0.1.0")
    inference_lock = threading.Lock()

    @app.get("/health")
    def health() -> Dict[str, Any]:
        return {
            "status": "ok",
            "loop_head": True,
            "loop_head_id": runtime.loop_head_id,
            "max_loops": runtime.max_loops,
        }

    @app.get("/props")
    def props(authorization: Optional[str] = Header(default=None)) -> Dict[str, Any]:
        _verify_bearer(authorization, api_key)
        return {
            "loop_head": True,
            "loop_head_id": runtime.loop_head_id,
            "max_loops": runtime.max_loops,
            "loop_start": runtime.loop_start,
            "loop_end": runtime.loop_end,
            "backend": runtime.backend,
            "model": runtime.model_id,
        }

    @app.get("/v1/models")
    def list_models(authorization: Optional[str] = Header(default=None)) -> Dict[str, Any]:
        _verify_bearer(authorization, api_key)
        return {
            "object": "list",
            "data": [
                {
                    "id": runtime.model_id,
                    "object": "model",
                    "owned_by": "pivon-mlx-loop",
                    "loop_head": True,
                    "loop_head_id": runtime.loop_head_id,
                    "max_loops": runtime.max_loops,
                }
            ],
        }

    @app.post("/v1/chat/completions")
    async def chat_completions(
        request: Request,
        authorization: Optional[str] = Header(default=None),
    ) -> Any:
        _verify_bearer(authorization, api_key)
        body: Dict[str, Any] = await request.json()
        messages: List[Dict[str, Any]] = body.get("messages") or []
        if not isinstance(messages, list) or not messages:
            raise HTTPException(status_code=400, detail="'messages' must be a non-empty list")

        stream = bool(body.get("stream", False))
        max_tokens = max(1, int(body.get("max_tokens") or 512))
        temperature = float(body.get("temperature") or 0.0)
        top_p = float(body.get("top_p") if body.get("top_p") is not None else 1.0)
        top_k = int(body.get("top_k") or 0)
        min_p = float(body.get("min_p") or 0.0)
        repetition_penalty = float(body.get("repetition_penalty") if body.get("repetition_penalty") is not None else 1.0)
        presence_penalty = float(body.get("presence_penalty") or 0.0)
        tools = body.get("tools") if isinstance(body.get("tools"), list) else None
        tool_choice = body.get("tool_choice")
        if tool_choice == "none":
            tools = None
        chat_template_kwargs = body.get("chat_template_kwargs") or {}
        enable_thinking = (
            chat_template_kwargs.get("enable_thinking")
            if isinstance(chat_template_kwargs, dict)
            else None
        )
        stream_options = body.get("stream_options") or {}
        include_usage = bool(isinstance(stream_options, dict) and stream_options.get("include_usage"))
        raw_loops = body.get("num_loops", 1)
        effective_loops = clamp_num_loops(raw_loops, runtime.max_loops)
        stop = body.get("stop")
        stops = _normalize_stops(stop)
        max_stop_len = max((len(s) for s in stops), default=0)
        model_name = str(body.get("model") or runtime.model_id)
        completion_id = f"chatcmpl-{uuid.uuid4().hex[:16]}"
        created = int(time.time())

        if stream:

            def _sse_iter() -> Iterator[str]:
                with inference_lock:
                    stats: Dict[str, Any] = {}
                    prompt_tokens, _, tok_iter = runtime.stream_tokens(
                        messages=messages,
                        max_tokens=max_tokens,
                        num_loops=effective_loops,
                        temperature=temperature,
                        top_p=top_p,
                        top_k=top_k,
                        min_p=min_p,
                        repetition_penalty=repetition_penalty,
                        presence_penalty=presence_penalty,
                        tools=tools,
                        enable_thinking=enable_thinking,
                        stats=stats,
                    )
                    first_chunk = {
                        "id": completion_id,
                        "object": "chat.completion.chunk",
                        "created": created,
                        "model": model_name,
                        "num_loops": effective_loops,
                        "choices": [
                            {
                                "index": 0,
                                "delta": {"role": "assistant", "content": ""},
                                "finish_reason": None,
                            }
                        ],
                    }
                    yield f"data: {json.dumps(first_chunk)}\n\n"

                    acc = ""
                    emitted_len = 0
                    hit_stop = False
                    for piece in tok_iter:
                        acc += piece
                        trimmed, hit_stop = _apply_stop_sequences(acc, stops)
                        if hit_stop:
                            emit = trimmed[emitted_len:]
                            emitted_len = len(trimmed)
                            if emit:
                                chunk = {
                                    "id": completion_id,
                                    "object": "chat.completion.chunk",
                                    "created": created,
                                    "model": model_name,
                                    "choices": [
                                        {
                                            "index": 0,
                                            "delta": {"content": emit},
                                            "finish_reason": None,
                                        }
                                    ],
                                }
                                yield f"data: {json.dumps(chunk)}\n\n"
                            break

                        safe_end = max(emitted_len, len(acc) - max(0, max_stop_len - 1))
                        emit = acc[emitted_len:safe_end]
                        emitted_len = safe_end
                        if emit:
                            chunk = {
                                "id": completion_id,
                                "object": "chat.completion.chunk",
                                "created": created,
                                "model": model_name,
                                "choices": [
                                    {
                                        "index": 0,
                                        "delta": {"content": emit},
                                        "finish_reason": None,
                                    }
                                ],
                            }
                            yield f"data: {json.dumps(chunk)}\n\n"

                    if not hit_stop and emitted_len < len(acc):
                        tail = acc[emitted_len:]
                        if tail:
                            chunk = {
                                "id": completion_id,
                                "object": "chat.completion.chunk",
                                "created": created,
                                "model": model_name,
                                "choices": [
                                    {
                                        "index": 0,
                                        "delta": {"content": tail},
                                        "finish_reason": None,
                                    }
                                ],
                            }
                            yield f"data: {json.dumps(chunk)}\n\n"

                    final_text = _apply_stop_sequences(acc, stops)[0] if hit_stop else acc
                    tool_calls: List[Dict[str, Any]] = []
                    if tools:
                        _, tool_calls = _extract_tool_calls(final_text)
                    if tool_calls:
                        tc_deltas = [
                            {
                                "index": idx,
                                "id": tc["id"],
                                "type": "function",
                                "function": tc["function"],
                            }
                            for idx, tc in enumerate(tool_calls)
                        ]
                        tc_chunk = {
                            "id": completion_id,
                            "object": "chat.completion.chunk",
                            "created": created,
                            "model": model_name,
                            "choices": [
                                {
                                    "index": 0,
                                    "delta": {"tool_calls": tc_deltas},
                                    "finish_reason": None,
                                }
                            ],
                        }
                        yield f"data: {json.dumps(tc_chunk)}\n\n"
                        finish_reason = "tool_calls"
                    elif not hit_stop and stats.get("hit_max_tokens"):
                        finish_reason = "length"
                    else:
                        finish_reason = "stop"

                    completion_tokens = int(stats.get("completion_tokens") or 0)
                    done_chunk: Dict[str, Any] = {
                        "id": completion_id,
                        "object": "chat.completion.chunk",
                        "created": created,
                        "model": model_name,
                        "choices": [
                            {
                                "index": 0,
                                "delta": {},
                                "finish_reason": finish_reason,
                            }
                        ],
                    }
                    if include_usage:
                        done_chunk["usage"] = {
                            "prompt_tokens": prompt_tokens,
                            "completion_tokens": completion_tokens,
                            "total_tokens": prompt_tokens + completion_tokens,
                        }
                    yield f"data: {json.dumps(done_chunk)}\n\n"
                    yield "data: [DONE]\n\n"

            return StreamingResponse(_sse_iter(), media_type="text/event-stream")

        with inference_lock:
            stats: Dict[str, Any] = {}
            prompt_tokens, effective_loops, tok_iter = runtime.stream_tokens(
                messages=messages,
                max_tokens=max_tokens,
                num_loops=effective_loops,
                temperature=temperature,
                top_p=top_p,
                top_k=top_k,
                min_p=min_p,
                repetition_penalty=repetition_penalty,
                presence_penalty=presence_penalty,
                tools=tools,
                enable_thinking=enable_thinking,
                stats=stats,
            )
            acc = ""
            hit_stop = False
            for piece in tok_iter:
                acc += piece
                trimmed, hit_stop = _apply_stop_sequences(acc, stops)
                if hit_stop:
                    acc = trimmed
                    break
            text = acc

        tool_calls: List[Dict[str, Any]] = []
        if tools:
            cleaned, tool_calls = _extract_tool_calls(text)
            if tool_calls:
                text = cleaned
        if tool_calls:
            finish_reason = "tool_calls"
        elif not hit_stop and stats.get("hit_max_tokens"):
            finish_reason = "length"
        else:
            finish_reason = "stop"

        completion_tokens = int(stats.get("completion_tokens") or 0)
        message_obj: Dict[str, Any] = {"role": "assistant", "content": text}
        if tool_calls:
            message_obj["tool_calls"] = tool_calls

        return JSONResponse(
            {
                "id": completion_id,
                "object": "chat.completion",
                "created": created,
                "model": model_name,
                "num_loops": effective_loops,
                "loop_head_id": runtime.loop_head_id,
                "choices": [
                    {
                        "index": 0,
                        "message": message_obj,
                        "finish_reason": finish_reason,
                    }
                ],
                "usage": {
                    "prompt_tokens": prompt_tokens,
                    "completion_tokens": completion_tokens,
                    "total_tokens": prompt_tokens + completion_tokens,
                },
            }
        )

    return app


def parse_args(argv: Optional[Sequence[str]] = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Pivon MLX Loop Head OpenAI-compatible loopback server")
    parser.add_argument("--host", default="127.0.0.1", help="Loopback bind host (default: 127.0.0.1)")
    parser.add_argument("--port", type=int, default=8000, help="Port to listen on (default: 8000)")
    parser.add_argument("--model", required=True, help="Path to local base model directory")
    parser.add_argument("--loop-head-dir", required=True, help="Path to verified loop head directory")
    parser.add_argument("--api-key", default=None, help="Private Bearer token for loopback auth")
    parser.add_argument("--loop-head-id", default=None, help="Override advertised loop_head_id")
    return parser.parse_args(argv)


def main(argv: Optional[Sequence[str]] = None) -> int:
    args = parse_args(argv)
    try:
        host = validate_loopback_host(args.host)
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2

    runtime = load_loop_runtime(
        model_path=args.model,
        loop_head_dir=args.loop_head_dir,
        loop_head_id=args.loop_head_id,
    )
    app = create_app(runtime, api_key=args.api_key)

    import uvicorn

    uvicorn.run(app, host=host, port=args.port, log_level="warning")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
