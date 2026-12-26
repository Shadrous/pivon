use super::download::{configured_model_storage_dir, selected_preset_path};
use anyhow::{Context, Result};
use pivon_core::engines::EngineKind;
use serde::Serialize;

const QWEN35_4B_MLX: &[FolderFile] = &[
    FolderFile {
        path: "chat_template.jinja",
        bytes: 7_756,
        sha256: "a4aee8afcf2e0711942cf848899be66016f8d14a889ff9ede07bca099c28f715",
        url: None,
    },
    FolderFile {
        path: "config.json",
        bytes: 3_366,
        sha256: "f3efc81b2ea8d96a45301037d3ccccbcccdef44a961845c87f286aaddbc6eaaa",
        url: None,
    },
    FolderFile {
        path: "model.safetensors.index.json",
        bytes: 101_944,
        sha256: "52e534c41f7b97708329c85f762e5882bf48bd5955a422c6ae74eba321e6048a",
        url: None,
    },
    FolderFile {
        path: "preprocessor_config.json",
        bytes: 390,
        sha256: "27225450ac9c6529872ee1924fcb0962ff5634834f817040f444118116f4e516",
        url: None,
    },
    FolderFile {
        path: "processor_config.json",
        bytes: 1_300,
        sha256: "14932921ca485d458a04dafd8069fbb0a4505622a48208d19ed247115801385b",
        url: None,
    },
    FolderFile {
        path: "tokenizer.json",
        bytes: 19_989_343,
        sha256: "87a7830d63fcf43bf241c3c5242e96e62dd3fdc29224ca26fed8ea333db72de4",
        url: None,
    },
    FolderFile {
        path: "tokenizer_config.json",
        bytes: 1_139,
        sha256: "e98f1901ac6f0adff67b1d540bfa0c36ac1a0cf59eb72ed78146ef89aafa1182",
        url: None,
    },
    FolderFile {
        path: "video_preprocessor_config.json",
        bytes: 385,
        sha256: "7768af27c1fafa9cc9011c1dc20067e03f8915e03b63504550e11d5066986d13",
        url: None,
    },
    FolderFile {
        path: "vocab.json",
        bytes: 6_722_759,
        sha256: "ce99b4cb2983d118806ce0a8b777a35b093e2000a503ebde25853284c9dfa003",
        url: None,
    },
    FolderFile {
        path: "model.safetensors",
        bytes: 3_034_300_695,
        sha256: "5fb9acd0246866381cf8c5c354c6db1019f6498eec4ccb4f5edcc71ffeacb2db",
        url: None,
    },
];

const QWEN35_9B_MLX: &[FolderFile] = &[
    FolderFile {
        path: "chat_template.jinja",
        bytes: 7_756,
        sha256: "a4aee8afcf2e0711942cf848899be66016f8d14a889ff9ede07bca099c28f715",
        url: None,
    },
    FolderFile {
        path: "config.json",
        bytes: 3_331,
        sha256: "a96942cb6a8a1d3f1d17514d81a1925d04362a6a3233b389d13012211baaa9f8",
        url: None,
    },
    FolderFile {
        path: "model.safetensors.index.json",
        bytes: 123_592,
        sha256: "dd023913fb87cfdae27fb11dcf695117c925833796ccac3c64117d6652d8ff1e",
        url: None,
    },
    FolderFile {
        path: "preprocessor_config.json",
        bytes: 390,
        sha256: "27225450ac9c6529872ee1924fcb0962ff5634834f817040f444118116f4e516",
        url: None,
    },
    FolderFile {
        path: "processor_config.json",
        bytes: 1_300,
        sha256: "14932921ca485d458a04dafd8069fbb0a4505622a48208d19ed247115801385b",
        url: None,
    },
    FolderFile {
        path: "tokenizer.json",
        bytes: 19_989_343,
        sha256: "87a7830d63fcf43bf241c3c5242e96e62dd3fdc29224ca26fed8ea333db72de4",
        url: None,
    },
    FolderFile {
        path: "tokenizer_config.json",
        bytes: 1_139,
        sha256: "e98f1901ac6f0adff67b1d540bfa0c36ac1a0cf59eb72ed78146ef89aafa1182",
        url: None,
    },
    FolderFile {
        path: "video_preprocessor_config.json",
        bytes: 385,
        sha256: "7768af27c1fafa9cc9011c1dc20067e03f8915e03b63504550e11d5066986d13",
        url: None,
    },
    FolderFile {
        path: "vocab.json",
        bytes: 6_722_759,
        sha256: "ce99b4cb2983d118806ce0a8b777a35b093e2000a503ebde25853284c9dfa003",
        url: None,
    },
    FolderFile {
        path: "model-00001-of-00002.safetensors",
        bytes: 5_349_771_222,
        sha256: "a68b87558c6ef43f74c2bd63ce7e9092ceddc3101f3def0030774bae5f42aadd",
        url: None,
    },
    FolderFile {
        path: "model-00002-of-00002.safetensors",
        bytes: 600_449_850,
        sha256: "b0a770bf8469c7f3f18756a0e0283f1c1174344a83e059a4e483f6af4907352d",
        url: None,
    },
];

