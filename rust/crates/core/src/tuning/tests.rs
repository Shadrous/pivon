use super::*;
use crate::engine_caps::parse_help;
use crate::hardware::GpuFacts;
use crate::model_info::{KvLayer, WeightSplit};

const MB: u64 = 1024 * 1024;

fn caps(with_fit: bool) -> LlamaCapabilities {
    let mut help = String::from(
        "-m,    --model FNAME   model\n\
         -ngl,  --n-gpu-layers N   layers\n\
         -c,    --ctx-size N   context\n\
         -fa,   --flash-attn [on|off|auto]   fa\n\
         -ctk,  --cache-type-k TYPE   k\n\
         \x20                                       allowed values: f32, f16, q8_0, q4_0\n\
         -ctv,  --cache-type-v TYPE   v\n\
         -ncmoe, --n-cpu-moe N   moe\n\
         -md,   --model-draft FNAME   draft\n\
         --spec-type none,draft-mtp,ngram-mod\n\
         -np,   --parallel N   slots\n\
         -kvu,  --kv-unified, -no-kvu, --no-kv-unified   unified\n",
    );
    if with_fit {
        help.push_str("-fit,  --fit [on|off]   fit\n-fitt, --fit-target MiB   target\n");
    }
    parse_help(&help, "version: 1.0.0 (build 12387)")
}

/// A dense model: `layers` layers of `layer_mb`, with KV on every 2nd layer.
fn dense(layers: u32, layer_mb: u64, host_mb: u64) -> ModelInfo {
    ModelInfo {
        path: "model.gguf".into(),
        format: crate::engines::ModelFormat::Gguf,
        architecture: "llama".into(),
        name: None,
        size_label: None,
        file_bytes: layers as u64 * layer_mb * MB + host_mb * MB,
        layers,
        embedding_length: Some(4096),
        vocab_size: Some(128_000),
        feed_forward_max: Some(14336),
        trained_context: Some(131_072),
        quantization: Some("Q4_K_M".into()),
        expert_count: None,
        experts_used: None,
        kv_layers: (0..layers)
            .map(|layer| KvLayer {
                layer,
                elements_per_token: 8 * 256,
                window: None,
            })
            .collect(),
        recurrent_state_bytes: 0,
        weights: WeightSplit {
            layer_dense: vec![layer_mb * MB; layers as usize],
            layer_experts: vec![0; layers as usize],
            output: 400 * MB,
            host_input: host_mb * MB,
        },
        mtp_companion: None,
        recommended_sampling: Default::default(),
        input: Default::default(),
    }
}

/// A Qwen3-30B-A3B-like MoE at a 2-bit quantization: ~10.5 GB, of which
/// ~9.6 GB is expert weights.
fn moe() -> ModelInfo {
    let mut model = dense(48, 20, 300);
    model.weights.layer_experts = vec![200 * MB; 48];
    model.expert_count = Some(128);
    model.experts_used = Some(8);
    model
        .kv_layers
        .iter_mut()
        .for_each(|layer| layer.elements_per_token = 4 * 256);
    model
}

fn rtx3060() -> MachineFacts {
    MachineFacts {
        gpu_telemetry_available: true,
        gpu: Some(GpuFacts {
            name: Some("RTX 3060 Laptop".into()),
            total_mb: 6144,
            free_mb: 5800,
        }),
        unified_memory: false,
        ram_total_mb: Some(16_384),
        ram_available_mb: Some(12_000),
        physical_cores: Some(6),
    }
}

fn prefs() -> TuningPrefs {
    TuningPrefs {
        context: 16_384,
        kv_cache: KvCacheType::Q8_0,
        budget_mb: 3500,
        cpu_only: false,
        speculative: false,
        parallel_slots: 1,
        aux_host_mb: 0,
    }
}

fn arg_after<'a>(plan: &'a LaunchPlan, flag: &str) -> Option<&'a str> {
    plan.args
        .iter()
        .position(|arg| arg == flag)
        .and_then(|index| plan.args.get(index + 1))
        .map(String::as_str)
}

