use crate::config::PiertanovaConfig;
use anyhow::{Context, Result};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tracing::info;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

/// Managed llama-server child process.
pub struct LlamaServerProcess {
    child: Option<Child>,
    pid: Option<u32>,
    is_alive: Arc<AtomicBool>,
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
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        // llama-server is a console executable. Prevent Windows from opening
        // a console window when the GUI or daemon starts it in the background.
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let child = cmd
            .spawn()
            .with_context(|| format!("Failed to spawn llama-server: {}", server_exe.display()))?;

        let pid = child.id();
        let is_alive = Arc::new(AtomicBool::new(true));

        Ok(Self {
            child: Some(child),
            pid,
            is_alive,
        })
    }

    /// Internal test helper to construct a mock instance for unit and cross-crate testing without launching an executable.
    #[doc(hidden)]
    pub fn mock(pid: Option<u32>) -> Self {
        Self {
            child: None,
            pid,
            is_alive: Arc::new(AtomicBool::new(true)),
        }
    }

    /// Kill the server child process to immediately free 100% of GPU VRAM.
    /// Returns the elapsed duration in milliseconds.
    pub async fn kill(&mut self) -> Result<u64> {
        let start = Instant::now();
        if let Some(mut child) = self.child.take() {
            info!(
                "Stopping llama-server process (PID {:?}) to free VRAM...",
                self.pid
            );
            let _ = child.kill().await;
            let _ = child.wait().await;
            self.is_alive.store(false, Ordering::SeqCst);
            self.pid = None;
            let duration_ms = start.elapsed().as_millis() as u64;
            info!("llama-server stopped in {} ms. VRAM freed.", duration_ms);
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

    /// Retrieve the OS process ID if running.
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }
}

impl Drop for LlamaServerProcess {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.start_kill();
        }
    }
}

/// Centralized Process Registry singleton ensuring single ownership of the active
/// `llama-server.exe` instance between `InferenceEngine` and `SleepWakeController`.
pub struct ProcessRegistry {
    server_process: Arc<Mutex<Option<LlamaServerProcess>>>,
    is_generating: Arc<AtomicBool>,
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
            is_generating: Arc::new(AtomicBool::new(false)),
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

    /// Mark whether an inference generation / streaming operation is actively running.
    pub fn set_generating(&self, generating: bool) {
        self.is_generating.store(generating, Ordering::SeqCst);
        if generating {
            self.record_activity();
        }
    }

    /// Query whether an inference generation operation is actively running.
    pub fn is_generating(&self) -> bool {
        self.is_generating.load(Ordering::SeqCst)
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

        registry.set_generating(true);
        assert!(registry.is_generating());

        registry.set_generating(false);
        assert!(!registry.is_generating());

        let mut mock_process = LlamaServerProcess::mock(Some(12345));
        assert_eq!(mock_process.pid(), Some(12345));
        assert!(mock_process.is_alive());

        let kill_time = mock_process.kill().await.expect("kill succeeds");
        assert_eq!(kill_time, 0);
        assert!(!mock_process.is_alive());
        assert_eq!(mock_process.pid(), None);
    }

    #[test]
    fn test_process_registry_inactivity_tracking() {
        let registry = ProcessRegistry::new();
        let initial_inactivity = registry.elapsed_inactivity();
        assert!(initial_inactivity.as_millis() < 500);

        registry.record_activity();
        assert!(registry.last_activity_epoch_ms() > 0);
    }
}
