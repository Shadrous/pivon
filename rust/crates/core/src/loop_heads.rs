//! Curated Loop Head registry, strict SHA-256/config verification, and
//! local storage resolution (`<data_dir>/loop_heads/<id>/`).

use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use tokio::io::AsyncWriteExt;

const EMBEDDED_LOOP_HEADS_JSON: &str = include_str!("../../../config/loop_heads.json");

/// Maximum allowed size when downloading a curated loop head weights file (512 MiB).
const MAX_WEIGHTS_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;
/// Maximum allowed size for `loop_core_config.json` (256 KiB).
const MAX_CONFIG_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawLoopHeadRegistry {
    version: u32,
    entries: Vec<CuratedLoopHead>,
}

/// Expected `loop_core_config.json` parameters for a curated Loop Head.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoopCoreConfig {
    pub hidden_size: u32,
    pub intermediate_size: u32,
    pub loop_start: u32,
    pub loop_end: u32,
    pub max_loops: u8,
    pub dt_rank: u32,
    pub lora_rank: u32,
    pub lora_alpha: f64,
    pub norm_eps: f64,
}

impl LoopCoreConfig {
    /// Strict comparison against the expected curated config, allowing tiny
    /// floating-point representation tolerance (`1e-9`) on `lora_alpha`/`norm_eps`.
    pub fn matches_expected(&self, expected: &Self) -> bool {
        self.hidden_size == expected.hidden_size
            && self.intermediate_size == expected.intermediate_size
            && self.loop_start == expected.loop_start
            && self.loop_end == expected.loop_end
            && self.max_loops == expected.max_loops
            && self.dt_rank == expected.dt_rank
            && self.lora_rank == expected.lora_rank
            && (self.lora_alpha - expected.lora_alpha).abs() <= 1e-9
            && (self.norm_eps - expected.norm_eps).abs() <= 1e-11
    }
}

/// A curated Loop Head entry from `rust/config/loop_heads.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CuratedLoopHead {
    pub id: String,
    pub name: String,
    pub description: String,
    pub repo: String,
    pub model_family: String,
    pub architecture: String,
    pub hidden_size: u32,
    pub num_hidden_layers: u32,
    pub loop_start: u32,
    pub loop_end: u32,
    pub max_loops: u8,
    pub recommended_loops: u8,
    pub weights_file: String,
    pub weights_sha256: String,
    pub weights_size_bytes: u64,
    pub config_file: String,
    pub expected_config: LoopCoreConfig,
}

impl CuratedLoopHead {
    /// HuggingFace resolve URL for the weights file.
    pub fn weights_download_url(&self) -> String {
        format!(
            "https://huggingface.co/{}/resolve/main/{}",
            self.repo, self.weights_file
        )
    }

    /// HuggingFace resolve URL for `loop_core_config.json`.
    pub fn config_download_url(&self) -> String {
        format!(
            "https://huggingface.co/{}/resolve/main/{}",
            self.repo, self.config_file
        )
    }

    /// Whether this Loop Head is compatible with a model's declared architecture
    /// and optional structural dimensions.
    pub fn is_compatible_with(
        &self,
        architecture: &str,
        hidden_size: Option<u32>,
        num_hidden_layers: Option<u32>,
    ) -> bool {
        let arch = normalize_architecture(architecture);
        if arch != normalize_architecture(&self.architecture)
            && arch != normalize_architecture(&self.model_family)
        {
            return false;
        }
        if let Some(h) = hidden_size {
            if h != self.hidden_size {
                return false;
            }
        }
        if let Some(layers) = num_hidden_layers {
            if layers < self.loop_end {
                return false;
            }
        }
        true
    }
}

fn normalize_architecture(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    trimmed
        .strip_suffix("forcausallm")
        .unwrap_or(&trimmed)
        .to_string()
}

/// User-selected loop depth for a model's attached Loop Head.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoopDepth {
    /// Loop Head bypassed (`num_loops = 1`, stock engine).
    #[default]
    Off,
    /// Balanced latent reasoning (`2` loops, clamped to `max_loops`).
    Balanced,
    /// Deep latent reasoning (`4` loops, clamped to `max_loops`).
    Deep,
    /// Explicit loop count (clamped to `1..=max_loops`).
    Custom(u8),
}

