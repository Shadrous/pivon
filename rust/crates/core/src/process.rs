use crate::config::PiertanovaConfig;
use crate::native_diagnostics::{
    drain_output, runtime_diagnostic, DiagnosticPhase, NativeDiagnostic,
};
use anyhow::{Context, Result};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, Notify};
use tokio::task::JoinHandle;
use tracing::info;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

/// Managed llama-server child process.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ServerConfigIdentity {
    model_path: std::path::PathBuf,
    server_path: std::path::PathBuf,
    server_host: String,
    server_port: u16,
    gpu_layers: i32,
    context_length: usize,
}

impl ServerConfigIdentity {
    fn from_config(config: &PiertanovaConfig) -> Self {
        Self {
            model_path: config.resolve_model_path(),
            server_path: config.resolve_server_path(),
            server_host: config.server_host.clone(),
            server_port: config.server_port,
            gpu_layers: config.gpu_layers,
            context_length: config.context_length,
        }
    }
}

pub struct LlamaServerProcess {
    child: Option<Child>,
    pid: Option<u32>,
    is_alive: Arc<AtomicBool>,
    adopted: bool,
    identity: Option<ServerConfigIdentity>,
    diagnostic: Option<Arc<NativeDiagnostic>>,
    diagnostic_drains: Vec<JoinHandle<()>>,
    #[cfg(any(test, feature = "test-helpers"))]
    kill_started: Option<Arc<Notify>>,
    #[cfg(any(test, feature = "test-helpers"))]
    kill_release: Option<Arc<Notify>>,
    #[cfg(any(test, feature = "test-helpers"))]
    kill_error: Option<String>,
}

impl LlamaServerProcess {
    /// Launch llama-server.exe as a managed background child process.
    pub async fn spawn(config: &PiertanovaConfig) -> Result<Self> {
        let model_full_path = config.resolve_model_path();

        if !model_full_path.exists() {
            anyhow::bail!("Model file not found at: {}", model_full_path.display());
        }

        let server_exe = config.resolve_server_path();

        if !server_exe.exists() {
            anyhow::bail!(
                "llama-server executable not found at: {}",
                server_exe.display()
            );
        }

        let diagnostic = runtime_diagnostic()?;
        if let Some(diagnostic) = &diagnostic {
            diagnostic.claim_server_attempt()?;
            diagnostic.record_phase(DiagnosticPhase::AdmissionStarted)?;
            diagnostic.record_launch(
                None,
                &server_exe,
                &model_full_path,
                config.gpu_layers,
                config.context_length,
                &config.server_host,
                config.server_port,
            )?;
        }
        if let Err(error) = config.validate_gpu_admission() {
            if let Some(diagnostic) = &diagnostic {
                diagnostic.record_phase(DiagnosticPhase::AdmissionFailed)?;
            }
            return Err(error);
        }
        if let Some(diagnostic) = &diagnostic {
            diagnostic.record_phase(DiagnosticPhase::AdmissionPassed)?;
        }

        info!(
            "Spawning llama-server: {} -m {} -ngl {} -c {} --host {} --port {}",
            server_exe.display(),
            model_full_path.display(),
            config.gpu_layers,
            config.context_length,
            config.server_host,
            config.server_port
        );

        let mut cmd = Command::new(&server_exe);
        cmd.arg("-m")
            .arg(&model_full_path)
            .arg("-ngl")
            .arg(config.gpu_layers.to_string())
            .arg("-c")
            .arg(config.context_length.to_string())
            .arg("--host")
            .arg(&config.server_host)
            .arg("--port")
            .arg(config.server_port.to_string())
            .arg("--no-warmup")
            .stdin(Stdio::null())
            .stdout(if diagnostic.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stderr(if diagnostic.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .kill_on_drop(diagnostic.is_some());

        // llama-server is a console executable. Prevent Windows from opening
        // a console window when the GUI or daemon starts it in the background.
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(error) => {
                if let Some(diagnostic) = &diagnostic {
                    let _ = diagnostic.record_error("spawn");
                }
                return Err(error).with_context(|| {
                    format!("Failed to spawn llama-server: {}", server_exe.display())
                });
            }
        };

        let pid = child.id();
        let mut diagnostic_drains = Vec::new();
        if let Some(diagnostic) = &diagnostic {
            if let Some(stdout) = child.stdout.take() {
                diagnostic_drains.push(drain_output(stdout, diagnostic.clone(), "stdout"));
            }
            if let Some(stderr) = child.stderr.take() {
                diagnostic_drains.push(drain_output(stderr, diagnostic.clone(), "stderr"));
            }
        }
        let is_alive = Arc::new(AtomicBool::new(true));

        let mut process = Self {
            child: Some(child),
            pid,
            is_alive,
            adopted: false,
            identity: Some(ServerConfigIdentity::from_config(config)),
            diagnostic,
            diagnostic_drains,
            #[cfg(any(test, feature = "test-helpers"))]
            kill_started: None,
            #[cfg(any(test, feature = "test-helpers"))]
            kill_release: None,
            #[cfg(any(test, feature = "test-helpers"))]
            kill_error: None,
        };
        if let Some(diagnostic) = &process.diagnostic {
            if let Err(error) = diagnostic.record_launch(
                pid,
                &server_exe,
                &model_full_path,
                config.gpu_layers,
                config.context_length,
                &config.server_host,
                config.server_port,
            ) {
                return match process.kill().await {
                    Ok(_) => Err(error).context("failed to record spawned llama-server process; child was terminated and reaped"),
                    Err(cleanup_error) => Err(error).context(format!(
                        "failed to record spawned llama-server process; termination/reap also failed: {cleanup_error:#}"
                    )),
                };
            }
        }
        Ok(process)
    }

    /// Adopt an already-running configured llama-server process so the
    /// supervisor can control its lifecycle after a previous owner exited.
    pub async fn adopt_existing(config: &PiertanovaConfig) -> Result<Option<Self>> {
        let Some(pid) = find_configured_server_pid(config).await? else {
            return Ok(None);
        };

        info!(
            "Adopting existing llama-server process (PID {}) on {}:{}",
            pid, config.server_host, config.server_port
        );
        Ok(Some(Self {
            child: None,
            pid: Some(pid),
            is_alive: Arc::new(AtomicBool::new(true)),
            adopted: true,
            identity: Some(ServerConfigIdentity::from_config(config)),
            diagnostic: None,
            diagnostic_drains: Vec::new(),
            #[cfg(any(test, feature = "test-helpers"))]
            kill_started: None,
            #[cfg(any(test, feature = "test-helpers"))]
            kill_release: None,
            #[cfg(any(test, feature = "test-helpers"))]
            kill_error: None,
        }))
    }

    /// Internal test helper to construct a mock instance for unit and cross-crate testing without launching an executable.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn mock(pid: Option<u32>) -> Self {
        Self {
            child: None,
            pid,
            is_alive: Arc::new(AtomicBool::new(true)),
            adopted: false,
            identity: None,
            diagnostic: None,
            diagnostic_drains: Vec::new(),
            kill_started: None,
            kill_release: None,
            kill_error: None,
        }
    }

