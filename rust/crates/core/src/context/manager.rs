use crate::config::{refresh_host_environment_block, HostEnvironmentProvider, PivonConfig};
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
use pivon_memory::{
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
    /// The configuration whose chat model decides which attachments are
    /// sent as media.
    model_config: PivonConfig,
}

impl ContextManager {
    /// Access the shared metadata store for API read operations.
    pub fn metadata_store(&self) -> &MetadataStore {
        &self.metadata_store
    }

    /// Initialize the ContextManager with SQLite storage and configuration.
    pub fn new(metadata_store: MetadataStore, config: &PivonConfig) -> Self {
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
        config: &PivonConfig,
        token_counter: TokenCounter,
        summarizer: Arc<HierarchicalSummarizer>,
    ) -> Self {
        if let Err(error) = metadata_store.recover_stale_summarization_flags() {
            warn!("Failed to recover stale summarization flags: {}", error);
        }
        // The harness owns skill discovery and keeps only metadata in its
        // registry. Full skill documents are loaded by read_skills on demand.
        // Configured roots derived exactly as pivon-tools'
        // configured_skill_search_dirs (tools/src/lib.rs): home skills first,
        // then the PathPolicy workspace locations; None (no confinement
        // policy) keeps skills.rs's cwd-independent home-only fallback.
        let skill_roots = config.effective_path_policy().map(|policy| {
            let root = policy.root().to_path_buf();
            let mut dirs = vec![root.join(".agents").join("skills"), root.join(".skills")];
            if let Some(home) = dirs::home_dir() {
                dirs.insert(0, home.join(".agents").join("skills"));
            }
            dirs
        });
        pivon_tools::skills::refresh_skill_storage(skill_roots.as_deref());
        let budget = ContextBudget::from_config(config);

        let env_config = config.clone();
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
            environment_provider: Arc::new(move || env_config.host_environment()),
            model_config: config.clone(),
        }
    }

    /// Create a new session optionally scoped to a project and set it as active.
    pub fn create_session(
        &self,
        title: Option<&str>,
        parent_session_id: Option<&str>,
        project_id: Option<&str>,
    ) -> Result<SessionRecord> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let sequence = SESSION_COUNTER.fetch_add(1, Ordering::Relaxed);
        let session_id = format!("sess_{}_{}", now, sequence);
        let session_title = title.unwrap_or("New conversation");

        let record = self.metadata_store.create_session(
            &session_id,
            parent_session_id,
            session_title,
            project_id,
        )?;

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
            self.create_session(Some("Default Session"), None, None)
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
            Some(id) => {
                let is_same_active = self.active_session_id.lock().unwrap().as_deref() == Some(id);
                let current_leaf = if is_same_active {
                    self.active_leaf_id.lock().unwrap().clone()
                } else {
                    None
                };
                match current_leaf {
                    Some(leaf) => Some(leaf),
                    None => self
                        .metadata_store
                        .get_branch_messages(&session.id, None)?
                        .last()
                        .map(|message| message.id.clone()),
                }
            }
            None => self.active_leaf_id.lock().unwrap().clone(),
        };

        Ok(SessionContext {
            session_id: session.id,
            leaf_id,
        })
    }

    /// Replace the user-editable system prompt without rebuilding persistence.
    pub fn update_system_prompt(&mut self, config: &PivonConfig) {
        self.system_prompt = config.build_grounded_system_prompt();
        self.budget = ContextBudget::from_config(config);
        let env_config = config.clone();
        self.environment_provider = Arc::new(move || env_config.host_environment());
        self.model_config = config.clone();
    }

    /// Retrieve active session ID.
    pub fn active_session_id(&self) -> Option<String> {
        self.active_session_id.lock().unwrap().clone()
    }

    /// Retrieve active leaf message ID.
    pub fn get_active_leaf(&self) -> Option<String> {
        self.active_leaf_id.lock().unwrap().clone()
    }

    /// Switch to `session_id` and point the active branch leaf at `leaf_id`.
    pub fn set_active_leaf(&self, session_id: &str, leaf_id: Option<String>) -> Result<()> {
        let _ = self.switch_session(session_id)?;
        if let Some(ref target) = leaf_id {
            let branch = self
                .metadata_store
                .get_branch_messages(session_id, Some(target.as_str()))?;
            if !branch.iter().any(|m| m.id == *target) {
                anyhow::bail!("Message '{}' not found in session '{}'", target, session_id);
            }
        }
        *self.active_leaf_id.lock().unwrap() = leaf_id;
        Ok(())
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
        self.record_user_message_with_attachments_in(context, content, &[])
    }

    /// Record a user message with stored attachments (references only; the
    /// files are already in the attachment store).
    pub fn record_user_message_with_attachments_in(
        &self,
        context: &mut SessionContext,
        content: &str,
        attachments: &[crate::attachments::MessageAttachment],
    ) -> Result<MessageRecord> {
        let token_count = self.token_counter.estimate_text(content) + 4;
        let record = self.insert_message_in(
            context,
            "user",
            Some(content.to_string()),
            token_count,
            |rec| {
                rec.attachments_json =
                    crate::attachments::MessageAttachment::list_to_json(attachments);
            },
        )?;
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
        self.insert_message_in(
            context,
            "assistant",
            content.map(str::to_string),
            token_count,
            |rec| {
                rec.tool_calls_json = tool_calls_json;
            },
        )
    }

    /// Record a tool execution output to the active session tree.
    #[cfg(test)]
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
    pub fn record_tool_message_in(
        &self,
        context: &mut SessionContext,
        content: &str,
        tool_call_id: &str,
        name: &str,
    ) -> Result<MessageRecord> {
        self.record_tool_message_with_outcome_in(
            context,
            content,
            tool_call_id,
            name,
            &[],
            pivon_memory::ToolOutcomeStatus::Unverified,
        )
    }

    /// Persist evidence on the same protocol record as its originating invocation.
    pub fn record_tool_message_with_sources_in(
        &self,
        context: &mut SessionContext,
        content: &str,
        tool_call_id: &str,
        name: &str,
        sources: &[pivon_memory::SourceEvidence],
    ) -> Result<MessageRecord> {
        self.record_tool_message_with_outcome_in(
            context,
            content,
            tool_call_id,
            name,
            sources,
            pivon_memory::ToolOutcomeStatus::Unverified,
        )
    }

    /// Persist evidence and a structured durable outcome on the same protocol
    /// record as its originating invocation.
    pub fn record_tool_message_with_outcome_in(
        &self,
        context: &mut SessionContext,
        content: &str,
        tool_call_id: &str,
        name: &str,
        sources: &[pivon_memory::SourceEvidence],
        outcome: pivon_memory::ToolOutcomeStatus,
    ) -> Result<MessageRecord> {
        let sources_json = if sources.is_empty() {
            None
        } else {
            Some(serde_json::to_string(sources)?)
        };
        let token_count = self.token_counter.estimate_text(content) + 8;
        self.insert_message_in(
            context,
            "tool",
            Some(content.to_string()),
            token_count,
            |rec| {
                rec.name = Some(name.to_string());
                rec.tool_call_id = Some(tool_call_id.to_string());
                rec.sources_json = sources_json;
                rec.tool_outcome = Some(outcome);
            },
        )
    }

    fn insert_message_in(
        &self,
        context: &mut SessionContext,
        role: &str,
        content: Option<String>,
        token_count: usize,
        configure: impl FnOnce(&mut MessageRecord),
    ) -> Result<MessageRecord> {
        self.require_session(context)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let msg_id = format!("msg_{}_{}", now, uuid::Uuid::new_v4().simple());
        let mut record = MessageRecord {
            id: msg_id.clone(),
            session_id: context.session_id.clone(),
            parent_message_id: context.leaf_id.clone(),
            role: role.to_string(),
            content,
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            scrubbed: false,
            token_count,
            created_at: now,
        };
        configure(&mut record);
        self.metadata_store.add_session_message(&record)?;
        index_record_episodic(&self.metadata_store, &record);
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

        let sequence = SESSION_COUNTER.fetch_add(1, Ordering::Relaxed);
        let new_session_id = format!("sess_{}_{}_fork", now, sequence);
        let title = new_title.unwrap_or("Forked Conversation");

        let forked_session = self.metadata_store.create_session(
            &new_session_id,
            Some(&session.id),
            title,
            session.project_id.as_deref(),
        )?;

        // Duplicate ancestral branch messages into the new session
        let mut prev_new_id: Option<String> = None;
        for orig_msg in &branch_msgs {
            let new_msg_id = format!("msg_fork_{}_{}", now, uuid::Uuid::new_v4().simple());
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
                attachments_json: orig_msg.attachments_json.clone(),
                tool_outcome: orig_msg.tool_outcome,
                scrubbed: orig_msg.scrubbed,
                token_count: orig_msg.token_count,
                created_at: orig_msg.created_at,
            };
            self.metadata_store.add_session_message(&forked_msg)?;
            index_record_episodic(&self.metadata_store, &forked_msg);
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
        self.assemble_context_with_counter(context, tools_schema, &self.token_counter)
    }

    /// Reuse the submission's measured schema cost through tool follow-ups.
    pub fn assemble_context_with_counter(
        &self,
        context: &SessionContext,
        tools_schema: Option<&Value>,
        token_counter: &TokenCounter,
    ) -> Result<AssembledContext> {
        self.assemble_submission(context, tools_schema, token_counter, false)
    }

    /// Budget the chosen prompt before selecting history and recalled memories.
    pub fn assemble_submission(
        &self,
        context: &SessionContext,
        tools_schema: Option<&Value>,
        token_counter: &TokenCounter,
        answer_only: bool,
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
        let project_root = match session.project_id.as_deref() {
            Some(project_id) => self
                .metadata_store
                .get_project(project_id)?
                .map(|project| project.root_path),
            None => None,
        };
        let explicit_memories = relevant_memories(
            &self.metadata_store,
            &context.session_id,
            project_root.as_deref(),
            latest_user,
        )?;
        let system_prompt = if answer_only {
            self.model_config.direct_answer_prompt()
        } else {
            refresh_host_environment_block(&self.system_prompt, &(self.environment_provider)())
        };

        // A measured window belongs to a single submission with a fixed
        // thinking level. Keep its full active reserve instead of reserving
        // another preset's ceiling. The engine rechecks each final payload.
        let mut budget = self.budget.clone();
        if let Some(measured) = token_counter.measurement(tools_schema) {
            budget.generation_reserve = measured.reserve;
        }
        let assembled = SlidingWindow::assemble_with_explicit_memories(AssemblyInput {
            system_prompt: &system_prompt,
            injected_memory: &injected_mem,
            summaries: &summaries,
            branch_messages: &branch_messages,
            budget: &budget,
            token_counter,
            tools_schema,
            session_id: &context.session_id,
            project_root: project_root.as_deref(),
            explicit_memories: &explicit_memories,
            model_input: &crate::attachments::model_input(&self.model_config),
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
            // The tokenizer returns one total. Attribute the residual to
            // schemas for display while preserving raw estimates in metrics.
            tool_schema_tokens: accounting.assembled_tokens.saturating_sub(
                accounting.estimated_input_tokens.saturating_sub(accounting.tool_schema_tokens),
            ),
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

/// Best-effort episodic archival for user/assistant turns into SQLite FTS5 +
/// MiniLM vector index (when the shared ONNX MiniLM embedder is loaded).
fn index_record_episodic(store: &MetadataStore, record: &MessageRecord) {
    if !matches!(record.role.as_str(), "user" | "assistant") {
        return;
    }
    let Some(content) = record
        .content
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    else {
        return;
    };
    let embedder = crate::minilm::active_embedder();
    let emb = embedder
        .as_ref()
        .and_then(|e| e.embed_text_sync(content).ok());
    let embedding_model_id = embedder.as_ref().map(|e| e.embedding_model_id());
    let _ = store.index_episodic_turn(
        record,
        emb.as_deref().zip(embedding_model_id.as_deref()),
    );
}

#[cfg(test)]
mod tests;