#[test]
fn small_model_runs_fully_on_the_card_with_quantized_memory() {
    let plan = plan(
        &dense(26, 45, 1300),
        &rtx3060(),
        Some(&caps(true)),
        &prefs(),
    );
    assert_eq!(plan.strategy, Strategy::FullGpu);
    assert_eq!(plan.fit, FitClass::Fits);
    assert_eq!(arg_after(&plan, "-ngl"), Some("99"));
    assert_eq!(arg_after(&plan, "-fit"), Some("off"));
    assert_eq!(arg_after(&plan, "-c"), Some("16384"));
    assert_eq!(arg_after(&plan, "-ctk"), Some("q8_0"));
    assert_eq!(arg_after(&plan, "-ctv"), Some("q8_0"));
    assert_eq!(arg_after(&plan, "-fa"), Some("on"));
    assert!(plan.device_mb <= 3500, "{}", plan.device_mb);
    assert!(plan.reasons[0].contains("3500 MB"));
    assert!(plan.reasons.iter().any(|r| r.contains("8 bits")));
}

#[test]
fn quantized_memory_is_what_lets_a_long_context_fit() {
    // ~2.4 GB of weights and buffers; 16k tokens of memory take 2 GB at
    // f16 (spilling without quantized KV support) but fit FullGpu once the
    // planner steps down to quantized KV.
    let model = dense(32, 60, 500);
    let mut long = prefs();
    long.kv_cache = KvCacheType::F16;
    // Without quantized KV capability, f16 cannot fit the full 16k context on
    // GPU so the planner steps context down to preserve FullGpu.
    let unquantized = plan(&model, &rtx3060(), None, &long);
    assert_eq!(unquantized.strategy, Strategy::FullGpu);
    assert!(unquantized.context < 16_384);
    // With quantized KV capability, the planner steps KV down first and keeps
    // the full 16k context on GPU.
    let stepped = plan(&model, &rtx3060(), Some(&caps(false)), &long);
    assert_eq!(stepped.strategy, Strategy::FullGpu);
    assert_eq!(stepped.context, 16_384);
    assert_ne!(stepped.kv_cache, KvCacheType::F16);

    long.kv_cache = KvCacheType::Q8Q4;
    let quantized = plan(&model, &rtx3060(), Some(&caps(false)), &long);
    assert_eq!(quantized.strategy, Strategy::FullGpu);
    // Keys stay at 8 bits; only values drop to 4.
    assert_eq!(arg_after(&quantized, "-ctk"), Some("q8_0"));
    assert_eq!(arg_after(&quantized, "-ctv"), Some("q4_0"));
}

#[test]
fn recommended_context_scales_with_budget_and_trained_limit() {
    let model = dense(32, 40, 200);
    let rec = recommended_context(&model, &rtx3060(), Some(&caps(false)), &prefs());
    assert!((8_192..=65_536).contains(&rec), "unexpected rec={rec}");

    let mut no_gpu = rtx3060();
    no_gpu.gpu = None;
    no_gpu.gpu_telemetry_available = false;
    assert_eq!(
        recommended_context(&model, &no_gpu, Some(&caps(false)), &prefs()),
        8_192
    );
    let mut small_ctx_model = model.clone();
    small_ctx_model.trained_context = Some(4_096);
    assert_eq!(
        recommended_context(&small_ctx_model, &no_gpu, Some(&caps(false)), &prefs()),
        4_096
    );
}

#[test]
fn configs_saved_with_the_old_four_bit_choice_still_load() {
    #[derive(serde::Deserialize)]
    struct Holder {
        kv: KvCacheType,
    }
    let old: Holder = toml::from_str("kv = \"q4_0\"").unwrap();
    assert_eq!(old.kv, KvCacheType::Q8Q4);
    let new: Holder = toml::from_str("kv = \"q8_q4\"").unwrap();
    assert_eq!(new.kv, KvCacheType::Q8Q4);
}