const STRATA_INKLING_RESOLVE: &str =
    "https://huggingface.co/strata-engine/Inkling-2-Mini-Strata/resolve/5623ceb47d7a01db827460ce1c23e7818a75661b";
/// The tokenizer and the DFlash 2 drafter (stored under the name Strata
/// looks for) come with every Strata pack.
const STRATA_INKLING_TOKENIZER: FolderFile = FolderFile {
    path: "tokenizer.json",
    bytes: 26_178_678,
    sha256: "7f332727f9a3f093dd452a39cc978e6757627e5dad1b0673aa4e75174f236dd6",
    url: None,
};
const STRATA_INKLING_TEMPLATE: FolderFile = FolderFile {
    path: "chat_template.jinja",
    bytes: 6_868,
    sha256: "53a9035f3255945704b5857657cfb00c1165090c0641c4f782a0cbf268cc16dc",
    url: None,
};
const STRATA_INKLING_DRAFTER: FolderFile = FolderFile {
    path: pivon_core::strata::DRAFTER_FILE,
    bytes: 551_600_700,
    sha256: "cf7dbb08560dfd99544af0cdbab2915406fc571f516b19aff0fe113b9458d387",
    url: Some("https://huggingface.co/strata-engine/Inkling-2-Mini-DFlash2/resolve/04ecd36faef74e696f0a7b6b3c119264442a6234/Inkling-2-Mini-DFlash2-mix.safetensors"),
};
const STRATA_INKLING_SQ10: &[FolderFile] = &[
    STRATA_INKLING_TEMPLATE,
    STRATA_INKLING_TOKENIZER,
    STRATA_INKLING_DRAFTER,
    FolderFile {
        path: "Inkling-2-Mini-SQ-10.strata",
        bytes: 10_471_526_400,
        sha256: "ac4d452ad03e4930abd9d46f9c5eec22b2f75a1da45a1e49bd24ccd58b065934",
        url: None,
    },
];
const STRATA_INKLING_SQ15: &[FolderFile] = &[
    STRATA_INKLING_TEMPLATE,
    STRATA_INKLING_TOKENIZER,
    STRATA_INKLING_DRAFTER,
    FolderFile {
        path: "Inkling-2-Mini-SQ-15.strata",
        bytes: 14_348_316_672,
        sha256: "2ea32eed533afba257e2cbee7b073dc2c3da80fe55d1d2d794779b5498e30737",
        url: None,
    },
];
const STRATA_INKLING_SQ20: &[FolderFile] = &[
    STRATA_INKLING_TEMPLATE,
    STRATA_INKLING_TOKENIZER,
    STRATA_INKLING_DRAFTER,
    FolderFile {
        path: "Inkling-2-Mini-SQv2-20.strata",
        bytes: 19_374_768_128,
        sha256: "429671f8eb5b50e593856e6eb82ebb7da9d1f07e99b553438b196f72cc86a6d6",
        url: None,
    },
];

