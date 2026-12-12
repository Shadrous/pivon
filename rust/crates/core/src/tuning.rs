//! Launch planning: model facts + machine facts + binary capabilities →
//! llama-server settings, each with a plain-language reason.
//!
//! The planner is a pure function so every decision is testable. It tries,
//! in order: everything on the graphics card; mixture-of-experts expert
//! weights in system memory; some layers on the processor; processor only;
//! and finally reports that the model is too big for this computer.

use crate::engine_caps::LlamaCapabilities;
use crate::hardware::MachineFacts;
use crate::model_info::ModelInfo;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

const MIB: u64 = 1024 * 1024;
/// System memory kept free for the OS and the app itself.
const RAM_RESERVE_MB: u64 = 1536;
/// llama-server's physical batch, which sizes the compute buffers.
const UBATCH: u64 = 512;

/// How conversation memory (the KV cache) is stored.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KvCacheType {
    /// Full precision (16-bit); the llama.cpp default.
    F16,
    /// 8-bit: about half the memory, quality loss is hard to notice.
    #[default]
    Q8_0,
    /// 8-bit keys with 4-bit values: about 40% of the memory. Keys decide
    /// what the model attends to and lose much more at 4 bits than values do
    /// (KL divergence 0.033 for 4-bit keys against about 0.005 for 8-bit keys
    /// with 4-bit values in llama.cpp measurements), so keys stay at 8 bits.
    /// Configs saved with the earlier all-4-bit choice (`q4_0`) read as this.
    #[serde(rename = "q8_q4", alias = "q4_0")]
    Q8Q4,
}

impl KvCacheType {
    pub const ALL: [KvCacheType; 3] = [Self::F16, Self::Q8_0, Self::Q8Q4];

    /// llama.cpp `-ctk` value.
    pub fn key_arg(self) -> &'static str {
        match self {
            Self::F16 => "f16",
            Self::Q8_0 | Self::Q8Q4 => "q8_0",
        }
    }

    /// llama.cpp `-ctv` value.
    pub fn value_arg(self) -> &'static str {
        match self {
            Self::F16 => "f16",
            Self::Q8_0 => "q8_0",
            Self::Q8Q4 => "q4_0",
        }
    }

    /// Average bytes per stored element over keys and values, including
    /// quantization block scales.
    pub fn bytes_per_element(self) -> f64 {
        match self {
            Self::F16 => 2.0,
            Self::Q8_0 => 34.0 / 32.0,
            Self::Q8Q4 => (34.0 + 18.0) / 64.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::F16 => "Off (full precision)",
            Self::Q8_0 => "8-bit (recommended)",
            Self::Q8Q4 => "8/4-bit (smallest)",
        }
    }

    pub fn explanation(self) -> &'static str {
        match self {
            Self::F16 => "Stores the conversation at full precision. Uses the most memory.",
            Self::Q8_0 => {
                "Stores the conversation at 8 bits: about half the memory, with a difference that is hard to notice."
            }
            Self::Q8Q4 => {
                "Stores the part the model searches at 8 bits and the rest at 4 bits: about 40% of the memory. Long conversations may lose a little detail."
            }
        }
    }
}

/// What the user asked for; the planner never overrides these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TuningPrefs {
    pub context: u64,
    pub kv_cache: KvCacheType,
    /// Active inference budget for graphics memory, in MiB.
    pub budget_mb: u64,
    /// The user forced processor-only mode (`gpu_layers = 0`).
    pub cpu_only: bool,
    /// Use a multi-token-prediction companion when one is present.
    pub speculative: bool,
    /// Requests served at once, each with `context` tokens (1 = llama.cpp's
    /// default shared pool).
    pub parallel_slots: u32,
    /// System memory set aside for the in-process ONNX MiniLM embedder when
    /// installed (not yet loaded), in MiB.
    /// Loaded helpers are already missing from the measured free memory.
    pub aux_host_mb: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    /// Every layer on the graphics card.
    FullGpu,
    /// Attention on the graphics card, some expert weights in system memory.
    ExpertsInRam,
    /// Some layers on the graphics card, the rest on the processor.
    PartialGpu,
    /// Processor only.
    Cpu,
    /// Does not fit this computer.
    TooBig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FitClass {
    Fits,
    FitsWithTricks,
    TooBig,
}

