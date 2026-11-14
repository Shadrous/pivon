use anyhow::{Context, Result};
use piertanova_tools::ToolExecutionPolicy;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use tracing::{info, warn};

/// Small, transient description of the host for one inference request.
/// Personal profile paths are deliberately excluded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostEnvironment {
    pub local_datetime: String,
    pub timezone_name: String,
    pub utc_offset: String,
    pub operating_system: String,
    pub architecture: String,
    pub workspace: String,
}

/// Injectable provider used to refresh transient environment context at each
/// context assembly without storing it in conversation history.
pub type HostEnvironmentProvider = Arc<dyn Fn() -> HostEnvironment + Send + Sync>;

pub fn current_host_environment() -> HostEnvironment {
    let local = chrono::Local::now();
    let utc_offset = local.format("%:z").to_string();
    HostEnvironment {
        local_datetime: local.format("%Y-%m-%d %H:%M:%S").to_string(),
        timezone_name: host_timezone_name(&local, &utc_offset),
        utc_offset,
        operating_system: std::env::consts::OS.to_string(),
        architecture: std::env::consts::ARCH.to_string(),
        workspace: std::env::current_dir()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|_| "unavailable".to_string()),
    }
}

#[cfg(windows)]
fn host_timezone_name(local: &chrono::DateTime<chrono::Local>, utc_offset: &str) -> String {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;

    let timezone = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey("SYSTEM\\CurrentControlSet\\Control\\TimeZoneInformation")
        .and_then(|key| key.get_value::<String, _>("TimeZoneKeyName"))
        .ok()
        .filter(|name| !name.trim().is_empty());
    timezone.unwrap_or_else(|| fallback_timezone_name(&local.format("%Z").to_string(), utc_offset))
}

#[cfg(not(windows))]
fn host_timezone_name(local: &chrono::DateTime<chrono::Local>, utc_offset: &str) -> String {
    fallback_timezone_name(&local.format("%Z").to_string(), utc_offset)
}

fn fallback_timezone_name(abbreviation: &str, utc_offset: &str) -> String {
    if abbreviation.trim().is_empty() || abbreviation == utc_offset {
        format!("UTC{utc_offset}")
    } else {
        abbreviation.to_string()
    }
}

/// Resolve Piertanova's writable, per-user profile root without consulting the
/// process working directory or the executable's (possibly read-only) folder.
pub fn user_profile_root() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(dirs::data_local_dir)
        .or_else(|| {
            dirs::home_dir().map(|home| {
                if cfg!(windows) {
                    home.join("AppData").join("Local")
                } else {
                    home.join(".local").join("share")
                }
            })
        })
        .unwrap_or_else(std::env::temp_dir);
    base.join("Piertanova")
}

/// Return the mutable user configuration path shared by the GUI and CLI.
pub fn user_config_path() -> PathBuf {
    user_profile_root().join("config").join("default.toml")
}

/// Create the user configuration once, preserving an existing writable
/// legacy settings file before falling back to a read-only package template.
pub fn ensure_user_config_file() -> Result<PathBuf> {
    let config_path = user_config_path();
    let candidates = application_config_candidates();
    let template = candidates
        .iter()
        .find(|candidate| candidate.is_file())
        .map(PathBuf::as_path);
    initialize_user_config_file(&config_path, &candidates, template)?;
    Ok(config_path)
}

/// Initialize a mutable configuration at an injected path. This also gives
/// startup tests a way to model a read-only package directory without changing
/// the real user profile or current working directory.
pub fn initialize_user_config_file(
    config_path: &Path,
    legacy_candidates: &[PathBuf],
    package_template: Option<&Path>,
) -> Result<()> {
    if config_path.is_file() {
        return Ok(());
    }
    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "could not create user configuration directory {}",
                parent.display()
            )
        })?;
    }

    let legacy = legacy_candidates
        .iter()
        .find(|candidate| is_existing_writable_file(candidate));
    let contents = if let Some(source) = legacy {
        fs::read(source).with_context(|| {
            format!(
                "could not preserve existing settings from {}",
                source.display()
            )
        })?
    } else if let Some(template) = package_template.filter(|path| path.is_file()) {
        fs::read(template).with_context(|| {
            format!(
                "could not read package configuration template {}",
                template.display()
            )
        })?
    } else {
        toml::to_string_pretty(&PiertanovaConfig::default())
            .context("could not serialize default configuration")?
            .into_bytes()
    };

    let mut file = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(config_path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        Err(error) => {
            return Err(error).with_context(|| {
                format!(
                    "could not create user configuration {}",
                    config_path.display()
                )
            })
        }
    };
    let write_result = file.write_all(&contents).and_then(|()| file.sync_all());
    if let Err(error) = write_result {
        drop(file);
        let _ = fs::remove_file(config_path);
        return Err(error).with_context(|| {
            format!(
                "could not initialize user configuration {}",
                config_path.display()
            )
        });
    }
    Ok(())
}

fn is_existing_writable_file(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() || metadata.permissions().readonly() {
        return false;
    }
    OpenOptions::new().append(true).open(path).is_ok()
}

fn application_config_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    for root in application_root_candidates() {
        candidates.push(root.join("config/default.toml"));
        candidates.push(root.join("rust/config/default.toml"));
    }
    if let Ok(executable) = std::env::current_exe() {
        for directory in executable.ancestors().skip(1) {
            candidates.push(directory.join("config/default.toml"));
            candidates.push(directory.join("rust/config/default.toml"));
        }
    }

    // Compile-time source paths are development fallbacks only. Packaged
    // installs find their template by walking up from the GUI/CLI executable.
    let source_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    candidates.push(source_root.join("../../config/default.toml"));
    candidates.push(source_root.join("../../../config/default.toml"));
    candidates
}

fn application_root_candidates() -> Vec<PathBuf> {
    let source_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let source_project_root = source_root.join("../../..");
    if let Ok(executable) = std::env::current_exe() {
        return application_root_candidates_at(&executable, &source_project_root);
    }
    vec![source_project_root]
}

