//! Non-starting first-run dependency checks and setup path persistence.

use anyhow::{bail, Context, Result};
use pivon_core::config::PivonConfig;
use pivon_mcp_client::McpServersConfig;
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use std::env;
use std::ffi::OsStr;
use std::io::Read;
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use pivon_core::engines::EngineKind;
pub(super) const PROBE_TIMEOUT: Duration = Duration::from_millis(450);
const MODEL_RESPONSE_LIMIT: usize = 64 * 1024;

/// Stable state vocabulary used by the setup UI and other frontends.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DependencyState {
    NotConfigured,
    Missing,
    Installed,
    Stopped,
    Starting,
    Running,
    Ready,
    Failed,
    BlockedOffline,
    Unknown,
}

/// A dependency observation. `None` means that setup did not make that
/// observation; a missing observation is never represented as `false`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DependencyStatusDto {
    pub id: String,
    pub label: String,
    pub state: DependencyState,
    pub configured: bool,
    pub configured_path: Option<String>,
    pub installed: Option<bool>,
    pub running: Option<bool>,
    pub ready: Option<bool>,
    pub optional: bool,
    pub detail: Option<String>,
}

/// Current setup status, with file installation separated from live service
/// readiness. Reading this DTO never starts an inference, embedding, search,
/// or MCP process.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SetupStatusDto {
    /// Engine serving the chat model; older clients may omit it.
    #[serde(default)]
    pub engine_kind: pivon_core::engines::EngineKind,
    #[serde(default)]
    pub embedding_engine_kind: pivon_core::engines::EngineKind,
    pub offline_mode: bool,
    pub local_chat_ready: bool,
    pub rag_dependencies_ready: bool,
    pub inference_runtime: DependencyStatusDto,
    pub inference_model: DependencyStatusDto,
    pub cpu_embedding_model: DependencyStatusDto,
    pub cpu_embedding_backend: DependencyStatusDto,
    pub searxng: DependencyStatusDto,
    pub mcp_config: DependencyStatusDto,
    pub mcp_programs: Vec<DependencyStatusDto>,
}

/// Read current setup status without initializing runtime services or starting
/// their lazy child processes.
pub async fn get_setup_status() -> Result<SetupStatusDto> {
    let config = crate::settings::get_config();
    get_setup_status_for(&config).await
}

/// Validate and persist the llama-server path, preserving every other setting.
/// Model paths are saved through `engine_setup`, which checks compatibility.
/// A missing file may be saved so the status view can explain the problem.
pub async fn save_inference_runtime_path(path: String) -> Result<SetupStatusDto> {
    let config = crate::settings::update_config(|config| apply_runtime_path(config, &path))?;
    get_setup_status_for(&config).await
}

pub(super) fn apply_runtime_path(config: &mut PivonConfig, path: &str) -> Result<()> {
    config.server_path = validate_selected_path(path, "llama-server executable", None)?;
    Ok(())
}

