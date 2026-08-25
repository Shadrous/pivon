use crate::settings::{estimate_vram_usage, get_config};
use serde::{Deserialize, Serialize};

/// System runtime status telemetry for Flutter GUI.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SystemStatus {
    pub is_model_loaded: bool,
    pub active_streams_count: usize,
    pub vram_allocated_mb: usize,
    pub context_tokens_used: usize,
    pub is_summarizing: bool,
    pub safe_limit_tokens: usize,
}

/// Retrieve the active system status snapshot.
pub fn get_system_status() -> SystemStatus {
    let config = get_config();
    let vram_mb = estimate_vram_usage(config.context_length, "fp16");

    SystemStatus {
        is_model_loaded: true,
        active_streams_count: 0,
        vram_allocated_mb: vram_mb,
        context_tokens_used: 0,
        is_summarizing: false,
        safe_limit_tokens: config.context_length,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_system_status_defaults() {
        let status = get_system_status();
        assert!(status.is_model_loaded);
        assert!(status.vram_allocated_mb > 0);
    }
}
