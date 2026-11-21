use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlamaLock {
    pub schema_version: u32,
    pub repository: String,
    pub tag: String,
    pub build: u64,
    pub platforms: BTreeMap<String, LlamaPlatformLock>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlamaPlatformLock {
    pub install_dir: String,
    pub executable: String,
    pub assets: Vec<LockedAsset>,
    #[serde(default)]
    pub cpu_fallback_assets: Vec<LockedAsset>,
    pub required_files: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LockedAsset {
    pub name: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearxngLock {
    pub schema_version: u32,
    pub platforms: BTreeMap<String, SearxngPlatformLock>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearxngPlatformLock {
    pub source: SearxngSourceLock,
    pub python_version: String,
    pub requirements_file: String,
    pub assembly_script: Option<String>,
    pub python_standalone: Option<PythonStandaloneLock>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearxngSourceLock {
    pub repository: String,
    pub commit: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PythonStandaloneLock {
    pub repository: String,
    pub tag: String,
    pub asset: String,
    pub sha256: String,
}

pub fn current_platform_key() -> Result<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Ok("windows-x64"),
        ("macos", "aarch64") => Ok("macos-arm64"),
        ("linux", "x86_64") => Ok("linux-x64"),
        ("linux", "aarch64") => Ok("linux-arm64"),
        (os, arch) => bail!("unsupported host platform for runtime preparation: {os}-{arch}"),
    }
}

pub fn load_llama_lock(repo_root: &Path) -> Result<LlamaLock> {
    let path = repo_root.join("scripts").join("llama_runtime.lock.json");
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("read llama lock file {}", path.display()))?;
    let lock: LlamaLock = serde_json::from_str(&raw)
        .with_context(|| format!("parse llama lock file {}", path.display()))?;
    if lock.schema_version != 1 {
        bail!(
            "unsupported llama_runtime.lock.json schemaVersion {}",
            lock.schema_version
        );
    }
    for (platform, entry) in &lock.platforms {
        for asset in entry.assets.iter().chain(entry.cpu_fallback_assets.iter()) {
            validate_sha256(&asset.sha256, &format!("{platform}/{}", asset.name))?;
        }
    }
    Ok(lock)
}

pub fn load_searxng_lock(repo_root: &Path) -> Result<SearxngLock> {
    let path = repo_root.join("scripts").join("searxng_runtime.lock.json");
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("read SearXNG lock file {}", path.display()))?;
    let lock: SearxngLock = serde_json::from_str(&raw)
        .with_context(|| format!("parse SearXNG lock file {}", path.display()))?;
    if lock.schema_version != 1 {
        bail!(
            "unsupported searxng_runtime.lock.json schemaVersion {}",
            lock.schema_version
        );
    }
    for (platform, entry) in &lock.platforms {
        validate_git_commit(&entry.source.commit, platform)?;
        if let Some(standalone) = &entry.python_standalone {
            validate_sha256(&standalone.sha256, &format!("{platform}/pythonStandalone"))?;
        }
    }
    Ok(lock)
}

pub fn validate_sha256(digest: &str, label: &str) -> Result<()> {
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        bail!("invalid lowercase hex SHA-256 digest for {label}: '{digest}'");
    }
    Ok(())
}

fn validate_git_commit(commit: &str, label: &str) -> Result<()> {
    if commit.len() != 40
        || !commit
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        bail!("invalid 40-char lowercase git commit SHA for {label}: '{commit}'");
    }
    Ok(())
}
