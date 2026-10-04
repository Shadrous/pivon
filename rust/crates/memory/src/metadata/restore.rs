use super::{
    explicit_memory::{MemoryProvenance, MemoryRecord, MemoryRevision, MemoryScope, MemoryState},
    FullBackupPayload, MessageRecord, MetadataStore, ScheduledTaskRecord, SessionRecord,
    SummaryRecord, TrustSufficientStatistics, FULL_BACKUP_VERSION,
};
use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, TransactionBehavior};
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::path::{Component, Path, PathBuf};

pub const MAX_FULL_BACKUP_BYTES: usize = 64 * 1024 * 1024;
const LEGACY_FULL_BACKUP_VERSION: &str = "0.5.0";
const TRUST_STATISTICS_VERSION: i64 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BackupValidation {
    pub source_version: String,
    pub session_count: usize,
    pub message_count: usize,
    pub summary_count: usize,
    pub trust_domain_count: usize,
    pub scheduled_task_count: usize,
    pub scheduled_task_run_count: usize,
    pub explicit_memory_count: usize,
    pub explicit_memory_revision_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RestoreImportReport {
    pub source_version: String,
    pub migrated_from_legacy: bool,
    pub session_count: usize,
    pub message_count: usize,
    pub summary_count: usize,
    pub trust_domain_count: usize,
    pub scheduled_task_count: usize,
    pub scheduled_task_run_count: usize,
    pub explicit_memory_count: usize,
    pub explicit_memory_revision_count: usize,
    pub disabled_task_count: usize,
    pub vector_cache_included: bool,
}

/// Publication failure that records whether the live SQLite transaction
/// committed before a subsequent stage-detach failure.
#[derive(Debug, thiserror::Error)]
pub enum BackupStagePublicationError {
    #[error("restore was not committed: {0}")]
    BeforeCommit(#[source] anyhow::Error),
    #[error("restore committed, but private-stage cleanup failed: {0}")]
    Committed(#[source] anyhow::Error),
}

impl BackupStagePublicationError {
    pub fn committed(&self) -> bool {
        matches!(self, Self::Committed(_))
    }
}

struct ParsedBackup {
    source_version: String,
    payload: FullBackupPayload,
}

/// `serde_json::Value` accepts duplicate object keys and keeps the last value.
/// A backup is an import boundary, so reject duplicate keys at every depth.
struct UniqueJson(Value);

impl<'de> Deserialize<'de> for UniqueJson {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(UniqueJsonVisitor)
    }
}

struct UniqueJsonVisitor;

impl<'de> Visitor<'de> for UniqueJsonVisitor {
    type Value = UniqueJson;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a JSON value without duplicate object keys")
    }

    fn visit_bool<E>(self, value: bool) -> std::result::Result<Self::Value, E> {
        Ok(UniqueJson(Value::Bool(value)))
    }

    fn visit_i64<E>(self, value: i64) -> std::result::Result<Self::Value, E> {
        Ok(UniqueJson(Value::from(value)))
    }

    fn visit_u64<E>(self, value: u64) -> std::result::Result<Self::Value, E> {
        Ok(UniqueJson(Value::from(value)))
    }

    fn visit_f64<E>(self, value: f64) -> std::result::Result<Self::Value, E>
    where
        E: de::Error,
    {
        serde_json::Number::from_f64(value)
            .map(|number| UniqueJson(Value::Number(number)))
            .ok_or_else(|| E::custom("non-finite JSON number"))
    }

    fn visit_str<E>(self, value: &str) -> std::result::Result<Self::Value, E> {
        Ok(UniqueJson(Value::String(value.to_owned())))
    }

    fn visit_string<E>(self, value: String) -> std::result::Result<Self::Value, E> {
        Ok(UniqueJson(Value::String(value)))
    }

    fn visit_none<E>(self) -> std::result::Result<Self::Value, E> {
        Ok(UniqueJson(Value::Null))
    }

    fn visit_unit<E>(self) -> std::result::Result<Self::Value, E> {
        Ok(UniqueJson(Value::Null))
    }

    fn visit_seq<A>(self, mut sequence: A) -> std::result::Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut values = Vec::new();
        while let Some(value) = sequence.next_element::<UniqueJson>()? {
            values.push(value.0);
        }
        Ok(UniqueJson(Value::Array(values)))
    }

    fn visit_map<A>(self, mut map: A) -> std::result::Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut values = serde_json::Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if values.contains_key(&key) {
                return Err(de::Error::custom(format!(
                    "duplicate JSON object key '{key}'"
                )));
            }
            let value = map.next_value::<UniqueJson>()?;
            values.insert(key, value.0);
        }
        Ok(UniqueJson(Value::Object(values)))
    }
}