fn default_fit_known() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LaunchPlan {
    pub strategy: Strategy,
    pub fit: FitClass,
    /// False when fit could not be assessed (MLX weight split unavailable);
    /// strategy/fit are then fail-safe placeholders, not a measurement.
    #[serde(default = "default_fit_known")]
    pub fit_known: bool,
    pub total_layers: u32,
    /// Layers on the graphics card (an estimate when `llama_fits` is set).
    pub gpu_layers: u32,
    /// Leading layers whose expert weights stay in system memory.
    pub cpu_moe_layers: u32,
    pub context: u64,
    pub kv_cache: KvCacheType,
    /// llama.cpp's own `--fit` picks the exact split for our budget.
    pub llama_fits: bool,
    pub speculative_model: Option<PathBuf>,
    /// Estimated graphics memory, MiB.
    pub device_mb: u64,
    /// Estimated system memory, MiB.
    pub host_mb: u64,
    /// Graphics memory the plan may use, MiB.
    pub device_limit_mb: u64,
    /// The graphics chip shares system memory (Apple Silicon); wording
    /// says "graphics chip" and "shared memory" instead of a card.
    #[serde(default)]
    pub unified_memory: bool,
    /// Too big only because other programs hold memory right now; it fits
    /// this computer when it is less busy.
    #[serde(default)]
    pub busy: bool,
    /// One sentence per decision, for people.
    pub reasons: Vec<String>,
    /// llama-server arguments other than model, host and port.
    pub args: Vec<String>,
}

/// Plain words for the graphics hardware: a card with its own memory, or a
/// chip that shares system memory.
#[derive(Debug, Clone, Copy)]
struct Words {
    gpu: &'static str,
    gpu_memory: &'static str,
}

impl Words {
    fn for_machine(unified_memory: bool) -> Self {
        if unified_memory {
            Self {
                gpu: "graphics chip",
                gpu_memory: "shared memory",
            }
        } else {
            Self {
                gpu: "graphics card",
                gpu_memory: "graphics memory",
            }
        }
    }
}

impl LaunchPlan {
    pub fn headline(&self) -> String {
        if !self.fit_known {
            return "Memory fit unknown for this model format.".into();
        }
        let words = Words::for_machine(self.unified_memory);
        match self.strategy {
            Strategy::FullGpu => format!("Runs entirely on your {}.", words.gpu),
            Strategy::ExpertsInRam => format!(
                "Runs on your {}, with the inactive parts of the model in system memory.",
                words.gpu
            ),
            Strategy::PartialGpu => format!(
                "Splits the work: about {} of {} layers on your {}, the rest on the processor.",
                self.gpu_layers, self.total_layers, words.gpu
            ),
            Strategy::Cpu => "Runs on the processor only.".into(),
            Strategy::TooBig if self.busy => "Not enough free memory right now.".into(),
            Strategy::TooBig => "Too big for this computer.".into(),
        }
    }
}

/// Memory one layout needs, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Footprint {
    device: u64,
    host: u64,
}

#[derive(Clone)]
struct Estimator<'a> {
    model: &'a ModelInfo,
    context: u64,
    kv: KvCacheType,
    draft_bytes: u64,
    /// The image/audio projector (`--mmproj`) plus its working memory.
    projector_bytes: u64,
    /// Parallel slots, each with its own `context` of KV and recurrent state.
    slots: u64,
}

