use super::*;

// The shell tool may spend up to 30 seconds starting/executing the child;
// the fixture must observe that outcome before declaring no connection.
#[cfg(windows)]
const LOOPBACK_CHILD_CONNECT_TIMEOUT: Duration = Duration::from_secs(35);

use pivon_tools::{Tool, ToolCapability};
use serde_json::Value;
use std::sync::{Mutex as StdMutex, OnceLock};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Mutex as AsyncMutex, MutexGuard as AsyncMutexGuard};

struct TestJournalRoot(std::path::PathBuf);

impl TestJournalRoot {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "pivon-test-journal-{}-{name}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).expect("create test journal root");
        Self(root)
    }

    fn journal(&self) -> Arc<AppJournal> {
        Arc::new(AppJournal::for_data_dir(self.0.join("data")))
    }
}

impl Drop for TestJournalRoot {
    fn drop(&mut self) {
        let Ok(temp_root) = std::env::temp_dir().canonicalize() else {
            return;
        };
        let Ok(target) = self.0.canonicalize() else {
            return;
        };
        let expected_prefix = format!("pivon-test-journal-{}-", std::process::id());
        let has_expected_prefix = target
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|name| name.starts_with(&expected_prefix));
        if target.parent() == Some(temp_root.as_path()) && has_expected_prefix {
            let _ = std::fs::remove_dir_all(target);
        }
    }
}

#[derive(Clone)]
struct CountingExecutor {
    calls: Arc<std::sync::atomic::AtomicUsize>,
    result: String,
}

impl CountingExecutor {
    fn new(result: impl Into<String>) -> Self {
        Self {
            calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            result: result.into(),
        }
    }
}

impl ScheduledTaskExecutor for CountingExecutor {
    fn execute(&self, _task: &ScheduledTaskRecord) -> ScheduledTaskFuture {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let result = self.result.clone();
        Box::pin(async move { Ok(result) })
    }
}

struct CountedExternalTool {
    calls: Arc<std::sync::atomic::AtomicUsize>,
    name: &'static str,
    capability: ToolCapability,
}

#[async_trait::async_trait]
impl Tool for CountedExternalTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        "Private external-effect fixture"
    }

    fn parameters_schema(&self) -> Value {
        serde_json::json!({"type":"object","properties":{}})
    }

    fn is_mutating(&self) -> bool {
        false
    }

    fn capability(&self, _args: &Value) -> ToolCapability {
        self.capability
    }

    async fn execute(&self, _args: Value) -> anyhow::Result<String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok("must not execute".to_string())
    }
}

struct DelayedFailureNotificationChild {
    polls: usize,
    fail_after_polls: usize,
    completion_observed: Arc<std::sync::atomic::AtomicBool>,
}

impl crate::windows::NotificationChild for DelayedFailureNotificationChild {
    fn try_wait(&mut self) -> std::io::Result<Option<bool>> {
        self.polls += 1;
        if self.polls >= self.fail_after_polls {
            self.completion_observed.store(true, Ordering::SeqCst);
            Ok(Some(false))
        } else {
            Ok(None)
        }
    }

    fn kill(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct DelayedFailureNotificationFactory {
    child: StdMutex<Option<DelayedFailureNotificationChild>>,
}

impl crate::windows::NotificationChildFactory for DelayedFailureNotificationFactory {
    fn spawn(
        &self,
        _title: &str,
        _message: &str,
    ) -> std::io::Result<Box<dyn crate::windows::NotificationChild>> {
        self.child
            .lock()
            .unwrap()
            .take()
            .map(|child| Box::new(child) as Box<dyn crate::windows::NotificationChild>)
            .ok_or_else(|| std::io::Error::other("delayed notification fixture already consumed"))
    }
}

async fn agent_http_fixture(
    tool_calls: Vec<(String, Value)>,
) -> (u16, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        let tool_response = serde_json::to_string(&json!({
                "choices": [{
                    "delta": {"tool_calls": tool_calls.iter().enumerate().map(|(index, (name, args))| json!({
                        "index": index,
                        "id": format!("scheduled-call-{index}"),
                        "type": "function",
                        "function": {"name": name, "arguments": args.to_string()}
                    })).collect::<Vec<_>>()}
                }]
            }))
            .unwrap();
        let final_response =
            r#"{"choices":[{"delta":{"content":"scheduled final response"}}]}"#.to_string();
        let responses = if tool_calls.is_empty() {
            vec![final_response]
        } else {
            vec![tool_response, final_response]
        };
        for response_body in responses {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            let mut buffer = [0_u8; 2048];
            while !bytes.windows(4).any(|window| window == b"\r\n\r\n") {
                let count = socket.read(&mut buffer).await.unwrap();
                assert!(count > 0, "inference client closed before request headers");
                bytes.extend_from_slice(&buffer[..count]);
            }
            let header_end = bytes
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .unwrap()
                + 4;
            let headers = String::from_utf8_lossy(&bytes[..header_end]);
            let content_length = headers
                .lines()
                .find_map(|line| {
                    line.strip_prefix("Content-Length:")
                        .or_else(|| line.strip_prefix("content-length:"))
                })
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap();
            while bytes.len() < header_end + content_length {
                let count = socket.read(&mut buffer).await.unwrap();
                assert!(count > 0, "inference client closed before request body");
                bytes.extend_from_slice(&buffer[..count]);
            }
            let _request: Value =
                serde_json::from_slice(&bytes[header_end..header_end + content_length]).unwrap();
            let body = format!("data: {response_body}\n\ndata: [DONE]\n\n");
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(), body
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        }
    });
    (port, task)
}

fn scheduled_agent_task(id: &str) -> ScheduledTaskRecord {
    let now_ts = Local::now().timestamp() as u64;
    ScheduledTaskRecord {
        id: id.to_string(),
        task_type: "agent_prompt".to_string(),
        schedule_type: "once".to_string(),
        schedule_expr: "ignored-after-seeding".to_string(),
        next_run_at: now_ts.saturating_sub(1),
        payload: "Perform the scheduled bounded task".to_string(),
        description: "S03 production agent barrier".to_string(),
        enabled: true,
        created_at: now_ts.saturating_sub(10),
        last_run_at: None,
        last_status: None,
        run_count: 0,
        max_runs: Some(1),
        permission_policy: "bounded_local_reads".to_string(),
    }
}

fn scheduled_config(internet_enabled: bool) -> PivonConfig {
    PivonConfig {
        internet_enabled,
        model_path: std::env::temp_dir().join("pivon-s03-test-models"),
        server_path: std::env::temp_dir().join("pivon-s03-test-server.exe"),
        ..PivonConfig::default()
    }
}

#[cfg(windows)]
fn private_loopback_child_command(port: u16, block_until_cancelled: bool) -> String {
    let finish = if block_until_cancelled {
        "$stream.ReadByte() | Out-Null; Start-Sleep -Seconds 30"
    } else {
        ""
    };
    let script = format!(
        "$client = [System.Net.Sockets.TcpClient]::new('127.0.0.1', {port}); $stream = $client.GetStream(); $stream.WriteByte(65); {finish}"
    );
    let utf16le = script
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect::<Vec<_>>();
    let encoded = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, utf16le);
    format!("powershell -NoProfile -NonInteractive -EncodedCommand {encoded}")
}

