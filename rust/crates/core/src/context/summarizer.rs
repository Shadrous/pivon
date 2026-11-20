use crate::context::token_counter::TokenCounter;
use crate::runtime::RuntimeCoordinator;
use anyhow::Result;
use piertanova_memory::{MessageRecord, MetadataStore, SummaryRecord};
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

    pub async fn summarize_session(&self, level1_summaries: &[SummaryRecord]) -> Result<String> {
        Ok(self
            .summarize_session_with_provenance(level1_summaries)
            .await?
            .text)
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
            "Consolidate these section summaries into a single executive synopsis (1-2 paragraphs) of the whole session:\n\n{}\n\nExecutive Synopsis:",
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
                    self.fallback_model_name.clone(),
                    16_384,
                    4_096,
                    serde_json::json!({ "enable_thinking": false }),
                )
            });

        if let Some(lease) = runtime_lease.as_ref() {
            lease.config().validate_offline_endpoints()?;
        } else if !crate::engine::is_loopback_host(&server_host)
            && !piertanova_tools::ToolExecutionPolicy::current().internet_enabled()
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
        let url = format!("http://{}:{}/v1/chat/completions", server_host, server_port);
        let req = serde_json::json!({
            "model": model_name,
            "messages": [
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": prompt }
            ],
            "temperature": 0.2,
            "max_tokens": max_tokens,
            "chat_template_kwargs": chat_template_kwargs,
            "stream": false
        });
        let resp =
            crate::engine::send_inference_request(client.post(&url).json(&req), &server_host)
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
        let mut bullet_points = Vec::new();
        for msg in messages {
            if msg.role == "user" {
                if let Some(text) = &msg.content {
                    let first_line = text.lines().next().unwrap_or("").trim();
                    let preview = truncate_at_char_boundary(first_line, 100);
                    if !preview.is_empty() {
                        let suffix = if preview.len() < first_line.len() {
                            "..."
                        } else {
                            ""
                        };
                        bullet_points.push(format!("• User: {}{}", preview, suffix));
                    }
                }
            } else if msg.role == "tool" {
                let name = msg.name.as_deref().unwrap_or("tool");
                bullet_points.push(format!("• Tool: executed '{}'", name));
            } else if msg.role == "assistant" {
                if let Some(text) = &msg.content {
                    if !text.is_empty() && bullet_points.len() < 8 {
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
            bullet_points.join("\n")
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
        let Some(session) = metadata_store.get_session(&session_id)? else {
            return Ok(None);
        };
        let Some(claim) = self.claim(&metadata_store, &session_id)? else {
            return Ok(None);
        };
        let expected_message_count = metadata_store.get_session_messages(&session_id)?.len();
        let expected_updated_at = session.updated_at;
        let expected_title = session.title;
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
                expected_updated_at,
                expected_title,
                expected_message_count,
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
            expected_updated_at,
            expected_title,
            expected_message_count,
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
        let published = match metadata_store.save_summary_if_current(
            &l1_record,
            expected_updated_at,
            &expected_title,
            expected_message_count,
            attempt_id,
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
                        start_message_id: None,
                        end_message_id: None,
                        token_count: self.token_counter.estimate_text(&summary_text),
                        summary_text,
                        created_at: now,
                        method: output.method.to_string(),
                        degraded: output.degraded,
                        failure_reason: output.failure_reason,
                    };
                    if let Err(error) = metadata_store.save_summary_if_current(
                        &l2_record,
                        expected_updated_at,
                        &expected_title,
                        expected_message_count,
                        attempt_id,
                    ) {
                        error!("Failed to save Level 2 summary: {}", error);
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
    expected_updated_at: u64,
    expected_title: String,
    expected_message_count: usize,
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
mod tests {
    use super::*;
    use crate::{RuntimePolicy, RuntimeServices};
    use std::io::{BufRead, BufReader, Write};
    use std::process::Command;
    use std::sync::OnceLock;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::{oneshot, Mutex as AsyncMutex};

    static INFERENCE_TEST_LOCK: OnceLock<AsyncMutex<()>> = OnceLock::new();

    fn message(role: &str, content: &str) -> MessageRecord {
        MessageRecord {
            id: format!("{role}-1"),
            session_id: "s1".to_string(),
            parent_message_id: None,
            role: role.to_string(),
            content: Some(content.to_string()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            token_count: 8,
            created_at: 1,
        }
    }

    async fn response_server(
        content: &str,
        wait_for_release: bool,
    ) -> (
        u16,
        oneshot::Receiver<()>,
        Option<oneshot::Sender<()>>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (accepted_tx, accepted_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        let body = serde_json::json!({
            "choices": [{"message": {"content": content}}]
        })
        .to_string();
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 4096];
            let _ = socket.read(&mut request).await;
            let _ = accepted_tx.send(());
            if wait_for_release {
                let _ = release_rx.await;
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(), body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        (
            port,
            accepted_rx,
            wait_for_release.then_some(release_tx),
            task,
        )
    }

    async fn body_wait_response_server(
        content: &str,
    ) -> (
        u16,
        oneshot::Receiver<()>,
        oneshot::Sender<()>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (accepted_tx, accepted_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        let body = serde_json::json!({
            "choices": [{"message": {"content": content}}]
        })
        .to_string();
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 4096];
            let _ = socket.read(&mut request).await;
            let _ = accepted_tx.send(());
            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = socket.write_all(headers.as_bytes()).await;
            let _ = release_rx.await;
            let _ = socket.write_all(body.as_bytes()).await;
        });
        (port, accepted_rx, release_tx, task)
    }

    async fn redirect_response_server() -> (u16, oneshot::Receiver<()>, tokio::task::JoinHandle<()>)
    {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (accepted_tx, accepted_rx) = oneshot::channel();
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 4096];
            let _ = socket.read(&mut request).await;
            let _ = accepted_tx.send(());
            let response = "HTTP/1.1 302 Found\r\nLocation: http://public.invalid/v1/chat/completions\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = socket.write_all(response.as_bytes()).await;
        });
        (port, accepted_rx, task)
    }

    fn runtime_for_summary(
        mut config: crate::config::PiertanovaConfig,
        store: &MetadataStore,
    ) -> Arc<RuntimeCoordinator> {
        config.data_dir = std::env::temp_dir().join(format!(
            "piertanova-c04-runtime-{}-{}",
            std::process::id(),
            unix_timestamp()
        ));
        config.model_path = std::env::temp_dir().join("piertanova-c04-models");
        config.server_path = std::env::temp_dir().join("piertanova-c04-server.exe");
        let services = RuntimeServices::new(
            &config,
            store.clone(),
            RuntimePolicy {
                trust_weight: config.trust_weight,
            },
        )
        .unwrap();
        Arc::new(RuntimeCoordinator::new(config, services))
    }

    async fn failure_server() -> (u16, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 4096];
            let _ = socket.read(&mut request).await;
            let body = "summary unavailable";
            let response = format!(
                "HTTP/1.1 503 Service Unavailable\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(), body
            );
            let _ = socket.write_all(response.as_bytes()).await;
        });
        (port, task)
    }

    fn session_fixture(store: &MetadataStore) -> (String, Vec<MessageRecord>) {
        let session = store
            .create_session("summary-session", None, "Summary")
            .unwrap();
        let messages = vec![message("user", "Keep this original message")];
        for item in &messages {
            let mut item = item.clone();
            item.session_id = session.id.clone();
            store.add_session_message(&item).unwrap();
        }
        (session.id, messages)
    }

    #[test]
    fn claim_child_process() {
        let Ok(database) = std::env::var("PIERTANOVA_C04_CLAIM_DATABASE") else {
            return;
        };
        let store = MetadataStore::open(std::path::Path::new(&database)).unwrap();
        assert!(store
            .try_claim_session_summarizing("summary-session", 77)
            .unwrap());
        println!("PIERTANOVA_C04_CLAIMED");
        std::io::stdout().flush().unwrap();
        loop {
            std::thread::park();
        }
    }

    #[test]
    fn truncation_preserves_multibyte_text_at_old_byte_boundary() {
        let text = format!("{}終", "a".repeat(599));
        let truncated = truncate_at_char_boundary(&text, 600);
        assert_eq!(truncated.len(), 599);
        assert_eq!(truncated, "a".repeat(599));
    }

    #[test]
    fn heuristic_block_summary_handles_multibyte_previews() {
        let summary = HierarchicalSummarizer::heuristic_block_summary(&[message(
            "user",
            &format!("{}é", "x".repeat(99)),
        )]);
        assert!(summary.starts_with("• User: "));
        assert!(summary.is_char_boundary(summary.len()));
    }

    #[test]
    fn extractive_fallback_is_explicitly_degraded() {
        let output = HierarchicalSummarizer::degraded_block_output(
            &[message("user", "remember this")],
            "fixture failure",
        );
        assert_eq!(output.method, "extractive");
        assert!(output.degraded);
        assert_eq!(output.failure_reason.as_deref(), Some("fixture failure"));
    }

    #[tokio::test]
    async fn background_claim_is_atomic_and_cancellation_releases_it() {
        let _lock = INFERENCE_TEST_LOCK
            .get_or_init(|| AsyncMutex::new(()))
            .lock()
            .await;
        crate::ProcessRegistry::global().mark_ready_for_test().await;
        let store = MetadataStore::open_in_memory().unwrap();
        let (session_id, messages) = session_fixture(&store);
        let (port, accepted, release, server) = response_server("late", true).await;
        let summarizer = Arc::new(HierarchicalSummarizer::new(
            TokenCounter::new("127.0.0.1", port),
            "127.0.0.1",
            port,
            "fixture.gguf",
        ));

        let first = summarizer
            .clone()
            .spawn_background_compaction_for_test(
                store.clone(),
                session_id.clone(),
                messages.clone(),
            )
            .await
            .unwrap()
            .expect("first attempt claims the session");
        accepted.await.unwrap();
        let second = summarizer
            .clone()
            .spawn_background_compaction_for_test(store.clone(), session_id.clone(), messages)
            .await
            .unwrap();
        assert!(
            second.is_none(),
            "simultaneous trigger must not spawn a second owner"
        );

        first.abort();
        let _ = first.await;
        release.unwrap().send(()).unwrap();
        let _ = server.await;
        assert!(
            !store
                .get_session(&session_id)
                .unwrap()
                .unwrap()
                .is_summarizing
        );
        assert!(store.get_summaries(&session_id, None).unwrap().is_empty());

        let (port, accepted, _release, server) = response_server("after-cancel", false).await;
        let retry_summarizer = Arc::new(HierarchicalSummarizer::new(
            TokenCounter::new("127.0.0.1", port),
            "127.0.0.1",
            port,
            "fixture.gguf",
        ));
        let retry = retry_summarizer
            .spawn_background_compaction_for_test(
                store.clone(),
                session_id.clone(),
                vec![message("user", "retry")],
            )
            .await
            .unwrap()
            .unwrap();
        accepted.await.unwrap();
        retry.await.unwrap();
        server.await.unwrap();
        assert_eq!(store.get_summaries(&session_id, Some(1)).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn failed_http_persists_degraded_extractive_provenance() {
        let _lock = INFERENCE_TEST_LOCK
            .get_or_init(|| AsyncMutex::new(()))
            .lock()
            .await;
        crate::ProcessRegistry::global().mark_ready_for_test().await;
        let store = MetadataStore::open_in_memory().unwrap();
        let (session_id, messages) = session_fixture(&store);
        let (port, server) = failure_server().await;
        let summarizer = Arc::new(HierarchicalSummarizer::new(
            TokenCounter::new("127.0.0.1", port),
            "127.0.0.1",
            port,
            "fixture.gguf",
        ));
        let task = summarizer
            .spawn_background_compaction_for_test(store.clone(), session_id.clone(), messages)
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
        server.await.unwrap();
        let summary = store.get_summaries(&session_id, Some(1)).unwrap();
        assert_eq!(summary.len(), 1);
        assert_eq!(summary[0].method, "extractive");
        assert!(summary[0].degraded);
        assert!(summary[0].failure_reason.is_some());
        assert!(
            !store
                .get_session(&session_id)
                .unwrap()
                .unwrap()
                .is_summarizing
        );
    }

    #[tokio::test]
    async fn manager_summary_rejects_remote_inference_when_offline() {
        let _lock = INFERENCE_TEST_LOCK
            .get_or_init(|| AsyncMutex::new(()))
            .lock()
            .await;
        crate::ProcessRegistry::global().mark_ready_for_test().await;
        let previous_policy = piertanova_tools::ToolExecutionPolicy::current().internet_enabled();
        piertanova_tools::ToolExecutionPolicy::set_current_internet_enabled(true);

        let store = MetadataStore::open_in_memory().unwrap();
        let (session_id, messages) = session_fixture(&store);
        let config = crate::config::PiertanovaConfig {
            server_host: "summary.remote.test".to_string(),
            server_port: 9,
            internet_enabled: false,
            ..crate::config::PiertanovaConfig::default()
        };
        let runtime = runtime_for_summary(config.clone(), &store);
        let _manager = crate::ContextManager::new_with_runtime(store.clone(), runtime.clone());
        let summarizer = Arc::new(HierarchicalSummarizer::with_runtime(
            TokenCounter::new(&config.server_host, config.server_port),
            runtime,
        ));
        let task = summarizer
            .spawn_background_compaction_for_test(store.clone(), session_id.clone(), messages)
            .await
            .unwrap()
            .unwrap();
        task.await.unwrap();

        let summary = store.get_summaries(&session_id, Some(1)).unwrap();
        assert_eq!(summary.len(), 1);
        assert!(summary[0].degraded);
        assert!(summary[0]
            .failure_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("offline")));
        piertanova_tools::ToolExecutionPolicy::set_current_internet_enabled(previous_policy);
    }

    #[tokio::test]
    async fn summary_remote_request_stops_when_policy_revoked_during_headers() {
        let _lock = INFERENCE_TEST_LOCK
            .get_or_init(|| AsyncMutex::new(()))
            .lock()
            .await;
        crate::ProcessRegistry::global().mark_ready_for_test().await;
        let previous_policy = piertanova_tools::ToolExecutionPolicy::current().internet_enabled();
        piertanova_tools::ToolExecutionPolicy::set_current_internet_enabled(true);
        let store = MetadataStore::open_in_memory().unwrap();
        let (session_id, messages) = session_fixture(&store);
        let (port, accepted, release, server) = response_server("late", true).await;
        let config = crate::config::PiertanovaConfig {
            server_host: "summary.remote.test".to_string(),
            server_port: port,
            internet_enabled: true,
            ..crate::config::PiertanovaConfig::default()
        };
        let runtime = runtime_for_summary(config.clone(), &store);
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .resolve(
                "summary.remote.test",
                std::net::SocketAddr::from(([127, 0, 0, 1], port)),
            )
            .build()
            .unwrap();
        let summarizer = Arc::new(
            HierarchicalSummarizer::with_runtime(
                TokenCounter::new(&config.server_host, config.server_port),
                runtime,
            )
            .with_test_client(client),
        );
        let task = summarizer
            .spawn_background_compaction_for_test(store.clone(), session_id.clone(), messages)
            .await
            .unwrap()
            .unwrap();
        accepted.await.unwrap();
        piertanova_tools::ToolExecutionPolicy::set_current_internet_enabled(false);
        task.await.unwrap();
        let _ = release.unwrap().send(());
        server.await.unwrap();

        let summary = store.get_summaries(&session_id, Some(1)).unwrap();
        assert_eq!(summary.len(), 1);
        assert!(summary[0].degraded);
        assert!(summary[0]
            .failure_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("internet access")));
        piertanova_tools::ToolExecutionPolicy::set_current_internet_enabled(previous_policy);
    }

    #[tokio::test]
    async fn summary_remote_request_stops_when_policy_revoked_during_body() {
        let _lock = INFERENCE_TEST_LOCK
            .get_or_init(|| AsyncMutex::new(()))
            .lock()
            .await;
        crate::ProcessRegistry::global().mark_ready_for_test().await;
        let previous_policy = piertanova_tools::ToolExecutionPolicy::current().internet_enabled();
        piertanova_tools::ToolExecutionPolicy::set_current_internet_enabled(true);
        let store = MetadataStore::open_in_memory().unwrap();
        let (session_id, messages) = session_fixture(&store);
        let (port, accepted, release, server) = body_wait_response_server("late").await;
        let config = crate::config::PiertanovaConfig {
            server_host: "summary.remote.test".to_string(),
            server_port: port,
            internet_enabled: true,
            ..crate::config::PiertanovaConfig::default()
        };
        let runtime = runtime_for_summary(config.clone(), &store);
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .resolve(
                "summary.remote.test",
                std::net::SocketAddr::from(([127, 0, 0, 1], port)),
            )
            .build()
            .unwrap();
        let summarizer = Arc::new(
            HierarchicalSummarizer::with_runtime(
                TokenCounter::new(&config.server_host, config.server_port),
                runtime,
            )
            .with_test_client(client),
        );
        let task = summarizer
            .spawn_background_compaction_for_test(store.clone(), session_id.clone(), messages)
            .await
            .unwrap()
            .unwrap();
        accepted.await.unwrap();
        piertanova_tools::ToolExecutionPolicy::set_current_internet_enabled(false);
        task.await.unwrap();
        let _ = release.send(());
        server.await.unwrap();

        let summary = store.get_summaries(&session_id, Some(1)).unwrap();
        assert_eq!(summary.len(), 1);
        assert!(summary[0].degraded);
        assert!(summary[0]
            .failure_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("internet access")));
        piertanova_tools::ToolExecutionPolicy::set_current_internet_enabled(previous_policy);
    }

    #[tokio::test]
    async fn summary_loopback_redirect_to_public_is_rejected() {
        let _lock = INFERENCE_TEST_LOCK
            .get_or_init(|| AsyncMutex::new(()))
            .lock()
            .await;
        crate::ProcessRegistry::global().mark_ready_for_test().await;
        let store = MetadataStore::open_in_memory().unwrap();
        let (session_id, messages) = session_fixture(&store);
        let (port, accepted, server) = redirect_response_server().await;
        let config = crate::config::PiertanovaConfig {
            server_host: "127.0.0.1".to_string(),
            server_port: port,
            internet_enabled: false,
            ..crate::config::PiertanovaConfig::default()
        };
        let runtime = runtime_for_summary(config.clone(), &store);
        let summarizer = Arc::new(HierarchicalSummarizer::with_runtime(
            TokenCounter::new(&config.server_host, config.server_port),
            runtime,
        ));
        let task = summarizer
            .spawn_background_compaction_for_test(store.clone(), session_id.clone(), messages)
            .await
            .unwrap()
            .unwrap();
        accepted.await.unwrap();
        task.await.unwrap();
        server.await.unwrap();

        let summary = store.get_summaries(&session_id, Some(1)).unwrap();
        assert_eq!(summary.len(), 1);
        assert!(summary[0].degraded);
        assert!(summary[0]
            .failure_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("loopback inference")));
    }

    #[tokio::test]
    async fn accumulated_summary_prompt_respects_current_request_capacity() {
        let _lock = INFERENCE_TEST_LOCK
            .get_or_init(|| AsyncMutex::new(()))
            .lock()
            .await;
        crate::ProcessRegistry::global().mark_ready_for_test().await;
        let store = MetadataStore::open_in_memory().unwrap();
        let config = crate::config::PiertanovaConfig {
            context_length: 64,
            max_tokens: 16,
            ..crate::config::PiertanovaConfig::default()
        };
        let runtime = runtime_for_summary(config.clone(), &store);
        let _manager = crate::ContextManager::new_with_runtime(store.clone(), runtime.clone());
        let summarizer =
            HierarchicalSummarizer::with_runtime(TokenCounter::new("127.0.0.1", 9), runtime);
        let summaries = (0..16)
            .map(|index| SummaryRecord {
                id: format!("summary-{index}"),
                session_id: "summary-session".to_string(),
                level: 1,
                start_message_id: None,
                end_message_id: None,
                summary_text: "accumulated context ".repeat(20),
                token_count: 20,
                created_at: index,
                method: "extractive".to_string(),
                degraded: true,
                failure_reason: Some("fixture".to_string()),
            })
            .collect::<Vec<_>>();
        let output = summarizer
            .summarize_session_with_provenance(&summaries)
            .await
            .unwrap();
        assert!(output.degraded);
        assert!(output
            .failure_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("context capacity")));
    }

    #[test]
    fn second_manager_preserves_live_persisted_claim() {
        let store = MetadataStore::open_in_memory().unwrap();
        let session = store
            .create_session("summary-session", None, "Summary")
            .unwrap();
        let owner = HierarchicalSummarizer::new(
            TokenCounter::new("127.0.0.1", 9),
            "127.0.0.1",
            9,
            "fixture.gguf",
        );
        let _claim = owner.claim(&store, &session.id).unwrap().unwrap();
        let _manager =
            crate::ContextManager::new(store.clone(), &crate::config::PiertanovaConfig::default());
        assert!(
            store
                .get_session(&session.id)
                .unwrap()
                .unwrap()
                .is_summarizing
        );
    }

    #[test]
    fn manager_recovery_preserves_claim_when_owner_query_fails() {
        let root = std::env::temp_dir().join(format!(
            "piertanova-c04-query-failure-{}-{}",
            std::process::id(),
            unix_timestamp()
        ));
        let database = root.join("db").join("sessions.sqlite");
        std::fs::create_dir_all(database.parent().unwrap()).unwrap();
        let store = MetadataStore::open(&database).unwrap();
        store
            .create_session("summary-session", None, "Summary")
            .unwrap();

        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "context::summarizer::tests::claim_child_process",
                "--nocapture",
            ])
            .env("PIERTANOVA_C04_CLAIM_DATABASE", &database)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        loop {
            line.clear();
            assert!(reader.read_line(&mut line).unwrap() > 0);
            if line.contains("PIERTANOVA_C04_CLAIMED") {
                break;
            }
        }

        store.fail_next_process_instance_query_for_test();
        let _manager =
            crate::ContextManager::new(store.clone(), &crate::config::PiertanovaConfig::default());
        assert!(
            store
                .get_session("summary-session")
                .unwrap()
                .unwrap()
                .is_summarizing,
            "unavailable owner identity must not authorize recovery"
        );

        child.kill().unwrap();
        child.wait().unwrap();
        let _recovery_manager =
            crate::ContextManager::new(store.clone(), &crate::config::PiertanovaConfig::default());
        assert!(
            !store
                .get_session("summary-session")
                .unwrap()
                .unwrap()
                .is_summarizing
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn dead_process_claim_is_recovered_only_after_owner_exit() {
        let root = std::env::temp_dir().join(format!(
            "piertanova-c04-claim-{}-{}",
            std::process::id(),
            unix_timestamp()
        ));
        let database = root.join("db").join("sessions.sqlite");
        std::fs::create_dir_all(database.parent().unwrap()).unwrap();
        let store = MetadataStore::open(&database).unwrap();
        store
            .create_session("summary-session", None, "Summary")
            .unwrap();

        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "context::summarizer::tests::claim_child_process",
                "--nocapture",
            ])
            .env("PIERTANOVA_C04_CLAIM_DATABASE", &database)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        loop {
            line.clear();
            assert!(reader.read_line(&mut line).unwrap() > 0);
            if line.contains("PIERTANOVA_C04_CLAIMED") {
                break;
            }
        }

        let _live_manager =
            crate::ContextManager::new(store.clone(), &crate::config::PiertanovaConfig::default());
        assert!(
            store
                .get_session("summary-session")
                .unwrap()
                .unwrap()
                .is_summarizing
        );

        child.kill().unwrap();
        child.wait().unwrap();

        let _recovery_manager =
            crate::ContextManager::new(store.clone(), &crate::config::PiertanovaConfig::default());
        assert!(
            !store
                .get_session("summary-session")
                .unwrap()
                .unwrap()
                .is_summarizing
        );

        let recovered = HierarchicalSummarizer::new(
            TokenCounter::new("127.0.0.1", 9),
            "127.0.0.1",
            9,
            "fixture.gguf",
        );
        let claim_b = recovered.claim(&store, "summary-session").unwrap().unwrap();
        let old = SummaryRecord {
            id: "late-a".to_string(),
            session_id: "summary-session".to_string(),
            level: 1,
            start_message_id: None,
            end_message_id: None,
            summary_text: "old A".to_string(),
            token_count: 1,
            created_at: 1,
            method: "llm".to_string(),
            degraded: false,
            failure_reason: None,
        };
        assert!(!store
            .save_summary_if_current(&old, 0, "Summary", 0, 77)
            .unwrap());
        assert!(store
            .get_summaries("summary-session", None)
            .unwrap()
            .is_empty());
        drop(claim_b);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn deleted_or_changed_session_cannot_publish_late_completion() {
        let _lock = INFERENCE_TEST_LOCK
            .get_or_init(|| AsyncMutex::new(()))
            .lock()
            .await;
        crate::ProcessRegistry::global().mark_ready_for_test().await;
        for delete in [true, false] {
            let store = MetadataStore::open_in_memory().unwrap();
            let (session_id, messages) = session_fixture(&store);
            let (port, accepted, release, server) = response_server("stale", true).await;
            let summarizer = Arc::new(HierarchicalSummarizer::new(
                TokenCounter::new("127.0.0.1", port),
                "127.0.0.1",
                port,
                "fixture.gguf",
            ));
            let task = summarizer
                .spawn_background_compaction_for_test(store.clone(), session_id.clone(), messages)
                .await
                .unwrap()
                .unwrap();
            accepted.await.unwrap();
            if delete {
                store.delete_session(&session_id).unwrap();
            } else {
                store.update_session_title(&session_id, "Changed").unwrap();
            }
            release.unwrap().send(()).unwrap();
            task.await.unwrap();
            let summaries = store.get_summaries(&session_id, None).unwrap();
            assert!(summaries.is_empty());
            let _ = server.await;
        }
    }

    #[tokio::test]
    async fn summarization_uses_new_runtime_configuration_after_change() {
        let _lock = INFERENCE_TEST_LOCK
            .get_or_init(|| AsyncMutex::new(()))
            .lock()
            .await;
        crate::ProcessRegistry::global().mark_ready_for_test().await;
        let (port_a, accepted_a, release_a, server_a) = response_server("from-a", true).await;
        let (port_b, _accepted_b, _release_b, server_b) = response_server("from-b", false).await;
        let config = crate::config::PiertanovaConfig {
            data_dir: std::env::temp_dir().join(format!("piertanova-c04-{}", std::process::id())),
            model_path: std::env::temp_dir().join("piertanova-c04-models"),
            server_path: std::env::temp_dir().join("piertanova-c04-server.exe"),
            server_port: port_a,
            ..crate::config::PiertanovaConfig::default()
        };
        let store = MetadataStore::open_in_memory().unwrap();
        let services = RuntimeServices::new(
            &config,
            store.clone(),
            RuntimePolicy {
                trust_weight: config.trust_weight,
            },
        )
        .unwrap();
        let runtime = Arc::new(crate::RuntimeCoordinator::new(config.clone(), services));
        let summarizer = Arc::new(HierarchicalSummarizer::with_runtime(
            TokenCounter::new("127.0.0.1", port_a),
            runtime.clone(),
        ));
        let (session_id, messages) = session_fixture(&store);
        let task = summarizer
            .clone()
            .spawn_background_compaction_for_test(store, session_id, messages)
            .await
            .unwrap()
            .unwrap();
        accepted_a.await.unwrap();
        let mut changed = config;
        changed.server_port = port_b;
        runtime.apply_config(changed).unwrap();
        release_a.unwrap().send(()).unwrap();
        task.await.unwrap();
        assert_eq!(
            summarizer
                .summarize_block(&[message("user", "second")])
                .await
                .unwrap(),
            "from-b"
        );
        let _ = server_a.await;
        let _ = server_b.await;
    }

    #[test]
    fn late_attempt_cannot_publish_or_release_replacement_claim() {
        let store = MetadataStore::open_in_memory().unwrap();
        let (session_id, messages) = session_fixture(&store);
        let session = store.get_session(&session_id).unwrap().unwrap();
        let summarizer_a = Arc::new(HierarchicalSummarizer::new(
            TokenCounter::new("127.0.0.1", 9),
            "127.0.0.1",
            9,
            "a.gguf",
        ));
        let claim_a = summarizer_a.claim(&store, &session_id).unwrap().unwrap();

        // Simulate a failed/cancelled owner being replaced before its delayed
        // publication callback returns.
        store.set_session_summarizing(&session_id, false).unwrap();
        let summarizer_b = Arc::new(HierarchicalSummarizer::new(
            TokenCounter::new("127.0.0.1", 9),
            "127.0.0.1",
            9,
            "b.gguf",
        ));
        let claim_b = summarizer_b.claim(&store, &session_id).unwrap().unwrap();

        let old = SummaryRecord {
            id: "old-attempt".to_string(),
            session_id: session_id.clone(),
            level: 1,
            start_message_id: messages.first().map(|message| message.id.clone()),
            end_message_id: messages.last().map(|message| message.id.clone()),
            summary_text: "old".to_string(),
            token_count: 1,
            created_at: 1,
            method: "llm".to_string(),
            degraded: false,
            failure_reason: None,
        };
        assert!(!store
            .save_summary_if_current(
                &old,
                session.updated_at,
                &session.title,
                1,
                claim_a.attempt_id,
            )
            .unwrap());
        drop(claim_a);
        assert!(
            store
                .get_session(&session_id)
                .unwrap()
                .unwrap()
                .is_summarizing
        );

        let current = SummaryRecord {
            id: "current-attempt".to_string(),
            session_id,
            level: 1,
            start_message_id: None,
            end_message_id: None,
            summary_text: "current".to_string(),
            token_count: 1,
            created_at: 2,
            method: "llm".to_string(),
            degraded: false,
            failure_reason: None,
        };
        assert!(store
            .save_summary_if_current(
                &current,
                current_session_updated_at(&store, &current.session_id),
                "Summary",
                1,
                claim_b.attempt_id,
            )
            .unwrap());
        drop(claim_b);
    }

    fn current_session_updated_at(store: &MetadataStore, session_id: &str) -> u64 {
        store.get_session(session_id).unwrap().unwrap().updated_at
    }

    #[test]
    fn heuristic_block_summary() {
        let messages = vec![
            message("user", "Can you inspect Cargo.toml?"),
            MessageRecord {
                id: "m2".to_string(),
                session_id: "s1".to_string(),
                parent_message_id: Some("user-1".to_string()),
                role: "tool".to_string(),
                content: Some("[package] name = test".to_string()),
                name: Some("read_file".to_string()),
                tool_call_id: Some("c1".to_string()),
                tool_calls_json: None,
                sources_json: None,
                token_count: 10,
                created_at: 2,
            },
            message("assistant", "Found the workspace members in Cargo.toml."),
        ];
        let summary = HierarchicalSummarizer::heuristic_block_summary(&messages);
        assert!(summary.contains("User: Can you inspect Cargo.toml?"));
        assert!(summary.contains("Tool: executed 'read_file'"));
        assert!(summary.contains("Agent: Found the workspace members in Cargo.toml."));
    }
}