impl Estimator<'_> {
    fn compute_bytes(&self) -> u64 {
        // Compute buffers scale with the batch times the widest of the
        // feed-forward block and the output logits (f32 over the vocabulary).
        // Measured on llama.cpp 12387: LFM3 1.7B 84 MiB, Qwen3.5-4B (248k
        // vocabulary) 461 MiB. Rounds up rather than down.
        let width = self
            .model
            .feed_forward_max
            .or(self.model.embedding_length.map(|e| e * 4))
            .unwrap_or(8192) as u64;
        let feed_forward = width * UBATCH * 4 * 6;
        let logits = self.model.vocab_size.unwrap_or(0) as u64 * UBATCH * 4;
        feed_forward.max(logits).max(64 * MIB)
    }

    /// `gpu_layers` final layers on the device; experts of the first
    /// `cpu_moe` layers in system memory.
    fn footprint(&self, gpu_layers: u32, cpu_moe: u32) -> Footprint {
        let model = self.model;
        let layers = model.layers;
        let first_gpu = layers.saturating_sub(gpu_layers);
        let weights = &model.weights;
        let mut device = 0u64;
        let mut host = weights.host_input;
        for layer in 0..layers {
            let dense = weights
                .layer_dense
                .get(layer as usize)
                .copied()
                .unwrap_or(0);
            let experts = weights
                .layer_experts
                .get(layer as usize)
                .copied()
                .unwrap_or(0);
            let experts_on_cpu = layer < cpu_moe;
            if layer >= first_gpu {
                device += dense;
                if experts_on_cpu {
                    host += experts;
                } else {
                    device += experts;
                }
            } else {
                host += dense + experts;
            }
        }
        let bpe = self.kv.bytes_per_element();
        // Sliding-window layers keep a window per slot, so this rounds up.
        let kv_total = model.kv_bytes(self.context * self.slots, bpe, self.slots);
        let kv_device =
            model.kv_bytes_from_layer(self.context * self.slots, bpe, first_gpu, self.slots);
        let compute = self.compute_bytes();
        // Recurrent state is small and fixed; count it where the layers run.
        // llama-server puts the projector on the graphics hardware whenever
        // it uses it for layers.
        if gpu_layers > 0 {
            device += model.recurrent_state_bytes * self.slots + self.projector_bytes;
        } else {
            host += model.recurrent_state_bytes * self.slots + self.projector_bytes;
        }
        // The output head follows the last layer, so any offload (which
        // always includes the final layers) places it on the device.
        if gpu_layers > 0 {
            device += weights.output + self.draft_bytes;
        } else {
            host += weights.output + self.draft_bytes;
        }
        if gpu_layers > 0 {
            device += kv_device + compute;
            host += kv_total - kv_device + compute / 2;
        } else {
            host += kv_total + compute;
        }
        Footprint { device, host }
    }
}

