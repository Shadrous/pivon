use crate::context::budget::ContextBudget;
use crate::context::injected_memory::InjectedMemory;
use crate::context::smart_truncator::SmartTruncator;
use crate::context::token_counter::TokenCounter;
use crate::engine::{ChatMessage, MessageRole, ToolCall};
use piertanova_memory::{MessageRecord, SummaryRecord};
use serde_json::Value;

/// Token accounting captured from one concrete outgoing request.
///
/// Estimates include message/schema framing from the local estimator and
/// describe only the request assembled by this call, not the stored branch.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ContextAccounting {
    /// Configured model context capacity for this request.
    pub total_context: usize,
    /// Response reserve actually sent as `max_tokens`.
    pub generation_reserve: usize,
    /// Message framing estimate kept separate from semantic partitions.
    pub framing_tokens: usize,
    pub system_tokens: usize,
    pub tool_schema_tokens: usize,
    pub skills_tokens: usize,
    pub convo_tokens: usize,
    pub summary_tokens: usize,
    pub injected_tokens: usize,
    pub injected_memory_chunks: usize,
    pub included_history_messages: usize,
    /// Input tokens estimated for the final request payload, including tools
    /// and framing but excluding the response reserve.
    pub assembled_tokens: usize,
    /// Input plus the effective response reserve.
    pub request_total_tokens: usize,
    /// Whether the final request fits the configured context capacity.
    pub fits_context: bool,
}

impl ContextAccounting {
    /// Account for the exact messages and tool schema that are about to cross
    /// the HTTP boundary. `semantic` carries the summary/RAG partitions from
    /// context assembly; those blocks live inside the final system message.
    pub fn for_request(
        messages: &[ChatMessage],
        tools_schema: Option<&Value>,
        token_counter: &TokenCounter,
        semantic: &Self,
        total_context: usize,
        generation_reserve: usize,
    ) -> Self {
        let system_message_tokens = messages
            .first()
            .filter(|message| message.role == MessageRole::System)
            .map(|message| token_counter.estimate_message(message))
            .unwrap_or_default();
        let tool_schema_tokens = token_counter.estimate_tools(tools_schema);
        let mut skills_tokens = 0;
        let mut convo_tokens = 0;
        let mut included_history_messages = 0;

        for message in messages.iter().skip(1) {
            included_history_messages += 1;
            let tokens = token_counter.estimate_message(message);
            if message.role == MessageRole::Tool && message.name.as_deref() == Some("read_skills") {
                skills_tokens += tokens;
            } else {
                convo_tokens += tokens;
            }
        }

        // estimate_messages adds the model-independent conversation prefix /
        // suffix estimate. Keep it visible instead of hiding it in system.
        let framing_tokens = 2;
        let system_tokens = system_message_tokens.saturating_sub(
            semantic
                .summary_tokens
                .saturating_add(semantic.injected_tokens),
        );
        let assembled_tokens = system_message_tokens
            + tool_schema_tokens
            + skills_tokens
            + convo_tokens
            + framing_tokens;
        let request_total_tokens = assembled_tokens.saturating_add(generation_reserve);

        Self {
            total_context,
            generation_reserve,
            framing_tokens,
            system_tokens,
            tool_schema_tokens,
            skills_tokens,
            convo_tokens,
            summary_tokens: semantic.summary_tokens,
            injected_tokens: semantic.injected_tokens,
            injected_memory_chunks: semantic.injected_memory_chunks,
            included_history_messages,
            assembled_tokens,
            request_total_tokens,
            fits_context: request_total_tokens <= total_context,
        }
    }
}

/// Result of assembling a conversation context for model inference.
#[derive(Debug, Clone)]
pub struct AssembledContext {
    /// Final list of formatted ChatMessages ready to send to llama-server.
    pub messages: Vec<ChatMessage>,
    /// Total estimated tokens for the assembled messages.
    pub total_tokens: usize,
    /// Whether background summarization is needed for older messages outside the window.
    pub needs_compaction: bool,
    /// Older messages that fell outside the sliding window and should be compacted.
    pub messages_to_compact: Vec<MessageRecord>,
    /// Partitioned estimate for exactly this assembled request.
    pub accounting: ContextAccounting,
}

