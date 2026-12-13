use crate::{Tool, ToolCapability, ToolExecutionResult};
use async_trait::async_trait;
use serde_json::json;
use std::collections::HashMap;
use std::fmt;
use std::io;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::watch;
use tokio::task::JoinHandle;

pub const INTERNAL_CANCELLATION_ID: &str = "__pivon_cancellation_id";
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_CAPTURE_BYTES: usize = 1024 * 1024;
const TRUNCATION_NOTICE: &[u8] = b"\n[... output truncated at 1 MiB ...]";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellCleanupStatus {
    Observed,
    Incomplete,
    Uncertain,
}

#[derive(Debug)]
pub struct ShellCleanupError {
    pub status: ShellCleanupStatus,
    pub reason: &'static str,
    pub detail: String,
}

impl fmt::Display for ShellCleanupError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "shell {} cleanup {:?}: {}",
            self.reason, self.status, self.detail
        )
    }
}

impl std::error::Error for ShellCleanupError {}

static CANCELLATIONS: OnceLock<Mutex<HashMap<u64, watch::Receiver<bool>>>> = OnceLock::new();

pub fn register_cancellation(id: u64, receiver: watch::Receiver<bool>) {
    if let Ok(mut cancellations) = CANCELLATIONS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
    {
        cancellations.insert(id, receiver);
    }
}

pub fn unregister_cancellation(id: u64) {
    if let Ok(mut cancellations) = CANCELLATIONS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
    {
        cancellations.remove(&id);
    }
}

fn take_cancellation(id: u64) -> Option<watch::Receiver<bool>> {
    CANCELLATIONS
        .get()
        .and_then(|cancellations| cancellations.lock().ok())
        .and_then(|mut cancellations| cancellations.remove(&id))
}

#[derive(Debug)]
enum WaitOutcome {
    Exited(ExitStatus),
    Cancelled,
    TimedOut,
}

#[cfg(windows)]
#[derive(Debug)]
pub struct ProcessContainment {
    handle: usize,
    pid: u32,
    assigned: bool,
}

#[cfg(not(windows))]
#[derive(Debug)]
pub struct ProcessContainment {
    process_group: libc::pid_t,
}

impl ProcessContainment {
    #[cfg(windows)]
    /// Create a kill-on-close Windows Job Object for one managed child tree.
    pub fn prepare() -> anyhow::Result<Self> {
        let handle = unsafe { create_job_object() };
        if handle == 0 {
            return Err(last_windows_error("CreateJobObjectW"));
        }
        if let Err(error) = unsafe { configure_job(handle) } {
            unsafe { close_handle(handle) };
            return Err(error);
        }
        Ok(Self {
            handle,
            pid: 0,
            assigned: false,
        })
    }

    #[cfg(windows)]
    /// Assign a suspended child to this Job Object, then resume its main thread.
    pub fn assign_and_resume(&mut self, child: &tokio::process::Child) -> anyhow::Result<()> {
        let pid = child
            .id()
            .ok_or_else(|| anyhow::anyhow!("shell child exited before containment assignment"))?;
        let process = child
            .raw_handle()
            .ok_or_else(|| anyhow::anyhow!("shell child handle unavailable for containment"))?
            as usize;
        if !unsafe { assign_process(self.handle, process) } {
            return Err(last_windows_error("AssignProcessToJobObject"));
        }
        self.pid = pid;
        self.assigned = true;
        resume_process_threads(pid)
    }

    #[cfg(not(windows))]
    fn attach(child: &tokio::process::Child) -> anyhow::Result<Self> {
        let pid = child
            .id()
            .ok_or_else(|| anyhow::anyhow!("shell child exited before containment"))?;
        // The child leads its own group (`process_group(0)`), so its PID is the
        // group ID. Never accept 0 or 1: kill(0) targets our own group and
        // kill(-1) targets every process we may signal.
        let process_group = libc::pid_t::try_from(pid)
            .ok()
            .filter(|group| *group > 1)
            .ok_or_else(|| anyhow::anyhow!("invalid shell process group {pid}"))?;
        Ok(Self { process_group })
    }

    /// Signal the whole contained group via kill(2); never shells out to
    /// `/bin/kill`, whose negative-PID parsing differs between implementations.
    #[cfg(not(windows))]
    fn signal_group(&self, signal: libc::c_int) -> std::io::Result<()> {
        debug_assert!(self.process_group > 1);
        // SAFETY: plain syscall; a negative argument addresses one process group.
        if unsafe { libc::kill(-self.process_group, signal) } == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }

