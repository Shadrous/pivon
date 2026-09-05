use crate::context::token_counter::TokenCounter;
use anyhow::Result;
use piertanova_memory::{MessageRecord, MetadataStore, SummaryRecord};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tracing::{debug, error, info};

/// Hierarchical conversation summarizer for Level 1 (block) and Level 2 (session) compaction.
#[derive(Debug, Clone)]
pub struct HierarchicalSummarizer {
    token_counter: TokenCounter,
    server_host: String,
    server_port: u16,
    model_name: String,
}

impl HierarchicalSummarizer {
    /// Create a new HierarchicalSummarizer.
    pub fn new(
        token_counter: TokenCounter,
        server_host: impl Into<String>,
        server_port: u16,
        model_name: impl Into<String>,
    ) -> Self {
        Self {
            token_counter,
            server_host: server_host.into(),
            server_port,
            model_name: model_name.into(),
        }
    }

    /// Generate a Level 1 block summary from a slice of messages.
    pub async fn summarize_block(&self, messages: &[MessageRecord]) -> Result<String> {
        if messages.is_empty() {
            return Ok(String::new());
        }

        // Format message history for summarization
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
            // Truncate long individual turns in the transcript to prevent prompt blowup
            let truncated_preview = if content_preview.len() > 600 {
                format!("{}...", &content_preview[..600])
            } else {
                content_preview.to_string()
            };

            transcript.push_str(&format!("{}: {}\n", role_name, truncated_preview));
        }

        let prompt = format!(
            "Distill the following dialogue turns into a concise factual summary (bullet points) highlighting the user goals, actions taken, tools used, and key decisions:\n\n{}\n\nSummary:",
            transcript
        );

