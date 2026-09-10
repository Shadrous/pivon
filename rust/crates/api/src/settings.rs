use anyhow::{bail, Context, Result};
use piertanova_core::config::PiertanovaConfig;
use piertanova_core::context::ContextBudget;
use piertanova_tools::ToolExecutionPolicy;
use serde::{Deserialize, Serialize};
#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use tracing::info;

static CURRENT_CONFIG: OnceLock<Mutex<PiertanovaConfig>> = OnceLock::new();
// Covers persistence, cached settings and first runtime publication as one
// transition. Lock order: transition -> cached config -> runtime coordinator.
pub(crate) static CONFIG_TRANSITION: Mutex<()> = Mutex::new(());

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
            config.model_path = test_config_root().join("nonexistent-models");
            config.server_path = test_config_root().join("nonexistent-server.exe");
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
        ToolExecutionPolicy::set_current_internet_enabled(config.internet_enabled);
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
    let config = get_config();
    let snapshot = crate::system::get_vram_snapshot().ok();
    let telemetry_available = snapshot.is_some();
    let vram_total_mb = snapshot
        .as_ref()
        .map(|snapshot| snapshot.total_mb as usize)
        .unwrap_or(0);
    // A running-process allocation includes model weights, KV cache and
    // runtime overhead. It is telemetry, never a model-weight estimate.
    let model_weight_mb = config.estimated_gpu_model_weight_mb().unwrap_or(0) as usize;
    let safe_limit = calculate_safe_context_limit(&config, snapshot.as_ref());

    // Build stepped safe options: powers of 2 up to safe_limit (min 4096)
    let all_steps = [2048, 4096, 8192, 16384, 32768, 65536, 131072];
    let safe_context_steps: Vec<usize> = if safe_limit > 0 {
        all_steps
            .into_iter()
            .filter(|&step| step >= 4096 && step <= safe_limit)
            .collect()
    } else {
        Vec::new()
    };

    // Default is 1 step conservative from safe_limit (e.g. 16384 for 32768 limit)
    let default_context = safe_limit
        .saturating_div(2)
        .max(if safe_limit > 0 { 4096 } else { 0 });

    let gpu_name = piertanova_daemon::resource::ResourceMonitor::detect_gpu_name();

    HardwareProfile {
        gpu_name,
        telemetry_available,
        vram_total_mb,
        model_weight_mb,
        safe_context_steps,
        safe_limit,
        default_context,
        can_override: telemetry_available
            && model_weight_mb > 0
            && config.supported_model_vram_profile().is_some(),
    }
}

fn calculate_safe_context_limit(
    config: &PiertanovaConfig,
    snapshot: Option<&piertanova_daemon::resource::VramSnapshot>,
) -> usize {
    let Some(snapshot) = snapshot else {
        return 0;
    };
    let Some(profile) = config.supported_model_vram_profile() else {
        return 0;
    };
    let Some(model_weight_mb) = config.estimated_gpu_model_weight_mb() else {
        return 0;
    };
    let available_for_app_mb = snapshot
        .external_used_mb
        .map(|external| snapshot.total_mb.saturating_sub(external))
        .or_else(|| {
            snapshot.llama_server_used_mb.map(|own| {
                snapshot
                    .total_mb
                    .saturating_sub(snapshot.used_mb)
                    .saturating_add(own)
            })
        })
        // Free capacity is directly observed even when per-process attribution
        // is unavailable; it must not be relabeled external.
        .unwrap_or(snapshot.free_mb);
    let budget_mb = available_for_app_mb.min(config.active_vram_budget_mb);
    ContextBudget::calculate_safe_vram_context_limit_with_profile(
        budget_mb.saturating_mul(1024 * 1024),
        model_weight_mb.saturating_mul(1024 * 1024),
        profile.overhead_mb.saturating_mul(1024 * 1024),
        profile.kv_bytes_per_token,
    )
}

