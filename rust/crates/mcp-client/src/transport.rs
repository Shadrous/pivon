use crate::protocol::{JsonRpcRequest, JsonRpcResponse};
use anyhow::{Context, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{oneshot, Mutex};
use tracing::{debug, info};
use uuid::Uuid;

/// Trait defining communication with an MCP server.
#[async_trait]
pub trait McpTransport: Send + Sync {
    /// Send a JSON-RPC request and await its response.
    async fn request(&self, method: &str, params: Option<Value>) -> Result<Value>;

    /// Send a JSON-RPC notification (no response expected).
    async fn notify(&self, method: &str, params: Option<Value>) -> Result<()>;

    /// Stop an app-owned transport without requiring another async request.
    fn shutdown(&self) {}
}

/// OS sandbox options for curated local stdio MCP binaries.
#[derive(Debug, Clone)]
pub struct McpSandboxOptions {
    pub workspace: PathBuf,
    pub confine_tools: bool,
    pub allow_workspace_write: bool,
}

/// RAII cleanup guard for per-process temporary sandbox files.
struct SandboxTempGuard {
    paths: Vec<PathBuf>,
}

impl Drop for SandboxTempGuard {
    fn drop(&mut self) {
        for path in &self.paths {
            if path.is_dir() {
                let _ = std::fs::remove_dir_all(path);
            } else if path.exists() {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

/// Real Stdio Process Transport launching an external CLI command.
pub struct StdioProcessTransport {
    child: Arc<std::sync::Mutex<Option<Child>>>,
    stdin: Arc<Mutex<tokio::process::ChildStdin>>,
    pending_requests: Arc<StdMutex<HashMap<u64, oneshot::Sender<Result<Value>>>>>,
    next_id: AtomicU64,
    _sandbox_guard: Option<SandboxTempGuard>,
}

impl StdioProcessTransport {
    /// Spawn a child process and initialize stdio readers and writers.
    pub async fn spawn(command: &str, args: &[String], cwd: Option<&Path>) -> Result<Self> {
        Self::spawn_with_sandbox(command, args, cwd, None).await
    }

    /// Spawn a child process inside Pivon's OS sandbox when available and
    /// requested, falling back cleanly to direct execution when no OS sandbox
    /// backend exists on the host.
    pub async fn spawn_with_sandbox(
        command: &str,
        args: &[String],
        cwd: Option<&Path>,
        sandbox: Option<&McpSandboxOptions>,
    ) -> Result<Self> {
        info!("Spawning MCP server: {} {:?}", command, args);

        let (mut cmd, sandbox_guard) = match sandbox {
            Some(opts) => build_mcp_sandbox_command(command, args, cwd, opts)?,
            None => {
                let mut cmd = Command::new(command);
                cmd.args(args);
                (cmd, None)
            }
        };

        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }

        let mut child = cmd
            .spawn()
            .with_context(|| format!("Failed to spawn MCP server '{}'", command))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("Failed to open stdin for MCP server"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow::anyhow!("Failed to open stdout for MCP server"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| anyhow::anyhow!("Failed to open stderr for MCP server"))?;

        let pending_requests: Arc<StdMutex<HashMap<u64, oneshot::Sender<Result<Value>>>>> =
            Arc::new(StdMutex::new(HashMap::new()));

        // Spawn stderr logger
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                debug!("[MCP STDERR] {}", line);
            }
        });

        // Spawn stdout reader loop
        let pending_clone = pending_requests.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }

                if let Ok(resp) = serde_json::from_str::<JsonRpcResponse>(trimmed) {
                    if let Some(id_val) = resp.id {
                        if let Some(id) = id_val.as_u64() {
                            let Ok(mut lock) = pending_clone.lock() else {
                                return;
                            };
                            if let Some(sender) = lock.remove(&id) {
                                if let Some(err) = resp.error {
                                    let _ = sender.send(Err(anyhow::anyhow!(
                                        "JSON-RPC Error {}: {}",
                                        err.code,
                                        err.message
                                    )));
                                } else {
                                    let result = resp.result.unwrap_or(Value::Null);
                                    let _ = sender.send(Ok(result));
                                }
                            }
                        }
                    }
                }
            }
        });

        Ok(Self {
            child: Arc::new(std::sync::Mutex::new(Some(child))),
            stdin: Arc::new(Mutex::new(stdin)),
            pending_requests,
            next_id: AtomicU64::new(1),
            _sandbox_guard: sandbox_guard,
        })
    }
}

