use super::*;
use crate::{RuntimePolicy, RuntimeServices};
use std::io::{BufRead, BufReader, Write};
use std::process::Command;
use std::sync::OnceLock;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{oneshot, Mutex as AsyncMutex};

static INFERENCE_TEST_LOCK: OnceLock<AsyncMutex<()>> = OnceLock::new();

fn message(role: &str, content: &str) -> MessageRecord {
    MessageRecord {
        id: format!("{role}-1"),
        session_id: "s1".to_string(),
        parent_message_id: None,
        role: role.to_string(),
        content: Some(content.to_string()),
        name: None,
        tool_call_id: None,
        tool_calls_json: None,
        sources_json: None,
        token_count: 8,
        created_at: 1,
    }
}

async fn response_server(
    content: &str,
    wait_for_release: bool,
) -> (
    u16,
    oneshot::Receiver<()>,
    Option<oneshot::Sender<()>>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (accepted_tx, accepted_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    let body = serde_json::json!({
        "choices": [{"message": {"content": content}}]
    })
    .to_string();
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = vec![0; 4096];
        let _ = socket.read(&mut request).await;
        let _ = accepted_tx.send(());
        if wait_for_release {
            let _ = release_rx.await;
        }
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(), body
        );
        let _ = socket.write_all(response.as_bytes()).await;
    });
    (
        port,
        accepted_rx,
        wait_for_release.then_some(release_tx),
        task,
    )
}

async fn body_wait_response_server(
    content: &str,
) -> (
    u16,
    oneshot::Receiver<()>,
    oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (accepted_tx, accepted_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    let body = serde_json::json!({
        "choices": [{"message": {"content": content}}]
    })
    .to_string();
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = vec![0; 4096];
        let _ = socket.read(&mut request).await;
        let _ = accepted_tx.send(());
        let headers = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = socket.write_all(headers.as_bytes()).await;
        let _ = release_rx.await;
        let _ = socket.write_all(body.as_bytes()).await;
    });
    (port, accepted_rx, release_tx, task)
}

async fn redirect_response_server() -> (u16, oneshot::Receiver<()>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (accepted_tx, accepted_rx) = oneshot::channel();
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = vec![0; 4096];
        let _ = socket.read(&mut request).await;
        let _ = accepted_tx.send(());
        let response = "HTTP/1.1 302 Found\r\nLocation: http://public.invalid/v1/chat/completions\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let _ = socket.write_all(response.as_bytes()).await;
    });
    (port, accepted_rx, task)
}

fn runtime_for_summary(
    mut config: crate::config::PiertanovaConfig,
    store: &MetadataStore,
) -> Arc<RuntimeCoordinator> {
    config.data_dir = std::env::temp_dir().join(format!(
        "piertanova-c04-runtime-{}-{}",
        std::process::id(),
        unix_timestamp()
    ));
    config.model_path = std::env::temp_dir().join("piertanova-c04-models");
    config.server_path = std::env::temp_dir().join("piertanova-c04-server.exe");
    let services = RuntimeServices::new(
        &config,
        store.clone(),
        RuntimePolicy {
            trust_weight: config.trust_weight,
        },
    )
    .unwrap();
    Arc::new(RuntimeCoordinator::new(config, services))
}

async fn failure_server() -> (u16, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = vec![0; 4096];
        let _ = socket.read(&mut request).await;
        let body = "summary unavailable";
        let response = format!(
            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = socket.write_all(response.as_bytes()).await;
    });
    (port, task)
}

fn session_fixture(store: &MetadataStore) -> (String, Vec<MessageRecord>) {
    let session = store
        .create_session("summary-session", None, "Summary")
        .unwrap();
    let messages = vec![message("user", "Keep this original message")];
    for item in &messages {
        let mut item = item.clone();
        item.session_id = session.id.clone();
        store.add_session_message(&item).unwrap();
    }
    (session.id, messages)
}

