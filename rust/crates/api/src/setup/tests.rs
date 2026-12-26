#[allow(unused_imports)]
use super::catalog::*;
#[allow(unused_imports)]
use super::download::*;
#[allow(unused_imports)]
use super::probe::*;
use anyhow::{anyhow, bail};
use pivon_core::config::PivonConfig;
use pivon_core::engines::EngineKind;
use reqwest::Client;
use sha2::{Digest, Sha256};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

fn test_root(label: &str) -> PathBuf {
    env::temp_dir().join(format!(
        "pivon-setup-{label}-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ))
}

fn write_gguf(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"GGUFfixture").unwrap();
}

#[test]
fn bundled_searxng_setup_status_reports_default_and_offline_process_state() {
    use pivon_core::searxng::{SearxngState, SearxngStatus};

    let installed = managed_searxng_dependency(
        SearxngStatus {
            state: SearxngState::Stopped,
            endpoint: "http://127.0.0.1:8888".into(),
            installed: true,
            running: Some(false),
            ready: Some(false),
            detail: None,
        },
        false,
    );
    assert_eq!(installed.label, "Bundled SearXNG search");
    assert_eq!(installed.state, DependencyState::Installed);
    assert!(installed.optional);
    assert!(installed
        .detail
        .unwrap()
        .contains("will start with the application"));

    let offline = managed_searxng_dependency(
        SearxngStatus {
            state: SearxngState::Ready,
            endpoint: "http://127.0.0.1:8888".into(),
            installed: true,
            running: Some(true),
            ready: Some(true),
            detail: Some("managed owner is ready".into()),
        },
        true,
    );
    assert_eq!(offline.state, DependencyState::BlockedOffline);
    assert_eq!(offline.running, Some(true));
    assert_eq!(offline.ready, Some(false));
    assert!(offline.detail.unwrap().contains("process is still running"));
}

fn download_status(preset: &ModelPreset) -> Arc<Mutex<ModelDownloadStatusDto>> {
    Arc::new(Mutex::new(ModelDownloadStatusDto {
        operation_id: 9001,
        preset_id: preset.id.to_string(),
        label: preset.label.to_string(),
        phase: ModelDownloadPhase::Starting,
        received_bytes: 0,
        total_bytes: None,
        selected_path: None,
        detail: None,
    }))
}

async fn fixture_model_response(body: Vec<u8>) -> (String, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut buffer = [0_u8; 1024];
        loop {
            let count = stream.read(&mut buffer).await.unwrap();
            if count == 0 {
                break;
            }
            request.extend_from_slice(&buffer[..count]);
            if request.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
        assert!(String::from_utf8_lossy(&request).starts_with("GET /fixture.gguf "));
        let headers = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        stream.write_all(headers.as_bytes()).await.unwrap();
        stream.write_all(&body).await.unwrap();
    });
    (format!("http://{address}/fixture.gguf"), task)
}

async fn fixture_stalling_model_response(
    declared_length: usize,
    initial_body: Vec<u8>,
) -> (
    String,
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let (started_sender, started_receiver) = tokio::sync::oneshot::channel();
    let (release_sender, release_receiver) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut buffer = [0_u8; 1024];
        loop {
            let count = stream.read(&mut buffer).await.unwrap();
            if count == 0 {
                break;
            }
            request.extend_from_slice(&buffer[..count]);
            if request.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
        let headers = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nConnection: close\r\nContent-Length: {declared_length}\r\n\r\n"
        );
        stream.write_all(headers.as_bytes()).await.unwrap();
        stream.write_all(&initial_body).await.unwrap();
        stream.flush().await.unwrap();
        let _ = started_sender.send(());
        let _ = release_receiver.await;
    });
    (
        format!("http://{address}/fixture.gguf"),
        started_receiver,
        release_sender,
        task,
    )
}

