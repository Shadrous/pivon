use crate::{ListedItem, Tool};
use anyhow::{Context, Result};
use async_trait::async_trait;
use pivon_memory::metadata::explicit_memory::{
    MemoryFilter, MemoryProvenance, MemoryRecord, MemoryScope, MemoryState, MemoryUpdate, NewMemory,
};
use pivon_memory::MetadataStore;
use serde_json::{json, Value};
use std::sync::Arc;

/// Names standing preferences outright, as Open WebUI's `add_memory` does:
/// small models otherwise read "remember that I prefer short answers" as an
/// instruction for the current chat only.
pub const MEMORY_TOOL_DESCRIPTION: &str = "Read or manage memories kept across conversations. list shows saved memories. remember stores lasting personal facts, preferences, or standing instructions the user asks you to keep (length, language, tone): pass it as text. Do not use memory as a scratchpad for temporary file or task steps. update or forget need the exact memory_id from list.";

/// Construct the one model-facing memory schema.
///
/// The schema is a single flat object: small models and grammar-constrained
/// decoders handle nested `oneOf` alternatives poorly (llama.cpp produced `{}`
/// for every call and oMLX sent `scope` as a bare string). Action-specific
/// requirements are enforced by [`MemoryTool::parse`], which dispatch
/// authorization shares, so malformed calls still cannot reach a store.
pub fn memory_tool_schemas() -> Vec<Value> {
    vec![json!({
        "type": "function",
        "function": {
            "name": "memory",
            "description": MEMORY_TOOL_DESCRIPTION,
            "parameters": {
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["list", "remember", "update", "forget"]},
                    "text": {"type": "string", "description": "remember/update: the fact to keep, as a full sentence"},
                    "key": {"type": "string", "description": "optional short label such as birthday"},
                    "memory_id": {"type": "string", "description": "update/forget: exact ID from list"},
                    "scope": {"type": "string", "enum": ["global", "project", "session"], "description": "default global"},
                    "project_root": {"type": "string", "description": "only with scope project"},
                    "session_id": {"type": "string", "description": "only with scope session"},
                    "state": {"type": "string", "enum": ["confirmed", "candidate", "rejected", "forgotten"], "description": "list filter"}
                },
                "required": ["action"],
                "additionalProperties": false
            }
        }
    })]
}

/// Starts the memories named in the error for a call without its `memory_id`.
const SAVED_MEMORIES: &str = "Saved memories:\n";

/// The memories in a `memory` list result, or in the error that names them;
/// empty for any other result.
pub fn listed_memories(output: &str) -> Vec<ListedItem> {
    if let Some((_, listed)) = output.split_once(SAVED_MEMORIES) {
        return listed
            .lines()
            .map_while(|line| line.strip_prefix("- ")?.split_once(": "))
            .map(|(id, text)| ListedItem {
                id: id.to_string(),
                key: None,
                label: text.to_string(),
                text: text.to_string(),
            })
            .collect();
    }

    #[derive(serde::Deserialize)]
    struct Listed {
        id: String,
        key: Option<String>,
        text: Option<String>,
    }
    serde_json::from_str::<Vec<Listed>>(output)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|memory| {
            let label = memory.text.clone().or_else(|| memory.key.clone())?;
            Some(ListedItem {
                id: memory.id,
                text: format!(
                    "{}\n{}",
                    memory.key.as_deref().unwrap_or_default(),
                    memory.text.as_deref().unwrap_or_default()
                ),
                key: memory.key,
                label,
            })
        })
        .collect()
}

pub fn memory_tools_with_default_project(
    store: MetadataStore,
    default_project_root: Option<String>,
) -> Vec<Arc<dyn Tool>> {
    let tool = match default_project_root {
        Some(root) if !root.trim().is_empty() => {
            MemoryTool::new(store).with_default_project_root(root)
        }
        _ => MemoryTool::new(store),
    };
    vec![Arc::new(tool)]
}

pub struct MemoryTool {
    store: MetadataStore,
    default_project_root: Option<String>,
}