#[test]
fn claim_child_process() {
    let Ok(database) = std::env::var("PIERTANOVA_C04_CLAIM_DATABASE") else {
        return;
    };
    let store = MetadataStore::open(std::path::Path::new(&database)).unwrap();
    assert!(store
        .try_claim_session_summarizing("summary-session", 77)
        .unwrap());
    println!("PIERTANOVA_C04_CLAIMED");
    std::io::stdout().flush().unwrap();
    loop {
        std::thread::park();
    }
}

#[test]
fn truncation_preserves_multibyte_text_at_old_byte_boundary() {
    let text = format!("{}終", "a".repeat(599));
    let truncated = truncate_at_char_boundary(&text, 600);
    assert_eq!(truncated.len(), 599);
    assert_eq!(truncated, "a".repeat(599));
}

#[test]
fn heuristic_block_summary_handles_multibyte_previews() {
    let summary = HierarchicalSummarizer::heuristic_block_summary(&[message(
        "user",
        &format!("{}é", "x".repeat(99)),
    )]);
    assert!(summary.starts_with("• User: "));
    assert!(summary.is_char_boundary(summary.len()));
}

#[test]
fn extractive_fallback_is_explicitly_degraded() {
    let output = HierarchicalSummarizer::degraded_block_output(
        &[message("user", "remember this")],
        "fixture failure",
    );
    assert_eq!(output.method, "extractive");
    assert!(output.degraded);
    assert_eq!(output.failure_reason.as_deref(), Some("fixture failure"));
}

#[tokio::test]
async fn background_claim_is_atomic_and_cancellation_releases_it() {
    let _lock = INFERENCE_TEST_LOCK
        .get_or_init(|| AsyncMutex::new(()))
        .lock()
        .await;
    crate::ProcessRegistry::global().mark_ready_for_test().await;
    let store = MetadataStore::open_in_memory().unwrap();
    let (session_id, messages) = session_fixture(&store);
    let (port, accepted, release, server) = response_server("late", true).await;
    let summarizer = Arc::new(HierarchicalSummarizer::new(
        TokenCounter::new("127.0.0.1", port),
        "127.0.0.1",
        port,
        "fixture.gguf",
    ));

    let first = summarizer
        .clone()
        .spawn_background_compaction_for_test(store.clone(), session_id.clone(), messages.clone())
        .await
        .unwrap()
        .expect("first attempt claims the session");
    accepted.await.unwrap();
    let second = summarizer
        .clone()
        .spawn_background_compaction_for_test(store.clone(), session_id.clone(), messages)
        .await
        .unwrap();
    assert!(
        second.is_none(),
        "simultaneous trigger must not spawn a second owner"
    );

    first.abort();
    let _ = first.await;
    release.unwrap().send(()).unwrap();
    let _ = server.await;
    assert!(
        !store
            .get_session(&session_id)
            .unwrap()
            .unwrap()
            .is_summarizing
    );
    assert!(store.get_summaries(&session_id, None).unwrap().is_empty());

    let (port, accepted, _release, server) = response_server("after-cancel", false).await;
    let retry_summarizer = Arc::new(HierarchicalSummarizer::new(
        TokenCounter::new("127.0.0.1", port),
        "127.0.0.1",
        port,
        "fixture.gguf",
    ));
    let retry = retry_summarizer
        .spawn_background_compaction_for_test(
            store.clone(),
            session_id.clone(),
            vec![message("user", "retry")],
        )
        .await
        .unwrap()
        .unwrap();
    accepted.await.unwrap();
    retry.await.unwrap();
    server.await.unwrap();
    assert_eq!(store.get_summaries(&session_id, Some(1)).unwrap().len(), 1);
}

