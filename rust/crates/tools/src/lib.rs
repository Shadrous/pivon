pub mod compute;
pub mod extras;
pub mod file_batch;
pub mod file_ops;
pub mod hardware_diagnostics;
pub mod memory;
pub mod page_reader;
pub mod path_policy;
pub mod pre_extract;
pub mod rag;
pub mod read_result;
pub mod recall_history;
pub mod repair;
pub mod sandbox;
pub mod schedule;
pub mod search;
pub mod shell;
pub mod skills;
pub mod web_search;

use async_trait::async_trait;
use pivon_memory::{MetadataStore, RagPipeline, TrustStore};
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub use compute::ComputeTool;
pub use file_ops::{FileReadTool, FileWriteTool, ListDirTool};
pub use hardware_diagnostics::{
    HardwareDiagnostics, HardwareDiagnosticsReader, HardwareDiagnosticsTool,
};
pub use memory::MemoryTool;
pub use path_policy::{Access, PathPolicy};
pub use rag::KnowledgeSearchTool;
pub use sandbox::{shell_sandbox_status, ShellSandboxStatus};
pub use schedule::{
    create_scheduled_task, CancelScheduledTaskTool, CreateScheduledTaskRequest,
    ListScheduledTasksTool, ScheduleTaskTool,
};
pub use search::RipgrepTool;
pub use shell::ShellExecTool;
pub use skills::{SkillFinderTool, SkillInstallTool, SkillsReaderTool};
pub use web_search::SearchTool;

/// Shared redirect policy for tools that perform public HTTP requests: blocks
/// loopback-to-public and public-to-non-public redirects, and enforces the
/// live `PublicNetwork` policy.
pub(crate) fn public_network_redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        let source_is_loopback = attempt
            .previous()
            .first()
            .is_some_and(pivon_memory::is_loopback_url);
        if source_is_loopback && !pivon_memory::is_loopback_url(attempt.url()) {
            return attempt.error("loopback endpoint cannot redirect to public host");
        }
        if !source_is_loopback && !page_reader::is_readable_url(attempt.url()) {
            return attempt.error("public request cannot redirect to a non-public host");
        }
        if !ToolExecutionPolicy::current().allows(ToolCapability::PublicNetwork) {
            return attempt.error("public request revoked by application policy");
        }
        attempt.follow()
    })
}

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
                let kind = public_request_error_kind(&error);
                anyhow::Error::new(error.without_url()).context(format!(
                    "public request for '{}' failed ({kind})",
                    tool_name
                ))
            })
        },
        tool_name,
    )
    .await
}

fn public_request_error_kind(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "timed out"
    } else if error.is_connect() {
        "could not connect"
    } else if error.is_builder() {
        "request setup failed"
    } else if error.is_body() {
        "request body failed"
    } else {
        "transport failed"
    }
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
                    let kind = public_request_error_kind(&error);
                    anyhow::Error::new(error.without_url()).context(format!(
                        "public response for '{}' failed ({kind})",
                        tool_name
                    ))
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

    /// Validate arguments and classify whether this invocation mutates state.
    /// Mixed-action tools override this and return an error for invalid or
    /// unknown action shapes so authorization fails closed.
    fn mutation_for_args(&self, _args: &serde_json::Value) -> anyhow::Result<bool> {
        Ok(self.is_mutating())
    }

    /// Optional human-readable warning or summary shown on approval prompts.
    fn approval_summary(&self, _args: &serde_json::Value) -> Option<String> {
        None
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

    /// Execute the tool and return structured outcome metadata when available.
    ///
    /// Most tools only produce text. Process-backed tools can override this
    /// method to expose observed exit status without encoding it in display text.
    async fn execute_result(&self, args: serde_json::Value) -> anyhow::Result<ToolExecutionResult> {
        self.execute(args).await.map(ToolExecutionResult::text)
    }
}

