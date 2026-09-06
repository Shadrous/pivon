pub mod deep_search;
pub mod file_ops;
pub mod rag;
pub mod schedule;
pub mod search;
pub mod shell;
pub mod skills;
pub mod time;
pub mod trust_tool;
pub mod web_search;

use async_trait::async_trait;
use piertanova_memory::{MetadataStore, RagPipeline};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub use deep_search::DeepSearchTool;
pub use file_ops::{FileReadTool, FileWriteTool};
pub use rag::{
    default_rag_pipeline, rag_pipeline_for_paths, rag_pipeline_for_store, IndexFolderTool,
    RagSearchTool,
};
pub use schedule::{CancelScheduledTaskTool, ListScheduledTasksTool, ScheduleTaskTool};
pub use search::RipgrepTool;
pub use shell::ShellExecTool;
pub use skills::{SkillFinderTool, SkillInstallTool, SkillsReaderTool};
pub use time::GetCurrentTimeTool;
pub use trust_tool::RateSourceTrustTool;
pub use web_search::WebSearchTool;

/// Capability required by a tool execution.
///
/// This is separate from [`Tool::is_mutating`]: a local file write is
/// mutating but does not require public network access, while an external MCP
/// program has unrestricted host access.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolCapability {
    /// The operation is confined to local application or user data.
    LocalOnly,
    /// The operation may contact a public or remote HTTP service.
    PublicNetwork,
    /// The operation starts or invokes an external host program.
    UnrestrictedExternal,
}

/// Application network/execution policy shared by tool dispatch boundaries.
#[derive(Debug, Clone)]
pub struct ToolExecutionPolicy {
    internet_enabled: Arc<AtomicBool>,
}

pub type PolicyRevocationHook = Arc<dyn Fn() + Send + Sync + 'static>;
static POLICY_REVOCATION_HOOKS: OnceLock<Mutex<Vec<PolicyRevocationHook>>> = OnceLock::new();

/// Register an app-owned cleanup callback invoked on an online-to-offline
/// transition. Hooks are synchronous so resource shutdown starts before the
/// policy setter returns, without requiring a later cache or request lookup.
pub fn register_policy_revocation_hook(hook: PolicyRevocationHook) {
    if let Ok(mut hooks) = POLICY_REVOCATION_HOOKS
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
    {
        hooks.push(hook);
    }
}

fn notify_policy_revocation() {
    let hooks = POLICY_REVOCATION_HOOKS
        .get()
        .and_then(|hooks| hooks.lock().ok().map(|hooks| hooks.clone()))
        .unwrap_or_default();
    for hook in hooks {
        hook();
    }
}

/// Error returned when an application policy change interrupts a request.
#[derive(Debug)]
pub struct PolicyRevoked {
    tool_name: String,
    capability: ToolCapability,
}

impl fmt::Display for PolicyRevoked {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "tool '{}' is unavailable while internet access is disabled (capability: {})",
            self.tool_name,
            self.capability.as_str()
        )
    }
}

impl std::error::Error for PolicyRevoked {}

/// Identify an interruption caused by the live application policy.
pub fn is_policy_revoked(error: &anyhow::Error) -> bool {
    error.downcast_ref::<PolicyRevoked>().is_some()
}

/// Send a public request while observing policy revocation.
///
/// Dropping the request future cancels the in-flight HTTP operation when the
/// user disables internet access. The short polling interval keeps the
/// revocation boundary independent from provider response latency.
pub async fn send_public_request(
    request: reqwest::RequestBuilder,
    tool_name: &str,
) -> anyhow::Result<reqwest::Response> {
    run_with_public_policy(
        async move {
            request.send().await.map_err(|error| {
                anyhow::anyhow!("public request for '{}' failed: {}", tool_name, error)
            })
        },
        tool_name,
    )
    .await
}

/// Run an app-owned public operation while observing policy revocation.
pub async fn run_with_public_policy<F, T>(future: F, tool_name: &str) -> anyhow::Result<T>
where
    F: std::future::Future<Output = anyhow::Result<T>>,
{
    run_with_policy(ToolExecutionPolicy::current(), future, tool_name).await
}

/// Run a public operation against an explicitly injected policy.
pub async fn run_with_policy<F, T>(
    policy: ToolExecutionPolicy,
    future: F,
    tool_name: &str,
) -> anyhow::Result<T>
where
    F: std::future::Future<Output = anyhow::Result<T>>,
{
    if !policy.allows(ToolCapability::PublicNetwork) {
        return Err(policy.blocked_error(tool_name, ToolCapability::PublicNetwork));
    }

    let mut future = Box::pin(future);
    loop {
        tokio::select! {
            result = &mut future => return result,
            _ = tokio::time::sleep(std::time::Duration::from_millis(20)) => {
                if !policy.allows(ToolCapability::PublicNetwork) {
                    return Err(policy.blocked_error(tool_name, ToolCapability::PublicNetwork));
                }
            }
        }
    }
}

