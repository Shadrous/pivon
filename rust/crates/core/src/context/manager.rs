use crate::config::PiertanovaConfig;
use crate::context::budget::ContextBudget;
use crate::context::injected_memory::{InjectedChunk, InjectedMemory};
use crate::context::sliding_window::{AssembledContext, SlidingWindow};
use crate::context::summarizer::HierarchicalSummarizer;
use crate::context::token_counter::TokenCounter;
use crate::engine::ToolCall;
use anyhow::Result;
use piertanova_memory::{
    MessageRecord, MetadataStore, SessionRecord, SessionTreeNode, SummaryRecord,
};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

static SESSION_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Real-time statistics and budget utilization for a conversation session.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ContextStats {
    pub session_id: String,
    pub session_title: String,
    pub is_summarizing: bool,
    pub total_context: usize,
    pub generation_reserve: usize,
    pub total_branch_messages: usize,
    pub system_tokens: usize,
    pub skills_tokens: usize,
    pub convo_tokens: usize,
    pub summary_tokens: usize,
    pub injected_tokens: usize,
    pub assembled_tokens: usize,
    pub injected_memory_chunks: usize,
    pub summary_count: usize,
}

/// Central Context Manager coordinating SQLite persistence, branching trees,
/// 16K sliding token window, non-blocking background summarization, and RAG injection.
pub struct ContextManager {
    metadata_store: MetadataStore,
    token_counter: TokenCounter,
    budget: ContextBudget,
    summarizer: Arc<HierarchicalSummarizer>,
    injected_memory: Mutex<InjectedMemory>,
    active_session_id: Mutex<Option<String>>,
    active_leaf_id: Mutex<Option<String>>,
    system_prompt: String,
}

impl ContextManager {
    /// Access the shared metadata store for API read operations.
    pub fn metadata_store(&self) -> &MetadataStore {
        &self.metadata_store
    }

    /// Initialize the ContextManager with SQLite storage and configuration.
    pub fn new(metadata_store: MetadataStore, config: &PiertanovaConfig) -> Self {
        // The harness owns skill discovery and keeps only metadata in its
        // registry. Full skill documents are loaded by read_skills on demand.
        piertanova_tools::skills::refresh_skill_storage(None);
        let token_counter = TokenCounter::new(&config.server_host, config.server_port);
        let budget = ContextBudget::from_config(config);
        let summarizer = Arc::new(HierarchicalSummarizer::new(
            token_counter.clone(),
            &config.server_host,
            config.server_port,
            &config.model_file,
        ));

        Self {
            metadata_store,
            token_counter,
            budget,
            summarizer,
            injected_memory: Mutex::new(InjectedMemory::new()),
            active_session_id: Mutex::new(None),
            active_leaf_id: Mutex::new(None),
            system_prompt: config.build_grounded_system_prompt(),
        }
    }

    /// Create a new session and set it as active.
    pub fn create_session(
        &self,
        title: Option<&str>,
        parent_session_id: Option<&str>,
    ) -> Result<SessionRecord> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let sequence = SESSION_COUNTER.fetch_add(1, Ordering::Relaxed);
        let session_id = format!("sess_{}_{}", now, sequence);
        let session_title = title.unwrap_or("New Conversation");

        let record =
            self.metadata_store
                .create_session(&session_id, parent_session_id, session_title)?;

        *self.active_session_id.lock().unwrap() = Some(session_id);
        *self.active_leaf_id.lock().unwrap() = None;

