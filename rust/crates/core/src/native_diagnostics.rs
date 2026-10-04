//! Opt-in, content-minimized diagnostics for one managed llama-server attempt.
//!
//! The launcher must provide a fresh absolute directory through
//! `PIERTANOVA_DIAGNOSTICS_DIR`. No diagnostics are written otherwise.

use anyhow::{Context, Result};
use serde::Serialize;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::io::BufReader;
use tokio::task::JoinHandle;
#[cfg(test)]
use uuid::Uuid;

const EVENT_LIMIT_BYTES: u64 = 512 * 1024;
const OUTPUT_LIMIT_BYTES: usize = 256 * 1024;
const MAX_OUTPUT_LINE_BYTES: usize = 4096;

static RUNTIME_DIAGNOSTIC: OnceLock<Result<Option<Arc<NativeDiagnostic>>, String>> =
    OnceLock::new();
static RUNTIME_ATTEMPT_USED: AtomicBool = AtomicBool::new(false);

#[derive(Debug)]
pub(crate) struct NativeDiagnostic {
    events: Mutex<File>,
    events_path: PathBuf,
    output: Mutex<OutputState>,
    output_truncated: AtomicBool,
    event_bytes: AtomicUsize,
}

#[derive(Debug)]
struct OutputState {
    file: File,
    bytes: usize,
}

#[derive(Debug, Serialize)]
struct Event<'a, T> {
    timestamp_utc: String,
    event: &'a str,
    details: T,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum DiagnosticPhase {
    AdmissionStarted,
    AdmissionPassed,
    AdmissionFailed,
    ServerReady,
    FirstRequest,
    ResponseStatus(u16),
    FirstSseEvent,
    RequestComplete,
    RequestFailed,
    RequestCancelled,
}