/// Dynamic sliding window context assembler.
pub struct SlidingWindow;

impl SlidingWindow {
    /// Assemble the full context prompt respecting the model's budget ceiling.
    pub fn assemble(
        system_prompt: &str,
        injected_memory: &InjectedMemory,
        summaries: &[SummaryRecord],
        branch_messages: &[MessageRecord],
        budget: &ContextBudget,
        token_counter: &TokenCounter,
        tools_schema: Option<&Value>,
    ) -> AssembledContext {
        let mut final_messages = Vec::new();

        // 1. System Prompt + Injected Knowledge
        let mut combined_system_text = system_prompt.to_string();

        if let Some(injected_block) = injected_memory.render_prompt_block() {
            combined_system_text.push_str("\n\n");
            combined_system_text.push_str(&injected_block);
        }

        // 2. Attach Level 2 or latest Level 1 Hierarchical Summaries
        let summary_text = Self::format_summary_block(summaries);
        if let Some(ref sum_content) = summary_text {
            combined_system_text.push_str("\n\n<conversation_summary>\n");
            combined_system_text.push_str(sum_content);
            combined_system_text.push_str("\n</conversation_summary>");
        }

        let system_msg = ChatMessage::system(&combined_system_text);
        let combined_system_tokens = token_counter.estimate_message(&system_msg);
        let summary_tokens = summary_text
            .as_ref()
            .map(|text| token_counter.estimate_text(text))
            .unwrap_or_default();
        let injected_tokens = injected_memory.token_count(token_counter);
        // Keep the message framing and separator estimate with the system
        // partition while reporting summary and RAG blocks separately.
        let tool_schema_tokens = token_counter.estimate_tools(tools_schema);
        final_messages.push(system_msg);

        // 3. Compute available token capacity for raw sliding window turns
        let working_budget = budget.working_window_budget(
            combined_system_tokens + 2,
            tool_schema_tokens,
            0, // Summary tokens are already part of combined system_msg
            0, // Injected tokens are already part of combined system_msg
        );

        // 4. Iterate backward from latest turns to oldest turns
        let mut window_messages: Vec<ChatMessage> = Vec::new();
        let mut accumulated_tokens = 0;
        let mut split_index = branch_messages.len();

        for (i, msg_rec) in branch_messages.iter().enumerate().rev() {
            let is_recent = (branch_messages.len().saturating_sub(1) - i) < 4;

            let chat_msg = Self::convert_record_to_chat_message(msg_rec, is_recent);
            let msg_tokens = token_counter.estimate_message(&chat_msg);

            if accumulated_tokens + msg_tokens <= working_budget {
                accumulated_tokens += msg_tokens;
                window_messages.push(chat_msg);
                split_index = i;
            } else {
                // Window capacity reached
                break;
            }
        }

        // Restore chronological order for sliding window turns
        window_messages.reverse();
        final_messages.extend(window_messages);

        // 5. Check if older turns outside the window need background compaction
        let older_messages = if split_index > 0 {
            branch_messages[..split_index].to_vec()
        } else {
            Vec::new()
        };

        let needs_compaction = !older_messages.is_empty()
            || budget.needs_compaction(
                accumulated_tokens,
                combined_system_tokens + 2,
                tool_schema_tokens,
                0,
                0,
            );

        let semantic_accounting = ContextAccounting {
            summary_tokens,
            injected_tokens,
            injected_memory_chunks: injected_memory.len(),
            ..ContextAccounting::default()
        };
        let accounting = ContextAccounting::for_request(
            &final_messages,
            tools_schema,
            token_counter,
            &semantic_accounting,
            budget.total_context,
            budget.generation_reserve,
        );

        AssembledContext {
            messages: final_messages,
            total_tokens: accounting.assembled_tokens,
            needs_compaction,
            messages_to_compact: older_messages,
            accounting,
        }
    }

