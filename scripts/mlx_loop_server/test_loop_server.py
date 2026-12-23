"""Unit and contract tests for `scripts/mlx_loop_server/`.

Run with:
    /opt/homebrew/Cellar/omlx/0.8.0rc1/libexec/bin/python3.11 -m unittest discover -s scripts/mlx_loop_server -p "test_*.py"
"""

from __future__ import annotations

import json
import socket
import sys
import tempfile
import threading
import time
import unittest
import urllib.error
import urllib.request
from pathlib import Path
from types import SimpleNamespace
from typing import Any, Dict, List
from unittest import mock

SERVER_DIR = Path(__file__).resolve().parent
if str(SERVER_DIR) not in sys.path:
    sys.path.insert(0, str(SERVER_DIR))

import mlx.core as mx
import mlx.nn as nn

from mlx_vlm.models.base import create_attention_mask, create_ssm_mask
from mlx_vlm.models.lfm3.config import ModelConfig
from mlx_vlm.models.lfm3.language import LanguageModel
from mlx_vlm.tools import load_tool_module
from lfm3_mlx_loop import (
    LoadedLoopRuntime,
    LoopCoreConfig,
    MlxLfm3LoopCore,
    MlxLoopedRunner,
    _normalize_messages,
    clamp_num_loops,
)
from server import create_app, parse_args, validate_loopback_host


# ---------------------------------------------------------------------------
# Tiny MLX LFM3-like model & caches for fast deterministic testing
# ---------------------------------------------------------------------------


class TinyKVCache:
    def __init__(self) -> None:
        self.offset = 0
        self.keys: List[mx.array] = []
        self.values: List[mx.array] = []

    def update_and_fetch(self, k: mx.array, v: mx.array) -> tuple[mx.array, mx.array]:
        self.keys.append(k)
        self.values.append(v)
        self.offset += int(k.shape[2])
        return mx.concatenate(self.keys, axis=2), mx.concatenate(self.values, axis=2)


class TinyConvCache:
    def __init__(self) -> None:
        self.state: List[mx.array] = []

    def update(self, x: mx.array) -> mx.array:
        self.state.append(x)
        return x


class TinyAttn(nn.Module):
    def __init__(self, hidden: int) -> None:
        super().__init__()
        self.q_proj = nn.Linear(hidden, hidden, bias=False)
        self.k_proj = nn.Linear(hidden, hidden, bias=False)
        self.v_proj = nn.Linear(hidden, hidden, bias=False)
        self.o_proj = nn.Linear(hidden, hidden, bias=False)

    def __call__(self, x: mx.array, cache: Optional[TinyKVCache] = None) -> mx.array:
        b, s, d = x.shape
        q = self.q_proj(x).reshape(b, s, 1, d).transpose(0, 2, 1, 3)
        k = self.k_proj(x).reshape(b, s, 1, d).transpose(0, 2, 1, 3)
        v = self.v_proj(x).reshape(b, s, 1, d).transpose(0, 2, 1, 3)
        if cache is not None:
            k, v = cache.update_and_fetch(k, v)
        scores = (q @ k.transpose(0, 1, 3, 2)) / (d**0.5)
        attn = mx.softmax(scores, axis=-1) @ v
        return self.o_proj(attn.transpose(0, 2, 1, 3).reshape(b, s, d))


class TinyShortConv(nn.Module):
    def __init__(self, hidden: int) -> None:
        super().__init__()
        self.in_proj = nn.Linear(hidden, hidden, bias=False)
        self.out_proj = nn.Linear(hidden, hidden, bias=False)

    def __call__(self, x: mx.array, cache: Optional[TinyConvCache] = None) -> mx.array:
        h = self.in_proj(x)
        if cache is not None:
            cache.update(h)
        return self.out_proj(h)


class TinyMLP(nn.Module):
    def __init__(self, hidden: int, inter: int) -> None:
        super().__init__()
        self.w1 = nn.Linear(hidden, inter, bias=False)
        self.w3 = nn.Linear(hidden, inter, bias=False)
        self.w2 = nn.Linear(inter, hidden, bias=False)

    def __call__(self, x: mx.array) -> mx.array:
        return self.w2(nn.silu(self.w1(x)) * self.w3(x))


