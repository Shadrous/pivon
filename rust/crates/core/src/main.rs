use anyhow::Result;
use piertanova_core::config::PiertanovaConfig;
use piertanova_core::engine::{InferenceEngine, ChatMessage, MessageRole};
use tracing::info;
use tokio::io::{self, AsyncBufReadExt, BufReader};
use std::path::PathBuf;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();
    info!("Starting Piertanova CLI");
    
    let config_path = PathBuf::from("../../config/default.toml");
    let _config = PiertanovaConfig::load_or_default(&config_path);
    
    todo!("Implement chat loop")
}