#[tokio::test]
async fn failed_http_persists_degraded_extractive_provenance() {
    let _lock = INFERENCE_TEST_LOCK
        .get_or_init(|| AsyncMutex::new(()))
        .lock()
        .await;
    crate::ProcessRegistry::global().mark_ready_for_test().await;
    let store = MetadataStore::open_in_memory().unwrap();
    let (session_id, messages) = session_fixture(&store);
    let (port, server) = failure_server().await;
    let summarizer = Arc::new(HierarchicalSummarizer::new(
        TokenCounter::new("127.0.0.1", port),
        "127.0.0.1",
        port,
        "fixture.gguf",
    ));
    let task = summarizer
        .spawn_background_compaction_for_test(store.clone(), session_id.clone(), messages)
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap();
    server.await.unwrap();
    let summary = store.get_summaries(&session_id, Some(1)).unwrap();
    assert_eq!(summary.len(), 1);
    assert_eq!(summary[0].method, "extractive");
    assert!(summary[0].degraded);
    assert!(summary[0].failure_reason.is_some());
    assert!(
        !store
            .get_session(&session_id)
            .unwrap()
            .unwrap()
            .is_summarizing
    );
}

#[tokio::test]
async fn manager_summary_rejects_remote_inference_when_offline() {
    let _lock = INFERENCE_TEST_LOCK
        .get_or_init(|| AsyncMutex::new(()))
        .lock()
        .await;
    crate::ProcessRegistry::global().mark_ready_for_test().await;
    let previous_policy = piertanova_tools::ToolExecutionPolicy::current().internet_enabled();
    piertanova_tools::ToolExecutionPolicy::set_current_internet_enabled(true);

    let store = MetadataStore::open_in_memory().unwrap();
    let (session_id, messages) = session_fixture(&store);
    let config = crate::config::PiertanovaConfig {
        server_host: "summary.remote.test".to_string(),
        server_port: 9,
        internet_enabled: false,
        ..crate::config::PiertanovaConfig::default()
    };
    let runtime = runtime_for_summary(config.clone(), &store);
    let _manager = crate::ContextManager::new_with_runtime(store.clone(), runtime.clone());
    let summarizer = Arc::new(HierarchicalSummarizer::with_runtime(
        TokenCounter::new(&config.server_host, config.server_port),
        runtime,
    ));
    let task = summarizer
        .spawn_background_compaction_for_test(store.clone(), session_id.clone(), messages)
        .await
        .unwrap()
        .unwrap();
    task.await.unwrap();

    let summary = store.get_summaries(&session_id, Some(1)).unwrap();
    assert_eq!(summary.len(), 1);
    assert!(summary[0].degraded);
    assert!(summary[0]
        .failure_reason
        .as_deref()
        .is_some_and(|reason| reason.contains("offline")));
    piertanova_tools::ToolExecutionPolicy::set_current_internet_enabled(previous_policy);
}

#[tokio::test]
async fn summary_remote_request_stops_when_policy_revoked_during_headers() {
    let _lock = INFERENCE_TEST_LOCK
        .get_or_init(|| AsyncMutex::new(()))
        .lock()
        .await;
    crate::ProcessRegistry::global().mark_ready_for_test().await;
    let previous_policy = piertanova_tools::ToolExecutionPolicy::current().internet_enabled();
    piertanova_tools::ToolExecutionPolicy::set_current_internet_enabled(true);
    let store = MetadataStore::open_in_memory().unwrap();
    let (session_id, messages) = session_fixture(&store);
    let (port, accepted, release, server) = response_server("late", true).await;
    let config = crate::config::PiertanovaConfig {
        server_host: "summary.remote.test".to_string(),
        server_port: port,
        internet_enabled: true,
        ..crate::config::PiertanovaConfig::default()
    };
    let runtime = runtime_for_summary(config.clone(), &store);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .resolve(
            "summary.remote.test",
            std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        )
        .build()
        .unwrap();
    let summarizer = Arc::new(
        HierarchicalSummarizer::with_runtime(
            TokenCounter::new(&config.server_host, config.server_port),
            runtime,
        )
        .with_test_client(client),
    );
    let task = summarizer
        .spawn_background_compaction_for_test(store.clone(), session_id.clone(), messages)
        .await
        .unwrap()
        .unwrap();
    accepted.await.unwrap();
    piertanova_tools::ToolExecutionPolicy::set_current_internet_enabled(false);
    task.await.unwrap();
    let _ = release.unwrap().send(());
    server.await.unwrap();

    let summary = store.get_summaries(&session_id, Some(1)).unwrap();
    assert_eq!(summary.len(), 1);
    assert!(summary[0].degraded);
    assert!(summary[0]
        .failure_reason
        .as_deref()
        .is_some_and(|reason| reason.contains("internet access")));
    piertanova_tools::ToolExecutionPolicy::set_current_internet_enabled(previous_policy);
}

