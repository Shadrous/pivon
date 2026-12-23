use crate::protocol::{JsonRpcRequest, JsonRpcResponse};
use anyhow::{Context, Result};
use async_trait::async_trait;
use pivon_tools::sandbox::{
    build_sandboxed_command_with_spec, SandboxCommandSpec, SandboxTempGuard,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{oneshot, Mutex};
use tracing::{debug, info};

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
    pub extra_read_files: Vec<PathBuf>,
}

/// Real Stdio Process Transport launching an external CLI command.
pub struct StdioProcessTransport {
    child: Arc<std::sync::Mutex<Option<Child>>>,
    stdin: Arc<Mutex<tokio::process::ChildStdin>>,
    pending_requests: Arc<StdMutex<HashMap<u64, oneshot::Sender<Result<Value>>>>>,
    next_id: AtomicU64,
    _sandbox_guard: Option<SandboxTempGuard>,
}

const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = 30;
const TOOL_CALL_TIMEOUT_SECS: u64 = 120;

fn request_timeout_for_method(method: &str) -> Duration {
    let secs = match method {
        "tools/call" => TOOL_CALL_TIMEOUT_SECS,
        _ => DEFAULT_REQUEST_TIMEOUT_SECS,
    };
    Duration::from_secs(secs)
}

impl StdioProcessTransport {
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

            if let Ok(mut lock) = pending_clone.lock() {
                for (_, sender) in lock.drain() {
                    let _ = sender.send(Err(anyhow::anyhow!(
                        "MCP server closed stdout before responding"
                    )));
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

    async fn request_with_timeout(
        &self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<Value> {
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
        let _guard = PendingRequestGuard {
            id,
            pending: &self.pending_requests,
        };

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

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => {
                anyhow::bail!("MCP server closed response channel unexpectedly")
            }
            Err(_) => {
                let _ = self
                    .notify(
                        "notifications/cancelled",
                        Some(json!({"requestId": id, "reason": "timeout"})),
                    )
                    .await;
                anyhow::bail!(
                    "MCP request '{}' timed out after {}s",
                    method,
                    timeout.as_secs()
                )
            }
        }
    }
}

fn build_mcp_sandbox_command(
    command: &str,
    args: &[String],
    cwd: Option<&Path>,
    opts: &McpSandboxOptions,
) -> Result<(Command, Option<SandboxTempGuard>)> {
    let canonical_root =
        std::fs::canonicalize(&opts.workspace).unwrap_or_else(|_| opts.workspace.clone());
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let binary_dir = resolve_binary_dir(command);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let binary_dir: Option<PathBuf> = None;

    if let Some((mut cmd, guard)) = build_sandboxed_command_with_spec(&SandboxCommandSpec {
        program: command,
        args,
        canonical_root: &canonical_root,
        cwd,
        allow_network: false,
        allow_workspace_write: opts.allow_workspace_write,
        confine_reads: opts.confine_tools,
        binary_dir: binary_dir.as_deref(),
        extra_read_files: &opts.extra_read_files,
    })? {
        if !opts.extra_read_files.is_empty() {
            if let Ok(joined) = std::env::join_paths(&opts.extra_read_files) {
                cmd.env("PIVON_ALLOWED_READ_FILES", joined);
            }
        }
        return Ok((cmd, Some(guard)));
    }

    let mut cmd = Command::new(command);
    cmd.args(args);
    if !opts.extra_read_files.is_empty() {
        if let Ok(joined) = std::env::join_paths(&opts.extra_read_files) {
            cmd.env("PIVON_ALLOWED_READ_FILES", joined);
        }
    }
    Ok((cmd, None))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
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

struct PendingRequestGuard<'a> {
    id: u64,
    pending: &'a StdMutex<HashMap<u64, oneshot::Sender<Result<Value>>>>,
}

impl Drop for PendingRequestGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut lock) = self.pending.lock() {
            lock.remove(&self.id);
        }
    }
}