fn application_root_candidates_at(executable: &Path, source_project_root: &Path) -> Vec<PathBuf> {
    // The closest runtime root wins, even when the original build workspace
    // remains on this machine. Development binaries find that workspace by
    // walking up from rust/target; portable bundles find adjacent config/.
    if let Some(root) = executable.ancestors().skip(1).find(|root| {
        root.join("config/default.toml").is_file()
            || root.join("rust/config/default.toml").is_file()
    }) {
        return vec![root.to_path_buf(), source_project_root.to_path_buf()];
    }
    vec![source_project_root.to_path_buf()]
}

fn existing_legacy_data_root(data_dir: &Path, application_roots: &[PathBuf]) -> Option<PathBuf> {
    if data_dir.is_absolute() {
        return None;
    }
    application_roots.iter().find_map(|root| {
        let candidate = root.join(data_dir);
        candidate
            .join("db/piertanova.db")
            .is_file()
            .then_some(candidate)
    })
}

fn resolve_relative_path(relative: &Path, application_roots: &[PathBuf]) -> PathBuf {
    for root in application_roots {
        let candidate = root.join(relative);
        if candidate.exists() {
            return candidate;
        }
    }
    application_roots
        .first()
        .map(|root| root.join(relative))
        .unwrap_or_else(|| relative.to_path_buf())
}

/// Top-level configuration for Piertanova.
///
/// Loaded from a TOML file. All fields have sensible defaults so the
/// app can start without any configuration file present.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct PiertanovaConfig {
    /// Path to the model directory.
    pub model_path: PathBuf,

    /// The GGUF filename within the model directory.
    pub model_file: String,

    /// Path to the llama-server executable.
    #[serde(default = "default_server_path")]
    pub server_path: PathBuf,

    /// Inference engine selection for the chat and embedding models.
    /// Absent in older profiles, which keep llama.cpp for both roles.
    #[serde(default)]
    pub engine: crate::engines::EngineSettings,

    /// Host IP for llama-server.
    #[serde(default = "default_server_host")]
    pub server_host: String,

    /// Port for llama-server HTTP API.
    #[serde(default = "default_server_port")]
    pub server_port: u16,

    /// Number of GPU layers to offload (-ngl). 99 offloads all layers.
    #[serde(default = "default_gpu_layers")]
    pub gpu_layers: i32,

    /// Whether to suppress model thinking/reasoning tags.
    #[serde(default = "default_true")]
    pub disable_thinking: bool,

    /// Maximum context length in tokens.
    pub context_length: usize,

    /// Maximum active VRAM budget reserved for the configured inference model.
    #[serde(default = "default_active_vram_budget_mb")]
    pub active_vram_budget_mb: u64,

    /// Sampling temperature (0.0 = deterministic, 1.0+ = creative).
    pub temperature: f32,

    /// System prompt prepended to every conversation.
    pub system_prompt: String,

    /// Directory for user data (SQLite DB, vector index, logs).
    pub data_dir: PathBuf,

    /// Maximum number of tokens to generate per response.
    pub max_tokens: usize,

    /// Maximum context tokens reserved for confirmed explicit memories.
    /// Set to zero to disable persistent-memory injection.
    #[serde(default = "default_explicit_memory_token_cap")]
    pub explicit_memory_token_cap: usize,

    /// Whether completed user turns may produce reviewed conversation-memory candidates.
    /// This is intentionally opt-in for both new and legacy configurations.
    #[serde(default)]
    pub conversation_memory_learning_enabled: bool,

    /// Maximum number of tool iterations in a single conversation turn.
    #[serde(default = "default_max_tool_turns")]
    pub max_tool_turns: usize,

    /// Offer each request only the tool schemas its message points at
    /// (`core/src/routing.rs`); small talk and arithmetic get no tools.
    #[serde(default = "default_true")]
    pub tool_routing: bool,

    /// Deprecated compatibility field. Interactive mutation approval is always required.
    #[doc = "Persisted for compatibility with existing configuration files; setting false has no effect."]
    #[serde(default = "default_true")]
    pub require_tool_confirmation: bool,

    /// Whether to run in safe mode (dry-run without mutating disk or system).
    #[serde(default = "default_false")]
    pub safe_mode: bool,

    /// Whether RAG knowledge base tools are enabled.
    #[serde(default = "default_true")]
    pub rag_enabled: bool,

    /// Port for CPU embedding server.
    #[serde(default = "default_embedding_port")]
    pub embedding_server_port: u16,

    /// Name of embedding model file on CPU.
    #[serde(default = "default_embedding_model")]
    pub embedding_model_file: String,

    /// Max chunk character length for RAG indexing.
    #[serde(default = "default_chunk_chars")]
    pub chunk_size_chars: usize,

    /// Chunk overlap character length for RAG indexing.
    #[serde(default = "default_overlap_chars")]
    pub chunk_overlap_chars: usize,

    /// Whether internet access and live web search are enabled.
    #[serde(default = "default_true")]
    pub internet_enabled: bool,

    /// Whether detailed diagnostic capture is enabled for the debug settings panel.
    #[serde(default = "default_false")]
    pub debug_mode: bool,

    /// Default trust-vs-relevance weighting for deep search ranking.
    #[serde(default = "default_trust_weight")]
    pub trust_weight: f64,

    /// Minutes to delay an autonomous scheduled task if heavy VRAM usage/gaming is detected.
    #[serde(default = "default_vram_retry_minutes")]
    pub scheduled_task_vram_retry_minutes: u64,

    /// GUI/CLI-selected reasoning depth (1 = quick, 2 = balanced, 3 = deep).
    #[serde(default = "default_thinking_level")]
    pub thinking_level: u8,

    /// Whether the user explicitly permits context values above the safe limit.
    #[serde(default = "default_false")]
    pub allow_experimental_override: bool,

    /// Persisted overlay positioning preference.
    #[serde(default = "default_latch_position")]
    pub latch_position: String,

    /// Persisted summon hotkey label.
    #[serde(default = "default_hotkey_summon")]
    pub hotkey_summon: String,

    /// Persisted dock hotkey label.
    #[serde(default = "default_hotkey_dock")]
    pub hotkey_dock: String,

    /// Whether the daemon should auto-sleep after inactivity.
    #[serde(default = "default_true")]
    pub auto_sleep_enabled: bool,

    /// Daemon inactivity timeout in minutes.
    #[serde(default = "default_sleep_inactivity_minutes")]
    pub sleep_inactivity_minutes: u64,

    /// Whether heavy external GPU load should trigger auto-sleep.
    #[serde(default = "default_true")]
    pub heavy_load_sleep_enabled: bool,

    /// External VRAM usage threshold that counts as heavy load, in Megabytes.
    #[serde(default = "default_heavy_load_vram_threshold_mb")]
    pub heavy_load_vram_threshold_mb: u64,

    /// Whether Windows should launch Piertanova at user logon.
    #[serde(default = "default_false")]
    pub start_with_windows: bool,

    /// Whether an autostarted GUI should begin minimized.
    #[serde(default = "default_false")]
    pub start_minimized: bool,
}

