//! Process-owned lifecycle for the optional, bundled SearXNG search service.
//!
//! The GUI and CLI share one supervisor. Setup reads only inspect this owner;
//! they never adopt a listener or launch a process.

use crate::config::{user_profile_root, PivonConfig};
use anyhow::{anyhow, Context, Result};
use pivon_tools::shell::ProcessContainment;
use pivon_tools::ToolExecutionPolicy;
use reqwest::{Client, Response};
use serde::Serialize;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, Notify};
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const DEFAULT_PORT: u16 = 8888;
const EXPECTED_INSTANCE_PREFIX: &str = "Pivon-";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(18);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
const STOP_TIMEOUT: Duration = Duration::from_secs(3);
const RETRY_INITIAL: Duration = Duration::from_secs(2);
const RETRY_MAX: Duration = Duration::from_secs(30);
const MONITOR_INTERVAL: Duration = Duration::from_secs(1);
const POLL_INTERVAL: Duration = Duration::from_millis(150);
const HEALTH_BODY_LIMIT: usize = 1024;
const CONFIG_BODY_LIMIT: usize = 1024 * 1024;
const STDERR_CAPTURE_LIMIT: usize = 4 * 1024;

static GLOBAL_MANAGER: OnceLock<Arc<SearxngManager>> = OnceLock::new();

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum SearxngState {
    Stopped,
    Starting,
    Ready,
    Failed,
    Conflict,
    MissingRuntime,
    BlockedOffline,
}

impl SearxngState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Starting => "starting",
            Self::Ready => "ready",
            Self::Failed => "failed",
            Self::Conflict => "conflict",
            Self::MissingRuntime => "missingRuntime",
            Self::BlockedOffline => "blockedOffline",
        }
    }
}

/// Truthful process, installation, and readiness state for the managed service.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SearxngStatus {
    pub state: SearxngState,
    pub endpoint: String,
    pub installed: bool,
    pub running: Option<bool>,
    pub ready: Option<bool>,
    pub detail: Option<String>,
}

impl SearxngStatus {
    fn new(
        state: SearxngState,
        endpoint: String,
        installed: bool,
        running: Option<bool>,
        ready: Option<bool>,
        detail: Option<String>,
    ) -> Self {
        Self {
            state,
            endpoint,
            installed,
            running,
            ready,
            detail,
        }
    }
}

#[derive(Debug, Clone)]
struct RuntimePaths {
    app_dir: PathBuf,
    python: PathBuf,
    runner: PathBuf,
    settings_template: PathBuf,
    private_settings_dir: PathBuf,
}

impl RuntimePaths {
    fn discover() -> Self {
        // The packaged executable and bundled runtime share one app root.
        // Never walk up to a repository ancestor or use compile-time source
        // paths: a missing bundle must remain MissingRuntime in every build.
        let root = std::env::current_exe()
            .ok()
            .and_then(|executable| executable.parent().map(Path::to_path_buf))
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| std::env::temp_dir().join("pivon-missing-app-root"));
        Self::for_root(root, user_profile_root().join("searxng"))
    }

    fn for_root(root: PathBuf, private_settings_dir: PathBuf) -> Self {
        let searxng_dir = root.join("bin").join("searxng");
        let app_dir = searxng_dir.join("app");
        let python = if cfg!(windows) {
            searxng_dir.join("python").join("python.exe")
        } else {
            searxng_dir.join("python").join("bin").join("python3")
        };
        Self {
            python,
            runner: app_dir.join("run_server.py"),
            settings_template: app_dir.join("settings.yml"),
            app_dir,
            private_settings_dir,
        }
    }

    fn installed(&self) -> bool {
        self.python.is_file() && self.runner.is_file() && self.settings_template.is_file()
    }
}

trait ChildLauncher: Send + Sync {
    fn spawn(
        &self,
        paths: &RuntimePaths,
        port: u16,
        settings: &PrivateSettings,
        readiness_token: &str,
    ) -> Result<(Child, Option<ProcessContainment>)>;
}

struct BundledLauncher;

impl ChildLauncher for BundledLauncher {
    fn spawn(
        &self,
        paths: &RuntimePaths,
        port: u16,
        settings: &PrivateSettings,
        readiness_token: &str,
    ) -> Result<(Child, Option<ProcessContainment>)> {
        let mut command = Command::new(&paths.python);
        command
            .arg(&paths.runner)
            .args([
                "--host",
                "127.0.0.1",
                "--port",
                &port.to_string(),
                "--threads",
                "6",
            ])
            .current_dir(&paths.app_dir)
            .env("SEARXNG_SETTINGS_PATH", &settings.path)
            .env("SEARXNG_SECRET", &settings.secret)
            .env("PIVON_SEARXNG_READY_TOKEN", readiness_token)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .env("PYTHONNOUSERSITE", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(not(windows))]
        {
            command.env("PYTHONPATH", paths.app_dir.join("site-packages"));
        }
        #[cfg(unix)]
        {
            command.process_group(0);
        }
        #[cfg(windows)]
        {
            // Assign the process while suspended so closing the job handle on
            // normal app teardown or abrupt app exit terminates the child.
            let mut containment = ProcessContainment::prepare()?;
            command.creation_flags(0x0000_0004 | 0x0800_0000); // CREATE_SUSPENDED | CREATE_NO_WINDOW
            let child = command.spawn().context("spawn bundled SearXNG Python")?;
            if let Err(error) = containment.assign_and_resume(&child) {
                let mut child = child;
                let _ = child.start_kill();
                drop(child);
                return Err(error).context("contain bundled SearXNG process");
            }
            Ok((child, Some(containment)))
        }
        #[cfg(not(windows))]
        {
            let child = command.spawn().context("spawn bundled SearXNG Python")?;
            Ok((child, None))
        }
    }
}

struct PrivateSettings {
    path: PathBuf,
    secret: String,
    instance_name: String,
}

