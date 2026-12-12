use crate::context::token_counter::TokenCounter;
use crate::runtime::RuntimeCoordinator;
use anyhow::Result;
use pivon_memory::{MessageRecord, MetadataStore, SummaryRecord};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tracing::{debug, error, info, warn};

static NEXT_SUMMARY_ATTEMPT: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq)]
struct SummaryOutput {
    text: String,
    method: &'static str,
    degraded: bool,
    failure_reason: Option<String>,
}

/// Hierarchical conversation summarizer for Level 1 blocks and Level 2 sessions.
#[derive(Clone)]
pub struct HierarchicalSummarizer {
    token_counter: TokenCounter,
    fallback_server_host: String,
    fallback_server_port: u16,
    fallback_model_name: String,
    runtime: Option<Arc<RuntimeCoordinator>>,
    claims: Arc<Mutex<HashMap<String, u64>>>,
    #[cfg(test)]
    test_client: Option<reqwest::Client>,
}

impl HierarchicalSummarizer {
    /// Create an isolated summarizer. Production callers should use `with_runtime`.
    pub fn new(
        token_counter: TokenCounter,
        server_host: impl Into<String>,
        server_port: u16,
        model_name: impl Into<String>,
    ) -> Self {
        Self {
            token_counter,
            fallback_server_host: server_host.into(),
            fallback_server_port: server_port,
            fallback_model_name: model_name.into(),
            runtime: None,
            claims: Arc::new(Mutex::new(HashMap::new())),
            #[cfg(test)]
            test_client: None,
        }
    }

    /// Create a production summarizer that uses the current configured runtime.
    pub fn with_runtime(token_counter: TokenCounter, runtime: Arc<RuntimeCoordinator>) -> Self {
        let lease = runtime.services();
        let config = lease.config().clone();
        let mut summarizer = Self::new(
            token_counter,
            config.server_host,
            config.server_port,
            config.model_file,
        );
        summarizer.runtime = Some(runtime);
        summarizer
    }

    #[cfg(test)]
    fn with_test_client(mut self, client: reqwest::Client) -> Self {
        self.test_client = Some(client);
        self
    }

    pub async fn summarize_block(&self, messages: &[MessageRecord]) -> Result<String> {
        Ok(self.summarize_block_with_provenance(messages).await?.text)
    }

    async fn summarize_block_with_provenance(
        &self,
        messages: &[MessageRecord],
    ) -> Result<SummaryOutput> {
        if messages.is_empty() {
            return Ok(SummaryOutput {
                text: String::new(),
                method: "extractive",
                degraded: true,
                failure_reason: Some("no messages were available to summarize".to_string()),
            });
        }

        let mut transcript = String::new();
        for msg in messages {
            let role_name = match msg.role.as_str() {
                "user" => "User",
                "assistant" => "Assistant",
                "tool" => "Tool Output",
                "system" => "System",
                _ => &msg.role,
            };
            let content_preview = msg.content.as_deref().unwrap_or("[No content]");
            let truncated_preview = truncate_at_char_boundary(content_preview, 600);
            let suffix = if truncated_preview.len() < content_preview.len() {
                "..."
            } else {
                ""
            };
            transcript.push_str(&format!("{}: {}{}\n", role_name, truncated_preview, suffix));
        }

        let prompt = format!(
            "Distill the following dialogue turns into a concise factual summary (bullet points) highlighting the user goals, actions taken, tools used, and key decisions:\n\n{}\n\nSummary:",
            transcript
        );
        match self.call_llm_summary(&prompt).await {
            Ok(summary) if !summary.trim().is_empty() => Ok(SummaryOutput {
                text: summary.trim().to_string(),
                method: "llm",
                degraded: false,
                failure_reason: None,
            }),
            Ok(_) => Ok(Self::degraded_block_output(
                messages,
                "model returned an empty summary",
            )),
            Err(error) => {
                debug!(
                    "LLM summarization failed ({}), using extractive fallback",
                    error
                );
                Ok(Self::degraded_block_output(
                    messages,
                    format!("model summarization failed: {error:#}"),
                ))
            }
        }
    }