/// Producer-declared completion kind for one invocation.
///
/// This is typed outcome metadata supplied by the tool that ran, not text
/// inspected by the caller. A producer sets it only from facts it observed
/// while executing (returned evidence, provider coverage, an execution
/// receipt); None on ToolExecutionResult means the producer supplied no
/// such distinction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolCompletion {
    /// The operation produced its concrete intended result: returned
    /// evidence for a lookup, or a positive execution receipt for an action.
    ConcreteSuccess,
    /// The operation completed validly with zero findings. This is not a
    /// failure and yields no verified fact.
    CompletedEmpty,
    /// Some evidence or effect was produced, but coverage was incomplete
    /// (for example some providers reported errors).
    Partial,
    /// The operation could not run to completion (unconfigured, or every
    /// configured provider/engine failed).
    Unavailable,
    /// The producer observed that the operation failed.
    Failed,
}

/// A tool's user-facing output plus optional structured process outcome.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolExecutionResult {
    pub output: String,
    pub exit_code: Option<i32>,
    pub sources: Vec<pivon_memory::SourceEvidence>,
    pub completion: Option<ToolCompletion>,
}

impl ToolExecutionResult {
    pub fn text(output: String) -> Self {
        Self {
            output,
            exit_code: None,
            sources: Vec::new(),
            completion: None,
        }
    }

    pub fn with_completion(output: String, completion: ToolCompletion) -> Self {
        Self {
            output,
            exit_code: None,
            sources: Vec::new(),
            completion: Some(completion),
        }
    }

    /// Resolve the durable outcome and loop-success flag for this result.
    ///
    /// Verified success requires positive typed evidence tied to this
    /// invocation: an explicit ConcreteSuccess completion, an observed
    /// zero exit status, or returned sources. A completed empty or partial
    /// lookup is loop-successful (it consumes no failure retry) but is
    /// never promoted to a verified fact. Missing completion metadata
    /// defaults to unverified rather than verified.
    pub fn resolve_outcome(&self) -> (pivon_memory::ToolOutcomeStatus, bool) {
        use pivon_memory::ToolOutcomeStatus as Status;
        if self.exit_code.is_some_and(|code| code != 0) {
            return (Status::Failed, false);
        }
        match self.completion {
            Some(ToolCompletion::ConcreteSuccess) => (Status::VerifiedSuccess, true),
            Some(ToolCompletion::CompletedEmpty | ToolCompletion::Partial) => {
                (Status::Unverified, true)
            }
            Some(ToolCompletion::Unavailable | ToolCompletion::Failed) => {
                (Status::Failed, false)
            }
            None => {
                if self.exit_code == Some(0) || !self.sources.is_empty() {
                    (Status::VerifiedSuccess, true)
                } else {
                    (Status::Unverified, true)
                }
            }
        }
    }
}

/// Runtime-owned storage and policy dependencies for native tools.
#[derive(Clone)]
pub struct NativeToolContext {
    pub metadata_store: MetadataStore,
    pub rag_pipeline: Arc<RagPipeline>,
    pub trust_store: TrustStore,
    pub trust_weight: f64,
    pub hardware_diagnostics_reader: Option<HardwareDiagnosticsReader>,
    pub path_policy: Option<Arc<PathPolicy>>,
    pub result_scope: Option<read_result::ResultScopeHandle>,
    pub approved_batch_plans: Option<file_batch::ApprovedBatchPlanHandle>,
    pub query_embedder: Option<recall_history::QueryEmbedderFn>,
    pub embedding_model_id: Option<String>,
    pub session_id: Option<String>,
    pub weekday_rules: Option<Arc<extras::WeekdayRules>>,
}

impl NativeToolContext {
    pub fn new(
        metadata_store: MetadataStore,
        rag_pipeline: Arc<RagPipeline>,
        trust_store: TrustStore,
        trust_weight: f64,
    ) -> Self {
        Self {
            metadata_store,
            rag_pipeline,
            trust_store,
            trust_weight: trust_weight.clamp(0.0, 1.0),
            hardware_diagnostics_reader: None,
            path_policy: None,
            result_scope: None,
            approved_batch_plans: None,
            query_embedder: None,
            embedding_model_id: None,
            session_id: None,
            weekday_rules: None,
        }
    }

    pub fn with_hardware_diagnostics_reader(mut self, reader: HardwareDiagnosticsReader) -> Self {
        self.hardware_diagnostics_reader = Some(reader);
        self
    }

    pub fn with_path_policy(mut self, path_policy: Option<Arc<PathPolicy>>) -> Self {
        self.path_policy = path_policy;
        self
    }

    pub fn with_result_scope(
        mut self,
        result_scope: Option<read_result::ResultScopeHandle>,
    ) -> Self {
        self.result_scope = result_scope;
        self
    }

