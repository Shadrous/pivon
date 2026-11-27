use crate::attachments::{MessageAttachment, ModelInput};
use crate::context::budget::ContextBudget;
use crate::context::injected_memory::InjectedMemory;
use crate::context::token_counter::TokenCounter;
use crate::engine::{ChatMessage, MessageMedia, MessageRole, ToolCall};
use anyhow::Result;
use pivon_memory::{MemoryRecord, MessageRecord, SummaryRecord};
use serde_json::Value;
use std::collections::HashSet;

pub const EXPLICIT_MEMORY_MESSAGE_NAME: &str = "confirmed_memory_reference";

/// Refresh only the ephemeral memory reference in a protocol-local request.
/// Tool envelopes/results are retained so a pre-persistence CLI turn remains
/// complete while stale memory is removed or replaced.
pub fn replace_explicit_memory_message(
    messages: &mut Vec<ChatMessage>,
    fresh_messages: &[ChatMessage],
) {
    messages.retain(|message| !is_explicit_memory_message(message));
    if let Some(memory) = fresh_messages
        .iter()
        .find(|message| is_explicit_memory_message(message))
    {
        let insert_at = usize::from(
            messages
                .first()
                .is_some_and(|message| message.role == MessageRole::System),
        );
        messages.insert(insert_at, memory.clone());
    }
}

