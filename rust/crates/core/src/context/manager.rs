use crate::config::{
    current_host_environment, refresh_host_environment_block, HostEnvironmentProvider,
    PiertanovaConfig,
};
use crate::context::budget::ContextBudget;
use crate::context::explicit_memory::relevant_memories;
use crate::context::injected_memory::{InjectedChunk, InjectedMemory};
use crate::context::sliding_window::{
    AssembledContext, AssemblyInput, ContextAccounting, SlidingWindow,
};
use crate::context::summarizer::HierarchicalSummarizer;
use crate::context::token_counter::TokenCounter;
use crate::engine::ToolCall;
use anyhow::Result;
use piertanova_memory::{
    MessageRecord, MetadataStore, SessionDeleteCounts, SessionRecord, SessionTreeNode,
    SummaryRecord,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tracing::warn;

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
    pub included_history_messages: usize,
    pub request_accounted: bool,
    pub effective_generation_reserve: usize,
    pub request_framing_tokens: usize,
    pub request_input_tokens: usize,
    pub request_total_tokens: usize,
    pub request_fits_context: bool,
    pub system_tokens: usize,
    pub tool_schema_tokens: usize,
    pub skills_tokens: usize,
    pub convo_tokens: usize,
    pub summary_tokens: usize,
    pub injected_tokens: usize,
    pub explicit_memory_tokens: usize,
    pub explicit_memory_records: usize,
    pub assembled_tokens: usize,
    pub injected_memory_chunks: usize,
    pub summary_count: usize,
}

/// Immutable session identity plus the stream-local cursor into its message
/// branch. The session ID never changes after admission; only the cursor
/// advances as a stream persists its user, tool, and assistant messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionContext {
    session_id: String,
    leaf_id: Option<String>,
}

impl SessionContext {
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn leaf_id(&self) -> Option<&str> {
        self.leaf_id.as_deref()
    }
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
    last_request_accounting: Mutex<HashMap<String, ContextAccounting>>,
    system_prompt: String,
    environment_provider: HostEnvironmentProvider,
}

impl ContextManager {
    /// Access the shared metadata store for API read operations.
    pub fn metadata_store(&self) -> &MetadataStore {
        &self.metadata_store
    }

    /// Initialize the ContextManager with SQLite storage and configuration.
    pub fn new(metadata_store: MetadataStore, config: &PiertanovaConfig) -> Self {
        let token_counter = TokenCounter::new(&config.server_host, config.server_port);
        let summarizer = Arc::new(HierarchicalSummarizer::new(
            token_counter.clone(),
            &config.server_host,
            config.server_port,
            &config.model_file,
        ));
        Self::new_with_summarizer(metadata_store, config, token_counter, summarizer)
    }

    /// Initialize a production ContextManager bound to the current runtime
    /// coordinator. Summaries acquire a fresh configured owner per request.
    pub fn new_with_runtime(
        metadata_store: MetadataStore,
        runtime: Arc<crate::runtime::RuntimeCoordinator>,
    ) -> Self {
        let lease = runtime.services();
        let config = lease.config().clone();
        drop(lease);
        let token_counter = TokenCounter::new(&config.server_host, config.server_port);
        let summarizer = Arc::new(HierarchicalSummarizer::with_runtime(
            token_counter.clone(),
            runtime,
        ));
        Self::new_with_summarizer(metadata_store, &config, token_counter, summarizer)
    }