/// Estimate static VRAM footprint for a given context length and KV quantization.
pub fn estimate_vram_usage(context_length: usize, kv_quant: &str) -> usize {
    let config = get_config();
    let Some(estimated_vram_mb) = config.estimated_inference_vram_mb_for_context(context_length)
    else {
        return 0;
    };
    if !kv_quant.eq_ignore_ascii_case("fp16") {
        tracing::debug!(
            requested = kv_quant,
            "using calibrated default cache estimate; server arguments do not select q4/q8"
        );
    }
    estimated_vram_mb as usize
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
    let _transition = CONFIG_TRANSITION
        .lock()
        .map_err(|_| anyhow::anyhow!("configuration transition lock poisoned"))?;
    config.validate_gpu_layers()?;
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

    let internet_enabled = config.internet_enabled;
    let mut cached = get_cached_config().lock().unwrap();
    *cached = config.clone();
    drop(cached);
    ToolExecutionPolicy::set_current_internet_enabled(internet_enabled);
    crate::chat::update_runtime_config(&config)?;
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
            assert!(profile.safe_limit <= 131072);
            assert!(profile
                .safe_context_steps
                .iter()
                .all(|step| *step >= 4096 && *step <= profile.safe_limit));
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
        assert_eq!(vram_32k_q4, vram_32k_fp16);
        // q4/q8 are not claimed unless the server arguments select those modes.
        assert!(vram_16k_fp16 < 4000);
    }

    #[test]
    fn safe_context_does_not_treat_running_allocation_as_model_weights() {
        let config = PiertanovaConfig::default();
        let mut snapshot = piertanova_daemon::resource::VramSnapshot {
            total_mb: 6144,
            used_mb: 5000,
            free_mb: 1144,
            external_used_mb: Some(1500),
            llama_server_used_mb: Some(2600),
            gpu_utilization_pct: Some(50),
            sampled_at_unix_ms: 1,
        };
        let first = calculate_safe_context_limit(&config, Some(&snapshot));
        snapshot.llama_server_used_mb = Some(3300);
        assert_eq!(
            first,
            calculate_safe_context_limit(&config, Some(&snapshot)),
            "measured process allocation must not be re-used as model weights"
        );
    }

    #[test]
    fn safe_context_is_unavailable_for_unknown_model_or_zero_budget() {
        let mut config = PiertanovaConfig::default();
        let snapshot = piertanova_daemon::resource::VramSnapshot {
            total_mb: 6144,
            used_mb: 1000,
            free_mb: 5144,
            external_used_mb: None,
            llama_server_used_mb: None,
            gpu_utilization_pct: None,
            sampled_at_unix_ms: 1,
        };
        config.model_file = "unknown.gguf".to_string();
        assert_eq!(calculate_safe_context_limit(&config, Some(&snapshot)), 0);

        config.model_file = "gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf".to_string();
        config.active_vram_budget_mb = 0;
        assert_eq!(calculate_safe_context_limit(&config, Some(&snapshot)), 0);
    }

    #[test]
    fn save_config_rejects_negative_gpu_layers_before_persistence() {
        let mut config = get_config();
        config.gpu_layers = -1;
        let error = save_config(config).expect_err("negative -ngl must be rejected");
        assert!(error.to_string().contains("invalid GPU layer count"));
    }

    #[test]
    fn test_validate_context_length_safe_and_override() {
        let profile = get_hardware_profile();
        if profile.telemetry_available && profile.safe_limit > 0 {
            validate_context_length(profile.safe_limit, false).unwrap_or_else(|error| {
                panic!("reported safe context should be accepted: {error:#}")
            });
            assert!(validate_context_length(profile.safe_limit.saturating_add(1), false).is_err());
        } else {
            assert!(validate_context_length(16384, false).is_err());
        }
        validate_context_length(65536, true)
            .unwrap_or_else(|error| panic!("override should accept 65K context: {error:#}"));
    }
}
