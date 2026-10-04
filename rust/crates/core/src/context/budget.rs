use crate::config::PiertanovaConfig;

/// Context budget partitioning and VRAM-aware context window manager.
#[derive(Debug, Clone)]
pub struct ContextBudget {
    /// Maximum context window size supported/configured for the model (e.g. 16384).
    pub total_context: usize,
    /// Reserved token headroom for model generation (e.g. 4096).
    pub generation_reserve: usize,
    /// Maximum token budget allocated for hierarchical summaries (Level 1 & Level 2).
    pub summary_reserve: usize,
    /// Hard upper bound for persistent confirmed-memory injection tokens.
    pub explicit_memory_token_cap: usize,
    /// Ratio of working window utilization at which background compaction is triggered.
    pub compaction_threshold_ratio: f32,
}

impl Default for ContextBudget {
    fn default() -> Self {
        Self::new(16384, 4096)
    }
}

impl ContextBudget {
    /// Create a new ContextBudget with proportional partition allocations.
    pub fn new(total_context: usize, max_generation_tokens: usize) -> Self {
        // For smaller context models (e.g. <= 4096), ensure generation reserve is capped
        let gen_reserve = if total_context <= 4096 {
            max_generation_tokens.min(total_context / 4)
        } else {
            max_generation_tokens.min(total_context / 3)
        };

        // Summary reserve is ~12-15% of context, capped at 2048
        let sum_reserve = (total_context * 12 / 100).clamp(256, 2048);

        Self {
            total_context,
            generation_reserve: gen_reserve,
            summary_reserve: sum_reserve,
            explicit_memory_token_cap: 512,
            compaction_threshold_ratio: 0.75,
        }
    }

    /// Construct a ContextBudget directly from PiertanovaConfig.
    pub fn from_config(config: &PiertanovaConfig) -> Self {
        let mut budget = Self::new(config.context_length, config.max_tokens);
        budget.explicit_memory_token_cap = config.explicit_memory_token_cap;
        budget
    }

    pub fn validate_explicit_memory_token_cap(&self) -> anyhow::Result<()> {
        if self.explicit_memory_token_cap > crate::config::MAX_EXPLICIT_MEMORY_TOKEN_CAP {
            anyhow::bail!(
                "explicit memory token cap {} exceeds maximum {}",
                self.explicit_memory_token_cap,
                crate::config::MAX_EXPLICIT_MEMORY_TOKEN_CAP
            );
        }
        Ok(())
    }

    /// Calculate the available token capacity for the active sliding window of raw conversation turns.
    pub fn working_window_budget(
        &self,
        system_tokens: usize,
        tool_tokens: usize,
        summary_tokens: usize,
        injected_tokens: usize,
    ) -> usize {
        let overhead = self.generation_reserve
            + system_tokens
            + tool_tokens
            + summary_tokens
            + injected_tokens;
        self.total_context.saturating_sub(overhead)
    }

    /// Calculate the threshold token count at which compaction / background summarization should trigger.
    pub fn compaction_threshold(
        &self,
        system_tokens: usize,
        tool_tokens: usize,
        summary_tokens: usize,
        injected_tokens: usize,
    ) -> usize {
        let budget =
            self.working_window_budget(system_tokens, tool_tokens, summary_tokens, injected_tokens);
        (budget as f32 * self.compaction_threshold_ratio) as usize
    }

    /// Check if the active conversation branch requires compaction/summarization.
    pub fn needs_compaction(
        &self,
        current_branch_tokens: usize,
        system_tokens: usize,
        tool_tokens: usize,
        summary_tokens: usize,
        injected_tokens: usize,
    ) -> bool {
        let threshold =
            self.compaction_threshold(system_tokens, tool_tokens, summary_tokens, injected_tokens);
        current_branch_tokens >= threshold
    }