fn is_explicit_memory_message(message: &ChatMessage) -> bool {
    message.role == MessageRole::User
        && message.name.as_deref() == Some(EXPLICIT_MEMORY_MESSAGE_NAME)
}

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
    pub explicit_memory_tokens: usize,
    pub explicit_memory_records: usize,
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
        let mut explicit_memory_tokens = 0;
        let mut explicit_memory_present = false;
        let mut included_history_messages = 0;

        let mut after_environment = false;
        for message in messages.iter().skip(1) {
            let tokens = token_counter.estimate_message(message);
            // The app-only environment exchange (block, then its short
            // acknowledgement) is sent and counted, but it is not history.
            let environment = message.role == MessageRole::User
                && message
                    .content
                    .as_deref()
                    .is_some_and(|text| text.starts_with("<host_environment>"));
            let acknowledgement = std::mem::replace(&mut after_environment, environment)
                && message.role == MessageRole::Assistant;
            if environment || acknowledgement {
                convo_tokens += tokens;
            } else if is_explicit_memory_message(message) {
                explicit_memory_tokens += tokens;
                explicit_memory_present = true;
            } else if message.role == MessageRole::Tool
                && message.name.as_deref() == Some("read_skills")
            {
                included_history_messages += 1;
                skills_tokens += tokens;
            } else {
                included_history_messages += 1;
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
        let explicit_memory_records = if explicit_memory_present {
            semantic.explicit_memory_records
        } else {
            0
        };
        let assembled_tokens = system_tokens
            + semantic.summary_tokens
            + semantic.injected_tokens
            + tool_schema_tokens
            + skills_tokens
            + convo_tokens
            + explicit_memory_tokens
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
            explicit_memory_tokens,
            explicit_memory_records,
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

pub(crate) struct AssemblyInput<'a> {
    pub(crate) system_prompt: &'a str,
    pub(crate) injected_memory: &'a InjectedMemory,
    pub(crate) summaries: &'a [SummaryRecord],
    pub(crate) branch_messages: &'a [MessageRecord],
    pub(crate) budget: &'a ContextBudget,
    pub(crate) token_counter: &'a TokenCounter,
    pub(crate) tools_schema: Option<&'a Value>,
    pub(crate) session_id: &'a str,
    pub(crate) explicit_memories: &'a [MemoryRecord],
    /// What the loaded model reads besides text and what it costs.
    pub(crate) model_input: &'a ModelInput,
}

#[derive(Debug, Clone, Copy)]
struct HistoryUnit {
    start: usize,
    end: usize,
    complete: bool,
}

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
    ) -> Result<AssembledContext> {
        Self::assemble_with_explicit_memories(AssemblyInput {
            system_prompt,
            injected_memory,
            summaries,
            branch_messages,
            budget,
            token_counter,
            tools_schema,
            session_id: "",
            explicit_memories: &[],
            model_input: &ModelInput::default(),
        })
    }

    pub(crate) fn assemble_with_explicit_memories(
        input: AssemblyInput<'_>,
    ) -> Result<AssembledContext> {
        let AssemblyInput {
            system_prompt,
            injected_memory,
            summaries,
            branch_messages,
            budget,
            token_counter,
            tools_schema,
            session_id,
            explicit_memories,
            model_input,
        } = input;

        budget.validate_explicit_memory_token_cap()?;
        let mut final_messages = Vec::new();

        // 1. System Prompt + Injected Knowledge
        let mut combined_system_text = system_prompt.to_string();

        if let Some(injected_block) = injected_memory.render_prompt_block() {
            combined_system_text.push_str("\n\n");
            combined_system_text.push_str(&injected_block);
        }

        // 2. Attach Level 2 or latest Level 1 Hierarchical Summaries
        let summary_text = match (
            Self::format_summary_block(summaries),
            super::ledger::build_session_ledger(branch_messages),
        ) {
            (Some(summary), Some(ledger)) => Some(format!("{ledger}\n\n{summary}")),
            (Some(summary), None) => Some(summary),
            (None, _) => None,
        };
        if let Some(ref sum_content) = summary_text {
            combined_system_text.push_str("\n\n<conversation_summary>\n");
            combined_system_text.push_str(sum_content);
            combined_system_text.push_str("\n</conversation_summary>");
        }

        let system_msg = ChatMessage::system(&combined_system_text);
        let summary_tokens = summary_text
            .as_ref()
            .map(|text| token_counter.estimate_text(text))
            .unwrap_or_default();
        let injected_tokens = injected_memory.token_count(token_counter);
        let tool_schema_tokens = token_counter.estimate_tools(tools_schema);

        let history_units = Self::history_units(branch_messages);
        let latest_user_index = branch_messages
            .iter()
            .rposition(|message| message.role == "user");
        let mandatory_unit = latest_user_index.and_then(|message_index| {
            history_units
                .iter()
                .position(|unit| unit.start <= message_index && message_index < unit.end)
        });
        let unit_tokens = |unit: HistoryUnit, keep_media: bool| {
            Self::unit_tokens(
                unit,
                branch_messages,
                token_counter,
                model_input,
                keep_media,
            )
        };
        let mandatory_tokens = mandatory_unit
            .map(|unit_index| unit_tokens(history_units[unit_index], true))
            .unwrap_or_default();

        // Reserve enough room for the latest user unit and the full generation
        // reserve before allocating any optional memory tokens.
        let base_system_tokens = token_counter.estimate_message(&system_msg);
        let memory_allowance = budget
            .total_context
            .saturating_sub(budget.generation_reserve)
            .saturating_sub(tool_schema_tokens)
            .saturating_sub(2)
            .saturating_sub(base_system_tokens)
            .saturating_sub(mandatory_tokens)
            .min(budget.explicit_memory_token_cap);
        let rendered_memories = crate::context::explicit_memory::render_memories(
            explicit_memories,
            session_id,
            memory_allowance,
            |text| {
                let mut message = ChatMessage::user(text);
                message.name = Some(EXPLICIT_MEMORY_MESSAGE_NAME.to_owned());
                token_counter.estimate_message(&message)
            },
        );
        let (memory_message, explicit_memory_tokens, explicit_memory_records) =
            if let Some((memory_block, token_count, record_count)) = rendered_memories {
                let mut message = ChatMessage::user(memory_block);
                message.name = Some(EXPLICIT_MEMORY_MESSAGE_NAME.to_owned());
                (Some(message), token_count, record_count)
            } else {
                (None, 0, 0)
            };

        let system_msg = ChatMessage::system(&combined_system_text);
        let combined_system_tokens = token_counter.estimate_message(&system_msg);
        final_messages.push(system_msg);
        if let Some(memory_message) = memory_message {
            final_messages.push(memory_message);
        }

        // 3. Compute available token capacity for raw sliding window turns
        let window_overhead_tokens = combined_system_tokens
            .saturating_add(explicit_memory_tokens)
            .saturating_add(2);
        let working_budget = budget.working_window_budget(
            window_overhead_tokens,
            tool_schema_tokens,
            0, // Summary tokens are already part of combined system_msg
            0, // Injected tokens are already part of combined system_msg
        );

        // 4. Select protocol-complete history units backward from the latest
        // records. An assistant tool-call envelope and all of its results are
        // one indivisible unit; orphan or incomplete tool records are never
        // eligible for a request. Older units are chosen by their text (an
        // attachment counted as its placeholder); their attachments come back
        // afterwards, newest first, while room is left. Old attachments go
        // before old text.
        let mut selected_units = vec![false; history_units.len()];
        let mut keep_media = vec![false; history_units.len()];
        let mut accumulated_tokens = 0;

        // Reserve the latest user prompt before considering optional history.
        // This prevents a later response group from consuming the space needed
        // by the current prompt when reopening a session mid-turn.
        if let Some(unit_index) = mandatory_unit {
            let unit = history_units[unit_index];
            let unit_tokens = unit_tokens(unit, true);
            if !unit.complete || unit_tokens > working_budget {
                anyhow::bail!(
                    "Context capacity exceeded: the current user prompt cannot fit in the configured request budget"
                );
            }
            selected_units[unit_index] = true;
            keep_media[unit_index] = true;
            accumulated_tokens = unit_tokens;
        }

        for unit_index in (0..history_units.len()).rev() {
            if Some(unit_index) == mandatory_unit {
                continue;
            }

            let unit = history_units[unit_index];
            if !unit.complete {
                continue;
            }

            let unit_tokens = unit_tokens(unit, false);
            let is_after_mandatory = mandatory_unit.is_some_and(|mandatory| unit_index > mandatory);
            if accumulated_tokens + unit_tokens <= working_budget {
                selected_units[unit_index] = true;
                accumulated_tokens += unit_tokens;
            } else if is_after_mandatory {
                // A post-prompt response is optional when reopening a branch;
                // skip it while continuing to protect the mandatory prompt.
                continue;
            } else {
                // Older history is a suffix selection: once the next complete
                // unit cannot fit, still older units are not useful without it.
                break;
            }
        }

        for unit_index in (0..history_units.len()).rev() {
            if !selected_units[unit_index] || keep_media[unit_index] {
                continue;
            }
            let unit = history_units[unit_index];
            let extra = unit_tokens(unit, true).saturating_sub(unit_tokens(unit, false));
            if extra > 0 && accumulated_tokens + extra <= working_budget {
                keep_media[unit_index] = true;
                accumulated_tokens += extra;
            }
        }

        for (unit_index, unit) in history_units.iter().enumerate() {
            if !selected_units[unit_index] {
                continue;
            }
            for (message_index, message) in branch_messages[unit.start..unit.end].iter().enumerate()
            {
                let absolute_index = unit.start + message_index;
                let is_recent = branch_messages.len().saturating_sub(1) - absolute_index < 4;
                final_messages.push(Self::convert_record_to_chat_message(
                    message,
                    is_recent,
                    model_input,
                    keep_media[unit_index],
                ));
            }
        }
        // Harness-automatic read-only context folding (1.20): collapse older
        // >=3 read-only investigation bursts while keeping SQLite raw history
        // intact for expandable UI inspection.
        super::ledger::fold_read_only_bursts(&mut final_messages);

        // 5. Check if older turns outside the window need background compaction
        let first_selected_index = history_units
            .iter()
            .enumerate()
            .filter(|(index, _)| selected_units[*index])
            .map(|(_, unit)| unit.start)
            .min()
            .unwrap_or(branch_messages.len());
        let older_messages = if first_selected_index > 0 {
            branch_messages[..first_selected_index].to_vec()
        } else {
            Vec::new()
        };

        let needs_compaction = !older_messages.is_empty()
            || budget.needs_compaction(
                accumulated_tokens,
                window_overhead_tokens,
                tool_schema_tokens,
                0,
                0,
            );

        let semantic_accounting = ContextAccounting {
            summary_tokens,
            injected_tokens,
            explicit_memory_tokens,
            explicit_memory_records,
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

        if latest_user_index.is_some() && mandatory_unit.is_none() {
            anyhow::bail!(
                "Context capacity exceeded: the current user prompt has no complete request unit"
            );
        }
        if !accounting.fits_context {
            anyhow::bail!(
                "Context capacity exceeded: request input {} + response reserve {} = {} > {} tokens",
                accounting.assembled_tokens,
                accounting.generation_reserve,
                accounting.request_total_tokens,
                accounting.total_context,
            );
        }

        Ok(AssembledContext {
            messages: final_messages,
            total_tokens: accounting.assembled_tokens,
            needs_compaction,
            messages_to_compact: older_messages,
            accounting,
        })
    }

    fn history_units(branch_messages: &[MessageRecord]) -> Vec<HistoryUnit> {
        let mut units = Vec::new();
        let mut index = 0;

        while index < branch_messages.len() {
            let message = &branch_messages[index];
            if message.role == "assistant" && message.tool_calls_json.is_some() {
                let parsed_calls = message
                    .tool_calls_json
                    .as_deref()
                    .and_then(|json| serde_json::from_str::<Vec<ToolCall>>(json).ok());

                if let Some(calls) = parsed_calls.filter(|calls| !calls.is_empty()) {
                    let expected_ids: HashSet<&str> =
                        calls.iter().map(|call| call.id.as_str()).collect();
                    let mut seen_ids = HashSet::new();
                    let mut cursor = index + 1;
                    let mut invalid = false;

                    while cursor < branch_messages.len() && branch_messages[cursor].role == "tool" {
                        if !invalid && seen_ids.len() < expected_ids.len() {
                            let call_id = branch_messages[cursor].tool_call_id.as_deref();
                            if call_id
                                .is_none_or(|id| !expected_ids.contains(id) || !seen_ids.insert(id))
                            {
                                invalid = true;
                            }
                            cursor += 1;
                            if !invalid && seen_ids.len() == expected_ids.len() {
                                break;
                            }
                        } else {
                            cursor += 1;
                        }
                    }

                    units.push(HistoryUnit {
                        start: index,
                        end: cursor,
                        complete: !invalid && seen_ids == expected_ids,
                    });
                    index = cursor;
                    continue;
                }

                if message.tool_calls_json.as_deref() != Some("[]") {
                    let mut cursor = index + 1;
                    while cursor < branch_messages.len() && branch_messages[cursor].role == "tool" {
                        cursor += 1;
                    }
                    units.push(HistoryUnit {
                        start: index,
                        end: cursor,
                        complete: false,
                    });
                    index = cursor;
                    continue;
                }
            }

            units.push(HistoryUnit {
                start: index,
                end: index + 1,
                complete: message.role != "tool",
            });
            index += 1;
        }

        units
    }

    fn unit_tokens(
        unit: HistoryUnit,
        branch_messages: &[MessageRecord],
        token_counter: &TokenCounter,
        model_input: &ModelInput,
        keep_media: bool,
    ) -> usize {
        (unit.start..unit.end)
            .map(|index| {
                let is_recent = branch_messages.len().saturating_sub(1) - index < 4;
                let message = Self::convert_record_to_chat_message(
                    &branch_messages[index],
                    is_recent,
                    model_input,
                    keep_media,
                );
                token_counter.estimate_message(&message)
            })
            .sum()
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

    /// Convert a SQLite MessageRecord into a runtime ChatMessage, applying
    /// smart tool truncation to older turns. Attachments the model reads are
    /// kept as media when `keep_media`; the rest become text placeholders
    /// ahead of the message text.
    fn convert_record_to_chat_message(
        rec: &MessageRecord,
        is_recent: bool,
        model_input: &ModelInput,
        keep_media: bool,
    ) -> ChatMessage {
        let role = match rec.role.as_str() {
            "user" => MessageRole::User,
            "assistant" => MessageRole::Assistant,
            "tool" => MessageRole::Tool,
            _ => MessageRole::System,
        };

        let mut content = rec.content.clone().map(|text| {
            if !is_recent && role == MessageRole::Tool && text.len() > 400 {
                let tool_name = rec.name.as_deref().unwrap_or("tool");
                super::ledger::pointerize_tool_output(&rec.id, tool_name, &text)
            } else {
                text
            }
        });

        let mut media = MessageMedia::default();
        let mut placeholders = Vec::new();
        for attachment in MessageAttachment::list_from_json(rec.attachments_json.as_deref()) {
            if keep_media && model_input.accepts(attachment.kind) {
                media.tokens += model_input.attachment_tokens(&attachment);
                media.attachments.push(attachment);
            } else {
                placeholders.push(attachment.placeholder());
            }
        }
        if !placeholders.is_empty() {
            let text = content.unwrap_or_default();
            let mut joined = placeholders.join("\n");
            if !text.is_empty() {
                joined.push_str("\n\n");
                joined.push_str(&text);
            }
            content = Some(joined);
        }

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
            reasoning_content: None,
            media,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(
        id: &str,
        role: &str,
        content: &str,
        tool_call_id: Option<&str>,
        tool_calls_json: Option<String>,
        name: Option<&str>,
    ) -> MessageRecord {
        MessageRecord {
            id: id.to_string(),
            session_id: "c01-session".to_string(),
            parent_message_id: None,
            role: role.to_string(),
            content: Some(content.to_string()),
            name: name.map(str::to_string),
            tool_call_id: tool_call_id.map(str::to_string),
            tool_calls_json,
            sources_json: None,
            attachments_json: None,
            token_count: 0,
            created_at: 0,
        }
    }

    fn two_calls() -> String {
        serde_json::to_string(&vec![
            ToolCall {
                id: "call_a".to_string(),
                call_type: "function".to_string(),
                function: crate::engine::FunctionCall {
                    name: "first_tool".to_string(),
                    arguments: "{}".to_string(),
                },
            },
            ToolCall {
                id: "call_b".to_string(),
                call_type: "function".to_string(),
                function: crate::engine::FunctionCall {
                    name: "second_tool".to_string(),
                    arguments: "{}".to_string(),
                },
            },
        ])
        .unwrap()
    }

    #[test]
    fn explicit_memory_refresh_replaces_only_the_ephemeral_message() {
        let mut old_memory = ChatMessage::user("old confirmed memory");
        old_memory.name = Some(EXPLICIT_MEMORY_MESSAGE_NAME.to_owned());
        let mut fresh_memory = ChatMessage::user("fresh confirmed memory");
        fresh_memory.name = Some(EXPLICIT_MEMORY_MESSAGE_NAME.to_owned());
        let mut messages = vec![
            ChatMessage::system("system"),
            old_memory,
            ChatMessage::user("latest user prompt"),
            ChatMessage::assistant("tool call envelope"),
            ChatMessage::tool("tool result", "call-1", "fixture"),
        ];

        replace_explicit_memory_message(
            &mut messages,
            &[ChatMessage::system("fresh system"), fresh_memory],
        );
        assert_eq!(messages.len(), 5);
        assert_eq!(
            messages[1].name.as_deref(),
            Some(EXPLICIT_MEMORY_MESSAGE_NAME)
        );
        assert_eq!(
            messages[1].content.as_deref(),
            Some("fresh confirmed memory")
        );
        assert_eq!(messages[2].content.as_deref(), Some("latest user prompt"));
        assert_eq!(messages[3].content.as_deref(), Some("tool call envelope"));
        assert_eq!(messages[4].content.as_deref(), Some("tool result"));

        replace_explicit_memory_message(&mut messages, &[ChatMessage::system("fresh system")]);
        assert_eq!(messages.len(), 4);
        assert!(messages
            .iter()
            .all(|message| !is_explicit_memory_message(message)));
        assert_eq!(messages[1].content.as_deref(), Some("latest user prompt"));
        assert_eq!(messages[2].content.as_deref(), Some("tool call envelope"));
        assert_eq!(messages[3].content.as_deref(), Some("tool result"));
    }

    #[test]
    fn old_attachments_go_before_old_text() {
        let image = |name: &str, id: char| MessageAttachment {
            id: id.to_string().repeat(64),
            name: name.into(),
            mime: "image/png".into(),
            kind: crate::attachments::MediaKind::Image,
            bytes: 10,
            width: Some(640),
            height: Some(480),
            duration_ms: None,
        };
        let mut old = record("m1", "user", "What is in this chart?", None, None, None);
        old.attachments_json = MessageAttachment::list_to_json(&[image("old.png", 'a')]);
        let reply = record("m2", "assistant", "A rising line.", None, None, None);
        let mut latest = record("m3", "user", "And this one?", None, None, None);
        latest.attachments_json = MessageAttachment::list_to_json(&[image("new.png", 'b')]);
        let history = vec![old, reply, latest];
        let input = ModelInput {
            modalities: crate::attachments::InputModalities {
                image: true,
                ..Default::default()
            },
            profile: crate::attachments::MediaProfile {
                fixed_image_tokens: Some(2000),
                ..Default::default()
            },
            ..Default::default()
        };
        let assemble = |context: usize, input: &ModelInput| {
            SlidingWindow::assemble_with_explicit_memories(AssemblyInput {
                system_prompt: "system",
                injected_memory: &InjectedMemory::new(),
                summaries: &[],
                branch_messages: &history,
                budget: &ContextBudget::new(context, 1024),
                token_counter: &TokenCounter::new("127.0.0.1", 1),
                tools_schema: None,
                session_id: "s",
                explicit_memories: &[],
                model_input: input,
            })
            .unwrap()
            .messages
        };
        // Room for one image: the latest keeps it, the older message keeps
        // its text with a placeholder.
        let tight = assemble(4096, &input);
        let first = tight
            .iter()
            .find(|m| m.content.as_deref().unwrap_or("").contains("chart"))
            .unwrap();
        assert!(first.media.attachments.is_empty());
        assert_eq!(
            first.content.as_deref(),
            Some("[image: old.png]\n\nWhat is in this chart?")
        );
        let last = tight.last().unwrap();
        assert_eq!(last.media.attachments.len(), 1);
        assert_eq!(last.media.tokens, 2002);
        // Room for both.
        let roomy = assemble(16384, &input);
        assert_eq!(
            roomy
                .iter()
                .map(|m| m.media.attachments.len())
                .sum::<usize>(),
            2
        );
        // A text-only model sees placeholders only.
        let text_only = assemble(16384, &ModelInput::default());
        assert!(text_only.iter().all(|m| m.media.attachments.is_empty()));
        assert_eq!(
            text_only.last().unwrap().content.as_deref(),
            Some("[image: new.png]\n\nAnd this one?")
        );
    }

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
                sources_json: None,
                attachments_json: None,
                tool_call_id: None,
                name: None,
                token_count: 0,
                created_at: i,
            })
            .collect();
        let assembled =
            SlidingWindow::assemble("system", &injected, &[], &history, &budget, &counter, None)
                .unwrap();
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
                sources_json: None,
                attachments_json: None,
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
        )
        .unwrap();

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

    #[test]
    fn large_tool_group_is_omitted_as_a_whole_and_latest_prompt_is_retained() {
        let budget = ContextBudget::new(2048, 512);
        let counter = TokenCounter::new("127.0.0.1", 9);
        let calls = serde_json::to_string(&vec![ToolCall {
            id: "old_call".to_string(),
            call_type: "function".to_string(),
            function: crate::engine::FunctionCall {
                name: "old_tool".to_string(),
                arguments: "{}".to_string(),
            },
        }])
        .unwrap();
        let history = vec![
            record(
                "old-assistant",
                "assistant",
                &"large old context ".repeat(2_000),
                None,
                Some(calls),
                None,
            ),
            record(
                "old-tool",
                "tool",
                "small result",
                Some("old_call"),
                None,
                Some("old_tool"),
            ),
            record("latest", "user", "next prompt", None, None, None),
        ];

        let assembled = SlidingWindow::assemble(
            "system",
            &InjectedMemory::new(),
            &[],
            &history,
            &budget,
            &counter,
            None,
        )
        .unwrap();

        assert!(assembled
            .messages
            .iter()
            .any(|message| message.content.as_deref() == Some("next prompt")));
        assert!(!assembled
            .messages
            .iter()
            .any(|message| message.role == MessageRole::Tool));
        assert!(!assembled.messages.iter().any(|message| {
            message.role == MessageRole::Assistant && message.tool_calls.is_some()
        }));
    }

    #[test]
    fn fitting_multi_call_group_keeps_envelope_and_all_results() {
        let budget = ContextBudget::new(4096, 512);
        let counter = TokenCounter::new("127.0.0.1", 9);
        let history = vec![
            record("user", "user", "run both", None, None, None),
            record("assistant", "assistant", "", None, Some(two_calls()), None),
            record(
                "tool-a",
                "tool",
                "first result",
                Some("call_a"),
                None,
                Some("first_tool"),
            ),
            record(
                "tool-b",
                "tool",
                "second result",
                Some("call_b"),
                None,
                Some("second_tool"),
            ),
            record("latest", "user", "continue", None, None, None),
        ];

        let assembled = SlidingWindow::assemble(
            "system",
            &InjectedMemory::new(),
            &[],
            &history,
            &budget,
            &counter,
            None,
        )
        .unwrap();
        let messages = &assembled.messages;
        let assistant_index = messages
            .iter()
            .position(|message| message.tool_calls.is_some())
            .expect("assistant envelope must be selected");
        let selected_tools = &messages[assistant_index + 1..assistant_index + 3];
        assert_eq!(selected_tools.len(), 2);
        assert!(selected_tools
            .iter()
            .all(|message| message.role == MessageRole::Tool));
        assert!(messages
            .iter()
            .any(|message| message.content.as_deref() == Some("continue")));
    }

    #[test]
    fn oversized_latest_prompt_returns_capacity_error_instead_of_system_only_request() {
        let budget = ContextBudget::new(2048, 512);
        let counter = TokenCounter::new("127.0.0.1", 9);
        let history = vec![record(
            "latest",
            "user",
            &"latest prompt ".repeat(10_000),
            None,
            None,
            None,
        )];

        let error = SlidingWindow::assemble(
            "system",
            &InjectedMemory::new(),
            &[],
            &history,
            &budget,
            &counter,
            None,
        )
        .expect_err("latest prompt overflow must be explicit");
        assert!(error.to_string().contains("current user prompt"));
    }
}