    /// Internal test helper for a process whose configured identity is known.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn mock_configured(config: &PiertanovaConfig, pid: Option<u32>) -> Self {
        let mut process = Self::mock(pid);
        process.identity = Some(ServerConfigIdentity::from_config(config));
        process
    }

    /// Internal test helper for pausing cleanup after ownership transfer.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn mock_blocking(
        pid: Option<u32>,
        kill_started: Arc<Notify>,
        kill_release: Arc<Notify>,
    ) -> Self {
        Self {
            child: None,
            pid,
            is_alive: Arc::new(AtomicBool::new(true)),
            adopted: false,
            identity: None,
            diagnostic: None,
            diagnostic_drains: Vec::new(),
            kill_started: Some(kill_started),
            kill_release: Some(kill_release),
            kill_error: None,
        }
    }

    /// Internal test helper for exercising a failed termination request.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn mock_failing(pid: Option<u32>, error: impl Into<String>) -> Self {
        Self {
            child: None,
            pid,
            is_alive: Arc::new(AtomicBool::new(true)),
            adopted: false,
            identity: None,
            diagnostic: None,
            diagnostic_drains: Vec::new(),
            kill_started: None,
            kill_release: None,
            kill_error: Some(error.into()),
        }
    }

    /// Kill the server child process and wait until the child has exited.
    /// Returns the elapsed duration in milliseconds.
    pub async fn kill(&mut self) -> Result<u64> {
        let start = Instant::now();
        #[cfg(any(test, feature = "test-helpers"))]
        {
            if let Some(error) = &self.kill_error {
                anyhow::bail!("{error}");
            }
            if let (Some(kill_started), Some(kill_release)) =
                (&self.kill_started, &self.kill_release)
            {
                kill_started.notify_waiters();
                kill_release.notified().await;
            }
        }
        if self.child.is_some() && self.is_alive() {
            info!(
                "Stopping llama-server process (PID {:?}) to free VRAM...",
                self.pid
            );
            let status = {
                let child = self.child.as_mut().expect("child presence was checked");
                child
                    .kill()
                    .await
                    .context("failed to terminate llama-server child process")?;
                child
                    .wait()
                    .await
                    .context("failed to reap llama-server child process")?
            };
            if let Some(diagnostic) = &self.diagnostic {
                let _ = diagnostic.record_exit(&status);
            }
            self.finish_diagnostic_drains().await;
            self.child.take();
            self.is_alive.store(false, Ordering::SeqCst);
            self.pid = None;
            let duration_ms = start.elapsed().as_millis() as u64;
            info!("llama-server stopped in {} ms.", duration_ms);
            Ok(duration_ms)
        } else if self.adopted {
            let pid = self
                .pid
                .ok_or_else(|| anyhow::anyhow!("adopted llama-server has no process ID"))?;
            if !self.refresh_alive().await {
                self.pid = None;
                return Ok(0);
            }
            terminate_adopted_process(pid).await?;
            if process_exists(pid).await? {
                anyhow::bail!(
                    "adopted llama-server process {pid} still exists after termination request"
                );
            }
            self.is_alive.store(false, Ordering::SeqCst);
            self.pid = None;
            let duration_ms = start.elapsed().as_millis() as u64;
            info!(
                "Adopted llama-server process {} stopped in {} ms.",
                pid, duration_ms
            );
            Ok(duration_ms)
        } else {
            self.is_alive.store(false, Ordering::SeqCst);
            self.pid = None;
            Ok(0)
        }
    }

    /// Check if the process is currently alive.
    pub fn is_alive(&self) -> bool {
        self.is_alive.load(Ordering::SeqCst)
    }

    pub(crate) fn diagnostic(&self) -> Option<Arc<NativeDiagnostic>> {
        self.diagnostic.clone()
    }

    async fn finish_diagnostic_drains(&mut self) {
        for mut drain in self.diagnostic_drains.drain(..) {
            if tokio::time::timeout(Duration::from_secs(2), &mut drain)
                .await
                .is_err()
            {
                drain.abort();
            }
        }
    }

    async fn refresh_alive(&mut self) -> bool {
        if !self.is_alive() {
            return false;
        }
        if self.child.is_some() {
            let status = self
                .child
                .as_mut()
                .expect("child presence was checked")
                .try_wait();
            match status {
                Ok(Some(status)) => {
                    if let Some(diagnostic) = &self.diagnostic {
                        let _ = diagnostic.record_exit(&status);
                    }
                    self.is_alive.store(false, Ordering::SeqCst);
                    self.pid = None;
                    self.finish_diagnostic_drains().await;
                    false
                }
                Ok(None) => true,
                Err(_) => {
                    if let Some(diagnostic) = &self.diagnostic {
                        let _ = diagnostic.record_error("cleanup");
                    }
                    self.is_alive.store(false, Ordering::SeqCst);
                    self.pid = None;
                    false
                }
            }
        } else if !self.adopted {
            self.is_alive()
        } else {
            let Some(pid) = self.pid else {
                self.is_alive.store(false, Ordering::SeqCst);
                return false;
            };
            let Some(identity) = self.identity.as_ref() else {
                return self.is_alive();
            };
            let alive = process_matches_identity(pid, identity).await;
            if !alive {
                self.is_alive.store(false, Ordering::SeqCst);
                self.pid = None;
            }
            alive
        }
    }

    /// Retrieve the OS process ID if running.
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    fn identity(&self) -> Option<&ServerConfigIdentity> {
        self.identity.as_ref()
    }
}

