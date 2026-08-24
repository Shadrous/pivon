use crate::Tool;
use async_trait::async_trait;
use serde_json::json;
use tokio::process::Command;

pub struct ShellExecTool;
#[async_trait]
impl Tool for ShellExecTool {
    fn name(&self) -> &str { "shell_exec" }
    fn description(&self) -> &str { "Execute a shell command" }
    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "command": { "type": "string" }
            },
            "required": ["command"]
        })
    }
    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<String> {
        let cmd = args["command"].as_str().ok_or_else(|| anyhow::anyhow!("Missing command"))?;
        let output = if cfg!(target_os = "windows") {
            Command::new("cmd").args(["/C", cmd]).output().await?
        } else {
            Command::new("sh").args(["-c", cmd]).output().await?
        };
        
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        
        Ok(format!("STDOUT:\n{}\nSTDERR:\n{}", stdout, stderr))
    }
}