impl MemoryTool {
    pub fn new(store: MetadataStore) -> Self {
        Self {
            store,
            default_project_root: None,
        }
    }

    pub fn with_default_project_root(mut self, root: impl Into<String>) -> Self {
        let root = root.into();
        if !root.trim().is_empty() {
            self.default_project_root = Some(root);
        }
        self
    }

    fn parse(&self, args: &Value) -> Result<MemoryAction> {
        let raw = args
            .as_object()
            .context("memory arguments must be a JSON object")?;
        // Small models often send explicit nulls for fields they do not use.
        let object: serde_json::Map<String, Value> = raw
            .iter()
            .filter(|(_, value)| !value.is_null())
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let action = object
            .get("action")
            .and_then(Value::as_str)
            .context("memory action must be one of list, remember, update or forget")?;
        let allowed = match action {
            "list" => &[
                "action",
                "scope",
                "project_root",
                "session_id",
                "state",
                "include_forgotten",
            ][..],
            "remember" => &[
                "action",
                "key",
                "text",
                "scope",
                "project_root",
                "session_id",
                "source_session_id",
                "source_message_id",
            ][..],
            "update" => &[
                "action",
                "memory_id",
                "scope",
                "project_root",
                "session_id",
                "key",
                "text",
            ][..],
            "forget" => &[
                "action",
                "memory_id",
                "key",
                "scope",
                "project_root",
                "session_id",
            ][..],
            _ => anyhow::bail!(
                "unknown memory action '{action}'; use list, remember, update or forget"
            ),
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
                    scope: read_scope(&object, self.default_project_root.as_deref())?,
                    state,
                    include_forgotten,
                })
            }
            "remember" => {
                let text = required_string(&object, "text")?;
                Ok(MemoryAction::Remember {
                    key: key_or_derived(&object, &text)?,
                    text,
                    scope: read_scope(&object, self.default_project_root.as_deref())?,
                    source_session_id: optional_string(&object, "source_session_id")?,
                    source_message_id: optional_string(&object, "source_message_id")?,
                })
            }
            "update" => {
                let text = required_string(&object, "text")?;
                Ok(MemoryAction::Update {
                    id: required_string(&object, "memory_id")?,
                    scope: read_scope(&object, self.default_project_root.as_deref())?,
                    key: key_or_derived(&object, &text)?,
                    text,
                })
            }
            "forget" => {
                // The memory_id from list, or the key of a saved memory: models
                // often forget by the key they just saw in the list.
                let target = match optional_string(&object, "memory_id")? {
                    Some(id) if !id.trim().is_empty() => Target::Id(id),
                    _ => match optional_string(&object, "key")? {
                        Some(key) if !key.trim().is_empty() => Target::Key(key),
                        _ => Target::Id(required_string(&object, "memory_id")?),
                    },
                };
                Ok(MemoryAction::Forget {
                    target,
                    scope: read_scope(&object, self.default_project_root.as_deref())?,
                })
            }
            _ => unreachable!("action was matched above"),
        }
    }
}

impl MemoryTool {
    /// Models often send `update`/`forget` without `memory_id`. Listing the
    /// saved memories in the error lets them retry with the right ID in the
    /// next call instead of spending a turn on `list`.
    fn explain_missing_id(&self, args: &Value, error: anyhow::Error) -> anyhow::Error {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("");
        let has_id = args
            .get("memory_id")
            .and_then(Value::as_str)
            .is_some_and(|id| !id.trim().is_empty());
        if !matches!(action, "update" | "forget") || has_id {
            return error;
        }
        let scope = args
            .as_object()
            .map(|raw| {
                raw.iter()
                    .filter(|(_, value)| !value.is_null())
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect::<Fields>()
            })
            .and_then(|fields| read_scope(&fields, self.default_project_root.as_deref()).ok())
            .unwrap_or(MemoryScope::Global);
        let Ok(memories) = self.store.list_memories(MemoryFilter {
            scope: Some(scope),
            state: None,
            include_forgotten: false,
        }) else {
            return error;
        };
        if memories.is_empty() {
            return anyhow::anyhow!("{error}. There are no saved memories to {action}.");
        }
        let listed: Vec<String> = memories
            .iter()
            .take(MAX_LISTED_FOR_ID)
            .map(|memory| {
                format!(
                    "- {}: {}",
                    memory.id,
                    memory
                        .text
                        .as_deref()
                        .or(memory.key.as_deref())
                        .unwrap_or("")
                )
            })
            .collect();
        anyhow::anyhow!(
            "{error}. `{action}` needs the memory_id of the memory to change. {SAVED_MEMORIES}{}\nCall memory again with action \"{action}\" and the matching memory_id.",
            listed.join("\n")
        )
    }
}