fn default_vram_retry_minutes() -> u64 {
    15
}

fn default_trust_weight() -> f64 {
    0.35
}

fn default_thinking_level() -> u8 {
    2
}

fn default_latch_position() -> String {
    "right".to_string()
}

fn default_hotkey_summon() -> String {
    "Ctrl + Shift + Space".to_string()
}

fn default_hotkey_dock() -> String {
    "Ctrl + D".to_string()
}

fn default_sleep_inactivity_minutes() -> u64 {
    5
}

fn default_heavy_load_vram_threshold_mb() -> u64 {
    4000
}

fn default_active_vram_budget_mb() -> u64 {
    3500
}

/// Calibrated metadata for models whose runtime footprint is understood by the
/// application. Unknown GGUFs must not inherit these estimates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelVramProfile {
    pub model_weight_mb_fallback: u64,
    pub kv_bytes_per_token: u64,
    pub overhead_mb: u64,
    pub total_layers: u32,
}

const GEMMA_4_E2B_PROFILE: ModelVramProfile = ModelVramProfile {
    model_weight_mb_fallback: 2620,
    // This is the calibrated default runtime mode; no q4/q8 cache mode is
    // assumed because the server arguments do not select one.
    kv_bytes_per_token: 32 * 1024,
    overhead_mb: 250,
    total_layers: 26,
};

fn default_server_path() -> PathBuf {
    PathBuf::from("bin/llama/llama-server.exe")
}

fn default_server_host() -> String {
    "127.0.0.1".to_string()
}

fn default_server_port() -> u16 {
    8080
}

fn default_gpu_layers() -> i32 {
    99
}

fn default_max_tool_turns() -> usize {
    8
}

fn default_explicit_memory_token_cap() -> usize {
    512
}

pub const MAX_EXPLICIT_MEMORY_TOKEN_CAP: usize = 4096;

fn default_true() -> bool {
    true
}

fn default_false() -> bool {
    false
}

fn default_embedding_port() -> u16 {
    8081
}

fn default_embedding_model() -> String {
    "nomic-embed-text-v2-moe.Q4_K_M.gguf".to_string()
}

fn default_chunk_chars() -> usize {
    1500
}

fn default_overlap_chars() -> usize {
    200
}

impl Default for PiertanovaConfig {
    fn default() -> Self {
        Self {
            model_path: PathBuf::from("data/models"),
            model_file: "gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf".to_string(),
            server_path: default_server_path(),
            engine: crate::engines::EngineSettings::default(),
            server_host: default_server_host(),
            server_port: default_server_port(),
            gpu_layers: default_gpu_layers(),
            disable_thinking: true,
            context_length: 16384,
            active_vram_budget_mb: default_active_vram_budget_mb(),
            temperature: 0.7,
            system_prompt: concat!(
                "You are Piertanova, a fast, accurate AI assistant with local inference and storage. Optional online tools are controlled by the user's enforced offline setting. ",
                "When answering questions that require real-time time/date, search, files, or system operations, you MUST call the appropriate tool directly. ",
                "NEVER narrate your planning steps or explain what you plan to do before calling a tool. ",
                "Provide your conversational response only after receiving tool results.",
            )
            .to_string(),
            data_dir: PathBuf::from("data"),
            max_tokens: 4096,
            explicit_memory_token_cap: default_explicit_memory_token_cap(),
            conversation_memory_learning_enabled: false,
            max_tool_turns: default_max_tool_turns(),
            tool_routing: true,
            require_tool_confirmation: true,
            safe_mode: false,
            rag_enabled: true,
            embedding_server_port: default_embedding_port(),
            embedding_model_file: default_embedding_model(),
            chunk_size_chars: default_chunk_chars(),
            chunk_overlap_chars: default_overlap_chars(),
            internet_enabled: true,
            debug_mode: false,
            trust_weight: default_trust_weight(),
            scheduled_task_vram_retry_minutes: 15,
            thinking_level: default_thinking_level(),
            allow_experimental_override: false,
            latch_position: default_latch_position(),
            hotkey_summon: default_hotkey_summon(),
            hotkey_dock: default_hotkey_dock(),
            auto_sleep_enabled: true,
            sleep_inactivity_minutes: default_sleep_inactivity_minutes(),
            heavy_load_sleep_enabled: true,
            heavy_load_vram_threshold_mb: default_heavy_load_vram_threshold_mb(),
            start_with_windows: false,
            start_minimized: false,
        }
    }
}

impl PiertanovaConfig {
    /// Keep user-configured persistent-memory injection bounded independently
    /// of the overall request context.
    pub fn validate_explicit_memory_token_cap(&self) -> anyhow::Result<()> {
        if self.explicit_memory_token_cap > MAX_EXPLICIT_MEMORY_TOKEN_CAP {
            anyhow::bail!(
                "explicit memory token cap {} exceeds maximum {}",
                self.explicit_memory_token_cap,
                MAX_EXPLICIT_MEMORY_TOKEN_CAP
            );
        }
        Ok(())
    }

    pub fn supported_model_vram_profile(&self) -> Option<ModelVramProfile> {
        (self.model_file == "gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf").then_some(GEMMA_4_E2B_PROFILE)
    }

    pub fn estimated_model_weight_mb(&self) -> Option<u64> {
        let profile = self.supported_model_vram_profile()?;
        Some(
            std::fs::metadata(self.resolve_model_path())
                .map(|metadata| metadata.len().saturating_add(1024 * 1024 - 1) / (1024 * 1024))
                .unwrap_or(profile.model_weight_mb_fallback),
        )
    }

