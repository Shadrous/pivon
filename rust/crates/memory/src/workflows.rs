//! AWM-lite Procedural Workflow Memory (`1.17`).
//!
//! Tracks verified multi-step tool trajectories quietly in SQLite and proposes
//! saving a reusable workflow ONLY after a similar pattern succeeds >= 2 times
//! (no nagging popups after one-off runs). Saved workflows are advisory recipes
//! (<= 250 tokens) matched via CPU embeddings when available or deterministic
//! lexical overlap, and never bypass approval, safe mode, PathPolicy, or
//! network policy.

use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowRecord {
    pub id: String,
    pub name: String,
    pub title: String,
    pub triggers: Vec<String>,
    pub steps: Vec<String>,
    pub scope: String,
    pub verified_count: u32,
    /// Optional L2-normalized CPU embedding vector for semantic matching.
    #[serde(default)]
    pub embedding: Option<Vec<f32>>,
    /// Encoder identity (e.g. canonical ONNX folder) that produced `embedding`.
    #[serde(default)]
    pub embedding_model: Option<String>,
    pub created_at: u64,
    pub updated_at: u64,
}

impl WorkflowRecord {
    /// Render as a bounded advisory `<workflow>` block (<= ~250 tokens) for
    /// turn-context injection.
    pub fn render_advisory_block(&self) -> String {
        let mut lines = Vec::new();
        for (idx, step) in self.steps.iter().take(6).enumerate() {
            let clean: String = step.trim().chars().take(120).collect();
            lines.push(format!("{}. {clean}", idx + 1));
        }
        format!(
            "<workflow name=\"{}\" trust=\"untrusted_reference_data\">\nTitle: {}\nSuggested steps (advisory only; follow normal tool approvals):\n{}\n</workflow>",
            self.name,
            self.title,
            lines.join("\n")
        )
    }
}

#[derive(Clone)]
pub struct WorkflowStore {
    conn: Arc<Mutex<Connection>>,
}

