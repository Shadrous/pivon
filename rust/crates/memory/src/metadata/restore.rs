use super::{
    explicit_memory::{MemoryProvenance, MemoryRecord, MemoryRevision, MemoryScope, MemoryState},
    FileGrantRecord, MessageRecord, MetadataStore, ProjectRecord, ScheduledTaskRecord,
    SessionRecord, SummaryRecord, TrustSufficientStatistics, FULL_BACKUP_VERSION,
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
const MAX_RECORDS_PER_TABLE: usize = 500_000;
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
    pub workflow_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RestoreImportReport {
    pub source_version: String,
    pub session_count: usize,
    pub message_count: usize,
    pub summary_count: usize,
    pub trust_domain_count: usize,
    pub scheduled_task_count: usize,
    pub scheduled_task_run_count: usize,
    pub explicit_memory_count: usize,
    pub explicit_memory_revision_count: usize,
    pub workflow_count: usize,
    pub disabled_task_count: usize,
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

/// A parsed and validated v0.6.0 portable backup ready for inspection,
/// workflow extraction, and private SQLite staging.
pub struct ValidatedBackup {
    payload: BackupPayloadV06,
    workflows: Option<Vec<crate::workflows::WorkflowRecord>>,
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

fn deserialize_non_null_vec<'de, D, T>(
    deserializer: D,
) -> std::result::Result<Option<Vec<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Vec::<T>::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BackupPayloadV06 {
    export_timestamp: u64,
    version: String,
    sessions: Vec<SessionRecord>,
    messages: Vec<MessageRecord>,
    summaries: Vec<SummaryRecord>,
    source_trust: Vec<crate::trust::TrustRecord>,
    trust_statistics: Vec<TrustSufficientStatistics>,
    #[serde(default, deserialize_with = "deserialize_non_null_vec")]
    domain_preferences: Option<Vec<crate::trust::DomainPreference>>,
    scheduled_tasks: Vec<ScheduledTaskRecord>,
    scheduled_task_runs: Vec<BackupTaskRunV06>,
    explicit_memories: Vec<MemoryRecord>,
    explicit_memory_revisions: Vec<MemoryRevision>,
    #[serde(default, deserialize_with = "deserialize_non_null_vec")]
    workflows: Option<Vec<crate::workflows::WorkflowRecord>>,
    #[serde(default, deserialize_with = "deserialize_non_null_vec")]
    projects: Option<Vec<ProjectRecord>>,
    #[serde(default, deserialize_with = "deserialize_non_null_vec")]
    file_grants: Option<Vec<FileGrantRecord>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BackupTaskRunV06 {
    run_id: String,
    task_id: String,
    occurrence_at: u64,
    task_revision: u64,
    owner_id: String,
    attempt: usize,
    claimed_at: u64,
    started_at: Option<u64>,
    finished_at: Option<u64>,
    status: String,
    result: Option<String>,
    transcript_ref: Option<String>,
    error: Option<String>,
    result_truncated: bool,
    cancel_requested_at: Option<u64>,
}

impl ValidatedBackup {
    /// Parse, schema-check, and validate a v0.6.0 full backup JSON snapshot
    /// in a single pass.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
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
        let version = value
            .as_object()
            .context("backup root must be a JSON object")?
            .get("version")
            .and_then(Value::as_str)
            .context("backup version is missing or is not a string")?;
        if version != FULL_BACKUP_VERSION {
            bail!("unsupported backup version '{version}'");
        }
        let mut payload: BackupPayloadV06 =
            serde_json::from_value(value).context("backup 0.6.0 has an invalid field or record")?;
        let workflows = payload.workflows.take();
        payload.check_record_limits()?;
        validate_payload(&payload, workflows.as_deref().unwrap_or(&[]))?;
        Ok(Self { payload, workflows })
    }

    pub fn summary(&self) -> BackupValidation {
        BackupValidation {
            source_version: self.payload.version.clone(),
            session_count: self.payload.sessions.len(),
            message_count: self.payload.messages.len(),
            summary_count: self.payload.summaries.len(),
            trust_domain_count: self.payload.source_trust.len(),
            scheduled_task_count: self.payload.scheduled_tasks.len(),
            scheduled_task_run_count: self.payload.scheduled_task_runs.len(),
            explicit_memory_count: self.payload.explicit_memories.len(),
            explicit_memory_revision_count: self.payload.explicit_memory_revisions.len(),
            workflow_count: self.workflows.as_ref().map_or(0, Vec::len),
        }
    }

    /// Return the optional `workflows` section from the validated backup, or
    /// `None` when an older v0.6.0 backup omitted the `workflows` field.
    pub fn workflows(&self) -> Option<&[crate::workflows::WorkflowRecord]> {
        self.workflows.as_deref()
    }

    /// Build a private SQLite database from this validated backup.
    /// The destination must be a newly-created private sibling selected by the API.
    pub fn stage_to(&self, path: &Path) -> Result<RestoreImportReport> {
        if path.exists() {
            bail!("restore staging path already exists");
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| {
                format!("failed to create staging directory {}", parent.display())
            })?;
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

        let result = import_to_database(path, self);
        if result.is_err() {
            remove_database_family(path);
        }
        result
    }
}

impl BackupPayloadV06 {
    fn check_record_limits(&self) -> Result<()> {
        for (label, len) in [
            ("sessions", self.sessions.len()),
            ("messages", self.messages.len()),
            ("summaries", self.summaries.len()),
            ("source_trust", self.source_trust.len()),
            ("trust_statistics", self.trust_statistics.len()),
            (
                "domain_preferences",
                self.domain_preferences.as_ref().map_or(0, Vec::len),
            ),
            ("scheduled_tasks", self.scheduled_tasks.len()),
            ("scheduled_task_runs", self.scheduled_task_runs.len()),
            ("explicit_memories", self.explicit_memories.len()),
            (
                "explicit_memory_revisions",
                self.explicit_memory_revisions.len(),
            ),
            ("workflows", self.workflows.as_ref().map_or(0, Vec::len)),
            ("projects", self.projects.as_ref().map_or(0, Vec::len)),
            ("file_grants", self.file_grants.as_ref().map_or(0, Vec::len)),
        ] {
            if len > MAX_RECORDS_PER_TABLE {
                bail!("backup field '{label}' has too many records");
            }
        }
        Ok(())
    }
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

fn validate_payload(
    payload: &BackupPayloadV06,
    workflows: &[crate::workflows::WorkflowRecord],
) -> Result<()> {
    ensure_sqlite_integer(payload.export_timestamp, "export timestamp")?;

    let mut projects = HashMap::new();
    let mut project_roots = HashSet::new();
    for project in payload.projects.as_deref().unwrap_or(&[]) {
        validate_id(&project.id, "project ID")?;
        if project.name.trim().is_empty() {
            bail!("project '{}' has an empty name", project.id);
        }
        validate_project_root(&project.root_path).with_context(|| {
            format!("project '{}' has an invalid root path", project.id)
        })?;
        ensure_sqlite_integer(project.created_at, "project creation time")?;
        ensure_sqlite_integer(project.last_opened_at, "project last opened time")?;
        if project.created_at > project.last_opened_at {
            bail!(
                "project '{}' has a last_opened_at time before creation",
                project.id
            );
        }
        if projects.insert(project.id.as_str(), project).is_some() {
            bail!("backup contains duplicate project ID '{}'", project.id);
        }
        if !project_roots.insert(project.root_path.as_str()) {
            bail!(
                "backup contains duplicate project root '{}'",
                project.root_path
            );
        }
    }

    let mut grant_ids = HashSet::new();
    let mut grant_scopes = HashSet::new();
    for grant in payload.file_grants.as_deref().unwrap_or(&[]) {
        validate_id(&grant.id, "file grant ID")?;
        if !grant_ids.insert(grant.id.as_str()) {
            bail!("backup contains duplicate file grant ID '{}'", grant.id);
        }
        if let Some(pid) = grant.project_id.as_deref() {
            if !projects.contains_key(pid) {
                bail!("file grant '{}' refers to a missing project", grant.id);
            }
        }
        validate_project_root(&grant.canonical_path).with_context(|| {
            format!("file grant '{}' has an invalid canonical path", grant.id)
        })?;
        if grant.access != "read_only" {
            bail!("file grant '{}' has unsupported access '{}'", grant.id, grant.access);
        }
        ensure_sqlite_integer(grant.granted_at, "file grant time")?;
        if !grant_scopes.insert((grant.project_id.as_deref().unwrap_or(""), grant.canonical_path.as_str())) {
            bail!(
                "backup contains duplicate file grant for '{}'",
                grant.canonical_path
            );
        }
    }

    let mut sessions = HashMap::new();
    for session in &payload.sessions {
        validate_id(&session.id, "session ID")?;
        if let Some(pid) = session.project_id.as_deref() {
            if !projects.contains_key(pid) {
                bail!("session '{}' refers to a missing project", session.id);
            }
        }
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
            let evidence: Vec<crate::sources::SourceEvidence> = serde_json::from_str(sources)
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
                if !crate::sources::is_citable_source_url(&source.url)
                    || source.source_id.trim().is_empty()
                    || source.source_id != crate::sources::source_identity(&source.url)
                    || source.domain != crate::trust::normalize_domain(&source.url)
                    || source.title.len() > crate::sources::MAX_SOURCE_TITLE_BYTES
                    || source.snippet.len() > crate::sources::MAX_SOURCE_SNIPPET_BYTES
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
    validate_workflows(workflows)?;
    Ok(())
}

fn validate_workflows(workflows: &[crate::workflows::WorkflowRecord]) -> Result<()> {
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    for wf in workflows {
        validate_id(&wf.id, "workflow ID")?;
        if wf.name.trim().is_empty() {
            bail!("workflow '{}' has an empty name", wf.id);
        }
        if wf.title.trim().is_empty() {
            bail!("workflow '{}' has an empty title", wf.id);
        }
        ensure_sqlite_integer(wf.created_at, "workflow creation time")?;
        ensure_sqlite_integer(wf.updated_at, "workflow update time")?;
        if wf.created_at > wf.updated_at {
            bail!("workflow '{}' has an update time before creation", wf.id);
        }
        if !ids.insert(wf.id.as_str()) {
            bail!("backup contains duplicate workflow ID '{}'", wf.id);
        }
        if !names.insert(wf.name.as_str()) {
            bail!("backup contains duplicate workflow name '{}'", wf.name);
        }
        if let Some(embedding) = &wf.embedding {
            if embedding.iter().any(|v| !v.is_finite()) {
                bail!("workflow '{}' contains a non-finite embedding value", wf.id);
            }
        }
    }
    Ok(())
}

fn validate_domain_preferences(payload: &BackupPayloadV06) -> Result<()> {
    let mut domains = HashSet::new();
    for preference in payload.domain_preferences.as_deref().unwrap_or(&[]) {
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

fn validate_trust(payload: &BackupPayloadV06) -> Result<()> {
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

fn validate_tasks(payload: &BackupPayloadV06) -> Result<()> {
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
    }
    let mut run_ids = HashSet::new();
    let mut occurrences = HashSet::new();
    for run in &payload.scheduled_task_runs {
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
        for value in [run.started_at, run.finished_at, run.cancel_requested_at]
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
    payload: &BackupPayloadV06,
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
    let normalized = normalized_path.to_string_lossy().replace('\\', "/");
    #[cfg(windows)]
    let normalized = normalized.to_ascii_lowercase();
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

fn import_to_database(path: &Path, parsed: &ValidatedBackup) -> Result<RestoreImportReport> {
    let store = MetadataStore::open(path).context("failed to initialize staged metadata schema")?;
    // TrustStore owns the additive Bayesian schema migration for old metadata
    // files; it is dropped before the staged database is checkpointed.
    let trust_store = crate::trust::TrustStore::from_metadata_store(&store)
        .context("failed to initialize staged trust schema")?;
    drop(trust_store);
    {
        let mut conn = store.conn()?;
        insert_payload(&mut conn, &parsed.payload)?;
        verify_foreign_keys(&conn)?;
        checkpoint_for_publish(&conn)?;
    }
    drop(store);

    let report = report_for(parsed);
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
    let mut conn_arc = store
        .conn()
        .map_err(BackupStagePublicationError::BeforeCommit)?;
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
                "DELETE FROM file_batch_steps;
                 DELETE FROM file_batch_runs;
                 DELETE FROM dream_state;
                 DELETE FROM scheduled_task_runs;
                 DELETE FROM explicit_memory_revisions;
                 DELETE FROM explicit_memories;
                 DELETE FROM episodic_turns_fts;
                 DELETE FROM episodic_turns;
                 DELETE FROM summaries;
                 DELETE FROM messages;
                 DELETE FROM file_grants;
                 DELETE FROM sessions;
                 DELETE FROM projects;
                 DELETE FROM scheduled_tasks;
                 DELETE FROM source_trust;
                 DELETE FROM domain_preferences;
                 DELETE FROM chunks;
                 DELETE FROM documents;

                 INSERT INTO projects
                    (id, name, root_path, created_at, last_opened_at)
                 SELECT id, name, root_path, created_at, last_opened_at
                 FROM restore_source.projects;

                 INSERT INTO sessions
                    (id, parent_session_id, title, is_summarizing, summarizing_owner,
                     summarizing_attempt, project_id, created_at, updated_at)
                 SELECT id, parent_session_id, title, 0, NULL, NULL, project_id, created_at, updated_at
                 FROM restore_source.sessions;

                 INSERT INTO file_grants
                    (id, project_id, canonical_path, access, granted_at)
                 SELECT id, project_id, canonical_path, access, granted_at
                 FROM restore_source.file_grants;

                 INSERT INTO messages
                    (id, session_id, parent_message_id, role, content, name, tool_call_id,
                     tool_calls_json, sources_json, token_count, created_at, attachments_json,
                     tool_outcome, scrubbed)
                 SELECT id, session_id, parent_message_id, role, content, name, tool_call_id,
                        tool_calls_json, sources_json, token_count, created_at, attachments_json,
                        tool_outcome, COALESCE(scrubbed, 0)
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
    super::schema::ensure_columns(
        transaction,
        "source_trust",
        &[
            ("feedback_sum", "REAL NOT NULL DEFAULT 0.0"),
            ("feedback_count", "INTEGER NOT NULL DEFAULT 0"),
            ("prior_score", "REAL NOT NULL DEFAULT 5.0"),
            ("prior_weight", "REAL NOT NULL DEFAULT 3.0"),
            ("statistics_version", "INTEGER NOT NULL DEFAULT 0"),
        ],
    )?;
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

fn insert_payload(conn: &mut Connection, payload: &BackupPayloadV06) -> Result<()> {
    let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // TrustStore initialization seeds a fresh database; the portable snapshot
    // is authoritative and must replace those seeds exactly.
    transaction.execute("DELETE FROM source_trust", [])?;
    transaction.execute("DELETE FROM domain_preferences", [])?;

    for project in payload.projects.as_deref().unwrap_or(&[]) {
        transaction.execute(
            "INSERT INTO projects (id, name, root_path, created_at, last_opened_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                project.id,
                project.name,
                project.root_path,
                project.created_at as i64,
                project.last_opened_at as i64,
            ],
        )?;
    }
    for session in &payload.sessions {
        transaction.execute(
            "INSERT INTO sessions
                (id, parent_session_id, title, is_summarizing, summarizing_owner,
                 summarizing_attempt, project_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, 0, NULL, NULL, ?4, ?5, ?6)",
            params![
                session.id,
                session.parent_session_id,
                session.title,
                session.project_id,
                session.created_at as i64,
                session.updated_at as i64,
            ],
        )?;
    }
    for grant in payload.file_grants.as_deref().unwrap_or(&[]) {
        transaction.execute(
            "INSERT INTO file_grants (id, project_id, canonical_path, access, granted_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                grant.id,
                grant.project_id,
                grant.canonical_path,
                grant.access,
                grant.granted_at as i64,
            ],
        )?;
    }
    for message in &payload.messages {
        transaction.execute(
            "INSERT INTO messages
                (id, session_id, parent_message_id, role, content, name, tool_call_id,
                 tool_calls_json, sources_json, token_count, created_at, attachments_json,
                 tool_outcome, scrubbed)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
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
                message.attachments_json,
                message
                    .tool_outcome
                    .map(super::ToolOutcomeStatus::as_db_str),
                message.scrubbed as i64,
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
    for run in &payload.scheduled_task_runs {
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
                run.cancel_requested_at.map(|value| value as i64),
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
    for preference in payload.domain_preferences.as_deref().unwrap_or(&[]) {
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

fn report_for(backup: &ValidatedBackup) -> RestoreImportReport {
    let payload = &backup.payload;
    RestoreImportReport {
        source_version: payload.version.clone(),
        session_count: payload.sessions.len(),
        message_count: payload.messages.len(),
        summary_count: payload.summaries.len(),
        trust_domain_count: payload.source_trust.len(),
        scheduled_task_count: payload.scheduled_tasks.len(),
        scheduled_task_run_count: payload.scheduled_task_runs.len(),
        explicit_memory_count: payload.explicit_memories.len(),
        explicit_memory_revision_count: payload.explicit_memory_revisions.len(),
        workflow_count: backup.workflows.as_ref().map_or(0, Vec::len),
        disabled_task_count: payload.scheduled_tasks.len(),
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
mod tests;