pub(super) async fn get_setup_status_for(config: &PivonConfig) -> Result<SetupStatusDto> {
    let client = Client::builder()
        .timeout(PROBE_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("could not create bounded setup status client")?;

    let inference_model_path = config.resolve_model_path();
    let embedding_model_path = config.resolve_embedding_model_path();
    if config.engine.kind != EngineKind::LlamaCpp
        || config.engine.embedding_kind != EngineKind::LlamaCpp
    {
        return engine_setup_status_for(config, &client).await;
    }
    let inference_model = gguf_status(
        "inference_model",
        "Inference model file",
        &inference_model_path,
        false,
    );
    let cpu_embedding_model = gguf_status(
        "cpu_embedding_model",
        "CPU embedding model file",
        &embedding_model_path,
        true,
    );
    let runtime_path = config.resolve_server_path();
    let runtime_file = file_status(
        "inference_runtime",
        "llama-server executable",
        &runtime_path,
        false,
        None,
    );
    let runtime_available = runtime_file.installed == Some(true);

    let host = loopback_authority(&config.server_host);
    let inference_probe = if let Some(host) = host.as_deref() {
        let url = format!("http://{host}:{}", config.server_port);
        probe_llama_server(&client, &url, &inference_model_path).await
    } else {
        RuntimeProbe::unknown(if config.internet_enabled {
            format!(
                "Setup status only probes loopback inference endpoints; '{}' was not contacted.",
                config.server_host
            )
        } else {
            format!(
                "Offline mode blocks the configured non-loopback inference endpoint '{}'.",
                config.server_host
            )
        })
    };
    let inference_runtime = runtime_status(runtime_file, inference_probe.clone());
    let inference_model = apply_model_probe(inference_model, &inference_probe);

    let embedding_selection = pivon_core::runtime::resolve_embedding_backend(config);
    let (cpu_embedding_backend, cpu_embedding_model, rag_dependencies_ready) =
        match &embedding_selection {
            pivon_core::runtime::EmbeddingBackendSelection::OnnxMiniLm { dir } => {
                let path_str = Some(dir.to_string_lossy().into_owned());
                let backend = owned_status(OwnedStatus {
                    id: "cpu_embedding_backend",
                    label: "In-process ONNX MiniLM embedder",
                    state: DependencyState::Ready,
                    configured: true,
                    configured_path: path_str.clone(),
                    installed: Some(true),
                    running: Some(false),
                    ready: Some(true),
                    optional: true,
                    detail: Some(
                        "In-process ONNX MiniLM embeddings are installed and load on demand."
                            .to_string(),
                    ),
                });
                let model = owned_status(OwnedStatus {
                    id: "cpu_embedding_model",
                    label: "CPU embedding model",
                    state: DependencyState::Ready,
                    configured: true,
                    configured_path: path_str,
                    installed: Some(true),
                    running: None,
                    ready: Some(true),
                    optional: true,
                    detail: Some("Using in-process ONNX MiniLM weights.".to_string()),
                });
                (backend, model, true)
            }
            _ => {
                let embedding_url = format!("http://127.0.0.1:{}", config.embedding_server_port);
                let embedding_probe =
                    probe_llama_server(&client, &embedding_url, &embedding_model_path).await;
                let embedding_probe = explain_lazy_embedding_probe(
                    embedding_probe,
                    runtime_available,
                    cpu_embedding_model.ready == Some(true),
                );
                let embedding_runtime_file = file_status(
                    "cpu_embedding_backend",
                    "CPU embedding backend",
                    &runtime_path,
                    true,
                    None,
                );
                let backend = runtime_status(embedding_runtime_file, embedding_probe.clone());
                let model = apply_model_probe(cpu_embedding_model, &embedding_probe);
                let ready = model.ready == Some(true)
                    && runtime_available
                    && (embedding_probe.running != Some(true) || embedding_probe.ready);
                (backend, model, ready)
            }
        };

    let offline_mode = !config.internet_enabled;
    let searxng_owner = crate::searxng::status().await;
    let searxng = managed_searxng_dependency(searxng_owner, offline_mode);

    let (mcp_config, mcp_programs) = inspect_mcp(config, offline_mode);
    let inference_file_ready = inference_model.ready == Some(true);
    let endpoint_compatible = inference_probe.running != Some(true) || inference_probe.ready;
    let local_chat_ready = inference_file_ready && runtime_available && endpoint_compatible;

    Ok(SetupStatusDto {
        engine_kind: config.engine.kind,
        embedding_engine_kind: config.engine.embedding_kind,
        offline_mode,
        local_chat_ready,
        rag_dependencies_ready,
        inference_runtime,
        inference_model,
        cpu_embedding_model,
        cpu_embedding_backend,
        searxng,
        mcp_config,
        mcp_programs,
    })
}

/// Setup status when either role uses an engine other than llama.cpp.
/// Like the llama path, this never starts an engine.
pub(super) async fn engine_setup_status_for(
    config: &PivonConfig,
    client: &Client,
) -> Result<SetupStatusDto> {
    use pivon_core::engines::{
        check_embedding_sharing, check_model, find_omlx_executable, EngineKind, ModelRole,
    };
    let engine = config.engine.kind;
    let embedding_engine = config.engine.embedding_kind;
    let chat_path = config.resolve_model_path();
    let embedding_path = config.resolve_embedding_model_path();
    let host = loopback_authority(&config.server_host);
    let base_url = host
        .as_deref()
        .map(|host| format!("http://{host}:{}", config.server_port));

    // Chat runtime
    let mut inference_runtime = match engine {
        EngineKind::Omlx => match find_omlx_executable(config.engine.omlx_executable.as_deref()) {
            Some(path) => file_status("inference_runtime", "oMLX engine", &path, false, None),
            None => owned_status(OwnedStatus {
                id: "inference_runtime",
                label: "oMLX engine",
                state: DependencyState::Missing,
                configured: true,
                configured_path: None,
                installed: Some(false),
                running: None,
                ready: Some(false),
                optional: false,
                detail: Some("oMLX is not installed. Install it from the engine section.".into()),
            }),
        },
        EngineKind::OpenaiCompatible => owned_status(OwnedStatus {
            id: "inference_runtime",
            label: "External OpenAI-compatible server",
            state: DependencyState::Unknown,
            configured: true,
            configured_path: base_url.clone(),
            installed: None,
            running: None,
            ready: None,
            optional: false,
            detail: Some("Pivon never starts or stops this server.".into()),
        }),
        EngineKind::LlamaCpp => file_status(
            "inference_runtime",
            "llama-server executable",
            &config.resolve_server_path(),
            false,
            None,
        ),
    };
    let runtime_available = match engine {
        EngineKind::OpenaiCompatible => true,
        _ => inference_runtime.installed == Some(true),
    };

    // Chat model
    let chat_issue = check_model(ModelRole::Chat, engine, embedding_engine, &chat_path);
    let mut inference_model = model_selection_status(
        "inference_model",
        "Chat model",
        &chat_path,
        false,
        chat_issue.as_ref().map(ToString::to_string),
        engine,
    );

    // Live probe of the chat server (never starts it).
    let mut chat_running = None;
    if let Some(base_url) = &base_url {
        let expected = (engine != EngineKind::LlamaCpp).then(|| config.model_file.clone());
        let probe = probe_engine_server(client, base_url, engine, expected.as_deref()).await;
        chat_running = probe.running;
        inference_runtime = runtime_status(inference_runtime, probe.clone());
        inference_model = apply_model_probe(inference_model, &probe);
    }
    let chat_ready = chat_issue.is_none()
        && runtime_available
        && (engine == EngineKind::OpenaiCompatible || inference_model.ready == Some(true))
        && chat_running.is_none_or(|running| !running || inference_runtime.ready == Some(true));

    // Embeddings
    let embedding_selection = pivon_core::runtime::resolve_embedding_backend(config);
    let (cpu_embedding_model, cpu_embedding_backend, rag_dependencies_ready) =
        match &embedding_selection {
            pivon_core::runtime::EmbeddingBackendSelection::OnnxMiniLm { dir } => {
                let path_str = Some(dir.to_string_lossy().into_owned());
                let model = owned_status(OwnedStatus {
                    id: "cpu_embedding_model",
                    label: "Embedding model",
                    state: DependencyState::Ready,
                    configured: true,
                    configured_path: path_str.clone(),
                    installed: Some(true),
                    running: None,
                    ready: Some(true),
                    optional: true,
                    detail: Some("Using in-process ONNX MiniLM weights.".to_string()),
                });
                let backend = owned_status(OwnedStatus {
                    id: "cpu_embedding_backend",
                    label: "In-process ONNX MiniLM embedder",
                    state: DependencyState::Ready,
                    configured: true,
                    configured_path: path_str,
                    installed: Some(true),
                    running: Some(false),
                    ready: Some(true),
                    optional: true,
                    detail: Some(
                        "In-process ONNX MiniLM embeddings are installed and load on demand."
                            .to_string(),
                    ),
                });
                (model, backend, true)
            }
            _ => {
                let embedding_issue = check_model(
                    ModelRole::Embedding,
                    embedding_engine,
                    engine,
                    &embedding_path,
                )
                .or_else(|| check_embedding_sharing(&config.engine, &chat_path, &embedding_path));
                let cpu_embedding_model = model_selection_status(
                    "cpu_embedding_model",
                    "Embedding model",
                    &embedding_path,
                    true,
                    embedding_issue.as_ref().map(ToString::to_string),
                    embedding_engine,
                );
                let cpu_embedding_backend = if embedding_engine == EngineKind::LlamaCpp {
                    let runtime_path = config.resolve_server_path();
                    let mut backend = file_status(
                        "cpu_embedding_backend",
                        "CPU embedding backend",
                        &runtime_path,
                        true,
                        None,
                    );
                    backend.detail = Some(
                        "Embeddings run on a managed CPU llama-server that starts when indexing or searching."
                            .into(),
                    );
                    backend
                } else {
                    owned_status(OwnedStatus {
                        id: "cpu_embedding_backend",
                        label: "Embedding backend",
                        state: if embedding_issue.is_some() {
                            DependencyState::Failed
                        } else {
                            DependencyState::Stopped
                        },
                        configured: true,
                        configured_path: base_url.clone(),
                        installed: None,
                        running: chat_running,
                        ready: Some(embedding_issue.is_none()),
                        optional: true,
                        detail: Some(match &embedding_issue {
                            Some(issue) => issue.to_string(),
                            None => format!(
                                "Embeddings share the {} chat server and start with it.",
                                embedding_engine.display_name()
                            ),
                        }),
                    })
                };
                let ready = match &embedding_selection {
                    pivon_core::runtime::EmbeddingBackendSelection::ManagedLlamaCpp {
                        issue,
                        ..
                    } => {
                        issue.is_none()
                            && embedding_issue.is_none()
                            && cpu_embedding_model.ready == Some(true)
                            && cpu_embedding_backend.ready != Some(false)
                            && cpu_embedding_backend.installed == Some(true)
                    }
                    pivon_core::runtime::EmbeddingBackendSelection::SharedChatServer {
                        issue,
                        ..
                    } => {
                        issue.is_none()
                            && embedding_issue.is_none()
                            && cpu_embedding_model.ready == Some(true)
                            && cpu_embedding_backend.ready != Some(false)
                    }
                    pivon_core::runtime::EmbeddingBackendSelection::OnnxMiniLm { .. } => true,
                };
                (cpu_embedding_model, cpu_embedding_backend, ready)
            }
        };

    let offline_mode = !config.internet_enabled;
    let searxng = managed_searxng_dependency(crate::searxng::status().await, offline_mode);
    let (mcp_config, mcp_programs) = inspect_mcp(config, offline_mode);
    Ok(SetupStatusDto {
        engine_kind: engine,
        embedding_engine_kind: embedding_engine,
        offline_mode,
        local_chat_ready: chat_ready,
        rag_dependencies_ready,
        inference_runtime,
        inference_model,
        cpu_embedding_model,
        cpu_embedding_backend,
        searxng,
        mcp_config,
        mcp_programs,
    })
}

/// Status of a selected model file or folder for its engine.
pub(super) fn model_selection_status(
    id: &str,
    label: &str,
    path: &Path,
    optional: bool,
    issue: Option<String>,
    engine: pivon_core::engines::EngineKind,
) -> DependencyStatusDto {
    use pivon_core::engines::{detect_model_format, EngineKind, ModelFormat};
    if engine == EngineKind::OpenaiCompatible {
        return owned_status(OwnedStatus {
            id,
            label,
            state: DependencyState::Unknown,
            configured: true,
            configured_path: path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned()),
            installed: None,
            running: None,
            ready: None,
            optional,
            detail: Some("The external server provides this model.".into()),
        });
    }
    if engine == EngineKind::LlamaCpp && issue.is_none() {
        return gguf_status(id, label, path, optional);
    }
    let format = detect_model_format(path);
    let installed = path.exists();
    let ready = issue.is_none() && matches!(format, Ok(ModelFormat::Mlx | ModelFormat::Gguf));
    owned_status(OwnedStatus {
        id,
        label,
        state: if ready {
            DependencyState::Installed
        } else if installed {
            DependencyState::Failed
        } else {
            DependencyState::Missing
        },
        configured: true,
        configured_path: Some(path.display().to_string()),
        installed: Some(installed),
        running: None,
        ready: Some(ready),
        optional,
        detail: Some(match (issue, format) {
            (Some(issue), _) => issue,
            (None, Ok(format)) => format!(
                "{} model found; it is not loaded by this status check.",
                format.display_name()
            ),
            (None, Err(error)) => error.to_string(),
        }),
    })
}

