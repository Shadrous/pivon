pub mod protocol;
pub mod registry;
pub mod transport;

use anyhow::{Context, Result};
use async_trait::async_trait;
use piertanova_tools::{Tool, ToolCapability};
use protocol::{McpToolCallResult, McpToolInfo};
use serde_json::json;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tracing::info;
use transport::{McpTransport, StdioProcessTransport};

pub use registry::{McpRegistry, McpServersConfig};

/// High-level client for an MCP server session.
pub struct McpClient {
    transport: Arc<dyn McpTransport>,
    server_name: String,
    shutdown_started: AtomicBool,
}

impl McpClient {
    /// Connect using an existing transport and perform protocol handshake.
    pub async fn new(transport: Arc<dyn McpTransport>, server_name: &str) -> Result<Self> {
        info!("Initializing MCP handshake with '{}'...", server_name);

        let init_params = json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {
                "tools": {}
            },
            "clientInfo": {
                "name": "piertanova",
                "version": "0.1.0"
            }
        });

        let init_res = transport
            .request("initialize", Some(init_params))
            .await
            .with_context(|| format!("Failed to initialize MCP session with '{}'", server_name))?;

        debug_assert!(!init_res.is_null());

        // Send notifications/initialized notification
        transport
            .notify("notifications/initialized", None)
            .await
            .with_context(|| {
                format!(
                    "Failed to send initialized notification to '{}'",
                    server_name
                )
            })?;

        info!(
            "MCP session with '{}' initialized successfully.",
            server_name
        );

        Ok(Self {
            transport,
            server_name: server_name.to_string(),
            shutdown_started: AtomicBool::new(false),
        })
    }

    /// Spawn a child process and connect via stdio transport.
    pub async fn connect_stdio(
        server_name: &str,
        command: &str,
        args: &[String],
        cwd: Option<&Path>,
    ) -> Result<Self> {
        let transport = StdioProcessTransport::spawn(command, args, cwd).await?;
        Self::new(Arc::new(transport), server_name).await
    }

    /// List all tools exposed by the MCP server.
    pub async fn list_tools(&self) -> Result<Vec<McpToolInfo>> {
        let res = self
            .transport
            .request("tools/list", None)
            .await
            .with_context(|| {
                format!(
                    "Failed to list tools from MCP server '{}'",
                    self.server_name
                )
            })?;

        let tools_val = res.get("tools").cloned().unwrap_or(json!([]));
        let tools: Vec<McpToolInfo> = serde_json::from_value(tools_val)
            .with_context(|| format!("Failed to parse tools list from '{}'", self.server_name))?;

        Ok(tools)
    }

    /// Call a specific tool on the MCP server.
    pub async fn call_tool(&self, tool_name: &str, arguments: serde_json::Value) -> Result<String> {
        let params = json!({
            "name": tool_name,
            "arguments": arguments
        });

        let res = self
            .transport
            .request("tools/call", Some(params))
            .await
            .with_context(|| {
                format!(
                    "Failed to call tool '{}' on MCP server '{}'",
                    tool_name, self.server_name
                )
            })?;

        let call_res: McpToolCallResult = serde_json::from_value(res).map_err(|e| {
            anyhow::anyhow!(
                "Invalid response format from tool '{}' on '{}': {}",
                tool_name,
                self.server_name,
                e
            )
        })?;

        if call_res.is_error {
            anyhow::bail!(
                "MCP Tool '{}' returned error: {}",
                tool_name,
                call_res.to_output_string()
            );
        }

        Ok(call_res.to_output_string())
    }

    /// Stop the app-owned transport retained by this client.
    pub fn shutdown(&self) {
        if !self.shutdown_started.swap(true, Ordering::AcqRel) {
            self.transport.shutdown();
        }
    }

    /// Wrap all tools from this client as `Arc<dyn piertanova_tools::Tool>`.
    pub async fn wrap_all_tools(self: &Arc<Self>) -> Result<Vec<Arc<dyn Tool>>> {
        let tools_info = self.list_tools().await?;
        let mut wrapped: Vec<Arc<dyn Tool>> = Vec::new();

        for info in tools_info {
            let tool = McpToolWrapper {
                client: self.clone(),
                original_name: info.name.clone(),
                tool_name: format!("{}_{}", self.server_name, info.name),
                description: info
                    .description
                    .unwrap_or_else(|| format!("MCP tool from server '{}'", self.server_name)),
                input_schema: info.input_schema,
            };
            wrapped.push(Arc::new(tool));
        }

        Ok(wrapped)
    }
}

