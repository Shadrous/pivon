use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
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
    #[serde(default = "default_false")]
    pub internet_enabled: bool,

    /// Minutes to delay an autonomous scheduled task if heavy VRAM usage/gaming is detected.
    #[serde(default = "default_vram_retry_minutes")]
    pub scheduled_task_vram_retry_minutes: u64,
}

fn default_vram_retry_minutes() -> u64 {
    15
}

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
            temperature: 0.7,
            system_prompt: concat!(
                "You are Piertanova, a fast, accurate 100% local AI assistant running natively on the user's computer. ",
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
            internet_enabled: false,
            scheduled_task_vram_retry_minutes: 15,
        }
    }
}

impl PiertanovaConfig {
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

    /// Assemble the fully grounded system prompt with hardware specs, host environment, and tool calling scaffolding.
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

        let skills = piertanova_tools::skills::discover_skills(None);
        let mut skills_block = String::from(
            "\n\n<skills>\nYou have access to specialized 'Agent Skills'. Skills are modular folders containing a `SKILL.md` file with expert instructions, workflows, best practices, scripts, and resources.\n\n"
        );

        if skills.is_empty() {
            skills_block.push_str(
                "No custom skills currently installed in `~/.agents/skills/` or workspace.\nUse `find_skills` to search for skills online, and `install_skill` to install them.\n",
            );
        } else {
            skills_block.push_str("Available locally installed skills:\n");
            for s in &skills {
                skills_block.push_str(&format!(
                    "- **{}**: {} (Location: {})\n",
                    s.name,
                    s.description.trim(),
                    s.path.display()
                ));
            }
        }

        skills_block.push_str(
            "\nSKILL USAGE RULES:\n\
            1. When the user asks 'What skills do you have?' or inquires about your specialized capabilities, reference the installed skills listed above.\n\
            2. MANDATORY PROGRAMMING LANGUAGE & CODING SKILL CHECK:\n\
               - Before reading, creating, modifying, refactoring, or touching code in ANY programming language or framework (e.g. Rust, Dart, Flutter, SQLite, Python, C/C++, Slint, Android):\n\
                 * Check the installed `<skills>` catalog above for any skill dedicated to that language, framework, or coding standard (e.g. `rust-skills` for Rust, `dart-*` or `flutter-*` for Dart/Flutter, `sqlite-database-expert` for SQLite, `code-standards` for general code changes).\n\
                 * You MUST IMMEDIATELY invoke `read_skills` with `skill_name: \"<name>\"` (e.g. `read_skills(skill_name: \"rust-skills\")` or `read_skills(skill_name: \"flutter-animations\")`) to load the expert guidelines, architecture conventions, and error patterns BEFORE writing or suggesting code changes.\n\
                 * NEVER write, modify, or propose code without first reading the corresponding installed language/framework skill.\n\
            3. To search for new skills locally or online across the global Agent Skills ecosystem, call `find_skills` with `query: \"<topic>\"`.\n\
            4. To install a new skill from GitHub or a URL, call `install_skill` with `repo_or_url: \"<repo>\"`.\n\
            </skills>",
        );

        format!(
            "{base_prompt}\n\n<host_environment>\n- Operating System: {os} ({arch})\n- Workspace Directory: {cwd}\n- User Home: {home}\n- User Desktop: {desktop}\n- Execution Engine: Local Hardware Accelerator (Privacy-First, Sub-10ms VRAM Recovery)\n</host_environment>{skills}\n\n<tool_calling_guidance>\nYou have native tool calling capabilities.\nCRITICAL TOOL CALLING & REASONING RULES:\n1. When a task requires external data (such as web search, current clock/date, local files, reading skills, or scheduling), STOP YOUR REASONING IMMEDIATELY and emit the tool call function.\n2. NEVER pretend, simulate, or narrate waiting for tool execution inside your thoughts.\n3. NEVER assume, simulate, or hallucinate hypothetical tool outputs (e.g. DO NOT say \"Assuming the search returned X, I will proceed\", DO NOT say \"I need to wait for the tool output...\").\n4. Emit the actual tool call immediately. The execution environment runs the tool in real time and automatically injects the genuine output into the next turn.\n5. NEVER output your thinking, planning steps, or narration before calling a tool. Invoke the tool directly.\n6. Only respond with conversational text after the tool has executed and returned its result, or when no tool is required.\n7. TOOL OUTPUT CONSUMPTION RULE: When a tool message (`role: 'tool'`) is returned in the conversation history, that output IS the complete, real-time result of the tool execution. You MUST IMMEDIATELY synthesize your answer from it. NEVER say that you are waiting for tool results, and NEVER state that you will wait for a future turn. The tool execution has concluded.\n\nAvailable Tool Trigger Guide:\n1. Clock & Date: Call `get_current_time` whenever the user asks for the time, date, day of the week, or any relative date calculation (e.g. \"what day was it X days ago\", \"what is today's date\").\n2. Web Search & Research: Call `web_search` for quick lookups; call `deep_search` for complex multi-faceted research comparisons with domain trust scores.\n3. Agent Skills:\n   - Call `read_skills` with `skill_name: \"<name>\"` to read the full SKILL.md guide for any task covered by an installed skill.\n   - Call `read_skills` (without arguments) to list all installed skills with summaries.\n   - Call `find_skills` with `query: \"<topic>\"` to search for skills online or locally.\n   - Call `install_skill` with `repo_or_url: \"<repo>\"` to install a new skill.\n4. File Operations: Call `read_file` or `ripgrep_search` to inspect local files; call `write_file` to create or update files (e.g. notes on Desktop or code files).\n5. Terminal: Call `shell_exec` for interactive shell commands.\n6. Task Scheduling & Management:\n   - Call `schedule_task` when asked to schedule any future or recurring task.\n     * Direct OS tasks (e.g. PC shutdown `shutdown /s /t 0`, lock, reboot, backup script): set `task_type='system_command'` (runs with 0 MB VRAM without waking the LLM).\n     * Autonomous AI tasks (e.g. daily searches, generating recipe notes on Desktop, daily news brief): set `task_type='agent_prompt'` (the background daemon will automatically wake you on schedule, run your tool loop, save the output, and put you back to sleep).\n     * Reminders/alerts: set `task_type='reminder'`.\n   - Call `list_scheduled_tasks` when the user asks what tasks or alarms are scheduled.\n   - Call `cancel_scheduled_task` when the user wants to cancel or delete a scheduled task.\n</tool_calling_guidance>",
            base_prompt = self.system_prompt,
            os = os_str,
            arch = arch_str,
            cwd = cwd_str,
            home = home_str,
            desktop = desktop_str,
            skills = skills_block,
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
    fn test_grounded_system_prompt_contains_skills_block() {
        let config = PiertanovaConfig::default();
        let prompt = config.build_grounded_system_prompt();
        assert!(prompt.contains("<skills>"));
        assert!(prompt.contains("</skills>"));
        assert!(prompt.contains("read_skills"));
        assert!(prompt.contains("find_skills"));
        assert!(prompt.contains("install_skill"));
    }
}
