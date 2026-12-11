//! Builds the content-free usage journal record for one request
//! (`pivon_memory::journal`). It reads engine events and keeps only
//! names, codes, counts and categories: never prompts, answers, argument
//! values or tool output.

use crate::config::PivonConfig;
use crate::engine::{ChatMessage, ToolEngineEvent};
use crate::thinking::ThinkingMode;
use pivon_memory::journal::RequestRecord;
use std::time::Instant;

pub struct JournalBuilder {
    record: RequestRecord,
    started: Instant,
}

impl JournalBuilder {
    pub fn start(
        config: &PivonConfig,
        messages: &[ChatMessage],
        available_tools: &[String],
    ) -> Self {
        let route = crate::routing::route_tools(messages, available_tools).class();
        let level = config.normalized_thinking_level();
        let thinking = match config.thinking_mode() {
            ThinkingMode::Off => "off".to_string(),
            ThinkingMode::On => format!("on:{level}"),
        };
        let now = chrono::Local::now();
        let mut signals = Vec::new();
        let num_loops = config.effective_num_loops();
        if num_loops > 1 {
            signals.push(format!("num_loops:{num_loops}"));
        }
        Self {
            record: RequestRecord {
                at_unix_ms: now.timestamp_millis(),
                day: now.format("%Y-%m-%d").to_string(),
                model: config.model_file.clone(),
                engine: format!("{:?}", config.engine.kind).to_lowercase(),
                route: route.to_string(),
                thinking,
                signals,
                turns: 1,
                ..Default::default()
            },
            started: Instant::now(),
        }
    }

    pub fn observe(&mut self, event: &ToolEngineEvent<'_>) {
        let record = &mut self.record;
        match event {
            ToolEngineEvent::AssistantToolCalls { .. } => record.turns += 1,
            ToolEngineEvent::CallingTool {
                name, arguments, ..
            } => {
                record.tools.push((*name).to_string());
                let mut keys: Vec<&str> = arguments
                    .as_object()
                    .map(|object| object.keys().map(String::as_str).collect())
                    .unwrap_or_default();
                keys.sort_unstable();
                record
                    .argument_keys
                    .push(format!("{name}:{}", keys.join(",")));
            }
            ToolEngineEvent::ToolResult {
                success, output, ..
            } => {
                if !success {
                    record
                        .error_categories
                        .push(error_category(output).to_string());
                }
            }
            ToolEngineEvent::GenerationStopped { reason } => {
                record.signals.push(format!("stopped:{}", reason.label()));
            }
            ToolEngineEvent::RepeatedToolFailure { count, .. } => {
                record.signals.push(format!("repeated_failure:{count}"));
            }
            ToolEngineEvent::Decision { code } => record.signals.push((*code).to_string()),
            ToolEngineEvent::ModelRequest { metrics } => {
                if let Some(prompt) = metrics.prompt_tokens {
                    record.prompt_tokens =
                        Some(record.prompt_tokens.unwrap_or(0).saturating_add(prompt));
                }
                if let Some(cached) = metrics.cached_tokens {
                    record.cached_tokens =
                        Some(record.cached_tokens.unwrap_or(0).saturating_add(cached));
                }
            }
        }
    }

    /// The finished record; `outcome` is answered, error or cancelled.
    pub fn finish(mut self, outcome: &str) -> RequestRecord {
        self.record.latency_ms = self.started.elapsed().as_millis() as u64;
        self.record.outcome = outcome.to_string();
        self.record
    }
}

