pub mod protocol;
pub mod registry;
pub mod transport;
pub mod trust;

use anyhow::{Context, Result};
use async_trait::async_trait;
use pivon_tools::{Tool, ToolCapability};
use protocol::{McpToolCallResult, McpToolInfo};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use tracing::info;
use transport::{McpTransport, StdioProcessTransport};

pub use registry::{McpRegistry, McpServersConfig};
pub use transport::McpSandboxOptions;
pub use trust::McpTrustTier;

struct ActiveTransport {
    transport: Weak<dyn McpTransport>,
    shutdown_started: Weak<AtomicBool>,
}

static ACTIVE_TRANSPORTS: OnceLock<Mutex<Vec<ActiveTransport>>> = OnceLock::new();
static POLICY_HOOK_REGISTERED: OnceLock<()> = OnceLock::new();

fn shutdown_active_transports() {
    let active = ACTIVE_TRANSPORTS
        .get()
        .and_then(|transports| {
            transports
                .lock()
                .ok()
                .map(|mut transports| transports.drain(..).collect::<Vec<_>>())
        })
        .unwrap_or_default();
    for active in active {
        if let (Some(transport), Some(shutdown_started)) = (
            active.transport.upgrade(),
            active.shutdown_started.upgrade(),
        ) {
            if !shutdown_started.swap(true, Ordering::AcqRel) {
                transport.shutdown();
            }
        }
    }
}

fn register_active_transport(
    transport: &Arc<dyn McpTransport>,
    shutdown_started: &Arc<AtomicBool>,
) {
    if POLICY_HOOK_REGISTERED.set(()).is_ok() {
        pivon_tools::register_policy_revocation_hook(Arc::new(shutdown_active_transports));
    }
    if let Ok(mut transports) = ACTIVE_TRANSPORTS
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
    {
        transports.retain(|entry| entry.transport.strong_count() > 0);
        transports.push(ActiveTransport {
            transport: Arc::downgrade(transport),
            shutdown_started: Arc::downgrade(shutdown_started),
        });
    }
}

/// High-level client for an MCP server session.
pub struct McpClient {
    transport: Arc<dyn McpTransport>,
    server_name: String,
    trust_tier: McpTrustTier,
    shutdown_started: Arc<AtomicBool>,
}

impl McpClient {
    /// Connect using an existing transport and perform protocol handshake
    /// with the default [`McpTrustTier::UntrustedExternal`] tier.
    pub async fn new(transport: Arc<dyn McpTransport>, server_name: &str) -> Result<Self> {
        Self::new_with_trust_tier(transport, server_name, McpTrustTier::UntrustedExternal).await
    }

    /// Connect using an existing transport with an explicit [`McpTrustTier`].
    pub async fn new_with_trust_tier(
        transport: Arc<dyn McpTransport>,
        server_name: &str,
        trust_tier: McpTrustTier,
    ) -> Result<Self> {
        info!(
            "Initializing MCP handshake with '{}' (trust: {:?})...",
            server_name, trust_tier
        );
        let shutdown_started = Arc::new(AtomicBool::new(false));
        if trust_tier.kill_on_policy_revocation() {
            register_active_transport(&transport, &shutdown_started);
        }

        let init_params = json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {
                "tools": {}
            },
            "clientInfo": {
                "name": "pivon",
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
            trust_tier,
            shutdown_started,
        })
    }

    /// Spawn a child process with explicit [`McpTrustTier`] and optional OS
    /// sandbox configuration.
    pub async fn connect_stdio_with_options(
        server_name: &str,
        command: &str,
        args: &[String],
        cwd: Option<&Path>,
        trust_tier: McpTrustTier,
        sandbox: Option<&McpSandboxOptions>,
    ) -> Result<Self> {
        let transport =
            StdioProcessTransport::spawn_with_sandbox(command, args, cwd, sandbox).await?;
        Self::new_with_trust_tier(Arc::new(transport), server_name, trust_tier).await
    }

    /// Return the trust tier assigned to this client.
    pub fn trust_tier(&self) -> McpTrustTier {
        self.trust_tier
    }

    /// List all tools exposed by the MCP server, following `nextCursor` pagination
    /// up to a bounded page limit while guarding against duplicate cursors.
    pub async fn list_tools(&self) -> Result<Vec<McpToolInfo>> {
        const MAX_TOOL_LIST_PAGES: usize = 64;

        let mut all_tools = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen_cursors = HashSet::new();

        for _ in 0..MAX_TOOL_LIST_PAGES {
            let params = cursor.take().map(|c| json!({ "cursor": c }));
            let res = self
                .transport
                .request("tools/list", params)
                .await
                .with_context(|| {
                    format!(
                        "Failed to list tools from MCP server '{}'",
                        self.server_name
                    )
                })?;

            let tools_val = res.get("tools").cloned().unwrap_or(json!([]));
            let tools: Vec<McpToolInfo> = serde_json::from_value(tools_val).with_context(|| {
                format!("Failed to parse tools list from '{}'", self.server_name)
            })?;
            all_tools.extend(tools);

            match res.get("nextCursor").and_then(Value::as_str) {
                Some(next) if !next.is_empty() => {
                    if !seen_cursors.insert(next.to_string()) {
                        tracing::warn!(
                            "MCP server '{}' returned duplicate pagination cursor '{}'; stopping tools/list",
                            self.server_name,
                            next
                        );
                        break;
                    }
                    cursor = Some(next.to_string());
                }
                _ => break,
            }
        }

        Ok(all_tools)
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

    /// Wrap all tools from this client as `Arc<dyn pivon_tools::Tool>`.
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
                trust_tier: self.trust_tier,
            };
            wrapped.push(Arc::new(tool));
        }

        Ok(wrapped)
    }
}

