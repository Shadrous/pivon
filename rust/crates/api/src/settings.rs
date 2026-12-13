use anyhow::Result;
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
/// runtime services (used by `pivon-cli --config` and headless callers).
/// A poisoned cache lock is reported instead of silently dropping the
/// caller's configuration.
pub fn seed_config(config: PivonConfig) -> Result<()> {
    ToolExecutionPolicy::set_current_internet_enabled(config.internet_enabled);
    if let Some(lock) = crate::state::api_state().config.get() {
        let mut guard = lock
            .lock()
            .map_err(|_| anyhow::anyhow!("configuration cache lock poisoned"))?;
        *guard = config;
        return Ok(());
    }
    match crate::state::api_state().config.set(Mutex::new(config)) {
        Ok(()) => Ok(()),
        Err(cell) => {
            let config = cell
                .into_inner()
                .map_err(|_| anyhow::anyhow!("configuration cache lock poisoned"))?;
            // Another thread published first; replace through its lock so
            // this seed is not lost to the initialization race.
            let lock = crate::state::api_state()
                .config
                .get()
                .ok_or_else(|| anyhow::anyhow!("configuration cache was not initialized"))?;
            let mut guard = lock
                .lock()
                .map_err(|_| anyhow::anyhow!("configuration cache lock poisoned"))?;
            *guard = config;
            Ok(())
        }
    }
}

/// Apply daemon-owned preferences to the already-running daemon, if any.
/// Never constructs or starts one: a daemon created later reads the
/// cached (already persisted) configuration, and read/patch paths must
/// not start background services as a side effect. Called while the
/// transition lock is held, so it must only touch the published daemon
/// handle and never resolve the runtime coordinator.
fn apply_daemon_config_to_existing(config: &PivonConfig) {
    let Some(daemon) = crate::state::api_state().daemon.get() else {
        return;
    };
    let controller = daemon.sleep_wake_controller();
    controller.set_auto_sleep_enabled(config.auto_sleep_enabled);
    controller.set_heavy_load_sleep_enabled(config.heavy_load_sleep_enabled);
    daemon
        .resource_monitor()
        .set_vram_pressure_threshold_mb(config.heavy_load_threshold_mb);
    daemon.task_scheduler().set_config(config);
    daemon.update_dreamer_config(config.clone());
    controller.set_inactivity_timeout(std::time::Duration::from_secs(
        config.sleep_inactivity_minutes.saturating_mul(60),
    ));
}

/// Desktop and setup must load the existing profile before any cached reads.
pub fn initialize_user_profile() -> Result<()> {
    let path = pivon_core::config::ensure_user_config_file()?;
    let config = PivonConfig::load_or_default(&path).map_err(|error| {
        anyhow::anyhow!("Cannot open {}. Correct the settings and retry. The file was left untouched. {error:#}", path.display())
    })?;
    seed_config(config)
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
            PivonConfig::load_or_default(&source_path).unwrap_or_else(|error| {
                panic!(
                    "invalid configuration in {}: {error:#}. Fix or remove that file; it was left untouched.",
                    source_path.display()
                )
            })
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
            // Direct library users may enter without the desktop/CLI preflight.
            // Preserve valid profiles and fail closed on invalid settings.
            let path = get_default_config_path();
            PivonConfig::load_or_default(&path).unwrap_or_else(|error| {
                tracing::error!("Profile unavailable at {}: {error:#}", path.display());
                PivonConfig {
                    safe_mode: true,
                    internet_enabled: false,
                    ..PivonConfig::default()
                }
            })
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
    /// 0 when no reading was obtained; check gpu_telemetry_available.
    pub vram_total_mb: usize,
    /// The graphics chip shares system memory (Apple Silicon).
    pub unified_memory: bool,
    /// The model memory budget worked out from this machine's hardware, used
    /// while `model_memory_budget_mb` is unset. `None` without graphics memory.
    pub automatic_budget_mb: Option<u64>,
    /// Graphics-memory reading obtained; false is unknown, not zero.
    pub gpu_telemetry_available: bool,
    /// Explicit override when set, otherwise the automatic budget.
    /// Distinct from automatic_budget_mb.
    pub effective_budget_mb: Option<u64>,
    pub model_weight_mb: usize,
    pub safe_context_steps: Vec<usize>,
    pub safe_limit: usize,
    pub default_context: usize,
    pub can_override: bool,
}

