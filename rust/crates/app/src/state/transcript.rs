//! Turn persisted message records into display items: user prompts,
//! answers (with the evidence their turn's tools returned), tool requests and
//! tool results. Old text-only records get no invented sources.

use pivon_memory::MessageRecord;
use pivon_memory::SourceEvidence;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct ToolCallView {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TranscriptItem {
    User {
        id: String,
        content: String,
        scrubbed: bool,
    },
    Assistant {
        id: String,
        content: String,
        thought: Option<String>,
        sources: Vec<SourceEvidence>,
        scrubbed: bool,
    },
    ToolRequest {
        id: String,
        calls: Vec<ToolCallView>,
    },
    ToolResult {
        name: String,
        output: String,
        outcome: Option<pivon_memory::ToolOutcomeStatus>,
    },
}

fn decode_sources(json: Option<&str>) -> Vec<SourceEvidence> {
    json.filter(|json| !json.trim().is_empty())
        .and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default()
}

fn decode_calls(json: Option<&str>) -> Vec<ToolCallView> {
    let Some(Value::Array(calls)) = json.and_then(|json| serde_json::from_str::<Value>(json).ok())
    else {
        return Vec::new();
    };
    calls
        .iter()
        .filter_map(|call| {
            let id = call.get("id")?.as_str()?.to_string();
            let function = call.get("function");
            let name = function
                .and_then(|f| f.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let arguments = function
                .and_then(|f| f.get("arguments"))
                .map(|args| match args {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                })
                .unwrap_or_default();
            Some(ToolCallView {
                id,
                name,
                arguments,
            })
        })
        .collect()
}

fn is_envelope(message: &MessageRecord) -> bool {
    message.role == "assistant"
        && message.content.as_deref().unwrap_or("").trim().is_empty()
        && message.tool_calls_json.is_some()
}

/// Evidence for one answer: its own sources plus tool results whose calls
/// were requested earlier in the same turn.
fn sources_for_turn(messages: &[MessageRecord], index: usize) -> Vec<SourceEvidence> {
    let mut first = index;
    while first > 0 && messages[first - 1].role != "user" {
        first -= 1;
    }
    let mut sources = decode_sources(messages[index].sources_json.as_deref());
    let call_ids: Vec<String> = messages[first..=index]
        .iter()
        .filter(|m| m.role == "assistant")
        .flat_map(|m| decode_calls(m.tool_calls_json.as_deref()))
        .map(|call| call.id)
        .collect();
    for message in &messages[first..=index] {
        if message.role == "tool"
            && message
                .tool_call_id
                .as_ref()
                .is_some_and(|id| call_ids.contains(id))
        {
            sources.extend(decode_sources(message.sources_json.as_deref()));
        }
    }
    sources
}

/// A user message as shown: one `[image: name]` line per attachment, then
/// the text.
pub fn with_attachment_names(
    text: &str,
    attachments: &[pivon_core::attachments::MessageAttachment],
) -> String {
    if attachments.is_empty() {
        return text.to_string();
    }
    let mut shown: Vec<String> = attachments.iter().map(|a| a.placeholder()).collect();
    if !text.is_empty() {
        shown.push(String::new());
        shown.push(text.to_string());
    }
    shown.join("\n")
}

pub fn build(
    messages: &[MessageRecord],
    thought_for: impl Fn(&str) -> Option<String>,
) -> Vec<TranscriptItem> {
    messages
        .iter()
        .enumerate()
        .filter_map(|(index, message)| {
            let content = message.content.clone().unwrap_or_default();
            if message.scrubbed {
                return match message.role.as_str() {
                    "user" => Some(TranscriptItem::User {
                        id: message.id.clone(),
                        content: String::new(),
                        scrubbed: true,
                    }),
                    "assistant" => Some(TranscriptItem::Assistant {
                        id: message.id.clone(),
                        content: String::new(),
                        thought: None,
                        sources: Vec::new(),
                        scrubbed: true,
                    }),
                    _ => None,
                };
            }
            match message.role.as_str() {
                "user" => Some(TranscriptItem::User {
                    id: message.id.clone(),
                    scrubbed: message.scrubbed,
                    content: with_attachment_names(
                        &content,
                        &pivon_core::attachments::MessageAttachment::list_from_json(
                            message.attachments_json.as_deref(),
                        ),
                    ),
                }),
                "tool" => Some(TranscriptItem::ToolResult {
                    name: message.name.clone().unwrap_or_default(),
                    output: content,
                    outcome: message.tool_outcome,
                }),
                "assistant" if is_envelope(message) => Some(TranscriptItem::ToolRequest {
                    id: message.id.clone(),
                    calls: decode_calls(message.tool_calls_json.as_deref()),
                }),
                "assistant" => Some(TranscriptItem::Assistant {
                    id: message.id.clone(),
                    thought: thought_for(&content).filter(|t| t.trim() != content.trim()),
                    sources: sources_for_turn(messages, index),
                    content,
                    scrubbed: message.scrubbed,
                }),
                _ => None,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, role: &str, content: &str) -> MessageRecord {
        MessageRecord {
            id: id.into(),
            session_id: "s".into(),
            parent_message_id: None,
            role: role.into(),
            content: Some(content.into()),
            name: None,
            tool_call_id: None,
            tool_calls_json: None,
            sources_json: None,
            attachments_json: None,
            tool_outcome: None,
            token_count: 0,
            created_at: 0,
            scrubbed: false,
        }
    }

    fn source(url: &str) -> String {
        serde_json::json!([{
            "source_id": "1", "url": url, "title": "t", "snippet": "s", "domain": "example.org",
            "provider": "searxng", "relevance_score": 0.5, "rank_score": 0.5,
            "domain_prior_score": 0.0, "legacy_rating_count": 0,
            "domain_preference": null, "preference_available": true
        }])
        .to_string()
    }

    #[test]
    fn answer_collects_sources_from_its_turn_only() {
        let mut envelope = record("a1", "assistant", "");
        envelope.tool_calls_json = Some(
            r#"[{"id":"c1","function":{"name":"search","arguments":"{\"query\":\"x\"}"}}]"#.into(),
        );
        let mut tool = record("t1", "tool", "results");
        tool.tool_call_id = Some("c1".into());
        tool.name = Some("search".into());
        tool.sources_json = Some(source("https://example.org/a"));
        let mut stray = record("t0", "tool", "old");
        stray.tool_call_id = Some("other".into());
        stray.sources_json = Some(source("https://example.org/old"));
        let messages = vec![
            record("u0", "user", "earlier"),
            stray,
            record("u1", "user", "q"),
            envelope,
            tool,
            record("a2", "assistant", "answer"),
        ];
        let items = build(&messages, |_| None);
        let TranscriptItem::Assistant { sources, .. } = items.last().unwrap() else {
            panic!()
        };
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].url, "https://example.org/a");
        assert!(
            matches!(items[3], TranscriptItem::ToolRequest { ref calls, .. } if calls[0].name == "search")
        );
    }

    #[test]
    fn thought_is_attached_but_not_when_equal_to_answer() {
        let messages = vec![record("u", "user", "q"), record("a", "assistant", "same")];
        let items = build(&messages, |_| Some("same".into()));
        assert!(matches!(
            &items[1],
            TranscriptItem::Assistant { thought: None, .. }
        ));
        let items = build(&messages, |_| Some("reasoning".into()));
        assert!(matches!(
            &items[1],
            TranscriptItem::Assistant {
                thought: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn scrubbed_turns_carry_flag_and_drop_content() {
        let mut user = record("u", "user", "secret");
        user.scrubbed = true;
        let mut answer = record("a", "assistant", "secret answer");
        answer.scrubbed = true;
        let items = build(&[user, answer], |_| None);
        assert!(matches!(
            &items[0],
            TranscriptItem::User { scrubbed: true, content, .. } if content.is_empty()
        ));
        assert!(matches!(
            &items[1],
            TranscriptItem::Assistant { scrubbed: true, content, .. } if content.is_empty()
        ));
    }
}