class TinyDecoderLayer(nn.Module):
    def __init__(self, hidden: int, inter: int, is_attn: bool) -> None:
        super().__init__()
        self.is_attention_layer = is_attn
        self.layer_type = "full_attention" if is_attn else "conv"
        if is_attn:
            self.self_attn = TinyAttn(hidden)
        else:
            self.conv = TinyShortConv(hidden)
        self.feed_forward = TinyMLP(hidden, inter)
        self.norm = nn.RMSNorm(hidden, eps=1e-5)

    def __call__(self, x: mx.array, mask: Any = None, cache: Any = None) -> mx.array:
        h = self.norm(x)
        h = self.self_attn(h, cache=cache) if self.is_attention_layer else self.conv(h, cache=cache)
        x = x + h
        return x + self.feed_forward(self.norm(x))


class TinyInnerModel(nn.Module):
    def __init__(self, vocab: int, hidden: int, inter: int, n_layers: int) -> None:
        super().__init__()
        self.embed_tokens = nn.Embedding(vocab, hidden)
        self.layers = [TinyDecoderLayer(hidden, inter, is_attn=(i % 2 == 1)) for i in range(n_layers)]
        self.embedding_norm = nn.RMSNorm(hidden, eps=1e-5)


class TinyLanguageModel(nn.Module):
    def __init__(self, vocab: int = 32, hidden: int = 16, inter: int = 24, n_layers: int = 6) -> None:
        super().__init__()
        self.config = SimpleNamespace(
            sliding_window=8,
            tie_word_embeddings=True,
            vocab_size=vocab,
            hidden_size=hidden,
        )
        self.model = TinyInnerModel(vocab, hidden, inter, n_layers)

    def make_cache(self) -> List[Any]:
        return [
            TinyKVCache() if layer.is_attention_layer else TinyConvCache()
            for layer in self.model.layers
        ]

    def __call__(self, inputs: mx.array, cache: Optional[List[Any]] = None) -> mx.array:
        h = self.model.embed_tokens(inputs)
        c_list = [None] * len(self.model.layers) if cache is None else cache
        for layer, c in zip(self.model.layers, c_list):
            h = layer(h, mask=None, cache=c)
        h = self.model.embedding_norm(h)
        return self.model.embed_tokens.as_linear(h)


def _save_tiny_loop_head(tmp_dir: Path, cfg: LoopCoreConfig) -> None:
    with (tmp_dir / "loop_core_config.json").open("w", encoding="utf-8") as f:
        json.dump(
            {
                "hidden_size": cfg.hidden_size,
                "intermediate_size": cfg.intermediate_size,
                "loop_start": cfg.loop_start,
                "loop_end": cfg.loop_end,
                "max_loops": cfg.max_loops,
                "dt_rank": cfg.dt_rank,
                "lora_rank": cfg.lora_rank,
                "lora_alpha": cfg.lora_alpha,
                "norm_eps": cfg.norm_eps,
            },
            f,
        )

    num_extra = cfg.max_loops - 1
    h = cfg.hidden_size
    inter = cfg.intermediate_size
    r = cfg.lora_rank
    mx.random.seed(42)

    tensors: Dict[str, mx.array] = {
        "bridge.step_emb.weight": (mx.random.normal((num_extra, h)) * 0.05).astype(mx.float16),
        "bridge.out_scale": mx.full((num_extra, h), 0.25, dtype=mx.float16),
        "bridge.out_norm.weight": mx.ones((h,), dtype=mx.float16),
        "bridge.entry_block.pre_norm.weight": mx.ones((h,), dtype=mx.float16),
        "bridge.entry_block.post_norm.weight": mx.ones((h,), dtype=mx.float16),
        "bridge.entry_block.gate_proj.weight": (mx.random.normal((inter, h)) * 0.05).astype(mx.float16),
        "bridge.entry_block.up_proj.weight": (mx.random.normal((inter, h)) * 0.05).astype(mx.float16),
        "bridge.entry_block.down_proj.weight": (mx.random.normal((h, inter)) * 0.05).astype(mx.float16),
        "bridge.entry_gate.A_log": mx.log(mx.arange(1, h + 1, dtype=mx.float32)).astype(mx.float16),
        "bridge.entry_gate.dt_input_proj.weight": (mx.random.normal((cfg.dt_rank, h)) * 0.05).astype(mx.float16),
        "bridge.entry_gate.delta_proj.weight": (mx.random.normal((h, cfg.dt_rank)) * 0.05).astype(mx.float16),
        "bridge.entry_gate.delta_proj.bias": mx.zeros((h,), dtype=mx.float16),
        "bridge.exit_head.weight": (mx.random.normal((1, h)) * 0.05).astype(mx.float16),
        "bridge.exit_head.bias": mx.full((1,), -1.0, dtype=mx.float16),
    }

    # Populate LoRA weights for all middle layers
    layer_targets = {
        0: ["conv.in_proj", "conv.out_proj", "feed_forward.w1", "feed_forward.w2", "feed_forward.w3"],
        1: ["self_attn.q_proj", "self_attn.o_proj", "feed_forward.w1", "feed_forward.w2", "feed_forward.w3"],
    }
    for layer_idx in range(cfg.loop_start, cfg.loop_end):
        for target in layer_targets[layer_idx % 2]:
            in_f = 24 if target == "feed_forward.w2" else h
            out_f = 24 if target in ("feed_forward.w1", "feed_forward.w3") else h
            tensors[f"lora.layer_{layer_idx}.{target}.lora_A"] = (mx.random.normal((r, in_f)) * 0.1).astype(mx.float16)
            tensors[f"lora.layer_{layer_idx}.{target}.lora_B"] = (mx.random.normal((out_f, r)) * 0.1).astype(mx.float16)
            step_mod = mx.stack([mx.full((r,), 1.0 + 0.5 * k) for k in range(num_extra)], axis=0).astype(mx.float16)
            tensors[f"lora.layer_{layer_idx}.{target}.step_mod"] = step_mod

    mx.save_safetensors(str(tmp_dir / "loop_core.safetensors"), tensors)


