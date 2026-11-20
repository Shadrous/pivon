use anyhow::{bail, Context, Result};
use piertanova_core::config::PiertanovaConfig;
use piertanova_tools::ToolExecutionPolicy;
use serde::{Deserialize, Serialize};
#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use tracing::info;
#[cfg(not(test))]
use tracing::warn;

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
            // Isolated API test children receive their private storage root as
            // an explicit child-process environment override. Keep the
            // override confined to test builds; ordinary runtime uses the
            // user configuration path below.
            config.data_dir = std::env::var_os("PIERTANOVA_TEST_DATA_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(test_data_dir);
            config.model_path = test_config_root().join("nonexistent-models");
            config.server_path = test_config_root().join("nonexistent-server.exe");
        }
        #[cfg(not(test))]
        let config = {
            let config_path = get_default_config_path();
            PiertanovaConfig::load_or_default(&config_path)
        };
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
        piertanova_core::config::ensure_user_config_file().unwrap_or_else(|error| {
            let path = piertanova_core::config::user_config_path();
            warn!(
                "Could not initialize user configuration at {}: {error}",
                path.display()
            );
            path
        })
    }
}

/// Hardware Profile exposing GPU VRAM telemetry, safe context bounds, and defaults.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HardwareProfile {
    pub gpu_name: String,
    pub telemetry_available: bool,
    pub vram_total_mb: usize,
    /// The graphics chip shares system memory (Apple Silicon).
    pub unified_memory: bool,
    /// The model memory budget worked out from this machine's hardware, used
    /// while `model_memory_budget_mb` is unset. `None` without graphics memory.
    pub automatic_budget_mb: Option<u64>,
    pub model_weight_mb: usize,
    pub safe_context_steps: Vec<usize>,
    pub safe_limit: usize,
    pub default_context: usize,
    pub can_override: bool,
}

/// Retrieve the active hardware profile with memory-aware context bounds.
/// Context sizes are "safe" when the tuning planner can keep the whole
/// model and its conversation memory on the graphics card.
pub fn get_hardware_profile() -> HardwareProfile {
    let config = get_config();
    let machine = piertanova_core::hardware::machine_facts_recent();
    let telemetry_available = machine.gpu.is_some();
    let vram_total_mb = machine.gpu.as_ref().map_or(0, |gpu| gpu.total_mb as usize);
    let model = (config.engine.kind == piertanova_core::engines::EngineKind::LlamaCpp)
        .then(|| {
            piertanova_core::model_info::inspect_model_cached(&config.resolve_model_path()).ok()
        })
        .flatten();
    let model_weight_mb = model.as_ref().map_or(0, |model| {
        model.weights.device_total().div_ceil(1024 * 1024) as usize
    });
    let safe_limit = calculate_safe_context_limit(&config, &machine, model.is_some());

    // Build stepped safe options: powers of 2 up to safe_limit (min 4096)
    let all_steps = SAFE_CONTEXT_STEPS;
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

    let gpu_name = machine
        .gpu
        .as_ref()
        .and_then(|gpu| gpu.name.clone())
        .unwrap_or_else(piertanova_daemon::resource::ResourceMonitor::detect_gpu_name);

    HardwareProfile {
        gpu_name,
        telemetry_available,
        vram_total_mb,
        unified_memory: machine.unified_memory,
        automatic_budget_mb: piertanova_core::tuning::automatic_budget_mb(&machine),
        model_weight_mb,
        safe_context_steps,
        safe_limit,
        default_context,
        can_override: telemetry_available && model.is_some(),
    }
}

const SAFE_CONTEXT_STEPS: [usize; 7] = [2048, 4096, 8192, 16384, 32768, 65536, 131072];

/// Largest context step the planner keeps fully on the graphics card.
fn calculate_safe_context_limit(
    config: &PiertanovaConfig,
    machine: &piertanova_core::hardware::MachineFacts,
    model_readable: bool,
) -> usize {
    if !model_readable || machine.gpu.is_none() {
        return 0;
    }
    SAFE_CONTEXT_STEPS
        .into_iter()
        .take_while(|&step| {
            piertanova_core::tuning::plan_for_config_with(config, machine, step as u64).is_ok_and(
                |plan| {
                    plan.strategy == piertanova_core::tuning::Strategy::FullGpu
                        && plan.context >= step as u64
                },
            )
        })
        .last()
        .unwrap_or(0)
}

/// Estimated graphics memory, in MB, for the configured model at
/// `context_length` with conversation memory stored as `kv_quant`
/// (`f16`/`fp16`, `q8_0`/`q8`, `q8_q4` (also `q4_0`/`q4`)). 0 when it cannot be estimated.
pub fn estimate_vram_usage(context_length: usize, kv_quant: &str) -> usize {
    let mut config = get_config();
    config.engine.kv_cache = match kv_quant.to_ascii_lowercase().as_str() {
        "f16" | "fp16" => piertanova_core::tuning::KvCacheType::F16,
        "q4" | "q4_0" | "q8_q4" => piertanova_core::tuning::KvCacheType::Q8Q4,
        _ => piertanova_core::tuning::KvCacheType::Q8_0,
    };
    let machine = piertanova_core::hardware::machine_facts_recent();
    piertanova_core::tuning::plan_for_config_with(&config, &machine, context_length as u64)
        .map_or(0, |plan| plan.device_mb as usize)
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
    save_config_under_transition(config)
}

