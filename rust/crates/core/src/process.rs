use crate::config::PivonConfig;
use crate::engines::{EngineCompatibilityError, EngineKind, ModelRole};
#[cfg(windows)]
use crate::loopback_child::parse_listening_pid;
use crate::loopback_child::{listener_ready, verify_listener_owner, LoopbackChild};
use crate::native_diagnostics::{
    drain_output, runtime_diagnostic, DiagnosticPhase, NativeDiagnostic,
};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::process::Command;
use tokio::sync::{Mutex, Notify};
use tracing::info;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

/// Managed llama-server child process.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ServerConfigIdentity {
    engine: EngineKind,
    model_path: std::path::PathBuf,
    server_path: std::path::PathBuf,
    omlx_executable: Option<std::path::PathBuf>,
    omlx_paged_ssd_cache: bool,
    omlx_paged_ssd_cache_max_gb: u32,
    omlx_speculative_mode: crate::engines::OmlxSpeculativeMode,
    server_host: String,
    server_port: u16,
    gpu_layers: i32,
    context_length: usize,
    kv_cache: crate::tuning::KvCacheType,
    speculative: bool,
    parallel_slots: Option<u32>,
    budget_mb: Option<u64>,
    loop_head_id: Option<String>,
    loop_head_active: bool,
}

impl ServerConfigIdentity {
    fn from_config(config: &PivonConfig) -> Self {
        let loop_cfg = config.loop_head_config();
        let loop_head_active =
            loop_cfg.loop_head_id.is_some() && loop_cfg.depth != crate::loop_heads::LoopDepth::Off;
        Self {
            engine: config.engine.kind,
            model_path: config.resolve_model_path(),
            server_path: config.resolve_active_llama_server_path(),
            omlx_executable: config.engine.omlx_executable.clone(),
            omlx_paged_ssd_cache: config.engine.omlx_paged_ssd_cache,
            omlx_paged_ssd_cache_max_gb: config.engine.omlx_paged_ssd_cache_max_gb,
            omlx_speculative_mode: config.engine.omlx_speculative_mode,
            server_host: config.server_host.clone(),
            server_port: config.server_port,
            gpu_layers: config.gpu_layers,
            context_length: config.context_length,
            kv_cache: config.engine.kv_cache,
            speculative: config.engine.speculative,
            parallel_slots: config.engine.parallel_slots,
            budget_mb: config.model_memory_budget_mb,
            loop_head_id: loop_cfg.loop_head_id,
            loop_head_active,
        }
    }
}

/// How to start one managed engine: program, arguments and extra environment.
#[derive(Debug, Clone, PartialEq, Eq)]
struct EngineLaunch {
    program: std::path::PathBuf,
    args: Vec<std::ffi::OsString>,
    env: Vec<(String, String)>,
    /// Argument values that must never reach logs.
    secret_values: Vec<String>,
}

impl EngineLaunch {
    fn for_config(
        config: &PivonConfig,
        model_path: &std::path::Path,
        plan: Option<&crate::tuning::LaunchPlan>,
    ) -> Result<Self> {
        match config.engine.kind {
            EngineKind::LlamaCpp | EngineKind::BonsaiLlama => {
                let program = config.resolve_active_llama_server_path();
                if !program.exists() {
                    if config.engine.kind == EngineKind::BonsaiLlama {
                        anyhow::bail!(
                            "Bonsai llama-server executable not found at: {}. Install Bonsai llama.cpp from Setup or Settings, or choose another engine.",
                            program.display()
                        );
                    }
                    anyhow::bail!(
                        "llama-server executable not found at: {}",
                        program.display()
                    );
                }
                let plan = plan.ok_or_else(|| {
                    anyhow::anyhow!("{} needs a launch plan", config.engine.kind)
                })?;
                // Like every other flag, only when this build lists it.
                let caps = crate::engine_caps::probe(&program);
                let api_key = caps
                    .as_ref()
                    .is_some_and(|caps| caps.has("--api-key"))
                    .then(managed_engine_api_key);
                let slot_save_path = caps
                    .as_ref()
                    .is_some_and(|caps| caps.has("--slot-save-path"))
                    .then(|| config.resolve_data_dir().join("cache").join("slots"))
                    .filter(|dir| std::fs::create_dir_all(dir).is_ok());
                let mut launch = Self::llama_cpp(config, program, model_path, &plan.args, api_key);
                if let Some(slot_dir) = slot_save_path {
                    launch.args.push("--slot-save-path".into());
                    launch.args.push(slot_dir.into_os_string());
                }
                Ok(launch)
            }
            EngineKind::Omlx => {
                if let Some((verified_head, _num_loops)) = config.resolve_active_loop_head()? {
                    return Self::mlx_loop_server(
                        config,
                        model_path,
                        &verified_head.dir,
                        managed_engine_api_key(),
                    );
                }
                let program = crate::engines::find_omlx_executable(
                    config.engine.omlx_executable.as_deref(),
                )
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "oMLX is not installed. Install it (brew install jundot/omlx/omlx) or choose another engine."
                    )
                })?;
                let model_dir = model_path.parent().ok_or_else(|| {
                    anyhow::anyhow!("MLX model folder {} has no parent", model_path.display())
                })?;
                let base_path = config.resolve_data_dir().join("engines").join("omlx");
                std::fs::create_dir_all(&base_path).with_context(|| {
                    format!("failed to create oMLX state folder {}", base_path.display())
                })?;
                if config.engine.omlx_paged_ssd_cache {
                    let cache_dir = base_path.join("paged-ssd-cache");
                    let _ = std::fs::create_dir_all(&cache_dir);
                }
                if let Some(model_id) = model_path.file_name().and_then(|n| n.to_str()) {
                    sync_omlx_model_settings(
                        &base_path,
                        model_id,
                        config.engine.omlx_speculative_mode,
                    )?;
                }
                Ok(Self::omlx(
                    config,
                    program,
                    model_dir,
                    &base_path,
                    managed_engine_api_key(),
                ))
            }
            EngineKind::OpenaiCompatible => {
                anyhow::bail!("external servers are not launched by Pivon")
            }
        }
    }

    /// The model, the tuning plan's arguments, the listen address, then the
    /// API key when the build supports one.
    fn llama_cpp(
        config: &PivonConfig,
        program: std::path::PathBuf,
        model_path: &std::path::Path,
        plan_args: &[String],
        api_key: Option<&str>,
    ) -> Self {
        let mut args: Vec<std::ffi::OsString> =
            vec!["-m".into(), model_path.as_os_str().to_owned()];
        args.extend(plan_args.iter().map(Into::into));
        args.extend([
            "--host".into(),
            config.server_host.clone().into(),
            "--port".into(),
            config.server_port.to_string().into(),
        ]);
        let mut secret_values = Vec::new();
        if let Some(key) = api_key {
            args.extend(["--api-key".into(), key.into()]);
            secret_values.push(key.to_string());
        }
        Self {
            program,
            args,
            env: Vec::new(),
            secret_values,
        }
    }

    /// Headless oMLX with private state, a per-process API key (its HTTP
    /// layer allows any web origin) and loopback binding from config.
    fn omlx(
        config: &PivonConfig,
        program: std::path::PathBuf,
        model_dir: &std::path::Path,
        base_path: &std::path::Path,
        api_key: &str,
    ) -> Self {
        let mut args: Vec<std::ffi::OsString> = vec![
            "serve".into(),
            "--model-dir".into(),
            model_dir.as_os_str().to_owned(),
            "--host".into(),
            config.server_host.clone().into(),
            "--port".into(),
            config.server_port.to_string().into(),
            "--base-path".into(),
            base_path.as_os_str().to_owned(),
            "--api-key".into(),
            api_key.into(),
            "--headless".into(),
            "--no-hf-cache".into(),
            "--log-level".into(),
            "warning".into(),
        ];
        if config.engine.omlx_paged_ssd_cache {
            let max_gb = config.engine.omlx_paged_ssd_cache_max_gb.clamp(1, 64);
            args.extend([
                "--paged-ssd-cache-dir".into(),
                base_path.join("paged-ssd-cache").into_os_string(),
                "--paged-ssd-cache-max-size".into(),
                format!("{max_gb}GB").into(),
            ]);
        } else {
            args.push("--no-cache".into());
        }
        Self {
            program,
            args,
            // Model downloads happen through Pivon's own consented flow.
            env: vec![("HF_HUB_OFFLINE".to_string(), "1".to_string())],
            secret_values: vec![api_key.to_string()],
        }
    }

    /// Transparent MLX Loop Head runner (`scripts/mlx_loop_server/server.py`)
    /// spawned on loopback with the same private per-profile API key.
    fn mlx_loop_server(
        config: &PivonConfig,
        model_path: &std::path::Path,
        loop_head_dir: &std::path::Path,
        api_key: &str,
    ) -> Result<Self> {
        let script = resolve_mlx_loop_server_script(config)?;
        let script_dir = script.parent().unwrap_or_else(|| std::path::Path::new("."));
        let python = resolve_mlx_loop_python(config.engine.omlx_executable.as_deref(), script_dir);
        let args: Vec<std::ffi::OsString> = vec![
            script.as_os_str().to_owned(),
            "--host".into(),
            config.server_host.clone().into(),
            "--port".into(),
            config.server_port.to_string().into(),
            "--model".into(),
            model_path.as_os_str().to_owned(),
            "--loop-head-dir".into(),
            loop_head_dir.as_os_str().to_owned(),
            "--api-key".into(),
            api_key.into(),
        ];
        Ok(Self {
            program: python,
            args,
            env: vec![("HF_HUB_OFFLINE".to_string(), "1".to_string())],
            secret_values: vec![api_key.to_string()],
        })
    }
}

fn resolve_mlx_loop_server_script(config: &PivonConfig) -> Result<std::path::PathBuf> {
    if let Ok(explicit) = std::env::var("PIVON_MLX_LOOP_SERVER") {
        let path = std::path::PathBuf::from(explicit.trim());
        if path.is_file() {
            return Ok(path);
        }
        anyhow::bail!("PIVON_MLX_LOOP_SERVER does not exist at {}", path.display());
    }
    let resolved = config.resolve_path(std::path::Path::new("scripts/mlx_loop_server/server.py"));
    if resolved.is_file() {
        return Ok(resolved);
    }
    anyhow::bail!("MLX loop server script not found at {}", resolved.display())
}

fn resolve_mlx_loop_python(
    omlx_executable: Option<&std::path::Path>,
    script_dir: &std::path::Path,
) -> std::path::PathBuf {
    if let Ok(explicit) = std::env::var("PIVON_MLX_LOOP_PYTHON") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return std::path::PathBuf::from(trimmed);
        }
    }
    let venv_python = script_dir.join(".venv").join("bin").join("python3");
    if venv_python.is_file() {
        return venv_python;
    }
    if let Some(omlx_path) = crate::engines::find_omlx_executable(omlx_executable) {
        if let Some(shebang_python) = read_python_shebang(&omlx_path) {
            return shebang_python;
        }
        let resolved = std::fs::canonicalize(&omlx_path).unwrap_or(omlx_path);
        if let Some(bin_dir) = resolved.parent() {
            let sibling = bin_dir.join("python3");
            if sibling.is_file() {
                return sibling;
            }
        }
    }
    std::path::PathBuf::from("python3")
}

fn read_python_shebang(script: &std::path::Path) -> Option<std::path::PathBuf> {
    use std::io::{BufRead, BufReader};
    let file = std::fs::File::open(script).ok()?;
    let mut reader = BufReader::new(file);
    let mut first_line = String::new();
    reader.read_line(&mut first_line).ok()?;
    let rest = first_line.strip_prefix("#!")?.trim();
    let interp = rest.split_whitespace().next()?;
    let path = std::path::PathBuf::from(interp);
    if path.is_file()
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("python"))
    {
        Some(path)
    } else {
        None
    }
}