impl Drop for LlamaServerProcess {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.start_kill();
        }
    }
}

async fn find_configured_server_pid(config: &PiertanovaConfig) -> Result<Option<u32>> {
    #[cfg(windows)]
    {
        let output = tokio::process::Command::new("netstat")
            .args(["-ano", "-p", "tcp"])
            .creation_flags(0x08000000)
            .output()
            .await
            .context("failed to inspect listening TCP processes")?;
        if !output.status.success() {
            anyhow::bail!("netstat failed while locating llama-server");
        }

        let Some(pid) =
            parse_listening_pid(&String::from_utf8_lossy(&output.stdout), config.server_port)
        else {
            return Ok(None);
        };

        let expected_name = config
            .resolve_server_path()
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("llama-server.exe")
            .to_owned();
        let identity = ServerConfigIdentity::from_config(config);
        if !process_name(pid)
            .await?
            .as_deref()
            .is_some_and(|name| name.eq_ignore_ascii_case(&expected_name))
        {
            return Ok(None);
        }
        Ok(process_matches_identity(pid, &identity)
            .await
            .then_some(pid))
    }

    #[cfg(not(windows))]
    {
        let _ = config;
        Ok(None)
    }
}

#[cfg(windows)]
async fn process_name(pid: u32) -> Result<Option<String>> {
    let output = tokio::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .creation_flags(0x08000000)
        .output()
        .await
        .context("failed to inspect llama-server process")?;
    let first_field = String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| line.strip_prefix('"'))
        .and_then(|line| line.split('"').next())
        .map(str::to_owned);
    Ok(first_field)
}

#[cfg(windows)]
async fn process_executable_path(pid: u32) -> Result<Option<std::path::PathBuf>> {
    let filter = format!("ProcessId = {pid}");
    let output = tokio::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!(
                "(Get-CimInstance Win32_Process -Filter '{}' -ErrorAction SilentlyContinue).ExecutablePath",
                filter
            ),
        ])
        .creation_flags(0x08000000)
        .output()
        .await
        .context("failed to inspect llama-server executable path")?;
    if !output.status.success() {
        return Ok(None);
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok((!path.is_empty()).then(|| path.into()))
}

#[cfg(windows)]
fn parse_listening_pid(output: &str, port: u16) -> Option<u32> {
    output.lines().find_map(|line| {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() < 5
            || !fields[0].eq_ignore_ascii_case("TCP")
            || !fields[3].eq_ignore_ascii_case("LISTENING")
            || endpoint_port(fields[1]) != Some(port)
        {
            return None;
        }
        fields[4].parse().ok()
    })
}

#[cfg(windows)]
fn endpoint_port(endpoint: &str) -> Option<u16> {
    endpoint.rsplit_once(':')?.1.parse().ok()
}

async fn terminate_adopted_process(pid: u32) -> Result<()> {
    #[cfg(windows)]
    {
        let output = tokio::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(0x08000000)
            .output()
            .await
            .with_context(|| format!("failed to terminate adopted process {pid}"))?;
        if !output.status.success() {
            let details = String::from_utf8_lossy(&output.stderr);
            anyhow::bail!(
                "taskkill could not terminate adopted llama-server process {pid}: {}",
                details.trim()
            );
        }
        Ok(())
    }

    #[cfg(unix)]
    {
        let output = tokio::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .output()
            .await
            .with_context(|| format!("failed to terminate adopted process {pid}"))?;
        if !output.status.success() {
            let details = String::from_utf8_lossy(&output.stderr);
            anyhow::bail!(
                "kill could not terminate adopted llama-server process {pid}: {}",
                details.trim()
            );
        }
        Ok(())
    }

    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
        anyhow::bail!("adopted llama-server control is unsupported on this platform");
    }
}

#[cfg(windows)]
async fn process_exists(pid: u32) -> Result<bool> {
    Ok(process_name(pid).await?.is_some())
}

async fn process_matches_identity(pid: u32, identity: &ServerConfigIdentity) -> bool {
    #[cfg(windows)]
    {
        let Some(name) = process_name(pid).await.ok().flatten() else {
            return false;
        };
        let Some(expected_name) = identity
            .server_path
            .file_name()
            .and_then(|name| name.to_str())
        else {
            return false;
        };
        if !name.eq_ignore_ascii_case(expected_name) {
            return false;
        }
        let Some(actual_path) = process_executable_path(pid).await.ok().flatten() else {
            return false;
        };
        let expected_path = std::fs::canonicalize(&identity.server_path)
            .unwrap_or_else(|_| identity.server_path.clone());
        let actual_path = std::fs::canonicalize(actual_path).unwrap_or_default();
        if actual_path != expected_path {
            return false;
        }
        let Some(command_line) = process_command_line(pid).await.ok().flatten() else {
            return false;
        };
        command_line_matches_identity(&command_line, identity)
    }

    #[cfg(not(windows))]
    {
        let _ = identity;
        process_exists(pid).await.unwrap_or(false)
    }
}

#[cfg(windows)]
async fn process_command_line(pid: u32) -> Result<Option<String>> {
    let filter = format!("ProcessId = {pid}");
    let output = tokio::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!(
                "(Get-CimInstance Win32_Process -Filter '{}' -ErrorAction SilentlyContinue).CommandLine",
                filter
            ),
        ])
        .creation_flags(0x08000000)
        .output()
        .await
        .context("failed to inspect llama-server command line")?;
    if !output.status.success() {
        return Ok(None);
    }
    let command_line = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok((!command_line.is_empty()).then_some(command_line))
}

#[cfg(windows)]
fn command_line_matches_identity(command_line: &str, identity: &ServerConfigIdentity) -> bool {
    let args = split_windows_command_line(command_line);
    let lower_args: Vec<_> = args.iter().map(|arg| arg.to_ascii_lowercase()).collect();
    let value_after = |flag: &str| {
        lower_args
            .iter()
            .position(|arg| arg == flag)
            .and_then(|index| lower_args.get(index + 1))
    };
    value_after("-m").is_some_and(|value| same_path_text(value, &identity.model_path))
        && value_after("-ngl").is_some_and(|value| value == &identity.gpu_layers.to_string())
        && value_after("-c").is_some_and(|value| value == &identity.context_length.to_string())
        && value_after("--host")
            .is_some_and(|value| value == &identity.server_host.to_ascii_lowercase())
        && value_after("--port").is_some_and(|value| value == &identity.server_port.to_string())
}