/// Curated, SHA-256-pinned models. GGUF entries are one file; MLX and
/// Strata entries are a pinned file list downloaded into a folder named `filename`, from a
/// fixed repository commit so upstream edits cannot change what is installed.
pub(super) const MODEL_PRESETS: &[ModelPreset] = &[
    ModelPreset {
        id: "qwen35_4b_q4_k_xl",
        label: "Qwen3.5 4B · Q4_K_XL",
        purpose: ModelPurpose::Inference,
        engine: EngineKind::LlamaCpp,
        tier: ModelTier::Recommended,
        summary: "The default. Small, quick and the strongest at using tools for its size; needs about 3 GB of memory plus the conversation.",
        filename: "Qwen3.5-4B-UD-Q4_K_XL.gguf",
        source_url: "https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/resolve/e87f176479d0855a907a41277aca2f8ee7a09523/Qwen3.5-4B-UD-Q4_K_XL.gguf",
        expected_bytes: 2_912_109_728,
        sha256: "b252c5610a42ca82d20fe2a12813e9d069eed89292907e26c783eeb0bc961bc7",
        min_budget_mb: None,
        folder: &[],
    },
    ModelPreset {
        // 8-bit, not 4-bit: below about 2B parameters, 4-bit weights raise
        // missed tool calls (Qwen3-1.7B under NF4: 6.0% -> 17.3%), while
        // 4B and larger models barely change.
        id: "lfm3_1_7b_q8_0",
        label: "LFM3 1.7B · Q8_0",
        purpose: ModelPurpose::Inference,
        engine: EngineKind::LlamaCpp,
        tier: ModelTier::Lighter,
        summary: "Smaller and faster than the default, for older or busy computers. Less reliable with tools and long answers.",
        filename: "LFM3-1.7B-Q8_0.gguf",
        source_url: "https://huggingface.co/LiquidAI/LFM3-1.7B-GGUF/resolve/cd0c74c575b5c416f3011b5b4c298077f26ca8c2/LFM3-1.7B-Q8_0.gguf",
        expected_bytes: 1_846_238_496,
        sha256: "8f6b24182258205e9e01e21f1f24a1f208c1e8115578825d202ce39976af20b6",
        min_budget_mb: None,
        folder: &[],
    },
    ModelPreset {
        id: "qwen35_9b_q4_k_xl",
        label: "Qwen3.5 9B · Q4_K_XL",
        purpose: ModelPurpose::Inference,
        engine: EngineKind::LlamaCpp,
        tier: ModelTier::Stronger,
        summary: "Twice the size and noticeably smarter. Needs about 6 GB; best on computers with 16 GB of memory or an 8 GB graphics card.",
        filename: "Qwen3.5-9B-UD-Q4_K_XL.gguf",
        source_url: "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/3885219b6810b007914f3a7950a8d1b469d598a5/Qwen3.5-9B-UD-Q4_K_XL.gguf",
        expected_bytes: 5_966_095_584,
        sha256: "6f5d30666c2d8ae16a306e616d95341dcf3cc46810df84d7e6f5a7d1e4c1b293",
        min_budget_mb: None,
        folder: &[],
    },
    ModelPreset {
        id: "bonsai_25_27b_q2_0",
        label: "Bonsai 2.5 27B · Q2_0",
        purpose: ModelPurpose::Inference,
        engine: EngineKind::LlamaCpp,
        tier: ModelTier::Stronger,
        summary: "Optional larger-tier 27B ternary model compatible with standard llama.cpp (no second engine needed). Needs ~8–10 GB; best on 16+ GB Macs or 12 GB graphics cards.",
        filename: "Ternary-Bonsai-2.5-27B-Q2_0.gguf",
        source_url: "https://huggingface.co/prism-ml/Ternary-Bonsai-2.5-27B-GGUF/resolve/28a7093cc25bc151cc2b284c5570f12ce343fdcf/Ternary-Bonsai-2.5-27B-Q2_0.gguf",
        expected_bytes: 7_673_194_848,
        sha256: "84496171ca79d4d33fb45612a2afd8303ec494baf916281023b7dc9cb3b3b9fa",
        min_budget_mb: Some(7_680),
        folder: &[],
    },
    ModelPreset {
        id: "bonsai_25_27b_ptq1_0",
        label: "Bonsai 2.5 27B · PTQ1_0",
        purpose: ModelPurpose::Inference,
        engine: EngineKind::BonsaiLlama,
        tier: ModelTier::Recommended,
        summary: "PrismML's compact 1.75-bit ternary 27B model (~6 GB). Fits 16 GB Apple Silicon Macs and 8–12 GB graphics cards with the Bonsai llama.cpp engine.",
        filename: "Ternary-Bonsai-2.5-27B-PTQ1_0.gguf",
        source_url: "https://huggingface.co/prism-ml/Ternary-Bonsai-2.5-27B-GGUF/resolve/28a7093cc25bc151cc2b284c5570f12ce343fdcf/Ternary-Bonsai-2.5-27B-PTQ1_0.gguf",
        expected_bytes: 5_993_834_848,
        sha256: "929560ec9d37cf3cadd4b00cc87b51c570082a628dd830b4692dc0b2ed18dbbe",
        min_budget_mb: Some(7_680),
        folder: &[],
    },
    ModelPreset {
        id: "bonsai_25_27b_pq2_0",
        label: "Bonsai 2.5 27B · PQ2_0",
        purpose: ModelPurpose::Inference,
        engine: EngineKind::BonsaiLlama,
        tier: ModelTier::Stronger,
        summary: "Higher-precision 2-bit packed ternary 27B variant (~7.3 GB) for Bonsai llama.cpp. Best on 16+ GB Macs or 12 GB graphics cards.",
        filename: "Ternary-Bonsai-2.5-27B-PQ2_0.gguf",
        source_url: "https://huggingface.co/prism-ml/Ternary-Bonsai-2.5-27B-GGUF/resolve/28a7093cc25bc151cc2b284c5570f12ce343fdcf/Ternary-Bonsai-2.5-27B-PQ2_0.gguf",
        expected_bytes: 7_253_354_848,
        sha256: "103a11c94324029d8bae3f8152f30bba414730064cfb77438f8589db72e1aa85",
        min_budget_mb: Some(7_680),
        folder: &[],
    },
    ModelPreset {
        id: "qwen35_4b_mlx_4bit",
        label: "Qwen3.5 4B · MLX 4-bit",
        purpose: ModelPurpose::Inference,
        engine: EngineKind::Omlx,
        tier: ModelTier::Recommended,
        summary: "The default model in Apple's MLX format. Comfortable on any Apple Silicon Mac with 8 GB or more.",
        filename: "Qwen3.5-4B-4bit",
        source_url: "https://huggingface.co/mlx-community/Qwen3.5-4B-4bit/resolve/0e7ffd5c629ef7719d4cbc04069232580bfa9d9c",
        expected_bytes: 3_061_129_077,
        sha256: "",
        min_budget_mb: None,
        folder: QWEN35_4B_MLX,
    },
    ModelPreset {
        id: "qwen35_9b_mlx_4bit",
        label: "Qwen3.5 9B · MLX 4-bit",
        purpose: ModelPurpose::Inference,
        engine: EngineKind::Omlx,
        tier: ModelTier::Stronger,
        summary: "Twice the size and noticeably smarter. Best on Macs with 16 GB or more.",
        filename: "Qwen3.5-9B-4bit",
        source_url: "https://huggingface.co/mlx-community/Qwen3.5-9B-4bit/resolve/8b2b98c00a6b4d291155e4890773ca8f769aee53",
        expected_bytes: 5_977_071_067,
        sha256: "",
        min_budget_mb: None,
        folder: QWEN35_9B_MLX,
    },
    ModelPreset {
        id: "inkling2_mini_strata_sq10",
        label: "Inkling 2 Mini · SQ-10",
        purpose: ModelPurpose::Inference,
        engine: EngineKind::Strata,
        tier: ModelTier::Recommended,
        summary: "A 26B mixture-of-experts model built for reasoning and coding, in Strata's smallest format. Needs a Mac with 16 GB or a 12 GB graphics card; 8 GB cards run it slower with help from system memory.",
        filename: "Inkling-2-Mini-SQ-10",
        source_url: STRATA_INKLING_RESOLVE,
        expected_bytes: 11_049_312_646,
        sha256: "",
        min_budget_mb: None,
        folder: STRATA_INKLING_SQ10,
    },
    ModelPreset {
        id: "inkling2_mini_strata_sq15",
        label: "Inkling 2 Mini · SQ-15",
        purpose: ModelPurpose::Inference,
        engine: EngineKind::Strata,
        tier: ModelTier::Stronger,
        summary: "The same model with less compression, so answers are closer to the original. For Macs with 24 GB or 16 GB graphics cards.",
        filename: "Inkling-2-Mini-SQ-15",
        source_url: STRATA_INKLING_RESOLVE,
        expected_bytes: 14_926_102_918,
        sha256: "",
        min_budget_mb: None,
        folder: STRATA_INKLING_SQ15,
    },
    ModelPreset {
        id: "inkling2_mini_strata_sq20",
        label: "Inkling 2 Mini · SQ-20",
        purpose: ModelPurpose::Inference,
        engine: EngineKind::Strata,
        tier: ModelTier::Stronger,
        summary: "Strata's lossless version of the model. For Macs with 32 GB or 24 GB graphics cards.",
        filename: "Inkling-2-Mini-SQ-20",
        source_url: STRATA_INKLING_RESOLVE,
        expected_bytes: 19_952_554_374,
        sha256: "",
        min_budget_mb: None,
        folder: STRATA_INKLING_SQ20,
    },
];