#[test]
fn model_preset_storage_uses_an_existing_resolved_model_before_profile_fallback() {
    let root = test_root("preset-storage");
    let existing_model = root.join("package/data/models/current.gguf");
    write_gguf(&existing_model);
    let config = PivonConfig {
        model_path: PathBuf::from("data/models"),
        model_file: "current.gguf".into(),
        ..PivonConfig::default()
    };
    assert_eq!(
        configured_model_storage_dir_for_resolved(&config, Some(&existing_model)),
        existing_model.parent().unwrap()
    );
    assert!(configured_model_storage_dir_for_resolved(&config, None)
        .ends_with(Path::new("data/models")));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn model_preset_selection_fails_if_model_storage_changes_during_download() {
    let root = test_root("preset-selection-race");
    let first_dir = root.join("first-models");
    let second_dir = root.join("second-models");
    fs::create_dir_all(&first_dir).unwrap();
    fs::create_dir_all(&second_dir).unwrap();
    let preset = MODEL_PRESETS
        .iter()
        .find(|preset| matches!(preset.purpose, ModelPurpose::Inference))
        .unwrap();
    let baseline = PivonConfig {
        model_path: first_dir.clone(),
        embedding_model_file: "previous-embedding.gguf".into(),
        ..PivonConfig::default()
    };
    let mut current = baseline.clone();
    current.model_path = second_dir;
    let destination = first_dir.join(preset.filename);
    let original_embedding = current.embedding_model_file.clone();
    let error =
        ensure_preset_selection_unchanged(&current, &baseline, preset, &destination).unwrap_err();
    assert!(error.to_string().contains("Model settings changed"));
    assert_eq!(current.embedding_model_file, original_embedding);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn curated_model_download_verifies_atomically_and_selects_model_path() {
    let root = test_root("curated-download");
    let body = b"GGUF private fixture payload".to_vec();
    let digest = Box::leak(format!("{:x}", Sha256::digest(&body)).into_boxed_str());
    let preset = ModelPreset {
        id: "private-fixture",
        label: "Private fixture",
        purpose: ModelPurpose::Inference,
        engine: EngineKind::LlamaCpp,
        tier: ModelTier::Recommended,
        summary: "fixture",
        filename: "private-fixture.gguf",
        source_url: "https://example.invalid/private-fixture.gguf",
        expected_bytes: body.len() as u64,
        sha256: digest,
        min_budget_mb: None,
        folder: &[],
    };
    let (url, server) = fixture_model_response(body.clone()).await;
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let status = download_status(&preset);
    let cancellation = CancellationToken::new();
    let installed = download_or_verify_with_client(
        &preset,
        &url,
        &root,
        &client,
        &status,
        &cancellation,
        || Ok(()),
    )
    .await
    .unwrap();
    server.await.unwrap();
    assert_eq!(fs::read(&installed).unwrap(), body);
    assert_eq!(
        snapshot_status(&status).unwrap().phase,
        ModelDownloadPhase::Selecting
    );
    assert!(fs::read_dir(&root).unwrap().all(|entry| !entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .ends_with(".part")));

    let mut config = PivonConfig {
        model_file: "previous-model.gguf".into(),
        model_path: root.clone(),
        ..PivonConfig::default()
    };
    apply_selected_preset(&mut config, &preset, &installed).unwrap();
    assert_eq!(config.model_file, preset.filename);
    assert_eq!(config.resolve_model_path(), installed);

    let second_status = download_status(&preset);
    let reused = download_or_verify_with_client(
        &preset,
        &url,
        &root,
        &client,
        &second_status,
        &cancellation,
        || Ok(()),
    )
    .await
    .unwrap();
    assert_eq!(reused, installed);
    assert_eq!(fs::read(reused).unwrap(), body);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn offline_allows_verified_existing_preset_but_blocks_a_missing_preset() {
    let root = test_root("curated-offline");
    fs::create_dir_all(&root).unwrap();
    let body = b"GGUF offline fixture".to_vec();
    let digest = Box::leak(format!("{:x}", Sha256::digest(&body)).into_boxed_str());
    let preset = ModelPreset {
        id: "private-fixture-offline",
        label: "Private fixture offline",
        purpose: ModelPurpose::Inference,
        engine: EngineKind::LlamaCpp,
        tier: ModelTier::Recommended,
        summary: "fixture",
        filename: "offline-fixture.gguf",
        source_url: "https://example.invalid/offline-fixture.gguf",
        expected_bytes: body.len() as u64,
        sha256: digest,
        min_budget_mb: None,
        folder: &[],
    };
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    fs::write(root.join(preset.filename), &body).unwrap();
    let cancellation = CancellationToken::new();
    let existing_status = download_status(&preset);
    let verified = download_or_verify_with_client(
        &preset,
        preset.source_url,
        &root,
        &client,
        &existing_status,
        &cancellation,
        || {
            Err(anyhow!(
                "Model download is unavailable while internet is disabled"
            ))
        },
    )
    .await
    .unwrap();
    assert_eq!(fs::read(verified).unwrap(), body);
    assert_eq!(
        snapshot_status(&existing_status).unwrap().phase,
        ModelDownloadPhase::Selecting
    );

    fs::remove_file(root.join(preset.filename)).unwrap();
    let missing_root = root.join("missing-model-directory");
    let missing_status = download_status(&preset);
    let error = download_or_verify_with_client(
        &preset,
        preset.source_url,
        &missing_root,
        &client,
        &missing_status,
        &cancellation,
        || {
            Err(anyhow!(
                "Model download is unavailable while internet is disabled"
            ))
        },
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("internet is disabled"));
    assert!(
        !missing_root.exists(),
        "offline denial must not create a model directory"
    );
    assert!(!missing_root.join(preset.filename).exists());
    assert!(fs::read_dir(&root).unwrap().all(|entry| !entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .ends_with(".part")));
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn checksum_failure_removes_only_the_partial_and_existing_destination_is_preserved() {
    let root = test_root("curated-reject");
    let body = b"GGUF incorrect payload".to_vec();
    let preset = ModelPreset {
        id: "private-fixture-bad-hash",
        label: "Private fixture bad hash",
        purpose: ModelPurpose::Inference,
        engine: EngineKind::LlamaCpp,
        tier: ModelTier::Recommended,
        summary: "fixture",
        filename: "private-fixture.gguf",
        source_url: "https://example.invalid/private-fixture.gguf",
        expected_bytes: body.len() as u64,
        sha256: "0000000000000000000000000000000000000000000000000000000000000000",
        min_budget_mb: None,
        folder: &[],
    };
    let (url, server) = fixture_model_response(body).await;
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let status = download_status(&preset);
    let cancellation = CancellationToken::new();
    assert!(download_or_verify_with_client(
        &preset,
        &url,
        &root,
        &client,
        &status,
        &cancellation,
        || Ok(()),
    )
    .await
    .is_err());
    server.await.unwrap();
    assert!(!root.join(preset.filename).exists());
    assert!(fs::read_dir(&root).unwrap().all(|entry| !entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .ends_with(".part")));

    let destination = root.join(preset.filename);
    fs::write(&destination, b"preserve pre-existing user file").unwrap();
    let retry_status = download_status(&preset);
    assert!(download_or_verify_with_client(
        &preset,
        &url,
        &root,
        &client,
        &retry_status,
        &cancellation,
        || Ok(()),
    )
    .await
    .is_err());
    assert_eq!(
        fs::read(destination).unwrap(),
        b"preserve pre-existing user file"
    );
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn canceling_a_private_http_transfer_closes_and_removes_its_partial_file() {
    let root = test_root("curated-cancel");
    let expected_size = 128;
    let initial_body = b"GGUF partial bytes".to_vec();
    let preset = ModelPreset {
        id: "private-fixture-cancel",
        label: "Private fixture cancellation",
        purpose: ModelPurpose::Inference,
        engine: EngineKind::LlamaCpp,
        tier: ModelTier::Recommended,
        summary: "fixture",
        filename: "private-cancel.gguf",
        source_url: "https://example.invalid/private-cancel.gguf",
        expected_bytes: expected_size,
        sha256: "0000000000000000000000000000000000000000000000000000000000000000",
        min_budget_mb: None,
        folder: &[],
    };
    let (url, started, release, server) =
        fixture_stalling_model_response(expected_size as usize, initial_body.clone()).await;
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let status = download_status(&preset);
    let cancellation = CancellationToken::new();
    let download = tokio::spawn({
        let root = root.clone();
        let status = Arc::clone(&status);
        let cancellation = cancellation.clone();
        async move {
            download_or_verify_with_client(
                &preset,
                &url,
                &root,
                &client,
                &status,
                &cancellation,
                || Ok(()),
            )
            .await
        }
    });
    started.await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if snapshot_status(&status).unwrap().received_bytes >= initial_body.len() as u64 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the private fixture bytes should reach the staging file");
    cancellation.cancel();
    assert!(download.await.unwrap().is_err());
    let _ = release.send(());
    server.await.unwrap();
    assert!(fs::read_dir(&root).unwrap().all(|entry| !entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .ends_with(".part")));
    assert!(!root.join(preset.filename).exists());
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn revoking_network_policy_stops_a_stalled_transfer_and_keeps_the_partial() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let root = test_root("curated-policy-revocation");
    let expected_size = 128;
    let initial_body = b"GGUF policy fixture".to_vec();
    let preset = ModelPreset {
        id: "private-fixture-policy-revocation",
        label: "Private fixture policy revocation",
        purpose: ModelPurpose::Inference,
        engine: EngineKind::LlamaCpp,
        tier: ModelTier::Recommended,
        summary: "fixture",
        filename: "private-policy.gguf",
        source_url: "https://example.invalid/private-policy.gguf",
        expected_bytes: expected_size,
        sha256: "0000000000000000000000000000000000000000000000000000000000000000",
        min_budget_mb: None,
        folder: &[],
    };
    let (url, started, release, server) =
        fixture_stalling_model_response(expected_size as usize, initial_body.clone()).await;
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let status = download_status(&preset);
    let cancellation = CancellationToken::new();
    let allowed = Arc::new(AtomicBool::new(true));
    let download = tokio::spawn({
        let root = root.clone();
        let status = Arc::clone(&status);
        let cancellation = cancellation.clone();
        let allowed = Arc::clone(&allowed);
        async move {
            download_or_verify_with_client(
                &preset,
                &url,
                &root,
                &client,
                &status,
                &cancellation,
                move || {
                    if allowed.load(Ordering::Acquire) {
                        Ok(())
                    } else {
                        Err(anyhow!("internet policy was revoked"))
                    }
                },
            )
            .await
        }
    });
    started.await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if snapshot_status(&status).unwrap().received_bytes >= initial_body.len() as u64 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the private fixture bytes should reach the staging file");
    allowed.store(false, Ordering::Release);
    let error = tokio::time::timeout(Duration::from_secs(2), download)
        .await
        .expect("network policy revocation should stop a stalled body read")
        .unwrap()
        .unwrap_err();
    assert!(error.to_string().contains("internet policy was revoked"));
    let _ = release.send(());
    server.await.unwrap();
    let kept = fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|kind| kind == "part"))
        .expect("the next attempt continues the partial file");
    assert_eq!(fs::read(kept).unwrap(), b"GGUF policy fixture");
    assert!(!root.join(preset.filename).exists());
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn partial_cleanup_failure_is_reported_as_failed_without_claiming_removal() {
    let root = test_root("curated-cleanup-failure");
    fs::create_dir_all(&root).unwrap();
    let staging_path = root.join("fixture.gguf.operation.part");
    fs::create_dir(&staging_path).unwrap();

    let status = download_status(&MODEL_PRESETS[0]);
    let error = discard_partial(&staging_path, &status, anyhow!("model download canceled")).await;
    assert!(error.to_string().contains("could not confirm removal"));
    let snapshot = snapshot_status(&status).unwrap();
    assert_eq!(snapshot.phase, ModelDownloadPhase::Failed);
    let detail = snapshot.detail.unwrap();
    assert!(detail.contains("could not confirm removal"));
    assert!(!detail.contains("was removed"));
    assert!(staging_path.is_dir());

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn runtime_path_is_validated_and_other_settings_are_preserved() {
    let root = test_root("paths");
    let runtime = root.join("runtime").join("llama-server.exe");
    fs::create_dir_all(runtime.parent().unwrap()).unwrap();
    fs::write(&runtime, b"fixture").unwrap();

    let mut config = PivonConfig {
        internet_enabled: false,
        system_prompt: "preserve this prompt".into(),
        model_memory_budget_mb: Some(3210),
        model_file: "chat.gguf".into(),
        ..PivonConfig::default()
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert!(apply_runtime_path(&mut config, &runtime.to_string_lossy()).is_err());
        fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
    }
    apply_runtime_path(&mut config, &runtime.to_string_lossy()).unwrap();

    assert_eq!(config.server_path, runtime);
    assert_eq!(config.model_file, "chat.gguf");
    assert!(!config.internet_enabled);
    assert_eq!(config.system_prompt, "preserve this prompt");
    assert_eq!(config.model_memory_budget_mb, Some(3210));
    assert!(apply_runtime_path(&mut config, "relative/llama-server").is_err());
    assert!(apply_runtime_path(&mut config, "").is_err());
    assert_eq!(config.server_path, runtime);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn model_file_presence_is_distinct_from_running_backend_status() {
    let root = test_root("file-state");
    let model = root.join("model.gguf");
    write_gguf(&model);
    let status = gguf_status("model", "Model", &model, false);
    assert_eq!(status.installed, Some(true));
    assert_eq!(status.running, None);
    assert_eq!(status.ready, Some(true));

    fs::write(&model, b"not a GGUF").unwrap();
    let invalid = gguf_status("model", "Model", &model, false);
    assert_eq!(invalid.installed, Some(true));
    assert_eq!(invalid.ready, Some(false));
    assert_eq!(invalid.state, DependencyState::Failed);
    let _ = fs::remove_dir_all(root);
}

#[tokio::test]
async fn loopback_runtime_readiness_requires_the_configured_model_identity() {
    let root = test_root("probe");
    let expected_model = root.join("models").join("chat.gguf");
    write_gguf(&expected_model);

    let (url, server) = fixture_llama_server(&expected_model.to_string_lossy()).await;
    let client = Client::builder().timeout(PROBE_TIMEOUT).build().unwrap();
    let ready = probe_engine_server(
        &client,
        &url,
        EngineKind::LlamaCpp,
        Some(ExpectedModel::Path(&expected_model)),
    )
    .await;
    assert_eq!(ready.running, Some(true));
    assert!(ready.ready);
    assert_eq!(ready.state, DependencyState::Ready);
    server.await.unwrap();

    let wrong_directory_model = root.join("other-models").join("chat.gguf");
    let (url, server) = fixture_llama_server(&wrong_directory_model.to_string_lossy()).await;
    let mismatched = probe_engine_server(
        &client,
        &url,
        EngineKind::LlamaCpp,
        Some(ExpectedModel::Path(&expected_model)),
    )
    .await;
    assert_eq!(mismatched.running, Some(true));
    assert!(!mismatched.ready);
    assert_eq!(mismatched.model_match, Some(false));
    assert_eq!(mismatched.state, DependencyState::Failed);
    server.await.unwrap();
    let _ = fs::remove_dir_all(root);
}

#[test]
fn mcp_status_only_checks_configuration_and_executable_presence() {
    let root = test_root("mcp");
    fs::create_dir_all(&root).unwrap();
    let script = root.join("do-not-run.cmd");
    let marker = root.join("should-not-exist.txt");
    fs::write(
        &script,
        format!("@echo off\r\necho started > \"{}\"\r\n", marker.display()),
    )
    .unwrap();
    let config_path = root.join("mcp_servers.json");
    fs::write(
        &config_path,
        serde_json::json!({
            "mcpServers": {
                "fixture": { "command": script.to_string_lossy(), "args": [] }
            }
        })
        .to_string(),
    )
    .unwrap();

    let (status, programs) = inspect_mcp_path(&config_path, true);
    assert_eq!(status.state, DependencyState::BlockedOffline);
    assert_eq!(programs.len(), 1);
    assert_eq!(programs[0].state, DependencyState::BlockedOffline);
    assert_eq!(programs[0].installed, Some(true));
    assert_eq!(programs[0].running, None);
    assert_eq!(programs[0].ready, None);
    assert!(!marker.exists());

    let (invalid_status, _) = inspect_mcp_path(&root.join("missing.json"), false);
    assert_eq!(invalid_status.state, DependencyState::NotConfigured);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn path_validation_rejects_relative_wrong_type_and_parent_traversal() {
    assert!(validate_selected_path("models/model.gguf", "model", Some("gguf")).is_err());
    assert!(validate_selected_path("C:\\models\\model.bin", "model", Some("gguf")).is_err());
    #[cfg(windows)]
    assert!(validate_selected_path("C:\\models\\..\\model.gguf", "model", Some("gguf")).is_err());
}

#[test]
fn configured_model_identity_requires_one_unambiguous_match() {
    let expected = Path::new("C:/models/chat.gguf");
    assert!(model_id_matches("C:\\models\\chat.gguf", expected));
    assert!(!model_id_matches("chat.gguf", expected));
    assert!(!model_id_matches("C:/other/chat.gguf", expected));
    assert!(!model_id_matches("other.gguf", expected));
    assert_eq!(loopback_authority("127.0.0.1"), Some("127.0.0.1".into()));
    assert_eq!(loopback_authority("::1"), Some("[::1]".into()));
    assert_eq!(loopback_authority("192.168.1.1"), None);
}

async fn fixture_llama_server(model_id: &str) -> (String, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let model_id = model_id.to_string();
    let task = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            loop {
                let count = stream.read(&mut buffer).await.unwrap();
                if count == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..count]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            let request = String::from_utf8_lossy(&request);
            let body = if request.starts_with("GET /health ") {
                "{\"status\":\"ok\"}".to_string()
            } else {
                serde_json::json!({ "data": [{ "id": model_id }] }).to_string()
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        }
    });
    (format!("http://{address}"), task)
}

#[test]
fn curated_catalog_is_pinned_and_covers_each_managed_engine() {
    let mut ids = std::collections::HashSet::new();
    let hex = |value: &str| value.len() == 64 && value.chars().all(|c| c.is_ascii_hexdigit());
    for preset in MODEL_PRESETS {
        assert!(ids.insert(preset.id), "duplicate preset id {}", preset.id);
        assert!(preset.source_url.starts_with("https://huggingface.co/"));
        if preset.folder.is_empty() {
            assert!(hex(preset.sha256), "{} needs a SHA-256", preset.id);
            assert!(preset.filename.ends_with(".gguf"));
        } else {
            assert!(preset.sha256.is_empty());
            let total: u64 = preset.folder.iter().map(|file| file.bytes).sum();
            assert_eq!(total, preset.expected_bytes, "{} size total", preset.id);
            for file in preset.folder {
                assert!(
                    hex(file.sha256),
                    "{}/{} needs a SHA-256",
                    preset.id,
                    file.path
                );
                assert!(!file.path.contains('/') && !file.path.contains(".."));
            }
            // Weights come last, so a folder is never selectable before
            // its largest files are verified.
            let is_weights = |file: &FolderFile| {
                file.path.ends_with(".safetensors") || file.path.ends_with(".strata")
            };
            let first_weights = preset
                .folder
                .iter()
                .position(is_weights)
                .expect("a folder preset has weights");
            assert!(
                preset.folder[first_weights..].iter().all(is_weights),
                "{} lists weights before other files",
                preset.id
            );
        }
    }
    for engine in [
        EngineKind::LlamaCpp,
        EngineKind::BonsaiLlama,
        EngineKind::Omlx,
        EngineKind::Strata,
    ] {
        assert!(
            MODEL_PRESETS.iter().any(|preset| preset.engine == engine
                && preset.purpose == ModelPurpose::Inference
                && preset.tier == ModelTier::Recommended),
            "{engine:?} lacks a recommended Inference model"
        );
    }
}

#[tokio::test]
async fn folder_preset_resumes_from_verified_files_and_selects_after_the_last() {
    let root = test_root("curated-folder");
    let first = b"{\"config\":true}".to_vec();
    let weights = b"MLX private fixture weights".to_vec();
    let digest = |bytes: &[u8]| -> &'static str {
        Box::leak(format!("{:x}", Sha256::digest(bytes)).into_boxed_str())
    };
    let files: &'static [FolderFile] = Box::leak(
        vec![
            FolderFile {
                path: "config.json",
                bytes: first.len() as u64,
                sha256: digest(&first),
                url: None,
            },
            FolderFile {
                path: "fixture.gguf",
                bytes: weights.len() as u64,
                sha256: digest(&weights),
                url: None,
            },
        ]
        .into_boxed_slice(),
    );
    let (url, server) = fixture_model_response(weights.clone()).await;
    let base: &'static str = Box::leak(
        url.trim_end_matches("/fixture.gguf")
            .to_string()
            .into_boxed_str(),
    );
    let preset = ModelPreset {
        id: "private-folder",
        label: "Private folder",
        purpose: ModelPurpose::Inference,
        engine: EngineKind::Omlx,
        tier: ModelTier::Recommended,
        summary: "fixture",
        filename: "private-folder",
        source_url: base,
        expected_bytes: (first.len() + weights.len()) as u64,
        sha256: "",
        min_budget_mb: None,
        folder: files,
    };
    // A file left by an earlier, interrupted run is verified, not refetched.
    let folder = root.join("private-folder");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("config.json"), &first).unwrap();
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let status = download_status(&preset);
    let cancellation = CancellationToken::new();
    let installed =
        download_or_verify_folder(&preset, &root, &client, &status, &cancellation, || Ok(()))
            .await
            .unwrap();
    server.await.unwrap();
    assert_eq!(installed, folder);
    assert_eq!(fs::read(folder.join("fixture.gguf")).unwrap(), weights);
    let snapshot = snapshot_status(&status).unwrap();
    assert_eq!(snapshot.phase, ModelDownloadPhase::Selecting);
    assert_eq!(snapshot.label, "Private folder");

    // Fully present: verified again without any network access.
    let again = download_status(&preset);
    download_or_verify_folder(&preset, &root, &client, &again, &cancellation, || {
        bail!("network must not be used")
    })
    .await
    .unwrap();

    // A tampered file is preserved and the install is refused.
    fs::write(folder.join("config.json"), b"tampered").unwrap();
    let tampered = download_status(&preset);
    let error =
        download_or_verify_folder(&preset, &root, &client, &tampered, &cancellation, || Ok(()))
            .await
            .unwrap_err();
    assert!(error.to_string().contains("does not match"));
    assert_eq!(fs::read(folder.join("config.json")).unwrap(), b"tampered");
    fs::remove_dir_all(root).unwrap();
}

fn write_mlx_fixture(dir: &Path, model_type: &str, hidden_size: u32, layers: u32) {
    fs::create_dir_all(dir).unwrap();
    fs::write(
        dir.join("config.json"),
        serde_json::json!({
            "model_type": model_type,
            "hidden_size": hidden_size,
            "num_hidden_layers": layers,
        })
        .to_string(),
    )
    .unwrap();
    fs::write(dir.join("model.safetensors"), b"fixture").unwrap();
}

#[tokio::test]
async fn setup_loop_head_is_none_for_llamacpp_or_incompatible_model() {
    let root = test_root("loop-head-incompatible");
    let models_dir = root.join("models");
    let lfm3_mlx = models_dir.join("LFM3-1.7B-4bit");
    write_mlx_fixture(&lfm3_mlx, "lfm3", 2048, 24);
    let qwen_mlx = models_dir.join("Qwen3.5-4B-4bit");
    write_mlx_fixture(&qwen_mlx, "qwen3_5", 2560, 32);

    // LlamaCpp never surfaces curated Loop Heads in Setup.
    let mut llama_cfg = PivonConfig {
        data_dir: root.join("data"),
        model_path: models_dir.clone(),
        model_file: "LFM3-1.7B-4bit".to_string(),
        ..PivonConfig::default()
    };
    llama_cfg.engine.kind = EngineKind::LlamaCpp;
    assert!(compatible_loop_head_for_setup(&llama_cfg).is_none());

    let applied = apply_setup_loop_head_with(
        &llama_cfg,
        true,
        |_| async { bail!("download must not run for unsupported engine") },
        |_, _, _| async { bail!("persist must not run for unsupported engine") },
    )
    .await
    .unwrap();
    assert!(applied.is_none());

    // Incompatible model family on oMLX also stays uncluttered.
    let mut qwen_cfg = llama_cfg;
    qwen_cfg.engine.kind = EngineKind::Omlx;
    qwen_cfg.model_file = "Qwen3.5-4B-4bit".to_string();
    assert!(compatible_loop_head_for_setup(&qwen_cfg).is_none());

    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn setup_loop_head_surfaces_compatible_lfm3_mlx_and_applies_options() {
    if !EngineKind::Omlx.available_on_this_platform() {
        return;
    }

    let root = test_root("loop-head-omlx");
    let models_dir = root.join("models");
    let lfm3_mlx = models_dir.join("LFM3-1.7B-4bit");
    write_mlx_fixture(&lfm3_mlx, "lfm3", 2048, 24);

    let mut cfg = PivonConfig {
        data_dir: root.join("data"),
        model_path: models_dir,
        model_file: "LFM3-1.7B-4bit".to_string(),
        ..PivonConfig::default()
    };
    cfg.engine.kind = EngineKind::Omlx;

    let dto = compatible_loop_head_for_setup(&cfg).expect("LFM3-1.7B MLX on oMLX should match");
    assert_eq!(dto.id, "lfm3-1.7b-loophead-preview");
    assert_eq!(dto.recommended_loops, 2);
    assert_eq!(dto.recommended_depth_label, "2×");
    assert!(!dto.installed);
    assert!(!dto.verified);
    assert!(!dto.default_enabled);

    // Opting out when not installed/attached is a clean no-op.
    let skipped = apply_setup_loop_head_with(
        &cfg,
        false,
        |_| async { bail!("download must not run when opted out") },
        |_, _, _| async { bail!("persist must not run when opted out") },
    )
    .await
    .unwrap();
    assert!(skipped.is_none());

    // Opting in downloads/verifies and persists Balanced (2x) depth.
    let downloaded_id = Arc::new(Mutex::new(None));
    let persisted = Arc::new(Mutex::new(None));
    let dl_ref = Arc::clone(&downloaded_id);
    let persist_ref = Arc::clone(&persisted);
    let applied = apply_setup_loop_head_with(
        &cfg,
        true,
        move |id| async move {
            *dl_ref.lock().unwrap() = Some(id);
            Ok(())
        },
        move |model_file, loop_head_id, depth| async move {
            *persist_ref.lock().unwrap() = Some((model_file, loop_head_id, depth));
            Ok(())
        },
    )
    .await
    .unwrap()
    .expect("opting in should persist ModelLoopHeadConfig");

    assert_eq!(
        downloaded_id.lock().unwrap().as_deref(),
        Some("lfm3-1.7b-loophead-preview")
    );
    assert_eq!(
        persisted.lock().unwrap().as_ref(),
        Some(&(
            "LFM3-1.7B-4bit".to_string(),
            Some("lfm3-1.7b-loophead-preview".to_string()),
            pivon_core::loop_heads::LoopDepth::Balanced
        ))
    );
    assert_eq!(
        applied.loop_head_id.as_deref(),
        Some("lfm3-1.7b-loophead-preview")
    );
    assert_eq!(applied.depth, pivon_core::loop_heads::LoopDepth::Balanced);

    fs::remove_dir_all(root).unwrap();
}
