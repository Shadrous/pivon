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
use std::sync::{Arc, Mutex};

/// Authorized conversation lineage for `read_result` and `recall_history` lookups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultLookupScope {
    pub session_id: String,
    pub leaf_message_id: Option<String>,
    /// In-flight user question message ID for the active turn, excluded from
    /// episodic recall so `recall_history` never echoes the user's own prompt.
    pub current_user_message_id: Option<String>,
}

/// Shared handle updated as the active turn advances its branch leaf.
#[derive(Clone, Default)]
pub struct ResultScopeHandle(Arc<Mutex<Option<ResultLookupScope>>>);

impl ResultScopeHandle {
    pub fn new(session_id: impl Into<String>, leaf_message_id: Option<String>) -> Self {
        Self(Arc::new(Mutex::new(Some(ResultLookupScope {
            session_id: session_id.into(),
            leaf_message_id,
            current_user_message_id: None,
        }))))
    }

    pub fn update_leaf(&self, leaf_message_id: Option<String>) {
        if let Ok(mut guard) = self.0.lock() {
            if let Some(scope) = guard.as_mut() {
                scope.leaf_message_id = leaf_message_id;
            }
        }
    }

    pub fn set_current_user_message(&self, message_id: Option<String>) {
        if let Ok(mut guard) = self.0.lock() {
            if let Some(scope) = guard.as_mut() {
                scope.current_user_message_id = message_id;
            }
        }
    }

    pub fn current(&self) -> Option<ResultLookupScope> {
        self.0.lock().ok().and_then(|guard| guard.clone())
    }
}

fn read_result_parameters_schema() -> Value {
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

pub fn read_result_tool_schema() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "read_result",
            "description": "Read exact lines or search inside a previously stored tool output handle (like #r3f2a1c8b).",
            "parameters": read_result_parameters_schema()
        }
    })
}

pub struct ReadResultTool {
    store: MetadataStore,
    scope: Option<ResultScopeHandle>,
}

impl ReadResultTool {
    pub fn new(store: MetadataStore, scope: Option<ResultScopeHandle>) -> Self {
        Self { store, scope }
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
        read_result_parameters_schema()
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

        let Some(scope) = self.scope.as_ref().and_then(ResultScopeHandle::current) else {
            anyhow::bail!("read_result is unavailable without an active conversation lineage.");
        };
        let Some((tool_name, content)) = self.store.get_tool_message_in_branch(
            &scope.session_id,
            scope.leaf_message_id.as_deref(),
            id,
        )?
        else {
            anyhow::bail!("No stored tool output found for handle '{id}' in this conversation.");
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

    fn mk_tool_msg(
        id: &str,
        session_id: &str,
        parent: Option<&str>,
        content: &str,
    ) -> MessageRecord {
        MessageRecord {
            id: id.to_string(),
            session_id: session_id.to_string(),
            parent_message_id: parent.map(str::to_string),
            role: "tool".to_string(),
            content: Some(content.to_string()),
            name: Some("read_file".to_string()),
            tool_call_id: Some(format!("call_{id}")),
            tool_calls_json: None,
            sources_json: None,
            token_count: 12,
            created_at: 1,
            attachments_json: None,
            tool_outcome: None,
        }
    }

    #[tokio::test]
    async fn read_result_fetches_lines_and_queries_by_short_handle() {
        let store = MetadataStore::open_in_memory().unwrap();
        store.create_session("s1", None, "test").unwrap();
        let msg_id = "3f2a1c8b-1111-2222-3333-444444444444";
        store
            .add_session_message(&mk_tool_msg(
                msg_id,
                "s1",
                None,
                "line alpha\nsecret needle 42\nline gamma",
            ))
            .unwrap();

        let scope = ResultScopeHandle::new("s1", Some(msg_id.to_string()));
        let tool = ReadResultTool::new(store, Some(scope));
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

    #[tokio::test]
    async fn read_result_blocks_cross_session_and_sibling_branch_access() {
        let store = MetadataStore::open_in_memory().unwrap();
        store.create_session("s1", None, "session 1").unwrap();
        store.create_session("s2", None, "session 2").unwrap();

        // Root in s1, then two sibling branches: branch A and branch B.
        store
            .add_session_message(&mk_tool_msg("aaaa1111-root", "s1", None, "shared root"))
            .unwrap();
        store
            .add_session_message(&mk_tool_msg(
                "bbbb2222-branch-a",
                "s1",
                Some("aaaa1111-root"),
                "secret from branch A",
            ))
            .unwrap();
        store
            .add_session_message(&mk_tool_msg(
                "cccc3333-branch-b",
                "s1",
                Some("aaaa1111-root"),
                "secret from branch B",
            ))
            .unwrap();
        // Separate session s2.
        store
            .add_session_message(&mk_tool_msg(
                "dddd4444-other-session",
                "s2",
                None,
                "private s2 secret",
            ))
            .unwrap();

        // Active scope is s1 on branch A.
        let scope = ResultScopeHandle::new("s1", Some("bbbb2222-branch-a".to_string()));
        let tool = ReadResultTool::new(store, Some(scope));

        // Can read own branch & ancestor root.
        assert!(tool
            .execute(json!({"id": "#raaaa1111"}))
            .await
            .unwrap()
            .contains("shared root"));
        assert!(tool
            .execute(json!({"id": "#rbbbb2222"}))
            .await
            .unwrap()
            .contains("secret from branch A"));

        // Cannot read sibling branch B.
        let sibling_err = tool.execute(json!({"id": "#rcccc3333"})).await.unwrap_err();
        assert!(sibling_err
            .to_string()
            .contains("No stored tool output found"));

        // Cannot read session s2.
        let cross_err = tool.execute(json!({"id": "#rdddd4444"})).await.unwrap_err();
        assert!(cross_err
            .to_string()
            .contains("No stored tool output found"));
    }

    #[tokio::test]
    async fn read_result_rejects_ambiguous_or_short_prefixes_and_missing_scope() {
        let store = MetadataStore::open_in_memory().unwrap();
        store.create_session("s1", None, "test").unwrap();
        store
            .add_session_message(&mk_tool_msg("abcdef11-first", "s1", None, "first"))
            .unwrap();
        store
            .add_session_message(&mk_tool_msg(
                "abcdef22-second",
                "s1",
                Some("abcdef11-first"),
                "second",
            ))
            .unwrap();

        let scope = ResultScopeHandle::new("s1", Some("abcdef22-second".to_string()));
        let tool = ReadResultTool::new(store.clone(), Some(scope));

        // Ambiguous 6-char prefix fails closed instead of returning newest.
        let ambig = tool.execute(json!({"id": "#rabcdef"})).await.unwrap_err();
        assert!(ambig.to_string().contains("Ambiguous"));

        // Short prefix (<6 chars) fails closed.
        let short = tool.execute(json!({"id": "#rabc"})).await.unwrap_err();
        assert!(short.to_string().contains("too short"));

        // Exact longer prefix succeeds.
        assert!(tool
            .execute(json!({"id": "#rabcdef11"}))
            .await
            .unwrap()
            .contains("first"));

        // Missing scope fails closed.
        let unscoped = ReadResultTool::new(store, None);
        assert!(unscoped.execute(json!({"id": "#rabcdef11"})).await.is_err());
    }
}