    async fn summarize_session_with_provenance(
        &self,
        level1_summaries: &[SummaryRecord],
    ) -> Result<SummaryOutput> {
        if level1_summaries.is_empty() {
            return Ok(SummaryOutput {
                text: String::new(),
                method: "extractive",
                degraded: true,
                failure_reason: Some(
                    "no block summaries were available to consolidate".to_string(),
                ),
            });
        }
        let mut blocks_text = String::new();
        for (i, sum) in level1_summaries.iter().enumerate() {
            blocks_text.push_str(&format!(
                "Section {}:\n{}\n\n",
                i + 1,
                sum.summary_text.trim()
            ));
        }
        let prompt = format!(
            "Consolidate these section summaries into a single executive synopsis (1-2 paragraphs) of the whole session. Later sections supersede earlier sections whenever decisions, plans, or facts are updated or corrected:\n\n{}\n\nExecutive Synopsis:",
            blocks_text
        );
        match self.call_llm_summary(&prompt).await {
            Ok(summary) if !summary.trim().is_empty() => Ok(SummaryOutput {
                text: summary.trim().to_string(),
                method: "llm",
                degraded: false,
                failure_reason: None,
            }),
            Ok(_) => Ok(Self::degraded_session_output(
                level1_summaries,
                "model returned an empty summary",
            )),
            Err(error) => {
                debug!(
                    "LLM Level 2 summarization failed ({}), using extractive fallback",
                    error
                );
                Ok(Self::degraded_session_output(
                    level1_summaries,
                    format!("model summarization failed: {error:#}"),
                ))
            }
        }
    }

    /// Hold both the current runtime owner and inference admission across HTTP I/O.
    async fn call_llm_summary(&self, prompt: &str) -> Result<String> {
        let runtime_lease = self.runtime.as_ref().map(|runtime| runtime.services());
        let (
            server_host,
            server_port,
            engine_kind,
            model_name,
            context_length,
            max_tokens,
            chat_template_kwargs,
        ) = runtime_lease
            .as_ref()
            .map(|lease| {
                (
                    lease.config().server_host.clone(),
                    lease.config().server_port,
                    lease.config().engine.kind,
                    lease.config().model_file.clone(),
                    lease.config().context_length,
                    lease.config().max_tokens,
                    lease.config().internal_task_template_kwargs(),
                )
            })
            .unwrap_or_else(|| {
                (
                    self.fallback_server_host.clone(),
                    self.fallback_server_port,
                    crate::engines::EngineKind::LlamaCpp,
                    self.fallback_model_name.clone(),
                    16_384,
                    4_096,
                    serde_json::json!({ "enable_thinking": false }),
                )
            });

        if let Some(lease) = runtime_lease.as_ref() {
            lease.config().validate_offline_endpoints()?;
        } else if !crate::engine::is_loopback_host(&server_host)
            && !pivon_tools::ToolExecutionPolicy::current().internet_enabled()
        {
            anyhow::bail!(
                "remote summary inference is unavailable while internet access is disabled"
            );
        }

        let system_prompt =
            "You are a concise, objective assistant that summarizes technical conversations.";
        let max_tokens = max_tokens.clamp(1, 512);
        let estimated_input_tokens = self.token_counter.estimate_text(system_prompt)
            + self.token_counter.estimate_text(prompt)
            + 8;
        if estimated_input_tokens.saturating_add(max_tokens) > context_length {
            anyhow::bail!(
                "summary request exceeds configured context capacity: input {} + response {} > {} tokens",
                estimated_input_tokens,
                max_tokens,
                context_length
            );
        }

        let _inference_lease = crate::process::ProcessRegistry::global()
            .acquire_inference_lease()
            .await?;
        #[cfg(test)]
        let client = self
            .test_client
            .clone()
            .unwrap_or(crate::engine::inference_client(Duration::from_secs(15))?);
        #[cfg(not(test))]
        let client = crate::engine::inference_client(Duration::from_secs(15))?;
        let url = format!(
            "http://{}/v1/chat/completions",
            crate::engine::format_host_port(&server_host, server_port)
        );
        let mut req = serde_json::json!({
            "model": model_name,
            "messages": [
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": prompt }
            ],
            "temperature": 0.2,
            "max_tokens": max_tokens,
            "chat_template_kwargs": chat_template_kwargs,
            "num_loops": 1,
            "stream": false
        });
        if engine_kind.is_llama_server() {
            if let Some(obj) = req.as_object_mut() {
                obj.insert("cache_prompt".to_string(), serde_json::json!(false));
            }
        }
        let resp = crate::engine::send_inference_request(
            client.post(&url).json(&req),
            &server_host,
            engine_kind,
        )
        .await?;
        let status = resp.status();
        let body = crate::engine::read_inference_response_body(resp, &server_host).await?;
        if !status.is_success() {
            anyhow::bail!("llama-server error: {}", status);
        }

        #[derive(serde::Deserialize)]
        struct Choice {
            message: Message,
        }
        #[derive(serde::Deserialize)]
        struct Message {
            content: Option<String>,
        }
        #[derive(serde::Deserialize)]
        struct Response {
            choices: Vec<Choice>,
        }
        let parsed: Response = serde_json::from_slice(&body)?;
        Ok(parsed
            .choices
            .into_iter()
            .next()
            .and_then(|choice| choice.message.content)
            .unwrap_or_default())
    }