#[cfg(windows)]
fn same_path_text(actual: &str, expected: &std::path::Path) -> bool {
    let actual = std::fs::canonicalize(actual).unwrap_or_else(|_| std::path::PathBuf::from(actual));
    let expected = std::fs::canonicalize(expected).unwrap_or_else(|_| expected.to_path_buf());
    actual
        .to_string_lossy()
        .eq_ignore_ascii_case(&expected.to_string_lossy())
}

#[cfg(windows)]
fn split_windows_command_line(command_line: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for character in command_line.chars() {
        match character {
            '"' => quoted = !quoted,
            character if character.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            character => current.push(character),
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}

#[cfg(unix)]
async fn process_exists(pid: u32) -> Result<bool> {
    let output = tokio::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .output()
        .await
        .with_context(|| format!("failed to inspect process {pid}"))?;
    Ok(output.status.success())
}

#[cfg(not(any(windows, unix)))]
async fn process_exists(_pid: u32) -> Result<bool> {
    Ok(false)
}

async fn is_healthy(client: &reqwest::Client, config: &PiertanovaConfig) -> bool {
    client
        .get(format!(
            "http://{}:{}/health",
            config.server_host, config.server_port
        ))
        .send()
        .await
        .is_ok_and(|response| response.status().is_success())
}

async fn wait_for_health(
    client: &reqwest::Client,
    config: &PiertanovaConfig,
    timeout: Duration,
    interval: Duration,
) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if is_healthy(client, config).await {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(interval).await;
    }
}

/// Lifecycle state of the configured inference server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleState {
    Unloaded,
    Loading,
    Ready,
    Unloading,
    Failed,
}

impl LifecycleState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unloaded => "unloaded",
            Self::Loading => "loading",
            Self::Ready => "ready",
            Self::Unloading => "unloading",
            Self::Failed => "failed",
        }
    }

    fn as_u8(self) -> u8 {
        match self {
            Self::Unloaded => 0,
            Self::Loading => 1,
            Self::Ready => 2,
            Self::Unloading => 3,
            Self::Failed => 4,
        }
    }

    fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Loading,
            2 => Self::Ready,
            3 => Self::Unloading,
            4 => Self::Failed,
            _ => Self::Unloaded,
        }
    }
}

struct LifecycleInner {
    state: LifecycleState,
    last_error: Option<String>,
    active_config: Option<ServerConfigIdentity>,
}

/// A counted RAII lease for foreground, scheduled, or summarization inference.
#[derive(Debug)]
pub struct InferenceLease {
    active_leases: Arc<AtomicUsize>,
    lease_notify: Arc<Notify>,
}

impl Drop for InferenceLease {
    fn drop(&mut self) {
        self.active_leases.fetch_sub(1, Ordering::SeqCst);
        self.lease_notify.notify_waiters();
    }
}

/// Centralized Process Registry singleton ensuring single ownership of the active
/// `llama-server.exe` instance between `InferenceEngine` and `SleepWakeController`.
pub struct ProcessRegistry {
    server_process: Arc<Mutex<Option<LlamaServerProcess>>>,
    active_leases: Arc<AtomicUsize>,
    lease_notify: Arc<Notify>,
    lifecycle: Arc<Mutex<LifecycleInner>>,
    lifecycle_state: Arc<AtomicU8>,
    lifecycle_notify: Arc<Notify>,
    last_activity_epoch_ms: Arc<AtomicI64>,
}

static GLOBAL_PROCESS_REGISTRY: OnceLock<ProcessRegistry> = OnceLock::new();

impl ProcessRegistry {
    /// Create a new isolated instance (used internally and for unit testing).
    pub fn new() -> Self {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);

