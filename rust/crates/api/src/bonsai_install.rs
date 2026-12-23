//! Pinned, SHA-256-verified, minimal-footprint installer for PrismML's
//! ternary `llama.cpp` fork (`PrismML-Eng/llama.cpp`).
//!
//! Instead of keeping the full release archive (~70 CLI tools and benchmark
//! libraries), extraction retains only `llama-server` and its required shared
//! libraries under `<data_dir>/engines/bonsai-llama/`.

use crate::engine_setup::EngineInstallStatusDto;
use anyhow::{anyhow, bail, Context, Result};
use reqwest::Client;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

pub(crate) const BONSAI_RELEASE_TAG: &str = "prism-b12335-2a9effa";
const RELEASE_BASE_URL: &str =
    "https://github.com/PrismML-Eng/llama.cpp/releases/download/prism-b12335-2a9effa";
const LOG_TAIL_LIMIT: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArchiveKind {
    TarGz,
    Zip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BonsaiAsset {
    pub(crate) filename: &'static str,
    pub(crate) expected_bytes: u64,
    pub(crate) sha256: &'static str,
    pub(crate) acceleration: &'static str,
    pub(crate) archive: ArchiveKind,
}

impl BonsaiAsset {
    pub(crate) fn url(self) -> String {
        format!("{RELEASE_BASE_URL}/{}", self.filename)
    }
}

/// Pinned `PrismML-Eng/llama.cpp` release asset for `(os, arch)`.
pub(crate) fn asset_for_platform(os: &str, arch: &str) -> Option<BonsaiAsset> {
    match (os, arch) {
        ("macos", "aarch64") => Some(BonsaiAsset {
            filename: "llama-prism-b12335-2a9effa-bin-macos-arm64.tar.gz",
            expected_bytes: 13_239_094,
            sha256: "00cc34dd1ee25cbdb3ca9c904bdde8798c418db1f9ab20f34c8e5ed171ffbe4c",
            acceleration: "Metal GPU",
            archive: ArchiveKind::TarGz,
        }),
        ("macos", "x86_64") => Some(BonsaiAsset {
            filename: "llama-prism-b12335-2a9effa-bin-macos-x64.tar.gz",
            expected_bytes: 12_647_504,
            sha256: "898c431c2c72f97e46cd93d07fd221a946e62e7af811a6628b7b3c442a209cd8",
            acceleration: "CPU / Metal",
            archive: ArchiveKind::TarGz,
        }),
        ("windows", "x86_64") => Some(BonsaiAsset {
            filename: "llama-prism-b12335-2a9effa-bin-win-vulkan-x64.zip",
            expected_bytes: 28_911_255,
            sha256: "a1cadd65120539a1b592536f13902a2c1a7f0bd4534562ed2a4c3c8a5860553a",
            acceleration: "Vulkan GPU (with CPU fallback)",
            archive: ArchiveKind::Zip,
        }),
        ("windows", "aarch64") => Some(BonsaiAsset {
            filename: "llama-prism-b12335-2a9effa-bin-win-cpu-arm64.zip",
            expected_bytes: 13_525_973,
            sha256: "b922150f9fae1aacba3a916806ba979f10febdd186fe5ab041e7bfb50fcad1e9",
            acceleration: "CPU",
            archive: ArchiveKind::Zip,
        }),
        ("linux", "x86_64") => Some(BonsaiAsset {
            filename: "llama-prism-b12335-2a9effa-bin-ubuntu-vulkan-x64.tar.gz",
            expected_bytes: 34_018_953,
            sha256: "d541a4f4657e4a75e55186400448ac1f69d2a0b653e2bf1ef13cd411fa1abb4b",
            acceleration: "Vulkan GPU (with CPU fallback)",
            archive: ArchiveKind::TarGz,
        }),
        ("linux", "aarch64") => Some(BonsaiAsset {
            filename: "llama-prism-b12335-2a9effa-bin-ubuntu-vulkan-arm64.tar.gz",
            expected_bytes: 26_243_672,
            sha256: "c4b0d2be572c35e0d3ae28892e119162be4b194ef3b0825fa8983ad6c10bb2bb",
            acceleration: "Vulkan GPU (with CPU fallback)",
            archive: ArchiveKind::TarGz,
        }),
        _ => None,
    }
}

pub(crate) fn current_platform_asset() -> Option<BonsaiAsset> {
    asset_for_platform(std::env::consts::OS, std::env::consts::ARCH)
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

pub(crate) fn bonsai_install_summary(asset: BonsaiAsset, target_dir: &Path) -> Vec<String> {
    vec![
        format!(
            "Download {} ({:.1} MB, {})",
            asset.url(),
            asset.expected_bytes as f64 / 1_000_000.0,
            asset.acceleration
        ),
        format!("Verify SHA-256: {}", asset.sha256),
        format!(
            "Extract minimal llama-server runtime to {}",
            target_dir.display()
        ),
    ]
}

fn push_log(
    log: &mut VecDeque<String>,
    status: &Arc<Mutex<EngineInstallStatusDto>>,
    line: impl Into<String>,
) {
    let line: String = line.into().chars().take(300).collect();
    log.push_back(line);
    while log.len() > LOG_TAIL_LIMIT {
        log.pop_front();
    }
    if let Ok(mut guard) = status.lock() {
        guard.log_tail = log.iter().cloned().collect();
    }
}

fn set_step(status: &Arc<Mutex<EngineInstallStatusDto>>, step: impl Into<String>) {
    if let Ok(mut guard) = status.lock() {
        guard.current_command = Some(step.into());
    }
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
        .timeout(Duration::from_secs(300))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                return attempt.error(anyhow!("too many redirects"));
            }
            if let Err(error) = validate_github_release_url(attempt.url()) {
                return attempt.error(error);
            }
            attempt.follow()
        }))
        .user_agent("pivon-bonsai-installer")
        .build()
        .context("failed to build Bonsai download HTTP client")
}

