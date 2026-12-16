//! Curated MCP server catalog management and tool-cache invalidation.

use crate::state::ApiState;
use anyhow::Result;
use pivon_core::mcp_catalog::{
    install_catalog_entry, list_catalog_entries, set_catalog_entry_enabled,
    uninstall_catalog_entry, McpCatalogStatus, McpDistribution,
};
pub use pivon_mcp_client::McpTrustTier;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Serializable view of a curated MCP catalog entry and its local state.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpCatalogItem {
    pub id: String,
    pub name: String,
    pub description: String,
    pub trust_tier: McpTrustTier,
    pub offline_safe: bool,
    pub installed: bool,
    pub enabled: bool,
    pub dev_available: bool,
    pub dev_binary: bool,
    pub binary_path: Option<PathBuf>,
    /// False for unreleased entries with no pinned SHA-256 for this
    /// platform and no dev binary, so the UI disables Install instead of
    /// failing on click.
    pub installable: bool,
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn current_target_triple() -> &'static str {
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

fn catalog_installable(status: &McpCatalogStatus) -> bool {
    let has_pinned_sha256 = match &status.entry.distribution {
        McpDistribution::FirstPartyBinary { targets } => targets
            .get(current_target_triple())
            .is_some_and(|target| is_valid_sha256_hex(&target.sha256)),
    };
    has_pinned_sha256 || status.dev_available || status.dev_binary
}

impl From<McpCatalogStatus> for McpCatalogItem {
    fn from(status: McpCatalogStatus) -> Self {
        let installable = catalog_installable(&status);
        Self {
            installable,
            id: status.entry.id,
            name: status.entry.name,
            description: status.entry.description,
            trust_tier: status.entry.trust_tier,
            offline_safe: status.entry.offline_safe,
            installed: status.installed,
            enabled: status.enabled,
            dev_available: status.dev_available,
            dev_binary: status.dev_binary,
            binary_path: status.binary_path,
        }
    }
}

/// List all curated MCP catalog entries with their current install and enable status.
pub fn list_catalog(state: &ApiState) -> Result<Vec<McpCatalogItem>> {
    let config = state.config_snapshot();
    let entries = list_catalog_entries(&config)?;
    Ok(entries.into_iter().map(McpCatalogItem::from).collect())
}

/// Install a curated MCP catalog entry and invalidate any cached MCP tools.
pub async fn install_mcp(state: &ApiState, id: &str) -> Result<McpCatalogItem> {
    let config = state.config_snapshot();
    let status = install_catalog_entry(&config, id).await?;
    state.clear_cached_mcp_tools();
    Ok(McpCatalogItem::from(status))
}

/// Enable or disable an installed curated MCP entry and invalidate cached MCP tools.
pub fn set_mcp_enabled(state: &ApiState, id: &str, enabled: bool) -> Result<McpCatalogItem> {
    let config = state.config_snapshot();
    let status = set_catalog_entry_enabled(&config, id, enabled)?;
    state.clear_cached_mcp_tools();
    Ok(McpCatalogItem::from(status))
}

/// Uninstall a curated MCP entry and invalidate any cached MCP tools.
pub fn uninstall_mcp(state: &ApiState, id: &str) -> Result<()> {
    let config = state.config_snapshot();
    uninstall_catalog_entry(&config, id)?;
    state.clear_cached_mcp_tools();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{CachedMcpTools, McpCacheKey};
    use async_trait::async_trait;
    use pivon_core::config::PivonConfig;
    use pivon_tools::{Tool, ToolCapability};
    use serde_json::Value;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, OnceLock};
    use tokio::sync::Mutex as AsyncMutex;
    use uuid::Uuid;

    static ENV_TEST_LOCK: OnceLock<AsyncMutex<()>> = OnceLock::new();

    struct CachedToolProbe {
        shutdowns: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Tool for CachedToolProbe {
        fn name(&self) -> &str {
            "mcp_probe"
        }

        fn description(&self) -> &str {
            "probe"
        }

        fn parameters_schema(&self) -> Value {
            serde_json::json!({ "type": "object", "properties": {} })
        }

        fn capability(&self, _args: &Value) -> ToolCapability {
            ToolCapability::LocalOnly
        }

        fn shutdown(&self) {
            self.shutdowns.fetch_add(1, Ordering::SeqCst);
        }

        async fn execute(&self, _args: Value) -> Result<String> {
            Ok("ok".to_string())
        }
    }

    fn seed_cached_tool(state: &ApiState, config: &PivonConfig) -> Arc<AtomicUsize> {
        let shutdowns = Arc::new(AtomicUsize::new(0));
        let probe = Arc::new(CachedToolProbe {
            shutdowns: shutdowns.clone(),
        });
        state
            .mcp_tools
            .lock()
            .expect("mcp_tools lock")
            .replace(CachedMcpTools {
                key: McpCacheKey::for_workspace(
                    config,
                    config.resolve_project_folder(),
                    Vec::new(),
                ),
                tools: vec![probe],
            });
        shutdowns
    }

    fn dev_binary_filename(stem: &str) -> String {
        if cfg!(windows) {
            format!("{stem}.exe")
        } else {
            stem.to_string()
        }
    }

    #[test]
    fn mcp_catalog_item_round_trips_json() {
        let item = McpCatalogItem {
            id: "office-docs".to_string(),
            name: "Office Docs".to_string(),
            description: "Read local documents".to_string(),
            trust_tier: McpTrustTier::CuratedLocalReadOnly,
            offline_safe: true,
            installed: true,
            enabled: false,
            dev_available: true,
            dev_binary: true,
            binary_path: Some(PathBuf::from("/tmp/pivon-mcp-office")),
            installable: true,
        };

        let json = serde_json::to_string(&item).unwrap();
        let decoded: McpCatalogItem = serde_json::from_str(&json).unwrap();
        assert_eq!(item, decoded);
    }

    #[tokio::test]
    async fn install_toggle_uninstall_lifecycle_and_cache_invalidation() {
        let _lock = ENV_TEST_LOCK
            .get_or_init(|| AsyncMutex::new(()))
            .lock()
            .await;
        let prev_dev_dir = std::env::var_os("PIVON_MCP_DEV_DIR");

        let root = std::env::temp_dir().join(format!("pivon-api-mcp-{}", Uuid::new_v4().simple()));
        let dev_dir = root.join("dev-bin");
        std::fs::create_dir_all(&dev_dir).unwrap();
        std::fs::write(
            dev_dir.join(dev_binary_filename("pivon-mcp-office")),
            b"#!/bin/sh\necho dev\n",
        )
        .unwrap();
        std::env::set_var("PIVON_MCP_DEV_DIR", &dev_dir);

        let config = PivonConfig {
            data_dir: root.join("data"),
            project_folder: Some(root.join("workspace")),
            internet_enabled: false,
            ..PivonConfig::default()
        };
        let state = ApiState::new();
        state
            .config
            .set(std::sync::Mutex::new(config.clone()))
            .unwrap();

        let initial = list_catalog(&state).unwrap();
        let office = initial
            .iter()
            .find(|item| item.id == "office-docs")
            .unwrap();
        assert!(!office.installed);
        assert!(!office.enabled);
        assert!(office.offline_safe);
        assert!(office.installable);
        assert_eq!(office.trust_tier, McpTrustTier::CuratedLocalReadOnly);

        let shutdowns = seed_cached_tool(&state, &config);
        let installed = install_mcp(&state, "office-docs").await.unwrap();
        assert!(installed.installed);
        assert!(installed.enabled);
        assert!(installed.dev_binary);
        assert!(installed.binary_path.is_some());
        assert_eq!(shutdowns.load(Ordering::SeqCst), 1);
        assert!(state.mcp_tools.lock().unwrap().is_none());

        let shutdowns = seed_cached_tool(&state, &config);
        let disabled = set_mcp_enabled(&state, "office-docs", false).unwrap();
        assert!(disabled.installed);
        assert!(!disabled.enabled);
        assert_eq!(shutdowns.load(Ordering::SeqCst), 1);
        assert!(state.mcp_tools.lock().unwrap().is_none());

        let shutdowns = seed_cached_tool(&state, &config);
        let enabled = set_mcp_enabled(&state, "office-docs", true).unwrap();
        assert!(enabled.installed);
        assert!(enabled.enabled);
        assert_eq!(shutdowns.load(Ordering::SeqCst), 1);
        assert!(state.mcp_tools.lock().unwrap().is_none());

        let shutdowns = seed_cached_tool(&state, &config);
        uninstall_mcp(&state, "office-docs").unwrap();
        assert_eq!(shutdowns.load(Ordering::SeqCst), 1);
        assert!(state.mcp_tools.lock().unwrap().is_none());

        let after = list_catalog(&state).unwrap();
        let office_after = after.iter().find(|item| item.id == "office-docs").unwrap();
        assert!(!office_after.installed);
        assert!(!office_after.enabled);

        match prev_dev_dir {
            Some(val) => std::env::set_var("PIVON_MCP_DEV_DIR", val),
            None => std::env::remove_var("PIVON_MCP_DEV_DIR"),
        }
        let _ = std::fs::remove_dir_all(root);
    }
}