/// Plan how to run `model` on `machine`. `caps` is `None` when the binary's
/// capabilities could not be read; the plan then uses only arguments every
/// llama-server build accepts.
pub fn plan(
    model: &ModelInfo,
    machine: &MachineFacts,
    caps: Option<&LlamaCapabilities>,
    prefs: &TuningPrefs,
) -> LaunchPlan {
    let mut reasons = Vec::new();
    let words = Words::for_machine(machine.unified_memory);
    let layers = model.layers.max(1);

    let mut context = prefs.context.max(512);
    if let Some(trained) = model.trained_context.filter(|trained| *trained > 0) {
        if context > trained {
            reasons.push(format!(
                "This model was trained for {} tokens of conversation, so the context is limited to that.",
                trained
            ));
            context = trained;
        }
    }

    // MLX folders carry no per-layer weight split, so a llama.cpp placement
    // estimate would be fiction. Report unknown fit (fail-safe TooBig) with
    // only the reliably known total weight size; oMLX manages its own memory.
    if model.format == crate::engines::ModelFormat::Mlx {
        reasons.push(
            "This is an MLX model: its per-layer weight split is not available, so its memory fit is unknown. oMLX manages memory on its own.".into(),
        );
        return LaunchPlan {
            strategy: Strategy::TooBig,
            fit: FitClass::TooBig,
            fit_known: false,
            total_layers: layers,
            gpu_layers: 0,
            cpu_moe_layers: 0,
            context,
            kv_cache: prefs.kv_cache,
            llama_fits: false,
            speculative_model: None,
            device_mb: model.file_bytes.div_ceil(MIB),
            host_mb: 0,
            device_limit_mb: machine
                .gpu
                .as_ref()
                .map_or(0, |gpu| gpu.free_mb.min(prefs.budget_mb)),
            unified_memory: machine.unified_memory,
            busy: false,
            reasons,
            args: vec!["-ngl".into(), "0".into(), "-c".into(), context.to_string()],
        };
    }

    // KV quantization needs the binary to list it; quantized V caches also
    // need flash attention.
    let mut kv = prefs.kv_cache;
    let kv_supported = |kind: KvCacheType| match caps {
        Some(caps) => {
            kind == KvCacheType::F16
                || (caps.has("-ctk")
                    && caps.has("-fa")
                    && caps.kv_type(kind.key_arg())
                    && caps.kv_type(kind.value_arg()))
        }
        None => kind == KvCacheType::F16,
    };
    if !kv_supported(kv) {
        reasons.push(format!(
            "Your llama.cpp build cannot store conversation memory as {}; using full precision.",
            kv.label()
        ));
        kv = KvCacheType::F16;
    } else if kv != KvCacheType::F16 {
        reasons.push(format!(
            "Conversation memory is stored at {} to save memory (you can change this in Settings).",
            match kv {
                KvCacheType::Q8_0 => "8 bits",
                _ => "8 bits for keys and 4 bits for values",
            }
        ));
    }

    let speculative_model = model
        .mtp_companion
        .clone()
        .filter(|_| prefs.speculative)
        .filter(|_| {
            caps.is_some_and(|caps| caps.spec_type("draft-mtp") && caps.has("--spec-type"))
        });
    let draft_bytes = speculative_model
        .as_ref()
        .and_then(|path| std::fs::metadata(path).ok())
        .map(|metadata| metadata.len())
        .unwrap_or(0);

    // Only builds that list `-np` get separate slots; others keep one.
    let slots = if prefs.parallel_slots > 1 && caps.is_some_and(|caps| caps.has("-np")) {
        prefs.parallel_slots as u64
    } else {
        1
    };
    // A projector beside the model lets it read images or audio; only builds
    // that list `--mmproj` can load one. Its working memory while encoding
    // is an estimate (a quarter of its weights).
    let projector = model
        .input
        .projector
        .clone()
        .filter(|_| caps.is_some_and(|caps| caps.has("--mmproj")));
    let projector_bytes = if projector.is_some() {
        model.input.projector_bytes + model.input.projector_bytes / 4
    } else {
        0
    };
    if projector.is_some() {
        reasons.push(format!(
            "The model's {} reader is loaded too, so you can attach {}.",
            if model.input.modalities.image {
                "image"
            } else {
                "audio"
            },
            model.input.modalities.describe()
        ));
    }
    let mut estimator = Estimator {
        model,
        context,
        kv,
        draft_bytes,
        projector_bytes,
        slots,
    };
    let host_limit = machine
        .ram_available_mb
        .map(|available| available.saturating_sub(RAM_RESERVE_MB + prefs.aux_host_mb) * MIB);
    if prefs.aux_host_mb > 0 {
        reasons.push(format!(
            "About {} MB of system memory is kept for local embeddings.",
            prefs.aux_host_mb
        ));
    }
    let device_limit = machine
        .gpu
        .as_ref()
        .map(|gpu| gpu.free_mb.min(prefs.budget_mb) * MIB);
    // With unified memory, "device" and "host" draw from the same RAM.
    let fits = |footprint: Footprint| {
        let device_ok =
            device_limit.is_some_and(|limit| footprint.device <= limit) || footprint.device == 0;
        let host_need = if machine.unified_memory {
            footprint.host + footprint.device
        } else {
            footprint.host
        };
        device_ok && host_limit.is_none_or(|limit| host_need <= limit)
    };

    let mut strategy = Strategy::TooBig;
    let mut gpu_layers = 0;
    let mut cpu_moe = 0;
    let gpu_usable = !prefs.cpu_only && device_limit.is_some();
    if prefs.cpu_only {
        reasons.push("You chose to run on the processor only.".into());
    } else if device_limit.is_none() {
        reasons.push(
            "No graphics memory reading is available, so the model runs on the processor.".into(),
        );
    }

    if gpu_usable {
        if fits(estimator.footprint(layers, 0)) {
            strategy = Strategy::FullGpu;
            gpu_layers = layers;
        } else {
            // Before spilling layers to the processor (PartialGpu), try stepping
            // down KV cache precision (F16 -> Q8_0 -> Q8Q4) and then bounded
            // context tiers to keep the whole model on the GPU.
            let kv_fallbacks: &[KvCacheType] = match kv {
                KvCacheType::F16 => &[KvCacheType::Q8_0, KvCacheType::Q8Q4],
                KvCacheType::Q8_0 => &[KvCacheType::Q8Q4],
                KvCacheType::Q8Q4 => &[],
            };
            for &candidate_kv in kv_fallbacks {
                if !kv_supported(candidate_kv) {
                    continue;
                }
                let mut probe = estimator.clone();
                probe.kv = candidate_kv;
                if fits(probe.footprint(layers, 0)) {
                    kv = candidate_kv;
                    estimator = probe;
                    strategy = Strategy::FullGpu;
                    gpu_layers = layers;
                    reasons.push(format!(
                        "Stepped conversation memory down to {} so the whole model stays on the {}.",
                        kv.label(),
                        words.gpu
                    ));
                    break;
                }
            }
            if strategy == Strategy::TooBig && slots == 1 && context > 4096 {
                let best_kv = if kv_supported(KvCacheType::Q8Q4) {
                    KvCacheType::Q8Q4
                } else if kv_supported(KvCacheType::Q8_0) {
                    KvCacheType::Q8_0
                } else {
                    kv
                };
                for &tier in &[32_768_u64, 16_384, 8_192, 4_096] {
                    if tier >= context {
                        continue;
                    }
                    let mut probe = estimator.clone();
                    probe.kv = best_kv;
                    probe.context = tier;
                    if fits(probe.footprint(layers, 0)) {
                        kv = best_kv;
                        context = tier;
                        estimator = probe;
                        strategy = Strategy::FullGpu;
                        gpu_layers = layers;
                        reasons.push(format!(
                            "Adjusted context to {} tokens ({} KV) so the whole model stays on the {}.",
                            context,
                            kv.label(),
                            words.gpu
                        ));
                        break;
                    }
                }
            }
        }
        if strategy == Strategy::TooBig && model.is_moe() {
            if let Some(n) = (1..=layers).find(|&n| fits(estimator.footprint(layers, n))) {
                strategy = Strategy::ExpertsInRam;
                gpu_layers = layers;
                cpu_moe = n;
                reasons.push(format!(
                    "Only {} of {} experts work on each word, so the expert weights of {} layers wait in system memory while the rest stays on the {}.",
                    model.experts_used.unwrap_or(0),
                    model.expert_count.unwrap_or(0),
                    n,
                    words.gpu
                ));
            }
        }
        if strategy == Strategy::TooBig {
            let moe_all = if model.is_moe() { layers } else { 0 };
            if let Some(n) = (1..layers)
                .rev()
                .find(|&n| fits(estimator.footprint(n, moe_all)))
            {
                strategy = Strategy::PartialGpu;
                gpu_layers = n;
                cpu_moe = moe_all;
                reasons.push(format!(
                    "The model is larger than the {} set aside for it, so {} of {} layers run on the processor. Expect slower answers.",
                    words.gpu_memory,
                    layers - n,
                    layers
                ));
            }
        }
    }
    if strategy == Strategy::TooBig && fits(estimator.footprint(0, 0)) {
        strategy = Strategy::Cpu;
        gpu_layers = 0;
        cpu_moe = 0;
        if gpu_usable {
            reasons.push(format!(
                "Not even one layer fits the {} set aside for it, so the model runs on the processor. Expect slow answers.",
                words.gpu_memory
            ));
        }
    }

    let footprint = estimator.footprint(gpu_layers, cpu_moe);
    let fit = match strategy {
        Strategy::FullGpu => FitClass::Fits,
        Strategy::TooBig => FitClass::TooBig,
        Strategy::Cpu if prefs.cpu_only => FitClass::Fits,
        _ => FitClass::FitsWithTricks,
    };
    if strategy == Strategy::FullGpu {
        reasons.insert(
            0,
            format!(
                "The whole model fits in the {} MB of {} set aside for it.",
                device_limit.unwrap_or(0) / MIB,
                words.gpu_memory
            ),
        );
    }
    let mut busy = false;
    if strategy == Strategy::TooBig {
        // Would it fit on this machine when other programs are not holding
        // memory? Then the machine is busy, not too small.
        let idle_host = machine
            .ram_total_mb
            .map(|total| total.saturating_sub(RAM_RESERVE_MB + prefs.aux_host_mb) * MIB);
        let idle_device = machine
            .gpu
            .as_ref()
            .map(|gpu| gpu.total_mb.min(prefs.budget_mb) * MIB);
        let fits_idle = |footprint: Footprint| {
            let device_ok = footprint.device == 0
                || (!prefs.cpu_only && idle_device.is_some_and(|limit| footprint.device <= limit));
            let host_need = if machine.unified_memory {
                footprint.host + footprint.device
            } else {
                footprint.host
            };
            device_ok && idle_host.is_some_and(|limit| host_need <= limit)
        };
        let fits_when_idle = (0..=layers).any(|n| fits_idle(estimator.footprint(n, 0)));
        let needed_mb = (footprint.device + footprint.host) / MIB;
        let reserve_mb = RAM_RESERVE_MB + prefs.aux_host_mb;
        let free_mb = machine.ram_available_mb.unwrap_or(0);
        busy = fits_when_idle;
        if fits_when_idle {
            reasons.push(format!(
                "Needs ~{needed_mb} MB + {reserve_mb} MB OS reserve ({free_mb} MB free). Close some programs and try again."
            ));
        } else {
            reasons.push(format!(
                "Needs ~{needed_mb} MB, more than this computer can spare. Try a smaller variant or lower quantization."
            ));
        }
    }

    // llama.cpp's own fitter knows exact buffer sizes; let it choose the
    // split for partial plans, with a margin that enforces our budget.
    let llama_fits = strategy == Strategy::PartialGpu
        && caps.is_some_and(|caps| caps.has("-fit") && caps.has("-fitt"))
        && !machine.unified_memory;
    let fit_margin_mb = machine.gpu.as_ref().map_or(1024, |gpu| {
        gpu.free_mb
            .saturating_sub(prefs.budget_mb.min(gpu.free_mb))
            .max(256)
    });
    if speculative_model.is_some() {
        reasons.push(
            "A small prediction head guesses several words at once and the model checks them together, which can speed up answers.".into(),
        );
    }

    let mut args = Vec::new();
    let has = |flag: &str| caps.is_some_and(|caps| caps.has(flag));
    if llama_fits {
        args.extend([
            "-fit".into(),
            "on".into(),
            "-fitt".into(),
            fit_margin_mb.to_string(),
        ]);
    } else {
        let ngl = match strategy {
            Strategy::FullGpu | Strategy::ExpertsInRam => (layers + 1).max(99),
            Strategy::PartialGpu => gpu_layers,
            _ => 0,
        };
        args.extend(["-ngl".into(), ngl.to_string()]);
        if has("-fit") {
            // Our plan already fits; keep llama.cpp from changing it.
            args.extend(["-fit".into(), "off".into()]);
        }
        if cpu_moe > 0 && has("--n-cpu-moe") {
            args.extend(["--n-cpu-moe".into(), cpu_moe.to_string()]);
        }
    }
    if slots > 1 {
        // llama.cpp divides `-c` among slots; give each the full context.
        args.extend([
            "-c".into(),
            (context * slots).to_string(),
            "-np".into(),
            slots.to_string(),
        ]);
        if has("--no-kv-unified") {
            args.push("--no-kv-unified".into());
        }
    } else {
        args.extend(["-c".into(), context.to_string()]);
    }
    if has("-fa") {
        args.extend(["-fa".into(), "on".into()]);
    }
    if kv != KvCacheType::F16 {
        args.extend([
            "-ctk".into(),
            kv.key_arg().into(),
            "-ctv".into(),
            kv.value_arg().into(),
        ]);
    }
    if has("-ub")
        && device_limit.is_some_and(|limit| {
            limit <= 8192 * MIB
                && (!machine.unified_memory || limit.saturating_sub(footprint.device) < 512 * MIB)
        })
    {
        args.extend(["-ub".into(), "256".into()]);
    }
    if has("-cram") {
        // Cap llama.cpp's prompt cache RAM (default 8192 MiB is too aggressive
        // on 8–16 GB laptops).
        let cram_mb = machine
            .ram_total_mb
            .map(|total| {
                if total < 8192 {
                    0
                } else {
                    (total / 8).clamp(512, 4096)
                }
            })
            .unwrap_or(1024);
        args.extend(["-cram".into(), cram_mb.to_string()]);
    }
    if let Some(draft) = &speculative_model {
        args.extend([
            "--spec-type".into(),
            "draft-mtp".into(),
            "-md".into(),
            draft.to_string_lossy().into_owned(),
        ]);
    } else if prefs.speculative
        && caps.is_some_and(|caps| caps.has("--spec-type") && caps.spec_type("ngram-simple"))
    {
        args.extend(["--spec-type".into(), "ngram-simple".into()]);
    }
    if let Some(projector) = &projector {
        args.extend(["--mmproj".into(), projector.to_string_lossy().into_owned()]);
        if gpu_layers == 0 && has("--no-mmproj-offload") {
            args.push("--no-mmproj-offload".into());
        }
    }
    args.push("--no-warmup".into());

    LaunchPlan {
        strategy,
        fit,
        fit_known: true,
        total_layers: layers,
        gpu_layers,
        cpu_moe_layers: cpu_moe,
        context,
        kv_cache: kv,
        llama_fits,
        speculative_model,
        device_mb: footprint.device.div_ceil(MIB),
        host_mb: footprint.host.div_ceil(MIB),
        device_limit_mb: device_limit.unwrap_or(0) / MIB,
        unified_memory: machine.unified_memory,
        busy,
        reasons,
        args,
    }
}

