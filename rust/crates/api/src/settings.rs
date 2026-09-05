use anyhow::{bail, Context, Result};
use piertanova_core::config::PiertanovaConfig;
use piertanova_core::context::ContextBudget;
use serde::{Deserialize, Serialize};
#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use tracing::info;

static CURRENT_CONFIG: OnceLock<Mutex<PiertanovaConfig>> = OnceLock::new();

#[cfg(test)]
fn test_config_root() -> PathBuf {
    std::env::temp_dir().join(format!("piertanova-api-tests-{}", std::process::id()))
}

#[cfg(test)]
fn test_data_dir() -> PathBuf {
    test_config_root().join("data")
}

/// Global configuration access.
pub fn get_cached_config() -> &'static Mutex<PiertanovaConfig> {
    CURRENT_CONFIG.get_or_init(|| {
        #[cfg(test)]
        let mut config = {
            let source_path = if Path::new("rust/config/default.toml").exists() {
                PathBuf::from("rust/config/default.toml")
            } else {
                PathBuf::from("config/default.toml")
            };
            PiertanovaConfig::load_or_default(&source_path)
        };
        #[cfg(test)]
        {
            config.data_dir = test_data_dir();
        }
        #[cfg(not(test))]
        let mut config = {
            let config_path = get_default_config_path();
            PiertanovaConfig::load_or_default(&config_path)
        };
        // Integration harnesses may provide an isolated data root before the
        // native library is initialized. This avoids changing the process
        // working directory or touching a user's database during bridge tests.
        if let Ok(data_dir) = std::env::var("PIERTANOVA_TEST_DATA_DIR") {
            config.data_dir = PathBuf::from(data_dir);
        }
        Mutex::new(config)
    })
}

/// Retrieve the default configuration file path.
pub fn get_default_config_path() -> PathBuf {
    #[cfg(test)]
    return test_config_root().join("config.toml");

    #[cfg(not(test))]
    {
        let mut roots = Vec::new();
        if let Ok(cwd) = std::env::current_dir() {
            roots.push(cwd);
        }
        if let Ok(exe) = std::env::current_exe() {
            let mut parent = exe.parent();
            while let Some(path) = parent {
                roots.push(path.to_path_buf());
                parent = path.parent();
            }
        }

        // Development runs use rust/config; packaged runs use config beside
        // the executable. Walking from the executable keeps settings and
        // model discovery independent of the process working directory.
        for root in &roots {
            let source_config = root.join("rust/config/default.toml");
            if source_config.exists() {
                return source_config;
            }
            let packaged_config = root.join("config/default.toml");
            if packaged_config.exists() {
                return packaged_config;
            }
        }

        roots
            .into_iter()
            .find(|root| root.join("config").is_dir())
            .map(|root| root.join("config/default.toml"))
            .unwrap_or_else(|| PathBuf::from("config/default.toml"))
    }
}

/// Hardware Profile exposing GPU VRAM telemetry, safe context bounds, and defaults.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HardwareProfile {
    pub gpu_name: String,
    pub telemetry_available: bool,
    pub vram_total_mb: usize,
    pub model_weight_mb: usize,
    pub safe_context_steps: Vec<usize>,
    pub safe_limit: usize,
    pub default_context: usize,
    pub can_override: bool,
}

/// Retrieve the active hardware profile with VRAM-aware context bounds.
pub fn get_hardware_profile() -> HardwareProfile {
    let snapshot = crate::system::get_vram_snapshot().ok();
    let telemetry_available = snapshot.is_some();
    let vram_total_mb = snapshot
        .as_ref()
        .map(|snapshot| snapshot.total_mb as usize)
        .unwrap_or(0);
    let model_weight_mb = snapshot
        .as_ref()
        .map(|snapshot| {
            if snapshot.llama_server_used_mb > 0 {
                snapshot.llama_server_used_mb as usize
            } else {
                let config = get_config();
                std::fs::metadata(config.resolve_model_path())
                    .map(|metadata| metadata.len().saturating_add(1024 * 1024 - 1) / (1024 * 1024))
                    .unwrap_or(0) as usize
            }
        })
        .unwrap_or(0);

    let safe_limit = if telemetry_available && model_weight_mb > 0 {
        let vram_bytes = (vram_total_mb as u64) * 1024 * 1024;
        let model_bytes = (model_weight_mb as u64) * 1024 * 1024;
        ContextBudget::calculate_safe_vram_context_limit(vram_bytes, model_bytes)
    } else {
        0
    };

    // Build stepped safe options: powers of 2 up to safe_limit (min 4096)
    let all_steps = [2048, 4096, 8192, 16384, 32768, 65536, 131072];
    let safe_context_steps: Vec<usize> = if telemetry_available && safe_limit > 0 {
        all_steps
            .into_iter()
            .filter(|&step| step >= 4096 && step <= safe_limit)
            .collect()
    } else {
        Vec::new()
    };

    // Default is 1 step conservative from safe_limit (e.g. 16384 for 32768 limit)
    let default_context = if !telemetry_available {
        0
    } else if safe_limit > 4096 {
        safe_limit / 2
    } else {
        4096
    };

    let gpu_name = piertanova_daemon::resource::ResourceMonitor::detect_gpu_name();

    HardwareProfile {
        gpu_name,
        telemetry_available,
        vram_total_mb,
        model_weight_mb,
        safe_context_steps,
        safe_limit,
        default_context,
        can_override: telemetry_available && model_weight_mb > 0,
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
    if !profile.telemetry_available && !allow_override {
        bail!("GPU telemetry is unavailable; enable experimental settings to override hardware validation");
    } else if profile.telemetry_available && length <= profile.safe_limit {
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
    config.validate_offline_endpoints()?;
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
        assert!(!profile.gpu_name.is_empty());
        if profile.telemetry_available {
            assert!(profile.vram_total_mb >= 4096);
            assert!(profile.safe_limit >= 8192);
            assert!(!profile.safe_context_steps.is_empty());
        } else {
            assert_eq!(profile.vram_total_mb, 0);
            assert!(profile.safe_context_steps.is_empty());
        }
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
        validate_context_length(16384, false)
            .unwrap_or_else(|error| panic!("16K context should be accepted: {error:#}"));
        validate_context_length(32768, false)
            .unwrap_or_else(|error| panic!("32K context should be accepted: {error:#}"));
        let rejected = validate_context_length(65536, false);
        assert!(
            rejected.is_err(),
            "65K context should be rejected without override"
        );
        validate_context_length(65536, true)
            .unwrap_or_else(|error| panic!("override should accept 65K context: {error:#}"));
    }
}