#[tokio::test]
async fn summary_remote_request_stops_when_policy_revoked_during_body() {
    let _lock = INFERENCE_TEST_LOCK
        .get_or_init(|| AsyncMutex::new(()))
        .lock()
        .await;
    crate::ProcessRegistry::global().mark_ready_for_test().await;
    let previous_policy = piertanova_tools::ToolExecutionPolicy::current().internet_enabled();
    piertanova_tools::ToolExecutionPolicy::set_current_internet_enabled(true);
    let store = MetadataStore::open_in_memory().unwrap();
    let (session_id, messages) = session_fixture(&store);
    let (port, accepted, release, server) = body_wait_response_server("late").await;
    let config = crate::config::PiertanovaConfig {
        server_host: "summary.remote.test".to_string(),
        server_port: port,
        internet_enabled: true,
        ..crate::config::PiertanovaConfig::default()
    };
    let runtime = runtime_for_summary(config.clone(), &store);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .resolve(
            "summary.remote.test",
            std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        )
        .build()
        .unwrap();
    let summarizer = Arc::new(
        HierarchicalSummarizer::with_runtime(
            TokenCounter::new(&config.server_host, config.server_port),
            runtime,
        )
        .with_test_client(client),
    );
    let task = summarizer
        .spawn_background_compaction_for_test(store.clone(), session_id.clone(), messages)
        .await
        .unwrap()
        .unwrap();
    accepted.await.unwrap();
    piertanova_tools::ToolExecutionPolicy::set_current_internet_enabled(false);
    task.await.unwrap();
    let _ = release.send(());
    server.await.unwrap();

    let summary = store.get_summaries(&session_id, Some(1)).unwrap();
    assert_eq!(summary.len(), 1);
    assert!(summary[0].degraded);
    assert!(summary[0]
        .failure_reason
        .as_deref()
        .is_some_and(|reason| reason.contains("internet access")));
    piertanova_tools::ToolExecutionPolicy::set_current_internet_enabled(previous_policy);
}

#[tokio::test]
async fn summary_loopback_redirect_to_public_is_rejected() {
    let _lock = INFERENCE_TEST_LOCK
        .get_or_init(|| AsyncMutex::new(()))
        .lock()
        .await;
    crate::ProcessRegistry::global().mark_ready_for_test().await;
    let store = MetadataStore::open_in_memory().unwrap();
    let (session_id, messages) = session_fixture(&store);
    let (port, accepted, server) = redirect_response_server().await;
    let config = crate::config::PiertanovaConfig {
        server_host: "127.0.0.1".to_string(),
        server_port: port,
        internet_enabled: false,
        ..crate::config::PiertanovaConfig::default()
    };
    let runtime = runtime_for_summary(config.clone(), &store);
    let summarizer = Arc::new(HierarchicalSummarizer::with_runtime(
        TokenCounter::new(&config.server_host, config.server_port),
        runtime,
    ));
    let task = summarizer
        .spawn_background_compaction_for_test(store.clone(), session_id.clone(), messages)
        .await
        .unwrap()
        .unwrap();
    accepted.await.unwrap();
    task.await.unwrap();
    server.await.unwrap();

    let summary = store.get_summaries(&session_id, Some(1)).unwrap();
    assert_eq!(summary.len(), 1);
    assert!(summary[0].degraded);
    assert!(summary[0]
        .failure_reason
        .as_deref()
        .is_some_and(|reason| reason.contains("loopback inference")));
}