        Ok(record)
    }

    /// Switch active session by ID.
    pub fn switch_session(&self, session_id: &str) -> Result<SessionRecord> {
        let session = self
            .metadata_store
            .get_session(session_id)?
            .ok_or_else(|| anyhow::anyhow!("Session '{}' not found", session_id))?;
        let latest_leaf = self
            .metadata_store
            .get_branch_messages(session_id, None)?
            .last()
            .map(|message| message.id.clone());

        *self.active_session_id.lock().unwrap() = Some(session_id.to_string());
        *self.active_leaf_id.lock().unwrap() = latest_leaf;

        Ok(session)
    }

    /// Ensure an active session exists (loads latest or creates default).
    pub fn ensure_active_session(&self) -> Result<SessionRecord> {
        let current = self.active_session_id.lock().unwrap().clone();
        if let Some(ref id) = current {
            if let Some(rec) = self.metadata_store.get_session(id)? {
                if self.active_leaf_id.lock().unwrap().is_none() {
                    let latest_leaf = self
                        .metadata_store
                        .get_branch_messages(&rec.id, None)?
                        .last()
                        .map(|message| message.id.clone());
                    *self.active_leaf_id.lock().unwrap() = latest_leaf;
                }
                return Ok(rec);
            }
        }

        let existing = self.metadata_store.list_sessions()?;
        if let Some(latest) = existing.into_iter().next() {
            let latest_leaf = self
                .metadata_store
                .get_branch_messages(&latest.id, None)?
                .last()
                .map(|message| message.id.clone());
            *self.active_session_id.lock().unwrap() = Some(latest.id.clone());
            *self.active_leaf_id.lock().unwrap() = latest_leaf;
            Ok(latest)
        } else {
            self.create_session(Some("Default Session"), None)
        }
    }

    /// Replace the user-editable system prompt without rebuilding persistence.
    pub fn update_system_prompt(&mut self, config: &PiertanovaConfig) {
        self.system_prompt = config.build_grounded_system_prompt();
    }

    /// Retrieve active session ID.
    pub fn active_session_id(&self) -> Option<String> {
        self.active_session_id.lock().unwrap().clone()
    }

    /// Retrieve active leaf message ID.
    pub fn get_active_leaf(&self) -> Option<String> {
        self.active_leaf_id.lock().unwrap().clone()
    }

    /// Set active leaf message ID.
    pub fn set_active_leaf(&self, leaf_id: Option<String>) {
        *self.active_leaf_id.lock().unwrap() = leaf_id;
    }

    /// List all conversation sessions.
    pub fn list_sessions(&self) -> Result<Vec<SessionRecord>> {
        self.metadata_store.list_sessions()
    }

    /// Add an ephemeral or pinned knowledge chunk into working RAG memory.
    pub fn inject_knowledge(&self, chunk: InjectedChunk) {
        let mut mem = self.injected_memory.lock().unwrap();
        mem.add(chunk);
    }

    /// Clear ephemeral RAG knowledge after a turn.
    pub fn clear_ephemeral_knowledge(&self) {
        let mut mem = self.injected_memory.lock().unwrap();
        mem.clear_ephemeral();
    }

    /// Record a user message to the active session tree.
    pub fn record_user_message(&self, content: &str) -> Result<MessageRecord> {
        let session = self.ensure_active_session()?;
        let parent_id = self.active_leaf_id.lock().unwrap().clone();

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let msg_id = format!("msg_{}_{}", now, fastrand());
        let token_count = self.token_counter.estimate_text(content) + 4;

        let record = MessageRecord {
            id: msg_id.clone(),
            session_id: session.id,
            parent_message_id: parent_id,
            role: "user".to_string(),
            content: Some(content.to_string()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            token_count,
            created_at: now,
        };

        self.metadata_store.add_session_message(&record)?;
        *self.active_leaf_id.lock().unwrap() = Some(msg_id);

        Ok(record)
    }

    /// Record an assistant response (with optional tool calls) to the active session tree.
    pub fn record_assistant_message(
        &self,
        content: Option<&str>,
        tool_calls: Option<&[ToolCall]>,
    ) -> Result<MessageRecord> {
        let session = self.ensure_active_session()?;
        let parent_id = self.active_leaf_id.lock().unwrap().clone();

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let msg_id = format!("msg_{}_{}", now, fastrand());
        let tool_calls_json =
            tool_calls.map(|calls| serde_json::to_string(calls).unwrap_or_default());

        let mut token_count = 4;
        if let Some(c) = content {
            token_count += self.token_counter.estimate_text(c);
        }
        if let Some(calls) = tool_calls {
            for call in calls {
                token_count += self.token_counter.estimate_text(&call.function.arguments) + 16;
            }
        }

        let record = MessageRecord {
            id: msg_id.clone(),
            session_id: session.id,
            parent_message_id: parent_id,
            role: "assistant".to_string(),
            content: content.map(|s| s.to_string()),
            name: None,
            tool_call_id: None,
            tool_calls_json,
            token_count,
            created_at: now,
        };

        self.metadata_store.add_session_message(&record)?;
        *self.active_leaf_id.lock().unwrap() = Some(msg_id);

        Ok(record)
    }

    /// Record a tool execution output to the active session tree.
    pub fn record_tool_message(
        &self,
        content: &str,
        tool_call_id: &str,
        name: &str,
    ) -> Result<MessageRecord> {
        let session = self.ensure_active_session()?;
        let parent_id = self.active_leaf_id.lock().unwrap().clone();

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let msg_id = format!("msg_{}_{}", now, fastrand());
        let token_count = self.token_counter.estimate_text(content) + 8;

        let record = MessageRecord {
            id: msg_id.clone(),
            session_id: session.id,
            parent_message_id: parent_id,
            role: "tool".to_string(),
            content: Some(content.to_string()),
            name: Some(name.to_string()),
            tool_call_id: Some(tool_call_id.to_string()),
            tool_calls_json: None,
            token_count,
            created_at: now,
        };

        self.metadata_store.add_session_message(&record)?;
        *self.active_leaf_id.lock().unwrap() = Some(msg_id);

        Ok(record)
    }

    /// Fork a conversation from a specific message node into a new session branch.
    pub fn branch_from_message(
        &self,
        message_id: &str,
        new_title: Option<&str>,
    ) -> Result<SessionRecord> {
        let session = self.ensure_active_session()?;
        let branch_msgs = self
            .metadata_store
            .get_branch_messages(&session.id, Some(message_id))?;

        if branch_msgs.is_empty() {
            anyhow::bail!("Cannot branch: Message '{}' not found", message_id);
        }

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let new_session_id = format!("sess_{}_fork", now);
        let title = new_title.unwrap_or("Forked Conversation");

        let forked_session =
            self.metadata_store
                .create_session(&new_session_id, Some(&session.id), title)?;

        // Duplicate ancestral branch messages into the new session
        let mut prev_new_id: Option<String> = None;
        for orig_msg in &branch_msgs {
            let new_msg_id = format!("msg_fork_{}_{}", now, fastrand());
            let forked_msg = MessageRecord {
                id: new_msg_id.clone(),
                session_id: new_session_id.clone(),
                parent_message_id: prev_new_id,
                role: orig_msg.role.clone(),
                content: orig_msg.content.clone(),
                name: orig_msg.name.clone(),
                tool_call_id: orig_msg.tool_call_id.clone(),
                tool_calls_json: orig_msg.tool_calls_json.clone(),
                token_count: orig_msg.token_count,
                created_at: orig_msg.created_at,
            };
            self.metadata_store.add_session_message(&forked_msg)?;
            prev_new_id = Some(new_msg_id);
        }

        *self.active_session_id.lock().unwrap() = Some(new_session_id);
        *self.active_leaf_id.lock().unwrap() = prev_new_id;

        Ok(forked_session)
    }

    /// Assemble the active conversation context for model inference,
    /// triggering non-blocking background summarization if compaction threshold is reached.
    pub fn assemble_context(&self, tools_token_overhead: usize) -> Result<AssembledContext> {
        let session = self.ensure_active_session()?;
        let leaf_id = self.active_leaf_id.lock().unwrap().clone();

        let branch_messages = self
            .metadata_store
            .get_branch_messages(&session.id, leaf_id.as_deref())?;

        let summaries = self.metadata_store.get_summaries(&session.id, None)?;
        let injected_mem = self.injected_memory.lock().unwrap().clone();

        let assembled = SlidingWindow::assemble(
            &self.system_prompt,
            &injected_mem,
            &summaries,
            &branch_messages,
            &self.budget,
            &self.token_counter,
            tools_token_overhead,
        );

        // If compaction is needed and messages are outside the window, spawn background consolidation
        if assembled.needs_compaction
            && !assembled.messages_to_compact.is_empty()
            && !session.is_summarizing
        {
            self.summarizer.clone().spawn_background_compaction(
                self.metadata_store.clone(),
                session.id.clone(),
                assembled.messages_to_compact.clone(),
            );
        }

        Ok(assembled)
    }

    /// Retrieve the full message tree for the active session.
    pub fn get_session_tree(&self, session_id: &str) -> Result<Vec<SessionTreeNode>> {
        self.metadata_store.get_session_tree(session_id)
    }

    /// Retrieve all summaries for the active session.
    pub fn get_session_summaries(&self, session_id: &str) -> Result<Vec<SummaryRecord>> {
        self.metadata_store.get_summaries(session_id, None)
    }

    /// Get real-time stats and budget breakdown for the active session.
    pub fn get_context_stats(&self) -> Result<ContextStats> {
        let session = self.ensure_active_session()?;
        let leaf_id = self.active_leaf_id.lock().unwrap().clone();
        let branch = self
            .metadata_store
            .get_branch_messages(&session.id, leaf_id.as_deref())?;
        let summaries = self.metadata_store.get_summaries(&session.id, None)?;

        /// Heuristic overhead for chat template framing tokens (<start_of_turn>system\n...<end_of_turn>\n).
        /// This is an estimate that may vary slightly across model prompt templates.
        const SYSTEM_PROMPT_WRAPPER_ESTIMATE: usize = 12;

        let system_prompt_tokens = self.token_counter.estimate_text(&self.system_prompt);
        let tools_schema = piertanova_tools::default_native_tools_schemas();
        let tools_schema_json = serde_json::to_string(&tools_schema).unwrap_or_default();
        let tools_schema_tokens = self.token_counter.estimate_text(&tools_schema_json);

        let system_tokens =
            system_prompt_tokens + tools_schema_tokens + SYSTEM_PROMPT_WRAPPER_ESTIMATE;
        let skills_tokens: usize = branch
            .iter()
            .filter(|message| {
                message.role == "tool" && message.name.as_deref() == Some("read_skills")
            })
            .map(|message| message.token_count)
            .sum();
        let summary_tokens: usize = summaries.iter().map(|s| s.token_count).sum();
        let convo_tokens: usize = branch
            .iter()
            .filter(|message| {
                !(message.role == "tool" && message.name.as_deref() == Some("read_skills"))
            })
            .map(|message| message.token_count)
            .sum();

        let injected_guard = self.injected_memory.lock().unwrap();
        let injected_count = injected_guard.len();
        let injected_tokens: usize = injected_guard
            .chunks()
            .iter()
            .map(|c| self.token_counter.estimate_text(&c.content) + 8)
            .sum();

        let assembled_tokens =
            system_tokens + skills_tokens + convo_tokens + summary_tokens + injected_tokens;

        Ok(ContextStats {
            session_id: session.id,
            session_title: session.title,
            is_summarizing: session.is_summarizing,
            total_context: self.budget.total_context,
            generation_reserve: self.budget.generation_reserve,
            total_branch_messages: branch.len(),
            system_tokens,
            skills_tokens,
            convo_tokens,
            summary_tokens,
            injected_tokens,
            assembled_tokens,
            injected_memory_chunks: injected_count,
            summary_count: summaries.len(),
        })
    }
}