    /// Format summary records into a concise prompt injection block.
    fn format_summary_block(summaries: &[SummaryRecord]) -> Option<String> {
        if summaries.is_empty() {
            return None;
        }

        // Prefer Level 2 executive summary if available
        if let Some(l2) = summaries.iter().find(|s| s.level == 2) {
            return Some(l2.summary_text.clone());
        }

        // Otherwise concatenate Level 1 block summaries
        let mut block = String::new();
        for sum in summaries.iter().filter(|s| s.level == 1) {
            block.push_str(&sum.summary_text);
            block.push('\n');
        }

        if block.trim().is_empty() {
            None
        } else {
            Some(block.trim().to_string())
        }
    }

    /// Convert a SQLite MessageRecord into a runtime ChatMessage, applying smart tool truncation to older turns.
    fn convert_record_to_chat_message(rec: &MessageRecord, is_recent: bool) -> ChatMessage {
        let role = match rec.role.as_str() {
            "user" => MessageRole::User,
            "assistant" => MessageRole::Assistant,
            "tool" => MessageRole::Tool,
            _ => MessageRole::System,
        };

        let content = rec.content.clone().map(|text| {
            if !is_recent && role == MessageRole::Tool {
                let tool_name = rec.name.as_deref().unwrap_or("tool");
                SmartTruncator::truncate(tool_name, &text, 400)
            } else {
                text
            }
        });

        let tool_calls = rec
            .tool_calls_json
            .as_deref()
            .and_then(|json_str| serde_json::from_str::<Vec<ToolCall>>(json_str).ok());

        ChatMessage {
            role,
            content,
            name: rec.name.clone(),
            tool_call_id: rec.tool_call_id.clone(),
            tool_calls,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grounding_is_reserved_before_filling_history() {
        let budget = ContextBudget::new(2048, 512);
        let counter = TokenCounter::new("127.0.0.1", 1);
        let mut injected = InjectedMemory::new();
        injected.add(crate::context::injected_memory::InjectedChunk {
            id: "fixture".into(),
            source_path: "fixture.md".into(),
            content: "grounding reference ".repeat(120),
            score: 1.0,
            pinned: false,
        });
        let history: Vec<_> = (0..40)
            .map(|i| MessageRecord {
                id: format!("m{i}"),
                session_id: "fixture".into(),
                parent_message_id: None,
                role: "user".into(),
                content: Some("history word ".repeat(20)),
                tool_calls_json: None,
                tool_call_id: None,
                name: None,
                token_count: 0,
                created_at: i,
            })
            .collect();
        let assembled =
            SlidingWindow::assemble("system", &injected, &[], &history, &budget, &counter, None);
        assert!(assembled.accounting.injected_tokens > 0);
        assert!(assembled.accounting.included_history_messages > 0);
        assert!(
            assembled.total_tokens + budget.generation_reserve <= budget.total_context,
            "request {} + reserve {} exceeds {}",
            assembled.total_tokens,
            budget.generation_reserve,
            budget.total_context
        );
    }

    #[test]
    fn test_sliding_window_assembly_and_budget_respect() {
        let budget = ContextBudget::new(4096, 1024);
        let token_counter = TokenCounter::new("127.0.0.1", 8080);
        let injected_memory = InjectedMemory::new();
        let summaries = Vec::new();

        // Create 20 conversation messages
        let mut messages = Vec::new();
        for i in 1..=20 {
            messages.push(MessageRecord {
                id: format!("m{}", i),
                session_id: "s1".to_string(),
                parent_message_id: if i > 1 {
                    Some(format!("m{}", i - 1))
                } else {
                    None
                },
                role: if i % 2 == 1 {
                    "user".to_string()
                } else {
                    "assistant".to_string()
                },
                content: Some(format!(
                    "This is message turn {} with detailed explanation content repeating...",
                    i
                )),
                name: None,
                tool_call_id: None,
                tool_calls_json: None,
                token_count: 20,
                created_at: i as u64 * 100,
            });
        }

        let assembled = SlidingWindow::assemble(
            "System instructions",
            &injected_memory,
            &summaries,
            &messages,
            &budget,
            &token_counter,
            None,
        );

        assert!(!assembled.messages.is_empty());
        assert_eq!(assembled.messages[0].role, MessageRole::System);
        assert_eq!(
            assembled
                .messages
                .iter()
                .filter(|message| message.role == MessageRole::System)
                .count(),
            1,
            "Gemma chat templates require one leading system message"
        );
        assert!(assembled.total_tokens < budget.total_context);
    }
}
