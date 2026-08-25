use anyhow::{bail, Context, Result};
use piertanova_core::config::PiertanovaConfig;
use piertanova_core::context::ContextBudget;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use tracing::info;

static CURRENT_CONFIG: OnceLock<Mutex<PiertanovaConfig>> = OnceLock::new();

/// Global configuration access.
pub fn get_cached_config() -> &'static Mutex<PiertanovaConfig> {
    CURRENT_CONFIG.get_or_init(|| {
        let config_path = get_default_config_path();
        Mutex::new(PiertanovaConfig::load_or_default(&config_path))
    })
}

/// Retrieve the default configuration file path.
pub fn get_default_config_path() -> PathBuf {
    if Path::new("rust/config/default.toml").exists() {
        PathBuf::from("rust/config/default.toml")
    } else {
        PathBuf::from("config/default.toml")
    }
}

/// Hardware Profile exposing GPU VRAM telemetry, safe context bounds, and defaults.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HardwareProfile {
    pub gpu_name: String,
    pub vram_total_mb: usize,
    pub model_weight_mb: usize,
    pub safe_context_steps: Vec<usize>,
    pub safe_limit: usize,
    pub default_context: usize,
    pub can_override: bool,
}

/// Retrieve the active hardware profile with VRAM-aware context bounds.
pub fn get_hardware_profile() -> HardwareProfile {
    // Target rig default (RTX 3060 Mobile / 6 GB VRAM)
    // Model weight ~2.62 GB (2680 MB)
    let vram_total_mb = 6 * 1024; // 6144 MB
    let model_weight_mb = 2680; // ~2.62 GB for Gemma 4 Q4_K_XL

    let vram_bytes = (vram_total_mb as u64) * 1024 * 1024;
    let model_bytes = (model_weight_mb as u64) * 1024 * 1024;

    let safe_limit = ContextBudget::calculate_safe_vram_context_limit(vram_bytes, model_bytes);

    // Build stepped safe options: powers of 2 up to safe_limit (min 4096)
    let all_steps = [2048, 4096, 8192, 16384, 32768, 65536, 131072];
    let safe_context_steps: Vec<usize> = all_steps
        .into_iter()
        .filter(|&step| step >= 4096 && step <= safe_limit)
        .collect();

    // Default is 1 step conservative from safe_limit (e.g. 16384 for 32768 limit)
    let default_context = if safe_limit > 4096 {
        safe_limit / 2
    } else {
        4096
    };

    HardwareProfile {
        gpu_name: "NVIDIA GeForce RTX 3060 Laptop GPU (6 GB)".to_string(),
        vram_total_mb,
        model_weight_mb,
        safe_context_steps,
        safe_limit,
        default_context,
        can_override: true,
    }
}

/// Estimate static VRAM footprint for a given context length and KV quantization.
pub fn estimate_vram_usage(context_length: usize, kv_quant: &str) -> usize {
    let model_weight_mb = 2680;

    // KV cache per 1K tokens:
    // FP16: ~50 MB per 1K
    // Q8_0: ~25 MB per 1K
    // Q4_0: ~13 MB per 1K
    let mb_per_1k = match kv_quant {
        "q4_0" | "q4_k" => 13,
        "q8_0" => 25,
        _ => 50, // default FP16
    };

    let kv_cache_mb = (context_length * mb_per_1k) / 1024;
    let system_overhead_mb = 250; // CUDA context + workspace buffers

    model_weight_mb + kv_cache_mb + system_overhead_mb
}

/// Validate that a requested context length is safe, unless experimental override is allowed.
pub fn validate_context_length(length: usize, allow_override: bool) -> Result<()> {
    let profile = get_hardware_profile();
    if length <= profile.safe_limit {
        Ok(())
    } else if allow_override {
        info!(
            "Experimental context override active: {} tokens (safe limit is {})",
            length, profile.safe_limit
        );
        Ok(())
    } else {
        bail!(
            "Context length {} exceeds safe hardware limit of {} for {} (6 GB VRAM). Enable experimental settings to override.",
            length,
            profile.safe_limit,
            profile.gpu_name
        );
    }
}

/// Get the active Piertanova configuration.
pub fn get_config() -> PiertanovaConfig {
    get_cached_config().lock().unwrap().clone()
}

/// Save updated configuration to disk and update cached memory state.
pub fn save_config(config: PiertanovaConfig) -> Result<()> {
    let config_path = get_default_config_path();
    let toml_str =
        toml::to_string_pretty(&config).context("Failed to serialize configuration to TOML")?;

    if let Some(parent) = config_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    std::fs::write(&config_path, toml_str).context(format!(
        "Failed to write configuration to {}",
        config_path.display()
    ))?;

    let mut cached = get_cached_config().lock().unwrap();
    *cached = config;
    info!("Updated configuration saved to {}", config_path.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_hardware_profile_safe_bounds() {
        let profile = get_hardware_profile();
        assert_eq!(profile.vram_total_mb, 6144);
        assert!(profile.safe_limit >= 16384 && profile.safe_limit <= 32768);
        assert_eq!(profile.default_context, 16384);
        assert!(profile.safe_context_steps.contains(&16384));
        assert!(profile.safe_context_steps.contains(&32768));
    }

    #[test]
    fn test_estimate_vram_usage() {
        let vram_16k_fp16 = estimate_vram_usage(16384, "fp16");
        let vram_32k_fp16 = estimate_vram_usage(32768, "fp16");
        let vram_32k_q4 = estimate_vram_usage(32768, "q4_0");

        assert!(vram_16k_fp16 < vram_32k_fp16);
        assert!(vram_32k_q4 < vram_32k_fp16);
        // 16K FP16: 2680 + (16 * 50) + 250 = 3730 MB (<4 GB, safe for 6 GB card)
        assert!(vram_16k_fp16 < 4000);
    }

    #[test]
    fn test_validate_context_length_safe_and_override() {
        assert!(validate_context_length(16384, false).is_ok());
        assert!(validate_context_length(32768, false).is_ok());
        assert!(validate_context_length(65536, false).is_err());
        assert!(validate_context_length(65536, true).is_ok());
    }
}