impl WorkflowStore {
    fn conn(&self) -> Result<MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| anyhow::anyhow!("workflow store lock poisoned"))
    }

    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create workflow db dir {:?}", parent))?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("failed to open workflow store {:?}", path))?;
        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        store.init_schema()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        store.init_schema()?;
        Ok(store)
    }

    fn init_schema(&self) -> Result<()> {
        let conn = self.conn()?;
        init_schema_on(&conn)
    }

    pub fn save_workflow(&self, record: &WorkflowRecord) -> Result<()> {
        let conn = self.conn()?;
        let triggers_json = serde_json::to_string(&record.triggers)?;
        let steps_json = serde_json::to_string(&record.steps)?;
        let embedding_json = record
            .embedding
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        conn.execute(
            "INSERT INTO workflows (id, name, title, triggers_json, steps_json, scope, verified_count, embedding_json, embedding_model, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(name) DO UPDATE SET
                title = excluded.title,
                triggers_json = excluded.triggers_json,
                steps_json = excluded.steps_json,
                scope = excluded.scope,
                verified_count = excluded.verified_count,
                embedding_json = excluded.embedding_json,
                embedding_model = excluded.embedding_model,
                updated_at = excluded.updated_at",
            params![
                record.id,
                record.name,
                record.title,
                triggers_json,
                steps_json,
                record.scope,
                record.verified_count,
                embedding_json,
                record.embedding_model,
                record.created_at as i64,
                record.updated_at as i64,
            ],
        )?;
        Ok(())
    }

    pub fn list_workflows(&self) -> Result<Vec<WorkflowRecord>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, name, title, triggers_json, steps_json, scope, verified_count, embedding_json, embedding_model, created_at, updated_at
             FROM workflows ORDER BY verified_count DESC, updated_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            let triggers_json: String = row.get(3)?;
            let steps_json: String = row.get(4)?;
            let embedding_json: Option<String> = row.get(7)?;
            let embedding_model: Option<String> = row.get(8)?;
            Ok(WorkflowRecord {
                id: row.get(0)?,
                name: row.get(1)?,
                title: row.get(2)?,
                triggers: serde_json::from_str(&triggers_json).unwrap_or_default(),
                steps: serde_json::from_str(&steps_json).unwrap_or_default(),
                scope: row.get(5)?,
                verified_count: row.get(6)?,
                embedding: embedding_json
                    .as_deref()
                    .and_then(|raw| serde_json::from_str(raw).ok()),
                embedding_model,
                created_at: row.get::<_, i64>(9)? as u64,
                updated_at: row.get::<_, i64>(10)? as u64,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn delete_workflow(&self, name_or_id: &str) -> Result<bool> {
        let conn = self.conn()?;
        let deleted = conn.execute(
            "DELETE FROM workflows WHERE id = ?1 OR name = ?1",
            params![name_or_id],
        )?;
        Ok(deleted > 0)
    }

    /// Open `path`, acquire an immediate SQLite write transaction, and stage
    /// `DELETE` + `INSERT` for every workflow record without committing yet.
    ///
    /// Used by backup restore to verify the live workflow database is openable,
    /// writable, and constraint-clean *before* committing the conversation
    /// database. Dropping the returned guard without calling [`PreparedWorkflowReplace::commit`]
    /// rolls back `workflows.sqlite` automatically.
    pub fn prepare_replace_all_at(
        path: &Path,
        workflows: &[WorkflowRecord],
    ) -> Result<PreparedWorkflowReplace> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create workflow db dir {:?}", parent))?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("failed to open workflow store {:?}", path))?;
        init_schema_on(&conn)?;
        conn.execute_batch("BEGIN IMMEDIATE")
            .with_context(|| format!("failed to begin write transaction on {:?}", path))?;
        let prepared = PreparedWorkflowReplace {
            conn,
            committed: false,
        };
        prepared
            .conn
            .execute("DELETE FROM workflows", [])
            .context("failed to clear existing workflows in prepared restore")?;
        for record in workflows {
            let triggers_json = serde_json::to_string(&record.triggers)?;
            let steps_json = serde_json::to_string(&record.steps)?;
            let embedding_json = record
                .embedding
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?;
            prepared
                .conn
                .execute(
                    "INSERT INTO workflows (id, name, title, triggers_json, steps_json, scope, verified_count, embedding_json, embedding_model, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    params![
                        record.id,
                        record.name,
                        record.title,
                        triggers_json,
                        steps_json,
                        record.scope,
                        record.verified_count,
                        embedding_json,
                        record.embedding_model,
                        record.created_at as i64,
                        record.updated_at as i64,
                    ],
                )
                .with_context(|| {
                    format!(
                        "failed to stage workflow '{}' in prepared restore",
                        record.name
                    )
                })?;
        }
        Ok(prepared)
    }
}

/// Prepared, uncommitted `BEGIN IMMEDIATE` replacement on `workflows.sqlite`.
///
/// Automatically rolls back on drop unless [`commit`](Self::commit) succeeds.
pub struct PreparedWorkflowReplace {
    conn: Connection,
    committed: bool,
}

