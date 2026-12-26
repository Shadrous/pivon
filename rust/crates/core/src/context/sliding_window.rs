use crate::attachments::{MessageAttachment, ModelInput};
use crate::context::budget::ContextBudget;
use crate::context::injected_memory::InjectedMemory;
use crate::context::token_counter::TokenCounter;
use crate::engine::{ChatMessage, MessageMedia, MessageRole, ToolCall};
use anyhow::Result;
use pivon_memory::{MemoryRecord, MessageRecord, SummaryRecord};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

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
    /// Original estimate retained for calibration against the local tokenizer.
    pub estimated_input_tokens: usize,
    pub tokenized_input_tokens: Option<usize>,
    /// Input tokens used for admission, including tools
    /// and framing but excluding the response reserve.
    pub assembled_tokens: usize,
    /// Input plus the effective response reserve.
    pub request_total_tokens: usize,
    /// Whether the final request fits the configured context capacity.
    pub fits_context: bool,
}

impl ContextAccounting {
    pub(crate) fn apply_prompt_count(&mut self, input: usize) {
        self.tokenized_input_tokens = Some(input);
        self.assembled_tokens = input;
        self.request_total_tokens = input.saturating_add(self.generation_reserve);
        self.fits_context = self.request_total_tokens <= self.total_context;
    }

    /// Notes added after the history was planned can overrun the window by a
    /// few tokens. Take those from the reply, up to an eighth of it, instead
    /// of failing the whole answer.
    pub(crate) fn absorb_small_overflow(&mut self) {
        let over = self.request_total_tokens.saturating_sub(self.total_context);
        if over > 0 && over <= self.generation_reserve / 8 {
            self.generation_reserve -= over;
            self.request_total_tokens = self.total_context;
            self.fits_context = true;
        }
    }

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