/// Read a public response body while observing policy revocation.
pub async fn read_public_response_body(
    response: reqwest::Response,
    tool_name: &str,
) -> anyhow::Result<Vec<u8>> {
    run_with_public_policy(
        async move {
            response
                .bytes()
                .await
                .map(|bytes| bytes.to_vec())
                .map_err(|error| {
                    anyhow::anyhow!("public response for '{}' failed: {}", tool_name, error)
                })
        },
        tool_name,
    )
    .await
}

static CURRENT_POLICY: std::sync::OnceLock<ToolExecutionPolicy> = std::sync::OnceLock::new();

impl Default for ToolExecutionPolicy {
    fn default() -> Self {
        Self::current()
    }
}

impl ToolExecutionPolicy {
    /// Create a policy from the user's public-network setting.
    pub fn new(internet_enabled: bool) -> Self {
        Self {
            internet_enabled: Arc::new(AtomicBool::new(internet_enabled)),
        }
    }

    /// Policy that permits all registered tool capabilities.
    pub fn allow_all() -> Self {
        Self::new(true)
    }

    /// Return the process-wide policy shared by all production dispatchers.
    pub fn current() -> Self {
        CURRENT_POLICY.get_or_init(|| Self::new(true)).clone()
    }

    /// Update the process-wide policy after a validated configuration change.
    pub fn set_current_internet_enabled(enabled: bool) {
        Self::current().set_internet_enabled(enabled);
    }

    /// Change this policy and notify all dispatchers that share it.
    pub fn set_internet_enabled(&self, enabled: bool) {
        let was_enabled = self.internet_enabled.swap(enabled, Ordering::AcqRel);
        if was_enabled && !enabled {
            notify_policy_revocation();
        }
    }

    /// Whether public network and unrestricted external execution are enabled.
    pub fn internet_enabled(&self) -> bool {
        self.internet_enabled.load(Ordering::Acquire)
    }

    /// Check a capability without executing anything.
    pub fn allows(&self, capability: ToolCapability) -> bool {
        match capability {
            ToolCapability::LocalOnly => true,
            ToolCapability::PublicNetwork | ToolCapability::UnrestrictedExternal => {
                self.internet_enabled()
            }
        }
    }

    /// Return a user-facing error for a blocked capability.
    pub fn blocked_error(&self, tool_name: &str, capability: ToolCapability) -> anyhow::Error {
        anyhow::Error::new(PolicyRevoked {
            tool_name: tool_name.to_string(),
            capability,
        })
    }
}

impl ToolCapability {
    const fn as_str(self) -> &'static str {
        match self {
            Self::LocalOnly => "local-only",
            Self::PublicNetwork => "public-network",
            Self::UnrestrictedExternal => "unrestricted-external",
        }
    }
}

/// Unified Tool Trait for all native and MCP tools.
#[async_trait]
pub trait Tool: Send + Sync {
    /// Unique identifier for the tool (e.g. "read_file", "shell_exec").
    fn name(&self) -> &str;

    /// Human-readable explanation of what the tool does and when to call it.
    fn description(&self) -> &str;

    /// JSON Schema for parameters required by OpenAI function calling format.
    fn parameters_schema(&self) -> serde_json::Value;

    /// Whether this tool mutates state or executes shell commands (used for safety gates).
    fn is_mutating(&self) -> bool {
        false
    }

    /// Return the capability required for this argument set.
    ///
    /// Argument-dependent tools can expose a local-only mode while retaining
    /// a public-network mode, for example `find_skills(search_online=false)`.
    fn capability(&self, _args: &serde_json::Value) -> ToolCapability {
        ToolCapability::LocalOnly
    }

    /// Whether the tool has at least one usable local-only argument mode.
    /// This keeps conditional tools visible in offline schemas so their local
    /// mode remains discoverable.
    fn supports_offline(&self) -> bool {
        self.capability(&serde_json::Value::Null) == ToolCapability::LocalOnly
    }

    /// Stop any app-owned external resource retained by this tool.
    ///
    /// Most native tools do not own a long-lived resource. MCP wrappers
    /// override this hook so revoking their capability also stops the child
    /// transport instead of merely hiding its schema.
    fn shutdown(&self) {}

    /// Execute the tool with JSON arguments and return string output.
    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<String>;
}

/// Runtime-owned storage and policy dependencies for native tools.
#[derive(Clone)]
pub struct NativeToolContext {
    pub metadata_store: MetadataStore,
    pub rag_pipeline: Arc<RagPipeline>,
    pub trust_weight: f64,
}

impl NativeToolContext {
    pub fn new(
        metadata_store: MetadataStore,
        rag_pipeline: Arc<RagPipeline>,
        trust_weight: f64,
    ) -> Self {
        Self {
            metadata_store,
            rag_pipeline,
            trust_weight: trust_weight.clamp(0.0, 1.0),
        }
    }
}

/// Returns a default list of all built-in native tools.
pub fn default_native_tools() -> Vec<Arc<dyn Tool>> {
    default_native_tools_with_trust_weight(0.35)
}