/// Download, verify, and install the minimal `llama-server` runtime into `target_dir`.
/// Returns the installed `llama-server` executable path.
pub(crate) async fn install_bonsai_engine(
    asset: BonsaiAsset,
    tar: &Path,
    target_dir: &Path,
    status: &Arc<Mutex<EngineInstallStatusDto>>,
    cancel: &CancellationToken,
) -> std::result::Result<PathBuf, BonsaiInstallError> {
    let mut log = VecDeque::new();
    let parent = target_dir.parent().ok_or_else(|| {
        BonsaiInstallError::Failed(format!(
            "invalid Bonsai target directory {}",
            target_dir.display()
        ))
    })?;
    std::fs::create_dir_all(parent).map_err(|error| {
        BonsaiInstallError::Failed(format!("could not create {}: {error}", parent.display()))
    })?;

    let staging = parent.join(format!(".bonsai-staging-{}", uuid::Uuid::new_v4().simple()));
    let _cleanup = StagingCleanup(staging.clone());
    let extracted = staging.join("extracted");
    let runtime = staging.join("runtime");
    std::fs::create_dir_all(&extracted).map_err(|error| {
        BonsaiInstallError::Failed(format!("could not create staging dir: {error}"))
    })?;
    let archive_path = staging.join(asset.filename);

    // 1. Download archive with streaming SHA-256 verification.
    let url = asset.url();
    set_step(status, format!("Downloading {}", asset.filename));
    push_log(
        &mut log,
        status,
        format!(
            "Downloading {} ({:.1} MB, {})…",
            asset.filename,
            asset.expected_bytes as f64 / 1_000_000.0,
            asset.acceleration
        ),
    );
    let client =
        download_client().map_err(|error| BonsaiInstallError::Failed(format!("{error:#}")))?;
    let mut response = tokio::select! {
        res = client.get(&url).send() => {
            res.map_err(|error| BonsaiInstallError::Failed(format!("download request failed: {error}")))?
        }
        _ = cancel.cancelled() => return Err(BonsaiInstallError::Cancelled),
    };
    if !response.status().is_success() {
        return Err(BonsaiInstallError::Failed(format!(
            "GitHub release returned HTTP {}",
            response.status()
        )));
    }

    let mut file = tokio::fs::File::create(&archive_path)
        .await
        .map_err(|error| {
            BonsaiInstallError::Failed(format!("could not create archive file: {error}"))
        })?;
    let mut hasher = Sha256::new();
    let mut received: u64 = 0;
    let mut next_log_mb: u64 = 5;
    loop {
        let chunk = tokio::select! {
            chunk = response.chunk() => {
                chunk.map_err(|error| BonsaiInstallError::Failed(format!("download stream failed: {error}")))?
            }
            _ = cancel.cancelled() => return Err(BonsaiInstallError::Cancelled),
        };
        let Some(chunk) = chunk else { break };
        received = received.saturating_add(chunk.len() as u64);
        if received > asset.expected_bytes {
            return Err(BonsaiInstallError::Failed(format!(
                "download exceeded expected size ({} bytes)",
                asset.expected_bytes
            )));
        }
        hasher.update(&chunk);
        file.write_all(&chunk).await.map_err(|error| {
            BonsaiInstallError::Failed(format!("could not write archive: {error}"))
        })?;
        let mb = received / 1_000_000;
        if mb >= next_log_mb {
            push_log(
                &mut log,
                status,
                format!(
                    "Downloaded {:.1} / {:.1} MB",
                    received as f64 / 1_000_000.0,
                    asset.expected_bytes as f64 / 1_000_000.0
                ),
            );
            next_log_mb = mb + 5;
        }
    }
    file.flush()
        .await
        .map_err(|error| BonsaiInstallError::Failed(format!("could not flush archive: {error}")))?;
    drop(file);

    // 2. Verify size and pinned SHA-256 before extraction.
    set_step(status, "Verifying SHA-256 checksum");
    if received != asset.expected_bytes {
        return Err(BonsaiInstallError::Failed(format!(
            "incomplete download: got {received} bytes, expected {}",
            asset.expected_bytes
        )));
    }
    let actual_sha = format!("{:x}", hasher.finalize());
    if !actual_sha.eq_ignore_ascii_case(asset.sha256) {
        return Err(BonsaiInstallError::Failed(format!(
            "SHA-256 mismatch for {}: expected {}, got {actual_sha}",
            asset.filename, asset.sha256
        )));
    }
    push_log(
        &mut log,
        status,
        format!("SHA-256 verified ({actual_sha})."),
    );

    // 3. Extract archive to staging directory.
    set_step(status, "Extracting minimal llama-server runtime");
    let mut cmd = Command::new(tar);
    match asset.archive {
        ArchiveKind::TarGz => {
            cmd.arg("-xzf");
        }
        ArchiveKind::Zip => {
            cmd.arg("-xf");
        }
    }
    cmd.arg(&archive_path)
        .arg("-C")
        .arg(&extracted)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = tokio::select! {
        out = cmd.output() => {
            out.map_err(|error| BonsaiInstallError::Failed(format!("failed to run tar: {error}")))?
        }
        _ = cancel.cancelled() => return Err(BonsaiInstallError::Cancelled),
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(BonsaiInstallError::Failed(format!(
            "archive extraction failed ({}): {}",
            output.status,
            stderr.trim()
        )));
    }

    // 4. Filter to only llama-server + its required shared libraries (skipping ~45 CLI tools).
    let (kept_count, skipped_count) = collect_minimal_server_runtime(&extracted, &runtime)
        .map_err(|error| BonsaiInstallError::Failed(format!("{error:#}")))?;
    push_log(
        &mut log,
        status,
        format!(
            "Kept {kept_count} server runtime files (skipped {skipped_count} unused CLI tools)."
        ),
    );

    let exe_name = if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    };
    let staged_server = runtime.join(exe_name);
    if !staged_server.is_file() {
        return Err(BonsaiInstallError::Failed(format!(
            "{exe_name} was not found in the extracted PrismML archive"
        )));
    }

    // 5. Swap staging runtime into target_dir.
    set_step(status, format!("Installing to {}", target_dir.display()));
    replace_directory(&runtime, target_dir)
        .map_err(|error| BonsaiInstallError::Failed(format!("{error:#}")))?;
    let installed_server = target_dir.join(exe_name);
    if !installed_server.is_file() {
        return Err(BonsaiInstallError::Failed(format!(
            "install finished but {} was not found",
            installed_server.display()
        )));
    }
    push_log(
        &mut log,
        status,
        format!(
            "Installed Bonsai llama.cpp ({BONSAI_RELEASE_TAG}, {}) at {}.",
            asset.acceleration,
            installed_server.display()
        ),
    );
    Ok(installed_server)
}