        // Attempt LLM generation first
        match self.call_llm_summary(&prompt).await {
            Ok(summary) if !summary.trim().is_empty() => Ok(summary.trim().to_string()),
            Err(e) => {
                debug!("LLM summarization failed ({}), using heuristic fallback", e);
                Ok(Self::heuristic_block_summary(messages))
            }
            _ => Ok(Self::heuristic_block_summary(messages)),
        }
    }

    /// Generate a Level 2 executive session summary from multiple Level 1 block summaries.
    pub async fn summarize_session(&self, level1_summaries: &[SummaryRecord]) -> Result<String> {
        if level1_summaries.is_empty() {
            return Ok(String::new());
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
            Ok(summary) if !summary.trim().is_empty() => Ok(summary.trim().to_string()),
            Err(e) => {
                debug!(
                    "LLM Level 2 summarization failed ({}), using heuristic fallback",
                    e
                );
                Ok(Self::heuristic_session_summary(level1_summaries))
            }
            _ => Ok(Self::heuristic_session_summary(level1_summaries)),
        }
    }

    /// Call llama-server chat completion endpoint for quick summarization.
    async fn call_llm_summary(&self, prompt: &str) -> Result<String> {
        let _lease = crate::process::ProcessRegistry::global()
            .acquire_inference_lease()
            .await?;
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .build()?;

        let url = format!(
            "http://{}:{}/v1/chat/completions",
            self.server_host, self.server_port
        );

        let req = serde_json::json!({
            "model": self.model_name,
            "messages": [
                {
                    "role": "system",
                    "content": "You are a concise, objective assistant that summarizes technical conversations."
                },
                {
                    "role": "user",
                    "content": prompt
                }
            ],
            "temperature": 0.2,
            "max_tokens": 512,
            "stream": false
        });

        let resp = client.post(&url).json(&req).send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("llama-server error: {}", resp.status());
        }

        #[derive(serde::Deserialize)]
        struct Choice {
            message: Msg,
        }
        #[derive(serde::Deserialize)]
        struct Msg {
            content: Option<String>,
        }
        #[derive(serde::Deserialize)]
        struct Response {
            choices: Vec<Choice>,
        }

        let parsed: Response = resp.json().await?;
        let text = parsed
            .choices
            .into_iter()
            .next()
            .and_then(|c| c.message.content)
            .unwrap_or_default();

        Ok(text)
    }

    /// Fast, deterministic algorithmic heuristic for block summarization.
    pub fn heuristic_block_summary(messages: &[MessageRecord]) -> String {
        let mut bullet_points = Vec::new();

        for msg in messages {
            if msg.role == "user" {
                if let Some(ref text) = msg.content {
                    let first_line = text.lines().next().unwrap_or("").trim();
                    let preview = if first_line.len() > 100 {
                        format!("{}...", &first_line[..97])
                    } else {
                        first_line.to_string()
                    };
                    if !preview.is_empty() {
                        bullet_points.push(format!("• User: {}", preview));
                    }
                }
            } else if msg.role == "tool" {
                let name = msg.name.as_deref().unwrap_or("tool");
                bullet_points.push(format!("• Tool: executed '{}'", name));
            } else if msg.role == "assistant" {
                if let Some(ref text) = msg.content {
                    if !text.is_empty() && bullet_points.len() < 8 {
                        let first_line = text.lines().next().unwrap_or("").trim();
                        let preview = if first_line.len() > 120 {
                            format!("{}...", &first_line[..117])
                        } else {
                            first_line.to_string()
                        };
                        bullet_points.push(format!("• Agent: {}", preview));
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

    /// Fast heuristic for combining Level 1 summaries into Level 2 executive summary.
    pub fn heuristic_session_summary(level1_summaries: &[SummaryRecord]) -> String {
        let mut text = String::from("Session Summary:\n");
        for sum in level1_summaries {
            text.push_str(&format!("{}\n", sum.summary_text.trim()));
        }
        text
    }

    /// Offload summarization to a background task using tokio::spawn with SQLite state tracking.
    pub fn spawn_background_compaction(
        self: Arc<Self>,
        metadata_store: MetadataStore,
        session_id: String,
        messages_to_compact: Vec<MessageRecord>,
    ) {
        tokio::spawn(async move {
            info!(
                "Starting background memory compaction for session '{}'...",
                session_id
            );

            // 1. Set is_summarizing = true
            if let Err(e) = metadata_store.set_session_summarizing(&session_id, true) {
                error!("Failed to set is_summarizing state: {}", e);
                return;
            }

            let start_id = messages_to_compact.first().map(|m| m.id.clone());
            let end_id = messages_to_compact.last().map(|m| m.id.clone());

            // 2. Generate Level 1 summary
            let summary_text = match self.summarize_block(&messages_to_compact).await {
                Ok(text) => text,
                Err(e) => {
                    error!("Error during block summarization: {}", e);
                    Self::heuristic_block_summary(&messages_to_compact)
                }
            };

            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();

            let token_count = self.token_counter.estimate_text(&summary_text);
            let summary_id = format!("sum_l1_{}_{}", now, session_id);

            let l1_record = SummaryRecord {
                id: summary_id,
                session_id: session_id.clone(),
                level: 1,
                start_message_id: start_id,
                end_message_id: end_id,
                summary_text,
                token_count,
                created_at: now,
            };

            if let Err(e) = metadata_store.save_summary(&l1_record) {
                error!("Failed to save Level 1 summary: {}", e);
            }

            // 3. If there are multiple Level 1 summaries, consolidate into Level 2
            if let Ok(all_l1) = metadata_store.get_summaries(&session_id, Some(1)) {
                if all_l1.len() >= 2 {
                    if let Ok(l2_text) = self.summarize_session(&all_l1).await {
                        let l2_tokens = self.token_counter.estimate_text(&l2_text);
                        let l2_record = SummaryRecord {
                            id: format!("sum_l2_{}_{}", now, session_id),
                            session_id: session_id.clone(),
                            level: 2,
                            start_message_id: None,
                            end_message_id: None,
                            summary_text: l2_text,
                            token_count: l2_tokens,
                            created_at: now,
                        };
                        let _ = metadata_store.save_summary(&l2_record);
                    }
                }
            }

            // 4. Reset is_summarizing = false
            let _ = metadata_store.set_session_summarizing(&session_id, false);
            info!(
                "Background memory compaction completed for session '{}'.",
                session_id
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_heuristic_block_summary() {
        let messages = vec![
            MessageRecord {
                id: "m1".to_string(),
                session_id: "s1".to_string(),
                parent_message_id: None,
                role: "user".to_string(),
                content: Some("Can you inspect Cargo.toml?".to_string()),
                name: None,
                tool_call_id: None,
                tool_calls_json: None,
                token_count: 8,
                created_at: 1,
            },
            MessageRecord {
                id: "m2".to_string(),
                session_id: "s1".to_string(),
                parent_message_id: Some("m1".to_string()),
                role: "tool".to_string(),
                content: Some("[package] name = test".to_string()),
                name: Some("read_file".to_string()),
                tool_call_id: Some("c1".to_string()),
                tool_calls_json: None,
                token_count: 10,
                created_at: 2,
            },
            MessageRecord {
                id: "m3".to_string(),
                session_id: "s1".to_string(),
                parent_message_id: Some("m2".to_string()),
                role: "assistant".to_string(),
                content: Some("Found the workspace members in Cargo.toml.".to_string()),
                name: None,
                tool_call_id: None,
                tool_calls_json: None,
                token_count: 12,
                created_at: 3,
            },
        ];

        let summary = HierarchicalSummarizer::heuristic_block_summary(&messages);
        assert!(summary.contains("User: Can you inspect Cargo.toml?"));
        assert!(summary.contains("Tool: executed 'read_file'"));
        assert!(summary.contains("Agent: Found the workspace members in Cargo.toml."));
    }
}