fn prepare_private_settings(paths: &RuntimePaths) -> Result<PrivateSettings> {
    fs::create_dir_all(&paths.private_settings_dir).with_context(|| {
        format!(
            "create per-user SearXNG settings directory {}",
            paths.private_settings_dir.display()
        )
    })?;
    let path = paths.private_settings_dir.join("settings.yml");
    if !path.exists() {
        let template = fs::read_to_string(&paths.settings_template).with_context(|| {
            format!(
                "read bundled SearXNG settings template {}",
                paths.settings_template.display()
            )
        })?;
        let secret = Uuid::new_v4().simple().to_string();
        let instance_name = format!(
            "{EXPECTED_INSTANCE_PREFIX}{}",
            &Uuid::new_v4().simple().to_string()[..12]
        );
        let configured = replace_section_value(
            &replace_section_value(&template, "server", "secret_key", &secret)?,
            "general",
            "instance_name",
            &instance_name,
        )?;
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                file.write_all(configured.as_bytes()).with_context(|| {
                    format!("write private SearXNG settings {}", path.display())
                })?;
                file.sync_all().with_context(|| {
                    format!("flush private SearXNG settings {}", path.display())
                })?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                // Another Pivon process won the create-new race. Read its
                // complete file below; never overwrite settings it owns.
            }
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("create private SearXNG settings {}", path.display()))
            }
        }
    }

    let contents = fs::read_to_string(&path)
        .with_context(|| format!("read private SearXNG settings {}", path.display()))?;
    let secret = section_value(&contents, "server", "secret_key")
        .filter(|value| !value.is_empty() && !is_shared_secret(value))
        .ok_or_else(|| {
            anyhow!(
                "private SearXNG settings {} must contain a unique non-empty server.secret_key",
                path.display()
            )
        })?;
    let instance_name = section_value(&contents, "general", "instance_name")
        .filter(|value| {
            value.starts_with(EXPECTED_INSTANCE_PREFIX)
                && value.len() > EXPECTED_INSTANCE_PREFIX.len()
        })
        .ok_or_else(|| {
            anyhow!(
                "private SearXNG settings {} must contain a generated Pivon instance name",
                path.display()
            )
        })?;
    Ok(PrivateSettings {
        path,
        secret,
        instance_name,
    })
}

fn is_shared_secret(value: &str) -> bool {
    matches!(
        value,
        "ultrasecretkey" | "26d6d68ca14edf4a4b6263e5630251f20d1f3586830befd6cb159f33d6979874"
    )
}

fn section_value(contents: &str, section: &str, key: &str) -> Option<String> {
    let mut in_section = false;
    for line in contents.lines() {
        let trimmed = line.trim();
        if !line.starts_with(char::is_whitespace) && trimmed.ends_with(':') {
            in_section = trimmed.trim_end_matches(':') == section;
            continue;
        }
        if in_section {
            let Some((name, value)) = trimmed.split_once(':') else {
                continue;
            };
            if name == key {
                return Some(unquote_yaml_scalar(value));
            }
        }
    }
    None
}

fn replace_section_value(contents: &str, section: &str, key: &str, value: &str) -> Result<String> {
    let mut lines: Vec<String> = contents.lines().map(str::to_owned).collect();
    let mut section_start = None;
    let mut section_end = lines.len();
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if !line.starts_with(char::is_whitespace) && trimmed.ends_with(':') {
            if section_start.is_some() {
                section_end = index;
                break;
            }
            if trimmed.trim_end_matches(':') == section {
                section_start = Some(index);
            }
        }
    }
    let section_start =
        section_start.ok_or_else(|| anyhow!("settings template has no {section}: section"))?;
    let section_end = if section_end == lines.len() {
        lines.len()
    } else {
        section_end
    };
    for index in section_start + 1..section_end {
        let line = &lines[index];
        let trimmed = line.trim_start();
        let (indent, _) = line.split_at(line.len() - trimmed.len());
        if trimmed.starts_with(&format!("{key}:")) {
            lines[index] = format!("{indent}{key}: \"{value}\"");
            return Ok(lines.join("\n") + "\n");
        }
    }
    lines.insert(section_start + 1, format!("  {key}: \"{value}\""));
    Ok(lines.join("\n") + "\n")
}

fn unquote_yaml_scalar(value: &str) -> String {
    value
        .split('#')
        .next()
        .unwrap_or_default()
        .trim()
        .trim_matches(['"', '\''])
        .to_owned()
}

struct OwnedChild {
    child: Child,
    // Retaining this Job Object handle makes abrupt application exit close
    // containment and terminate the bundled process tree on Windows.
    _containment: Option<ProcessContainment>,
    expected_instance: String,
    secret: String,
    marker_seen: Arc<AtomicBool>,
    marker_notify: Arc<Notify>,
    startup_cancel: CancellationToken,
    stdout_reader: Option<JoinHandle<()>>,
    stderr_text: Arc<Mutex<String>>,
    stderr_reader: Option<JoinHandle<()>>,
}

struct Inner {
    child: Option<OwnedChild>,
    state: SearxngState,
    detail: Option<String>,
    desired: bool,
    retry_at: Option<Instant>,
    retry_delay: Duration,
}

struct MonitorHandle {
    cancellation: CancellationToken,
    task: JoinHandle<()>,
}

struct SearxngManager {
    paths: RuntimePaths,
    port: u16,
    client: Client,
    launcher: Arc<dyn ChildLauncher>,
    inner: Arc<Mutex<Inner>>,
    operation: Mutex<()>,
    monitor: Mutex<Option<MonitorHandle>>,
    monitor_interval: Duration,
    startup_timeout: Duration,
    retry_initial: Duration,
    retry_max: Duration,
}

impl SearxngManager {
    fn new(paths: RuntimePaths, port: u16) -> Self {
        Self::with_launcher(paths, port, Arc::new(BundledLauncher))
    }

