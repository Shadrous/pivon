use crate::config::PivonConfig;
use anyhow::{bail, Context, Result};
use pivon_mcp_client::McpTrustTier;
use pivon_tools::ToolCapability;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use tracing::{info, warn};

const EMBEDDED_CATALOG_JSON: &str = include_str!("../../../config/mcp_catalog.json");

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct RawMcpCatalog {
    version: u32,
    entries: Vec<McpCatalogEntry>,
}

/// Download URL and pinned SHA-256 for a specific host target triple.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct McpDistributionTarget {
    pub url: String,
    pub sha256: String,
}

/// Distribution metadata for a curated MCP server.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum McpDistribution {
    FirstPartyBinary {
        targets: BTreeMap<String, McpDistributionTarget>,
    },
}

/// Metadata for a single entry in Pivon's embedded curated MCP catalog.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct McpCatalogEntry {
    pub id: String,
    pub name: String,
    pub description: String,
    pub binary: String,
    pub trust_tier: McpTrustTier,
    pub offline_safe: bool,
    #[serde(default)]
    pub args: Vec<String>,
    pub distribution: McpDistribution,
}

/// Combined catalog metadata and local installation/enablement state.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct McpCatalogStatus {
    pub entry: McpCatalogEntry,
    pub installed: bool,
    pub enabled: bool,
    pub dev_available: bool,
    pub dev_binary: bool,
    pub binary_path: Option<PathBuf>,
    pub installed_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InstalledMcpEntry {
    pub id: String,
    pub enabled: bool,
    pub binary_path: PathBuf,
    pub sha256: String,
    #[serde(default)]
    pub dev_binary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InstalledMcpState {
    #[serde(default)]
    pub entries: BTreeMap<String, InstalledMcpEntry>,
}

/// Return all entries from the embedded curated MCP catalog.
pub fn embedded_catalog() -> Result<Vec<McpCatalogEntry>> {
    let parsed: RawMcpCatalog = serde_json::from_str(EMBEDDED_CATALOG_JSON)
        .context("Failed to parse embedded mcp_catalog.json")?;
    Ok(parsed.entries)
}

/// List all curated MCP catalog entries with their local installation,
/// enablement, and dev-binary availability status.
pub fn list_catalog_entries(config: &PivonConfig) -> Result<Vec<McpCatalogStatus>> {
    let entries = embedded_catalog()?;
    let state = load_installed_state(config)?;

    Ok(entries
        .into_iter()
        .map(|entry| {
            let installed_record = state.entries.get(&entry.id);
            let binary_exists = installed_record
                .map(|record| record.binary_path.is_file())
                .unwrap_or(false);
            let dev_available = resolve_dev_binary(config, &entry.binary).is_some();

            McpCatalogStatus {
                installed: binary_exists,
                enabled: binary_exists && installed_record.is_some_and(|r| r.enabled),
                dev_available,
                dev_binary: installed_record.is_some_and(|r| r.dev_binary),
                binary_path: installed_record
                    .filter(|r| r.binary_path.is_file())
                    .map(|r| r.binary_path.clone()),
                installed_sha256: installed_record
                    .filter(|r| r.binary_path.is_file())
                    .map(|r| r.sha256.clone()),
                entry,
            }
        })
        .collect())
}

/// Install a curated MCP catalog entry from a local dev binary (when in debug
/// mode or `PIVON_MCP_DEV_DIR` is set) or by downloading and SHA-256-verifying
/// the release binary when internet access is enabled.
pub async fn install_catalog_entry(config: &PivonConfig, id: &str) -> Result<McpCatalogStatus> {
    let entry = find_catalog_entry(id)?;
    install_entry_inner(config, entry).await
}

pub(crate) async fn install_entry_inner(
    config: &PivonConfig,
    entry: McpCatalogEntry,
) -> Result<McpCatalogStatus> {
    let bin_dir = mcp_bin_dir(config);
    std::fs::create_dir_all(&bin_dir)
        .with_context(|| format!("Failed to create MCP binary dir '{}'", bin_dir.display()))?;
    let dest_path = bin_dir.join(binary_filename(&entry.binary));

    let (bytes, sha256, dev_binary) = if let Some(dev_path) =
        resolve_dev_binary(config, &entry.binary)
    {
        let bytes = std::fs::read(&dev_path)
            .with_context(|| format!("Failed to read dev MCP binary '{}'", dev_path.display()))?;
        let sha256 = sha256_bytes(&bytes);
        info!(
            "Installing curated MCP '{}' from dev binary '{}' (dev mode: release SHA-256 pinning bypassed)",
            entry.id,
            dev_path.display()
        );
        (bytes, sha256, true)
    } else {
        if !config.internet_enabled
            || !pivon_tools::ToolExecutionPolicy::current().allows(ToolCapability::PublicNetwork)
        {
            bail!(
                "Cannot download curated MCP '{}' while internet access is disabled",
                entry.id
            );
        }

        let target_triple = current_target_triple();
        let target = match &entry.distribution {
            McpDistribution::FirstPartyBinary { targets } => {
                targets.get(target_triple).with_context(|| {
                    format!(
                        "Curated MCP '{}' has no binary distribution for target '{}'",
                        entry.id, target_triple
                    )
                })?
            }
        };

        if !is_valid_sha256_hex(&target.sha256) {
            bail!(
                "Curated MCP '{}' does not have a pinned SHA-256 for target '{}'",
                entry.id,
                target_triple
            );
        }

        let client = reqwest::Client::builder()
            .build()
            .context("Failed to build HTTP client for MCP download")?;
        let response = pivon_tools::send_public_request(client.get(&target.url), &entry.id).await?;
        let response = response.error_for_status().with_context(|| {
            format!(
                "Failed to download curated MCP '{}' from {}",
                entry.id, target.url
            )
        })?;
        let bytes = pivon_tools::read_public_response_body(response, &entry.id).await?;
        let actual_sha256 = sha256_bytes(&bytes);
        if !actual_sha256.eq_ignore_ascii_case(&target.sha256) {
            bail!(
                "SHA-256 mismatch for curated MCP '{}': expected {}, got {}",
                entry.id,
                target.sha256,
                actual_sha256
            );
        }
        info!(
            "Downloaded and verified curated MCP '{}' ({})",
            entry.id, target_triple
        );
        (bytes, actual_sha256, false)
    };

    write_executable_atomically(&dest_path, &bytes)?;

    let mut state = load_installed_state(config)?;
    state.entries.insert(
        entry.id.clone(),
        InstalledMcpEntry {
            id: entry.id.clone(),
            enabled: true,
            binary_path: dest_path.clone(),
            sha256: sha256.clone(),
            dev_binary,
        },
    );
    save_installed_state(config, &state)?;

    Ok(McpCatalogStatus {
        dev_available: resolve_dev_binary(config, &entry.binary).is_some(),
        entry,
        installed: true,
        enabled: true,
        dev_binary,
        binary_path: Some(dest_path),
        installed_sha256: Some(sha256),
    })
}

/// Enable or disable an already-installed curated MCP catalog entry.
pub fn set_catalog_entry_enabled(
    config: &PivonConfig,
    id: &str,
    enabled: bool,
) -> Result<McpCatalogStatus> {
    let entry = find_catalog_entry(id)?;
    let mut state = load_installed_state(config)?;
    let Some(record) = state.entries.get_mut(id) else {
        bail!("Curated MCP '{}' is not installed", id);
    };
    if !record.binary_path.is_file() {
        bail!(
            "Curated MCP '{}' binary is missing at '{}'",
            id,
            record.binary_path.display()
        );
    }
    record.enabled = enabled;
    let snapshot = record.clone();
    save_installed_state(config, &state)?;

    Ok(McpCatalogStatus {
        dev_available: resolve_dev_binary(config, &entry.binary).is_some(),
        entry,
        installed: true,
        enabled: snapshot.enabled,
        dev_binary: snapshot.dev_binary,
        binary_path: Some(snapshot.binary_path),
        installed_sha256: Some(snapshot.sha256),
    })
}

/// Uninstall a curated MCP catalog entry, removing its binary and state entry.
pub fn uninstall_catalog_entry(config: &PivonConfig, id: &str) -> Result<()> {
    let _entry = find_catalog_entry(id)?;
    let mut state = load_installed_state(config)?;
    if let Some(removed) = state.entries.remove(id) {
        if removed.binary_path.is_file() {
            if let Err(err) = std::fs::remove_file(&removed.binary_path) {
                warn!(
                    "Failed to remove MCP binary '{}': {}",
                    removed.binary_path.display(),
                    err
                );
            }
        }
        save_installed_state(config, &state)?;
    }
    Ok(())
}

pub(crate) fn load_installed_state(config: &PivonConfig) -> Result<InstalledMcpState> {
    let path = installed_state_path(config);
    if !path.is_file() {
        return Ok(InstalledMcpState::default());
    }
    let content = std::fs::read_to_string(&path)
        .with_context(|| format!("Failed to read '{}'", path.display()))?;
    let state: InstalledMcpState = serde_json::from_str(&content)
        .with_context(|| format!("Failed to parse '{}'", path.display()))?;
    Ok(state)
}

pub(crate) fn verify_installed_binary_for_startup(
    entry: &McpCatalogEntry,
    installed: &InstalledMcpEntry,
) -> Result<()> {
    if !installed.binary_path.is_file() {
        bail!(
            "Curated MCP '{}' binary not found at '{}'",
            entry.id,
            installed.binary_path.display()
        );
    }

    if installed.dev_binary && dev_mode_active() {
        warn!(
            "Starting curated MCP '{}' from dev binary '{}' without release SHA-256 verification (dev mode)",
            entry.id,
            installed.binary_path.display()
        );
        return Ok(());
    }

    let target_triple = current_target_triple();
    let expected_sha256 = match &entry.distribution {
        McpDistribution::FirstPartyBinary { targets } => targets
            .get(target_triple)
            .map(|t| t.sha256.as_str())
            .unwrap_or(""),
    };

    if !is_valid_sha256_hex(expected_sha256) {
        bail!(
            "Refusing to grant {:?} trust to '{}': no pinned SHA-256 for target '{}'",
            entry.trust_tier,
            entry.id,
            target_triple
        );
    }

    let actual_sha256 = sha256_file(&installed.binary_path)?;
    if !actual_sha256.eq_ignore_ascii_case(expected_sha256) {
        bail!(
            "Refusing to grant {:?} trust to '{}': SHA-256 mismatch (expected {}, got {})",
            entry.trust_tier,
            entry.id,
            expected_sha256,
            actual_sha256
        );
    }

    Ok(())
}

fn find_catalog_entry(id: &str) -> Result<McpCatalogEntry> {
    embedded_catalog()?
        .into_iter()
        .find(|entry| entry.id == id)
        .with_context(|| format!("Unknown MCP catalog entry '{}'", id))
}

fn mcp_root_dir(config: &PivonConfig) -> PathBuf {
    config.resolve_data_dir().join("mcp")
}

fn mcp_bin_dir(config: &PivonConfig) -> PathBuf {
    mcp_root_dir(config).join("bin")
}

fn installed_state_path(config: &PivonConfig) -> PathBuf {
    mcp_root_dir(config).join("installed.json")
}

fn save_installed_state(config: &PivonConfig, state: &InstalledMcpState) -> Result<()> {
    let path = installed_state_path(config);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create MCP state dir '{}'", parent.display()))?;
    }
    let json = serde_json::to_string_pretty(state)?;
    let tmp_path = path.with_extension("json.tmp");
    std::fs::write(&tmp_path, json)
        .with_context(|| format!("Failed to write '{}'", tmp_path.display()))?;
    std::fs::rename(&tmp_path, &path).with_context(|| {
        format!(
            "Failed to rename '{}' to '{}'",
            tmp_path.display(),
            path.display()
        )
    })?;
    Ok(())
}

