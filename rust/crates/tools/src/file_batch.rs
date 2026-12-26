//! Crash-safe, step-journaled batch file organization (`M1b`).
//!
//! Enforces:
//! - Deterministic preview & collision detection (on disk and within batch)
//! - Execution-time no-clobber checks (immune to post-preview directory changes)
//! - Durable per-step SQLite progress updates before and after every filesystem
//!   step (so a crash mid-batch leaves an exact recovery record)
//! - Safe SHA-256-verified undo that preserves any file externally edited after
//!   the batch ran while safely reverting untouched steps.

use crate::path_policy::{Access, PathPolicy};
use crate::read_result::ResultScopeHandle;
use crate::{Tool, ToolCapability, ToolExecutionResult};
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use pivon_memory::{FileBatchRunRecord, FileBatchStepRecord, MetadataStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Shared per-request handle holding the exact `BatchPreview` shown to the user
/// in the approval prompt, so execution uses ONLY the approved destinations and
/// never silently switches to a different filename if a collision appears while
/// the user is deciding.
#[derive(Clone, Default)]
pub struct ApprovedBatchPlanHandle(Arc<Mutex<HashMap<String, BatchPreview>>>);

impl ApprovedBatchPlanHandle {
    pub fn stage(&self, key: String, preview: BatchPreview) {
        if let Ok(mut map) = self.0.lock() {
            map.insert(key, preview);
        }
    }

    pub fn take(&self, key: &str) -> Option<BatchPreview> {
        self.0.lock().ok().and_then(|mut map| map.remove(key))
    }

    pub fn remove(&self, key: &str) {
        if let Ok(mut map) = self.0.lock() {
            map.remove(key);
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BatchOpKind {
    Copy,
    Move,
    Rename,
}

impl BatchOpKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Move => "move",
            Self::Rename => "rename",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum CollisionPolicy {
    /// Refuse to overwrite any existing file or duplicate destination.
    #[default]
    Fail,
    /// Deterministically pick a free sibling name (`stem_1.ext`, `stem_2.ext`).
    Rename,
    /// Skip any colliding step while executing non-colliding steps.
    Skip,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchOperationSpec {
    pub op: BatchOpKind,
    pub src: String,
    pub dst: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedBatchStep {
    pub step_index: usize,
    pub op: BatchOpKind,
    pub src_path: PathBuf,
    pub dst_path: PathBuf,
    pub renamed_from_collision: bool,
    pub skipped_collision: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchPreview {
    pub steps: Vec<PlannedBatchStep>,
    pub collisions_detected: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchExecutionReport {
    pub batch_id: String,
    pub status: String,
    pub applied: usize,
    pub skipped_collisions: usize,
    pub pending: usize,
    pub failed: usize,
    pub steps: Vec<FileBatchStepRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchUndoReport {
    pub batch_id: String,
    pub prior_applied: usize,
    pub prior_unexecuted: usize,
    pub reverted: usize,
    pub preserved_external_edits: Vec<String>,
    pub uncertain_ownership: Vec<String>,
    pub skipped_conflicts: Vec<String>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let file = fs::File::open(path)
        .with_context(|| format!("failed to open '{}' for hashing", path.display()))?;
    let mut reader = std::io::BufReader::with_capacity(64 * 1024, file);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = std::io::Read::read(&mut reader, &mut buf)
            .with_context(|| format!("failed to read '{}' for hashing", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn next_non_colliding_path(dst: &Path, claimed: &HashSet<PathBuf>) -> PathBuf {
    let parent = dst.parent().unwrap_or_else(|| Path::new("."));
    let stem = dst
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let ext = dst.extension().map(|e| e.to_string_lossy().to_string());

    for n in 1..10_000usize {
        let candidate_name = match &ext {
            Some(e) => format!("{stem}_{n}.{e}"),
            None => format!("{stem}_{n}"),
        };
        let candidate = parent.join(candidate_name);
        if !candidate.exists() && !claimed.contains(&candidate) {
            return candidate;
        }
    }
    parent.join(format!("{stem}_{}", uuid::Uuid::new_v4()))
}

/// Validate a batch plan deterministically before touching disk.
pub fn plan_batch(
    ops: &[BatchOperationSpec],
    path_policy: Option<&PathPolicy>,
    on_collision: CollisionPolicy,
) -> Result<BatchPreview> {
    if ops.is_empty() {
        bail!("file_batch requires at least one operation");
    }

    let mut steps = Vec::with_capacity(ops.len());
    let mut collisions_detected = Vec::new();
    let mut claimed_dsts: HashSet<PathBuf> = HashSet::new();

    for (idx, spec) in ops.iter().enumerate() {
        let src_access = match spec.op {
            BatchOpKind::Copy => Access::Read,
            BatchOpKind::Move | BatchOpKind::Rename => Access::Write,
        };
        let src_path = match path_policy {
            Some(policy) => policy.resolve(&spec.src, src_access)?,
            None => PathBuf::from(&spec.src),
        };
        if !src_path.exists() {
            bail!("Source file not found: '{}'", spec.src);
        }
        if !src_path.is_file() {
            bail!("Source path '{}' is not a regular file", spec.src);
        }

        let mut dst_path = match path_policy {
            Some(policy) => policy.resolve(&spec.dst, Access::Write)?,
            None => PathBuf::from(&spec.dst),
        };
        // If dst points to an existing directory, target the source filename inside it.
        if dst_path.is_dir() {
            if let Some(name) = src_path.file_name() {
                dst_path = dst_path.join(name);
            }
        }
        if dst_path == src_path {
            bail!(
                "Source and destination resolve to the same path: '{}'",
                spec.dst
            );
        }

        let collides = dst_path.exists() || claimed_dsts.contains(&dst_path);
        let mut renamed_from_collision = false;
        let mut skipped_collision = false;

        if collides {
            collisions_detected.push(dst_path.display().to_string());
            match on_collision {
                CollisionPolicy::Fail => {
                    bail!(
                        "Collision: destination '{}' already exists (or duplicates another target in this batch). Existing file preserved unchanged. Use on_collision='rename' to keep both files or choose a distinct destination.",
                        spec.dst
                    );
                }
                CollisionPolicy::Rename => {
                    dst_path = next_non_colliding_path(&dst_path, &claimed_dsts);
                    renamed_from_collision = true;
                }
                CollisionPolicy::Skip => {
                    skipped_collision = true;
                }
            }
        }

        if !skipped_collision {
            claimed_dsts.insert(dst_path.clone());
        }

        steps.push(PlannedBatchStep {
            step_index: idx,
            op: spec.op,
            src_path,
            dst_path,
            renamed_from_collision,
            skipped_collision,
        });
    }

    Ok(BatchPreview {
        steps,
        collisions_detected,
    })
}

/// Atomic copy that fails closed if `dst` appeared after preview.
fn copy_no_clobber(src: &Path, dst: &Path) -> Result<()> {
    if let Some(parent) = dst.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent)?;
        }
    }
    let mut reader = std::io::BufReader::with_capacity(
        64 * 1024,
        fs::File::open(src).with_context(|| format!("Failed to open '{}'", src.display()))?,
    );
    let mut out = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)
        .map_err(|e| {
            if e.kind() == ErrorKind::AlreadyExists {
                anyhow::anyhow!(
                    "Execution-time collision: '{}' appeared before copy; existing file preserved unchanged",
                    dst.display()
                )
            } else {
                anyhow::anyhow!("Failed to create '{}': {}", dst.display(), e)
            }
        })?;
    if let Err(err) = std::io::copy(&mut reader, &mut out).and_then(|_| out.sync_all()) {
        drop(out);
        let _ = fs::remove_file(dst);
        return Err(err.into());
    }
    Ok(())
}

/// Move/rename that never overwrites an existing destination.
fn move_no_clobber(src: &Path, dst: &Path) -> Result<()> {
    if let Some(parent) = dst.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent)?;
        }
    }
    // Prefer atomic hard_link + unlink on the same filesystem so an existing
    // destination can never be overwritten even under a race; fall back to
    // copy_no_clobber + remove across filesystems.
    match fs::hard_link(src, dst) {
        Ok(()) => {
            fs::remove_file(src)?;
            Ok(())
        }
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {
            bail!(
                "Execution-time collision: '{}' already exists; existing file preserved unchanged",
                dst.display()
            );
        }
        Err(_) => {
            copy_no_clobber(src, dst)?;
            fs::remove_file(src)?;
            Ok(())
        }
    }
}

/// Test-only / diagnostic interruption points for crash-recovery testing.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrashPoint {
    /// Stop cleanly after `n` steps have been committed as `applied`.
    AfterApplied(usize),
    /// Crash *inside* step `step_index`: after the filesystem move/copy
    /// succeeds on disk, but *before* SQLite records `applied` (leaving the
    /// row `in_progress`).
    AfterFsBeforeCommit(usize),
}

/// Preview a `file_batch` tool invocation's arguments without mutating disk,
fn decode_batch_args(args: &Value) -> Result<(Vec<BatchOperationSpec>, CollisionPolicy)> {
    let ops: Vec<BatchOperationSpec> = serde_json::from_value(
        args.get("operations")
            .cloned()
            .context("file_batch requires an 'operations' array")?,
    )
    .context("invalid 'operations' entries for file_batch")?;
    let on_collision: CollisionPolicy = args
        .get("on_collision")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .context("invalid 'on_collision' value (expected fail, rename, or skip)")?
        .unwrap_or_default();
    Ok((ops, on_collision))
}

/// returning a JSON object suitable for the desktop approval card and, on
/// success, the exact `BatchPreview` to freeze for execution after approval.
pub fn preview_file_batch_args(
    args: &Value,
    path_policy: Option<&PathPolicy>,
) -> (Value, Option<BatchPreview>) {
    match decode_batch_args(args).and_then(|(ops, policy)| plan_batch(&ops, path_policy, policy)) {
        Ok(preview) => {
            let json_preview = json!({
                "ok": true,
                "collisions_detected": preview.collisions_detected,
                "steps": preview.steps.iter().map(|s| json!({
                    "step_index": s.step_index,
                    "op": s.op.as_str(),
                    "src": s.src_path.display().to_string(),
                    "dst": s.dst_path.display().to_string(),
                    "renamed_from_collision": s.renamed_from_collision,
                    "skipped_collision": s.skipped_collision,
                })).collect::<Vec<_>>(),
            });
            (json_preview, Some(preview))
        }
        Err(err) => (
            json!({
                "ok": false,
                "error": err.to_string(),
            }),
            None,
        ),
    }
}

/// Stable canonical key matching a staged approval preview to its execution.
pub fn approval_plan_key(args: &Value) -> String {
    let mut normalized = args.clone();
    if let Some(obj) = normalized.as_object_mut() {
        obj.remove("resolved_preview");
    }
    serde_json::to_string(&normalized).unwrap_or_default()
}

/// Execute a validated batch plan while durably recording progress in SQLite
/// before and after every single filesystem step.
pub fn execute_batch(
    store: &MetadataStore,
    session_id: Option<String>,
    preview: &BatchPreview,
) -> Result<BatchExecutionReport> {
    execute_batch_inner(store, session_id, preview, None)
}

#[cfg(test)]
fn execute_batch_with_crash(
    store: &MetadataStore,
    session_id: Option<String>,
    preview: &BatchPreview,
    crash_point: Option<CrashPoint>,
) -> Result<BatchExecutionReport> {
    execute_batch_inner(store, session_id, preview, Some(crash_point).flatten())
}

#[cfg(not(test))]
type CrashPoint = ();

fn execute_batch_inner(
    store: &MetadataStore,
    session_id: Option<String>,
    preview: &BatchPreview,
    crash_point: Option<CrashPoint>,
) -> Result<BatchExecutionReport> {
    let batch_id = format!("batch_{}", uuid::Uuid::new_v4());
    let now = now_secs();

    let run = FileBatchRunRecord {
        batch_id: batch_id.clone(),
        session_id,
        status: "in_progress".to_string(),
        created_at: now,
        updated_at: now,
    };
    let initial_steps: Vec<FileBatchStepRecord> = preview
        .steps
        .iter()
        .map(|s| FileBatchStepRecord {
            batch_id: batch_id.clone(),
            step_index: s.step_index,
            op_kind: s.op.as_str().to_string(),
            src_path: s.src_path.display().to_string(),
            dst_path: s.dst_path.display().to_string(),
            status: if s.skipped_collision {
                "skipped_collision".to_string()
            } else {
                "pending".to_string()
            },
            src_sha256: None,
            dst_sha256_after: None,
            error: None,
            updated_at: now,
        })
        .collect();

    // Persist the complete plan before touching a single file.
    store.create_file_batch(&run, &initial_steps)?;

    let mut applied = 0usize;
    let mut skipped_collisions = 0usize;
    let mut failed = 0usize;
    #[cfg_attr(not(test), allow(unused_mut))]
    let mut interrupted = false;

    for step in &preview.steps {
        if step.skipped_collision {
            skipped_collisions += 1;
            continue;
        }
        #[cfg(test)]
        if matches!(crash_point, Some(CrashPoint::AfterApplied(limit)) if applied >= limit) {
            // Simulate a sudden crash between steps without writing a final receipt.
            interrupted = true;
            break;
        }
        #[cfg(not(test))]
        let _ = crash_point;

        let src_hash = match sha256_file(&step.src_path) {
            Ok(hash) => hash,
            Err(err) => {
                store.update_file_batch_step(
                    &batch_id,
                    step.step_index,
                    "failed",
                    None,
                    None,
                    Some(&err.to_string()),
                )?;
                failed += 1;
                continue;
            }
        };
        store.update_file_batch_step(
            &batch_id,
            step.step_index,
            "in_progress",
            Some(&src_hash),
            None,
            None,
        )?;

        let op_res = match step.op {
            BatchOpKind::Copy => copy_no_clobber(&step.src_path, &step.dst_path),
            BatchOpKind::Move | BatchOpKind::Rename => {
                move_no_clobber(&step.src_path, &step.dst_path)
            }
        };

        match op_res {
            Ok(()) => {
                #[cfg(test)]
                if matches!(crash_point, Some(CrashPoint::AfterFsBeforeCommit(idx)) if idx == step.step_index)
                {
                    // Simulate process exit AFTER the filesystem move/copy
                    // succeeded on disk, BEFORE SQLite commits `applied`.
                    interrupted = true;
                    break;
                }
                match sha256_file(&step.dst_path) {
                    Ok(dst_hash) => {
                        store.update_file_batch_step(
                            &batch_id,
                            step.step_index,
                            "applied",
                            Some(&src_hash),
                            Some(&dst_hash),
                            None,
                        )?;
                        applied += 1;
                    }
                    Err(err) => {
                        store.update_file_batch_step(
                            &batch_id,
                            step.step_index,
                            "failed",
                            Some(&src_hash),
                            None,
                            Some(&err.to_string()),
                        )?;
                        failed += 1;
                    }
                }
            }
            Err(err) => {
                store.update_file_batch_step(
                    &batch_id,
                    step.step_index,
                    "failed",
                    Some(&src_hash),
                    None,
                    Some(&err.to_string()),
                )?;
                failed += 1;
            }
        }
    }

    if !interrupted {
        let final_status = if failed > 0 && applied > 0 {
            "partially_applied"
        } else if failed > 0 {
            "failed"
        } else {
            "completed"
        };
        store.update_file_batch_status(&batch_id, final_status)?;
    }

    let (loaded_run, loaded_steps) = store
        .get_file_batch(&batch_id)?
        .context("batch journal missing after execution")?;
    let pending = loaded_steps
        .iter()
        .filter(|s| s.status == "pending")
        .count();

    Ok(BatchExecutionReport {
        batch_id,
        status: loaded_run.status,
        applied,
        skipped_collisions,
        pending,
        failed,
        steps: loaded_steps,
    })
}

/// Inspect a batch journal (including after a crash & restart) and safely undo
/// untouched applied or interrupted `in_progress` steps while preserving any
/// externally edited files.
pub fn undo_batch(store: &MetadataStore, batch_id: &str) -> Result<BatchUndoReport> {
    let Some((_run, steps)) = store.get_file_batch(batch_id)? else {
        bail!("No file batch found with id '{batch_id}'");
    };

    let mut prior_applied = steps.iter().filter(|s| s.status == "applied").count();
    let mut prior_unexecuted = steps.iter().filter(|s| s.status == "pending").count();
    let mut reverted = 0usize;
    let mut preserved_external_edits = Vec::new();
    let mut uncertain_ownership = Vec::new();
    let mut skipped_conflicts = Vec::new();

    let record_undo = |step_index: usize, status: &str, note: Option<&str>| {
        store.update_file_batch_step(batch_id, step_index, status, None, None, note)
    };

    for step in steps.iter().rev() {
        let expected_dst_hash: Option<&str> = match step.status.as_str() {
            // Re-surface previously preserved/uncertain items accurately on repeated Undo clicks.
            "preserved_external_edit" => {
                preserved_external_edits.push(step.dst_path.clone());
                continue;
            }
            "uncertain_ownership" => {
                uncertain_ownership.push(step.dst_path.clone());
                continue;
            }
            "applied" => step.dst_sha256_after.as_deref(),
            "in_progress" => {
                let src = Path::new(&step.src_path);
                let dst = Path::new(&step.dst_path);
                let is_move = matches!(step.op_kind.as_str(), "move" | "rename");
                if !dst.exists() && src.exists() {
                    // Crashed before filesystem mutation took effect.
                    prior_unexecuted += 1;
                    record_undo(step.step_index, "reverted", None)?;
                    continue;
                }
                if !is_move && dst.exists() {
                    // An interrupted `copy` never committed `applied`: another
                    // app may have created `dst`, so leave it untouched and
                    // explain why it remains.
                    let note = format!(
                        "Left '{}' untouched: copy was interrupted before confirmation, so ownership is uncertain.",
                        step.dst_path
                    );
                    uncertain_ownership.push(step.dst_path.clone());
                    record_undo(step.step_index, "uncertain_ownership", Some(&note))?;
                    continue;
                }
                if is_move && dst.exists() && !src.exists() {
                    // Crashed after filesystem move succeeded, before SQLite committed `applied`.
                    prior_applied += 1;
                    step.src_sha256.as_deref()
                } else {
                    let note = format!(
                        "Left '{}' untouched: interrupted {} has uncertain ownership (src_exists={}, dst_exists={}).",
                        step.dst_path,
                        step.op_kind,
                        src.exists(),
                        dst.exists()
                    );
                    uncertain_ownership.push(step.dst_path.clone());
                    record_undo(step.step_index, "uncertain_ownership", Some(&note))?;
                    continue;
                }
            }
            _ => continue,
        };

        let src = Path::new(&step.src_path);
        let dst = Path::new(&step.dst_path);

        if !dst.exists() {
            let msg = format!("'{}' no longer exists at destination", step.dst_path);
            skipped_conflicts.push(msg.clone());
            record_undo(step.step_index, &step.status, Some(&msg))?;
            continue;
        }

        let current_hash = match sha256_file(dst) {
            Ok(hash) => hash,
            Err(err) => {
                let msg = format!("Failed to hash '{}' during undo: {err}", step.dst_path);
                skipped_conflicts.push(msg.clone());
                record_undo(step.step_index, &step.status, Some(&msg))?;
                continue;
            }
        };
        if expected_dst_hash != Some(current_hash.as_str()) {
            // File was modified externally after our batch ran — preserve it!
            let note = format!(
                "Preserved external edit at '{}' (hash changed after batch)",
                step.dst_path
            );
            preserved_external_edits.push(step.dst_path.clone());
            record_undo(step.step_index, "preserved_external_edit", Some(&note))?;
            continue;
        }

        match step.op_kind.as_str() {
            "move" | "rename" => {
                if src.exists() {
                    let msg = format!(
                        "Cannot restore '{}' because original path '{}' now exists",
                        step.dst_path, step.src_path
                    );
                    skipped_conflicts.push(msg.clone());
                    record_undo(step.step_index, "applied", Some(&msg))?;
                    continue;
                }
                if let Err(err) = move_no_clobber(dst, src) {
                    let msg = format!(
                        "Failed to restore '{}' to '{}': {err}",
                        step.dst_path, step.src_path
                    );
                    skipped_conflicts.push(msg.clone());
                    record_undo(step.step_index, &step.status, Some(&msg))?;
                    continue;
                }
                record_undo(step.step_index, "reverted", None)?;
                reverted += 1;
            }
            "copy" => {
                if !src.exists() {
                    let msg = format!(
                        "Preserved '{}' because original source '{}' no longer exists",
                        step.dst_path, step.src_path
                    );
                    skipped_conflicts.push(msg.clone());
                    record_undo(step.step_index, &step.status, Some(&msg))?;
                    continue;
                }
                match sha256_file(src) {
                    Ok(current_src_hash)
                        if step.src_sha256.as_deref() == Some(current_src_hash.as_str()) => {}
                    Ok(_) => {
                        let msg = format!(
                            "Preserved '{}' because original source '{}' changed after copy",
                            step.dst_path, step.src_path
                        );
                        skipped_conflicts.push(msg.clone());
                        record_undo(step.step_index, &step.status, Some(&msg))?;
                        continue;
                    }
                    Err(err) => {
                        let msg = format!(
                            "Preserved '{}' because original source '{}' could not be verified: {err}",
                            step.dst_path, step.src_path
                        );
                        skipped_conflicts.push(msg.clone());
                        record_undo(step.step_index, &step.status, Some(&msg))?;
                        continue;
                    }
                }
                if let Err(err) = fs::remove_file(dst) {
                    let msg = format!("Failed to remove copy '{}': {err}", step.dst_path);
                    skipped_conflicts.push(msg.clone());
                    record_undo(step.step_index, &step.status, Some(&msg))?;
                    continue;
                }
                record_undo(step.step_index, "reverted", None)?;
                reverted += 1;
            }
            other => {
                skipped_conflicts.push(format!("Unknown op_kind '{other}'"));
            }
        }
    }

    let final_status = if preserved_external_edits.is_empty()
        && uncertain_ownership.is_empty()
        && skipped_conflicts.is_empty()
    {
        "reverted"
    } else {
        "partially_reverted"
    };
    store.update_file_batch_status(batch_id, final_status)?;

    Ok(BatchUndoReport {
        batch_id: batch_id.to_string(),
        prior_applied,
        prior_unexecuted,
        reverted,
        preserved_external_edits,
        uncertain_ownership,
        skipped_conflicts,
    })
}

/// Pure OpenAI-compatible schema for `file_batch` (used by GUI schema inspection).
pub fn file_batch_tool_schema() -> Value {
    crate::tool_schema_json(
        "file_batch",
        FILE_BATCH_DESCRIPTION,
        file_batch_parameters_schema(),
    )
}

const FILE_BATCH_DESCRIPTION: &str = "Copy, move, or rename one or more files, with undo.";

fn file_batch_parameters_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "operations": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "op": { "type": "string", "enum": ["copy", "move", "rename"] },
                        "src": { "type": "string" },
                        "dst": { "type": "string", "description": "Destination file or folder." }
                    },
                    "required": ["op", "src", "dst"]
                }
            },
            "on_collision": {
                "type": "string",
                "enum": ["fail", "rename", "skip"],
                "description": "When the destination exists: fail (default), rename to keep both, or skip."
            }
        },
        "required": ["operations"]
    })
}

