//! Thinking modes and token presets.
//!
//! The user picks On (the default) or Off, and a thinking level
//! (Quick, Balanced, Deep). Each level is a token budget from one of three
//! presets chosen by the machine's graphics memory: smaller cards decode
//! more slowly and run smaller contexts, so they get shorter budgets. The
//! user can replace the three budgets in Settings.

use serde::{Deserialize, Serialize};

use crate::hardware::MachineFacts;

/// How the model thinks before answering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThinkingMode {
    #[default]
    On,
    Off,
}

impl ThinkingMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::On => "On",
            Self::Off => "Off",
        }
    }
}

/// The three preset sets, by graphics memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThinkingTier {
    /// Under 8 GB of graphics memory (a 6 GB laptop card), or none.
    Small,
    /// 8 to 12 GB, including a 16 GB Mac (its automatic model budget is 8 GB).
    Moderate,
    /// 12 GB and more.
    Large,
}

/// Lowest budget a custom level may have: below this, models close their
/// thinking before saying anything useful.
pub const MIN_THINKING_BUDGET: usize = 128;
/// Highest custom budget; the context share caps it further per request.
pub const MAX_THINKING_BUDGET: usize = 16_384;

impl ThinkingTier {
    /// Thinking tokens for Quick, Balanced and Deep.
    ///
    /// A 6 GB laptop card decodes a 4B model at roughly 30–40 tokens a
    /// second, so 2,048 tokens of deep thinking is about a minute; larger
    /// cards decode faster and keep room for longer chains. Deep on the
    /// moderate and large sets is also capped per request by the context's
    /// generation share (3,413 thinking tokens at a 16k context).
    pub fn budgets(self) -> [usize; 3] {
        match self {
            Self::Small => [384, 1024, 2048],
            Self::Moderate => [512, 1536, 3072],
            Self::Large => [1024, 2048, 4096],
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Small => "under 8 GB",
            Self::Moderate => "8–12 GB",
            Self::Large => "12 GB or more",
        }
    }

    /// The tier for this much graphics memory. Cards report a little under
    /// their marketed size, so the steps sit at 7.5 and 11.5 GB.
    pub fn for_graphics_memory_mb(mb: Option<u64>) -> Self {
        match mb {
            Some(mb) if mb >= 11_776 => Self::Large,
            Some(mb) if mb >= 7_680 => Self::Moderate,
            _ => Self::Small,
        }
    }

    /// The tier for a sampled machine: a discrete card's total memory, or on
    /// shared memory the automatic model budget (half of system memory).
    pub fn for_machine(machine: &MachineFacts) -> Self {
        let memory = if machine.unified_memory {
            crate::tuning::automatic_budget_mb(machine)
        } else {
            machine.gpu.as_ref().map(|gpu| gpu.total_mb)
        };
        Self::for_graphics_memory_mb(memory)
    }

    /// This machine's tier, sampled once per process. Tests use the
    /// moderate set so results do not depend on the machine.
    pub fn detected() -> Self {
        if cfg!(test) {
            return Self::Moderate;
        }
        static DETECTED: std::sync::OnceLock<ThinkingTier> = std::sync::OnceLock::new();
        *DETECTED.get_or_init(|| Self::for_machine(&crate::hardware::machine_facts(None)))
    }
}

/// Keep custom budgets inside the supported range.
pub fn clamp_budgets(budgets: [usize; 3]) -> [usize; 3] {
    budgets.map(|budget| budget.clamp(MIN_THINKING_BUDGET, MAX_THINKING_BUDGET))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::GpuFacts;

    #[test]
    fn tiers_follow_graphics_memory() {
        assert_eq!(
            ThinkingTier::for_graphics_memory_mb(None),
            ThinkingTier::Small
        );
        assert_eq!(
            ThinkingTier::for_graphics_memory_mb(Some(6_144)),
            ThinkingTier::Small
        );
        // An 8 GB card reporting a little less still counts as 8 GB.
        assert_eq!(
            ThinkingTier::for_graphics_memory_mb(Some(8_188)),
            ThinkingTier::Moderate
        );
        assert_eq!(
            ThinkingTier::for_graphics_memory_mb(Some(12_282)),
            ThinkingTier::Large
        );
        assert_eq!(
            ThinkingTier::for_graphics_memory_mb(Some(24_576)),
            ThinkingTier::Large
        );
    }

    #[test]
    fn shared_memory_uses_the_automatic_model_budget() {
        let mac = |ram| MachineFacts {
            gpu_telemetry_available: true,
            gpu: Some(GpuFacts {
                name: None,
                total_mb: ram * 70 / 100,
                free_mb: 0,
            }),
            unified_memory: true,
            ram_total_mb: Some(ram),
            ram_available_mb: None,
            physical_cores: None,
        };
        assert_eq!(ThinkingTier::for_machine(&mac(8_192)), ThinkingTier::Small);
        assert_eq!(
            ThinkingTier::for_machine(&mac(16_384)),
            ThinkingTier::Moderate
        );
        assert_eq!(ThinkingTier::for_machine(&mac(32_768)), ThinkingTier::Large);
    }

    #[test]
    fn presets_grow_with_the_tier_and_custom_values_are_clamped() {
        let small = ThinkingTier::Small.budgets();
        let large = ThinkingTier::Large.budgets();
        assert!(small.iter().zip(large).all(|(s, l)| *s < l));
        assert_eq!(
            clamp_budgets([1, 2_000, 99_999]),
            [MIN_THINKING_BUDGET, 2_000, MAX_THINKING_BUDGET]
        );
    }
}