/// Write or merge `mtp_enabled` / `dflash_enabled` for `model_id` inside
/// `<base_path>/model_settings.json` (oMLX's per-model settings file),
/// preserving any unrelated model entries and enforcing mutual exclusion.
pub(crate) fn sync_omlx_model_settings(
    base_path: &std::path::Path,
    model_id: &str,
    mode: crate::engines::OmlxSpeculativeMode,
) -> Result<()> {
    use crate::engines::OmlxSpeculativeMode;

    let path = base_path.join("model_settings.json");
    // Damaged input is refused (and left byte-for-byte untouched) rather
    // than discarded: silently starting from an empty map would drop
    // every other model's settings on the next write.
    let mut root: serde_json::Map<String, serde_json::Value> = if path.is_file() {
        let raw = std::fs::read_to_string(&path).with_context(|| {
            format!("could not read oMLX model settings at {}", path.display())
        })?;
        serde_json::from_str(&raw).with_context(|| {
            format!(
                "refusing to overwrite damaged oMLX model settings at {}",
                path.display()
            )
        })?
    } else {
        serde_json::Map::new()
    };

    let entry = root
        .entry(model_id.to_string())
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    if !entry.is_object() {
        anyhow::bail!(
            "refusing to overwrite oMLX model settings for '{model_id}' at {}: entry is not an object",
            path.display()
        );
    }
    if let Some(obj) = entry.as_object_mut() {
        match mode {
            OmlxSpeculativeMode::Off => {
                obj.insert("mtp_enabled".to_string(), serde_json::Value::Bool(false));
                obj.insert("dflash_enabled".to_string(), serde_json::Value::Bool(false));
            }
            OmlxSpeculativeMode::Mtp => {
                obj.insert("mtp_enabled".to_string(), serde_json::Value::Bool(true));
                obj.insert("dflash_enabled".to_string(), serde_json::Value::Bool(false));
            }
            OmlxSpeculativeMode::Dflash => {
                obj.insert("mtp_enabled".to_string(), serde_json::Value::Bool(false));
                obj.insert("dflash_enabled".to_string(), serde_json::Value::Bool(true));
            }
        }
    }

    let serialized = serde_json::to_string_pretty(&serde_json::Value::Object(root))?;
    crate::config::atomic_write_to_path(&path, serialized.as_bytes()).with_context(|| {
        format!("failed to write oMLX model settings at {}", path.display())
    })?;
    Ok(())
}

impl EngineLaunch {
    fn redacted_args(&self) -> String {
        self.args
            .iter()
            .map(|arg| {
                let arg = arg.to_string_lossy();
                if self
                    .secret_values
                    .iter()
                    .any(|secret| secret == arg.as_ref())
                {
                    "<redacted>".to_string()
                } else {
                    arg.into_owned()
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// API key for the engines Pivon starts (llama-server, its embedding
/// server and oMLX). Both servers allow every web origin, so without a key
/// any page in a browser could call them on loopback. Requests to a loopback
/// engine send it as a bearer token.
///
/// The key is kept in `engine-api-key` next to the user configuration, so a
/// server started by an earlier app process (Windows adoption) still accepts
/// requests. Tests use a process-local key and never touch the profile.
pub fn managed_engine_api_key() -> &'static str {
    static KEY: OnceLock<String> = OnceLock::new();
    KEY.get_or_init(|| {
        if cfg!(test) {
            return new_engine_api_key();
        }
        let path = crate::config::user_profile_root().join(ENGINE_API_KEY_FILE);
        load_or_create_engine_api_key(&path).unwrap_or_else(|error| {
            tracing::warn!(
                "could not keep the engine API key at {}: {error:#}; using a key for this run only",
                path.display()
            );
            new_engine_api_key()
        })
    })
}

const ENGINE_API_KEY_FILE: &str = "engine-api-key";

fn new_engine_api_key() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn valid_engine_api_key(text: &str) -> Option<String> {
    let key = text.trim();
    (key.len() >= 32 && key.chars().all(|c| c.is_ascii_alphanumeric())).then(|| key.to_string())
}

/// Read the stored key, or create it. Creation writes a private temporary
/// file and hard-links it into place, which fails if another process got
/// there first; that process's key is then used.
fn load_or_create_engine_api_key(path: &std::path::Path) -> Result<String> {
    for _ in 0..3 {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                if let Some(key) = valid_engine_api_key(&text) {
                    return Ok(key);
                }
                // Unreadable content: replace it with a fresh key.
                std::fs::remove_file(path)
                    .with_context(|| format!("failed to replace {}", path.display()))?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("failed to read {}", path.display()))
            }
        }
        let parent = path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("{} has no parent folder", path.display()))?;
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
        let key = new_engine_api_key();
        let temporary = parent.join(format!(
            "{ENGINE_API_KEY_FILE}.{}.tmp",
            uuid::Uuid::new_v4().simple()
        ));
        write_private_file(&temporary, key.as_bytes())?;
        let linked = std::fs::hard_link(&temporary, path);
        let _ = std::fs::remove_file(&temporary);
        match linked {
            Ok(()) => return Ok(key),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("failed to create {}", path.display()))
            }
        }
    }
    anyhow::bail!("{} kept changing while it was read", path.display())
}

fn write_private_file(path: &std::path::Path, contents: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .with_context(|| format!("failed to create {}", path.display()))?;
    file.write_all(contents)
        .and_then(|()| file.sync_all())
        .with_context(|| format!("failed to write {}", path.display()))
}

const SERVER_PIDFILE_NAME: &str = "llama-server.pid";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct ServerPidfile {
    pid: u32,
    port: u16,
    model_path: String,
    server_path: String,
    start_time: u64,
}

fn server_pidfile_path(config: &PivonConfig) -> PathBuf {
    config
        .resolve_data_dir()
        .join("run")
        .join(SERVER_PIDFILE_NAME)
}

fn canonical_or_raw(path: &Path) -> String {
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn process_start_time(pid: u32) -> Option<u64> {
    let mut system = sysinfo::System::new();
    let sys_pid = sysinfo::Pid::from_u32(pid);
    system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[sys_pid]));
    system.process(sys_pid).map(sysinfo::Process::start_time)
}