impl MemoryTool {
    /// The one saved memory with this key in this scope. Zero or several
    /// matches fail with the saved memories listed, like a missing ID.
    fn id_for_key(&self, key: &str, scope: &MemoryScope, args: &Value) -> Result<String> {
        let memories = self.store.list_memories(MemoryFilter {
            scope: Some(scope.clone()),
            state: None,
            include_forgotten: false,
        })?;
        let wanted = key.trim().to_lowercase();
        let matches: Vec<&MemoryRecord> = memories
            .iter()
            .filter(|memory| {
                memory
                    .key
                    .as_deref()
                    .is_some_and(|k| k.trim().to_lowercase() == wanted)
            })
            .collect();
        match matches.as_slice() {
            [one] => Ok(one.id.clone()),
            [] => Err(self.explain_missing_id(
                &without_id(args),
                anyhow::anyhow!("no saved memory has the key '{key}'"),
            )),
            _ => Err(self.explain_missing_id(
                &without_id(args),
                anyhow::anyhow!("several saved memories have the key '{key}'"),
            )),
        }
    }
}

fn without_id(args: &Value) -> Value {
    let mut args = args.clone();
    if let Some(object) = args.as_object_mut() {
        object.remove("memory_id");
    }
    args
}

/// Saved memories shown when a call is missing its `memory_id`.
const MAX_LISTED_FOR_ID: usize = 10;

enum MemoryAction {
    List {
        scope: MemoryScope,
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
        target: Target,
        scope: MemoryScope,
    },
}