/// Graphics memory the model may use on this machine, in MiB: the user's
/// `model_memory_budget_mb`, otherwise [`automatic_budget_mb`]. Zero when
/// no automatic budget can be worked out (reading unavailable), which
/// plans on the processor. An explicit override stays distinct and wins.
pub fn budget_mb(config: &crate::config::PivonConfig, machine: &MachineFacts) -> u64 {
    config
        .model_memory_budget_mb
        .or_else(|| automatic_budget_mb(machine))
        .unwrap_or(0)
}

/// Hardware- and model-aware recommended initial context length.
///
/// Picks the largest safe tier in `[65536, 32768, 16384, 8192, 4096]` (capped
/// by `model.trained_context`) that fits `FullGpu` under `prefs.budget_mb`
/// without spilling to CPU. Falls back to `8192` if GPU telemetry is missing.
pub fn recommended_context(
    model: &ModelInfo,
    machine: &MachineFacts,
    caps: Option<&LlamaCapabilities>,
    prefs: &TuningPrefs,
) -> u64 {
    let cap = model
        .trained_context
        .filter(|&c| c > 0)
        .unwrap_or(65_536)
        .min(65_536);
    if machine.gpu.is_none() {
        return 8_192.min(cap);
    }
    for &tier in &[65_536_u64, 32_768, 16_384, 8_192, 4_096] {
        if tier > cap {
            continue;
        }
        let mut probe = prefs.clone();
        probe.context = tier;
        let p = plan(model, machine, caps, &probe);
        if p.strategy == Strategy::FullGpu && p.context == tier {
            return tier;
        }
    }
    4_096.min(cap)
}

