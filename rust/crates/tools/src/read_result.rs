//! Virtual-memory lookup tool for pointerized tool outputs (`#r<id>`).
//!
//! Older or oversized tool outputs are replaced in the model's working context
//! with a compact 1-line outline + `#r<prefix>` handle (`1.19`). This read-only
//! tool lets the model pull back exact lines or query matches from SQLite on
//! demand without re-running the original tool.

use crate::{Tool, ToolCapability};
use async_trait::async_trait;
use pivon_memory::MetadataStore;
use serde_json::{json, Value};

pub fn read_result_tool_schema() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "read_result",
            "description": "Read exact lines or search inside a previously stored tool output handle (like #r3f2a1c8b).",
            "parameters": {
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "Handle of the stored tool output, e.g. \"#r3f2a1c8b\"."
                    },
                    "query": {
                        "type": "string",
                        "description": "Optional case-insensitive substring to filter matching lines."
                    },
                    "start_line": {
                        "type": "integer",
                        "description": "Optional 1-based starting line number (default: 1)."
                    },
                    "max_lines": {
                        "type": "integer",
                        "description": "Optional maximum lines to return (default: 60, max: 120)."
                    }
                },
                "required": ["id"]
            }
        }
    })
}

pub struct ReadResultTool {
    store: MetadataStore,
}

impl ReadResultTool {
    pub fn new(store: MetadataStore) -> Self {
        Self { store }
    }
}

#[async_trait]
impl Tool for ReadResultTool {
    fn name(&self) -> &str {
        "read_result"
    }

    fn description(&self) -> &str {
        "Read exact lines or search inside a previously stored tool output handle (like #r3f2a1c8b)."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "id": {
                    "type": "string",
                    "description": "Handle of the stored tool output, e.g. \"#r3f2a1c8b\"."
                },
                "query": {
                    "type": "string",
                    "description": "Optional case-insensitive substring to filter matching lines."
                },
                "start_line": {
                    "type": "integer",
                    "description": "Optional 1-based starting line number (default: 1)."
                },
                "max_lines": {
                    "type": "integer",
                    "description": "Optional maximum lines to return (default: 60, max: 120)."
                }
            },
            "required": ["id"]
        })
    }

    fn supports_offline(&self) -> bool {
        true
    }

    fn capability(&self, _args: &Value) -> ToolCapability {
        ToolCapability::LocalOnly
    }

    fn mutation_for_args(&self, args: &Value) -> anyhow::Result<bool> {
        let id = args
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("read_result requires a non-empty 'id' handle"))?;
        let _ = id;
        Ok(false)
    }

    async fn execute(&self, args: Value) -> anyhow::Result<String> {
        let id = args
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("read_result requires a non-empty 'id' handle"))?;
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let start_line = args
            .get("start_line")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1) as usize;
        let max_lines = args
            .get("max_lines")
            .and_then(Value::as_u64)
            .unwrap_or(60)
            .clamp(1, 120) as usize;

        let Some((tool_name, content)) = self.store.get_tool_message_by_id(id)? else {
            anyhow::bail!("No stored tool output found for handle '{id}'.");
        };

        let all_lines: Vec<&str> = content.lines().collect();
        if let Some(q) = query {
            let needle = q.to_ascii_lowercase();
            let mut hits = Vec::new();
            for (idx, line) in all_lines.iter().enumerate() {
                if line.to_ascii_lowercase().contains(&needle) {
                    hits.push(format!("{:4} | {}", idx + 1, line));
                    if hits.len() >= max_lines {
                        break;
                    }
                }
            }
            if hits.is_empty() {
                return Ok(format!(
                    "[{id} ({tool_name}, {} lines): no lines matched query '{q}']",
                    all_lines.len()
                ));
            }
            return Ok(format!(
                "[{id} ({tool_name}, {} lines, matches for '{q}')]\n{}",
                all_lines.len(),
                hits.join("\n")
            ));
        }

        let start_idx = start_line.saturating_sub(1);
        if start_idx >= all_lines.len() && !all_lines.is_empty() {
            anyhow::bail!(
                "start_line {start_line} exceeds total lines ({}) in {id}",
                all_lines.len()
            );
        }
        let slice: Vec<String> = all_lines
            .iter()
            .skip(start_idx)
            .take(max_lines)
            .enumerate()
            .map(|(i, line)| format!("{:4} | {}", start_idx + i + 1, line))
            .collect();
        Ok(format!(
            "[{id} ({tool_name}, lines {}-{} of {})]\n{}",
            start_line,
            (start_idx + slice.len()).max(start_line),
            all_lines.len(),
            slice.join("\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pivon_memory::metadata::MessageRecord;

    #[tokio::test]
    async fn read_result_fetches_lines_and_queries_by_short_handle() {
        let store = MetadataStore::open_in_memory().unwrap();
        store.create_session("s1", None, "test").unwrap();
        store
            .add_session_message(&MessageRecord {
                id: "3f2a1c8b-1111-2222-3333-444444444444".to_string(),
                session_id: "s1".to_string(),
                parent_message_id: None,
                role: "tool".to_string(),
                content: Some("line alpha\nsecret needle 42\nline gamma".to_string()),
                name: Some("read_file".to_string()),
                tool_call_id: Some("call_1".to_string()),
                tool_calls_json: None,
                sources_json: None,
                token_count: 12,
                created_at: 1,
                attachments_json: None,
            })
            .unwrap();

        let tool = ReadResultTool::new(store);
        let q = tool
            .execute(json!({"id": "#r3f2a1c8b", "query": "needle"}))
            .await
            .unwrap();
        assert!(q.contains("secret needle 42"));

        let slice = tool
            .execute(json!({"id": "#r3f2a1c8b", "start_line": 2, "max_lines": 1}))
            .await
            .unwrap();
        assert!(slice.contains("   2 | secret needle 42"));
        assert!(!slice.contains("line alpha"));
    }
}