/// Probe a running engine without starting it. llama.cpp keeps the
/// path-identity check; other engines are matched by model ID, with the
/// managed API key for engines Pivon starts.
async fn probe_engine_server(
    client: &Client,
    base_url: &str,
    engine: pivon_core::engines::EngineKind,
    expected_model_id: Option<&str>,
) -> RuntimeProbe {
    let request = |path: &str| {
        let builder = client.get(format!("{base_url}{path}"));
        if engine.is_managed() {
            builder.bearer_auth(pivon_core::process::managed_engine_api_key())
        } else {
            builder
        }
    };
    let healthy = matches!(
        request(engine.health_path()).send().await,
        Ok(response) if response.status().is_success()
    );
    if !healthy {
        return RuntimeProbe {
            running: Some(false),
            ready: false,
            state: DependencyState::Stopped,
            detail: Some(format!(
                "{} is not running; it starts when chat needs it.",
                engine.display_name()
            )),
            model_match: None,
        };
    }
    let Some(expected) = expected_model_id else {
        return RuntimeProbe {
            running: Some(true),
            ready: true,
            state: DependencyState::Ready,
            detail: None,
            model_match: None,
        };
    };
    let mut response = match request("/v1/models").send().await {
        Ok(response) if response.status().is_success() => response,
        Ok(response) => {
            return RuntimeProbe {
                running: Some(true),
                ready: false,
                state: DependencyState::Failed,
                detail: Some(format!(
                    "The server is running, but /v1/models returned HTTP {}. It may be another program on this port.",
                    response.status()
                )),
                model_match: Some(false),
            }
        }
        Err(error) => {
            return RuntimeProbe {
                running: Some(true),
                ready: false,
                state: DependencyState::Failed,
                detail: Some(format!("/v1/models failed: {error}")),
                model_match: Some(false),
            }
        }
    };
    let matches = read_bounded_body(&mut response, MODEL_RESPONSE_LIMIT)
        .await
        .ok()
        .and_then(|body| serde_json::from_slice::<serde_json::Value>(&body).ok())
        .and_then(|value| value.get("data").and_then(|data| data.as_array()).cloned())
        .is_some_and(|models| {
            models
                .iter()
                .any(|model| model.get("id").and_then(|id| id.as_str()) == Some(expected))
        });
    RuntimeProbe {
        running: Some(true),
        ready: matches,
        state: if matches {
            DependencyState::Ready
        } else {
            DependencyState::Failed
        },
        detail: (!matches).then(|| format!("The running server does not list model '{expected}'.")),
        model_match: Some(matches),
    }
}