fn parse_unique_json(bytes: &[u8]) -> Result<Value> {
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    let value = UniqueJson::deserialize(&mut deserializer)
        .context("backup contains invalid or duplicate-key JSON")?;
    deserializer
        .end()
        .context("backup contains trailing data after the JSON value")?;
    Ok(value.0)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyBackupV05 {
    export_timestamp: u64,
    version: String,
    sessions: Vec<LegacySessionV05>,
    messages: Vec<LegacyMessageV05>,
    summaries: Vec<LegacySummaryV05>,
    source_trust: Vec<crate::trust::TrustRecord>,
    scheduled_tasks: Vec<LegacyTaskV05>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacySessionV05 {
    id: String,
    parent_session_id: Option<String>,
    title: String,
    is_summarizing: bool,
    created_at: u64,
    updated_at: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyMessageV05 {
    id: String,
    session_id: String,
    parent_message_id: Option<String>,
    role: String,
    content: Option<String>,
    name: Option<String>,
    tool_call_id: Option<String>,
    tool_calls_json: Option<String>,
    token_count: usize,
    created_at: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacySummaryV05 {
    id: String,
    session_id: String,
    level: usize,
    start_message_id: Option<String>,
    end_message_id: Option<String>,
    summary_text: String,
    token_count: usize,
    created_at: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyTaskV05 {
    id: String,
    task_type: String,
    schedule_type: String,
    schedule_expr: String,
    next_run_at: u64,
    payload: String,
    description: String,
    enabled: bool,
    created_at: u64,
    last_run_at: Option<u64>,
    last_status: Option<String>,
    run_count: usize,
    max_runs: Option<usize>,
}

pub fn validate_full_backup_json(bytes: &[u8]) -> Result<BackupValidation> {
    let parsed = parse_full_backup(bytes)?;
    let payload = parsed.payload;
    Ok(BackupValidation {
        source_version: parsed.source_version,
        session_count: payload.sessions.len(),
        message_count: payload.messages.len(),
        summary_count: payload.summaries.len(),
        trust_domain_count: payload.source_trust.len(),
        scheduled_task_count: payload.scheduled_tasks.len(),
        scheduled_task_run_count: payload.scheduled_task_runs.len(),
        explicit_memory_count: payload.explicit_memories.len(),
        explicit_memory_revision_count: payload.explicit_memory_revisions.len(),
    })
}

/// Build a private SQLite database from a validated full-backup JSON snapshot.
/// The destination must be a newly-created private sibling selected by the API.
pub fn stage_full_backup_json(path: &Path, bytes: &[u8]) -> Result<RestoreImportReport> {
    let parsed = parse_full_backup(bytes)?;
    if path.exists() {
        bail!("restore staging path already exists");
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create staging directory {}", parent.display()))?;
    }
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| {
            format!(
                "failed to reserve private restore database {}",
                path.display()
            )
        })?;

    let result = import_to_database(path, &parsed);
    if result.is_err() {
        remove_database_family(path);
    }
    result
}

impl MetadataStore {
    /// Atomically replace the portable backup-owned records from a validated
    /// private stage. The attached stage is read-only by convention; all live
    /// mutations happen in one transaction on the existing database connection.
    pub fn publish_full_backup_stage(
        &self,
        stage_path: &Path,
    ) -> std::result::Result<(), BackupStagePublicationError> {
        publish_staged_database(self, stage_path, false)
    }
}

fn parse_full_backup(bytes: &[u8]) -> Result<ParsedBackup> {
    if bytes.is_empty() {
        bail!("backup file is empty");
    }
    if bytes.len() > MAX_FULL_BACKUP_BYTES {
        bail!(
            "backup exceeds the {} MiB size limit",
            MAX_FULL_BACKUP_BYTES / (1024 * 1024)
        );
    }
    let value = parse_unique_json(bytes)?;
    let object = value
        .as_object()
        .context("backup root must be a JSON object")?;
    let version = object
        .get("version")
        .and_then(Value::as_str)
        .context("backup version is missing or is not a string")?
        .to_owned();

    let parsed = match version.as_str() {
        FULL_BACKUP_VERSION => {
            check_object_keys_with_optional(
                &value,
                &[
                    "export_timestamp",
                    "version",
                    "sessions",
                    "messages",
                    "summaries",
                    "source_trust",
                    "trust_statistics",
                    "scheduled_tasks",
                    "scheduled_task_runs",
                    "explicit_memories",
                    "explicit_memory_revisions",
                ],
                &["domain_preferences"],
                "backup",
            )?;
            check_v06_shape(&value)?;
            let payload: FullBackupPayload = serde_json::from_value(value)
                .context("backup 0.6.0 has an invalid field or record")?;
            ParsedBackup {
                source_version: version.clone(),
                payload,
            }
        }
        LEGACY_FULL_BACKUP_VERSION => {
            check_object_keys(
                &value,
                &[
                    "export_timestamp",
                    "version",
                    "sessions",
                    "messages",
                    "summaries",
                    "source_trust",
                    "scheduled_tasks",
                ],
                "legacy backup",
            )?;
            check_v05_shape(&value)?;
            let legacy: LegacyBackupV05 = serde_json::from_value(value)
                .context("backup 0.5.0 has an invalid field or record")?;
            ParsedBackup {
                source_version: version.clone(),
                payload: migrate_v05(legacy)?,
            }
        }
        unsupported => bail!("unsupported backup version '{unsupported}'"),
    };
    validate_payload(&parsed.payload)?;
    Ok(parsed)
}

fn check_v06_shape(value: &Value) -> Result<()> {
    for (key, expected) in [
        ("sessions", SESSION_KEYS),
        ("summaries", SUMMARY_V06_KEYS),
        ("source_trust", TRUST_KEYS),
        ("trust_statistics", TRUST_STAT_KEYS),
        ("scheduled_tasks", TASK_V06_KEYS),
        ("scheduled_task_runs", TASK_RUN_KEYS),
        ("explicit_memories", MEMORY_KEYS),
        ("explicit_memory_revisions", MEMORY_REVISION_KEYS),
    ] {
        let records = value[key]
            .as_array()
            .with_context(|| format!("backup field '{key}' must be an array"))?;
        check_record_array(records, expected, key)?;
    }
    for (index, record) in value["messages"].as_array().unwrap().iter().enumerate() {
        check_object_keys_with_optional(
            record,
            MESSAGE_KEYS,
            &["sources_json"],
            &format!("messages[{index}]"),
        )?;
    }
    if let Some(preferences) = value.get("domain_preferences") {
        let records = preferences
            .as_array()
            .context("backup field 'domain_preferences' must be an array")?;
        check_record_array(records, DOMAIN_PREFERENCE_KEYS, "domain_preferences")?;
    }
    for record in value["explicit_memories"].as_array().unwrap() {
        match record.get("scope").and_then(Value::as_object) {
            Some(scope) => match scope.get("kind").and_then(Value::as_str) {
                Some("global") => {
                    check_object_keys(record.get("scope").unwrap(), &["kind"], "memory scope")?
                }
                Some("session") => check_object_keys(
                    record.get("scope").unwrap(),
                    &["kind", "session_id"],
                    "memory scope",
                )?,
                Some("project") => check_object_keys(
                    record.get("scope").unwrap(),
                    &["kind", "project_root"],
                    "memory scope",
                )?,
                _ => bail!("memory scope has an unsupported kind"),
            },
            _ => bail!("memory scope must be a tagged JSON object"),
        }
    }
    Ok(())
}

fn check_v05_shape(value: &Value) -> Result<()> {
    for (key, expected) in [
        ("sessions", SESSION_KEYS),
        ("messages", MESSAGE_KEYS),
        ("summaries", SUMMARY_V05_KEYS),
        ("source_trust", TRUST_KEYS),
        ("scheduled_tasks", TASK_V05_KEYS),
    ] {
        let records = value[key]
            .as_array()
            .with_context(|| format!("backup field '{key}' must be an array"))?;
        check_record_array(records, expected, key)?;
    }
    Ok(())
}

const SESSION_KEYS: &[&str] = &[
    "id",
    "parent_session_id",
    "title",
    "is_summarizing",
    "created_at",
    "updated_at",
];
const MESSAGE_KEYS: &[&str] = &[
    "id",
    "session_id",
    "parent_message_id",
    "role",
    "content",
    "name",
    "tool_call_id",
    "tool_calls_json",
    "token_count",
    "created_at",
];
const DOMAIN_PREFERENCE_KEYS: &[&str] = &["domain", "preference"];
const SUMMARY_V05_KEYS: &[&str] = &[
    "id",
    "session_id",
    "level",
    "start_message_id",
    "end_message_id",
    "summary_text",
    "token_count",
    "created_at",
];
const SUMMARY_V06_KEYS: &[&str] = &[
    "id",
    "session_id",
    "level",
    "start_message_id",
    "end_message_id",
    "summary_text",
    "token_count",
    "created_at",
    "method",
    "degraded",
    "failure_reason",
];
const TRUST_KEYS: &[&str] = &[
    "domain",
    "trust_score",
    "total_ratings",
    "tier",
    "badge_color",
];
const TRUST_STAT_KEYS: &[&str] = &[
    "domain",
    "feedback_sum",
    "feedback_count",
    "prior_score",
    "prior_weight",
    "statistics_version",
];
const TASK_V05_KEYS: &[&str] = &[
    "id",
    "task_type",
    "schedule_type",
    "schedule_expr",
    "next_run_at",
    "payload",
    "description",
    "enabled",
    "created_at",
    "last_run_at",
    "last_status",
    "run_count",
    "max_runs",
];
const TASK_V06_KEYS: &[&str] = &[
    "id",
    "task_type",
    "schedule_type",
    "schedule_expr",
    "next_run_at",
    "payload",
    "description",
    "enabled",
    "created_at",
    "last_run_at",
    "last_status",
    "run_count",
    "max_runs",
    "permission_policy",
];
const TASK_RUN_KEYS: &[&str] = &[
    "run_id",
    "task_id",
    "occurrence_at",
    "task_revision",
    "owner_id",
    "attempt",
    "claimed_at",
    "started_at",
    "finished_at",
    "status",
    "result",
    "transcript_ref",
    "error",
    "result_truncated",
    "cancel_requested_at",
];
const MEMORY_KEYS: &[&str] = &[
    "id",
    "key",
    "text",
    "scope",
    "source_session_id",
    "source_message_id",
    "provenance",
    "state",
    "revision",
    "created_at",
    "updated_at",
];
const MEMORY_REVISION_KEYS: &[&str] = &["memory_id", "revision", "changed_at", "change"];

fn check_record_array(records: &[Value], keys: &[&str], label: &str) -> Result<()> {
    if records.len() > 500_000 {
        bail!("backup field '{label}' has too many records");
    }
    for (index, record) in records.iter().enumerate() {
        check_object_keys(record, keys, &format!("{label}[{index}]"))?;
    }
    Ok(())
}

fn check_object_keys(value: &Value, expected: &[&str], label: &str) -> Result<()> {
    let object = value
        .as_object()
        .with_context(|| format!("{label} must be a JSON object"))?;
    let expected: HashSet<&str> = expected.iter().copied().collect();
    let actual: HashSet<&str> = object.keys().map(String::as_str).collect();
    if actual != expected {
        let missing = expected.difference(&actual).copied().collect::<Vec<_>>();
        let unknown = actual.difference(&expected).copied().collect::<Vec<_>>();
        bail!("{label} has missing fields {missing:?} or unsupported fields {unknown:?}");
    }
    Ok(())
}

fn check_object_keys_with_optional(
    value: &Value,
    required: &[&str],
    optional: &[&str],
    label: &str,
) -> Result<()> {
    let object = value
        .as_object()
        .with_context(|| format!("{label} must be a JSON object"))?;
    let actual: HashSet<&str> = object.keys().map(String::as_str).collect();
    let required: HashSet<&str> = required.iter().copied().collect();
    let optional: HashSet<&str> = optional.iter().copied().collect();
    let missing = required.difference(&actual).copied().collect::<Vec<_>>();
    let unknown = actual
        .difference(&required)
        .filter(|key| !optional.contains(**key))
        .copied()
        .collect::<Vec<_>>();
    if !missing.is_empty() || !unknown.is_empty() {
        bail!("{label} has missing fields {missing:?} or unsupported fields {unknown:?}");
    }
    Ok(())
}

fn migrate_v05(legacy: LegacyBackupV05) -> Result<FullBackupPayload> {
    if legacy.version != LEGACY_FULL_BACKUP_VERSION {
        bail!("legacy payload version changed during parse");
    }
    let source_trust = legacy.source_trust;
    let trust_statistics = source_trust
        .iter()
        .map(|record| TrustSufficientStatistics {
            domain: record.domain.clone(),
            feedback_sum: 0.0,
            feedback_count: 0,
            prior_score: record.trust_score,
            prior_weight: if record.total_ratings > 0 {
                record.total_ratings as f64
            } else {
                3.0
            },
            statistics_version: TRUST_STATISTICS_VERSION,
        })
        .collect();
    Ok(FullBackupPayload {
        export_timestamp: legacy.export_timestamp,
        version: FULL_BACKUP_VERSION.to_owned(),
        sessions: legacy
            .sessions
            .into_iter()
            .map(|session| {
                let _prior_summary_was_running = session.is_summarizing;
                SessionRecord {
                    id: session.id,
                    parent_session_id: session.parent_session_id,
                    title: session.title,
                    // An in-progress summary belongs to the old process and cannot
                    // be resumed after import.
                    is_summarizing: false,
                    created_at: session.created_at,
                    updated_at: session.updated_at,
                }
            })
            .collect(),
        messages: legacy
            .messages
            .into_iter()
            .map(|message| MessageRecord {
                id: message.id,
                session_id: message.session_id,
                parent_message_id: message.parent_message_id,
                role: message.role,
                content: message.content,
                name: message.name,
                tool_call_id: message.tool_call_id,
                tool_calls_json: message.tool_calls_json,
                sources_json: None,
                token_count: message.token_count,
                created_at: message.created_at,
            })
            .collect(),
        summaries: legacy
            .summaries
            .into_iter()
            .map(|summary| SummaryRecord {
                id: summary.id,
                session_id: summary.session_id,
                level: summary.level,
                start_message_id: summary.start_message_id,
                end_message_id: summary.end_message_id,
                summary_text: summary.summary_text,
                token_count: summary.token_count,
                created_at: summary.created_at,
                method: "legacy".to_owned(),
                degraded: true,
                failure_reason: None,
            })
            .collect(),
        source_trust,
        trust_statistics,
        domain_preferences: Vec::new(),
        scheduled_tasks: legacy
            .scheduled_tasks
            .into_iter()
            .map(|task| {
                let permission_policy = match task.task_type.as_str() {
                    "system_command" => "exact_system_command",
                    "reminder" => "notify_only",
                    "agent_prompt" => "bounded_local_reads",
                    _ => "notify_only",
                };
                ScheduledTaskRecord {
                    id: task.id,
                    task_type: task.task_type,
                    schedule_type: task.schedule_type,
                    schedule_expr: task.schedule_expr,
                    next_run_at: task.next_run_at,
                    payload: task.payload,
                    description: task.description,
                    enabled: task.enabled,
                    created_at: task.created_at,
                    last_run_at: task.last_run_at,
                    last_status: task.last_status,
                    run_count: task.run_count,
                    max_runs: task.max_runs,
                    permission_policy: permission_policy.to_owned(),
                }
            })
            .collect(),
        scheduled_task_runs: Vec::new(),
        explicit_memories: Vec::<MemoryRecord>::new(),
        explicit_memory_revisions: Vec::<MemoryRevision>::new(),
    })
}

fn validate_payload(payload: &FullBackupPayload) -> Result<()> {
    if payload.version != FULL_BACKUP_VERSION {
        bail!("normalized backup version is invalid");
    }
    ensure_sqlite_integer(payload.export_timestamp, "export timestamp")?;

    let mut sessions = HashMap::new();
    for session in &payload.sessions {
        validate_id(&session.id, "session ID")?;
        ensure_sqlite_integer(session.created_at, "session creation time")?;
        ensure_sqlite_integer(session.updated_at, "session update time")?;
        if session.created_at > session.updated_at {
            bail!(
                "session '{}' has an update time before creation",
                session.id
            );
        }
        if sessions.insert(session.id.as_str(), session).is_some() {
            bail!("backup contains duplicate session ID '{}''", session.id);
        }
    }
    for session in &payload.sessions {
        if let Some(parent) = session.parent_session_id.as_deref() {
            if parent == session.id || !sessions.contains_key(parent) {
                bail!(
                    "session '{}' has a missing or self-referencing parent",
                    session.id
                );
            }
        }
    }
    validate_parent_graph(
        payload
            .sessions
            .iter()
            .map(|session| (session.id.as_str(), session.parent_session_id.as_deref())),
        "session",
    )?;

    let mut messages = HashMap::new();
    for message in &payload.messages {
        validate_id(&message.id, "message ID")?;
        if !sessions.contains_key(message.session_id.as_str()) {
            bail!("message '{}' refers to a missing session", message.id);
        }
        ensure_sqlite_integer(message.created_at, "message creation time")?;
        ensure_sqlite_integer(message.token_count as u64, "message token count")?;
        if !matches!(
            message.role.as_str(),
            "user" | "assistant" | "tool" | "system"
        ) {
            bail!(
                "message '{}' has unsupported role '{}''",
                message.id,
                message.role
            );
        }
        if let Some(calls) = message.tool_calls_json.as_deref() {
            let calls = parse_unique_json(calls.as_bytes())
                .with_context(|| format!("message '{}' has invalid tool-call JSON", message.id))?;
            if !calls.is_array() {
                bail!("message '{}' tool calls must be a JSON array", message.id);
            }
        }
        if let Some(sources) = message.sources_json.as_deref() {
            if message.role != "tool" {
                bail!(
                    "message '{}' contains source evidence but is not a tool message",
                    message.id
                );
            }
            let evidence: Vec<crate::search_graph::SourceEvidence> = serde_json::from_str(sources)
                .with_context(|| {
                    format!("message '{}' has invalid source evidence JSON", message.id)
                })?;
            if evidence.len() > 100 {
                bail!(
                    "message '{}' has too many source evidence records",
                    message.id
                );
            }
            for source in &evidence {
                if !crate::search_graph::is_citable_source_url(&source.url)
                    || source.source_id.trim().is_empty()
                    || source.source_id != crate::search_graph::source_identity(&source.url)
                    || source.domain != crate::trust::normalize_domain(&source.url)
                    || source.title.len() > crate::search_graph::models::MAX_SOURCE_TITLE_BYTES
                    || source.snippet.len() > crate::search_graph::models::MAX_SOURCE_SNIPPET_BYTES
                    || !source.relevance_score.is_finite()
                    || !source.rank_score.is_finite()
                    || !source.domain_prior_score.is_finite()
                    || source
                        .domain_preference
                        .is_some_and(|value| !matches!(value, -1 | 1))
                {
                    bail!(
                        "message '{}' has invalid source evidence values",
                        message.id
                    );
                }
            }
        }
        if messages.insert(message.id.as_str(), message).is_some() {
            bail!("backup contains duplicate message ID '{}''", message.id);
        }
    }
    for message in &payload.messages {
        if let Some(parent_id) = message.parent_message_id.as_deref() {
            let Some(parent) = messages.get(parent_id) else {
                bail!(
                    "message '{}' refers to a missing parent message",
                    message.id
                );
            };
            if parent.session_id != message.session_id {
                bail!("message '{}' parent belongs to another session", message.id);
            }
        }
    }
    validate_parent_graph(
        payload
            .messages
            .iter()
            .map(|message| (message.id.as_str(), message.parent_message_id.as_deref())),
        "message",
    )?;

    let mut summary_ids = HashSet::new();
    for summary in &payload.summaries {
        validate_id(&summary.id, "summary ID")?;
        if !summary_ids.insert(summary.id.as_str()) {
            bail!("backup contains duplicate summary ID '{}''", summary.id);
        }
        if !sessions.contains_key(summary.session_id.as_str()) {
            bail!("summary '{}' refers to a missing session", summary.id);
        }
        ensure_sqlite_integer(summary.level as u64, "summary level")?;
        ensure_sqlite_integer(summary.token_count as u64, "summary token count")?;
        ensure_sqlite_integer(summary.created_at, "summary creation time")?;
        for message_id in [
            summary.start_message_id.as_deref(),
            summary.end_message_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            let Some(message) = messages.get(message_id) else {
                bail!("summary '{}' refers to a missing message", summary.id);
            };
            if message.session_id != summary.session_id {
                bail!(
                    "summary '{}' refers to a message in another session",
                    summary.id
                );
            }
        }
        if !matches!(summary.method.as_str(), "llm" | "extractive" | "legacy") {
            bail!("summary '{}' has an unsupported method", summary.id);
        }
    }

    validate_trust(payload)?;
    validate_domain_preferences(payload)?;
    validate_tasks(payload)?;
    validate_memories(payload, &sessions, &messages)?;
    Ok(())
}

fn validate_domain_preferences(payload: &FullBackupPayload) -> Result<()> {
    let mut domains = HashSet::new();
    for preference in &payload.domain_preferences {
        let normalized = crate::trust::normalize_preference_domain(&preference.domain)?;
        if normalized != preference.domain {
            bail!("backup contains a non-normalized or empty preference domain");
        }
        if !matches!(preference.preference, -1 | 1) {
            bail!("backup domain preference must be -1 or 1");
        }
        if !domains.insert(preference.domain.as_str()) {
            bail!(
                "backup contains duplicate preference domain '{}'",
                preference.domain
            );
        }
    }
    Ok(())
}

fn validate_trust(payload: &FullBackupPayload) -> Result<()> {
    let mut records = HashMap::new();
    for trust in &payload.source_trust {
        let domain = crate::trust::normalize_domain(&trust.domain);
        if domain.is_empty() || domain != trust.domain {
            bail!("backup contains a non-normalized or empty trust domain");
        }
        if !trust.trust_score.is_finite() || !(1.0..=10.0).contains(&trust.trust_score) {
            bail!("trust domain '{}' has an invalid score", trust.domain);
        }
        if trust.total_ratings < 0 {
            bail!(
                "trust domain '{}' has a negative feedback count",
                trust.domain
            );
        }
        let canonical = crate::trust::TrustRecord::new(
            trust.domain.clone(),
            trust.trust_score,
            trust.total_ratings,
        );
        if canonical.tier != trust.tier || canonical.badge_color != trust.badge_color {
            bail!(
                "trust domain '{}' contains inconsistent display metadata",
                trust.domain
            );
        }
        if records.insert(trust.domain.as_str(), trust).is_some() {
            bail!("backup contains duplicate trust domain '{}''", trust.domain);
        }
    }
    let mut statistics = HashSet::new();
    for stat in &payload.trust_statistics {
        let Some(record) = records.get(stat.domain.as_str()) else {
            bail!("trust statistics refer to a missing trust domain");
        };
        if !statistics.insert(stat.domain.as_str()) {
            bail!(
                "backup contains duplicate trust statistics for '{}''",
                stat.domain
            );
        }
        if !stat.feedback_sum.is_finite()
            || !stat.prior_score.is_finite()
            || !stat.prior_weight.is_finite()
            || !(1.0..=10.0).contains(&stat.prior_score)
            || stat.prior_weight <= 0.0
            || stat.feedback_count < 0
            || stat.statistics_version != TRUST_STATISTICS_VERSION
        {
            bail!(
                "trust domain '{}' has invalid sufficient statistics",
                stat.domain
            );
        }
        if (stat.feedback_count == 0 && stat.feedback_sum != 0.0)
            || (stat.feedback_count > 0
                && (stat.feedback_sum < stat.feedback_count as f64
                    || stat.feedback_sum > 10.0 * stat.feedback_count as f64))
        {
            bail!(
                "trust domain '{}' has out-of-range feedback statistics",
                stat.domain
            );
        }
        if record.total_ratings != stat.feedback_count {
            bail!(
                "trust domain '{}' count does not match its statistics",
                stat.domain
            );
        }
        let expected = crate::trust::calculate_bayesian_score(
            stat.prior_score,
            stat.prior_weight,
            stat.feedback_sum,
            stat.feedback_count,
        );
        let expected =
            crate::trust::TrustRecord::new(stat.domain.clone(), expected, stat.feedback_count);
        if (record.trust_score - expected.trust_score).abs() > 0.01 {
            bail!(
                "trust domain '{}' score does not match its statistics",
                stat.domain
            );
        }
        ensure_sqlite_integer(stat.feedback_count as u64, "trust feedback count")?;
    }
    if statistics.len() != records.len() {
        bail!("backup must contain sufficient statistics for every trust domain");
    }
    Ok(())
}

fn validate_tasks(payload: &FullBackupPayload) -> Result<()> {
    let mut tasks = HashMap::new();
    for task in &payload.scheduled_tasks {
        validate_id(&task.id, "scheduled task ID")?;
        if tasks.insert(task.id.as_str(), task).is_some() {
            bail!("backup contains duplicate scheduled task ID '{}''", task.id);
        }
        ensure_sqlite_integer(task.next_run_at, "scheduled task next run")?;
        ensure_sqlite_integer(task.created_at, "scheduled task creation time")?;
        if let Some(value) = task.last_run_at {
            ensure_sqlite_integer(value, "scheduled task last run")?;
        }
        ensure_sqlite_integer(task.run_count as u64, "scheduled task run count")?;
        if let Some(value) = task.max_runs {
            ensure_sqlite_integer(value as u64, "scheduled task run limit")?;
        }
        if !matches!(
            task.task_type.as_str(),
            "system_command" | "agent_prompt" | "reminder"
        ) {
            bail!("scheduled task '{}' has an unsupported task type", task.id);
        }
        if !matches!(
            task.schedule_type.as_str(),
            "once" | "daily" | "cron" | "interval"
        ) {
            bail!(
                "scheduled task '{}' has an unsupported schedule type",
                task.id
            );
        }
        let expected_policy = match task.task_type.as_str() {
            "system_command" => "exact_system_command",
            "agent_prompt" => "bounded_local_reads",
            "reminder" => "notify_only",
            _ => unreachable!("task type was validated above"),
        };
        if task.permission_policy != expected_policy {
            bail!(
                "scheduled task '{}' permission policy does not match its task type",
                task.id
            );
        }
        if task.schedule_expr.trim().is_empty() {
            bail!(
                "scheduled task '{}' has an empty schedule expression",
                task.id
            );
        }
        if !matches!(
            task.permission_policy.as_str(),
            "bounded_local_reads" | "exact_system_command" | "notify_only"
        ) {
            bail!(
                "scheduled task '{}' has an unsupported permission policy",
                task.id
            );
        }
    }
    let mut run_ids = HashSet::new();
    let mut occurrences = HashSet::new();
    for record in &payload.scheduled_task_runs {
        let run = &record.run;
        validate_id(&run.run_id, "scheduled run ID")?;
        validate_id(&run.owner_id, "scheduled run owner ID")?;
        if !run_ids.insert(run.run_id.as_str()) {
            bail!(
                "backup contains duplicate scheduled run ID '{}''",
                run.run_id
            );
        }
        if !tasks.contains_key(run.task_id.as_str()) {
            bail!("scheduled run '{}' refers to a missing task", run.run_id);
        }
        if !occurrences.insert((run.task_id.as_str(), run.occurrence_at)) {
            bail!(
                "backup contains duplicate task occurrence for '{}''",
                run.task_id
            );
        }
        ensure_sqlite_integer(run.occurrence_at, "scheduled run occurrence")?;
        ensure_sqlite_integer(run.task_revision, "scheduled run task revision")?;
        ensure_sqlite_integer(run.attempt as u64, "scheduled run attempt")?;
        ensure_sqlite_integer(run.claimed_at, "scheduled run claim time")?;
        for value in [run.started_at, run.finished_at, record.cancel_requested_at]
            .into_iter()
            .flatten()
        {
            ensure_sqlite_integer(value, "scheduled run timestamp")?;
        }
        if run.attempt == 0 {
            bail!("scheduled run '{}' has an invalid zero attempt", run.run_id);
        }
        if !matches!(
            run.status.as_str(),
            "claimed"
                | "running"
                | "success"
                | "failed"
                | "needs-attention"
                | "needs-review"
                | "cancelled"
        ) {
            bail!("scheduled run '{}' has an unsupported status", run.run_id);
        }
        if let (Some(started), Some(finished)) = (run.started_at, run.finished_at) {
            if started > finished {
                bail!("scheduled run '{}' finishes before it starts", run.run_id);
            }
        }
    }
    Ok(())
}

fn validate_memories(
    payload: &FullBackupPayload,
    sessions: &HashMap<&str, &SessionRecord>,
    messages: &HashMap<&str, &MessageRecord>,
) -> Result<()> {
    let mut memories = HashMap::new();
    for memory in &payload.explicit_memories {
        validate_id(&memory.id, "explicit memory ID")?;
        if memories.insert(memory.id.as_str(), memory).is_some() {
            bail!(
                "backup contains duplicate explicit memory ID '{}''",
                memory.id
            );
        }
        ensure_sqlite_integer(memory.revision, "explicit memory revision")?;
        ensure_sqlite_integer(memory.created_at, "explicit memory creation time")?;
        ensure_sqlite_integer(memory.updated_at, "explicit memory update time")?;
        if memory.revision == 0 || memory.created_at > memory.updated_at {
            bail!(
                "explicit memory '{}' has invalid revision or timestamps",
                memory.id
            );
        }
        if let MemoryScope::Session { session_id } = &memory.scope {
            if !sessions.contains_key(session_id.as_str()) {
                bail!(
                    "explicit memory '{}' has a missing session scope",
                    memory.id
                );
            }
        }
        if let MemoryScope::Project { project_root } = &memory.scope {
            validate_project_root(project_root).with_context(|| {
                format!(
                    "explicit memory '{}' has an invalid project scope",
                    memory.id
                )
            })?;
        }
        match memory.state {
            MemoryState::Forgotten if memory.key.is_some() || memory.text.is_some() => {
                bail!(
                    "forgotten explicit memory '{}' contains retained fact text",
                    memory.id
                )
            }
            MemoryState::Rejected if memory.key.is_some() || memory.text.is_some() => {
                bail!(
                    "rejected explicit memory '{}' contains retained fact text",
                    memory.id
                )
            }
            MemoryState::Forgotten | MemoryState::Rejected => {}
            _ if memory.key.as_deref().is_none_or(str::is_empty)
                || memory.text.as_deref().is_none_or(str::is_empty) =>
            {
                bail!("explicit memory '{}' is missing its key or text", memory.id)
            }
            _ => {}
        }
        if memory.state == MemoryState::Candidate
            && (memory.provenance != MemoryProvenance::Conversation
                || memory.source_session_id.is_none()
                || memory.source_message_id.is_none())
        {
            bail!(
                "candidate explicit memory '{}' is missing user-conversation provenance",
                memory.id
            );
        }
        if memory.state == MemoryState::Rejected
            && (memory.provenance != MemoryProvenance::Conversation
                || memory.source_session_id.is_some() != memory.source_message_id.is_some())
        {
            bail!(
                "rejected explicit memory '{}' has invalid conversation provenance or partial source links",
                memory.id
            );
        }
        if let Some(session_id) = memory.source_session_id.as_deref() {
            if !sessions.contains_key(session_id) {
                bail!(
                    "explicit memory '{}' has a missing source session",
                    memory.id
                );
            }
        }
        if let Some(message_id) = memory.source_message_id.as_deref() {
            let Some(message) = messages.get(message_id) else {
                bail!(
                    "explicit memory '{}' has a missing source message",
                    memory.id
                );
            };
            if memory.source_session_id.as_deref() != Some(message.session_id.as_str()) {
                bail!(
                    "explicit memory '{}' source message has a different session",
                    memory.id
                );
            }
            if memory.provenance == MemoryProvenance::Conversation && message.role != "user" {
                bail!(
                    "conversation memory '{}' is linked to a non-user source message",
                    memory.id
                );
            }
        }
    }
    let mut revisions = HashMap::<&str, HashSet<u64>>::new();
    for revision in &payload.explicit_memory_revisions {
        let Some(memory) = memories.get(revision.memory_id.as_str()) else {
            bail!("explicit memory revision has no matching memory");
        };
        ensure_sqlite_integer(revision.revision, "explicit memory revision number")?;
        ensure_sqlite_integer(revision.changed_at, "explicit memory revision time")?;
        if revision.revision == 0 || revision.revision > memory.revision {
            bail!(
                "explicit memory '{}' has an out-of-range revision entry",
                memory.id
            );
        }
        if !matches!(
            revision.change.as_str(),
            "created" | "updated" | "forgotten"
        ) {
            bail!(
                "explicit memory '{}' has an unsupported revision event",
                memory.id
            );
        }
        if !revisions
            .entry(revision.memory_id.as_str())
            .or_default()
            .insert(revision.revision)
        {
            bail!(
                "explicit memory '{}' has a duplicate revision number",
                memory.id
            );
        }
    }
    for memory in payload.explicit_memories.iter() {
        let Some(seen) = revisions.get(memory.id.as_str()) else {
            bail!("explicit memory '{}' has no revision lineage", memory.id);
        };
        if seen.len() != memory.revision as usize
            || !(1..=memory.revision).all(|n| seen.contains(&n))
        {
            bail!(
                "explicit memory '{}' has incomplete revision lineage",
                memory.id
            );
        }
    }
    Ok(())
}

/// Project identities are serialized in their canonical lexical form. Do not
/// consult the importing machine's filesystem: backups can outlive their source
/// directories, and an import must not probe an arbitrary path from the file.
fn validate_project_root(project_root: &str) -> Result<()> {
    if project_root.trim().is_empty() {
        bail!("project root must not be empty");
    }
    let path = Path::new(project_root);
    if !path.is_absolute() {
        bail!("project root must be absolute");
    }

    let mut normalized_path = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir | Component::ParentDir => {
                bail!("project root must not contain relative traversal")
            }
            other => normalized_path.push(other.as_os_str()),
        }
    }
    let mut normalized = normalized_path.to_string_lossy().replace('\\', "/");
    #[cfg(windows)]
    {
        normalized = normalized.to_ascii_lowercase();
    }
    if normalized != project_root {
        bail!("project root is not in canonical form");
    }
    Ok(())
}

fn validate_parent_graph<'a>(
    nodes: impl Iterator<Item = (&'a str, Option<&'a str>)>,
    label: &str,
) -> Result<()> {
    let parents = nodes.collect::<HashMap<_, _>>();
    let mut finished = HashSet::new();
    for start in parents.keys().copied() {
        let mut current = Some(start);
        let mut path = HashSet::new();
        while let Some(id) = current {
            if finished.contains(id) {
                break;
            }
            if !path.insert(id) {
                bail!("backup contains a {label} parent cycle at '{id}'");
            }
            current = parents.get(id).copied().flatten();
        }
        finished.extend(path);
    }
    Ok(())
}

fn validate_id(value: &str, label: &str) -> Result<()> {
    if value.trim().is_empty() || value.len() > 1024 || value.chars().any(char::is_control) {
        bail!("backup contains an invalid {label}");
    }
    Ok(())
}

fn ensure_sqlite_integer(value: u64, label: &str) -> Result<()> {
    if value > i64::MAX as u64 {
        bail!("{label} exceeds SQLite's integer range");
    }
    Ok(())
}

fn import_to_database(path: &Path, parsed: &ParsedBackup) -> Result<RestoreImportReport> {
    let store = MetadataStore::open(path).context("failed to initialize staged metadata schema")?;
    // TrustStore owns the additive Bayesian schema migration for old metadata
    // files; it is dropped before the staged database is checkpointed.
    let trust_store = crate::trust::TrustStore::from_metadata_store(&store)
        .context("failed to initialize staged trust schema")?;
    drop(trust_store);
    {
        let mut conn = store
            .conn
            .lock()
            .map_err(|_| anyhow::anyhow!("staged metadata SQLite mutex poisoned"))?;
        insert_payload(&mut conn, &parsed.payload)?;
        verify_foreign_keys(&conn)?;
        checkpoint_for_publish(&conn)?;
    }
    drop(store);

    let report = report_for(&parsed.payload, &parsed.source_version);
    Ok(report)
}

fn publish_staged_database(
    store: &MetadataStore,
    stage_path: &Path,
    fail_before_commit: bool,
) -> std::result::Result<(), BackupStagePublicationError> {
    publish_staged_database_with_failure(store, stage_path, fail_before_commit, false)
}

fn publish_staged_database_with_failure(
    store: &MetadataStore,
    stage_path: &Path,
    fail_before_commit: bool,
    fail_after_commit: bool,
) -> std::result::Result<(), BackupStagePublicationError> {
    if !stage_path.is_file() {
        return Err(BackupStagePublicationError::BeforeCommit(anyhow::anyhow!(
            "restore staging database is missing"
        )));
    }
    let stage = stage_path.to_string_lossy();
    let mut conn_arc = store.conn.lock().map_err(|_| {
        BackupStagePublicationError::BeforeCommit(anyhow::anyhow!("metadata store lock poisoned"))
    })?;
    conn_arc
        .execute("ATTACH DATABASE ?1 AS restore_source", [stage.as_ref()])
        .context("failed to attach validated restore stage")
        .map_err(BackupStagePublicationError::BeforeCommit)?;

    let mut committed = false;
    let publish_result = (|| -> Result<()> {
        verify_attached_stage(&conn_arc)?;
        let transaction = conn_arc.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let apply_result = (|| -> Result<()> {
            ensure_trust_statistics_schema(&transaction)?;
            transaction.execute_batch(
                "DELETE FROM scheduled_task_runs;
                 DELETE FROM explicit_memory_revisions;
                 DELETE FROM explicit_memories;
                 DELETE FROM summaries;
                 DELETE FROM messages;
                 DELETE FROM sessions;
                 DELETE FROM scheduled_tasks;
                 DELETE FROM source_trust;
                 DELETE FROM domain_preferences;
                 DELETE FROM chunks;
                 DELETE FROM documents;

                 INSERT INTO sessions
                    (id, parent_session_id, title, is_summarizing, summarizing_owner,
                     summarizing_attempt, created_at, updated_at)
                 SELECT id, parent_session_id, title, 0, NULL, NULL, created_at, updated_at
                 FROM restore_source.sessions;

                 INSERT INTO messages
                    (id, session_id, parent_message_id, role, content, name, tool_call_id,
                     tool_calls_json, sources_json, token_count, created_at)
                 SELECT id, session_id, parent_message_id, role, content, name, tool_call_id,
                        tool_calls_json, sources_json, token_count, created_at
                 FROM restore_source.messages;

                 INSERT INTO summaries
                    (id, session_id, level, start_message_id, end_message_id, summary_text,
                     token_count, created_at, method, degraded, failure_reason)
                 SELECT id, session_id, level, start_message_id, end_message_id, summary_text,
                        token_count, created_at, method, degraded, failure_reason
                 FROM restore_source.summaries;

                 INSERT INTO scheduled_tasks
                    (id, task_type, schedule_type, schedule_expr, next_run_at, payload,
                     description, enabled, created_at, last_run_at, last_status, run_count,
                     max_runs, revision, permission_policy)
                 SELECT id, task_type, schedule_type, schedule_expr, next_run_at, payload,
                        description, 0, created_at, last_run_at, last_status, run_count,
                        max_runs, 0, permission_policy
                 FROM restore_source.scheduled_tasks;

                 INSERT INTO scheduled_task_runs
                    (run_id, task_id, occurrence_at, task_revision, owner_id, attempt,
                     claimed_at, started_at, finished_at, status, result, transcript_ref,
                     error, result_truncated, cancel_requested_at)
                 SELECT run_id, task_id, occurrence_at, task_revision, owner_id, attempt,
                        claimed_at, started_at, finished_at, status, result, transcript_ref,
                        error, result_truncated, cancel_requested_at
                 FROM restore_source.scheduled_task_runs;

                 INSERT INTO source_trust
                    (domain, trust_score, total_ratings, feedback_sum, feedback_count,
                     prior_score, prior_weight, statistics_version)
                 SELECT domain, trust_score, total_ratings, feedback_sum, feedback_count,
                        prior_score, prior_weight, statistics_version
                 FROM restore_source.source_trust;

                 INSERT INTO domain_preferences (domain, preference)
                 SELECT domain, preference FROM restore_source.domain_preferences;

                 INSERT INTO explicit_memories
                    (id, memory_key, content, scope_kind, project_root, scope_session_id,
                     source_session_id, source_message_id, provenance, state, revision,
                     created_at, updated_at)
                 SELECT id, memory_key, content, scope_kind, project_root, scope_session_id,
                        source_session_id, source_message_id, provenance, state, revision,
                        created_at, updated_at
                 FROM restore_source.explicit_memories;

                 INSERT INTO explicit_memory_revisions
                    (memory_id, revision, changed_at, change_kind)
                 SELECT memory_id, revision, changed_at, change_kind
                 FROM restore_source.explicit_memory_revisions;

                 UPDATE vector_index_state
                 SET dirty = 1,
                     pending_generation = MAX(generation, COALESCE(pending_generation, generation)) + 1
                 WHERE id = 1;",
            )?;
            if fail_before_commit {
                bail!("injected restore publication failure before commit");
            }
            verify_foreign_keys(&transaction)?;
            Ok(())
        })();

        match apply_result {
            Ok(()) => {
                transaction
                    .commit()
                    .context("failed to commit restored database records")?;
                committed = true;
                Ok(())
            }
            Err(error) => {
                drop(transaction);
                Err(error)
            }
        }
    })();

    let detach_result = conn_arc
        .execute_batch("DETACH DATABASE restore_source")
        .map_err(anyhow::Error::new);
    let detach_result = if fail_after_commit && committed {
        Err(anyhow::anyhow!(
            "injected post-commit restore cleanup failure"
        ))
    } else {
        detach_result
    };
    match (publish_result, detach_result) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) if committed => Err(BackupStagePublicationError::Committed(error)),
        (Err(error), Ok(())) => Err(BackupStagePublicationError::BeforeCommit(error)),
        (Ok(()), Err(detach_error)) => Err(BackupStagePublicationError::Committed(
            detach_error.context("failed to detach the private restore stage"),
        )),
        (Err(error), Err(detach_error)) if committed => {
            Err(BackupStagePublicationError::Committed(error.context(
                format!("restore stage cleanup also failed: {detach_error}"),
            )))
        }
        (Err(error), Err(detach_error)) => Err(BackupStagePublicationError::BeforeCommit(
            error.context(format!("restore stage cleanup also failed: {detach_error}")),
        )),
    }
}

