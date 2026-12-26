//! Pinned, SHA-256-verified, minimal-footprint installer for PrismML's
//! ternary `llama.cpp` fork (`PrismML-Eng/llama.cpp`).
//!
//! Instead of keeping the full release archive (~70 CLI tools and benchmark
//! libraries), extraction retains only `llama-server` and its required shared
//! libraries under `<data_dir>/engines/bonsai-llama/`.

use crate::engine_archive::{self, EngineArchive, InstallLog, Staging};
use crate::engine_setup::{EngineInstallStatusDto, InstallError};
use crate::pinned_download::StopSignal;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub(crate) const BONSAI_RELEASE_TAG: &str = "prism-b12335-2a9effa";
const RELEASE_BASE_URL: &str =
    "https://github.com/PrismML-Eng/llama.cpp/releases/download/prism-b12335-2a9effa";
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BonsaiAsset {
    pub(crate) archive: EngineArchive,
    pub(crate) acceleration: &'static str,
}

/// Pinned `PrismML-Eng/llama.cpp` release asset for `(os, arch)`.
pub(crate) fn asset_for_platform(os: &str, arch: &str) -> Option<BonsaiAsset> {
    let asset = |filename, expected_bytes, sha256, acceleration| BonsaiAsset {
        archive: EngineArchive {
            base_url: RELEASE_BASE_URL,
            filename,
            expected_bytes,
            sha256,
        },
        acceleration,
    };
    match (os, arch) {
        ("macos", "aarch64") => Some(asset(
            "llama-prism-b12335-2a9effa-bin-macos-arm64.tar.gz",
            13_239_094,
            "00cc34dd1ee25cbdb3ca9c904bdde8798c418db1f9ab20f34c8e5ed171ffbe4c",
            "Metal GPU",
        )),
        ("macos", "x86_64") => Some(asset(
            "llama-prism-b12335-2a9effa-bin-macos-x64.tar.gz",
            12_647_504,
            "898c431c2c72f97e46cd93d07fd221a946e62e7af811a6628b7b3c442a209cd8",
            "CPU / Metal",
        )),
        ("windows", "x86_64") => Some(asset(
            "llama-prism-b12335-2a9effa-bin-win-vulkan-x64.zip",
            28_911_255,
            "a1cadd65120539a1b592536f13902a2c1a7f0bd4534562ed2a4c3c8a5860553a",
            "Vulkan GPU (with CPU fallback)",
        )),
        ("windows", "aarch64") => Some(asset(
            "llama-prism-b12335-2a9effa-bin-win-cpu-arm64.zip",
            13_525_973,
            "b922150f9fae1aacba3a916806ba979f10febdd186fe5ab041e7bfb50fcad1e9",
            "CPU",
        )),
        ("linux", "x86_64") => Some(asset(
            "llama-prism-b12335-2a9effa-bin-ubuntu-vulkan-x64.tar.gz",
            34_018_953,
            "d541a4f4657e4a75e55186400448ac1f69d2a0b653e2bf1ef13cd411fa1abb4b",
            "Vulkan GPU (with CPU fallback)",
        )),
        ("linux", "aarch64") => Some(asset(
            "llama-prism-b12335-2a9effa-bin-ubuntu-vulkan-arm64.tar.gz",
            26_243_672,
            "c4b0d2be572c35e0d3ae28892e119162be4b194ef3b0825fa8983ad6c10bb2bb",
            "Vulkan GPU (with CPU fallback)",
        )),
        _ => None,
    }
}

pub(crate) fn current_platform_asset() -> Option<BonsaiAsset> {
    asset_for_platform(std::env::consts::OS, std::env::consts::ARCH)
}

pub(crate) fn bonsai_install_summary(asset: BonsaiAsset, target_dir: &Path) -> Vec<String> {
    vec![
        format!(
            "Download {} ({:.1} MB, {})",
            asset.archive.url(),
            asset.archive.megabytes(),
            asset.acceleration
        ),
        format!("Verify SHA-256: {}", asset.archive.sha256),
        format!(
            "Extract minimal llama-server runtime to {}",
            target_dir.display()
        ),
    ]
}

/// Download, verify, and install the minimal `llama-server` runtime into `target_dir`.
/// Returns the installed `llama-server` executable path.
pub(crate) async fn install_bonsai_engine(
    asset: BonsaiAsset,
    tar: &Path,
    target_dir: &Path,
    status: &Arc<Mutex<EngineInstallStatusDto>>,
    stop: &StopSignal,
) -> std::result::Result<PathBuf, InstallError> {
    let parent = target_dir.parent().ok_or_else(|| {
        InstallError::Failed(format!(
            "invalid Bonsai target directory {}",
            target_dir.display()
        ))
    })?;
    let outcome = install_asset(asset, tar, target_dir, parent, status, stop).await;
    engine_archive::discard_if_canceled(&outcome, &[asset.archive], parent, stop);
    outcome
}

async fn install_asset(
    asset: BonsaiAsset,
    tar: &Path,
    target_dir: &Path,
    parent: &Path,
    status: &Arc<Mutex<EngineInstallStatusDto>>,
    stop: &StopSignal,
) -> std::result::Result<PathBuf, InstallError> {
    let failed = |error: anyhow::Error| InstallError::Failed(format!("{error:#}"));
    let mut log = InstallLog::new(status.clone());
    let archive = engine_archive::download(asset.archive, parent, &mut log, stop).await?;

    let staging = Staging::create(parent)?;
    let extracted = staging.path().join("extracted");
    let runtime = staging.path().join("runtime");
    log.step("Extracting minimal llama-server runtime");
    engine_archive::extract(tar, &archive, &extracted, stop).await?;
    // Keep only llama-server and its shared libraries (skipping ~45 CLI tools).
    let (kept_count, skipped_count) =
        collect_minimal_server_runtime(&extracted, &runtime).map_err(failed)?;
    log.push(format!(
        "Kept {kept_count} server runtime files (skipped {skipped_count} unused CLI tools)."
    ));

    let exe_name = if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    };
    if !runtime.join(exe_name).is_file() {
        return Err(InstallError::Failed(format!(
            "{exe_name} was not found in the extracted PrismML archive"
        )));
    }

    log.step(format!("Installing to {}", target_dir.display()));
    engine_archive::replace_directory(&runtime, target_dir).map_err(failed)?;
    let _ = std::fs::remove_file(archive);
    let installed_server = target_dir.join(exe_name);
    log.push(format!(
        "Installed Bonsai llama.cpp ({BONSAI_RELEASE_TAG}, {}) at {}.",
        asset.acceleration,
        installed_server.display()
    ));
    Ok(installed_server)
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
            let asset = asset_for_platform(os, arch)
                .expect("platform asset pinned")
                .archive;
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
