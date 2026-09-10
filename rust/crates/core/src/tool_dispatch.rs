use piertanova_tools::{Tool, ToolExecutionPolicy};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tracing::{debug, info};

/// Multi-tool registry and dispatcher for native and MCP tools.
#[derive(Clone)]
pub struct ToolDispatcher {
    tools: HashMap<String, Arc<dyn Tool>>,
    policy: ToolExecutionPolicy,
}

impl Default for ToolDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolDispatcher {
    /// Create a new empty ToolDispatcher.
    pub fn new() -> Self {
        Self {
            tools: HashMap::new(),
            policy: ToolExecutionPolicy::current(),
        }
    }

    /// Create a dispatcher with the application's network/execution policy.
    pub fn with_policy(policy: ToolExecutionPolicy) -> Self {
        Self {
            tools: HashMap::new(),
            policy,
        }
    }

    /// Replace the policy used for schema filtering and dispatch checks.
    pub fn set_policy(&mut self, policy: ToolExecutionPolicy) {
        self.policy = policy;
    }

    /// Return the policy currently applied by this dispatcher.
    pub fn policy(&self) -> ToolExecutionPolicy {
        self.policy.clone()
    }

    /// Register a single tool with the dispatcher.
    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        info!("Registering tool '{}' into dispatcher", tool.name());
        self.tools.insert(tool.name().to_string(), tool);
    }

    /// Register multiple tools into the dispatcher.
    pub fn register_all(&mut self, tools: Vec<Arc<dyn Tool>>) {
        for tool in tools {
            self.register(tool);
        }
    }

    /// Retrieve a tool by name.
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    /// Check if a tool by name performs mutating or shell operations.
    pub fn is_mutating(&self, name: &str) -> bool {
        self.tools
            .get(name)
            .map(|t| t.is_mutating())
            .unwrap_or(false)
    }

    /// List all registered tool names.
    pub fn list_tools(&self) -> Vec<String> {
        self.tools.keys().cloned().collect()
    }

    /// Number of registered tools.
    pub fn len(&self) -> usize {
        self.tools.len()
    }

    /// Whether any tools are registered.
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// Produce OpenAI-compatible tool definitions JSON schema array.
    pub fn openai_tools_definitions(&self) -> Value {
        let mut tools: Vec<_> = self.tools.values().collect();
        // The request body and its telemetry must use the same stable schema
        // order even though the registry is backed by a HashMap.
        tools.sort_by(|left, right| left.name().cmp(right.name()));

        let mut defs = Vec::with_capacity(tools.len());

        for tool in tools {
            if !self.policy.allows(tool.capability(&Value::Null)) && !tool.supports_offline() {
                continue;
            }
            defs.push(json!({
                "type": "function",
                "function": {
                    "name": tool.name(),
                    "description": tool.description(),
                    "parameters": tool.parameters_schema(),
                }
            }));
        }

        json!(defs)
    }

    /// Dispatch a tool call by name with JSON arguments.
    pub async fn dispatch(&self, name: &str, args: Value) -> anyhow::Result<String> {
        let tool = self
            .tools
            .get(name)
            .ok_or_else(|| anyhow::anyhow!("Unknown tool '{}'", name))?;

        let capability = tool.capability(&args);
        if !self.policy.allows(capability) {
            return Err(self.policy.blocked_error(name, capability));
        }

        debug!("Dispatching tool '{}' with arguments: {}", name, args);
        tool.execute(args).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use piertanova_tools::{ToolCapability, WebSearchTool};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct DummyTool {
        name: String,
        mutating: bool,
    }

    #[async_trait]
    impl Tool for DummyTool {
        fn name(&self) -> &str {
            &self.name
        }
        fn description(&self) -> &str {
            "A dummy tool for testing"
        }
        fn parameters_schema(&self) -> Value {
            json!({
                "type": "object",
                "properties": {
                    "msg": { "type": "string" }
                }
            })
        }
        fn is_mutating(&self) -> bool {
            self.mutating
        }
        async fn execute(&self, args: Value) -> anyhow::Result<String> {
            let msg = args["msg"].as_str().unwrap_or("default");
            Ok(format!("dummy-output: {}", msg))
        }
    }

    #[tokio::test]
    async fn test_tool_dispatcher_registration_and_dispatch() {
        let mut dispatcher = ToolDispatcher::new();
        dispatcher.register(Arc::new(DummyTool {
            name: "test_dummy".to_string(),
            mutating: true,
        }));

        assert_eq!(dispatcher.len(), 1);
        assert!(!dispatcher.is_empty());
        assert!(dispatcher.is_mutating("test_dummy"));

        let output = dispatcher
            .dispatch("test_dummy", json!({ "msg": "hello dispatcher" }))
            .await
            .unwrap();
        assert_eq!(output, "dummy-output: hello dispatcher");

        // OpenAI tools schema verification
        let openai_defs = dispatcher.openai_tools_definitions();
        assert!(openai_defs.is_array());
        let defs_array = openai_defs.as_array().unwrap();
        assert_eq!(defs_array.len(), 1);
        assert_eq!(defs_array[0]["type"], "function");
        assert_eq!(defs_array[0]["function"]["name"], "test_dummy");
        assert_eq!(
            defs_array[0]["function"]["description"],
            "A dummy tool for testing"
        );
    }

    #[tokio::test]
    async fn test_tool_dispatcher_unknown_tool_fails() {
        let dispatcher = ToolDispatcher::new();
        let res = dispatcher.dispatch("non_existent_tool", json!({})).await;
        assert!(res.is_err());
        assert!(res.unwrap_err().to_string().contains("Unknown tool"));
    }

    #[test]
    fn tool_schema_order_is_stable_for_request_accounting() {
        let mut dispatcher = ToolDispatcher::new();
        dispatcher.register(Arc::new(DummyTool {
            name: "zeta_tool".to_string(),
            mutating: false,
        }));
        dispatcher.register(Arc::new(DummyTool {
            name: "alpha_tool".to_string(),
            mutating: false,
        }));

        let definitions = dispatcher
            .openai_tools_definitions()
            .as_array()
            .cloned()
            .expect("tool definitions should be an array");
        let names: Vec<_> = definitions
            .iter()
            .filter_map(|definition| definition["function"]["name"].as_str())
            .collect();
        assert_eq!(names, ["alpha_tool", "zeta_tool"]);
    }

    #[tokio::test]
    async fn offline_policy_filters_and_blocks_network_tools() {
        let mut dispatcher = ToolDispatcher::with_policy(ToolExecutionPolicy::new(false));
        dispatcher.register(Arc::new(WebSearchTool::default()));
        dispatcher.register(Arc::new(DummyTool {
            name: "local_dummy".to_string(),
            mutating: false,
        }));

        let definitions = dispatcher.openai_tools_definitions();
        assert!(definitions
            .as_array()
            .expect("tool definitions should be an array")
            .iter()
            .all(|definition| definition["function"]["name"] != "web_search"));
        assert!(definitions
            .as_array()
            .expect("tool definitions should be an array")
            .iter()
            .any(|definition| definition["function"]["name"] == "local_dummy"));

        let error = dispatcher
            .dispatch("web_search", json!({ "query": "should not request" }))
            .await
            .expect_err("offline dispatch must be rejected before HTTP");
        assert!(error.to_string().contains("public-network"));
        assert!(!ToolExecutionPolicy::new(false).allows(ToolCapability::PublicNetwork));
    }

    struct ExternalTool {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Tool for ExternalTool {
        fn name(&self) -> &str {
            "cached_mcp_tool"
        }

        fn description(&self) -> &str {
            "Injected MCP tool"
        }

        fn parameters_schema(&self) -> Value {
            json!({"type": "object"})
        }

        fn capability(&self, _args: &Value) -> ToolCapability {
            ToolCapability::UnrestrictedExternal
        }

        async fn execute(&self, _args: Value) -> anyhow::Result<String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok("unexpected external call".to_string())
        }
    }

    #[tokio::test]
    async fn offline_policy_hides_and_blocks_cached_external_tools() {
        let calls = Arc::new(AtomicUsize::new(0));
        let tool = Arc::new(ExternalTool {
            calls: calls.clone(),
        });
        let mut dispatcher = ToolDispatcher::with_policy(ToolExecutionPolicy::new(false));
        dispatcher.register(tool);

        assert!(dispatcher
            .openai_tools_definitions()
            .as_array()
            .expect("definitions array")
            .is_empty());
        let error = dispatcher
            .dispatch("cached_mcp_tool", json!({}))
            .await
            .expect_err("offline cached external tool must be blocked");
        assert!(error.to_string().contains("unrestricted-external"));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn online_policy_allows_cached_external_tools() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut dispatcher = ToolDispatcher::with_policy(ToolExecutionPolicy::new(true));
        dispatcher.register(Arc::new(ExternalTool {
            calls: calls.clone(),
        }));

        let output = dispatcher
            .dispatch("cached_mcp_tool", json!({}))
            .await
            .expect("online cached external tool should run");
        assert_eq!(output, "unexpected external call");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn dispatcher_observes_policy_revocation_after_creation() {
        let calls = Arc::new(AtomicUsize::new(0));
        let policy = ToolExecutionPolicy::new(true);
        let mut dispatcher = ToolDispatcher::with_policy(policy.clone());
        dispatcher.register(Arc::new(ExternalTool {
            calls: calls.clone(),
        }));

        policy.set_internet_enabled(false);

        let error = dispatcher
            .dispatch("cached_mcp_tool", json!({}))
            .await
            .expect_err("revoked policy must block an existing dispatcher");
        assert!(error.to_string().contains("unrestricted-external"));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}