/// One pinned file of a folder (MLX or Strata) preset.
#[derive(Debug, Clone, Copy)]
pub(super) struct FolderFile {
    pub(super) path: &'static str,
    pub(super) bytes: u64,
    pub(super) sha256: &'static str,
    /// Full URL of a file that comes from another repository than the rest.
    pub(super) url: Option<&'static str>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ModelPreset {
    pub(super) id: &'static str,
    pub(super) label: &'static str,
    pub(super) purpose: ModelPurpose,
    pub(super) engine: EngineKind,
    pub(super) tier: ModelTier,
    pub(super) summary: &'static str,
    /// File name (GGUF) or folder name (MLX, Strata) inside the model store.
    pub(super) filename: &'static str,
    /// File URL, or the pinned commit's `resolve` base for a folder.
    pub(super) source_url: &'static str,
    pub(super) expected_bytes: u64,
    /// Empty for folders; each folder file carries its own digest.
    pub(super) sha256: &'static str,
    /// Optional minimum automatic memory budget (MiB) before recommending this
    /// larger-tier preset in Setup (e.g. ~7.5 GiB for 27B ternary models).
    pub(super) min_budget_mb: Option<u64>,
    pub(super) folder: &'static [FolderFile],
}

/// How a preset relates to the default, in words a newcomer can use. The
/// catalog holds each engine's default; [`super::recommend`] moves the mark
/// to the model that suits the user's hardware.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ModelTier {
    Recommended,
    Lighter,
    Stronger,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ModelPurpose {
    Inference,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPresetDto {
    pub id: String,
    pub label: String,
    pub purpose: ModelPurpose,
    pub engine: EngineKind,
    pub tier: ModelTier,
    pub summary: String,
    /// True for MLX and Strata presets, which install as a folder of files.
    pub is_folder: bool,
    pub filename: String,
    pub source_url: String,
    pub expected_bytes: u64,
    pub sha256: String,
    /// Minimum automatic memory budget (MiB) for recommending this preset in Setup.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_budget_mb: Option<u64>,
    pub installed: bool,
    pub installed_path: Option<String>,
    pub selected: bool,
    pub selected_path: Option<String>,
}

/// Return the curated, SHA-256-pinned model choices for every engine and
/// whether they are already present in the configured model store.
pub fn list_model_presets() -> Result<Vec<ModelPresetDto>> {
    let config = crate::settings::get_config();
    let model_dir = configured_model_storage_dir(&config);
    let machine = pivon_core::hardware::machine_facts_recent();
    MODEL_PRESETS
        .iter()
        .map(|preset| {
            let path = model_dir.join(preset.filename);
            let installed = match std::fs::metadata(&path) {
                Ok(metadata) if preset.folder.is_empty() => metadata.is_file(),
                Ok(metadata) => {
                    metadata.is_dir()
                        && preset
                            .folder
                            .iter()
                            .all(|file| path.join(file.path).is_file())
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!(
                            "cannot inspect curated model destination {}",
                            path.display()
                        )
                    })
                }
            };
            Ok(ModelPresetDto {
                id: preset.id.to_string(),
                label: preset.label.to_string(),
                purpose: preset.purpose,
                engine: preset.engine,
                tier: super::recommend::tier_for(preset, &machine),
                summary: preset.summary.to_string(),
                is_folder: !preset.folder.is_empty(),
                filename: preset.filename.to_string(),
                source_url: preset.source_url.to_string(),
                expected_bytes: preset.expected_bytes,
                sha256: preset.sha256.to_string(),
                min_budget_mb: preset.min_budget_mb,
                installed,
                installed_path: installed.then(|| path.to_string_lossy().into_owned()),
                selected: selected_preset_path(&config, preset)
                    .is_some_and(|selected| selected == path),
                selected_path: selected_preset_path(&config, preset)
                    .map(|selected| selected.to_string_lossy().into_owned()),
            })
        })
        .collect()
}