        Self {
            server_process: Arc::new(Mutex::new(None)),
            active_leases: Arc::new(AtomicUsize::new(0)),
            lease_notify: Arc::new(Notify::new()),
            lifecycle: Arc::new(Mutex::new(LifecycleInner {
                state: LifecycleState::Unloaded,
                last_error: None,
                active_config: None,
            })),
            lifecycle_state: Arc::new(AtomicU8::new(LifecycleState::Unloaded.as_u8())),
            lifecycle_notify: Arc::new(Notify::new()),
            last_activity_epoch_ms: Arc::new(AtomicI64::new(now_ms)),
        }
    }

    /// Access the global shared singleton.
    pub fn global() -> &'static ProcessRegistry {
        GLOBAL_PROCESS_REGISTRY.get_or_init(Self::new)
    }

    /// Access the shared mutex protecting the underlying process handle.
    pub fn get_server_process(&self) -> Arc<Mutex<Option<LlamaServerProcess>>> {
        self.server_process.clone()
    }

    pub fn lifecycle_state(&self) -> LifecycleState {
        LifecycleState::from_u8(self.lifecycle_state.load(Ordering::SeqCst))
    }

    pub fn lifecycle_error(&self) -> Option<String> {
        self.lifecycle
            .try_lock()
            .ok()
            .and_then(|inner| inner.last_error.clone())
    }

    pub fn active_lease_count(&self) -> usize {
        self.active_leases.load(Ordering::SeqCst)
    }

    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub async fn mark_ready_for_test(&self) {
        let process_slot = self.get_server_process();
        let mut process = process_slot.lock().await;
        if process.is_none() {
            *process = Some(LlamaServerProcess::mock(Some(1)));
        }
        self.set_lifecycle_state(LifecycleState::Ready, None).await;
    }

    /// Acquire one inference lease. The lifecycle mutex makes the state check
    /// and lease increment one admission operation, so unload cannot race it.
    pub async fn acquire_inference_lease(&self) -> Result<InferenceLease> {
        {
            let inner = self.lifecycle.lock().await;
            if inner.state != LifecycleState::Ready {
                anyhow::bail!(
                    "inference is unavailable while server lifecycle is {}",
                    inner.state.as_str()
                );
            }
        }
        if !self.has_live_process().await {
            let mut inner = self.lifecycle.lock().await;
            if inner.state == LifecycleState::Ready {
                inner.state = LifecycleState::Failed;
                inner.last_error =
                    Some("configured llama-server process is no longer alive".to_string());
                self.lifecycle_state
                    .store(LifecycleState::Failed.as_u8(), Ordering::SeqCst);
                self.lifecycle_notify.notify_waiters();
            }
            anyhow::bail!(
                "inference is unavailable because the configured llama-server process is not alive"
            );
        }

        let inner = self.lifecycle.lock().await;
        if inner.state != LifecycleState::Ready {
            anyhow::bail!(
                "inference is unavailable while server lifecycle is {}",
                inner.state.as_str()
            );
        }
        self.active_leases.fetch_add(1, Ordering::SeqCst);
        self.record_activity();
        Ok(InferenceLease {
            active_leases: self.active_leases.clone(),
            lease_notify: self.lease_notify.clone(),
        })
    }

    pub fn is_generating(&self) -> bool {
        self.active_lease_count() > 0
    }

    /// Ensure the configured server is healthy and represented by the registry.
    /// Concurrent callers wait for the one owner performing startup.
    pub async fn ensure_server_ready(
        &self,
        config: &PiertanovaConfig,
        client: &reqwest::Client,
    ) -> Result<u64> {
        let desired_identity = ServerConfigIdentity::from_config(config);
        loop {
            let notified = self.lifecycle_notify.notified();
            let claim = {
                let mut inner = self.lifecycle.lock().await;
                match inner.state {
                    LifecycleState::Loading | LifecycleState::Unloading => None,
                    LifecycleState::Ready
                        if inner.active_config.as_ref() == Some(&desired_identity) =>
                    {
                        Some(false)
                    }
                    LifecycleState::Ready => {
                        if self.active_lease_count() > 0 {
                            anyhow::bail!(
                                "cannot replace the inference server while {} inference lease(s) are active",
                                self.active_lease_count()
                            );
                        }
                        inner.state = LifecycleState::Loading;
                        inner.active_config = None;
                        inner.last_error = None;
                        self.lifecycle_state
                            .store(LifecycleState::Loading.as_u8(), Ordering::SeqCst);
                        Some(true)
                    }
                    LifecycleState::Unloaded | LifecycleState::Failed => {
                        inner.state = LifecycleState::Loading;
                        inner.active_config = None;
                        inner.last_error = None;
                        self.lifecycle_state
                            .store(LifecycleState::Loading.as_u8(), Ordering::SeqCst);
                        Some(true)
                    }
                }
            };

            let Some(owns_transition) = claim else {
                notified.await;
                continue;
            };

            if !owns_transition {
                let healthy = is_healthy(client, config).await;
                let registered = self.has_live_process().await;
                if healthy && registered {
                    return Ok(0);
                }

                let mut inner = self.lifecycle.lock().await;
                if inner.state == LifecycleState::Ready {
                    inner.state = LifecycleState::Loading;
                    inner.active_config = None;
                    inner.last_error = None;
                    self.lifecycle_state
                        .store(LifecycleState::Loading.as_u8(), Ordering::SeqCst);
                } else {
                    continue;
                }
            }

            let mut transition = LifecycleTransitionGuard::new(
                self.lifecycle.clone(),
                self.lifecycle_state.clone(),
                self.lifecycle_notify.clone(),
            );
            let started = Instant::now();
            let result = self.start_server(config, client).await;
            match result {
                Ok(()) => {
                    self.set_lifecycle_state(LifecycleState::Ready, None).await;
                    transition.commit();
                    return Ok(started.elapsed().as_millis() as u64);
                }
                Err(error) => {
                    self.set_lifecycle_state(LifecycleState::Failed, Some(error.to_string()))
                        .await;
                    transition.commit();
                    return Err(error);
                }
            }
        }
    }

    async fn start_server(
        &self,
        config: &PiertanovaConfig,
        client: &reqwest::Client,
    ) -> Result<()> {
        if is_healthy(client, config).await && self.ensure_server_registered(config).await? {
            return Ok(());
        }

        if let Some(mut stale) = self.take_server_process().await {
            if let Err(error) = stale.kill().await {
                if stale.is_alive() {
                    let mut guard = self.server_process.lock().await;
                    *guard = Some(stale);
                }
                return Err(error.context("failed to replace the existing llama-server"));
            }
        }

        let process = LlamaServerProcess::spawn(config).await?;
        if !wait_for_health(
            client,
            config,
            Duration::from_secs(45),
            Duration::from_millis(500),
        )
        .await
        {
            let mut process = process;
            let _ = process.kill().await;
            anyhow::bail!("llama-server failed to become ready within timeout");
        }
        if !process.is_alive() {
            anyhow::bail!("llama-server exited before becoming ready");
        }
        if let Some(diagnostic) = process.diagnostic() {
            if let Err(error) = diagnostic.record_phase(DiagnosticPhase::ServerReady) {
                let mut process = process;
                let _ = process.kill().await;
                return Err(error).context("failed to record llama-server readiness");
            }
        }
        let mut guard = self.server_process.lock().await;
        *guard = Some(process);
        drop(guard);
        let mut inner = self.lifecycle.lock().await;
        inner.active_config = Some(ServerConfigIdentity::from_config(config));
        Ok(())
    }

    /// Atomically exclude lifecycle changes from active inference and unload.
    pub async fn unload_server(&self) -> Result<u64> {
        loop {
            let notified = self.lifecycle_notify.notified();
            let should_wait = {
                let mut inner = self.lifecycle.lock().await;
                if self.active_lease_count() > 0 {
                    anyhow::bail!(
                        "cannot unload while {} inference lease(s) are active",
                        self.active_lease_count()
                    );
                }
                match inner.state {
                    LifecycleState::Loading | LifecycleState::Unloading => true,
                    LifecycleState::Unloaded => return Ok(0),
                    LifecycleState::Ready | LifecycleState::Failed => {
                        inner.state = LifecycleState::Unloading;
                        inner.last_error = None;
                        self.lifecycle_state
                            .store(LifecycleState::Unloading.as_u8(), Ordering::SeqCst);
                        false
                    }
                }
            };
            if should_wait {
                notified.await;
                continue;
            }

            let mut transition = LifecycleTransitionGuard::new(
                self.lifecycle.clone(),
                self.lifecycle_state.clone(),
                self.lifecycle_notify.clone(),
            );
            let start = Instant::now();
            let Some(process) = self.take_server_process().await else {
                self.set_lifecycle_state(LifecycleState::Unloaded, None)
                    .await;
                transition.commit();
                return Ok(start.elapsed().as_millis() as u64);
            };

            let cleanup = tokio::spawn(finish_unload(
                self.server_process.clone(),
                self.lifecycle.clone(),
                self.lifecycle_state.clone(),
                self.lifecycle_notify.clone(),
                process,
                start,
            ));
            transition.commit();
            return match cleanup.await {
                Ok(result) => result,
                Err(error) => {
                    let error = anyhow::anyhow!("unload cleanup task failed: {error}");
                    self.set_lifecycle_state(LifecycleState::Failed, Some(error.to_string()))
                        .await;
                    Err(error)
                }
            };
        }
    }

    async fn take_server_process(&self) -> Option<LlamaServerProcess> {
        self.server_process.lock().await.take()
    }

    async fn has_live_process(&self) -> bool {
        let mut guard = self.server_process.lock().await;
        match guard.as_mut() {
            Some(process) => process.refresh_alive().await,
            None => false,
        }
    }

    async fn set_lifecycle_state(&self, state: LifecycleState, error: Option<String>) {
        publish_lifecycle_state(
            self.lifecycle.clone(),
            self.lifecycle_state.clone(),
            self.lifecycle_notify.clone(),
            state,
            error,
        )
        .await;
    }

    /// Adopt a configured server that is already listening on its API port.
    ///
    /// Returns `true` when the registry has a live controllable server after
    /// this call. A healthy HTTP endpoint alone is not sufficient because the
    /// sleep path must be able to terminate the backing process.
    pub async fn ensure_server_registered(&self, config: &PiertanovaConfig) -> Result<bool> {
        let desired_identity = ServerConfigIdentity::from_config(config);
        {
            let mut guard = self.server_process.lock().await;
            if let Some(process) = guard.as_mut() {
                if process.refresh_alive().await && process.identity() == Some(&desired_identity) {
                    drop(guard);
                    let mut inner = self.lifecycle.lock().await;
                    inner.active_config = Some(desired_identity);
                    return Ok(true);
                }
            }
        }

        let Some(process) = LlamaServerProcess::adopt_existing(config).await? else {
            if self.lifecycle_state() == LifecycleState::Ready {
                self.set_lifecycle_state(
                    LifecycleState::Failed,
                    Some("configured llama-server process is no longer alive".to_string()),
                )
                .await;
            }
            return Ok(false);
        };

        let mut guard = self.server_process.lock().await;
        if guard.as_ref().is_none_or(|existing| !existing.is_alive()) {
            *guard = Some(process);
        }
        drop(guard);
        let mut inner = self.lifecycle.lock().await;
        inner.active_config = Some(desired_identity);
        drop(inner);
        self.set_lifecycle_state(LifecycleState::Ready, None).await;
        Ok(true)
    }

    /// Update the timestamp of the latest user / inference activity.
    pub fn record_activity(&self) {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        self.last_activity_epoch_ms.store(now_ms, Ordering::SeqCst);
    }

    /// Retrieve the epoch milliseconds of the last recorded activity.
    pub fn last_activity_epoch_ms(&self) -> i64 {
        self.last_activity_epoch_ms.load(Ordering::SeqCst)
    }

    /// Calculate the elapsed duration since the last activity.
    pub fn elapsed_inactivity(&self) -> Duration {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let last_ms = self.last_activity_epoch_ms();
        let diff = now_ms.saturating_sub(last_ms);
        Duration::from_millis(diff.max(0) as u64)
    }
}

