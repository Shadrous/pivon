//! Installer for Strata (<https://github.com/Niko1221/Strata>, MIT): the
//! server with its bundled Python and the native Inkling 2 engine, both as
//! Strata publishes them, into `<data_dir>/engines/strata/`.

use crate::engine_archive::{self, EngineArchive, InstallLog, Staging};
use crate::engine_setup::{EngineInstallStatusDto, InstallError};
use crate::pinned_download::StopSignal;
use pivon_core::strata::StrataInstall;
use std::path::Path;
use std::sync::{Arc, Mutex};

const SERVER_BASE: &str = "https://github.com/Niko1221/Strata/releases/download/v0.2.44";
/// Strata 0.2.44 still ships the Inkling 2 engine from this release.
const ENGINE_BASE: &str = "https://github.com/Niko1221/Strata/releases/download/v0.2.33";
/// Strata's MIT license and the model credits, kept beside every install.
const NOTICES: &str = include_str!("../../../../THIRD_PARTY_NOTICES.md");
pub(crate) const STRATA_VERSION: &str = "0.2.44";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StrataPackages {
    pub(crate) server: EngineArchive,
    pub(crate) engine: EngineArchive,
    /// What the engine needs, in words for the user.
    pub(crate) hardware: &'static str,
}

impl StrataPackages {
    pub(crate) fn megabytes(self) -> f64 {
        self.server.megabytes() + self.engine.megabytes()
    }
}

/// Pinned packages for `(os, arch)`. Strata also has AMD and Intel engines;
/// Pivon only detects NVIDIA cards, so it installs the CUDA one.
pub(crate) fn packages_for(os: &str, arch: &str) -> Option<StrataPackages> {
    let server = |filename, expected_bytes, sha256| EngineArchive {
        base_url: SERVER_BASE,
        filename,
        expected_bytes,
        sha256,
    };
    let engine = |filename, expected_bytes, sha256| EngineArchive {
        base_url: ENGINE_BASE,
        filename,
        expected_bytes,
        sha256,
    };
    match (os, arch) {
        ("macos", "aarch64") => Some(StrataPackages {
            server: server(
                "strata-control-0.1.96-macos-arm64.tar.gz",
                44_373_437,
                "ec973c6e35226eaca1e309f55d138c27cfd93e536f79ea2e50b40456757ce4f0",
            ),
            engine: engine(
                "strata-inkling-0.1.83-macos-arm64-metal.tar.gz",
                1_074_567,
                "37c7bf316cc3105ac2d5fb15b607c1ccf3a559ff87bef8d96c51f99ab438ae54",
            ),
            hardware: "Metal, macOS 15 or newer",
        }),
        ("linux", "x86_64") => Some(StrataPackages {
            server: server(
                "strata-control-0.1.96-linux-x86_64.tar.gz",
                97_197_199,
                "44ed657d2937d18c30d934616429eb80455b0022ce7f9cb01dc7719a65bfdc88",
            ),
            engine: engine(
                "strata-inkling-0.1.83-linux-x86_64-cuda-cuda12.tar.gz",
                668_119_355,
                "a8977153de50c06a6c2e13d72595435db4f7c87c335aadc27e082af5882b1467",
            ),
            hardware: "NVIDIA card, driver 575.51 or newer",
        }),
        ("windows", "x86_64") => Some(StrataPackages {
            server: server(
                "strata-control-0.1.96-windows-x86_64.zip",
                64_210_729,
                "cd2e3e106de2966cc3253ea78a8e2ef0875873ea7d688e53c040b566c0d47a21",
            ),
            engine: engine(
                "strata-inkling-0.1.83-windows-x86_64-cuda-cuda12.tar.gz",
                640_792_461,
                "ee33c41d3f85abe4e5104b50d962c9fc30de5a909fec520c96a0b7540e61c795",
            ),
            hardware: "NVIDIA card, driver 576.02 or newer",
        }),
        _ => None,
    }
}

pub(crate) fn current_packages() -> Option<StrataPackages> {
    packages_for(std::env::consts::OS, std::env::consts::ARCH)
}

pub(crate) fn install_summary(packages: StrataPackages, target: &Path) -> Vec<String> {
    let mut lines = Vec::new();
    for archive in [packages.server, packages.engine] {
        lines.push(format!(
            "Download {} ({:.1} MB)",
            archive.url(),
            archive.megabytes()
        ));
        lines.push(format!("Verify SHA-256: {}", archive.sha256));
    }
    lines.push(format!("Extract to {}", target.display()));
    lines
}