#[tokio::test]
async fn accumulated_summary_prompt_respects_current_request_capacity() {
    let _lock = INFERENCE_TEST_LOCK
        .get_or_init(|| AsyncMutex::new(()))
        .lock()
        .await;
    crate::ProcessRegistry::global().mark_ready_for_test().await;
    let store = MetadataStore::open_in_memory().unwrap();
    let config = crate::config::PiertanovaConfig {
        context_length: 64,
        max_tokens: 16,
        ..crate::config::PiertanovaConfig::default()
    };
    let runtime = runtime_for_summary(config.clone(), &store);
    let _manager = crate::ContextManager::new_with_runtime(store.clone(), runtime.clone());
    let summarizer =
        HierarchicalSummarizer::with_runtime(TokenCounter::new("127.0.0.1", 9), runtime);
    let summaries = (0..16)
        .map(|index| SummaryRecord {
            id: format!("summary-{index}"),
            session_id: "summary-session".to_string(),
            level: 1,
            start_message_id: None,
            end_message_id: None,
            summary_text: "accumulated context ".repeat(20),
            token_count: 20,
            created_at: index,
            method: "extractive".to_string(),
            degraded: true,
            failure_reason: Some("fixture".to_string()),
        })
        .collect::<Vec<_>>();
    let output = summarizer
        .summarize_session_with_provenance(&summaries)
        .await
        .unwrap();
    assert!(output.degraded);
    assert!(output
        .failure_reason
        .as_deref()
        .is_some_and(|reason| reason.contains("context capacity")));
}

#[test]
fn second_manager_preserves_live_persisted_claim() {
    let store = MetadataStore::open_in_memory().unwrap();
    let session = store
        .create_session("summary-session", None, "Summary")
        .unwrap();
    let owner = HierarchicalSummarizer::new(
        TokenCounter::new("127.0.0.1", 9),
        "127.0.0.1",
        9,
        "fixture.gguf",
    );
    let _claim = owner.claim(&store, &session.id).unwrap().unwrap();
    let _manager =
        crate::ContextManager::new(store.clone(), &crate::config::PiertanovaConfig::default());
    assert!(
        store
            .get_session(&session.id)
            .unwrap()
            .unwrap()
            .is_summarizing
    );
}

