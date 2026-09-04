//! Application-owned MCP tool discovery shared by the CLI and GUI API.
//!
//! Keeping the config-path resolution and connection policy here prevents the
//! two frontends from silently exposing different tool sets.

use crate::config::PiertanovaConfig;
use piertanova_mcp_client::McpRegistry;
use piertanova_tools::Tool;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::{info, warn};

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
pub async fn configured_mcp_tools(config: &PiertanovaConfig) -> Vec<Arc<dyn Tool>> {
    let path = configured_mcp_path(config);
    match McpRegistry::init_from_config_file(&path).await {
        Ok(registry) => {
            let tools = registry.collect_all_tools().await;
            if !tools.is_empty() {
                info!(
                    "Registered {} MCP tools from {}",
                    tools.len(),
                    path.display()
                );
            }
            tools
        }
        Err(error) => {
            warn!(
                "MCP configuration could not be loaded from {}: {}",
                path.display(),
                error
            );
            Vec::new()
        }
    }
}