    /// Estimate only the model-weight portion assigned to the GPU by `-ngl`.
    /// This is an estimate, not measured runtime allocation; KV cache and
    /// runtime overhead are accounted for separately below.
    pub fn estimated_gpu_model_weight_mb(&self) -> Option<u64> {
        if self.gpu_layers < 0 {
            return None;
        }
        let profile = self.supported_model_vram_profile()?;
        let model_mb = self.estimated_model_weight_mb()?;
        if self.gpu_layers == 0 {
            return Some(0);
        }
        let offloaded_layers = (self.gpu_layers as u32).min(profile.total_layers);
        Some(
            model_mb
                .saturating_mul(offloaded_layers as u64)
                .saturating_add(profile.total_layers as u64 - 1)
                / profile.total_layers as u64,
        )
    }

    pub fn estimated_inference_vram_mb_for_context(&self, context_length: usize) -> Option<u64> {
        let profile = self.supported_model_vram_profile()?;
        let model_mb = self.estimated_gpu_model_weight_mb()?;
        if self.gpu_layers == 0 {
            return Some(0);
        }
        let kv_mb = (context_length as u64)
            .saturating_mul(profile.kv_bytes_per_token)
            .div_ceil(1024 * 1024);
        Some(
            model_mb
                .saturating_add(kv_mb)
                .saturating_add(profile.overhead_mb),
        )
    }

    pub fn estimated_inference_vram_mb(&self) -> Option<u64> {
        self.estimated_inference_vram_mb_for_context(self.context_length)
    }

    /// Validate the `-ngl` value before it reaches llama-server.
    pub fn validate_gpu_layers(&self) -> anyhow::Result<()> {
        if self.gpu_layers < 0 {
            anyhow::bail!(
                "invalid GPU layer count {}; use 0 for CPU mode or a positive -ngl value",
                self.gpu_layers
            );
        }
        Ok(())
    }

    /// Admit only known model/runtime combinations with enough observed GPU
    /// capacity. CPU mode (`gpu_layers == 0`) remains available when GPU
    /// telemetry or model calibration is unavailable.
    pub fn validate_gpu_admission(&self) -> anyhow::Result<()> {
        self.validate_gpu_layers()?;
        if self.gpu_layers == 0 {
            return Ok(());
        }
        let required_mb = self.estimated_inference_vram_mb().ok_or_else(|| {
            anyhow::anyhow!(
                "GPU admission is unavailable for unsupported model '{}'; set gpu_layers=0 for CPU mode",
                self.model_file
            )
        })?;
        if self.active_vram_budget_mb == 0 || required_mb > self.active_vram_budget_mb {
            anyhow::bail!(
                "GPU admission rejected: estimated {} MB exceeds configured active budget of {} MB",
                required_mb,
                self.active_vram_budget_mb
            );
        }

        let nvml = nvml_wrapper::Nvml::init()
            .map_err(|error| anyhow::anyhow!("GPU admission telemetry unavailable: {error}"))?;
        let device = nvml
            .device_by_index(0)
            .map_err(|error| anyhow::anyhow!("GPU admission device unavailable: {error}"))?;
        let free_mb = device
            .memory_info()
            .map_err(|error| anyhow::anyhow!("GPU admission memory unavailable: {error}"))?
            .free
            / (1024 * 1024);
        if free_mb < required_mb {
            anyhow::bail!(
                "GPU admission rejected: {} MB is required but only {} MB is free",
                required_mb,
                free_mb
            );
        }
        Ok(())
    }

    /// Reject non-loopback inference endpoints while offline mode is active.
    ///
    /// The embedding client is intentionally loopback-only; the configurable
    /// inference host is the endpoint that must be validated at this boundary.
    pub fn validate_offline_endpoints(&self) -> anyhow::Result<()> {
        if (self.internet_enabled && ToolExecutionPolicy::current().internet_enabled())
            || is_loopback_host(&self.server_host)
        {
            return Ok(());
        }

        anyhow::bail!(
            "offline mode requires the inference server host '{}' to be loopback (localhost, 127.0.0.1, or ::1)",
            self.server_host
        )
    }

    /// Require public-network access for an app-controlled remote operation.
    pub fn require_public_network(&self, operation: &str) -> anyhow::Result<()> {
        if !self.internet_enabled || !ToolExecutionPolicy::current().internet_enabled() {
            anyhow::bail!(
                "{} is unavailable while internet access is disabled",
                operation
            );
        }
        Ok(())
    }

    /// Clamp the UI/CLI reasoning selector to the supported three-level range.
    pub fn normalized_thinking_level(&self) -> u8 {
        self.thinking_level.clamp(1, 3)
    }

    /// Translate the reasoning selector into a real generation budget.
    /// llama-server exposes one `max_tokens` budget for a completion, so the
    /// shallow and medium modes reserve progressively smaller budgets while
    /// deep mode retains the configured ceiling.
    pub fn effective_max_tokens(&self) -> usize {
        if self.disable_thinking {
            return self.max_tokens;
        }

        match self.normalized_thinking_level() {
            1 => self.max_tokens.min(1024),
            2 => self.max_tokens.min(2048),
            _ => self.max_tokens,
        }
        .max(1)
    }

    /// Parameters consumed by llama.cpp's chat template. Unknown optional
    /// keys are ignored by templates that do not implement them, while
    /// `enable_thinking` is supported by the bundled Gemma 4 template.
    pub fn chat_template_kwargs(&self) -> Value {
        json!({
            "enable_thinking": !self.disable_thinking,
            "thinking_level": self.normalized_thinking_level(),
        })
    }