#[test]
fn mixture_of_experts_keeps_expert_weights_in_system_memory() {
    let plan = plan(&moe(), &rtx3060(), Some(&caps(true)), &prefs());
    assert_eq!(plan.strategy, Strategy::ExpertsInRam);
    assert_eq!(plan.fit, FitClass::FitsWithTricks);
    let n: u32 = arg_after(&plan, "--n-cpu-moe").unwrap().parse().unwrap();
    assert!(n > 0 && n <= 48);
    assert_eq!(plan.cpu_moe_layers, n);
    assert!(plan.device_mb <= 3500);
    assert!(plan.host_mb + 1536 <= 12_000);
    assert!(plan.reasons.iter().any(|r| r.contains("8 of 128 experts")));
    // One fewer layer of experts in RAM would not fit: the plan keeps as
    // much as possible on the card.
    assert!(plan.device_mb + 200 > 3500);
}

#[test]
fn dense_model_larger_than_the_card_splits_layers() {
    // ~6 GB of layer weights against a 3.5 GB budget.
    let model = dense(40, 150, 500);
    let explicit = plan(&model, &rtx3060(), Some(&caps(false)), &prefs());
    assert_eq!(explicit.strategy, Strategy::PartialGpu);
    let ngl: u32 = arg_after(&explicit, "-ngl").unwrap().parse().unwrap();
    assert!(ngl > 0 && ngl < 40);
    assert!(explicit.device_mb <= 3500);
    assert!(explicit.headline().contains(&format!("{ngl} of 40")));

    // A build with --fit lets llama.cpp pick the exact split, with a margin
    // that keeps 5800 − 3500 MB free.
    let fitted = plan(&model, &rtx3060(), Some(&caps(true)), &prefs());
    assert!(fitted.llama_fits);
    assert_eq!(arg_after(&fitted, "-fit"), Some("on"));
    assert_eq!(arg_after(&fitted, "-fitt"), Some("2300"));
    assert_eq!(arg_after(&fitted, "-ngl"), None);
}

#[test]
fn no_graphics_card_or_cpu_choice_runs_on_the_processor() {
    let mut machine = rtx3060();
    machine.gpu = None;
    machine.gpu_telemetry_available = false;
    let plan_no_gpu = plan(&dense(26, 45, 1300), &machine, Some(&caps(true)), &prefs());
    assert!(plan_no_gpu.reasons.iter().any(|reason| reason.contains("No graphics memory reading is available")));
    assert!(!plan_no_gpu.reasons.iter().any(|reason| reason.contains("No supported graphics")));
    assert_eq!(plan_no_gpu.strategy, Strategy::Cpu);
    assert_eq!(plan_no_gpu.fit, FitClass::FitsWithTricks);
    assert_eq!(arg_after(&plan_no_gpu, "-ngl"), Some("0"));
    assert_eq!(plan_no_gpu.device_mb, 0);

    let mut cpu = prefs();
    cpu.cpu_only = true;
    let chosen = plan(&dense(26, 45, 1300), &rtx3060(), Some(&caps(true)), &cpu);
    assert_eq!(chosen.strategy, Strategy::Cpu);
    assert_eq!(chosen.fit, FitClass::Fits);
    assert!(chosen.reasons.iter().any(|r| r.contains("processor only")));
}

#[test]
fn model_larger_than_memory_is_too_big_with_advice() {
    let plan = plan(
        &dense(80, 400, 2000),
        &rtx3060(),
        Some(&caps(true)),
        &prefs(),
    );
    assert_eq!(plan.strategy, Strategy::TooBig);
    assert_eq!(plan.fit, FitClass::TooBig);
    assert!(plan.reasons.last().unwrap().contains("smaller variant"));
    assert!(!plan.busy);
    assert_eq!(plan.headline(), "Too big for this computer.");
}

