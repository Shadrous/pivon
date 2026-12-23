"""MLX & PyTorch runtime for Pivon LFM3 Loop Heads (v0.3).

Implements the exact math of `lfm3_loop_core.py`:
- `EntryAlignmentBlock` + `SelectiveGate` + `step_emb` + `out_norm` + `out_scale`
- Loop-conditioned rank-8 LoRA with per-loop `step_mod` on middle layers
- Bit-exact `num_loops=1` identity (LoRA bypassed when `active_extra_idx == -1`)
- Per-loop KV + ShortConv cache slots: `cache[layer_idx][loop_idx]`
"""

from __future__ import annotations

import copy
import json
import math
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable, Dict, Iterator, List, Optional, Tuple

TARGET_MODULES: Tuple[str, ...] = (
    "self_attn.q_proj",
    "self_attn.o_proj",
    "conv.in_proj",
    "conv.out_proj",
    "feed_forward.w1",
    "feed_forward.w2",
    "feed_forward.w3",
)


@dataclass(frozen=True)
class LoopCoreConfig:
    hidden_size: int = 2048
    intermediate_size: int = 512
    loop_start: int = 8
    loop_end: int = 16
    max_loops: int = 4
    dt_rank: int = 128
    lora_rank: int = 8
    lora_alpha: float = 16.0
    norm_eps: float = 1e-5

    @classmethod
    def from_dir(cls, loop_head_dir: Path) -> "LoopCoreConfig":
        cfg_path = loop_head_dir / "loop_core_config.json"
        with cfg_path.open("r", encoding="utf-8") as f:
            raw = json.load(f)
        return cls(
            hidden_size=int(raw["hidden_size"]),
            intermediate_size=int(raw["intermediate_size"]),
            loop_start=int(raw["loop_start"]),
            loop_end=int(raw["loop_end"]),
            max_loops=int(raw["max_loops"]),
            dt_rank=int(raw["dt_rank"]),
            lora_rank=int(raw["lora_rank"]),
            lora_alpha=float(raw["lora_alpha"]),
            norm_eps=float(raw["norm_eps"]),
        )


def _get_parent_and_attr(root: Any, dotted: str) -> Tuple[Optional[Any], Optional[str]]:
    parts = dotted.split(".")
    parent = root
    for p in parts[:-1]:
        if not hasattr(parent, p):
            return None, None
        parent = getattr(parent, p)
    return parent, parts[-1]


def clamp_num_loops(num_loops: Optional[int], max_loops: int) -> int:
    if num_loops is None:
        return 1
    return max(1, min(int(num_loops), max_loops))


# ---------------------------------------------------------------------------
# MLX implementation (Apple Silicon)
# ---------------------------------------------------------------------------

try:
    import mlx.core as mx
    import mlx.nn as nn
    from mlx_vlm.models.cache import KVCache

    MLX_AVAILABLE = True
except ImportError:
    mx = None  # type: ignore[assignment]
    nn = None  # type: ignore[assignment]
    MLX_AVAILABLE = False


