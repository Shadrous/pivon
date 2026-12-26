//! Fetching and unpacking pinned engine archives, shared by the Bonsai and
//! Strata installers.

use crate::engine_setup::{EngineInstallStatusDto, InstallError};
use crate::pinned_download::{fetch, PinnedFile};
use anyhow::{anyhow, bail, Context, Result};
use reqwest::Client;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

const LOG_TAIL_LIMIT: usize = 40;
const PROGRESS_STEP_BYTES: u64 = 5_000_000;

/// One release archive on GitHub.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EngineArchive {
    /// `https://github.com/<owner>/<repo>/releases/download/<tag>`
    pub(crate) base_url: &'static str,
    pub(crate) filename: &'static str,
    pub(crate) expected_bytes: u64,
    pub(crate) sha256: &'static str,
}

impl EngineArchive {
    pub(crate) fn url(self) -> String {
        format!("{}/{}", self.base_url, self.filename)
    }

    pub(crate) fn megabytes(self) -> f64 {
        self.expected_bytes as f64 / 1_000_000.0
    }
}

/// Reports one installation's step and log to the UI.
pub(crate) struct InstallLog {
    lines: VecDeque<String>,
    status: Arc<Mutex<EngineInstallStatusDto>>,
}

impl InstallLog {
    pub(crate) fn new(status: Arc<Mutex<EngineInstallStatusDto>>) -> Self {
        Self {
            lines: VecDeque::new(),
            status,
        }
    }

    pub(crate) fn push(&mut self, line: impl Into<String>) {
        self.lines
            .push_back(line.into().chars().take(300).collect());
        while self.lines.len() > LOG_TAIL_LIMIT {
            self.lines.pop_front();
        }
        if let Ok(mut guard) = self.status.lock() {
            guard.log_tail = self.lines.iter().cloned().collect();
        }
    }

    pub(crate) fn step(&self, step: impl Into<String>) {
        if let Ok(mut guard) = self.status.lock() {
            guard.current_command = Some(step.into());
        }
    }
}

pub(crate) fn find_tar_executable() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "tar.exe" } else { "tar" };
    std::env::var_os("PATH")
        .and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join(exe))
                .find(|candidate| candidate.is_file())
        })
        .or_else(|| {
            let fallbacks: &[&str] = if cfg!(windows) {
                &["C:\\Windows\\System32\\tar.exe"]
            } else {
                &["/usr/bin/tar", "/bin/tar"]
            };
            fallbacks
                .iter()
                .map(PathBuf::from)
                .find(|candidate| candidate.is_file())
        })
}

fn validate_github_release_url(url: &reqwest::Url) -> Result<()> {
    if url.scheme() != "https" {
        bail!("refusing non-HTTPS download URL {}", url);
    }
    let host = url
        .host_str()
        .ok_or_else(|| anyhow!("download URL has no host"))?;
    let allowed = host.eq_ignore_ascii_case("github.com")
        || host.eq_ignore_ascii_case("objects.githubusercontent.com")
        || host.eq_ignore_ascii_case("release-assets.githubusercontent.com");
    if !allowed {
        bail!("unexpected download redirect host '{host}'");
    }
    Ok(())
}

fn download_client() -> Result<Client> {
    Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                return attempt.error(anyhow!("too many redirects"));
            }
            if let Err(error) = validate_github_release_url(attempt.url()) {
                return attempt.error(error);
            }
            attempt.follow()
        }))
        .user_agent("pivon-engine-installer")
        .build()
        .context("failed to build the engine download client")
}

/// Download `archive` into `folder` and verify it. A dropped connection or a
/// failed attempt continues from the partial file; canceling deletes it.
pub(crate) async fn download(
    archive: EngineArchive,
    folder: &Path,
    log: &mut InstallLog,
    cancel: &CancellationToken,
) -> Result<PathBuf, InstallError> {
    let failed = |error: anyhow::Error| InstallError::Failed(format!("{error:#}"));
    std::fs::create_dir_all(folder)
        .with_context(|| format!("could not create {}", folder.display()))
        .map_err(failed)?;
    let path = folder.join(format!(".{}.part", archive.filename));
    log.step(format!("Downloading {}", archive.filename));
    log.push(format!(
        "Downloading {} ({:.1} MB)…",
        archive.filename,
        archive.megabytes()
    ));
    let url = archive.url();
    let client = download_client().map_err(failed)?;
    let mut next_line = PROGRESS_STEP_BYTES;
    let transfer = fetch(
        &client,
        PinnedFile {
            url: &url,
            bytes: archive.expected_bytes,
            sha256: archive.sha256,
        },
        &path,
        cancel,
        &|| crate::settings::get_config().require_public_network("Engine download"),
        |received| {
            if received >= next_line {
                log.push(format!(
                    "Downloaded {:.1} / {:.1} MB",
                    received as f64 / 1_000_000.0,
                    archive.megabytes()
                ));
                next_line = received + PROGRESS_STEP_BYTES;
            }
        },
    )
    .await;
    if let Err(error) = transfer {
        if cancel.is_cancelled() {
            let _ = std::fs::remove_file(&path);
            return Err(InstallError::Cancelled);
        }
        return Err(failed(error));
    }
    log.push("SHA-256 verified.");
    Ok(path)
}

/// Unpack a `.tar.gz` or (with the bsdtar Windows ships) a `.zip`.
pub(crate) async fn extract(
    tar: &Path,
    archive: &Path,
    target: &Path,
    cancel: &CancellationToken,
) -> Result<(), InstallError> {
    let failed = |error: std::io::Error| InstallError::Failed(format!("extraction: {error}"));
    std::fs::create_dir_all(target).map_err(failed)?;
    let mut command = Command::new(tar);
    command
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = tokio::select! {
        output = command.output() => output.map_err(failed)?,
        _ = cancel.cancelled() => return Err(InstallError::Cancelled),
    };
    if !output.status.success() {
        return Err(InstallError::Failed(format!(
            "archive extraction failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

/// A scratch folder that is removed when the installation ends.
pub(crate) struct Staging(PathBuf);

impl Staging {
    pub(crate) fn create(parent: &Path) -> Result<Self, InstallError> {
        let path = parent.join(format!(".staging-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&path).map_err(|error| {
            InstallError::Failed(format!("could not create {}: {error}", path.display()))
        })?;
        Ok(Self(path))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Put `staged` in the place of `target`, restoring the old one on failure.
pub(crate) fn replace_directory(staged: &Path, target: &Path) -> Result<()> {
    let backup = target.with_file_name(format!(".backup-{}", uuid::Uuid::new_v4().simple()));
    let had_existing = target.exists();
    if had_existing {
        std::fs::rename(target, &backup).with_context(|| {
            format!(
                "failed to move existing {} aside during upgrade",
                target.display()
            )
        })?;
    }
    if let Err(error) = std::fs::rename(staged, target) {
        if had_existing {
            let _ = std::fs::rename(&backup, target);
        }
        return Err(error).with_context(|| format!("failed to install into {}", target.display()));
    }
    if had_existing {
        let _ = std::fs::remove_dir_all(&backup);
    }
    Ok(())
}