#[test]
fn a_busy_machine_is_not_called_too_small() {
    // A Mac with 16 GB whose other programs leave 2 GB free: a 2.5 GB model
    // fits the machine, just not right now.
    let busy_mac = MachineFacts {
        gpu_telemetry_available: true,
        gpu: Some(GpuFacts {
            name: None,
            total_mb: 11_468,
            free_mb: 2_000,
        }),
        unified_memory: true,
        ram_total_mb: Some(16_384),
        ram_available_mb: Some(2_000),
        physical_cores: Some(8),
    };
    let prefs = TuningPrefs {
        budget_mb: 8192,
        ..prefs()
    };
    let plan = plan(&dense(28, 80, 300), &busy_mac, Some(&caps(true)), &prefs);
    assert_eq!(plan.strategy, Strategy::TooBig);
    assert!(plan.busy);
    assert_eq!(plan.headline(), "Not enough free memory right now.");
    let last = plan.reasons.last().unwrap();
    assert!(last.contains("1536 MB OS reserve"), "{last}");
    assert!(last.contains("2000 MB free"), "{last}");
    assert!(last.contains("Close some programs"), "{last}");
}

#[test]
fn helper_models_are_kept_out_of_system_memory() {
    // A processor-only plan with just enough free memory for the model...
    let cpu = TuningPrefs {
        cpu_only: true,
        ..prefs()
    };
    let roomy = plan(&dense(28, 80, 300), &rtx3060(), Some(&caps(true)), &cpu);
    let tight = MachineFacts {
        ram_available_mb: Some(roomy.host_mb + 1536 + 200),
        ..rtx3060()
    };
    let alone = plan(&dense(28, 80, 300), &tight, Some(&caps(true)), &cpu);
    assert_eq!(alone.strategy, Strategy::Cpu);
    // ...but not beside a not-yet-loaded 400 MB helper allocation.
    let with_helpers = plan(
        &dense(28, 80, 300),
        &tight,
        Some(&caps(true)),
        &TuningPrefs {
            aux_host_mb: 400,
            ..cpu
        },
    );
    assert_eq!(with_helpers.strategy, Strategy::TooBig);
    assert!(with_helpers.busy);
    assert!(with_helpers
        .reasons
        .iter()
        .any(|reason| reason.contains("400 MB of system memory is kept")));
}

#[test]
fn parallel_slots_each_get_the_full_context_and_count_in_memory() {
    let one = plan(
        &dense(26, 45, 1300),
        &rtx3060(),
        Some(&caps(true)),
        &prefs(),
    );
    let three = plan(
        &dense(26, 45, 1300),
        &rtx3060(),
        Some(&caps(true)),
        &TuningPrefs {
            parallel_slots: 3,
            ..prefs()
        },
    );
    assert_eq!(arg_after(&three, "-c"), Some("49152"));
    assert_eq!(arg_after(&three, "-np"), Some("3"));
    assert!(three.args.iter().any(|arg| arg == "--no-kv-unified"));
    assert_eq!(three.context, 16_384);
    assert!(three.device_mb > one.device_mb);
    // One slot keeps llama.cpp's default arguments.
    assert!(!one.args.iter().any(|arg| arg == "-np"));
    // A build without `-np` keeps one slot.
    let unknown = plan(
        &dense(26, 45, 1300),
        &rtx3060(),
        None,
        &TuningPrefs {
            parallel_slots: 3,
            ..prefs()
        },
    );
    assert_eq!(unknown.args, ["-ngl", "99", "-c", "16384", "--no-warmup"]);
}

#[test]
fn unknown_binary_gets_only_historical_arguments() {
    let plan = plan(&dense(26, 45, 1300), &rtx3060(), None, &prefs());
    assert_eq!(plan.kv_cache, KvCacheType::F16);
    assert!(plan.reasons.iter().any(|r| r.contains("full precision")));
    assert_eq!(plan.args, ["-ngl", "99", "-c", "16384", "--no-warmup"]);
}