pub(super) fn preset_by_id(id: &str) -> Option<&'static ModelPreset> {
    MODEL_PRESETS.iter().find(|preset| preset.id == id)
}

/// Assess hardware fit for a curated catalog preset (`4.2`).
///
/// If the preset is already installed locally, inspects it offline from disk.
/// Otherwise, for GGUF presets when internet is enabled, fetches only the
/// leading GGUF header via HTTP `Range` and runs the hardware planner.
pub async fn probe_preset_fit(preset_id: &str) -> Result<pivon_core::model_info::ModelFitSummary> {
    let preset = preset_by_id(preset_id)
        .ok_or_else(|| anyhow::anyhow!("unknown model preset '{preset_id}'"))?;
    let config = crate::settings::get_config();
    let machine = pivon_core::hardware::machine_facts(
        pivon_core::process::ProcessRegistry::global().live_server_pid(),
    );
    if preset.engine == EngineKind::Strata {
        return super::recommend::strata_fit_summary(preset, &machine)
            .context("this computer reports no graphics memory");
    }
    let model_dir = configured_model_storage_dir(&config);
    let local_path = model_dir.join(preset.filename);

    if local_path.exists() {
        let info = pivon_core::model_info::inspect_model(&local_path)
            .with_context(|| format!("failed to inspect local model {}", local_path.display()))?;
        return Ok(pivon_core::model_info::assess_model_fit(
            &info,
            &machine,
            config.engine.kv_cache,
        ));
    }

    if !preset.folder.is_empty() {
        anyhow::bail!("pre-download GGUF Range probe applies to GGUF presets only");
    }
    if !config.internet_enabled {
        anyhow::bail!("offline mode is active; enable internet access to probe remote model fit");
    }

    let client = super::download::secure_model_download_client()?;
    pivon_tools::run_with_public_policy(
        pivon_core::model_info::probe_remote_gguf_fit(
            &client,
            preset.source_url,
            preset.expected_bytes,
            preset.filename,
            &machine,
            config.engine.kv_cache,
        ),
        "model fit check",
    )
    .await
}