impl DiagnosticPhase {
    fn name(self) -> &'static str {
        match self {
            Self::AdmissionStarted => "gpu_admission_started",
            Self::AdmissionPassed => "gpu_admission_passed",
            Self::AdmissionFailed => "gpu_admission_failed",
            Self::ServerReady => "server_ready",
            Self::FirstRequest => "first_request",
            Self::ResponseStatus(_) => "response_status",
            Self::FirstSseEvent => "first_sse_event",
            Self::RequestComplete => "request_complete",
            Self::RequestFailed => "request_failed",
            Self::RequestCancelled => "request_cancelled",
        }
    }

    fn status(self) -> Option<u16> {
        match self {
            Self::ResponseStatus(status) => Some(status),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub(crate) struct RequestDiagnostics {
    pub payload_bytes: usize,
    pub message_count: usize,
    pub system_message_count: usize,
    pub system_content_bytes: usize,
    pub user_message_count: usize,
    pub user_content_bytes: usize,
    pub assistant_message_count: usize,
    pub assistant_content_bytes: usize,
    pub tool_message_count: usize,
    pub tool_content_bytes: usize,
    pub tool_count: usize,
    pub tool_schema_bytes: usize,
    pub max_tokens: Option<usize>,
    pub context_length: usize,
    pub thinking_enabled: bool,
    pub tool_turn: usize,
}

impl NativeDiagnostic {
    /// Opens a process-shared diagnostic sink when explicitly enabled by a launcher.
    /// A configured but invalid destination is an error; callers must fail closed.
    pub(crate) fn open_from_env() -> Result<Option<Arc<Self>>> {
        let initialized = RUNTIME_DIAGNOSTIC.get_or_init(|| {
            match std::env::var_os("PIERTANOVA_DIAGNOSTICS_DIR") {
                None => Ok(None),
                Some(path) => Self::open(PathBuf::from(path))
                    .map(|sink| Some(Arc::new(sink)))
                    .map_err(|error| format!("{error:#}")),
            }
        });
        initialized
            .clone()
            .map_err(|message| anyhow::anyhow!(message))
    }

    fn open(path: PathBuf) -> Result<Self> {
        anyhow::ensure!(path.is_absolute(), "diagnostics directory must be absolute");
        fs::create_dir_all(&path)
            .with_context(|| format!("create diagnostics directory {}", path.display()))?;
        let metadata = fs::symlink_metadata(&path)
            .with_context(|| format!("inspect diagnostics directory {}", path.display()))?;
        anyhow::ensure!(
            metadata.is_dir() && !metadata.file_type().is_symlink(),
            "diagnostics destination must be a real directory"
        );

        let events_path = path.join("events.jsonl");
        let events = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&events_path)
            .with_context(|| {
                format!(
                    "create fresh diagnostic event file {}",
                    events_path.display()
                )
            })?;
        let output_path = path.join("native-output.log");
        let output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&output_path)
            .with_context(|| {
                format!(
                    "create fresh diagnostic output file {}",
                    output_path.display()
                )
            })?;
        let sink = Self {
            events: Mutex::new(events),
            events_path,
            output: Mutex::new(OutputState {
                file: output,
                bytes: 0,
            }),
            output_truncated: AtomicBool::new(false),
            event_bytes: AtomicUsize::new(0),
        };
        sink.record("diagnostics_started", &serde_json::json!({"format": 1}))?;
        Ok(sink)
    }

    /// Allows exactly one managed server attempt in diagnostic mode for this process.
    pub(crate) fn claim_server_attempt(&self) -> Result<()> {
        anyhow::ensure!(
            !RUNTIME_ATTEMPT_USED.swap(true, Ordering::SeqCst),
            "diagnostic mode permits one llama-server attempt per application process"
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_launch(
        &self,
        pid: Option<u32>,
        executable: &Path,
        model: &Path,
        gpu_layers: i32,
        context_length: usize,
        host: &str,
        port: u16,
    ) -> Result<()> {
        self.record(
            if pid.is_some() {
                "server_spawned"
            } else {
                "server_launch_intent"
            },
            &serde_json::json!({
                "pid": pid,
                "executable": executable,
                "model": model,
                "gpu_layers": gpu_layers,
                "context_length": context_length,
                "host": host,
                "port": port,
                "no_warmup": true,
            }),
        )
    }

    pub(crate) fn record_phase(&self, phase: DiagnosticPhase) -> Result<()> {
        let status = phase.status();
        self.record(phase.name(), &serde_json::json!({"status": status}))
    }

    pub(crate) fn record_request_built(&self, request: RequestDiagnostics) -> Result<()> {
        self.record("request_built", &request)
    }

    pub(crate) fn record_exit(&self, status: &ExitStatus) -> Result<()> {
        #[cfg(unix)]
        let signal = {
            use std::os::unix::process::ExitStatusExt;
            status.signal()
        };
        #[cfg(not(unix))]
        let signal: Option<i32> = None;
        self.record(
            "server_exit",
            &serde_json::json!({
                "success": status.success(),
                "code": status.code(),
                "signal": signal,
            }),
        )
    }

    pub(crate) fn record_error(&self, category: &'static str) -> Result<()> {
        anyhow::ensure!(
            matches!(
                category,
                "spawn" | "startup" | "transport" | "stream" | "cancel" | "cleanup"
            ),
            "unsupported diagnostic error category"
        );
        self.record("process_error", &serde_json::json!({"category": category}))
    }

    pub(crate) fn record_turn_index(&self, turn: usize) -> Result<()> {
        self.record("tool_turn", &serde_json::json!({"index": turn}))
    }

    pub(crate) fn capture_output_line(&self, stream: &'static str, line: &str) {
        let Some(category) = native_diagnostic_category(line) else {
            return;
        };
        let mut output = self
            .output
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if output.bytes >= OUTPUT_LIMIT_BYTES {
            if !self.output_truncated.swap(true, Ordering::SeqCst) {
                drop(output);
                let _ = self.record("native_output_truncated", &serde_json::json!({}));
            }
            return;
        }
        let row = format!("{} [{}] category={}\n", timestamp_utc(), stream, category);
        let available = OUTPUT_LIMIT_BYTES.saturating_sub(output.bytes);
        let bytes = row.as_bytes();
        let length = bytes.len().min(available);
        if output.file.write_all(&bytes[..length]).is_ok() && output.file.flush().is_ok() {
            output.bytes += length;
        } else {
            self.output_truncated.store(true, Ordering::SeqCst);
        }
    }

    fn record<T: Serialize>(&self, name: &str, details: &T) -> Result<()> {
        let row = serde_json::to_vec(&Event {
            timestamp_utc: timestamp_utc(),
            event: name,
            details,
        })?;
        let mut used = self.event_bytes.load(Ordering::SeqCst);
        loop {
            let next = used.saturating_add(row.len()).saturating_add(1);
            anyhow::ensure!(
                next <= EVENT_LIMIT_BYTES as usize,
                "diagnostic event log reached its size limit"
            );
            match self
                .event_bytes
                .compare_exchange(used, next, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => break,
                Err(actual) => used = actual,
            }
        }
        let mut file = self
            .events
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Err(error) = file
            .write_all(&row)
            .and_then(|()| file.write_all(b"\n"))
            .and_then(|()| file.flush())
        {
            self.event_bytes.fetch_sub(row.len() + 1, Ordering::SeqCst);
            return Err(error)
                .with_context(|| format!("append diagnostics to {}", self.events_path.display()));
        }
        Ok(())
    }
}

pub(crate) fn runtime_diagnostic() -> Result<Option<Arc<NativeDiagnostic>>> {
    NativeDiagnostic::open_from_env()
}

pub(crate) fn drain_output<R>(
    reader: R,
    sink: Arc<NativeDiagnostic>,
    stream: &'static str,
) -> JoinHandle<()>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        let mut reader = BufReader::new(reader);
        let mut chunk = [0_u8; 1024];
        let mut line = Vec::with_capacity(MAX_OUTPUT_LINE_BYTES);
        let mut dropping_long_line = false;
        loop {
            match reader.read(&mut chunk).await {
                Ok(0) => {
                    if !line.is_empty() && !dropping_long_line {
                        let text = String::from_utf8_lossy(&line);
                        sink.capture_output_line(stream, text.trim_end_matches('\r'));
                    }
                    break;
                }
                Err(_) => {
                    sink.record(
                        "native_output_read_error",
                        &serde_json::json!({"stream": stream}),
                    )
                    .ok();
                    break;
                }
                Ok(count) => {
                    for byte in &chunk[..count] {
                        if *byte == b'\n' {
                            if !dropping_long_line {
                                let text = String::from_utf8_lossy(&line);
                                sink.capture_output_line(stream, text.trim_end_matches('\r'));
                            }
                            line.clear();
                            dropping_long_line = false;
                        } else if line.len() < MAX_OUTPUT_LINE_BYTES {
                            line.push(*byte);
                        } else {
                            dropping_long_line = true;
                            line.clear();
                        }
                    }
                }
            }
        }
    })
}