#[test]
fn manager_recovery_preserves_claim_when_owner_query_fails() {
    let root = std::env::temp_dir().join(format!(
        "piertanova-c04-query-failure-{}-{}",
        std::process::id(),
        unix_timestamp()
    ));
    let database = root.join("db").join("sessions.sqlite");
    std::fs::create_dir_all(database.parent().unwrap()).unwrap();
    let store = MetadataStore::open(&database).unwrap();
    store
        .create_session("summary-session", None, "Summary")
        .unwrap();

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "context::summarizer::tests::claim_child_process",
            "--nocapture",
        ])
        .env("PIERTANOVA_C04_CLAIM_DATABASE", &database)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        assert!(reader.read_line(&mut line).unwrap() > 0);
        if line.contains("PIERTANOVA_C04_CLAIMED") {
            break;
        }
    }

    store.fail_next_process_instance_query_for_test();
    let _manager =
        crate::ContextManager::new(store.clone(), &crate::config::PiertanovaConfig::default());
    assert!(
        store
            .get_session("summary-session")
            .unwrap()
            .unwrap()
            .is_summarizing,
        "unavailable owner identity must not authorize recovery"
    );

    child.kill().unwrap();
    child.wait().unwrap();
    let _recovery_manager =
        crate::ContextManager::new(store.clone(), &crate::config::PiertanovaConfig::default());
    assert!(
        !store
            .get_session("summary-session")
            .unwrap()
            .unwrap()
            .is_summarizing
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn dead_process_claim_is_recovered_only_after_owner_exit() {
    let root = std::env::temp_dir().join(format!(
        "piertanova-c04-claim-{}-{}",
        std::process::id(),
        unix_timestamp()
    ));
    let database = root.join("db").join("sessions.sqlite");
    std::fs::create_dir_all(database.parent().unwrap()).unwrap();
    let store = MetadataStore::open(&database).unwrap();
    store
        .create_session("summary-session", None, "Summary")
        .unwrap();

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "context::summarizer::tests::claim_child_process",
            "--nocapture",
        ])
        .env("PIERTANOVA_C04_CLAIM_DATABASE", &database)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        assert!(reader.read_line(&mut line).unwrap() > 0);
        if line.contains("PIERTANOVA_C04_CLAIMED") {
            break;
        }
    }

    let _live_manager =
        crate::ContextManager::new(store.clone(), &crate::config::PiertanovaConfig::default());
    assert!(
        store
            .get_session("summary-session")
            .unwrap()
            .unwrap()
            .is_summarizing
    );

    child.kill().unwrap();
    child.wait().unwrap();

    let _recovery_manager =
        crate::ContextManager::new(store.clone(), &crate::config::PiertanovaConfig::default());
    assert!(
        !store
            .get_session("summary-session")
            .unwrap()
            .unwrap()
            .is_summarizing
    );

    let recovered = HierarchicalSummarizer::new(
        TokenCounter::new("127.0.0.1", 9),
        "127.0.0.1",
        9,
        "fixture.gguf",
    );
    let claim_b = recovered.claim(&store, "summary-session").unwrap().unwrap();
    let old = SummaryRecord {
        id: "late-a".to_string(),
        session_id: "summary-session".to_string(),
        level: 1,
        start_message_id: None,
        end_message_id: None,
        summary_text: "old A".to_string(),
        token_count: 1,
        created_at: 1,
        method: "llm".to_string(),
        degraded: false,
        failure_reason: None,
    };
    assert!(!store
        .save_summary_if_current(&old, 0, "Summary", 0, 77)
        .unwrap());
    assert!(store
        .get_summaries("summary-session", None)
        .unwrap()
        .is_empty());
    drop(claim_b);
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn deleted_or_changed_session_cannot_publish_late_completion() {
    let _lock = INFERENCE_TEST_LOCK
        .get_or_init(|| AsyncMutex::new(()))
        .lock()
        .await;
    crate::ProcessRegistry::global().mark_ready_for_test().await;
    for delete in [true, false] {
        let store = MetadataStore::open_in_memory().unwrap();
        let (session_id, messages) = session_fixture(&store);
        let (port, accepted, release, server) = response_server("stale", true).await;
        let summarizer = Arc::new(HierarchicalSummarizer::new(
            TokenCounter::new("127.0.0.1", port),
            "127.0.0.1",
            port,
            "fixture.gguf",
        ));
        let task = summarizer
            .spawn_background_compaction_for_test(store.clone(), session_id.clone(), messages)
            .await
            .unwrap()
            .unwrap();
        accepted.await.unwrap();
        if delete {
            store.delete_session(&session_id).unwrap();
        } else {
            store.update_session_title(&session_id, "Changed").unwrap();
        }
        release.unwrap().send(()).unwrap();
        task.await.unwrap();
        let summaries = store.get_summaries(&session_id, None).unwrap();
        assert!(summaries.is_empty());
        let _ = server.await;
    }
}

#[tokio::test]
async fn summarization_uses_new_runtime_configuration_after_change() {
    let _lock = INFERENCE_TEST_LOCK
        .get_or_init(|| AsyncMutex::new(()))
        .lock()
        .await;
    crate::ProcessRegistry::global().mark_ready_for_test().await;
    let (port_a, accepted_a, release_a, server_a) = response_server("from-a", true).await;
    let (port_b, _accepted_b, _release_b, server_b) = response_server("from-b", false).await;
    let config = crate::config::PiertanovaConfig {
        data_dir: std::env::temp_dir().join(format!("piertanova-c04-{}", std::process::id())),
        model_path: std::env::temp_dir().join("piertanova-c04-models"),
        server_path: std::env::temp_dir().join("piertanova-c04-server.exe"),
        server_port: port_a,
        ..crate::config::PiertanovaConfig::default()
    };
    let store = MetadataStore::open_in_memory().unwrap();
    let services = RuntimeServices::new(
        &config,
        store.clone(),
        RuntimePolicy {
            trust_weight: config.trust_weight,
        },
    )
    .unwrap();
    let runtime = Arc::new(crate::RuntimeCoordinator::new(config.clone(), services));
    let summarizer = Arc::new(HierarchicalSummarizer::with_runtime(
        TokenCounter::new("127.0.0.1", port_a),
        runtime.clone(),
    ));
    let (session_id, messages) = session_fixture(&store);
    let task = summarizer
        .clone()
        .spawn_background_compaction_for_test(store, session_id, messages)
        .await
        .unwrap()
        .unwrap();
    accepted_a.await.unwrap();
    let mut changed = config;
    changed.server_port = port_b;
    runtime.apply_config(changed).unwrap();
    release_a.unwrap().send(()).unwrap();
    task.await.unwrap();
    assert_eq!(
        summarizer
            .summarize_block(&[message("user", "second")])
            .await
            .unwrap(),
        "from-b"
    );
    let _ = server_a.await;
    let _ = server_b.await;
}

