//! Optional, bounded inference diagnostics.
//!
//! Debug capture is deliberately isolated from the inference engine and is
//! disabled unless the user enables it in Settings.

use crate::config::PiertanovaConfig;
use serde_json::Value;
use std::fs;

/// Persist the latest inference turn only when the user explicitly enabled debug mode.
pub fn record_inference_turn(config: &PiertanovaConfig, turn: &Value) {
    if !config.debug_mode {
        return;
    }

    let log_dir = config.resolve_path(&config.data_dir).join("logs");
    if fs::create_dir_all(&log_dir).is_err() {
        return;
    }

    let path = log_dir.join("last_inference_dump.json");
    if let Ok(serialized) = serde_json::to_string_pretty(turn) {
        let _ = fs::write(path, serialized);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn capture_is_disabled_by_default_and_enabled_explicitly() {
        let root =
            std::env::temp_dir().join(format!("piertanova-debug-test-{}", std::process::id()));
        let mut config = PiertanovaConfig::default();
        config.data_dir = PathBuf::from(&root);
        let dump = serde_json::json!({"probe": "value"});

        record_inference_turn(&config, &dump);
        assert!(!root.join("logs/last_inference_dump.json").exists());

        config.debug_mode = true;
        record_inference_turn(&config, &dump);
        assert!(root.join("logs/last_inference_dump.json").exists());

        let _ = std::fs::remove_dir_all(root);
    }
}