/// Effective budget: explicit override when set, otherwise automatic.
/// Kept distinct from the automatic value so Settings can show both.
fn effective_budget_mb(
    config: &PivonConfig,
    machine: &pivon_core::hardware::MachineFacts,
) -> Option<u64> {
    config
        .model_memory_budget_mb
        .or_else(|| pivon_core::tuning::automatic_budget_mb(machine))
}

/// Retrieve the active hardware profile with memory-aware context bounds.
/// Context sizes are "safe" when the tuning planner can keep the whole
/// model and its conversation memory on the graphics card.
pub fn get_hardware_profile() -> HardwareProfile {
    let config = get_config();
    let machine = pivon_core::hardware::machine_facts_recent();
    let telemetry_available = machine.gpu_telemetry_available;
    let vram_total_mb = machine.gpu.as_ref().map_or(0, |gpu| gpu.total_mb as usize);
    let model = config
        .engine
        .kind
        .is_llama_server()
        .then(|| pivon_core::model_info::inspect_model_cached(&config.resolve_model_path()).ok())
        .flatten();
    let model_weight_mb = model.as_ref().map_or(0, |model| {
        // MLX has no weight split; its total weight size is still known.
        let bytes = if model.format == pivon_core::engines::ModelFormat::Mlx {
            model.file_bytes
        } else {
            model.weights.device_total()
        };
        bytes.div_ceil(1024 * 1024) as usize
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

    // Default context is the planner recommendation under launch prefs
    // (distinct from safe_limit and from the user-selected context).
    let default_context = match &model {
        Some(model) if telemetry_available => {
            let caps = pivon_core::engine_caps::probe(&config.resolve_active_llama_server_path());
            let prefs = pivon_core::tuning::prefs_for(
                &config,
                &machine,
                config.context_length as u64,
            );
            pivon_core::tuning::recommended_context(model, &machine, caps.as_ref(), &prefs) as usize
        }
        _ => 0,
    };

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
        gpu_telemetry_available: machine.gpu_telemetry_available,
        effective_budget_mb: effective_budget_mb(&config, &machine),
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

fn save_config_under_transition(config: PivonConfig) -> Result<()> {
    // One save path for full saves and patches: the policy-dependent
    // offline rule first, then the shared launch validation, atomic
    // replacement, and only then cache/runtime publication.
    config.validate_offline_endpoints()?;
    let config_path = get_default_config_path();
    let previous = get_config();
    // Never let a stale cache overwrite an externally damaged profile.
    let original = match std::fs::read(&config_path) {
        Ok(bytes) => {
            PivonConfig::load(&config_path)?;
            Some(bytes)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    config.save_atomically(&config_path)?;
    if let Err(error) = crate::chat::update_runtime_config(&config) {
        // apply_config may already have changed policy or marked a pending
        // replacement. Restore both even if one rollback operation fails.
        let runtime = crate::chat::update_runtime_config(&previous);
        let disk = match original {
            Some(bytes) => pivon_core::config::atomic_write_to_path(&config_path, &bytes),
            None => std::fs::remove_file(&config_path).map_err(Into::into),
        };
        if runtime.is_err() || disk.is_err() {
            anyhow::bail!("Could not apply settings ({error:#}). Rollback incomplete. Runtime {runtime:?}, profile {disk:?}");
        }
        anyhow::bail!("Could not apply settings. Previous settings restored. {error:#}");
    }
    *get_cached_config().lock().unwrap() = config.clone();
    apply_daemon_config_to_existing(&config);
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
    fn safe_context_is_unavailable_without_a_readable_model_or_graphics_memory() {
        let config = PivonConfig {
            model_path: std::env::temp_dir().join("pivon-no-such-model-dir"),
            model_file: "unknown.gguf".to_string(),
            ..PivonConfig::default()
        };
        let with_gpu = pivon_core::hardware::MachineFacts {
            gpu_telemetry_available: true,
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
    fn effective_budget_keeps_override_distinct_from_automatic() {
        let unified = pivon_core::hardware::MachineFacts {
            gpu_telemetry_available: true,
            unified_memory: true,
            ram_total_mb: Some(16_384),
            gpu: Some(pivon_core::hardware::GpuFacts { name: None, total_mb: 11_468, free_mb: 11_468 }),
            ..Default::default()
        };
        let mut config = PivonConfig::default();
        assert_eq!(effective_budget_mb(&config, &unified), Some(8192));
        config.model_memory_budget_mb = Some(6144);
        assert_eq!(effective_budget_mb(&config, &unified), Some(6144));
        assert_eq!(pivon_core::tuning::automatic_budget_mb(&unified), Some(8192));
        let unknown = pivon_core::hardware::MachineFacts::default();
        config.model_memory_budget_mb = None;
        assert_eq!(effective_budget_mb(&config, &unknown), None);
    }

    #[test]
    fn save_config_rejects_negative_gpu_layers_before_persistence() {
        let mut config = get_config();
        config.gpu_layers = -1;
        let error = save_config(config).expect_err("negative -ngl must be rejected");
        assert!(format!("{error:#}").contains("invalid GPU layer count"));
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

        assert!(format!("{error:#}").contains("explicit memory token cap"));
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
    fn save_config_rejects_zero_server_port_before_persistence() {
        let original = get_config();
        let config_path = get_default_config_path();
        let persisted_before = std::fs::read(&config_path).ok();
        let mut invalid = original.clone();
        invalid.server_port = 0;

        let error = save_config(invalid).expect_err("server_port 0 must be rejected pre-write");
        assert!(format!("{error:#}").contains("server_port"), "{error:#}");
        assert_eq!(get_config().server_port, original.server_port);
        assert_eq!(std::fs::read(&config_path).ok(), persisted_before);

        let patch_error = update_config(|config| {
            config.server_port = 0;
            Ok(())
        })
        .expect_err("a patch setting server_port 0 must be rejected pre-write");
        assert!(
            format!("{patch_error:#}").contains("server_port"),
            "{patch_error:#}"
        );
        assert_eq!(get_config().server_port, original.server_port);
        assert_eq!(std::fs::read(&config_path).ok(), persisted_before);
    }

    #[test]
    fn zero_tool_budget_is_rejected_by_full_save_and_patch_before_persistence() {
        let original = get_config();
        let config_path = get_default_config_path();
        let persisted_before = std::fs::read(&config_path).ok();
        let mut invalid = original.clone();
        invalid.max_tool_turns = 0;

        let error = save_config(invalid).expect_err("max_tool_turns 0 must be rejected pre-write");
        assert!(format!("{error:#}").contains("max_tool_turns"), "{error:#}");

        let patch_error = update_config(|config| {
            config.max_tool_turns = 0;
            Ok(())
        })
        .expect_err("a patch setting max_tool_turns 0 must be rejected pre-write");
        assert!(
            format!("{patch_error:#}").contains("max_tool_turns"),
            "{patch_error:#}"
        );
        assert_eq!(get_config().max_tool_turns, original.max_tool_turns);
        assert_eq!(std::fs::read(&config_path).ok(), persisted_before);
    }

    #[test]
    fn failed_atomic_write_leaves_previous_profile_and_cache_intact() {
        let test_name =
            "settings::tests::failed_atomic_write_leaves_previous_profile_and_cache_intact";
        if !crate::test_support::in_isolated_process(test_name) {
            return;
        }
        let config_path = get_default_config_path();
        let mut saved = get_config();
        saved.system_prompt = "profile before the failed write".to_string();
        save_config(saved.clone()).expect("baseline profile should save");
        let persisted_before = std::fs::read(&config_path).expect("baseline profile on disk");

        let tmp_path = config_path
            .with_file_name(format!("config.toml.tmp-{}", std::process::id()));
        std::fs::create_dir_all(&tmp_path).expect("block the atomic temporary path");
        let mut attempted = saved.clone();
        attempted.system_prompt = "profile that must not be published".to_string();
        let error = save_config(attempted).expect_err("a blocked write must fail");
        assert!(
            error.to_string().contains(&config_path.display().to_string()),
            "{error:#}"
        );
        assert_eq!(
            std::fs::read(&config_path).ok(),
            Some(persisted_before.clone()),
            "a failed write must leave the previous profile intact"
        );
        assert_eq!(
            get_config().system_prompt,
            saved.system_prompt,
            "a failed write must not publish to the cache"
        );
        std::fs::remove_dir_all(&tmp_path).unwrap();

        let mut reopened_after_failure = saved;
        reopened_after_failure.system_prompt = "profile after the failed write".to_string();
        save_config(reopened_after_failure.clone()).expect("unblocked write should save");
        let reopened = PivonConfig::load(&config_path)
            .expect("a saved profile must reopen through the API loader path");
        assert_eq!(reopened.system_prompt, reopened_after_failure.system_prompt);
    }

    #[test]
    fn rejected_runtime_change_restores_profile_and_runtime() {
        if !crate::test_support::in_isolated_process(
            "settings::tests::rejected_runtime_change_restores_profile_and_runtime",
        ) {
            return;
        }
        let previous = get_config();
        save_config(previous.clone()).unwrap();
        let coordinator = crate::chat::runtime_coordinator().unwrap();
        let path = get_default_config_path();
        let bytes = std::fs::read(&path).unwrap();
        let mut invalid = previous.clone();
        invalid.chunk_overlap_tokens = invalid.chunk_size_tokens;
        invalid.internet_enabled = !previous.internet_enabled;
        let error = save_config(invalid).unwrap_err();
        assert!(error.to_string().contains("Previous settings restored"), "{error:#}");
        assert_eq!(std::fs::read(path).unwrap(), bytes);
        assert_eq!(get_config().internet_enabled, previous.internet_enabled);
        assert!(!coordinator.status().replacement_pending);
        assert_eq!(coordinator.status().active_chunk_overlap_tokens, previous.chunk_overlap_tokens);
    }

    #[test]
    fn patch_applies_to_existing_daemon_without_starting_one() {
        let test_name = "settings::tests::patch_applies_to_existing_daemon_without_starting_one";
        if !crate::test_support::in_isolated_process(test_name) {
            return;
        }
        assert!(
            crate::state::api_state().daemon.get().is_none(),
            "the isolated fixture starts without a daemon"
        );
        update_config(|config| {
            config.dream_idle_secs = 123;
            Ok(())
        })
        .expect("patching while no daemon runs should save");
        assert!(
            crate::state::api_state().daemon.get().is_none(),
            "a patch must apply without starting a daemon for reads"
        );
        let persisted =
            PivonConfig::load(&get_default_config_path()).expect("patched profile must reopen");
        assert_eq!(persisted.dream_idle_secs, 123);

        let daemon = crate::system::get_global_daemon()
            .expect("explicit daemon access constructs it");
        assert!(daemon.sleep_wake_controller().is_auto_sleep_enabled());
        update_config(|config| {
            config.auto_sleep_enabled = false;
            config.dream_enabled = false;
            Ok(())
        })
        .expect("patching a live daemon should save and apply");
        assert!(
            !daemon.sleep_wake_controller().is_auto_sleep_enabled(),
            "the live daemon must observe the patched setting without a restart"
        );
        assert!(
            !daemon.dreamer().can_dream(
                &daemon.sleep_wake_controller(),
                &daemon.resource_monitor()
            ),
            "the live Dreamer must observe dream_enabled = false without a restart"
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