fn native_diagnostic_category(line: &str) -> Option<&'static str> {
    let lower = line.to_ascii_lowercase();
    if lower.contains("template error")
        || lower.contains("chat template") && lower.contains("error")
    {
        Some("TEMPLATE_ERROR")
    } else if lower.contains("context length exceeded")
        || lower.contains("context is full")
        || lower.contains("too many tokens")
    {
        Some("CONTEXT_LIMIT")
    } else if lower.contains("cuda")
        && (lower.contains("assertion") || lower.contains("device-side assert"))
    {
        Some("CUDA_ASSERT")
    } else if lower.contains("native_assert")
        || lower.contains("assertion")
        || lower.contains("fatal error")
        || lower.contains("fatal:")
    {
        Some("NATIVE_ASSERT_FATAL")
    } else if (lower.contains("model") || lower.contains("gguf"))
        && (lower.contains("failed to load") || lower.contains("loading model failed"))
    {
        Some("MODEL_LOAD_FAILURE")
    } else if (lower.contains("cuda") || lower.contains("ggml_cuda"))
        && (lower.contains("launch timed out") || lower.contains("timeout"))
    {
        Some("CUDA_TIMEOUT")
    } else if lower.contains("illegal memory access") || lower.contains("launch failure") {
        Some("CUDA_DEVICE_FAULT")
    } else if lower.contains("out of memory")
        || lower.contains("cuda_error_out_of_memory")
        || lower.contains("failed to allocate")
    {
        Some("CUDA_OUT_OF_MEMORY")
    } else if lower.contains("cublas_status") || lower.contains("cublas error") {
        Some("CUBLAS_ERROR")
    } else if lower.contains("assertion") || lower.contains("device-side assert") {
        Some("CUDA_ASSERT")
    } else if lower.contains("cuda error")
        || lower.contains("cuda failure")
        || lower.contains("cudamalloc")
        || lower.contains("cuda malloc")
        || lower.contains("allocation failed")
    {
        Some("CUDA_ERROR")
    } else {
        None
    }
}

