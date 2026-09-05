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
use std::sync::Arc;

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