/// A fixed category for a failed tool call; the error text is not kept.
pub fn error_category(output: &str) -> &'static str {
    let lower = output.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    if has(&["denied", "rejected", "not approved", "safe mode"]) {
        "denied"
    } else if has(&["not found", "no such", "does not exist", "missing file"]) {
        "not_found"
    } else if has(&[
        "unknown",
        "invalid",
        "missing",
        "must be",
        "expected",
        "parameter",
        "argument",
    ]) {
        "invalid_arguments"
    } else if has(&[
        "timed out",
        "timeout",
        "network",
        "connection",
        "unavailable",
        "internet",
    ]) {
        "unavailable"
    } else {
        "other"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn records_names_and_codes_but_no_content() {
        let config = PivonConfig::default();
        let messages = vec![ChatMessage::user(
            "Remind me to call Ayşe at 6, my PIN is 4817",
        )];
        let tools = vec!["search".to_string(), "schedule_task".to_string()];
        let mut builder = JournalBuilder::start(&config, &messages, &tools);
        builder.observe(&ToolEngineEvent::CallingTool {
            call_id: "1",
            name: "schedule_task",
            raw_arguments: "{}",
            arguments: &json!({"description": "call Ayşe", "schedule_expr": "18:00"}),
        });
        builder.observe(&ToolEngineEvent::ToolResult {
            call_id: "1",
            name: "schedule_task",
            output: "Invalid schedule_expr '18:00' for Ayşe",
            success: false,
            outcome: pivon_memory::ToolOutcomeStatus::Failed,
            sources: &[],
        });
        builder.observe(&ToolEngineEvent::Decision {
            code: "skipped_repeat",
        });
        let record = builder.finish("answered");
        assert_eq!(record.route, "general");
        assert_eq!(
            record.argument_keys,
            vec!["schedule_task:description,schedule_expr"]
        );
        assert_eq!(record.error_categories, vec!["invalid_arguments"]);
        assert_eq!(record.signals, vec!["skipped_repeat"]);
        let stored = serde_json::to_string(&record).unwrap();
        for secret in ["Ayşe", "4817", "18:00", "call"] {
            assert!(!stored.contains(secret), "{secret} leaked into {stored}");
        }
    }

    #[test]
    fn records_num_loops_signal_when_active() {
        let mut config = PivonConfig::default();
        config.engine.kind = crate::engines::EngineKind::OpenaiCompatible;
        config.engine.external_loop_heads = true;
        let model = config.model_file.clone();
        config.set_loop_head_config(
            &model,
            crate::config::ModelLoopHeadConfig {
                loop_head_id: Some("lfm3-1.7b-loophead-preview".to_string()),
                depth: crate::loop_heads::LoopDepth::Balanced,
            },
        );
        let builder = JournalBuilder::start(&config, &[ChatMessage::user("hi")], &[]);
        let record = builder.finish("answered");
        assert!(record.signals.contains(&"num_loops:2".to_string()));
    }

    #[test]
    fn accumulates_prompt_and_cached_tokens_across_turns() {
        let config = PivonConfig::default();
        let mut builder = JournalBuilder::start(&config, &[ChatMessage::user("hi")], &[]);
        builder.observe(&ToolEngineEvent::ModelRequest {
            metrics: &crate::engine::ModelRequestMetrics {
                turn: 0,
                outcome: crate::engine::ModelRequestOutcome::Completed,
                prompt_tokens: Some(1000),
                prompt_evaluated_tokens: Some(200),
                cached_tokens: Some(800),
                completion_tokens: Some(50),
                prompt_ms: None,
                predicted_ms: None,
                elapsed_ms: 100,
                ..Default::default()
            },
        });
        builder.observe(&ToolEngineEvent::ModelRequest {
            metrics: &crate::engine::ModelRequestMetrics {
                turn: 1,
                outcome: crate::engine::ModelRequestOutcome::Completed,
                prompt_tokens: Some(1150),
                prompt_evaluated_tokens: Some(150),
                cached_tokens: Some(1000),
                completion_tokens: Some(40),
                prompt_ms: None,
                predicted_ms: None,
                elapsed_ms: 80,
                ..Default::default()
            },
        });
        let record = builder.finish("answered");
        assert_eq!(record.prompt_tokens, Some(2150));
        assert_eq!(record.cached_tokens, Some(1800));
    }
}