fn verify_attached_stage(conn: &Connection) -> Result<()> {
    let quick_check: String = conn
        .query_row("PRAGMA restore_source.quick_check", [], |row| row.get(0))
        .context("failed to check staged SQLite integrity")?;
    if quick_check != "ok" {
        bail!("restore stage failed SQLite integrity check");
    }
    let mut statement = conn.prepare("PRAGMA restore_source.foreign_key_check")?;
    if statement.query([])?.next()?.is_some() {
        bail!("restore stage contains a broken SQLite relationship");
    }
    let tables = {
        let mut statement =
            conn.prepare("SELECT name FROM restore_source.sqlite_master WHERE type = 'table'")?;
        let tables = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<HashSet<_>>>()?;
        tables
    };
    for table in [
        "sessions",
        "messages",
        "summaries",
        "scheduled_tasks",
        "scheduled_task_runs",
        "source_trust",
        "domain_preferences",
        "explicit_memories",
        "explicit_memory_revisions",
    ] {
        if !tables.contains(table) {
            bail!("restore stage is missing expected table '{table}'");
        }
    }
    Ok(())
}

fn ensure_trust_statistics_schema(transaction: &rusqlite::Transaction<'_>) -> Result<()> {
    let mut columns = HashSet::new();
    let mut statement = transaction.prepare("PRAGMA table_info(source_trust)")?;
    for column in statement.query_map([], |row| row.get::<_, String>(1))? {
        columns.insert(column?);
    }
    for (name, definition) in [
        ("feedback_sum", "REAL NOT NULL DEFAULT 0.0"),
        ("feedback_count", "INTEGER NOT NULL DEFAULT 0"),
        ("prior_score", "REAL NOT NULL DEFAULT 5.0"),
        ("prior_weight", "REAL NOT NULL DEFAULT 3.0"),
        ("statistics_version", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        if !columns.contains(name) {
            transaction.execute(
                &format!("ALTER TABLE source_trust ADD COLUMN {name} {definition}"),
                [],
            )?;
        }
    }
    transaction.execute(
        "CREATE INDEX IF NOT EXISTS idx_source_trust_score ON source_trust(trust_score DESC)",
        [],
    )?;
    transaction.execute_batch(
        "CREATE TABLE IF NOT EXISTS domain_preferences (
            domain TEXT PRIMARY KEY,
            preference INTEGER NOT NULL CHECK (preference IN (-1, 1))
        );",
    )?;
    Ok(())
}