fn write_server_pidfile(path: &Path, pid: u32, config: &PivonConfig) -> Result<()> {
    let start_time = process_start_time(pid).unwrap_or(0);
    let record = ServerPidfile {
        pid,
        port: config.server_port,
        model_path: canonical_or_raw(&config.resolve_model_path()),
        server_path: canonical_or_raw(&config.resolve_active_llama_server_path()),
        start_time,
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let payload = serde_json::to_vec(&record)?;
    std::fs::write(path, payload)
        .with_context(|| format!("failed to write server pidfile {}", path.display()))
}

pub struct LlamaServerProcess {
    child: Option<LoopbackChild>,
    pid: Option<u32>,
    pidfile_path: Option<PathBuf>,
    is_alive: Arc<AtomicBool>,
    adopted: bool,
    identity: Option<ServerConfigIdentity>,
    diagnostic: Option<Arc<NativeDiagnostic>>,
    #[cfg(any(test, feature = "test-helpers"))]
    kill_started: Option<Arc<Notify>>,
    #[cfg(any(test, feature = "test-helpers"))]
    kill_release: Option<Arc<Notify>>,
    #[cfg(any(test, feature = "test-helpers"))]
    kill_error: Option<String>,
}

impl LlamaServerProcess {
    /// Launch llama-server.exe as a managed background child process.
    pub async fn spawn(config: &PivonConfig) -> Result<Self> {
        let model_full_path = config.resolve_model_path();
        let engine = config.engine.kind;
        if !engine.is_managed() {
            anyhow::bail!("{engine} is not started by Pivon; start it yourself and retry");
        }

        if engine.is_llama_server() && !model_full_path.exists() {
            anyhow::bail!("Model file not found at: {}", model_full_path.display());
        }
        if let Some(issue) = crate::engines::check_model(
            ModelRole::Chat,
            engine,
            EngineKind::LlamaCpp,
            &model_full_path,
        ) {
            return Err(anyhow::Error::new(EngineCompatibilityError(issue)));
        }
        let _ = config.resolve_active_loop_head()?;

        // llama.cpp / Bonsai settings come from the tuning planner: model facts
        // from the file header, machine facts and the binary's own flag list.
        let plan = if engine.is_llama_server() {
            Some(
                crate::tuning::plan_for_config(
                    config,
                    ProcessRegistry::global().live_server_pid(),
                )
                .map_err(|error| {
                    anyhow::anyhow!("Could not plan {}: {error}", model_full_path.display())
                })?,
            )
        } else {
            None
        };
        let launch = EngineLaunch::for_config(config, &model_full_path, plan.as_ref())?;
        let server_exe = launch.program.clone();

        let diagnostic = runtime_diagnostic()?;
        if let Some(diagnostic) = &diagnostic {
            diagnostic.claim_server_attempt()?;
            diagnostic.record_phase(DiagnosticPhase::AdmissionStarted)?;
            diagnostic.record_launch(
                None,
                &server_exe,
                &model_full_path,
                plan.as_ref()
                    .map_or(config.gpu_layers, |plan| plan.gpu_layers as i32),
                plan.as_ref()
                    .map_or(config.context_length, |plan| plan.context as usize),
                &config.server_host,
                config.server_port,
            )?;
        }
        // Admission: the plan already sized itself to free graphics memory
        // (NVML), the active budget and available RAM (unified on macOS); a
        // model that fits nowhere is refused with the planner's reasons.
        let admission =
            match &plan {
                Some(plan) if plan.strategy == crate::tuning::Strategy::TooBig => Err(
                    anyhow::anyhow!("{} {}", plan.headline(), plan.reasons.join(" ")),
                ),
                Some(_) => config.validate_gpu_layers(),
                None => Ok(()),
            };
        if let Some(plan) = &plan {
            info!(
                "Launch plan: {} {}",
                plan.headline(),
                plan.reasons.join(" ")
            );
        }
        if let Err(error) = admission {
            if let Some(diagnostic) = &diagnostic {
                diagnostic.record_phase(DiagnosticPhase::AdmissionFailed)?;
            }
            return Err(error);
        }
        if let Some(diagnostic) = &diagnostic {
            diagnostic.record_phase(DiagnosticPhase::AdmissionPassed)?;
        }

        info!(
            "Spawning {}: {} {}",
            engine,
            server_exe.display(),
            launch.redacted_args()
        );

        let mut cmd = Command::new(&server_exe);
        cmd.args(&launch.args)
            .envs(launch.env.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::null())
            .stdout(if diagnostic.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stderr(if diagnostic.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .kill_on_drop(true);

        // Own the whole child tree on Unix: the engine leads its own process
        // group so termination reaches any helpers it starts.
        #[cfg(unix)]
        cmd.process_group(0);

        // llama-server is a console executable. Prevent Windows from opening
        // a console window when the GUI or daemon starts it in the background.
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(error) => {
                if let Some(diagnostic) = &diagnostic {
                    let _ = diagnostic.record_error("spawn");
                }
                return Err(error).with_context(|| {
                    format!("Failed to spawn {engine}: {}", server_exe.display())
                });
            }
        };

        let pid = child.id();
        let pidfile_path = if engine.is_llama_server() {
            if let Some(pid) = pid {
                let path = server_pidfile_path(config);
                if let Err(error) = write_server_pidfile(&path, pid, config) {
                    tracing::warn!("could not write {}: {error:#}", path.display());
                    None
                } else {
                    Some(path)
                }
            } else {
                None
            }
        } else {
            None
        };
        let mut diagnostic_drains = Vec::new();
        if let Some(diagnostic) = &diagnostic {
            if let Some(stdout) = child.stdout.take() {
                diagnostic_drains.push(drain_output(stdout, diagnostic.clone(), "stdout"));
            }
            if let Some(stderr) = child.stderr.take() {
                diagnostic_drains.push(drain_output(stderr, diagnostic.clone(), "stderr"));
            }
        }
        let is_alive = Arc::new(AtomicBool::new(true));

        let mut process = Self {
            child: Some(LoopbackChild::new(
                child,
                None,
                Arc::new(Mutex::new(String::new())),
                diagnostic_drains,
            )),
            pid,
            pidfile_path,
            is_alive,
            adopted: false,
            identity: Some(ServerConfigIdentity::from_config(config)),
            diagnostic,
            #[cfg(any(test, feature = "test-helpers"))]
            kill_started: None,
            #[cfg(any(test, feature = "test-helpers"))]
            kill_release: None,
            #[cfg(any(test, feature = "test-helpers"))]
            kill_error: None,
        };
        if let Some(diagnostic) = &process.diagnostic {
            if let Err(error) = diagnostic.record_launch(
                pid,
                &server_exe,
                &model_full_path,
                plan.as_ref()
                    .map_or(config.gpu_layers, |plan| plan.gpu_layers as i32),
                plan.as_ref()
                    .map_or(config.context_length, |plan| plan.context as usize),
                &config.server_host,
                config.server_port,
            ) {
                return match process.kill().await {
                    Ok(_) => Err(error).context("failed to record spawned llama-server process; child was terminated and reaped"),
                    Err(cleanup_error) => Err(error).context(format!(
                        "failed to record spawned llama-server process; termination/reap also failed: {cleanup_error:#}"
                    )),
                };
            }
        }
        Ok(process)
    }

    /// Adopt an already-running configured llama-server process so the
    /// supervisor can control its lifecycle after a previous owner exited.
    pub async fn adopt_existing(config: &PivonConfig) -> Result<Option<Self>> {
        // Only llama-server engines have a verified identity check; other engines are
        // owned children only and a foreign listener is never adopted.
        if !config.engine.kind.is_llama_server() {
            return Ok(None);
        }
        let Some(pid) = find_configured_server_pid(config).await? else {
            return Ok(None);
        };

        info!(
            "Adopting existing llama-server process (PID {}) on {}:{}",
            pid, config.server_host, config.server_port
        );
        Ok(Some(Self {
            child: None,
            pid: Some(pid),
            pidfile_path: Some(server_pidfile_path(config)),
            is_alive: Arc::new(AtomicBool::new(true)),
            adopted: true,
            identity: Some(ServerConfigIdentity::from_config(config)),
            diagnostic: None,
            #[cfg(any(test, feature = "test-helpers"))]
            kill_started: None,
            #[cfg(any(test, feature = "test-helpers"))]
            kill_release: None,
            #[cfg(any(test, feature = "test-helpers"))]
            kill_error: None,
        }))
    }

    /// Internal test helper to construct a mock instance for unit and cross-crate testing without launching an executable.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn mock(pid: Option<u32>) -> Self {
        Self {
            child: None,
            pid,
            pidfile_path: None,
            is_alive: Arc::new(AtomicBool::new(true)),
            adopted: false,
            identity: None,
            diagnostic: None,
            kill_started: None,
            kill_release: None,
            kill_error: None,
        }
    }

    /// Internal test helper for a process whose configured identity is known.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn mock_configured(config: &PivonConfig, pid: Option<u32>) -> Self {
        let mut process = Self::mock(pid);
        process.identity = Some(ServerConfigIdentity::from_config(config));
        process
    }

    /// Internal test helper for pausing cleanup after ownership transfer.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn mock_blocking(
        pid: Option<u32>,
        kill_started: Arc<Notify>,
        kill_release: Arc<Notify>,
    ) -> Self {
        Self {
            child: None,
            pid,
            pidfile_path: None,
            is_alive: Arc::new(AtomicBool::new(true)),
            adopted: false,
            identity: None,
            diagnostic: None,
            kill_started: Some(kill_started),
            kill_release: Some(kill_release),
            kill_error: None,
        }
    }

    /// Internal test helper for exercising a failed termination request.
    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub fn mock_failing(pid: Option<u32>, error: impl Into<String>) -> Self {
        Self {
            child: None,
            pid,
            pidfile_path: None,
            is_alive: Arc::new(AtomicBool::new(true)),
            adopted: false,
            identity: None,
            diagnostic: None,
            kill_started: None,
            kill_release: None,
            kill_error: Some(error.into()),
        }
    }

    fn remove_pidfile(&mut self) {
        if let Some(path) = self.pidfile_path.take() {
            let _ = std::fs::remove_file(path);
        }
    }

    /// Kill the server child process and wait until the child has exited.
    /// Returns the elapsed duration in milliseconds.
    pub async fn kill(&mut self) -> Result<u64> {
        let start = Instant::now();
        #[cfg(any(test, feature = "test-helpers"))]
        {
            if let Some(error) = &self.kill_error {
                anyhow::bail!("{error}");
            }
            if let (Some(kill_started), Some(kill_release)) =
                (&self.kill_started, &self.kill_release)
            {
                kill_started.notify_waiters();
                kill_release.notified().await;
            }
        }
        if self.child.is_some() && self.is_alive() {
            info!(
                "Stopping {} process (PID {:?}) to free memory...",
                self.identity
                    .as_ref()
                    .map_or(EngineKind::LlamaCpp, |identity| identity.engine),
                self.pid
            );
            let status = self
                .child
                .as_mut()
                .expect("child presence was checked")
                .kill_and_reap(
                    Duration::from_secs(10),
                    Duration::from_secs(2),
                    "llama-server",
                )
                .await?;
            if let (Some(status), Some(diagnostic)) = (status, &self.diagnostic) {
                let _ = diagnostic.record_exit(&status);
            }
            self.child.take();
            self.remove_pidfile();
            self.is_alive.store(false, Ordering::SeqCst);
            self.pid = None;
            let duration_ms = start.elapsed().as_millis() as u64;
            info!("Inference server stopped in {} ms.", duration_ms);
            Ok(duration_ms)
        } else if self.adopted {
            let pid = self
                .pid
                .ok_or_else(|| anyhow::anyhow!("adopted llama-server has no process ID"))?;
            if !self.refresh_alive().await {
                self.pid = None;
                return Ok(0);
            }
            terminate_adopted_process(pid).await?;
            if process_exists(pid).await? {
                anyhow::bail!(
                    "adopted llama-server process {pid} still exists after termination request"
                );
            }
            self.remove_pidfile();
            self.is_alive.store(false, Ordering::SeqCst);
            self.pid = None;
            let duration_ms = start.elapsed().as_millis() as u64;
            info!(
                "Adopted llama-server process {} stopped in {} ms.",
                pid, duration_ms
            );
            Ok(duration_ms)
        } else {
            self.remove_pidfile();
            self.is_alive.store(false, Ordering::SeqCst);
            self.pid = None;
            Ok(0)
        }
    }

    /// Check if the process is currently alive.
    pub fn is_alive(&self) -> bool {
        self.is_alive.load(Ordering::SeqCst)
    }

    pub(crate) fn diagnostic(&self) -> Option<Arc<NativeDiagnostic>> {
        self.diagnostic.clone()
    }

    async fn refresh_alive(&mut self) -> bool {
        if !self.is_alive() {
            return false;
        }
        if self.child.is_some() {
            let status = self
                .child
                .as_mut()
                .expect("child presence was checked")
                .try_wait();
            match status {
                Ok(Some(status)) => {
                    if let Some(diagnostic) = &self.diagnostic {
                        let _ = diagnostic.record_exit(&status);
                    }
                    self.is_alive.store(false, Ordering::SeqCst);
                    self.pid = None;
                    if let Some(mut child) = self.child.take() {
                        child.reap_exited(Duration::from_secs(2)).await;
                    }
                    self.remove_pidfile();
                    false
                }
                Ok(None) => true,
                Err(_) => {
                    if let Some(diagnostic) = &self.diagnostic {
                        let _ = diagnostic.record_error("cleanup");
                    }
                    if let Some(mut child) = self.child.take() {
                        let _ = child
                            .kill_and_reap(
                                Duration::from_secs(10),
                                Duration::from_secs(2),
                                "llama-server",
                            )
                            .await;
                    }
                    self.remove_pidfile();
                    self.is_alive.store(false, Ordering::SeqCst);
                    self.pid = None;
                    false
                }
            }
        } else if !self.adopted {
            self.is_alive()
        } else {
            let Some(pid) = self.pid else {
                self.remove_pidfile();
                self.is_alive.store(false, Ordering::SeqCst);
                return false;
            };
            let Some(identity) = self.identity.as_ref() else {
                return self.is_alive();
            };
            let alive = process_matches_identity(pid, identity).await;
            if !alive {
                self.remove_pidfile();
                self.is_alive.store(false, Ordering::SeqCst);
                self.pid = None;
            }
            alive
        }
    }

    /// Retrieve the OS process ID if running.
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    fn identity(&self) -> Option<&ServerConfigIdentity> {
        self.identity.as_ref()
    }
}

async fn find_configured_server_pid(config: &PivonConfig) -> Result<Option<u32>> {
    #[cfg(windows)]
    {
        let output = tokio::process::Command::new("netstat")
            .args(["-ano", "-p", "tcp"])
            .creation_flags(0x08000000)
            .output()
            .await
            .context("failed to inspect listening TCP processes")?;
        if !output.status.success() {
            anyhow::bail!("netstat failed while locating llama-server");
        }

        let Some(pid) =
            parse_listening_pid(&String::from_utf8_lossy(&output.stdout), config.server_port)
        else {
            return Ok(None);
        };

        let expected_name = config
            .resolve_active_llama_server_path()
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("llama-server.exe")
            .to_owned();
        let identity = ServerConfigIdentity::from_config(config);
        if !process_name(pid)
            .await?
            .as_deref()
            .is_some_and(|name| name.eq_ignore_ascii_case(&expected_name))
        {
            return Ok(None);
        }
        Ok(process_matches_identity(pid, &identity)
            .await
            .then_some(pid))
    }

    #[cfg(not(windows))]
    {
        let pidfile = server_pidfile_path(config);
        let Ok(raw) = std::fs::read(&pidfile) else {
            return Ok(None);
        };
        let Ok(record) = serde_json::from_slice::<ServerPidfile>(&raw) else {
            let _ = std::fs::remove_file(&pidfile);
            return Ok(None);
        };
        if record.start_time == 0 {
            return Ok(None);
        }
        let expected_model = canonical_or_raw(&config.resolve_model_path());
        let expected_server = canonical_or_raw(&config.resolve_active_llama_server_path());
        if record.port != config.server_port
            || record.model_path != expected_model
            || record.server_path != expected_server
        {
            return Ok(None);
        }

        let mut system = sysinfo::System::new();
        let sys_pid = sysinfo::Pid::from_u32(record.pid);
        system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[sys_pid]));
        let Some(proc_info) = system.process(sys_pid) else {
            let _ = std::fs::remove_file(&pidfile);
            return Ok(None);
        };
        if proc_info.start_time() != record.start_time
            || matches!(
                proc_info.status(),
                sysinfo::ProcessStatus::Zombie | sysinfo::ProcessStatus::Dead
            )
        {
            let _ = std::fs::remove_file(&pidfile);
            return Ok(None);
        }
        Ok(Some(record.pid))
    }
}

#[cfg(windows)]
async fn process_name(pid: u32) -> Result<Option<String>> {
    let output = tokio::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .creation_flags(0x08000000)
        .output()
        .await
        .context("failed to inspect llama-server process")?;
    let first_field = String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| line.strip_prefix('"'))
        .and_then(|line| line.split('"').next())
        .map(str::to_owned);
    Ok(first_field)
}

