use crate::config::PivonConfig;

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

pub(crate) fn validate_explicit_memory_token_cap_value(cap: usize) -> anyhow::Result<()> {
    if cap > crate::config::MAX_EXPLICIT_MEMORY_TOKEN_CAP {
        anyhow::bail!(
            "explicit memory token cap {} exceeds maximum {}",
            cap,
            crate::config::MAX_EXPLICIT_MEMORY_TOKEN_CAP
        );
    }
    Ok(())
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

    /// Construct a ContextBudget directly from PivonConfig.
    pub fn from_config(config: &PivonConfig) -> Self {
        // Reserve what the deepest thinking setting may use: thinking can be
        // switched per request after the history was assembled.
        let mut budget = Self::new(config.context_length, config.completion_ceiling());
        budget.explicit_memory_token_cap = config.explicit_memory_token_cap;
        budget
    }

    pub fn validate_explicit_memory_token_cap(&self) -> anyhow::Result<()> {
        validate_explicit_memory_token_cap_value(self.explicit_memory_token_cap)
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
}