fn insert_payload(conn: &mut Connection, payload: &FullBackupPayload) -> Result<()> {
    let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // TrustStore initialization seeds a fresh database; the portable snapshot
    // is authoritative and must replace those seeds exactly.
    transaction.execute("DELETE FROM source_trust", [])?;
    transaction.execute("DELETE FROM domain_preferences", [])?;

    for session in &payload.sessions {
        transaction.execute(
            "INSERT INTO sessions
                (id, parent_session_id, title, is_summarizing, summarizing_owner,
                 summarizing_attempt, created_at, updated_at)
             VALUES (?1, ?2, ?3, 0, NULL, NULL, ?4, ?5)",
            params![
                session.id,
                session.parent_session_id,
                session.title,
                session.created_at as i64,
                session.updated_at as i64,
            ],
        )?;
    }
    for message in &payload.messages {
        transaction.execute(
            "INSERT INTO messages
                (id, session_id, parent_message_id, role, content, name, tool_call_id,
                 tool_calls_json, sources_json, token_count, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                message.id,
                message.session_id,
                message.parent_message_id,
                message.role,
                message.content,
                message.name,
                message.tool_call_id,
                message.tool_calls_json,
                message.sources_json,
                message.token_count as i64,
                message.created_at as i64,
            ],
        )?;
    }
    for summary in &payload.summaries {
        transaction.execute(
            "INSERT INTO summaries
                (id, session_id, level, start_message_id, end_message_id, summary_text,
                 token_count, created_at, method, degraded, failure_reason)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                summary.id,
                summary.session_id,
                summary.level as i64,
                summary.start_message_id,
                summary.end_message_id,
                summary.summary_text,
                summary.token_count as i64,
                summary.created_at as i64,
                summary.method,
                i64::from(summary.degraded),
                summary.failure_reason,
            ],
        )?;
    }
    for task in &payload.scheduled_tasks {
        transaction.execute(
            "INSERT INTO scheduled_tasks
                (id, task_type, schedule_type, schedule_expr, next_run_at, payload,
                 description, enabled, created_at, last_run_at, last_status, run_count,
                 max_runs, revision, permission_policy)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8, ?9, ?10, ?11, ?12, 0, ?13)",
            params![
                task.id,
                task.task_type,
                task.schedule_type,
                task.schedule_expr,
                task.next_run_at as i64,
                task.payload,
                task.description,
                task.created_at as i64,
                task.last_run_at.map(|value| value as i64),
                task.last_status,
                task.run_count as i64,
                task.max_runs.map(|value| value as i64),
                task.permission_policy,
            ],
        )?;
    }
    for record in &payload.scheduled_task_runs {
        let run = &record.run;
        transaction.execute(
            "INSERT INTO scheduled_task_runs
                (run_id, task_id, occurrence_at, task_revision, owner_id, attempt,
                 claimed_at, started_at, finished_at, status, result, transcript_ref,
                 error, result_truncated, cancel_requested_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                run.run_id,
                run.task_id,
                run.occurrence_at as i64,
                run.task_revision as i64,
                run.owner_id,
                run.attempt as i64,
                run.claimed_at as i64,
                run.started_at.map(|value| value as i64),
                run.finished_at.map(|value| value as i64),
                run.status,
                run.result,
                run.transcript_ref,
                run.error,
                i64::from(run.result_truncated),
                record.cancel_requested_at.map(|value| value as i64),
            ],
        )?;
    }
    let statistics_by_domain = payload
        .trust_statistics
        .iter()
        .map(|stats| (stats.domain.as_str(), stats))
        .collect::<HashMap<_, _>>();
    for record in &payload.source_trust {
        let stats = statistics_by_domain
            .get(record.domain.as_str())
            .context("validated trust domain lost its sufficient statistics")?;
        transaction.execute(
            "INSERT INTO source_trust
                (domain, trust_score, total_ratings, feedback_sum, feedback_count,
                 prior_score, prior_weight, statistics_version)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                record.domain,
                record.trust_score,
                record.total_ratings,
                stats.feedback_sum,
                stats.feedback_count,
                stats.prior_score,
                stats.prior_weight,
                stats.statistics_version,
            ],
        )?;
    }
    for preference in &payload.domain_preferences {
        transaction.execute(
            "INSERT INTO domain_preferences (domain, preference) VALUES (?1, ?2)",
            params![preference.domain, preference.preference],
        )?;
    }
    for memory in &payload.explicit_memories {
        let (scope_kind, project_root, scope_session_id) = match &memory.scope {
            MemoryScope::Global => ("global", None, None),
            MemoryScope::Project { project_root } => ("project", Some(project_root.as_str()), None),
            MemoryScope::Session { session_id } => ("session", None, Some(session_id.as_str())),
        };
        let provenance = match memory.provenance {
            MemoryProvenance::ExplicitUser => "explicit_user",
            MemoryProvenance::Conversation => "conversation",
            MemoryProvenance::Import => "import",
        };
        let state = match memory.state {
            MemoryState::Confirmed => "confirmed",
            MemoryState::Candidate => "candidate",
            MemoryState::Rejected => "rejected",
            MemoryState::Forgotten => "forgotten",
        };
        transaction.execute(
            "INSERT INTO explicit_memories
                (id, memory_key, content, scope_kind, project_root, scope_session_id,
                 source_session_id, source_message_id, provenance, state, revision,
                 created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                memory.id,
                memory.key,
                memory.text,
                scope_kind,
                project_root,
                scope_session_id,
                memory.source_session_id,
                memory.source_message_id,
                provenance,
                state,
                memory.revision as i64,
                memory.created_at as i64,
                memory.updated_at as i64,
            ],
        )?;
    }
    for revision in &payload.explicit_memory_revisions {
        transaction.execute(
            "INSERT INTO explicit_memory_revisions (memory_id, revision, changed_at, change_kind)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                revision.memory_id,
                revision.revision as i64,
                revision.changed_at as i64,
                revision.change,
            ],
        )?;
    }

    // Source documents, chunks, model files and vector artifacts are excluded
    // by the portable backup contract. Mark the new empty index generation clean.
    transaction.execute(
        "UPDATE vector_index_state
         SET generation = 0, pending_generation = NULL, dirty = 0
         WHERE id = 1",
        [],
    )?;
    transaction
        .commit()
        .context("failed to commit staged backup records")
}

