use crate::context::token_counter::TokenCounter;
use serde::{Deserialize, Serialize};

/// A single piece of injected external documentation or knowledge (e.g. from RAG or tools).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InjectedChunk {
    pub id: String,
    pub source_path: String,
    pub content: String,
    pub score: f32,
    /// If false, this chunk is ephemeral and evaporates after the current turn.
    /// If true, it stays pinned until explicitly cleared.
    pub pinned: bool,
}

/// Container for transient or pinned injected knowledge.
///
/// Injected chunks are placed directly beneath the system prompt as grounding context,
/// and are strictly BYPASSED by the HierarchicalSummarizer to prevent polluting conversation memory.
#[derive(Debug, Clone, Default)]
pub struct InjectedMemory {
    chunks: Vec<InjectedChunk>,
}

impl InjectedMemory {
    /// Create a new empty InjectedMemory container.
    pub fn new() -> Self {
        Self { chunks: Vec::new() }
    }

    /// Add an injected knowledge chunk.
    pub fn add(&mut self, chunk: InjectedChunk) {
        // Deduplicate by source_path + content
        if !self
            .chunks
            .iter()
            .any(|c| c.source_path == chunk.source_path && c.content == chunk.content)
        {
            self.chunks.push(chunk);
        }
    }

    /// Clear all ephemeral (non-pinned) chunks after a conversation turn completes.
    pub fn clear_ephemeral(&mut self) {
        self.chunks.retain(|c| c.pinned);
    }

    /// Clear all chunks unconditionally.
    pub fn clear_all(&mut self) {
        self.chunks.clear();
    }

    /// Whether any knowledge chunks are currently active.
    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    /// Number of active chunks.
    pub fn len(&self) -> usize {
        self.chunks.len()
    }

    /// Retrieve references to all currently active chunks.
    pub fn chunks(&self) -> &[InjectedChunk] {
        &self.chunks
    }

    /// Format active chunks into a clean prompt block for model grounding.
    pub fn render_prompt_block(&self) -> Option<String> {
        if self.chunks.is_empty() {
            return None;
        }

        let mut block =
            String::from("<injected_knowledge>\nGrounding references retrieved for this query:\n");
        for (i, chunk) in self.chunks.iter().enumerate() {
            block.push_str(&format!(
                "\n--- [Document Reference {} | Path: {} | Relevance: {:.2}] ---\n{}\n",
                i + 1,
                chunk.source_path,
                chunk.score,
                chunk.content.trim()
            ));
        }
        block.push_str("\n</injected_knowledge>");
        Some(block)
    }

    /// Calculate total tokens consumed by the rendered injected knowledge block.
    pub fn token_count(&self, counter: &TokenCounter) -> usize {
        match self.render_prompt_block() {
            Some(rendered) => counter.estimate_text(&rendered),
            None => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_injected_memory_evaporation() {
        let mut memory = InjectedMemory::new();

        memory.add(InjectedChunk {
            id: "c1".to_string(),
            source_path: "src/lib.rs".to_string(),
            content: "pub fn hello() {}".to_string(),
            score: 0.95,
            pinned: false, // Ephemeral
        });

        memory.add(InjectedChunk {
            id: "c2".to_string(),
            source_path: "README.md".to_string(),
            content: "# Project".to_string(),
            score: 0.88,
            pinned: true, // Pinned
        });

        assert_eq!(memory.len(), 2);
        assert!(memory.render_prompt_block().is_some());

        // Evaporate ephemeral
        memory.clear_ephemeral();
        assert_eq!(memory.len(), 1);
        assert_eq!(memory.chunks()[0].id, "c2");

        // Clear all
        memory.clear_all();
        assert!(memory.is_empty());
        assert!(memory.render_prompt_block().is_none());
    }

    #[test]
    fn test_deduplication() {
        let mut memory = InjectedMemory::new();

        let chunk = InjectedChunk {
            id: "c1".to_string(),
            source_path: "src/main.rs".to_string(),
            content: "fn main() {}".to_string(),
            score: 0.99,
            pinned: false,
        };

        memory.add(chunk.clone());
        memory.add(chunk);

        assert_eq!(memory.len(), 1);
    }
}
