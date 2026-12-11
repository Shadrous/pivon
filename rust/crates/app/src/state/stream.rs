//! Presentation state for one running chat request. It lives per session, so
//! a stream keeps updating while another session is displayed.

use pivon_api::chat::StreamEvent;
use pivon_core::context::ContextStats;
use pivon_memory::SourceEvidence;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct ToolActivity {
    pub call_id: String,
    pub name: String,
    pub arguments: Value,
    pub output: Option<String>,
    pub success: Option<bool>,
    pub outcome: Option<pivon_memory::ToolOutcomeStatus>,
    pub sources: Vec<SourceEvidence>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PendingApproval {
    pub request_id: String,
    pub tool_name: String,
    pub arguments: Value,
}

impl PendingApproval {
    /// Approval ids are `<stream>:<tool call id>`.
    fn matches_call(&self, call_id: &str) -> bool {
        let approved = self
            .request_id
            .split_once(':')
            .map(|(_, id)| id)
            .unwrap_or(&self.request_id);
        approved == call_id
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionStream {
    pub stream_id: u64,
    pub prompt: String,
    pub response: String,
    pub thought: String,
    pub tools: Vec<ToolActivity>,
    pub context: Option<ContextStats>,
    pub generating: bool,
    pub thinking: bool,
    pub terminal: bool,
    pub approval: Option<PendingApproval>,
    pub resolving_approval: bool,
    pub approval_decision: Option<bool>,
    pub approval_error: Option<String>,
    pub terminal_status: Option<String>,
}

impl SessionStream {
    pub fn new(stream_id: u64, prompt: String, thinking: bool) -> Self {
        Self {
            stream_id,
            prompt,
            response: String::new(),
            thought: String::new(),
            tools: Vec::new(),
            context: None,
            generating: true,
            thinking,
            terminal: false,
            approval: None,
            resolving_approval: false,
            approval_decision: None,
            approval_error: None,
            terminal_status: None,
        }
    }

    fn clear_approval(&mut self) {
        self.approval = None;
        self.resolving_approval = false;
        self.approval_decision = None;
        self.approval_error = None;
    }

    fn finish(&mut self, status: Option<String>) {
        self.generating = false;
        self.thinking = false;
        self.terminal = true;
        self.terminal_status = status;
        self.clear_approval();
    }

    /// Apply one event. Returns true when the stream reached a terminal state.
    pub fn apply(&mut self, event: StreamEvent) -> bool {
        if self.terminal {
            return false;
        }
        match event {
            StreamEvent::Token { delta } => {
                self.thinking = false;
                self.response.push_str(&delta);
            }
            StreamEvent::ThoughtDelta { delta } => {
                self.thinking = true;
                self.thought.push_str(&delta);
            }
            StreamEvent::Retract { text } => {
                if self.response.ends_with(&text) {
                    self.response.truncate(self.response.len() - text.len());
                }
            }
            StreamEvent::ToolStarted {
                tool_call_id,
                tool_name,
                arguments,
            } => {
                if self
                    .approval
                    .as_ref()
                    .is_some_and(|approval| approval.matches_call(&tool_call_id))
                {
                    self.clear_approval();
                }
                self.tools.push(ToolActivity {
                    call_id: tool_call_id,
                    name: tool_name,
                    arguments,
                    output: None,
                    success: None,
                    outcome: None,
                    sources: Vec::new(),
                });
            }
            StreamEvent::ToolFinished {
                tool_call_id,
                output,
                success,
                outcome,
                sources,
                ..
            } => {
                if let Some(tool) = self
                    .tools
                    .iter_mut()
                    .rev()
                    .find(|tool| tool.call_id == tool_call_id && tool.output.is_none())
                {
                    tool.output = Some(output);
                    tool.success = Some(success);
                    tool.outcome = Some(outcome);
                    tool.sources = sources;
                }
                if self
                    .approval
                    .as_ref()
                    .is_some_and(|approval| approval.matches_call(&tool_call_id))
                {
                    self.clear_approval();
                }
            }
            StreamEvent::ContextUpdate { stats } => self.context = Some(stats),
            StreamEvent::ModelRequest { .. } => {}
            // Acceptance is handled by the submit loop, not stream state.
            StreamEvent::UserMessageRecorded { .. } => {}
            StreamEvent::ToolApprovalRequired {
                request_id,
                tool_name,
                arguments,
            } => {
                self.approval = Some(PendingApproval {
                    request_id,
                    tool_name,
                    arguments,
                });
                self.resolving_approval = false;
                self.approval_decision = None;
                self.approval_error = None;
            }
            StreamEvent::Completed { full_content } => {
                if self.response.trim().is_empty() && !full_content.trim().is_empty() {
                    self.response = full_content;
                }
                self.finish(None);
                return true;
            }
            StreamEvent::Cancelled => {
                let status = if self.response.trim().is_empty() {
                    "Generation stopped before a response was produced."
                } else {
                    "Generation stopped. The partial response was kept."
                };
                self.finish(Some(status.into()));
                return true;
            }
            StreamEvent::Error { message } => {
                self.response.push_str(&format!("\n\n[Error: {message}]"));
                self.finish(Some(
                    "The stream failed. Any partial response was kept.".into(),
                ));
                return true;
            }
        }
        false
    }

    /// The event channel closed without a terminal event.
    pub fn closed_early(&mut self, error: Option<String>) {
        if self.terminal {
            return;
        }
        match error {
            Some(error) => {
                self.response
                    .push_str(&format!("\n\n[Stream error: {error}]"));
                self.finish(Some(
                    "The stream failed. Any partial response was kept.".into(),
                ));
            }
            None => {
                self.response
                    .push_str("\n\n[Stream closed before completion]");
                self.finish(Some(
                    "The stream closed early. Any partial response was kept.".into(),
                ));
            }
        }
    }

    /// Sources gathered by this request's tools.
    pub fn sources(&self) -> Vec<SourceEvidence> {
        self.tools
            .iter()
            .flat_map(|tool| tool.sources.clone())
            .collect()
    }
}

/// Human-facing tool labels with a safe fallback for MCP tools.
pub fn friendly_tool_name(id: &str) -> String {
    let known = match id.trim() {
        "search" => Some("Web search"),
        "read_file" => Some("Read file"),
        "write_file" => Some("Write file"),
        "shell_exec" => Some("Run command"),
        "ripgrep_search" => Some("Search files"),
        "rag_search" => Some("Search memory"),
        "read_skills" => Some("Read skill"),
        "find_skills" => Some("Find skills"),
        "install_skill" => Some("Install skill"),
        "get_current_time" => Some("Check time"),
        "memory" => Some("Manage memory"),
        "knowledge_search" => Some("Search knowledge"),
        "hardware_diagnostics" => Some("Hardware status"),
        "schedule_task" => Some("Schedule task"),
        "list_scheduled_tasks" => Some("View schedules"),
        "cancel_scheduled_task" => Some("Cancel schedule"),
        "set_scheduled_task_enabled" => Some("Update schedule"),
        "delete_scheduled_task" => Some("Delete schedule"),
        "" => Some("Operation"),
        _ => None,
    };
    if let Some(label) = known {
        return label.to_string();
    }
    let cleaned: String = id
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '.' | '-'))
        .map(|c| if c == '_' || c == '-' { ' ' } else { c })
        .collect();
    let words: Vec<String> = cleaned
        .split_whitespace()
        .map(|word| {
            if word.eq_ignore_ascii_case("mcp") {
                "MCP".to_string()
            } else {
                let mut chars = word.chars();
                chars
                    .next()
                    .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                    .unwrap_or_default()
            }
        })
        .collect();
    if words.is_empty() {
        "External tool".into()
    } else {
        words.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn stream() -> SessionStream {
        SessionStream::new(7, "hi".into(), true)
    }

    #[test]
    fn tokens_and_thoughts_accumulate() {
        let mut s = stream();
        s.apply(StreamEvent::ThoughtDelta { delta: "hm".into() });
        assert!(s.thinking);
        s.apply(StreamEvent::Token {
            delta: "Hel".into(),
        });
        s.apply(StreamEvent::Token { delta: "lo".into() });
        assert_eq!(s.response, "Hello");
        assert_eq!(s.thought, "hm");
        assert!(!s.thinking);
    }

    #[test]
    fn approval_clears_when_its_tool_starts() {
        let mut s = stream();
        s.apply(StreamEvent::ToolApprovalRequired {
            request_id: "7:call-1".into(),
            tool_name: "write_file".into(),
            arguments: json!({}),
        });
        assert!(s.approval.is_some());
        s.apply(StreamEvent::ToolStarted {
            tool_call_id: "call-2".into(),
            tool_name: "search".into(),
            arguments: json!({}),
        });
        assert!(s.approval.is_some(), "another call must not clear it");
        s.apply(StreamEvent::ToolStarted {
            tool_call_id: "call-1".into(),
            tool_name: "write_file".into(),
            arguments: json!({}),
        });
        assert!(s.approval.is_none());
    }

    #[test]
    fn tool_finished_updates_latest_open_call() {
        let mut s = stream();
        for _ in 0..2 {
            s.apply(StreamEvent::ToolStarted {
                tool_call_id: "c".into(),
                tool_name: "search".into(),
                arguments: json!({}),
            });
        }
        s.apply(StreamEvent::ToolFinished {
            tool_call_id: "c".into(),
            tool_name: "search".into(),
            output: "done".into(),
            success: true,
            outcome: pivon_memory::ToolOutcomeStatus::VerifiedSuccess,
            sources: vec![],
        });
        assert!(s.tools[0].output.is_none());
        assert_eq!(s.tools[1].output.as_deref(), Some("done"));
    }

    #[test]
    fn completed_uses_full_content_when_no_tokens_arrived() {
        let mut s = stream();
        assert!(s.apply(StreamEvent::Completed {
            full_content: "Final".into()
        }));
        assert_eq!(s.response, "Final");
        assert!(s.terminal && !s.generating);
        assert!(!s.apply(StreamEvent::Token {
            delta: "late".into()
        }));
        assert_eq!(s.response, "Final");
    }

    #[test]
    fn cancel_and_error_keep_partial_output_with_status() {
        let mut s = stream();
        s.apply(StreamEvent::Token {
            delta: "part".into(),
        });
        s.apply(StreamEvent::Cancelled);
        assert_eq!(
            s.terminal_status.as_deref(),
            Some("Generation stopped. The partial response was kept.")
        );
        let mut e = stream();
        e.apply(StreamEvent::Error {
            message: "boom".into(),
        });
        assert!(e.response.contains("[Error: boom]"));
        let mut c = stream();
        c.closed_early(None);
        assert!(c.terminal && c.response.contains("closed before completion"));
    }

    #[test]
    fn tool_names_are_friendly() {
        assert_eq!(friendly_tool_name("search"), "Web search");
        assert_eq!(friendly_tool_name("web_search"), "Web Search");
        assert_eq!(friendly_tool_name("page_reader"), "Page Reader");
        assert_eq!(friendly_tool_name("mcp_github-issues"), "MCP Github Issues");
        assert_eq!(friendly_tool_name("<>"), "External tool");
    }
}