#[test]
fn context_is_limited_to_what_the_model_was_trained_for() {
    let mut model = dense(26, 45, 1300);
    model.trained_context = Some(8192);
    let plan = plan(&model, &rtx3060(), Some(&caps(true)), &prefs());
    assert_eq!(plan.context, 8192);
    assert_eq!(arg_after(&plan, "-c"), Some("8192"));
}

#[test]
fn prediction_head_is_used_only_when_enabled_and_supported() {
    let dir = std::env::temp_dir().join(format!("pivon-plan-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let draft = dir.join("mtp-model.gguf");
    std::fs::write(&draft, vec![0u8; 1024]).unwrap();
    let mut model = dense(26, 45, 1300);
    model.mtp_companion = Some(draft.clone());
    let mut on = prefs();
    on.speculative = true;
    let plan_on = plan(&model, &rtx3060(), Some(&caps(true)), &on);
    assert_eq!(arg_after(&plan_on, "--spec-type"), Some("draft-mtp"));
    assert_eq!(arg_after(&plan_on, "-md"), Some(draft.to_str().unwrap()));
    assert!(plan(&model, &rtx3060(), Some(&caps(true)), &prefs())
        .speculative_model
        .is_none());
    assert!(plan(&model, &rtx3060(), None, &on)
        .speculative_model
        .is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn unified_memory_counts_card_and_system_use_against_the_same_ram() {
    let mac = MachineFacts {
        gpu_telemetry_available: true,
        gpu: Some(GpuFacts {
            name: None,
            total_mb: 11_468,
            free_mb: 6000,
        }),
        unified_memory: true,
        ram_total_mb: Some(16_384),
        ram_available_mb: Some(6000),
        physical_cores: Some(8),
    };
    let plan_small = plan(&dense(26, 45, 1300), &mac, Some(&caps(true)), &prefs());
    assert_eq!(plan_small.strategy, Strategy::FullGpu);
    assert!(!plan_small.llama_fits);
    // Weights on the card plus host embeddings must fit available RAM.
    assert!(plan_small.device_mb + plan_small.host_mb + 1536 <= 6000);
    // A Mac has a graphics chip that shares memory, not a card.
    assert!(plan_small.unified_memory);
    assert_eq!(
        plan_small.headline(),
        "Runs entirely on your graphics chip."
    );
    assert!(plan_small.reasons[0].contains("shared memory"));
    let card = plan(
        &dense(26, 45, 1300),
        &rtx3060(),
        Some(&caps(true)),
        &prefs(),
    );
    assert_eq!(card.headline(), "Runs entirely on your graphics card.");
}

#[test]
fn real_gemma_header_plan_when_provided() {
    let Ok(path) = std::env::var("PIVON_GGUF_HEADER") else {
        return;
    };
    let file = std::fs::File::open(&path).unwrap();
    let total = std::env::var("PIVON_GGUF_BYTES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| file.metadata().unwrap().len());
    let model = crate::model_info::read_gguf(std::io::BufReader::new(file), total)
        .unwrap()
        .into_model_info(std::path::Path::new(&path), total)
        .unwrap();
    for kv in KvCacheType::ALL {
        let mut p = prefs();
        p.kv_cache = kv;
        let plan = plan(&model, &rtx3060(), Some(&caps(true)), &p);
        eprintln!(
            "{:?}: {:?} device {} MB host {} MB args {:?}",
            kv, plan.strategy, plan.device_mb, plan.host_mb, plan.args
        );
    }
}

#[test]
fn budget_is_worked_out_from_the_hardware_unless_set() {
    let mut config = crate::config::PivonConfig::default();
    let mac = MachineFacts {
        gpu_telemetry_available: true,
        gpu: Some(GpuFacts {
            name: None,
            total_mb: 11_468,
            free_mb: 11_468,
        }),
        unified_memory: true,
        ram_total_mb: Some(16_384),
        ram_available_mb: Some(9000),
        physical_cores: Some(8),
    };
    // Shared memory: half of a 16 GB Mac, so a 9B model at 4-bit fits whole.
    assert_eq!(budget_mb(&config, &mac), 8192);
    // A 6 GB card keeps 1 GiB for the display and other apps.
    assert_eq!(budget_mb(&config, &rtx3060()), 5120);
    // Larger cards keep 15%.
    assert_eq!(automatic_card_budget_mb(8192), 6912);
    assert_eq!(automatic_card_budget_mb(24_576), 20_736);
    assert_eq!(automatic_card_budget_mb(4096), 3072);
    assert_eq!(automatic_card_budget_mb(512), 0);
    assert_eq!(automatic_unified_budget_mb(8192), 4096);
    assert_eq!(automatic_unified_budget_mb(4096), 2048);
    assert_eq!(automatic_unified_budget_mb(3000), 1280, "no 2048 floor");
    assert_eq!(automatic_card_budget_mb(12_288), 10_240);
    // Without a RAM reading there is no automatic budget: the 70% GPU
    // share figure is a hardware cap, not half of RAM.
    let unknown_ram = MachineFacts {
        ram_total_mb: None,
        ..mac.clone()
    };
    assert_eq!(automatic_budget_mb(&unknown_ram), None);
    assert_eq!(budget_mb(&config, &unknown_ram), 0);
    // No graphics memory at all: nothing to put on a GPU.
    let no_gpu = MachineFacts {
        gpu_telemetry_available: false,
        gpu: None,
        unified_memory: false,
        ..rtx3060()
    };
    assert_eq!(budget_mb(&config, &no_gpu), 0);
    // A hand-set value wins everywhere.
    config.model_memory_budget_mb = Some(6144);
    assert_eq!(budget_mb(&config, &mac), 6144);
    assert_eq!(budget_mb(&config, &rtx3060()), 6144);
    assert_eq!(budget_mb(&config, &no_gpu), 6144);
}

#[test]
fn old_fixed_card_budget_in_saved_configs_is_ignored() {
    let mut value = serde_json::to_value(crate::config::PivonConfig::default()).unwrap();
    value["active_vram_budget_mb"] = 3500.into();
    value["heavy_load_vram_threshold_mb"] = 4000.into();
    let config: crate::config::PivonConfig = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(config.model_memory_budget_mb, None);
    assert_eq!(config.heavy_load_threshold_mb, None);
    value["unified_memory_budget_mb"] = 7168.into();
    let config: crate::config::PivonConfig = serde_json::from_value(value).unwrap();
    assert_eq!(config.model_memory_budget_mb, Some(7168));
}

#[test]
fn bonsai_27b_ptq1_clamps_context_and_enables_flash_attn_on_16gb_mac() {
    // Bonsai 2.5 27B PTQ1_0: ~5.93 GB total, 64 hybrid layers (16 attention + 48 recurrent),
    // 256k trained context.
    let layers = 64u32;
    let kv_layers: Vec<KvLayer> = (0..layers)
        .filter(|layer| (layer + 1) % 4 == 0)
        .map(|layer| KvLayer {
            layer,
            elements_per_token: 4 * 512,
            window: None,
        })
        .collect();
    let model = ModelInfo {
        path: "Ternary-Bonsai-2.5-27B-PTQ1_0.gguf".into(),
        format: crate::engines::ModelFormat::Gguf,
        architecture: "qwen35".into(),
        name: Some("Ternary-Bonsai-2.5-27B".into()),
        size_label: Some("27B".into()),
        file_bytes: 5_993_834_848,
        layers,
        embedding_length: Some(5120),
        vocab_size: Some(248_320),
        feed_forward_max: Some(17_408),
        trained_context: Some(262_144),
        quantization: Some("PTQ1_0".into()),
        expert_count: None,
        experts_used: None,
        kv_layers,
        recurrent_state_bytes: 48 * 4 * (128 * 4096 + 3 * 8192),
        weights: WeightSplit {
            layer_dense: vec![78 * MB; layers as usize],
            layer_experts: vec![0; layers as usize],
            output: 360 * MB,
            host_input: 360 * MB,
        },
        mtp_companion: None,
        recommended_sampling: Default::default(),
        input: Default::default(),
    };
    let mac16 = MachineFacts {
        gpu_telemetry_available: true,
        gpu: Some(GpuFacts {
            name: Some("Apple M1 Pro".into()),
            total_mb: 10_922,
            free_mb: 10_922,
        }),
        unified_memory: true,
        ram_total_mb: Some(16_384),
        ram_available_mb: Some(10_500),
        physical_cores: Some(8),
    };
    let mut p = prefs();
    p.budget_mb = automatic_budget_mb(&mac16).unwrap();
    p.context = 16_384;

    let result = plan(&model, &mac16, Some(&caps(true)), &p);
    assert_ne!(result.strategy, Strategy::TooBig);
    assert!(result.context <= 32_768 && result.context >= 4096);
    assert_eq!(
        arg_after(&result, "-c"),
        Some(result.context.to_string().as_str())
    );
    assert_eq!(arg_after(&result, "-fa"), Some("on"));
}

#[test]
fn real_bonsai_27b_ptq1_header_and_plan_if_present_on_disk() {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let path = std::path::PathBuf::from(home)
        .join("Projects/local-model-storage/gguf/Ternary-Bonsai-2.5-27B-PTQ1_0.gguf");
    if !path.is_file() {
        return;
    }
    let info = crate::model_info::inspect_model(&path).expect("real Bonsai PTQ1_0 header parses");
    assert_eq!(info.quantization.as_deref(), Some("PTQ1_0"));
    assert_eq!(
        crate::model_info::gguf_bonsai_quant(&path),
        Some("PTQ1_0")
    );
    let issue = crate::engines::check_model(
        crate::engines::ModelRole::Chat,
        crate::engines::EngineKind::LlamaCpp,
        crate::engines::EngineKind::LlamaCpp,
        &path,
    )
    .expect("upstream llama.cpp rejects real PTQ1_0");
    assert!(issue.resolutions.contains(&crate::engines::Resolution::SwitchEngine {
        engine: crate::engines::EngineKind::BonsaiLlama
    }));
    assert_eq!(
        crate::engines::check_model(
            crate::engines::ModelRole::Chat,
            crate::engines::EngineKind::BonsaiLlama,
            crate::engines::EngineKind::LlamaCpp,
            &path,
        ),
        None
    );

    let mac16 = MachineFacts {
        gpu_telemetry_available: true,
        gpu: Some(GpuFacts {
            name: Some("Apple M1 Pro".into()),
            total_mb: 10_922,
            free_mb: 10_922,
        }),
        unified_memory: true,
        ram_total_mb: Some(16_384),
        ram_available_mb: Some(10_500),
        physical_cores: Some(8),
    };
    let mut p = prefs();
    p.budget_mb = automatic_budget_mb(&mac16).unwrap();
    p.context = 16_384;
    let result = plan(&info, &mac16, Some(&caps(true)), &p);
    eprintln!(
        "REAL BONSAI 27B PTQ1_0: arch={} layers={} kv_layers={} recurrent_mb={} trained_ctx={:?} device_total_mb={} host_input_mb={} -> strategy={:?} ctx={} device_mb={} args={:?}",
        info.architecture,
        info.layers,
        info.kv_layers.len(),
        info.recurrent_state_bytes / MB,
        info.trained_context,
        info.weights.device_total() / MB,
        info.weights.host_input / MB,
        result.strategy,
        result.context,
        result.device_mb,
        result.args
    );
    assert_ne!(result.strategy, Strategy::TooBig);
    assert_eq!(
        arg_after(&result, "-c"),
        Some(result.context.to_string().as_str())
    );
    assert_eq!(arg_after(&result, "-fa"), Some("on"));
}

#[test]
fn synthetic_budget_table_unified_discrete_unknown_and_override() {
    assert_eq!(automatic_unified_budget_mb(16_384), 8192);
    assert_eq!(automatic_unified_budget_mb(4096), 2048);
    assert_eq!(automatic_unified_budget_mb(3000), 1280);
    assert_eq!(automatic_card_budget_mb(4096), 3072);
    assert_eq!(automatic_card_budget_mb(12_288), 10_240);
    assert_eq!(automatic_card_budget_mb(512), 0);
    let unknown_ram = MachineFacts {
        gpu_telemetry_available: true,
        unified_memory: true,
        ram_total_mb: None,
        gpu: Some(GpuFacts { name: None, total_mb: 11_468, free_mb: 11_468 }),
        ..Default::default()
    };
    assert_eq!(automatic_budget_mb(&unknown_ram), None);
    let unavailable = MachineFacts::default();
    assert_eq!(automatic_budget_mb(&unavailable), None);
    let mut config = crate::config::PivonConfig::default();
    assert_eq!(budget_mb(&config, &unavailable), 0);
    config.model_memory_budget_mb = Some(6144);
    assert_eq!(budget_mb(&config, &unavailable), 6144);
    assert_eq!(budget_mb(&config, &unknown_ram), 6144);
}

#[test]
fn unavailable_telemetry_plans_cpu_without_claiming_no_hardware() {
    let machine = MachineFacts::default();
    let plan = plan(&dense(26, 45, 1300), &machine, Some(&caps(true)), &prefs());
    assert_eq!(plan.strategy, Strategy::Cpu);
    assert!(plan
        .reasons
        .iter()
        .any(|reason| reason.contains("No graphics memory reading is available")));
    assert!(!plan.reasons.iter().any(|reason| reason.contains("No supported")));
}

#[test]
fn partial_offload_counts_output_head_on_the_device() {
    let mut model = dense(10, 10, 100);
    model.weights.output = 500 * MB;
    let estimator = Estimator {
        model: &model,
        context: 4096,
        kv: KvCacheType::Q8_0,
        draft_bytes: 0,
        projector_bytes: 0,
        slots: 1,
    };
    let partial = estimator.footprint(1, 0);
    assert!(partial.device >= 510 * MB, "device {}", partial.device);
    let cpu = estimator.footprint(0, 0);
    assert!(cpu.host >= 600 * MB, "host {}", cpu.host);
}

#[test]
fn sliding_window_kv_scales_with_actual_parallel_slots() {
    let mut model = dense(8, 10, 100);
    for layer in &mut model.kv_layers {
        layer.window = Some(512);
        layer.elements_per_token = 16_384;
    }
    let with_slots = |slots| {
        let mut p = prefs();
        p.budget_mb = 5800;
        p.parallel_slots = slots;
        plan(&model, &rtx3060(), Some(&caps(false)), &p)
    };
    let one = with_slots(1);
    let four = with_slots(4);
    let eight = with_slots(8);
    assert_eq!(arg_after(&four, "-np"), Some("4"));
    assert_eq!(arg_after(&eight, "-np"), Some("8"));
    assert!(four.device_mb > one.device_mb + 100, "{} vs {}", four.device_mb, one.device_mb);
    assert!(eight.device_mb > four.device_mb + 100, "{} vs {}", eight.device_mb, four.device_mb);
}

#[test]
fn mlx_plan_is_unknown_fit_not_a_zero_cost_fit() {
    let mut model = dense(10, 10, 100);
    model.format = crate::engines::ModelFormat::Mlx;
    let plan = plan(&model, &rtx3060(), Some(&caps(true)), &prefs());
    assert!(!plan.fit_known);
    assert_eq!(plan.strategy, Strategy::TooBig);
    assert_eq!(plan.headline(), "Memory fit unknown for this model format.");
    assert_eq!(plan.device_mb, model.file_bytes.div_ceil(MB));
    assert!(plan.device_mb > 0);
}
