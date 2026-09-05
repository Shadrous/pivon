//! Application-owned MCP tool discovery shared by the CLI and GUI API.
//!
//! Keeping the config-path resolution and connection policy here prevents the
//! two frontends from silently exposing different tool sets.

use crate::config::PiertanovaConfig;
use piertanova_mcp_client::{McpRegistry, McpServersConfig};
use piertanova_tools::Tool;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::info;

/// Resolve the MCP configuration used by both interactive frontends.
pub fn configured_mcp_path(config: &PiertanovaConfig) -> PathBuf {
    let rust_path = config.resolve_path(Path::new("rust/config/mcp_servers.json"));
    if rust_path.exists() {
        rust_path
    } else {
        config.resolve_path(Path::new("config/mcp_servers.json"))
    }
}

/// Connect to configured MCP servers and return their unified tool wrappers.
///
/// Connection failures remain isolated to the affected server. Native tools
/// and the rest of the application must remain usable when an optional MCP
/// command is unavailable.
pub async fn configured_mcp_tools(config: &PiertanovaConfig) -> anyhow::Result<Vec<Arc<dyn Tool>>> {
    let path = configured_mcp_path(config);
    if !config.internet_enabled && path.exists() {
        let configured = McpServersConfig::load(&path)?;
        if !configured.mcp_servers.is_empty() {
            anyhow::bail!(
                "MCP startup blocked while internet access is disabled; configured stdio programs are unrestricted external execution"
            );
        }
    }

    let registry = McpRegistry::init_from_config_file(&path).await?;
    let tools = registry.collect_all_tools().await;
    if !tools.is_empty() {
        info!(
            "Registered {} MCP tools from {}",
            tools.len(),
            path.display()
        );
    }
    Ok(tools)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn offline_policy_blocks_configured_stdio_startup() {
        let config = PiertanovaConfig {
            internet_enabled: false,
            ..PiertanovaConfig::default()
        };

        let error = match configured_mcp_tools(&config).await {
            Ok(_) => panic!("configured MCP programs must not start offline"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("MCP startup blocked"));
    }
}