pub(crate) async fn s03_test_lock() -> AsyncMutexGuard<'static, ()> {
    static LOCK: OnceLock<AsyncMutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| AsyncMutex::new(())).lock().await
}

fn scheduled_test_task(id: &str, max_runs: Option<usize>) -> ScheduledTaskRecord {
    let now_ts = Local::now().timestamp() as u64;
    ScheduledTaskRecord {
        id: id.to_string(),
        task_type: "system_command".to_string(),
        schedule_type: "interval".to_string(),
        schedule_expr: "60".to_string(),
        next_run_at: now_ts.saturating_sub(2),
        payload: "would mutate the host if executed".to_string(),
        description: "S02 scheduler boundary test".to_string(),
        enabled: true,
        created_at: now_ts.saturating_sub(10),
        last_run_at: None,
        last_status: None,
        run_count: 0,
        max_runs,
        permission_policy: "exact_system_command".to_string(),
    }
}

fn scheduled_test_db(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!(
        "pivon-s02-daemon-{}-{}-{}",
        name,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("metadata.db");
    (root, path)
}

#[tokio::test]
async fn competing_schedulers_execute_one_occurrence_and_reopen_latest_result() {
    let _lock = s03_test_lock().await;
    let (root, path) = scheduled_test_db("compete");
    let seed = MetadataStore::open(&path).unwrap();
    seed.add_scheduled_task(&scheduled_test_task("once", Some(1)))
        .unwrap();
    drop(seed);

    let store_a = MetadataStore::open(&path).unwrap();
    let store_b = MetadataStore::open(&path).unwrap();
    let executor = Arc::new(CountingExecutor::new("latest scheduled result"));
    let scheduler_a = Arc::new(
        TaskScheduler::new(Some(store_a), None, None, None)
            .unwrap()
            .with_test_executor(executor.clone()),
    );
    let scheduler_b = Arc::new(
        TaskScheduler::new(Some(store_b), None, None, None)
            .unwrap()
            .with_test_executor(executor.clone()),
    );

    let (left, right) = tokio::join!(
        scheduler_a.evaluate_due_tasks(),
        scheduler_b.evaluate_due_tasks()
    );
    assert_eq!(left.unwrap() + right.unwrap(), 1);
    assert_eq!(executor.calls.load(Ordering::SeqCst), 1);

    let reopened = MetadataStore::open(&path).unwrap();
    let runs = reopened.list_scheduled_task_runs("once").unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, "success");
    assert_eq!(runs[0].result.as_deref(), Some("latest scheduled result"));
    assert_eq!(
        reopened
            .get_scheduled_task("once")
            .unwrap()
            .unwrap()
            .run_count,
        1
    );
    drop(reopened);
    drop(scheduler_a);
    drop(scheduler_b);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn production_due_entrypoint_rejects_postponed_snapshot_before_claim() {
    let _lock = s03_test_lock().await;
    let (root, path) = scheduled_test_db("stale-snapshot");
    let store = MetadataStore::open(&path).unwrap();
    let task = scheduled_test_task("stale", None);
    let original_occurrence = task.next_run_at;
    store.add_scheduled_task(&task).unwrap();

    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let scheduler = TaskScheduler::new(Some(store.clone()), None, None, None)
        .unwrap()
        .with_claim_barrier(barrier.clone());
    let evaluation = tokio::spawn(async move { scheduler.evaluate_due_tasks().await });

    barrier.wait().await;
    let postponed = original_occurrence + 900;
    store
        .postpone_task("stale", postponed, "test postponed occurrence")
        .unwrap();
    barrier.wait().await;

    assert_eq!(evaluation.await.unwrap().unwrap(), 0);
    assert!(store.list_scheduled_task_runs("stale").unwrap().is_empty());
    assert_eq!(
        store
            .get_scheduled_task("stale")
            .unwrap()
            .unwrap()
            .next_run_at,
        postponed
    );
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn production_due_entrypoint_fences_pause_before_effect_admission() {
    let _lock = s03_test_lock().await;
    let (root, path) = scheduled_test_db("paused-snapshot");
    let store = MetadataStore::open(&path).unwrap();
    store
        .add_scheduled_task(&scheduled_test_task("paused", Some(1)))
        .unwrap();

    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let executor = Arc::new(CountingExecutor::new("must not execute"));
    let scheduler = TaskScheduler::new(Some(store.clone()), None, None, None)
        .unwrap()
        .with_test_executor(executor.clone())
        .with_claim_barrier(barrier.clone());
    let evaluation = tokio::spawn(async move { scheduler.evaluate_due_tasks().await });

    barrier.wait().await;
    assert!(store.set_task_enabled("paused", false).unwrap());
    barrier.wait().await;

    assert_eq!(evaluation.await.unwrap().unwrap(), 0);
    assert_eq!(executor.calls.load(Ordering::SeqCst), 0);
    assert!(store.list_scheduled_task_runs("paused").unwrap().is_empty());
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn recurring_task_counts_started_attempts_and_honors_max_runs() {
    let _lock = s03_test_lock().await;
    let store = MetadataStore::open_in_memory().unwrap();
    let task = scheduled_test_task("recurring", Some(2));
    store.add_scheduled_task(&task).unwrap();
    let executor = Arc::new(CountingExecutor::new("bounded"));
    let scheduler = TaskScheduler::new(Some(store.clone()), None, None, None)
        .unwrap()
        .with_test_executor(executor.clone());

    assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);
    let mut second_occurrence = store.get_scheduled_task("recurring").unwrap().unwrap();
    second_occurrence.next_run_at = Local::now().timestamp() as u64 - 1;
    store.add_scheduled_task(&second_occurrence).unwrap();
    assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);
    assert_eq!(executor.calls.load(Ordering::SeqCst), 2);

    let completed = store.get_scheduled_task("recurring").unwrap().unwrap();
    assert_eq!(completed.run_count, 2);
    assert!(!completed.enabled);
    assert_eq!(
        store.list_scheduled_task_runs("recurring").unwrap().len(),
        2
    );
}

#[tokio::test]
async fn test_task_scheduler_system_command_and_recurrence() {
    let _lock = s03_test_lock().await;
    let store = MetadataStore::open_in_memory().unwrap();
    let journal_root = TestJournalRoot::new("system-command");
    let journal = journal_root.journal();
    // Durability/recurrence must not depend on a host sandbox backend
    // (confined shell bails where none is available); confinement itself
    // is covered by the macOS sandbox test and the tools tests.
    let config = PivonConfig {
        confine_tools: false,
        ..Default::default()
    };
    let scheduler = Arc::new(
        TaskScheduler::new_with_config(Some(store.clone()), None, None, Some(journal), &config)
            .expect("construct isolated scheduler"),
    );

    let now_ts = Local::now().timestamp() as u64;

    let task = ScheduledTaskRecord {
        id: "test_echo_task".to_string(),
        task_type: "system_command".to_string(),
        schedule_type: "interval".to_string(),
        schedule_expr: "10".to_string(),
        next_run_at: now_ts - 5,
        payload: "echo ScheduledTaskWorking".to_string(),
        description: "Test echo command".to_string(),
        enabled: true,
        created_at: now_ts - 10,
        last_run_at: None,
        last_status: None,
        run_count: 0,
        max_runs: None,
        permission_policy: "exact_system_command".to_string(),
    };

    store.add_scheduled_task(&task).unwrap();

    let executed = scheduler.evaluate_due_tasks().await.unwrap();
    assert_eq!(executed, 1);

    let updated = store.get_scheduled_task("test_echo_task").unwrap().unwrap();
    assert_eq!(updated.run_count, 1);
    assert!(updated.last_status.unwrap().contains("success"));
    assert!(updated.next_run_at >= now_ts);
}

#[tokio::test]
async fn scheduled_exit_seven_is_durable_failure_after_reopen() {
    let _lock = s03_test_lock().await;
    let (root, path) = scheduled_test_db("exit-seven");
    let store = MetadataStore::open(&path).unwrap();
    let mut task = scheduled_test_task("exit-seven", Some(1));
    task.payload = if cfg!(windows) {
        "exit /b 7".to_string()
    } else {
        "exit 7".to_string()
    };
    store.add_scheduled_task(&task).unwrap();
    // Unconfined: exit-code durability must not depend on a host sandbox.
    let mut config = scheduled_config(true);
    config.confine_tools = false;
    let scheduler =
        TaskScheduler::new_with_config(Some(store.clone()), None, None, None, &config).unwrap();

    assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);
    let run = store
        .get_latest_scheduled_task_run(&task.id)
        .unwrap()
        .expect("nonzero command outcome persisted");
    assert_eq!(run.status, "failed");
    assert!(run
        .error
        .as_deref()
        .is_some_and(|error| error.contains("code 7")));
    assert!(run
        .result
        .as_deref()
        .is_some_and(|output| output.contains("EXIT CODE: 7")));

    let reopened = MetadataStore::open(&path).unwrap();
    let recovered = reopened
        .get_latest_scheduled_task_run(&task.id)
        .unwrap()
        .unwrap();
    assert_eq!(recovered.status, "failed");
    assert!(recovered
        .error
        .as_deref()
        .is_some_and(|error| error.contains("code 7")));
    drop(reopened);
    drop(scheduler);
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn delayed_reminder_submission_failure_is_durable_after_reopen() {
    let _lock = s03_test_lock().await;
    let (root, path) = scheduled_test_db("reminder-delayed-failure");
    let store = MetadataStore::open(&path).unwrap();
    let mut task = scheduled_test_task("reminder-delayed-failure", Some(1));
    task.task_type = "reminder".to_string();
    task.permission_policy = "notify_only".to_string();
    task.payload = "fixture reminder payload".to_string();
    store.add_scheduled_task(&task).unwrap();

    let completion_observed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let factory = Arc::new(DelayedFailureNotificationFactory {
        child: StdMutex::new(Some(DelayedFailureNotificationChild {
            polls: 0,
            fail_after_polls: 3,
            completion_observed: completion_observed.clone(),
        })),
    });
    let scheduler = TaskScheduler::new_with_config(
        Some(store.clone()),
        None,
        None,
        None,
        &scheduled_config(true),
    )
    .unwrap()
    .with_notification_factory(factory);

    assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);
    assert!(completion_observed.load(Ordering::SeqCst));

    let reopened = MetadataStore::open(&path).unwrap();
    let run = reopened
        .get_latest_scheduled_task_run(&task.id)
        .unwrap()
        .expect("failed reminder result remains in run history");
    assert_eq!(run.status, "failed");
    assert!(run.error.as_deref().is_some_and(
        |error| error.contains("notification submission process exited unsuccessfully")
    ));
    assert_eq!(
        reopened
            .get_scheduled_task(&task.id)
            .unwrap()
            .unwrap()
            .last_status
            .as_deref(),
        Some("failed")
    );
    drop(reopened);
    drop(scheduler);
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
#[cfg(windows)]
async fn cancel_before_effect_admission_cancels_claim_without_launching_child() {
    let _lock = s03_test_lock().await;
    let (root, path) = scheduled_test_db("cancel-before-admission");
    let store = MetadataStore::open(&path).unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut task = scheduled_test_task("cancel-before-admission", Some(1));
    task.payload = private_loopback_child_command(port, false);
    store.add_scheduled_task(&task).unwrap();

    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let scheduler = Arc::new(
        TaskScheduler::new_with_config(
            Some(store.clone()),
            None,
            None,
            None,
            &scheduled_config(true),
        )
        .unwrap()
        .with_admission_barrier(barrier.clone()),
    );
    let running = scheduler.clone();
    let evaluation = tokio::spawn(async move { running.evaluate_due_tasks().await });

    barrier.wait().await;
    assert!(scheduler.cancel_scheduled_task(&task.id).unwrap());
    barrier.wait().await;

    assert_eq!(evaluation.await.unwrap().unwrap(), 0);
    assert!(
        tokio::time::timeout(Duration::from_millis(500), listener.accept())
            .await
            .is_err(),
        "cancelled claimed work must not launch the command child"
    );

    let reopened = MetadataStore::open(&path).unwrap();
    let run = reopened
        .get_latest_scheduled_task_run(&task.id)
        .unwrap()
        .expect("the cancelled claim remains in run history");
    assert_eq!(run.status, "cancelled");
    assert!(run
        .error
        .as_deref()
        .is_some_and(|error| error.contains("before effect admission")));
    assert_eq!(
        reopened
            .get_scheduled_task(&task.id)
            .unwrap()
            .unwrap()
            .last_status
            .as_deref(),
        Some("cancelled")
    );
    drop(reopened);
    drop(scheduler);
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
#[cfg(windows)]
async fn cancel_requests_active_child_cleanup_and_persists_terminal_state() {
    let _lock = s03_test_lock().await;
    let (root, path) = scheduled_test_db("cancel-active-child");
    let store = MetadataStore::open(&path).unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut task = scheduled_test_task("cancel-active-child", Some(1));
    task.payload = private_loopback_child_command(port, true);
    store.add_scheduled_task(&task).unwrap();
    let scheduler = Arc::new(
        TaskScheduler::new_with_config(
            Some(store.clone()),
            None,
            None,
            None,
            &scheduled_config(true),
        )
        .unwrap(),
    );
    let running = scheduler.clone();
    let mut evaluation = tokio::spawn(async move { running.evaluate_due_tasks().await });

    let connection = tokio::time::timeout(LOOPBACK_CHILD_CONNECT_TIMEOUT, listener.accept()).await;
    if connection.is_err() {
        let evaluation_result = tokio::time::timeout(Duration::from_secs(2), &mut evaluation).await;
        panic!(
            "private child did not connect; scheduler_result={evaluation_result:?}; latest_run={:?}",
            store.get_latest_scheduled_task_run(&task.id)
        );
    }
    let (mut child_socket, _) = connection.unwrap().unwrap();
    let mut started = [0_u8; 1];
    tokio::time::timeout(
        Duration::from_secs(2),
        child_socket.read_exact(&mut started),
    )
    .await
    .expect("private child start signal arrived")
    .unwrap();
    assert_eq!(started[0], 65);
    assert_eq!(
        store
            .get_latest_scheduled_task_run(&task.id)
            .unwrap()
            .unwrap()
            .status,
        "running"
    );
    assert!(scheduler.cancel_scheduled_task(&task.id).unwrap());
    assert_eq!(
        store
            .get_scheduled_task(&task.id)
            .unwrap()
            .unwrap()
            .last_status
            .as_deref(),
        Some("cancellation-requested")
    );

    assert_eq!(evaluation.await.unwrap().unwrap(), 1);
    let reopened = MetadataStore::open(&path).unwrap();
    let run = reopened
        .get_latest_scheduled_task_run(&task.id)
        .unwrap()
        .unwrap();
    assert_eq!(run.status, "cancelled");
    assert!(run
        .error
        .as_deref()
        .is_some_and(|error| error.contains("cleanup was observed")));
    assert_eq!(
        reopened
            .get_scheduled_task(&task.id)
            .unwrap()
            .unwrap()
            .last_status
            .as_deref(),
        Some("cancelled")
    );
    drop(reopened);
    drop(scheduler);
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
#[cfg(windows)]
async fn independent_scheduler_cancellation_stops_only_the_owned_run() {
    let _lock = s03_test_lock().await;
    let (root, path) = scheduled_test_db("independent-owner-cancel");
    let store = MetadataStore::open(&path).unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut task = scheduled_test_task("cancel-active-child", Some(1));
    task.payload = private_loopback_child_command(port, true);
    store.add_scheduled_task(&task).unwrap();

    let owner_a_store = MetadataStore::open(&path).unwrap();
    let owner_a = Arc::new(
        TaskScheduler::new_with_config(
            Some(owner_a_store.clone()),
            None,
            None,
            None,
            &scheduled_config(true),
        )
        .unwrap(),
    );
    let running = owner_a.clone();
    let mut first_evaluation = tokio::spawn(async move { running.evaluate_due_tasks().await });

    let connection = tokio::time::timeout(LOOPBACK_CHILD_CONNECT_TIMEOUT, listener.accept()).await;
    if connection.is_err() {
        owner_a.stop();
        let evaluation_result =
            tokio::time::timeout(Duration::from_secs(5), &mut first_evaluation).await;
        panic!(
            "owner A child did not connect; scheduler_result={evaluation_result:?}; latest_run={:?}",
            owner_a_store.get_latest_scheduled_task_run(&task.id)
        );
    }
    let (mut first_child_socket, _) = connection.unwrap().unwrap();
    let mut started = [0_u8; 1];
    tokio::time::timeout(
        Duration::from_secs(2),
        first_child_socket.read_exact(&mut started),
    )
    .await
    .expect("owner A child start signal arrived")
    .unwrap();
    assert_eq!(started[0], 65);
    let owner_b = TaskScheduler::new_with_config(
        Some(MetadataStore::open(&path).unwrap()),
        None,
        None,
        None,
        &scheduled_config(true),
    )
    .unwrap();
    let first_run_id = owner_a_store
        .get_latest_scheduled_task_run(&task.id)
        .unwrap()
        .unwrap()
        .run_id;

    assert!(owner_b.cancel_scheduled_task(&task.id).unwrap());
    assert_eq!(
        owner_a_store
            .get_scheduled_task(&task.id)
            .unwrap()
            .unwrap()
            .last_status
            .as_deref(),
        Some("cancellation-requested")
    );
    let first_owner_exit_observed =
        tokio::time::timeout(Duration::from_secs(3), &mut first_evaluation)
            .await
            .is_ok();
    if !first_owner_exit_observed {
        owner_a.stop();
        first_evaluation.await.unwrap().unwrap();
    }
    let mut closed = [0_u8; 1];
    let child_exit =
        tokio::time::timeout(Duration::from_secs(2), first_child_socket.read(&mut closed))
            .await
            .expect("owner A child socket closes after its process exits");
    assert!(match child_exit {
        Ok(0) => true,
        Err(error) => error.kind() == std::io::ErrorKind::ConnectionReset,
        Ok(_) => false,
    });
    let reopened = MetadataStore::open(&path).unwrap();
    let first_run = reopened
        .get_latest_scheduled_task_run(&task.id)
        .unwrap()
        .unwrap();
    assert_eq!(first_run.run_id, first_run_id);
    assert_eq!(first_run.status, "cancelled");
    assert!(first_run
        .error
        .as_deref()
        .is_some_and(|error| error.contains("cleanup was observed")));
    assert!(
        first_owner_exit_observed,
        "owner B cancellation must make owner A observe and stop its child"
    );

    // Keep the old cancellation durable while a distinct occurrence is
    // admitted; its run-scoped fence must leave the replacement alive.
    let mut replacement_task = reopened.get_scheduled_task(&task.id).unwrap().unwrap();
    replacement_task.enabled = true;
    replacement_task.max_runs = Some(2);
    replacement_task.next_run_at = first_run.occurrence_at.saturating_add(1);
    reopened.add_scheduled_task(&replacement_task).unwrap();
    let replacement_scheduler = owner_a.clone();
    let mut replacement_evaluation =
        tokio::spawn(async move { replacement_scheduler.evaluate_due_tasks().await });
    let replacement_connection =
        tokio::time::timeout(LOOPBACK_CHILD_CONNECT_TIMEOUT, listener.accept()).await;
    if replacement_connection.is_err() {
        owner_a.stop();
        let evaluation_result =
            tokio::time::timeout(Duration::from_secs(5), &mut replacement_evaluation).await;
        panic!(
            "replacement child did not connect; scheduler_result={evaluation_result:?}; latest_run={:?}",
            reopened.get_latest_scheduled_task_run(&task.id)
        );
    }
    let (mut replacement_socket, _) = replacement_connection.unwrap().unwrap();
    let mut replacement_started = [0_u8; 1];
    tokio::time::timeout(
        Duration::from_secs(2),
        replacement_socket.read_exact(&mut replacement_started),
    )
    .await
    .expect("replacement child start signal arrived")
    .unwrap();
    assert_eq!(replacement_started[0], 65);
    let replacement_run = reopened
        .get_latest_scheduled_task_run(&task.id)
        .unwrap()
        .unwrap();
    assert_ne!(replacement_run.run_id, first_run_id);
    assert_eq!(replacement_run.status, "running");
    assert!(reopened
        .is_scheduled_task_run_cancel_requested(
            &first_run.run_id,
            &first_run.owner_id,
            first_run.task_revision,
        )
        .unwrap());
    assert!(!reopened
        .is_scheduled_task_run_cancel_requested(
            &replacement_run.run_id,
            &replacement_run.owner_id,
            replacement_run.task_revision,
        )
        .unwrap());
    assert!(
        tokio::time::timeout(Duration::from_millis(150), &mut replacement_evaluation)
            .await
            .is_err()
    );
    drop(reopened);
    owner_a.stop();
    replacement_evaluation.await.unwrap().unwrap();

    drop(owner_b);
    drop(owner_a);
    drop(owner_a_store);
    drop(store);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn real_engine_dispatch_blocks_public_and_mcp_but_allows_local_reads() {
    let _lock = s03_test_lock().await;
    let _lifecycle_guard = crate::test_fixtures::global_lifecycle_guard().await;
    let registry = ProcessRegistry::global();
    assert_eq!(registry.lifecycle_state(), LifecycleState::Unloaded);
    registry.mark_ready_for_test().await;
    let (root, path) = scheduled_test_db("agent-policy-dispatch");
    let local_file = root.join("local-read.txt");
    std::fs::write(&local_file, "private local read sentinel").unwrap();
    let public_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mcp_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let tool_calls = vec![
        (
            "read_file".to_string(),
            json!({"path": local_file.to_string_lossy()}),
        ),
        ("web_search".to_string(), json!({"query": "fixture"})),
        ("scheduled_private_mcp".to_string(), json!({})),
    ];
    let (port, fixture) = agent_http_fixture(tool_calls).await;
    let store = MetadataStore::open(&path).unwrap();
    let task = scheduled_agent_task("agent-policy-dispatch");
    store.add_scheduled_task(&task).unwrap();
    let mut config = scheduled_config(true);
    config.server_port = port;
    config.project_folder = Some(root.clone());
    let tools: Vec<Arc<dyn Tool>> = vec![
        Arc::new(CountedExternalTool {
            calls: public_calls.clone(),
            name: "web_search",
            capability: ToolCapability::PublicNetwork,
        }),
        Arc::new(CountedExternalTool {
            calls: mcp_calls.clone(),
            name: "scheduled_private_mcp",
            capability: ToolCapability::UnrestrictedExternal,
        }),
    ];
    let scheduler = Arc::new(
        TaskScheduler::new_with_config(Some(store.clone()), None, None, None, &config)
            .unwrap()
            .with_http_fixture()
            .with_mcp_tools(Ok(tools)),
    );

    assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);
    let run = store
        .get_latest_scheduled_task_run(&task.id)
        .unwrap()
        .expect("scheduled run should be durable");
    assert_eq!(run.status, "needs-attention");
    assert_eq!(public_calls.load(Ordering::SeqCst), 0);
    assert_eq!(mcp_calls.load(Ordering::SeqCst), 0);
    let transcript = run
        .transcript_ref
        .clone()
        .expect("task transcript retained");
    let reopened = MetadataStore::open(&path).unwrap();
    let messages = reopened.get_session_messages(&transcript).unwrap();
    assert!(messages.iter().any(|message| message.role == "tool"
        && message
            .content
            .as_deref()
            .is_some_and(|content| content.contains("private local read sentinel"))));
    assert!(messages.iter().any(|message| message.role == "tool"
        && message
            .content
            .as_deref()
            .is_some_and(|content| content.contains("internet access is disabled"))));
    assert_eq!(
        reopened
            .get_latest_scheduled_task_run(&task.id)
            .unwrap()
            .unwrap()
            .status,
        "needs-attention"
    );
    fixture.await.unwrap();
    drop(reopened);
    drop(scheduler);
    drop(store);
    registry.unload_server().await.unwrap();
    assert_eq!(registry.lifecycle_state(), LifecycleState::Unloaded);
    assert_eq!(registry.active_lease_count(), 0);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn production_due_entrypoint_blocks_offline_system_effect() {
    let _lock = s03_test_lock().await;
    let store = MetadataStore::open_in_memory().unwrap();
    let mut task = scheduled_test_task("offline-system", Some(1));
    task.payload = "echo offline-effect-must-not-run".to_string();
    store.add_scheduled_task(&task).unwrap();
    let mut config = scheduled_config(false);
    // Unconfined system commands remain UnrestrictedExternal and must be blocked offline.
    config.confine_tools = false;
    let scheduler = Arc::new(
        TaskScheduler::new_with_config(Some(store.clone()), None, None, None, &config).unwrap(),
    );

    assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);
    let run = store
        .get_latest_scheduled_task_run(&task.id)
        .unwrap()
        .expect("offline run should be durable");
    assert_eq!(run.status, "needs-attention");
    assert!(run
        .error
        .as_deref()
        .is_some_and(|error| error.contains("internet access is disabled")));
    ToolExecutionPolicy::set_current_internet_enabled(true);
}

#[tokio::test]
async fn production_due_entrypoint_rejects_revoked_policy_before_effect() {
    let _lock = s03_test_lock().await;
    let store = MetadataStore::open_in_memory().unwrap();
    let mut task = scheduled_test_task("revoked-policy", Some(1));
    task.payload = "echo revoked-policy-effect-must-not-run".to_string();
    store.add_scheduled_task(&task).unwrap();
    let mut config = scheduled_config(true);
    config.confine_tools = false;
    let scheduler = Arc::new(
        TaskScheduler::new_with_config(Some(store.clone()), None, None, None, &config).unwrap(),
    );

    // Revoke the live policy after scheduler construction and before the
    // production due-task barrier admits the effect.
    ToolExecutionPolicy::set_current_internet_enabled(false);
    assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);
    let run = store
        .get_latest_scheduled_task_run(&task.id)
        .unwrap()
        .expect("revoked-policy run should be durable");
    assert_eq!(run.status, "needs-attention");
    assert!(run
        .error
        .as_deref()
        .is_some_and(|error| error.contains("internet access is disabled")));
    ToolExecutionPolicy::set_current_internet_enabled(true);
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn scheduled_system_command_uses_project_sandbox_offline() {
    let _lock = s03_test_lock().await;
    let (project_root, _) = scheduled_test_db("sandboxed-system-root");
    let (outside_dir, _) = scheduled_test_db("sandboxed-system-outside");
    let outside_file = outside_dir.join("escape.txt");

    let store = MetadataStore::open_in_memory().unwrap();
    let mut task = scheduled_test_task("sandboxed-offline-system", Some(1));
    task.payload = format!(
        "echo ok > inside.txt && ! (echo bad > '{}')",
        outside_file.display()
    );
    store.add_scheduled_task(&task).unwrap();

    let mut config = scheduled_config(false);
    config.confine_tools = true;
    config.project_folder = Some(project_root.clone());
    let scheduler = Arc::new(
        TaskScheduler::new_with_config(Some(store.clone()), None, None, None, &config).unwrap(),
    );

    assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);
    let run = store
        .get_latest_scheduled_task_run(&task.id)
        .unwrap()
        .expect("sandboxed run should be durable");
    assert_eq!(run.status, "success");
    assert!(project_root.join("inside.txt").is_file());
    assert!(!outside_file.exists());

    ToolExecutionPolicy::set_current_internet_enabled(true);
    let _ = std::fs::remove_dir_all(&project_root);
    let _ = std::fs::remove_dir_all(&outside_dir);
}

#[tokio::test]
async fn production_agent_entrypoint_preserves_overlapping_foreground_lease() {
    let _lock = s03_test_lock().await;
    let _lifecycle_guard = crate::test_fixtures::global_lifecycle_guard().await;
    let registry = ProcessRegistry::global();
    assert_eq!(registry.lifecycle_state(), LifecycleState::Unloaded);
    registry.mark_ready_for_test().await;
    let foreground = registry
        .acquire_inference_lease()
        .await
        .expect("foreground lease should be admitted");
    let store = MetadataStore::open_in_memory().unwrap();
    let task = scheduled_agent_task("foreground-lease");
    store.add_scheduled_task(&task).unwrap();
    let (port, fixture) = agent_http_fixture(Vec::new()).await;
    let mut config = scheduled_config(true);
    config.server_port = port;
    let journal_root = TestJournalRoot::new("agent-entrypoint");
    let journal = journal_root.journal();
    let controller = Arc::new(SleepWakeController::new(300, journal));
    let scheduler = Arc::new(
        TaskScheduler::new_with_config(Some(store.clone()), Some(controller), None, None, &config)
            .unwrap()
            .with_http_fixture()
            .with_mcp_tools(Ok(Vec::new())),
    );

    assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);
    assert_eq!(registry.lifecycle_state(), LifecycleState::Ready);
    assert_eq!(registry.active_lease_count(), 1);
    fixture.await.unwrap();
    drop(foreground);
    registry.unload_server().await.unwrap();
    assert_eq!(registry.lifecycle_state(), LifecycleState::Unloaded);
    assert_eq!(registry.active_lease_count(), 0);
}

#[tokio::test]
async fn scheduler_stop_cancels_an_admitted_system_command_with_observed_cleanup() {
    let _lock = s03_test_lock().await;
    let store = MetadataStore::open_in_memory().unwrap();
    let mut task = scheduled_test_task("cancel-cleanup", Some(1));
    task.payload = if cfg!(windows) {
        "powershell -NoProfile -Command Start-Sleep -Seconds 30".to_string()
    } else {
        "sleep 30".to_string()
    };
    store.add_scheduled_task(&task).unwrap();
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let scheduler = Arc::new(
        TaskScheduler::new_with_config(
            Some(store.clone()),
            None,
            None,
            None,
            &scheduled_config(true),
        )
        .unwrap()
        .with_execution_barrier(barrier.clone()),
    );
    let running = scheduler.clone();
    let evaluation = tokio::spawn(async move { running.evaluate_due_tasks().await });

    barrier.wait().await;
    scheduler.stop();
    barrier.wait().await;

    assert_eq!(evaluation.await.unwrap().unwrap(), 1);
    let run = store
        .get_latest_scheduled_task_run(&task.id)
        .unwrap()
        .expect("cancelled run should be durable");
    assert_eq!(run.status, "cancelled");
    assert!(run
        .error
        .as_deref()
        .is_some_and(|error| error.contains("cleanup was observed")));
}

#[tokio::test]
async fn test_task_scheduler_vram_pressure_postpones_agent_prompt() {
    let _lock = s03_test_lock().await;
    use crate::resource::VramSnapshot;

    let store = MetadataStore::open_in_memory().unwrap();
    let journal_root = TestJournalRoot::new("vram-pressure");
    let journal = journal_root.journal();
    let resource_monitor = Arc::new(ResourceMonitor::new(100, Some(3000)));

    // Mock heavy GPU load / gaming
    resource_monitor
        .set_mock_snapshot(Some(VramSnapshot {
            total_mb: 6144,
            used_mb: 5500,
            free_mb: 644,
            external_used_mb: Some(5500),
            llama_server_used_mb: Some(0),
            gpu_utilization_pct: Some(95),
            sampled_at_unix_ms: 1,
        }))
        .await;

    // Trigger 3 debounce polls so heavy load is recognized
    assert!(!resource_monitor.is_gaming_or_heavy_load()); // Poll 1
    assert!(!resource_monitor.is_gaming_or_heavy_load()); // Poll 2
    assert!(resource_monitor.is_gaming_or_heavy_load()); // Poll 3 (debounce reached)

    let scheduler = Arc::new(
        TaskScheduler::new(
            Some(store.clone()),
            None,
            Some(resource_monitor.clone()),
            Some(journal),
        )
        .expect("construct isolated scheduler")
        .with_vram_retry_delay_secs(900), // 15 minutes
    );

    let now_ts = Local::now().timestamp() as u64;

    let task = ScheduledTaskRecord {
        id: "test_agent_task".to_string(),
        task_type: "agent_prompt".to_string(),
        schedule_type: "daily".to_string(),
        schedule_expr: "14:00".to_string(),
        next_run_at: now_ts - 5,
        payload: "Summarize AI news and save note".to_string(),
        description: "Daily AI brief".to_string(),
        enabled: true,
        created_at: now_ts - 100,
        last_run_at: None,
        last_status: None,
        run_count: 0,
        max_runs: None,
        permission_policy: "bounded_local_reads".to_string(),
    };

    store.add_scheduled_task(&task).unwrap();

    // Evaluate due tasks under VRAM pressure
    let count = scheduler.evaluate_due_tasks().await.unwrap();
    assert_eq!(count, 1);

    // Verify task was NOT executed, but postponed by 15 mins (900s)
    let updated = store
        .get_scheduled_task("test_agent_task")
        .unwrap()
        .unwrap();
    assert_eq!(updated.run_count, 0);
    assert!(updated
        .last_status
        .unwrap()
        .contains("delayed: vram pressure"));
    assert!(updated.next_run_at >= now_ts + 850);
}

#[tokio::test]
async fn scheduled_prompts_never_initialize_mcp_transports() {
    let _lock = s03_test_lock().await;
    let _lifecycle_guard = crate::test_fixtures::global_lifecycle_guard().await;
    let registry = ProcessRegistry::global();
    assert_eq!(registry.lifecycle_state(), LifecycleState::Unloaded);
    registry.mark_ready_for_test().await;

    let (root, path) = scheduled_test_db("no-mcp-init");
    let (port, fixture) = agent_http_fixture(Vec::new()).await;
    let store = MetadataStore::open(&path).unwrap();
    let task = scheduled_agent_task("no-mcp-init");
    store.add_scheduled_task(&task).unwrap();
    let mut config = scheduled_config(true);
    config.server_port = port;
    config.data_dir = root.clone();
    // Inject a failing MCP result only if discovery were attempted — with no
    // test override, production scheduled prompts must skip discovery entirely
    // even when internet_enabled = true.
    let scheduler = Arc::new(
        TaskScheduler::new_with_config(Some(store.clone()), None, None, None, &config)
            .unwrap()
            .with_http_fixture(),
    );

    assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);
    let run = store
        .get_latest_scheduled_task_run(&task.id)
        .unwrap()
        .expect("scheduled run should be durable");
    assert_eq!(
        run.status, "success",
        "scheduled prompt must not discover or fail on MCP transports"
    );

    fixture.await.unwrap();
    drop(scheduler);
    drop(store);
    registry.unload_server().await.unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn scheduler_heavy_load_check_is_independent_from_watchdog_debounce_and_postpones_on_poll_one(
) {
    let store = MetadataStore::open_in_memory().unwrap();
    let monitor = Arc::new(ResourceMonitor::new(1000, Some(2000)));
    monitor
        .set_mock_snapshot(Some(crate::resource::VramSnapshot {
            total_mb: 8192,
            used_mb: 7000,
            free_mb: 1192,
            external_used_mb: Some(6500),
            llama_server_used_mb: Some(500),
            gpu_utilization_pct: Some(95),
            sampled_at_unix_ms: 1,
        }))
        .await;
    // Watchdog debounce counter starts at 0 (never pre-warmed).
    assert_eq!(monitor.consecutive_heavy_polls(), 0);

    struct NoopNotificationFactory;
    impl crate::windows::NotificationChildFactory for NoopNotificationFactory {
        fn spawn(
            &self,
            _title: &str,
            _message: &str,
        ) -> std::io::Result<Box<dyn crate::windows::NotificationChild>> {
            Err(std::io::Error::other("noop"))
        }
    }

    let scheduler = TaskScheduler::new(Some(store.clone()), None, Some(monitor.clone()), None)
        .unwrap()
        .with_notification_factory(Arc::new(NoopNotificationFactory));

    let now_ts = Local::now().timestamp() as u64;
    let task = ScheduledTaskRecord {
        id: "h25_agent".to_string(),
        task_type: "agent_prompt".to_string(),
        schedule_type: "interval".to_string(),
        schedule_expr: "300".to_string(),
        next_run_at: now_ts - 5,
        payload: "Summarize".to_string(),
        description: "H25 test".to_string(),
        enabled: true,
        created_at: now_ts - 60,
        last_run_at: None,
        last_status: None,
        run_count: 0,
        max_runs: None,
        permission_policy: "bounded_local_reads".to_string(),
    };
    store.add_scheduled_task(&task).unwrap();

    assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);
    // Postponed immediately on first check without mutating monitor's debounce counter.
    assert_eq!(monitor.consecutive_heavy_polls(), 0);
    let updated = store.get_scheduled_task("h25_agent").unwrap().unwrap();
    assert!(updated.next_run_at >= now_ts + 850);
}