fn build_mcp_sandbox_command(
    command: &str,
    args: &[String],
    cwd: Option<&Path>,
    opts: &McpSandboxOptions,
) -> Result<(Command, Option<SandboxTempGuard>)> {
    #[cfg(target_os = "macos")]
    {
        if Path::new("/usr/bin/sandbox-exec").is_file() {
            let run_id = Uuid::new_v4().simple().to_string();
            let temp_base = std::env::temp_dir().join(format!("pivon-mcp-sb-{run_id}"));
            let private_tmp = temp_base.join("tmp");
            std::fs::create_dir_all(&private_tmp)
                .with_context(|| format!("create MCP sandbox temp dir {}", private_tmp.display()))?;
            let canonical_tmp =
                std::fs::canonicalize(&private_tmp).unwrap_or_else(|_| private_tmp.clone());
            let canonical_root =
                std::fs::canonicalize(&opts.workspace).unwrap_or_else(|_| opts.workspace.clone());
            let binary_dir = resolve_binary_dir(command);
            let profile = build_macos_mcp_seatbelt_profile(
                &canonical_root,
                &canonical_tmp,
                binary_dir.as_deref(),
                opts,
            );
            let profile_path = temp_base.join("profile.sb");
            std::fs::write(&profile_path, profile)
                .with_context(|| format!("write MCP Seatbelt profile {}", profile_path.display()))?;

            let mut cmd = Command::new("/usr/bin/sandbox-exec");
            cmd.arg("-f")
                .arg(&profile_path)
                .arg(command)
                .args(args)
                .env("TMPDIR", &canonical_tmp);
            let _ = cwd;
            return Ok((
                cmd,
                Some(SandboxTempGuard {
                    paths: vec![temp_base],
                }),
            ));
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(bwrap) = find_in_path("bwrap") {
            let canonical_root =
                std::fs::canonicalize(&opts.workspace).unwrap_or_else(|_| opts.workspace.clone());
            let mut cmd = Command::new(bwrap);
            cmd.args(["--die-with-parent", "--ro-bind", "/", "/"])
                .args(["--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp"])
                .arg("--unshare-net");
            if opts.allow_workspace_write {
                cmd.arg("--bind")
                    .arg(&canonical_root)
                    .arg(&canonical_root);
            }
            if let Some(home) = dirs::home_dir() {
                for secret_dir in [".ssh", ".aws", ".gnupg"] {
                    let target = home.join(secret_dir);
                    if target.exists() {
                        cmd.arg("--tmpfs").arg(target);
                    }
                }
            }
            if let Some(dir) = cwd {
                cmd.arg("--chdir").arg(dir);
            }
            cmd.arg("--").arg(command).args(args);
            return Ok((cmd, None));
        }
    }

    let _ = (cwd, opts);
    let mut cmd = Command::new(command);
    cmd.args(args);
    Ok((cmd, None))
}

#[cfg(target_os = "macos")]
fn resolve_binary_dir(command: &str) -> Option<PathBuf> {
    let path = Path::new(command);
    if path.is_file() {
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        return canonical.parent().map(Path::to_path_buf);
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(command);
        if candidate.is_file() {
            let canonical = std::fs::canonicalize(&candidate).unwrap_or(candidate);
            return canonical.parent().map(Path::to_path_buf);
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn build_macos_mcp_seatbelt_profile(
    canonical_root: &Path,
    canonical_tmp: &Path,
    binary_dir: Option<&Path>,
    opts: &McpSandboxOptions,
) -> String {
    let root_escaped = escape_seatbelt_string(&canonical_root.to_string_lossy());
    let tmp_escaped = escape_seatbelt_string(&canonical_tmp.to_string_lossy());

    let mut profile = String::new();
    profile.push_str("(version 1)\n");
    profile.push_str("(allow default)\n");
    // Curated local stdio MCP binaries never need network access.
    profile.push_str("(deny network*)\n");

    // Deny writes everywhere except private temp, standard char devices, and
    // (for mutating curated servers) the canonical project workspace.
    profile.push_str("(deny file-write*)\n");
    profile.push_str("(allow file-write*\n");
    if opts.allow_workspace_write {
        profile.push_str(&format!("  (subpath \"{root_escaped}\")\n"));
    }
    profile.push_str(&format!(
        "  (subpath \"{tmp_escaped}\")\n  (literal \"/dev/null\")\n  (literal \"/dev/zero\")\n  (literal \"/dev/tty\")\n)\n"
    ));

    // When confined, restrict reads under $HOME to workspace, temp, and the
    // binary's own directory (system libs outside $HOME remain readable).
    if opts.confine_tools {
        if let Some(home) = dirs::home_dir() {
            let canonical_home = std::fs::canonicalize(&home).unwrap_or(home);
            let home_escaped = escape_seatbelt_string(&canonical_home.to_string_lossy());
            profile.push_str(&format!(
                "(deny file-read-data (subpath \"{home_escaped}\"))\n"
            ));
            profile.push_str(&format!(
                "(allow file-read-data\n  (subpath \"{root_escaped}\")\n  (subpath \"{tmp_escaped}\")\n"
            ));
            if let Some(bin_dir) = binary_dir {
                let bin_escaped = escape_seatbelt_string(&bin_dir.to_string_lossy());
                profile.push_str(&format!("  (subpath \"{bin_escaped}\")\n"));
            }
            profile.push_str(")\n");
        }
    }

    // Always deny reading common secret files even inside the project folder.
    profile.push_str(
        "(deny file-read-data\n  (regex #\"/\\.env($|\\.)\")\n  (regex #\"/\\.ssh(/|$)\")\n  (regex #\"/\\.aws(/|$)\")\n  (regex #\"/\\.gnupg(/|$)\")\n  (regex #\"\\.pem$\")\n  (regex #\"\\.key$\")\n  (regex #\"/id_(rsa|ed25519|ecdsa|dsa)\")\n)\n",
    );

    profile
}

#[cfg(target_os = "macos")]
fn escape_seatbelt_string(input: &str) -> String {
    input.replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg(target_os = "linux")]
fn find_in_path(binary: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[async_trait]
impl McpTransport for StdioProcessTransport {
    async fn request(&self, method: &str, params: Option<Value>) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let req = JsonRpcRequest::new(id, method, params);
        let serialized = serde_json::to_string(&req)? + "\n";

        let (tx, rx) = oneshot::channel();
        {
            let mut lock = self
                .pending_requests
                .lock()
                .map_err(|_| anyhow::anyhow!("MCP pending request lock poisoned"))?;
            lock.insert(id, tx);
        }

        {
            let mut stdin = self.stdin.lock().await;
            stdin
                .write_all(serialized.as_bytes())
                .await
                .context("Failed to write request to MCP server stdin")?;
            stdin
                .flush()
                .await
                .context("Failed to flush MCP server stdin")?;
        }

        // Wait with 30s timeout
        match tokio::time::timeout(std::time::Duration::from_secs(30), rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => {
                anyhow::bail!("MCP server closed response channel unexpectedly")
            }
            Err(_) => {
                let mut lock = self
                    .pending_requests
                    .lock()
                    .map_err(|_| anyhow::anyhow!("MCP pending request lock poisoned"))?;
                lock.remove(&id);
                anyhow::bail!("MCP request '{}' timed out after 30s", method)
            }
        }
    }

    async fn notify(&self, method: &str, params: Option<Value>) -> Result<()> {
        let req = JsonRpcRequest::notification(method, params);
        let serialized = serde_json::to_string(&req)? + "\n";

        let mut stdin = self.stdin.lock().await;
        stdin
            .write_all(serialized.as_bytes())
            .await
            .context("Failed to write notification to MCP server stdin")?;
        stdin
            .flush()
            .await
            .context("Failed to flush MCP server stdin")?;
        Ok(())
    }

    fn shutdown(&self) {
        if let Ok(mut pending) = self.pending_requests.lock() {
            for (_, sender) in pending.drain() {
                let _ = sender.send(Err(anyhow::anyhow!(
                    "MCP transport stopped by application policy"
                )));
            }
        }
        if let Ok(mut child) = self.child.lock() {
            if let Some(mut child) = child.take() {
                let _ = child.start_kill();
            }
        }
    }
}

/// In-memory Mock Transport for fast, isolated, and deterministic unit testing.
#[cfg(test)]
#[doc(hidden)]
pub struct MockMcpTransport {
    responses: Arc<Mutex<HashMap<String, Result<Value, String>>>>,
    received_notifications: Arc<Mutex<Vec<String>>>,
    shutdowns: Arc<AtomicU64>,
}

#[cfg(test)]
impl MockMcpTransport {
    pub fn new() -> Self {
        Self {
            responses: Arc::new(Mutex::new(HashMap::new())),
            received_notifications: Arc::new(Mutex::new(Vec::new())),
            shutdowns: Arc::new(AtomicU64::new(0)),
        }
    }

    pub async fn set_response(&self, method: &str, response: Value) {
        let mut lock = self.responses.lock().await;
        lock.insert(method.to_string(), Ok(response));
    }

    pub async fn set_error(&self, method: &str, error_msg: &str) {
        let mut lock = self.responses.lock().await;
        lock.insert(method.to_string(), Err(error_msg.to_string()));
    }

    pub async fn get_received_notifications(&self) -> Vec<String> {
        let lock = self.received_notifications.lock().await;
        lock.clone()
    }

    pub fn shutdown_count(&self) -> u64 {
        self.shutdowns.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
impl Default for MockMcpTransport {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[async_trait]
impl McpTransport for MockMcpTransport {
    async fn request(&self, method: &str, _params: Option<Value>) -> Result<Value> {
        let lock = self.responses.lock().await;
        if let Some(res) = lock.get(method) {
            match res {
                Ok(val) => Ok(val.clone()),
                Err(err) => Err(anyhow::anyhow!("{}", err)),
            }
        } else {
            Err(anyhow::anyhow!(
                "Mock response not configured for '{}'",
                method
            ))
        }
    }

    async fn notify(&self, method: &str, _params: Option<Value>) -> Result<()> {
        let mut lock = self.received_notifications.lock().await;
        lock.push(method.to_string());
        Ok(())
    }

    fn shutdown(&self) {
        self.shutdowns.fetch_add(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn test_mock_transport_request_and_notify() {
        let mock = MockMcpTransport::new();
        mock.set_response(
            "tools/list",
            json!({
                "tools": [{
                    "name": "mock_tool",
                    "description": "A mock tool",
                    "inputSchema": { "type": "object" }
                }]
            }),
        )
        .await;

        let res = mock.request("tools/list", None).await.unwrap();
        assert_eq!(res["tools"][0]["name"], "mock_tool");

        mock.notify("notifications/initialized", None)
            .await
            .unwrap();
        let notifs = mock.get_received_notifications().await;
        assert_eq!(notifs, vec!["notifications/initialized"]);
    }

    #[tokio::test]
    async fn test_mock_transport_error() {
        let mock = MockMcpTransport::new();
        mock.set_error("tools/call", "Tool execution failed").await;

        let res = mock.request("tools/call", None).await;
        assert!(res.is_err());
        assert!(res
            .unwrap_err()
            .to_string()
            .contains("Tool execution failed"));
    }
}
