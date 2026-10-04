use crate::Tool;
use anyhow::{Context, Result};
use async_trait::async_trait;
use piertanova_memory::metadata::explicit_memory::{
    MemoryFilter, MemoryProvenance, MemoryScope, MemoryState, MemoryUpdate, NewMemory,
};
use piertanova_memory::MetadataStore;
use serde_json::{json, Value};
use std::sync::Arc;

pub const MEMORY_TOOL_DESCRIPTION: &str = "Read or manage explicit memories. Use list to inspect durable global memories; remember only facts the user explicitly asked to retain; update or forget by exact ID and scope.";

fn scope_schema() -> Value {
    json!({
        "oneOf": [
            {"type": "object", "properties": {"kind": {"const": "global"}}, "required": ["kind"], "additionalProperties": false},
            {"type": "object", "properties": {"kind": {"const": "project"}, "project_root": {"type": "string"}}, "required": ["kind", "project_root"], "additionalProperties": false},
            {"type": "object", "properties": {"kind": {"const": "session"}, "session_id": {"type": "string"}}, "required": ["kind", "session_id"], "additionalProperties": false}
        ]
    })
}

/// Construct the one model-facing memory schema. Action-specific validation is
/// shared with dispatch authorization so malformed calls cannot reach a store.
pub fn memory_tool_schemas() -> Vec<Value> {
    vec![json!({
        "type": "function",
        "function": {
            "name": "memory",
            "description": MEMORY_TOOL_DESCRIPTION,
            "parameters": {"oneOf": [
                {"type": "object", "properties": {"action": {"const": "list"}, "state": {"type": "string", "enum": ["confirmed", "candidate", "rejected", "forgotten"]}, "include_forgotten": {"type": "boolean"}}, "required": ["action"], "additionalProperties": false},
                {"type": "object", "properties": {"action": {"const": "remember"}, "key": {"type": "string"}, "text": {"type": "string"}, "scope": scope_schema(), "source_session_id": {"type": "string"}, "source_message_id": {"type": "string"}}, "required": ["action", "key", "text", "scope"], "additionalProperties": false},
                {"type": "object", "properties": {"action": {"const": "update"}, "memory_id": {"type": "string"}, "scope": scope_schema(), "key": {"type": "string"}, "text": {"type": "string"}}, "required": ["action", "memory_id", "scope", "key", "text"], "additionalProperties": false},
                {"type": "object", "properties": {"action": {"const": "forget"}, "memory_id": {"type": "string"}, "scope": scope_schema()}, "required": ["action", "memory_id", "scope"], "additionalProperties": false}
            ]}
        }
    })]
}

pub fn memory_tools(store: MetadataStore) -> Vec<Arc<dyn Tool>> {
    vec![Arc::new(MemoryTool::new(store))]
}

pub struct MemoryTool {
    store: MetadataStore,
}

impl MemoryTool {
    pub fn new(store: MetadataStore) -> Self {
        Self { store }
    }