    /// Load configuration from a TOML file.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let content = std::fs::read_to_string(path)?;
        let mut config: PiertanovaConfig = toml::from_str(&content)?;
        config.require_tool_confirmation = true;
        info!("Loaded config from {}", path.display());
        Ok(config)
    }

    /// Load from file, falling back to defaults if the file is missing
    /// or contains errors.
    pub fn load_or_default(path: &Path) -> Self {
        match Self::load(path) {
            Ok(config) => config,
            Err(e) => {
                warn!(
                    "Could not load config from {}: {}. Using defaults.",
                    path.display(),
                    e
                );
                Self::default()
            }
        }
    }

    /// Resolve a relative package path without depending on process CWD.
    pub fn resolve_path(&self, relative_or_abs: &Path) -> PathBuf {
        if relative_or_abs.is_absolute() {
            return relative_or_abs.to_path_buf();
        }
        resolve_relative_path(relative_or_abs, &application_root_candidates())
    }

    /// Assemble the grounded base prompt with fresh host context and tool
    /// calling scaffolding. Skill metadata remains on-demand in Skill Storage.
    pub fn build_grounded_system_prompt(&self) -> String {
        self.build_grounded_system_prompt_with_environment(&current_host_environment())
    }

    pub fn build_grounded_system_prompt_with_environment(
        &self,
        environment: &HostEnvironment,
    ) -> String {
        let environment_block = host_environment_block(environment);
        let base_prompt = format!(
            "{base_prompt}\n\n{environment_block}\n\n<tool_calling_guidance>\nIterative Tool Calling & Multi-Turn Refinement Rules:\n1. You can call tools multiple times across successive turns before providing your final answer to the user.\n2. For web research, use `search` with effort `quick` for simple lookups and `deep` for broad or multi-part questions. When the request language is clear, set search's optional `language` to its matching code (for example, `tr`) while preserving the user's query; refine genuinely ambiguous queries and distinguish entity collisions.\n3. If a requested lookup is unavailable or coverage is incomplete, say clearly in the user's language that you could not verify it; do not fill missing specific facts with guesses or claim consensus. Failed or partial searches do not establish that information is absent. Retry only by making an actual tool call, and only once with a targeted query when ambiguity or useful partial results justify it; do not retry provider outages.\n4. Gather supported facts across turns, then formulate your final synthesized response.\n5. Answer arithmetic, explanations, definitions and conversation directly without tools. Never use `shell_exec` to calculate.\n6. Only some tools are offered for each request; call only tools that are offered.\n7. When your answer uses search findings, put the finding's number in brackets right after each fact it supports, like [1] or [2]; cite only numbers that appear in the findings.\n\nAvailable Tool Trigger Guide:\n1. Use `knowledge_search` only for locally indexed knowledge; if the index is missing or empty, ask the user to index the intended folder in the app.\n2. Use `memory` with action `list`, `remember`, `update`, or `forget`; store only facts the user explicitly asked to retain. `remember` needs only `text`; scope defaults to global.\n3. Agent Skills:\n   - Call `read_skills` with `skill_name: \"<name>\"` to read the full SKILL.md guide for any task covered by an installed skill.\n   - Call `read_skills` (without arguments) to list all installed skills with summaries.\n   - Call `find_skills` with `query: \"<topic>\"` to search for skills online or locally.\n   - Call `install_skill` with `repo_or_url: \"<repo>\"` to install a new skill.\n4. File Operations: Call `read_file` or `ripgrep_search` to inspect local files; call `write_file` to create or update files.\n5. Terminal: Call `shell_exec` for interactive shell commands.\n6. Task Scheduling & Management:\n   - Call `schedule_task` when asked to schedule any future or recurring task.\n     * Direct OS tasks: set `task_type='system_command'`.\n     * Autonomous AI tasks: set `task_type='agent_prompt'`.\n     * Reminders/alerts: set `task_type='reminder'`.\n   - Call `list_scheduled_tasks` to list all scheduled tasks.\n   - Call `cancel_scheduled_task` to cancel a task.\n</tool_calling_guidance>",
            base_prompt = self.system_prompt,
            environment_block = environment_block,
        );

        format!(
            "{base_prompt}\n\n<skills_usage>\nWhen a task may involve a skill in the app-managed Skill Storage, use `read_skills` to find and load the relevant skill before acting. Match the task precisely to the skill's title and description so similarly named subjects are not confused. Load only the skill needed for the current task.\n</skills_usage>",
            base_prompt = base_prompt,
        )
    }
    /// Resolve model file full path.
    pub fn resolve_model_path(&self) -> PathBuf {
        self.resolve_model_path_at(&user_profile_root())
    }

    /// Resolve the CPU embedding model using the same writable-profile and
    /// bundled-model rules as the inference model path.
    pub fn resolve_embedding_model_path(&self) -> PathBuf {
        self.resolve_embedding_model_path_at(&user_profile_root())
    }

    fn resolve_embedding_model_path_at(&self, profile_root: &Path) -> PathBuf {
        self.resolve_embedding_model_path_at_roots(profile_root, &application_root_candidates())
    }

    fn resolve_embedding_model_path_at_roots(
        &self,
        profile_root: &Path,
        application_roots: &[PathBuf],
    ) -> PathBuf {
        let mut config = self.clone();
        config.model_file = self.embedding_model_file.clone();
        config.resolve_model_path_at_roots(profile_root, application_roots)
    }

    fn resolve_model_path_at(&self, profile_root: &Path) -> PathBuf {
        self.resolve_model_path_at_roots(profile_root, &application_root_candidates())
    }

    fn resolve_model_path_at_roots(
        &self,
        profile_root: &Path,
        application_roots: &[PathBuf],
    ) -> PathBuf {
        let model_path = self.model_path.join(&self.model_file);
        if !model_path.is_absolute() {
            if let Ok(relative_to_data) = model_path.strip_prefix("data") {
                let user_model = self
                    .resolve_data_dir_at_roots(profile_root, application_roots)
                    .join(relative_to_data);
                if user_model.exists() {
                    return user_model;
                }
                let bundled_model = resolve_relative_path(&model_path, application_roots);
                if bundled_model.exists() {
                    return bundled_model;
                }
                return user_model;
            }
        }
        if model_path.is_absolute() {
            model_path
        } else {
            resolve_relative_path(&model_path, application_roots)
        }
    }

    /// Resolve llama-server executable path.
    pub fn resolve_server_path(&self) -> PathBuf {
        self.resolve_path(&self.server_path)
    }

    /// Resolve a relative data directory beneath the writable per-user root.
    pub fn resolve_data_dir(&self) -> PathBuf {
        self.resolve_data_dir_at(&user_profile_root())
    }

    fn resolve_data_dir_at(&self, profile_root: &Path) -> PathBuf {
        self.resolve_data_dir_at_roots(profile_root, &application_root_candidates())
    }

    fn resolve_data_dir_at_roots(
        &self,
        profile_root: &Path,
        application_roots: &[PathBuf],
    ) -> PathBuf {
        if self.data_dir.is_absolute() {
            self.data_dir.clone()
        } else if let Some(legacy_root) =
            existing_legacy_data_root(&self.data_dir, application_roots)
        {
            // Keep an existing portable database at its prior location. If
            // the package was moved to a read-only location, callers receive
            // the resulting open/write error instead of silently creating an
            // empty database in LocalAppData.
            legacy_root
        } else {
            profile_root.join(&self.data_dir)
        }
    }
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || IpAddr::from_str(host.trim_matches(['[', ']']))
            .map(|address| address.is_loopback())
            .unwrap_or(false)
}