    #[cfg(windows)]
    async fn all_processes_exited(&self, timeout: Duration) -> anyhow::Result<bool> {
        if !self.assigned {
            anyhow::bail!("shell process was not assigned to its containment job");
        }
        let deadline = Instant::now() + timeout;
        loop {
            let active_processes = unsafe { query_job_process_ids(self.handle) }?;
            // `child.wait()` proves the command process exited; the Job Object
            // process-id list proves no contained descendant remains.
            if active_processes.is_empty() {
                return Ok(true);
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Callers reap the group leader first: an unreaped zombie still counts
    /// as a group member, so the group would never report empty.
    #[cfg(not(windows))]
    async fn all_processes_exited(&self, timeout: Duration) -> anyhow::Result<bool> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.signal_group(0) {
                Err(error) if error.raw_os_error() == Some(libc::ESRCH) => return Ok(true),
                // Success or EPERM: a member still exists.
                Ok(()) => {}
                Err(error) if error.raw_os_error() == Some(libc::EPERM) => {}
                Err(error) => {
                    return Err(anyhow::anyhow!(
                        "could not observe shell process group: {error}"
                    ))
                }
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[cfg(windows)]
    async fn terminate(&self) -> anyhow::Result<()> {
        if !self.assigned {
            anyhow::bail!("shell process was not assigned to its containment job");
        }
        if unsafe { terminate_job(self.handle) } == 0 {
            anyhow::bail!("TerminateJobObject failed for shell cleanup job");
        }
        Ok(())
    }

    #[cfg(not(windows))]
    async fn terminate(&self) -> anyhow::Result<()> {
        match self.signal_group(libc::SIGKILL) {
            Ok(()) => Ok(()),
            // The group is already gone; cleanup is observed by the caller.
            Err(error) if error.raw_os_error() == Some(libc::ESRCH) => Ok(()),
            Err(error) => anyhow::bail!("could not terminate shell process group: {error}"),
        }
    }
}

#[cfg(windows)]
impl Drop for ProcessContainment {
    fn drop(&mut self) {
        if self.handle != 0 {
            unsafe { close_handle(self.handle) };
        }
    }
}

async fn wait_for_process(
    child: &mut tokio::process::Child,
    mut cancellation: Option<watch::Receiver<bool>>,
    timeout_duration: Duration,
) -> anyhow::Result<WaitOutcome> {
    let wait = async {
        if let Some(ref mut receiver) = cancellation {
            if *receiver.borrow() {
                return Ok::<WaitOutcome, anyhow::Error>(WaitOutcome::Cancelled);
            }
            tokio::select! {
                status = child.wait() => Ok::<WaitOutcome, anyhow::Error>(WaitOutcome::Exited(status?)),
                changed = wait_for_cancellation(receiver) => {
                    changed?;
                    Ok::<WaitOutcome, anyhow::Error>(WaitOutcome::Cancelled)
                }
            }
        } else {
            Ok::<WaitOutcome, anyhow::Error>(WaitOutcome::Exited(child.wait().await?))
        }
    };

    Ok(match tokio::time::timeout(timeout_duration, wait).await {
        Ok(outcome) => outcome?,
        Err(_) => WaitOutcome::TimedOut,
    })
}

async fn wait_for_cancellation(receiver: &mut watch::Receiver<bool>) -> anyhow::Result<()> {
    while !*receiver.borrow() {
        receiver
            .changed()
            .await
            .map_err(|_| anyhow::anyhow!("shell cancellation owner was dropped"))?;
    }
    Ok(())
}

async fn cleanup_process(
    child: &mut tokio::process::Child,
    containment: &ProcessContainment,
    reason: &'static str,
) -> ShellCleanupError {
    let terminate_error = containment.terminate().await.err();
    // On Unix the shell leads its process group and stays a zombie member until
    // reaped, so reap it before observing the group.
    #[cfg(not(windows))]
    let child_exited = wait_child_for_cleanup(child).await;
    let (tree_exited, tree_error) = if terminate_error.is_none() {
        match containment.all_processes_exited(CLEANUP_TIMEOUT).await {
            Ok(exited) => (exited, None),
            Err(error) => (false, Some(error)),
        }
    } else {
        (false, None)
    };
    #[cfg(windows)]
    let child_exited = wait_child_for_cleanup(child).await;

    if terminate_error.is_none() && tree_exited && child_exited {
        ShellCleanupError {
            status: ShellCleanupStatus::Observed,
            reason,
            detail: "the contained shell and process tree exited".to_string(),
        }
    } else {
        let mut detail = format!(
            "process termination was not fully observed (tree_exited={}, child_exited={})",
            tree_exited, child_exited
        );
        if let Some(error) = terminate_error {
            detail.push_str(&format!("; termination failed: {}", error));
        }
        if let Some(error) = tree_error {
            detail.push_str(&format!("; exit observation failed: {}", error));
        }
        ShellCleanupError {
            status: ShellCleanupStatus::Uncertain,
            reason,
            detail,
        }
    }
}

async fn wait_child_for_cleanup(child: &mut tokio::process::Child) -> bool {
    tokio::time::timeout(CLEANUP_TIMEOUT, child.wait())
        .await
        .ok()
        .and_then(Result::ok)
        .is_some()
}

type ReaderTask = JoinHandle<io::Result<Vec<u8>>>;

async fn read_bounded_pipe<R: tokio::io::AsyncRead + Unpin>(mut pipe: R) -> io::Result<Vec<u8>> {
    let mut captured = Vec::new();
    let mut truncated = false;
    let mut buf = [0u8; 8192];
    loop {
        let n = pipe.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        if captured.len() < MAX_CAPTURE_BYTES {
            let remaining = MAX_CAPTURE_BYTES - captured.len();
            if n <= remaining {
                captured.extend_from_slice(&buf[..n]);
            } else {
                captured.extend_from_slice(&buf[..remaining]);
                truncated = true;
            }
        } else {
            truncated = true;
        }
    }
    if truncated {
        captured.extend_from_slice(TRUNCATION_NOTICE);
    }
    Ok(captured)
}

fn normalize_command_for_blocklist(input: &str) -> String {
    let unquoted: String = input
        .to_lowercase()
        .replace('\\', "/")
        .chars()
        .filter(|&c| c != '\'' && c != '"')
        .collect();
    unquoted.split_whitespace().collect::<Vec<_>>().join(" ")
}

async fn collect_reader(task: ReaderTask) -> Vec<u8> {
    let mut task = task;
    match tokio::time::timeout(CLEANUP_TIMEOUT, &mut task).await {
        Ok(Ok(Ok(bytes))) => bytes,
        Ok(Ok(Err(_))) | Ok(Err(_)) | Err(_) => {
            task.abort();
            let _ = task.await;
            Vec::new()
        }
    }
}

async fn collect_readers(
    stdout: Option<ReaderTask>,
    stderr: Option<ReaderTask>,
) -> (Vec<u8>, Vec<u8>) {
    let stdout = match stdout {
        Some(task) => collect_reader(task).await,
        None => Vec::new(),
    };
    let stderr = match stderr {
        Some(task) => collect_reader(task).await,
        None => Vec::new(),
    };
    (stdout, stderr)
}

#[cfg(windows)]
async fn cleanup_uncontained_child(
    child: &mut tokio::process::Child,
    reason: &'static str,
) -> ShellCleanupError {
    let termination = child
        .raw_handle()
        .map(|handle| unsafe { terminate_process(handle as usize) != 0 })
        .unwrap_or(false);
    let exited = tokio::time::timeout(CLEANUP_TIMEOUT, child.wait())
        .await
        .ok()
        .and_then(Result::ok)
        .is_some();
    ShellCleanupError {
        status: ShellCleanupStatus::Uncertain,
        reason,
        detail: format!(
            "containment was not established; direct suspended-process cleanup termination={}, exit_observed={}",
            termination, exited
        ),
    }
}

/// Tool to execute shell commands with guardrails (blocklist and timeout).
#[derive(Debug, Clone)]
pub struct ShellExecTool {
    pub default_timeout_secs: u64,
    pub blocklist: Vec<String>,
    pub path_policy: Option<Arc<crate::path_policy::PathPolicy>>,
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
            path_policy: None,
        }
    }
}

impl ShellExecTool {
    pub fn with_policy(path_policy: Option<Arc<crate::path_policy::PathPolicy>>) -> Self {
        Self {
            path_policy,
            ..Self::default()
        }
    }

    /// Returns true when this shell tool is confined to a project folder AND
    /// backed by an OS sandbox capable of denying network access offline.
    pub fn can_run_offline(&self) -> bool {
        self.path_policy.is_some() && crate::sandbox::shell_sandbox_status().available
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
                    "description": "Optional maximum execution time in seconds (default: 30, range: 1..=600)."
                }
            },
            "required": ["command"]
        })
    }

    fn is_mutating(&self) -> bool {
        true
    }

    fn approval_summary(&self, _args: &serde_json::Value) -> Option<String> {
        if cfg!(target_os = "windows") && self.path_policy.is_some() {
            Some(
                "Warning: unconfined on Windows (no OS sandbox); the command blocklist is not a sandbox and does not confine this command."
                    .to_string(),
            )
        } else {
            None
        }
    }

    fn capability(&self, _args: &serde_json::Value) -> ToolCapability {
        if self.can_run_offline() {
            ToolCapability::LocalOnly
        } else {
            ToolCapability::UnrestrictedExternal
        }
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<String> {
        self.execute_result(args).await.map(|result| result.output)
    }

    async fn execute_result(&self, args: serde_json::Value) -> anyhow::Result<ToolExecutionResult> {
        let policy = crate::ToolExecutionPolicy::current();
        let required_capability = self.capability(&args);
        if !policy.allows(required_capability) {
            return Err(policy.blocked_error(self.name(), required_capability));
        }

        let cmd_str = args["command"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Missing 'command' parameter"))?;

        // Guardrail: Check command against blocklist
        let normalized = normalize_command_for_blocklist(cmd_str);
        for blocked in &self.blocklist {
            let normalized_blocked = normalize_command_for_blocklist(blocked);
            if !normalized_blocked.is_empty() && normalized.contains(&normalized_blocked) {
                anyhow::bail!(
                    "Command blocked by shell guardrail (destructive command pattern '{}')",
                    blocked
                );
            }
        }

        let timeout_secs = args["timeout_secs"]
            .as_u64()
            .unwrap_or(self.default_timeout_secs)
            .clamp(1, 600);
        let timeout_duration = Duration::from_secs(timeout_secs);

        let mut _sandbox_guard: Option<crate::sandbox::SandboxTempGuard> = None;
        let mut cmd = if let Some(path_policy) = &self.path_policy {
            let canonical_root = path_policy.canonical_root()?;
            let effective_cwd = if let Some(cwd_str) = args["cwd"].as_str() {
                let resolved = path_policy.resolve(cwd_str, crate::path_policy::Access::Read)?;
                if !resolved.is_dir() {
                    anyhow::bail!("Working directory not found: '{}'", cwd_str);
                }
                resolved
            } else {
                canonical_root.clone()
            };

            if let Some((sandboxed_cmd, guard)) = crate::sandbox::build_sandboxed_command(
                cmd_str,
                &canonical_root,
                &effective_cwd,
                policy.internet_enabled(),
                path_policy.extra_read_files(),
            )? {
                _sandbox_guard = Some(guard);
                sandboxed_cmd
            } else if cfg!(target_os = "windows") {
                let mut c = Command::new("cmd");
                c.args(["/C", cmd_str]);
                c.current_dir(&effective_cwd);
                c
            } else {
                anyhow::bail!(
                    "Shell confinement is enabled, but no OS sandbox backend is available on this host."
                );
            }
        } else {
            let mut c = if cfg!(target_os = "windows") {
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
                c.current_dir(cwd);
            }
            c
        };
        cmd.kill_on_drop(true);

        #[cfg(windows)]
        let mut containment = ProcessContainment::prepare()?;

        #[cfg(windows)]
        cmd.creation_flags(CREATE_SUSPENDED);

        #[cfg(not(windows))]
        cmd.process_group(0);

        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let cancellation = args
            .get(INTERNAL_CANCELLATION_ID)
            .and_then(|value| value.as_u64())
            .and_then(take_cancellation);
        let mut child = cmd
            .spawn()
            .map_err(|e| anyhow::anyhow!("Failed to execute command: {}", e))?;

        let stdout = child.stdout.take().map(|pipe| tokio::spawn(read_bounded_pipe(pipe)));
        let stderr = child.stderr.take().map(|pipe| tokio::spawn(read_bounded_pipe(pipe)));

        #[cfg(windows)]
        if let Err(error) = containment.assign_and_resume(&child) {
            let cleanup = if containment.assigned {
                cleanup_process(&mut child, &containment, "containment setup").await
            } else {
                cleanup_uncontained_child(&mut child, "containment setup").await
            };
            let _ = collect_readers(stdout, stderr).await;
            return Err(anyhow::Error::new(ShellCleanupError {
                status: ShellCleanupStatus::Uncertain,
                reason: "containment setup",
                detail: format!("{}; {}", error, cleanup.detail),
            }));
        }

        #[cfg(not(windows))]
        let containment = ProcessContainment::attach(&child)?;

        let wait_outcome = match wait_for_process(&mut child, cancellation, timeout_duration).await
        {
            Ok(outcome) => outcome,
            Err(error) => {
                let cleanup = cleanup_process(&mut child, &containment, "wait failure").await;
                let _ = collect_readers(stdout, stderr).await;
                return Err(anyhow::Error::new(ShellCleanupError {
                    status: cleanup.status,
                    reason: "wait failure",
                    detail: format!("{}; {}", error, cleanup.detail),
                }));
            }
        };
        let output_status = match wait_outcome {
            WaitOutcome::Exited(status) => {
                match containment.all_processes_exited(CLEANUP_TIMEOUT).await {
                    Ok(true) => status,
                    Ok(false) => {
                        let cleanup = cleanup_process(&mut child, &containment, "timed out").await;
                        let _ = collect_readers(stdout, stderr).await;
                        return Err(anyhow::Error::new(cleanup));
                    }
                    Err(error) => {
                        let cleanup =
                            cleanup_process(&mut child, &containment, "exit observation").await;
                        let _ = collect_readers(stdout, stderr).await;
                        return Err(anyhow::Error::new(ShellCleanupError {
                            status: cleanup.status,
                            reason: "exit observation",
                            detail: format!("{}; {}", error, cleanup.detail),
                        }));
                    }
                }
            }
            WaitOutcome::Cancelled => {
                let cleanup = cleanup_process(&mut child, &containment, "cancelled").await;
                let _ = collect_readers(stdout, stderr).await;
                return Err(anyhow::Error::new(cleanup));
            }
            WaitOutcome::TimedOut => {
                let cleanup = cleanup_process(&mut child, &containment, "timed out").await;
                let _ = collect_readers(stdout, stderr).await;
                return Err(anyhow::Error::new(cleanup));
            }
        };

        let (stdout, stderr) = collect_readers(stdout, stderr).await;

        let stdout = crate::pre_extract::clean_shell_output(&String::from_utf8_lossy(&stdout));
        let stderr = crate::pre_extract::clean_shell_output(&String::from_utf8_lossy(&stderr));
        let exit_code = output_status.code().unwrap_or(-1);

        let mut result = format!("EXIT CODE: {}\n", exit_code);
        if !stdout.is_empty() {
            result.push_str(&format!("STDOUT:\n{}\n", stdout.trim_end()));
        }
        if !stderr.is_empty() {
            result.push_str(&format!("STDERR:\n{}\n", stderr.trim_end()));
        }

        Ok(ToolExecutionResult {
            output: result.trim_end().to_string(),
            exit_code: Some(exit_code),
            sources: Vec::new(),
            completion: None,
        })
    }
}

#[cfg(windows)]
const CREATE_SUSPENDED: u32 = 0x0000_0004;
#[cfg(windows)]
const THREAD_SUSPEND_RESUME: u32 = 0x0002;
#[cfg(windows)]
const TH32CS_SNAPTHREAD: u32 = 0x0000_0004;
#[cfg(windows)]
const INVALID_HANDLE_VALUE: usize = usize::MAX;

#[cfg(windows)]
#[repr(C)]
struct JobObjectBasicLimitInformation {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: u32,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[cfg(windows)]
#[repr(C)]
struct IoCounters {
    read_operations: u64,
    write_operations: u64,
    other_operations: u64,
    read_bytes: u64,
    write_bytes: u64,
    other_bytes: u64,
}

#[cfg(windows)]
#[repr(C)]
struct JobObjectExtendedLimitInformation {
    basic: JobObjectBasicLimitInformation,
    io: IoCounters,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

#[cfg(windows)]
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;
#[cfg(windows)]
const JOB_OBJECT_BASIC_PROCESS_ID_LIST: u32 = 3;
#[cfg(windows)]
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

#[cfg(windows)]
#[repr(C)]
struct ThreadEntry32 {
    dw_size: u32,
    cnt_usage: u32,
    th32_thread_id: u32,
    th32_owner_process_id: u32,
    tp_base_pri: i32,
    tp_delta_pri: i32,
    dw_flags: u32,
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateJobObjectW(attributes: usize, name: usize) -> usize;
    fn SetInformationJobObject(
        job: usize,
        info_class: u32,
        info: *const JobObjectExtendedLimitInformation,
        info_len: u32,
    ) -> i32;
    fn AssignProcessToJobObject(job: usize, process: usize) -> i32;
    fn TerminateJobObject(job: usize, exit_code: u32) -> i32;
    fn TerminateProcess(process: usize, exit_code: u32) -> i32;
    fn QueryInformationJobObject(
        job: usize,
        info_class: u32,
        info: *mut std::ffi::c_void,
        info_len: u32,
        return_len: *mut u32,
    ) -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> usize;
    fn Thread32First(snapshot: usize, entry: *mut ThreadEntry32) -> i32;
    fn Thread32Next(snapshot: usize, entry: *mut ThreadEntry32) -> i32;
    fn OpenThread(access: u32, inherit_handle: i32, thread_id: u32) -> usize;
    fn ResumeThread(thread: usize) -> u32;
    fn CloseHandle(handle: usize) -> i32;
    fn GetLastError() -> u32;
}

#[cfg(windows)]
unsafe fn create_job_object() -> usize {
    CreateJobObjectW(0, 0)
}

#[cfg(windows)]
unsafe fn configure_job(job: usize) -> anyhow::Result<()> {
    let info = JobObjectExtendedLimitInformation {
        basic: JobObjectBasicLimitInformation {
            per_process_user_time_limit: 0,
            per_job_user_time_limit: 0,
            limit_flags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            minimum_working_set_size: 0,
            maximum_working_set_size: 0,
            active_process_limit: 0,
            affinity: 0,
            priority_class: 0,
            scheduling_class: 0,
        },
        io: IoCounters {
            read_operations: 0,
            write_operations: 0,
            other_operations: 0,
            read_bytes: 0,
            write_bytes: 0,
            other_bytes: 0,
        },
        process_memory_limit: 0,
        job_memory_limit: 0,
        peak_process_memory_used: 0,
        peak_job_memory_used: 0,
    };
    if SetInformationJobObject(
        job,
        JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
        &info,
        std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
    ) == 0
    {
        return Err(last_windows_error("SetInformationJobObject"));
    }
    Ok(())
}

#[cfg(windows)]
unsafe fn assign_process(job: usize, process: usize) -> bool {
    AssignProcessToJobObject(job, process) != 0
}

#[cfg(windows)]
unsafe fn query_job_process_ids(job: usize) -> anyhow::Result<Vec<u32>> {
    let mut buffer = [0u8; 4096];
    let mut returned = 0;
    if QueryInformationJobObject(
        job,
        JOB_OBJECT_BASIC_PROCESS_ID_LIST,
        buffer.as_mut_ptr().cast(),
        buffer.len() as u32,
        &mut returned,
    ) == 0
    {
        return Err(last_windows_error("QueryInformationJobObject"));
    }
    let count = u32::from_ne_bytes(buffer[4..8].try_into().unwrap()) as usize;
    let width = std::mem::size_of::<usize>();
    let mut process_ids = Vec::with_capacity(count);
    for index in 0..count {
        let offset = 8 + index * width;
        if offset + width > buffer.len() {
            return Err(anyhow::anyhow!(
                "Job Object process list exceeded the bounded query buffer"
            ));
        }
        let process_id = std::ptr::read_unaligned(buffer.as_ptr().add(offset) as *const usize);
        process_ids.push(process_id as u32);
    }
    Ok(process_ids)
}

#[cfg(windows)]
fn resume_process_threads(pid: u32) -> anyhow::Result<()> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(last_windows_error("CreateToolhelp32Snapshot"));
    }

    let mut entry = ThreadEntry32 {
        dw_size: std::mem::size_of::<ThreadEntry32>() as u32,
        cnt_usage: 0,
        th32_thread_id: 0,
        th32_owner_process_id: 0,
        tp_base_pri: 0,
        tp_delta_pri: 0,
        dw_flags: 0,
    };
    let mut found = false;
    let mut first_error = None;
    let mut has_entry = unsafe { Thread32First(snapshot, &mut entry) != 0 };
    while has_entry {
        if entry.th32_owner_process_id == pid {
            let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32_thread_id) };
            if thread != 0 {
                found = true;
                let resumed = unsafe { ResumeThread(thread) };
                unsafe { close_handle(thread) };
                if resumed == u32::MAX {
                    first_error = Some(last_windows_error("ResumeThread"));
                }
                break;
            }
            first_error = Some(last_windows_error("OpenThread"));
        }
        has_entry = unsafe { Thread32Next(snapshot, &mut entry) != 0 };
    }
    unsafe { close_handle(snapshot) };

    if let Some(error) = first_error {
        return Err(error);
    }
    if !found {
        return Err(last_windows_error("Thread32First/Thread32Next"));
    }
    Ok(())
}