#[cfg(windows)]
async fn process_executable_and_command_line(
    pid: u32,
) -> Result<Option<(std::path::PathBuf, String)>> {
    let output = tokio::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!(
                "Get-CimInstance Win32_Process -Filter 'ProcessId = {pid}' -ErrorAction SilentlyContinue | Select-Object ExecutablePath,CommandLine | ConvertTo-Json -Compress"
            ),
        ])
        .creation_flags(0x08000000)
        .output()
        .await
        .context("failed to inspect llama-server process metadata")?;
    if !output.status.success() {
        return Ok(None);
    }
    let raw = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if raw.is_empty() {
        return Ok(None);
    }
    let parsed: serde_json::Value = match serde_json::from_str(&raw) {
        Ok(value) => value,
        Err(_) => return Ok(None),
    };
    let exe = parsed
        .get("ExecutablePath")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let cmd = parsed
        .get("CommandLine")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match (exe, cmd) {
        (Some(exe), Some(cmd)) => Ok(Some((exe.into(), cmd.to_string()))),
        _ => Ok(None),
    }
}

async fn terminate_adopted_process(pid: u32) -> Result<()> {
    #[cfg(windows)]
    {
        let output = tokio::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(0x08000000)
            .output()
            .await
            .with_context(|| format!("failed to terminate adopted process {pid}"))?;
        if !output.status.success() {
            let details = String::from_utf8_lossy(&output.stderr);
            anyhow::bail!(
                "taskkill could not terminate adopted llama-server process {pid}: {}",
                details.trim()
            );
        }
        Ok(())
    }

    #[cfg(unix)]
    {
        let output = tokio::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .output()
            .await
            .with_context(|| format!("failed to terminate adopted process {pid}"))?;
        if !output.status.success() {
            let details = String::from_utf8_lossy(&output.stderr);
            anyhow::bail!(
                "kill could not terminate adopted llama-server process {pid}: {}",
                details.trim()
            );
        }
        Ok(())
    }

    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
        anyhow::bail!("adopted llama-server control is unsupported on this platform");
    }
}

#[cfg(windows)]
async fn process_exists(pid: u32) -> Result<bool> {
    Ok(process_name(pid).await?.is_some())
}

async fn process_matches_identity(pid: u32, identity: &ServerConfigIdentity) -> bool {
    #[cfg(windows)]
    {
        let Some(name) = process_name(pid).await.ok().flatten() else {
            return false;
        };
        let Some(expected_name) = identity
            .server_path
            .file_name()
            .and_then(|name| name.to_str())
        else {
            return false;
        };
        if !name.eq_ignore_ascii_case(expected_name) {
            return false;
        }
        let Some((actual_path, command_line)) = process_executable_and_command_line(pid)
            .await
            .ok()
            .flatten()
        else {
            return false;
        };
        let expected_path = std::fs::canonicalize(&identity.server_path)
            .unwrap_or_else(|_| identity.server_path.clone());
        let actual_path = std::fs::canonicalize(actual_path).unwrap_or_default();
        if actual_path != expected_path {
            return false;
        }
        command_line_matches_identity(&command_line, identity)
    }

    #[cfg(not(windows))]
    {
        let _ = identity;
        process_exists(pid).await.unwrap_or(false)
    }
}

#[cfg(windows)]
fn command_line_matches_identity(command_line: &str, identity: &ServerConfigIdentity) -> bool {
    let args = split_windows_command_line(command_line);
    let lower_args: Vec<_> = args.iter().map(|arg| arg.to_ascii_lowercase()).collect();
    let value_after = |flag: &str| {
        lower_args
            .iter()
            .position(|arg| arg == flag)
            .and_then(|index| lower_args.get(index + 1))
    };
    value_after("-m").is_some_and(|value| same_path_text(value, &identity.model_path))
        && value_after("--host")
            .is_some_and(|value| value == &identity.server_host.to_ascii_lowercase())
        && value_after("--port").is_some_and(|value| value == &identity.server_port.to_string())
}

#[cfg(windows)]
fn same_path_text(actual: &str, expected: &std::path::Path) -> bool {
    let actual = std::fs::canonicalize(actual).unwrap_or_else(|_| std::path::PathBuf::from(actual));
    let expected = std::fs::canonicalize(expected).unwrap_or_else(|_| expected.to_path_buf());
    actual
        .to_string_lossy()
        .eq_ignore_ascii_case(&expected.to_string_lossy())
}

#[cfg(windows)]
fn split_windows_command_line(command_line: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for character in command_line.chars() {
        match character {
            '"' => quoted = !quoted,
            character if character.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            character => current.push(character),
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}

#[cfg(unix)]
async fn process_exists(pid: u32) -> Result<bool> {
    let output = tokio::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .output()
        .await
        .with_context(|| format!("failed to inspect process {pid}"))?;
    Ok(output.status.success())
}

#[cfg(not(any(windows, unix)))]
async fn process_exists(_pid: u32) -> Result<bool> {
    Ok(false)
}

async fn is_healthy(client: &reqwest::Client, config: &PivonConfig) -> bool {
    if config.validate_offline_endpoints().is_err() {
        return false;
    }
    let mut request = client
        .get(format!(
            "http://{}{}",
            crate::engine::format_host_port(&config.server_host, config.server_port),
            config.engine.kind.health_path()
        ))
        .timeout(Duration::from_secs(2));
    if config.engine.kind.is_managed() && crate::engine::is_loopback_host(&config.server_host) {
        request = request.bearer_auth(managed_engine_api_key());
    }
    if crate::engine::is_loopback_host(&config.server_host) {
        request
            .send()
            .await
            .is_ok_and(|response| response.status().is_success())
    } else {
        pivon_tools::run_with_public_policy(
            async move { request.send().await.map_err(anyhow::Error::from) },
            "remote inference health check",
        )
        .await
        .is_ok_and(|response| response.status().is_success())
    }
}

async fn ensure_managed_port_available(config: &PivonConfig) -> Result<()> {
    match tokio::net::TcpListener::bind((config.server_host.as_str(), config.server_port)).await {
        Ok(listener) => {
            drop(listener);
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
            anyhow::bail!(
                "{} cannot start because {}:{} is already in use by another process; stop the existing process or change the server port",
                config.engine.kind,
                config.server_host,
                config.server_port
            );
        }
        Err(error) => Err(error).with_context(|| {
            format!(
                "failed to verify availability of {}:{} before starting {}",
                config.server_host, config.server_port, config.engine.kind
            )
        }),
    }
}

/// Wait for health while watching the owned child. Returns `Ok(false)` on
/// timeout and an error as soon as the child exits (for example, a model the
/// engine cannot load), instead of waiting out the full timeout.
async fn wait_for_owned_health(
    process: &mut LlamaServerProcess,
    client: &reqwest::Client,
    config: &PivonConfig,
    timeout: Duration,
) -> Result<bool> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if !process.refresh_alive().await {
            let engine = config.engine.kind;
            anyhow::bail!(
                "{engine} exited during startup; the model may be unsupported by this {engine} build or the port may be in use"
            );
        }
        // Authenticate only after an OS ownership check, including on retries.
        let owned = !config.engine.kind.is_managed()
            || listener_ready(config.server_port, process.pid(), "managed inference server")
                .await
                .map_err(anyhow::Error::msg)?;
        if owned && is_healthy(client, config).await {
            return Ok(true);
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(false);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Lifecycle state of the configured inference server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleState {
    Unloaded,
    Loading,
    Ready,
    Unloading,
    Failed,
}

impl LifecycleState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unloaded => "unloaded",
            Self::Loading => "loading",
            Self::Ready => "ready",
            Self::Unloading => "unloading",
            Self::Failed => "failed",
        }
    }

    fn as_u8(self) -> u8 {
        match self {
            Self::Unloaded => 0,
            Self::Loading => 1,
            Self::Ready => 2,
            Self::Unloading => 3,
            Self::Failed => 4,
        }
    }

    fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Loading,
            2 => Self::Ready,
            3 => Self::Unloading,
            4 => Self::Failed,
            _ => Self::Unloaded,
        }
    }
}

struct LifecycleInner {
    state: LifecycleState,
    last_error: Option<String>,
    active_config: Option<ServerConfigIdentity>,
}

/// A counted RAII lease for foreground, scheduled, or summarization inference.
#[derive(Debug)]
pub struct InferenceLease {
    active_leases: Arc<AtomicUsize>,
    lease_notify: Arc<Notify>,
}

impl Drop for InferenceLease {
    fn drop(&mut self) {
        self.active_leases.fetch_sub(1, Ordering::SeqCst);
        self.lease_notify.notify_waiters();
    }
}