if MLX_AVAILABLE:

    class MlxRMSNorm(nn.Module):
        def __init__(self, hidden_size: int, eps: float = 1e-5):
            super().__init__()
            self.weight = mx.ones((hidden_size,), dtype=mx.float32)
            self.eps = eps

        def __call__(self, x: mx.array) -> mx.array:
            orig_dtype = x.dtype
            x_fp32 = x.astype(mx.float32)
            var = mx.mean(x_fp32 * x_fp32, axis=-1, keepdims=True)
            out = self.weight.astype(mx.float32) * x_fp32 * mx.rsqrt(var + self.eps)
            return out.astype(orig_dtype)

    class MlxSelectiveGate(nn.Module):
        """Mamba-style ZOH input-dependent selective gate."""

        def __init__(self, hidden_size: int, dt_rank: int = 128):
            super().__init__()
            self.dt_rank = dt_rank
            self.dt_input_proj = nn.Linear(hidden_size, dt_rank, bias=False)
            self.delta_proj = nn.Linear(dt_rank, hidden_size, bias=True)
            self.A_log = mx.log(mx.arange(1, hidden_size + 1, dtype=mx.float32))

        def __call__(self, h_new: mx.array, h_anchor: mx.array) -> mx.array:
            orig_dtype = h_new.dtype
            h_n = h_new.astype(mx.float32)
            h_a = h_anchor.astype(mx.float32)
            dt_in = self.dt_input_proj(h_n - h_a).astype(mx.float32)
            delta = nn.softplus(self.delta_proj(dt_in).astype(mx.float32))
            A_bar = mx.exp(delta * (-mx.exp(self.A_log.astype(mx.float32))))
            return (A_bar * h_n + (1.0 - A_bar) * h_a).astype(orig_dtype)

    class MlxEntryAlignmentBlock(nn.Module):
        def __init__(self, hidden_size: int, intermediate_size: int = 512, norm_eps: float = 1e-5):
            super().__init__()
            self.pre_norm = MlxRMSNorm(hidden_size, eps=norm_eps)
            self.post_norm = MlxRMSNorm(hidden_size, eps=norm_eps)
            self.gate_proj = nn.Linear(hidden_size, intermediate_size, bias=False)
            self.up_proj = nn.Linear(hidden_size, intermediate_size, bias=False)
            self.down_proj = nn.Linear(intermediate_size, hidden_size, bias=False)

        def __call__(self, h: mx.array, step_emb: mx.array) -> mx.array:
            x = self.pre_norm(h + step_emb)
            act = nn.silu(self.gate_proj(x)) * self.up_proj(x)
            return h + self.post_norm(self.down_proj(act))

    class MlxLoopLoRALinear(nn.Module):
        """Wraps an MLX Linear or QuantizedLinear with loop-conditioned LoRA.

        When `active_extra_idx < 0`, returns `self.base_linear(x)` untouched
        for bit-exact `num_loops=1` identity.
        """

        def __init__(
            self,
            base_linear: Any,
            rank: int = 8,
            alpha: float = 16.0,
            num_extra: int = 3,
        ):
            super().__init__()
            self.base_linear = base_linear
            self.rank = rank
            self.scale = alpha / float(rank)
            self.active_extra_idx: int = -1

            # Infer shapes from base_linear weight (supports Linear & QuantizedLinear)
            out_f = int(base_linear.weight.shape[0])
            if hasattr(base_linear, "group_size") and hasattr(base_linear, "bits"):
                in_f = int(base_linear.weight.shape[1]) * (32 // int(base_linear.bits))
            else:
                in_f = int(base_linear.weight.shape[1])

            self.lora_A = mx.zeros((rank, in_f), dtype=mx.float32)
            self.lora_B = mx.zeros((out_f, rank), dtype=mx.float32)
            self.step_mod = mx.ones((num_extra, rank), dtype=mx.float32)

        def __call__(self, x: mx.array) -> mx.array:
            base_out = self.base_linear(x)
            if self.active_extra_idx < 0:
                return base_out
            x_f = x.astype(mx.float32)
            h = x_f @ self.lora_A.astype(mx.float32).T
            h = h * self.step_mod[self.active_extra_idx].astype(mx.float32).reshape(1, 1, -1)
            delta = (h @ self.lora_B.astype(mx.float32).T) * self.scale
            return base_out + delta.astype(base_out.dtype)

    class MlxLfm3LoopCore(nn.Module):
        """MLX implementation of Lfm3LoopCore v0.3."""

        def __init__(self, cfg: LoopCoreConfig):
            super().__init__()
            self.cfg = cfg
            self.loop_start = cfg.loop_start
            self.loop_end = cfg.loop_end
            self.max_loops = cfg.max_loops
            self.num_extra = cfg.max_loops - 1

            self.step_emb = mx.zeros((self.num_extra, cfg.hidden_size), dtype=mx.float32)
            self.entry_block = MlxEntryAlignmentBlock(
                cfg.hidden_size, cfg.intermediate_size, norm_eps=cfg.norm_eps
            )
            self.entry_gate = MlxSelectiveGate(cfg.hidden_size, dt_rank=cfg.dt_rank)
            self.out_norm = MlxRMSNorm(cfg.hidden_size, eps=cfg.norm_eps)
            self.out_scale = mx.full((self.num_extra, cfg.hidden_size), 0.15, dtype=mx.float32)
            self.exit_head = nn.Linear(cfg.hidden_size, 1, bias=True)
            self.lora_modules: Dict[str, MlxLoopLoRALinear] = {}

        def attach_to_model(self, lang_model: Any) -> "MlxLfm3LoopCore":
            layers = lang_model.model.layers
            injected: Dict[str, MlxLoopLoRALinear] = {}
            for layer_idx in range(self.loop_start, self.loop_end):
                layer = layers[layer_idx]
                for target in TARGET_MODULES:
                    parent, attr = _get_parent_and_attr(layer, target)
                    if parent is None or not hasattr(parent, attr):
                        continue
                    orig = getattr(parent, attr)
                    if isinstance(orig, MlxLoopLoRALinear):
                        orig = orig.base_linear
                    wrapped = MlxLoopLoRALinear(
                        orig,
                        rank=self.cfg.lora_rank,
                        alpha=self.cfg.lora_alpha,
                        num_extra=self.num_extra,
                    )
                    setattr(parent, attr, wrapped)
                    injected[f"layer_{layer_idx}.{target}"] = wrapped
            self.lora_modules = injected
            return self

        def set_active_extra_idx(self, extra_idx: int) -> None:
            for mod in self.lora_modules.values():
                mod.active_extra_idx = extra_idx

        def prepare_loop_input(
            self, h_prev: mx.array, h_prelude: mx.array, extra_idx: int
        ) -> mx.array:
            s_emb = self.step_emb[extra_idx].astype(mx.float32).reshape(1, 1, -1)
            h_aligned = self.entry_block(h_prev.astype(mx.float32), s_emb)
            return self.entry_gate(h_aligned, h_prelude.astype(mx.float32)).astype(h_prev.dtype)

        def merge_loop_output(
            self, h_prev: mx.array, h_core: mx.array, extra_idx: int
        ) -> Tuple[mx.array, mx.array]:
            delta = self.out_norm(h_core.astype(mx.float32) - h_prev.astype(mx.float32))
            scale = self.out_scale[extra_idx].astype(mx.float32).reshape(1, 1, -1)
            h_next = (h_prev.astype(mx.float32) + scale * delta).astype(h_prev.dtype)
            exit_logit = self.exit_head(h_next.astype(mx.float32)).squeeze(-1)
            return h_next, exit_logit

        @classmethod
        def from_pretrained(cls, loop_head_dir: Path, lang_model: Any) -> "MlxLfm3LoopCore":
            cfg = LoopCoreConfig.from_dir(loop_head_dir)
            core = cls(cfg)
            core.attach_to_model(lang_model)

            weights = mx.load(str(loop_head_dir / "loop_core.safetensors"))
            core.step_emb = weights["bridge.step_emb.weight"].astype(mx.float32)
            core.out_scale = weights["bridge.out_scale"].astype(mx.float32)
            core.out_norm.weight = weights["bridge.out_norm.weight"].astype(mx.float32)

            core.entry_block.pre_norm.weight = weights["bridge.entry_block.pre_norm.weight"].astype(mx.float32)
            core.entry_block.post_norm.weight = weights["bridge.entry_block.post_norm.weight"].astype(mx.float32)
            core.entry_block.gate_proj.weight = weights["bridge.entry_block.gate_proj.weight"].astype(mx.float32)
            core.entry_block.up_proj.weight = weights["bridge.entry_block.up_proj.weight"].astype(mx.float32)
            core.entry_block.down_proj.weight = weights["bridge.entry_block.down_proj.weight"].astype(mx.float32)

            core.entry_gate.A_log = weights["bridge.entry_gate.A_log"].astype(mx.float32)
            core.entry_gate.dt_input_proj.weight = weights["bridge.entry_gate.dt_input_proj.weight"].astype(mx.float32)
            core.entry_gate.delta_proj.weight = weights["bridge.entry_gate.delta_proj.weight"].astype(mx.float32)
            core.entry_gate.delta_proj.bias = weights["bridge.entry_gate.delta_proj.bias"].astype(mx.float32)

            core.exit_head.weight = weights["bridge.exit_head.weight"].astype(mx.float32)
            core.exit_head.bias = weights["bridge.exit_head.bias"].astype(mx.float32)

            for name, mod in core.lora_modules.items():
                mod.lora_A = weights[f"lora.{name}.lora_A"].astype(mx.float32)
                mod.lora_B = weights[f"lora.{name}.lora_B"].astype(mx.float32)
                mod.step_mod = weights[f"lora.{name}.step_mod"].astype(mx.float32)

            mx.eval(core.parameters())
            return core


def _unwrap_language_model(model: Any) -> Any:
    return model.language_model if hasattr(model, "language_model") else model


PREFILL_CHUNK = 512
MAX_CHECKPOINTS = 8


@dataclass
class _SavedPrompt:
    """The last chat's cache, so its next request only runs the new tokens.

    Full-attention slots can be cut back to any position. Sliding-window and
    ShortConv slots cannot, so `checkpoints` holds `(position, copies of them)`.
    """

    num_loops: int
    cache: List[List[Any]]
    tokens: List[int] = field(default_factory=list)
    checkpoints: List[Tuple[int, List[List[Any]]]] = field(default_factory=list)

    def checkpoint(self, tokens: List[int]) -> None:
        kept = [[None if isinstance(c, KVCache) else copy.deepcopy(c) for c in slots] for slots in self.cache]
        mx.eval([c.state for slots in kept for c in slots if c is not None])
        self.tokens = tokens
        self.checkpoints = [*self.checkpoints, (len(tokens), kept)][-MAX_CHECKPOINTS:]

    def rewind(self, prompt_ids: List[int]) -> int:
        """Return to the last checkpoint that `prompt_ids` starts with; 0 if none."""
        shared = 0
        # At least one prompt token has to run to produce logits.
        for old, new in zip(self.tokens, prompt_ids[:-1]):
            if old != new:
                break
            shared += 1
        self.checkpoints = [c for c in self.checkpoints if c[0] <= shared]
        if not self.checkpoints:
            return 0
        position, kept = self.checkpoints[-1]
        for slots, copies in zip(self.cache, kept):
            for k, saved in enumerate(copies):
                if saved is None:
                    slots[k].offset = min(slots[k].offset, position)
                else:
                    slots[k] = copy.deepcopy(saved)
        return position


class MlxLoopedRunner:
    """Autoregressive MLX runner with per-loop KV + ShortConv cache slots."""

    def __init__(
        self,
        model: Any,
        core: "MlxLfm3LoopCore",
        create_attention_mask_fn: Callable[..., Any],
        create_ssm_mask_fn: Callable[..., Any],
    ):
        self.model = model
        self.lang_model = _unwrap_language_model(model)
        self.core = core
        self._create_attention_mask = create_attention_mask_fn
        self._create_ssm_mask = create_ssm_mask_fn
        self._saved: Optional[_SavedPrompt] = None

    def make_loop_cache(self) -> List[List[Any]]:
        """Allocate `cache[layer_idx][loop_idx]` slots.

        - Prelude (`0..loop_start`) & coda (`loop_end..N`): 1 slot `[c]`.
        - Middle (`loop_start..loop_end`): `max_loops` independent slots
          where slot `0` is the base pass (`K=1`) and slots `1..max_loops-1`
          are for extra loop iterations `t >= 2`.
        """
        base_caches = [self.lang_model.make_cache() for _ in range(self.core.max_loops)]
        n_layers = len(self.lang_model.model.layers)
        ls, le = self.core.loop_start, self.core.loop_end
        layered: List[List[Any]] = []
        for layer_idx in range(n_layers):
            if ls <= layer_idx < le:
                layered.append([base_caches[k][layer_idx] for k in range(self.core.max_loops)])
            else:
                layered.append([base_caches[0][layer_idx]])
        return layered

    def _layer_mask(self, h: mx.array, layer: Any, cache_slot: Any) -> Any:
        if layer.is_attention_layer:
            window = (
                self.lang_model.config.sliding_window
                if layer.layer_type == "sliding_attention"
                else None
            )
            return self._create_attention_mask(h, cache_slot, window_size=window)
        return self._create_ssm_mask(h, cache_slot)

    def _run_layer_range(
        self,
        h: mx.array,
        layer_range: range,
        cache: List[List[Any]],
        loop_slot: int,
        extra_idx: int,
    ) -> mx.array:
        self.core.set_active_extra_idx(extra_idx)
        layers = self.lang_model.model.layers
        for i in layer_range:
            layer = layers[i]
            c = cache[i][loop_slot] if len(cache[i]) > 1 else cache[i][0]
            mask = self._layer_mask(h, layer, c)
            h = layer(h, mask=mask, cache=c)
        return h

    def forward_step(
        self,
        input_ids: mx.array,
        cache: Optional[List[List[Any]]] = None,
        num_loops: int = 1,
        exit_threshold: Optional[float] = None,
    ) -> Tuple[mx.array, List[List[Any]], int]:
        if cache is None:
            cache = self.make_loop_cache()

        T = clamp_num_loops(num_loops, self.core.max_loops)
        m = self.lang_model.model
        ls, le = self.core.loop_start, self.core.loop_end
        n_layers = len(m.layers)

        # Prelude (0..loop_start)
        h_in = m.embed_tokens(input_ids)
        h_prelude = self._run_layer_range(h_in, range(0, ls), cache, loop_slot=0, extra_idx=-1)

        # Loop 1 (K=1): bit-exact base model (LoRA disabled, slot 0)
        h = self._run_layer_range(h_prelude, range(ls, le), cache, loop_slot=0, extra_idx=-1)
        steps_used = 1

        if T > 1:
            cum_halt = None
            for extra_idx in range(T - 1):
                h_loop_in = self.core.prepare_loop_input(h, h_prelude, extra_idx)
                h_core = self._run_layer_range(
                    h_loop_in,
                    range(ls, le),
                    cache,
                    loop_slot=extra_idx + 1,
                    extra_idx=extra_idx,
                )
                h, exit_logit = self.core.merge_loop_output(h, h_core, extra_idx)
                steps_used += 1
                if exit_threshold is not None:
                    p_t = mx.sigmoid(exit_logit)
                    cum_halt = p_t if cum_halt is None else (cum_halt + (1.0 - cum_halt) * p_t)
                    if float(mx.mean(cum_halt[:, -1]).item()) >= exit_threshold:
                        break
            self.core.set_active_extra_idx(-1)

        # Coda (loop_end..n_layers) + norm + lm_head
        h_coda = self._run_layer_range(h, range(le, n_layers), cache, loop_slot=0, extra_idx=-1)
        h_final = m.embedding_norm(h_coda)
        logits = (
            m.embed_tokens.as_linear(h_final)
            if self.lang_model.config.tie_word_embeddings
            else self.lang_model.lm_head(h_final)
        )
        return logits, cache, steps_used

    def stream_generate(
        self,
        prompt_ids: List[int],
        max_tokens: int = 512,
        num_loops: int = 1,
        temperature: float = 0.0,
        top_p: float = 1.0,
        top_k: int = 0,
        min_p: float = 0.0,
        repetition_penalty: float = 1.0,
        presence_penalty: float = 0.0,
        eos_token_ids: Optional[set[int]] = None,
        exit_threshold: Optional[float] = None,
        stats: Optional[Dict[str, Any]] = None,
    ) -> Iterator[int]:
        # Pivon's background tasks run at 1 loop; they must not replace the chat.
        reusable = num_loops > 1 and exit_threshold is None
        run, reused = None, 0
        if reusable:
            run, self._saved = self._saved, None
            if run is not None and run.num_loops == num_loops:
                reused = run.rewind(prompt_ids)
        if not reused:
            run = _SavedPrompt(num_loops, self.make_loop_cache())
        if stats is not None:
            stats["cached_tokens"] = reused
        cache = run.cache

        last = len(prompt_ids) - 1
        for start in range(reused, last, PREFILL_CHUNK):
            chunk = mx.array([prompt_ids[start : min(start + PREFILL_CHUNK, last)]], dtype=mx.int32)
            self.forward_step(chunk, cache=cache, num_loops=num_loops, exit_threshold=exit_threshold)
            mx.eval([c.state for slots in cache for c in slots])
        if reusable:
            if reused < last:
                run.checkpoint(prompt_ids[:last])
            self._saved = run
        logits, cache, _ = self.forward_step(
            mx.array([prompt_ids[last:]], dtype=mx.int32),
            cache=cache,
            num_loops=num_loops,
            exit_threshold=exit_threshold,
        )
        generated_ids: List[int] = []
        next_tok = _sample_mlx(
            logits[:, -1, :],
            temperature=temperature,
            top_p=top_p,
            top_k=top_k,
            min_p=min_p,
            repetition_penalty=repetition_penalty,
            presence_penalty=presence_penalty,
            generated_ids=generated_ids,
        )
        mx.eval(next_tok)

        for _ in range(max_tokens):
            tok_id = int(next_tok.item())
            if eos_token_ids and tok_id in eos_token_ids:
                break
            generated_ids.append(tok_id)
            yield tok_id
            logits, cache, _ = self.forward_step(
                next_tok.reshape(1, 1),
                cache=cache,
                num_loops=num_loops,
                exit_threshold=exit_threshold,
            )
            next_tok = _sample_mlx(
                logits[:, -1, :],
                temperature=temperature,
                top_p=top_p,
                top_k=top_k,
                min_p=min_p,
                repetition_penalty=repetition_penalty,
                presence_penalty=presence_penalty,
                generated_ids=generated_ids,
            )
            mx.eval(next_tok)
        if reusable:
            run.checkpoint(prompt_ids + generated_ids)


def _sample_mlx(
    logits: "mx.array",
    temperature: float = 0.0,
    top_p: float = 1.0,
    top_k: int = 0,
    min_p: float = 0.0,
    repetition_penalty: float = 1.0,
    presence_penalty: float = 0.0,
    generated_ids: Optional[List[int]] = None,
) -> "mx.array":
    logits = logits.astype(mx.float32)
    if generated_ids and (repetition_penalty != 1.0 or presence_penalty != 0.0):
        seen = sorted(set(generated_ids))
        idx = mx.array(seen, dtype=mx.int32)
        vals = logits[:, idx]
        if repetition_penalty != 1.0:
            vals = mx.where(vals > 0, vals / float(repetition_penalty), vals * float(repetition_penalty))
        if presence_penalty != 0.0:
            vals = vals - float(presence_penalty)
        # Scatter adjusted values back into logits
        logits_np = list(logits.tolist()[0])
        for tok, val in zip(seen, vals.tolist()[0]):
            logits_np[tok] = val
        logits = mx.array([logits_np], dtype=mx.float32)

    if temperature <= 0.0:
        return mx.argmax(logits, axis=-1)

    scaled = logits / float(temperature)
    if top_k and top_k > 0:
        vocab_size = scaled.shape[-1]
        k = min(int(top_k), vocab_size)
        if k < vocab_size:
            top_vals = mx.topk(scaled, k=k, axis=-1)
            kth = top_vals[:, -1:]
            scaled = mx.where(scaled < kth, -1e9, scaled)

    probs = mx.softmax(scaled, axis=-1)
    if min_p > 0.0:
        max_prob = mx.max(probs, axis=-1, keepdims=True)
        probs = mx.where(probs < (max_prob * float(min_p)), mx.zeros_like(probs), probs)
    if 0.0 < top_p < 1.0:
        sorted_indices = mx.argsort(-probs, axis=-1)
        sorted_probs = mx.take_along_axis(probs, sorted_indices, axis=-1)
        cum_probs = mx.cumsum(sorted_probs, axis=-1)
        mask = (cum_probs - sorted_probs) > top_p
        sorted_probs = mx.where(mask, mx.zeros_like(sorted_probs), sorted_probs)
        sorted_probs = sorted_probs / mx.maximum(mx.sum(sorted_probs, axis=-1, keepdims=True), 1e-12)
        picked = mx.random.categorical(mx.log(mx.maximum(sorted_probs, 1e-12)), axis=-1)
        return mx.take_along_axis(sorted_indices, picked[:, None], axis=-1).squeeze(-1)

    probs_sum = mx.sum(probs, axis=-1, keepdims=True)
    probs = probs / mx.maximum(probs_sum, 1e-12)
    return mx.random.categorical(mx.log(mx.maximum(probs, 1e-12)), axis=-1)


# ---------------------------------------------------------------------------
# Runtime Loader (MLX on Apple Silicon)
# ---------------------------------------------------------------------------

def _normalize_messages(messages: List[Dict[str, Any]]) -> List[Dict[str, Any]]:
    normalized: List[Dict[str, Any]] = []
    for msg in messages:
        entry = dict(msg)
        content = entry.get("content")
        if isinstance(content, list):
            text_parts: List[str] = []
            for part in content:
                if isinstance(part, dict) and part.get("type") == "text":
                    text_parts.append(str(part.get("text", "")))
                elif isinstance(part, str):
                    text_parts.append(part)
            entry["content"] = "\n".join(text_parts)
        elif content is None:
            entry["content"] = ""
        if entry.get("tool_calls"):
            # OpenAI sends arguments as a JSON string; chat templates iterate a mapping.
            entry["tool_calls"] = [
                {**call, "function": {**call["function"], "arguments": json.loads(call["function"]["arguments"])}}
                for call in entry["tool_calls"]
            ]
        normalized.append(entry)
    return normalized


class LoadedLoopRuntime:
    """Unified interface exposed to `server.py`."""

    def __init__(
        self,
        backend: str,
        model_id: str,
        loop_head_id: str,
        max_loops: int,
        loop_start: int,
        loop_end: int,
        tokenizer: Any,
        stream_fn: Callable[..., Iterator[int]],
        eos_token_ids: set[int],
        tool_module: Optional[Any] = None,
    ):
        self.backend = backend
        self.model_id = model_id
        self.loop_head_id = loop_head_id
        self.max_loops = max_loops
        self.loop_start = loop_start
        self.loop_end = loop_end
        self.tokenizer = tokenizer
        self._stream_fn = stream_fn
        self.eos_token_ids = eos_token_ids
        self.tool_module = tool_module

    def parse_tool_calls(
        self, text: str, tools: Optional[List[Dict[str, Any]]]
    ) -> Tuple[str, List[Dict[str, Any]]]:
        """Return the text without its tool calls, and the calls in OpenAI shape."""
        if not tools or self.tool_module is None:
            return text, []
        from mlx_vlm.tools import process_tool_calls

        result = process_tool_calls(text, self.tool_module, tools)
        return (result.remaining_text, result.calls) if result.calls else (text, [])

    def format_chat_prompt(
        self,
        messages: List[Dict[str, Any]],
        tools: Optional[List[Dict[str, Any]]] = None,
        enable_thinking: Optional[bool] = None,
    ) -> List[int]:
        norm_messages = _normalize_messages(messages)
        if hasattr(self.tokenizer, "apply_chat_template"):
            kwargs: Dict[str, Any] = {"tokenize": False, "add_generation_prompt": True}
            if tools:
                kwargs["tools"] = tools
            if enable_thinking is not None:
                kwargs["enable_thinking"] = bool(enable_thinking)
            try:
                rendered = self.tokenizer.apply_chat_template(norm_messages, **kwargs)
            except TypeError:
                kwargs.pop("enable_thinking", None)
                try:
                    rendered = self.tokenizer.apply_chat_template(norm_messages, **kwargs)
                except TypeError:
                    kwargs.pop("tools", None)
                    rendered = self.tokenizer.apply_chat_template(norm_messages, **kwargs)
            return list(self.tokenizer.encode(rendered))
        parts = [f"{m.get('role', 'user')}: {m.get('content', '')}" for m in norm_messages]
        parts.append("assistant:")
        return list(self.tokenizer.encode("\n".join(parts)))

    def stream_tokens(
        self,
        messages: List[Dict[str, Any]],
        max_tokens: int = 512,
        num_loops: int = 1,
        temperature: float = 0.0,
        top_p: float = 1.0,
        top_k: int = 0,
        min_p: float = 0.0,
        repetition_penalty: float = 1.0,
        presence_penalty: float = 0.0,
        tools: Optional[List[Dict[str, Any]]] = None,
        enable_thinking: Optional[bool] = None,
        stats: Optional[Dict[str, Any]] = None,
    ) -> Tuple[int, int, Iterator[str]]:
        prompt_ids = self.format_chat_prompt(
            messages,
            tools=tools,
            enable_thinking=enable_thinking,
        )
        effective_loops = clamp_num_loops(num_loops, self.max_loops)
        state = stats if stats is not None else {}
        state["completion_tokens"] = 0
        state["hit_max_tokens"] = False
        # Some templates open the thinking block in the prompt, so the reply
        # only closes it. Start the text with the tag, or a reader cannot tell
        # the thinking from the answer.
        prompt_end = self.tokenizer.decode(prompt_ids[-8:], skip_special_tokens=False)
        opening = "<think>" if prompt_end.rstrip().endswith("<think>") else ""

        def _gen() -> Iterator[str]:
            pending = opening
            prev_text = ""
            generated_ids: List[int] = []
            for tok_id in self._stream_fn(
                prompt_ids=prompt_ids,
                max_tokens=max_tokens,
                num_loops=effective_loops,
                temperature=temperature,
                top_p=top_p,
                top_k=top_k,
                min_p=min_p,
                repetition_penalty=repetition_penalty,
                presence_penalty=presence_penalty,
                eos_token_ids=self.eos_token_ids,
                stats=state,
            ):
                generated_ids.append(tok_id)
                state["completion_tokens"] = len(generated_ids)
                full_text = self.tokenizer.decode(generated_ids, skip_special_tokens=False)
                delta = full_text[len(prev_text):]
                prev_text = full_text
                if delta:
                    yield pending + delta
                    pending = ""
            if len(generated_ids) >= max_tokens:
                state["hit_max_tokens"] = True

        return len(prompt_ids), effective_loops, _gen()


def load_loop_runtime(
    model_path: str,
    loop_head_dir: str,
    loop_head_id: Optional[str] = None,
) -> LoadedLoopRuntime:
    """Load base model + loop head using MLX on Apple Silicon."""
    lh_path = Path(loop_head_dir)
    if not (lh_path / "loop_core_config.json").is_file() or not (lh_path / "loop_core.safetensors").is_file():
        raise FileNotFoundError(
            f"Loop head directory must contain loop_core_config.json and loop_core.safetensors: {lh_path}"
        )
    if not MLX_AVAILABLE:
        raise RuntimeError("MLX runtime is unavailable in this Python environment")
    # MLX keeps freed buffers for reuse. Every prompt length needs new sizes, so
    # they only pile up (11 GB after three 4x replies) until macOS runs short.
    mx.set_cache_limit(0)
    resolved_lh_id = loop_head_id or lh_path.name
    model_id = Path(model_path).name or model_path

    try:
        import mlx_vlm
        from mlx_vlm.models.base import create_attention_mask, create_ssm_mask
        from mlx_vlm.tools import _infer_tool_parser_from_processor, load_tool_module

        model, processor = mlx_vlm.load(model_path)
        tokenizer = getattr(processor, "tokenizer", processor)
        lang_model = _unwrap_language_model(model)
        core = MlxLfm3LoopCore.from_pretrained(lh_path, lang_model)
        runner = MlxLoopedRunner(
            model=model,
            core=core,
            create_attention_mask_fn=create_attention_mask,
            create_ssm_mask_fn=create_ssm_mask,
        )
        eos_ids = _extract_eos_ids(tokenizer, getattr(lang_model, "config", None))
        tool_parser = _infer_tool_parser_from_processor(processor)
        return LoadedLoopRuntime(
            backend="mlx",
            model_id=model_id,
            loop_head_id=resolved_lh_id,
            max_loops=core.max_loops,
            loop_start=core.loop_start,
            loop_end=core.loop_end,
            tokenizer=tokenizer,
            stream_fn=runner.stream_generate,
            eos_token_ids=eos_ids,
            tool_module=load_tool_module(tool_parser) if tool_parser else None,
        )
    except Exception as mlx_err:
        raise RuntimeError(f"Failed to load MLX loop runtime: {mlx_err}") from mlx_err


def _extract_eos_ids(tokenizer: Any, config: Any) -> set[int]:
    eos: set[int] = set()
    for obj in (tokenizer, config):
        val = getattr(obj, "eos_token_id", None)
        if isinstance(val, int):
            eos.add(val)
        elif isinstance(val, (list, tuple)):
            eos.update(int(x) for x in val)
    return eos