pub(super) fn managed_searxng_dependency(
    status: pivon_core::searxng::SearxngStatus,
    offline: bool,
) -> DependencyStatusDto {
    use pivon_core::searxng::SearxngState;

    let state = if offline {
        DependencyState::BlockedOffline
    } else {
        match status.state {
            SearxngState::Stopped if status.installed => DependencyState::Installed,
            SearxngState::Stopped => DependencyState::Stopped,
            SearxngState::Starting => DependencyState::Starting,
            SearxngState::Ready => DependencyState::Ready,
            SearxngState::Failed | SearxngState::Conflict => DependencyState::Failed,
            SearxngState::MissingRuntime => DependencyState::Missing,
            SearxngState::BlockedOffline => DependencyState::BlockedOffline,
        }
    };
    let detail = if offline {
        match status.running {
            Some(true) => "Search is blocked by offline mode. The managed SearXNG process is still running; process state is reported separately.".to_string(),
            Some(false) => "Search is blocked by offline mode. The managed SearXNG process is not running.".to_string(),
            None => "Search is blocked by offline mode. The managed SearXNG process state is unavailable.".to_string(),
        }
    } else {
        status.detail.unwrap_or_else(|| match status.state {
            SearxngState::Stopped if status.installed => {
                "The bundled SearXNG runtime is installed and will start with the application."
                    .into()
            }
            SearxngState::Stopped => "The bundled SearXNG runtime has not been started.".into(),
            _ => "Managed SearXNG status is unavailable.".into(),
        })
    };
    dependency(DependencyInput {
        id: "searxng",
        label: "Bundled SearXNG search",
        state,
        configured: true,
        configured_path: Some(&status.endpoint),
        installed: Some(status.installed),
        running: status.running,
        ready: if offline { Some(false) } else { status.ready },
        optional: true,
        detail: Some(&detail),
    })
}

