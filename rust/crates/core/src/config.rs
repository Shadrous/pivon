use std::path::PathBuf;
use serde::{Serialize, Deserialize};

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct PiertanovaConfig {
    pub model_path: PathBuf,
    pub context_length: usize,
    pub temperature: f32,
    pub system_prompt: String,
    pub data_dir: PathBuf,
}

impl Default for PiertanovaConfig {
    fn default() -> Self {
        Self {
            model_path: PathBuf::from("models/mistral.gguf"),
            context_length: 16384,
            temperature: 0.7,
            system_prompt: "You are Piertanova, an AI assistant.".to_string(),
            data_dir: PathBuf::from("data"),
        }
    }
}

impl PiertanovaConfig {
    pub fn load(path: &std::path::Path) -> anyhow::Result<Self> {
        let content = std::fs::read_to_string(path)?;
        let config: PiertanovaConfig = toml::from_str(&content)?;
        Ok(config)
    }

    pub fn load_or_default(path: &std::path::Path) -> Self {
        Self::load(path).unwrap_or_default()
    }
}