# ---------------------------------------------------------------------------
# Tests
# ---------------------------------------------------------------------------


class TestMlxLoopMathAndCache(unittest.TestCase):
    def setUp(self) -> None:
        mx.random.seed(7)
        self.cfg = LoopCoreConfig(
            hidden_size=16,
            intermediate_size=12,
            loop_start=2,
            loop_end=4,
            max_loops=4,
            dt_rank=4,
            lora_rank=4,
            lora_alpha=8.0,
            norm_eps=1e-5,
        )
        self.base_model = TinyLanguageModel(vocab=32, hidden=16, inter=24, n_layers=6)
        mx.eval(self.base_model.parameters())

        self.tmp = tempfile.TemporaryDirectory()
        self.lh_dir = Path(self.tmp.name)
        _save_tiny_loop_head(self.lh_dir, self.cfg)

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def test_num_loops_1_bit_exact_identity(self) -> None:
        prompt = mx.array([[1, 5, 9]], dtype=mx.int32)
        next_tok = mx.array([[12]], dtype=mx.int32)

        # Unwrapped base model baseline
        base_cache = self.base_model.make_cache()
        base_logits_1 = self.base_model(prompt, cache=base_cache)
        base_logits_2 = self.base_model(next_tok, cache=base_cache)
        mx.eval(base_logits_1, base_logits_2)

        # Wrapped with MlxLfm3LoopCore
        core = MlxLfm3LoopCore.from_pretrained(self.lh_dir, self.base_model)
        runner = MlxLoopedRunner(
            model=self.base_model,
            core=core,
            create_attention_mask_fn=lambda h, c, window_size=None: None,
            create_ssm_mask_fn=lambda h, c: None,
        )
        loop_cache = runner.make_loop_cache()
        loop_logits_1, loop_cache, steps_1 = runner.forward_step(prompt, cache=loop_cache, num_loops=1)
        loop_logits_2, loop_cache, steps_2 = runner.forward_step(next_tok, cache=loop_cache, num_loops=1)
        mx.eval(loop_logits_1, loop_logits_2)

        self.assertEqual(steps_1, 1)
        self.assertEqual(steps_2, 1)
        self.assertTrue(bool(mx.array_equal(base_logits_1, loop_logits_1).item()))
        self.assertTrue(bool(mx.array_equal(base_logits_2, loop_logits_2).item()))

    def test_num_loops_2_to_4_math_and_cache_isolation(self) -> None:
        core = MlxLfm3LoopCore.from_pretrained(self.lh_dir, self.base_model)
        runner = MlxLoopedRunner(
            model=self.base_model,
            core=core,
            create_attention_mask_fn=lambda h, c, window_size=None: None,
            create_ssm_mask_fn=lambda h, c: None,
        )
        tokens = mx.array([[2, 4, 6]], dtype=mx.int32)

        # Verify cache slot layout: 1 for prelude/coda, max_loops for middle layers
        c_layout = runner.make_loop_cache()
        self.assertEqual(len(c_layout[0]), 1)
        self.assertEqual(len(c_layout[1]), 1)
        self.assertEqual(len(c_layout[2]), 4)
        self.assertEqual(len(c_layout[3]), 4)
        self.assertEqual(len(c_layout[4]), 1)
        self.assertEqual(len(c_layout[5]), 1)

        outputs = {}
        caches = {}
        for k in (1, 2, 3, 4):
            c = runner.make_loop_cache()
            logits, c, steps = runner.forward_step(tokens, cache=c, num_loops=k)
            mx.eval(logits)
            self.assertEqual(steps, k)
            outputs[k] = logits
            caches[k] = c

        # Each loop depth produces distinct logits
        for a, b in ((1, 2), (2, 3), (3, 4)):
            diff = float(mx.max(mx.abs(outputs[a] - outputs[b])).item())
            self.assertGreater(diff, 1e-5, f"Expected num_loops={a} and {b} to differ")

        # Per-loop cache isolation: slot 0 in K=4 must match slot 0 in K=1 bit-for-bit,
        # while slots 1..3 in K=4 are populated and slot 1 in K=1 remains untouched.
        k1_slot0_conv = caches[1][2][0].state[0]
        k4_slot0_conv = caches[4][2][0].state[0]
        self.assertTrue(bool(mx.array_equal(k1_slot0_conv, k4_slot0_conv).item()))
        self.assertEqual(len(caches[1][2][1].state), 0)
        self.assertEqual(len(caches[4][2][1].state), 1)
        self.assertEqual(len(caches[4][3][2].keys), 1)
        self.assertEqual(len(caches[4][3][3].keys), 1)

    def test_clamp_num_loops(self) -> None:
        self.assertEqual(clamp_num_loops(None, 4), 1)
        self.assertEqual(clamp_num_loops(0, 4), 1)
        self.assertEqual(clamp_num_loops(-3, 4), 1)
        self.assertEqual(clamp_num_loops(2, 4), 2)
        self.assertEqual(clamp_num_loops(99, 4), 4)