/// Apply a small config mutation against the latest saved config while holding
/// the same transition lock used by settings saves and runtime publication.
pub(crate) fn update_config(
    update: impl FnOnce(&mut PiertanovaConfig) -> Result<()>,
) -> Result<PiertanovaConfig> {
    let _transition = CONFIG_TRANSITION
        .lock()
        .map_err(|_| anyhow::anyhow!("configuration transition lock poisoned"))?;
    let mut config = get_config();
    update(&mut config)?;
    config.require_tool_confirmation = true;
    save_config_under_transition(config.clone())?;
    Ok(config)
}

fn save_config_under_transition(mut config: PiertanovaConfig) -> Result<()> {
    config.require_tool_confirmation = true;
    config.validate_gpu_layers()?;
    config.validate_explicit_memory_token_cap()?;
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
    fn legacy_disabled_confirmation_is_normalized_at_the_public_save_boundary() {
        if !crate::test_support::in_isolated_process("settings::tests::legacy_disabled_confirmation_is_normalized_at_the_public_save_boundary") { return; }
        let mut config = get_config();
        config.require_tool_confirmation = false;
        save_config(config).unwrap();
        assert!(get_config().require_tool_confirmation);
        let persisted =
            piertanova_core::config::PiertanovaConfig::load(&get_default_config_path()).unwrap();
        assert!(persisted.require_tool_confirmation);
    }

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
    fn safe_context_is_unavailable_without_a_readable_model_or_graphics_memory() {
        let config = PiertanovaConfig {
            model_path: std::env::temp_dir().join("piertanova-no-such-model-dir"),
            model_file: "unknown.gguf".to_string(),
            ..PiertanovaConfig::default()
        };
        let with_gpu = piertanova_core::hardware::MachineFacts {
            gpu: Some(piertanova_core::hardware::GpuFacts {
                name: None,
                total_mb: 6144,
                free_mb: 5144,
            }),
            ram_available_mb: Some(12_000),
            ..Default::default()
        };
        // The planner needs the model's own header; a missing file has none.
        assert_eq!(calculate_safe_context_limit(&config, &with_gpu, false), 0);
        assert_eq!(
            calculate_safe_context_limit(&config, &with_gpu, true),
            0,
            "an unreadable model plans nothing"
        );
        let no_gpu = piertanova_core::hardware::MachineFacts::default();
        assert_eq!(calculate_safe_context_limit(&config, &no_gpu, true), 0);
    }

    #[test]
    fn save_config_rejects_negative_gpu_layers_before_persistence() {
        let mut config = get_config();
        config.gpu_layers = -1;
        let error = save_config(config).expect_err("negative -ngl must be rejected");
        assert!(error.to_string().contains("invalid GPU layer count"));
    }

    #[test]
    fn save_config_rejects_invalid_memory_cap_before_json_or_disk_publication() {
        let original = get_config();
        let config_path = get_default_config_path();
        let persisted_before = std::fs::read(&config_path).ok();
        let mut invalid = original.clone();
        invalid.explicit_memory_token_cap = usize::MAX;

        let json = serde_json::to_string(&invalid).unwrap();
        let decoded: PiertanovaConfig = serde_json::from_str(&json).unwrap();
        let error = save_config(decoded)
            .expect_err("invalid explicit-memory cap must fail before persistence");

        assert!(error.to_string().contains("explicit memory token cap"));
        assert_eq!(
            get_config().explicit_memory_token_cap,
            original.explicit_memory_token_cap,
            "invalid configuration must not replace the live cache"
        );
        assert_eq!(
            std::fs::read(config_path).ok(),
            persisted_before,
            "invalid configuration must not create or overwrite the saved file"
        );
    }

    #[test]
    fn concurrent_config_updates_rebase_under_the_transition_lock() {
        let test_name =
            "settings::tests::concurrent_config_updates_rebase_under_the_transition_lock";
        if !crate::test_support::in_isolated_process(test_name) {
            return;
        }

        use std::sync::{Arc, Barrier};
        let barrier = Arc::new(Barrier::new(3));
        let model_path = PathBuf::from(r"C:\Piertanova Setup\models");
        let prompt = "concurrent user settings update".to_string();
        let model_barrier = barrier.clone();
        let prompt_barrier = barrier.clone();
        let model_update = std::thread::spawn(move || {
            model_barrier.wait();
            update_config(|config| {
                config.model_path = model_path;
                config.model_file = "setup-model.gguf".to_string();
                Ok(())
            })
        });
        let prompt_update = std::thread::spawn(move || {
            prompt_barrier.wait();
            update_config(|config| {
                config.system_prompt = prompt;
                Ok(())
            })
        });
        barrier.wait();
        model_update
            .join()
            .expect("model path updater should not panic")
            .expect("model path update should save");
        prompt_update
            .join()
            .expect("prompt updater should not panic")
            .expect("prompt update should save");

        let saved = get_config();
        assert_eq!(saved.model_file, "setup-model.gguf");
        assert_eq!(
            saved.model_path,
            PathBuf::from(r"C:\Piertanova Setup\models")
        );
        assert_eq!(saved.system_prompt, "concurrent user settings update");
        let persisted = PiertanovaConfig::load(&get_default_config_path())
            .expect("concurrent updates should reach the persisted config");
        assert_eq!(persisted.model_file, saved.model_file);
        assert_eq!(persisted.system_prompt, saved.system_prompt);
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
