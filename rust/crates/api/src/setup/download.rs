use super::catalog::{preset_by_id, ModelPreset, ModelPurpose};
use anyhow::{anyhow, bail, Context, Result};
use piertanova_core::config::PiertanovaConfig;
use reqwest::Client;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

pub(super) const MAX_MODEL_DOWNLOAD_BYTES: u64 = 5 * 1024 * 1024 * 1024;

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

struct ModelDownloadOperation {
    status: Arc<Mutex<ModelDownloadStatusDto>>,
    cancellation: CancellationToken,
}

static NEXT_MODEL_DOWNLOAD_ID: AtomicU64 = AtomicU64::new(1);
static MODEL_DOWNLOADS: OnceLock<Mutex<HashMap<u64, ModelDownloadOperation>>> = OnceLock::new();

fn model_downloads() -> &'static Mutex<HashMap<u64, ModelDownloadOperation>> {
    MODEL_DOWNLOADS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Start a managed download for one fixed curated model ID. The caller only
/// supplies the ID; source URL, filename, destination and digest stay Rust-owned.
pub fn start_model_download(preset_id: &str) -> Result<ModelDownloadStatusDto> {
    let preset =
        preset_by_id(preset_id).ok_or_else(|| anyhow!("unknown curated model preset ID"))?;
    let config = crate::settings::get_config();

    let model_dir = configured_model_storage_dir(&config);
    let destination = model_dir.join(preset.filename);
    let (status, cancellation) = register_download(preset)?;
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

/// Add a download to the operation registry (at most two at once, one per
/// preset) and return its status and cancellation token.
pub(super) fn register_download(
    preset: &ModelPreset,
) -> Result<(Arc<Mutex<ModelDownloadStatusDto>>, CancellationToken)> {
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

    Ok((status, cancellation))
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

pub(super) fn configured_model_storage_dir(config: &PiertanovaConfig) -> PathBuf {
    let current_model = config.resolve_model_path();
    configured_model_storage_dir_for_resolved(
        config,
        current_model.is_file().then_some(current_model.as_path()),
    )
}

pub(super) fn configured_model_storage_dir_for_resolved(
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

pub(super) fn selected_preset_path(
    config: &PiertanovaConfig,
    preset: &ModelPreset,
) -> Option<PathBuf> {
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

pub(super) fn secure_model_download_client() -> Result<Client> {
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
pub(super) async fn download_or_verify_folder(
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

pub(super) async fn download_or_verify_with_client(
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
pub(super) async fn download_or_verify_file(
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

pub(super) struct PartialModelFile {
    path: PathBuf,
    file: Option<tokio::fs::File>,
}

impl PartialModelFile {
    pub(super) async fn create(path: PathBuf) -> Result<Self> {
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

    pub(super) fn close(&mut self) {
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

pub(super) async fn cleanup_failed_partial(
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

pub(super) async fn hash_file(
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

pub(super) fn persist_selected_preset(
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

pub(super) fn ensure_preset_selection_unchanged(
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

pub(super) fn apply_selected_preset(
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

pub(super) fn snapshot_status(
    status: &Arc<Mutex<ModelDownloadStatusDto>>,
) -> Result<ModelDownloadStatusDto> {
    status
        .lock()
        .map(|status| status.clone())
        .map_err(|_| anyhow!("model download status is unavailable"))
}

pub(super) fn set_download_phase(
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

pub(super) fn set_download_completed(
    status: &Arc<Mutex<ModelDownloadStatusDto>>,
    path: &Path,
) -> Result<()> {
    let mut status = status
        .lock()
        .map_err(|_| anyhow!("model download status is unavailable"))?;
    status.phase = ModelDownloadPhase::Completed;
    status.selected_path = Some(path.to_string_lossy().into_owned());
    status.detail = Some("SHA-256 verified and preset selection saved.".into());
    Ok(())
}

pub(super) fn begin_model_selection(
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