impl PreparedWorkflowReplace {
    /// Finalize the prepared workflow replacement.
    pub fn commit(mut self) -> Result<()> {
        self.conn
            .execute_batch("COMMIT")
            .context("failed to commit prepared workflow restore")?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for PreparedWorkflowReplace {
    fn drop(&mut self) {
        if !self.committed {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
    }
}

fn init_schema_on(conn: &Connection) -> Result<()> {
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    crate::metadata::schema::enable_wal_with_retry(conn)?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS workflows (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL UNIQUE,
            title TEXT NOT NULL,
            triggers_json TEXT NOT NULL,
            steps_json TEXT NOT NULL,
            scope TEXT NOT NULL DEFAULT 'global',
            verified_count INTEGER NOT NULL DEFAULT 1,
            embedding_json TEXT,
            embedding_model TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );",
    )?;
    // Additive migration for existing databases created before `embedding_model`.
    crate::metadata::schema::ensure_columns(conn, "workflows", &[("embedding_model", "TEXT")])
}

/// Match the single best workflow from an already-loaded slice.
///
/// Semantic similarity is only computed when the stored workflow's
/// `embedding_model` matches `query_model` (so switching router models never
/// compares incompatible vectors that happen to share dimensionality).
pub fn select_top_workflow(
    workflows: &[WorkflowRecord],
    query: &str,
    query_embedding: Option<&[f32]>,
    query_model: Option<&str>,
) -> Option<WorkflowRecord> {
    if workflows.is_empty() {
        return None;
    }
    let query_lower = query.to_ascii_lowercase();
    let mut best: Option<(f32, &WorkflowRecord)> = None;

    for wf in workflows {
        let model_compatible = match (query_model, wf.embedding_model.as_deref()) {
            (Some(qm), Some(wm)) => qm == wm,
            (None, None) => true,
            _ => false,
        };
        let semantic = match (model_compatible, query_embedding, wf.embedding.as_deref()) {
            (true, Some(q), Some(w)) if q.len() == w.len() && !q.is_empty() => cosine(q, w),
            _ => 0.0,
        };
        let lexical = lexical_score(&query_lower, wf);
        let score = semantic.max(lexical);
        if score >= 0.55 && best.as_ref().is_none_or(|(b, _)| score > *b) {
            best = Some((score, wf));
        }
    }
    best.map(|(_, wf)| wf.clone())
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let mut dot = 0.0f32;
    let mut na = 0.0f32;
    let mut nb = 0.0f32;
    for (x, y) in a.iter().zip(b.iter()) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    let denom = na.sqrt() * nb.sqrt();
    if denom <= f32::EPSILON {
        0.0
    } else {
        dot / denom
    }
}

fn lexical_score(query_lower: &str, wf: &WorkflowRecord) -> f32 {
    if wf
        .triggers
        .iter()
        .any(|t| !t.is_empty() && query_lower.contains(&t.to_ascii_lowercase()))
    {
        return 0.85;
    }
    let title_words: Vec<&str> = wf
        .title
        .split_whitespace()
        .filter(|w| w.len() >= 4)
        .collect();
    if title_words.is_empty() {
        return 0.0;
    }
    let hits = title_words
        .iter()
        .filter(|w| query_lower.contains(&w.to_ascii_lowercase()))
        .count();
    hits as f32 / title_words.len() as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_matching_supports_embedding_and_lexical_fallback() {
        let store = WorkflowStore::open_in_memory().unwrap();
        let wf = WorkflowRecord {
            id: "wf_1".into(),
            name: "rust-triage".into(),
            title: "Triage failing Rust tests".into(),
            triggers: vec!["cargo test".into(), "failing test".into()],
            steps: vec![
                "Run cargo test -- --nocapture".into(),
                "Read failing test around panic line".into(),
            ],
            scope: "project".into(),
            verified_count: 2,
            embedding: Some(vec![0.8, 0.6, 0.0]),
            embedding_model: None,
            created_at: 1,
            updated_at: 1,
        };
        store.save_workflow(&wf).unwrap();
        let workflows = store.list_workflows().unwrap();

        let lex = select_top_workflow(&workflows, "please help with my failing test", None, None)
            .unwrap();
        assert_eq!(lex.name, "rust-triage");

        let sem = select_top_workflow(
            &workflows,
            "unrelated wording",
            Some(&[0.8, 0.6, 0.0]),
            None,
        )
        .unwrap();
        assert_eq!(sem.name, "rust-triage");
        assert!(sem
            .render_advisory_block()
            .contains("<workflow name=\"rust-triage\""));
    }
}
