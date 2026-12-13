//! Engine and model selection for Setup and Settings.
//!
//! The desktop app renders these DTOs; Rust owns the engine catalog, compatibility
//! decisions and the consented oMLX installation. Reading options never starts
//! an engine. Saving refuses an incompatible selection and returns the issues
//! so the UI can prompt with their reasons and resolutions.

use anyhow::{Context, Result};
use pivon_core::config::PivonConfig;
use pivon_core::engines::{
    check_selection, find_omlx_executable, CompatibilityIssue, EngineKind, ModelRole, Resolution,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

const OMLX_TAP: &str = "jundot/omlx";
const OMLX_TAP_URL: &str = "https://github.com/jundot/omlx";
const OMLX_FORMULA: &str = "jundot/omlx/omlx";
const INSTALL_LOG_LINES: usize = 40;
/// Bounded install history retained for UI status refreshes (mirrors the
/// model-download registry cap in setup::download).
const MAX_INSTALL_HISTORY: usize = 32;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EngineInstallInfoDto {
    /// Exact commands shown to the user before they consent.
    pub commands: Vec<String>,
    /// Whether the installer prerequisites (e.g. Homebrew) were found.
    pub prerequisites_met: bool,
    pub prerequisite_detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EngineOptionDto {
    pub kind: EngineKind,
    pub display_name: String,
    pub managed: bool,
    /// Whether the engine can run on this computer at all.
    pub available: bool,
    /// `None` when installation does not apply (external servers).
    pub installed: Option<bool>,
    pub installed_path: Option<String>,
    /// Local model formats this engine serves (empty for external servers).
    pub formats: Vec<String>,
    /// Whether model selection is a folder (MLX) or a file (GGUF).
    pub model_selection: String,
    pub install: Option<EngineInstallInfoDto>,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EngineSelectionDto {
    pub kind: EngineKind,
    /// Full path to the chat model file (GGUF) or folder (MLX).
    pub chat_model_path: String,
    /// Full path to the RAG embedding model; empty leaves RAG unconfigured.
    #[serde(default)]
    pub embedding_model_path: String,
}

impl EngineOptionDto {
    /// A managed engine that can run here but is not installed yet.
    pub fn needs_install(&self) -> bool {
        self.managed && self.available && self.installed == Some(false)
    }
}

impl EngineSelectionDto {
    /// The selection after applying `resolution` to an issue for `issue_role`.
    /// Choosing another model leaves the selection unchanged; the caller asks
    /// for a new path.
    pub fn apply(&self, resolution: &Resolution, _issue_role: ModelRole) -> Self {
        let mut next = self.clone();
        match resolution {
            Resolution::SwitchEngine { engine } => {
                next.kind = *engine;
            }
            Resolution::ChooseAnotherModel { .. } => {}
        }
        next
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResolutionDto {
    #[serde(flatten)]
    pub resolution: Resolution,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompatibilityIssueDto {
    pub role: ModelRole,
    pub engine: EngineKind,
    pub model_path: String,
    pub reason: String,
    pub resolutions: Vec<ResolutionDto>,
}

impl From<CompatibilityIssue> for CompatibilityIssueDto {
    fn from(issue: CompatibilityIssue) -> Self {
        Self {
            role: issue.role,
            engine: issue.engine,
            model_path: issue.model_path.display().to_string(),
            reason: issue.reason,
            resolutions: issue
                .resolutions
                .into_iter()
                .map(|resolution| ResolutionDto {
                    description: resolution.describe(),
                    resolution,
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EngineSetupDto {
    pub options: Vec<EngineOptionDto>,
    pub selection: EngineSelectionDto,
    /// Issues with the saved selection, so Settings can prompt on open.
    pub issues: Vec<CompatibilityIssueDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EngineSaveResultDto {
    pub saved: bool,
    pub issues: Vec<CompatibilityIssueDto>,
    pub selection: EngineSelectionDto,
}

/// Engines, their install state here, and the saved selection.
pub fn get_engine_setup() -> Result<EngineSetupDto> {
    let config = crate::settings::get_config();
    let selection = saved_selection(&config);
    let issues = issues_for(&selection);
    Ok(EngineSetupDto {
        options: engine_options(&config),
        selection,
        issues,
    })
}

/// Check a proposed selection without saving it.
#[cfg(test)]
pub(crate) fn check_engine_selection(selection: &EngineSelectionDto) -> Vec<CompatibilityIssueDto> {
    issues_for(selection)
}

/// Save a selection. An incompatible selection is not saved; its issues are
/// returned for the UI to prompt with.
pub fn save_engine_selection(selection: EngineSelectionDto) -> Result<EngineSaveResultDto> {
    let mut issues = issues_for(&selection);
    let previous = saved_selection(&crate::settings::get_config());
    // Preserve idempotent setup while keeping a completely empty profile invalid.
    let has_model = !selection.kind.is_managed()
        || Path::new(selection.chat_model_path.trim()).exists()
        || Path::new(selection.embedding_model_path.trim()).exists();
    if has_model {
        issues.retain(|issue| !unchanged_missing_dependency(issue, &previous, &selection));
    }
    if issues.is_empty()
        && selection.kind.is_llama_server()
        && Path::new(selection.chat_model_path.trim()).is_file()
    {
        let path = Path::new(selection.chat_model_path.trim());
        let status =
            crate::setup::gguf_status("inference_model", "Inference model file", path, false);
        if status.ready != Some(true) {
            let mut issue = path_issue(selection.kind, ModelRole::Chat, path);
            issue.reason = status
                .detail
                .unwrap_or_else(|| "Select a readable GGUF model.".into());
            issues.push(issue);
        }
    }
    if !issues.is_empty() {
        return Ok(EngineSaveResultDto {
            saved: false,
            issues,
            selection,
        });
    }
    let config = crate::settings::update_config(|config| apply_selection(config, &selection))?;
    Ok(EngineSaveResultDto {
        saved: true,
        issues: Vec::new(),
        selection: saved_selection(&config),
    })
}

// A profile may provision chat and its optional embeddings in either order.
fn unchanged_missing_dependency(
    issue: &CompatibilityIssueDto,
    previous: &EngineSelectionDto,
    selection: &EngineSelectionDto,
) -> bool {
    let unchanged = match issue.role {
        ModelRole::Chat => {
            previous.kind == selection.kind
                && selection.kind.available_on_this_platform()
                && previous.chat_model_path == selection.chat_model_path
                && issue.model_path == selection.chat_model_path
                && Path::new(&issue.model_path).is_absolute()
        }
        ModelRole::Embedding => {
            previous.embedding_model_path == selection.embedding_model_path
                && issue.model_path == selection.embedding_model_path
        }
    };
    unchanged
        && std::fs::metadata(&issue.model_path)
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

fn issues_for(selection: &EngineSelectionDto) -> Vec<CompatibilityIssueDto> {
    let mut settings = crate::settings::get_config().engine;
    settings.kind = selection.kind;
    let chat = PathBuf::from(selection.chat_model_path.trim());
    let embedding = selection.embedding_model_path.trim();
    let embedding = (!embedding.is_empty()).then(|| PathBuf::from(embedding));
    let mut issues: Vec<CompatibilityIssueDto> =
        check_selection(&settings, &chat, embedding.as_deref())
            .into_iter()
            .map(CompatibilityIssueDto::from)
            .collect();
    if !chat.is_absolute() && selection.kind.is_managed() {
        issues.insert(0, path_issue(selection.kind, ModelRole::Chat, &chat));
    }
    issues
}

fn path_issue(engine: EngineKind, role: ModelRole, path: &Path) -> CompatibilityIssueDto {
    CompatibilityIssueDto {
        role,
        engine,
        model_path: path.display().to_string(),
        reason: format!("Select the full path of the {} model.", role.display_name()),
        resolutions: vec![ResolutionDto {
            resolution: Resolution::ChooseAnotherModel { role },
            description: Resolution::ChooseAnotherModel { role }.describe(),
        }],
    }
}

fn apply_selection(config: &mut PivonConfig, selection: &EngineSelectionDto) -> Result<()> {
    let chat = PathBuf::from(selection.chat_model_path.trim());
    config.engine.kind = selection.kind;
    if selection.kind.is_managed() || !selection.chat_model_path.trim().is_empty() {
        let parent = chat
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .context("chat model path must include a parent folder")?;
        let name = chat
            .file_name()
            .context("chat model path must include a file or folder name")?;
        config.model_path = parent.to_path_buf();
        config.model_file = name.to_string_lossy().into_owned();
    }
    let embedding = selection.embedding_model_path.trim();
    if embedding.is_empty() {
        config.embedding_model_file.clear();
    } else {
        let embedding = PathBuf::from(embedding);
        // A model beside the chat model is stored by name (oMLX requires one
        // models folder); anything else keeps its absolute path.
        config.embedding_model_file = if embedding.parent() == chat.parent() {
            embedding
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            embedding.to_string_lossy().into_owned()
        };
    }
    Ok(())
}

fn saved_selection(config: &PivonConfig) -> EngineSelectionDto {
    EngineSelectionDto {
        kind: config.engine.kind,
        chat_model_path: config.resolve_model_path().display().to_string(),
        embedding_model_path: config.resolve_embedding_model_path().display().to_string(),
    }
}

fn engine_options(config: &PivonConfig) -> Vec<EngineOptionDto> {
    EngineKind::ALL
        .into_iter()
        .map(|kind| engine_option(config, kind))
        .collect()
}

fn engine_option(config: &PivonConfig, kind: EngineKind) -> EngineOptionDto {
    let available = kind.available_on_this_platform();
    match kind {
        EngineKind::LlamaCpp => {
            let path = config.resolve_server_path();
            let installed = path.is_file();
            EngineOptionDto {
                kind,
                display_name: kind.display_name().to_string(),
                managed: true,
                available,
                installed: Some(installed),
                installed_path: installed.then(|| path.display().to_string()),
                formats: vec!["gguf".to_string()],
                model_selection: "file".to_string(),
                install: None,
                detail: if installed {
                    "Runs GGUF models with a managed llama-server.".to_string()
                } else {
                    format!(
                        "llama-server was not found at {}. Select it in the paths section below.",
                        path.display()
                    )
                },
            }
        }
        EngineKind::BonsaiLlama => {
            let path = config.resolve_bonsai_server_path();
            let installed = path.is_file();
            let asset = crate::bonsai_install::current_platform_asset();
            let tar = crate::bonsai_install::find_tar_executable();
            let target_dir = config.bonsai_engine_dir();
            EngineOptionDto {
                kind,
                display_name: kind.display_name().to_string(),
                managed: true,
                available,
                installed: Some(installed),
                installed_path: installed.then(|| path.display().to_string()),
                formats: vec!["gguf".to_string()],
                model_selection: "file".to_string(),
                install: (!installed).then(|| match asset {
                    Some(asset) => EngineInstallInfoDto {
                        commands: crate::bonsai_install::bonsai_install_summary(asset, &target_dir),
                        prerequisites_met: tar.is_some(),
                        prerequisite_detail: tar
                            .is_none()
                            .then(|| "System `tar` is required to extract the release archive.".to_string()),
                    },
                    None => EngineInstallInfoDto {
                        commands: Vec::new(),
                        prerequisites_met: false,
                        prerequisite_detail: Some(
                            "No prebuilt PrismML Bonsai binary is pinned for this OS/architecture. Point engine.bonsai_server_path at a local build.".to_string(),
                        ),
                    },
                }),
                detail: if installed {
                    let accel = asset.map(|a| a.acceleration).unwrap_or("local build");
                    format!(
                        "Runs PrismML ternary (PTQ1_0, PQ2_0) and standard GGUF models ({accel})."
                    )
                } else if let Some(asset) = asset {
                    format!(
                        "Not installed. Pivon can download a minimal {} llama-server ({:.1} MB, {}) after you confirm.",
                        crate::bonsai_install::BONSAI_RELEASE_TAG,
                        asset.expected_bytes as f64 / 1_000_000.0,
                        asset.acceleration
                    )
                } else {
                    format!(
                        "Bonsai llama-server was not found at {}. Set engine.bonsai_server_path to a local PrismML build.",
                        path.display()
                    )
                },
            }
        }
        EngineKind::Omlx => {
            let found = find_omlx_executable(config.engine.omlx_executable.as_deref());
            let brew = find_brew();
            EngineOptionDto {
                kind,
                display_name: kind.display_name().to_string(),
                managed: true,
                available,
                installed: Some(found.is_some()),
                installed_path: found.as_ref().map(|path| path.display().to_string()),
                formats: vec!["mlx".to_string()],
                model_selection: "folder".to_string(),
                install: (available && found.is_none()).then(|| EngineInstallInfoDto {
                    commands: omlx_install_commands(),
                    prerequisites_met: brew.is_some(),
                    prerequisite_detail: brew
                        .is_none()
                        .then(|| "Homebrew is required (https://brew.sh).".to_string()),
                }),
                detail: if !available {
                    "oMLX needs an Apple Silicon Mac.".to_string()
                } else if found.is_some() {
                    "Runs MLX models on Apple Silicon with a managed oMLX server.".to_string()
                } else {
                    "Not installed. Pivon can install it with Homebrew after you confirm."
                        .to_string()
                },
            }
        }
        EngineKind::OpenaiCompatible => EngineOptionDto {
            kind,
            display_name: kind.display_name().to_string(),
            managed: false,
            available,
            installed: None,
            installed_path: None,
            formats: Vec::new(),
            model_selection: "name".to_string(),
            install: None,
            detail: format!(
                "Uses a server you run yourself at {}:{}. Pivon never starts or stops it.",
                config.server_host, config.server_port
            ),
        },
    }
}

fn omlx_install_commands() -> Vec<String> {
    vec![
        format!("brew tap {OMLX_TAP} {OMLX_TAP_URL}"),
        format!("brew install {OMLX_FORMULA}"),
    ]
}

fn find_brew() -> Option<PathBuf> {
    std::env::var_os("PATH")
        .and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join("brew"))
                .find(|candidate| candidate.is_file())
        })
        .or_else(|| {
            ["/opt/homebrew/bin/brew", "/usr/local/bin/brew"]
                .into_iter()
                .map(PathBuf::from)
                .find(|candidate| candidate.is_file())
        })
}

// ---------------------------------------------------------------------------
// Consented engine installation (oMLX through Homebrew)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EngineInstallPhase {
    Running,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EngineInstallStatusDto {
    pub operation_id: u64,
    pub engine: EngineKind,
    pub phase: EngineInstallPhase,
    /// Command currently running (or last run).
    pub current_command: Option<String>,
    /// Bounded tail of installer output.
    pub log_tail: Vec<String>,
    pub error: Option<String>,
    pub installed_path: Option<String>,
}

pub(crate) struct InstallOperation {
    status: Arc<Mutex<EngineInstallStatusDto>>,
    cancel: CancellationToken,
}

fn installs() -> &'static Mutex<HashMap<u64, InstallOperation>> {
    &crate::state::api_state().installs
}

/// Reserve operation_id in the install registry. The caller must hold the
/// registry lock, so the running check and the insertion are one atomic
/// step: concurrent starters cannot both pass the check and launch
/// installers. Completed results stay addressable by ID across later
/// starts; only the oldest terminal entries are pruned once the bounded
/// history is full, and a running entry is never pruned.
fn reserve_install_operation(
    registry: &mut HashMap<u64, InstallOperation>,
    operation_id: u64,
    status: Arc<Mutex<EngineInstallStatusDto>>,
    cancel: CancellationToken,
) -> Result<()> {
    if registry.values().any(|operation| {
        operation
            .status
            .lock()
            .map(|status| status.phase == EngineInstallPhase::Running)
            .unwrap_or(true)
    }) {
        anyhow::bail!("an engine installation is already running");
    }
    while registry.len() >= MAX_INSTALL_HISTORY {
        let oldest_terminal = registry
            .iter()
            .filter_map(|(id, operation)| {
                operation
                    .status
                    .lock()
                    .ok()
                    .filter(|status| status.phase != EngineInstallPhase::Running)
                    .map(|_| *id)
            })
            .min();
        match oldest_terminal {
            Some(id) => {
                registry.remove(&id);
            }
            None => {
                anyhow::bail!(
                    "engine install history is full; wait for the active installation"
                );
            }
        }
    }
    registry.insert(operation_id, InstallOperation { status, cancel });
    Ok(())
}

/// Start installing an engine. The UI calls this only after the user
/// confirmed the exact commands from `EngineOptionDto::install`.
pub fn start_engine_install(kind: EngineKind) -> Result<EngineInstallStatusDto> {
    if !matches!(kind, EngineKind::Omlx | EngineKind::BonsaiLlama) {
        anyhow::bail!("{kind} cannot be installed by Pivon");
    }
    if !kind.available_on_this_platform() {
        anyhow::bail!("{kind} is not available on this computer");
    }
    let config = crate::settings::get_config();
    if !config.internet_enabled {
        anyhow::bail!("Offline mode is on; installing {kind} needs internet access");
    }
    enum InstallPlan {
        Omlx {
            brew: PathBuf,
        },
        Bonsai {
            asset: crate::bonsai_install::BonsaiAsset,
            tar: PathBuf,
            target_dir: PathBuf,
        },
    }
    let plan = match kind {
        EngineKind::Omlx => {
            if find_omlx_executable(config.engine.omlx_executable.as_deref()).is_some() {
                anyhow::bail!("{kind} is already installed");
            }
            let brew =
                find_brew().context("Homebrew is required to install oMLX (https://brew.sh)")?;
            InstallPlan::Omlx { brew }
        }
        EngineKind::BonsaiLlama => {
            if config.resolve_bonsai_server_path().is_file() {
                anyhow::bail!("{kind} is already installed");
            }
            let asset = crate::bonsai_install::current_platform_asset()
                .context("No prebuilt PrismML Bonsai binary is pinned for this OS/architecture")?;
            let tar = crate::bonsai_install::find_tar_executable()
                .context("System `tar` is required to extract the Bonsai archive")?;
            InstallPlan::Bonsai {
                asset,
                tar,
                target_dir: config.bonsai_engine_dir(),
            }
        }
        _ => unreachable!(),
    };
    let operation_id = crate::state::api_state()
        .next_install_id
        .fetch_add(1, Ordering::SeqCst);
    let status = Arc::new(Mutex::new(EngineInstallStatusDto {
        operation_id,
        engine: kind,
        phase: EngineInstallPhase::Running,
        current_command: None,
        log_tail: Vec::new(),
        error: None,
        installed_path: None,
    }));
    let cancel = CancellationToken::new();
    {
        // Reserve under the same lock as the already-running check, then
        // release it before launching any installer work below.
        let mut guard = installs()
            .lock()
            .map_err(|_| anyhow::anyhow!("install registry lock poisoned"))?;
        reserve_install_operation(&mut guard, operation_id, status.clone(), cancel.clone())?;
    }

    let task_status = status.clone();
    tokio::spawn(async move {
        match plan {
            InstallPlan::Omlx { brew } => {
                let steps: Vec<Vec<String>> = vec![
                    vec!["tap".into(), OMLX_TAP.into(), OMLX_TAP_URL.into()],
                    vec!["install".into(), OMLX_FORMULA.into()],
                ];
                let outcome = run_install_steps(&brew, &steps, &task_status, &cancel).await;
                let installed = find_omlx_executable(None);
                if let Ok(mut status) = task_status.lock() {
                    match outcome {
                        Ok(()) if installed.is_some() => {
                            status.phase = EngineInstallPhase::Completed;
                            status.installed_path =
                                installed.map(|path| path.display().to_string());
                        }
                        Ok(()) => {
                            status.phase = EngineInstallPhase::Failed;
                            status.error = Some(
                                "Homebrew finished but the omlx command was not found".to_string(),
                            );
                        }
                        Err(InstallError::Cancelled) => {
                            status.phase = EngineInstallPhase::Cancelled
                        }
                        Err(InstallError::Failed(error)) => {
                            status.phase = EngineInstallPhase::Failed;
                            status.error = Some(error);
                        }
                    }
                }
            }
            InstallPlan::Bonsai {
                asset,
                tar,
                target_dir,
            } => {
                let outcome = crate::bonsai_install::install_bonsai_engine(
                    asset,
                    &tar,
                    &target_dir,
                    &task_status,
                    &cancel,
                )
                .await;
                if let Ok(mut status) = task_status.lock() {
                    match outcome {
                        Ok(installed) => {
                            status.phase = EngineInstallPhase::Completed;
                            status.installed_path = Some(installed.display().to_string());
                        }
                        Err(crate::bonsai_install::BonsaiInstallError::Cancelled) => {
                            status.phase = EngineInstallPhase::Cancelled;
                        }
                        Err(crate::bonsai_install::BonsaiInstallError::Failed(error)) => {
                            status.phase = EngineInstallPhase::Failed;
                            status.error = Some(error);
                        }
                    }
                }
            }
        }
    });

    snapshot(&status)
}

pub fn get_engine_install_status(operation_id: u64) -> Result<EngineInstallStatusDto> {
    let guard = installs()
        .lock()
        .map_err(|_| anyhow::anyhow!("install registry lock poisoned"))?;
    let operation = guard
        .get(&operation_id)
        .with_context(|| format!("unknown engine install operation {operation_id}"))?;
    snapshot(&operation.status)
}

pub fn cancel_engine_install(operation_id: u64) -> Result<EngineInstallStatusDto> {
    let guard = installs()
        .lock()
        .map_err(|_| anyhow::anyhow!("install registry lock poisoned"))?;
    let operation = guard
        .get(&operation_id)
        .with_context(|| format!("unknown engine install operation {operation_id}"))?;
    operation.cancel.cancel();
    snapshot(&operation.status)
}

pub(crate) fn cancel_active_installs() {
    if let Ok(guard) = installs().lock() {
        for operation in guard.values() {
            operation.cancel.cancel();
        }
    }
}

fn snapshot(status: &Arc<Mutex<EngineInstallStatusDto>>) -> Result<EngineInstallStatusDto> {
    status
        .lock()
        .map(|status| status.clone())
        .map_err(|_| anyhow::anyhow!("install status lock poisoned"))
}

enum InstallError {
    Cancelled,
    Failed(String),
}

async fn run_install_steps(
    brew: &Path,
    steps: &[Vec<String>],
    status: &Arc<Mutex<EngineInstallStatusDto>>,
    cancel: &CancellationToken,
) -> std::result::Result<(), InstallError> {
    for args in steps {
        let display = format!("brew {}", args.join(" "));
        if let Ok(mut status) = status.lock() {
            status.current_command = Some(display.clone());
        }
        let mut command = Command::new(brew);
        command
            .args(args)
            .env("HOMEBREW_NO_AUTO_UPDATE", "1")
            .env("HOMEBREW_NO_ENV_HINTS", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command
            .spawn()
            .map_err(|error| InstallError::Failed(format!("{display}: {error}")))?;
        let log = Arc::new(Mutex::new(VecDeque::<String>::new()));
        let mut readers = Vec::new();
        if let Some(stdout) = child.stdout.take() {
            readers.push(spawn_log_reader(stdout, log.clone(), status.clone()));
        }
        if let Some(stderr) = child.stderr.take() {
            readers.push(spawn_log_reader(stderr, log.clone(), status.clone()));
        }
        let exit = tokio::select! {
            exit = child.wait() => exit,
            _ = cancel.cancelled() => {
                #[cfg(unix)]
                if let Some(group) = child.id().and_then(libc_pid) {
                    // SAFETY: plain syscall addressing the owned installer group.
                    unsafe { libc::kill(-group, libc::SIGTERM) };
                }
                let _ = child.kill().await;
                let _ = child.wait().await;
                for reader in readers {
                    let _ = reader.await;
                }
                return Err(InstallError::Cancelled);
            }
        };
        for reader in readers {
            let _ = reader.await;
        }
        let exit = exit.map_err(|error| InstallError::Failed(format!("{display}: {error}")))?;
        if !exit.success() {
            return Err(InstallError::Failed(format!(
                "{display} exited with {exit}"
            )));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn libc_pid(pid: u32) -> Option<libc::pid_t> {
    libc::pid_t::try_from(pid).ok().filter(|group| *group > 1)
}

fn spawn_log_reader<R>(
    reader: R,
    log: Arc<Mutex<VecDeque<String>>>,
    status: Arc<Mutex<EngineInstallStatusDto>>,
) -> tokio::task::JoinHandle<()>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let tail = {
                let Ok(mut log) = log.lock() else { return };
                log.push_back(line.chars().take(300).collect());
                while log.len() > INSTALL_LOG_LINES {
                    log.pop_front();
                }
                log.iter().cloned().collect::<Vec<_>>()
            };
            if let Ok(mut status) = status.lock() {
                status.log_tail = tail;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolutions_update_the_right_role() {
        let selection = EngineSelectionDto {
            kind: EngineKind::LlamaCpp,
            chat_model_path: "chat".into(),
            embedding_model_path: "embed".into(),
        };
        let switched = selection.apply(
            &Resolution::SwitchEngine {
                engine: EngineKind::Omlx,
            },
            ModelRole::Chat,
        );
        assert_eq!(switched.kind, EngineKind::Omlx);
        let same = selection.apply(
            &Resolution::ChooseAnotherModel {
                role: ModelRole::Chat,
            },
            ModelRole::Chat,
        );
        assert_eq!(same, selection);
    }

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "pivon-engine-setup-{name}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn mlx(root: &Path, name: &str) -> PathBuf {
        let path = root.join(name);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("config.json"), b"{}").unwrap();
        std::fs::write(path.join("model.safetensors"), b"").unwrap();
        path
    }

    #[test]
    fn issue_dto_carries_reason_and_described_resolutions() {
        let root = temp_root("dto");
        let chat = mlx(&root, "LFM3-Omni-2B-MLX-8bit");
        let selection = EngineSelectionDto {
            kind: EngineKind::LlamaCpp,
            chat_model_path: chat.display().to_string(),
            embedding_model_path: String::new(),
        };
        let issues = check_engine_selection(&selection);
        assert_eq!(issues.len(), 1);
        assert_eq!(
            issues[0].reason,
            "LFM3-Omni-2B-MLX-8bit is an MLX chat model; llama.cpp can't run it."
        );
        let last = issues[0].resolutions.last().unwrap();
        assert_eq!(last.description, "choose a different chat model");
        let json = serde_json::to_value(&issues[0]).unwrap();
        assert_eq!(json["role"], "chat");
        assert_eq!(json["engine"], "llama_cpp");
        let last_json = json["resolutions"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()
            .clone();
        assert_eq!(last_json["kind"], "choose_another_model");
        assert_eq!(last_json["role"], "chat");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn relative_paths_are_rejected_before_saving() {
        let selection = EngineSelectionDto {
            kind: EngineKind::LlamaCpp,
            chat_model_path: "models/chat.gguf".to_string(),
            embedding_model_path: String::new(),
        };
        let issues = check_engine_selection(&selection);
        assert_eq!(issues[0].reason, "Select the full path of the chat model.");
    }

    #[test]
    fn existing_missing_dependencies_do_not_block_provisioning_the_other_role() {
        let root = temp_root("partial-provisioning");
        let previous = EngineSelectionDto {
            kind: EngineKind::LlamaCpp,
            chat_model_path: root.join("chat.gguf").display().to_string(),
            embedding_model_path: root.join("embedding").display().to_string(),
        };
        let selection = EngineSelectionDto {
            chat_model_path: root.join("new-chat.gguf").display().to_string(),
            ..previous.clone()
        };
        let issues = issues_for(&selection);
        assert!(issues.iter().any(|issue| issue.role == ModelRole::Chat
            && !unchanged_missing_dependency(issue, &previous, &selection)));
        assert!(issues.iter().any(|issue| issue.role == ModelRole::Embedding
            && unchanged_missing_dependency(issue, &previous, &selection)));

        let selection = EngineSelectionDto {
            embedding_model_path: root.join("new-embedding").display().to_string(),
            ..previous.clone()
        };
        let issues = issues_for(&selection);
        assert!(issues.iter().any(|issue| issue.role == ModelRole::Chat
            && unchanged_missing_dependency(issue, &previous, &selection)));
        assert!(issues.iter().any(|issue| issue.role == ModelRole::Embedding
            && !unchanged_missing_dependency(issue, &previous, &selection)));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn applying_a_selection_stores_folder_names_beside_the_chat_model() {
        let root = temp_root("apply");
        let chat = mlx(&root, "LFM3-Omni-2B-MLX-8bit");
        let embedding = mlx(&root, "embeddinggemma-2-oQ8e");
        let mut config = PivonConfig::default();
        let selection = EngineSelectionDto {
            kind: EngineKind::Omlx,
            chat_model_path: chat.display().to_string(),
            embedding_model_path: embedding.display().to_string(),
        };
        apply_selection(&mut config, &selection).unwrap();
        assert_eq!(config.engine.kind, EngineKind::Omlx);
        assert_eq!(config.model_path, root);
        assert_eq!(config.model_file, "LFM3-Omni-2B-MLX-8bit");
        assert_eq!(config.embedding_model_file, "embeddinggemma-2-oQ8e");

        let other = temp_root("apply-other");
        let far = other.join("nomic.gguf");
        std::fs::write(&far, b"GGUF").unwrap();
        let selection = EngineSelectionDto {
            embedding_model_path: far.display().to_string(),
            ..selection
        };
        apply_selection(&mut config, &selection).unwrap();
        assert_eq!(config.embedding_model_file, far.display().to_string());
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(other).unwrap();
    }

    #[test]
    fn engine_options_describe_platform_availability_and_install_commands() {
        let config = PivonConfig::default();
        let options = engine_options(&config);
        assert_eq!(options.len(), 4);
        let bonsai = options
            .iter()
            .find(|option| option.kind == EngineKind::BonsaiLlama)
            .unwrap();
        assert!(bonsai.managed);
        assert!(bonsai.available);
        assert_eq!(bonsai.model_selection, "file");
        assert_eq!(bonsai.formats, vec!["gguf"]);
        let omlx = options
            .iter()
            .find(|option| option.kind == EngineKind::Omlx)
            .unwrap();
        assert_eq!(omlx.model_selection, "folder");
        assert_eq!(
            omlx.available,
            cfg!(all(target_os = "macos", target_arch = "aarch64"))
        );
        if let Some(install) = &omlx.install {
            assert_eq!(install.commands, omlx_install_commands());
        }
        let external = options
            .iter()
            .find(|option| option.kind == EngineKind::OpenaiCompatible)
            .unwrap();
        assert!(!external.managed);
        assert_eq!(external.installed, None);
    }

    #[test]
    fn non_installable_engines_are_refused() {
        let error = start_engine_install(EngineKind::LlamaCpp).unwrap_err();
        assert!(error.to_string().contains("cannot be installed"), "{error}");
    }

    fn install_operation(id: u64, phase: EngineInstallPhase) -> InstallOperation {
        InstallOperation {
            status: Arc::new(Mutex::new(EngineInstallStatusDto {
                operation_id: id,
                engine: EngineKind::Omlx,
                phase,
                current_command: None,
                log_tail: Vec::new(),
                error: None,
                installed_path: None,
            })),
            cancel: CancellationToken::new(),
        }
    }

    fn install_phase(registry: &HashMap<u64, InstallOperation>, id: u64) -> EngineInstallPhase {
        registry[&id].status.lock().unwrap().phase
    }

    fn reserve_fake(registry: &mut HashMap<u64, InstallOperation>, id: u64) -> Result<()> {
        let operation = install_operation(id, EngineInstallPhase::Running);
        reserve_install_operation(
            registry,
            id,
            operation.status.clone(),
            operation.cancel.clone(),
        )
    }

    #[test]
    fn install_reservation_allows_exactly_one_running_operation() {
        let mut registry: HashMap<u64, InstallOperation> = HashMap::new();
        reserve_fake(&mut registry, 1).expect("first reservation succeeds");
        let error = reserve_fake(&mut registry, 2).unwrap_err();
        assert!(error.to_string().contains("already running"), "{error}");
        assert_eq!(registry.len(), 1);
        assert!(registry.contains_key(&1));
        assert!(!registry.contains_key(&2));
    }

    #[test]
    fn completed_install_result_survives_next_reservation() {
        let mut registry: HashMap<u64, InstallOperation> = HashMap::new();
        reserve_fake(&mut registry, 1).expect("first reservation succeeds");
        registry[&1].status.lock().unwrap().phase = EngineInstallPhase::Completed;
        reserve_fake(&mut registry, 2).expect("next start succeeds after completion");
        assert_eq!(
            install_phase(&registry, 1),
            EngineInstallPhase::Completed,
            "the just-completed result stays addressable by ID for the UI poll"
        );
        assert_eq!(install_phase(&registry, 2), EngineInstallPhase::Running);
    }

    #[test]
    fn install_reservation_prunes_oldest_terminal_only_and_never_running() {
        let mut registry: HashMap<u64, InstallOperation> = HashMap::new();
        for id in 1..=32 {
            registry.insert(id, install_operation(id, EngineInstallPhase::Completed));
        }
        reserve_fake(&mut registry, 33).expect("reservation at the bound succeeds");
        assert_eq!(registry.len(), 32);
        assert!(!registry.contains_key(&1), "oldest terminal entry pruned");
        assert!(registry.contains_key(&2), "recent terminal entry retained");
        assert_eq!(install_phase(&registry, 33), EngineInstallPhase::Running);

        let mut registry: HashMap<u64, InstallOperation> = HashMap::new();
        registry.insert(1, install_operation(1, EngineInstallPhase::Running));
        for id in 2..=33 {
            registry.insert(id, install_operation(id, EngineInstallPhase::Completed));
        }
        let error = reserve_fake(&mut registry, 34).unwrap_err();
        assert!(error.to_string().contains("already running"), "{error}");
        assert_eq!(registry.len(), 33, "a rejected reservation prunes nothing");
        assert_eq!(
            install_phase(&registry, 1),
            EngineInstallPhase::Running,
            "the running entry is never pruned"
        );
    }
}