pub(crate) enum BonsaiInstallError {
    Cancelled,
    Failed(String),
}

struct StagingCleanup(PathBuf);

impl Drop for StagingCleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Decide whether an archive entry basename is required to run `llama-server`.
///
/// Drops ~45 standalone CLI binaries (`llama-cli`, `llama-bench`, `llama-quantize`,
/// `llama-perplexity`, `llama-tts`, etc.) and their `libllama-*-impl.*` libraries,
/// keeping only `llama-server`, its shared libraries, and `LICENSE`.
pub(crate) fn should_keep_runtime_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower == "llama-server" || lower == "llama-server.exe" {
        return true;
    }
    if lower == "license" || lower.starts_with("license.") {
        return true;
    }
    // Reject non-server tool implementation libraries (e.g. libllama-bench-impl.dylib).
    if lower.contains("-impl.") && !lower.contains("server-impl.") {
        return false;
    }
    lower.ends_with(".dylib")
        || lower.ends_with(".dll")
        || lower.ends_with(".so")
        || lower.contains(".so.")
}

/// Copy only `llama-server` and its required shared libraries (preserving safe
/// relative symlinks on Unix) from `extracted_root` into `runtime_dir`.
pub(crate) fn collect_minimal_server_runtime(
    extracted_root: &Path,
    runtime_dir: &Path,
) -> Result<(usize, usize)> {
    std::fs::create_dir_all(runtime_dir)
        .with_context(|| format!("failed to create {}", runtime_dir.display()))?;
    let mut kept = 0usize;
    let mut skipped = 0usize;
    let mut stack = vec![extracted_root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        for entry in
            std::fs::read_dir(&dir).with_context(|| format!("failed to read {}", dir.display()))?
        {
            let entry = entry?;
            let path = entry.path();
            let file_type = entry.file_type()?;
            if file_type.is_dir() {
                stack.push(path);
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                skipped += 1;
                continue;
            };
            if name.contains('/') || name.contains('\\') || name == ".." || name == "." {
                skipped += 1;
                continue;
            }
            if !should_keep_runtime_file(&name) {
                skipped += 1;
                continue;
            }
            let dest = runtime_dir.join(&name);
            if file_type.is_symlink() {
                #[cfg(unix)]
                {
                    let target = std::fs::read_link(&path)?;
                    // Only allow intra-directory relative symlinks (e.g. libggml.0.dylib -> libggml.0.27.0.dylib).
                    if target.is_absolute()
                        || target.components().count() != 1
                        || target
                            .to_str()
                            .is_none_or(|t| t == ".." || t == "." || t.contains('/'))
                    {
                        skipped += 1;
                        continue;
                    }
                    if dest.symlink_metadata().is_ok() {
                        let _ = std::fs::remove_file(&dest);
                    }
                    std::os::unix::fs::symlink(&target, &dest)?;
                    kept += 1;
                }
                #[cfg(not(unix))]
                {
                    skipped += 1;
                }
            } else if file_type.is_file() {
                std::fs::copy(&path, &dest).with_context(|| {
                    format!("failed to copy {} to {}", path.display(), dest.display())
                })?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = std::fs::metadata(&path)?.permissions().mode();
                    let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(mode));
                }
                kept += 1;
            }
        }
    }
    Ok((kept, skipped))
}