/// Centralized Process Registry singleton ensuring single ownership of the active
/// `llama-server.exe` instance between `InferenceEngine` and `SleepWakeController`.
pub struct ProcessRegistry {
    server_process: Arc<Mutex<Option<LlamaServerProcess>>>,
    live_pid: Arc<AtomicU32>,
    active_leases: Arc<AtomicUsize>,
    lease_notify: Arc<Notify>,
    lifecycle: Arc<Mutex<LifecycleInner>>,
    lifecycle_state: Arc<AtomicU8>,
    lifecycle_notify: Arc<Notify>,
    last_activity_epoch_ms: Arc<AtomicI64>,
    prewarm_cancel: std::sync::Mutex<Option<tokio_util::sync::CancellationToken>>,
    is_prewarming: AtomicBool,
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
            live_pid: Arc::new(AtomicU32::new(0)),
            active_leases: Arc::new(AtomicUsize::new(0)),
            lease_notify: Arc::new(Notify::new()),
            lifecycle: Arc::new(Mutex::new(LifecycleInner {
                state: LifecycleState::Unloaded,
                last_error: None,
                active_config: None,
            })),
            lifecycle_state: Arc::new(AtomicU8::new(LifecycleState::Unloaded.as_u8())),
            lifecycle_notify: Arc::new(Notify::new()),
            last_activity_epoch_ms: Arc::new(AtomicI64::new(now_ms)),
            prewarm_cancel: std::sync::Mutex::new(None),
            is_prewarming: AtomicBool::new(false),
        }
    }

    /// Register a fresh cancellation token for a background KV prefix prewarm,
    /// cancelling any earlier in-flight prewarm first.
    pub fn begin_prewarm(&self) -> tokio_util::sync::CancellationToken {
        let token = tokio_util::sync::CancellationToken::new();
        if let Ok(mut guard) = self.prewarm_cancel.lock() {
            if let Some(prev) = guard.replace(token.clone()) {
                prev.cancel();
            }
            self.is_prewarming.store(true, Ordering::SeqCst);
        }
        token
    }

    /// Cancel any in-flight background KV prefix prewarm immediately (for
    /// example when a real user turn starts or the server unloads).
    pub fn cancel_prewarm(&self) {
        if let Ok(mut guard) = self.prewarm_cancel.lock() {
            self.is_prewarming.store(false, Ordering::SeqCst);
            if let Some(token) = guard.take() {
                token.cancel();
            }
        }
    }

    /// Clear active prewarm tracking when a prewarm task finishes normally
    /// without having been superseded or cancelled.
    pub fn end_prewarm(&self, token: &tokio_util::sync::CancellationToken) {
        if token.is_cancelled() {
            return;
        }
        if let Ok(mut guard) = self.prewarm_cancel.lock() {
            if guard.as_ref().is_some_and(|active| !active.is_cancelled()) {
                *guard = None;
                self.is_prewarming.store(false, Ordering::SeqCst);
            }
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

    /// Return the OS PID of the currently registered live server, if any.
    pub fn live_server_pid(&self) -> Option<u32> {
        let pid = self.live_pid.load(Ordering::SeqCst);
        (pid != 0).then_some(pid)
    }

    pub fn lifecycle_state(&self) -> LifecycleState {
        LifecycleState::from_u8(self.lifecycle_state.load(Ordering::SeqCst))
    }

    pub fn lifecycle_error(&self) -> Option<String> {
        self.lifecycle
            .try_lock()
            .ok()
            .and_then(|inner| inner.last_error.clone())
    }

    pub fn active_lease_count(&self) -> usize {
        self.active_leases.load(Ordering::SeqCst)
    }

    #[cfg(any(test, feature = "test-helpers"))]
    #[doc(hidden)]
    pub async fn mark_ready_for_test(&self) {
        let process_slot = self.get_server_process();
        let mut process = process_slot.lock().await;
        if process.is_none() {
            *process = Some(LlamaServerProcess::mock(Some(1)));
        }
        let pid = process.as_ref().and_then(LlamaServerProcess::pid).unwrap_or(0);
        self.live_pid.store(pid, Ordering::SeqCst);
        drop(process);
        self.set_lifecycle_state(LifecycleState::Ready, None).await;
    }

    /// Acquire one foreground inference lease and reset the inactivity timer.
    /// The lifecycle mutex makes the state check and lease increment one
    /// admission operation, so unload cannot race it.
    pub async fn acquire_inference_lease(&self) -> Result<InferenceLease> {
        self.acquire_inference_lease_inner(true).await
    }

    /// Acquire one background inference lease (e.g. Dreamer Pass 3) without
    /// resetting inactivity tracking.
    pub async fn acquire_background_inference_lease(&self) -> Result<InferenceLease> {
        self.acquire_inference_lease_inner(false).await
    }

    async fn acquire_inference_lease_inner(&self, record_activity: bool) -> Result<InferenceLease> {
        let external = {
            let inner = self.lifecycle.lock().await;
            if inner.state != LifecycleState::Ready {
                anyhow::bail!(
                    "inference is unavailable while server lifecycle is {}",
                    inner.state.as_str()
                );
            }
            inner
                .active_config
                .as_ref()
                .is_some_and(|identity| !identity.engine.is_managed())
        };
        // An external server has no owned process; readiness was established
        // by its health check.
        if !external && !self.has_live_process().await {
            let mut inner = self.lifecycle.lock().await;
            if inner.state == LifecycleState::Ready {
                inner.state = LifecycleState::Failed;
                inner.last_error =
                    Some("configured llama-server process is no longer alive".to_string());
                self.lifecycle_state
                    .store(LifecycleState::Failed.as_u8(), Ordering::SeqCst);
                self.lifecycle_notify.notify_waiters();
            }
            anyhow::bail!(
                "inference is unavailable because the configured llama-server process is not alive"
            );
        }

        let inner = self.lifecycle.lock().await;
        if inner.state != LifecycleState::Ready {
            anyhow::bail!(
                "inference is unavailable while server lifecycle is {}",
                inner.state.as_str()
            );
        }
        self.cancel_prewarm();
        self.active_leases.fetch_add(1, Ordering::SeqCst);
        if record_activity {
            self.record_activity();
        }
        Ok(InferenceLease {
            active_leases: self.active_leases.clone(),
            lease_notify: self.lease_notify.clone(),
        })
    }

    pub fn is_generating(&self) -> bool {
        self.active_lease_count() > 0 || self.is_prewarming.load(Ordering::SeqCst)
    }

    /// Ensure the configured server is healthy and represented by the registry.
    /// Concurrent callers wait for the one owner performing startup.
    pub async fn ensure_server_ready(
        &self,
        config: &PivonConfig,
        client: &reqwest::Client,
    ) -> Result<u64> {
        let health_client = crate::engine::inference_client(Duration::from_secs(2))
            .unwrap_or_else(|_| client.clone());
        let desired_identity = ServerConfigIdentity::from_config(config);
        loop {
            let notified = self.lifecycle_notify.notified();
            let claim = {
                let mut inner = self.lifecycle.lock().await;
                match inner.state {
                    LifecycleState::Loading | LifecycleState::Unloading => None,
                    LifecycleState::Ready
                        if inner.active_config.as_ref() == Some(&desired_identity) =>
                    {
                        Some(false)
                    }
                    LifecycleState::Ready => {
                        if self.active_lease_count() > 0 {
                            anyhow::bail!(
                                "cannot replace the inference server while {} inference lease(s) are active",
                                self.active_lease_count()
                            );
                        }
                        inner.state = LifecycleState::Loading;
                        inner.active_config = None;
                        inner.last_error = None;
                        self.lifecycle_state
                            .store(LifecycleState::Loading.as_u8(), Ordering::SeqCst);
                        Some(true)
                    }
                    LifecycleState::Unloaded | LifecycleState::Failed => {
                        inner.state = LifecycleState::Loading;
                        inner.active_config = None;
                        inner.last_error = None;
                        self.lifecycle_state
                            .store(LifecycleState::Loading.as_u8(), Ordering::SeqCst);
                        Some(true)
                    }
                }
            };

            let Some(owns_transition) = claim else {
                notified.await;
                continue;
            };

            if !owns_transition {
                let registered = self.has_live_process().await;
                if registered && config.engine.kind.is_managed() {
                    verify_listener_owner(config.server_port, self.live_server_pid(), "managed inference server")
                        .await
                        .map_err(anyhow::Error::msg)?;
                }
                let healthy = (registered || !config.engine.kind.is_managed())
                    && is_healthy(&health_client, config).await;
                if healthy && registered {
                    return Ok(0);
                }
                if registered && self.active_lease_count() > 0 {
                    // An active inference lease is in flight; do not tear down
                    // the live server on a transient /health timeout.
                    return Ok(0);
                }

                let mut inner = self.lifecycle.lock().await;
                if inner.state == LifecycleState::Ready {
                    inner.state = LifecycleState::Loading;
                    inner.active_config = None;
                    inner.last_error = None;
                    self.lifecycle_state
                        .store(LifecycleState::Loading.as_u8(), Ordering::SeqCst);
                } else {
                    continue;
                }
            }

            let mut transition = LifecycleTransitionGuard::new(
                self.lifecycle.clone(),
                self.lifecycle_state.clone(),
                self.lifecycle_notify.clone(),
            );
            let started = Instant::now();
            let result = self.start_server(config, &health_client).await;
            match result {
                Ok(()) => {
                    self.set_lifecycle_state(LifecycleState::Ready, None).await;
                    transition.commit();
                    return Ok(started.elapsed().as_millis() as u64);
                }
                Err(error) => {
                    self.set_lifecycle_state(LifecycleState::Failed, Some(error.to_string()))
                        .await;
                    transition.commit();
                    return Err(error);
                }
            }
        }
    }

    async fn start_server(&self, config: &PivonConfig, client: &reqwest::Client) -> Result<()> {
        let can_probe = if config.engine.kind.is_managed() {
            let candidate = if self.has_live_process().await {
                self.live_server_pid()
            } else if config.engine.kind.is_llama_server() {
                find_configured_server_pid(config).await?
            } else {
                None
            };
            match candidate {
                Some(pid) => listener_ready(config.server_port, Some(pid), "managed inference server")
                    .await
                    .map_err(anyhow::Error::msg)?,
                None => false,
            }
        } else {
            true
        };
        if can_probe && is_healthy(client, config).await && self.ensure_server_registered(config).await? {
            return Ok(());
        }

        let engine = config.engine.kind;
        if !engine.is_managed() {
            anyhow::bail!(
                "{engine} at {}:{} is not responding; start it and retry",
                config.server_host,
                config.server_port
            );
        }

        self.cancel_prewarm();
        if let Some(mut stale) = self.take_server_process().await {
            if let Err(error) = stale.kill().await {
                if stale.is_alive() {
                    let restored_pid = stale.pid().unwrap_or(0);
                    let mut guard = self.server_process.lock().await;
                    *guard = Some(stale);
                    self.live_pid.store(restored_pid, Ordering::SeqCst);
                }
                return Err(error.context("failed to replace the existing llama-server"));
            }
        }

        // Refuse to spawn when a foreign listener already holds the port;
        // otherwise `wait_for_owned_health` would accept the foreign `/health`
        // response while our child is still loading and about to fail `bind()`.
        ensure_managed_port_available(config).await?;

        let mut process = LlamaServerProcess::spawn(config).await?;
        if !wait_for_owned_health(&mut process, client, config, Duration::from_secs(45)).await? {
            let _ = process.kill().await;
            if engine == EngineKind::LlamaCpp {
                anyhow::bail!("llama-server failed to become ready within timeout");
            }
            anyhow::bail!("{engine} failed to become ready within timeout");
        }
        // Health may have been answered by a foreign listener on the port if
        // our child failed to bind; require that our child is still running.
        if !process.refresh_alive().await {
            if engine == EngineKind::LlamaCpp {
                anyhow::bail!("llama-server exited before becoming ready");
            }
            anyhow::bail!("{engine} exited before becoming ready");
        }
        if let Some(diagnostic) = process.diagnostic() {
            if let Err(error) = diagnostic.record_phase(DiagnosticPhase::ServerReady) {
                let mut process = process;
                let _ = process.kill().await;
                return Err(error).context("failed to record llama-server readiness");
            }
        }
        let spawned_pid = process.pid().unwrap_or(0);
        let mut guard = self.server_process.lock().await;
        *guard = Some(process);
        drop(guard);
        self.live_pid.store(spawned_pid, Ordering::SeqCst);
        let mut inner = self.lifecycle.lock().await;
        inner.active_config = Some(ServerConfigIdentity::from_config(config));
        Ok(())
    }

    /// Atomically exclude lifecycle changes from active inference and unload.
    pub async fn unload_server(&self) -> Result<u64> {
        self.cancel_prewarm();
        loop {
            let notified = self.lifecycle_notify.notified();
            let should_wait = {
                let mut inner = self.lifecycle.lock().await;
                if self.active_lease_count() > 0 {
                    anyhow::bail!(
                        "cannot unload while {} inference lease(s) are active",
                        self.active_lease_count()
                    );
                }
                match inner.state {
                    LifecycleState::Loading | LifecycleState::Unloading => true,
                    LifecycleState::Unloaded => return Ok(0),
                    LifecycleState::Ready | LifecycleState::Failed => {
                        inner.state = LifecycleState::Unloading;
                        inner.last_error = None;
                        self.lifecycle_state
                            .store(LifecycleState::Unloading.as_u8(), Ordering::SeqCst);
                        false
                    }
                }
            };
            if should_wait {
                notified.await;
                continue;
            }

            let mut transition = LifecycleTransitionGuard::new(
                self.lifecycle.clone(),
                self.lifecycle_state.clone(),
                self.lifecycle_notify.clone(),
            );
            let start = Instant::now();
            let Some(process) = self.take_server_process().await else {
                self.set_lifecycle_state(LifecycleState::Unloaded, None)
                    .await;
                transition.commit();
                return Ok(start.elapsed().as_millis() as u64);
            };

            let cleanup = tokio::spawn(finish_unload(
                self.server_process.clone(),
                self.live_pid.clone(),
                self.lifecycle.clone(),
                self.lifecycle_state.clone(),
                self.lifecycle_notify.clone(),
                process,
                start,
            ));
            transition.commit();
            return match cleanup.await {
                Ok(result) => result,
                Err(error) => {
                    let error = anyhow::anyhow!("unload cleanup task failed: {error}");
                    self.set_lifecycle_state(LifecycleState::Failed, Some(error.to_string()))
                        .await;
                    Err(error)
                }
            };
        }
    }

    async fn take_server_process(&self) -> Option<LlamaServerProcess> {
        let taken = self.server_process.lock().await.take();
        if taken.is_some() {
            self.live_pid.store(0, Ordering::SeqCst);
        }
        taken
    }

    async fn has_live_process(&self) -> bool {
        let mut guard = self.server_process.lock().await;
        match guard.as_mut() {
            Some(process) => {
                let alive = process.refresh_alive().await;
                self.live_pid.store(
                    if alive {
                        process.pid().unwrap_or(0)
                    } else {
                        0
                    },
                    Ordering::SeqCst,
                );
                alive
            }
            None => {
                self.live_pid.store(0, Ordering::SeqCst);
                false
            }
        }
    }

    async fn set_lifecycle_state(&self, state: LifecycleState, error: Option<String>) {
        publish_lifecycle_state(
            self.lifecycle.clone(),
            self.lifecycle_state.clone(),
            self.lifecycle_notify.clone(),
            state,
            error,
        )
        .await;
    }

    /// Adopt a configured server that is already listening on its API port.
    ///
    /// Returns `true` when the registry has a live controllable server after
    /// this call. A healthy HTTP endpoint alone is not sufficient because the
    /// sleep path must be able to terminate the backing process.
    pub async fn ensure_server_registered(&self, config: &PivonConfig) -> Result<bool> {
        if !config.engine.kind.is_managed() {
            // An external server is ready when it answers; there is no owned
            // process to register. Record it so leases know not to require one.
            let mut inner = self.lifecycle.lock().await;
            inner.active_config = Some(ServerConfigIdentity::from_config(config));
            return Ok(true);
        }
        let desired_identity = ServerConfigIdentity::from_config(config);
        {
            let mut guard = self.server_process.lock().await;
            if let Some(process) = guard.as_mut() {
                if process.refresh_alive().await && process.identity() == Some(&desired_identity) {
                    let pid = process.pid().unwrap_or(0);
                    drop(guard);
                    self.live_pid.store(pid, Ordering::SeqCst);
                    let mut inner = self.lifecycle.lock().await;
                    inner.active_config = Some(desired_identity);
                    return Ok(true);
                }
            }
        }

        let Some(process) = LlamaServerProcess::adopt_existing(config).await? else {
            if self.lifecycle_state() == LifecycleState::Ready {
                self.set_lifecycle_state(
                    LifecycleState::Failed,
                    Some("configured llama-server process is no longer alive".to_string()),
                )
                .await;
            }
            return Ok(false);
        };

        let adopted_pid = process.pid().unwrap_or(0);
        let mut guard = self.server_process.lock().await;
        if guard.as_ref().is_none_or(|existing| !existing.is_alive()) {
            *guard = Some(process);
            self.live_pid.store(adopted_pid, Ordering::SeqCst);
        }
        drop(guard);
        let mut inner = self.lifecycle.lock().await;
        inner.active_config = Some(desired_identity);
        drop(inner);
        self.set_lifecycle_state(LifecycleState::Ready, None).await;
        Ok(true)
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

struct LifecycleTransitionGuard {
    lifecycle: Arc<Mutex<LifecycleInner>>,
    lifecycle_state: Arc<AtomicU8>,
    lifecycle_notify: Arc<Notify>,
    committed: bool,
}

impl LifecycleTransitionGuard {
    fn new(
        lifecycle: Arc<Mutex<LifecycleInner>>,
        lifecycle_state: Arc<AtomicU8>,
        lifecycle_notify: Arc<Notify>,
    ) -> Self {
        Self {
            lifecycle,
            lifecycle_state,
            lifecycle_notify,
            committed: false,
        }
    }

    fn commit(&mut self) {
        self.committed = true;
    }
}

impl Drop for LifecycleTransitionGuard {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let lifecycle = self.lifecycle.clone();
        let lifecycle_state = self.lifecycle_state.clone();
        let lifecycle_notify = self.lifecycle_notify.clone();
        self.lifecycle_state
            .store(LifecycleState::Failed.as_u8(), Ordering::SeqCst);
        self.lifecycle_notify.notify_waiters();

        if !try_mark_cancelled_transition(&lifecycle, &lifecycle_notify) {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let mut inner = lifecycle.lock().await;
                    if matches!(
                        inner.state,
                        LifecycleState::Loading | LifecycleState::Unloading
                    ) {
                        inner.state = LifecycleState::Failed;
                        inner.last_error = Some("lifecycle transition was cancelled".to_string());
                        lifecycle_state.store(LifecycleState::Failed.as_u8(), Ordering::SeqCst);
                    }
                    lifecycle_notify.notify_waiters();
                });
            }
        }
    }
}