/// The budget worked out from the hardware alone.
///
/// - A graphics chip that shares system memory (Apple Silicon) gets half of
///   system memory, leaving the rest to the system and other apps.
/// - A graphics card gets its total memory minus a reserve for the display
///   and other programs: 1 GiB, or 15% on cards larger than about 6.7 GB.
///
/// Both round down to 256 MiB. What other programs are using right now is
/// handled separately: the planner never goes past the free memory it
/// measures at launch.
pub fn automatic_budget_mb(machine: &MachineFacts) -> Option<u64> {
    if machine.unified_memory {
        // Half of observed RAM only. The GPU share figure (70% of RAM) is a
        // hardware cap, not the budget: falling back to it would yield 70%.
        return machine.ram_total_mb.map(automatic_unified_budget_mb);
    }
    machine
        .gpu
        .as_ref()
        .map(|gpu| automatic_card_budget_mb(gpu.total_mb))
}

/// Half of system memory, rounded down to 256 MiB. No floor: small RAM
/// yields a small budget, and unknown RAM yields no budget at all.
pub fn automatic_unified_budget_mb(ram_total_mb: u64) -> u64 {
    round_down(ram_total_mb / 2)
}

/// Card memory minus max(1 GiB, 15%), rounded down to 256 MiB.
pub fn automatic_card_budget_mb(total_mb: u64) -> u64 {
    let reserve = (total_mb * 15 / 100).max(1024);
    round_down(total_mb.saturating_sub(reserve))
}

