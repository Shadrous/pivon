//! Non-starting first-run dependency checks and setup path persistence.

use anyhow::{anyhow, bail, Context, Result};
use piertanova_core::config::PiertanovaConfig;
use piertanova_core::engines::EngineKind;
use piertanova_mcp_client::McpServersConfig;
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::env;
use std::ffi::OsStr;
use std::io::Read;
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

const PROBE_TIMEOUT: Duration = Duration::from_millis(450);
const MODEL_RESPONSE_LIMIT: usize = 64 * 1024;
const MAX_MODEL_DOWNLOAD_BYTES: u64 = 5 * 1024 * 1024 * 1024;

const GEMMA_E2B_MLX: &[FolderFile] = &[
    FolderFile {
        path: "chat_template.jinja",
        bytes: 17_336,
        sha256: "2f1b4d75d067bae3fe44e676721c7f077d243bc007156cb9c2f8b5836613d082",
    },
    FolderFile {
        path: "config.json",
        bytes: 6_395,
        sha256: "6397cb6eca41b911d1dcab74e17941351057bd759284052a2331918ff6f9246c",
    },
    FolderFile {
        path: "generation_config.json",
        bytes: 208,
        sha256: "d4226bbe3117d2d253ba4609720ba82c6c4ce4627a9a6ae05387c78983ac03de",
    },
    FolderFile {
        path: "model.safetensors.index.json",
        bytes: 218_323,
        sha256: "edb157dbf495e23f37377af4a628a9ad13c4ee7937f93ccb36ec9e9a19940f16",
    },
    FolderFile {
        path: "processor_config.json",
        bytes: 1_316,
        sha256: "de3e580aebdc98272d4c4547daffe6525fcbae18a83a0e0bcf0d7444d4ee6f37",
    },
    FolderFile {
        path: "tokenizer.json",
        bytes: 32_169_626,
        sha256: "cc8d3a0ce36466ccc1278bf987df5f71db1719b9ca6b4118264f45cb627bfe0f",
    },
    FolderFile {
        path: "tokenizer_config.json",
        bytes: 2_740,
        sha256: "080d9e1aff284e2f6043889cd05367966f7c7b80e025fbc0b06745e218158656",
    },
    // Weights last: a folder without them is visibly incomplete to the engine.
    FolderFile {
        path: "model.safetensors",
        bytes: 3_550_670_554,
        sha256: "038e39a37a7667373d2c3991375446b10c96ae1d717a68674870343db376b76e",
    },
];