impl LoopDepth {
    /// Effective `num_loops` clamped to `1..=max_loops`.
    pub fn num_loops(self, max_loops: u8) -> u8 {
        let ceiling = max_loops.max(1);
        match self {
            Self::Off => 1,
            Self::Balanced => 2.min(ceiling),
            Self::Deep => 4.min(ceiling),
            Self::Custom(n) => n.clamp(1, ceiling),
        }
    }

    /// Whether loop reasoning is active (`num_loops > 1`).
    pub fn is_active(self, max_loops: u8) -> bool {
        self.num_loops(max_loops) > 1
    }

    /// Construct a `LoopDepth` from a numeric loop count, clamping to `1..=max_loops`.
    pub fn from_num_loops(n: u8, max_loops: u8) -> Self {
        let clamped = n.clamp(1, max_loops.max(1));
        match clamped {
            1 => Self::Off,
            2 => Self::Balanced,
            4 => Self::Deep,
            other => Self::Custom(other),
        }
    }

    /// Cycle through `Off -> Balanced (2x) -> Deep (4x) -> Off`.
    pub fn cycle(self, max_loops: u8) -> Self {
        match self {
            Self::Off => {
                if max_loops >= 2 {
                    Self::Balanced
                } else {
                    Self::Off
                }
            }
            Self::Balanced => {
                if max_loops >= 4 {
                    Self::Deep
                } else {
                    Self::Off
                }
            }
            Self::Deep | Self::Custom(_) => Self::Off,
        }
    }

    /// Short display label for UI chips (`Off`, `2×`, `4×`, etc.).
    pub fn label(self, max_loops: u8) -> String {
        let n = self.num_loops(max_loops);
        if n <= 1 {
            "Off".to_string()
        } else {
            format!("{n}×")
        }
    }
}

/// Structured compatibility / verification error for Loop Heads.
/// Always fails closed: an unverified or mismatched Loop Head is never loaded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum LoopHeadError {
    NotCurated {
        id: String,
    },
    InvalidId {
        id: String,
    },
    NotInstalled {
        id: String,
        dir: PathBuf,
    },
    MissingFile {
        id: String,
        path: PathBuf,
    },
    SizeMismatch {
        id: String,
        expected: u64,
        actual: u64,
    },
    Sha256Mismatch {
        id: String,
        expected: String,
        actual: String,
    },
    ConfigInvalid {
        id: String,
        reason: String,
    },
    ConfigMismatch {
        id: String,
        reason: String,
    },
    Io {
        id: String,
        reason: String,
    },
}

impl fmt::Display for LoopHeadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotCurated { id } => {
                write!(f, "loop head '{id}' is not in the curated allowlist")
            }
            Self::InvalidId { id } => write!(f, "invalid loop head id '{id}'"),
            Self::NotInstalled { id, dir } => {
                write!(f, "loop head '{id}' is not installed at {}", dir.display())
            }
            Self::MissingFile { id, path } => {
                write!(
                    f,
                    "loop head '{id}' is missing required file {}",
                    path.display()
                )
            }
            Self::SizeMismatch {
                id,
                expected,
                actual,
            } => write!(
                f,
                "loop head '{id}' weights size mismatch: expected {expected} bytes, got {actual}"
            ),
            Self::Sha256Mismatch {
                id,
                expected,
                actual,
            } => write!(
                f,
                "loop head '{id}' SHA-256 verification failed: expected {expected}, got {actual}"
            ),
            Self::ConfigInvalid { id, reason } => {
                write!(f, "loop head '{id}' config is invalid: {reason}")
            }
            Self::ConfigMismatch { id, reason } => {
                write!(f, "loop head '{id}' config mismatch: {reason}")
            }
            Self::Io { id, reason } => write!(f, "loop head '{id}' I/O error: {reason}"),
        }
    }
}