    fn with_launcher(paths: RuntimePaths, port: u16, launcher: Arc<dyn ChildLauncher>) -> Self {
        let client = Client::builder()
            .connect_timeout(Duration::from_millis(500))
            .timeout(REQUEST_TIMEOUT)
            .build()
            .expect("static SearXNG HTTP client options are valid");
        Self {
            paths,
            port,
            client,
            launcher,
            inner: Arc::new(Mutex::new(Inner {
                child: None,
                state: SearxngState::Stopped,
                detail: None,
                desired: false,
                retry_at: None,
                retry_delay: RETRY_INITIAL,
            })),
            operation: Mutex::new(()),
            monitor: Mutex::new(None),
            monitor_interval: MONITOR_INTERVAL,
            startup_timeout: STARTUP_TIMEOUT,
            retry_initial: RETRY_INITIAL,
            retry_max: RETRY_MAX,
        }
    }

    async fn start(self: &Arc<Self>) -> SearxngStatus {
        {
            let mut inner = self.inner.lock().await;
            inner.desired = true;
        }
        self.ensure_monitor().await;
        self.attempt_start(true).await
    }

    async fn reconcile(self: &Arc<Self>, enabled: bool) -> SearxngStatus {
        if enabled {
            return self.start().await;
        }
        // Signal a bounded readiness wait before acquiring the operation lock.
        // Startup owns that lock until readiness completes, and must be
        // interruptible when the internet setting is disabled.
        {
            let mut inner = self.inner.lock().await;
            inner.desired = false;
            inner.retry_at = None;
            if let Some(owner) = inner.child.as_ref() {
                owner.startup_cancel.cancel();
            }
        }
        let _operation = self.operation.lock().await;
        let mut inner = self.inner.lock().await;
        inner.desired = false;
        inner.retry_at = None;
        match stop_owned_child(&mut inner).await {
            Ok(()) => {
                inner.state = SearxngState::BlockedOffline;
                inner.detail = Some(
                    "Search is disabled by offline mode; the managed SearXNG child is stopped."
                        .into(),
                );
            }
            Err(error) => {
                inner.state = SearxngState::Failed;
                inner.detail = Some(format!("Offline mode stopped search requests, but the managed SearXNG child could not be confirmed stopped: {error:#}"));
            }
        }
        self.snapshot(&inner)
    }

    async fn status(&self) -> SearxngStatus {
        let mut inner = self.inner.lock().await;
        let existing_child = inner
            .child
            .as_mut()
            .map(|owner| (owner.child.try_wait(), owner.expected_instance.clone()));
        if let Some((exit_status, _)) = existing_child {
            match exit_status {
                Ok(Some(status)) => {
                    let _ = reap_exited_child(&mut inner).await;
                    record_failure(
                        &mut inner,
                        SearxngState::Failed,
                        format!("The managed SearXNG process exited unexpectedly with {status}."),
                        self.retry_initial,
                        self.retry_max,
                    );
                }
                Ok(None) => {}
                Err(error) => {
                    inner.state = SearxngState::Failed;
                    inner.detail = Some(format!(
                        "Could not inspect the managed SearXNG process: {error}"
                    ));
                }
            }
        } else if inner.state == SearxngState::Stopped {
            if let PortAvailability::Occupied = port_availability(self.port) {
                inner.state = SearxngState::Conflict;
                inner.detail = Some("127.0.0.1:8888 is already in use by a process this application does not own; it was left untouched.".into());
            }
        }
        self.snapshot(&inner)
    }

    async fn shutdown(&self) -> Result<()> {
        {
            let mut inner = self.inner.lock().await;
            inner.desired = false;
            inner.retry_at = None;
            if let Some(owner) = inner.child.as_ref() {
                owner.startup_cancel.cancel();
            }
        }
        let monitor = self.monitor.lock().await.take();
        if let Some(monitor) = monitor {
            monitor.cancellation.cancel();
            tokio::time::timeout(STOP_TIMEOUT, monitor.task)
                .await
                .context("timed out stopping the SearXNG lifecycle monitor")??;
        }
        let _operation = self.operation.lock().await;
        let mut inner = self.inner.lock().await;
        inner.desired = false;
        inner.retry_at = None;
        stop_owned_child(&mut inner).await?;
        inner.state = SearxngState::Stopped;
        inner.detail = None;
        Ok(())
    }

    async fn ensure_monitor(self: &Arc<Self>) {
        let mut monitor_slot = self.monitor.lock().await;
        if monitor_slot.is_some() {
            return;
        }
        let cancellation = CancellationToken::new();
        let monitor_token = cancellation.clone();
        let manager = Arc::clone(self);
        let task = tokio::spawn(async move {
            let mut interval = tokio::time::interval(manager.monitor_interval);
            interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
            interval.tick().await;
            loop {
                tokio::select! {
                    _ = monitor_token.cancelled() => break,
                    _ = interval.tick() => {
                        tokio::select! {
                            _ = monitor_token.cancelled() => break,
                            _ = manager.attempt_start(false) => {}
                        }
                    }
                }
            }
        });
        *monitor_slot = Some(MonitorHandle { cancellation, task });
    }