const GEMMA_E4B_MLX: &[FolderFile] = &[
    FolderFile {
        path: "chat_template.jinja",
        bytes: 17_336,
        sha256: "2f1b4d75d067bae3fe44e676721c7f077d243bc007156cb9c2f8b5836613d082",
    },
    FolderFile {
        path: "config.json",
        bytes: 6_628,
        sha256: "780ccb3a514a5f1ced161d383f948fc22eca9b84b752ca19494f625bd9bad7a6",
    },
    FolderFile {
        path: "generation_config.json",
        bytes: 208,
        sha256: "d4226bbe3117d2d253ba4609720ba82c6c4ce4627a9a6ae05387c78983ac03de",
    },
    FolderFile {
        path: "model.safetensors.index.json",
        bytes: 240_961,
        sha256: "f8accac59ee7efe87e0c298c854610b262c3cadd477407503147c71209ff0093",
    },
    FolderFile {
        path: "processor_config.json",
        bytes: 1_316,
        sha256: "de3e580aebdc98272d4c4547daffe6525fcbae18a83a0e0bcf0d7444d4ee6f37",
    },
    FolderFile {
        path: "tokenizer.json",
        bytes: 32_169_626,
        sha256: "cc8d3a0ce36466ccc1278bf987df5f71db1719b9ca6b4118264f45cb627bfe0f",
    },
    FolderFile {
        path: "tokenizer_config.json",
        bytes: 2_740,
        sha256: "080d9e1aff284e2f6043889cd05367966f7c7b80e025fbc0b06745e218158656",
    },
    FolderFile {
        path: "model.safetensors",
        bytes: 5_146_800_534,
        sha256: "932b8271fc3fe65adcc78b96c10c6268bbfb13e8f67d1358727c0d6ee97e1eff",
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
const MODEL_PRESETS: &[ModelPreset] = &[
    ModelPreset {
        id: "gemma4_e2b_q4_k_xl",
        label: "Gemma 4 E2B QAT · Q4_K_XL",
        purpose: ModelPurpose::Inference,
        engine: EngineKind::LlamaCpp,
        tier: ModelTier::Recommended,
        summary: "The default. Small, fast and good at tools; fits a 6 GB graphics card with room for a long conversation.",
        filename: "gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf",
        source_url: "https://huggingface.co/unsloth/gemma-4-E2B-it-qat-GGUF/resolve/main/gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf",
        expected_bytes: 2_620_370_976,
        sha256: "e531007218dfab990486a5de7676a6932d6ea8dea233d1f698d7c21cf8a16889",
        folder: &[],
    },
    ModelPreset {
        id: "gemma4_e2b_q2_k_xl",
        label: "Gemma 4 E2B QAT · Q2_K_XL",
        purpose: ModelPurpose::Inference,
        engine: EngineKind::LlamaCpp,
        tier: ModelTier::Lighter,
        summary: "The same model compressed harder. About 430 MB smaller for tight memory, at a noticeable cost in accuracy.",
        filename: "gemma-4-E2B-it-qat-UD-Q2_K_XL.gguf",
        source_url: "https://huggingface.co/unsloth/gemma-4-E2B-it-qat-GGUF/resolve/66a399f68ddd113b06dff02fca9523e55465d11d/gemma-4-E2B-it-qat-UD-Q2_K_XL.gguf",
        expected_bytes: 2_186_186_784,
        sha256: "0a5bbc20f91f92da96ab4870fa71b356c45b8500a7b8b9c3e0eb48359b72da28",
        folder: &[],
    },
    ModelPreset {
        id: "nomic_embed_v2_q4_k_m",
        label: "Nomic Embed Text v2 · Q4_K_M",
        purpose: ModelPurpose::Embedding,
        engine: EngineKind::LlamaCpp,
        tier: ModelTier::Recommended,
        summary: "Turns your documents into searchable vectors on the processor, leaving the graphics card for chat.",
        filename: "nomic-embed-text-v2-moe.Q4_K_M.gguf",
        source_url: "https://huggingface.co/nomic-ai/nomic-embed-text-v2-moe-GGUF/resolve/main/nomic-embed-text-v2-moe.Q4_K_M.gguf",
        expected_bytes: 344_120_288,
        sha256: "b5fb2811647b8ef461519a68a3bf67014a84a66a130c8a2af9413ff9f06d3f22",
        folder: &[],
    },
    ModelPreset {
        id: "gemma4_e2b_mlx_4bit",
        label: "Gemma 4 E2B · MLX 4-bit",
        purpose: ModelPurpose::Inference,
        engine: EngineKind::Omlx,
        tier: ModelTier::Recommended,
        summary: "The default model in Apple's MLX format. Comfortable on any Apple Silicon Mac with 8 GB or more.",
        filename: "gemma-4-e2b-it-4bit",
        source_url: "https://huggingface.co/mlx-community/gemma-4-e2b-it-4bit/resolve/238767527555cb75a05732a84dff5d6ba0dd6809",
        expected_bytes: 3_583_086_498,
        sha256: "",
        folder: GEMMA_E2B_MLX,
    },
    ModelPreset {
        id: "gemma4_e4b_mlx_4bit",
        label: "Gemma 4 E4B · MLX 4-bit",
        purpose: ModelPurpose::Inference,
        engine: EngineKind::Omlx,
        tier: ModelTier::Stronger,
        summary: "About twice the size and noticeably smarter. Best on Macs with 16 GB or more.",
        filename: "gemma-4-e4b-it-4bit",
        source_url: "https://huggingface.co/mlx-community/gemma-4-e4b-it-4bit/resolve/475b9088d29754a3379866cf5aeb6b41acd313c2",
        expected_bytes: 5_179_239_349,
        sha256: "",
        folder: GEMMA_E4B_MLX,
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
struct FolderFile {
    path: &'static str,
    bytes: u64,
    sha256: &'static str,
}

#[derive(Debug, Clone, Copy)]
struct ModelPreset {
    id: &'static str,
    label: &'static str,
    purpose: ModelPurpose,
    engine: EngineKind,
    tier: ModelTier,
    summary: &'static str,
    /// File name (GGUF) or folder name (MLX) inside the model store.
    filename: &'static str,
    /// File URL, or the pinned commit's `resolve` base for a folder.
    source_url: &'static str,
    expected_bytes: u64,
    /// Empty for folders; each folder file carries its own digest.
    sha256: &'static str,
    folder: &'static [FolderFile],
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

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ModelDownloadPhase {
    Starting,
    Downloading,
    Verifying,
    Selecting,
    Completed,
    Canceled,
    Failed,
}

/// Progress for one fixed, checksummed model preset download.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelDownloadStatusDto {
    pub operation_id: u64,
    pub preset_id: String,
    pub label: String,
    pub phase: ModelDownloadPhase,
    pub received_bytes: u64,
    pub total_bytes: Option<u64>,
    pub selected_path: Option<String>,
    pub detail: Option<String>,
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

struct ModelDownloadOperation {
    status: Arc<Mutex<ModelDownloadStatusDto>>,
    cancellation: CancellationToken,
}

static NEXT_MODEL_DOWNLOAD_ID: AtomicU64 = AtomicU64::new(1);
static MODEL_DOWNLOADS: OnceLock<Mutex<HashMap<u64, ModelDownloadOperation>>> = OnceLock::new();

fn model_downloads() -> &'static Mutex<HashMap<u64, ModelDownloadOperation>> {
    MODEL_DOWNLOADS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Stable state vocabulary used by the setup UI and other frontends.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DependencyState {
    NotConfigured,
    Missing,
    Installed,
    Stopped,
    Starting,
    Running,
    Ready,
    Failed,
    BlockedOffline,
    Unknown,
}

/// A dependency observation. `None` means that setup did not make that
/// observation; a missing observation is never represented as `false`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DependencyStatusDto {
    pub id: String,
    pub label: String,
    pub state: DependencyState,
    pub configured: bool,
    pub configured_path: Option<String>,
    pub installed: Option<bool>,
    pub running: Option<bool>,
    pub ready: Option<bool>,
    pub optional: bool,
    pub detail: Option<String>,
}

/// Current setup status, with file installation separated from live service
/// readiness. Reading this DTO never starts an inference, embedding, search,
/// or MCP process.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SetupStatusDto {
    /// Engine serving the chat model; older clients may omit it.
    #[serde(default)]
    pub engine_kind: piertanova_core::engines::EngineKind,
    #[serde(default)]
    pub embedding_engine_kind: piertanova_core::engines::EngineKind,
    pub offline_mode: bool,
    pub local_chat_ready: bool,
    pub rag_dependencies_ready: bool,
    pub inference_runtime: DependencyStatusDto,
    pub inference_model: DependencyStatusDto,
    pub cpu_embedding_model: DependencyStatusDto,
    pub cpu_embedding_backend: DependencyStatusDto,
    pub searxng: DependencyStatusDto,
    pub mcp_config: DependencyStatusDto,
    pub mcp_programs: Vec<DependencyStatusDto>,
}

/// Read current setup status without initializing runtime services or starting
/// their lazy child processes.
pub async fn get_setup_status() -> Result<SetupStatusDto> {
    let config = crate::settings::get_config();
    get_setup_status_for(&config).await
}

/// Validate and persist the llama-server path, preserving every other setting.
/// Model paths are saved through `engine_setup`, which checks compatibility.
/// A missing file may be saved so the status view can explain the problem.
pub async fn save_inference_runtime_path(path: String) -> Result<SetupStatusDto> {
    let config = crate::settings::update_config(|config| apply_runtime_path(config, &path))?;
    get_setup_status_for(&config).await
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

/// Start a managed download for one fixed curated model ID. The caller only
/// supplies the ID; source URL, filename, destination and digest stay Rust-owned.
pub fn start_model_download(preset_id: &str) -> Result<ModelDownloadStatusDto> {
    let preset =
        preset_by_id(preset_id).ok_or_else(|| anyhow!("unknown curated model preset ID"))?;
    let config = crate::settings::get_config();

    let model_dir = configured_model_storage_dir(&config);
    let destination = model_dir.join(preset.filename);
    let operation_id = NEXT_MODEL_DOWNLOAD_ID.fetch_add(1, Ordering::Relaxed);
    let status = Arc::new(Mutex::new(ModelDownloadStatusDto {
        operation_id,
        preset_id: preset.id.to_string(),
        label: preset.label.to_string(),
        phase: ModelDownloadPhase::Starting,
        received_bytes: 0,
        total_bytes: None,
        selected_path: None,
        detail: None,
    }));
    let cancellation = CancellationToken::new();
    let operation = ModelDownloadOperation {
        status: Arc::clone(&status),
        cancellation: cancellation.clone(),
    };
    {
        let mut operations = model_downloads()
            .lock()
            .map_err(|_| anyhow!("model download operation registry is unavailable"))?;
        let active_count = operations
            .values()
            .filter(|operation| {
                operation
                    .status
                    .lock()
                    .map(|status| {
                        !matches!(
                            status.phase,
                            ModelDownloadPhase::Completed
                                | ModelDownloadPhase::Canceled
                                | ModelDownloadPhase::Failed
                        )
                    })
                    .unwrap_or(true)
            })
            .count();
        if active_count >= 2 {
            bail!("At most two model downloads can run at once.");
        }
        if operations.values().any(|operation| {
            operation
                .status
                .lock()
                .map(|status| {
                    status.preset_id == preset.id
                        && !matches!(
                            status.phase,
                            ModelDownloadPhase::Completed
                                | ModelDownloadPhase::Canceled
                                | ModelDownloadPhase::Failed
                        )
                })
                .unwrap_or(false)
        }) {
            bail!("A download for this model preset is already in progress.");
        }
        // Keep a small recent terminal history for UI status refreshes.
        while operations.len() >= 32 {
            let oldest_terminal = operations
                .iter()
                .filter_map(|(id, operation)| {
                    operation
                        .status
                        .lock()
                        .ok()
                        .filter(|status| {
                            matches!(
                                status.phase,
                                ModelDownloadPhase::Completed
                                    | ModelDownloadPhase::Canceled
                                    | ModelDownloadPhase::Failed
                            )
                        })
                        .map(|_| *id)
                })
                .min();
            match oldest_terminal {
                Some(id) => {
                    operations.remove(&id);
                }
                None => bail!("Model download history is full; wait for an active download."),
            }
        }
        operations.insert(operation_id, operation);
    }

    let status_for_task = Arc::clone(&status);
    let selection_baseline = config.clone();
    tokio::spawn(async move {
        run_model_download(
            preset,
            destination,
            selection_baseline,
            status_for_task,
            cancellation,
        )
        .await;
    });
    snapshot_status(&status)
}

/// Return the latest progress and terminal result for a model operation.
pub fn get_model_download_status(operation_id: u64) -> Result<ModelDownloadStatusDto> {
    let operations = model_downloads()
        .lock()
        .map_err(|_| anyhow!("model download operation registry is unavailable"))?;
    let operation = operations
        .get(&operation_id)
        .ok_or_else(|| anyhow!("model download operation was not found or has expired"))?;
    snapshot_status(&operation.status)
}

/// Request cancellation. Terminal and selecting operations are already beyond
/// the safe cancellation point and return their current truthful state.
pub fn cancel_model_download(operation_id: u64) -> Result<ModelDownloadStatusDto> {
    let operations = model_downloads()
        .lock()
        .map_err(|_| anyhow!("model download operation registry is unavailable"))?;
    let operation = operations
        .get(&operation_id)
        .ok_or_else(|| anyhow!("model download operation was not found or has expired"))?;
    let mut status = operation
        .status
        .lock()
        .map_err(|_| anyhow!("model download status is unavailable"))?;
    if !matches!(
        status.phase,
        ModelDownloadPhase::Selecting
            | ModelDownloadPhase::Completed
            | ModelDownloadPhase::Canceled
            | ModelDownloadPhase::Failed
    ) {
        operation.cancellation.cancel();
        status.detail = Some("Cancellation requested; cleaning up the partial download.".into());
    }
    Ok(status.clone())
}

/// Cancel active model transfers during application shutdown and wait for their
/// owned partial files to be closed and removed before runtime teardown.
pub async fn cancel_active_model_downloads() {
    let active = model_downloads()
        .lock()
        .map(|operations| {
            operations
                .values()
                .filter_map(|operation| {
                    operation.status.lock().ok().and_then(|status| {
                        (!matches!(
                            status.phase,
                            ModelDownloadPhase::Selecting
                                | ModelDownloadPhase::Completed
                                | ModelDownloadPhase::Canceled
                                | ModelDownloadPhase::Failed
                        ))
                        .then(|| operation.cancellation.clone())
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    for cancellation in &active {
        cancellation.cancel();
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let still_active = model_downloads()
            .lock()
            .map(|operations| {
                operations.values().any(|operation| {
                    operation
                        .status
                        .lock()
                        .map(|status| {
                            !matches!(
                                status.phase,
                                ModelDownloadPhase::Completed
                                    | ModelDownloadPhase::Canceled
                                    | ModelDownloadPhase::Failed
                            )
                        })
                        .unwrap_or(true)
                })
            })
            .unwrap_or(false);
        if !still_active || tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn preset_by_id(id: &str) -> Option<&'static ModelPreset> {
    MODEL_PRESETS.iter().find(|preset| preset.id == id)
}

fn configured_model_storage_dir(config: &PiertanovaConfig) -> PathBuf {
    let current_model = config.resolve_model_path();
    configured_model_storage_dir_for_resolved(
        config,
        current_model.is_file().then_some(current_model.as_path()),
    )
}

fn configured_model_storage_dir_for_resolved(
    config: &PiertanovaConfig,
    existing_model: Option<&Path>,
) -> PathBuf {
    if let Some(parent) = existing_model.and_then(Path::parent) {
        return parent.to_path_buf();
    }
    if config.model_path.is_absolute() {
        return config.model_path.clone();
    }
    if let Ok(relative_to_data) = config.model_path.strip_prefix("data") {
        return config.resolve_data_dir().join(relative_to_data);
    }
    config.resolve_path(&config.model_path)
}

fn selected_preset_path(config: &PiertanovaConfig, preset: &ModelPreset) -> Option<PathBuf> {
    match preset.purpose {
        ModelPurpose::Inference => {
            (config.model_file == preset.filename).then(|| config.resolve_model_path())
        }
        ModelPurpose::Embedding => {
            let path = config.resolve_embedding_model_path();
            (path.file_name().and_then(OsStr::to_str) == Some(preset.filename)).then_some(path)
        }
    }
}

fn secure_model_download_client() -> Result<Client> {
    let client = Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let url = attempt.url();
            let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
            let trusted_host = host == "huggingface.co"
                || host.ends_with(".huggingface.co")
                || host.ends_with(".hf.co");
            if url.scheme() == "https" && trusted_host {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .context("could not create model download client")?;
    Ok(client)
}

async fn run_model_download(
    preset: &'static ModelPreset,
    destination: PathBuf,
    selection_baseline: PiertanovaConfig,
    status: Arc<Mutex<ModelDownloadStatusDto>>,
    cancellation: CancellationToken,
) {
    let result = async {
        let client = secure_model_download_client()?;
        let model_dir = destination
            .parent()
            .context("model destination has no parent directory")?;
        let network = || crate::settings::get_config().require_public_network("Model download");
        let verified_path = if preset.folder.is_empty() {
            download_or_verify_with_client(
                preset,
                preset.source_url,
                model_dir,
                &client,
                &status,
                &cancellation,
                network,
            )
            .await?
        } else {
            download_or_verify_folder(preset, model_dir, &client, &status, &cancellation, network)
                .await?
        };
        persist_selected_preset(preset, &verified_path, &selection_baseline)?;
        set_download_completed(&status, &verified_path)?;
        Ok::<(), anyhow::Error>(())
    }
    .await;

    if let Err(error) = result {
        if cancellation.is_cancelled() {
            let already_failed = status
                .lock()
                .map(|status| status.phase == ModelDownloadPhase::Failed)
                .unwrap_or(true);
            if !already_failed {
                let _ = set_download_phase(
                    &status,
                    ModelDownloadPhase::Canceled,
                    Some("Operation canceled. Any incomplete download file was cleaned up."),
                );
            }
        } else {
            let detail = error.to_string();
            let _ = set_download_phase(&status, ModelDownloadPhase::Failed, Some(&detail));
        }
    }
}

/// Install a folder preset one pinned file at a time. Each file is verified
/// and atomically published on its own, so an interrupted download resumes by
/// re-verifying finished files. Selection begins only after the last file.
async fn download_or_verify_folder(
    preset: &ModelPreset,
    model_dir: &Path,
    client: &Client,
    status: &Arc<Mutex<ModelDownloadStatusDto>>,
    cancellation: &CancellationToken,
    network_allowed: impl Fn() -> Result<()>,
) -> Result<PathBuf> {
    let folder = model_dir.join(preset.filename);
    match tokio::fs::symlink_metadata(&folder).await {
        Ok(metadata) if metadata.file_type().is_dir() => {}
        Ok(_) => bail!(
            "A non-folder entry already exists at the curated model destination; it was preserved."
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error)
                .with_context(|| format!("cannot inspect model destination {}", folder.display()))
        }
    }
    let count = preset.folder.len();
    for (index, file) in preset.folder.iter().enumerate() {
        if cancellation.is_cancelled() {
            bail!("model download canceled");
        }
        {
            let mut current = status
                .lock()
                .map_err(|_| anyhow!("model download status is unavailable"))?;
            current.label = format!("{} · file {} of {count}", preset.label, index + 1);
        }
        let part = ModelPreset {
            filename: file.path,
            expected_bytes: file.bytes,
            sha256: file.sha256,
            folder: &[],
            ..*preset
        };
        let url = format!("{}/{}", preset.source_url, file.path);
        download_or_verify_file(
            &part,
            &url,
            &folder,
            client,
            status,
            cancellation,
            &network_allowed,
            index + 1 == count,
        )
        .await?;
    }
    if let Ok(mut current) = status.lock() {
        current.label = preset.label.to_string();
    }
    Ok(folder)
}

async fn download_or_verify_with_client(
    preset: &ModelPreset,
    source_url: &str,
    model_dir: &Path,
    client: &Client,
    status: &Arc<Mutex<ModelDownloadStatusDto>>,
    cancellation: &CancellationToken,
    network_allowed: impl Fn() -> Result<()>,
) -> Result<PathBuf> {
    download_or_verify_file(
        preset,
        source_url,
        model_dir,
        client,
        status,
        cancellation,
        &network_allowed,
        true,
    )
    .await
}

/// Verify or download one pinned file. `finish` moves the operation to its
/// selection phase afterwards; folder downloads pass it only for the last file.
#[allow(clippy::too_many_arguments)]
async fn download_or_verify_file(
    preset: &ModelPreset,
    source_url: &str,
    model_dir: &Path,
    client: &Client,
    status: &Arc<Mutex<ModelDownloadStatusDto>>,
    cancellation: &CancellationToken,
    network_allowed: &impl Fn() -> Result<()>,
    finish: bool,
) -> Result<PathBuf> {
    let destination = model_dir.join(preset.filename);
    match tokio::fs::symlink_metadata(&destination).await {
        Ok(metadata) if metadata.file_type().is_file() => {
            set_download_phase(status, ModelDownloadPhase::Verifying, None)?;
            let (sha256, bytes) = hash_file(&destination, status, cancellation).await?;
            if !sha256.eq_ignore_ascii_case(preset.sha256) {
                bail!("A file with this preset filename already exists, but its SHA-256 does not match. It was preserved and not overwritten.");
            }
            set_received_bytes(status, bytes, Some(bytes))?;
            if finish {
                begin_model_selection(status, cancellation)?;
            }
            return Ok(destination);
        }
        Ok(_) => bail!(
            "A non-file entry already exists at the curated model destination; it was preserved."
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| {
                format!("cannot inspect model destination {}", destination.display())
            })
        }
    }

    network_allowed()?;
    tokio::fs::create_dir_all(model_dir)
        .await
        .with_context(|| format!("cannot create model directory {}", model_dir.display()))?;
    set_download_phase(status, ModelDownloadPhase::Downloading, None)?;
    let response = tokio::select! {
        _ = cancellation.cancelled() => bail!("model download canceled"),
        response = piertanova_tools::run_with_public_policy(
            async {
                client
                    .get(source_url)
                    .send()
                    .await
                    .map_err(|_| anyhow!("could not connect to the curated model source"))
            },
            "model download",
        ) => response?,
    };
    if response.status().is_redirection() {
        bail!("The curated model source redirected outside the trusted HTTPS hosts.");
    }
    if !response.status().is_success() {
        bail!(
            "The curated model source returned HTTP status {}.",
            response.status().as_u16()
        );
    }
    let total_bytes = response.content_length();
    if total_bytes.is_some_and(|bytes| bytes > MAX_MODEL_DOWNLOAD_BYTES) {
        bail!("The source advertised a model larger than the 5 GiB safety limit.");
    }
    if total_bytes.is_some_and(|bytes| bytes != preset.expected_bytes) {
        bail!("The curated model source advertised an unexpected file size.");
    }
    set_total_bytes(status, total_bytes)?;

    let temporary = model_dir.join(format!(
        ".{}.{}.part",
        preset.filename,
        uuid::Uuid::new_v4()
    ));
    let mut partial = PartialModelFile::create(temporary).await?;
    let mut response = response;
    let mut hasher = Sha256::new();
    let mut received = 0_u64;
    let mut network_policy_poll = tokio::time::interval(Duration::from_millis(250));
    network_policy_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    network_policy_poll.tick().await;
    let transfer = async {
        loop {
            let chunk = tokio::select! {
                _ = cancellation.cancelled() => bail!("model download canceled"),
                _ = network_policy_poll.tick() => {
                    network_allowed()?;
                    continue;
                },
                chunk = piertanova_tools::run_with_public_policy(
                    async {
                        response
                            .chunk()
                            .await
                            .map_err(|_| anyhow!("network transfer failed while downloading the model"))
                    },
                    "model download",
                ) => chunk?,
            };
            let Some(chunk) = chunk else { break };
            let chunk_len = u64::try_from(chunk.len()).context("model chunk length overflow")?;
            received = received
                .checked_add(chunk_len)
                .context("model download byte count overflow")?;
            if received > MAX_MODEL_DOWNLOAD_BYTES {
                bail!("The model download exceeded the 5 GiB safety limit.");
            }
            if cancellation.is_cancelled() {
                bail!("model download canceled");
            }
            hasher.update(&chunk);
            partial
                .file
                .as_mut()
                .context("partial model file is already closed")?
                .write_all(&chunk)
                .await
                .context("could not write the partial model file")?;
            set_received_bytes(status, received, total_bytes)?;
        }
        let file = partial
            .file
            .as_mut()
            .context("partial model file is already closed")?;
        file.flush()
            .await
            .context("could not flush the partial model file")?;
        file.sync_all()
            .await
            .context("could not persist the partial model file")?;
        Ok::<(), anyhow::Error>(())
    }
    .await;
    if let Err(error) = transfer {
        return Err(cleanup_failed_partial(&mut partial, status, error).await);
    }
    partial.close();

    let validation = async {
        network_allowed()?;
        if total_bytes.is_some_and(|total| total != received) {
            bail!("The model transfer ended before the advertised content length.");
        }
        set_download_phase(status, ModelDownloadPhase::Verifying, None)?;
        let actual_sha256 = format!("{:x}", hasher.finalize());
        if !actual_sha256.eq_ignore_ascii_case(preset.sha256) {
            bail!(
                "The downloaded model failed its curated SHA-256 check; it will not be installed."
            );
        }
        network_allowed()?;
        if cancellation.is_cancelled() {
            bail!("model download canceled");
        }
        set_total_bytes(status, Some(received))?;
        if finish {
            begin_model_selection(status, cancellation)?;
        }
        Ok::<(), anyhow::Error>(())
    }
    .await;
    if let Err(error) = validation {
        return Err(cleanup_failed_partial(&mut partial, status, error).await);
    }

    // Hard-linking a fully flushed sibling temp file publishes it atomically
    // and fails if another writer created the destination in the meantime.
    let publish = std::fs::hard_link(&partial.path, &destination).map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            anyhow!("A model file appeared at the destination during download; it was preserved and not overwritten.")
        } else {
            anyhow!(error).context(format!(
                "cannot atomically install model at {}",
                destination.display()
            ))
        }
    });
    if let Err(error) = publish {
        return Err(cleanup_failed_partial(&mut partial, status, error).await);
    }
    if let Err(error) = partial.discard().await {
        let detail = format!(
            "The verified model was installed at {}, but staging-file cleanup could not be confirmed: {error:#}",
            destination.display()
        );
        let _ = set_download_phase(status, ModelDownloadPhase::Failed, Some(&detail));
        return Err(anyhow!(detail));
    }
    Ok(destination)
}

struct PartialModelFile {
    path: PathBuf,
    file: Option<tokio::fs::File>,
}

impl PartialModelFile {
    async fn create(path: PathBuf) -> Result<Self> {
        let file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await
            .with_context(|| format!("cannot create partial model file {}", path.display()))?;
        Ok(Self {
            path,
            file: Some(file),
        })
    }

    fn close(&mut self) {
        drop(self.file.take());
    }

    async fn discard(&mut self) -> Result<()> {
        self.close();
        match tokio::fs::remove_file(&self.path).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error).with_context(|| {
                format!(
                    "could not remove partial model file {}",
                    self.path.display()
                )
            }),
        }
    }
}

async fn cleanup_failed_partial(
    partial: &mut PartialModelFile,
    status: &Arc<Mutex<ModelDownloadStatusDto>>,
    operation_error: anyhow::Error,
) -> anyhow::Error {
    match partial.discard().await {
        Ok(()) => operation_error,
        Err(cleanup_error) => {
            let detail = format!(
                "{operation_error:#}; could not confirm removal of partial model file {}: {cleanup_error:#}",
                partial.path.display()
            );
            let _ = set_download_phase(status, ModelDownloadPhase::Failed, Some(&detail));
            anyhow!(detail)
        }
    }
}

impl Drop for PartialModelFile {
    fn drop(&mut self) {
        // Take first so Windows closes the handle before removing the exact
        // per-operation staging path.
        self.file.take();
        let _ = std::fs::remove_file(&self.path);
    }
}

async fn hash_file(
    path: &Path,
    status: &Arc<Mutex<ModelDownloadStatusDto>>,
    cancellation: &CancellationToken,
) -> Result<(String, u64)> {
    let mut file = tokio::fs::File::open(path)
        .await
        .with_context(|| format!("cannot verify existing model {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut bytes = 0_u64;
    let mut buffer = vec![0_u8; 1024 * 1024];
    loop {
        let count = tokio::select! {
            _ = cancellation.cancelled() => bail!("model verification canceled"),
            count = tokio::io::AsyncReadExt::read(&mut file, &mut buffer) => count.context("could not read existing model for verification")?,
        };
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
        bytes = bytes
            .checked_add(count as u64)
            .context("verified model byte count overflow")?;
        set_received_bytes(status, bytes, None)?;
    }
    Ok((format!("{:x}", hasher.finalize()), bytes))
}

fn persist_selected_preset(
    preset: &ModelPreset,
    path: &Path,
    baseline: &PiertanovaConfig,
) -> Result<()> {
    crate::settings::update_config(|config| {
        ensure_preset_selection_unchanged(config, baseline, preset, path)?;
        apply_selected_preset(config, preset, path)
    })?;
    Ok(())
}

fn ensure_preset_selection_unchanged(
    current: &PiertanovaConfig,
    baseline: &PiertanovaConfig,
    preset: &ModelPreset,
    destination: &Path,
) -> Result<()> {
    let user_selection_unchanged = match preset.purpose {
        ModelPurpose::Inference => {
            current.model_path == baseline.model_path && current.model_file == baseline.model_file
        }
        ModelPurpose::Embedding => {
            current.model_path == baseline.model_path
                && current.embedding_model_file == baseline.embedding_model_file
        }
    };
    let expected_model_dir = configured_model_storage_dir(current);
    let target_dir = destination.parent().unwrap_or_else(|| Path::new(""));
    if !user_selection_unchanged || expected_model_dir != target_dir {
        bail!("Model settings changed while this file downloaded. The verified file remains at {}; it was not selected. Start the preset again to use the current settings.", destination.display());
    }
    Ok(())
}

fn apply_selected_preset(
    config: &mut PiertanovaConfig,
    preset: &ModelPreset,
    path: &Path,
) -> Result<()> {
    match preset.purpose {
        ModelPurpose::Inference => {
            config.model_path = path
                .parent()
                .context("model destination has no parent directory")?
                .to_path_buf();
            config.model_file = preset.filename.to_string();
        }
        ModelPurpose::Embedding => {
            config.embedding_model_file = preset.filename.to_string();
        }
    }
    Ok(())
}

fn snapshot_status(status: &Arc<Mutex<ModelDownloadStatusDto>>) -> Result<ModelDownloadStatusDto> {
    status
        .lock()
        .map(|status| status.clone())
        .map_err(|_| anyhow!("model download status is unavailable"))
}

fn set_download_phase(
    status: &Arc<Mutex<ModelDownloadStatusDto>>,
    phase: ModelDownloadPhase,
    detail: Option<&str>,
) -> Result<()> {
    let mut status = status
        .lock()
        .map_err(|_| anyhow!("model download status is unavailable"))?;
    status.phase = phase;
    status.detail = detail.map(str::to_string);
    Ok(())
}

fn set_download_completed(status: &Arc<Mutex<ModelDownloadStatusDto>>, path: &Path) -> Result<()> {
    let mut status = status
        .lock()
        .map_err(|_| anyhow!("model download status is unavailable"))?;
    status.phase = ModelDownloadPhase::Completed;
    status.selected_path = Some(path.to_string_lossy().into_owned());
    status.detail = Some("SHA-256 verified and preset selection saved.".into());
    Ok(())
}

fn begin_model_selection(
    status: &Arc<Mutex<ModelDownloadStatusDto>>,
    cancellation: &CancellationToken,
) -> Result<()> {
    let mut status = status
        .lock()
        .map_err(|_| anyhow!("model download status is unavailable"))?;
    if cancellation.is_cancelled() {
        bail!("model download canceled");
    }
    status.phase = ModelDownloadPhase::Selecting;
    status.detail = None;
    Ok(())
}

fn set_received_bytes(
    status: &Arc<Mutex<ModelDownloadStatusDto>>,
    received: u64,
    total: Option<u64>,
) -> Result<()> {
    let mut status = status
        .lock()
        .map_err(|_| anyhow!("model download status is unavailable"))?;
    status.received_bytes = received;
    if total.is_some() {
        status.total_bytes = total;
    }
    Ok(())
}

fn set_total_bytes(status: &Arc<Mutex<ModelDownloadStatusDto>>, total: Option<u64>) -> Result<()> {
    status
        .lock()
        .map(|mut status| status.total_bytes = total)
        .map_err(|_| anyhow!("model download status is unavailable"))
}

fn apply_runtime_path(config: &mut PiertanovaConfig, path: &str) -> Result<()> {
    config.server_path = validate_selected_path(path, "llama-server executable", None)?;
    Ok(())
}

async fn get_setup_status_for(config: &PiertanovaConfig) -> Result<SetupStatusDto> {
    let client = Client::builder()
        .timeout(PROBE_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("could not create bounded setup status client")?;

    use piertanova_core::engines::EngineKind;
    let inference_model_path = config.resolve_model_path();
    let embedding_model_path = config.resolve_embedding_model_path();
    if config.engine.kind != EngineKind::LlamaCpp
        || config.engine.embedding_kind != EngineKind::LlamaCpp
    {
        return engine_setup_status_for(config, &client).await;
    }
    let inference_model = gguf_status(
        "inference_model",
        "Inference model file",
        &inference_model_path,
        false,
    );
    let cpu_embedding_model = gguf_status(
        "cpu_embedding_model",
        "CPU embedding model file",
        &embedding_model_path,
        true,
    );
    let runtime_path = config.resolve_server_path();
    let runtime_file = file_status(
        "inference_runtime",
        "llama-server executable",
        &runtime_path,
        false,
        None,
    );
    let runtime_available = runtime_file.installed == Some(true);

    let host = loopback_authority(&config.server_host);
    let inference_probe = if let Some(host) = host.as_deref() {
        let url = format!("http://{host}:{}", config.server_port);
        probe_llama_server(&client, &url, &inference_model_path).await
    } else {
        RuntimeProbe::unknown(if config.internet_enabled {
            format!(
                "Setup status only probes loopback inference endpoints; '{}' was not contacted.",
                config.server_host
            )
        } else {
            format!(
                "Offline mode blocks the configured non-loopback inference endpoint '{}'.",
                config.server_host
            )
        })
    };
    let inference_runtime = runtime_status(runtime_file, inference_probe.clone());
    let inference_model = apply_model_probe(inference_model, &inference_probe);

    let embedding_url = format!("http://127.0.0.1:{}", config.embedding_server_port);
    let embedding_probe = probe_llama_server(&client, &embedding_url, &embedding_model_path).await;
    let embedding_probe = explain_lazy_embedding_probe(
        embedding_probe,
        runtime_available,
        cpu_embedding_model.ready == Some(true),
    );
    let embedding_runtime_file = file_status(
        "cpu_embedding_backend",
        "CPU embedding backend",
        &runtime_path,
        true,
        None,
    );
    let cpu_embedding_backend = runtime_status(embedding_runtime_file, embedding_probe.clone());
    let cpu_embedding_model = apply_model_probe(cpu_embedding_model, &embedding_probe);

    let offline_mode = !config.internet_enabled;
    let searxng_owner = crate::searxng::status().await;
    let searxng = managed_searxng_dependency(searxng_owner, offline_mode);

    let (mcp_config, mcp_programs) = inspect_mcp(config, offline_mode);
    let inference_file_ready = inference_model.ready == Some(true);
    let endpoint_compatible = inference_probe.running != Some(true) || inference_probe.ready;
    let local_chat_ready = inference_file_ready && runtime_available && endpoint_compatible;
    let rag_dependencies_ready = cpu_embedding_model.ready == Some(true)
        && runtime_available
        && (embedding_probe.running != Some(true) || embedding_probe.ready);

    Ok(SetupStatusDto {
        engine_kind: config.engine.kind,
        embedding_engine_kind: config.engine.embedding_kind,
        offline_mode,
        local_chat_ready,
        rag_dependencies_ready,
        inference_runtime,
        inference_model,
        cpu_embedding_model,
        cpu_embedding_backend,
        searxng,
        mcp_config,
        mcp_programs,
    })
}

/// Setup status when either role uses an engine other than llama.cpp.
/// Like the llama path, this never starts an engine.
async fn engine_setup_status_for(
    config: &PiertanovaConfig,
    client: &Client,
) -> Result<SetupStatusDto> {
    use piertanova_core::engines::{
        check_embedding_sharing, check_model, find_omlx_executable, EngineKind, ModelRole,
    };
    let engine = config.engine.kind;
    let embedding_engine = config.engine.embedding_kind;
    let chat_path = config.resolve_model_path();
    let embedding_path = config.resolve_embedding_model_path();
    let host = loopback_authority(&config.server_host);
    let base_url = host
        .as_deref()
        .map(|host| format!("http://{host}:{}", config.server_port));

    // Chat runtime
    let mut inference_runtime = match engine {
        EngineKind::Omlx => match find_omlx_executable(config.engine.omlx_executable.as_deref()) {
            Some(path) => file_status("inference_runtime", "oMLX engine", &path, false, None),
            None => owned_status(OwnedStatus {
                id: "inference_runtime",
                label: "oMLX engine",
                state: DependencyState::Missing,
                configured: true,
                configured_path: None,
                installed: Some(false),
                running: None,
                ready: Some(false),
                optional: false,
                detail: Some("oMLX is not installed. Install it from the engine section.".into()),
            }),
        },
        EngineKind::OpenaiCompatible => owned_status(OwnedStatus {
            id: "inference_runtime",
            label: "External OpenAI-compatible server",
            state: DependencyState::Unknown,
            configured: true,
            configured_path: base_url.clone(),
            installed: None,
            running: None,
            ready: None,
            optional: false,
            detail: Some("Piertanova never starts or stops this server.".into()),
        }),
        EngineKind::LlamaCpp => file_status(
            "inference_runtime",
            "llama-server executable",
            &config.resolve_server_path(),
            false,
            None,
        ),
    };
    let runtime_available = match engine {
        EngineKind::OpenaiCompatible => true,
        _ => inference_runtime.installed == Some(true),
    };

    // Chat model
    let chat_issue = check_model(ModelRole::Chat, engine, embedding_engine, &chat_path);
    let mut inference_model = model_selection_status(
        "inference_model",
        "Chat model",
        &chat_path,
        false,
        chat_issue.as_ref().map(ToString::to_string),
        engine,
    );

    // Live probe of the chat server (never starts it).
    let mut chat_running = None;
    if let Some(base_url) = &base_url {
        let expected = (engine != EngineKind::LlamaCpp).then(|| config.model_file.clone());
        let probe = probe_engine_server(client, base_url, engine, expected.as_deref()).await;
        chat_running = probe.running;
        inference_runtime = runtime_status(inference_runtime, probe.clone());
        inference_model = apply_model_probe(inference_model, &probe);
    }
    let chat_ready = chat_issue.is_none()
        && runtime_available
        && (engine == EngineKind::OpenaiCompatible || inference_model.ready == Some(true))
        && chat_running.is_none_or(|running| !running || inference_runtime.ready == Some(true));

    // Embeddings
    let embedding_issue = check_model(
        ModelRole::Embedding,
        embedding_engine,
        engine,
        &embedding_path,
    )
    .or_else(|| check_embedding_sharing(&config.engine, &chat_path, &embedding_path));
    let cpu_embedding_model = model_selection_status(
        "cpu_embedding_model",
        "Embedding model",
        &embedding_path,
        true,
        embedding_issue.as_ref().map(ToString::to_string),
        embedding_engine,
    );
    let cpu_embedding_backend = if embedding_engine == EngineKind::LlamaCpp {
        let runtime_path = config.resolve_server_path();
        let mut backend = file_status(
            "cpu_embedding_backend",
            "CPU embedding backend",
            &runtime_path,
            true,
            None,
        );
        backend.detail = Some(
            "Embeddings run on a managed CPU llama-server that starts when indexing or searching."
                .into(),
        );
        backend
    } else {
        owned_status(OwnedStatus {
            id: "cpu_embedding_backend",
            label: "Embedding backend",
            state: if embedding_issue.is_some() {
                DependencyState::Failed
            } else {
                DependencyState::Stopped
            },
            configured: true,
            configured_path: base_url.clone(),
            installed: None,
            running: chat_running,
            ready: Some(embedding_issue.is_none()),
            optional: true,
            detail: Some(match &embedding_issue {
                Some(issue) => issue.to_string(),
                None => format!(
                    "Embeddings share the {} chat server and start with it.",
                    embedding_engine.display_name()
                ),
            }),
        })
    };
    let rag_dependencies_ready = embedding_issue.is_none()
        && cpu_embedding_model.ready == Some(true)
        && cpu_embedding_backend.ready != Some(false)
        && (embedding_engine != EngineKind::LlamaCpp
            || cpu_embedding_backend.installed == Some(true));

    let offline_mode = !config.internet_enabled;
    let searxng = managed_searxng_dependency(crate::searxng::status().await, offline_mode);
    let (mcp_config, mcp_programs) = inspect_mcp(config, offline_mode);
    Ok(SetupStatusDto {
        engine_kind: engine,
        embedding_engine_kind: embedding_engine,
        offline_mode,
        local_chat_ready: chat_ready,
        rag_dependencies_ready,
        inference_runtime,
        inference_model,
        cpu_embedding_model,
        cpu_embedding_backend,
        searxng,
        mcp_config,
        mcp_programs,
    })
}

/// Status of a selected model file or folder for its engine.
fn model_selection_status(
    id: &str,
    label: &str,
    path: &Path,
    optional: bool,
    issue: Option<String>,
    engine: piertanova_core::engines::EngineKind,
) -> DependencyStatusDto {
    use piertanova_core::engines::{detect_model_format, EngineKind, ModelFormat};
    if engine == EngineKind::OpenaiCompatible {
        return owned_status(OwnedStatus {
            id,
            label,
            state: DependencyState::Unknown,
            configured: true,
            configured_path: path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned()),
            installed: None,
            running: None,
            ready: None,
            optional,
            detail: Some("The external server provides this model.".into()),
        });
    }
    if engine == EngineKind::LlamaCpp && issue.is_none() {
        return gguf_status(id, label, path, optional);
    }
    let format = detect_model_format(path);
    let installed = path.exists();
    let ready = issue.is_none() && matches!(format, Ok(ModelFormat::Mlx | ModelFormat::Gguf));
    owned_status(OwnedStatus {
        id,
        label,
        state: if ready {
            DependencyState::Installed
        } else if installed {
            DependencyState::Failed
        } else {
            DependencyState::Missing
        },
        configured: true,
        configured_path: Some(path.display().to_string()),
        installed: Some(installed),
        running: None,
        ready: Some(ready),
        optional,
        detail: Some(match (issue, format) {
            (Some(issue), _) => issue,
            (None, Ok(format)) => format!(
                "{} model found; it is not loaded by this status check.",
                format.display_name()
            ),
            (None, Err(error)) => error.to_string(),
        }),
    })
}

/// Probe a running engine without starting it. llama.cpp keeps the
/// path-identity check; other engines are matched by model ID, with the
/// managed API key for oMLX.
async fn probe_engine_server(
    client: &Client,
    base_url: &str,
    engine: piertanova_core::engines::EngineKind,
    expected_model_id: Option<&str>,
) -> RuntimeProbe {
    use piertanova_core::engines::EngineKind;
    let request = |path: &str| {
        let builder = client.get(format!("{base_url}{path}"));
        if engine == EngineKind::Omlx {
            builder.bearer_auth(piertanova_core::process::managed_engine_api_key())
        } else {
            builder
        }
    };
    let healthy = matches!(
        request(engine.health_path()).send().await,
        Ok(response) if response.status().is_success()
    );
    if !healthy {
        return RuntimeProbe {
            running: Some(false),
            ready: false,
            state: DependencyState::Stopped,
            detail: Some(format!(
                "{} is not running; it starts when chat needs it.",
                engine.display_name()
            )),
            model_match: None,
        };
    }
    let Some(expected) = expected_model_id else {
        return RuntimeProbe {
            running: Some(true),
            ready: true,
            state: DependencyState::Ready,
            detail: None,
            model_match: None,
        };
    };
    let mut response = match request("/v1/models").send().await {
        Ok(response) if response.status().is_success() => response,
        Ok(response) => {
            return RuntimeProbe {
                running: Some(true),
                ready: false,
                state: DependencyState::Failed,
                detail: Some(format!(
                    "The server is running, but /v1/models returned HTTP {}. It may be another program on this port.",
                    response.status()
                )),
                model_match: Some(false),
            }
        }
        Err(error) => {
            return RuntimeProbe {
                running: Some(true),
                ready: false,
                state: DependencyState::Failed,
                detail: Some(format!("/v1/models failed: {error}")),
                model_match: Some(false),
            }
        }
    };
    let matches = read_bounded_body(&mut response, MODEL_RESPONSE_LIMIT)
        .await
        .ok()
        .and_then(|body| serde_json::from_slice::<serde_json::Value>(&body).ok())
        .and_then(|value| value.get("data").and_then(|data| data.as_array()).cloned())
        .is_some_and(|models| {
            models
                .iter()
                .any(|model| model.get("id").and_then(|id| id.as_str()) == Some(expected))
        });
    RuntimeProbe {
        running: Some(true),
        ready: matches,
        state: if matches {
            DependencyState::Ready
        } else {
            DependencyState::Failed
        },
        detail: (!matches).then(|| format!("The running server does not list model '{expected}'.")),
        model_match: Some(matches),
    }
}

fn managed_searxng_dependency(
    status: piertanova_core::searxng::SearxngStatus,
    offline: bool,
) -> DependencyStatusDto {
    use piertanova_core::searxng::SearxngState;

    let state = if offline {
        DependencyState::BlockedOffline
    } else {
        match status.state {
            SearxngState::Stopped if status.installed => DependencyState::Installed,
            SearxngState::Stopped => DependencyState::Stopped,
            SearxngState::Starting => DependencyState::Starting,
            SearxngState::Ready => DependencyState::Ready,
            SearxngState::Failed | SearxngState::Conflict => DependencyState::Failed,
            SearxngState::MissingRuntime => DependencyState::Missing,
            SearxngState::BlockedOffline => DependencyState::BlockedOffline,
        }
    };
    let detail = if offline {
        match status.running {
            Some(true) => "Search is blocked by offline mode. The managed SearXNG process is still running; process state is reported separately.".to_string(),
            Some(false) => "Search is blocked by offline mode. The managed SearXNG process is not running.".to_string(),
            None => "Search is blocked by offline mode. The managed SearXNG process state is unavailable.".to_string(),
        }
    } else {
        status.detail.unwrap_or_else(|| match status.state {
            SearxngState::Stopped if status.installed => {
                "The bundled SearXNG runtime is installed and will start with the application."
                    .into()
            }
            SearxngState::Stopped => "The bundled SearXNG runtime has not been started.".into(),
            _ => "Managed SearXNG status is unavailable.".into(),
        })
    };
    dependency(DependencyInput {
        id: "searxng",
        label: "Bundled SearXNG search",
        state,
        configured: true,
        configured_path: Some(&status.endpoint),
        installed: Some(status.installed),
        running: status.running,
        ready: if offline { Some(false) } else { status.ready },
        optional: true,
        detail: Some(&detail),
    })
}

#[derive(Clone)]
struct RuntimeProbe {
    running: Option<bool>,
    ready: bool,
    state: DependencyState,
    detail: Option<String>,
    model_match: Option<bool>,
}

impl RuntimeProbe {
    fn unknown(detail: String) -> Self {
        Self {
            running: None,
            ready: false,
            state: DependencyState::Unknown,
            detail: Some(detail),
            model_match: None,
        }
    }
}

async fn probe_llama_server(
    client: &Client,
    base_url: &str,
    expected_model: &Path,
) -> RuntimeProbe {
    let health = match client.get(format!("{base_url}/health")).send().await {
        Ok(response) if response.status().is_success() => response,
        Ok(response) if response.status() == StatusCode::SERVICE_UNAVAILABLE => {
            return RuntimeProbe {
                running: Some(true),
                ready: false,
                state: DependencyState::Starting,
                detail: Some("The loopback server is starting or still loading a model.".into()),
                model_match: None,
            };
        }
        Ok(response) => {
            return RuntimeProbe::unknown(format!(
                "Loopback endpoint returned HTTP {} for /health; no model was loaded.",
                response.status()
            ));
        }
        Err(error) if error.is_connect() => {
            return RuntimeProbe {
                running: Some(false),
                ready: false,
                state: DependencyState::Stopped,
                detail: Some(
                    "No llama-server health endpoint is listening; it starts when needed.".into(),
                ),
                model_match: None,
            };
        }
        Err(error) if error.is_timeout() => {
            return RuntimeProbe::unknown(format!(
                "The loopback server health endpoint did not respond before the setup probe timed out: {error}"
            ));
        }
        Err(error) => {
            return RuntimeProbe::unknown(format!(
                "Could not confirm the loopback server health endpoint: {error}"
            ));
        }
    };
    drop(health);

    let mut response = match client.get(format!("{base_url}/v1/models")).send().await {
        Ok(response) => response,
        Err(error) => {
            return RuntimeProbe {
                running: Some(true),
                ready: false,
                state: DependencyState::Failed,
                detail: Some(format!(
                    "The health endpoint responded, but /v1/models failed: {error}"
                )),
                model_match: Some(false),
            };
        }
    };
    if !response.status().is_success() {
        return RuntimeProbe {
            running: Some(true),
            ready: false,
            state: DependencyState::Failed,
            detail: Some(format!(
                "The health endpoint responded, but /v1/models returned HTTP {}.",
                response.status()
            )),
            model_match: Some(false),
        };
    }
    let body = match read_bounded_body(&mut response, MODEL_RESPONSE_LIMIT).await {
        Ok(body) => body,
        Err(error) => {
            return RuntimeProbe {
                running: Some(true),
                ready: false,
                state: DependencyState::Failed,
                detail: Some(format!(
                    "Could not read a bounded /v1/models response: {error}"
                )),
                model_match: Some(false),
            };
        }
    };
    let value: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(error) => {
            return RuntimeProbe {
                running: Some(true),
                ready: false,
                state: DependencyState::Failed,
                detail: Some(format!("/v1/models returned invalid JSON: {error}")),
                model_match: Some(false),
            };
        }
    };
    let models = value.get("data").and_then(serde_json::Value::as_array);
    let matching: Vec<&str> = models
        .into_iter()
        .flatten()
        .filter_map(|model| model.get("id").and_then(serde_json::Value::as_str))
        .filter(|id| model_id_matches(id, expected_model))
        .collect();
    if matching.len() == 1 {
        RuntimeProbe {
            running: Some(true),
            ready: true,
            state: DependencyState::Ready,
            detail: Some(format!(
                "Loopback health and configured model identity confirmed ({}).",
                matching[0]
            )),
            model_match: Some(true),
        }
    } else {
        let reason = if models.is_none() {
            "The server responded, but /v1/models did not contain a model list.".to_string()
        } else if matching.is_empty() {
            format!(
                "The server is running, but /v1/models does not identify the configured model '{}'.",
                expected_model.display()
            )
        } else {
            "The server returned multiple entries matching the configured model, so its identity is ambiguous.".to_string()
        };
        RuntimeProbe {
            running: Some(true),
            ready: false,
            state: DependencyState::Failed,
            detail: Some(reason),
            model_match: Some(false),
        }
    }
}

async fn read_bounded_body(response: &mut reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        bail!("response exceeds the {} byte setup probe limit", limit);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .context("failed while reading response")?
    {
        if body.len().saturating_add(chunk.len()) > limit {
            bail!("response exceeds the {} byte setup probe limit", limit);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn model_id_matches(id: &str, configured_path: &Path) -> bool {
    normalized_path(Path::new(id)) == normalized_path(configured_path)
}

fn normalized_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .trim_start_matches("//?/")
        .to_ascii_lowercase()
}

fn apply_model_probe(mut model: DependencyStatusDto, probe: &RuntimeProbe) -> DependencyStatusDto {
    if let Some(matches) = probe.model_match {
        if !matches {
            model.ready = Some(false);
            model.detail = Some(format!(
                "{} The configured model file is not the unambiguous model served by the loopback backend.",
                probe.detail.as_deref().unwrap_or("The active model could not be confirmed.")
            ));
        }
    }
    model
}

fn runtime_status(mut runtime: DependencyStatusDto, probe: RuntimeProbe) -> DependencyStatusDto {
    runtime.running = probe.running;
    runtime.ready = Some(probe.ready);
    runtime.state = match (probe.state, runtime.installed) {
        (DependencyState::Stopped, Some(false)) => DependencyState::Missing,
        (DependencyState::Stopped, _) => DependencyState::Stopped,
        (DependencyState::Unknown, _) => DependencyState::Unknown,
        (state, _) => state,
    };
    if probe.detail.is_some() {
        runtime.detail = probe.detail;
    }
    runtime
}

fn explain_lazy_embedding_probe(
    mut probe: RuntimeProbe,
    runtime_installed: bool,
    model_ready: bool,
) -> RuntimeProbe {
    if !(runtime_installed && model_ready) || probe.ready {
        return probe;
    }

    let lifecycle = "Piertanova starts its managed CPU embedding backend automatically when indexing or semantic search first needs embeddings; setup status does not start it.";
    match probe.state {
        DependencyState::Stopped => {
            probe.detail = Some(format!(
                "No embedding server is listening at the configured loopback endpoint. {lifecycle}"
            ));
        }
        DependencyState::Unknown => {
            let detail = probe
                .detail
                .take()
                .unwrap_or_else(|| "The embedding endpoint could not be confirmed.".to_string());
            probe.detail = Some(format!("{detail} {lifecycle}"));
        }
        _ => {}
    }
    probe
}

fn inspect_mcp(
    config: &PiertanovaConfig,
    offline: bool,
) -> (DependencyStatusDto, Vec<DependencyStatusDto>) {
    let path = piertanova_core::mcp::configured_mcp_path(config);
    inspect_mcp_path(&path, offline)
}

fn inspect_mcp_path(path: &Path, offline: bool) -> (DependencyStatusDto, Vec<DependencyStatusDto>) {
    if !path.exists() {
        return (
            dependency(DependencyInput {
                id: "mcp_config",
                label: "Optional MCP configuration",
                state: DependencyState::NotConfigured,
                configured: false,
                configured_path: Some(&path.to_string_lossy()),
                installed: Some(false),
                running: None,
                ready: None,
                optional: true,
                detail: Some("No MCP server configuration file was found."),
            }),
            Vec::new(),
        );
    }
    let configured = match McpServersConfig::load(path) {
        Ok(configured) => configured,
        Err(error) => {
            return (
                dependency(DependencyInput {
                    id: "mcp_config",
                    label: "Optional MCP configuration",
                    state: DependencyState::Failed,
                    configured: true,
                    configured_path: Some(&path.to_string_lossy()),
                    installed: Some(true),
                    running: None,
                    ready: Some(false),
                    optional: true,
                    detail: Some(&format!("MCP configuration could not be read: {error}")),
                }),
                Vec::new(),
            );
        }
    };
    let mut servers: Vec<_> = configured.mcp_servers.into_iter().collect();
    servers.sort_by(|left, right| left.0.cmp(&right.0));
    let config_state = if offline && !servers.is_empty() {
        DependencyState::BlockedOffline
    } else {
        DependencyState::Installed
    };
    let mcp_config = dependency(DependencyInput {
        id: "mcp_config",
        label: "Optional MCP configuration",
        state: config_state,
        configured: true,
        configured_path: Some(&path.to_string_lossy()),
        installed: Some(true),
        running: None,
        ready: Some(!offline || servers.is_empty()),
        optional: true,
        detail: Some(if offline && !servers.is_empty() {
            "Configuration is valid, but configured MCP programs are blocked while offline."
        } else if servers.is_empty() {
            "Configuration is valid and contains no MCP programs."
        } else {
            "Configuration is valid. Status inspection does not launch MCP programs."
        }),
    });
    let programs = servers
        .into_iter()
        .map(|(name, entry)| {
            let found = find_program(&entry.command, entry.cwd.as_deref());
            let state = if offline {
                DependencyState::BlockedOffline
            } else if found.is_some() {
                DependencyState::Installed
            } else {
                DependencyState::Missing
            };
            let detail = if offline {
                format!(
                    "MCP program '{}' was not started because offline mode blocks external stdio processes. Executable {}.",
                    name,
                    if found.is_some() { "was found" } else { "was not found" }
                )
            } else if let Some(path) = found.as_deref() {
                format!(
                    "Executable found at {}. Status inspection does not launch stdio programs or report their running state.",
                    path.display()
                )
            } else {
                format!(
                    "Executable '{}' was not found on PATH or at its configured path.",
                    entry.command
                )
            };
            dependency(DependencyInput {
                id: &format!("mcp:{name}"),
                label: &format!("MCP program: {name}"),
                state,
                configured: true,
                configured_path: Some(&entry.command),
                installed: Some(found.is_some()),
                running: None,
                ready: None,
                optional: true,
                detail: Some(&detail),
            })
        })
        .collect();
    (mcp_config, programs)
}

fn find_program(command: &str, cwd: Option<&Path>) -> Option<PathBuf> {
    let command_path = Path::new(command);
    if command_path.is_absolute() || command.contains('/') || command.contains('\\') {
        let candidate = if command_path.is_absolute() {
            command_path.to_path_buf()
        } else {
            cwd.map(Path::to_path_buf)
                .unwrap_or_else(|| env::current_dir().unwrap_or_default())
                .join(command_path)
        };
        return program_candidate(&candidate);
    }

    let mut search_roots = Vec::new();
    if let Some(cwd) = cwd {
        search_roots.push(if cwd.is_absolute() {
            cwd.to_path_buf()
        } else {
            env::current_dir().unwrap_or_default().join(cwd)
        });
    }
    if let Some(path) = env::var_os("PATH") {
        search_roots.extend(env::split_paths(&path));
    }
    search_roots
        .into_iter()
        .map(|root| root.join(command))
        .find_map(|candidate| program_candidate(&candidate))
}

fn program_candidate(candidate: &Path) -> Option<PathBuf> {
    let mut suffixes: Vec<String> = if candidate.extension().is_some() {
        vec![String::new()]
    } else {
        env::var_os("PATHEXT")
            .as_deref()
            .and_then(OsStr::to_str)
            .map(|extensions| {
                extensions
                    .split(';')
                    .filter(|extension| !extension.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_else(|| vec![".EXE".into(), ".CMD".into(), ".BAT".into(), ".COM".into()])
    };
    if suffixes.is_empty() {
        suffixes.push(String::new());
    }
    suffixes
        .into_iter()
        .map(|suffix| {
            if suffix.is_empty() {
                candidate.to_path_buf()
            } else {
                PathBuf::from(format!("{}{suffix}", candidate.display()))
            }
        })
        .find(|path| path.is_file())
}

fn validate_selected_path(raw: &str, label: &str, extension: Option<&str>) -> Result<PathBuf> {
    let value = raw.trim();
    if value.is_empty() {
        bail!("Select a full path for the {label}.");
    }
    let path = PathBuf::from(value);
    if !path.is_absolute() {
        bail!("The {label} path must be absolute: {}", path.display());
    }
    if path
        .components()
        .any(|component| component == Component::ParentDir)
    {
        bail!("The {label} path cannot contain parent-directory traversal.");
    }
    if let Some(extension) = extension {
        let selected_extension = path.extension().and_then(OsStr::to_str).unwrap_or_default();
        if !selected_extension.eq_ignore_ascii_case(extension) {
            bail!("The {label} must be a .{extension} file.");
        }
    }
    match std::fs::metadata(&path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => bail!(
            "The selected {label} path is not a file: {}",
            path.display()
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error)
                .with_context(|| format!("cannot inspect {label} path {}", path.display()))
        }
    }
    if path.file_name().is_none() {
        bail!("The {label} path must include a file name.");
    }
    Ok(path)
}

fn gguf_status(id: &str, label: &str, path: &Path, optional: bool) -> DependencyStatusDto {
    let mut status = file_status(id, label, path, optional, Some("gguf"));
    if status.installed == Some(true) {
        let mut header = [0_u8; 4];
        match std::fs::File::open(path).and_then(|mut file| file.read_exact(&mut header)) {
            Ok(()) if &header == b"GGUF" => {
                status.ready = Some(true);
                status.state = DependencyState::Installed;
                status.detail = Some(
                    "GGUF header confirmed; the file is not loaded by this status check.".into(),
                );
            }
            Ok(()) => {
                status.ready = Some(false);
                status.state = DependencyState::Failed;
                status.detail = Some("File exists but does not have a GGUF header.".into());
            }
            Err(error) => {
                if error.kind() == std::io::ErrorKind::UnexpectedEof {
                    status.ready = Some(false);
                    status.state = DependencyState::Failed;
                    status.detail = Some("File is too short to contain a GGUF header.".into());
                } else {
                    status.ready = None;
                    status.state = DependencyState::Unknown;
                    status.detail = Some(format!(
                        "File exists, but its header could not be read: {error}"
                    ));
                }
            }
        }
    }
    status
}

fn file_status(
    id: &str,
    label: &str,
    path: &Path,
    optional: bool,
    expected_extension: Option<&str>,
) -> DependencyStatusDto {
    let path_text = path.to_string_lossy().into_owned();
    let extension_ok = expected_extension.is_none_or(|extension| {
        path.extension()
            .and_then(OsStr::to_str)
            .is_some_and(|actual| actual.eq_ignore_ascii_case(extension))
    });
    if !extension_ok {
        return dependency(DependencyInput {
            id,
            label,
            state: DependencyState::Failed,
            configured: true,
            configured_path: Some(&path_text),
            installed: Some(false),
            running: None,
            ready: Some(false),
            optional,
            detail: Some(&format!(
                "Configured path does not have the required .{} extension.",
                expected_extension.unwrap_or_default()
            )),
        });
    }
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => dependency(DependencyInput {
            id,
            label,
            state: DependencyState::Installed,
            configured: true,
            configured_path: Some(&path_text),
            installed: Some(true),
            running: None,
            ready: None,
            optional,
            detail: Some("File is present; runtime readiness is checked separately."),
        }),
        Ok(_) => dependency(DependencyInput {
            id,
            label,
            state: DependencyState::Failed,
            configured: true,
            configured_path: Some(&path_text),
            installed: Some(false),
            running: None,
            ready: Some(false),
            optional,
            detail: Some("Configured path points to a directory, not a file."),
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => dependency(DependencyInput {
            id,
            label,
            state: DependencyState::Missing,
            configured: true,
            configured_path: Some(&path_text),
            installed: Some(false),
            running: None,
            ready: Some(false),
            optional,
            detail: Some("Configured file was not found. Choose an installed file or provide its expected full path."),
        }),
        Err(error) => dependency(DependencyInput {
            id,
            label,
            state: DependencyState::Unknown,
            configured: true,
            configured_path: Some(&path_text),
            installed: None,
            running: None,
            ready: None,
            optional,
            detail: Some(&format!("Could not inspect configured file: {error}")),
        }),
    }
}

/// Owned-string variant of [`DependencyInput`] for computed details.
struct OwnedStatus<'a> {
    id: &'a str,
    label: &'a str,
    state: DependencyState,
    configured: bool,
    configured_path: Option<String>,
    installed: Option<bool>,
    running: Option<bool>,
    ready: Option<bool>,
    optional: bool,
    detail: Option<String>,
}

fn owned_status(input: OwnedStatus<'_>) -> DependencyStatusDto {
    dependency(DependencyInput {
        id: input.id,
        label: input.label,
        state: input.state,
        configured: input.configured,
        configured_path: input.configured_path.as_deref(),
        installed: input.installed,
        running: input.running,
        ready: input.ready,
        optional: input.optional,
        detail: input.detail.as_deref(),
    })
}

struct DependencyInput<'a> {
    id: &'a str,
    label: &'a str,
    state: DependencyState,
    configured: bool,
    configured_path: Option<&'a str>,
    installed: Option<bool>,
    running: Option<bool>,
    ready: Option<bool>,
    optional: bool,
    detail: Option<&'a str>,
}

fn dependency(input: DependencyInput<'_>) -> DependencyStatusDto {
    DependencyStatusDto {
        id: input.id.to_string(),
        label: input.label.to_string(),
        state: input.state,
        configured: input.configured,
        configured_path: input.configured_path.map(str::to_string),
        installed: input.installed,
        running: input.running,
        ready: input.ready,
        optional: input.optional,
        detail: input.detail.map(str::to_string),
    }
}

fn loopback_authority(host: &str) -> Option<String> {
    if host.eq_ignore_ascii_case("localhost") {
        return Some("localhost".into());
    }
    let address: IpAddr = host.parse().ok()?;
    if !address.is_loopback() {
        return None;
    }
    Some(match address {
        IpAddr::V4(address) => address.to_string(),
        IpAddr::V6(address) => format!("[{address}]"),
    })
}

#[cfg(test)]
#[path = "setup/tests.rs"]
mod tests;