    pub fn with_approved_batch_plans(
        mut self,
        approved_batch_plans: Option<file_batch::ApprovedBatchPlanHandle>,
    ) -> Self {
        self.approved_batch_plans = approved_batch_plans;
        self
    }

    pub fn with_query_embedder(
        mut self,
        query_embedder: Option<recall_history::QueryEmbedderFn>,
    ) -> Self {
        self.query_embedder = query_embedder;
        self
    }

    pub fn with_embedding_model_id(mut self, model_id: Option<String>) -> Self {
        self.embedding_model_id = model_id;
        self
    }

    pub fn with_session_id(mut self, session_id: Option<String>) -> Self {
        self.session_id = session_id;
        self
    }
}

/// Returns a default list of all built-in native tools.
pub fn default_native_tools() -> Vec<Arc<dyn Tool>> {
    default_native_tools_with_trust_weight(0.35)
}

/// Returns the default model-facing native tool registry.
pub fn default_native_tools_with_trust_weight(trust_weight: f64) -> Vec<Arc<dyn Tool>> {
    default_native_tools_with_policy(trust_weight, None)
}

pub(crate) fn tool_schema_json(
    name: &str,
    description: &str,
    parameters: serde_json::Value,
) -> serde_json::Value {
    serde_json::json!({
        "type": "function",
        "function": {
            "name": name,
            "description": description,
            "parameters": parameters,
        }
    })
}

/// Skill roots from the configured workspace (the policy root), never the
/// process cwd: home skills first, then the workspace locations. `None`
/// keeps the cwd-independent home-only fallback inside skills.rs.
fn configured_skill_search_dirs(path_policy: &Option<Arc<PathPolicy>>) -> Option<Vec<PathBuf>> {
    let root = path_policy.as_ref()?.root().to_path_buf();
    let mut dirs = vec![root.join(".agents").join("skills"), root.join(".skills")];
    if let Some(home) = dirs::home_dir() {
        dirs.insert(0, home.join(".agents").join("skills"));
    }
    Some(dirs)
}

fn base_file_and_skill_tools(path_policy: Option<Arc<PathPolicy>>) -> Vec<Arc<dyn Tool>> {
    let skill_search_dirs = configured_skill_search_dirs(&path_policy);
    vec![
        Arc::new(FileReadTool::with_policy(path_policy.clone())),
        Arc::new(FileWriteTool::with_policy(path_policy.clone())),
        Arc::new(ListDirTool::with_policy(path_policy.clone())),
        Arc::new(ShellExecTool::with_policy(path_policy.clone())),
        Arc::new(RipgrepTool::with_policy(path_policy)),
        Arc::new(SkillsReaderTool {
            search_dirs: skill_search_dirs.clone(),
        }),
        Arc::new(SkillFinderTool {
            search_dirs: skill_search_dirs,
            client: None,
        }),
        Arc::new(SkillInstallTool::default()),
    ]
}

/// Returns the default model-facing native tool registry with optional project-folder confinement.
pub fn default_native_tools_with_policy(
    trust_weight: f64,
    path_policy: Option<Arc<PathPolicy>>,
) -> Vec<Arc<dyn Tool>> {
    let mut tools = base_file_and_skill_tools(path_policy.clone());
    tools.extend([
        Arc::new(SearchTool::with_default_trust_weight(trust_weight)) as Arc<dyn Tool>,
        Arc::new(ScheduleTaskTool::default()) as Arc<dyn Tool>,
        Arc::new(ListScheduledTasksTool::default()) as Arc<dyn Tool>,
        Arc::new(CancelScheduledTaskTool::default()) as Arc<dyn Tool>,
        Arc::new(HardwareDiagnosticsTool::default()) as Arc<dyn Tool>,
        Arc::new(ComputeTool::with_policy(path_policy)) as Arc<dyn Tool>,
    ]);
    tools
}