#[async_trait]
impl McpTransport for StdioProcessTransport {
    async fn request(&self, method: &str, params: Option<Value>) -> Result<Value> {
        let timeout = request_timeout_for_method(method);
        self.request_with_timeout(method, params, timeout).await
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
                match child.try_wait() {
                    Ok(Some(_)) => {}
                    _ => {
                        if let Ok(handle) = tokio::runtime::Handle::try_current() {
                            handle.spawn(async move {
                                let _ = child.wait().await;
                            });
                        } else {
                            for _ in 0..20 {
                                if matches!(child.try_wait(), Ok(Some(_)) | Err(_)) {
                                    break;
                                }
                                std::thread::sleep(std::time::Duration::from_millis(5));
                            }
                        }
                    }
                }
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

    #[cfg(unix)]
    #[tokio::test]
    async fn stdio_transport_fails_fast_on_eof_and_cleans_up_dropped_requests() {
        let transport = StdioProcessTransport::spawn_with_sandbox(
            "/bin/sh",
            &["-c".to_string(), "sleep 0.05".to_string()],
            None,
            None,
        )
        .await
        .unwrap();

        let start = std::time::Instant::now();
        let err = transport
            .request("tools/list", None)
            .await
            .expect_err("stdout EOF must fail pending request");
        assert!(
            start.elapsed() < std::time::Duration::from_secs(2),
            "EOF took too long: {:?}",
            start.elapsed()
        );
        assert!(err.to_string().contains("closed stdout"));

        // Cancelled/dropped request future must remove its entry from pending_requests.
        let sleeping = StdioProcessTransport::spawn_with_sandbox(
            "/bin/sh",
            &["-c".to_string(), "sleep 2".to_string()],
            None,
            None,
        )
        .await
        .unwrap();
        let _ = tokio::time::timeout(
            std::time::Duration::from_millis(20),
            sleeping.request("tools/list", None),
        )
        .await;
        assert!(
            sleeping.pending_requests.lock().unwrap().is_empty(),
            "dropped request future must clean up pending_requests"
        );
        sleeping.shutdown();
    }

    #[test]
    fn request_timeout_scales_for_tool_calls() {
        assert_eq!(
            request_timeout_for_method("tools/call"),
            Duration::from_secs(120)
        );
        assert_eq!(
            request_timeout_for_method("initialize"),
            Duration::from_secs(30)
        );
        assert_eq!(
            request_timeout_for_method("tools/list"),
            Duration::from_secs(30)
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stdio_transport_sends_cancelled_notification_on_timeout() {
        let capture_path = std::env::temp_dir().join(format!(
            "mcp_timeout_cancel_{}_{}.log",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let script = format!("cat > \"{}\"", capture_path.display());
        let transport = StdioProcessTransport::spawn_with_sandbox(
            "/bin/sh",
            &["-c".to_string(), script],
            None,
            None,
        )
        .await
        .unwrap();

        let err = transport
            .request_with_timeout(
                "tools/call",
                Some(json!({"name": "slow"})),
                Duration::from_millis(40),
            )
            .await
            .expect_err("request must time out");
        assert!(err.to_string().contains("timed out"));

        // Give the child process a brief moment to flush redirected stdin to disk before shutdown.
        tokio::time::sleep(Duration::from_millis(50)).await;
        transport.shutdown();

        let captured = std::fs::read_to_string(&capture_path).unwrap_or_default();
        let _ = std::fs::remove_file(&capture_path);
        let lines: Vec<Value> = captured
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        assert!(
            lines.iter().any(|msg| {
                msg["method"] == "notifications/cancelled"
                    && msg["params"]["requestId"] == json!(1)
                    && msg["params"]["reason"] == "timeout"
            }),
            "expected notifications/cancelled in captured stdin, got: {:?}",
            lines
        );
    }
}