/// Returns native tools using the supplied Rust-owned deep-search ranking default.
pub fn default_native_tools_with_trust_weight(trust_weight: f64) -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(GetCurrentTimeTool),
        Arc::new(WebSearchTool::default()),
        Arc::new(DeepSearchTool::with_default_trust_weight(trust_weight)),
        Arc::new(RateSourceTrustTool::default()),
        Arc::new(FileReadTool),
        Arc::new(FileWriteTool),
        Arc::new(ShellExecTool::default()),
        Arc::new(RipgrepTool),
        Arc::new(ScheduleTaskTool::default()),
        Arc::new(ListScheduledTasksTool::default()),
        Arc::new(CancelScheduledTaskTool::default()),
        Arc::new(SkillsReaderTool::default()),
        Arc::new(SkillFinderTool::default()),
        Arc::new(SkillInstallTool::default()),
        Arc::new(RagSearchTool::default()),
        Arc::new(IndexFolderTool::default()),
    ]
}

/// Construct native tools with one shared configured runtime storage owner.
pub fn native_tools_with_context(context: &NativeToolContext) -> Vec<Arc<dyn Tool>> {
    let mut tools = default_native_tools_with_trust_weight(context.trust_weight);
    tools.retain(|tool| {
        !matches!(
            tool.name(),
            "schedule_task"
                | "list_scheduled_tasks"
                | "cancel_scheduled_task"
                | "rag_search"
                | "index_folder"
        )
    });
    tools.extend([
        Arc::new(ScheduleTaskTool::new(context.metadata_store.clone())) as Arc<dyn Tool>,
        Arc::new(ListScheduledTasksTool::new(context.metadata_store.clone())) as Arc<dyn Tool>,
        Arc::new(CancelScheduledTaskTool::new(context.metadata_store.clone())) as Arc<dyn Tool>,
        Arc::new(RagSearchTool::new(context.rag_pipeline.clone())) as Arc<dyn Tool>,
        Arc::new(IndexFolderTool::new(context.rag_pipeline.clone())) as Arc<dyn Tool>,
    ]);
    tools
}

/// Returns the full list of OpenAI-compatible function definition schemas for all default native tools.
pub fn default_native_tools_schemas() -> serde_json::Value {
    let tools = default_native_tools();
    let definitions: Vec<serde_json::Value> = tools
        .iter()
        .map(|t| {
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": t.name(),
                    "description": t.description(),
                    "parameters": t.parameters_schema(),
                }
            })
        })
        .collect();
    serde_json::Value::Array(definitions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn capability_metadata_distinguishes_network_and_external_tools() {
        assert_eq!(
            WebSearchTool::default().capability(&json!({})),
            ToolCapability::PublicNetwork
        );
        assert_eq!(
            DeepSearchTool::with_default_trust_weight(0.35).capability(&json!({})),
            ToolCapability::PublicNetwork
        );
        assert_eq!(
            ShellExecTool::default().capability(&json!({})),
            ToolCapability::UnrestrictedExternal
        );
    }

    #[test]
    fn shared_policy_observes_revocation() {
        let owner = ToolExecutionPolicy::new(true);
        let observer = owner.clone();
        assert!(observer.allows(ToolCapability::PublicNetwork));

        owner.set_internet_enabled(false);

        assert!(!observer.allows(ToolCapability::PublicNetwork));
        assert!(!observer.allows(ToolCapability::UnrestrictedExternal));
        assert!(observer.allows(ToolCapability::LocalOnly));
    }

    #[tokio::test]
    async fn public_response_body_stops_after_revocation() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 1024];
            let _ = socket.read(&mut request).await;
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 32\r\n\r\n")
                .await
                .unwrap();
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            let _ = socket.write_all(b"delayed body after revocation").await;
        });

        let client = reqwest::Client::new();
        let response = send_public_request(
            client.get(format!("http://{address}/delayed")),
            "private-test-request",
        )
        .await
        .unwrap();
        let policy = ToolExecutionPolicy::new(true);
        let policy_owner = policy.clone();
        let body_task = tokio::spawn(run_with_policy(
            policy,
            async move {
                response
                    .bytes()
                    .await
                    .map(|bytes| bytes.to_vec())
                    .map_err(|error| anyhow::anyhow!("private response failed: {error}"))
            },
            "private-test-request",
        ));

        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        policy_owner.set_internet_enabled(false);
        let error = tokio::time::timeout(std::time::Duration::from_millis(500), body_task)
            .await
            .unwrap()
            .unwrap()
            .expect_err("revocation must interrupt a pending response body");
        assert!(is_policy_revoked(&error));
        server.await.unwrap();
    }

    #[test]
    fn conditional_skill_tools_keep_local_modes_offline() {
        let finder = SkillFinderTool::default();
        assert_eq!(
            finder.capability(&json!({ "search_online": false })),
            ToolCapability::LocalOnly
        );
        assert!(finder.supports_offline());

        let installer = SkillInstallTool::default();
        assert_eq!(
            installer.capability(&json!({ "repo_or_url": "owner/repository" })),
            ToolCapability::PublicNetwork
        );
        assert!(!installer.supports_offline());
    }
}