fn try_mark_cancelled_transition(
    lifecycle: &Arc<Mutex<LifecycleInner>>,
    lifecycle_notify: &Notify,
) -> bool {
    let Ok(mut inner) = lifecycle.try_lock() else {
        return false;
    };
    if matches!(
        inner.state,
        LifecycleState::Loading | LifecycleState::Unloading
    ) {
        inner.state = LifecycleState::Failed;
        inner.last_error = Some("lifecycle transition was cancelled".to_string());
    }
    lifecycle_notify.notify_waiters();
    true
}

async fn finish_unload(
    server_process: Arc<Mutex<Option<LlamaServerProcess>>>,
    live_pid: Arc<AtomicU32>,
    lifecycle: Arc<Mutex<LifecycleInner>>,
    lifecycle_state: Arc<AtomicU8>,
    lifecycle_notify: Arc<Notify>,
    mut process: LlamaServerProcess,
    start: Instant,
) -> Result<u64> {
    match process.kill().await {
        Ok(kill_ms) => {
            live_pid.store(0, Ordering::SeqCst);
            publish_lifecycle_state(
                lifecycle,
                lifecycle_state,
                lifecycle_notify,
                LifecycleState::Unloaded,
                None,
            )
            .await;
            Ok(start.elapsed().as_millis().max(kill_ms as u128) as u64)
        }
        Err(error) => {
            if process.is_alive() {
                let restored_pid = process.pid().unwrap_or(0);
                let mut guard = server_process.lock().await;
                *guard = Some(process);
                live_pid.store(restored_pid, Ordering::SeqCst);
            }
            let message = error.to_string();
            publish_lifecycle_state(
                lifecycle,
                lifecycle_state,
                lifecycle_notify,
                LifecycleState::Failed,
                Some(message),
            )
            .await;
            Err(error.context("failed to unload llama-server"))
        }
    }
}

async fn publish_lifecycle_state(
    lifecycle: Arc<Mutex<LifecycleInner>>,
    lifecycle_state: Arc<AtomicU8>,
    lifecycle_notify: Arc<Notify>,
    state: LifecycleState,
    error: Option<String>,
) {
    let mut inner = lifecycle.lock().await;
    inner.state = state;
    inner.last_error = error;
    if state == LifecycleState::Unloaded {
        inner.active_config = None;
    }
    lifecycle_state.store(state.as_u8(), Ordering::SeqCst);
    lifecycle_notify.notify_waiters();
}