#[test]
fn late_attempt_cannot_publish_or_release_replacement_claim() {
    let store = MetadataStore::open_in_memory().unwrap();
    let (session_id, messages) = session_fixture(&store);
    let session = store.get_session(&session_id).unwrap().unwrap();
    let summarizer_a = Arc::new(HierarchicalSummarizer::new(
        TokenCounter::new("127.0.0.1", 9),
        "127.0.0.1",
        9,
        "a.gguf",
    ));
    let claim_a = summarizer_a.claim(&store, &session_id).unwrap().unwrap();

    // Simulate a failed/cancelled owner being replaced before its delayed
    // publication callback returns.
    store.set_session_summarizing(&session_id, false).unwrap();
    let summarizer_b = Arc::new(HierarchicalSummarizer::new(
        TokenCounter::new("127.0.0.1", 9),
        "127.0.0.1",
        9,
        "b.gguf",
    ));
    let claim_b = summarizer_b.claim(&store, &session_id).unwrap().unwrap();

    let old = SummaryRecord {
        id: "old-attempt".to_string(),
        session_id: session_id.clone(),
        level: 1,
        start_message_id: messages.first().map(|message| message.id.clone()),
        end_message_id: messages.last().map(|message| message.id.clone()),
        summary_text: "old".to_string(),
        token_count: 1,
        created_at: 1,
        method: "llm".to_string(),
        degraded: false,
        failure_reason: None,
    };
    assert!(!store
        .save_summary_if_current(
            &old,
            session.updated_at,
            &session.title,
            1,
            claim_a.attempt_id,
        )
        .unwrap());
    drop(claim_a);
    assert!(
        store
            .get_session(&session_id)
            .unwrap()
            .unwrap()
            .is_summarizing
    );

    let current = SummaryRecord {
        id: "current-attempt".to_string(),
        session_id,
        level: 1,
        start_message_id: None,
        end_message_id: None,
        summary_text: "current".to_string(),
        token_count: 1,
        created_at: 2,
        method: "llm".to_string(),
        degraded: false,
        failure_reason: None,
    };
    assert!(store
        .save_summary_if_current(
            &current,
            current_session_updated_at(&store, &current.session_id),
            "Summary",
            1,
            claim_b.attempt_id,
        )
        .unwrap());
    drop(claim_b);
}

fn current_session_updated_at(store: &MetadataStore, session_id: &str) -> u64 {
    store.get_session(session_id).unwrap().unwrap().updated_at
}

#[test]
fn heuristic_block_summary() {
    let messages = vec![
        message("user", "Can you inspect Cargo.toml?"),
        MessageRecord {
            id: "m2".to_string(),
            session_id: "s1".to_string(),
            parent_message_id: Some("user-1".to_string()),
            role: "tool".to_string(),
            content: Some("[package] name = test".to_string()),
            name: Some("read_file".to_string()),
            tool_call_id: Some("c1".to_string()),
            tool_calls_json: None,
            sources_json: None,
            token_count: 10,
            created_at: 2,
        },
        message("assistant", "Found the workspace members in Cargo.toml."),
    ];
    let summary = HierarchicalSummarizer::heuristic_block_summary(&messages);
    assert!(summary.contains("User: Can you inspect Cargo.toml?"));
    assert!(summary.contains("Tool: executed 'read_file'"));
    assert!(summary.contains("Agent: Found the workspace members in Cargo.toml."));
}