/// Download, verify and install both packages.
pub(crate) async fn install(
    packages: StrataPackages,
    tar: &Path,
    install: &StrataInstall,
    status: &Arc<Mutex<EngineInstallStatusDto>>,
    stop: &StopSignal,
) -> Result<std::path::PathBuf, InstallError> {
    let parent = install
        .root
        .parent()
        .ok_or_else(|| InstallError::Failed("invalid Strata folder".into()))?;
    let outcome = install_packages(packages, tar, install, parent, status, stop).await;
    let archives = [packages.server, packages.engine];
    engine_archive::discard_if_canceled(&outcome, &archives, parent, stop);
    outcome
}

async fn install_packages(
    packages: StrataPackages,
    tar: &Path,
    install: &StrataInstall,
    parent: &Path,
    status: &Arc<Mutex<EngineInstallStatusDto>>,
    stop: &StopSignal,
) -> Result<std::path::PathBuf, InstallError> {
    let mut log = InstallLog::new(status.clone());
    // Both archives first: an interrupted install then resumes downloads
    // without unpacking anything twice.
    let server = engine_archive::download(packages.server, parent, &mut log, stop).await?;
    let engine = engine_archive::download(packages.engine, parent, &mut log, stop).await?;

    let staging = Staging::create(parent)?;
    let staged = StrataInstall {
        root: staging.path().join("strata"),
    };
    log.step("Extracting Strata");
    engine_archive::extract(tar, &server, &staged.root.join("control"), stop).await?;
    engine_archive::extract(tar, &engine, &staged.engine_dir(), stop).await?;
    if !staged.is_complete() {
        return Err(InstallError::Failed(
            "the Strata packages do not hold the expected files".into(),
        ));
    }
    std::fs::write(staged.root.join("THIRD_PARTY_NOTICES.md"), NOTICES)
        .map_err(|error| InstallError::Failed(format!("could not write the notices: {error}")))?;
    log.step(format!("Installing to {}", install.root.display()));
    engine_archive::replace_directory(&staged.root, &install.root)
        .map_err(|error| InstallError::Failed(format!("{error:#}")))?;
    for archive in [server, engine] {
        let _ = std::fs::remove_file(archive);
    }
    log.push(format!(
        "Installed Strata {STRATA_VERSION} at {}.",
        install.root.display()
    ));
    Ok(install.engine_program())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_are_pinned_where_the_engine_is_offered() {
        for (os, arch) in [
            ("macos", "aarch64"),
            ("linux", "x86_64"),
            ("windows", "x86_64"),
        ] {
            let packages = packages_for(os, arch).expect("packages");
            for archive in [packages.server, packages.engine] {
                assert!(archive.sha256.len() == 64 && archive.expected_bytes > 1_000_000);
                assert!(archive
                    .url()
                    .starts_with("https://github.com/Niko1221/Strata/releases/download/v"));
            }
        }
        assert_eq!(packages_for("macos", "x86_64"), None);
        assert_eq!(
            current_packages().is_some(),
            pivon_core::engines::EngineKind::Strata.available_on_this_platform()
        );
    }

    #[test]
    fn notices_carry_stratas_license() {
        assert!(NOTICES.contains("Copyright (c) 2026 Niko1221 and the Strata contributors"));
        assert!(NOTICES.contains("Permission is hereby granted, free of charge"));
    }

    /// Runs the real unpack and swap on small stand-in archives.
    #[tokio::test]
    async fn staged_archives_become_a_complete_install() {
        let Some(tar) = engine_archive::find_tar_executable() else {
            return;
        };
        let root = std::env::temp_dir().join(format!("pivon-strata-in-{}", uuid::Uuid::new_v4()));
        let source = StrataInstall {
            root: root.join("source"),
        };
        for file in [
            source.python(),
            source.server_script(),
            source.engine_program(),
        ] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, b"x").unwrap();
        }
        let staged = StrataInstall {
            root: root.join("staged"),
        };
        for part in ["control", "engine"] {
            let archive = root.join(format!("{part}.tar.gz"));
            let packed = std::process::Command::new(&tar)
                .arg("-czf")
                .arg(&archive)
                .arg("-C")
                .arg(source.root.join(part))
                .arg(".")
                .status()
                .unwrap();
            assert!(packed.success());
            engine_archive::extract(
                &tar,
                &archive,
                &staged.root.join(part),
                &StopSignal::default(),
            )
            .await
            .unwrap_or_else(|_| panic!("{part} unpacks"));
        }
        assert!(staged.is_complete());
        let target = StrataInstall {
            root: root.join("installed"),
        };
        std::fs::create_dir_all(&target.root).unwrap();
        std::fs::write(target.root.join("old"), b"x").unwrap();
        engine_archive::replace_directory(&staged.root, &target.root).unwrap();
        assert!(target.is_complete() && !target.root.join("old").exists());
        std::fs::remove_dir_all(root).unwrap();
    }
}