    fn degraded_block_output(
        messages: &[MessageRecord],
        reason: impl Into<String>,
    ) -> SummaryOutput {
        SummaryOutput {
            text: Self::heuristic_block_summary(messages),
            method: "extractive",
            degraded: true,
            failure_reason: Some(reason.into()),
        }
    }

    fn degraded_session_output(
        summaries: &[SummaryRecord],
        reason: impl Into<String>,
    ) -> SummaryOutput {
        SummaryOutput {
            text: Self::heuristic_session_summary(summaries),
            method: "extractive",
            degraded: true,
            failure_reason: Some(reason.into()),
        }
    }

    pub fn heuristic_block_summary(messages: &[MessageRecord]) -> String {
        // Bound the extractive fallback within the existing live-summary
        // budget (2400 chars) so a degraded writer cannot publish an
        // unbounded block that later levels must ingest.
        const MAX_FALLBACK_BULLETS: usize = 16;
        const MAX_FALLBACK_CHARS: usize = 2400;
        let mut bullet_points = Vec::new();
        for msg in messages {
            if msg.role == "user" {
                if let Some(text) = &msg.content {
                    let first_line = text.lines().next().unwrap_or("").trim();
                    let preview = truncate_at_char_boundary(first_line, 100);
                    if !preview.is_empty() && bullet_points.len() < MAX_FALLBACK_BULLETS {
                        let suffix = if preview.len() < first_line.len() {
                            "..."
                        } else {
                            ""
                        };
                        bullet_points.push(format!("• User: {}{}", preview, suffix));
                    }
                }
            } else if msg.role == "tool" && bullet_points.len() < MAX_FALLBACK_BULLETS {
                let name = msg.name.as_deref().unwrap_or("tool");
                bullet_points.push(format!("• Tool: executed '{}'", name));
            } else if msg.role == "assistant" {
                if let Some(text) = &msg.content {
                    if !text.is_empty() && bullet_points.len() < MAX_FALLBACK_BULLETS {
                        let first_line = text.lines().next().unwrap_or("").trim();
                        let preview = truncate_at_char_boundary(first_line, 120);
                        bullet_points.push(format!(
                            "• Agent: {}{}",
                            preview,
                            if preview.len() < first_line.len() {
                                "..."
                            } else {
                                ""
                            }
                        ));
                    }
                }
            }
        }
        if bullet_points.is_empty() {
            "• Conversation turns completed.".to_string()
        } else {
            let joined = bullet_points.join("\n");
            truncate_at_char_boundary(&joined, MAX_FALLBACK_CHARS).to_string()
        }
    }

    pub fn heuristic_session_summary(level1_summaries: &[SummaryRecord]) -> String {
        let mut text = String::from("Session Summary:\n");
        for sum in level1_summaries {
            text.push_str(&format!("{}\n", sum.summary_text.trim()));
        }
        text
    }

