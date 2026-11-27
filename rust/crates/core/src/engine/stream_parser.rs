use super::protocol::{FunctionCall, StreamChunkEvent, ToolCall};
use crate::tool_dispatch::ToolDispatcher;
use serde_json::{json, Value};

/// Incrementally separates model reasoning tags from answer text.
///
/// llama-server may split an opening or closing tag across SSE chunks. Keeping
/// the partial tag in this parser prevents it from leaking into the visible
/// response while still forwarding thought text as soon as it is available.
pub(super) struct StreamTextParser {
    buffer: String,
    pub(super) in_thought: bool,
    /// Answer text sent so far, so it can be taken back when a stray
    /// closing tag shows it was a draft.
    sent: String,
}

#[derive(Default)]
pub(super) struct PartialToolCall {
    pub(super) id: String,
    pub(super) call_type: String,
    pub(super) name: String,
    pub(super) arguments: String,
}

impl StreamTextParser {
    pub(super) fn new() -> Self {
        Self {
            buffer: String::new(),
            in_thought: false,
            sent: String::new(),
        }
    }

    pub(super) fn process<F>(&mut self, chunk: &str, emit: &mut F, full_content: &mut String)
    where
        F: FnMut(StreamChunkEvent),
    {
        self.buffer.push_str(chunk);

        loop {
            if self.in_thought {
                if let Some((index, tag_len)) =
                    find_first_tag(&self.buffer, &["</thought>", "</think>"])
                {
                    self.emit_thought(&self.buffer[..index], emit);
                    self.buffer.drain(..index + tag_len);
                    self.in_thought = false;
                    continue;
                }

                let keep = partial_tag_suffix_length(&self.buffer, &["</thought>", "</think>"]);
                let emit_len = self.buffer.len().saturating_sub(keep);
                if emit_len > 0 {
                    let text = self.buffer[..emit_len].to_string();
                    self.buffer.drain(..emit_len);
                    self.emit_thought(&text, emit);
                }
                break;
            }

            let open = find_first_tag(&self.buffer, &["<thought>", "<think>"]);
            let close = find_first_tag(&self.buffer, CLOSING_TAGS);
            // A closing tag with no opening one: with thinking off, some
            // models (LFM3) still write a draft, close it and then answer.
            // Everything before the tag was that draft, so take it back.
            if let Some((index, tag_len)) =
                close.filter(|(close_at, _)| open.is_none_or(|(open_at, _)| *close_at < open_at))
            {
                self.buffer.drain(..index + tag_len);
                let draft = std::mem::take(&mut self.sent);
                if !draft.is_empty() {
                    if full_content.ends_with(&draft) {
                        full_content.truncate(full_content.len() - draft.len());
                    }
                    emit(StreamChunkEvent::Retract(draft));
                }
                // The answer after the tag usually starts on a new line.
                let trimmed = self.buffer.trim_start().len();
                self.buffer.drain(..self.buffer.len() - trimmed);
                continue;
            }
            if let Some((index, tag_len)) = open {
                let text = self.buffer[..index].to_string();
                self.emit_content(&text, emit, full_content);
                self.buffer.drain(..index + tag_len);
                self.in_thought = true;
                continue;
            }

            let keep = partial_tag_suffix_length(
                &self.buffer,
                &["<thought>", "<think>", "</thought>", "</think>"],
            );
            let emit_len = self.buffer.len().saturating_sub(keep);
            if emit_len > 0 {
                let text = self.buffer[..emit_len].to_string();
                self.buffer.drain(..emit_len);
                self.emit_content(&text, emit, full_content);
            }
            break;
        }
    }

    pub(super) fn flush<F>(&mut self, emit: &mut F, full_content: &mut String)
    where
        F: FnMut(StreamChunkEvent),
    {
        let remaining = std::mem::take(&mut self.buffer);
        if self.in_thought {
            self.emit_thought(&remaining, emit);
        } else {
            self.emit_content(&remaining, emit, full_content);
        }
    }

    fn emit_thought<F>(&self, text: &str, emit: &mut F)
    where
        F: FnMut(StreamChunkEvent),
    {
        if !text.is_empty() {
            emit(StreamChunkEvent::Thought(text.to_string()));
        }
    }

    fn emit_content<F>(&mut self, text: &str, emit: &mut F, full_content: &mut String)
    where
        F: FnMut(StreamChunkEvent),
    {
        if !text.is_empty() {
            self.sent.push_str(text);
            full_content.push_str(text);
            emit(StreamChunkEvent::Content(text.to_string()));
        }
    }
}

const CLOSING_TAGS: &[&str] = &["</thought>", "</think>"];

fn find_first_tag(input: &str, tags: &[&str]) -> Option<(usize, usize)> {
    tags.iter()
        .filter_map(|tag| input.find(tag).map(|index| (index, tag.len())))
        .min_by_key(|(index, _)| *index)
}