/// Dynamic wrapper bridging an MCP tool into the unified `piertanova_tools::Tool` trait.
pub struct McpToolWrapper {
    client: Arc<McpClient>,
    original_name: String,
    tool_name: String,
    description: String,
    input_schema: serde_json::Value,
}

#[async_trait]
impl Tool for McpToolWrapper {
    fn name(&self) -> &str {
        &self.tool_name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters_schema(&self) -> serde_json::Value {
        self.input_schema.clone()
    }

    fn is_mutating(&self) -> bool {
        true
    }

    fn capability(&self, _args: &serde_json::Value) -> ToolCapability {
        // MCP server identity and behavior are not known to the local policy
        // layer. Treat every discovered tool as unrestricted external code.
        ToolCapability::UnrestrictedExternal
    }

    fn shutdown(&self) {
        self.client.shutdown();
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<String> {
        let policy = piertanova_tools::ToolExecutionPolicy::current();
        if !policy.allows(ToolCapability::UnrestrictedExternal) {
            return Err(policy.blocked_error(&self.tool_name, ToolCapability::UnrestrictedExternal));
        }
        self.client.call_tool(&self.original_name, args).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use transport::MockMcpTransport;

    #[tokio::test]
    async fn test_mcp_client_handshake_and_tool_wrapper() {
        let mock = Arc::new(MockMcpTransport::new());

        // Setup mock initialize response
        mock.set_response(
            "initialize",
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "mock-server", "version": "1.0" }
            }),
        )
        .await;

        // Setup mock tools/list response
        mock.set_response(
            "tools/list",
            json!({
                "tools": [{
                    "name": "git_status",
                    "description": "Show git working tree status",
                    "inputSchema": {
                        "type": "object",
                        "properties": {}
                    }
                }]
            }),
        )
        .await;

        // Setup mock tools/call response
        mock.set_response(
            "tools/call",
            json!({
                "content": [{
                    "type": "text",
                    "text": "On branch main\nnothing to commit, working tree clean"
                }],
                "isError": false
            }),
        )
        .await;

        let client = Arc::new(McpClient::new(mock.clone(), "git").await.unwrap());
        let wrapped_tools = client.wrap_all_tools().await.unwrap();

        assert_eq!(wrapped_tools.len(), 1);
        let tool = &wrapped_tools[0];
        assert_eq!(tool.name(), "git_git_status");
        assert_eq!(tool.description(), "Show git working tree status");
        assert!(tool.is_mutating());
        assert_eq!(
            tool.capability(&json!({})),
            ToolCapability::UnrestrictedExternal
        );

        let output = tool.execute(json!({})).await.unwrap();
        assert!(output.contains("On branch main"));
        assert!(output.contains("working tree clean"));

        tool.shutdown();
        assert_eq!(mock.shutdown_count(), 1);
    }

    #[tokio::test]
    async fn test_mcp_client_tool_error_handling() {
        let mock = Arc::new(MockMcpTransport::new());
        mock.set_response("initialize", json!({ "protocolVersion": "2024-11-05" }))
            .await;
        mock.set_response(
            "tools/call",
            json!({
                "content": [{ "type": "text", "text": "Repository not found" }],
                "isError": true
            }),
        )
        .await;

        let client = McpClient::new(mock, "git").await.unwrap();
        let res = client.call_tool("git_status", json!({})).await;

        assert!(res.is_err());
        assert!(res
            .unwrap_err()
            .to_string()
            .contains("Repository not found"));
    }
}