struct LifecycleTransitionGuard {
    lifecycle: Arc<Mutex<LifecycleInner>>,
    lifecycle_state: Arc<AtomicU8>,
    lifecycle_notify: Arc<Notify>,
    committed: bool,
}

impl LifecycleTransitionGuard {
    fn new(
        lifecycle: Arc<Mutex<LifecycleInner>>,
        lifecycle_state: Arc<AtomicU8>,
        lifecycle_notify: Arc<Notify>,
    ) -> Self {
        Self {
            lifecycle,
            lifecycle_state,
            lifecycle_notify,
            committed: false,
        }
    }

    fn commit(&mut self) {
        self.committed = true;
    }
}

impl Drop for LifecycleTransitionGuard {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let lifecycle = self.lifecycle.clone();
        let lifecycle_state = self.lifecycle_state.clone();
        let lifecycle_notify = self.lifecycle_notify.clone();
        self.lifecycle_state
            .store(LifecycleState::Failed.as_u8(), Ordering::SeqCst);
        self.lifecycle_notify.notify_waiters();

        if !try_mark_cancelled_transition(&lifecycle, &lifecycle_notify) {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let mut inner = lifecycle.lock().await;
                    if matches!(
                        inner.state,
                        LifecycleState::Loading | LifecycleState::Unloading
                    ) {
                        inner.state = LifecycleState::Failed;
                        inner.last_error = Some("lifecycle transition was cancelled".to_string());
                        lifecycle_state.store(LifecycleState::Failed.as_u8(), Ordering::SeqCst);
                    }
                    lifecycle_notify.notify_waiters();
                });
            }
        }
    }
}

fn try_mark_cancelled_transition(
    lifecycle: &Arc<Mutex<LifecycleInner>>,
    lifecycle_notify: &Notify,
) -> bool {
    let Ok(mut inner) = lifecycle.try_lock() else {
        return false;
    };
    if matches!(
        inner.state,
        LifecycleState::Loading | LifecycleState::Unloading
    ) {
        inner.state = LifecycleState::Failed;
        inner.last_error = Some("lifecycle transition was cancelled".to_string());
    }
    lifecycle_notify.notify_waiters();
    true
}

