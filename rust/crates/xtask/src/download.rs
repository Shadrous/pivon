use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::Command;

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file =
        File::open(path).with_context(|| format!("open {} for SHA-256", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = file
            .read(&mut buffer)
            .with_context(|| format!("read {} for SHA-256", path.display()))?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

pub fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

pub async fn download_and_verify(
    url: &str,
    destination: &Path,
    expected_sha256: &str,
) -> Result<()> {
    if destination.is_file() {
        let actual = sha256_file(destination)?;
        if actual == expected_sha256 {
            println!("Using verified cached asset: {}", destination.display());
            return Ok(());
        }
        println!(
            "Cached asset {} digest mismatch ({actual}), re-downloading...",
            destination.display()
        );
        let _ = fs::remove_file(destination);
    }

    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("create download cache directory {}", parent.display()))?;
    }

    let tmp_path = destination.with_extension("download.tmp");
    let _ = fs::remove_file(&tmp_path);

    println!("Downloading {url}");
    let client = reqwest::Client::builder()
        .user_agent("pivon-xtask")
        .build()
        .context("build HTTP client")?;
    let response = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("request {url}"))?
        .error_for_status()
        .with_context(|| format!("HTTP error downloading {url}"))?;

    let mut file = File::create(&tmp_path)
        .with_context(|| format!("create temporary download {}", tmp_path.display()))?;
    let mut hasher = Sha256::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.with_context(|| format!("read stream from {url}"))?;
        hasher.update(&chunk);
        file.write_all(&chunk)
            .with_context(|| format!("write to {}", tmp_path.display()))?;
    }
    file.flush()
        .with_context(|| format!("flush {}", tmp_path.display()))?;
    drop(file);

    let actual = hex_lower(&hasher.finalize());
    if actual != expected_sha256 {
        let _ = fs::remove_file(&tmp_path);
        bail!(
            "SHA-256 mismatch for {url}: expected {expected_sha256}, got {actual} (refused and removed)"
        );
    }

    fs::rename(&tmp_path, destination).with_context(|| {
        format!(
            "move verified download {} to {}",
            tmp_path.display(),
            destination.display()
        )
    })?;
    println!("Verified SHA-256 ({expected_sha256})");
    Ok(())
}

pub fn extract_archive(archive: &Path, destination: &Path) -> Result<()> {
    fs::create_dir_all(destination)
        .with_context(|| format!("create extraction dir {}", destination.display()))?;
    let name = archive
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default();

    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        let status = Command::new("tar")
            .arg("-xzf")
            .arg(archive)
            .arg("-C")
            .arg(destination)
            .status()
            .with_context(|| format!("run tar to extract {}", archive.display()))?;
        if !status.success() {
            bail!(
                "tar failed extracting {} (status {status})",
                archive.display()
            );
        }
        return Ok(());
    }

    if name.ends_with(".zip") {
        #[cfg(windows)]
        {
            let status = Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    &format!(
                        "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
                        archive.display(),
                        destination.display()
                    ),
                ])
                .status()
                .with_context(|| format!("run Expand-Archive for {}", archive.display()))?;
            if !status.success() {
                bail!("Expand-Archive failed for {}", archive.display());
            }
            return Ok(());
        }
        #[cfg(not(windows))]
        {
            let status = Command::new("unzip")
                .arg("-q")
                .arg("-o")
                .arg(archive)
                .arg("-d")
                .arg(destination)
                .status()
                .with_context(|| format!("run unzip for {}", archive.display()))?;
            if !status.success() {
                bail!("unzip failed for {}", archive.display());
            }
            return Ok(());
        }
    }

    bail!("unsupported archive format: {}", archive.display())
}

pub fn copy_dir_recursive(source: &Path, destination: &Path) -> Result<()> {
    fs::create_dir_all(destination)
        .with_context(|| format!("create directory {}", destination.display()))?;
    for entry in fs::read_dir(source).with_context(|| format!("read dir {}", source.display()))? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let src_path = entry.path();
        let dst_path = destination.join(entry.file_name());
        if file_type.is_symlink() {
            copy_symlink(&src_path, &dst_path)?;
        } else if file_type.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else {
            fs::copy(&src_path, &dst_path).with_context(|| {
                format!("copy {} to {}", src_path.display(), dst_path.display())
            })?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn copy_symlink(src: &Path, dst: &Path) -> io::Result<()> {
    let target = fs::read_link(src)?;
    std::os::unix::fs::symlink(target, dst)
}

#[cfg(not(unix))]
fn copy_symlink(src: &Path, dst: &Path) -> io::Result<()> {
    fs::copy(src, dst)?;
    Ok(())
}