/// Construct native tools with one shared configured runtime storage owner.
pub fn native_tools_with_context(context: &NativeToolContext) -> Vec<Arc<dyn Tool>> {
    let mut tools = base_file_and_skill_tools(context.path_policy.clone());
    tools.extend([
        Arc::new(ScheduleTaskTool::new(context.metadata_store.clone())) as Arc<dyn Tool>,
        Arc::new(ListScheduledTasksTool::new(context.metadata_store.clone())) as Arc<dyn Tool>,
        Arc::new(CancelScheduledTaskTool::new(context.metadata_store.clone())) as Arc<dyn Tool>,
        Arc::new(KnowledgeSearchTool::new(context.rag_pipeline.clone())) as Arc<dyn Tool>,
        Arc::new(SearchTool::with_trust_store_and_weight(
            context.trust_store.clone(),
            context.trust_weight,
        )) as Arc<dyn Tool>,
    ]);
    tools.extend(memory::memory_tools_with_default_project(
        context.metadata_store.clone(),
        context
            .path_policy
            .as_ref()
            .map(|policy| policy.root().to_string_lossy().into_owned()),
    ));
    tools.push(Arc::new(read_result::ReadResultTool::new(
        context.metadata_store.clone(),
        context.result_scope.clone(),
    )));
    tools.push(Arc::new(
        recall_history::RecallHistoryTool::new(
            context.metadata_store.clone(),
            context.result_scope.clone(),
            context.query_embedder.clone(),
        )
        .with_embedding_model_id(
            context
                .embedding_model_id
                .clone()
                .or_else(|| Some(context.rag_pipeline.embedding_identity_key())),
        ),
    ));
    tools.push(Arc::new(
        file_batch::FileBatchTool::new(
            context.metadata_store.clone(),
            context.path_policy.clone(),
            context.approved_batch_plans.clone(),
        )
        .with_session_id(context.session_id.clone())
        .with_result_scope(context.result_scope.clone()),
    ));
    tools.push(Arc::new(
        ComputeTool::with_context(
            context.path_policy.clone(),
            context.metadata_store.clone(),
            context.result_scope.clone(),
        )
        .with_weekday_rules(context.weekday_rules.clone()),
    ));
    tools.push(Arc::new(
        context
            .hardware_diagnostics_reader
            .as_ref()
            .map(|reader| HardwareDiagnosticsTool::with_reader(reader.clone()))
            .unwrap_or_default(),
    ));
    tools
}