    fn parse(&self, args: &Value) -> Result<MemoryAction> {
        let object = args
            .as_object()
            .context("memory arguments must be a JSON object")?;
        let action = object
            .get("action")
            .and_then(Value::as_str)
            .context("memory action must be a string")?;
        let allowed = match action {
            "list" => &["action", "state", "include_forgotten"][..],
            "remember" => &[
                "action",
                "key",
                "text",
                "scope",
                "source_session_id",
                "source_message_id",
            ][..],
            "update" => &["action", "memory_id", "scope", "key", "text"][..],
            "forget" => &["action", "memory_id", "scope"][..],
            _ => anyhow::bail!("unknown memory action '{action}'"),
        };
        for field in object.keys() {
            if !allowed.contains(&field.as_str()) {
                anyhow::bail!("parameter '{field}' is not valid for memory action '{action}'");
            }
        }
        match action {
            "list" => {
                let state = match object.get("state") {
                    None => None,
                    Some(Value::String(value)) => Some(parse_state(value)?),
                    Some(_) => anyhow::bail!("'state' must be a string"),
                };
                let include_forgotten = match object.get("include_forgotten") {
                    None => false,
                    Some(Value::Bool(value)) => *value,
                    Some(_) => anyhow::bail!("'include_forgotten' must be a boolean"),
                };
                Ok(MemoryAction::List {
                    state,
                    include_forgotten,
                })
            }
            "remember" => Ok(MemoryAction::Remember {
                key: required_string(args, "key")?,
                text: required_string(args, "text")?,
                scope: read_scope(args)?,
                source_session_id: optional_string(args, "source_session_id")?,
                source_message_id: optional_string(args, "source_message_id")?,
            }),
            "update" => Ok(MemoryAction::Update {
                id: required_string(args, "memory_id")?,
                scope: read_scope(args)?,
                key: required_string(args, "key")?,
                text: required_string(args, "text")?,
            }),
            "forget" => Ok(MemoryAction::Forget {
                id: required_string(args, "memory_id")?,
                scope: read_scope(args)?,
            }),
            _ => unreachable!("action was matched above"),
        }
    }
}

enum MemoryAction {
    List {
        state: Option<MemoryState>,
        include_forgotten: bool,
    },
    Remember {
        key: String,
        text: String,
        scope: MemoryScope,
        source_session_id: Option<String>,
        source_message_id: Option<String>,
    },
    Update {
        id: String,
        scope: MemoryScope,
        key: String,
        text: String,
    },
    Forget {
        id: String,
        scope: MemoryScope,
    },
}

#[async_trait]
impl Tool for MemoryTool {
    fn name(&self) -> &str {
        "memory"
    }
    fn description(&self) -> &str {
        MEMORY_TOOL_DESCRIPTION
    }
    fn parameters_schema(&self) -> Value {
        memory_tool_schemas().remove(0)["function"]["parameters"].clone()
    }
    fn is_mutating(&self) -> bool {
        true
    }

    fn mutation_for_args(&self, args: &Value) -> Result<bool> {
        Ok(!matches!(self.parse(args)?, MemoryAction::List { .. }))
    }

    async fn execute(&self, args: Value) -> Result<String> {
        match self.parse(&args)? {
            MemoryAction::List {
                state,
                include_forgotten,
            } => {
                let memories = self.store.list_memories(MemoryFilter {
                    scope: Some(MemoryScope::Global),
                    state,
                    include_forgotten,
                })?;
                serde_json::to_string(&memories).context("failed to serialize memory list")
            }
            MemoryAction::Remember {
                key,
                text,
                scope,
                source_session_id,
                source_message_id,
            } => {
                let provenance = if source_session_id.is_some() || source_message_id.is_some() {
                    MemoryProvenance::Conversation
                } else {
                    MemoryProvenance::ExplicitUser
                };
                let record = self.store.remember_memory(NewMemory {
                    key,
                    text,
                    scope,
                    source_session_id,
                    source_message_id,
                    provenance,
                })?;
                serde_json::to_string(&record).context("failed to serialize stored memory")
            }
            MemoryAction::Update {
                id,
                scope,
                key,
                text,
            } => {
                let updated = self
                    .store
                    .update_memory(&id, MemoryUpdate { scope, key, text })?;
                serde_json::to_string(&updated).context("failed to serialize updated memory")
            }
            MemoryAction::Forget { id, scope } => {
                if !self.store.forget_memory(&id, scope)? {
                    anyhow::bail!("memory ID does not exist");
                }
                Ok(format!(
                    "Memory {id} is forgotten; its key and text are unavailable."
                ))
            }
        }
    }
}