fn verify_foreign_keys(conn: &Connection) -> Result<()> {
    let mut statement = conn.prepare("PRAGMA foreign_key_check")?;
    let mut rows = statement.query([])?;
    if rows.next()?.is_some() {
        bail!("staged backup contains a broken SQLite relationship");
    }
    Ok(())
}

fn checkpoint_for_publish(conn: &Connection) -> Result<()> {
    let (busy, _, _): (i64, i64, i64) =
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
    if busy != 0 {
        bail!("staged backup WAL could not be checkpointed");
    }
    let journal_mode: String =
        conn.query_row("PRAGMA journal_mode = DELETE", [], |row| row.get(0))?;
    if !journal_mode.eq_ignore_ascii_case("delete") {
        bail!("staged backup could not leave WAL mode before publication");
    }
    Ok(())
}

fn report_for(payload: &FullBackupPayload, source_version: &str) -> RestoreImportReport {
    RestoreImportReport {
        source_version: source_version.to_owned(),
        migrated_from_legacy: source_version == LEGACY_FULL_BACKUP_VERSION,
        session_count: payload.sessions.len(),
        message_count: payload.messages.len(),
        summary_count: payload.summaries.len(),
        trust_domain_count: payload.source_trust.len(),
        scheduled_task_count: payload.scheduled_tasks.len(),
        scheduled_task_run_count: payload.scheduled_task_runs.len(),
        explicit_memory_count: payload.explicit_memories.len(),
        explicit_memory_revision_count: payload.explicit_memory_revisions.len(),
        disabled_task_count: payload.scheduled_tasks.len(),
        vector_cache_included: false,
    }
}