#[cfg(windows)]
unsafe fn terminate_job(job: usize) -> i32 {
    TerminateJobObject(job, 1)
}

#[cfg(windows)]
unsafe fn terminate_process(process: usize) -> i32 {
    TerminateProcess(process, 1)
}

#[cfg(windows)]
unsafe fn close_handle(handle: usize) {
    let _ = CloseHandle(handle);
}

#[cfg(windows)]
fn last_windows_error(operation: &str) -> anyhow::Error {
    anyhow::anyhow!("{} failed with Windows error {}", operation, unsafe {
        GetLastError()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_unconfined_warning_is_explicit_before_approval() {
        let policy = std::sync::Arc::new(crate::path_policy::PathPolicy::new(
            std::env::temp_dir().join("pivon-shell-summary-ws"),
        ));
        let tool = ShellExecTool::with_policy(Some(policy));
        let summary = tool
            .approval_summary(&json!({"command": "dir"}))
            .expect("Windows shell without an OS sandbox must warn before approval");
        assert!(summary.contains("unconfined on Windows"), "{summary}");
        assert!(summary.contains("no OS sandbox"), "{summary}");
        assert!(summary.contains("not a sandbox"), "{summary}");
    }

    #[cfg(not(windows))]
    #[test]
    fn approval_summary_stays_none_off_windows() {
        let policy = std::sync::Arc::new(crate::path_policy::PathPolicy::new(
            std::env::temp_dir().join("pivon-shell-summary-ws"),
        ));
        let tool = ShellExecTool::with_policy(Some(policy));
        assert!(tool.approval_summary(&json!({"command": "ls"})).is_none());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_containment_assigns_before_resume_and_observes_exit() {
        let mut containment = ProcessContainment::prepare().expect("job configuration succeeds");
        let mut command = Command::new("cmd");
        command
            .args(["/C", "exit 0"])
            .creation_flags(CREATE_SUSPENDED);
        let mut child = command.spawn().expect("suspended child spawns");
        containment
            .assign_and_resume(&child)
            .expect("suspended child is assigned before resume");
        let status = child.wait().await.expect("child exit is observable");
        assert!(status.success());
        assert!(containment
            .all_processes_exited(CLEANUP_TIMEOUT)
            .await
            .expect("job process accounting query succeeds"));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn cancellation_observes_shell_child_tree_and_prevents_late_write() {
        let root = std::env::temp_dir().join(format!(
            "pivon-c05-shell-tree-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock should be after epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).expect("create private shell fixture root");
        std::fs::write(
            root.join("child.ps1"),
            r#"Start-Sleep -Seconds 30
Set-Content -LiteralPath (Join-Path $PSScriptRoot 'late.txt') -Value late
"#,
        )
        .expect("write child fixture");
        std::fs::write(
            root.join("spawn.ps1"),
            r#"Set-Content -LiteralPath (Join-Path $PSScriptRoot 'started.txt') -Value started
$child = Start-Process -FilePath powershell.exe -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File',(Join-Path $PSScriptRoot 'child.ps1') -PassThru
Wait-Process -Id $child.Id
"#,
        )
        .expect("write parent fixture");

        let (sender, receiver) = watch::channel(false);
        let cancellation_id = 50_005;
        register_cancellation(cancellation_id, receiver);
        let tool = ShellExecTool::default();
        let args = json!({
            "command": "powershell -NoProfile -ExecutionPolicy Bypass -File spawn.ps1",
            "cwd": root,
            INTERNAL_CANCELLATION_ID: cancellation_id,
        });
        let task = tokio::spawn(async move { tool.execute(args).await });

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if root.join("started.txt").exists() {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("parent process must signal before cancellation");

        sender
            .send(true)
            .expect("cancellation owner is still listening");
        let error = tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .expect("contained cleanup must finish within the test bound")
            .expect("shell task must not panic")
            .expect_err("cancellation must return a cleanup result");
        unregister_cancellation(cancellation_id);

        let cleanup = error
            .downcast_ref::<ShellCleanupError>()
            .expect("shell cancellation must retain typed cleanup evidence");
        assert_eq!(cleanup.status, ShellCleanupStatus::Observed);
        assert!(
            !root.join("late.txt").exists(),
            "a killed child must not produce an effect after terminal cleanup"
        );
        std::fs::remove_dir_all(root).expect("remove private shell fixture root");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn parent_exit_before_descendant_is_reported_as_observed_cleanup() {
        let root = std::env::temp_dir().join(format!(
            "pivon-c05-parent-exit-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock should be after epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).expect("create private shell fixture root");
        std::fs::write(
            root.join("child.ps1"),
            r#"Start-Sleep -Seconds 30
Set-Content -LiteralPath (Join-Path $PSScriptRoot 'late.txt') -Value late
"#,
        )
        .expect("write child fixture");
        std::fs::write(
            root.join("spawn.ps1"),
            r#"Set-Content -LiteralPath (Join-Path $PSScriptRoot 'started.txt') -Value started
Start-Process -FilePath powershell.exe -WorkingDirectory $env:TEMP -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File',(Join-Path $PSScriptRoot 'child.ps1') | Out-Null
"#,
        )
        .expect("write parent fixture");

        let error = ShellExecTool::default()
            .execute(json!({
                "command": "powershell -NoProfile -ExecutionPolicy Bypass -File spawn.ps1",
                "cwd": root,
            }))
            .await
            .expect_err("a live descendant after parent exit needs cleanup");
        let cleanup = error
            .downcast_ref::<ShellCleanupError>()
            .expect("parent exit cleanup retains typed evidence");
        assert_eq!(cleanup.status, ShellCleanupStatus::Observed);
        assert!(!root.join("late.txt").exists());
        std::fs::remove_dir_all(root).expect("remove private shell fixture root");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn timeout_observes_contained_process_cleanup() {
        let error = ShellExecTool::default()
            .execute(json!({
                "command": "powershell -NoProfile -Command Start-Sleep -Seconds 30",
                "timeout_secs": 1,
            }))
            .await
            .expect_err("timed out command needs cleanup");
        let cleanup = error
            .downcast_ref::<ShellCleanupError>()
            .expect("timeout retains typed cleanup evidence");
        assert_eq!(cleanup.status, ShellCleanupStatus::Observed);
    }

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
        for cmd in ["rm -rf /", "rm   -rf  '/'", "\"rm\" -rf /*"] {
            let res = tool
                .execute(json!({
                    "command": cmd
                }))
                .await;
            assert!(res.is_err(), "expected '{cmd}' to be blocked");
            assert!(
                res.unwrap_err()
                    .to_string()
                    .contains("Command blocked by shell guardrail"),
                "unexpected error message for '{cmd}'"
            );
        }
    }

    #[tokio::test]
    async fn bounded_pipe_caps_capture_above_two_mib_without_stalling() {
        let payload = vec![b'A'; 2 * 1024 * 1024 + 4096];
        let captured = read_bounded_pipe(payload.as_slice()).await.unwrap();
        assert_eq!(captured.len(), MAX_CAPTURE_BYTES + TRUNCATION_NOTICE.len());
        assert!(captured.ends_with(TRUNCATION_NOTICE));

        #[cfg(not(windows))]
        {
            let tool = ShellExecTool::default();
            let res = tool
                .execute_result(json!({
                    "command": "head -c 2200000 /dev/zero | tr '\\0' 'x'"
                }))
                .await
                .expect("large output command should finish without SIGPIPE/stall");
            assert_eq!(res.exit_code, Some(0));
            assert!(
                res.output.contains("[... output truncated at 1 MiB ...]"),
                "{}",
                res.output
            );
        }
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

    #[tokio::test]
    async fn confined_shell_rejects_outside_cwd_and_respects_sandbox_offline_policy() {
        let root = std::env::temp_dir().join(format!("pivon_shell_root_{}", uuid::Uuid::new_v4()));
        let outside =
            std::env::temp_dir().join(format!("pivon_shell_outside_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let policy = Arc::new(crate::path_policy::PathPolicy::new(root.clone()));
        let tool = ShellExecTool::with_policy(Some(policy));

        if crate::sandbox::shell_sandbox_status().available {
            assert_eq!(tool.capability(&json!({})), ToolCapability::LocalOnly);
        } else {
            assert_eq!(
                tool.capability(&json!({})),
                ToolCapability::UnrestrictedExternal
            );
        }

        // cwd outside project folder is always rejected.
        let err = tool
            .execute(json!({
                "command": "echo hi",
                "cwd": outside.to_string_lossy()
            }))
            .await
            .expect_err("cwd outside project folder must be rejected");
        assert!(err
            .to_string()
            .contains("outside the allowed project folder"));

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }
}
