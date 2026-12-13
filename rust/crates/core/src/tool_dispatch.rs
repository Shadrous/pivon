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
static NEXT_FILE_BATCH_CANCELLATION: AtomicU64 = AtomicU64::new(1);
static NEXT_RIPGREP_CANCELLATION: AtomicU64 = AtomicU64::new(1);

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

    /// Tool definitions for the tools whose names pass `include`, in alphabetical
    /// order and under the dispatcher policy.
    pub fn openai_tools_definitions_where(&self, include: impl Fn(&str) -> bool) -> Value {
        let mut tools: Vec<_> = self
            .tools
            .values()
            .filter(|tool| include(tool.name()))
            .collect();
        // The request body and its telemetry must use the same stable schema
        // order even though the registry is backed by a HashMap.
        tools.sort_by(|left, right| left.name().cmp(right.name()));
        self.build_tool_definitions(tools)
    }

    /// Tool definitions in the exact caller-supplied order (used by routed
    /// requests to preserve append-only KV prefix stability across turns).
    pub fn openai_tools_definitions_in_order(&self, ordered_names: &[String]) -> Value {
        let tools: Vec<_> = ordered_names
            .iter()
            .filter_map(|name| self.tools.get(name))
            .collect();
        self.build_tool_definitions(tools)
    }

    fn build_tool_definitions(&self, tools: Vec<&Arc<dyn Tool>>) -> Value {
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
        // Mirror of the shell_exec branch above for file_batch: register a
        // watch receiver and name it in args so the tool loop can stop
        // before its next operation when the turn token fires. The key is
        // stripped by file_batch approval_plan_key, so the staged preview
        // binding computed before dispatch is unchanged.
        let file_batch_cancellation = if name == "file_batch" && cancel_token.is_some() {
            let id = NEXT_FILE_BATCH_CANCELLATION.fetch_add(1, Ordering::Relaxed);
            let (sender, receiver) = watch::channel(false);
            pivon_tools::file_batch::register_cancellation(id, receiver);
            if let Value::Object(object) = &mut args {
                object.insert(
                    pivon_tools::file_batch::INTERNAL_CANCELLATION_ID.to_string(),
                    json!(id),
                );
            }
            Some((id, sender))
        } else {
            None
        };
        // Mirror of the file_batch branch above for ripgrep_search: register
        // a watch receiver and name it in args so the search loop can stop
        // at its next entry/line check when the turn token fires. Unlike
        // file_batch there is no staged approval-plan keying for
        // ripgrep_search (approval_plan_key is only invoked for file_batch),
        // so the inserted key cannot disturb any preview binding; the tool
        // reads it via cancellation_check_from_args before execution.
        let ripgrep_cancellation = if name == "ripgrep_search" && cancel_token.is_some() {
            let id = NEXT_RIPGREP_CANCELLATION.fetch_add(1, Ordering::Relaxed);
            let (sender, receiver) = watch::channel(false);
            pivon_tools::search::register_cancellation(id, receiver);
            if let Value::Object(object) = &mut args {
                object.insert(
                    pivon_tools::search::INTERNAL_CANCELLATION_ID.to_string(),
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
                    if let Some((id, _)) = file_batch_cancellation.as_ref() {
                        pivon_tools::file_batch::unregister_cancellation(*id);
                    }
                    if let Some((id, _)) = ripgrep_cancellation.as_ref() {
                        pivon_tools::search::unregister_cancellation(*id);
                    }
                    finish(result, token.is_cancelled())
                }
                _ = token.cancelled() => {
                    if let Some((_, sender)) = shell_cancellation.as_ref() {
                        let _ = sender.send(true);
                    }
                    if let Some((_, sender)) = file_batch_cancellation.as_ref() {
                        let _ = sender.send(true);
                    }
                    if let Some((_, sender)) = ripgrep_cancellation.as_ref() {
                        let _ = sender.send(true);
                    }
                    match tokio::time::timeout(TOOL_CLEANUP_TIMEOUT, &mut task).await {
                        Ok(result) => {
                            if let Some((id, _)) = shell_cancellation.as_ref() {
                                pivon_tools::shell::unregister_cancellation(*id);
                            }
                            if let Some((id, _)) = file_batch_cancellation.as_ref() {
                                pivon_tools::file_batch::unregister_cancellation(*id);
                            }
                            if let Some((id, _)) = ripgrep_cancellation.as_ref() {
                                pivon_tools::search::unregister_cancellation(*id);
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
                            } else if let Some((id, sender)) = file_batch_cancellation {
                                let _owner = tokio::spawn(async move {
                                    let _sender = sender;
                                    let _ = task.await;
                                    pivon_tools::file_batch::unregister_cancellation(id);
                                });
                            } else if let Some((id, sender)) = ripgrep_cancellation {
                                let _owner = tokio::spawn(async move {
                                    let _sender = sender;
                                    let _ = task.await;
                                    pivon_tools::search::unregister_cancellation(id);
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
            if let Some((id, _)) = file_batch_cancellation.as_ref() {
                pivon_tools::file_batch::unregister_cancellation(*id);
            }
            if let Some((id, _)) = ripgrep_cancellation.as_ref() {
                pivon_tools::search::unregister_cancellation(*id);
            }
            finish(result, false)
        }
    }
}

#[cfg(test)]
mod tests;
