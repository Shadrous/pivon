//! Fetching and unpacking pinned engine archives, shared by the Bonsai and
//! Strata installers.

use crate::engine_setup::{EngineInstallStatusDto, InstallError};
use crate::pinned_download::{fetch, PinnedFile, StopSignal};
use anyhow::{anyhow, bail, Context, Result};
use reqwest::Client;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

const LOG_TAIL_LIMIT: usize = 40;
const PROGRESS_STEP_BYTES: u64 = 5_000_000;
pub(crate) const MAX_REDIRECTS: usize = 5;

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

    fn partial_path(self, folder: &Path) -> PathBuf {
        folder.join(format!(".{}.part", self.filename))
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

/// The system's own `tar` before any other on the `PATH`: the GNU tar that
/// comes with Git for Windows reads neither `.zip` nor paths like `C:\...`.
pub(crate) fn find_tar_executable() -> Option<PathBuf> {
    let (name, system) = if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        ("tar.exe", vec![PathBuf::from(root).join("System32")])
    } else {
        ("tar", vec!["/usr/bin".into(), "/bin".into()])
    };
    let on_path = std::env::var_os("PATH").unwrap_or_default();
    system
        .into_iter()
        .chain(std::env::split_paths(&on_path))
        .map(|folder| folder.join(name))
        .find(|candidate| candidate.is_file())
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
            // A stopped redirect ends the download; an error would be retried.
            if attempt.previous().len() > MAX_REDIRECTS
                || validate_github_release_url(attempt.url()).is_err()
            {
                return attempt.stop();
            }
            attempt.follow()
        }))
        .user_agent("pivon-engine-installer")
        .build()
        .context("failed to build the engine download client")
}

/// Download `archive` into `folder` and verify it. A dropped connection, a
/// failed attempt or a restart of the app continues from the partial file.
pub(crate) async fn download(
    archive: EngineArchive,
    folder: &Path,
    log: &mut InstallLog,
    stop: &StopSignal,
) -> Result<PathBuf, InstallError> {
    let failed = |error: anyhow::Error| InstallError::Failed(format!("{error:#}"));
    std::fs::create_dir_all(folder)
        .with_context(|| format!("could not create {}", folder.display()))
        .map_err(failed)?;
    let path = archive.partial_path(folder);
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
        stop,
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
        if stop.is_stopped() {
            return Err(InstallError::Cancelled);
        }
        return Err(failed(error));
    }
    log.push("SHA-256 verified.");
    Ok(path)
}

/// Delete the archives of an installation the user canceled.
pub(crate) fn discard_if_canceled<T>(
    outcome: &Result<T, InstallError>,
    archives: &[EngineArchive],
    folder: &Path,
    stop: &StopSignal,
) {
    if matches!(outcome, Err(InstallError::Cancelled)) && stop.discards_partial_files() {
        for archive in archives {
            let _ = std::fs::remove_file(archive.partial_path(folder));
        }
    }
}

/// Unpack a `.tar.gz` or (with the bsdtar Windows ships) a `.zip`.
pub(crate) async fn extract(
    tar: &Path,
    archive: &Path,
    target: &Path,
    stop: &StopSignal,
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
    let mut child = command.spawn().map_err(failed)?;
    let mut messages = child.stderr.take();
    let mut said = Vec::new();
    let status = tokio::select! {
        (status, _) = async {
            tokio::join!(child.wait(), async {
                if let Some(messages) = messages.as_mut() {
                    let _ = messages.read_to_end(&mut said).await;
                }
            })
        } => status.map_err(failed)?,
        _ = stop.stopped() => {
            // Gone before the caller removes the folder it writes to.
            let _ = child.kill().await;
            return Err(InstallError::Cancelled);
        }
    };
    if !status.success() {
        return Err(InstallError::Failed(format!(
            "archive extraction failed ({status}): {}",
            String::from_utf8_lossy(&said).trim()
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

#[cfg(test)]
mod tests {
    use super::*;

    const ARCHIVE: EngineArchive = EngineArchive {
        base_url: "https://github.com/owner/repo/releases/download/v1",
        filename: "engine.tar.gz",
        expected_bytes: 4,
        sha256: "",
    };

    #[test]
    fn only_the_users_cancel_deletes_the_archives() {
        let folder = std::env::temp_dir().join(format!("pivon-archive-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder).unwrap();
        let partial = ARCHIVE.partial_path(&folder);
        std::fs::write(&partial, b"part").unwrap();
        let canceled: Result<(), _> = Err(InstallError::Cancelled);

        let quit = StopSignal::default();
        quit.pause();
        discard_if_canceled(&canceled, &[ARCHIVE], &folder, &quit);
        assert!(partial.exists());

        let cancel = StopSignal::default();
        cancel.cancel();
        let failed: Result<(), _> = Err(InstallError::Failed("disk full".into()));
        discard_if_canceled(&failed, &[ARCHIVE], &folder, &cancel);
        assert!(partial.exists());
        discard_if_canceled(&canceled, &[ARCHIVE], &folder, &cancel);
        assert!(!partial.exists());
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// A stand-in `tar` that never finishes and notes its process ID.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_stopped_extraction_leaves_no_process_behind() {
        use std::os::unix::fs::PermissionsExt;
        let folder = std::env::temp_dir().join(format!("pivon-extract-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder).unwrap();
        let (tar, noted) = (folder.join("tar"), folder.join("pid"));
        let script = format!(
            "#!/bin/sh\necho $$ > '{}'\nexec sleep 30\n",
            noted.display()
        );
        std::fs::write(&tar, script).unwrap();
        std::fs::set_permissions(&tar, std::fs::Permissions::from_mode(0o700)).unwrap();

        let out = folder.join("out");
        let stop = StopSignal::default();
        let (outcome, pid) = tokio::join!(extract(&tar, Path::new("unused"), &out, &stop), async {
            loop {
                let pid = std::fs::read_to_string(&noted).unwrap_or_default();
                if let Ok(pid) = pid.trim().parse::<libc::pid_t>() {
                    stop.pause();
                    return pid;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        assert!(matches!(outcome, Err(InstallError::Cancelled)));
        // SAFETY: signal 0 only asks whether the process exists.
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "tar was reaped");
        std::fs::remove_dir_all(folder).unwrap();
    }
}
