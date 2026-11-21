use crate::download::{copy_dir_recursive, download_and_verify, extract_archive};
use crate::locks::{current_platform_key, load_llama_lock, LlamaPlatformLock};
use anyhow::{bail, Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct LlamaOptions {
    pub force: bool,
    pub cpu_fallback: bool,
}

pub async fn prepare_llama(repo_root: &Path, options: &LlamaOptions) -> Result<()> {
    let platform = current_platform_key()?;
    let lock = load_llama_lock(repo_root)?;
    let entry = lock
        .platforms
        .get(platform)
        .with_context(|| format!("llama_runtime.lock.json has no entry for platform {platform}"))?;

    let target_dir = repo_root.join(&entry.install_dir);
    if !options.force && is_installed_build(&target_dir, entry, lock.build) {
        println!(
            "llama.cpp {} (build {}) is already installed at {}",
            lock.tag,
            lock.build,
            target_dir.display()
        );
        return Ok(());
    }

    let assets = if options.cpu_fallback && !entry.cpu_fallback_assets.is_empty() {
        &entry.cpu_fallback_assets
    } else {
        &entry.assets
    };
    if assets.is_empty() {
        bail!("no llama.cpp assets configured for {platform}");
    }

    let cache_dir = std::env::temp_dir().join(format!("pivon-llama-{}", lock.tag));
    let bin_dir = target_dir
        .parent()
        .context("llama install_dir must have a parent directory")?;
    fs::create_dir_all(bin_dir)
        .with_context(|| format!("create bin directory {}", bin_dir.display()))?;

    let staging_name = format!(
        "{}.new",
        target_dir
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("llama")
    );
    let staging_dir = bin_dir.join(staging_name);
    if staging_dir.exists() {
        fs::remove_dir_all(&staging_dir)
            .with_context(|| format!("clean staging dir {}", staging_dir.display()))?;
    }
    fs::create_dir_all(&staging_dir)
        .with_context(|| format!("create staging dir {}", staging_dir.display()))?;

    let result = async {
        for asset in assets {
            let url = format!(
                "https://github.com/{}/releases/download/{}/{}",
                lock.repository, lock.tag, asset.name
            );
            let archive_path = cache_dir.join(&asset.name);
            download_and_verify(&url, &archive_path, &asset.sha256).await?;
            let unpack_dir = staging_dir.join(".unpack");
            if unpack_dir.exists() {
                fs::remove_dir_all(&unpack_dir)?;
            }
            extract_archive(&archive_path, &unpack_dir)?;
            let payload_root = unwrap_single_root(&unpack_dir)?;
            copy_dir_recursive(&payload_root, &staging_dir)?;
            fs::remove_dir_all(&unpack_dir)?;
        }

        verify_required_files(&staging_dir, entry, &lock.tag)?;
        verify_build_number(&staging_dir.join(&entry.executable), lock.build)?;
        Ok::<(), anyhow::Error>(())
    }
    .await;

    if let Err(error) = result {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(error);
    }

    let previous_name = format!(
        "{}.previous",
        target_dir
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("llama")
    );
    let previous_dir = bin_dir.join(previous_name);
    if previous_dir.exists() {
        fs::remove_dir_all(&previous_dir)
            .with_context(|| format!("remove old rollback dir {}", previous_dir.display()))?;
    }
    if target_dir.exists() {
        fs::rename(&target_dir, &previous_dir).with_context(|| {
            format!(
                "move existing {} to rollback {}",
                target_dir.display(),
                previous_dir.display()
            )
        })?;
    }
    fs::rename(&staging_dir, &target_dir).with_context(|| {
        format!(
            "promote staged llama.cpp runtime {} to {}",
            staging_dir.display(),
            target_dir.display()
        )
    })?;

    println!(
        "Installed llama.cpp {} (build {}) at {}",
        lock.tag,
        lock.build,
        target_dir.display()
    );
    Ok(())
}

fn is_installed_build(target_dir: &Path, entry: &LlamaPlatformLock, build: u64) -> bool {
    if !target_dir.is_dir() {
        return false;
    }
    if verify_required_files(target_dir, entry, "").is_err() {
        return false;
    }
    verify_build_number(&target_dir.join(&entry.executable), build).is_ok()
}

fn verify_required_files(dir: &Path, entry: &LlamaPlatformLock, tag: &str) -> Result<()> {
    for relative in &entry.required_files {
        let path = dir.join(relative);
        if !path.exists() {
            bail!(
                "llama.cpp {tag} archive is missing required file '{}' in {}",
                relative,
                dir.display()
            );
        }
    }
    Ok(())
}

fn verify_build_number(executable: &Path, expected_build: u64) -> Result<()> {
    let output = Command::new(executable)
        .arg("--version")
        .output()
        .with_context(|| format!("run {} --version", executable.display()))?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let needle = format!("build {expected_build}");
    if !output.status.success() || !combined.contains(&needle) {
        bail!(
            "{} --version did not report '{needle}'; output: {}",
            executable.display(),
            combined.trim()
        );
    }
    Ok(())
}

fn unwrap_single_root(dir: &Path) -> Result<PathBuf> {
    let entries: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .collect();
    if entries.len() == 1 && entries[0].is_dir() {
        Ok(entries[0].clone())
    } else {
        Ok(dir.to_path_buf())
    }
}