/// Model-facing mutating tool for safe, collision-aware, undoable batch file
/// copy/move/rename operations.
pub struct FileBatchTool {
    store: MetadataStore,
    path_policy: Option<Arc<PathPolicy>>,
    approved_plans: Option<ApprovedBatchPlanHandle>,
    session_id: Option<String>,
    result_scope: Option<ResultScopeHandle>,
}

impl FileBatchTool {
    pub fn new(
        store: MetadataStore,
        path_policy: Option<Arc<PathPolicy>>,
        approved_plans: Option<ApprovedBatchPlanHandle>,
    ) -> Self {
        Self {
            store,
            path_policy,
            approved_plans,
            session_id: None,
            result_scope: None,
        }
    }

    pub fn with_session_id(mut self, session_id: Option<String>) -> Self {
        self.session_id = session_id;
        self
    }

    pub fn with_result_scope(mut self, result_scope: Option<ResultScopeHandle>) -> Self {
        self.result_scope = result_scope;
        self
    }

    fn effective_session_id(&self) -> Option<String> {
        self.session_id.clone().or_else(|| {
            self.result_scope
                .as_ref()
                .and_then(ResultScopeHandle::current)
                .map(|scope| scope.session_id)
        })
    }
}

#[async_trait]
impl Tool for FileBatchTool {
    fn name(&self) -> &str {
        "file_batch"
    }