/// Dynamic wrapper bridging an MCP tool into the unified `pivon_tools::Tool` trait.
pub struct McpToolWrapper {
    client: Arc<McpClient>,
    original_name: String,
    tool_name: String,
    description: String,
    input_schema: serde_json::Value,
    trust_tier: McpTrustTier,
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
        self.trust_tier.is_mutating()
    }

    fn capability(&self, _args: &serde_json::Value) -> ToolCapability {
        self.trust_tier.capability()
    }

    fn shutdown(&self) {
        self.client.shutdown();
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<String> {
        let capability = self.trust_tier.capability();
        let policy = pivon_tools::ToolExecutionPolicy::current();
        if !policy.allows(capability) {
            return Err(policy.blocked_error(&self.tool_name, capability));
        }
        self.client.call_tool(&self.original_name, args).await
    }
}

#[cfg(test)]
mod trust_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::OnceLock;
    use tokio::sync::{Mutex as AsyncMutex, Notify};
    use transport::MockMcpTransport;

    pub(crate) static POLICY_TEST_LOCK: OnceLock<AsyncMutex<()>> = OnceLock::new();

    struct StartupRaceTransport {
        started: Notify,
        stopped: Notify,
        shutdowns: AtomicUsize,
    }

    #[async_trait]
    impl transport::McpTransport for StartupRaceTransport {
        async fn request(
            &self,
            method: &str,
            _params: Option<serde_json::Value>,
        ) -> Result<serde_json::Value> {
            if method == "initialize" {
                self.started.notify_one();
                self.stopped.notified().await;
                anyhow::bail!("startup transport stopped")
            }
            Ok(json!({}))
        }

        async fn notify(&self, _method: &str, _params: Option<serde_json::Value>) -> Result<()> {
            Ok(())
        }

        fn shutdown(&self) {
            self.shutdowns.fetch_add(1, Ordering::SeqCst);
            self.stopped.notify_waiters();
        }
    }

    #[tokio::test]
    async fn test_mcp_client_handshake_and_tool_wrapper() {
        let _policy_lock = POLICY_TEST_LOCK
            .get_or_init(|| AsyncMutex::new(()))
            .lock()
            .await;
        let policy = pivon_tools::ToolExecutionPolicy::current();
        let previous_policy = policy.internet_enabled();
        policy.set_internet_enabled(true);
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
        policy.set_internet_enabled(previous_policy);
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

    #[tokio::test]
    async fn policy_revocation_stops_startup_and_allows_online_reconnection() {
        let _policy_lock = POLICY_TEST_LOCK
            .get_or_init(|| AsyncMutex::new(()))
            .lock()
            .await;
        let policy = pivon_tools::ToolExecutionPolicy::current();
        let previous_policy = policy.internet_enabled();
        policy.set_internet_enabled(true);

        let startup = Arc::new(StartupRaceTransport {
            started: Notify::new(),
            stopped: Notify::new(),
            shutdowns: AtomicUsize::new(0),
        });
        let startup_task = {
            let startup = startup.clone();
            tokio::spawn(async move { McpClient::new(startup, "startup-race").await })
        };
        startup.started.notified().await;

        policy.set_internet_enabled(false);
        assert_eq!(startup.shutdowns.load(Ordering::SeqCst), 1);
        assert!(startup_task.await.unwrap().is_err());

        policy.set_internet_enabled(true);
        let reconnect = Arc::new(MockMcpTransport::new());
        reconnect
            .set_response("initialize", json!({ "protocolVersion": "2024-11-05" }))
            .await;
        reconnect
            .set_response(
                "tools/list",
                json!({
                    "tools": [{
                        "name": "reconnected",
                        "inputSchema": { "type": "object" }
                    }]
                }),
            )
            .await;
        reconnect
            .set_response(
                "tools/call",
                json!({
                    "content": [{ "type": "text", "text": "online again" }],
                    "isError": false
                }),
            )
            .await;
        let client = Arc::new(McpClient::new(reconnect, "reconnected").await.unwrap());
        let tools = client.wrap_all_tools().await.unwrap();
        assert_eq!(tools[0].execute(json!({})).await.unwrap(), "online again");

        policy.set_internet_enabled(previous_policy);
    }

    #[test]
    fn active_transports_prunes_dead_entries() {
        let ephemeral: Arc<dyn McpTransport> = Arc::new(MockMcpTransport::new());
        let flag1 = Arc::new(AtomicBool::new(false));
        register_active_transport(&ephemeral, &flag1);
        drop(ephemeral);

        let live: Arc<dyn McpTransport> = Arc::new(MockMcpTransport::new());
        let flag2 = Arc::new(AtomicBool::new(false));
        register_active_transport(&live, &flag2);

        let transports = ACTIVE_TRANSPORTS.get().unwrap().lock().unwrap();
        assert!(
            transports
                .iter()
                .all(|entry| entry.transport.strong_count() > 0),
            "dead Weak entries should be pruned on registration"
        );
    }

    struct PaginatedMockTransport {
        pages: std::sync::Mutex<Vec<Option<Value>>>,
        seen_cursors: std::sync::Mutex<Vec<Option<String>>>,
    }

    impl PaginatedMockTransport {
        fn new(pages: Vec<Option<Value>>) -> Self {
            Self {
                pages: std::sync::Mutex::new(pages),
                seen_cursors: std::sync::Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl transport::McpTransport for PaginatedMockTransport {
        async fn request(&self, method: &str, params: Option<Value>) -> Result<Value> {
            match method {
                "initialize" => Ok(json!({ "protocolVersion": "2024-11-05" })),
                "tools/list" => {
                    let cursor = params
                        .as_ref()
                        .and_then(|p| p.get("cursor"))
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    self.seen_cursors.lock().unwrap().push(cursor.clone());

                    let mut pages = self.pages.lock().unwrap();
                    if pages.is_empty() {
                        // Fallback for infinite-cursor cap test: always return a unique nextCursor.
                        let idx = self.seen_cursors.lock().unwrap().len();
                        Ok(json!({
                            "tools": [{
                                "name": format!("tool_{}", idx),
                                "inputSchema": { "type": "object" }
                            }],
                            "nextCursor": format!("cursor_{}", idx)
                        }))
                    } else if let Some(resp) = pages.remove(0) {
                        Ok(resp)
                    } else {
                        Ok(json!({
                            "tools": [],
                            "nextCursor": cursor
                        }))
                    }
                }
                _ => anyhow::bail!("unexpected method '{}'", method),
            }
        }

        async fn notify(&self, _method: &str, _params: Option<Value>) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn test_list_tools_follows_pagination_cursors() {
        let transport = Arc::new(PaginatedMockTransport::new(vec![
            Some(json!({
                "tools": [{ "name": "t1", "inputSchema": { "type": "object" } }],
                "nextCursor": "c1"
            })),
            Some(json!({
                "tools": [{ "name": "t2", "inputSchema": { "type": "object" } }],
                "nextCursor": "c2"
            })),
            Some(json!({
                "tools": [{ "name": "t3", "inputSchema": { "type": "object" } }]
            })),
        ]));

        let client = McpClient::new(transport.clone(), "paged").await.unwrap();
        let tools = client.list_tools().await.unwrap();
        let names: Vec<_> = tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["t1", "t2", "t3"]);
        assert_eq!(
            *transport.seen_cursors.lock().unwrap(),
            vec![None, Some("c1".to_string()), Some("c2".to_string())]
        );
    }

    #[tokio::test]
    async fn test_list_tools_breaks_on_duplicate_cursor() {
        let transport = Arc::new(PaginatedMockTransport::new(vec![
            Some(json!({
                "tools": [{ "name": "t1", "inputSchema": { "type": "object" } }],
                "nextCursor": "repeat"
            })),
            Some(json!({
                "tools": [{ "name": "t2", "inputSchema": { "type": "object" } }],
                "nextCursor": "repeat"
            })),
            Some(json!({
                "tools": [{ "name": "t3", "inputSchema": { "type": "object" } }]
            })),
        ]));

        let client = McpClient::new(transport.clone(), "dup-cursor")
            .await
            .unwrap();
        let tools = client.list_tools().await.unwrap();
        let names: Vec<_> = tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["t1", "t2"]);
        assert_eq!(
            *transport.seen_cursors.lock().unwrap(),
            vec![None, Some("repeat".to_string())]
        );
    }

    #[tokio::test]
    async fn test_list_tools_caps_at_64_pages() {
        let transport = Arc::new(PaginatedMockTransport::new(Vec::new()));
        let client = McpClient::new(transport.clone(), "capped").await.unwrap();
        let tools = client.list_tools().await.unwrap();
        assert_eq!(tools.len(), 64);
        assert_eq!(transport.seen_cursors.lock().unwrap().len(), 64);
    }
}