/// Simple fast random number helper for unique IDs.
fn fastrand() -> u32 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos();
    now ^ 0x5deece66
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_context_manager_full_lifecycle() {
        let store = MetadataStore::open_in_memory().unwrap();
        let config = PiertanovaConfig::default();

        let manager = ContextManager::new(store, &config);

        // 1. Create session
        let s = manager
            .create_session(Some("Test Lifecycle"), None)
            .unwrap();
        assert_eq!(s.title, "Test Lifecycle");

        // 2. Record turns
        manager.record_user_message("Hello, assistant!").unwrap();
        manager
            .record_assistant_message(Some("Hello! How can I help?"), None)
            .unwrap();

        // 3. Assemble context
        let ctx = manager.assemble_context(0).unwrap();
        assert_eq!(ctx.messages.len(), 3); // System (including Skills) + User + Assistant

        // 4. Check stats
        let stats = manager.get_context_stats().unwrap();
        assert_eq!(stats.total_branch_messages, 2);
        assert_eq!(stats.summary_count, 0);

        // 5. Branch session
        let branch = manager
            .branch_from_message(
                &manager.get_active_leaf().unwrap_or_default(),
                Some("Forked Branch"),
            )
            .unwrap();
        assert_eq!(branch.title, "Forked Branch");
    }

    #[test]
    fn test_switch_session_restores_latest_leaf_for_follow_up() {
        let store = MetadataStore::open_in_memory().unwrap();
        let config = PiertanovaConfig::default();
        let manager = ContextManager::new(store, &config);

        let session = manager
            .create_session(Some("Follow-up Test"), None)
            .unwrap();
        manager.record_user_message("My name is Ada.").unwrap();
        let assistant = manager
            .record_assistant_message(Some("Nice to meet you, Ada."), None)
            .unwrap();

        manager.switch_session(&session.id).unwrap();
        let follow_up = manager.record_user_message("What is my name?").unwrap();

        assert_eq!(follow_up.parent_message_id, Some(assistant.id));
        let assembled = manager.assemble_context(0).unwrap();
        let contents: Vec<&str> = assembled
            .messages
            .iter()
            .filter_map(|message| message.content.as_deref())
            .collect();
        assert!(contents.iter().any(|content| content.contains("Ada")));
        assert!(contents
            .iter()
            .any(|content| content.contains("What is my name?")));
    }

    #[test]
    fn test_legacy_disconnected_roots_remain_in_context() {
        let store = MetadataStore::open_in_memory().unwrap();
        let config = PiertanovaConfig::default();
        let manager = ContextManager::new(store, &config);
        let session = manager
            .create_session(Some("Legacy History"), None)
            .unwrap();

        manager
            .metadata_store()
            .add_session_message(&MessageRecord {
                id: "legacy_user".to_string(),
                session_id: session.id.clone(),
                parent_message_id: None,
                role: "user".to_string(),
                content: Some("The user's original requirement".to_string()),
                name: None,
                tool_call_id: None,
                tool_calls_json: None,
                token_count: 8,
                created_at: 1,
            })
            .unwrap();
        manager
            .metadata_store()
            .add_session_message(&MessageRecord {
                id: "legacy_assistant".to_string(),
                session_id: session.id.clone(),
                parent_message_id: None,
                role: "assistant".to_string(),
                content: Some("The assistant's original answer".to_string()),
                name: None,
                tool_call_id: None,
                tool_calls_json: None,
                token_count: 8,
                created_at: 2,
            })
            .unwrap();

        manager.switch_session(&session.id).unwrap();
        let assembled = manager.assemble_context(0).unwrap();
        let contents: Vec<&str> = assembled
            .messages
            .iter()
            .filter_map(|message| message.content.as_deref())
            .collect();
        assert!(contents
            .iter()
            .any(|content| content.contains("original requirement")));
        assert!(contents
            .iter()
            .any(|content| content.contains("original answer")));
    }

    #[test]
    fn test_context_manager_system_prompt_is_grounded_with_tools() {
        let store = MetadataStore::open_in_memory().unwrap();
        let config = PiertanovaConfig::default();
        let manager = ContextManager::new(store, &config);

        manager.create_session(Some("Grounded Test"), None).unwrap();
        manager.record_user_message("Check schedule").unwrap();

        let ctx = manager.assemble_context(0).unwrap();
        let sys_msg = ctx.messages.first().expect("system message exists");
        let content = sys_msg.content.as_deref().unwrap_or_default();

        assert!(content.contains("<host_environment>"));
        assert!(content.contains("<tool_calling_guidance>"));
        assert!(content.contains("schedule_task"));
        assert!(content.contains("list_scheduled_tasks"));
        assert!(content.contains("cancel_scheduled_task"));
    }

    #[test]
    fn test_context_stats_partitions_sum_to_assembled_tokens() {
        let store = MetadataStore::open_in_memory().unwrap();
        let config = PiertanovaConfig::default();
        let manager = ContextManager::new(store, &config);

        manager
            .create_session(Some("Partition Sum Test"), None)
            .unwrap();
        manager.record_user_message("Hello, how are you?").unwrap();
        manager
            .record_assistant_message(Some("I am doing great! Let's write some code."), None)
            .unwrap();

        let stats = manager.get_context_stats().unwrap();
        assert!(stats.system_tokens > 0, "system_tokens must be positive");
        assert!(stats.convo_tokens > 0, "convo_tokens must be positive");
        assert_eq!(
            stats.assembled_tokens,
            stats.system_tokens
                + stats.skills_tokens
                + stats.convo_tokens
                + stats.summary_tokens
                + stats.injected_tokens,
            "assembled_tokens must strictly equal the sum of all individual partitions"
        );
    }

    #[test]
    fn test_context_stats_separates_tools_and_skills_overhead() {
        let store = MetadataStore::open_in_memory().unwrap();
        let config = PiertanovaConfig::default();
        let manager = ContextManager::new(store, &config);

        manager
            .create_session(Some("Harness Overhead Test"), None)
            .unwrap();
        manager
            .record_tool_message("Loaded skill instructions", "call_1", "read_skills")
            .unwrap();
        let stats = manager.get_context_stats().unwrap();

        // System overhead includes only the base prompt and tool schemas.
        assert!(
            stats.system_tokens > 0,
            "system_tokens ({}) must be positive",
            stats.system_tokens
        );
        assert!(
            stats.skills_tokens > 0,
            "loaded Skills must be separately reported"
        );
        assert_eq!(stats.convo_tokens, 0);
        assert_eq!(
            stats.assembled_tokens,
            stats.system_tokens + stats.skills_tokens
        );
    }
}