    fn new_with_summarizer(
        metadata_store: MetadataStore,
        config: &PiertanovaConfig,
        token_counter: TokenCounter,
        summarizer: Arc<HierarchicalSummarizer>,
    ) -> Self {
        if let Err(error) = metadata_store.recover_stale_summarization_flags() {
            warn!("Failed to recover stale summarization flags: {}", error);
        }
        // The harness owns skill discovery and keeps only metadata in its
        // registry. Full skill documents are loaded by read_skills on demand.
        piertanova_tools::skills::refresh_skill_storage(None);
        let budget = ContextBudget::from_config(config);

        Self {
            metadata_store,
            token_counter,
            budget,
            summarizer,
            injected_memory: Mutex::new(InjectedMemory::new()),
            active_session_id: Mutex::new(None),
            active_leaf_id: Mutex::new(None),
            last_request_accounting: Mutex::new(HashMap::new()),
            system_prompt: config.build_grounded_system_prompt(),
            environment_provider: Arc::new(current_host_environment),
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
        self.last_request_accounting
            .lock()
            .unwrap()
            .remove(&record.id);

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
        self.last_request_accounting
            .lock()
            .unwrap()
            .remove(session_id);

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

    /// Bind a request to a session and its current branch leaf without
    /// changing the foreground selection. This is the only context a long-
    /// lived stream should use for reads or persistence.
    pub fn bind_session(&self, session_id: Option<&str>) -> Result<SessionContext> {
        let session = match session_id {
            Some(id) => self
                .metadata_store
                .get_session(id)?
                .ok_or_else(|| anyhow::anyhow!("Session '{}' not found", id))?,
            None => self.ensure_active_session()?,
        };
        let leaf_id = match session_id {
            Some(_) => self
                .metadata_store
                .get_branch_messages(&session.id, None)?
                .last()
                .map(|message| message.id.clone()),
            None => self.active_leaf_id.lock().unwrap().clone(),
        };

        Ok(SessionContext {
            session_id: session.id,
            leaf_id,
        })
    }

    /// Replace the user-editable system prompt without rebuilding persistence.
    pub fn update_system_prompt(&mut self, config: &PiertanovaConfig) {
        self.system_prompt = config.build_grounded_system_prompt();
        self.budget.explicit_memory_token_cap = config.explicit_memory_token_cap;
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

    /// Rename one persisted session and return the title read back from SQLite.
    pub fn rename_session(&self, session_id: &str, title: &str) -> Result<SessionRecord> {
        if title.trim().is_empty() {
            anyhow::bail!("session title must not be empty");
        }
        self.metadata_store
            .get_session(session_id)?
            .ok_or_else(|| anyhow::anyhow!("Session '{}' not found", session_id))?;
        self.metadata_store
            .update_session_title(session_id, title.trim())?;
        self.metadata_store
            .get_session(session_id)?
            .ok_or_else(|| anyhow::anyhow!("Session '{}' disappeared after rename", session_id))
    }

    /// Delete one session while keeping the process-local active cursor valid.
    /// Sessions with branch children must be removed from the leaves upward so
    /// their persisted parent links are never left dangling.
    pub fn delete_session(&self, session_id: &str) -> Result<Option<String>> {
        self.delete_session_with_counts(session_id)
            .map(|(replacement_active, _)| replacement_active)
    }

    /// Delete one session and return the rows removed by the same SQLite transaction.
    pub fn delete_session_with_counts(
        &self,
        session_id: &str,
    ) -> Result<(Option<String>, SessionDeleteCounts)> {
        let active_before_delete = self.active_session_id();
        let deleted_counts = self.metadata_store.delete_session_with_counts(session_id)?;
        self.last_request_accounting
            .lock()
            .unwrap()
            .remove(session_id);

        // Resolve the active cursor only after the delete commits. If another
        // owner removed the old active session, fall back to a persisted session;
        // deleting the final session leaves the manager with no active session.
        let sessions = match self.metadata_store.list_sessions() {
            Ok(sessions) => sessions,
            Err(error) => {
                warn!(
                    "Session '{}' was deleted, but replacement sessions could not be read: {}",
                    session_id, error
                );
                Vec::new()
            }
        };
        let active_after_delete = match active_before_delete.as_deref() {
            Some(active_id)
                if active_id != session_id
                    && sessions.iter().any(|session| session.id == active_id) =>
            {
                Some(active_id.to_string())
            }
            Some(_) => sessions.first().map(|session| session.id.clone()),
            None => None,
        };

        if active_after_delete != active_before_delete {
            let replacement_leaf = active_after_delete.as_deref().and_then(|active_id| {
                match self.metadata_store.get_branch_messages(active_id, None) {
                    Ok(messages) => messages.last().map(|message| message.id.clone()),
                    Err(error) => {
                        warn!(
                            "Active session '{}' was selected after deletion, but its branch cursor could not be read: {}",
                            active_id, error
                        );
                        None
                    }
                }
            });
            *self.active_session_id.lock().unwrap() = active_after_delete.clone();
            *self.active_leaf_id.lock().unwrap() = replacement_leaf;
        }

        Ok((active_after_delete, deleted_counts))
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

    /// Drop all process-local context state after an atomic database restore.
    /// The same manager/store owner stays published; the next request selects
    /// a session from the newly restored database.
    pub fn reset_after_restore(&self) {
        *self.active_session_id.lock().unwrap() = None;
        *self.active_leaf_id.lock().unwrap() = None;
        self.injected_memory.lock().unwrap().clear_all();
        self.last_request_accounting.lock().unwrap().clear();
    }

    /// Record a user message to the active session tree.
    pub fn record_user_message(&self, content: &str) -> Result<MessageRecord> {
        let mut context = self.bind_session(None)?;
        let record = self.record_user_message_in(&mut context, content)?;
        self.activate_context(&context);
        Ok(record)
    }

    /// Record a user message through an already admitted session context.
    pub fn record_user_message_in(
        &self,
        context: &mut SessionContext,
        content: &str,
    ) -> Result<MessageRecord> {
        self.require_session(context)?;
        let parent_id = context.leaf_id.clone();

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let msg_id = format!("msg_{}_{}", now, fastrand());
        let token_count = self.token_counter.estimate_text(content) + 4;

        let record = MessageRecord {
            id: msg_id.clone(),
            session_id: context.session_id.clone(),
            parent_message_id: parent_id,
            role: "user".to_string(),
            content: Some(content.to_string()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            token_count,
            created_at: now,
        };

        self.metadata_store.add_session_message(&record)?;
        context.leaf_id = Some(msg_id);
        self.last_request_accounting
            .lock()
            .unwrap()
            .remove(context.session_id());

        Ok(record)
    }

    /// Record an assistant response (with optional tool calls) to the active session tree.
    pub fn record_assistant_message(
        &self,
        content: Option<&str>,
        tool_calls: Option<&[ToolCall]>,
    ) -> Result<MessageRecord> {
        let mut context = self.bind_session(None)?;
        let record = self.record_assistant_message_in(&mut context, content, tool_calls)?;
        self.activate_context(&context);
        Ok(record)
    }

    /// Record an assistant response through an already admitted session
    /// context, independent of the mutable foreground selection.
    pub fn record_assistant_message_in(
        &self,
        context: &mut SessionContext,
        content: Option<&str>,
        tool_calls: Option<&[ToolCall]>,
    ) -> Result<MessageRecord> {
        self.require_session(context)?;
        let parent_id = context.leaf_id.clone();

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
            session_id: context.session_id.clone(),
            parent_message_id: parent_id,
            role: "assistant".to_string(),
            content: content.map(|s| s.to_string()),
            name: None,
            tool_call_id: None,
            tool_calls_json,
            sources_json: None,
            token_count,
            created_at: now,
        };

        self.metadata_store.add_session_message(&record)?;
        context.leaf_id = Some(msg_id);

        Ok(record)
    }

    /// Record a tool execution output to the active session tree.
    pub fn record_tool_message(
        &self,
        content: &str,
        tool_call_id: &str,
        name: &str,
    ) -> Result<MessageRecord> {
        let mut context = self.bind_session(None)?;
        let record = self.record_tool_message_in(&mut context, content, tool_call_id, name)?;
        self.activate_context(&context);
        Ok(record)
    }

    /// Record a tool result through an already admitted session context.
    pub fn record_tool_message_with_sources(
        &self,
        content: &str,
        tool_call_id: &str,
        name: &str,
        sources: &[piertanova_memory::SourceEvidence],
    ) -> Result<MessageRecord> {
        let mut context = self.bind_session(None)?;
        let record = self.record_tool_message_with_sources_in(
            &mut context,
            content,
            tool_call_id,
            name,
            sources,
        )?;
        self.activate_context(&context);
        Ok(record)
    }

    /// Record a tool result through an already admitted session context.
    pub fn record_tool_message_in(
        &self,
        context: &mut SessionContext,
        content: &str,
        tool_call_id: &str,
        name: &str,
    ) -> Result<MessageRecord> {
        self.record_tool_message_with_sources_in(context, content, tool_call_id, name, &[])
    }

    /// Persist evidence on the same protocol record as its originating invocation.
    pub fn record_tool_message_with_sources_in(
        &self,
        context: &mut SessionContext,
        content: &str,
        tool_call_id: &str,
        name: &str,
        sources: &[piertanova_memory::search_graph::models::SourceEvidence],
    ) -> Result<MessageRecord> {
        self.require_session(context)?;
        let parent_id = context.leaf_id.clone();

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let msg_id = format!("msg_{}_{}", now, fastrand());
        let token_count = self.token_counter.estimate_text(content) + 8;

        let record = MessageRecord {
            id: msg_id.clone(),
            session_id: context.session_id.clone(),
            parent_message_id: parent_id,
            role: "tool".to_string(),
            content: Some(content.to_string()),
            name: Some(name.to_string()),
            tool_call_id: Some(tool_call_id.to_string()),
            tool_calls_json: None,
            sources_json: if sources.is_empty() {
                None
            } else {
                Some(serde_json::to_string(sources)?)
            },
            token_count,
            created_at: now,
        };

        self.metadata_store.add_session_message(&record)?;
        context.leaf_id = Some(msg_id);

        Ok(record)
    }

    fn require_session(&self, context: &SessionContext) -> Result<SessionRecord> {
        self.metadata_store
            .get_session(&context.session_id)?
            .ok_or_else(|| anyhow::anyhow!("Session '{}' no longer exists", context.session_id))
    }

    fn activate_context(&self, context: &SessionContext) {
        *self.active_session_id.lock().unwrap() = Some(context.session_id.clone());
        *self.active_leaf_id.lock().unwrap() = context.leaf_id.clone();
    }

    /// Advance the foreground continuation only when it still points at the
    /// stream's admitted session. A session switch or branch creation during
    /// streaming therefore cannot be redirected back by a late callback.
    pub fn activate_context_if_foreground(&self, context: &SessionContext) {
        if self.active_session_id() == Some(context.session_id.clone()) {
            *self.active_leaf_id.lock().unwrap() = context.leaf_id.clone();
        }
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
                sources_json: orig_msg.sources_json.clone(),
                token_count: orig_msg.token_count,
                created_at: orig_msg.created_at,
            };
            self.metadata_store.add_session_message(&forked_msg)?;
            prev_new_id = Some(new_msg_id);
        }

        *self.active_session_id.lock().unwrap() = Some(new_session_id.clone());
        *self.active_leaf_id.lock().unwrap() = prev_new_id;
        self.last_request_accounting
            .lock()
            .unwrap()
            .remove(&new_session_id);

        Ok(forked_session)
    }

    /// Assemble the active conversation context for model inference,
    /// triggering non-blocking background summarization if compaction threshold is reached.
    pub fn assemble_context(&self, tools_schema: Option<&Value>) -> Result<AssembledContext> {
        let context = self.bind_session(None)?;
        self.assemble_context_in(&context, tools_schema)
    }

    /// Assemble a request from a stream-owned session context. This method
    /// never consults or changes the foreground selection.
    pub fn assemble_context_in(
        &self,
        context: &SessionContext,
        tools_schema: Option<&Value>,
    ) -> Result<AssembledContext> {
        let session = self.require_session(context)?;
        let leaf_id = context.leaf_id.as_deref();

        let branch_messages = self
            .metadata_store
            .get_branch_messages(&session.id, leaf_id)?;

        let summaries = self.metadata_store.get_summaries(&session.id, None)?;
        let injected_mem = self.injected_memory.lock().unwrap().clone();
        let latest_user = branch_messages
            .iter()
            .rev()
            .find(|message| message.role == "user")
            .and_then(|message| message.content.as_deref())
            .unwrap_or_default();
        let explicit_memories =
            relevant_memories(&self.metadata_store, &context.session_id, latest_user)?;
        let environment = (self.environment_provider)();
        let system_prompt = refresh_host_environment_block(&self.system_prompt, &environment);

        let assembled = SlidingWindow::assemble_with_explicit_memories(AssemblyInput {
            system_prompt: &system_prompt,
            injected_memory: &injected_mem,
            summaries: &summaries,
            branch_messages: &branch_messages,
            budget: &self.budget,
            token_counter: &self.token_counter,
            tools_schema,
            session_id: &context.session_id,
            explicit_memories: &explicit_memories,
        })?;

        self.last_request_accounting
            .lock()
            .unwrap()
            .insert(context.session_id.clone(), assembled.accounting.clone());

        // If compaction is needed and messages are outside the window, spawn background consolidation
        if assembled.needs_compaction && !assembled.messages_to_compact.is_empty() {
            if let Err(error) = self.summarizer.clone().spawn_background_compaction(
                self.metadata_store.clone(),
                session.id.clone(),
                assembled.messages_to_compact.clone(),
            ) {
                warn!("Failed to start background compaction: {}", error);
            }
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
        let context = self.bind_session(None)?;
        self.get_context_stats_in(&context)
    }

    /// Publish accounting captured at the actual inference HTTP boundary.
    /// This is intentionally separate from assembly: tool turns can append
    /// messages after the initial window has already been built.
    pub fn record_request_accounting(
        &self,
        session_id: &str,
        accounting: ContextAccounting,
    ) -> Result<()> {
        self.require_session(&SessionContext {
            session_id: session_id.to_string(),
            leaf_id: None,
        })?;
        self.last_request_accounting
            .lock()
            .map_err(|_| anyhow::anyhow!("request accounting lock poisoned"))?
            .insert(session_id.to_string(), accounting);
        Ok(())
    }

    /// Return stats for a stream-owned session context rather than whichever
    /// session the user selected most recently.
    pub fn get_context_stats_in(&self, context: &SessionContext) -> Result<ContextStats> {
        let session = self.require_session(context)?;
        let leaf_id = context.leaf_id.as_deref();
        let branch = self
            .metadata_store
            .get_branch_messages(&session.id, leaf_id)?;
        let summaries = self.metadata_store.get_summaries(&session.id, None)?;

        let injected_guard = self.injected_memory.lock().unwrap();
        let injected_count = injected_guard.len();

        let accounting = self
            .last_request_accounting
            .lock()
            .unwrap()
            .get(&session.id)
            .cloned()
            .unwrap_or_default();

        Ok(ContextStats {
            session_id: session.id,
            session_title: session.title,
            is_summarizing: session.is_summarizing,
            total_context: self.budget.total_context,
            generation_reserve: self.budget.generation_reserve,
            total_branch_messages: branch.len(),
            included_history_messages: accounting.included_history_messages,
            request_accounted: accounting.assembled_tokens > 0,
            effective_generation_reserve: accounting.generation_reserve,
            request_framing_tokens: accounting.framing_tokens,
            request_input_tokens: accounting.assembled_tokens,
            request_total_tokens: accounting.request_total_tokens,
            request_fits_context: accounting.fits_context,
            system_tokens: accounting.system_tokens,
            tool_schema_tokens: accounting.tool_schema_tokens,
            skills_tokens: accounting.skills_tokens,
            convo_tokens: accounting.convo_tokens,
            summary_tokens: accounting.summary_tokens,
            injected_tokens: accounting.injected_tokens,
            explicit_memory_tokens: accounting.explicit_memory_tokens,
            explicit_memory_records: accounting.explicit_memory_records,
            assembled_tokens: accounting.assembled_tokens,
            injected_memory_chunks: if accounting.assembled_tokens > 0 {
                accounting.injected_memory_chunks
            } else {
                injected_count
            },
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
    use piertanova_memory::{MemoryProvenance, MemoryScope, MemoryUpdate, NewMemory};

    #[test]
    fn source_evidence_survives_reopen_and_branch_without_crossing_invocations() {
        let root = std::env::temp_dir().join(format!(
            "piertanova-source-history-{}-{}",
            std::process::id(),
            fastrand()
        ));
        let database = root.join("history.sqlite");
        let config = PiertanovaConfig::default();
        let source = |suffix: &str| piertanova_memory::SourceEvidence {
            source_id: format!("https://evidence.example/{suffix}"),
            url: format!("https://evidence.example/{suffix}"),
            title: suffix.into(),
            snippet: "Direct evidence".into(),
            domain: "evidence.example".into(),
            provider: "private fixture".into(),
            relevance_score: 1.0,
            rank_score: 1.0,
            domain_prior_score: 5.0,
            legacy_rating_count: 0,
            domain_preference: None,
            preference_available: true,
        };
        let (session_id, branch_id) = {
            let store = MetadataStore::open(&database).unwrap();
            let manager = ContextManager::new(store.clone(), &config);
            let session = manager.create_session(Some("Evidence"), None).unwrap();
            let mut context = manager.bind_session(Some(&session.id)).unwrap();
            manager
                .record_user_message_in(&mut context, "Find two sources")
                .unwrap();
            let calls: Vec<ToolCall> = serde_json::from_value(serde_json::json!([
                {"id":"source-a","type":"function","function":{"name":"search","arguments":"{\"query\":\"first\"}"}},
                {"id":"source-b","type":"function","function":{"name":"search","arguments":"{\"query\":\"second\"}"}}
            ])).unwrap();
            manager
                .record_assistant_message_in(&mut context, None, Some(&calls))
                .unwrap();
            manager
                .record_tool_message_with_sources_in(
                    &mut context,
                    "first output",
                    "source-a",
                    "search",
                    &[source("first")],
                )
                .unwrap();
            manager
                .record_tool_message_with_sources_in(
                    &mut context,
                    "second output",
                    "source-b",
                    "search",
                    &[source("second")],
                )
                .unwrap();
            let answer = manager
                .record_assistant_message_in(&mut context, Some("Answer [1] [2]"), None)
                .unwrap();
            manager.activate_context(&context);
            let branch = manager
                .branch_from_message(&answer.id, Some("Evidence branch"))
                .unwrap();
            (session.id, branch.id)
        };
        let reopened = MetadataStore::open(&database).unwrap();
        for id in [&session_id, &branch_id] {
            let messages = reopened.get_session_messages(id).unwrap();
            for (call_id, suffix) in [("source-a", "first"), ("source-b", "second")] {
                let record = messages
                    .iter()
                    .find(|record| record.tool_call_id.as_deref() == Some(call_id))
                    .unwrap();
                let sources: Vec<piertanova_memory::SourceEvidence> =
                    serde_json::from_str(record.sources_json.as_deref().unwrap()).unwrap();
                assert_eq!(sources, vec![source(suffix)]);
                assert_eq!(&record.session_id, id);
            }
            assert!(messages
                .iter()
                .filter(|record| record.role != "tool")
                .all(|record| record.sources_json.is_none()));
        }
        drop(reopened);
        std::fs::remove_dir_all(root).unwrap();
    }

    fn explicit_memory_message(
        messages: &[crate::engine::ChatMessage],
    ) -> Option<&crate::engine::ChatMessage> {
        messages.iter().find(|message| {
            message.role == crate::engine::MessageRole::User
                && message.name.as_deref() == Some(crate::context::EXPLICIT_MEMORY_MESSAGE_NAME)
        })
    }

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
        let ctx = manager.assemble_context(None).unwrap();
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
    fn explicit_memories_are_fresh_scoped_relevant_accounted_and_survive_restart() {
        let root = std::env::temp_dir().join(format!(
            "piertanova-m02-explicit-memory-{}-{}",
            std::process::id(),
            fastrand()
        ));
        let database = root.join("db").join("sessions.sqlite");
        let config = PiertanovaConfig {
            explicit_memory_token_cap: 256,
            ..PiertanovaConfig::default()
        };

        let current_session_id = {
            let store = MetadataStore::open(&database).unwrap();
            let manager = ContextManager::new(store.clone(), &config);
            let current = manager
                .create_session(Some("Memory scope B"), None)
                .unwrap();
            let other = store
                .create_session("memory-scope-a", None, "Other")
                .unwrap();
            manager
                .record_user_message("Which language should I use for project code?")
                .unwrap();

            for (key, text, scope) in [
                (
                    "language preference",
                    "I prefer Rust for project code.",
                    MemoryScope::Global,
                ),
                (
                    "project coding setup",
                    "This project uses Rust for code.",
                    MemoryScope::Session {
                        session_id: current.id.clone(),
                    },
                ),
                (
                    "other session setup",
                    "Another session uses Rust for code.",
                    MemoryScope::Session {
                        session_id: other.id,
                    },
                ),
                (
                    "favorite meal",
                    "I like pizza for dinner.",
                    MemoryScope::Global,
                ),
            ] {
                store
                    .remember_memory(NewMemory {
                        key: key.into(),
                        text: text.into(),
                        scope,
                        source_session_id: None,
                        source_message_id: None,
                        provenance: MemoryProvenance::ExplicitUser,
                    })
                    .unwrap();
            }
            current.id
        };

        let reopened = MetadataStore::open(&database).unwrap();
        let manager = ContextManager::new(reopened.clone(), &config);
        manager
            .create_session(Some("Preference after restart"), None)
            .unwrap();
        manager
            .record_user_message("Which language should I use for project code?")
            .unwrap();
        let new_session_context = manager.bind_session(None).unwrap();
        let new_session_assembly = manager
            .assemble_context_in(&new_session_context, None)
            .unwrap();
        let new_session_system = new_session_assembly.messages[0].content.as_deref().unwrap();
        let new_session_memory = explicit_memory_message(&new_session_assembly.messages)
            .and_then(|message| message.content.as_deref())
            .expect("confirmed memory is a separate attributed data message");
        assert!(!new_session_system.contains("I prefer Rust for project code."));
        assert!(new_session_memory.contains("I prefer Rust for project code."));
        assert!(!new_session_memory.contains("This project uses Rust for code."));
        assert_eq!(new_session_assembly.accounting.explicit_memory_records, 1);

        manager.switch_session(&current_session_id).unwrap();
        let context = manager.bind_session(Some(&current_session_id)).unwrap();
        let assembled = manager.assemble_context_in(&context, None).unwrap();
        let system = assembled.messages[0].content.as_deref().unwrap();
        let memory_message = explicit_memory_message(&assembled.messages)
            .expect("scoped memory is present as a separate message");
        assert!(!system.contains("I prefer Rust for project code."));
        assert!(!system.contains("This project uses Rust for code."));
        assert_eq!(memory_message.role, crate::engine::MessageRole::User);
        assert_eq!(
            memory_message.name.as_deref(),
            Some(crate::context::EXPLICIT_MEMORY_MESSAGE_NAME)
        );
        let memory_text = memory_message.content.as_deref().unwrap();
        assert!(memory_text.contains("I prefer Rust for project code."));
        assert!(memory_text.contains("This project uses Rust for code."));
        assert!(!memory_text.contains("Another session uses Rust for code."));
        assert!(!memory_text.contains("I like pizza for dinner."));
        assert_eq!(assembled.accounting.included_history_messages, 1);
        assert!(assembled.accounting.explicit_memory_tokens > 0);
        assert_eq!(assembled.accounting.explicit_memory_records, 2);
        assert!(assembled.accounting.explicit_memory_tokens <= config.explicit_memory_token_cap);
        assert!(assembled.accounting.fits_context);
        assert!(assembled.accounting.request_total_tokens <= assembled.accounting.total_context);
        assert_eq!(
            assembled.accounting.assembled_tokens,
            assembled.accounting.system_tokens
                + assembled.accounting.tool_schema_tokens
                + assembled.accounting.skills_tokens
                + assembled.accounting.convo_tokens
                + assembled.accounting.summary_tokens
                + assembled.accounting.injected_tokens
                + assembled.accounting.explicit_memory_tokens
                + assembled.accounting.framing_tokens
        );
        let stats = manager.get_context_stats_in(&context).unwrap();
        assert_eq!(stats.explicit_memory_records, 2);
        assert_eq!(
            stats.explicit_memory_tokens,
            assembled.accounting.explicit_memory_tokens
        );

        let global = reopened
            .list_memories(piertanova_memory::MemoryFilter {
                scope: Some(MemoryScope::Global),
                ..Default::default()
            })
            .unwrap()
            .into_iter()
            .find(|record| record.key.as_deref() == Some("language preference"))
            .unwrap();
        reopened
            .update_memory(
                &global.id,
                MemoryUpdate {
                    scope: MemoryScope::Global,
                    key: "language preference".into(),
                    text: "I now use Go for project code.".into(),
                },
            )
            .unwrap();
        let updated = manager.assemble_context_in(&context, None).unwrap();
        let updated_system = updated.messages[0].content.as_deref().unwrap();
        let updated_memory = explicit_memory_message(&updated.messages)
            .and_then(|message| message.content.as_deref())
            .expect("updated memory is refreshed into the separate message");
        assert!(!updated_system.contains("I now use Go for project code."));
        assert!(updated_memory.contains("I now use Go for project code."));
        assert!(!updated_memory.contains("I prefer Rust for project code."));

        reopened
            .forget_memory(&global.id, MemoryScope::Global)
            .unwrap();
        let forgotten = manager.assemble_context_in(&context, None).unwrap();
        let forgotten_system = forgotten.messages[0].content.as_deref().unwrap();
        let forgotten_memory = explicit_memory_message(&forgotten.messages)
            .and_then(|message| message.content.as_deref())
            .expect("remaining session memory stays separately attributed");
        assert!(!forgotten_system.contains("I now use Go for project code."));
        assert!(forgotten_memory.contains("This project uses Rust for code."));
        assert!(!forgotten_memory.contains("I now use Go for project code."));
        assert_eq!(forgotten.accounting.explicit_memory_records, 1);

        let scoped_record = reopened
            .list_memories(piertanova_memory::MemoryFilter {
                scope: Some(MemoryScope::Session {
                    session_id: current_session_id.clone(),
                }),
                ..Default::default()
            })
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        reopened
            .forget_memory(
                &scoped_record.id,
                MemoryScope::Session {
                    session_id: current_session_id,
                },
            )
            .unwrap();
        let cleared = manager.assemble_context_in(&context, None).unwrap();
        assert_eq!(cleared.accounting.explicit_memory_records, 0);
        assert_eq!(cleared.accounting.explicit_memory_tokens, 0);
        assert!(explicit_memory_message(&cleared.messages).is_none());
        drop(context);
        drop(manager);
        drop(reopened);
        let _ = std::fs::remove_dir_all(root);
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
        let assembled = manager.assemble_context(None).unwrap();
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
    fn stream_context_survives_switch_and_branch_then_reloads_from_sqlite() {
        let root = std::env::temp_dir().join(format!(
            "piertanova-c02-context-{}-{}",
            std::process::id(),
            fastrand()
        ));
        let database = root.join("db").join("sessions.sqlite");
        let (session_a, session_b, assistant_a) = {
            let store = MetadataStore::open(&database).unwrap();
            let manager = ContextManager::new(store.clone(), &PiertanovaConfig::default());
            let session_a = manager.create_session(Some("Stream A"), None).unwrap();
            let mut stream_a = manager.bind_session(Some(&session_a.id)).unwrap();
            let user_a = manager
                .record_user_message_in(&mut stream_a, "belongs to A")
                .unwrap();
            manager.assemble_context_in(&stream_a, None).unwrap();

            let session_b = manager.create_session(Some("Stream B"), None).unwrap();
            let user_b = manager.record_user_message("belongs to B").unwrap();
            let _branch_b = manager
                .branch_from_message(&user_b.id, Some("B branch"))
                .unwrap();
            assert!(
                manager
                    .get_context_stats_in(&stream_a)
                    .unwrap()
                    .request_accounted
            );

            let assistant_a = manager
                .record_assistant_message_in(&mut stream_a, Some("A response"), None)
                .unwrap();
            assert_eq!(user_a.session_id, session_a.id);
            assert_eq!(assistant_a.session_id, session_a.id);
            assert_eq!(assistant_a.parent_message_id, Some(user_a.id));
            (session_a, session_b, assistant_a)
        };

        let reopened = MetadataStore::open(&database).unwrap();
        let messages_a = reopened.get_session_messages(&session_a.id).unwrap();
        let messages_b = reopened.get_session_messages(&session_b.id).unwrap();
        assert!(messages_a.iter().any(|message| {
            message.id == assistant_a.id && message.content.as_deref() == Some("A response")
        }));
        assert!(messages_a
            .iter()
            .all(|message| message.content.as_deref() != Some("belongs to B")));
        assert!(messages_b
            .iter()
            .any(|message| message.content.as_deref() == Some("belongs to B")));

        drop(reopened);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn persisted_tool_turn_keeps_grouped_calls_and_optional_continuation() {
        let root = std::env::temp_dir().join(format!(
            "piertanova-c02-tool-group-{}-{}",
            std::process::id(),
            fastrand()
        ));
        let database = root.join("db").join("sessions.sqlite");
        let (session_id, final_leaf) = {
            let store = MetadataStore::open(&database).unwrap();
            let manager = ContextManager::new(store.clone(), &PiertanovaConfig::default());
            let session = manager.create_session(Some("Tool group"), None).unwrap();
            let mut context = manager.bind_session(None).unwrap();
            manager
                .record_user_message_in(&mut context, "run two tools")
                .unwrap();
            manager.activate_context_if_foreground(&context);
            let calls = vec![
                ToolCall {
                    id: "call_a".into(),
                    call_type: "function".into(),
                    function: crate::engine::FunctionCall {
                        name: "first_tool".into(),
                        arguments: "{}".into(),
                    },
                },
                ToolCall {
                    id: "call_b".into(),
                    call_type: "function".into(),
                    function: crate::engine::FunctionCall {
                        name: "second_tool".into(),
                        arguments: "{\"approved\":false}".into(),
                    },
                },
            ];
            manager
                .record_assistant_message_in(&mut context, None, Some(&calls))
                .unwrap();
            manager
                .record_tool_message_in(&mut context, "first result", "call_a", "first_tool")
                .unwrap();
            manager
                .record_tool_message_in(
                    &mut context,
                    "Tool execution was rejected by the user.",
                    "call_b",
                    "second_tool",
                )
                .unwrap();
            manager
                .record_assistant_message_in(&mut context, Some("combined answer"), None)
                .unwrap();
            manager.activate_context_if_foreground(&context);
            (session.id, context.leaf_id().unwrap().to_string())
        };

        let reopened = MetadataStore::open(&database).unwrap();
        let messages = reopened.get_session_messages(&session_id).unwrap();
        let assistant_group = messages
            .iter()
            .find(|message| message.tool_calls_json.is_some())
            .expect("grouped assistant envelope persisted");
        let calls: Vec<ToolCall> =
            serde_json::from_str(assistant_group.tool_calls_json.as_deref().unwrap()).unwrap();
        assert_eq!(calls.len(), 2);
        let tool_messages: Vec<_> = messages
            .iter()
            .filter(|message| message.role == "tool")
            .collect();
        assert_eq!(tool_messages.len(), 2);
        assert_eq!(tool_messages[0].tool_call_id.as_deref(), Some("call_a"));
        assert_eq!(tool_messages[1].tool_call_id.as_deref(), Some("call_b"));
        assert_eq!(messages.last().unwrap().id, final_leaf);

        let reopened_manager = ContextManager::new(reopened.clone(), &PiertanovaConfig::default());
        reopened_manager.switch_session(&session_id).unwrap();
        let follow_up = reopened_manager
            .record_user_message("continue from the saved tool turn")
            .unwrap();
        assert_eq!(
            follow_up.parent_message_id.as_deref(),
            Some(final_leaf.as_str())
        );

        drop(reopened);
        let _ = std::fs::remove_dir_all(root);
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
                sources_json: None,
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
                sources_json: None,
                token_count: 8,
                created_at: 2,
            })
            .unwrap();

        manager.switch_session(&session.id).unwrap();
        let assembled = manager.assemble_context(None).unwrap();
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

        let ctx = manager.assemble_context(None).unwrap();
        let sys_msg = ctx.messages.first().expect("system message exists");
        let content = sys_msg.content.as_deref().unwrap_or_default();

        assert!(content.contains("<host_environment>"));
        assert!(content.contains("<tool_calling_guidance>"));
        assert!(content.contains("schedule_task"));
        assert!(content.contains("list_scheduled_tasks"));
        assert!(content.contains("cancel_scheduled_task"));
    }

    #[test]
    fn transient_environment_refreshes_each_assembly_without_persisting_or_misaccounting() {
        let store = MetadataStore::open_in_memory().unwrap();
        let config = PiertanovaConfig::default();
        let mut manager = ContextManager::new(store.clone(), &config);
        let session = manager.create_session(Some("Environment"), None).unwrap();
        manager
            .record_user_message("Keep the original prompt")
            .unwrap();
        let history_before = store.get_session_messages(&session.id).unwrap();
        let clock_values = Arc::new(Mutex::new(std::collections::VecDeque::from([
            crate::config::HostEnvironment {
                local_datetime: "2026-09-26 23:59:58".into(),
                timezone_name: "Europe/Istanbul".into(),
                utc_offset: "+03:00".into(),
                operating_system: "windows".into(),
                architecture: "x86_64".into(),
                workspace: "C:\\work\\project".into(),
            },
            crate::config::HostEnvironment {
                local_datetime: "2026-09-27 00:01:02".into(),
                timezone_name: "UTC".into(),
                utc_offset: "+00:00".into(),
                operating_system: "windows".into(),
                architecture: "x86_64".into(),
                workspace: "C:\\work\\project".into(),
            },
        ])));
        let values = clock_values.clone();
        manager.environment_provider =
            Arc::new(move || values.lock().unwrap().pop_front().unwrap());

        let first = manager.assemble_context(None).unwrap();
        let second = manager.assemble_context(None).unwrap();
        let first_system = first.messages[0].content.as_deref().unwrap();
        let second_system = second.messages[0].content.as_deref().unwrap();

        assert_eq!(first_system.matches("<host_environment>").count(), 1);
        assert_eq!(second_system.matches("<host_environment>").count(), 1);
        assert!(first_system.contains("2026-09-26 23:59:58"));
        assert!(first_system.contains("Europe/Istanbul (UTC offset +03:00)"));
        assert!(second_system.contains("2026-09-27 00:01:02"));
        assert!(second_system.contains("UTC (UTC offset +00:00)"));
        assert!(second_system.contains("C:\\work\\project"));
        assert!(!second_system.contains("User Home"));
        assert!(!second_system.contains("User Desktop"));
        assert_eq!(
            second.accounting.system_tokens,
            manager.token_counter.estimate_message(&second.messages[0]),
            "system accounting includes the exact current environment block"
        );

        let history_after = store.get_session_messages(&session.id).unwrap();
        assert_eq!(history_after, history_before);
        assert_eq!(
            history_after.len(),
            1,
            "environment is not persisted as a user message"
        );
        assert_eq!(
            history_after[0].content.as_deref(),
            Some("Keep the original prompt")
        );
        assert_eq!(
            first.accounting.system_tokens,
            manager.token_counter.estimate_message(&first.messages[0])
        );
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

        manager.assemble_context(None).unwrap();
        let stats = manager.get_context_stats().unwrap();
        assert!(stats.system_tokens > 0, "system_tokens must be positive");
        assert!(stats.convo_tokens > 0, "convo_tokens must be positive");
        assert_eq!(
            stats.assembled_tokens,
            stats.system_tokens
                + stats.tool_schema_tokens
                + stats.skills_tokens
                + stats.convo_tokens
                + stats.summary_tokens
                + stats.injected_tokens
                + stats.explicit_memory_tokens
                + stats.request_framing_tokens,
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
        let skill_call = [ToolCall {
            id: "call_1".to_string(),
            call_type: "function".to_string(),
            function: crate::engine::FunctionCall {
                name: "read_skills".to_string(),
                arguments: "{}".to_string(),
            },
        }];
        manager
            .record_assistant_message(None, Some(&skill_call))
            .unwrap();
        manager
            .record_tool_message("Loaded skill instructions", "call_1", "read_skills")
            .unwrap();
        manager.assemble_context(None).unwrap();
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
        assert!(
            stats.convo_tokens > 0,
            "the complete skill-call envelope is conversation history"
        );
        assert_eq!(
            stats.assembled_tokens,
            stats.system_tokens
                + stats.tool_schema_tokens
                + stats.skills_tokens
                + stats.convo_tokens
                + stats.summary_tokens
                + stats.injected_tokens
                + stats.explicit_memory_tokens
                + stats.request_framing_tokens
        );
    }

    #[tokio::test]
    async fn request_accounting_uses_exact_schema_and_sent_history_window() {
        let store = MetadataStore::open_in_memory().unwrap();
        let config = PiertanovaConfig {
            context_length: 4096,
            max_tokens: 512,
            ..PiertanovaConfig::default()
        };
        let manager = ContextManager::new(store, &config);

        manager
            .create_session(Some("Request Accounting"), None)
            .unwrap();
        for index in 0..24 {
            manager
                .record_user_message(&format!("user turn {index}: {}", "context ".repeat(24)))
                .unwrap();
            manager
                .record_assistant_message(
                    Some(&format!(
                        "assistant turn {index}: {}",
                        "response ".repeat(24)
                    )),
                    None,
                )
                .unwrap();
        }

        let small_schema = serde_json::json!([
            { "type": "function", "function": {
                "name": "small_tool", "description": "small", "parameters": {}
            }}
        ]);
        let large_schema = serde_json::json!([
            { "type": "function", "function": {
                "name": "small_tool", "description": "small", "parameters": {}
            }},
            { "type": "function", "function": {
                "name": "large_mcp_tool", "description": "large", "parameters": {
                    "type": "object", "properties": {
                        "payload": { "type": "string", "description": "{}".repeat(80) }
                    }
                }
            }}
        ]);

        let small = manager.assemble_context(Some(&small_schema)).unwrap();
        assert!(small.accounting.tool_schema_tokens > 0);
        assert!(small.accounting.included_history_messages < 48);
        assert_eq!(
            small.accounting.assembled_tokens, small.total_tokens,
            "accounting must describe the actual assembled request"
        );

        let large = manager.assemble_context(Some(&large_schema)).unwrap();
        assert!(large.accounting.tool_schema_tokens > small.accounting.tool_schema_tokens);
        assert!(
            large.accounting.included_history_messages
                <= small.accounting.included_history_messages
        );
    }

    #[test]
    fn restore_reset_clears_process_local_session_memory_and_accounting() {
        let store = MetadataStore::open_in_memory().unwrap();
        let config = PiertanovaConfig::default();
        let manager = ContextManager::new(store, &config);
        let session = manager
            .create_session(Some("before restore"), None)
            .unwrap();
        manager
            .record_user_message("previous imported-state prompt")
            .unwrap();
        manager.inject_knowledge(InjectedChunk {
            id: "restore-reset".into(),
            source_path: "private-source.txt".into(),
            content: "stale pinned reference".into(),
            score: 0.9,
            pinned: true,
        });
        manager.assemble_context(None).unwrap();
        assert_eq!(
            manager.active_session_id().as_deref(),
            Some(session.id.as_str())
        );
        assert!(manager.get_context_stats().unwrap().injected_memory_chunks > 0);

        manager.reset_after_restore();

        assert_eq!(manager.active_session_id(), None);
        assert_eq!(manager.get_active_leaf(), None);
        let stats = manager.get_context_stats().unwrap();
        assert_eq!(stats.injected_memory_chunks, 0);
        assert_eq!(stats.assembled_tokens, 0);
    }
}