/// Which memory a `forget` call names.
enum Target {
    Id(String),
    Key(String),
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
        let action = match self.parse(&args) {
            Ok(action) => action,
            Err(error) => return Err(self.explain_missing_id(&args, error)),
        };
        match action {
            MemoryAction::List {
                scope,
                state,
                include_forgotten,
            } => {
                let memories = self.store.list_memories(MemoryFilter {
                    scope: Some(scope),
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
            MemoryAction::Forget { target, scope } => {
                let id = match target {
                    Target::Id(id) => id,
                    Target::Key(key) => self.id_for_key(&key, &scope, &args)?,
                };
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

type Fields = serde_json::Map<String, Value>;

/// Read the memory scope. The model-facing form is a string (`"global"`,
/// `"project"` with `project_root`, `"session"` with `session_id`); omission
/// means global. The earlier object form `{"kind": ...}` is still accepted.
fn read_scope(fields: &Fields, default_project_root: Option<&str>) -> Result<MemoryScope> {
    let project_root = optional_string(fields, "project_root")?;
    let session_id = optional_string(fields, "session_id")?;
    let scope = match fields.get("scope") {
        None => scope_from_kind("global", project_root, session_id)?,
        Some(Value::String(kind)) => {
            let kind = kind.trim().to_ascii_lowercase();
            let resolved_project_root = if kind == "project" && project_root.is_none() {
                default_project_root.map(str::to_string)
            } else {
                project_root
            };
            scope_from_kind(&kind, resolved_project_root, session_id)?
        }
        Some(_) => anyhow::bail!("memory scope must be \"global\", \"project\" or \"session\""),
    };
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

fn scope_from_kind(
    kind: &str,
    project_root: Option<String>,
    session_id: Option<String>,
) -> Result<MemoryScope> {
    match (kind, project_root, session_id) {
        ("global", None, None) => Ok(MemoryScope::Global),
        ("project", Some(project_root), None) => Ok(MemoryScope::Project { project_root }),
        ("project", None, _) => anyhow::bail!("scope project requires project_root"),
        ("session", None, Some(session_id)) => Ok(MemoryScope::Session { session_id }),
        ("session", _, None) => anyhow::bail!("scope session requires session_id"),
        ("global" | "project" | "session", _, _) => {
            anyhow::bail!("project_root/session_id do not match scope '{kind}'")
        }
        _ => anyhow::bail!("unknown memory scope '{kind}'; use global, project or session"),
    }
}

/// Use the supplied key, or derive a short label from the text. The key is a
/// display label, not an identity, so deriving it loses nothing.
fn key_or_derived(fields: &Fields, text: &str) -> Result<String> {
    if let Some(key) = optional_string(fields, "key")? {
        return Ok(key);
    }
    let words: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(6)
        .map(str::to_lowercase)
        .collect();
    let mut key = words.join("_");
    if key.len() > 64 {
        let mut cut = 64;
        while !key.is_char_boundary(cut) {
            cut -= 1;
        }
        key.truncate(cut);
    }
    Ok(if key.is_empty() {
        "note".to_string()
    } else {
        key
    })
}

fn required_string(fields: &Fields, name: &str) -> Result<String> {
    fields
        .get(name)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(ToOwned::to_owned)
        .with_context(|| format!("missing or invalid '{name}' parameter"))
}

fn optional_string(fields: &Fields, name: &str) -> Result<Option<String>> {
    match fields.get(name) {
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

    #[tokio::test]
    async fn update_without_an_id_lists_the_saved_memories() {
        let tool = MemoryTool::new(MetadataStore::open_in_memory().unwrap());
        let error = tool
            .execute(json!({"action": "forget"}))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("no saved memories"), "{error}");

        let saved: Value = serde_json::from_str(
            &tool
                .execute(
                    json!({"action": "remember", "text": "My dentist appointment is on May 3."}),
                )
                .await
                .unwrap(),
        )
        .unwrap();
        let id = saved["id"].as_str().unwrap();
        let error = tool
            .execute(json!({"action": "update", "text": "My dentist appointment is on May 5."}))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("memory_id"), "{error}");
        assert!(
            error.contains(&format!("- {id}: My dentist appointment is on May 3.")),
            "{error}"
        );

        // Other mistakes keep their own message.
        let error = tool
            .execute(json!({"action": "update", "memory_id": id}))
            .await
            .unwrap_err()
            .to_string();
        assert!(!error.contains("Saved memories"), "{error}");
    }

    #[test]
    fn memory_mutability_and_schema_fail_closed_by_action() {
        let tool = MemoryTool::new(MetadataStore::open_in_memory().unwrap());
        assert!(!tool.mutation_for_args(&json!({"action": "list"})).unwrap());
        assert!(tool
            .mutation_for_args(&json!({
                "action": "remember", "key": "language", "text": "English",
                "scope": "global"
            }))
            .unwrap());
        for invalid in [
            json!({"action": "delete_all"}),
            json!({"action": "list", "memory_id": "forged"}),
            json!({"action": "update", "memory_id": "x", "key": "y"}),
            json!({"action": "remember", "text": "y", "scope": "galaxy"}),
            json!({"action": "remember", "text": "y", "scope": "project"}),
            json!({"action": "remember", "text": "y", "scope": "global", "session_id": "other"}),
            json!({"action": "remember", "key": "only-a-key"}),
            json!({}),
        ] {
            assert!(
                tool.mutation_for_args(&invalid).is_err(),
                "must reject {invalid}"
            );
        }
    }

    #[tokio::test]
    async fn forget_by_a_unique_key_works() {
        let store = MetadataStore::open_in_memory().unwrap();
        let tool = MemoryTool::new(store);
        for (key, text) in [
            ("home_address", "My home address is Moda Caddesi 12."),
            ("work_address", "My work address is Büyükdere Caddesi 185."),
        ] {
            tool.execute(json!({"action": "remember", "key": key, "text": text}))
                .await
                .unwrap();
        }
        let done = tool
            .execute(json!({"action": "forget", "key": "home_address"}))
            .await
            .unwrap();
        assert!(done.contains("forgotten"), "{done}");
        let left = tool.execute(json!({"action": "list"})).await.unwrap();
        assert!(
            left.contains("work_address") && !left.contains("Moda"),
            "{left}"
        );

        let error = tool
            .execute(json!({"action": "forget", "key": "phone"}))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("no saved memory has the key"), "{error}");
        assert!(error.contains("Büyükdere"), "{error}");
    }

    #[test]
    fn schema_is_one_flat_object_for_small_models() {
        let schema = &memory_tool_schemas()[0]["function"]["parameters"];
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["required"], json!(["action"]));
        let text = schema.to_string();
        assert!(
            !text.contains("oneOf"),
            "nested alternatives defeat small models"
        );
    }

    #[tokio::test]
    async fn listed_memories_reads_the_list_and_the_missing_id_error() {
        let tool = MemoryTool::new(MetadataStore::open_in_memory().unwrap());
        for text in ["My home address is Moda.", "My work address is Levent."] {
            tool.execute(json!({"action": "remember", "text": text}))
                .await
                .unwrap();
        }
        let from_list = listed_memories(&tool.execute(json!({"action": "list"})).await.unwrap());
        let error = tool.execute(json!({"action": "forget"})).await.unwrap_err();
        let from_error = listed_memories(&format!("Error: {error:#}"));
        for listed in [&from_list, &from_error] {
            let mut labels: Vec<_> = listed.iter().map(|item| item.label.as_str()).collect();
            labels.sort();
            assert_eq!(
                labels,
                ["My home address is Moda.", "My work address is Levent."]
            );
        }
        let ids = |items: &[ListedItem]| {
            let mut ids: Vec<_> = items.iter().map(|item| item.id.clone()).collect();
            ids.sort();
            ids
        };
        assert_eq!(ids(&from_list), ids(&from_error));
        assert!(listed_memories("Forgot memory mem_1.").is_empty());
    }

    #[tokio::test]
    async fn remember_accepts_the_shapes_small_models_send() {
        let store = MetadataStore::open_in_memory().unwrap();
        let tool = MemoryTool::new(store.clone());
        for args in [
            // Flat form with no key or scope.
            json!({"action": "remember", "text": "My birthday is on May 3."}),
            // Bare string scope and explicit nulls.
            json!({"action": "remember", "text": "I prefer short answers.", "scope": "global", "key": null, "memory_id": null}),
            // Explicit key.
            json!({"action": "remember", "key": "theme", "text": "Dark mode.", "scope": "global"}),
        ] {
            assert!(tool.mutation_for_args(&args).unwrap(), "{args}");
            tool.execute(args).await.unwrap();
        }
        let stored = store.list_memories(MemoryFilter::default()).unwrap();
        let keys: Vec<_> = stored
            .iter()
            .filter_map(|record| record.key.as_deref())
            .collect();
        assert!(keys.contains(&"my_birthday_is_on_may_3"), "{keys:?}");
        assert!(keys.contains(&"i_prefer_short_answers"), "{keys:?}");
        assert!(keys.contains(&"theme"), "{keys:?}");
        assert!(stored
            .iter()
            .all(|record| record.scope == MemoryScope::Global));
    }

    #[test]
    fn derived_keys_are_bounded_and_utf8_safe() {
        let long = "ğüşiöç".repeat(40);
        let key = key_or_derived(&Fields::new(), &long).unwrap();
        assert!(key.len() <= 64 && !key.is_empty());
        assert_eq!(key_or_derived(&Fields::new(), "!!!").unwrap(), "note");
    }

    #[tokio::test]
    async fn memory_actions_validate_scope_and_preserve_crud_contract() {
        let store = MetadataStore::open_in_memory().unwrap();
        let tool = MemoryTool::new(store.clone());
        let created: Value = serde_json::from_str(
            &tool
                .execute(json!({
                    "action": "remember", "key": "language", "text": "I prefer English",
                    "scope": "global"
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
                "scope": "session", "session_id": "different",
                "key": "language", "text": "French"
            }))
            .await
            .expect_err("update must match the record's scope");
        assert!(mismatch.to_string().contains("scope"));

        tool.execute(json!({"action": "forget", "memory_id": id, "scope": "global"}))
            .await
            .unwrap();
        assert!(store
            .list_memories(MemoryFilter::default())
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn list_honors_project_and_session_scopes() {
        let store = MetadataStore::open_in_memory().unwrap();
        store
            .create_session("sess-1", None, "Test Session", None)
            .unwrap();
        let tool = MemoryTool::new(store);
        let project_dir =
            std::env::temp_dir().join(format!("pivon-mem-proj-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&project_dir).unwrap();
        let project_root = project_dir.to_string_lossy().to_string();

        tool.execute(json!({
            "action": "remember",
            "key": "global_pref",
            "text": "Global note",
            "scope": "global"
        }))
        .await
        .unwrap();
        tool.execute(json!({
            "action": "remember",
            "key": "proj_pref",
            "text": "Project note",
            "scope": "project",
            "project_root": &project_root
        }))
        .await
        .unwrap();
        tool.execute(json!({
            "action": "remember",
            "key": "sess_pref",
            "text": "Session note",
            "scope": "session",
            "session_id": "sess-1"
        }))
        .await
        .unwrap();

        let project_list: Value = serde_json::from_str(
            &tool
                .execute(json!({
                    "action": "list",
                    "scope": "project",
                    "project_root": &project_root
                }))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(project_list.as_array().unwrap().len(), 1);
        assert_eq!(project_list[0]["key"], "proj_pref");
        let _ = std::fs::remove_dir_all(&project_dir);

        let session_list: Value = serde_json::from_str(
            &tool
                .execute(json!({
                    "action": "list",
                    "scope": "session",
                    "session_id": "sess-1"
                }))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(session_list.as_array().unwrap().len(), 1);
        assert_eq!(session_list[0]["key"], "sess_pref");
    }

    #[tokio::test]
    async fn project_scope_uses_default_project_root_unless_explicitly_overridden() {
        let store = MetadataStore::open_in_memory().unwrap();
        let default_dir =
            std::env::temp_dir().join(format!("pivon-mem-def-{}", uuid::Uuid::new_v4()));
        let explicit_dir =
            std::env::temp_dir().join(format!("pivon-mem-exp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&default_dir).unwrap();
        std::fs::create_dir_all(&explicit_dir).unwrap();
        let default_root = default_dir.to_string_lossy().to_string();
        let explicit_root = explicit_dir.to_string_lossy().to_string();

        let tool = MemoryTool::new(store).with_default_project_root(&default_root);
        let args_default = json!({
            "action": "remember",
            "key": "proj_default",
            "text": "Uses workspace default",
            "scope": "project"
        });
        assert!(tool.mutation_for_args(&args_default).unwrap());
        tool.execute(args_default).await.unwrap();

        tool.execute(json!({
            "action": "remember",
            "key": "proj_explicit",
            "text": "Uses explicit project",
            "scope": "project",
            "project_root": &explicit_root
        }))
        .await
        .unwrap();

        let default_list: Value = serde_json::from_str(
            &tool
                .execute(json!({
                    "action": "list",
                    "scope": "project"
                }))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(default_list.as_array().unwrap().len(), 1);
        assert_eq!(default_list[0]["key"], "proj_default");

        let explicit_list: Value = serde_json::from_str(
            &tool
                .execute(json!({
                    "action": "list",
                    "scope": "project",
                    "project_root": &explicit_root
                }))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(explicit_list.as_array().unwrap().len(), 1);
        assert_eq!(explicit_list[0]["key"], "proj_explicit");

        let _ = std::fs::remove_dir_all(&default_dir);
        let _ = std::fs::remove_dir_all(&explicit_dir);
    }
}