fn partial_tag_suffix_length(input: &str, tags: &[&str]) -> usize {
    tags.iter()
        .map(|tag| {
            (1..tag.len().min(input.len()) + 1)
                .rev()
                .find(|length| input.ends_with(&tag[..*length]))
                .unwrap_or(0)
        })
        .max()
        .unwrap_or(0)
}

/// Remove `<tool_call>…</tool_call>` blocks (and an unclosed trailing one).
pub(super) fn strip_tool_call_markup(input: &str) -> String {
    const OPEN: &str = "<tool_call>";
    const CLOSE: &str = "</tool_call>";
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find(OPEN) {
        output.push_str(&rest[..start]);
        rest = match rest[start..].find(CLOSE) {
            Some(end) => &rest[start + end + CLOSE.len()..],
            None => "",
        };
    }
    output.push_str(rest);
    output.trim().to_string()
}

/// Strip any <thought>...</thought> or <think>...</think> blocks from model output.
pub(super) fn strip_thought_tags(input: &str) -> String {
    let mut result = String::new();
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '<' {
            let peek_str = chars.clone().take(12).collect::<String>();
            if peek_str.starts_with("thought>") {
                // Skip until closing </thought>
                let mut closed = false;
                while let Some(inner) = chars.next() {
                    if inner == '<' && chars.clone().take(9).collect::<String>() == "/thought>" {
                        for _ in 0..9 {
                            chars.next();
                        }
                        closed = true;
                        break;
                    }
                }
                if !closed {
                    break;
                }
                continue;
            } else if peek_str.starts_with("think>") {
                // Skip until closing </think>
                let mut closed = false;
                while let Some(inner) = chars.next() {
                    if inner == '<' && chars.clone().take(7).collect::<String>() == "/think>" {
                        for _ in 0..7 {
                            chars.next();
                        }
                        closed = true;
                        break;
                    }
                }
                if !closed {
                    break;
                }
                continue;
            }
        }
        result.push(c);
    }

    result.trim().to_string()
}