fn replace_directory(staging_runtime: &Path, target_dir: &Path) -> Result<()> {
    let backup =
        target_dir.with_file_name(format!(".bonsai-backup-{}", uuid::Uuid::new_v4().simple()));
    let had_existing = target_dir.exists();
    if had_existing {
        std::fs::rename(target_dir, &backup).with_context(|| {
            format!(
                "failed to move existing {} aside during upgrade",
                target_dir.display()
            )
        })?;
    }
    if let Err(error) = std::fs::rename(staging_runtime, target_dir) {
        if had_existing {
            let _ = std::fs::rename(&backup, target_dir);
        }
        return Err(error).with_context(|| {
            format!(
                "failed to install Bonsai runtime into {}",
                target_dir.display()
            )
        });
    }
    if had_existing {
        let _ = std::fs::remove_dir_all(&backup);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_pinned_platform_assets_have_valid_sha256_and_sizes() {
        for (os, arch) in [
            ("macos", "aarch64"),
            ("macos", "x86_64"),
            ("windows", "x86_64"),
            ("windows", "aarch64"),
            ("linux", "x86_64"),
            ("linux", "aarch64"),
        ] {
            let asset = asset_for_platform(os, arch).expect("platform asset pinned");
            assert!(asset.expected_bytes > 1_000_000, "{os}/{arch}");
            assert_eq!(asset.sha256.len(), 64, "{os}/{arch}");
            assert!(
                asset.sha256.chars().all(|c| c.is_ascii_hexdigit()),
                "{os}/{arch}"
            );
            assert!(asset
                .url()
                .starts_with("https://github.com/PrismML-Eng/llama.cpp/releases/download/"));
        }
    }

    #[test]
    fn runtime_filter_keeps_server_and_shared_libs_only() {
        for kept in [
            "llama-server",
            "llama-server.exe",
            "libllama-server-impl.dylib",
            "libllama-common.0.7.0.dylib",
            "libllama.0.dylib",
            "libggml-metal.0.27.0.dylib",
            "libggml-base.so.0",
            "ggml-vulkan.dll",
            "LICENSE",
        ] {
            assert!(should_keep_runtime_file(kept), "should keep {kept}");
        }
        for dropped in [
            "llama-cli",
            "llama-bench",
            "llama-quantize",
            "llama-perplexity",
            "llama-tts",
            "ggml-rpc-server",
            "libllama-cli-impl.dylib",
            "libllama-bench-impl.dylib",
            "libllama-quantize-impl.dylib",
            "libllama-perplexity-impl.dylib",
        ] {
            assert!(!should_keep_runtime_file(dropped), "should drop {dropped}");
        }
    }

    #[test]
    fn collect_minimal_runtime_strips_cli_tools_and_keeps_symlinks() {
        let root = std::env::temp_dir().join(format!(
            "pivon-bonsai-extract-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let extracted = root.join("extracted").join("llama-prism-b12335-2a9effa");
        let runtime = root.join("runtime");
        std::fs::create_dir_all(&extracted).unwrap();
        std::fs::write(extracted.join("llama-server"), b"server").unwrap();
        std::fs::write(extracted.join("llama-cli"), b"cli").unwrap();
        std::fs::write(extracted.join("llama-bench"), b"bench").unwrap();
        std::fs::write(extracted.join("libllama-server-impl.dylib"), b"impl").unwrap();
        std::fs::write(extracted.join("libllama-bench-impl.dylib"), b"bench-impl").unwrap();
        std::fs::write(extracted.join("libggml.0.27.0.dylib"), b"ggml").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("libggml.0.27.0.dylib", extracted.join("libggml.0.dylib"))
            .unwrap();

        let (kept, skipped) =
            collect_minimal_server_runtime(&root.join("extracted"), &runtime).unwrap();
        assert!(runtime.join("llama-server").is_file());
        assert!(runtime.join("libllama-server-impl.dylib").is_file());
        assert!(runtime.join("libggml.0.27.0.dylib").is_file());
        #[cfg(unix)]
        assert!(runtime
            .join("libggml.0.dylib")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(!runtime.join("llama-cli").exists());
        assert!(!runtime.join("llama-bench").exists());
        assert!(!runtime.join("libllama-bench-impl.dylib").exists());
        assert!(kept >= 3);
        assert_eq!(skipped, 3);

        let _ = std::fs::remove_dir_all(root);
    }
}