async fn finish_unload(
    server_process: Arc<Mutex<Option<LlamaServerProcess>>>,
    lifecycle: Arc<Mutex<LifecycleInner>>,
    lifecycle_state: Arc<AtomicU8>,
    lifecycle_notify: Arc<Notify>,
    mut process: LlamaServerProcess,
    start: Instant,
) -> Result<u64> {
    match process.kill().await {
        Ok(kill_ms) => {
            publish_lifecycle_state(
                lifecycle,
                lifecycle_state,
                lifecycle_notify,
                LifecycleState::Unloaded,
                None,
            )
            .await;
            Ok(start.elapsed().as_millis().max(kill_ms as u128) as u64)
        }
        Err(error) => {
            if process.is_alive() {
                let mut guard = server_process.lock().await;
                *guard = Some(process);
            }
            let message = error.to_string();
            publish_lifecycle_state(
                lifecycle,
                lifecycle_state,
                lifecycle_notify,
                LifecycleState::Failed,
                Some(message),
            )
            .await;
            Err(error.context("failed to unload llama-server"))
        }
    }
}

async fn publish_lifecycle_state(
    lifecycle: Arc<Mutex<LifecycleInner>>,
    lifecycle_state: Arc<AtomicU8>,
    lifecycle_notify: Arc<Notify>,
    state: LifecycleState,
    error: Option<String>,
) {
    let mut inner = lifecycle.lock().await;
    inner.state = state;
    inner.last_error = error;
    if state == LifecycleState::Unloaded {
        inner.active_config = None;
    }
    lifecycle_state.store(state.as_u8(), Ordering::SeqCst);
    lifecycle_notify.notify_waiters();
}

impl Default for ProcessRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_process_registry_lifecycle() {
        let registry = ProcessRegistry::new();
        assert!(!registry.is_generating());

        let error = registry.acquire_inference_lease().await.unwrap_err();
        assert!(error.to_string().contains("unloaded"));

        {
            let mut state = registry.lifecycle.lock().await;
            state.state = LifecycleState::Ready;
            registry
                .lifecycle_state
                .store(LifecycleState::Ready.as_u8(), Ordering::SeqCst);
        }
        *registry.get_server_process().lock().await = Some(LlamaServerProcess::mock(Some(12345)));
        let lease = registry
            .acquire_inference_lease()
            .await
            .expect("ready registry accepts inference");
        assert!(registry.is_generating());
        assert_eq!(registry.active_lease_count(), 1);
        drop(lease);
        assert!(!registry.is_generating());

        let mut mock_process = LlamaServerProcess::mock(Some(12345));
        assert_eq!(mock_process.pid(), Some(12345));
        assert!(mock_process.is_alive());