/// Try to extract a structured tool call from raw assistant content across multiple syntax formats:
/// 1. Balanced-brace JSON objects (including nested parameters/arguments)
/// 2. Markdown code blocks (```json ... ```)
/// 3. Call syntax (call:tool_name{...} or call:tool_name(...))
/// 4. XML tags (<tool_call>...</tool_call> or <tool>...</tool>)
pub(super) fn try_extract_embedded_tool_call(
    content: &str,
    dispatcher: &ToolDispatcher,
) -> Option<Vec<ToolCall>> {
    let make_tool_call = |tool_name: &str, args_str: &str| -> ToolCall {
        let random_suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            % 100000;
        ToolCall {
            id: format!("call_embed_{}", random_suffix),
            call_type: "function".to_string(),
            function: FunctionCall {
                name: tool_name.to_string(),
                arguments: args_str.to_string(),
            },
        }
    };

    // 1. Check for XML tag format <tool_call>...</tool_call> or <tool>...</tool>
    for tag in ["tool_call", "tool"] {
        let open_tag = format!("<{}>", tag);
        let close_tag = format!("</{}>", tag);
        if let Some(open_idx) = content.find(&open_tag) {
            let inner_start = open_idx + open_tag.len();
            if let Some(close_idx) = content[inner_start..].find(&close_tag) {
                let inner = content[inner_start..inner_start + close_idx].trim();
                if let Ok(val) = serde_json::from_str::<Value>(inner) {
                    let tool_name_opt = val
                        .get("name")
                        .and_then(|v| v.as_str())
                        .or_else(|| val.get("tool_name").and_then(|v| v.as_str()))
                        .or_else(|| {
                            val.get("function")
                                .and_then(|v| v.get("name"))
                                .and_then(|v| v.as_str())
                        });

                    if let Some(tool_name) = tool_name_opt {
                        if dispatcher.get(tool_name).is_some() {
                            let args_str = if let Some(args) =
                                val.get("arguments").or_else(|| val.get("parameters"))
                            {
                                if args.is_string() {
                                    args.as_str().unwrap().to_string()
                                } else {
                                    args.to_string()
                                }
                            } else {
                                "{}".to_string()
                            };
                            return Some(vec![make_tool_call(tool_name, &args_str)]);
                        }
                    }
                }
            }
        }
    }

    // 2. Check for call:<name>{...} or call:<name>(...)
    if let Some(call_pos) = content.find("call:") {
        let after_call = &content[call_pos + 5..];
        let name_end = after_call
            .find(|c: char| c == '{' || c == '(' || c.is_whitespace())
            .unwrap_or(after_call.len());
        let tool_name = after_call[..name_end].trim();

        if dispatcher.get(tool_name).is_some() {
            let remainder = &after_call[name_end..];
            if let Some(brace_idx) = remainder.find('{') {
                let json_slice = &remainder[brace_idx..];
                let mut depth = 0;
                let mut end_opt = None;
                for (i, c) in json_slice.char_indices() {
                    if c == '{' {
                        depth += 1;
                    } else if c == '}' {
                        depth -= 1;
                        if depth == 0 {
                            end_opt = Some(i + 1);
                            break;
                        }
                    }
                }
                if let Some(end) = end_opt {
                    let candidate = &json_slice[..end];
                    if let Ok(val) = serde_json::from_str::<Value>(candidate) {
                        return Some(vec![make_tool_call(tool_name, &val.to_string())]);
                    }
                }
            }
        }
    }

    // 3. Balanced-brace JSON scanner across content
    if content.contains('{') && content.contains('}') {
        let start_indices: Vec<_> = content.match_indices('{').map(|(i, _)| i).collect();
        for &start in &start_indices {
            let mut depth = 0;
            let mut end = None;
            for (i, c) in content[start..].char_indices() {
                if c == '{' {
                    depth += 1;
                } else if c == '}' {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(start + i + 1);
                        break;
                    }
                }
            }

            if let Some(end_idx) = end {
                let candidate = &content[start..end_idx];
                if let Ok(val) = serde_json::from_str::<Value>(candidate) {
                    let tool_name_opt = val
                        .get("name")
                        .and_then(|v| v.as_str())
                        .or_else(|| val.get("tool_name").and_then(|v| v.as_str()))
                        .or_else(|| {
                            val.get("function")
                                .and_then(|v| v.get("name"))
                                .and_then(|v| v.as_str())
                        });

                    if let Some(tool_name) = tool_name_opt {
                        if dispatcher.get(tool_name).is_some() {
                            let args_str = if let Some(args) =
                                val.get("arguments").or_else(|| val.get("parameters"))
                            {
                                if args.is_string() {
                                    args.as_str().unwrap().to_string()
                                } else {
                                    args.to_string()
                                }
                            } else {
                                "{}".to_string()
                            };

                            return Some(vec![make_tool_call(tool_name, &args_str)]);
                        }
                    }
                }
            }
        }
    }

    // 4. Check for Python/Functional call syntax: tool_name(key="val", ...) or tool_name("val")
    for tool_name in dispatcher.list_tools() {
        let pattern = format!("{}(", tool_name);
        if let Some(pos) = content.find(&pattern) {
            let start = pos + pattern.len();
            if let Some(close_paren) = content[start..].find(')') {
                let args_raw = content[start..start + close_paren].trim();
                let mut args_map = serde_json::Map::new();

                if args_raw.is_empty() {
                    return Some(vec![make_tool_call(&tool_name, "{}")]);
                }

                // Check for single string literal: tool_name("query") or tool_name('query')
                if (args_raw.starts_with('"') && args_raw.ends_with('"'))
                    || (args_raw.starts_with('\'') && args_raw.ends_with('\''))
                {
                    let unquoted = &args_raw[1..args_raw.len() - 1];
                    let key = if tool_name == "search" || tool_name == "knowledge_search" {
                        "query"
                    } else if tool_name == "read_file" || tool_name == "write_file" {
                        "path"
                    } else if tool_name == "read_skills" {
                        "skill_name"
                    } else {
                        "query"
                    };
                    args_map.insert(key.to_string(), Value::String(unquoted.to_string()));
                    return Some(vec![make_tool_call(
                        &tool_name,
                        &Value::Object(args_map).to_string(),
                    )]);
                }

                // Parse key=value pairs: query="height of Atatürk", path="foo.txt"
                let mut parsed_any = false;
                for part in args_raw.split(',') {
                    if let Some((k, v)) = part.split_once('=') {
                        let k = k.trim().trim_matches(|c| c == '\'' || c == '"');
                        let mut v = v.trim();
                        if (v.starts_with('"') && v.ends_with('"'))
                            || (v.starts_with('\'') && v.ends_with('\''))
                        {
                            v = &v[1..v.len() - 1];
                            args_map.insert(k.to_string(), Value::String(v.to_string()));
                            parsed_any = true;
                        } else if let Ok(num) = v.parse::<i64>() {
                            args_map.insert(k.to_string(), json!(num));
                            parsed_any = true;
                        } else if let Ok(b) = v.parse::<bool>() {
                            args_map.insert(k.to_string(), json!(b));
                            parsed_any = true;
                        } else {
                            args_map.insert(k.to_string(), Value::String(v.to_string()));
                            parsed_any = true;
                        }
                    }
                }

                if parsed_any {
                    return Some(vec![make_tool_call(
                        &tool_name,
                        &Value::Object(args_map).to_string(),
                    )]);
                }
            }
        }
    }

    None
}
