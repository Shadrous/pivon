use pivon_tools::{Tool, ToolExecutionPolicy, ToolExecutionResult};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

pub const TOOL_CLEANUP_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CleanupStatus {
    Observed,
    Incomplete,
    Uncertain,
}

#[derive(Debug)]
pub struct ToolCleanupError {
    pub tool_name: String,
    pub status: CleanupStatus,
    pub detail: String,
}

impl ToolCleanupError {
    pub fn new(
        tool_name: impl Into<String>,
        status: CleanupStatus,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            tool_name: tool_name.into(),
            status,
            detail: detail.into(),
        }
    }
}

impl fmt::Display for ToolCleanupError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "tool '{}' cleanup {:?}: {}",
            self.tool_name, self.status, self.detail
        )
    }
}

impl std::error::Error for ToolCleanupError {}

pub fn cleanup_status(error: &anyhow::Error) -> Option<CleanupStatus> {
    error
        .downcast_ref::<ToolCleanupError>()
        .map(|error| error.status)
}

pub fn cleanup_is_uncertain(error: &anyhow::Error) -> bool {
    matches!(
        cleanup_status(error),
        Some(CleanupStatus::Incomplete | CleanupStatus::Uncertain)
    )
}

static NEXT_SHELL_CANCELLATION: AtomicU64 = AtomicU64::new(1);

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

    /// Register external (MCP) tools without replacing tools already
    /// registered. Native tools carry Pivon's path confinement and approval
    /// rules; an MCP server offering a tool with the same name (the reference
    /// filesystem server's `read_file`, say) must never take its place.
    pub fn register_external(&mut self, tools: Vec<Arc<dyn Tool>>) {
        for tool in tools {
            if self.tools.contains_key(tool.name()) {
                warn!(
                    "Skipping external tool '{}': a built-in tool has that name",
                    tool.name()
                );
                continue;
            }
            self.register(tool);
        }
    }

    /// Retrieve a tool by name.
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    /// Validate invocation arguments and classify mutation risk. Unknown tools
    /// and malformed mixed-action calls are errors so callers can fail closed.
    pub fn mutation_for_args(&self, name: &str, args: &Value) -> anyhow::Result<bool> {
        let tool = self
            .tools
            .get(name)
            .ok_or_else(|| anyhow::anyhow!("Unknown tool '{}'", name))?;
        tool.mutation_for_args(args)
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
        self.openai_tools_definitions_where(|_| true)
    }

    /// Tool definitions for the tools whose names pass `include`, in the same
    /// stable order and under the same policy as the full list.
    pub fn openai_tools_definitions_where(&self, include: impl Fn(&str) -> bool) -> Value {
        let mut tools: Vec<_> = self
            .tools
            .values()
            .filter(|tool| include(tool.name()))
            .collect();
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
        self.dispatch_result(name, args)
            .await
            .map(|result| result.output)
    }

    /// Dispatch a tool and retain any structured outcome metadata it provides.
    pub async fn dispatch_result(
        &self,
        name: &str,
        args: Value,
    ) -> anyhow::Result<ToolExecutionResult> {
        let tool = self
            .tools
            .get(name)
            .ok_or_else(|| anyhow::anyhow!("Unknown tool '{}'", name))?;

        let capability = tool.capability(&args);
        if !self.policy.allows(capability) {
            return Err(self.policy.blocked_error(name, capability));
        }

        debug!("Dispatching tool '{}' with arguments: {}", name, args);
        tool.execute_result(args).await
    }

    /// Dispatch a tool while retaining ownership until cancellation cleanup is
    /// observed or explicitly classified as incomplete/uncertain.
    pub async fn dispatch_with_cancellation(
        &self,
        name: &str,
        args: Value,
        cancel_token: Option<&CancellationToken>,
    ) -> anyhow::Result<String> {
        self.dispatch_with_cancellation_result(name, args, cancel_token)
            .await
            .map(|result| result.output)
    }

    /// Dispatch a tool with cancellation ownership and preserve structured
    /// process outcomes through the same bounded cleanup path.
    pub async fn dispatch_with_cancellation_result(
        &self,
        name: &str,
        mut args: Value,
        cancel_token: Option<&CancellationToken>,
    ) -> anyhow::Result<ToolExecutionResult> {
        let shell_cancellation = if name == "shell_exec" && cancel_token.is_some() {
            let id = NEXT_SHELL_CANCELLATION.fetch_add(1, Ordering::Relaxed);
            let (sender, receiver) = watch::channel(false);
            pivon_tools::shell::register_cancellation(id, receiver);
            if let Value::Object(object) = &mut args {
                object.insert(
                    pivon_tools::shell::INTERNAL_CANCELLATION_ID.to_string(),
                    json!(id),
                );
            }
            Some((id, sender))
        } else {
            None
        };

        let dispatch_name = name.to_string();
        let mut task = tokio::spawn({
            let dispatcher = self.clone();
            async move { dispatcher.dispatch_result(&dispatch_name, args).await }
        });

        let finish =
            |result: Result<anyhow::Result<ToolExecutionResult>, tokio::task::JoinError>,
             cancelled: bool| {
                let result =
                    result.map_err(|error| anyhow::anyhow!("tool task join failed: {}", error))?;
                match result {
                    Ok(output) => Ok(output),
                    Err(error) => {
                        if let Some(shell_error) =
                            error.downcast_ref::<pivon_tools::shell::ShellCleanupError>()
                        {
                            let status = match shell_error.status {
                                pivon_tools::shell::ShellCleanupStatus::Observed => {
                                    CleanupStatus::Observed
                                }
                                pivon_tools::shell::ShellCleanupStatus::Incomplete => {
                                    CleanupStatus::Incomplete
                                }
                                pivon_tools::shell::ShellCleanupStatus::Uncertain => {
                                    CleanupStatus::Uncertain
                                }
                            };
                            return Err(anyhow::Error::new(ToolCleanupError::new(
                                name,
                                status,
                                shell_error.to_string(),
                            )));
                        }
                        if cancelled {
                            return Err(anyhow::Error::new(ToolCleanupError::new(
                                name,
                                CleanupStatus::Observed,
                                error.to_string(),
                            )));
                        }
                        Err(error)
                    }
                }
            };

        if let Some(token) = cancel_token {
            tokio::select! {
                result = &mut task => {
                    if let Some((id, _)) = shell_cancellation.as_ref() {
                        pivon_tools::shell::unregister_cancellation(*id);
                    }
                    finish(result, token.is_cancelled())
                }
                _ = token.cancelled() => {
                    if let Some((_, sender)) = shell_cancellation.as_ref() {
                        let _ = sender.send(true);
                    }
                    match tokio::time::timeout(TOOL_CLEANUP_TIMEOUT, &mut task).await {
                        Ok(result) => {
                            if let Some((id, _)) = shell_cancellation.as_ref() {
                                pivon_tools::shell::unregister_cancellation(*id);
                            }
                            finish(result, true)
                        }
                        Err(_) => {
                            if let Some((id, sender)) = shell_cancellation {
                                let _owner = tokio::spawn(async move {
                                    let _sender = sender;
                                    let _ = task.await;
                                    pivon_tools::shell::unregister_cancellation(id);
                                });
                            } else {
                                let _owner = tokio::spawn(async move {
                                    let _ = task.await;
                                });
                            }
                            Err(anyhow::Error::new(ToolCleanupError::new(
                                name,
                                CleanupStatus::Uncertain,
                                "cancellation cleanup exceeded its bounded observation window; the external effect outcome is unknown",
                            )))
                        }
                    }
                }
            }
        } else {
            let result = task.await;
            if let Some((id, _)) = shell_cancellation.as_ref() {
                pivon_tools::shell::unregister_cancellation(*id);
            }
            finish(result, false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use pivon_tools::{SearchTool, ToolCapability};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Notify;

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
        assert!(dispatcher
            .mutation_for_args("test_dummy", &json!({"msg": "hello dispatcher"}))
            .unwrap());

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

    struct BlockingTool {
        started: Arc<Notify>,
        dropped: Arc<AtomicUsize>,
        release: Arc<Notify>,
    }

    #[async_trait]
    impl Tool for BlockingTool {
        fn name(&self) -> &str {
            "blocking_tool"
        }

        fn description(&self) -> &str {
            "A cancellable fixture tool"
        }

        fn parameters_schema(&self) -> Value {
            json!({"type": "object"})
        }

        async fn execute(&self, _args: Value) -> anyhow::Result<String> {
            struct DropProbe(Arc<AtomicUsize>);
            impl Drop for DropProbe {
                fn drop(&mut self) {
                    self.0.fetch_add(1, Ordering::SeqCst);
                }
            }

            let _probe = DropProbe(self.dropped.clone());
            self.started.notify_one();
            self.release.notified().await;
            Ok("late effect completed".to_string())
        }
    }

    #[tokio::test]
    async fn cancellation_drops_in_flight_tool_future() {
        let started = Arc::new(Notify::new());
        let dropped = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(Notify::new());
        let mut dispatcher = ToolDispatcher::new();
        dispatcher.register(Arc::new(BlockingTool {
            started: started.clone(),
            dropped: dropped.clone(),
            release: release.clone(),
        }));
        let cancellation = CancellationToken::new();
        let task = tokio::spawn({
            let dispatcher = dispatcher.clone();
            let cancellation = cancellation.clone();
            async move {
                dispatcher
                    .dispatch_with_cancellation("blocking_tool", json!({}), Some(&cancellation))
                    .await
            }
        });

        started.notified().await;
        cancellation.cancel();
        let error = tokio::time::timeout(TOOL_CLEANUP_TIMEOUT + TOOL_CLEANUP_TIMEOUT, task)
            .await
            .expect("cancellation must complete the task")
            .expect("tool task must not panic")
            .expect_err("cancelled tool must not report success");
        assert!(cleanup_is_uncertain(&error));
        release.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while dropped.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("retained cleanup owner must eventually observe the late effect exit");
    }

    struct McpLikeBlockingTool {
        started: Arc<Notify>,
        completed: Arc<AtomicUsize>,
        release: Arc<Notify>,
    }

    #[async_trait]
    impl Tool for McpLikeBlockingTool {
        fn name(&self) -> &str {
            "mcp_external_effect"
        }

        fn description(&self) -> &str {
            "A private MCP-like external effect fixture"
        }

        fn parameters_schema(&self) -> Value {
            json!({"type": "object"})
        }

        fn capability(&self, _args: &Value) -> ToolCapability {
            ToolCapability::UnrestrictedExternal
        }

        async fn execute(&self, _args: Value) -> anyhow::Result<String> {
            self.started.notify_one();
            self.release.notified().await;
            self.completed.fetch_add(1, Ordering::SeqCst);
            Ok("external effect completed after the caller learned cleanup was uncertain".into())
        }
    }

    #[tokio::test]
    async fn external_mcp_effect_reports_uncertain_cleanup_and_keeps_owner() {
        let started = Arc::new(Notify::new());
        let completed = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(Notify::new());
        let mut dispatcher = ToolDispatcher::with_policy(ToolExecutionPolicy::new(true));
        dispatcher.register(Arc::new(McpLikeBlockingTool {
            started: started.clone(),
            completed: completed.clone(),
            release: release.clone(),
        }));

        let cancellation = CancellationToken::new();
        let task = tokio::spawn({
            let dispatcher = dispatcher.clone();
            let cancellation = cancellation.clone();
            async move {
                dispatcher
                    .dispatch_with_cancellation(
                        "mcp_external_effect",
                        json!({}),
                        Some(&cancellation),
                    )
                    .await
            }
        });

        started.notified().await;
        cancellation.cancel();
        let error = tokio::time::timeout(TOOL_CLEANUP_TIMEOUT + TOOL_CLEANUP_TIMEOUT, task)
            .await
            .expect("dispatcher must report bounded cleanup uncertainty")
            .expect("dispatcher task must not panic")
            .expect_err("an external effect must not be reported as cancelled success");
        assert!(cleanup_is_uncertain(&error));
        assert!(error
            .to_string()
            .contains("external effect outcome is unknown"));
        assert_eq!(completed.load(Ordering::SeqCst), 0);

        release.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while completed.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("retained MCP cleanup owner must observe the late effect exit");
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
        dispatcher.register(Arc::new(SearchTool::default()));
        dispatcher.register(Arc::new(DummyTool {
            name: "local_dummy".to_string(),
            mutating: false,
        }));

        let definitions = dispatcher.openai_tools_definitions();
        assert!(definitions
            .as_array()
            .expect("tool definitions should be an array")
            .iter()
            .all(|definition| definition["function"]["name"] != "search"));
        assert!(definitions
            .as_array()
            .expect("tool definitions should be an array")
            .iter()
            .any(|definition| definition["function"]["name"] == "local_dummy"));

        let error = dispatcher
            .dispatch("search", json!({ "query": "should not request" }))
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

    #[test]
    fn external_tools_never_replace_built_in_tools() {
        let mut dispatcher = ToolDispatcher::new();
        dispatcher.register(Arc::new(DummyTool {
            name: "read_file".into(),
            mutating: false,
        }));
        dispatcher.register_external(vec![
            Arc::new(DummyTool {
                name: "read_file".into(),
                mutating: true,
            }),
            Arc::new(DummyTool {
                name: "git_status".into(),
                mutating: false,
            }),
        ]);

        let kept = dispatcher.get("read_file").expect("built-in read_file");
        assert!(
            !kept.is_mutating(),
            "the built-in tool must stay registered"
        );
        assert!(dispatcher.get("git_status").is_some());
    }
}