        let kill_time = mock_process.kill().await.expect("kill succeeds");
        assert_eq!(kill_time, 0);
        assert!(!mock_process.is_alive());
        assert_eq!(mock_process.pid(), None);
    }

    #[tokio::test]
    async fn ready_state_with_exited_child_is_not_admitted() {
        let registry = ProcessRegistry::new();
        {
            let mut state = registry.lifecycle.lock().await;
            state.state = LifecycleState::Ready;
            registry
                .lifecycle_state
                .store(LifecycleState::Ready.as_u8(), Ordering::SeqCst);
        }

        let error = registry
            .acquire_inference_lease()
            .await
            .expect_err("ready without an owned process must not admit inference");
        assert!(error.to_string().contains("process is not alive"));
        assert_eq!(registry.lifecycle_state(), LifecycleState::Failed);
    }

    #[tokio::test]
    async fn actual_child_exit_is_observed_before_admission() {
        #[cfg(windows)]
        let child = Command::new("cmd")
            .args(["/C", "exit", "0"])
            .spawn()
            .expect("spawn disposable Windows child");
        #[cfg(unix)]
        let child = Command::new("sh")
            .args(["-c", "exit 0"])
            .spawn()
            .expect("spawn disposable POSIX child");

        let mut process = LlamaServerProcess {
            pid: child.id(),
            child: Some(child),
            is_alive: Arc::new(AtomicBool::new(true)),
            adopted: false,
            identity: None,
            diagnostic: None,
            diagnostic_drains: Vec::new(),
            kill_started: None,
            kill_release: None,
            kill_error: None,
        };
        process
            .child
            .as_mut()
            .expect("managed child")
            .wait()
            .await
            .expect("reap disposable child");
        assert!(!process.refresh_alive().await);
        assert!(!process.is_alive());
        assert_eq!(process.pid(), None);
    }

    #[tokio::test]
    async fn active_lease_blocks_idle_model_replacement() {
        let registry = ProcessRegistry::new();
        let current = PiertanovaConfig::default();
        let mut replacement = current.clone();
        replacement.model_file = "replacement.gguf".to_string();
        *registry.get_server_process().lock().await =
            Some(LlamaServerProcess::mock_configured(&current, Some(12345)));
        {
            let mut state = registry.lifecycle.lock().await;
            state.state = LifecycleState::Ready;
            state.active_config = Some(ServerConfigIdentity::from_config(&current));
            registry
                .lifecycle_state
                .store(LifecycleState::Ready.as_u8(), Ordering::SeqCst);
        }
        let lease = registry
            .acquire_inference_lease()
            .await
            .expect("configured live process is admitted");
        let client = reqwest::Client::new();
        let error = registry
            .ensure_server_ready(&replacement, &client)
            .await
            .expect_err("replacement must wait for the active lease");
        assert!(error.to_string().contains("active"));
        assert_eq!(registry.lifecycle_state(), LifecycleState::Ready);
        drop(lease);
    }

    #[cfg(windows)]
    #[test]
    fn adopted_identity_rejects_pid_reuse_with_different_arguments() {
        let config = PiertanovaConfig {
            model_path: std::path::PathBuf::from(r"C:\models"),
            model_file: "model.gguf".to_string(),
            server_path: std::path::PathBuf::from(r"C:\llama\llama-server.exe"),
            gpu_layers: 24,
            context_length: 8192,
            ..PiertanovaConfig::default()
        };
        let identity = ServerConfigIdentity::from_config(&config);
        let matching = r#""C:\llama\llama-server.exe" -m "C:\models\model.gguf" -ngl 24 -c 8192 --host 127.0.0.1 --port 8080"#;
        let reused = r#""C:\llama\llama-server.exe" -m "C:\models\other.gguf" -ngl 24 -c 8192 --host 127.0.0.1 --port 8080"#;

        assert!(command_line_matches_identity(matching, &identity));
        assert!(!command_line_matches_identity(reused, &identity));
    }

    #[tokio::test]
    async fn test_nested_leases_block_unload_until_all_drop() {
        let registry = ProcessRegistry::new();
        registry.mark_ready_for_test().await;
        let first = registry
            .acquire_inference_lease()
            .await
            .expect("first lease is admitted");
        let second = registry
            .acquire_inference_lease()
            .await
            .expect("nested lease is admitted");
        assert_eq!(registry.active_lease_count(), 2);
        assert!(registry.unload_server().await.is_err());

        drop(first);
        assert_eq!(registry.active_lease_count(), 1);
        assert!(registry.unload_server().await.is_err());
        drop(second);
        assert_eq!(registry.active_lease_count(), 0);
        registry
            .unload_server()
            .await
            .expect("unload after leases drop");
        assert_eq!(registry.lifecycle_state(), LifecycleState::Unloaded);
    }

    #[tokio::test]
    async fn cancelled_unload_waiting_for_process_lock_recovers() {
        let registry = Arc::new(ProcessRegistry::new());
        registry.mark_ready_for_test().await;
        let process_slot = registry.get_server_process();
        let mut process_guard = process_slot.lock().await;
        *process_guard = Some(LlamaServerProcess::mock(Some(12345)));

        let unload = {
            let registry = registry.clone();
            tokio::spawn(async move { registry.unload_server().await })
        };
        tokio::task::yield_now().await;
        assert_eq!(registry.lifecycle_state(), LifecycleState::Unloading);

        unload.abort();
        let _ = unload.await;
        assert_eq!(registry.lifecycle_state(), LifecycleState::Failed);
        drop(process_guard);

        registry
            .unload_server()
            .await
            .expect("a later unload completes after cancellation");
        assert_eq!(registry.lifecycle_state(), LifecycleState::Unloaded);
        assert!(process_slot.lock().await.is_none());
    }

    #[tokio::test]
    async fn cancelled_unload_after_transfer_keeps_owned_cleanup_running() {
        let registry = Arc::new(ProcessRegistry::new());
        registry.mark_ready_for_test().await;
        let kill_started = Arc::new(Notify::new());
        let kill_release = Arc::new(Notify::new());
        *registry.get_server_process().lock().await = Some(LlamaServerProcess::mock_blocking(
            Some(12345),
            kill_started.clone(),
            kill_release.clone(),
        ));

        let started = kill_started.notified();
        let unload = {
            let registry = registry.clone();
            tokio::spawn(async move { registry.unload_server().await })
        };
        started.await;
        assert_eq!(registry.lifecycle_state(), LifecycleState::Unloading);
        unload.abort();
        let _ = unload.await;

        let completed = registry.lifecycle_notify.notified();
        kill_release.notify_waiters();
        completed.await;
        assert_eq!(registry.lifecycle_state(), LifecycleState::Unloaded);
        assert!(registry.get_server_process().lock().await.is_none());
    }

    #[tokio::test]
    async fn simultaneous_unloads_share_one_cleanup_owner() {
        let registry = Arc::new(ProcessRegistry::new());
        registry.mark_ready_for_test().await;
        let kill_started = Arc::new(Notify::new());
        let kill_release = Arc::new(Notify::new());
        *registry.get_server_process().lock().await = Some(LlamaServerProcess::mock_blocking(
            Some(12345),
            kill_started.clone(),
            kill_release.clone(),
        ));

        let first = {
            let registry = registry.clone();
            tokio::spawn(async move { registry.unload_server().await })
        };
        kill_started.notified().await;
        let second = {
            let registry = registry.clone();
            tokio::spawn(async move { registry.unload_server().await })
        };
        tokio::task::yield_now().await;
        kill_release.notify_waiters();

        assert!(first.await.unwrap().is_ok());
        assert!(second.await.unwrap().is_ok());
        assert_eq!(registry.lifecycle_state(), LifecycleState::Unloaded);
    }

    #[tokio::test]
    async fn failed_unload_restores_live_process_and_reports_failure() {
        let registry = ProcessRegistry::new();
        registry.mark_ready_for_test().await;
        *registry.get_server_process().lock().await = Some(LlamaServerProcess::mock_failing(
            Some(12345),
            "injected termination failure",
        ));

        let error = registry
            .unload_server()
            .await
            .expect_err("termination failure must reach the caller");
        assert!(format!("{error:#}").contains("injected termination failure"));
        assert_eq!(registry.lifecycle_state(), LifecycleState::Failed);
        assert!(registry
            .lifecycle_error()
            .is_some_and(|error| error.contains("injected termination failure")));
        assert!(registry
            .get_server_process()
            .lock()
            .await
            .as_ref()
            .is_some_and(LlamaServerProcess::is_alive));
    }

    #[test]
    fn test_process_registry_inactivity_tracking() {
        let registry = ProcessRegistry::new();
        let initial_inactivity = registry.elapsed_inactivity();
        assert!(initial_inactivity.as_millis() < 500);

        registry.record_activity();
        assert!(registry.last_activity_epoch_ms() > 0);
    }

    #[cfg(windows)]
    #[test]
    fn test_parse_listening_pid_only_matches_requested_port() {
        let netstat = concat!(
            "  TCP    127.0.0.1:8080       0.0.0.0:0       LISTENING       1234\n",
            "  TCP    127.0.0.1:8888       0.0.0.0:0       LISTENING       5678\n",
        );

        assert_eq!(parse_listening_pid(netstat, 8080), Some(1234));
        assert_eq!(parse_listening_pid(netstat, 9090), None);
    }

    #[cfg(windows)]
    #[test]
    fn test_endpoint_port_supports_ipv4_and_ipv6_listeners() {
        assert_eq!(endpoint_port("127.0.0.1:8080"), Some(8080));
        assert_eq!(endpoint_port("[::]:8080"), Some(8080));
        assert_eq!(endpoint_port("127.0.0.1:invalid"), None);
    }
}
