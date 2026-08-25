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
                "You are Piertanova, a helpful local AI assistant. ",
                "You are running entirely on the user's machine. ",
                "Be concise, accurate, and helpful. ",
                "When using tools, explain what you're doing.",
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
}