fn host_environment_block(environment: &HostEnvironment) -> String {
    format!(
        "<host_environment>\n- Current local date/time: {}\n- Time zone: {} (UTC offset {})\n- Operating System: {}\n- Architecture: {}\n- Workspace Directory: {}\n- Execution Engine: Local managed inference server (VRAM telemetry may be unavailable)\n</host_environment>",
        environment.local_datetime,
        environment.timezone_name,
        environment.utc_offset,
        environment.operating_system,
        environment.architecture,
        environment.workspace,
    )
}

/// Replace all old environment blocks in an existing system message with the
/// single current block, preserving the rest of that message.
pub(crate) fn refresh_host_environment_block(
    prompt: &str,
    environment: &HostEnvironment,
) -> String {
    const OPEN: &str = "<host_environment>";
    const CLOSE: &str = "</host_environment>";

    let replacement = host_environment_block(environment);
    let mut output = String::with_capacity(prompt.len() + replacement.len());
    let mut remaining = prompt;
    let mut inserted = false;
    while let Some(start) = remaining.find(OPEN) {
        output.push_str(&remaining[..start]);
        let content_start = start + OPEN.len();
        if let Some(end) = remaining[content_start..].find(CLOSE) {
            let end = content_start + end + CLOSE.len();
            if !inserted {
                output.push_str(&replacement);
                inserted = true;
            }
            remaining = &remaining[end..];
        } else {
            if !inserted {
                output.push_str(&replacement);
                inserted = true;
            }
            remaining = "";
            break;
        }
    }
    output.push_str(remaining);
    if !inserted {
        output.push_str("\n\n");
        output.push_str(&replacement);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn private_test_root(label: &str) -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "piertanova-config-{label}-{}-{nonce}",
            std::process::id()
        ))
    }

    #[test]
    fn test_default_config() {
        let config = PiertanovaConfig::default();
        assert_eq!(config.context_length, 16384);
        assert_eq!(config.max_tokens, 4096);
        assert_eq!(config.explicit_memory_token_cap, 512);
        assert!((config.temperature - 0.7).abs() < f32::EPSILON);
        assert_eq!(config.model_file, "gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf");
    }

    #[test]
    fn legacy_confirmation_false_is_normalized_and_prompt_uses_current_tools() {
        let root = private_test_root("confirmation-policy");
        fs::create_dir_all(&root).unwrap();
        let path = root.join("config.toml");
        let legacy = toml::to_string(&PiertanovaConfig::default())
            .unwrap()
            .replace(
                "require_tool_confirmation = true",
                "require_tool_confirmation = false",
            );
        fs::write(&path, legacy).unwrap();

        let config = PiertanovaConfig::load(&path).unwrap();
        assert!(config.require_tool_confirmation);
        let prompt = config.build_grounded_system_prompt();
        for current in ["`search`", "`knowledge_search`", "`memory`"] {
            assert!(prompt.contains(current), "prompt omits {current}");
        }
        for retired in [
            "web_search",
            "deep_search",
            "get_current_time",
            "rate_source_trust",
        ] {
            assert!(
                !prompt.contains(retired),
                "prompt still references {retired}"
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn portable_root_precedes_still_existing_build_workspace() {
        let fixture = private_test_root("root-order");
        let package = fixture.join("package");
        let source = fixture.join("source");
        fs::create_dir_all(package.join("config")).unwrap();
        fs::create_dir_all(source.join("rust/config")).unwrap();
        fs::write(package.join("config/default.toml"), b"package").unwrap();
        fs::write(source.join("rust/config/default.toml"), b"source").unwrap();

        let roots = application_root_candidates_at(&package.join("piertanova.exe"), &source);
        assert_eq!(roots, vec![package, source]);
        fs::remove_dir_all(fixture).unwrap();
    }

    #[test]
    fn relative_data_and_default_model_paths_use_writable_profile_root() {
        let root = private_test_root("paths").join("LocalAppData/Piertanova");
        let mut config = PiertanovaConfig {
            data_dir: PathBuf::from("data"),
            model_path: PathBuf::from("data/models"),
            ..PiertanovaConfig::default()
        };
        let application_roots = Vec::new();

        assert_eq!(
            config.resolve_data_dir_at_roots(&root, &application_roots),
            root.join("data")
        );
        assert_eq!(
            config.resolve_model_path_at_roots(&root, &application_roots),
            root.join("data/models").join(&config.model_file)
        );

        config.data_dir = root.join("selected-data");
        assert_eq!(
            config.resolve_data_dir_at_roots(&root, &application_roots),
            root.join("selected-data")
        );
        let _ = fs::remove_dir_all(root.parent().unwrap());
    }

    #[test]
    fn relative_embedding_model_prefers_profile_then_bundled_path() {
        let fixture = private_test_root("embedding-model-path");
        let profile_root = fixture.join("LocalAppData/Piertanova");
        let package_root = fixture.join("package");
        let embedding_name = "nomic-embed-text-v2-moe.Q4_K_M.gguf";
        let bundled_model = package_root.join("data/models").join(embedding_name);
        fs::create_dir_all(bundled_model.parent().unwrap()).unwrap();
        fs::write(&bundled_model, b"bundled fixture model").unwrap();

        let config = PiertanovaConfig {
            data_dir: PathBuf::from("data"),
            model_path: PathBuf::from("data/models"),
            embedding_model_file: embedding_name.into(),
            ..PiertanovaConfig::default()
        };
        let application_roots = vec![package_root.clone()];
        assert_eq!(
            config.resolve_embedding_model_path_at_roots(&profile_root, &application_roots),
            bundled_model
        );

        let profile_model = profile_root.join("data/models").join(embedding_name);
        fs::create_dir_all(profile_model.parent().unwrap()).unwrap();
        fs::write(&profile_model, b"profile fixture model").unwrap();
        assert_eq!(
            config.resolve_embedding_model_path_at_roots(&profile_root, &application_roots),
            profile_model,
            "a downloaded profile model takes precedence over the bundled copy"
        );
        fs::remove_dir_all(fixture).unwrap();
    }

    #[test]
    fn existing_portable_database_is_kept_at_its_previous_root() {
        let fixture = private_test_root("legacy-data");
        let package_root = fixture.join("portable");
        let prior_data = package_root.join("data");
        let profile_root = fixture.join("LocalAppData/Piertanova");
        fs::create_dir_all(prior_data.join("db")).unwrap();
        fs::write(prior_data.join("db/piertanova.db"), b"fixture database").unwrap();

        let config = PiertanovaConfig {
            data_dir: PathBuf::from("data"),
            ..PiertanovaConfig::default()
        };
        assert_eq!(
            config.resolve_data_dir_at_roots(&profile_root, std::slice::from_ref(&package_root)),
            prior_data,
            "existing user database must not be hidden behind a new empty profile database"
        );

        fs::remove_dir_all(fixture).unwrap();
    }

    #[test]
    fn read_only_package_keeps_bundled_model_resolution_independent_of_cwd() {
        let fixture = private_test_root("packaged-model");
        let package_root = fixture.join("package");
        let profile_root = fixture.join("LocalAppData/Piertanova");
        let package_model = package_root
            .join("data/models")
            .join("gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf");
        fs::create_dir_all(package_model.parent().unwrap()).unwrap();
        fs::write(&package_model, b"fixture model").unwrap();
        let misleading_cwd_model = fixture
            .join("changed-cwd/data/models")
            .join("gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf");
        fs::create_dir_all(misleading_cwd_model.parent().unwrap()).unwrap();
        fs::write(&misleading_cwd_model, b"wrong model").unwrap();

        let config = PiertanovaConfig {
            data_dir: PathBuf::from("data"),
            model_path: PathBuf::from("data/models"),
            ..PiertanovaConfig::default()
        };
        assert_eq!(
            config.resolve_model_path_at_roots(&profile_root, std::slice::from_ref(&package_root)),
            package_model,
            "a packaged model remains discoverable when mutable data moves to LocalAppData"
        );
        assert_eq!(
            config.resolve_data_dir_at_roots(&profile_root, std::slice::from_ref(&package_root)),
            profile_root.join("data"),
            "an empty read-only package data directory is not used as mutable storage"
        );

        fs::remove_dir_all(fixture).unwrap();
    }

    #[test]
    fn user_config_initialization_preserves_legacy_settings_or_uses_read_only_template() {
        let root = private_test_root("config-init");
        let package = root.join("package");
        let user = root.join("LocalAppData/Piertanova/config/default.toml");
        let legacy = package.join("rust/config/default.toml");
        let template = package.join("config/default.toml");
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        fs::create_dir_all(template.parent().unwrap()).unwrap();
        fs::write(&legacy, "legacy_user_setting = true\n").unwrap();
        fs::write(&template, "package_template_setting = true\n").unwrap();

        initialize_user_config_file(&user, std::slice::from_ref(&legacy), Some(&template)).unwrap();
        assert_eq!(
            fs::read_to_string(&user).unwrap(),
            "legacy_user_setting = true\n",
            "writable previous settings take precedence over the shipped template"
        );
        fs::remove_dir_all(&root).unwrap();

        let root = private_test_root("readonly-template");
        let package = root.join("package");
        let user = root.join("LocalAppData/Piertanova/config/default.toml");
        let legacy = package.join("rust/config/default.toml");
        let template = package.join("config/default.toml");
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        fs::create_dir_all(template.parent().unwrap()).unwrap();
        fs::write(&legacy, "read_only_package_settings = true\n").unwrap();
        fs::write(&template, "package_template_setting = true\n").unwrap();
        let original_permissions = fs::metadata(&legacy).unwrap().permissions();
        let mut permissions = original_permissions.clone();
        permissions.set_readonly(true);
        fs::set_permissions(&legacy, permissions).unwrap();

        initialize_user_config_file(&user, std::slice::from_ref(&legacy), Some(&template)).unwrap();
        assert_eq!(
            fs::read_to_string(&user).unwrap(),
            "package_template_setting = true\n",
            "read-only package configuration must never be the mutable settings file"
        );
        fs::set_permissions(&legacy, original_permissions).unwrap();
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn test_toml_roundtrip() {
        let config = PiertanovaConfig::default();
        let serialized = toml::to_string(&config).expect("failed to serialize config");
        let deserialized: PiertanovaConfig =
            toml::from_str(&serialized).expect("failed to deserialize config");
        assert_eq!(config.model_file, deserialized.model_file);
        assert_eq!(config.context_length, deserialized.context_length);
        assert_eq!(
            config.explicit_memory_token_cap,
            deserialized.explicit_memory_token_cap
        );
        assert_eq!(
            config.conversation_memory_learning_enabled,
            deserialized.conversation_memory_learning_enabled
        );
    }

    #[test]
    fn legacy_toml_defaults_conversation_memory_learning_to_off() {
        let serialized = toml::to_string(&PiertanovaConfig::default()).unwrap();
        let legacy = serialized
            .lines()
            .filter(|line| !line.starts_with("conversation_memory_learning_enabled ="))
            .collect::<Vec<_>>()
            .join("\n");
        let legacy: PiertanovaConfig = toml::from_str(&legacy).unwrap();
        assert!(!legacy.conversation_memory_learning_enabled);
    }

    #[test]
    fn legacy_toml_defaults_memory_token_cap_and_invalid_caps_are_rejected() {
        let serialized = toml::to_string(&PiertanovaConfig::default()).unwrap();
        let legacy = serialized
            .lines()
            .filter(|line| !line.starts_with("explicit_memory_token_cap ="))
            .collect::<Vec<_>>()
            .join("\n");
        let legacy: PiertanovaConfig = toml::from_str(&legacy).unwrap();
        assert_eq!(legacy.explicit_memory_token_cap, 512);
        legacy.validate_explicit_memory_token_cap().unwrap();

        let mut config = legacy;
        config.explicit_memory_token_cap = 0;
        config.validate_explicit_memory_token_cap().unwrap();
        config.explicit_memory_token_cap = MAX_EXPLICIT_MEMORY_TOKEN_CAP + 1;
        assert!(config.validate_explicit_memory_token_cap().is_err());
    }

    #[test]
    fn test_load_or_default_nonexistent() {
        let path = Path::new("non_existent_config_file_12345.toml");
        let config = PiertanovaConfig::load_or_default(path);
        assert_eq!(config.context_length, 16384);
    }

    #[test]
    fn test_grounded_system_prompt_uses_skill_storage_directive() {
        let config = PiertanovaConfig::default();
        let prompt = config.build_grounded_system_prompt();
        assert!(!prompt.contains("<skills>"));
        assert!(!prompt.contains("</skills>"));
        assert!(prompt.contains("read_skills"));
        assert!(prompt.contains("find_skills"));
        assert!(prompt.contains("install_skill"));
    }

    #[test]
    fn grounded_prompt_handles_unverified_searches_without_persisting_environment() {
        let saved_prompt = "Custom saved prompt marker".to_string();
        let config = PiertanovaConfig {
            system_prompt: saved_prompt.clone(),
            ..PiertanovaConfig::default()
        };
        let environment = HostEnvironment {
            local_datetime: "2099-12-31 23:59:58".into(),
            timezone_name: "Test/Zone".into(),
            utc_offset: "+03:00".into(),
            operating_system: "test-os".into(),
            architecture: "test-arch".into(),
            workspace: "test-workspace".into(),
        };

        let prompt = config.build_grounded_system_prompt_with_environment(&environment);

        assert!(prompt.starts_with(&saved_prompt));
        assert!(prompt.contains("2099-12-31 23:59:58"));
        assert_eq!(prompt.matches("<host_environment>").count(), 1);
        assert!(prompt.contains("in the user's language"));
        assert!(prompt.contains("search's optional `language`"));
        assert!(prompt.contains("preserving the user's query"));
        assert!(prompt
            .contains("Failed or partial searches do not establish that information is absent"));
        assert!(prompt.contains("do not retry provider outages"));
        assert_eq!(config.system_prompt, saved_prompt);
        assert!(!config.system_prompt.contains("2099-12-31"));
    }

    #[test]
    fn thinking_level_changes_runtime_request_parameters() {
        let mut config = PiertanovaConfig {
            disable_thinking: false,
            max_tokens: 4096,
            ..PiertanovaConfig::default()
        };

        config.thinking_level = 1;
        assert_eq!(config.effective_max_tokens(), 1024);
        config.thinking_level = 2;
        assert_eq!(config.effective_max_tokens(), 2048);
        config.thinking_level = 3;
        assert_eq!(config.effective_max_tokens(), 4096);
        assert_eq!(config.chat_template_kwargs()["enable_thinking"], true);

        config.disable_thinking = true;
        assert_eq!(config.effective_max_tokens(), 4096);
        assert_eq!(config.chat_template_kwargs()["enable_thinking"], false);
    }

    #[test]
    fn gpu_admission_rejects_unknown_or_over_budget_gpu_models() {
        let mut config = PiertanovaConfig {
            model_file: "unknown-model.gguf".to_string(),
            ..PiertanovaConfig::default()
        };
        assert!(config.validate_gpu_admission().is_err());

        config.model_file = "gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf".to_string();
        config.active_vram_budget_mb = 1;
        assert!(config.validate_gpu_admission().is_err());

        config.gpu_layers = 0;
        assert!(config.validate_gpu_admission().is_ok());
    }

    #[test]
    fn gpu_layer_validation_distinguishes_cpu_partial_and_invalid_modes() {
        let mut config = PiertanovaConfig::default();
        let full = config
            .estimated_inference_vram_mb()
            .expect("supported model has an estimate");

        config.gpu_layers = 1;
        let partial = config
            .estimated_inference_vram_mb()
            .expect("partial GPU offload remains estimable");
        assert!(partial < full);

        config.gpu_layers = 0;
        assert_eq!(config.estimated_inference_vram_mb(), Some(0));
        assert!(config.validate_gpu_admission().is_ok());

        config.gpu_layers = -1;
        let error = config
            .validate_gpu_admission()
            .expect_err("negative -ngl must not be treated as CPU mode");
        assert!(error.to_string().contains("invalid GPU layer count"));
    }

    #[test]
    fn thinking_level_is_clamped_for_template_requests() {
        let mut config = PiertanovaConfig {
            thinking_level: 0,
            ..PiertanovaConfig::default()
        };
        assert_eq!(config.normalized_thinking_level(), 1);
        config.thinking_level = 255;
        assert_eq!(config.normalized_thinking_level(), 3);
    }

    #[test]
    fn offline_policy_accepts_only_loopback_inference_hosts() {
        let mut config = PiertanovaConfig {
            internet_enabled: false,
            ..PiertanovaConfig::default()
        };

        for host in ["localhost", "127.0.0.1", "::1", "[::1]"] {
            config.server_host = host.to_string();
            config
                .validate_offline_endpoints()
                .unwrap_or_else(|error| panic!("{host} should be accepted offline: {error:#}"));
        }

        config.server_host = "inference.example.com".to_string();
        let error = config
            .validate_offline_endpoints()
            .expect_err("remote inference host must be rejected offline");
        assert!(error.to_string().contains("loopback"));
    }

    #[test]
    fn public_network_operations_are_rejected_when_offline() {
        let config = PiertanovaConfig {
            internet_enabled: false,
            ..PiertanovaConfig::default()
        };
        let error = config
            .require_public_network("deep search")
            .expect_err("public operation must be rejected offline");
        assert!(error.to_string().contains("internet access is disabled"));
    }

    #[test]
    fn live_policy_rejects_remote_inference_after_revocation() {
        let previous_policy = ToolExecutionPolicy::current().internet_enabled();
        ToolExecutionPolicy::set_current_internet_enabled(false);

        let config = PiertanovaConfig {
            server_host: "inference.example.com".to_string(),
            internet_enabled: true,
            ..PiertanovaConfig::default()
        };
        let error = config
            .validate_offline_endpoints()
            .expect_err("revoked live policy must reject remote inference");
        assert!(error.to_string().contains("loopback"));

        ToolExecutionPolicy::set_current_internet_enabled(previous_policy);
    }
}