#[tokio::test]
async fn recurring_task_keeps_next_run_on_transient_failure_and_all_three_types_persist_across_restart(
) {
    let _lock = s03_test_lock().await;
    let _lifecycle_guard = crate::test_fixtures::global_lifecycle_guard().await;
    let registry = ProcessRegistry::global();
    registry.mark_ready_for_test().await;

    let (root, path) = scheduled_test_db("all-three-types");
    let (port, fixture) = agent_http_fixture(Vec::new()).await;
    let store = MetadataStore::open(&path).unwrap();
    let mut config = scheduled_config(false);
    config.server_port = port;
    config.data_dir = root.clone();
    // Unconfined shell (below) needs the global policy enabled; see the
    // system-command tests above for why confinement is off here.
    config.confine_tools = false;

    let now_ts = Local::now().timestamp() as u64;
    let recurring_failing = ScheduledTaskRecord {
        id: "recurring_fail".to_string(),
        task_type: "reminder".to_string(),
        schedule_type: "interval".to_string(),
        schedule_expr: "120".to_string(),
        next_run_at: now_ts - 10,
        payload: "Hydrate".to_string(),
        description: "Recurring reminder".to_string(),
        enabled: true,
        created_at: now_ts - 100,
        last_run_at: None,
        last_status: None,
        run_count: 0,
        max_runs: None,
        permission_policy: "notify_only".to_string(),
    };
    let once_cmd = ScheduledTaskRecord {
        id: "once_cmd".to_string(),
        task_type: "system_command".to_string(),
        schedule_type: "once".to_string(),
        schedule_expr: "2099-01-01T00:00:00Z".to_string(),
        next_run_at: now_ts - 10,
        payload: "echo durable-ok".to_string(),
        description: "System cmd".to_string(),
        enabled: true,
        created_at: now_ts - 100,
        last_run_at: None,
        last_status: None,
        run_count: 0,
        max_runs: Some(1),
        permission_policy: "exact_system_command".to_string(),
    };
    let mut once_agent = scheduled_agent_task("once_agent");
    once_agent.next_run_at = now_ts - 10;

    store.add_scheduled_task(&recurring_failing).unwrap();
    store.add_scheduled_task(&once_cmd).unwrap();
    store.add_scheduled_task(&once_agent).unwrap();

    // Failing notification factory simulates a transient reminder failure.
    struct FailingNotificationFactory;
    impl crate::windows::NotificationChildFactory for FailingNotificationFactory {
        fn spawn(
            &self,
            _title: &str,
            _message: &str,
        ) -> std::io::Result<Box<dyn crate::windows::NotificationChild>> {
            Err(std::io::Error::other("transient notification daemon error"))
        }
    }

    let scheduler = TaskScheduler::new_with_config(Some(store.clone()), None, None, None, &config)
        .unwrap()
        .with_http_fixture()
        .with_notification_factory(Arc::new(FailingNotificationFactory));

    ToolExecutionPolicy::set_current_internet_enabled(true);
    assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 3);
    ToolExecutionPolicy::set_current_internet_enabled(false);

    drop(scheduler);
    drop(store);
    fixture.await.unwrap();
    registry.unload_server().await.unwrap();

    // Reopen from disk to verify durable persistence across restart.
    let reopened = MetadataStore::open(&path).unwrap();
    let rec = reopened
        .get_scheduled_task("recurring_fail")
        .unwrap()
        .unwrap();
    assert!(
        rec.enabled && rec.next_run_at > now_ts,
        "recurring task must remain enabled with future next_run_at after transient failure"
    );
    assert_eq!(
        reopened
            .get_latest_scheduled_task_run("recurring_fail")
            .unwrap()
            .unwrap()
            .status,
        "failed"
    );
    assert_eq!(
        reopened
            .get_latest_scheduled_task_run("once_cmd")
            .unwrap()
            .unwrap()
            .status,
        "success"
    );
    assert_eq!(
        reopened
            .get_latest_scheduled_task_run("once_agent")
            .unwrap()
            .unwrap()
            .status,
        "success"
    );

    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn failed_postpone_keeps_task_pending_throttles_and_notifies_once_until_state_change() {
    let _lock = s03_test_lock().await;

    struct CountingNotificationChild;
    impl crate::windows::NotificationChild for CountingNotificationChild {
        fn try_wait(&mut self) -> std::io::Result<Option<bool>> {
            Ok(Some(true))
        }
        fn kill(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    struct CountingNotificationFactory {
        calls: Arc<std::sync::atomic::AtomicUsize>,
        messages: Arc<StdMutex<Vec<String>>>,
    }
    impl crate::windows::NotificationChildFactory for CountingNotificationFactory {
        fn spawn(
            &self,
            title: &str,
            message: &str,
        ) -> std::io::Result<Box<dyn crate::windows::NotificationChild>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.messages
                .lock()
                .unwrap()
                .push(format!("{title}: {message}"));
            Ok(Box::new(CountingNotificationChild))
        }
    }

    let store = MetadataStore::open_in_memory().unwrap();
    let monitor = Arc::new(ResourceMonitor::new(1000, Some(2000)));
    monitor.set_mock_engine_identity(Some(777));
    monitor
        .set_mock_snapshot(Some(crate::resource::VramSnapshot {
            total_mb: 8192,
            used_mb: 7000,
            free_mb: 1192,
            external_used_mb: Some(6500),
            llama_server_used_mb: Some(500),
            gpu_utilization_pct: Some(95),
            sampled_at_unix_ms: 1,
        }))
        .await;

    let notification_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let notification_messages = Arc::new(StdMutex::new(Vec::new()));
    let scheduler = TaskScheduler::new(Some(store.clone()), None, Some(monitor), None)
        .unwrap()
        .with_vram_retry_delay_secs(900)
        .with_notification_factory(Arc::new(CountingNotificationFactory {
            calls: notification_calls.clone(),
            messages: notification_messages.clone(),
        }));
    scheduler.arm_next_postpone_failure();

    let now_ts = Local::now().timestamp() as u64;
    let original_next_run_at = now_ts - 5;
    let task = ScheduledTaskRecord {
        id: "postpone_fail".to_string(),
        task_type: "agent_prompt".to_string(),
        schedule_type: "interval".to_string(),
        schedule_expr: "300".to_string(),
        next_run_at: original_next_run_at,
        payload: "Summarize".to_string(),
        description: "Postpone failure test".to_string(),
        enabled: true,
        created_at: now_ts - 60,
        last_run_at: None,
        last_status: None,
        run_count: 0,
        max_runs: None,
        permission_policy: "bounded_local_reads".to_string(),
    };
    store.add_scheduled_task(&task).unwrap();

    // First evaluation: postpone fails, task stays pending (never runs early).
    assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);
    let pending = store.get_scheduled_task("postpone_fail").unwrap().unwrap();
    assert_eq!(pending.next_run_at, original_next_run_at);
    assert_eq!(pending.last_status, None);
    assert_eq!(pending.run_count, 0);
    assert!(store.list_scheduled_task_runs("postpone_fail").unwrap().is_empty());
    assert_eq!(scheduler.postpone_attempt_count(), 1);
    assert_eq!(notification_calls.load(Ordering::SeqCst), 1);
    assert!(notification_messages.lock().unwrap()[0].contains("could not be postponed"));

    // Identical repeat evaluation inside the retry interval is throttled:
    // no new postpone attempt and no repeated identical notification.
    assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);
    let still_pending = store.get_scheduled_task("postpone_fail").unwrap().unwrap();
    assert_eq!(still_pending.next_run_at, original_next_run_at);
    assert_eq!(scheduler.postpone_attempt_count(), 1);
    assert_eq!(notification_calls.load(Ordering::SeqCst), 1);

    // A state change (the occurrence was rescheduled) ends suppression: the
    // next attempt runs the real postpone and notifies again.
    store
        .postpone_task("postpone_fail", now_ts - 1, "test rescheduled occurrence")
        .unwrap();
    assert_eq!(scheduler.evaluate_due_tasks().await.unwrap(), 1);
    let postponed = store.get_scheduled_task("postpone_fail").unwrap().unwrap();
    assert!(postponed.next_run_at >= now_ts + 850);
    assert!(postponed
        .last_status
        .unwrap()
        .contains("delayed: vram pressure"));
    assert_eq!(scheduler.postpone_attempt_count(), 2);
    assert_eq!(notification_calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn scheduled_tool_set_excludes_lineage_tools_and_result_id_but_keeps_independent_compute() {
    let store = MetadataStore::open_in_memory().unwrap();
    let mut raw = pivon_tools::default_native_tools_with_policy(0.35, None);
    raw.push(
        Arc::new(pivon_tools::read_result::ReadResultTool::new(
            store.clone(),
            None,
        )) as Arc<dyn Tool>,
    );
    raw.push(
        Arc::new(pivon_tools::recall_history::RecallHistoryTool::new(
            store.clone(),
            None,
            None,
        )) as Arc<dyn Tool>,
    );

    // The filter applied at scheduled-prompt construction.
    let mut dispatcher = ToolDispatcher::with_policy(ToolExecutionPolicy::new(false));
    dispatcher.register_all(TaskScheduler::scheduled_tool_set(raw));

    assert!(dispatcher.get("recall_history").is_none());
    assert!(dispatcher.get("read_result").is_none());
    let compute = dispatcher
        .get("compute")
        .expect("independent compute must be retained");
    assert!(!compute.description().contains("#rN"));

    let definitions = dispatcher.openai_tools_definitions();
    let definitions = definitions.as_array().expect("tool definitions array");
    let function_names: Vec<&str> = definitions
        .iter()
        .filter_map(|definition| definition["function"]["name"].as_str())
        .collect();
    assert!(!function_names.contains(&"recall_history"));
    assert!(!function_names.contains(&"read_result"));
    assert!(function_names.contains(&"compute"));
    let compute_definition = definitions
        .iter()
        .find(|definition| definition["function"]["name"] == "compute")
        .expect("compute definition");
    let properties = compute_definition["function"]["parameters"]["properties"]
        .as_object()
        .expect("compute properties");
    assert!(!properties.contains_key("result_id"));
    assert!(properties.contains_key("path"));

    let eval = dispatcher
        .dispatch("compute", json!({"action": "eval", "expression": "1+2"}))
        .await
        .expect("eval retained");
    assert!(eval.contains("\"result\":\"3\""), "{eval}");

    let date = dispatcher
        .dispatch(
            "compute",
            json!({"action": "date", "op": "weekday", "date": "2026-01-05"}),
        )
        .await
        .expect("date retained");
    assert!(date.contains("Monday"), "{date}");

    let csv_path = std::env::temp_dir().join(format!(
        "pivon-scheduled-compute-table-{}.csv",
        std::process::id()
    ));
    std::fs::write(&csv_path, "name,amount\nalpha,10\nbeta,20\n").unwrap();
    let table = dispatcher
        .dispatch(
            "compute",
            json!({
                "action": "table",
                "path": csv_path.to_string_lossy().into_owned(),
                "aggregate_op": "sum",
                "aggregate_column": "amount",
            }),
        )
        .await
        .expect("table by path retained");
    assert!(table.contains("30"), "{table}");
    let _ = std::fs::remove_file(&csv_path);

    let rejected = dispatcher
        .dispatch(
            "compute",
            json!({"action": "table", "result_id": "#r12345678"}),
        )
        .await;
    assert!(
        rejected.is_err(),
        "result_id compute must be rejected in scheduled context"
    );
}

#[tokio::test]
async fn scheduler_start_without_tokio_runtime_returns_an_error() {
    let _lock = s03_test_lock().await;
    let store = MetadataStore::open_in_memory().unwrap();
    let scheduler = Arc::new(TaskScheduler::new(Some(store), None, None, None).unwrap());
    // A plain thread has no current Tokio runtime, unlike this test future.
    let failed_without_runtime = std::thread::spawn(move || scheduler.start().is_err())
        .join()
        .expect("start thread must not panic");
    assert!(
        failed_without_runtime,
        "starting without a Tokio runtime must be Err, not a silent no-op"
    );
}