fn remove_database_family(path: &Path) {
    let _ = fs::remove_file(path);
    for suffix in [
        "-wal",
        "-shm",
        "-journal",
        ".runtime.lock",
        ".runtime.lock.maintenance",
    ] {
        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(suffix);
        let _ = fs::remove_file(Path::new(&sidecar));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::BackupScheduledTaskRunRecord;
    use crate::trust::TrustRecord;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ROOT: AtomicU64 = AtomicU64::new(1);

    struct TestRoot(PathBuf);

    impl TestRoot {
        fn new(label: &str) -> Self {
            let id = NEXT_ROOT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "piertanova-m05-restore-{}-{label}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fixture_payload() -> FullBackupPayload {
        let session_id = "restore-session".to_owned();
        let message_id = "restore-user-message".to_owned();
        let task_id = "restore-reminder".to_owned();
        let trust = TrustRecord::new("restored.example".to_owned(), 5.0, 0);
        FullBackupPayload {
            export_timestamp: 500,
            version: FULL_BACKUP_VERSION.to_owned(),
            sessions: vec![SessionRecord {
                id: session_id.clone(),
                parent_session_id: None,
                title: "Imported branch".to_owned(),
                is_summarizing: true,
                created_at: 100,
                updated_at: 400,
            }],
            messages: vec![MessageRecord {
                id: message_id.clone(),
                session_id: session_id.clone(),
                parent_message_id: None,
                role: "user".to_owned(),
                content: Some("my preference is concise answers".to_owned()),
                name: None,
                tool_call_id: None,
                tool_calls_json: None,
                sources_json: None,
                token_count: 8,
                created_at: 150,
            }],
            summaries: vec![SummaryRecord {
                id: "restore-summary".to_owned(),
                session_id: session_id.clone(),
                level: 1,
                start_message_id: Some(message_id.clone()),
                end_message_id: Some(message_id.clone()),
                summary_text: "Imported summary".to_owned(),
                token_count: 3,
                created_at: 180,
                method: "extractive".to_owned(),
                degraded: false,
                failure_reason: None,
            }],
            source_trust: vec![trust],
            trust_statistics: vec![TrustSufficientStatistics {
                domain: "restored.example".to_owned(),
                feedback_sum: 0.0,
                feedback_count: 0,
                prior_score: 5.0,
                prior_weight: 3.0,
                statistics_version: TRUST_STATISTICS_VERSION,
            }],
            domain_preferences: Vec::new(),
            scheduled_tasks: vec![ScheduledTaskRecord {
                id: task_id.clone(),
                task_type: "reminder".to_owned(),
                schedule_type: "once".to_owned(),
                schedule_expr: "2099-01-01T12:00:00Z".to_owned(),
                next_run_at: 600,
                payload: "Imported reminder".to_owned(),
                description: "Imported and disabled".to_owned(),
                enabled: true,
                created_at: 120,
                last_run_at: Some(203),
                last_status: Some("success".to_owned()),
                run_count: 1,
                max_runs: Some(1),
                permission_policy: "notify_only".to_owned(),
            }],
            scheduled_task_runs: vec![BackupScheduledTaskRunRecord {
                run: crate::metadata::ScheduledTaskRunRecord {
                    run_id: "restore-run".to_owned(),
                    task_id,
                    occurrence_at: 200,
                    task_revision: 0,
                    owner_id: "fixture-owner".to_owned(),
                    attempt: 1,
                    claimed_at: 201,
                    started_at: Some(202),
                    finished_at: Some(203),
                    status: "success".to_owned(),
                    result: Some("Reminder submitted".to_owned()),
                    transcript_ref: None,
                    error: None,
                    result_truncated: false,
                },
                cancel_requested_at: Some(202),
            }],
            explicit_memories: vec![
                MemoryRecord {
                    id: "restore-candidate".to_owned(),
                    key: Some("answer_style".to_owned()),
                    text: Some("prefers concise answers".to_owned()),
                    scope: MemoryScope::Session {
                        session_id: session_id.clone(),
                    },
                    source_session_id: Some(session_id.clone()),
                    source_message_id: Some(message_id.clone()),
                    provenance: MemoryProvenance::Conversation,
                    state: MemoryState::Candidate,
                    revision: 1,
                    created_at: 170,
                    updated_at: 170,
                },
                MemoryRecord {
                    id: "restore-rejected".to_owned(),
                    key: None,
                    text: None,
                    scope: MemoryScope::Session {
                        session_id: session_id.clone(),
                    },
                    source_session_id: Some(session_id.clone()),
                    source_message_id: Some(message_id.clone()),
                    provenance: MemoryProvenance::Conversation,
                    state: MemoryState::Rejected,
                    revision: 2,
                    created_at: 165,
                    updated_at: 185,
                },
                MemoryRecord {
                    id: "restore-tombstone".to_owned(),
                    key: None,
                    text: None,
                    scope: MemoryScope::Session {
                        session_id: session_id.clone(),
                    },
                    source_session_id: Some(session_id),
                    source_message_id: Some(message_id),
                    provenance: MemoryProvenance::ExplicitUser,
                    state: MemoryState::Forgotten,
                    revision: 2,
                    created_at: 160,
                    updated_at: 190,
                },
            ],
            explicit_memory_revisions: vec![
                MemoryRevision {
                    memory_id: "restore-candidate".to_owned(),
                    revision: 1,
                    changed_at: 170,
                    change: "created".to_owned(),
                },
                MemoryRevision {
                    memory_id: "restore-rejected".to_owned(),
                    revision: 1,
                    changed_at: 165,
                    change: "created".to_owned(),
                },
                MemoryRevision {
                    memory_id: "restore-rejected".to_owned(),
                    revision: 2,
                    changed_at: 185,
                    change: "updated".to_owned(),
                },
                MemoryRevision {
                    memory_id: "restore-tombstone".to_owned(),
                    revision: 1,
                    changed_at: 160,
                    change: "created".to_owned(),
                },
                MemoryRevision {
                    memory_id: "restore-tombstone".to_owned(),
                    revision: 2,
                    changed_at: 190,
                    change: "forgotten".to_owned(),
                },
            ],
        }
    }

    fn fixture_json() -> Vec<u8> {
        serde_json::to_vec(&fixture_payload()).unwrap()
    }

    #[test]
    fn parser_rejects_duplicate_keys_oversize_and_unknown_versions() {
        let duplicate = br#"{"export_timestamp":1,"version":"0.6.0","version":"0.6.0"}"#;
        let duplicate_error = validate_full_backup_json(duplicate).unwrap_err();
        assert!(format!("{duplicate_error:#}").contains("duplicate JSON object key"));

        assert!(
            validate_full_backup_json(&vec![b' '; MAX_FULL_BACKUP_BYTES + 1])
                .unwrap_err()
                .to_string()
                .contains("64 MiB")
        );

        let unsupported = br#"{"version":"9.9.0"}"#;
        assert!(validate_full_backup_json(unsupported)
            .unwrap_err()
            .to_string()
            .contains("unsupported backup version"));
    }

    #[test]
    fn legacy_v05_is_explicitly_migrated_to_current_payload() {
        let legacy = serde_json::json!({
            "export_timestamp": 123,
            "version": "0.5.0",
            "sessions": [],
            "messages": [],
            "summaries": [],
            "source_trust": [],
            "scheduled_tasks": []
        });
        let validation = validate_full_backup_json(&serde_json::to_vec(&legacy).unwrap()).unwrap();
        assert_eq!(validation.source_version, LEGACY_FULL_BACKUP_VERSION);
        assert_eq!(validation.session_count, 0);
        assert_eq!(validation.explicit_memory_count, 0);
    }

    #[test]
    fn invalid_graph_or_scope_is_rejected_before_staging() {
        let mut payload = serde_json::to_value(fixture_payload()).unwrap();
        payload["messages"][0]["session_id"] = Value::String("missing".to_owned());
        assert!(validate_full_backup_json(&serde_json::to_vec(&payload).unwrap()).is_err());

        let mut payload = serde_json::to_value(fixture_payload()).unwrap();
        payload["explicit_memories"][0]["scope"]["session_id"] =
            Value::String("missing".to_owned());
        assert!(validate_full_backup_json(&serde_json::to_vec(&payload).unwrap()).is_err());

        let mut payload = serde_json::to_value(fixture_payload()).unwrap();
        payload["explicit_memories"][0]["scope"] =
            serde_json::json!({"kind": "project", "project_root": "../relative/project"});
        assert!(validate_full_backup_json(&serde_json::to_vec(&payload).unwrap()).is_err());
    }

    #[test]
    fn malformed_domain_preference_is_rejected_before_staging() {
        for domain in ["news.example/path", "user@news.example", "news.example:443"] {
            let mut payload = serde_json::to_value(fixture_payload()).unwrap();
            payload["domain_preferences"] = serde_json::json!([{
                "domain": domain,
                "preference": 1
            }]);
            assert!(
                validate_full_backup_json(&serde_json::to_vec(&payload).unwrap()).is_err(),
                "accepted malformed preference domain {domain}"
            );
        }
    }

    #[test]
    fn source_evidence_and_domain_preferences_survive_backup_stage_publish_and_reopen() {
        let root = TestRoot::new("source-evidence-restore");
        let database = root.0.join("db/piertanova.db");
        let stage = root.0.join("db/restore-stage.sqlite");
        let store = MetadataStore::open(&database).unwrap();
        let mut payload = fixture_payload();
        let source = crate::search_graph::SearchNode {
            url: "https://restored.example/source".to_owned(),
            title: "界".repeat(1_000),
            snippet: "界".repeat(3_000),
            domain: "restored.example".to_owned(),
            provider: "fixture".to_owned(),
            relevance_score: 0.8,
            composite_rank: 0.82,
            trust_score: 5.0,
            trust_tier: "Neutral".to_owned(),
            badge_color: "#000000".to_owned(),
            domain_prior_score: 5.0,
            feedback_count: 0,
            domain_preference: Some(-1),
            preference_available: true,
        }
        .source_evidence();
        assert_eq!(source.title.len(), 1_998);
        assert_eq!(source.snippet.len(), 7_998);
        payload.messages.push(MessageRecord {
            id: "restore-tool-message".to_owned(),
            session_id: "restore-session".to_owned(),
            parent_message_id: Some("restore-user-message".to_owned()),
            role: "tool".to_owned(),
            content: Some("Search completed".to_owned()),
            name: Some("search".to_owned()),
            tool_call_id: Some("search-call-1".to_owned()),
            tool_calls_json: None,
            sources_json: Some(serde_json::to_string(&vec![source.clone()]).unwrap()),
            token_count: 4,
            created_at: 151,
        });
        payload.domain_preferences = vec![crate::trust::DomainPreference {
            domain: "restored.example".to_owned(),
            preference: -1,
        }];
        let backup = serde_json::to_vec(&payload).unwrap();
        stage_full_backup_json(&stage, &backup).unwrap();
        publish_staged_database(&store, &stage, false).unwrap();
        drop(store);

        let reopened = MetadataStore::open(&database).unwrap();
        let message = reopened
            .get_session_messages("restore-session")
            .unwrap()
            .into_iter()
            .find(|message| message.id == "restore-tool-message")
            .unwrap();
        let restored_sources: Vec<crate::search_graph::SourceEvidence> =
            serde_json::from_str(message.sources_json.as_deref().unwrap()).unwrap();
        assert_eq!(restored_sources, vec![source]);
        let trust = crate::trust::TrustStore::from_metadata_store(&reopened).unwrap();
        assert_eq!(
            trust.get_domain_preference("restored.example").unwrap(),
            Some(crate::trust::DomainPreference {
                domain: "restored.example".to_owned(),
                preference: -1,
            })
        );
        drop(trust);
        drop(reopened);
        remove_database_family(&stage);
        fs::remove_dir_all(&root.0).unwrap();
    }

    #[test]
    fn canonical_absolute_project_scope_is_allowed_even_if_root_is_missing() {
        let root = TestRoot::new("missing-project-root");
        let missing_project = root.0.join("source-project-that-no-longer-exists");
        assert!(!missing_project.exists());
        let project_root = missing_project.to_string_lossy().replace('\\', "/");
        #[cfg(windows)]
        let project_root = project_root.to_ascii_lowercase();

        let mut payload = serde_json::to_value(fixture_payload()).unwrap();
        payload["explicit_memories"][0]["scope"] = serde_json::json!({
            "kind": "project",
            "project_root": project_root,
        });
        validate_full_backup_json(&serde_json::to_vec(&payload).unwrap())
            .expect("portable backups may refer to an absolute project root that disappeared");
    }

    #[test]
    fn conversation_memory_requires_user_source_but_allows_wiped_source_links() {
        let mut payload = serde_json::to_value(fixture_payload()).unwrap();
        payload["messages"][0]["role"] = Value::String("assistant".to_owned());
        let error = validate_full_backup_json(&serde_json::to_vec(&payload).unwrap())
            .expect_err("conversation facts must not be linked to assistant output");
        assert!(format!("{error:#}").contains("non-user source message"));

        let mut payload = serde_json::to_value(fixture_payload()).unwrap();
        payload["explicit_memories"][0]["state"] = Value::String("confirmed".to_owned());
        payload["explicit_memories"][0]["source_session_id"] = Value::Null;
        payload["explicit_memories"][0]["source_message_id"] = Value::Null;
        validate_full_backup_json(&serde_json::to_vec(&payload).unwrap())
            .expect("conversation wipe clears source links from confirmed facts");

        let mut payload = serde_json::to_value(fixture_payload()).unwrap();
        payload["explicit_memories"][1]["source_session_id"] = Value::Null;
        payload["explicit_memories"][1]["source_message_id"] = Value::Null;
        validate_full_backup_json(&serde_json::to_vec(&payload).unwrap())
            .expect("conversation wipe leaves rejected tombstones without source links");
    }

    #[test]
    fn staged_restore_is_visible_to_two_open_database_owners_and_disables_tasks() {
        let root = TestRoot::new("two-open-owners");
        let database = root.0.join("db/piertanova.db");
        let stage = root.0.join("db/restore-stage.sqlite");
        let active_store = MetadataStore::open(&database).unwrap();
        active_store
            .create_session("original-session", None, "Original")
            .unwrap();
        let retained_daemon_store = MetadataStore::open(&database).unwrap();
        let report = stage_full_backup_json(&stage, &fixture_json()).unwrap();
        assert_eq!(report.scheduled_task_count, 1);
        assert_eq!(report.disabled_task_count, 1);
        assert_eq!(report.explicit_memory_count, 3);
        assert_eq!(report.explicit_memory_revision_count, 5);

        active_store.publish_full_backup_stage(&stage).unwrap();

        let sessions = retained_daemon_store.list_sessions().unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "restore-session");
        assert!(!sessions[0].is_summarizing);
        assert!(retained_daemon_store
            .get_session("original-session")
            .unwrap()
            .is_none());
        let imported_task = retained_daemon_store
            .get_scheduled_task("restore-reminder")
            .unwrap()
            .unwrap();
        assert!(!imported_task.enabled);
        let (enabled, revision): (i64, i64) = retained_daemon_store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT enabled, revision FROM scheduled_tasks WHERE id = 'restore-reminder'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((enabled, revision), (0, 0));
        let runs = retained_daemon_store
            .list_scheduled_task_runs("restore-reminder")
            .unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, "success");
        let cancel_requested_at: Option<i64> = retained_daemon_store
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT cancel_requested_at FROM scheduled_task_runs WHERE run_id = 'restore-run'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(cancel_requested_at, Some(202));
        let memories = retained_daemon_store
            .list_memories(crate::metadata::explicit_memory::MemoryFilter {
                include_forgotten: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(memories.len(), 3);
        let candidate = memories
            .iter()
            .find(|memory| memory.id == "restore-candidate")
            .unwrap();
        assert_eq!(candidate.state, MemoryState::Candidate);
        let rejected = memories
            .iter()
            .find(|memory| memory.id == "restore-rejected")
            .unwrap();
        assert_eq!(rejected.state, MemoryState::Rejected);
        assert_eq!(rejected.key, None);
        assert_eq!(rejected.text, None);
        assert_eq!(
            rejected.source_session_id.as_deref(),
            Some("restore-session")
        );
        let tombstone = memories
            .iter()
            .find(|memory| memory.id == "restore-tombstone")
            .unwrap();
        assert_eq!(tombstone.state, MemoryState::Forgotten);
        assert_eq!(tombstone.key, None);
        assert_eq!(tombstone.text, None);
        assert_eq!(
            retained_daemon_store
                .list_memory_revisions("restore-rejected")
                .unwrap()
                .len(),
            2
        );
        let trust = crate::trust::TrustStore::from_metadata_store(&retained_daemon_store).unwrap();
        assert_eq!(
            trust
                .get_domain_trust("restored.example")
                .unwrap()
                .trust_score,
            5.0
        );
        let publication = retained_daemon_store
            .get_vector_publication_state()
            .unwrap();
        assert!(publication.dirty);
        assert_eq!(publication.pending_generation, Some(1));
    }

    #[test]
    fn injected_precommit_failure_preserves_original_rows_and_vector_generation() {
        let root = TestRoot::new("rollback");
        let database = root.0.join("db/piertanova.db");
        let stage = root.0.join("db/restore-stage.sqlite");
        let active_store = MetadataStore::open(&database).unwrap();
        active_store
            .create_session("original-session", None, "Original")
            .unwrap();
        active_store.commit_vector_generation(7).unwrap();
        let retained_owner_store = MetadataStore::open(&database).unwrap();
        let original_vector_state = active_store.get_vector_publication_state().unwrap();
        stage_full_backup_json(&stage, &fixture_json()).unwrap();

        let error = publish_staged_database(&active_store, &stage, true).unwrap_err();

        assert!(error
            .to_string()
            .contains("injected restore publication failure"));
        assert_eq!(
            active_store.list_sessions().unwrap()[0].id,
            "original-session"
        );
        assert_eq!(
            retained_owner_store.list_sessions().unwrap()[0].id,
            "original-session"
        );
        assert_eq!(
            active_store.get_vector_publication_state().unwrap(),
            original_vector_state
        );
        assert!(retained_owner_store
            .get_scheduled_task("restore-reminder")
            .unwrap()
            .is_none());
    }

    #[test]
    fn postcommit_publication_error_is_typed_and_restored_rows_are_durable() {
        let root = TestRoot::new("post-commit");
        let database = root.0.join("db/piertanova.db");
        let stage = root.0.join("db/restore-stage.sqlite");
        let store = MetadataStore::open(&database).unwrap();
        store
            .create_session("original-session", None, "Original")
            .unwrap();
        stage_full_backup_json(&stage, &fixture_json()).unwrap();

        let error = publish_staged_database_with_failure(&store, &stage, false, true)
            .expect_err("injected cleanup failure must report committed publication");
        assert!(error.committed());
        assert!(error.to_string().contains("private-stage cleanup failed"));
        assert_eq!(store.list_sessions().unwrap()[0].id, "restore-session");
        drop(store);

        let reopened = MetadataStore::open(&database).unwrap();
        assert_eq!(reopened.list_sessions().unwrap()[0].id, "restore-session");
        assert!(reopened
            .get_scheduled_task("restore-reminder")
            .unwrap()
            .is_some_and(|task| !task.enabled));
        drop(reopened);
        remove_database_family(&stage);
        fs::remove_dir_all(&root.0).unwrap();
    }

    #[test]
    fn wiped_pending_candidate_is_scrubbed_and_roundtrips_as_rejected_tombstone() {
        let root = TestRoot::new("wipe-backup-restore");
        let database = root.0.join("db/piertanova.db");
        let stage = root.0.join("db/restore-stage.sqlite");
        let store = MetadataStore::open(&database).unwrap();
        store
            .create_session("wipe-session", None, "Wipe me")
            .unwrap();
        store
            .add_session_message(&MessageRecord {
                id: "wipe-user-message".to_owned(),
                session_id: "wipe-session".to_owned(),
                parent_message_id: None,
                role: "user".to_owned(),
                content: Some("My private fact".to_owned()),
                name: None,
                tool_call_id: None,
                tool_calls_json: None,
                sources_json: None,
                token_count: 3,
                created_at: 100,
            })
            .unwrap();
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO explicit_memories
                    (id, memory_key, content, scope_kind, project_root, scope_session_id,
                     source_session_id, source_message_id, provenance, state, revision,
                     created_at, updated_at)
                 VALUES ('wipe-candidate', 'private_key', 'My private fact', 'global', NULL, NULL,
                         'wipe-session', 'wipe-user-message', 'conversation', 'candidate', 1, 100, 100)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO explicit_memory_revisions
                    (memory_id, revision, changed_at, change_kind)
                 VALUES ('wipe-candidate', 1, 100, 'created')",
                [],
            )
            .unwrap();
        }

        store.clear_session_history().unwrap();
        let wiped = store
            .list_memories(crate::metadata::explicit_memory::MemoryFilter {
                include_forgotten: true,
                ..Default::default()
            })
            .unwrap();
        let tombstone = wiped
            .iter()
            .find(|memory| memory.id == "wipe-candidate")
            .unwrap();
        assert_eq!(tombstone.state, MemoryState::Rejected);
        assert_eq!(tombstone.key, None);
        assert_eq!(tombstone.text, None);
        assert_eq!(tombstone.source_session_id, None);
        assert_eq!(tombstone.source_message_id, None);
        assert_eq!(tombstone.revision, 2);

        let backup = store.export_full_backup_json().unwrap();
        validate_full_backup_json(backup.as_bytes()).unwrap();
        stage_full_backup_json(&stage, backup.as_bytes()).unwrap();
        store.publish_full_backup_stage(&stage).unwrap();
        drop(store);

        let reopened = MetadataStore::open(&database).unwrap();
        let restored = reopened
            .list_memories(crate::metadata::explicit_memory::MemoryFilter {
                include_forgotten: true,
                ..Default::default()
            })
            .unwrap();
        let restored = restored
            .iter()
            .find(|memory| memory.id == "wipe-candidate")
            .unwrap();
        assert_eq!(restored.state, MemoryState::Rejected);
        assert_eq!(restored.key, None);
        assert_eq!(restored.text, None);
        assert_eq!(restored.source_session_id, None);
        assert_eq!(restored.source_message_id, None);
        assert_eq!(restored.revision, 2);
        assert_eq!(
            reopened
                .list_memory_revisions("wipe-candidate")
                .unwrap()
                .len(),
            2
        );
        drop(reopened);
        remove_database_family(&stage);
        fs::remove_dir_all(&root.0).unwrap();
    }

    #[test]
    fn staged_database_family_cleanup_removes_only_stage_sidecars() {
        let root = TestRoot::new("stage-cleanup");
        let stage = root.0.join("restore-stage.sqlite");
        for suffix in [
            "",
            "-wal",
            "-shm",
            "-journal",
            ".runtime.lock",
            ".runtime.lock.maintenance",
        ] {
            let mut path = stage.as_os_str().to_os_string();
            path.push(suffix);
            fs::write(PathBuf::from(path), b"stage-owned").unwrap();
        }

        remove_database_family(&stage);

        assert!(!stage.exists());
        for suffix in [
            "-wal",
            "-shm",
            "-journal",
            ".runtime.lock",
            ".runtime.lock.maintenance",
        ] {
            let mut path = stage.as_os_str().to_os_string();
            path.push(suffix);
            assert!(
                !PathBuf::from(path).exists(),
                "stage sidecar {suffix} remains"
            );
        }
        fs::remove_dir_all(&root.0).unwrap();
    }
}
