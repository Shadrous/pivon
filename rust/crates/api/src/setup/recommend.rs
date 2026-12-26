//! Which curated model suits this computer on the engine the user picked.

use super::catalog::{ModelPreset, ModelTier, MODEL_PRESETS};
use pivon_core::engines::EngineKind;
use pivon_core::hardware::MachineFacts;
use pivon_core::model_info::ModelFitSummary;
use pivon_core::strata::{self, StrataFit};
use pivon_core::tuning::{automatic_budget_mb, FitClass};

/// Offered, but never the first suggestion: a 27B model at about two bits
/// that stock llama.cpp only runs well on larger machines.
const NEVER_RECOMMENDED: &[&str] = &["bonsai_25_27b_q2_0"];
const MIB: u64 = 1024 * 1024;
/// A larger pack must leave room for a long conversation, or the smaller one
/// is the better choice.
const ROOMY_CONTEXT: u64 = 32_768;

/// The tier to show for `preset` here: `Recommended` for the engine's best
/// fit, and the others by their size next to it.
pub(super) fn tier_for(preset: &ModelPreset, machine: &MachineFacts) -> ModelTier {
    let Some(best) = recommended(preset.engine, machine) else {
        // Nothing fits; no model may carry the recommendation.
        return match preset.tier {
            ModelTier::Recommended => ModelTier::Lighter,
            tier => tier,
        };
    };
    match preset.expected_bytes.cmp(&best.expected_bytes) {
        _ if preset.id == best.id => ModelTier::Recommended,
        std::cmp::Ordering::Greater => ModelTier::Stronger,
        _ => ModelTier::Lighter,
    }
}

/// The largest curated model that runs well on this machine, falling back to
/// smaller ones. Without hardware telemetry it is the engine's default.
/// `None` when the engine's smallest model needs a larger machine.
pub(super) fn recommended(
    engine: EngineKind,
    machine: &MachineFacts,
) -> Option<&'static ModelPreset> {
    let mut presets: Vec<&ModelPreset> = MODEL_PRESETS
        .iter()
        .filter(|preset| preset.engine == engine && !NEVER_RECOMMENDED.contains(&preset.id))
        .collect();
    presets.sort_by_key(|preset| std::cmp::Reverse(preset.expected_bytes));
    let default = presets
        .iter()
        .copied()
        .find(|preset| preset.tier == ModelTier::Recommended)?;
    let Some(budget_mb) = automatic_budget_mb(machine) else {
        return Some(default);
    };
    if engine == EngineKind::Strata {
        let comfortable = presets.iter().copied().find(|preset| {
            strata_fit(preset, machine).is_some_and(|fit| {
                fit.fit == FitClass::Fits && fit.recommended_context >= ROOMY_CONTEXT
            })
        });
        return comfortable.or_else(|| {
            // Weights that spill are slow; only the smallest pack is worth it.
            let smallest = presets.last().copied()?;
            (strata_fit(smallest, machine)?.fit != FitClass::TooBig).then_some(smallest)
        });
    }
    presets.retain(|preset| {
        preset
            .min_budget_mb
            .is_none_or(|needed| needed <= budget_mb)
    });
    presets
        .iter()
        .copied()
        .find(|preset| {
            // A bigger model than the default must leave room for long
            // conversations and other programs.
            let share = if preset.expected_bytes > default.expected_bytes {
                budget_mb * 3 / 4
            } else {
                budget_mb
            };
            working_set_mb(preset) <= share
        })
        .or_else(|| presets.last().copied())
}

/// Weights, a tenth more for working buffers, and 1 GiB of conversation.
fn working_set_mb(preset: &ModelPreset) -> u64 {
    preset.expected_bytes * 11 / 10 / MIB + 1024
}

fn strata_fit(preset: &ModelPreset, machine: &MachineFacts) -> Option<StrataFit> {
    let bytes = |wanted: fn(&str) -> bool| -> u64 {
        preset
            .folder
            .iter()
            .filter(|file| wanted(file.path))
            .map(|file| file.bytes)
            .sum()
    };
    strata::assess(
        bytes(|path| path.ends_with(".strata")),
        bytes(|path| path == strata::DRAFTER_FILE),
        machine,
    )
}