    /// Claim ownership before spawning. False means another live owner won or the session is gone.
    pub fn spawn_background_compaction(
        self: Arc<Self>,
        metadata_store: MetadataStore,
        session_id: String,
        messages_to_compact: Vec<MessageRecord>,
    ) -> Result<bool> {
        Ok(self
            .spawn_background_compaction_task(metadata_store, session_id, messages_to_compact)?
            .is_some())
    }

    #[cfg(test)]
    async fn spawn_background_compaction_for_test(
        self: Arc<Self>,
        metadata_store: MetadataStore,
        session_id: String,
        messages_to_compact: Vec<MessageRecord>,
    ) -> Result<Option<tokio::task::JoinHandle<()>>> {
        self.spawn_background_compaction_task(metadata_store, session_id, messages_to_compact)
    }

    fn spawn_background_compaction_task(
        self: Arc<Self>,
        metadata_store: MetadataStore,
        session_id: String,
        messages_to_compact: Vec<MessageRecord>,
    ) -> Result<Option<tokio::task::JoinHandle<()>>> {
        if messages_to_compact.is_empty() {
            return Ok(None);
        }
        let Some(session) = metadata_store.get_session(&session_id)? else {
            return Ok(None);
        };
        // Capture the publication snapshot at this original input read,
        // before claiming: the exact covered slice handed to the
        // summarizer, its live branch ancestors, and every prior summary
        // for the session. A delete landing after this point (before or
        // after the claim) is then caught by revalidation inside the
        // publication transaction, not by session revision counters.
        let prior_summaries = metadata_store.get_summaries(&session_id, None)?;
        if let (Some(start_id), Some(end_id)) = (
            messages_to_compact.first().map(|m| m.id.as_str()),
            messages_to_compact.last().map(|m| m.id.as_str()),
        ) {
            if prior_summaries.iter().any(|summary| {
                summary.level == 1
                    && summary.start_message_id.as_deref() == Some(start_id)
                    && summary.end_message_id.as_deref() == Some(end_id)
            }) {
                return Ok(None);
            }
        }
        let source_ancestors =
            metadata_store.capture_summary_source_ancestors(&session_id, &messages_to_compact)?;
        let expected_title = session.title;
        let Some(claim) = self.claim(&metadata_store, &session_id)? else {
            return Ok(None);
        };
        let runtime = self.runtime.clone();
        let task = tokio::spawn(async move {
            // The HTTP helper takes its own inference lease, but this outer
            // owner must also cover stale-result checks and summary writes
            // after inference has returned.
            let _runtime_lease = runtime.as_ref().map(|owner| owner.services());
            self.run_background_compaction(CompactionJob {
                metadata_store,
                session_id,
                messages_to_compact,
                source_ancestors,
                prior_summaries,
                expected_title,
                claim,
            })
            .await;
        });
        Ok(Some(task))
    }

    fn claim(
        &self,
        metadata_store: &MetadataStore,
        session_id: &str,
    ) -> Result<Option<SummaryClaim>> {
        let mut claims = self
            .claims
            .lock()
            .map_err(|_| anyhow::anyhow!("summarization claim mutex poisoned"))?;
        if claims.contains_key(session_id) {
            return Ok(None);
        }
        let attempt_id = next_attempt_id();
        if !metadata_store.try_claim_session_summarizing(session_id, attempt_id)? {
            return Ok(None);
        }
        claims.insert(session_id.to_string(), attempt_id);
        Ok(Some(SummaryClaim {
            session_id: session_id.to_string(),
            attempt_id,
            claims: self.claims.clone(),
            metadata_store: metadata_store.clone(),
        }))
    }

