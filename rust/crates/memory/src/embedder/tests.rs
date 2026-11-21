use super::*;

#[test]
fn embedding_profiles_keep_nomic_identity_and_know_embeddinggemma() {
    let nomic = EmbeddingProfile::for_model_name("nomic-embed-text-v2-moe.Q4_K_M.gguf");
    let default = EmbedderConfig::default();
    assert_eq!(nomic.dimension, default.dimension);
    assert_eq!(nomic.query_prefix, default.query_prefix);
    assert_eq!(nomic.document_prefix, default.document_prefix);

    let gemma = EmbeddingProfile::for_model_name("embeddinggemma-2-oQ8e");
    assert_eq!(gemma.dimension, 768);
    assert_eq!(gemma.query_prefix, "task: search result | query: ");
    assert_eq!(gemma.document_prefix, "title: none | text: ");
}

#[tokio::test]
async fn unavailable_embedder_fails_closed_without_network() {
    let embedder = CpuEmbedder::unavailable(
        EmbedderConfig {
            endpoint_url: "http://127.0.0.1:1/v1/embeddings".to_string(),
            ..EmbedderConfig::default()
        },
        "x is an MLX embedding model; llama.cpp can't run it.",
    );
    assert_eq!(
        embedder.backend_status().await,
        EmbeddingBackendStatus::Failed(
            "x is an MLX embedding model; llama.cpp can't run it.".to_string()
        )
    );
    let error = embedder.embed_query("hello").await.unwrap_err();
    assert!(matches!(
        error.downcast_ref::<EmbeddingError>(),
        Some(EmbeddingError::Unavailable(reason)) if reason.contains("can't run it")
    ));
    assert_eq!(embedder.identity().model_fingerprint, "unavailable");
}

#[test]
fn model_folder_fingerprint_tracks_metadata_and_weight_sizes() {
    let root = std::env::temp_dir().join(format!(
        "piertanova-embed-fp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("config.json"), b"{\"a\":1}").unwrap();
    std::fs::write(root.join("model.safetensors"), vec![0_u8; 16]).unwrap();
    let first = fingerprint_model(&root);
    assert!(first.starts_with("sha256-dir:"), "{first}");
    assert_eq!(first, fingerprint_model(&root));

    std::fs::write(root.join("config.json"), b"{\"a\":2}").unwrap();
    let changed_config = fingerprint_model(&root);
    assert_ne!(first, changed_config);
    std::fs::write(root.join("model.safetensors"), vec![0_u8; 17]).unwrap();
    assert_ne!(changed_config, fingerprint_model(&root));
    std::fs::remove_dir_all(root).unwrap();
}
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[test]
fn test_l2_normalization() {
    let raw = vec![3.0, 4.0];
    let normalized = CpuEmbedder::l2_normalize(&raw);
    assert_eq!(normalized.len(), 2);
    assert!((normalized[0] - 0.6).abs() < 1e-6);
    assert!((normalized[1] - 0.8).abs() < 1e-6);
}

#[test]
fn rejects_non_loopback_endpoint() {
    let config = EmbedderConfig {
        endpoint_url: "https://example.com/v1/embeddings".to_string(),
        ..EmbedderConfig::default()
    };
    assert!(CpuEmbedder::with_managed_server(
        config,
        ManagedEmbeddingServerConfig {
            executable_path: PathBuf::from("missing"),
            model_path: PathBuf::from("missing"),
            host: "127.0.0.1".to_string(),
            port: 8081,
            readiness_timeout: Duration::from_millis(10),
            api_key: None,
            test_args: None,
            test_env: Vec::new(),
        }
    )
    .is_err());
}

#[test]
fn deterministic_provider_is_test_scoped() {
    let provider = DeterministicTestEmbedder::new(8);
    assert_eq!(provider.dimension(), 8);
    assert_eq!(
        provider.identity().model_name,
        "deterministic-test-embedder"
    );
}

fn valid_data() -> Vec<EmbeddingData> {
    vec![EmbeddingData {
        embedding: vec![3.0, 4.0],
        index: 0,
    }]
}

#[test]
fn validates_count_dimension_indices_and_finite_values() {
    assert!(validate_embedding_response(&[], 1, 2)
        .unwrap_err()
        .to_string()
        .contains("count mismatch"));
    assert!(validate_embedding_response(
        &[EmbeddingData {
            embedding: vec![1.0],
            index: 0,
        }],
        1,
        2
    )
    .unwrap_err()
    .to_string()
    .contains("dimension mismatch"));
    assert!(validate_embedding_response(
        &[EmbeddingData {
            embedding: vec![1.0, 2.0],
            index: 1,
        }],
        1,
        2
    )
    .is_err());
    assert!(validate_embedding_response(
        &[EmbeddingData {
            embedding: vec![f32::NAN, 1.0],
            index: 0,
        }],
        1,
        2
    )
    .unwrap_err()
    .to_string()
    .contains("non-finite"));
    assert_eq!(
        validate_embedding_response(&valid_data(), 1, 2).unwrap()[0].len(),
        2
    );
}

async fn response_server(status: &str, body: &str, delay: Option<Duration>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let body = body.to_string();
    let status = status.to_string();
    tokio::spawn(async move {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request).await;
            if let Some(delay) = delay {
                tokio::time::sleep(delay).await;
                continue;
            }
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        }
    });
    format!("http://{address}/v1/embeddings")
}