/// The badge for a Strata model, from its pinned sizes alone.
pub(super) fn strata_fit_summary(
    preset: &ModelPreset,
    machine: &MachineFacts,
) -> Option<ModelFitSummary> {
    let fit = strata_fit(preset, machine)?;
    let gb = |mb: u64| mb as f64 * MIB as f64 / 1e9;
    let (badge, verdict) = match fit.fit {
        FitClass::Fits => ("Fits", "fits this computer"),
        FitClass::FitsWithTricks if machine.unified_memory => {
            ("Tight", "reads part of the model from the disk")
        }
        FitClass::FitsWithTricks => ("Partial GPU", "keeps part of the model in system memory"),
        FitClass::TooBig => ("Too large", "needs more memory than this computer has"),
    };
    Some(ModelFitSummary {
        fit: fit.fit,
        badge: badge.to_string(),
        headline: format!(
            "Needs about {:.1} GB of the {:.1} GB available; {verdict}.",
            gb(fit.needed_mb),
            gb(fit.limit_mb)
        ),
        device_mb: fit.needed_mb,
        device_limit_mb: fit.limit_mb,
        recommended_context: fit.recommended_context,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pivon_core::hardware::GpuFacts;

    fn machine(unified: bool, gpu_mb: u64, ram_mb: u64) -> MachineFacts {
        MachineFacts {
            gpu: Some(GpuFacts {
                name: None,
                total_mb: gpu_mb,
                free_mb: gpu_mb,
            }),
            unified_memory: unified,
            ram_total_mb: Some(ram_mb),
            ram_available_mb: None,
            physical_cores: None,
        }
    }

    fn mac(ram_gb: u64) -> MachineFacts {
        machine(true, ram_gb * 1024 * 70 / 100, ram_gb * 1024)
    }

    fn card(vram_gb: u64) -> MachineFacts {
        machine(false, vram_gb * 1024, 32 * 1024)
    }

    fn pick(engine: EngineKind, machine: &MachineFacts) -> Option<&'static str> {
        recommended(engine, machine).map(|preset| preset.id)
    }

    #[test]
    fn llama_cpp_and_mlx_step_up_with_memory() {
        use EngineKind::{LlamaCpp, Omlx};
        assert_eq!(pick(LlamaCpp, &card(4)), Some("lfm3_1_7b_q8_0"));
        assert_eq!(pick(LlamaCpp, &card(6)), Some("qwen35_4b_q4_k_xl"));
        assert_eq!(pick(LlamaCpp, &card(8)), Some("qwen35_4b_q4_k_xl"));
        assert_eq!(pick(LlamaCpp, &card(12)), Some("qwen35_9b_q4_k_xl"));
        assert_eq!(pick(LlamaCpp, &mac(8)), Some("qwen35_4b_q4_k_xl"));
        assert_eq!(pick(LlamaCpp, &mac(16)), Some("qwen35_4b_q4_k_xl"));
        assert_eq!(pick(LlamaCpp, &mac(24)), Some("qwen35_9b_q4_k_xl"));
        assert_eq!(pick(Omlx, &mac(16)), Some("qwen35_4b_mlx_4bit"));
        assert_eq!(pick(Omlx, &mac(32)), Some("qwen35_9b_mlx_4bit"));
    }

    #[test]
    fn strata_follows_its_own_table_and_may_recommend_nothing() {
        use EngineKind::Strata;
        assert_eq!(pick(Strata, &mac(8)), None);
        assert_eq!(pick(Strata, &mac(16)), Some("inkling2_mini_strata_sq10"));
        assert_eq!(pick(Strata, &mac(24)), Some("inkling2_mini_strata_sq15"));
        assert_eq!(pick(Strata, &mac(32)), Some("inkling2_mini_strata_sq20"));
        assert_eq!(pick(Strata, &card(8)), Some("inkling2_mini_strata_sq10"));
        assert_eq!(pick(Strata, &card(24)), Some("inkling2_mini_strata_sq20"));
    }

    #[test]
    fn exactly_one_recommendation_per_engine_and_none_when_nothing_fits() {
        for machine in [mac(16), mac(64), card(4), card(12)] {
            for engine in EngineKind::ALL {
                let marked = MODEL_PRESETS
                    .iter()
                    .filter(|preset| preset.engine == engine)
                    .filter(|preset| tier_for(preset, &machine) == ModelTier::Recommended)
                    .count();
                assert_eq!(marked, usize::from(pick(engine, &machine).is_some()));
            }
        }
    }

    #[test]
    fn bonsai_is_recommended_only_where_its_smallest_model_runs() {
        use EngineKind::BonsaiLlama;
        assert_eq!(pick(BonsaiLlama, &card(6)), None);
        assert_eq!(pick(BonsaiLlama, &mac(8)), None);
        assert_eq!(pick(BonsaiLlama, &mac(16)), Some("bonsai_25_27b_ptq1_0"));
    }

    #[test]
    fn missing_telemetry_keeps_the_default() {
        let unknown = MachineFacts {
            gpu: None,
            unified_memory: false,
            ram_total_mb: None,
            ram_available_mb: None,
            physical_cores: None,
        };
        assert_eq!(
            pick(EngineKind::LlamaCpp, &unknown),
            Some("qwen35_4b_q4_k_xl")
        );
        assert_eq!(
            pick(EngineKind::Strata, &unknown),
            Some("inkling2_mini_strata_sq10")
        );
    }
}