#[derive(Clone)]
pub(super) struct RuntimeProbe {
    pub(super) running: Option<bool>,
    pub(super) ready: bool,
    pub(super) state: DependencyState,
    pub(super) detail: Option<String>,
    pub(super) model_match: Option<bool>,
}

impl RuntimeProbe {
    fn unknown(detail: String) -> Self {
        Self {
            running: None,
            ready: false,
            state: DependencyState::Unknown,
            detail: Some(detail),
            model_match: None,
        }
    }
}

pub(super) async fn probe_llama_server(
    client: &Client,
    base_url: &str,
    expected_model: &Path,
) -> RuntimeProbe {
    let health = match client
        .get(format!("{base_url}/health"))
        .bearer_auth(pivon_core::process::managed_engine_api_key())
        .send()
        .await
    {
        Ok(response) if response.status().is_success() => response,
        Ok(response) if response.status() == StatusCode::SERVICE_UNAVAILABLE => {
            return RuntimeProbe {
                running: Some(true),
                ready: false,
                state: DependencyState::Starting,
                detail: Some("The loopback server is starting or still loading a model.".into()),
                model_match: None,
            };
        }
        Ok(response) => {
            return RuntimeProbe::unknown(format!(
                "Loopback endpoint returned HTTP {} for /health; no model was loaded.",
                response.status()
            ));
        }
        Err(error) if error.is_connect() => {
            return RuntimeProbe {
                running: Some(false),
                ready: false,
                state: DependencyState::Stopped,
                detail: Some(
                    "No llama-server health endpoint is listening; it starts when needed.".into(),
                ),
                model_match: None,
            };
        }
        Err(error) if error.is_timeout() => {
            return RuntimeProbe::unknown(format!(
                "The loopback server health endpoint did not respond before the setup probe timed out: {error}"
            ));
        }
        Err(error) => {
            return RuntimeProbe::unknown(format!(
                "Could not confirm the loopback server health endpoint: {error}"
            ));
        }
    };
    drop(health);

    let mut response = match client
        .get(format!("{base_url}/v1/models"))
        .bearer_auth(pivon_core::process::managed_engine_api_key())
        .send()
        .await
    {
        Ok(response) => response,
        Err(error) => {
            return RuntimeProbe {
                running: Some(true),
                ready: false,
                state: DependencyState::Failed,
                detail: Some(format!(
                    "The health endpoint responded, but /v1/models failed: {error}"
                )),
                model_match: Some(false),
            };
        }
    };
    if !response.status().is_success() {
        return RuntimeProbe {
            running: Some(true),
            ready: false,
            state: DependencyState::Failed,
            detail: Some(format!(
                "The health endpoint responded, but /v1/models returned HTTP {}.",
                response.status()
            )),
            model_match: Some(false),
        };
    }
    let body = match read_bounded_body(&mut response, MODEL_RESPONSE_LIMIT).await {
        Ok(body) => body,
        Err(error) => {
            return RuntimeProbe {
                running: Some(true),
                ready: false,
                state: DependencyState::Failed,
                detail: Some(format!(
                    "Could not read a bounded /v1/models response: {error}"
                )),
                model_match: Some(false),
            };
        }
    };
    let value: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(error) => {
            return RuntimeProbe {
                running: Some(true),
                ready: false,
                state: DependencyState::Failed,
                detail: Some(format!("/v1/models returned invalid JSON: {error}")),
                model_match: Some(false),
            };
        }
    };
    let models = value.get("data").and_then(serde_json::Value::as_array);
    let matching: Vec<&str> = models
        .into_iter()
        .flatten()
        .filter_map(|model| model.get("id").and_then(serde_json::Value::as_str))
        .filter(|id| model_id_matches(id, expected_model))
        .collect();
    if matching.len() == 1 {
        RuntimeProbe {
            running: Some(true),
            ready: true,
            state: DependencyState::Ready,
            detail: Some(format!(
                "Loopback health and configured model identity confirmed ({}).",
                matching[0]
            )),
            model_match: Some(true),
        }
    } else {
        let reason = if models.is_none() {
            "The server responded, but /v1/models did not contain a model list.".to_string()
        } else if matching.is_empty() {
            format!(
                "The server is running, but /v1/models does not identify the configured model '{}'.",
                expected_model.display()
            )
        } else {
            "The server returned multiple entries matching the configured model, so its identity is ambiguous.".to_string()
        };
        RuntimeProbe {
            running: Some(true),
            ready: false,
            state: DependencyState::Failed,
            detail: Some(reason),
            model_match: Some(false),
        }
    }
}