class TestPromptReuse(unittest.TestCase):
    """Runs oMLX's own LFM3 layers, so every real cache type is rewound."""

    def setUp(self) -> None:
        mx.random.seed(3)
        kinds = ["conv", "full_attention", "conv", "sliding_attention", "full_attention", "sliding_attention"]
        model = LanguageModel(
            ModelConfig(
                hidden_size=32,
                intermediate_size=48,
                num_hidden_layers=6,
                num_attention_heads=4,
                num_key_value_heads=2,
                vocab_size=64,
                layer_types=kinds,
                sliding_window=8,
            )
        )
        cfg = LoopCoreConfig(hidden_size=32, intermediate_size=16, loop_start=2, loop_end=4, dt_rank=4)
        core = MlxLfm3LoopCore(cfg).attach_to_model(model)
        mx.eval(model.parameters(), core.parameters())
        self.new_runner = lambda: MlxLoopedRunner(model, core, create_attention_mask, create_ssm_mask)
        self.runner = self.new_runner()

    def ask(self, prompt: List[int], expected_reuse: int, num_loops: int = 4) -> List[int]:
        """Reply to `prompt`, which must match the reply of a runner with nothing saved."""
        stats: Dict[str, Any] = {}
        reply = list(self.runner.stream_generate(prompt, 12, num_loops, stats=stats))
        self.assertEqual(reply, list(self.new_runner().stream_generate(prompt, 12, num_loops)))
        self.assertEqual(stats["cached_tokens"], expected_reuse)
        return reply

    def test_reused_prompts_reply_like_fresh_ones(self) -> None:
        prompt = [(i * 7) % 61 for i in range(40)]
        reply = self.ask(prompt, 0)
        # The next message continues after the reply.
        longer = prompt + reply + [5, 9, 2]
        self.ask(longer, 52)
        # An edited reply goes back to the end of the first prompt, again and again.
        for edited in ([1, 2, 3], [4, 5]):
            self.ask(prompt + edited, 39)
        # The same prompt again, a background task at 1 loop, then another loop depth.
        self.ask(prompt, 39)
        self.ask([8] * 20, 0, num_loops=1)
        self.ask(prompt, 39)
        self.ask(prompt, 0, num_loops=2)
        # A change near the start leaves nothing to reuse.
        self.ask(prompt, 39, num_loops=2)
        self.ask([60] + prompt, 0, num_loops=2)

    def test_a_cancelled_reply_leaves_a_usable_prompt(self) -> None:
        prompt = [(i * 7) % 61 for i in range(40)]
        cancelled = self.runner.stream_generate(prompt, 12, 4)
        next(cancelled), next(cancelled)
        cancelled.close()
        self.ask(prompt + [3, 4], 39)