    async fn attempt_start(&self, force: bool) -> SearxngStatus {
        let _operation = self.operation.lock().await;
        let mut inner = self.inner.lock().await;
        if !inner.desired {
            return self.snapshot(&inner);
        }
        let existing_child = inner
            .child
            .as_mut()
            .map(|owner| (owner.child.try_wait(), owner.expected_instance.clone()));
        if let Some((exit_status, expected_instance)) = existing_child {
            match exit_status {
                Ok(Some(status)) => {
                    let _ = reap_exited_child(&mut inner).await;
                    record_failure(
                        &mut inner,
                        SearxngState::Failed,
                        format!("The managed SearXNG process exited with {status}; it will retry after a short backoff."),
                        self.retry_initial,
                        self.retry_max,
                    );
                }
                Ok(None) if inner.state == SearxngState::Ready => return self.snapshot(&inner),
                Ok(None) => {
                    let startup_cancel = inner
                        .child
                        .as_ref()
                        .expect("startup owner retained")
                        .startup_cancel
                        .clone();
                    drop(inner);
                    return self
                        .finish_existing_startup(&expected_instance, startup_cancel)
                        .await;
                }
                Err(error) => {
                    inner.state = SearxngState::Failed;
                    inner.detail = Some(format!(
                        "Could not inspect the managed SearXNG process: {error}"
                    ));
                    return self.snapshot(&inner);
                }
            }
        }
        if !force
            && inner
                .retry_at
                .is_some_and(|retry_at| Instant::now() < retry_at)
        {
            return self.snapshot(&inner);
        }
        if !self.paths.installed() {
            record_failure(
                &mut inner,
                SearxngState::MissingRuntime,
                format!(
                    "Bundled SearXNG runtime is incomplete; expected {} and {}.",
                    self.paths.python.display(),
                    self.paths.runner.display()
                ),
                self.retry_initial,
                self.retry_max,
            );
            return self.snapshot(&inner);
        }
        match port_availability(self.port) {
            PortAvailability::Occupied => {
                record_failure(
                    &mut inner,
                    SearxngState::Conflict,
                    format!("127.0.0.1:{} is already in use by a process this application does not own; it was left untouched.", self.port),
                    self.retry_initial,
                    self.retry_max,
                );
                return self.snapshot(&inner);
            }
            PortAvailability::Available => {}
            PortAvailability::Error(error) => {
                record_failure(
                    &mut inner,
                    SearxngState::Failed,
                    format!(
                        "Could not verify that 127.0.0.1:{} is available: {error}",
                        self.port
                    ),
                    self.retry_initial,
                    self.retry_max,
                );
                return self.snapshot(&inner);
            }
        }
        let settings = match prepare_private_settings(&self.paths) {
            Ok(settings) => settings,
            Err(error) => {
                record_failure(
                    &mut inner,
                    SearxngState::Failed,
                    format!("Could not prepare private SearXNG settings: {error:#}"),
                    self.retry_initial,
                    self.retry_max,
                );
                return self.snapshot(&inner);
            }
        };
        let token = Uuid::new_v4().simple().to_string();
        let (mut child, containment) =
            match self
                .launcher
                .spawn(&self.paths, self.port, &settings, &token)
            {
                Ok(child) => child,
                Err(error) => {
                    record_failure(
                        &mut inner,
                        SearxngState::Failed,
                        format!("Could not start bundled SearXNG: {error}"),
                        self.retry_initial,
                        self.retry_max,
                    );
                    return self.snapshot(&inner);
                }
            };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.start_kill();
            let _ = child.wait().await;
            record_failure(
                &mut inner,
                SearxngState::Failed,
                "The managed SearXNG child did not expose its readiness stream.".into(),
                self.retry_initial,
                self.retry_max,
            );
            return self.snapshot(&inner);
        };
        let Some(stderr) = child.stderr.take() else {
            let _ = child.start_kill();
            let _ = child.wait().await;
            record_failure(
                &mut inner,
                SearxngState::Failed,
                "The managed SearXNG child did not expose its diagnostic stream.".into(),
                self.retry_initial,
                self.retry_max,
            );
            return self.snapshot(&inner);
        };
        let marker_seen = Arc::new(AtomicBool::new(false));
        let marker_notify = Arc::new(Notify::new());
        let startup_cancel = CancellationToken::new();
        let marker_seen_for_reader = Arc::clone(&marker_seen);
        let marker_notify_for_reader = Arc::clone(&marker_notify);
        let expected_marker = format!("PIVON_SEARXNG_READY:{token}");
        let reader = tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim_end() == expected_marker {
                    marker_seen_for_reader.store(true, Ordering::Release);
                    marker_notify_for_reader.notify_one();
                }
            }
        });
        let stderr_text = Arc::new(Mutex::new(String::new()));
        let stderr_text_for_reader = Arc::clone(&stderr_text);
        let stderr_reader = tokio::spawn(async move {
            capture_stderr(stderr, stderr_text_for_reader).await;
        });
        inner.child = Some(OwnedChild {
            child,
            _containment: containment,
            expected_instance: settings.instance_name.clone(),
            secret: settings.secret.clone(),
            marker_seen,
            marker_notify,
            startup_cancel: startup_cancel.clone(),
            stdout_reader: Some(reader),
            stderr_text,
            stderr_reader: Some(stderr_reader),
        });
        inner.state = SearxngState::Starting;
        inner.detail =
            Some("The managed SearXNG child is starting; local chat remains available.".into());
        drop(inner);

        let readiness_result = self
            .wait_for_readiness(&settings.instance_name, &startup_cancel)
            .await;
        let mut inner = self.inner.lock().await;
        if !inner.desired {
            let stop_result = stop_owned_child(&mut inner).await;
            inner.state = if stop_result.is_ok() {
                SearxngState::BlockedOffline
            } else {
                SearxngState::Failed
            };
            inner.detail = Some(match stop_result {
                Ok(()) => "Search was disabled while SearXNG was starting; the owned child was stopped.".into(),
                Err(error) => format!("Search was disabled while SearXNG was starting, but child shutdown could not be confirmed: {error:#}"),
            });
            return self.snapshot(&inner);
        }
        match readiness_result {
            Ok(()) => {
                inner.state = SearxngState::Ready;
                inner.detail = Some("The managed SearXNG child passed its private readiness marker, health check, and instance configuration check.".into());
                inner.retry_at = None;
                inner.retry_delay = self.retry_initial;
            }
            Err(detail) => {
                let detail = append_child_stderr(&inner, detail).await;
                let _ = stop_owned_child(&mut inner).await;
                record_failure(
                    &mut inner,
                    SearxngState::Failed,
                    detail,
                    self.retry_initial,
                    self.retry_max,
                );
            }
        }
        self.snapshot(&inner)
    }

    async fn finish_existing_startup(
        &self,
        expected_instance: &str,
        startup_cancel: CancellationToken,
    ) -> SearxngStatus {
        let readiness_result = self
            .wait_for_readiness(expected_instance, &startup_cancel)
            .await;
        let mut inner = self.inner.lock().await;
        if !inner.desired {
            let stop_result = stop_owned_child(&mut inner).await;
            inner.state = if stop_result.is_ok() {
                SearxngState::BlockedOffline
            } else {
                SearxngState::Failed
            };
            inner.detail = Some(match stop_result {
                Ok(()) => "Search was disabled while SearXNG was starting; the owned child was stopped.".into(),
                Err(error) => format!("Search was disabled while SearXNG was starting, but child shutdown could not be confirmed: {error:#}"),
            });
        } else {
            match readiness_result {
                Ok(()) => {
                    inner.state = SearxngState::Ready;
                    inner.detail = Some("The managed SearXNG child passed its private readiness marker, health check, and instance configuration check.".into());
                    inner.retry_at = None;
                    inner.retry_delay = self.retry_initial;
                }
                Err(detail) => {
                    let detail = append_child_stderr(&inner, detail).await;
                    let _ = stop_owned_child(&mut inner).await;
                    record_failure(
                        &mut inner,
                        SearxngState::Failed,
                        detail,
                        self.retry_initial,
                        self.retry_max,
                    );
                }
            }
        }
        self.snapshot(&inner)
    }

    async fn wait_for_readiness(
        &self,
        expected_instance: &str,
        startup_cancel: &CancellationToken,
    ) -> std::result::Result<(), String> {
        let deadline = Instant::now() + self.startup_timeout;
        let endpoint = self.endpoint();
        let mut last_probe_error =
            "the managed SearXNG endpoints have not responded yet".to_string();
        loop {
            if startup_cancel.is_cancelled() {
                return Err("SearXNG startup was cancelled by a policy change or shutdown".into());
            }
            let marker_state = {
                let mut inner = self.inner.lock().await;
                let Some(owner) = inner.child.as_mut() else {
                    return Err(
                        "the managed SearXNG child was removed before it became ready".into(),
                    );
                };
                match owner.child.try_wait() {
                    Ok(Some(status)) => {
                        drop(inner);
                        return Err(format!(
                            "the managed SearXNG child exited before readiness with {status}"
                        ));
                    }
                    Ok(None) => {}
                    Err(error) => {
                        drop(inner);
                        return Err(format!(
                            "could not inspect the managed SearXNG child: {error}"
                        ));
                    }
                }
                (
                    owner.marker_seen.load(Ordering::Acquire),
                    Arc::clone(&owner.marker_notify),
                )
            };
            if marker_state.0 {
                let probe = tokio::select! {
                    _ = startup_cancel.cancelled() => {
                        return Err("SearXNG startup was cancelled by a policy change or shutdown".into());
                    }
                    probe = probe_managed_instance(&self.client, &endpoint, expected_instance) => probe,
                };
                match probe {
                    Ok(true) => {
                        let child_pid = {
                            let mut inner = self.inner.lock().await;
                            let Some(owner) = inner.child.as_mut() else {
                                return Err(
                                    "the managed SearXNG child was removed during readiness checks"
                                        .into(),
                                );
                            };
                            match owner.child.try_wait() {
                                Ok(None) => owner.child.id(),
                                Ok(Some(status)) => {
                                    return Err(format!("the managed SearXNG child exited during readiness checks with {status}"));
                                }
                                Err(error) => {
                                    return Err(format!("could not confirm the managed SearXNG child after readiness checks: {error}"));
                                }
                            }
                        };
                        verify_listener_owner(self.port, child_pid).await?;
                        return Ok(());
                    }
                    Ok(false) => {
                        last_probe_error =
                            "the managed SearXNG health or configuration schema did not match"
                                .into()
                    }
                    Err(error) => last_probe_error = error,
                }
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "timed out waiting for the managed SearXNG service: {last_probe_error}"
                ));
            }
            if !marker_state.0 {
                let notified = marker_state.1.notified();
                tokio::pin!(notified);
                tokio::select! {
                    _ = startup_cancel.cancelled() => {
                        return Err("SearXNG startup was cancelled by a policy change or shutdown".into());
                    }
                    _ = &mut notified => {},
                    _ = tokio::time::sleep(POLL_INTERVAL) => {},
                }
            } else {
                tokio::select! {
                    _ = startup_cancel.cancelled() => {
                        return Err("SearXNG startup was cancelled by a policy change or shutdown".into());
                    }
                    _ = tokio::time::sleep(POLL_INTERVAL) => {},
                }
            }
        }
    }

    fn endpoint(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn snapshot(&self, inner: &Inner) -> SearxngStatus {
        let installed = self.paths.installed();
        let running = inner.child.is_some();
        SearxngStatus::new(
            inner.state,
            self.endpoint(),
            installed,
            Some(running),
            Some(inner.state == SearxngState::Ready),
            inner.detail.clone(),
        )
    }
}

