use super::download::{configured_model_storage_dir, selected_preset_path};
use anyhow::{Context, Result};
use pivon_core::engines::EngineKind;
use serde::Serialize;

const QWEN35_4B_MLX: &[FolderFile] = &[
    FolderFile {
        path: "chat_template.jinja",
        bytes: 7_756,
        sha256: "a4aee8afcf2e0711942cf848899be66016f8d14a889ff9ede07bca099c28f715",
    },
    FolderFile {
        path: "config.json",
        bytes: 3_366,
        sha256: "f3efc81b2ea8d96a45301037d3ccccbcccdef44a961845c87f286aaddbc6eaaa",
    },
    FolderFile {
        path: "model.safetensors.index.json",
        bytes: 101_944,
        sha256: "52e534c41f7b97708329c85f762e5882bf48bd5955a422c6ae74eba321e6048a",
    },
    FolderFile {
        path: "preprocessor_config.json",
        bytes: 390,
        sha256: "27225450ac9c6529872ee1924fcb0962ff5634834f817040f444118116f4e516",
    },
    FolderFile {
        path: "processor_config.json",
        bytes: 1_300,
        sha256: "14932921ca485d458a04dafd8069fbb0a4505622a48208d19ed247115801385b",
    },
    FolderFile {
        path: "tokenizer.json",
        bytes: 19_989_343,
        sha256: "87a7830d63fcf43bf241c3c5242e96e62dd3fdc29224ca26fed8ea333db72de4",
    },
    FolderFile {
        path: "tokenizer_config.json",
        bytes: 1_139,
        sha256: "e98f1901ac6f0adff67b1d540bfa0c36ac1a0cf59eb72ed78146ef89aafa1182",
    },
    FolderFile {
        path: "video_preprocessor_config.json",
        bytes: 385,
        sha256: "7768af27c1fafa9cc9011c1dc20067e03f8915e03b63504550e11d5066986d13",
    },
    FolderFile {
        path: "vocab.json",
        bytes: 6_722_759,
        sha256: "ce99b4cb2983d118806ce0a8b777a35b093e2000a503ebde25853284c9dfa003",
    },
    FolderFile {
        path: "model.safetensors",
        bytes: 3_034_300_695,
        sha256: "5fb9acd0246866381cf8c5c354c6db1019f6498eec4ccb4f5edcc71ffeacb2db",
    },
];

const QWEN35_9B_MLX: &[FolderFile] = &[
    FolderFile {
        path: "chat_template.jinja",
        bytes: 7_756,
        sha256: "a4aee8afcf2e0711942cf848899be66016f8d14a889ff9ede07bca099c28f715",
    },
    FolderFile {
        path: "config.json",
        bytes: 3_331,
        sha256: "a96942cb6a8a1d3f1d17514d81a1925d04362a6a3233b389d13012211baaa9f8",
    },
    FolderFile {
        path: "model.safetensors.index.json",
        bytes: 123_592,
        sha256: "dd023913fb87cfdae27fb11dcf695117c925833796ccac3c64117d6652d8ff1e",
    },
    FolderFile {
        path: "preprocessor_config.json",
        bytes: 390,
        sha256: "27225450ac9c6529872ee1924fcb0962ff5634834f817040f444118116f4e516",
    },
    FolderFile {
        path: "processor_config.json",
        bytes: 1_300,
        sha256: "14932921ca485d458a04dafd8069fbb0a4505622a48208d19ed247115801385b",
    },
    FolderFile {
        path: "tokenizer.json",
        bytes: 19_989_343,
        sha256: "87a7830d63fcf43bf241c3c5242e96e62dd3fdc29224ca26fed8ea333db72de4",
    },
    FolderFile {
        path: "tokenizer_config.json",
        bytes: 1_139,
        sha256: "e98f1901ac6f0adff67b1d540bfa0c36ac1a0cf59eb72ed78146ef89aafa1182",
    },
    FolderFile {
        path: "video_preprocessor_config.json",
        bytes: 385,
        sha256: "7768af27c1fafa9cc9011c1dc20067e03f8915e03b63504550e11d5066986d13",
    },
    FolderFile {
        path: "vocab.json",
        bytes: 6_722_759,
        sha256: "ce99b4cb2983d118806ce0a8b777a35b093e2000a503ebde25853284c9dfa003",
    },
    FolderFile {
        path: "model-00001-of-00002.safetensors",
        bytes: 5_349_771_222,
        sha256: "a68b87558c6ef43f74c2bd63ce7e9092ceddc3101f3def0030774bae5f42aadd",
    },
    FolderFile {
        path: "model-00002-of-00002.safetensors",
        bytes: 600_449_850,
        sha256: "b0a770bf8469c7f3f18756a0e0283f1c1174344a83e059a4e483f6af4907352d",
    },
];