fn round_down(mb: u64) -> u64 {
    mb / 256 * 256
}

/// The user's tuning choices from configuration, at `context` tokens.
pub fn prefs_for(
    config: &crate::config::PivonConfig,
    machine: &MachineFacts,
    context: u64,
) -> TuningPrefs {
    TuningPrefs {
        context,
        kv_cache: config.engine.kv_cache,
        budget_mb: budget_mb(config, machine),
        cpu_only: config.gpu_layers == 0,
        speculative: config.engine.speculative,
        parallel_slots: config.engine.parallel_slots.unwrap_or(1).max(1),
        aux_host_mb: if crate::minilm::resolve_onnx_minilm_dir(config).is_some() {
            160
        } else {
            0
        },
    }
}

/// Plan the configured llama.cpp chat model on this machine right now.
/// `server_pid` lets graphics memory held by our running engine count as
/// available to it.
pub fn plan_for_config(
    config: &crate::config::PivonConfig,
    server_pid: Option<u32>,
) -> Result<LaunchPlan, String> {
    plan_for_config_with(
        config,
        &crate::hardware::machine_facts(server_pid),
        config.context_length as u64,
    )
}

pub fn plan_for_config_with(
    config: &crate::config::PivonConfig,
    machine: &MachineFacts,
    context: u64,
) -> Result<LaunchPlan, String> {
    let model = crate::model_info::inspect_model_cached(&config.resolve_model_path())
        .map_err(|error| error.to_string())?;
    let caps = crate::engine_caps::probe(&config.resolve_active_llama_server_path());
    Ok(plan(
        &model,
        machine,
        caps.as_ref(),
        &prefs_for(config, machine, context),
    ))
}

#[cfg(test)]
mod tests;