async fn probe_managed_instance(
    client: &Client,
    endpoint: &str,
    expected_instance: &str,
) -> std::result::Result<bool, String> {
    let health_url = format!("{endpoint}/healthz");
    let mut health = client
        .get(&health_url)
        .send()
        .await
        .map_err(|error| format!("SearXNG /healthz probe failed: {error}"))?;
    if !health.status().is_success()
        || read_bounded_body(&mut health, HEALTH_BODY_LIMIT).await? != b"OK"
    {
        return Ok(false);
    }
    let config_url = format!("{endpoint}/config");
    let mut config = client
        .get(&config_url)
        .send()
        .await
        .map_err(|error| format!("SearXNG /config probe failed: {error}"))?;
    if !config.status().is_success() {
        return Ok(false);
    }
    let body = read_bounded_body(&mut config, CONFIG_BODY_LIMIT).await?;
    let value: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => return Ok(false),
    };
    Ok(value
        .get("instance_name")
        .and_then(serde_json::Value::as_str)
        == Some(expected_instance)
        && value
            .get("engines")
            .and_then(serde_json::Value::as_array)
            .is_some()
        && value
            .get("categories")
            .and_then(serde_json::Value::as_array)
            .is_some()
        && value
            .get("version")
            .and_then(serde_json::Value::as_str)
            .is_some())
}