impl std::error::Error for LoopHeadError {}

/// A locally installed Loop Head that has passed strict size, SHA-256, and
/// `loop_core_config.json` verification against the curated allowlist.
#[derive(Debug, Clone)]
pub struct VerifiedLoopHead {
    pub entry: &'static CuratedLoopHead,
    pub dir: PathBuf,
    pub weights_path: PathBuf,
    pub config_path: PathBuf,
    pub config: LoopCoreConfig,
}

/// Summary status of a curated Loop Head for UI/CLI listing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopHeadStatus {
    pub entry: CuratedLoopHead,
    pub installed: bool,
    pub verified: bool,
    pub error: Option<String>,
    pub dir: PathBuf,
}

/// All curated Loop Heads embedded from `rust/config/loop_heads.json`.
pub fn curated_loop_heads() -> &'static [CuratedLoopHead] {
    static REGISTRY: OnceLock<Vec<CuratedLoopHead>> = OnceLock::new();
    REGISTRY
        .get_or_init(|| {
            let parsed: RawLoopHeadRegistry = serde_json::from_str(EMBEDDED_LOOP_HEADS_JSON)
                .expect("embedded rust/config/loop_heads.json must be valid JSON");
            assert_eq!(
                parsed.version, 1,
                "unsupported loop_heads.json version {}",
                parsed.version
            );
            parsed.entries
        })
        .as_slice()
}

/// Look up a curated Loop Head by its ID.
pub fn find_curated_loop_head(id: &str) -> Option<&'static CuratedLoopHead> {
    curated_loop_heads().iter().find(|entry| entry.id == id)
}

/// Root folder for installed Loop Heads (`<data_dir>/loop_heads`).
pub fn loop_heads_root(data_dir: &Path) -> PathBuf {
    data_dir.join("loop_heads")
}

/// Validate `id` as a safe single path segment and return `<data_dir>/loop_heads/<id>`.
pub fn loop_head_dir(data_dir: &Path, id: &str) -> Result<PathBuf, LoopHeadError> {
    if id.is_empty()
        || id == "."
        || id == ".."
        || id.contains('/')
        || id.contains('\\')
        || id.contains('\0')
    {
        return Err(LoopHeadError::InvalidId { id: id.to_string() });
    }
    Ok(loop_heads_root(data_dir).join(id))
}

/// Verify an installed curated Loop Head under `<data_dir>/loop_heads/<id>/`.
/// Fails closed on any missing file, size mismatch, SHA-256 mismatch, or
/// config mismatch.
pub fn verify_installed_loop_head(
    data_dir: &Path,
    id: &str,
) -> Result<VerifiedLoopHead, LoopHeadError> {
    let entry = find_curated_loop_head(id)
        .ok_or_else(|| LoopHeadError::NotCurated { id: id.to_string() })?;
    let dir = loop_head_dir(data_dir, id)?;
    if !dir.is_dir() {
        return Err(LoopHeadError::NotInstalled {
            id: id.to_string(),
            dir,
        });
    }
    verify_loop_head_in_dir(&dir, entry)
}