const EMBEDDINGGEMMA_MLX: &[FolderFile] = &[
    FolderFile {
        path: "added_tokens.json",
        bytes: 35,
        sha256: "50b2f405ba56a26d4913fd772089992252d7f942123cc0a034d96424221ba946",
    },
    FolderFile {
        path: "config.json",
        bytes: 1_726,
        sha256: "8f7e856558357fea02487ff368eac6dd899fcc557290e34efa70ffd4d6ea78e8",
    },
    FolderFile {
        path: "config_sentence_transformers.json",
        bytes: 997,
        sha256: "8eadac15526f83d8950aa8d962a7f4f6e3d678bea71689960194561f33a5f64f",
    },
    FolderFile {
        path: "generation_config.json",
        bytes: 133,
        sha256: "1fb1efd221c1ca88a736d1b36cb47d754c177677e222acb3b1e5424c5d664870",
    },
    FolderFile {
        path: "model.safetensors.index.json",
        bytes: 46_809,
        sha256: "98a2ae36bcda747cb785d60ed521bd5a31c36406fc23117ad8435bc4cb32735b",
    },
    FolderFile {
        path: "modules.json",
        bytes: 573,
        sha256: "5b5649645fb756dad1a8e2efe7872d3bb32bc00b93c95f276dd17f474eedccdc",
    },
    FolderFile {
        path: "sentence_bert_config.json",
        bytes: 58,
        sha256: "5ea26221ce733ace29a3897360e7c6ac8816b2ca0f7306657d69e594fece7325",
    },
    FolderFile {
        path: "special_tokens_map.json",
        bytes: 662,
        sha256: "2f7b0adf4fb469770bb1490e3e35df87b1dc578246c5e7e6fc76ecf33213a397",
    },
    FolderFile {
        path: "tokenizer.json",
        bytes: 33_385_008,
        sha256: "6852f8d561078cc0cebe70ca03c5bfdd0d60a45f9d2e0e1e4cc05b68e9ec329e",
    },
    FolderFile {
        path: "tokenizer.model",
        bytes: 4_689_074,
        sha256: "1299c11d7cf632ef3b4e11937501358ada021bbdf7c47638d13c0ee982f2e79c",
    },
    FolderFile {
        path: "tokenizer_config.json",
        bytes: 1_155_346,
        sha256: "9076840490613047bc9115963ee96b7702018b0d26ba644240bf856efda93118",
    },
    FolderFile {
        path: "model.safetensors",
        bytes: 173_210_751,
        sha256: "f2366c4c0dfdac15b30548ee44c9e06d7e7c0eb0bd13d26279f953fe2c9b278a",
    },
];

/// Curated, SHA-256-pinned models. GGUF entries are one file; MLX entries
/// are a pinned file list downloaded into a folder named `filename`, from a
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
        folder: &[],
    },
    ModelPreset {
        id: "embeddinggemma2_q8_0",
        label: "EmbeddingGemma 2 · Q8_0",
        purpose: ModelPurpose::Embedding,
        engine: EngineKind::LlamaCpp,
        tier: ModelTier::Recommended,
        summary: "Turns your documents into searchable vectors on the processor, leaving the graphics hardware for chat. Works across many languages and with code.",
        filename: "embeddinggemma-2-Q8_0.gguf",
        source_url: "https://huggingface.co/ggml-org/embeddinggemma-2-GGUF/resolve/6ea3e3a309d12a4779cfda98b8c19800d2d5da71/embeddinggemma-2-Q8_0.gguf",
        expected_bytes: 309_855_456,
        sha256: "2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135",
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
        folder: QWEN35_9B_MLX,
    },
    ModelPreset {
        id: "embeddinggemma_300m_mlx_4bit",
        label: "EmbeddingGemma 300M · MLX 4-bit",
        purpose: ModelPurpose::Embedding,
        engine: EngineKind::Omlx,
        tier: ModelTier::Recommended,
        summary: "Small document-search model for oMLX. It is saved next to the chat model, which oMLX requires.",
        filename: "embeddinggemma-300m-4bit",
        source_url: "https://huggingface.co/mlx-community/embeddinggemma-300m-4bit/resolve/5d9ef074df3957afc5c77127f208fddbc3c54187",
        expected_bytes: 212_491_172,
        sha256: "",
        folder: EMBEDDINGGEMMA_MLX,
    },
];

/// One pinned file of a folder (MLX) preset.
#[derive(Debug, Clone, Copy)]
pub(super) struct FolderFile {
    pub(super) path: &'static str,
    pub(super) bytes: u64,
    pub(super) sha256: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ModelPreset {
    pub(super) id: &'static str,
    pub(super) label: &'static str,
    pub(super) purpose: ModelPurpose,
    pub(super) engine: EngineKind,
    pub(super) tier: ModelTier,
    pub(super) summary: &'static str,
    /// File name (GGUF) or folder name (MLX) inside the model store.
    pub(super) filename: &'static str,
    /// File URL, or the pinned commit's `resolve` base for a folder.
    pub(super) source_url: &'static str,
    pub(super) expected_bytes: u64,
    /// Empty for folders; each folder file carries its own digest.
    pub(super) sha256: &'static str,
    pub(super) folder: &'static [FolderFile],
}

/// How a preset relates to the default, in words a newcomer can use.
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
    Embedding,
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
    /// True for MLX presets, which install as a folder of files.
    pub is_folder: bool,
    pub filename: String,
    pub source_url: String,
    pub expected_bytes: u64,
    pub sha256: String,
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
                tier: preset.tier,
                summary: preset.summary.to_string(),
                is_folder: !preset.folder.is_empty(),
                filename: preset.filename.to_string(),
                source_url: preset.source_url.to_string(),
                expected_bytes: preset.expected_bytes,
                sha256: preset.sha256.to_string(),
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
pub async fn probe_preset_fit(
    preset_id: &str,
) -> Result<pivon_core::model_info::ModelFitSummary> {
    let preset = preset_by_id(preset_id)
        .ok_or_else(|| anyhow::anyhow!("unknown model preset '{preset_id}'"))?;
    let config = crate::settings::get_config();
    let machine = pivon_core::hardware::machine_facts(None);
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
    pivon_core::model_info::probe_remote_gguf_fit(
        &client,
        preset.source_url,
        preset.expected_bytes,
        preset.filename,
        &machine,
        config.engine.kv_cache,
    )
    .await
}