        for message in messages.iter().skip(1) {
            let tokens = token_counter.estimate_message(message);
            if is_explicit_memory_message(message) {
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

        // The model-independent conversation prefix / suffix estimate.
        // Keep it visible instead of hiding it in system.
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
            estimated_input_tokens: assembled_tokens,
            tokenized_input_tokens: None,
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
    /// What was shortened or left out, for the next plan of the same request.
    pub plan: HistoryPlan,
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
    pub(crate) project_root: Option<&'a str>,
    pub(crate) explicit_memories: &'a [MemoryRecord],
    /// What the loaded model reads besides text and what it costs.
    pub(crate) model_input: &'a ModelInput,
    /// The previous plan of the same request, or an empty one.
    pub(crate) earlier_plan: &'a HistoryPlan,
}

/// How the calls of one request were shown last. Each plan of a request starts
/// from the one before it, so a result that was shortened or left out stays
/// that way, also when the room for the history gets smaller in between.
#[derive(Debug, Clone, Default)]
pub struct HistoryPlan {
    /// By the ID of the message that holds the calls.
    views: HashMap<String, UnitView>,
    /// Single results shown as pointers in a step that is otherwise in full.
    held_back: HashSet<String>,
}

#[derive(Debug, Clone, Copy)]
struct HistoryUnit {
    start: usize,
    end: usize,
    complete: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnitView {
    Full,
    /// Long tool results are shown as pointers.
    Shortened,
    LeftOut,
}

impl SlidingWindow {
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
            project_root,
            explicit_memories,
            model_input,
            earlier_plan,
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
        let summary_text = Self::format_summary_block(summaries).map(|summary| {
            match super::ledger::build_session_ledger(branch_messages) {
                Some(ledger) => format!("{ledger}\n\n{summary}"),
                None => summary,
            }
        });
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

        // Fold >=3 read-only tool-call bursts in older exchanges *before*
        // history_units / budget selection so older turns are not evicted for
        // unfolded tool noise.
        let folded_records = super::ledger::fold_read_only_burst_records(branch_messages);
        let working_messages = &folded_records;
        let history_units = Self::history_units(working_messages);
        let latest_user_index = working_messages
            .iter()
            .rposition(|message| message.role == "user");
        let mandatory_unit = latest_user_index.and_then(|message_index| {
            history_units
                .iter()
                .position(|unit| unit.start <= message_index && message_index < unit.end)
        });
        let message_tokens = |index: usize, keep_media: bool, shorten: bool| {
            let message = &working_messages[index];
            token_counter.estimate_message(&Self::convert_record_to_chat_message(
                message,
                shorten,
                model_input,
                keep_media,
            ))
        };
        let mandatory_tokens = mandatory_unit
            .map(|unit_index| {
                let unit = history_units[unit_index];
                (unit.start..unit.end)
                    .map(|index| message_tokens(index, true, false))
                    .sum()
            })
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
            project_root,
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
        let first_current = mandatory_unit.map_or(history_units.len(), |index| index + 1);
        let mut views = Self::earlier_views(
            &history_units,
            first_current,
            latest_user_index.unwrap_or(working_messages.len()),
        );
        let earlier_tokens: usize = (0..first_current)
            .filter(|index| history_units[*index].complete && Some(*index) != mandatory_unit)
            .map(|index| {
                let unit = history_units[index];
                (unit.start..unit.end)
                    .map(|at| message_tokens(at, false, views[index] == UnitView::Shortened))
                    .sum::<usize>()
            })
            .sum();
        // Earlier exchanges keep their place, up to half of the room.
        let room = working_budget.saturating_sub(mandatory_tokens);
        let room = room.saturating_sub(earlier_tokens).max(room / 2);
        let held_back = Self::held_back_results(
            &history_units[first_current..],
            working_messages,
            room,
            earlier_plan,
            |index, shorten| message_tokens(index, false, shorten),
        );
        let size_of = |unit: HistoryUnit, keep_media: bool, shorten: bool| -> usize {
            (unit.start..unit.end)
                .map(|index| message_tokens(index, keep_media, shorten || held_back[index]))
                .sum()
        };
        let unit_id = |unit: HistoryUnit| working_messages[unit.start].id.as_str();
        Self::plan_current(
            &history_units[first_current..],
            &mut views[first_current..],
            room,
            |unit| earlier_plan.views.get(unit_id(unit)).copied(),
            |unit, shorten| size_of(unit, false, shorten),
        );
        let mut accumulated_tokens = 0;

        // Reserve the latest user prompt before considering optional history.
        // This prevents a later response group from consuming the space needed
        // by the current prompt when reopening a session mid-turn.
        if let Some(unit_index) = mandatory_unit {
            let unit = history_units[unit_index];
            if !unit.complete || mandatory_tokens > working_budget {
                anyhow::bail!(
                    "Context capacity exceeded: the current user prompt cannot fit in the configured request budget"
                );
            }
            selected_units[unit_index] = true;
            keep_media[unit_index] = true;
            accumulated_tokens = mandatory_tokens;
        }

        for unit_index in (0..history_units.len()).rev() {
            if Some(unit_index) == mandatory_unit {
                continue;
            }

            let unit = history_units[unit_index];
            if !unit.complete || views[unit_index] == UnitView::LeftOut {
                continue;
            }

            let unit_tokens = size_of(unit, false, views[unit_index] == UnitView::Shortened);
            if accumulated_tokens + unit_tokens <= working_budget {
                selected_units[unit_index] = true;
                accumulated_tokens += unit_tokens;
            } else if unit_index < first_current {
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
            let shorten = views[unit_index] == UnitView::Shortened;
            let extra = size_of(unit, true, shorten).saturating_sub(size_of(unit, false, shorten));
            if extra > 0 && accumulated_tokens + extra <= working_budget {
                keep_media[unit_index] = true;
                accumulated_tokens += extra;
            }
        }

        for (unit_index, unit) in history_units.iter().enumerate() {
            if !selected_units[unit_index] {
                continue;
            }
            for index in unit.start..unit.end {
                final_messages.push(Self::convert_record_to_chat_message(
                    &working_messages[index],
                    views[unit_index] == UnitView::Shortened || held_back[index],
                    model_input,
                    keep_media[unit_index],
                ));
            }
        }

        // 5. Check if older turns outside the window need background compaction
        let first_selected_index = history_units
            .iter()
            .enumerate()
            .filter(|(index, _)| selected_units[*index])
            .map(|(_, unit)| unit.start)
            .min()
            .and_then(|folded_idx| {
                let first_id = &working_messages[folded_idx].id;
                branch_messages.iter().position(|msg| &msg.id == first_id)
            })
            .unwrap_or(branch_messages.len());
        let older_messages = &branch_messages[..first_selected_index];
        let max_covered_end = summaries
            .iter()
            .filter(|summary| summary.level == 1)
            .filter_map(|summary| {
                let end_id = summary.end_message_id.as_deref()?;
                let end_idx = older_messages.iter().position(|msg| msg.id == end_id)?;
                if let Some(start_id) = summary.start_message_id.as_deref() {
                    let start_idx = older_messages.iter().position(|msg| msg.id == start_id)?;
                    if start_idx > end_idx {
                        return None;
                    }
                }
                Some(end_idx + 1)
            })
            .max()
            .unwrap_or(0);
        let messages_to_compact = older_messages[max_covered_end..].to_vec();
        let needs_compaction = !messages_to_compact.is_empty();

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

        let plan = HistoryPlan {
            views: history_units[first_current..]
                .iter()
                .zip(&views[first_current..])
                .filter(|(unit, _)| unit.complete)
                .map(|(unit, view)| (unit_id(*unit).to_owned(), *view))
                .collect(),
            held_back: working_messages
                .iter()
                .zip(&held_back)
                .filter(|(_, held_back)| **held_back)
                .map(|(message, _)| message.id.clone())
                .collect(),
        };
        Ok(AssembledContext {
            messages: final_messages,
            total_tokens: accounting.assembled_tokens,
            needs_compaction,
            messages_to_compact,
            accounting,
            plan,
        })
    }

    /// Results to show as pointers because the calls made in one step return
    /// more than fits. The others stay in full: were all of them shortened, the
    /// model would ask for all of them again and never see any. A result that
    /// is too large on its own is a pointer the model can read in parts.
    fn held_back_results(
        current: &[HistoryUnit],
        messages: &[MessageRecord],
        room: usize,
        earlier_plan: &HistoryPlan,
        size: impl Fn(usize, bool) -> usize,
    ) -> Vec<bool> {
        let mut held_back: Vec<bool> = messages
            .iter()
            .map(|message| earlier_plan.held_back.contains(&message.id))
            .collect();
        for unit in current.iter().filter(|unit| unit.complete) {
            // The first message holds the calls.
            let results = unit.start + 1..unit.end;
            let limit = if results.len() < 2 {
                room
            } else {
                room - room / 4
            };
            let shown: usize = (unit.start..unit.end)
                .map(|index| size(index, held_back[index]))
                .sum();
            if shown <= limit {
                continue;
            }
            let mut used: usize = (unit.start..unit.end).map(|index| size(index, true)).sum();
            for index in
                results.filter(|index| !earlier_plan.held_back.contains(&messages[*index].id))
            {
                let extra = size(index, false).saturating_sub(size(index, true));
                if used + extra <= limit {
                    used += extra;
                } else {
                    held_back[index] = true;
                }
            }
        }
        held_back
    }

    /// How the units before the current request are shown: long results become
    /// pointers in all but the last few messages before the latest user
    /// message (`latest_user`). Units of the current request start in full.
    fn earlier_views(
        units: &[HistoryUnit],
        first_current: usize,
        latest_user: usize,
    ) -> Vec<UnitView> {
        const RECENT_MESSAGES: usize = 3;
        units
            .iter()
            .enumerate()
            .map(|(index, unit)| {
                if index < first_current && unit.end + RECENT_MESSAGES <= latest_user {
                    UnitView::Shortened
                } else {
                    UnitView::Full
                }
            })
            .collect()
    }

    /// How each step of the current request is shown.
    ///
    /// Results stay in full while there is room; then the oldest are shortened
    /// together, and when even that is too much, the oldest calls are left out
    /// together. The steps in between only add to the end of the prompt, so the
    /// engine does not read all of it again. A part of the room is kept for the
    /// thinking and notes the engine adds. Steps the request already planned
    /// (`known`) are never shown larger than before.
    fn plan_current(
        units: &[HistoryUnit],
        views: &mut [UnitView],
        room: usize,
        known: impl Fn(HistoryUnit) -> Option<UnitView>,
        size: impl Fn(HistoryUnit, bool) -> usize,
    ) {
        let last_known = units.iter().rposition(|unit| known(*unit).is_some());
        let full = room - room / 4;
        let mut used = 0;
        let mut oldest_full = 0;
        let mut oldest_kept = 0;
        for newest in 0..units.len() {
            if !units[newest].complete {
                continue;
            }
            views[newest] = known(units[newest]).unwrap_or(UnitView::Full);
            used += match views[newest] {
                UnitView::Full => size(units[newest], false),
                UnitView::Shortened => size(units[newest], true),
                UnitView::LeftOut => 0,
            };
            if used <= full || last_known.is_some_and(|last| newest < last) {
                continue;
            }
            while oldest_full < newest && used > full / 2 {
                if units[oldest_full].complete && views[oldest_full] == UnitView::Full {
                    views[oldest_full] = UnitView::Shortened;
                    used = used.saturating_sub(size(units[oldest_full], false))
                        + size(units[oldest_full], true);
                }
                oldest_full += 1;
            }
            // Calls may use the kept part too before the oldest go.
            if used <= room {
                continue;
            }
            while oldest_kept < newest && used > full {
                if units[oldest_kept].complete && views[oldest_kept] == UnitView::Shortened {
                    views[oldest_kept] = UnitView::LeftOut;
                    used = used.saturating_sub(size(units[oldest_kept], true));
                }
                oldest_kept += 1;
            }
        }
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

    /// Format summary records into a concise, token-bounded prompt injection block.
    fn format_summary_block(summaries: &[SummaryRecord]) -> Option<String> {
        const MAX_LIVE_SUMMARY_CHARS: usize = 2400; // ~600 tokens hard cap so bloated summaries never trigger Context capacity exceeded
        if summaries.is_empty() {
            return None;
        }

        // Prefer the latest Level 2 executive summary if available, appending any
        // newer Level 1 summaries that haven't been rolled up yet.
        let raw =
            if let Some((l2_idx, l2)) = summaries.iter().enumerate().rfind(|(_, s)| s.level == 2) {
                let covered_l1_idx = l2.end_message_id.as_deref().and_then(|end_id| {
                    summaries
                        .iter()
                        .rposition(|s| s.level == 1 && s.end_message_id.as_deref() == Some(end_id))
                });
                let mut block = l2.summary_text.clone();
                for (idx, sum) in summaries.iter().enumerate() {
                    if sum.level != 1 {
                        continue;
                    }
                    let after_l2 = idx > l2_idx
                        || covered_l1_idx.is_some_and(|cov_idx| idx > cov_idx)
                        || (covered_l1_idx.is_none() && sum.created_at > l2.created_at);
                    if after_l2 {
                        if !block.is_empty() {
                            block.push('\n');
                        }
                        block.push_str(&sum.summary_text);
                    }
                }
                block
            } else {
                // Otherwise concatenate Level 1 block summaries
                let mut block = String::new();
                for sum in summaries.iter().filter(|s| s.level == 1) {
                    block.push_str(&sum.summary_text);
                    block.push('\n');
                }
                block
            };

        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let total_chars = trimmed.chars().count();
        if total_chars <= MAX_LIVE_SUMMARY_CHARS {
            Some(trimmed.to_string())
        } else {
            let skip = total_chars - MAX_LIVE_SUMMARY_CHARS;
            let start_byte = trimmed
                .char_indices()
                .nth(skip)
                .map_or(trimmed.len(), |(idx, _)| idx);
            let tail_slice = &trimmed[start_byte..];
            let clean_tail = tail_slice
                .find('\n')
                .and_then(|nl| {
                    let after = tail_slice[nl + 1..].trim_start_matches('\n');
                    (!after.is_empty()).then_some(after)
                })
                .unwrap_or(tail_slice);
            Some(format!(
                "[Earlier summary truncated; use recall_history for older details.]\n{clean_tail}"
            ))
        }
    }

    /// Convert a SQLite MessageRecord into a runtime ChatMessage, applying
    /// a pointer in place of a long tool result when `shorten`. Attachments the model reads are
    /// kept as media when `keep_media`; the rest become text placeholders
    /// ahead of the message text.
    fn convert_record_to_chat_message(
        rec: &MessageRecord,
        shorten: bool,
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
            if shorten && role == MessageRole::Tool && text.len() > 400 {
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

        // Scrubbed turns (Forget = Deletion) have `content = None` in SQLite.
        // Non-assistant messages must always carry a string `content` for
        // OpenAI-compatible chat templates while preserving turn alternation.
        if role != MessageRole::Assistant && content.is_none() && media.attachments.is_empty() {
            content = Some("[removed by user]".to_string());
        }

        let tool_calls = rec
            .tool_calls_json
            .as_deref()
            .and_then(|json_str| serde_json::from_str::<Vec<ToolCall>>(json_str).ok());

        let sent_at = (role == MessageRole::User)
            .then(|| chrono::DateTime::from_timestamp(rec.created_at as i64, 0))
            .flatten()
            .map(|time| crate::config::local_minute(&time.with_timezone(&chrono::Local)));

        ChatMessage {
            role,
            content,
            name: rec.name.clone(),
            tool_call_id: rec.tool_call_id.clone(),
            tool_calls,
            reasoning_content: None,
            media,
            sent_at,
        }
    }
}

#[cfg(test)]
mod tests;