/// Verify a curated Loop Head in an arbitrary directory `dir`.
pub fn verify_loop_head_in_dir(
    dir: &Path,
    entry: &'static CuratedLoopHead,
) -> Result<VerifiedLoopHead, LoopHeadError> {
    let id = &entry.id;
    let weights_path = dir.join(&entry.weights_file);
    let config_path = dir.join(&entry.config_file);

    if !weights_path.is_file() {
        return Err(LoopHeadError::MissingFile {
            id: id.clone(),
            path: weights_path,
        });
    }
    if !config_path.is_file() {
        return Err(LoopHeadError::MissingFile {
            id: id.clone(),
            path: config_path,
        });
    }

    let metadata = std::fs::metadata(&weights_path).map_err(|err| LoopHeadError::Io {
        id: id.clone(),
        reason: err.to_string(),
    })?;
    if metadata.len() != entry.weights_size_bytes {
        return Err(LoopHeadError::SizeMismatch {
            id: id.clone(),
            expected: entry.weights_size_bytes,
            actual: metadata.len(),
        });
    }

    type Sha256CacheKey = (PathBuf, u64, Option<std::time::SystemTime>);
    type Sha256Cache = std::sync::Mutex<std::collections::HashMap<Sha256CacheKey, String>>;
    let modified = metadata.modified().ok();
    let cache_key = (weights_path.clone(), metadata.len(), modified);
    static SHA256_CACHE: OnceLock<Sha256Cache> = OnceLock::new();
    let cache =
        SHA256_CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let cached_sha = cache
        .lock()
        .ok()
        .and_then(|guard| guard.get(&cache_key).cloned());
    let actual_sha256 = match cached_sha {
        Some(sha) => sha,
        None => {
            let sha = sha256_file_hex(&weights_path).map_err(|err| LoopHeadError::Io {
                id: id.clone(),
                reason: err.to_string(),
            })?;
            if let Ok(mut guard) = cache.lock() {
                if guard.len() > 64 {
                    guard.clear();
                }
                guard.insert(cache_key, sha.clone());
            }
            sha
        }
    };
    let expected_sha256 = entry.weights_sha256.to_ascii_lowercase();
    if actual_sha256 != expected_sha256 {
        return Err(LoopHeadError::Sha256Mismatch {
            id: id.clone(),
            expected: expected_sha256,
            actual: actual_sha256,
        });
    }

    let config_meta = std::fs::metadata(&config_path).map_err(|err| LoopHeadError::Io {
        id: id.clone(),
        reason: err.to_string(),
    })?;
    if config_meta.len() > MAX_CONFIG_BYTES {
        return Err(LoopHeadError::ConfigInvalid {
            id: id.clone(),
            reason: format!("config exceeds {MAX_CONFIG_BYTES} bytes"),
        });
    }
    let config_raw = std::fs::read_to_string(&config_path).map_err(|err| LoopHeadError::Io {
        id: id.clone(),
        reason: err.to_string(),
    })?;
    let parsed_config: LoopCoreConfig =
        serde_json::from_str(&config_raw).map_err(|err| LoopHeadError::ConfigInvalid {
            id: id.clone(),
            reason: err.to_string(),
        })?;
    if !parsed_config.matches_expected(&entry.expected_config) {
        return Err(LoopHeadError::ConfigMismatch {
            id: id.clone(),
            reason: "loop_core_config.json parameters do not match curated specification"
                .to_string(),
        });
    }

    Ok(VerifiedLoopHead {
        entry,
        dir: dir.to_path_buf(),
        weights_path,
        config_path,
        config: parsed_config,
    })
}