impl Default for ProcessRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn llama_cpp_launch_places_plan_arguments_between_model_and_address() {
        let config = PivonConfig::default();
        let model = std::path::Path::new("models/chat.gguf");
        let plan_args: Vec<String> = ["-ngl", "99", "-c", "16384", "--no-warmup"]
            .map(String::from)
            .to_vec();
        let launch =
            EngineLaunch::llama_cpp(&config, "llama-server".into(), model, &plan_args, None);
        let args: Vec<String> = launch
            .args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "-m".to_string(),
                "models/chat.gguf".to_string(),
                "-ngl".to_string(),
                "99".to_string(),
                "-c".to_string(),
                "16384".to_string(),
                "--no-warmup".to_string(),
                "--host".to_string(),
                config.server_host.clone(),
                "--port".to_string(),
                config.server_port.to_string(),
            ]
        );
        assert!(launch.env.is_empty());
    }

    #[test]
    fn llama_cpp_launch_adds_and_redacts_the_api_key() {
        let config = PivonConfig::default();
        let launch = EngineLaunch::llama_cpp(
            &config,
            "llama-server".into(),
            std::path::Path::new("models/chat.gguf"),
            &["--no-warmup".to_string()],
            Some("engine-secret"),
        );
        let args: Vec<String> = launch
            .args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(&args[args.len() - 2..], ["--api-key", "engine-secret"]);
        let logged = launch.redacted_args();
        assert!(!logged.contains("engine-secret"), "{logged}");
        assert!(logged.contains("--api-key <redacted>"), "{logged}");
    }

    #[test]
    fn engine_api_key_is_created_once_private_and_reused() {
        let folder = std::env::temp_dir().join(format!(
            "pivon-engine-key-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let path = folder.join("profile").join(ENGINE_API_KEY_FILE);
        let first = load_or_create_engine_api_key(&path).unwrap();
        assert_eq!(first.len(), 64);
        assert_eq!(load_or_create_engine_api_key(&path).unwrap(), first);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "key file must be private: {mode:o}");
        }
        // No temporary files are left behind.
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );

        std::fs::write(&path, "short").unwrap();
        let replaced = load_or_create_engine_api_key(&path).unwrap();
        assert_ne!(replaced, first);
        assert_eq!(
            valid_engine_api_key(&std::fs::read_to_string(&path).unwrap()),
            Some(replaced)
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn omlx_launch_is_headless_private_and_redacts_its_key() {
        let config = PivonConfig::default();
        let launch = EngineLaunch::omlx(
            &config,
            "omlx".into(),
            std::path::Path::new("data/models/mlx"),
            std::path::Path::new("data/engines/omlx"),
            "secret-key",
        );
        let args: Vec<String> = launch
            .args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let value_after = |flag: &str| {
            args.iter()
                .position(|arg| arg == flag)
                .and_then(|index| args.get(index + 1))
                .cloned()
        };
        assert_eq!(args[0], "serve");
        assert!(args.contains(&"--headless".to_string()));
        assert!(args.contains(&"--no-hf-cache".to_string()));
        assert_eq!(
            value_after("--paged-ssd-cache-dir").as_deref(),
            Some("data/engines/omlx/paged-ssd-cache")
        );
        assert_eq!(
            value_after("--paged-ssd-cache-max-size").as_deref(),
            Some("8GB")
        );
        assert_eq!(
            value_after("--model-dir").as_deref(),
            Some("data/models/mlx")
        );
        assert_eq!(
            value_after("--base-path").as_deref(),
            Some("data/engines/omlx")
        );
        assert_eq!(value_after("--host"), Some(config.server_host.clone()));
        assert_eq!(value_after("--api-key").as_deref(), Some("secret-key"));
        assert_eq!(launch.env, vec![("HF_HUB_OFFLINE".into(), "1".into())]);
        let logged = launch.redacted_args();
        assert!(!logged.contains("secret-key"), "{logged}");
        assert!(logged.contains("--api-key <redacted>"), "{logged}");

        // Disabling paged SSD cache passes --no-cache.
        let mut no_cache_config = config.clone();
        no_cache_config.engine.omlx_paged_ssd_cache = false;
        let no_cache_launch = EngineLaunch::omlx(
            &no_cache_config,
            "omlx".into(),
            std::path::Path::new("data/models/mlx"),
            std::path::Path::new("data/engines/omlx"),
            "secret-key",
        );
        let no_cache_args: Vec<String> = no_cache_launch
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(no_cache_args.contains(&"--no-cache".to_string()));
        assert!(!no_cache_args.contains(&"--paged-ssd-cache-dir".to_string()));
    }

    #[test]
    fn omlx_model_settings_writes_mutually_exclusive_mtp_and_dflash() {
        let dir = std::env::temp_dir().join(format!(
            "pivon-omlx-settings-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("model_settings.json"),
            r#"{"other-model":{"temperature":0.5}}"#,
        )
        .unwrap();

        sync_omlx_model_settings(
            &dir,
            "qwen3.5-4b",
            crate::engines::OmlxSpeculativeMode::Dflash,
        )
        .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join("model_settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(parsed["other-model"]["temperature"], 0.5);
        assert_eq!(parsed["qwen3.5-4b"]["dflash_enabled"], true);
        assert_eq!(parsed["qwen3.5-4b"]["mtp_enabled"], false);

        sync_omlx_model_settings(&dir, "qwen3.5-4b", crate::engines::OmlxSpeculativeMode::Mtp)
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join("model_settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(parsed["qwen3.5-4b"]["mtp_enabled"], true);
        assert_eq!(parsed["qwen3.5-4b"]["dflash_enabled"], false);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn omlx_model_settings_refuses_damaged_input_without_discarding_other_models() {
        let dir = std::env::temp_dir().join(format!(
            "pivon-omlx-settings-damaged-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("model_settings.json");

        for damaged in [
            "{\"other-model\":{\"temperature\":0.5},",
            "[{\"other-model\":{}}]",
            "{\"qwen3.5-4b\":42}",
        ] {
            std::fs::write(&path, damaged).unwrap();
            let error = sync_omlx_model_settings(
                &dir,
                "qwen3.5-4b",
                crate::engines::OmlxSpeculativeMode::Mtp,
            )
            .expect_err("damaged oMLX settings must be refused, not discarded");
            assert!(
                format!("{error:#}").contains(&path.display().to_string()),
                "{error:#}"
            );
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                damaged,
                "refusing damaged settings must leave their bytes untouched"
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn incompatible_model_is_refused_before_any_launch() {
        let root = std::env::temp_dir().join(format!(
            "pivon-engine-refusal-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let mlx = root.join("LFM3-MLX");
        std::fs::create_dir_all(&mlx).unwrap();
        std::fs::write(mlx.join("config.json"), b"{}").unwrap();
        std::fs::write(mlx.join("model.safetensors"), b"").unwrap();
        let config = PivonConfig {
            model_path: root.clone(),
            model_file: "LFM3-MLX".into(),
            server_path: root.join("no-llama-server"),
            ..PivonConfig::default()
        };

        let error = match LlamaServerProcess::spawn(&config).await {
            Ok(_) => panic!("an MLX model must not start on llama.cpp"),
            Err(error) => error,
        };
        let issue = error
            .downcast_ref::<EngineCompatibilityError>()
            .expect("typed compatibility error");
        assert_eq!(issue.0.role, ModelRole::Chat);
        assert!(
            issue.0.reason.contains("can't run it"),
            "{}",
            issue.0.reason
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn external_engine_is_never_spawned() {
        let mut config = PivonConfig::default();
        config.engine.kind = EngineKind::OpenaiCompatible;
        let error = match LlamaServerProcess::spawn(&config).await {
            Ok(_) => panic!("external servers are not spawned"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("not started by Pivon"));
        assert!(LlamaServerProcess::adopt_existing(&config)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn test_process_registry_lifecycle() {
        let registry = ProcessRegistry::new();
        assert!(!registry.is_generating());

        let error = registry.acquire_inference_lease().await.unwrap_err();
        assert!(error.to_string().contains("unloaded"));

        {
            let mut state = registry.lifecycle.lock().await;
            state.state = LifecycleState::Ready;
            registry
                .lifecycle_state
                .store(LifecycleState::Ready.as_u8(), Ordering::SeqCst);
        }
        *registry.get_server_process().lock().await = Some(LlamaServerProcess::mock(Some(12345)));
        let lease = registry
            .acquire_inference_lease()
            .await
            .expect("ready registry accepts inference");
        assert!(registry.is_generating());
        assert_eq!(registry.active_lease_count(), 1);
        drop(lease);
        assert!(!registry.is_generating());

        let mut mock_process = LlamaServerProcess::mock(Some(12345));
        assert_eq!(mock_process.pid(), Some(12345));
        assert!(mock_process.is_alive());

        let kill_time = mock_process.kill().await.expect("kill succeeds");
        assert_eq!(kill_time, 0);
        assert!(!mock_process.is_alive());
        assert_eq!(mock_process.pid(), None);
    }

    #[tokio::test]
    async fn ready_state_with_exited_child_is_not_admitted() {
        let registry = ProcessRegistry::new();
        {
            let mut state = registry.lifecycle.lock().await;
            state.state = LifecycleState::Ready;
            registry
                .lifecycle_state
                .store(LifecycleState::Ready.as_u8(), Ordering::SeqCst);
        }

        let error = registry
            .acquire_inference_lease()
            .await
            .expect_err("ready without an owned process must not admit inference");
        assert!(error.to_string().contains("process is not alive"));
        assert_eq!(registry.lifecycle_state(), LifecycleState::Failed);
    }

    #[tokio::test]
    async fn actual_child_exit_is_observed_before_admission() {
        #[cfg(windows)]
        let child = Command::new("cmd")
            .args(["/C", "exit", "0"])
            .spawn()
            .expect("spawn disposable Windows child");
        #[cfg(unix)]
        let child = Command::new("sh")
            .args(["-c", "exit 0"])
            .spawn()
            .expect("spawn disposable POSIX child");

        let mut process = LlamaServerProcess {
            pid: child.id(),
            pidfile_path: None,
            child: Some(LoopbackChild::new(
                child,
                None,
                Arc::new(Mutex::new(String::new())),
                Vec::new(),
            )),
            is_alive: Arc::new(AtomicBool::new(true)),
            adopted: false,
            identity: None,
            diagnostic: None,
            kill_started: None,
            kill_release: None,
            kill_error: None,
        };
        process
            .child
            .as_mut()
            .expect("managed child")
            .wait()
            .await
            .expect("reap disposable child");
        assert!(!process.refresh_alive().await);
        assert!(!process.is_alive());
        assert_eq!(process.pid(), None);
    }

    #[tokio::test]
    async fn active_lease_blocks_idle_model_replacement() {
        let registry = ProcessRegistry::new();
        let current = PivonConfig::default();
        let mut replacement = current.clone();
        replacement.model_file = "replacement.gguf".to_string();
        *registry.get_server_process().lock().await =
            Some(LlamaServerProcess::mock_configured(&current, Some(12345)));
        {
            let mut state = registry.lifecycle.lock().await;
            state.state = LifecycleState::Ready;
            state.active_config = Some(ServerConfigIdentity::from_config(&current));
            registry
                .lifecycle_state
                .store(LifecycleState::Ready.as_u8(), Ordering::SeqCst);
        }
        let lease = registry
            .acquire_inference_lease()
            .await
            .expect("configured live process is admitted");
        let client = reqwest::Client::new();
        let error = registry
            .ensure_server_ready(&replacement, &client)
            .await
            .expect_err("replacement must wait for the active lease");
        assert!(error.to_string().contains("active"));
        assert_eq!(registry.lifecycle_state(), LifecycleState::Ready);
        drop(lease);
    }

    #[cfg(windows)]
    #[test]
    fn adopted_identity_rejects_pid_reuse_with_different_arguments() {
        let config = PivonConfig {
            model_path: std::path::PathBuf::from(r"C:\models"),
            model_file: "model.gguf".to_string(),
            server_path: std::path::PathBuf::from(r"C:\llama\llama-server.exe"),
            gpu_layers: 24,
            context_length: 8192,
            ..PivonConfig::default()
        };
        let identity = ServerConfigIdentity::from_config(&config);
        let matching = r#""C:\llama\llama-server.exe" -m "C:\models\model.gguf" -ngl 24 -c 8192 --host 127.0.0.1 --port 8080"#;
        let reused = r#""C:\llama\llama-server.exe" -m "C:\models\other.gguf" -ngl 24 -c 8192 --host 127.0.0.1 --port 8080"#;

        assert!(command_line_matches_identity(matching, &identity));
        assert!(!command_line_matches_identity(reused, &identity));
    }

    #[tokio::test]
    async fn test_nested_leases_block_unload_until_all_drop() {
        let registry = ProcessRegistry::new();
        registry.mark_ready_for_test().await;
        let first = registry
            .acquire_inference_lease()
            .await
            .expect("first lease is admitted");
        let second = registry
            .acquire_inference_lease()
            .await
            .expect("nested lease is admitted");
        assert_eq!(registry.active_lease_count(), 2);
        assert!(registry.unload_server().await.is_err());

        drop(first);
        assert_eq!(registry.active_lease_count(), 1);
        assert!(registry.unload_server().await.is_err());
        drop(second);
        assert_eq!(registry.active_lease_count(), 0);
        registry
            .unload_server()
            .await
            .expect("unload after leases drop");
        assert_eq!(registry.lifecycle_state(), LifecycleState::Unloaded);
    }

    #[tokio::test]
    async fn cancelled_unload_waiting_for_process_lock_recovers() {
        let registry = Arc::new(ProcessRegistry::new());
        registry.mark_ready_for_test().await;
        let process_slot = registry.get_server_process();
        let mut process_guard = process_slot.lock().await;
        *process_guard = Some(LlamaServerProcess::mock(Some(12345)));

        let unload = {
            let registry = registry.clone();
            tokio::spawn(async move { registry.unload_server().await })
        };
        tokio::task::yield_now().await;
        assert_eq!(registry.lifecycle_state(), LifecycleState::Unloading);

        unload.abort();
        let _ = unload.await;
        assert_eq!(registry.lifecycle_state(), LifecycleState::Failed);
        drop(process_guard);

        registry
            .unload_server()
            .await
            .expect("a later unload completes after cancellation");
        assert_eq!(registry.lifecycle_state(), LifecycleState::Unloaded);
        assert!(process_slot.lock().await.is_none());
    }

    #[tokio::test]
    async fn cancelled_unload_after_transfer_keeps_owned_cleanup_running() {
        let registry = Arc::new(ProcessRegistry::new());
        registry.mark_ready_for_test().await;
        let kill_started = Arc::new(Notify::new());
        let kill_release = Arc::new(Notify::new());
        *registry.get_server_process().lock().await = Some(LlamaServerProcess::mock_blocking(
            Some(12345),
            kill_started.clone(),
            kill_release.clone(),
        ));

        let started = kill_started.notified();
        let unload = {
            let registry = registry.clone();
            tokio::spawn(async move { registry.unload_server().await })
        };
        started.await;
        assert_eq!(registry.lifecycle_state(), LifecycleState::Unloading);
        unload.abort();
        let _ = unload.await;

        let completed = registry.lifecycle_notify.notified();
        kill_release.notify_waiters();
        completed.await;
        assert_eq!(registry.lifecycle_state(), LifecycleState::Unloaded);
        assert!(registry.get_server_process().lock().await.is_none());
    }

    #[tokio::test]
    async fn simultaneous_unloads_share_one_cleanup_owner() {
        let registry = Arc::new(ProcessRegistry::new());
        registry.mark_ready_for_test().await;
        let kill_started = Arc::new(Notify::new());
        let kill_release = Arc::new(Notify::new());
        *registry.get_server_process().lock().await = Some(LlamaServerProcess::mock_blocking(
            Some(12345),
            kill_started.clone(),
            kill_release.clone(),
        ));

        let first = {
            let registry = registry.clone();
            tokio::spawn(async move { registry.unload_server().await })
        };
        kill_started.notified().await;
        let second = {
            let registry = registry.clone();
            tokio::spawn(async move { registry.unload_server().await })
        };
        tokio::task::yield_now().await;
        kill_release.notify_waiters();

        assert!(first.await.unwrap().is_ok());
        assert!(second.await.unwrap().is_ok());
        assert_eq!(registry.lifecycle_state(), LifecycleState::Unloaded);
    }

    #[tokio::test]
    async fn failed_unload_restores_live_process_and_reports_failure() {
        let registry = ProcessRegistry::new();
        registry.mark_ready_for_test().await;
        *registry.get_server_process().lock().await = Some(LlamaServerProcess::mock_failing(
            Some(12345),
            "injected termination failure",
        ));

        let error = registry
            .unload_server()
            .await
            .expect_err("termination failure must reach the caller");
        assert!(format!("{error:#}").contains("injected termination failure"));
        assert_eq!(registry.lifecycle_state(), LifecycleState::Failed);
        assert!(registry
            .lifecycle_error()
            .is_some_and(|error| error.contains("injected termination failure")));
        assert!(registry
            .get_server_process()
            .lock()
            .await
            .as_ref()
            .is_some_and(LlamaServerProcess::is_alive));
    }

    #[test]
    fn test_process_registry_inactivity_tracking() {
        let registry = ProcessRegistry::new();
        let initial_inactivity = registry.elapsed_inactivity();
        assert!(initial_inactivity.as_millis() < 500);

        registry.record_activity();
        assert!(registry.last_activity_epoch_ms() > 0);
    }

    #[tokio::test]
    async fn background_inference_lease_does_not_reset_inactivity() {
        let registry = ProcessRegistry::new();
        registry.mark_ready_for_test().await;
        assert_eq!(registry.live_server_pid(), Some(1));

        let old_epoch_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64
            - 60_000;
        registry
            .last_activity_epoch_ms
            .store(old_epoch_ms, Ordering::SeqCst);
        let before = registry.elapsed_inactivity();
        assert!(before >= Duration::from_secs(59));

        let prewarm_token = registry.begin_prewarm();
        assert!(registry.is_generating());

        let lease = registry
            .acquire_background_inference_lease()
            .await
            .expect("background lease admitted when server is ready");
        assert!(prewarm_token.is_cancelled());
        assert_eq!(registry.active_lease_count(), 1);
        assert_eq!(registry.last_activity_epoch_ms(), old_epoch_ms);
        assert!(registry.elapsed_inactivity() >= before);

        drop(lease);
        assert_eq!(registry.active_lease_count(), 0);
        assert!(!registry.is_generating());
    }

    #[tokio::test]
    async fn prewarm_flag_marks_is_generating_until_ended_or_cancelled() {
        let registry = ProcessRegistry::new();
        assert!(!registry.is_generating());

        let token = registry.begin_prewarm();
        assert!(registry.is_generating());
        registry.end_prewarm(&token);
        assert!(!registry.is_generating());

        let token2 = registry.begin_prewarm();
        assert!(registry.is_generating());
        registry.cancel_prewarm();
        assert!(token2.is_cancelled());
        assert!(!registry.is_generating());
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn unix_pidfile_adoption_verifies_start_time_and_identity() {
        let dir = std::env::temp_dir().join(format!(
            "pivon-unix-pidfile-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let model_file = dir.join("model.gguf");
        let server_bin = dir.join("llama-server");
        std::fs::write(&model_file, b"gguf").unwrap();
        std::fs::write(&server_bin, b"bin").unwrap();

        let config = PivonConfig {
            data_dir: dir.join("data"),
            model_path: dir.clone(),
            model_file: "model.gguf".to_string(),
            server_path: server_bin.clone(),
            server_port: 18089,
            ..PivonConfig::default()
        };

        let mut child = Command::new("sh")
            .args(["-c", "sleep 30"])
            .spawn()
            .expect("spawn sleep child");
        let pid = child.id().expect("child pid");
        let pidfile = server_pidfile_path(&config);
        write_server_pidfile(&pidfile, pid, &config).unwrap();

        assert_eq!(find_configured_server_pid(&config).await.unwrap(), Some(pid));

        let mut wrong_port = config.clone();
        wrong_port.server_port = 18090;
        assert_eq!(
            find_configured_server_pid(&wrong_port).await.unwrap(),
            None
        );

        let mut record: ServerPidfile =
            serde_json::from_slice(&std::fs::read(&pidfile).unwrap()).unwrap();
        record.start_time = record.start_time.saturating_add(12345);
        std::fs::write(&pidfile, serde_json::to_vec(&record).unwrap()).unwrap();
        assert_eq!(find_configured_server_pid(&config).await.unwrap(), None);

        let _ = child.kill().await;
        let _ = child.wait().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ensure_server_ready_rejects_foreign_listener_on_managed_port() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("ephemeral port should bind");
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf).await;
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    )
                    .await;
            }
        });

        let config = PivonConfig {
            server_host: "127.0.0.1".to_string(),
            server_port: port,
            ..PivonConfig::default()
        };
        let registry = ProcessRegistry::new();
        let client = reqwest::Client::new();

        let error = registry
            .ensure_server_ready(&config, &client)
            .await
            .expect_err("foreign listener must prevent spawning on an occupied port");
        assert!(
            error.to_string().contains("already in use"),
            "unexpected error: {error:#}"
        );
        assert_eq!(registry.lifecycle_state(), LifecycleState::Failed);
        assert!(!registry.has_live_process().await);

        server.abort();
    }

    fn process_with_owned_child(child: tokio::process::Child) -> LlamaServerProcess {
        let pid = child.id();
        LlamaServerProcess {
            child: Some(LoopbackChild::new(
                child,
                None,
                Arc::new(Mutex::new(String::new())),
                Vec::new(),
            )),
            pid,
            pidfile_path: None,
            is_alive: Arc::new(AtomicBool::new(true)),
            adopted: false,
            identity: None,
            diagnostic: None,
            #[cfg(any(test, feature = "test-helpers"))]
            kill_started: None,
            #[cfg(any(test, feature = "test-helpers"))]
            kill_release: None,
            #[cfg(any(test, feature = "test-helpers"))]
            kill_error: None,
        }
    }

    #[cfg(windows)]
    fn spawn_sleeping_child() -> tokio::process::Child {
        Command::new("ping")
            .args(["-n", "31", "127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn disposable sleeping child")
    }

    #[cfg(not(windows))]
    fn spawn_sleeping_child() -> tokio::process::Child {
        Command::new("sh")
            .args(["-c", "sleep 30"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn disposable sleeping child")
    }

    #[cfg(windows)]
    fn spawn_exiting_child() -> tokio::process::Child {
        Command::new("cmd")
            .args(["/C", "exit", "1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn disposable exiting child")
    }

    #[cfg(not(windows))]
    fn spawn_exiting_child() -> tokio::process::Child {
        Command::new("sh")
            .args(["-c", "exit 1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn disposable exiting child")
    }

    async fn spawn_foreign_health_listener() -> (u16, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("ephemeral port should bind");
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf).await;
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                    )
                    .await;
            }
        });
        (port, server)
    }

    fn readiness_config(port: u16) -> PivonConfig {
        PivonConfig {
            server_host: "127.0.0.1".to_string(),
            server_port: port,
            ..PivonConfig::default()
        }
    }

    #[tokio::test]
    async fn wait_for_owned_health_rejects_foreign_listener_while_child_alive() {
        let foreign = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        foreign.set_nonblocking(true).unwrap();
        let port = foreign.local_addr().unwrap().port();
        let mut process = process_with_owned_child(spawn_sleeping_child());
        let config = readiness_config(port);
        let client = reqwest::Client::new();
        let error = wait_for_owned_health(
            &mut process,
            &client,
            &config,
            Duration::from_secs(5),
        )
        .await
        .expect_err("a foreign healthy listener must not count as owned readiness");
        assert!(
            error.to_string().contains("not owned"),
            "mismatch must be reported as an owner mismatch: {error:#}"
        );
        let _ = process.kill().await;
        assert_eq!(
            foreign.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock,
            "a foreign listener must receive no health request"
        );
    }

    #[tokio::test]
    async fn wait_for_owned_health_fails_when_owned_child_exits_before_readiness() {
        let (port, foreign) = spawn_foreign_health_listener().await;
        let mut process = process_with_owned_child(spawn_exiting_child());
        tokio::time::sleep(Duration::from_millis(200)).await;
        let config = readiness_config(port);
        let client = reqwest::Client::new();
        let error = wait_for_owned_health(
            &mut process,
            &client,
            &config,
            Duration::from_secs(5),
        )
        .await
        .expect_err("a child that died on bind must fail even if a foreign listener is healthy");
        assert!(
            error.to_string().contains("exited during startup"),
            "{error:#}"
        );
        foreign.abort();
    }

    #[tokio::test]
    async fn wait_for_owned_health_accepts_owned_listener_on_released_port() {
        let port = {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            listener.local_addr().unwrap().port()
        };
        let mut command = Command::new(std::env::current_exe().expect("test executable"));
        let child = command
            .args([
                "--exact",
                "process::tests::managed_readiness_fixture_server",
                "--nocapture",
            ])
            .env("PIVON_MANAGED_READINESS_FIXTURE_PORT", port.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn fixture listener child");
        let mut process = process_with_owned_child(child);
        let config = readiness_config(port);
        let client = reqwest::Client::new();
        let ready = wait_for_owned_health(
            &mut process,
            &client,
            &config,
            Duration::from_secs(5),
        )
        .await
        .expect("owned listener on a released port becomes ready");
        assert!(ready);
        let _ = process.kill().await;
    }

    #[tokio::test]
    async fn managed_readiness_fixture_server() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let Ok(raw_port) = std::env::var("PIVON_MANAGED_READINESS_FIXTURE_PORT") else {
            return;
        };
        let port: u16 = raw_port.parse().expect("fixture port is numeric");
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .expect("fixture binds its port");
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 512];
            let _ = stream.read(&mut buf).await;
            let _ = stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                )
                .await;
        }
    }

    #[cfg(windows)]
    #[test]
    fn test_parse_listening_pid_only_matches_requested_port() {
        let netstat = concat!(
            "  TCP    127.0.0.1:8080       0.0.0.0:0       LISTENING       1234\n",
            "  TCP    127.0.0.1:8888       0.0.0.0:0       LISTENING       5678\n",
        );

        assert_eq!(parse_listening_pid(netstat, 8080), Some(1234));
        assert_eq!(parse_listening_pid(netstat, 9090), None);
    }

    #[cfg(windows)]
    #[test]
    fn test_endpoint_port_supports_ipv4_and_ipv6_listeners() {
        let ipv4 = "  TCP    127.0.0.1:8080       0.0.0.0:0       LISTENING       1234\n";
        let ipv6 = "  TCP    [::]:8080            [::]:0          LISTENING       5678\n";
        let invalid = "  TCP    127.0.0.1:invalid    0.0.0.0:0       LISTENING       9999\n";
        assert_eq!(parse_listening_pid(ipv4, 8080), Some(1234));
        assert_eq!(parse_listening_pid(ipv6, 8080), Some(5678));
        assert_eq!(parse_listening_pid(invalid, 8080), None);
    }

    #[tokio::test]
    async fn external_readiness_omits_managed_key_and_obeys_offline_policy() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local listener");
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = tokio::sync::oneshot::channel::<String>();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept health probe");
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).await.expect("read request");
            let raw = String::from_utf8_lossy(&buf[..n]).to_string();
            let _ = tx.send(raw);
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .await;
        });

        let mut config = PivonConfig {
            server_host: "127.0.0.1".to_string(),
            server_port: port,
            ..PivonConfig::default()
        };
        config.engine.kind = EngineKind::OpenaiCompatible;
        let client = reqwest::Client::new();

        assert!(is_healthy(&client, &config).await);
        let raw_request = rx.await.expect("captured request");
        assert!(
            !raw_request.to_ascii_lowercase().contains("authorization:"),
            "external readiness must never send managed bearer key: {raw_request}"
        );
        server.abort();

        let mut remote_offline = PivonConfig {
            server_host: "example.com".to_string(),
            server_port: 8080,
            internet_enabled: false,
            ..PivonConfig::default()
        };
        remote_offline.engine.kind = EngineKind::OpenaiCompatible;
        assert!(
            !is_healthy(&client, &remote_offline).await,
            "external readiness must obey offline policy for non-loopback hosts"
        );
    }
}