    async fn run_background_compaction(self: Arc<Self>, job: CompactionJob) {
        let CompactionJob {
            metadata_store,
            session_id,
            messages_to_compact,
            source_ancestors,
            prior_summaries,
            expected_title,
            claim,
        } = job;
        info!(
            "Starting background memory compaction for session '{}'...",
            session_id
        );
        let output = match self
            .summarize_block_with_provenance(&messages_to_compact)
            .await
        {
            Ok(output) => output,
            Err(error) => {
                error!("Error during block summarization: {}", error);
                Self::degraded_block_output(
                    &messages_to_compact,
                    format!("summarization failed before model output: {error:#}"),
                )
            }
        };
        let now = unix_timestamp();
        let attempt_id = claim.attempt_id;
        let summary_text = output.text;
        let l1_record = SummaryRecord {
            id: format!("sum_l1_{}_{}_{}", now, session_id, attempt_id),
            session_id: session_id.clone(),
            level: 1,
            start_message_id: messages_to_compact
                .first()
                .map(|message| message.id.clone()),
            end_message_id: messages_to_compact.last().map(|message| message.id.clone()),
            summary_text: summary_text.clone(),
            token_count: self.token_counter.estimate_text(&summary_text),
            created_at: now,
            method: output.method.to_string(),
            degraded: output.degraded,
            failure_reason: output.failure_reason,
        };
        // Both the model output and the extractive fallback above publish
        // only through this guarded transaction.
        let published = match metadata_store.save_summary_if_snapshot_current(
            &l1_record,
            &expected_title,
            attempt_id,
            &messages_to_compact,
            &source_ancestors,
            &prior_summaries,
        ) {
            Ok(published) => published,
            Err(error) => {
                error!("Failed to save Level 1 summary: {}", error);
                false
            }
        };
        if !published {
            warn!(
                "Ignoring stale Level 1 summary completion for session '{}'",
                session_id
            );
            return;
        }

        if let Ok(all_l1) = metadata_store.get_summaries(&session_id, Some(1)) {
            if all_l1.len() >= 2 {
                if let Ok(output) = self.summarize_session_with_provenance(&all_l1).await {
                    let summary_text = output.text;
                    let l2_record = SummaryRecord {
                        id: format!("sum_l2_{}_{}_{}", now, session_id, next_attempt_id()),
                        session_id: session_id.clone(),
                        level: 2,
                        start_message_id: all_l1
                            .first()
                            .and_then(|summary| summary.start_message_id.clone()),
                        end_message_id: all_l1
                            .last()
                            .and_then(|summary| summary.end_message_id.clone()),
                        token_count: self.token_counter.estimate_text(&summary_text),
                        summary_text,
                        created_at: now,
                        method: output.method.to_string(),
                        degraded: output.degraded,
                        failure_reason: output.failure_reason,
                    };
                    // all_l1 was read before consolidation above, so it is
                    // the exact prior-summary dependency for this level.
                    match metadata_store.save_summary_if_snapshot_current(
                        &l2_record,
                        &expected_title,
                        attempt_id,
                        &messages_to_compact,
                        &source_ancestors,
                        &all_l1,
                    ) {
                        Ok(true) => {}
                        Ok(false) => {
                            warn!(
                                "Ignoring stale Level 2 summary completion for session '{}'",
                                session_id
                            );
                        }
                        Err(error) => {
                            error!("Failed to save Level 2 summary: {}", error);
                        }
                    }
                }
            }
        }
        info!(
            "Background memory compaction completed for session '{}'.",
            session_id
        );
    }
}

struct CompactionJob {
    metadata_store: MetadataStore,
    session_id: String,
    messages_to_compact: Vec<MessageRecord>,
    source_ancestors: Vec<MessageRecord>,
    prior_summaries: Vec<SummaryRecord>,
    expected_title: String,
    claim: SummaryClaim,
}

struct SummaryClaim {
    session_id: String,
    attempt_id: u64,
    claims: Arc<Mutex<HashMap<String, u64>>>,
    metadata_store: MetadataStore,
}

impl Drop for SummaryClaim {
    fn drop(&mut self) {
        let Ok(mut claims) = self.claims.lock() else {
            return;
        };
        if claims.get(&self.session_id).copied() == Some(self.attempt_id) {
            claims.remove(&self.session_id);
            if let Err(error) = self
                .metadata_store
                .release_session_summarizing(&self.session_id, self.attempt_id)
            {
                error!("Failed to release summarization claim: {}", error);
            }
        }
    }
}

fn truncate_at_char_boundary(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn unix_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn next_attempt_id() -> u64 {
    NEXT_SUMMARY_ATTEMPT.fetch_add(1, Ordering::Relaxed)
}

#[cfg(test)]
mod tests;
