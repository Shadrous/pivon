use anyhow::{Context, Result};
use pivon_core::config::PivonConfig;
use pivon_tools::ToolExecutionPolicy;
use serde::{Deserialize, Serialize};
#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use tracing::info;
#[cfg(not(test))]
use tracing::warn;

pub(crate) fn config_transition() -> &'static Mutex<()> {
    &crate::state::api_state().config_transition
}

#[cfg(test)]
fn test_config_root() -> PathBuf {
    std::env::temp_dir().join(format!("pivon-api-tests-{}", std::process::id()))
}

#[cfg(test)]
fn test_data_dir() -> PathBuf {
    test_config_root().join("data")
}

/// Seed or replace the process-global API configuration before initializing
/// runtime services (used by the `cargo xtask jsonl` eval runner and headless callers).
pub fn seed_config(config: PivonConfig) {
    ToolExecutionPolicy::set_current_internet_enabled(config.internet_enabled);
    if let Some(lock) = crate::state::api_state().config.get() {
        if let Ok(mut guard) = lock.lock() {
            *guard = config;
        }
    } else {
        let _ = crate::state::api_state().config.set(Mutex::new(config));
    }
}

/// Global configuration access.
pub fn get_cached_config() -> &'static Mutex<PivonConfig> {
    crate::state::api_state().config.get_or_init(|| {
        #[cfg(test)]
        let mut config = {
            let source_path = if Path::new("rust/config/default.toml").exists() {
                PathBuf::from("rust/config/default.toml")
            } else {
                PathBuf::from("config/default.toml")
            };
            PivonConfig::load_or_default(&source_path)
        };
        #[cfg(test)]
        {
            // Isolated API test children receive their private storage root as
            // an explicit child-process environment override. Keep the
            // override confined to test builds; ordinary runtime uses the
            // user configuration path below.
            config.data_dir = std::env::var_os("PIVON_TEST_DATA_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(test_data_dir);
            config.model_path = test_config_root().join("nonexistent-models");
            config.server_path = test_config_root().join("nonexistent-server.exe");
        }
        #[cfg(not(test))]
        let config = {
            let config_path = get_default_config_path();
            PivonConfig::load_or_default(&config_path)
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
        pivon_core::config::ensure_user_config_file().unwrap_or_else(|error| {
            let path = pivon_core::config::user_config_path();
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
    let machine = pivon_core::hardware::machine_facts_recent();
    let telemetry_available = machine.gpu.is_some();
    let vram_total_mb = machine.gpu.as_ref().map_or(0, |gpu| gpu.total_mb as usize);
    let engine = config.engine.kind;
    let model = (engine.is_llama_server() || engine == pivon_core::engines::EngineKind::Strata)
        .then(|| pivon_core::model_info::inspect_model_cached(&config.resolve_model_path()).ok())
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
        .unwrap_or_else(pivon_daemon::resource::ResourceMonitor::detect_gpu_name);

    HardwareProfile {
        gpu_name,
        telemetry_available,
        vram_total_mb,
        unified_memory: machine.unified_memory,
        automatic_budget_mb: pivon_core::tuning::automatic_budget_mb(&machine),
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
    config: &PivonConfig,
    machine: &pivon_core::hardware::MachineFacts,
    model_readable: bool,
) -> usize {
    if !model_readable || machine.gpu.is_none() {
        return 0;
    }
    if config.engine.kind == pivon_core::engines::EngineKind::Strata {
        return pivon_core::strata::assess_installed(
            &config.resolve_model_path(),
            config.engine.strata_drafting,
            machine,
        )
        .filter(|fit| fit.fit == pivon_core::tuning::FitClass::Fits)
        .map_or(0, |fit| fit.recommended_context as usize);
    }
    SAFE_CONTEXT_STEPS
        .into_iter()
        .take_while(|&step| {
            pivon_core::tuning::plan_for_config_with(config, machine, step as u64).is_ok_and(
                |plan| {
                    plan.strategy == pivon_core::tuning::Strategy::FullGpu
                        && plan.context >= step as u64
                },
            )
        })
        .last()
        .unwrap_or(0)
}

/// Get the active Pivon configuration.
pub fn get_config() -> PivonConfig {
    get_cached_config().lock().unwrap().clone()
}

/// Save updated configuration to disk and update cached memory state.
pub fn save_config(config: PivonConfig) -> Result<()> {
    let _transition = config_transition()
        .lock()
        .map_err(|_| anyhow::anyhow!("configuration transition lock poisoned"))?;
    save_config_under_transition(config)
}

/// Apply a small config mutation against the latest saved config while holding
/// the same transition lock used by settings saves and runtime publication.
pub(crate) fn update_config(
    update: impl FnOnce(&mut PivonConfig) -> Result<()>,
) -> Result<PivonConfig> {
    let _transition = config_transition()
        .lock()
        .map_err(|_| anyhow::anyhow!("configuration transition lock poisoned"))?;
    let mut config = get_config();
    update(&mut config)?;
    save_config_under_transition(config.clone())?;
    Ok(config)
}

fn validate(config: &PivonConfig) -> Result<()> {
    config.validate_gpu_layers()?;
    config.validate_explicit_memory_token_cap()?;
    config.validate_offline_endpoints()?;
    if let Some(problem) = pivon_core::engine_options::problem(config) {
        anyhow::bail!("{problem} Change it in Settings > Advanced.");
    }
    Ok(())
}

fn save_config_under_transition(config: PivonConfig) -> Result<()> {
    validate(&config)?;
    let config_path = get_default_config_path();
    let toml_str =
        toml::to_string_pretty(&config).context("Failed to serialize configuration to TOML")?;

    if let Some(parent) = config_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    // Atomic save: write a sibling temp file, sync it, then rename over the
    // target so a crash mid-write never leaves a truncated config behind.
    let tmp_path = config_path.with_file_name(format!("config.toml.tmp-{}", std::process::id()));
    let write_outcome: Result<()> = (|| {
        use std::io::Write as _;
        let mut file = std::fs::File::create(&tmp_path).context(format!(
            "Failed to write configuration to {}",
            config_path.display()
        ))?;
        file.write_all(toml_str.as_bytes()).context(format!(
            "Failed to write configuration to {}",
            config_path.display()
        ))?;
        file.sync_all().context(format!(
            "Failed to sync configuration to {}",
            config_path.display()
        ))?;
        drop(file);
        std::fs::rename(&tmp_path, &config_path).context(format!(
            "Failed to replace configuration at {}",
            config_path.display()
        ))?;
        Ok(())
    })();
    if let Err(error) = write_outcome {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(error);
    }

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
    fn engine_options_that_clash_are_not_saved() {
        let mut config = PivonConfig::default();
        config.engine.kind = pivon_core::engines::EngineKind::Omlx;
        config.set_engine_option("omlx-moe-resident", Some("0.5".into()));
        validate(&config).unwrap();
        config.set_engine_option("omlx-speculation", Some("mtp".into()));
        let error = validate(&config).unwrap_err().to_string();
        assert!(error.contains("Settings > Advanced"), "{error}");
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
        let config = PivonConfig {
            model_path: std::env::temp_dir().join("pivon-no-such-model-dir"),
            model_file: "unknown.gguf".to_string(),
            ..PivonConfig::default()
        };
        let with_gpu = pivon_core::hardware::MachineFacts {
            gpu: Some(pivon_core::hardware::GpuFacts {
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
        let no_gpu = pivon_core::hardware::MachineFacts::default();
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
        let decoded: PivonConfig = serde_json::from_str(&json).unwrap();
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
        let model_path = PathBuf::from(r"C:\Pivon Setup\models");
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
        assert_eq!(saved.model_path, PathBuf::from(r"C:\Pivon Setup\models"));
        assert_eq!(saved.system_prompt, "concurrent user settings update");
        let persisted = PivonConfig::load(&get_default_config_path())
            .expect("concurrent updates should reach the persisted config");
        assert_eq!(persisted.model_file, saved.model_file);
        assert_eq!(persisted.system_prompt, saved.system_prompt);
    }
}
