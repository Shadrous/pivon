use piertanova_tools::ToolExecutionPolicy;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use tracing::{info, warn};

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

    /// Maximum number of tool iterations in a single conversation turn.
    #[serde(default = "default_max_tool_turns")]
    pub max_tool_turns: usize,

    /// Whether to require explicit user confirmation before executing mutating/shell tools.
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
            max_tool_turns: default_max_tool_turns(),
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
        let config: PiertanovaConfig = toml::from_str(&content)?;
        info!("Loaded config from {}", path.display());
        Ok(config)
    }

    /// Load from file, falling back to defaults if the file is missing
    /// or contains errors.
    pub fn load_or_default(path: &Path) -> Self {
        let resolved_path = if path.exists() {
            path.to_path_buf()
        } else {
            // Check parent dirs from executable
            let mut found = path.to_path_buf();
            if let Ok(exe) = std::env::current_exe() {
                let mut cur = exe.parent();
                while let Some(parent) = cur {
                    let candidate = parent.join(path);
                    if candidate.exists() {
                        found = candidate;
                        break;
                    }
                    cur = parent.parent();
                }
            }
            found
        };

        match Self::load(&resolved_path) {
            Ok(config) => config,
            Err(e) => {
                warn!(
                    "Could not load config from {}: {}. Using defaults.",
                    resolved_path.display(),
                    e
                );
                Self::default()
            }
        }
    }

    /// Resolve a relative path against current directory or repository root.
    pub fn resolve_path(&self, relative_or_abs: &Path) -> PathBuf {
        if relative_or_abs.is_absolute() {
            return relative_or_abs.to_path_buf();
        }

        // 1. Try relative to current working directory
        if let Ok(cwd) = std::env::current_dir() {
            let candidate = cwd.join(relative_or_abs);
            if candidate.exists() {
                return candidate;
            }
        }

        // 2. Try walking up from current executable
        if let Ok(exe) = std::env::current_exe() {
            let mut cur = exe.parent();
            while let Some(parent) = cur {
                let candidate = parent.join(relative_or_abs);
                if candidate.exists() {
                    return candidate;
                }
                cur = parent.parent();
            }
        }

        // 3. Fallback to current directory join
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(relative_or_abs)
    }

    /// Assemble the grounded base system prompt with hardware specs and tool
    /// calling scaffolding. Skill metadata and instructions are owned by the
    /// application Skill Storage and are never embedded in this prompt.
    pub fn build_grounded_system_prompt(&self) -> String {
        let os_str = std::env::consts::OS;
        let arch_str = std::env::consts::ARCH;
        let cwd_str = std::env::current_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| ".".to_string());
        let home_str = dirs::home_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let desktop_str = dirs::desktop_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_default();

        let base_prompt = format!(
            "{base_prompt}\n\n<host_environment>\n- Operating System: {os} ({arch})\n- Workspace Directory: {cwd}\n- User Home: {home}\n- User Desktop: {desktop}\n- Execution Engine: Local managed inference server (VRAM telemetry may be unavailable)\n</host_environment>{skills}\n\n<tool_calling_guidance>\nIterative Tool Calling & Multi-Turn Refinement Rules:\n1. You can call tools multiple times across successive turns before providing your final answer to the user.\n2. If search results for a query are incomplete, ambiguous, or contain irrelevant entity collisions (such as infrastructure, monuments, or landmarks instead of a person), do NOT give up or invent data. Analyze what is missing, reformulate your query with specific distinguishing keywords (e.g. adding full names, 'biographical', 'physical', specific units, or language of origin), and call `web_search` again.\n3. Gather all necessary facts across turns, then formulate your final synthesized response.\n\nAvailable Tool Trigger Guide:\n1. Clock & Date: Call `get_current_time` whenever the user asks for the time, date, day of the week, or any relative date calculation.\n2. Web Search & Research: Call `web_search` for quick lookups; call `deep_search` for multi-faceted research queries with domain trust scores.\n3. Agent Skills:\n   - Call `read_skills` with `skill_name: \"<name>\"` to read the full SKILL.md guide for any task covered by an installed skill.\n   - Call `read_skills` (without arguments) to list all installed skills with summaries.\n   - Call `find_skills` with `query: \"<topic>\"` to search for skills online or locally.\n   - Call `install_skill` with `repo_or_url: \"<repo>\"` to install a new skill.\n4. File Operations: Call `read_file` or `ripgrep_search` to inspect local files; call `write_file` to create or update files.\n5. Terminal: Call `shell_exec` for interactive shell commands.\n6. Task Scheduling & Management:\n   - Call `schedule_task` when asked to schedule any future or recurring task.\n     * Direct OS tasks: set `task_type='system_command'`.\n     * Autonomous AI tasks: set `task_type='agent_prompt'`.\n     * Reminders/alerts: set `task_type='reminder'`.\n   - Call `list_scheduled_tasks` to list scheduled tasks.\n   - Call `cancel_scheduled_task` to cancel a scheduled task.\n</tool_calling_guidance>",
            base_prompt = self.system_prompt,
            os = os_str,
            arch = arch_str,
            cwd = cwd_str,
            home = home_str,
            desktop = desktop_str,
            skills = "",
        );

        format!(
            "{base_prompt}\n\n<skills_usage>\nWhen a task may involve a skill in the app-managed Skill Storage, use `read_skills` to find and load the relevant skill before acting. Match the task precisely to the skill's title and description so similarly named subjects are not confused. Load only the skill needed for the current task.\n</skills_usage>",
            base_prompt = base_prompt,
        )
    }

    /// Resolve model file full path.
    pub fn resolve_model_path(&self) -> PathBuf {
        self.resolve_path(&self.model_path.join(&self.model_file))
    }

    /// Resolve llama-server executable path.
    pub fn resolve_server_path(&self) -> PathBuf {
        self.resolve_path(&self.server_path)
    }

    /// Resolve data directory path.
    pub fn resolve_data_dir(&self) -> PathBuf {
        self.resolve_path(&self.data_dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_config() {
        let config = PiertanovaConfig::default();
        assert_eq!(config.context_length, 16384);
        assert_eq!(config.max_tokens, 4096);
        assert!((config.temperature - 0.7).abs() < f32::EPSILON);
        assert_eq!(config.model_file, "gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf");
    }

    #[test]
    fn test_toml_roundtrip() {
        let config = PiertanovaConfig::default();
        let serialized = toml::to_string(&config).expect("failed to serialize config");
        let deserialized: PiertanovaConfig =
            toml::from_str(&serialized).expect("failed to deserialize config");
        assert_eq!(config.model_file, deserialized.model_file);
        assert_eq!(config.context_length, deserialized.context_length);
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
    fn thinking_level_changes_runtime_request_parameters() {
        let mut config = PiertanovaConfig::default();
        config.disable_thinking = false;
        config.max_tokens = 4096;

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
        let mut config = PiertanovaConfig::default();
        config.model_file = "unknown-model.gguf".to_string();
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
        let mut config = PiertanovaConfig::default();
        config.thinking_level = 0;
        assert_eq!(config.normalized_thinking_level(), 1);
        config.thinking_level = 255;
        assert_eq!(config.normalized_thinking_level(), 3);
    }

    #[test]
    fn offline_policy_accepts_only_loopback_inference_hosts() {
        let mut config = PiertanovaConfig::default();
        config.internet_enabled = false;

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
        let mut config = PiertanovaConfig::default();
        config.internet_enabled = false;
        let error = config
            .require_public_network("deep search")
            .expect_err("public operation must be rejected offline");
        assert!(error.to_string().contains("internet access is disabled"));
    }

    #[test]
    fn live_policy_rejects_remote_inference_after_revocation() {
        let previous_policy = ToolExecutionPolicy::current().internet_enabled();
        ToolExecutionPolicy::set_current_internet_enabled(false);

        let mut config = PiertanovaConfig::default();
        config.server_host = "inference.example.com".to_string();
        config.internet_enabled = true;
        let error = config
            .validate_offline_endpoints()
            .expect_err("revoked live policy must reject remote inference");
        assert!(error.to_string().contains("loopback"));

        ToolExecutionPolicy::set_current_internet_enabled(previous_policy);
    }
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || IpAddr::from_str(host.trim_matches(['[', ']']))
            .map(|address| address.is_loopback())
            .unwrap_or(false)
}