fn read_scope(args: &Value) -> Result<MemoryScope> {
    let value = args
        .get("scope")
        .cloned()
        .context("missing 'scope' parameter")?;
    let object = value
        .as_object()
        .context("memory scope must be an object")?;
    let kind = object
        .get("kind")
        .and_then(Value::as_str)
        .context("memory scope requires a string kind")?;
    let allowed: &[&str] = match kind {
        "global" => &["kind"],
        "project" => &["kind", "project_root"],
        "session" => &["kind", "session_id"],
        _ => anyhow::bail!("unknown memory scope kind '{kind}'"),
    };
    if object
        .keys()
        .any(|field| !allowed.contains(&field.as_str()))
    {
        anyhow::bail!("memory scope contains fields that are not valid for '{kind}'");
    }
    let scope: MemoryScope = serde_json::from_value(value).context("invalid memory scope")?;
    if let MemoryScope::Project { project_root } = &scope {
        if project_root.trim().is_empty() {
            anyhow::bail!("project scope root cannot be empty");
        }
    }
    if let MemoryScope::Session { session_id } = &scope {
        if session_id.trim().is_empty() {
            anyhow::bail!("session scope ID cannot be empty");
        }
    }
    Ok(scope)
}

fn required_string(args: &Value, name: &str) -> Result<String> {
    args.get(name)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(ToOwned::to_owned)
        .with_context(|| format!("missing or invalid '{name}' parameter"))
}

fn optional_string(args: &Value, name: &str) -> Result<Option<String>> {
    match args.get(name) {
        None => Ok(None),
        Some(Value::String(value)) if !value.trim().is_empty() => Ok(Some(value.clone())),
        Some(_) => anyhow::bail!("'{name}' must be a non-empty string when supplied"),
    }
}

fn parse_state(value: &str) -> Result<MemoryState> {
    match value {
        "confirmed" => Ok(MemoryState::Confirmed),
        "candidate" => Ok(MemoryState::Candidate),
        "rejected" => Ok(MemoryState::Rejected),
        "forgotten" => Ok(MemoryState::Forgotten),
        _ => anyhow::bail!("unknown memory state '{value}'"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_mutability_and_schema_fail_closed_by_action() {
        let tool = MemoryTool::new(MetadataStore::open_in_memory().unwrap());
        assert!(!tool.mutation_for_args(&json!({"action": "list"})).unwrap());
        assert!(tool
            .mutation_for_args(&json!({
                "action": "remember", "key": "language", "text": "English",
                "scope": {"kind": "global"}
            }))
            .unwrap());
        for invalid in [
            json!({"action": "delete_all"}),
            json!({"action": "list", "memory_id": "forged"}),
            json!({"action": "remember", "key": "x", "text": "y", "scope": {"kind": "global", "session_id": "other"}}),
            json!({"action": "update", "memory_id": "x", "key": "y", "text": "z"}),
            json!({"action": "forget", "memory_id": "x", "scope": {"kind": "system"}}),
        ] {
            assert!(
                tool.mutation_for_args(&invalid).is_err(),
                "must reject {invalid}"
            );
        }
    }

    #[tokio::test]
    async fn memory_actions_validate_scope_and_preserve_crud_contract() {
        let store = MetadataStore::open_in_memory().unwrap();
        let tool = MemoryTool::new(store.clone());
        let created: Value = serde_json::from_str(
            &tool
                .execute(json!({
                    "action": "remember", "key": "language", "text": "I prefer English",
                    "scope": {"kind": "global"}
                }))
                .await
                .unwrap(),
        )
        .unwrap();
        let id = created["id"].as_str().unwrap();

        let listed: Value =
            serde_json::from_str(&tool.execute(json!({"action": "list"})).await.unwrap()).unwrap();
        assert_eq!(listed.as_array().unwrap().len(), 1);

        let mismatch = tool
            .execute(json!({
                "action": "update", "memory_id": id,
                "scope": {"kind": "session", "session_id": "different"},
                "key": "language", "text": "French"
            }))
            .await
            .expect_err("update must match the record's scope");
        assert!(mismatch.to_string().contains("scope"));

        tool.execute(json!({"action": "forget", "memory_id": id, "scope": {"kind": "global"}}))
            .await
            .unwrap();
        assert!(store
            .list_memories(MemoryFilter::default())
            .unwrap()
            .is_empty());
    }
}