/// Returns the full list of OpenAI-compatible function definition schemas for all default native tools.
#[cfg(test)]
pub(crate) fn default_native_tools_schemas() -> serde_json::Value {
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
    let mut definitions = definitions;
    definitions.extend(memory::memory_tool_schemas());
    definitions.push(read_result::read_result_tool_schema());
    definitions.push(recall_history::recall_history_tool_schema());
    serde_json::Value::Array(definitions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn capability_metadata_distinguishes_network_and_external_tools() {
        assert_eq!(
            SearchTool::default().capability(&json!({})),
            ToolCapability::PublicNetwork
        );
        assert_eq!(
            ShellExecTool::default().capability(&json!({})),
            ToolCapability::UnrestrictedExternal
        );
    }

    #[test]
    fn model_schema_exposes_consolidated_concepts_only() {
        let definitions = default_native_tools_schemas();
        let names: Vec<_> = definitions
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|definition| definition["function"]["name"].as_str())
            .collect();
        for expected in ["search", "memory", "hardware_diagnostics"] {
            assert!(names.contains(&expected), "missing {expected} schema");
        }
        assert!(
            !names.contains(&"knowledge_search"),
            "unconfigured knowledge_search must be omitted from default_native_tools_with_policy"
        );
        assert_eq!(KnowledgeSearchTool::default().name(), "knowledge_search");
        for retired in [
            "web_search",
            "deep_search",
            "rag_search",
            "index_folder",
            "rate_source_trust",
            "get_current_time",
        ] {
            assert!(
                !names.contains(&retired),
                "retired schema remains: {retired}"
            );
        }
        let unique: std::collections::HashSet<_> = names.iter().collect();
        assert_eq!(unique.len(), names.len(), "schema names must be unique");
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

    #[tokio::test]
    async fn public_request_errors_keep_sanitized_source_and_bounded_classification() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);

        let error = send_public_request(
            reqwest::Client::new().get(format!("http://{address}/search?api_key=private-value")),
            "search",
        )
        .await
        .expect_err("a request to the released local port must fail");

        assert!(error.to_string().contains("could not connect"));
        assert!(error.chain().any(|source| source.is::<reqwest::Error>()));
        assert!(!format!("{error:#}").contains("private-value"));

        let error = send_public_request(reqwest::Client::new().get("http://[::1"), "search")
            .await
            .expect_err("malformed request URL must fail");
        assert!(error.to_string().contains("request setup failed"));
        assert!(error.chain().any(|source| source.is::<reqwest::Error>()));
    }

    #[tokio::test]
    async fn public_request_timeout_has_bounded_classification() {
        use tokio::io::AsyncReadExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 1024];
            let _ = socket.read(&mut request).await;
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        });
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_millis(20))
            .build()
            .unwrap();

        let error = send_public_request(client.get(format!("http://{address}/slow")), "search")
            .await
            .expect_err("the local server response exceeds the configured timeout");
        assert!(error.to_string().contains("timed out"));
        assert!(error.chain().any(|source| source.is::<reqwest::Error>()));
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
        assert_eq!(
            installer.capability(&json!({ "source": { "kind": "local", "path": "." } })),
            ToolCapability::LocalOnly
        );
        assert!(installer.supports_offline());
    }

    #[test]
    fn tool_completion_resolution_table_never_promotes_empty_or_missing_metadata() {
        use pivon_memory::ToolOutcomeStatus as Status;
        fn source() -> pivon_memory::SourceEvidence {
            pivon_memory::SourceEvidence {
                source_id: "src-1".to_string(),
                url: "https://example.test/one".to_string(),
                title: "One".to_string(),
                snippet: "snippet".to_string(),
                domain: "example.test".to_string(),
                provider: "fixture".to_string(),
                relevance_score: 1.0,
                rank_score: 1.0,
                domain_prior_score: 1.0,
                legacy_rating_count: 0,
                domain_preference: None,
                preference_available: false,
            }
        }
        // Real hit: producer-asserted concrete success with evidence.
        let mut hit = ToolExecutionResult::with_completion(
            "hit".to_string(),
            ToolCompletion::ConcreteSuccess,
        );
        hit.sources = vec![source()];
        assert_eq!(hit.resolve_outcome(), (Status::VerifiedSuccess, true));
        // Completed-empty lookup: loop-successful, never a verified fact.
        let empty = ToolExecutionResult::with_completion(
            "no findings".to_string(),
            ToolCompletion::CompletedEmpty,
        );
        assert_eq!(empty.resolve_outcome(), (Status::Unverified, true));
        // Partial coverage: evidence retained by caller, never promoted.
        let mut partial = ToolExecutionResult::with_completion(
            "some findings".to_string(),
            ToolCompletion::Partial,
        );
        partial.sources = vec![source()];
        assert_eq!(partial.resolve_outcome(), (Status::Unverified, true));
        // Unavailable and producer-observed failure are failures, not successes.
        for completion in [ToolCompletion::Unavailable, ToolCompletion::Failed] {
            let failed =
                ToolExecutionResult::with_completion("failed".to_string(), completion);
            assert_eq!(failed.resolve_outcome(), (Status::Failed, false));
        }
        // Missing metadata defaults to unverified (completed, not verified).
        let legacy = ToolExecutionResult::text("ok".to_string());
        assert_eq!(legacy.resolve_outcome(), (Status::Unverified, true));
        // Missing completion but typed evidence present: zero exit receipt
        // for an action, returned sources for a lookup.
        let mut exit_receipt = ToolExecutionResult::text("ran".to_string());
        exit_receipt.exit_code = Some(0);
        assert_eq!(
            exit_receipt.resolve_outcome(),
            (Status::VerifiedSuccess, true)
        );
        let mut evidence = ToolExecutionResult::text("found".to_string());
        evidence.sources = vec![source()];
        assert_eq!(evidence.resolve_outcome(), (Status::VerifiedSuccess, true));
        // A non-zero exit receipt overrides any claimed success.
        let mut claimed = ToolExecutionResult::with_completion(
            "claimed".to_string(),
            ToolCompletion::ConcreteSuccess,
        );
        claimed.exit_code = Some(1);
        assert_eq!(claimed.resolve_outcome(), (Status::Failed, false));
        let mut exit_failed = ToolExecutionResult::text("boom".to_string());
        exit_failed.exit_code = Some(2);
        assert_eq!(exit_failed.resolve_outcome(), (Status::Failed, false));
    }
}