fn write_executable_atomically(dest_path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp_path = dest_path.with_extension("tmp");
    std::fs::write(&tmp_path, bytes)
        .with_context(|| format!("Failed to write '{}'", tmp_path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o755))
            .with_context(|| format!("Failed to chmod '{}'", tmp_path.display()))?;
    }
    std::fs::rename(&tmp_path, dest_path).with_context(|| {
        format!(
            "Failed to move '{}' into '{}'",
            tmp_path.display(),
            dest_path.display()
        )
    })?;
    Ok(())
}

fn dev_mode_active() -> bool {
    cfg!(debug_assertions) || std::env::var_os("PIVON_MCP_DEV_DIR").is_some_and(|v| !v.is_empty())
}

fn resolve_dev_binary(config: &PivonConfig, binary: &str) -> Option<PathBuf> {
    if !dev_mode_active() {
        return None;
    }
    let exe = binary_filename(binary);
    if let Some(dev_dir) = std::env::var_os("PIVON_MCP_DEV_DIR").filter(|v| !v.is_empty()) {
        let candidate = PathBuf::from(dev_dir).join(&exe);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    let relative_candidates = [
        format!("../pivon-mcps/target/debug/{exe}"),
        format!("../pivon-mcps/target/release/{exe}"),
        format!("../../pivon-mcps/target/debug/{exe}"),
        format!("../../pivon-mcps/target/release/{exe}"),
    ];
    for rel in relative_candidates {
        let resolved = config.resolve_path(Path::new(&rel));
        if resolved.is_file() {
            return Some(resolved);
        }
        let direct = PathBuf::from(&rel);
        if direct.is_file() {
            return Some(direct);
        }
    }
    None
}

fn binary_filename(binary: &str) -> String {
    let suffix = std::env::consts::EXE_SUFFIX;
    if suffix.is_empty() || binary.ends_with(suffix) {
        binary.to_string()
    } else {
        format!("{binary}{suffix}")
    }
}

fn sha256_bytes(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn sha256_file(path: &Path) -> Result<String> {
    let bytes =
        std::fs::read(path).with_context(|| format!("Failed to read '{}'", path.display()))?;
    Ok(sha256_bytes(&bytes))
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn current_target_triple() -> &'static str {
    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    {
        "aarch64-apple-darwin"
    }
    #[cfg(all(target_arch = "x86_64", target_os = "macos"))]
    {
        "x86_64-apple-darwin"
    }
    #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
    {
        "x86_64-unknown-linux-gnu"
    }
    #[cfg(all(target_arch = "aarch64", target_os = "linux"))]
    {
        "aarch64-unknown-linux-gnu"
    }
    #[cfg(all(target_arch = "x86_64", target_os = "windows"))]
    {
        "x86_64-pc-windows-msvc"
    }
    #[cfg(all(target_arch = "aarch64", target_os = "windows"))]
    {
        "aarch64-pc-windows-msvc"
    }
    #[cfg(not(any(
        all(target_arch = "aarch64", target_os = "macos"),
        all(target_arch = "x86_64", target_os = "macos"),
        all(target_arch = "x86_64", target_os = "linux"),
        all(target_arch = "aarch64", target_os = "linux"),
        all(target_arch = "x86_64", target_os = "windows"),
        all(target_arch = "aarch64", target_os = "windows"),
    )))]
    {
        "unknown"
    }
}

#[cfg(test)]
#[path = "mcp_catalog_tests.rs"]
mod tests;
