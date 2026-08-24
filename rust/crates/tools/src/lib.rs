pub mod file_ops;
pub mod shell;
pub mod skills;
pub mod code_analysis;
pub mod search;
pub mod rag;

use async_trait::async_trait;

#[async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn parameters_schema(&self) -> serde_json::Value;
    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<String>;
}
