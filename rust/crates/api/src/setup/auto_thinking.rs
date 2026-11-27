use super::catalog::{FolderFile, ModelPreset, ModelPurpose, ModelTier};
use super::download::{
    download_or_verify_folder, register_download, secure_model_download_client, set_download_phase,
    snapshot_status, ModelDownloadPhase, ModelDownloadStatusDto,
};
use anyhow::{anyhow, Context, Result};
use pivon_core::engines::EngineKind;
use serde::Serialize;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

/// The original of the Auto thinking model (Apache-2.0). The app downloads
/// it from Hugging Face on the user's machine, converts it to the small
/// Auto model folder and deletes it, so Pivon never redistributes the
/// weights; only our own trained head ships with the app.
const AUTO_THINKING_SOURCE_FILES: &[FolderFile] = &[
    FolderFile {
        path: pivon_core::auto_thinking::SOURCE_TOKENIZER,
        bytes: 2_563_370,
        sha256: "11aaf894a4ccf3d95e8830e27c0f8152791fbbff2b988e29a265580b86edd216",
    },
    FolderFile {
        path: pivon_core::auto_thinking::SOURCE_WEIGHTS,
        bytes: 433_680_480,
        sha256: "8245ab78ee71dded845a82d2270fcb9e785b29dad0e1619f69d5390c47d9ba00",
    },
];

const AUTO_THINKING_SOURCE: ModelPreset = ModelPreset {
    id: "auto_thinking",
    label: "Auto thinking model",
    purpose: ModelPurpose::Embedding,
    engine: EngineKind::LlamaCpp,
    tier: ModelTier::Recommended,
    summary: "Decides per message whether to think. Downloads about 436 MB once and keeps about 28 MB.",
    filename: ".auto-thinking-source",
    source_url: "https://huggingface.co/sentence-transformers/static-similarity-mrl-multilingual-v1/resolve/b68f4122911bcffcd6e1f695f2d99cd6788972d8",
    expected_bytes: 436_243_850,
    sha256: "",
    folder: AUTO_THINKING_SOURCE_FILES,
};

/// Whether the Auto thinking model is installed, and what installing costs.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoThinkingStatusDto {
    pub installed: bool,
    pub folder: String,
    pub download_bytes: u64,
    /// Size of the converted model that stays on disk.
    pub installed_bytes: u64,
}

pub fn auto_thinking_status() -> AutoThinkingStatusDto {
    let config = crate::settings::get_config();
    if let Some(onnx_dir) = pivon_core::minilm::resolve_onnx_minilm_dir(&config) {
        return AutoThinkingStatusDto {
            installed: true,
            folder: onnx_dir.to_string_lossy().into_owned(),
            download_bytes: 135_000_000,
            installed_bytes: 135_000_000,
        };
    }
    let folder = pivon_core::auto_thinking::folder_for(&config);
    AutoThinkingStatusDto {
        installed: pivon_core::auto_thinking::is_installed(&folder),
        folder: folder.to_string_lossy().into_owned(),
        download_bytes: AUTO_THINKING_SOURCE.expected_bytes,
        installed_bytes: 28_400_447,
    }
}

/// Download the pinned original, convert it into the Auto model folder,
/// delete the original and load the model. Progress, cancellation and the
/// two-at-once limit are the model downloads' own
/// (`get_model_download_status`, `cancel_model_download`). If conversion
/// fails the verified original is kept, so a retry does not download again.
pub fn start_auto_thinking_install() -> Result<ModelDownloadStatusDto> {
    let config = crate::settings::get_config();
    let out = pivon_core::auto_thinking::folder_for(&config);
    let staging_dir = out
        .parent()
        .context("the Auto model folder has no parent")?
        .to_path_buf();
    let (status, cancellation) = register_download(&AUTO_THINKING_SOURCE)?;
    let status_for_task = Arc::clone(&status);
    tokio::spawn(async move {
        let result =
            install_auto_thinking(&staging_dir, &out, &status_for_task, &cancellation).await;
        if let Err(error) = result {
            let (phase, detail) = if cancellation.is_cancelled() {
                (
                    ModelDownloadPhase::Canceled,
                    "Operation canceled. Any incomplete download file was cleaned up.".to_string(),
                )
            } else {
                (ModelDownloadPhase::Failed, format!("{error:#}"))
            };
            let _ = set_download_phase(&status_for_task, phase, Some(&detail));
        }
    });
    snapshot_status(&status)
}

async fn install_auto_thinking(
    staging_dir: &Path,
    out: &Path,
    status: &Arc<Mutex<ModelDownloadStatusDto>>,
    cancellation: &CancellationToken,
) -> Result<()> {
    let client = secure_model_download_client()?;
    let network = || crate::settings::get_config().require_public_network("Model download");
    let source = download_or_verify_folder(
        &AUTO_THINKING_SOURCE,
        staging_dir,
        &client,
        status,
        cancellation,
        network,
    )
    .await?;
    set_download_phase(
        status,
        ModelDownloadPhase::Selecting,
        Some("Converting the model on this computer."),
    )?;
    let converted_out = out.to_path_buf();
    let converted_source = source.clone();
    tokio::task::spawn_blocking(move || {
        pivon_core::auto_thinking::convert_source(&converted_source, &converted_out)
    })
    .await
    .context("the conversion stopped unexpectedly")??;
    // The original is no longer needed.
    tokio::fs::remove_dir_all(&source)
        .await
        .with_context(|| format!("converted, but could not delete {}", source.display()))?;
    pivon_core::auto_thinking::reload_from_config(&crate::settings::get_config())?;
    let mut current = status
        .lock()
        .map_err(|_| anyhow!("model download status is unavailable"))?;
    current.phase = ModelDownloadPhase::Completed;
    current.selected_path = Some(out.to_string_lossy().into_owned());
    current.detail =
        Some("Converted on this computer; the downloaded original was deleted.".into());
    Ok(())
}