fn test_config(endpoint_url: String) -> EmbedderConfig {
    EmbedderConfig {
        endpoint_url,
        model_name: "test-model".to_string(),
        dimension: 2,
        timeout_secs: 1,
        ..EmbedderConfig::default()
    }
}

async fn model_identity_server(model_body: &str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let model_body = model_body.to_string();
    tokio::spawn(async move {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 4096];
            let count = stream.read(&mut request).await.unwrap_or_default();
            let request = String::from_utf8_lossy(&request[..count]);
            let body = if request.starts_with("GET /v1/models") {
                model_body.as_str()
            } else {
                "{}"
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        }
    });
    format!("http://{address}/v1/embeddings")
}

#[tokio::test]
async fn rejects_healthy_unidentified_listener() {
    let endpoint = model_identity_server(r#"{"data":[{"id":"other-model"}]}"#).await;
    let error = CpuEmbedder::new(test_config(endpoint))
        .embed_documents(&["content"])
        .await
        .unwrap_err();
    assert!(error.to_string().contains("model identity mismatch"));
}

#[tokio::test]
async fn rejects_healthy_listener_without_configured_artifacts() {
    let endpoint = model_identity_server(r#"{"data":[{"id":"test-model"}]}"#).await;
    let error = CpuEmbedder::with_managed_server(
        test_config(endpoint),
        ManagedEmbeddingServerConfig {
            executable_path: PathBuf::from("deliberately-missing-embedding.exe"),
            model_path: PathBuf::from("deliberately-missing-model.gguf"),
            host: "127.0.0.1".to_string(),
            port: 1,
            readiness_timeout: Duration::from_millis(50),
            api_key: None,
            test_args: None,
            test_env: Vec::new(),
        },
    )
    .unwrap()
    .embed_documents(&["content"])
    .await
    .unwrap_err();
    assert!(error.to_string().contains("executable not found"));
}

#[test]
fn model_replacement_changes_cached_identity() {
    let root = std::env::temp_dir().join(format!(
        "piertanova-embedding-identity-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let model_path = root.join("fixture-model.gguf");
    std::fs::write(&model_path, b"model bytes one").unwrap();
    let config = test_config("http://127.0.0.1:1/v1/embeddings".to_string());
    let server_config = || ManagedEmbeddingServerConfig {
        executable_path: PathBuf::from("deliberately-missing-embedding.exe"),
        model_path: model_path.clone(),
        host: "127.0.0.1".to_string(),
        port: 1,
        readiness_timeout: Duration::from_millis(10),
        api_key: None,
        test_args: None,
        test_env: Vec::new(),
    };
    let first = CpuEmbedder::with_managed_server(config.clone(), server_config()).unwrap();
    std::fs::write(&model_path, b"model bytes two").unwrap();
    let second = CpuEmbedder::with_managed_server(config, server_config()).unwrap();
    assert_ne!(
        first.identity().model_fingerprint,
        second.identity().model_fingerprint
    );
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn changed_or_late_installed_model_cannot_start_under_cached_identity() {
    let root = std::env::temp_dir().join(format!(
        "piertanova-fingerprint-start-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let model_path = root.join("fixture.gguf");
    let executable_path = root.join("not-an-executable.exe");
    std::fs::write(&executable_path, b"non-executable fixture").unwrap();
    let server_config = || ManagedEmbeddingServerConfig {
        executable_path: executable_path.clone(),
        model_path: model_path.clone(),
        host: "127.0.0.1".to_string(),
        port: 1,
        readiness_timeout: Duration::from_millis(10),
        api_key: None,
        test_args: None,
        test_env: Vec::new(),
    };
    for initially_present in [false, true] {
        if initially_present {
            std::fs::write(&model_path, b"original bytes").unwrap();
        }
        let owner = CpuEmbedder::with_managed_server(
            test_config("http://127.0.0.1:1/v1/embeddings".to_string()),
            server_config(),
        )
        .unwrap();
        std::fs::write(&model_path, b"replacement bytes").unwrap();
        let error = owner.embed_documents(&["document"]).await.unwrap_err();
        assert!(
            error.to_string().contains("recreate the runtime owner"),
            "{error:#}"
        );
        assert!(owner
            .managed_server
            .as_ref()
            .unwrap()
            .child
            .lock()
            .expect("embedding process lock")
            .process
            .is_none());
        std::fs::remove_file(&model_path).unwrap();
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn managed_backend_requires_owned_fixture_and_validates_model() {
    let root = std::env::temp_dir().join(format!(
        "piertanova-embedding-process-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let model_path = root.join("fixture-model.gguf");
    std::fs::write(&model_path, b"not a real model").unwrap();
    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = reserved.local_addr().unwrap().port();
    drop(reserved);
    let endpoint = format!("http://127.0.0.1:{port}/v1/embeddings");
    let config = test_config(endpoint);
    let embedder = CpuEmbedder::with_managed_server(
        config,
        ManagedEmbeddingServerConfig {
            executable_path: std::env::current_exe().unwrap(),
            model_path,
            host: "127.0.0.1".to_string(),
            port,
            readiness_timeout: Duration::from_secs(5),
            api_key: None,
            test_args: Some(vec![
                "--exact".to_string(),
                "embedder::tests::managed_embedding_fixture_process".to_string(),
                "--nocapture".to_string(),
            ]),
            test_env: vec![(
                "PIERTANOVA_EMBEDDING_FIXTURE_PORT".to_string(),
                port.to_string(),
            )],
        },
    )
    .unwrap();
    let (first, second) = tokio::join!(
        embedder.embed_documents(&["fixture content"]),
        embedder.embed_documents(&["second fixture content"])
    );
    assert_eq!(first.unwrap(), vec![vec![0.6, 0.8]]);
    assert_eq!(second.unwrap(), vec![vec![0.6, 0.8]]);
    assert!(matches!(
        embedder.backend_status().await,
        EmbeddingBackendStatus::Ready
    ));
    // Sleep stops the idle server; the next request starts it again.
    let server = Arc::clone(embedder.managed_server.as_ref().expect("managed server"));
    assert!(
        !server.unload_if_idle(Duration::from_secs(3600)).await,
        "just used"
    );
    assert!(server.unload_if_idle(Duration::ZERO).await);
    assert!(server.child.lock().unwrap().process.is_none());
    assert!(!matches!(
        embedder.backend_status().await,
        EmbeddingBackendStatus::Ready
    ));
    assert!(
        !server.unload_if_idle(Duration::ZERO).await,
        "nothing left to stop"
    );
    assert_eq!(
        embedder.embed_documents(&["after sleep"]).await.unwrap(),
        vec![vec![0.6, 0.8]]
    );
    assert!(server.child.lock().unwrap().process.is_some());
    drop(server);
    embedder
        .managed_server
        .as_ref()
        .expect("managed server")
        .shutdown()
        .await;
    assert!(embedder
        .managed_server
        .as_ref()
        .expect("managed server")
        .child
        .lock()
        .expect("embedding process lock")
        .process
        .is_none());
    drop(embedder);
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn managed_status_is_read_only_and_cancelled_startup_keeps_cleanup_owner() {
    let root = std::env::temp_dir().join(format!(
        "piertanova-embedding-cancel-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let model_path = root.join("fixture-model.gguf");
    std::fs::write(&model_path, b"not a real model").unwrap();
    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = reserved.local_addr().unwrap().port();
    drop(reserved);
    let endpoint = format!("http://127.0.0.1:{port}/v1/embeddings");
    let embedder = CpuEmbedder::with_managed_server(
        test_config(endpoint),
        ManagedEmbeddingServerConfig {
            executable_path: std::env::current_exe().unwrap(),
            model_path,
            host: "127.0.0.1".to_string(),
            port,
            readiness_timeout: Duration::from_secs(5),
            api_key: None,
            test_args: Some(vec![
                "--exact".to_string(),
                "embedder::tests::managed_embedding_fixture_process".to_string(),
                "--nocapture".to_string(),
            ]),
            test_env: vec![
                (
                    "PIERTANOVA_EMBEDDING_FIXTURE_PORT".to_string(),
                    port.to_string(),
                ),
                (
                    "PIERTANOVA_EMBEDDING_FIXTURE_DELAY_MS".to_string(),
                    "250".to_string(),
                ),
            ],
        },
    )
    .unwrap();
    assert!(matches!(
        embedder.backend_status().await,
        EmbeddingBackendStatus::Missing(_)
    ));
    assert!(embedder
        .managed_server
        .as_ref()
        .expect("managed server")
        .child
        .lock()
        .expect("embedding process lock")
        .process
        .is_none());

    let task_embedder = embedder.clone();
    let task = tokio::spawn(async move {
        let _ = task_embedder.embed_documents(&["cancelled startup"]).await;
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    task.abort();
    let _ = task.await;
    assert!(matches!(
        embedder.backend_status().await,
        EmbeddingBackendStatus::Starting | EmbeddingBackendStatus::Ready
    ));

    let server = embedder.managed_server.as_ref().expect("managed server");
    server.shutdown().await;
    assert!(server
        .child
        .lock()
        .expect("embedding process lock")
        .process
        .is_none());
    let _ = std::fs::remove_dir_all(root);
}

fn managed_fixture_config(
    model_path: PathBuf,
    port: u16,
    mut test_env: Vec<(String, String)>,
) -> ManagedEmbeddingServerConfig {
    test_env.push((
        "PIERTANOVA_EMBEDDING_FIXTURE_PORT".to_string(),
        port.to_string(),
    ));
    ManagedEmbeddingServerConfig {
        executable_path: std::env::current_exe().unwrap(),
        model_path,
        host: "127.0.0.1".to_string(),
        port,
        readiness_timeout: Duration::from_secs(5),
        api_key: None,
        test_args: Some(vec![
            "--exact".to_string(),
            "embedder::tests::managed_embedding_fixture_process".to_string(),
            "--nocapture".to_string(),
        ]),
        test_env,
    }
}

#[test]
fn managed_embedding_server_gets_the_api_key_and_requests_carry_it() {
    let mut config = managed_fixture_config(PathBuf::from("embed.gguf"), 18081, Vec::new());
    config.test_args = None;
    config.api_key = Some("embed-secret".to_string());
    let server = ManagedEmbeddingServer::new(
        config,
        "http://127.0.0.1:18081/health".to_string(),
        "http://127.0.0.1:18081/v1/models".to_string(),
        "embed".to_string(),
        "mean".to_string(),
        "fingerprint".to_string(),
    )
    .unwrap();
    let arguments = server.command_arguments();
    assert_eq!(
        &arguments[arguments.len() - 2..],
        ["--api-key", "embed-secret"]
    );
    let headers = bearer_headers(Some("embed-secret")).unwrap();
    let value = headers.get(reqwest::header::AUTHORIZATION).unwrap();
    assert!(value.is_sensitive());
    assert_eq!(value.to_str().unwrap(), "Bearer embed-secret");
    assert!(bearer_headers(None).unwrap().is_empty());
}

#[tokio::test]
async fn stale_startup_completion_cannot_stop_replacement_attempt() {
    let root = std::env::temp_dir().join(format!(
        "piertanova-embedding-attempt-retry-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let model_path = root.join("fixture-model.gguf");
    std::fs::write(&model_path, b"fixture model").unwrap();
    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = reserved.local_addr().unwrap().port();
    drop(reserved);
    let server_config = managed_fixture_config(model_path, port, Vec::new());
    let embedder = CpuEmbedder::with_managed_server(
        test_config(format!("http://127.0.0.1:{port}/v1/embeddings")),
        server_config,
    )
    .unwrap();
    let gate = Arc::new(StartupGate::new());
    embedder
        .managed_server
        .as_ref()
        .expect("managed server")
        .install_startup_gate(gate.clone());

    let first_embedder = embedder.clone();
    let first = tokio::spawn(async move { first_embedder.embed_documents(&["attempt A"]).await });
    if tokio::time::timeout(Duration::from_secs(2), gate.validated.notified())
        .await
        .is_err()
    {
        panic!(
            "attempt A should reach post-validation barrier: {:?}",
            embedder.backend_status().await
        );
    }

    let server = embedder.managed_server.as_ref().expect("managed server");
    server
        .child
        .lock()
        .expect("embedding process lock")
        .process
        .as_mut()
        .expect("attempt A child")
        .child
        .start_kill()
        .expect("terminate attempt A fixture");
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if matches!(
                embedder.backend_status().await,
                EmbeddingBackendStatus::Failed(_)
            ) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("backend status should observe attempt A exit");
    assert!(matches!(server.status(), EmbeddingBackendStatus::Failed(_)));
    let second = embedder
        .embed_documents(&["attempt B"])
        .await
        .expect("replacement attempt should become ready");
    assert_eq!(second, vec![vec![0.6, 0.8]]);
    assert!(matches!(
        embedder.backend_status().await,
        EmbeddingBackendStatus::Ready
    ));

    gate.release.notify_one();
    tokio::time::timeout(Duration::from_secs(2), gate.finished.notified())
        .await
        .expect("attempt A should finish its stale publication");
    assert!(matches!(
        embedder.backend_status().await,
        EmbeddingBackendStatus::Ready
    ));
    first
        .await
        .expect("attempt A task should finish")
        .expect("attempt A may use the live replacement");

    embedder
        .managed_server
        .as_ref()
        .expect("managed server")
        .shutdown()
        .await;
    assert!(embedder
        .managed_server
        .as_ref()
        .expect("managed server")
        .child
        .lock()
        .expect("embedding process lock")
        .process
        .is_none());
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn shutdown_during_ready_publication_cannot_republish_ready() {
    let root = std::env::temp_dir().join(format!(
        "piertanova-embedding-attempt-shutdown-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let model_path = root.join("fixture-model.gguf");
    std::fs::write(&model_path, b"fixture model").unwrap();
    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = reserved.local_addr().unwrap().port();
    drop(reserved);
    let embedder = CpuEmbedder::with_managed_server(
        test_config(format!("http://127.0.0.1:{port}/v1/embeddings")),
        managed_fixture_config(model_path, port, Vec::new()),
    )
    .unwrap();
    let gate = Arc::new(StartupGate::new());
    embedder
        .managed_server
        .as_ref()
        .expect("managed server")
        .install_startup_gate(gate.clone());

    let task_embedder = embedder.clone();
    let task = tokio::spawn(async move { task_embedder.embed_documents(&["shutdown race"]).await });
    tokio::time::timeout(Duration::from_secs(2), gate.validated.notified())
        .await
        .expect("startup should reach post-validation barrier");
    embedder
        .managed_server
        .as_ref()
        .expect("managed server")
        .shutdown()
        .await;
    gate.release.notify_one();
    tokio::time::timeout(Duration::from_secs(2), gate.finished.notified())
        .await
        .expect("shutdown completion should finish its publication attempt");

    let error = task
        .await
        .expect("caller task should finish")
        .expect_err("shutdown must reject the waiting request");
    assert!(error.to_string().contains("shut down"));
    assert!(matches!(
        embedder.backend_status().await,
        EmbeddingBackendStatus::Failed(error) if error.contains("shut down")
    ));
    assert!(embedder
        .managed_server
        .as_ref()
        .expect("managed server")
        .child
        .lock()
        .expect("embedding process lock")
        .process
        .is_none());
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn retired_embedding_owner_releases_port_for_replacement_owner() {
    let root = std::env::temp_dir().join(format!(
        "piertanova-embedding-owner-replacement-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let model_path = root.join("fixture-model.gguf");
    std::fs::write(&model_path, b"fixture model").unwrap();
    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = reserved.local_addr().unwrap().port();
    drop(reserved);
    let endpoint = format!("http://127.0.0.1:{port}/v1/embeddings");
    let first = CpuEmbedder::with_managed_server(
        test_config(endpoint.clone()),
        managed_fixture_config(model_path.clone(), port, Vec::new()),
    )
    .unwrap();
    first
        .embed_documents(&["first owner"])
        .await
        .expect("first owner should become ready");
    let first_pid = first
        .managed_server
        .as_ref()
        .expect("managed server")
        .child
        .lock()
        .expect("embedding process lock")
        .process
        .as_ref()
        .and_then(|process| process.child.id())
        .expect("first owner child pid");

    first
        .managed_server
        .as_ref()
        .expect("managed server")
        .shutdown()
        .await;
    assert!(first
        .managed_server
        .as_ref()
        .expect("managed server")
        .child
        .lock()
        .expect("embedding process lock")
        .process
        .is_none());

    let second = CpuEmbedder::with_managed_server(
        test_config(endpoint),
        managed_fixture_config(model_path, port, Vec::new()),
    )
    .unwrap();
    second
        .embed_documents(&["replacement owner"])
        .await
        .expect("replacement owner should bind the released port");
    assert!(matches!(
        second.backend_status().await,
        EmbeddingBackendStatus::Ready
    ));
    assert_ne!(
        second
            .managed_server
            .as_ref()
            .expect("managed server")
            .child
            .lock()
            .expect("embedding process lock")
            .process
            .as_ref()
            .and_then(|process| process.child.id()),
        Some(first_pid)
    );
    second
        .managed_server
        .as_ref()
        .expect("managed server")
        .shutdown()
        .await;
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn managed_embedding_fixture_process() {
    let Ok(port) = std::env::var("PIERTANOVA_EMBEDDING_FIXTURE_PORT") else {
        return;
    };
    let listener =
        std::net::TcpListener::bind(("127.0.0.1", port.parse::<u16>().unwrap())).unwrap();
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else {
            continue;
        };
        let mut request = [0_u8; 4096];
        let count = std::io::Read::read(&mut stream, &mut request).unwrap_or_default();
        let request = String::from_utf8_lossy(&request[..count]);
        if let Ok(delay) = std::env::var("PIERTANOVA_EMBEDDING_FIXTURE_DELAY_MS") {
            std::thread::sleep(Duration::from_millis(delay.parse().unwrap_or_default()));
        }
        let body = if request.starts_with("GET /health") {
            "{}"
        } else if request.starts_with("GET /v1/models") {
            r#"{"data":[{"id":"test-model"}]}"#
        } else {
            r#"{"data":[{"embedding":[3.0,4.0],"index":0}]}"#
        };
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = std::io::Write::write_all(&mut stream, response.as_bytes());
    }
}

#[tokio::test]
async fn rejects_http_500_and_malformed_responses_without_fallback() {
    let server = response_server("500 Internal Server Error", "{}", None).await;
    let error = CpuEmbedder::new(test_config(server))
        .embed_documents(&["content"])
        .await
        .unwrap_err();
    assert!(error.to_string().contains("HTTP 500"));

    let server = response_server("200 OK", "not-json", None).await;
    let error = CpuEmbedder::new(test_config(server))
        .embed_documents(&["content"])
        .await
        .unwrap_err();
    assert!(error.to_string().contains("malformed JSON"));
}

#[tokio::test]
async fn rejects_embedding_timeout_without_fallback() {
    let server = response_server("200 OK", "", Some(Duration::from_secs(2))).await;
    let error = CpuEmbedder::new(test_config(server))
        .embed_documents(&["content"])
        .await
        .unwrap_err();
    assert!(error.to_string().contains("unavailable"));
}
