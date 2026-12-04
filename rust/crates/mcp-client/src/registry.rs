use crate::{McpClient, McpSandboxOptions, McpTrustTier};
use anyhow::{Context, Result};
use pivon_tools::Tool;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::{info, warn};

/// Configuration entry for a single MCP server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerConfigEntry {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub cwd: Option<PathBuf>,
}

/// Root JSON configuration matching mcp_servers.json.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct McpServersConfig {
    #[serde(rename = "mcpServers", default)]
    pub mcp_servers: HashMap<String, McpServerConfigEntry>,
}

impl McpServersConfig {
    /// Load configuration from a JSON file.
    pub fn load(path: &Path) -> Result<Self> {
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read MCP config at '{}'", path.display()))?;
        let config: McpServersConfig = serde_json::from_str(&content)
            .with_context(|| format!("Failed to parse MCP JSON config at '{}'", path.display()))?;
        Ok(config)
    }
}

/// Registry managing active MCP client connections and their tools.
#[derive(Default)]
pub struct McpRegistry {
    clients: HashMap<String, Arc<McpClient>>,
}

impl McpRegistry {
    pub fn new() -> Self {
        Self {
            clients: HashMap::new(),
        }
    }

    /// Add a connected MCP client.
    pub fn register_client(&mut self, name: &str, client: Arc<McpClient>) {
        self.clients.insert(name.to_string(), client);
    }

    /// List registered server names.
    pub fn list_servers(&self) -> Vec<String> {
        self.clients.keys().cloned().collect()
    }

    /// Collect all wrapped tools from all active MCP servers.
    pub async fn collect_all_tools(&self) -> Vec<Arc<dyn Tool>> {
        let mut all_tools = Vec::new();
        for (server_name, client) in &self.clients {
            match client.wrap_all_tools().await {
                Ok(tools) => {
                    info!(
                        "Loaded {} tools from MCP server '{}'",
                        tools.len(),
                        server_name
                    );
                    all_tools.extend(tools);
                }
                Err(e) => {
                    warn!(
                        "Failed to load tools from MCP server '{}': {}",
                        server_name, e
                    );
                }
            }
        }
        all_tools
    }

    /// Load and connect to all servers defined in a config file.
    /// Gracefully logs and skips servers that fail to connect (e.g. command not found).
    pub async fn init_from_config_file(path: &Path) -> Result<Self> {
        Self::init_from_config_file_in(path, None).await
    }

    /// Like [`Self::init_from_config_file`], starting servers that name no
    /// `cwd` in `default_cwd` instead of this process's working directory
    /// (`/` when the app is launched from Finder or the Dock).
    pub async fn init_from_config_file_in(path: &Path, default_cwd: Option<&Path>) -> Result<Self> {
        if !path.exists() {
            info!(
                "MCP configuration file '{}' does not exist. Starting with 0 MCP servers.",
                path.display()
            );
            return Ok(Self::new());
        }

        let config = McpServersConfig::load(path)?;
        let mut registry = Self::new();

        for (name, entry) in config.mcp_servers {
            let cwd = entry.cwd.as_deref().or(default_cwd);
            registry
                .connect_server_with_options(
                    &name,
                    &entry.command,
                    &entry.args,
                    cwd,
                    McpTrustTier::UntrustedExternal,
                    None,
                )
                .await;
        }

        Ok(registry)
    }

    /// Connect a single stdio MCP server with an explicit [`McpTrustTier`] and
    /// optional OS sandbox configuration, logging and skipping on failure/timeout.
    pub async fn connect_server_with_options(
        &mut self,
        name: &str,
        command: &str,
        args: &[String],
        cwd: Option<&Path>,
        trust_tier: McpTrustTier,
        sandbox: Option<&McpSandboxOptions>,
    ) -> bool {
        info!("Connecting to configured MCP server '{}'...", name);
        let connect_fut =
            McpClient::connect_stdio_with_options(name, command, args, cwd, trust_tier, sandbox);
        match tokio::time::timeout(std::time::Duration::from_secs(3), connect_fut).await {
            Ok(Ok(client)) => {
                self.register_client(name, Arc::new(client));
                true
            }
            Ok(Err(e)) => {
                warn!(
                    "Could not connect to MCP server '{}' (command: '{}'): {}. Skipping.",
                    name, command, e
                );
                false
            }
            Err(_) => {
                warn!(
                    "Connection to MCP server '{}' timed out after 3s. Skipping.",
                    name
                );
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn test_mcp_config_json_parsing() {
        let json_str = r#"{
            "mcpServers": {
                "git": {
                    "command": "uvx",
                    "args": ["mcp-server-git", "--repository", "."]
                },
                "filesystem": {
                    "command": "npx",
                    "args": ["-y", "@modelcontextprotocol/server-filesystem", "."]
                }
            }
        }"#;

        let config: McpServersConfig = serde_json::from_str(json_str).unwrap();
        assert_eq!(config.mcp_servers.len(), 2);
        assert_eq!(config.mcp_servers["git"].command, "uvx");
        assert_eq!(config.mcp_servers["filesystem"].args.len(), 3);
    }

    #[tokio::test]
    async fn test_init_from_nonexistent_config_file_returns_empty_registry() {
        let path = Path::new("non_existent_mcp_config_987654.json");
        let registry = McpRegistry::init_from_config_file(path).await.unwrap();
        assert_eq!(registry.list_servers().len(), 0);
    }

    #[tokio::test]
    async fn test_mcp_config_load_invalid_json_fails() {
        let temp_file = std::env::temp_dir().join("invalid_mcp_config.json");
        fs::write(&temp_file, "{ invalid json").unwrap();

        let res = McpServersConfig::load(&temp_file);
        assert!(res.is_err());

        let _ = fs::remove_file(temp_file);
    }
}