    fn description(&self) -> &str {
        FILE_BATCH_DESCRIPTION
    }

    fn parameters_schema(&self) -> Value {
        file_batch_parameters_schema()
    }

    fn is_mutating(&self) -> bool {
        true
    }

    fn supports_offline(&self) -> bool {
        true
    }

    fn capability(&self, _args: &Value) -> ToolCapability {
        ToolCapability::LocalOnly
    }

    fn mutation_for_args(&self, args: &Value) -> Result<bool> {
        let (ops, _) = decode_batch_args(args)?;
        if ops.is_empty() {
            bail!("file_batch 'operations' must not be empty");
        }
        Ok(true)
    }

    async fn execute(&self, args: Value) -> Result<String> {
        self.execute_result(args).await.map(|r| r.output)
    }

    async fn execute_result(&self, args: Value) -> Result<ToolExecutionResult> {
        let plan_key = approval_plan_key(&args);
        let preview = match self.approved_plans.as_ref() {
            Some(handle) => {
                // Interactive dispatch: require the exact pre-approved staged
                // plan. Never silently re-plan against the current filesystem,
                // otherwise a blocked preview could become executable after a
                // later filesystem change without fresh approval.
                match handle.take(&plan_key) {
                    Some(preview) => preview,
                    None => {
                        // Say why the plan cannot run, so the model can correct
                        // the call. Planning reads the disk but changes nothing.
                        let (ops, on_collision) = decode_batch_args(&args)?;
                        plan_batch(&ops, self.path_policy.as_deref(), on_collision)?;
                        bail!(
                            "file_batch refused: no approved staged plan exists for this invocation. Call it again for a fresh approval."
                        );
                    }
                }
            }
            None => {
                let (ops, on_collision) = decode_batch_args(&args)?;
                plan_batch(&ops, self.path_policy.as_deref(), on_collision)?
            }
        };
        let store = self.store.clone();
        let session_id = self.effective_session_id();
        let report =
            tokio::task::spawn_blocking(move || execute_batch(&store, session_id, &preview))
                .await
                .context("file_batch worker task panicked")??;

        let mut lines = vec![format!(
            "Batch {} ({}): {} applied, {} skipped, {} failed.",
            report.batch_id,
            report.status,
            report.applied,
            report.skipped_collisions,
            report.failed
        )];
        for step in &report.steps {
            let detail = step
                .error
                .as_deref()
                .map(|e| format!(" — {e}"))
                .unwrap_or_default();
            lines.push(format!(
                "- [{}] {} {} -> {}{}",
                step.status, step.op_kind, step.src_path, step.dst_path, detail
            ));
        }
        let summary = lines.join("\n");
        if report.failed > 0 && report.applied == 0 {
            bail!("{summary}");
        }
        Ok(ToolExecutionResult {
            output: summary,
            exit_code: if report.failed > 0 { Some(1) } else { Some(0) },
            sources: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decisive M1b exit-gate test:
    /// Crash after move #2 in a 5-file batch, apply an external edit to moved
    /// file #1 before reopening SQLite, and run recovery/undo.
    #[test]
    fn crash_after_move_two_with_external_edit_recovers_safely() {
        let root =
            std::env::temp_dir().join(format!("pivon_m1b_crash_recovery_{}", uuid::Uuid::new_v4()));
        let src_dir = root.join("inbox");
        let dst_dir = root.join("sorted");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&dst_dir).unwrap();

        let db_path = root.join("pivon.db");
        let policy = PathPolicy::new(root.clone());

        let mut ops = Vec::new();
        for i in 1..=5 {
            let src = src_dir.join(format!("doc_{i}.txt"));
            fs::write(&src, format!("original content {i}\n")).unwrap();
            ops.push(BatchOperationSpec {
                op: BatchOpKind::Move,
                src: format!("inbox/doc_{i}.txt"),
                dst: format!("sorted/doc_{i}.txt"),
            });
        }

        // 1. Plan and execute with simulated crash right after move #2.
        let batch_id = {
            let store = MetadataStore::open(&db_path).unwrap();
            let preview = plan_batch(&ops, Some(&policy), CollisionPolicy::Fail).unwrap();
            let report = execute_batch_with_crash(
                &store,
                Some("s1".into()),
                &preview,
                Some(CrashPoint::AfterApplied(2)),
            )
            .unwrap();
            assert_eq!(report.status, "in_progress");
            assert_eq!(report.applied, 2);
            assert_eq!(report.pending, 3);
            report.batch_id
        };

        // Verify disk state right after crash: 1 & 2 moved, 3..5 still in inbox.
        assert!(!src_dir.join("doc_1.txt").exists());
        assert!(!src_dir.join("doc_2.txt").exists());
        assert!(dst_dir.join("doc_1.txt").exists());
        assert!(dst_dir.join("doc_2.txt").exists());
        for i in 3..=5 {
            assert!(src_dir.join(format!("doc_{i}.txt")).exists());
            assert!(!dst_dir.join(format!("doc_{i}.txt")).exists());
        }

        // 2. External user edit to moved file #1 before recovery.
        fs::write(dst_dir.join("doc_1.txt"), "USER EXTERNAL EDIT ON DOC 1\n").unwrap();

        // 3. Reopen SQLite from disk (simulating app restart) and run safe undo.
        let reopened = MetadataStore::open(&db_path).unwrap();
        let undo = undo_batch(&reopened, &batch_id).unwrap();

        assert_eq!(undo.prior_applied, 2);
        assert_eq!(undo.prior_unexecuted, 3);
        assert_eq!(undo.reverted, 1);
        assert_eq!(undo.preserved_external_edits.len(), 1);
        assert!(undo.skipped_conflicts.is_empty());

        // External edit on doc_1 is preserved byte-for-byte at dst.
        assert_eq!(
            fs::read_to_string(dst_dir.join("doc_1.txt")).unwrap(),
            "USER EXTERNAL EDIT ON DOC 1\n"
        );
        assert!(!src_dir.join("doc_1.txt").exists());

        // Untouched doc_2 was safely reverted back to inbox/doc_2.txt.
        assert_eq!(
            fs::read_to_string(src_dir.join("doc_2.txt")).unwrap(),
            "original content 2\n"
        );
        assert!(!dst_dir.join("doc_2.txt").exists());

        // Unexecuted doc_3..doc_5 stayed untouched in inbox/.
        for i in 3..=5 {
            assert_eq!(
                fs::read_to_string(src_dir.join(format!("doc_{i}.txt"))).unwrap(),
                format!("original content {i}\n")
            );
            assert!(!dst_dir.join(format!("doc_{i}.txt")).exists());
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn execution_time_collision_after_preview_preserves_existing_file() {
        let root = std::env::temp_dir().join(format!("pivon_m1b_toctou_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("inbox")).unwrap();
        fs::create_dir_all(root.join("archive")).unwrap();
        fs::write(root.join("inbox/budget.txt"), "Draft: $12,000").unwrap();

        let store = MetadataStore::open_in_memory().unwrap();
        let policy = PathPolicy::new(root.clone());
        let ops = vec![BatchOperationSpec {
            op: BatchOpKind::Copy,
            src: "inbox/budget.txt".into(),
            dst: "archive/budget.txt".into(),
        }];

        // Preview succeeds while archive/budget.txt does not exist yet.
        let preview = plan_batch(&ops, Some(&policy), CollisionPolicy::Fail).unwrap();

        // Another process creates archive/budget.txt AFTER preview, BEFORE execution.
        fs::write(root.join("archive/budget.txt"), "Approved: $48,500").unwrap();

        // Execution must refuse to clobber and preserve $48,500 byte-for-byte.
        let report = execute_batch(&store, None, &preview).unwrap();
        assert_eq!(report.applied, 0);
        assert_eq!(report.failed, 1);
        assert_eq!(
            fs::read_to_string(root.join("archive/budget.txt")).unwrap(),
            "Approved: $48,500"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn collision_policy_rename_keeps_both_files_intact() {
        let root = std::env::temp_dir().join(format!("pivon_m1b_rename_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("inbox")).unwrap();
        fs::create_dir_all(root.join("archive")).unwrap();
        fs::write(root.join("inbox/budget_2026.txt"), "Draft: $12,000").unwrap();
        fs::write(root.join("archive/budget_2026.txt"), "Approved: $48,500").unwrap();

        let store = MetadataStore::open_in_memory().unwrap();
        let policy = PathPolicy::new(root.clone());
        let ops = vec![BatchOperationSpec {
            op: BatchOpKind::Copy,
            src: "inbox/budget_2026.txt".into(),
            dst: "archive/budget_2026.txt".into(),
        }];

        let preview = plan_batch(&ops, Some(&policy), CollisionPolicy::Rename).unwrap();
        let report = execute_batch(&store, None, &preview).unwrap();
        assert_eq!(report.applied, 1);
        assert_eq!(
            fs::read_to_string(root.join("archive/budget_2026.txt")).unwrap(),
            "Approved: $48,500"
        );
        assert_eq!(
            fs::read_to_string(root.join("archive/budget_2026_1.txt")).unwrap(),
            "Draft: $12,000"
        );

        let _ = fs::remove_dir_all(&root);
    }

    /// Decisive inside-step crash test:
    /// Interrupts AFTER step #1's filesystem move succeeds on disk, BEFORE
    /// SQLite commits `applied` (row remains `in_progress`). Reopens SQLite
    /// and verifies BOTH untouched revert AND external-edit preservation.
    #[test]
    fn crash_inside_step_after_fs_before_commit_recovers_safely() {
        let root = std::env::temp_dir().join(format!(
            "pivon_m1b_in_progress_crash_{}",
            uuid::Uuid::new_v4()
        ));
        let src_dir = root.join("inbox");
        let dst_dir = root.join("sorted");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&dst_dir).unwrap();

        let db_path = root.join("pivon.db");
        let policy = PathPolicy::new(root.clone());

        let mut ops = Vec::new();
        for i in 1..=3 {
            fs::write(src_dir.join(format!("f{i}.txt")), format!("payload {i}\n")).unwrap();
            ops.push(BatchOperationSpec {
                op: BatchOpKind::Move,
                src: format!("inbox/f{i}.txt"),
                dst: format!("sorted/f{i}.txt"),
            });
        }

        // Crash INSIDE step index 1 (second file): move succeeded on disk,
        // SQLite still says `in_progress` (never committed `applied`).
        let batch_id = {
            let store = MetadataStore::open(&db_path).unwrap();
            let preview = plan_batch(&ops, Some(&policy), CollisionPolicy::Fail).unwrap();
            let report = execute_batch_with_crash(
                &store,
                Some("s1".into()),
                &preview,
                Some(CrashPoint::AfterFsBeforeCommit(1)),
            )
            .unwrap();
            assert_eq!(report.status, "in_progress");
            assert_eq!(report.steps[0].status, "applied");
            assert_eq!(report.steps[1].status, "in_progress");
            assert_eq!(report.steps[2].status, "pending");
            report.batch_id
        };

        // Both f1 and f2 are on disk in sorted/ even though f2 is `in_progress`.
        assert!(dst_dir.join("f1.txt").exists() && !src_dir.join("f1.txt").exists());
        assert!(dst_dir.join("f2.txt").exists() && !src_dir.join("f2.txt").exists());
        assert!(src_dir.join("f3.txt").exists() && !dst_dir.join("f3.txt").exists());

        // Reopen profile and undo: BOTH f1 (`applied`) and f2 (`in_progress`) must revert!
        let reopened = MetadataStore::open(&db_path).unwrap();
        let undo = undo_batch(&reopened, &batch_id).unwrap();
        assert_eq!(undo.prior_applied, 2);
        assert_eq!(undo.prior_unexecuted, 1);
        assert_eq!(undo.reverted, 2);
        assert!(undo.preserved_external_edits.is_empty());
        assert!(undo.skipped_conflicts.is_empty());

        for i in 1..=3 {
            assert_eq!(
                fs::read_to_string(src_dir.join(format!("f{i}.txt"))).unwrap(),
                format!("payload {i}\n")
            );
            assert!(!dst_dir.join(format!("f{i}.txt")).exists());
        }

        // Now repeat with an EXTERNAL EDIT to the `in_progress` file before undo.
        let batch_id_edited = {
            let preview = plan_batch(&ops, Some(&policy), CollisionPolicy::Fail).unwrap();
            let report = execute_batch_with_crash(
                &reopened,
                Some("s1".into()),
                &preview,
                Some(CrashPoint::AfterFsBeforeCommit(1)),
            )
            .unwrap();
            assert_eq!(report.steps[1].status, "in_progress");
            report.batch_id
        };
        fs::write(dst_dir.join("f2.txt"), "EXTERNAL EDIT ON IN-PROGRESS F2\n").unwrap();

        let reopened2 = MetadataStore::open(&db_path).unwrap();
        let undo2 = undo_batch(&reopened2, &batch_id_edited).unwrap();
        assert_eq!(undo2.prior_applied, 2);
        assert_eq!(undo2.reverted, 1);
        assert_eq!(undo2.preserved_external_edits.len(), 1);
        assert_eq!(
            fs::read_to_string(dst_dir.join("f2.txt")).unwrap(),
            "EXTERNAL EDIT ON IN-PROGRESS F2\n"
        );
        assert_eq!(
            fs::read_to_string(src_dir.join("f1.txt")).unwrap(),
            "payload 1\n"
        );
        let (run_after, steps_after) = reopened2.get_file_batch(&batch_id_edited).unwrap().unwrap();
        assert_eq!(run_after.status, "partially_reverted");
        assert_eq!(steps_after[1].status, "preserved_external_edit");

        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn approved_preview_never_silently_switches_destination_on_race() {
        let root =
            std::env::temp_dir().join(format!("pivon_m1b_approved_exact_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("inbox")).unwrap();
        fs::create_dir_all(root.join("archive")).unwrap();
        fs::write(root.join("inbox/budget.txt"), "Draft: $12,000").unwrap();
        fs::write(root.join("archive/budget.txt"), "Approved: $48,500").unwrap();

        let store = MetadataStore::open_in_memory().unwrap();
        let policy = Arc::new(PathPolicy::new(root.clone()));
        let plans = ApprovedBatchPlanHandle::default();
        let args = json!({
            "on_collision": "rename",
            "operations": [{"op": "copy", "src": "inbox/budget.txt", "dst": "archive/budget.txt"}]
        });

        // 1. Preview shown to user resolves to archive/budget_1.txt.
        let (preview_json, preview) = preview_file_batch_args(&args, Some(&policy));
        let preview = preview.unwrap();
        assert_eq!(preview_json["ok"], true);
        assert!(preview.steps[0].dst_path.ends_with("budget_1.txt"));
        plans.stage(approval_plan_key(&args), preview);

        // 2. While user is deciding, another app creates archive/budget_1.txt.
        fs::write(root.join("archive/budget_1.txt"), "Created by another app").unwrap();

        // 3. User approves -> execution MUST fail rather than silently switching to budget_2.txt.
        let tool = FileBatchTool::new(store, Some(policy), Some(plans));
        let err = tool.execute(args).await.unwrap_err();
        assert!(
            err.to_string().contains("Execution-time collision"),
            "{err}"
        );
        assert!(!root.join("archive/budget_2.txt").exists());
        assert_eq!(
            fs::read_to_string(root.join("archive/budget_1.txt")).unwrap(),
            "Created by another app"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn in_progress_copy_crash_leaves_file_alone_and_repeat_undo_keeps_explanation() {
        let root =
            std::env::temp_dir().join(format!("pivon_m1b_uncertain_copy_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("inbox")).unwrap();
        fs::create_dir_all(root.join("archive")).unwrap();
        fs::write(root.join("inbox/doc.txt"), "same content\n").unwrap();

        let db_path = root.join("pivon.db");
        let policy = PathPolicy::new(root.clone());
        let ops = vec![BatchOperationSpec {
            op: BatchOpKind::Copy,
            src: "inbox/doc.txt".into(),
            dst: "archive/doc.txt".into(),
        }];

        // Crash inside copy BEFORE SQLite commits `applied`.
        let batch_id = {
            let store = MetadataStore::open(&db_path).unwrap();
            let preview = plan_batch(&ops, Some(&policy), CollisionPolicy::Fail).unwrap();
            let report = execute_batch_with_crash(
                &store,
                None,
                &preview,
                Some(CrashPoint::AfterFsBeforeCommit(0)),
            )
            .unwrap();
            assert_eq!(report.steps[0].status, "in_progress");
            report.batch_id
        };

        // First Undo: must NOT delete archive/doc.txt because ownership is uncertain.
        let reopened = MetadataStore::open(&db_path).unwrap();
        let first = undo_batch(&reopened, &batch_id).unwrap();
        assert_eq!(first.reverted, 0);
        assert_eq!(first.uncertain_ownership.len(), 1);
        assert!(root.join("archive/doc.txt").exists());
        assert_eq!(
            reopened
                .get_file_batch(&batch_id)
                .unwrap()
                .unwrap()
                .0
                .status,
            "partially_reverted"
        );

        // Second Undo click: keeps the exact same explanation and stays partially_reverted.
        let second = undo_batch(&reopened, &batch_id).unwrap();
        assert_eq!(second.reverted, 0);
        assert_eq!(second.uncertain_ownership, first.uncertain_ownership);
        assert!(root.join("archive/doc.txt").exists());
        assert_eq!(
            reopened
                .get_file_batch(&batch_id)
                .unwrap()
                .unwrap()
                .0
                .status,
            "partially_reverted"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn blocked_preview_cannot_become_executable_after_filesystem_change() {
        let root = std::env::temp_dir().join(format!(
            "pivon_blocker5_blocked_preview_{}",
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(root.join("inbox")).unwrap();
        fs::create_dir_all(root.join("archive")).unwrap();
        fs::write(root.join("inbox/report.txt"), "new report\n").unwrap();
        // Existing destination causes preview with on_collision=fail to be blocked.
        fs::write(root.join("archive/report.txt"), "existing report\n").unwrap();

        let store = MetadataStore::open_in_memory().unwrap();
        let policy = Arc::new(PathPolicy::new(root.clone()));
        let plans = ApprovedBatchPlanHandle::default();
        let args = json!({
            "on_collision": "fail",
            "operations": [{
                "op": "move",
                "src": "inbox/report.txt",
                "dst": "archive/report.txt"
            }]
        });

        let (preview_json, staged) = preview_file_batch_args(&args, Some(&policy));
        assert_eq!(
            preview_json.get("ok").and_then(|v| v.as_bool()),
            Some(false)
        );
        assert!(staged.is_none(), "blocked preview must not stage a plan");

        // The refusal tells the model how to correct the call.
        let tool = FileBatchTool::new(store, Some(policy), Some(plans));
        let err = tool
            .execute(args.clone())
            .await
            .expect_err("a colliding plan must not run");
        assert!(err.to_string().contains("on_collision='rename'"), "{err}");
        assert_eq!(
            fs::read_to_string(root.join("archive/report.txt")).unwrap(),
            "existing report\n"
        );

        // Later filesystem change removes the colliding destination file.
        fs::remove_file(root.join("archive/report.txt")).unwrap();

        // Interactive dispatch (with `Some(plans)`) MUST still refuse execution
        // without a fresh approved preview!
        let err = tool
            .execute(args)
            .await
            .expect_err("blocked preview must fail closed even after filesystem change");
        assert!(
            err.to_string().contains("no approved staged plan"),
            "unexpected error: {err}"
        );
        assert!(
            root.join("inbox/report.txt").exists(),
            "source file must remain untouched"
        );
        assert!(
            !root.join("archive/report.txt").exists(),
            "destination must not be created without fresh approval"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn missing_source_mid_batch_records_failed_and_copy_undo_verifies_source() {
        let root =
            std::env::temp_dir().join(format!("pivon_file_batch_safety_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("inbox")).unwrap();
        fs::create_dir_all(root.join("archive")).unwrap();
        fs::write(root.join("inbox/a.txt"), "alpha\n").unwrap();
        fs::write(root.join("inbox/b.txt"), "beta\n").unwrap();

        let store = MetadataStore::open_in_memory().unwrap();
        let policy = Arc::new(PathPolicy::new(root.clone()));

        // Preview two copies, then remove b.txt before execution.
        let ops = vec![
            BatchOperationSpec {
                op: BatchOpKind::Copy,
                src: "inbox/a.txt".into(),
                dst: "archive/a.txt".into(),
            },
            BatchOperationSpec {
                op: BatchOpKind::Copy,
                src: "inbox/b.txt".into(),
                dst: "archive/b.txt".into(),
            },
        ];
        let preview = plan_batch(&ops, Some(&policy), CollisionPolicy::Fail).unwrap();
        fs::remove_file(root.join("inbox/b.txt")).unwrap();

        let report = execute_batch(&store, Some("sess-1".into()), &preview).unwrap();
        assert_eq!(report.status, "partially_applied");
        assert_eq!(report.applied, 1);
        assert_eq!(report.failed, 1);
        assert_eq!(report.steps[0].status, "applied");
        assert_eq!(report.steps[1].status, "failed");

        // Also test FileBatchTool partial failure exit_code=1 and session_id recording.
        fs::write(root.join("inbox/c.txt"), "gamma\n").unwrap();
        fs::write(root.join("inbox/d.txt"), "delta\n").unwrap();
        let tool_args = json!({
            "operations": [
                {"op": "copy", "src": "inbox/c.txt", "dst": "archive/c.txt"},
                {"op": "copy", "src": "inbox/d.txt", "dst": "archive/d.txt"}
            ]
        });
        let (_, tool_preview) = preview_file_batch_args(&tool_args, Some(&policy));
        let plans = ApprovedBatchPlanHandle::default();
        plans.stage(approval_plan_key(&tool_args), tool_preview.unwrap());
        fs::remove_file(root.join("inbox/d.txt")).unwrap();

        let tool = FileBatchTool::new(store.clone(), Some(policy.clone()), Some(plans))
            .with_session_id(Some("sess-tool".into()));
        let res = tool.execute_result(tool_args).await.unwrap();
        assert_eq!(res.exit_code, Some(1));
        assert!(res.output.contains("partially_applied"));

        // Mutate original source c.txt after copy; undo must preserve archive/c.txt.
        fs::write(root.join("inbox/c.txt"), "gamma modified\n").unwrap();
        let batches = store.list_file_batches(10).unwrap();
        assert_eq!(batches.len(), 2);
        let tool_batch = batches
            .iter()
            .find(|b| b.session_id.as_deref() == Some("sess-tool"))
            .expect("sess-tool batch must be recorded");
        let undo = undo_batch(&store, &tool_batch.batch_id).unwrap();
        assert_eq!(undo.reverted, 0);
        assert_eq!(undo.skipped_conflicts.len(), 1);
        assert_eq!(
            fs::read_to_string(root.join("archive/c.txt")).unwrap(),
            "gamma\n"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