fn sha256_file_hex(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// List installation and verification status for all curated Loop Heads.
pub fn list_loop_head_statuses(data_dir: &Path) -> Vec<LoopHeadStatus> {
    curated_loop_heads()
        .iter()
        .map(|entry| {
            let dir = loop_head_dir(data_dir, &entry.id)
                .unwrap_or_else(|_| loop_heads_root(data_dir).join(&entry.id));
            let installed = dir.is_dir();
            match verify_installed_loop_head(data_dir, &entry.id) {
                Ok(_) => LoopHeadStatus {
                    entry: entry.clone(),
                    installed: true,
                    verified: true,
                    error: None,
                    dir,
                },
                Err(LoopHeadError::NotInstalled { .. }) => LoopHeadStatus {
                    entry: entry.clone(),
                    installed: false,
                    verified: false,
                    error: None,
                    dir,
                },
                Err(err) => LoopHeadStatus {
                    entry: entry.clone(),
                    installed,
                    verified: false,
                    error: Some(err.to_string()),
                    dir,
                },
            }
        })
        .collect()
}

/// Download and verify a curated Loop Head into `<data_dir>/loop_heads/<id>/`.
///
/// Enforces `config.require_public_network(...)`, downloads to a staging
/// directory, verifies byte size + SHA-256 + `loop_core_config.json`, and
/// atomically installs only after verification succeeds.
pub async fn download_curated_loop_head(
    config: &crate::config::PivonConfig,
    id: &str,
    client: &reqwest::Client,
) -> Result<VerifiedLoopHead> {
    config.require_public_network("download curated loop head")?;
    let entry = find_curated_loop_head(id)
        .ok_or_else(|| LoopHeadError::NotCurated { id: id.to_string() })?;
    let data_dir = config.resolve_data_dir();
    let dest_dir = loop_head_dir(&data_dir, id)?;
    let root = loop_heads_root(&data_dir);
    std::fs::create_dir_all(&root)
        .with_context(|| format!("failed to create loop heads directory {}", root.display()))?;

    let staging_dir = root.join(format!(".staging-{id}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&staging_dir).with_context(|| {
        format!(
            "failed to create loop head staging directory {}",
            staging_dir.display()
        )
    })?;

    let result = async {
        download_file_bounded(
            client,
            &entry.config_download_url(),
            &staging_dir.join(&entry.config_file),
            MAX_CONFIG_BYTES,
        )
        .await?;
        download_file_bounded(
            client,
            &entry.weights_download_url(),
            &staging_dir.join(&entry.weights_file),
            entry.weights_size_bytes.min(MAX_WEIGHTS_DOWNLOAD_BYTES),
        )
        .await?;
        verify_loop_head_in_dir(&staging_dir, entry).map_err(anyhow::Error::new)
    }
    .await;

    if let Err(err) = result {
        let _ = std::fs::remove_dir_all(&staging_dir);
        return Err(err);
    }

    let backup_dir = root.join(format!(".backup-{id}-{}", uuid::Uuid::new_v4()));
    let had_existing = dest_dir.exists();
    if had_existing {
        if let Err(err) = std::fs::rename(&dest_dir, &backup_dir) {
            let _ = std::fs::remove_dir_all(&staging_dir);
            return Err(err).with_context(|| {
                format!(
                    "failed to replace existing loop head at {}",
                    dest_dir.display()
                )
            });
        }
    }

    if let Err(err) = std::fs::rename(&staging_dir, &dest_dir) {
        let _ = std::fs::remove_dir_all(&staging_dir);
        if had_existing {
            let _ = std::fs::rename(&backup_dir, &dest_dir);
        }
        return Err(err).with_context(|| {
            format!(
                "failed to install verified loop head into {}",
                dest_dir.display()
            )
        });
    }

    let verified = match verify_installed_loop_head(&data_dir, id) {
        Ok(verified) => verified,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&dest_dir);
            if had_existing {
                let _ = std::fs::rename(&backup_dir, &dest_dir);
            }
            return Err(anyhow::Error::new(err));
        }
    };

    if had_existing {
        let _ = std::fs::remove_dir_all(&backup_dir);
    }
    Ok(verified)
}

async fn download_file_bounded(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    max_bytes: u64,
) -> Result<()> {
    let response = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("failed to download {url}"))?;
    if !response.status().is_success() {
        bail!("download {url} failed with HTTP {}", response.status());
    }
    if let Some(len) = response.content_length() {
        if len > max_bytes {
            bail!("download {url} content-length {len} exceeds limit {max_bytes}");
        }
    }

    let mut file = tokio::fs::File::create(dest)
        .await
        .with_context(|| format!("failed to create {}", dest.display()))?;
    let mut stream = response.bytes_stream();
    let mut total: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.with_context(|| format!("stream error downloading {url}"))?;
        total = total.saturating_add(bytes.len() as u64);
        if total > max_bytes {
            bail!("download {url} exceeded byte limit {max_bytes}");
        }
        file.write_all(&bytes).await?;
    }
    file.flush().await?;
    Ok(())
}

/// Remove an installed Loop Head directory from `<data_dir>/loop_heads/<id>/`.
pub fn remove_installed_loop_head(data_dir: &Path, id: &str) -> Result<(), LoopHeadError> {
    let dir = loop_head_dir(data_dir, id)?;
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(|err| LoopHeadError::Io {
            id: id.to_string(),
            reason: err.to_string(),
        })?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "loop_heads_tests.rs"]
mod tests;