class _DummyTokenizer:
    def encode(self, text: str) -> List[int]:
        return [ord(c) for c in text]

    def decode(self, ids: List[int], skip_special_tokens: bool = True) -> str:
        return "".join(chr(i) for i in ids)


def _find_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


class TestLoopServerContract(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.api_key = "test-secret-loop-key"
        cls.recorded_loops: List[int] = []

        def fake_stream(
            prompt_ids: List[int],
            max_tokens: int = 512,
            num_loops: int = 1,
            temperature: float = 0.0,
            **_sampling: Any,
        ):
            cls.recorded_loops.append(num_loops)
            reply = f"loops={num_loops}"
            if "read a.txt" in "".join(map(chr, prompt_ids)):
                reply = "Reading.<tool_call>\n<function=read_file>\n<parameter=path>\na.txt\n</parameter>\n</function>\n</tool_call>"
            for ch in reply:
                yield ord(ch)

        runtime = LoadedLoopRuntime(
            backend="mlx",
            model_id="LFM3-1.7B-MLX-8bit",
            loop_head_id="lfm3-1.7b-loophead-preview",
            max_loops=4,
            loop_start=8,
            loop_end=16,
            tokenizer=_DummyTokenizer(),
            stream_fn=fake_stream,
            eos_token_ids=set(),
            tool_module=load_tool_module("qwen3_coder"),
        )
        app = create_app(runtime, api_key=cls.api_key)

        import uvicorn

        cls.port = _find_free_port()
        config = uvicorn.Config(app, host="127.0.0.1", port=cls.port, log_level="error")
        cls.server = uvicorn.Server(config)
        cls.thread = threading.Thread(target=cls.server.run, daemon=True)
        cls.thread.start()

        deadline = time.time() + 5.0
        while time.time() < deadline:
            try:
                with urllib.request.urlopen(f"http://127.0.0.1:{cls.port}/health", timeout=0.5) as resp:
                    if resp.status == 200:
                        break
            except Exception:
                time.sleep(0.05)

    @classmethod
    def tearDownClass(cls) -> None:
        cls.server.should_exit = True
        cls.thread.join(timeout=3.0)

    def _request(self, path: str, method: str = "GET", body: Any = None, token: Optional[str] = None):
        data = json.dumps(body).encode("utf-8") if body is not None else None
        headers = {"Content-Type": "application/json"}
        if token is not None:
            headers["Authorization"] = f"Bearer {token}"
        req = urllib.request.Request(
            f"http://127.0.0.1:{self.port}{path}", data=data, headers=headers, method=method
        )
        return urllib.request.urlopen(req, timeout=5.0)

    def test_cli_flags_and_loopback_validation(self) -> None:
        args = parse_args([
            "--host", "127.0.0.1",
            "--port", "8123",
            "--model", "/tmp/model",
            "--loop-head-dir", "/tmp/lh",
            "--api-key", "abc",
        ])
        self.assertEqual(args.host, "127.0.0.1")
        self.assertEqual(args.port, 8123)
        self.assertEqual(args.model, "/tmp/model")
        self.assertEqual(args.loop_head_dir, "/tmp/lh")
        self.assertEqual(args.api_key, "abc")

        self.assertEqual(validate_loopback_host("127.0.0.1"), "127.0.0.1")
        with self.assertRaises(ValueError):
            validate_loopback_host("0.0.0.0")

    def test_health_props_models_and_auth(self) -> None:
        with self._request("/health") as resp:
            self.assertEqual(resp.status, 200)
            health = json.loads(resp.read().decode("utf-8"))
        self.assertTrue(health["loop_head"])
        self.assertEqual(health["max_loops"], 4)
        self.assertEqual(health["loop_head_id"], "lfm3-1.7b-loophead-preview")

        # Unauthenticated / wrong token rejected with 401
        for path in ("/props", "/v1/models"):
            with self.assertRaises(urllib.error.HTTPError) as ctx:
                self._request(path)
            self.assertEqual(ctx.exception.code, 401)
            with self.assertRaises(urllib.error.HTTPError) as ctx2:
                self._request(path, token="wrong-key")
            self.assertEqual(ctx2.exception.code, 401)

        with self._request("/props", token=self.api_key) as resp:
            props = json.loads(resp.read().decode("utf-8"))
        self.assertTrue(props["loop_head"])
        self.assertEqual(props["max_loops"], 4)
        self.assertEqual(props["loop_head_id"], "lfm3-1.7b-loophead-preview")

        with self._request("/v1/models", token=self.api_key) as resp:
            models = json.loads(resp.read().decode("utf-8"))
        self.assertTrue(models["data"][0]["loop_head"])
        self.assertEqual(models["data"][0]["max_loops"], 4)

    def test_chat_completions_non_streaming_and_clamping(self) -> None:
        payload = {
            "model": "LFM3-1.7B-MLX-8bit",
            "messages": [{"role": "user", "content": "hi"}],
            "num_loops": 99,
            "stream": False,
        }
        with self._request("/v1/chat/completions", method="POST", body=payload, token=self.api_key) as resp:
            self.assertEqual(resp.status, 200)
            data = json.loads(resp.read().decode("utf-8"))
        self.assertEqual(data["num_loops"], 4)
        self.assertEqual(data["choices"][0]["message"]["content"], "loops=4")

    def test_chat_completions_sse_streaming(self) -> None:
        payload = {
            "model": "LFM3-1.7B-MLX-8bit",
            "messages": [{"role": "user", "content": "hi"}],
            "num_loops": 2,
            "stream": True,
        }
        with self._request("/v1/chat/completions", method="POST", body=payload, token=self.api_key) as resp:
            self.assertEqual(resp.status, 200)
            self.assertIn("text/event-stream", resp.headers.get("Content-Type", ""))
            raw = resp.read().decode("utf-8")

        events = [line for line in raw.splitlines() if line.startswith("data: ")]
        self.assertGreaterEqual(len(events), 3)
        self.assertEqual(events[-1], "data: [DONE]")
        content_parts = []
        for ev in events[:-1]:
            obj = json.loads(ev[len("data: "):])
            delta = obj["choices"][0]["delta"]
            if "content" in delta:
                content_parts.append(delta["content"])
        self.assertEqual("".join(content_parts), "loops=2")

    def test_tool_calls_in_the_models_own_format(self) -> None:
        payload = {
            "messages": [{"role": "user", "content": "read a.txt"}],
            "tools": [{"type": "function", "function": {"name": "read_file", "parameters": {}}}],
        }
        for stream in (False, True):
            with self._request(
                "/v1/chat/completions", method="POST", body={**payload, "stream": stream}, token=self.api_key
            ) as resp:
                raw = resp.read().decode("utf-8")
            if stream:
                chunks = [json.loads(line[6:]) for line in raw.splitlines() if line.startswith("data: {")]
                parts = [c["choices"][0]["delta"] for c in chunks]
            else:
                parts = [json.loads(raw)["choices"][0]["message"]]
            self.assertEqual("".join(p.get("content", "") for p in parts), "Reading.")
            calls = [call for p in parts for call in p.get("tool_calls", [])]
            self.assertEqual(
                [call["function"] for call in calls],
                [{"name": "read_file", "arguments": '{"path": "a.txt"}'}],
            )

    def test_thinking_opened_by_the_prompt_is_marked_in_the_reply(self) -> None:
        for prompt, expected in (("solve <think>\n", "<think>loops=1"), ("solve <think></think>", "loops=1")):
            for stream in (False, True):
                body = {"messages": [{"role": "user", "content": prompt}], "stream": stream}
                with mock.patch.object(
                    LoadedLoopRuntime, "format_chat_prompt", lambda *_a, **_k: [ord(c) for c in prompt]
                ), self._request("/v1/chat/completions", method="POST", body=body, token=self.api_key) as resp:
                    raw = resp.read().decode("utf-8")
                if stream:
                    chunks = [json.loads(line[6:]) for line in raw.splitlines() if line.startswith("data: {")]
                    parts = [c["choices"][0]["delta"] for c in chunks]
                else:
                    parts = [json.loads(raw)["choices"][0]["message"]]
                self.assertEqual("".join(p.get("content", "") for p in parts), expected)

    def test_history_tool_arguments_reach_the_template_as_a_mapping(self) -> None:
        call = {"id": "c", "type": "function", "function": {"name": "read_file", "arguments": '{"path": "a.txt"}'}}
        normalized = _normalize_messages([{"role": "assistant", "content": "", "tool_calls": [call]}])
        self.assertEqual(normalized[0]["tool_calls"][0]["function"]["arguments"], {"path": "a.txt"})


if __name__ == "__main__":
    unittest.main()