async fn read_bounded_body(
    response: &mut Response,
    limit: usize,
) -> std::result::Result<Vec<u8>, String> {
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err(format!(
            "SearXNG readiness response exceeded the {limit}-byte limit"
        ));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("could not read bounded SearXNG readiness response: {error}"))?
    {
        if body.len().saturating_add(chunk.len()) > limit {
            return Err(format!(
                "SearXNG readiness response exceeded the {limit}-byte limit"
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

enum PortAvailability {
    Available,
    Occupied,
    Error(std::io::Error),
}

fn port_availability(port: u16) -> PortAvailability {
    match TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)) {
        Ok(listener) => {
            drop(listener);
            PortAvailability::Available
        }
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => PortAvailability::Occupied,
        Err(error) => PortAvailability::Error(error),
    }
}

async fn verify_listener_owner(
    port: u16,
    child_pid: Option<u32>,
) -> std::result::Result<(), String> {
    #[cfg(windows)]
    {
        let expected_pid =
            child_pid.ok_or_else(|| "the managed SearXNG child has no process ID".to_string())?;
        let system_root = std::env::var_os("SystemRoot").ok_or_else(|| {
            "Windows SystemRoot is unavailable for listener ownership verification".to_string()
        })?;
        let netstat = PathBuf::from(system_root)
            .join("System32")
            .join("netstat.exe");
        let mut command = Command::new(netstat);
        command
            .args(["-ano", "-p", "tcp"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(2), command.output())
            .await
            .map_err(|_| "timed out checking the Windows listener process ID".to_string())?
            .map_err(|error| {
                format!("could not inspect the Windows listener process ID: {error}")
            })?;
        if !output.status.success() {
            return Err("Windows netstat could not confirm the listener process ID".into());
        }
        let output = String::from_utf8_lossy(&output.stdout);
        let mut listener_pids = output
            .lines()
            .filter_map(|line| {
                let fields = line.split_whitespace().collect::<Vec<_>>();
                if fields.len() < 5 || !fields[0].eq_ignore_ascii_case("TCP") {
                    return None;
                }
                let local = fields[1];
                let listening = fields[3].eq_ignore_ascii_case("LISTENING");
                (listening && local.ends_with(&format!(":{port}")))
                    .then(|| fields[4].parse::<u32>().ok())
                    .flatten()
            })
            .collect::<Vec<_>>();
        listener_pids.sort_unstable();
        listener_pids.dedup();
        if listener_pids.as_slice() == [expected_pid] {
            Ok(())
        } else {
            Err(format!("127.0.0.1:{port} is not owned by the managed SearXNG child (child PID {expected_pid}, listener PIDs {listener_pids:?})"))
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (port, child_pid);
        Ok(())
    }
}

fn record_failure(
    inner: &mut Inner,
    state: SearxngState,
    detail: String,
    retry_initial: Duration,
    retry_max: Duration,
) {
    inner.state = state;
    inner.detail = Some(detail);
    inner.retry_at = Some(Instant::now() + inner.retry_delay);
    inner.retry_delay = inner
        .retry_delay
        .checked_mul(2)
        .unwrap_or(retry_max)
        .min(retry_max)
        .max(retry_initial);
}

async fn append_child_stderr(inner: &Inner, detail: String) -> String {
    let Some(owner) = inner.child.as_ref() else {
        return detail;
    };
    let captured = owner.stderr_text.lock().await;
    let captured = String::from_utf8_lossy(captured.as_bytes());
    let captured = captured.trim();
    if captured.is_empty() {
        detail
    } else {
        format!(
            "{detail}; startup stderr: {}",
            captured.replace(&owner.secret, "[redacted]")
        )
    }
}

async fn capture_stderr<R>(mut pipe: R, captured: Arc<Mutex<String>>)
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut buffer = [0u8; 1024];
    loop {
        let read = match pipe.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        let chunk = String::from_utf8_lossy(&buffer[..read]);
        let mut stored = captured.lock().await;
        let remaining = STDERR_CAPTURE_LIMIT.saturating_sub(stored.len());
        if remaining == 0 {
            continue;
        }
        for character in chunk.chars() {
            if stored.len() + character.len_utf8() > STDERR_CAPTURE_LIMIT {
                break;
            }
            stored.push(character);
        }
    }
}

async fn finish_reader(reader: Option<JoinHandle<()>>) {
    if let Some(mut reader) = reader {
        if tokio::time::timeout(Duration::from_millis(300), &mut reader)
            .await
            .is_err()
        {
            reader.abort();
            let _ = reader.await;
        }
    }
}

async fn reap_exited_child(inner: &mut Inner) -> Result<()> {
    let Some(mut owner) = inner.child.take() else {
        return Ok(());
    };
    finish_reader(owner.stdout_reader.take()).await;
    finish_reader(owner.stderr_reader.take()).await;
    Ok(())
}

async fn stop_owned_child(inner: &mut Inner) -> Result<()> {
    let Some(owner) = inner.child.as_mut() else {
        return Ok(());
    };
    if owner.child.try_wait()?.is_none() {
        owner
            .child
            .start_kill()
            .context("send termination to the owned SearXNG child")?;
    }
    let wait = {
        let owner = inner
            .child
            .as_mut()
            .expect("owner retained until wait completes");
        tokio::time::timeout(STOP_TIMEOUT, owner.child.wait()).await
    };
    match wait {
        Ok(Ok(_)) => {
            let mut owner = inner
                .child
                .take()
                .expect("owner retained until wait completes");
            finish_reader(owner.stdout_reader.take()).await;
            finish_reader(owner.stderr_reader.take()).await;
            Ok(())
        }
        Ok(Err(error)) => Err(error).context("wait for owned SearXNG child termination"),
        Err(_) => Err(anyhow!(
            "timed out waiting for the owned SearXNG child; ownership is retained for cleanup"
        )),
    }
}

fn global_manager() -> &'static Arc<SearxngManager> {
    GLOBAL_MANAGER
        .get_or_init(|| Arc::new(SearxngManager::new(RuntimePaths::discover(), DEFAULT_PORT)))
}

/// Start the bundled search runtime, or return a truthful optional-service
/// failure without affecting local inference.
pub async fn start_managed_searxng(config: &PivonConfig) -> SearxngStatus {
    let enabled = config.internet_enabled && ToolExecutionPolicy::current().internet_enabled();
    global_manager().reconcile(enabled).await
}

/// Keep the managed service aligned with the persisted internet policy.
pub async fn reconcile_managed_searxng(config: &PivonConfig) -> SearxngStatus {
    let enabled = config.internet_enabled && ToolExecutionPolicy::current().internet_enabled();
    global_manager().reconcile(enabled).await
}

/// Read managed process state without starting or adopting any listener.
pub async fn get_managed_searxng_status() -> SearxngStatus {
    global_manager().status().await
}

/// Stop the SearXNG monitor and only the child process owned by this manager.
pub async fn stop_managed_searxng() -> Result<()> {
    global_manager().shutdown().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener as TokioTcpListener, TcpStream};

    struct TestRoot(PathBuf);

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn test_root() -> TestRoot {
        let path = std::env::temp_dir().join(format!(
            "pivon-searxng-{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&path).expect("create private test root");
        TestRoot(path)
    }

    fn test_paths(root: &Path) -> RuntimePaths {
        let app_root = root.join("app-root");
        let paths = RuntimePaths::for_root(app_root, root.join("private-user-data"));
        fs::create_dir_all(paths.python.parent().unwrap()).unwrap();
        fs::create_dir_all(&paths.app_dir).unwrap();
        fs::write(&paths.python, "test executable placeholder").unwrap();
        fs::write(&paths.runner, "test runner placeholder").unwrap();
        fs::write(
            &paths.settings_template,
            "general:\n  instance_name: \"Pivon-SearXNG\"\nserver:\n  secret_key: \"\"\nsearch:\n  formats:\n    - html\n    - json\n",
        )
        .unwrap();
        paths
    }

    #[derive(Clone, Copy)]
    enum FixtureMode {
        Serve,
        Silent,
        ExitFirst,
    }

    struct FixtureLauncher {
        mode: FixtureMode,
        spawn_count: AtomicUsize,
    }

    impl FixtureLauncher {
        fn new(mode: FixtureMode) -> Self {
            Self {
                mode,
                spawn_count: AtomicUsize::new(0),
            }
        }
    }

    impl ChildLauncher for FixtureLauncher {
        fn spawn(
            &self,
            _paths: &RuntimePaths,
            port: u16,
            settings: &PrivateSettings,
            readiness_token: &str,
        ) -> Result<(Child, Option<ProcessContainment>)> {
            let count = self.spawn_count.fetch_add(1, Ordering::SeqCst);
            let mode = match self.mode {
                FixtureMode::Serve => "serve",
                FixtureMode::Silent => "silent",
                FixtureMode::ExitFirst if count == 0 => "exit",
                FixtureMode::ExitFirst => "serve",
            };
            let mut command = Command::new(std::env::current_exe()?);
            command
                .args([
                    "--exact",
                    "searxng::tests::fixture_child_server",
                    "--nocapture",
                ])
                .env("PIVON_SEARXNG_FIXTURE_MODE", mode)
                .env("PIVON_SEARXNG_FIXTURE_PORT", port.to_string())
                .env(
                    "PIVON_SEARXNG_FIXTURE_MARKER",
                    format!("PIVON_SEARXNG_READY:{readiness_token}"),
                )
                .env("PIVON_SEARXNG_FIXTURE_INSTANCE", &settings.instance_name)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            Ok((command.spawn()?, None))
        }
    }

    fn test_manager(root: &Path, port: u16, mode: FixtureMode) -> Arc<SearxngManager> {
        let mut manager = SearxngManager::with_launcher(
            test_paths(root),
            port,
            Arc::new(FixtureLauncher::new(mode)),
        );
        manager.startup_timeout = Duration::from_secs(2);
        manager.monitor_interval = Duration::from_millis(20);
        manager.retry_initial = Duration::from_millis(50);
        manager.retry_max = Duration::from_millis(200);
        if let Ok(mut inner) = manager.inner.try_lock() {
            inner.retry_delay = manager.retry_initial;
        }
        Arc::new(manager)
    }

    fn unused_port() -> u16 {
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .and_then(|listener| listener.local_addr())
            .expect("allocate a private loopback port")
            .port()
    }

    #[tokio::test]
    #[ignore = "requires PIVON_TEST_SEARXNG_BUNDLE_ROOT with a packaged runtime"]
    async fn packaged_runtime_live_probe() {
        let app_root = PathBuf::from(
            std::env::var_os("PIVON_TEST_SEARXNG_BUNDLE_ROOT")
                .expect("set PIVON_TEST_SEARXNG_BUNDLE_ROOT"),
        );
        assert!(app_root.is_absolute(), "bundle root must be absolute");
        let private_root = test_root();
        let paths = RuntimePaths::for_root(app_root, private_root.0.join("private-user-data"));
        let manager = Arc::new(SearxngManager::new(paths, unused_port()));
        let status = manager.start().await;
        let shutdown = manager.shutdown().await;
        assert_eq!(status.state, SearxngState::Ready, "{status:?}");
        shutdown.expect("stop the owned packaged child");
    }

    async fn wait_for_state(manager: &SearxngManager, expected: SearxngState) -> SearxngStatus {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let status = manager.status().await;
            if status.state == expected {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "expected {expected:?}, got {status:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn assert_port_closed(port: u16) {
        match tokio::time::timeout(
            Duration::from_millis(250),
            TcpStream::connect((Ipv4Addr::LOCALHOST, port)),
        )
        .await
        {
            Err(_) | Ok(Err(_)) => {}
            Ok(Ok(_)) => panic!("owned SearXNG listener should be closed"),
        }
    }

    #[tokio::test]
    async fn managed_start_uses_private_settings_and_verifies_its_owned_child() {
        let root = test_root();
        let port = unused_port();
        let manager = test_manager(&root.0, port, FixtureMode::Serve);

        let status = manager.start().await;
        assert_eq!(status.state, SearxngState::Ready);
        assert_eq!(status.running, Some(true));
        assert_eq!(status.ready, Some(true));
        assert!(status.installed);
        let settings = fs::read_to_string(root.0.join("private-user-data").join("settings.yml"))
            .expect("private settings are persisted outside the bundle");
        let secret = section_value(&settings, "server", "secret_key").unwrap();
        let instance = section_value(&settings, "general", "instance_name").unwrap();
        assert_eq!(secret.len(), 32);
        assert!(instance.starts_with(EXPECTED_INSTANCE_PREFIX));
        assert!(!settings.contains("ultrasecretkey"));

        let status_read = manager.status().await;
        assert_eq!(status_read.state, SearxngState::Ready);
        manager.shutdown().await.unwrap();
        assert_port_closed(port).await;
    }

    #[tokio::test]
    async fn occupied_port_is_conflict_and_foreign_listener_is_never_spawned_or_adopted() {
        let root = test_root();
        let foreign = TokioTcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let port = foreign.local_addr().unwrap().port();
        let launcher = Arc::new(FixtureLauncher::new(FixtureMode::Serve));
        let manager = SearxngManager::with_launcher(test_paths(&root.0), port, launcher.clone());
        let manager = Arc::new(manager);

        let status = manager.start().await;
        assert_eq!(status.state, SearxngState::Conflict);
        assert_eq!(status.running, Some(false));
        assert!(status.detail.as_deref().unwrap().contains("left untouched"));
        assert_eq!(launcher.spawn_count.load(Ordering::SeqCst), 0);
        manager.shutdown().await.unwrap();
        drop(foreign);
    }

    #[tokio::test]
    async fn missing_bundled_runtime_is_reported_without_affecting_other_services() {
        let root = test_root();
        let paths = RuntimePaths::for_root(root.0.join("missing"), root.0.join("private"));
        let manager = Arc::new(SearxngManager::with_launcher(
            paths,
            unused_port(),
            Arc::new(FixtureLauncher::new(FixtureMode::Serve)),
        ));

        let status = manager.start().await;
        assert_eq!(status.state, SearxngState::MissingRuntime);
        assert_eq!(status.running, Some(false));
        assert_eq!(status.ready, Some(false));
        manager.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn cancelled_startup_keeps_child_owned_until_shutdown_reaps_it() {
        let root = test_root();
        let port = unused_port();
        let manager = test_manager(&root.0, port, FixtureMode::Silent);
        let startup_manager = Arc::clone(&manager);
        let startup = tokio::spawn(async move { startup_manager.start().await });
        let status = wait_for_state(&manager, SearxngState::Starting).await;
        assert_eq!(status.running, Some(true));

        startup.abort();
        let _ = startup.await;
        manager.shutdown().await.unwrap();
        assert_port_closed(port).await;
    }

    #[tokio::test]
    async fn disabling_search_cancels_a_child_that_is_still_starting() {
        let root = test_root();
        let port = unused_port();
        let manager = test_manager(&root.0, port, FixtureMode::Silent);
        let startup_manager = Arc::clone(&manager);
        let startup = tokio::spawn(async move { startup_manager.start().await });
        let starting = wait_for_state(&manager, SearxngState::Starting).await;
        assert_eq!(starting.running, Some(true));

        let offline = tokio::time::timeout(Duration::from_secs(1), manager.reconcile(false))
            .await
            .expect("offline transition should interrupt readiness promptly");
        assert_eq!(offline.state, SearxngState::BlockedOffline);
        assert_eq!(offline.running, Some(false));
        let _ = startup.await.expect("startup returns a managed status");
        assert_port_closed(port).await;
        manager.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn unexpected_child_exit_retries_with_backoff_and_recovers() {
        let root = test_root();
        let port = unused_port();
        let manager = test_manager(&root.0, port, FixtureMode::ExitFirst);

        let failed = manager.start().await;
        assert_eq!(failed.state, SearxngState::Failed);
        let ready = wait_for_state(&manager, SearxngState::Ready).await;
        assert_eq!(ready.running, Some(true));
        manager.shutdown().await.unwrap();
        assert_port_closed(port).await;
    }

    #[tokio::test]
    async fn disabling_search_stops_the_owned_child_and_reenable_retries() {
        let root = test_root();
        let port = unused_port();
        let manager = test_manager(&root.0, port, FixtureMode::Serve);
        assert_eq!(manager.start().await.state, SearxngState::Ready);
        let offline = manager.reconcile(false).await;
        assert_eq!(offline.state, SearxngState::BlockedOffline);
        assert_eq!(offline.running, Some(false));
        assert_port_closed(port).await;
        let online = manager.reconcile(true).await;
        assert_eq!(online.state, SearxngState::Ready);
        manager.shutdown().await.unwrap();
        assert_port_closed(port).await;
    }

    #[tokio::test]
    async fn fixture_child_server() {
        let Ok(mode) = std::env::var("PIVON_SEARXNG_FIXTURE_MODE") else {
            return;
        };
        if mode == "exit" {
            return;
        }
        let port = std::env::var("PIVON_SEARXNG_FIXTURE_PORT")
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let listener = TokioTcpListener::bind((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        if mode != "silent" {
            println!("{}", std::env::var("PIVON_SEARXNG_FIXTURE_MARKER").unwrap());
            let _ = std::io::stdout().flush();
        }
        let instance_name = std::env::var("PIVON_SEARXNG_FIXTURE_INSTANCE").unwrap();
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = vec![0u8; 2048];
            let length = stream.read(&mut request).await.unwrap_or_default();
            let request = String::from_utf8_lossy(&request[..length]);
            let body = if request.starts_with("GET /healthz ") {
                "OK".to_string()
            } else if request.starts_with("GET /config ") {
                serde_json::json!({
                    "instance_name": instance_name,
                    "engines": [],
                    "categories": [],
                    "version": "fixture"
                })
                .to_string()
            } else {
                "not found".into()
            };
            let status = if body == "not found" {
                "404 Not Found"
            } else {
                "200 OK"
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        }
    }
}