fn timestamp_utc() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FixtureDir(PathBuf);

    impl FixtureDir {
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for FixtureDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fixture_sink() -> (FixtureDir, NativeDiagnostic) {
        let dir = FixtureDir(std::env::temp_dir().join(format!(
            "piertanova-native-diagnostics-test-{}",
            Uuid::new_v4()
        )));
        fs::create_dir(&dir.0).expect("create private diagnostics fixture directory");
        let sink = NativeDiagnostic::open(dir.path().to_path_buf()).expect("open fixture sink");
        (dir, sink)
    }

    #[test]
    fn diagnostic_output_filters_prompt_bearing_lines_and_caps_bytes() {
        let (_dir, sink) = fixture_sink();
        sink.capture_output_line("stderr", "CUDA error: failed to allocate 4096 bytes");
        sink.capture_output_line("stderr", "CUDA error: chat_template user prompt SECRET");
        sink.capture_output_line("stdout", &format!("out of memory {}", "x".repeat(300_000)));
        let saved =
            fs::read_to_string(_dir.path().join("native-output.log")).expect("read fixture output");
        assert!(saved.contains("category=CUDA_OUT_OF_MEMORY"));
        assert!(!saved.contains("chat_template"));
        assert!(!saved.contains("SECRET"));
        assert!(!saved.contains("CUDA error:"));
        assert!(saved.len() <= OUTPUT_LIMIT_BYTES);
    }

    #[test]
    fn diagnostic_classifier_records_only_fixed_categories() {
        assert_eq!(
            native_diagnostic_category("chat template error: SECRET prompt"),
            Some("TEMPLATE_ERROR")
        );
        assert_eq!(
            native_diagnostic_category("context is full"),
            Some("CONTEXT_LIMIT")
        );
        assert_eq!(
            native_diagnostic_category("ggml assertion failed"),
            Some("NATIVE_ASSERT_FATAL")
        );
        assert_eq!(
            native_diagnostic_category("CUDA device-side assert"),
            Some("CUDA_ASSERT")
        );
        assert_eq!(
            native_diagnostic_category("failed to load model SECRET.gguf"),
            Some("MODEL_LOAD_FAILURE")
        );
        assert_eq!(native_diagnostic_category("ordinary startup text"), None);
    }

    #[test]
    fn diagnostic_events_are_jsonl_and_record_crash_status() {
        let (_dir, sink) = fixture_sink();
        sink.record_phase(DiagnosticPhase::AdmissionStarted)
            .unwrap();
        sink.record_phase(DiagnosticPhase::AdmissionPassed).unwrap();
        sink.record_phase(DiagnosticPhase::ServerReady).unwrap();
        sink.record_phase(DiagnosticPhase::FirstRequest).unwrap();
        sink.record_request_built(RequestDiagnostics {
            payload_bytes: 42,
            message_count: 1,
            system_message_count: 0,
            system_content_bytes: 0,
            user_message_count: 1,
            user_content_bytes: 5,
            assistant_message_count: 0,
            assistant_content_bytes: 0,
            tool_message_count: 0,
            tool_content_bytes: 0,
            tool_count: 0,
            tool_schema_bytes: 0,
            max_tokens: Some(20),
            context_length: 4096,
            thinking_enabled: false,
            tool_turn: 1,
        })
        .unwrap();
        let events = fs::read_to_string(&sink.events_path).expect("read fixture events");
        let rows: Vec<serde_json::Value> = events
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert!(rows.iter().any(|row| row["event"] == "server_ready"));
        assert!(rows.iter().any(|row| row["event"] == "first_request"));
        assert!(rows.iter().any(
            |row| row["event"] == "request_built" && row["details"]["user_content_bytes"] == 5
        ));
    }

    #[tokio::test]
    async fn output_drain_handles_unbounded_line_without_unbounded_buffering() {
        let (_dir, sink) = fixture_sink();
        let payload = format!("{}CUDA error: private prompt", "x".repeat(2_000_000));
        let (mut writer, reader) = tokio::io::duplex(1024);
        let writer_task = tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            writer
                .write_all(payload.as_bytes())
                .await
                .expect("write fixture bytes");
        });
        let drain = drain_output(reader, Arc::new(sink), "stderr");
        tokio::time::timeout(std::time::Duration::from_secs(2), drain)
            .await
            .expect("bounded reader finishes")
            .expect("reader task succeeds");
        writer_task.await.expect("fixture writer succeeds");
    }

    #[test]
    fn diagnostic_directory_must_be_fresh_and_absolute() {
        let (_dir, _sink) = fixture_sink();
        let error = NativeDiagnostic::open(PathBuf::from("relative-diagnostics"))
            .expect_err("relative destination must fail");
        assert!(error.to_string().contains("absolute"));
    }

    #[tokio::test]
    async fn fixture_child_partial_crash_output_and_exit_are_recorded() {
        let (dir, sink) = fixture_sink();
        #[cfg(windows)]
        let mut child = tokio::process::Command::new("cmd")
            .args([
                "/C",
                "echo|set /p=CUDA error: out of memory SECRET 1>&2& exit /b 17",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn disposable fixture child");
        #[cfg(unix)]
        let mut child = tokio::process::Command::new("sh")
            .args([
                "-c",
                "printf 'CUDA error: out of memory SECRET' >&2; exit 17",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn disposable fixture child");
        let sink = Arc::new(sink);
        let drain = drain_output(
            child.stderr.take().expect("fixture stderr"),
            sink.clone(),
            "stderr",
        );
        let status = child.wait().await.expect("wait for fixture crash");
        drain.await.expect("drain fixture stderr");
        sink.record_exit(&status)
            .expect("record fixture exit status");
        let events = fs::read_to_string(dir.path().join("events.jsonl")).expect("read events");
        let native =
            fs::read_to_string(dir.path().join("native-output.log")).expect("read native output");
        assert!(!status.success());
        assert!(!native.contains("SECRET"));
        assert!(native.contains("category=CUDA_OUT_OF_MEMORY"));
        assert!(!events.contains("SECRET"));
        assert!(events.contains("\"code\":17"));
    }

    #[tokio::test]
    async fn fixture_child_cancellation_drains_and_records_exit() {
        let (dir, sink) = fixture_sink();
        #[cfg(windows)]
        let mut child = tokio::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn fixture child");
        #[cfg(unix)]
        let mut child = tokio::process::Command::new("sh")
            .args(["-c", "sleep 30"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn fixture child");
        let sink = Arc::new(sink);
        let drain = drain_output(
            child.stderr.take().expect("fixture stderr"),
            sink.clone(),
            "stderr",
        );
        child.kill().await.expect("cancel fixture child");
        let status = child.wait().await.expect("reap fixture child");
        sink.record_exit(&status).expect("record killed exit");
        drain.await.expect("drain killed child stderr");
        let events = fs::read_to_string(dir.path().join("events.jsonl")).expect("read events");
        assert!(events.contains("server_exit"));
        assert!(events.contains("\"success\":false"));
    }
}
