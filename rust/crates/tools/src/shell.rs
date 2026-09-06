use crate::{Tool, ToolCapability};
use async_trait::async_trait;
use serde_json::json;
use std::path::Path;
use std::time::Duration;
use tokio::process::Command;

/// Tool to execute shell commands with guardrails (blocklist and timeout).
#[derive(Debug, Clone)]
pub struct ShellExecTool {
    pub default_timeout_secs: u64,
    pub blocklist: Vec<String>,
}

impl Default for ShellExecTool {
    fn default() -> Self {
        Self {
            default_timeout_secs: 30,
            blocklist: vec![
                "rm -rf /".to_string(),
                "rm -rf /*".to_string(),
                "del /s /q c:".to_string(),
                "del /f /s /q c:".to_string(),
                "format c:".to_string(),
                "mkfs".to_string(),
                ":(){ :|:& };:".to_string(),
                "> /dev/sda".to_string(),
                "dd if=".to_string(),
            ],
        }
    }
}

#[async_trait]
impl Tool for ShellExecTool {
    fn name(&self) -> &str {
        "shell_exec"
    }

    fn description(&self) -> &str {
        "Execute a shell command on the host system. Returns stdout, stderr, and exit status."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "command": {
                    "type": "string",
                    "description": "The shell command string to execute."
                },
                "cwd": {
                    "type": "string",
                    "description": "Optional working directory in which to execute the command."
                },
                "timeout_secs": {
                    "type": "integer",
                    "description": "Optional maximum execution time in seconds (default: 30)."
                }
            },
            "required": ["command"]
        })
    }

    fn is_mutating(&self) -> bool {
        true
    }

    fn capability(&self, _args: &serde_json::Value) -> ToolCapability {
        ToolCapability::UnrestrictedExternal
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<String> {
        let policy = crate::ToolExecutionPolicy::current();
        if !policy.allows(ToolCapability::UnrestrictedExternal) {
            return Err(policy.blocked_error(self.name(), ToolCapability::UnrestrictedExternal));
        }

        let cmd_str = args["command"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Missing 'command' parameter"))?;

        // Guardrail: Check command against blocklist
        let normalized = cmd_str.to_lowercase().replace('\\', "/");
        for blocked in &self.blocklist {
            if normalized.contains(&blocked.to_lowercase()) {
                anyhow::bail!(
                    "Command blocked by safety policy: contains forbidden sequence '{}'",
                    blocked
                );
            }
        }

        let timeout_duration = Duration::from_secs(
            args["timeout_secs"]
                .as_u64()
                .unwrap_or(self.default_timeout_secs),
        );

        let mut cmd = if cfg!(target_os = "windows") {
            let mut c = Command::new("cmd");
            c.args(["/C", cmd_str]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", cmd_str]);
            c
        };

        if let Some(cwd_str) = args["cwd"].as_str() {
            let cwd = Path::new(cwd_str);
            if !cwd.exists() {
                anyhow::bail!("Working directory not found: '{}'", cwd_str);
            }
            cmd.current_dir(cwd);
        }

        let output_future = cmd.output();
        let output = match tokio::time::timeout(timeout_duration, output_future).await {
            Ok(res) => res.map_err(|e| anyhow::anyhow!("Failed to execute command: {}", e))?,
            Err(_) => anyhow::bail!(
                "Command execution timed out after {} seconds",
                timeout_duration.as_secs()
            ),
        };

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let exit_code = output.status.code().unwrap_or(-1);

        let mut result = format!("EXIT CODE: {}\n", exit_code);
        if !stdout.is_empty() {
            result.push_str(&format!("STDOUT:\n{}\n", stdout.trim_end()));
        }
        if !stderr.is_empty() {
            result.push_str(&format!("STDERR:\n{}\n", stderr.trim_end()));
        }

        Ok(result.trim_end().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_shell_exec_echo() {
        let tool = ShellExecTool::default();
        let res = tool
            .execute(json!({
                "command": "echo test_output_123"
            }))
            .await
            .expect("shell command should succeed");
        assert!(res.contains("EXIT CODE: 0"));
        assert!(res.contains("test_output_123"));
    }

    #[tokio::test]
    async fn test_shell_exec_blocklist() {
        let tool = ShellExecTool::default();
        let res = tool
            .execute(json!({
                "command": "rm -rf /"
            }))
            .await;
        assert!(res.is_err());
        assert!(res
            .unwrap_err()
            .to_string()
            .contains("Command blocked by safety policy"));
    }

    #[tokio::test]
    async fn test_shell_exec_invalid_cwd() {
        let tool = ShellExecTool::default();
        let res = tool
            .execute(json!({
                "command": "echo hello",
                "cwd": "non_existent_folder_xyz_12345"
            }))
            .await;
        assert!(res.is_err());
        assert!(res
            .unwrap_err()
            .to_string()
            .contains("Working directory not found"));
    }
}