    /// Algorithm to compute a safe out-of-the-box context limit based on hardware VRAM and model weights.
    pub fn calculate_safe_vram_context_limit(vram_bytes: u64, model_weight_bytes: u64) -> usize {
        // Reserve 800 MB for CUDA context, Windows DWM compositor, and inference scratchpad.
        Self::calculate_safe_vram_context_limit_with_profile(
            vram_bytes,
            model_weight_bytes,
            800 * 1024 * 1024,
            80 * 1024,
        )
    }

    /// Calculate a stepped limit using the actual model's cache and overhead
    /// inputs. Model weight is an estimate; running process allocation must not
    /// be passed here as if it were weights.
    pub fn calculate_safe_vram_context_limit_with_profile(
        vram_bytes: u64,
        model_weight_bytes: u64,
        overhead_bytes: u64,
        kv_bytes_per_token: u64,
    ) -> usize {
        if kv_bytes_per_token == 0 {
            return 0;
        }
        let available_for_kv =
            vram_bytes.saturating_sub(model_weight_bytes.saturating_add(overhead_bytes));
        let estimated_tokens = available_for_kv / kv_bytes_per_token;
        [4096, 8192, 16384, 32768, 65536, 131072]
            .into_iter()
            .filter(|step| *step as u64 <= estimated_tokens)
            .max()
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_context_budget_partitions_16k() {
        let budget = ContextBudget::new(16384, 4096);
        assert_eq!(budget.total_context, 16384);
        assert_eq!(budget.generation_reserve, 4096);
        assert_eq!(budget.summary_reserve, 1966);
        assert_eq!(budget.explicit_memory_token_cap, 512);

        // System = 200, Tools = 300, Summary = 400, Injected = 500
        // Overhead = 4096 + 200 + 300 + 400 + 500 = 5496
        // Working window = 16384 - 5496 = 10888
        let window = budget.working_window_budget(200, 300, 400, 500);
        assert_eq!(window, 10888);

        // Compaction threshold = 10888 * 0.75 = 8166
        let threshold = budget.compaction_threshold(200, 300, 400, 500);
        assert_eq!(threshold, 8166);

        assert!(!budget.needs_compaction(8000, 200, 300, 400, 500));
        assert!(budget.needs_compaction(8200, 200, 300, 400, 500));
    }

    #[test]
    fn test_context_budget_partitions_32k() {
        let budget = ContextBudget::new(32768, 4096);
        assert_eq!(budget.total_context, 32768);
        assert_eq!(budget.generation_reserve, 4096);
        assert_eq!(budget.summary_reserve, 2048); // Clamped at 2048
    }

    #[test]
    fn test_calculate_safe_vram_context_limit() {
        // 6 GB VRAM GPU, 2.62 GB model weights
        let vram = 6 * 1024 * 1024 * 1024;
        let model = (2.62 * 1024.0 * 1024.0 * 1024.0) as u64;

        let safe_limit = ContextBudget::calculate_safe_vram_context_limit(vram, model);
        assert_eq!(safe_limit, 32768);
    }

    #[test]
    fn infeasible_vram_budget_is_unavailable_not_four_k() {
        let one_gb = 1024 * 1024 * 1024;
        let two_gb_model = 2 * 1024 * 1024 * 1024;
        assert_eq!(
            ContextBudget::calculate_safe_vram_context_limit(one_gb, two_gb_model),
            0
        );
    }

    #[test]
    fn profile_budget_limits_are_table_driven_at_feasible_boundaries() {
        let model: u64 = 2_620 * 1024 * 1024;
        let overhead: u64 = 250 * 1024 * 1024;
        let kv: u64 = 32 * 1024;
        let required_for_16k = model + overhead + 16 * 1024 * kv;
        let cases = [
            (required_for_16k.saturating_sub(1), 8192),
            (required_for_16k, 16384),
            (required_for_16k + 16 * 1024 * kv, 32768),
        ];
        for (vram, expected) in cases {
            assert_eq!(
                ContextBudget::calculate_safe_vram_context_limit_with_profile(
                    vram, model, overhead, kv
                ),
                expected
            );
        }
    }
}