async fn read_bounded_body(response: &mut reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        bail!("response exceeds the {} byte setup probe limit", limit);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .context("failed while reading response")?
    {
        if body.len().saturating_add(chunk.len()) > limit {
            bail!("response exceeds the {} byte setup probe limit", limit);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

pub(super) fn model_id_matches(id: &str, configured_path: &Path) -> bool {
    normalized_path(Path::new(id)) == normalized_path(configured_path)
}

fn normalized_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .trim_start_matches("//?/")
        .to_ascii_lowercase()
}

fn apply_model_probe(mut model: DependencyStatusDto, probe: &RuntimeProbe) -> DependencyStatusDto {
    if let Some(matches) = probe.model_match {
        if !matches {
            model.ready = Some(false);
            model.detail = Some(format!(
                "{} The configured model file is not the unambiguous model served by the loopback backend.",
                probe.detail.as_deref().unwrap_or("The active model could not be confirmed.")
            ));
        }
    }
    model
}

fn runtime_status(mut runtime: DependencyStatusDto, probe: RuntimeProbe) -> DependencyStatusDto {
    runtime.running = probe.running;
    runtime.ready = Some(probe.ready);
    runtime.state = match (probe.state, runtime.installed) {
        (DependencyState::Stopped, Some(false)) => DependencyState::Missing,
        (DependencyState::Stopped, _) => DependencyState::Stopped,
        (DependencyState::Unknown, _) => DependencyState::Unknown,
        (state, _) => state,
    };
    if probe.detail.is_some() {
        runtime.detail = probe.detail;
    }
    runtime
}

pub(super) fn explain_lazy_embedding_probe(
    mut probe: RuntimeProbe,
    runtime_installed: bool,
    model_ready: bool,
) -> RuntimeProbe {
    if !(runtime_installed && model_ready) || probe.ready {
        return probe;
    }

    let lifecycle = "Pivon starts its managed CPU embedding backend automatically when indexing or semantic search first needs embeddings; setup status does not start it.";
    match probe.state {
        DependencyState::Stopped => {
            probe.detail = Some(format!(
                "No embedding server is listening at the configured loopback endpoint. {lifecycle}"
            ));
        }
        DependencyState::Unknown => {
            let detail = probe
                .detail
                .take()
                .unwrap_or_else(|| "The embedding endpoint could not be confirmed.".to_string());
            probe.detail = Some(format!("{detail} {lifecycle}"));
        }
        _ => {}
    }
    probe
}

fn inspect_mcp(
    config: &PivonConfig,
    offline: bool,
) -> (DependencyStatusDto, Vec<DependencyStatusDto>) {
    let path = pivon_core::mcp::configured_mcp_path(config);
    inspect_mcp_path(&path, offline)
}

pub(super) fn inspect_mcp_path(
    path: &Path,
    offline: bool,
) -> (DependencyStatusDto, Vec<DependencyStatusDto>) {
    if !path.exists() {
        return (
            dependency(DependencyInput {
                id: "mcp_config",
                label: "Optional MCP configuration",
                state: DependencyState::NotConfigured,
                configured: false,
                configured_path: Some(&path.to_string_lossy()),
                installed: Some(false),
                running: None,
                ready: None,
                optional: true,
                detail: Some("No MCP server configuration file was found."),
            }),
            Vec::new(),
        );
    }
    let configured = match McpServersConfig::load(path) {
        Ok(configured) => configured,
        Err(error) => {
            return (
                dependency(DependencyInput {
                    id: "mcp_config",
                    label: "Optional MCP configuration",
                    state: DependencyState::Failed,
                    configured: true,
                    configured_path: Some(&path.to_string_lossy()),
                    installed: Some(true),
                    running: None,
                    ready: Some(false),
                    optional: true,
                    detail: Some(&format!("MCP configuration could not be read: {error}")),
                }),
                Vec::new(),
            );
        }
    };
    let mut servers: Vec<_> = configured.mcp_servers.into_iter().collect();
    servers.sort_by(|left, right| left.0.cmp(&right.0));
    let config_state = if offline && !servers.is_empty() {
        DependencyState::BlockedOffline
    } else {
        DependencyState::Installed
    };
    let mcp_config = dependency(DependencyInput {
        id: "mcp_config",
        label: "Optional MCP configuration",
        state: config_state,
        configured: true,
        configured_path: Some(&path.to_string_lossy()),
        installed: Some(true),
        running: None,
        ready: Some(!offline || servers.is_empty()),
        optional: true,
        detail: Some(if offline && !servers.is_empty() {
            "Configuration is valid, but configured MCP programs are blocked while offline."
        } else if servers.is_empty() {
            "Configuration is valid and contains no MCP programs."
        } else {
            "Configuration is valid. Status inspection does not launch MCP programs."
        }),
    });
    let programs = servers
        .into_iter()
        .map(|(name, entry)| {
            let found = find_program(&entry.command, entry.cwd.as_deref());
            let state = if offline {
                DependencyState::BlockedOffline
            } else if found.is_some() {
                DependencyState::Installed
            } else {
                DependencyState::Missing
            };
            let detail = if offline {
                format!(
                    "MCP program '{}' was not started because offline mode blocks external stdio processes. Executable {}.",
                    name,
                    if found.is_some() { "was found" } else { "was not found" }
                )
            } else if let Some(path) = found.as_deref() {
                format!(
                    "Executable found at {}. Status inspection does not launch stdio programs or report their running state.",
                    path.display()
                )
            } else {
                format!(
                    "Executable '{}' was not found on PATH or at its configured path.",
                    entry.command
                )
            };
            dependency(DependencyInput {
                id: &format!("mcp:{name}"),
                label: &format!("MCP program: {name}"),
                state,
                configured: true,
                configured_path: Some(&entry.command),
                installed: Some(found.is_some()),
                running: None,
                ready: None,
                optional: true,
                detail: Some(&detail),
            })
        })
        .collect();
    (mcp_config, programs)
}

fn find_program(command: &str, cwd: Option<&Path>) -> Option<PathBuf> {
    let command_path = Path::new(command);
    if command_path.is_absolute() || command.contains('/') || command.contains('\\') {
        let candidate = if command_path.is_absolute() {
            command_path.to_path_buf()
        } else {
            cwd.map(Path::to_path_buf)
                .unwrap_or_else(|| env::current_dir().unwrap_or_default())
                .join(command_path)
        };
        return program_candidate(&candidate);
    }

    let mut search_roots = Vec::new();
    if let Some(cwd) = cwd {
        search_roots.push(if cwd.is_absolute() {
            cwd.to_path_buf()
        } else {
            env::current_dir().unwrap_or_default().join(cwd)
        });
    }
    if let Some(path) = env::var_os("PATH") {
        search_roots.extend(env::split_paths(&path));
    }
    search_roots
        .into_iter()
        .map(|root| root.join(command))
        .find_map(|candidate| program_candidate(&candidate))
}

fn program_candidate(candidate: &Path) -> Option<PathBuf> {
    let mut suffixes: Vec<String> = if candidate.extension().is_some() {
        vec![String::new()]
    } else {
        env::var_os("PATHEXT")
            .as_deref()
            .and_then(OsStr::to_str)
            .map(|extensions| {
                extensions
                    .split(';')
                    .filter(|extension| !extension.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_else(|| vec![".EXE".into(), ".CMD".into(), ".BAT".into(), ".COM".into()])
    };
    if suffixes.is_empty() {
        suffixes.push(String::new());
    }
    suffixes
        .into_iter()
        .map(|suffix| {
            if suffix.is_empty() {
                candidate.to_path_buf()
            } else {
                PathBuf::from(format!("{}{suffix}", candidate.display()))
            }
        })
        .find(|path| path.is_file())
}

pub(super) fn validate_selected_path(
    raw: &str,
    label: &str,
    extension: Option<&str>,
) -> Result<PathBuf> {
    let value = raw.trim();
    if value.is_empty() {
        bail!("Select a full path for the {label}.");
    }
    let path = PathBuf::from(value);
    if !path.is_absolute() {
        bail!("The {label} path must be absolute: {}", path.display());
    }
    if path
        .components()
        .any(|component| component == Component::ParentDir)
    {
        bail!("The {label} path cannot contain parent-directory traversal.");
    }
    if let Some(extension) = extension {
        let selected_extension = path.extension().and_then(OsStr::to_str).unwrap_or_default();
        if !selected_extension.eq_ignore_ascii_case(extension) {
            bail!("The {label} must be a .{extension} file.");
        }
    }
    match std::fs::metadata(&path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => bail!(
            "The selected {label} path is not a file: {}",
            path.display()
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error)
                .with_context(|| format!("cannot inspect {label} path {}", path.display()))
        }
    }
    if path.file_name().is_none() {
        bail!("The {label} path must include a file name.");
    }
    Ok(path)
}

pub(super) fn gguf_status(
    id: &str,
    label: &str,
    path: &Path,
    optional: bool,
) -> DependencyStatusDto {
    let mut status = file_status(id, label, path, optional, Some("gguf"));
    if status.installed == Some(true) {
        let mut header = [0_u8; 4];
        match std::fs::File::open(path).and_then(|mut file| file.read_exact(&mut header)) {
            Ok(()) if &header == b"GGUF" => {
                status.ready = Some(true);
                status.state = DependencyState::Installed;
                status.detail = Some(
                    "GGUF header confirmed; the file is not loaded by this status check.".into(),
                );
            }
            Ok(()) => {
                status.ready = Some(false);
                status.state = DependencyState::Failed;
                status.detail = Some("File exists but does not have a GGUF header.".into());
            }
            Err(error) => {
                if error.kind() == std::io::ErrorKind::UnexpectedEof {
                    status.ready = Some(false);
                    status.state = DependencyState::Failed;
                    status.detail = Some("File is too short to contain a GGUF header.".into());
                } else {
                    status.ready = None;
                    status.state = DependencyState::Unknown;
                    status.detail = Some(format!(
                        "File exists, but its header could not be read: {error}"
                    ));
                }
            }
        }
    }
    status
}

fn file_status(
    id: &str,
    label: &str,
    path: &Path,
    optional: bool,
    expected_extension: Option<&str>,
) -> DependencyStatusDto {
    let path_text = path.to_string_lossy().into_owned();
    let extension_ok = expected_extension.is_none_or(|extension| {
        path.extension()
            .and_then(OsStr::to_str)
            .is_some_and(|actual| actual.eq_ignore_ascii_case(extension))
    });
    if !extension_ok {
        return dependency(DependencyInput {
            id,
            label,
            state: DependencyState::Failed,
            configured: true,
            configured_path: Some(&path_text),
            installed: Some(false),
            running: None,
            ready: Some(false),
            optional,
            detail: Some(&format!(
                "Configured path does not have the required .{} extension.",
                expected_extension.unwrap_or_default()
            )),
        });
    }
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => dependency(DependencyInput {
            id,
            label,
            state: DependencyState::Installed,
            configured: true,
            configured_path: Some(&path_text),
            installed: Some(true),
            running: None,
            ready: None,
            optional,
            detail: Some("File is present; runtime readiness is checked separately."),
        }),
        Ok(_) => dependency(DependencyInput {
            id,
            label,
            state: DependencyState::Failed,
            configured: true,
            configured_path: Some(&path_text),
            installed: Some(false),
            running: None,
            ready: Some(false),
            optional,
            detail: Some("Configured path points to a directory, not a file."),
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => dependency(DependencyInput {
            id,
            label,
            state: DependencyState::Missing,
            configured: true,
            configured_path: Some(&path_text),
            installed: Some(false),
            running: None,
            ready: Some(false),
            optional,
            detail: Some("Configured file was not found. Choose an installed file or provide its expected full path."),
        }),
        Err(error) => dependency(DependencyInput {
            id,
            label,
            state: DependencyState::Unknown,
            configured: true,
            configured_path: Some(&path_text),
            installed: None,
            running: None,
            ready: None,
            optional,
            detail: Some(&format!("Could not inspect configured file: {error}")),
        }),
    }
}

/// Owned-string variant of [`DependencyInput`] for computed details.
struct OwnedStatus<'a> {
    id: &'a str,
    label: &'a str,
    state: DependencyState,
    configured: bool,
    configured_path: Option<String>,
    installed: Option<bool>,
    running: Option<bool>,
    ready: Option<bool>,
    optional: bool,
    detail: Option<String>,
}

fn owned_status(input: OwnedStatus<'_>) -> DependencyStatusDto {
    dependency(DependencyInput {
        id: input.id,
        label: input.label,
        state: input.state,
        configured: input.configured,
        configured_path: input.configured_path.as_deref(),
        installed: input.installed,
        running: input.running,
        ready: input.ready,
        optional: input.optional,
        detail: input.detail.as_deref(),
    })
}

struct DependencyInput<'a> {
    id: &'a str,
    label: &'a str,
    state: DependencyState,
    configured: bool,
    configured_path: Option<&'a str>,
    installed: Option<bool>,
    running: Option<bool>,
    ready: Option<bool>,
    optional: bool,
    detail: Option<&'a str>,
}

fn dependency(input: DependencyInput<'_>) -> DependencyStatusDto {
    DependencyStatusDto {
        id: input.id.to_string(),
        label: input.label.to_string(),
        state: input.state,
        configured: input.configured,
        configured_path: input.configured_path.map(str::to_string),
        installed: input.installed,
        running: input.running,
        ready: input.ready,
        optional: input.optional,
        detail: input.detail.map(str::to_string),
    }
}

pub(super) fn loopback_authority(host: &str) -> Option<String> {
    if host.eq_ignore_ascii_case("localhost") {
        return Some("localhost".into());
    }
    let address: IpAddr = host.parse().ok()?;
    if !address.is_loopback() {
        return None;
    }
    Some(match address {
        IpAddr::V4(address) => address.to_string(),
        IpAddr::V6(address) => format!("[{address}]"),
    })
}
