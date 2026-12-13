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

/// Maximum expanded operations allowed in a single batch. Enforced in
/// decode/plan (before approval), again in the schema/preview shown to the
/// model and user, and again at execution before any journal or filesystem
/// side effect. There is no stricter pre-existing limit.
pub const MAX_BATCH_OPERATIONS: usize = 100;

/// Internal tool-arguments key carrying a cancellation-registry id, mirroring
/// shell_exec. The dispatcher inserts it only when it owns a cancel token;
/// file_batch itself never treats it as a user operation. Stripped from the
/// approval-plan key so a staged preview still matches after insertion.
pub const INTERNAL_CANCELLATION_ID: &str = "__pivon_file_batch_cancellation_id";

/// Cancellation predicate checked before every operation in the execute loop.
pub type BatchCancelCheck = Arc<dyn Fn() -> bool + Send + Sync>;

static BATCH_CANCELLATIONS: std::sync::OnceLock<
    Mutex<HashMap<u64, tokio::sync::watch::Receiver<bool>>>,
> = std::sync::OnceLock::new();

/// Register a dispatcher-owned cancellation receiver for file_batch
/// (counterpart of shell::register_cancellation).
pub fn register_cancellation(id: u64, receiver: tokio::sync::watch::Receiver<bool>) {
    if let Ok(mut cancellations) = BATCH_CANCELLATIONS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
    {
        cancellations.insert(id, receiver);
    }
}

/// Drop a cancellation receiver registered with register_cancellation.
pub fn unregister_cancellation(id: u64) {
    if let Ok(mut cancellations) = BATCH_CANCELLATIONS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
    {
        cancellations.remove(&id);
    }
}

fn batch_cancel_check_from_args(args: &Value) -> Option<BatchCancelCheck> {
    let id = args
        .get(INTERNAL_CANCELLATION_ID)
        .and_then(Value::as_u64)?;
    let receiver = BATCH_CANCELLATIONS
        .get()?
        .lock()
        .ok()?
        .get(&id)
        .cloned()?;
    Some(Arc::new(move || *receiver.borrow()))
}

fn validate_batch_size(expanded_operations: usize) -> Result<()> {
    if expanded_operations > MAX_BATCH_OPERATIONS {
        bail!(
            "file_batch refused: {} expanded operations exceed the maximum of {} operations per batch. Split the request into smaller batches.",
            expanded_operations,
            MAX_BATCH_OPERATIONS
        );
    }
    Ok(())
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

fn sha256_file(path: &Path) -> Result<String> {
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
    // Expanded count == planned steps: operations are flat and a directory
    // destination only joins the source filename (no fan-out), so the spec
    // count is the expanded count at planning time.
    validate_batch_size(ops.len())?;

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
    validate_batch_size(ops.len())?;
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
                "max_operations": MAX_BATCH_OPERATIONS,
                "operation_count": preview.steps.len(),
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
        obj.remove(INTERNAL_CANCELLATION_ID);
    }
    serde_json::to_string(&normalized).unwrap_or_default()
}

/// Immediate pre-execution revalidation for one planned step: re-resolve both
/// paths through the policy (containment incl. exact-file read grants, secret
/// denial, symlink swaps) and require identity with the approved plan, then
/// confirm the source still exists as a regular file. Destination conflicts
/// are checked by the caller right before the filesystem operation.
fn revalidate_planned_step(policy: &PathPolicy, step: &PlannedBatchStep) -> Result<()> {
    let src_access = match step.op {
        BatchOpKind::Copy => Access::Read,
        BatchOpKind::Move | BatchOpKind::Rename => Access::Write,
    };
    let resolved_src = policy
        .resolve(&step.src_path.to_string_lossy(), src_access)
        .with_context(|| {
            format!(
                "Source path '{}' is no longer allowed for step #{}",
                step.src_path.display(),
                step.step_index
            )
        })?;
    if resolved_src != step.src_path {
        bail!(
            "Source path for step #{} changed since approval: '{}' now resolves to '{}'; refusing to execute the stale plan",
            step.step_index,
            step.src_path.display(),
            resolved_src.display()
        );
    }
    let resolved_dst = policy
        .resolve(&step.dst_path.to_string_lossy(), Access::Write)
        .with_context(|| {
            format!(
                "Destination path '{}' is no longer allowed for step #{}",
                step.dst_path.display(),
                step.step_index
            )
        })?;
    if resolved_dst != step.dst_path {
        bail!(
            "Destination path for step #{} changed since approval: '{}' now resolves to '{}'; refusing to execute the stale plan",
            step.step_index,
            step.dst_path.display(),
            resolved_dst.display()
        );
    }
    if !step.src_path.is_file() {
        bail!(
            "Source file not found or not a regular file at execution time: '{}'",
            step.src_path.display()
        );
    }
    Ok(())
}

/// Execute a validated batch plan while durably recording progress in SQLite
/// before and after every single filesystem step.
pub fn execute_batch(
    store: &MetadataStore,
    session_id: Option<String>,
    preview: &BatchPreview,
) -> Result<BatchExecutionReport> {
    execute_batch_inner(store, session_id, preview, None, None, None)
}

/// Execute with immediate pre-operation policy revalidation and a cancel
/// predicate checked before every operation. Cancellation stops before the
/// next operation, leaves remaining steps pending in the journal, and leaves
/// the run in_progress so restart recovery surfaces it as interrupted; it
/// never promises rollback of steps already applied.
pub fn execute_batch_guarded(
    store: &MetadataStore,
    session_id: Option<String>,
    preview: &BatchPreview,
    path_policy: Option<&PathPolicy>,
    cancel_check: Option<&BatchCancelCheck>,
) -> Result<BatchExecutionReport> {
    execute_batch_inner(store, session_id, preview, path_policy, cancel_check, None)
}

#[cfg(test)]
fn execute_batch_with_crash(
    store: &MetadataStore,
    session_id: Option<String>,
    preview: &BatchPreview,
    crash_point: Option<CrashPoint>,
) -> Result<BatchExecutionReport> {
    execute_batch_inner(store, session_id, preview, None, None, Some(crash_point).flatten())
}

#[cfg(not(test))]
type CrashPoint = ();

fn execute_batch_inner(
    store: &MetadataStore,
    session_id: Option<String>,
    preview: &BatchPreview,
    path_policy: Option<&PathPolicy>,
    cancel_check: Option<&BatchCancelCheck>,
    crash_point: Option<CrashPoint>,
) -> Result<BatchExecutionReport> {
    // Cap before any journal or filesystem side effect, even for a preview
    // constructed outside plan_batch/preview_file_batch_args.
    validate_batch_size(preview.steps.len())?;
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

        // Cancellation is checked before EACH operation. On cancel we stop
        // before touching this step: it and all later steps stay pending in
        // the journal and the run stays in_progress for recovery. Steps
        // already applied are not rolled back implicitly.
        if cancel_check.is_some_and(|check| check()) {
            interrupted = true;
            break;
        }
        // Revalidate policy containment/identity immediately before this
        // operation; a stale approved path fails this step without touching
        // any file, while later steps are judged on their own.
        if let Some(policy) = path_policy {
            if let Err(err) = revalidate_planned_step(policy, step) {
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
        }
        // Destination conflict re-check immediately before the operation;
        // copy/move no-clobber below remains the race-proof backstop.
        if step.dst_path.exists() {
            let err = format!(
                "Execution-time collision: '{}' already exists; existing file preserved unchanged",
                step.dst_path.display()
            );
            store.update_file_batch_step(
                &batch_id,
                step.step_index,
                "failed",
                None,
                None,
                Some(&err),
            )?;
            failed += 1;
            continue;
        }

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
                    Ok(dst_hash) if dst_hash != src_hash => {
                        // Bytes at the destination do not match the journaled
                        // source hash: do not claim applied. The destination
                        // is left in place and surfaced via this journal row
                        // (undo inspects failed steps explicitly).
                        let err = format!(
                            "Destination '{}' hash does not match journaled source hash; left for recovery inspection",
                            step.dst_path.display()
                        );
                        store.update_file_batch_step(
                            &batch_id,
                            step.step_index,
                            "failed",
                            Some(&src_hash),
                            None,
                            Some(&err),
                        )?;
                        failed += 1;
                    }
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

/// Pre-undo policy revalidation: both journaled paths must still resolve
/// (containment incl. grants, secret denial) to the journaled paths under the
/// current policy. Returns a refusal message and mutates nothing on failure.
fn undo_policy_refusal(
    path_policy: Option<&PathPolicy>,
    step: &FileBatchStepRecord,
) -> Option<String> {
    let policy = path_policy?;
    let src_access = match step.op_kind.as_str() {
        "move" | "rename" => Access::Write,
        _ => Access::Read,
    };
    match policy.resolve(&step.src_path, src_access) {
        Ok(resolved) if resolved == Path::new(&step.src_path) => {}
        Ok(resolved) => {
            return Some(format!(
                "Refused undo for '{}': source path changed since the batch ran ('{}' now resolves to '{}')",
                step.dst_path,
                step.src_path,
                resolved.display()
            ));
        }
        Err(err) => {
            return Some(format!(
                "Refused undo for '{}': source path is no longer allowed ({err})",
                step.dst_path
            ));
        }
    }
    match policy.resolve(&step.dst_path, Access::Write) {
        Ok(resolved) if resolved == Path::new(&step.dst_path) => {}
        Ok(resolved) => {
            return Some(format!(
                "Refused undo for '{}': destination path changed since the batch ran ('{}' now resolves to '{}')",
                step.dst_path,
                step.dst_path,
                resolved.display()
            ));
        }
        Err(err) => {
            return Some(format!(
                "Refused undo for '{}': destination path is no longer allowed ({err})",
                step.dst_path
            ));
        }
    }
    None
}

/// Inspect a batch journal (including after a crash & restart) and safely undo
/// untouched applied or interrupted `in_progress` steps while preserving any
/// externally edited files.
pub fn undo_batch(store: &MetadataStore, batch_id: &str) -> Result<BatchUndoReport> {
    undo_batch_with_policy(store, batch_id, None)
}

/// Undo with immediate pre-mutation policy revalidation of every journaled
/// path. A refused item is surfaced in skipped_conflicts, its journal status
/// is left unchanged with the refusal note, and no file is touched for it.
pub fn undo_batch_with_policy(
    store: &MetadataStore,
    batch_id: &str,
    path_policy: Option<&PathPolicy>,
) -> Result<BatchUndoReport> {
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
                    // An interrupted copy never committed applied: another
                    // app may have created the destination, so leave it
                    // untouched and explain why it remains. Surface its
                    // state explicitly: complete-by-content vs partial.
                    let dst_status = match sha256_file(dst) {
                        Ok(hash) if step.src_sha256.as_deref() == Some(hash.as_str()) => {
                            "destination exists and matches the journaled source hash (complete by content) but its destination hash was never journaled".to_string()
                        }
                        Ok(_) => "destination exists but its hash does not match the journaled source hash (partial or changed)".to_string(),
                        Err(err) => format!("destination exists but could not be hashed ({err})"),
                    };
                    let note = format!(
                        "Left '{}' untouched: copy was interrupted before confirmation, so ownership is unproven: {}.",
                        step.dst_path,
                        dst_status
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
            "failed" => {
                // A failed step may still have created its destination (e.g.
                // move fallback copied, then a later stage failed). Never
                // leave that orphan invisible: prove it by journaled hash
                // and revert below, or surface it as uncertain and refuse.
                let src = Path::new(&step.src_path);
                let dst = Path::new(&step.dst_path);
                let is_move = matches!(step.op_kind.as_str(), "move" | "rename");
                if !dst.exists() {
                    if is_move && !src.exists() {
                        let note = format!(
                            "Interrupted {} left no destination and no source for '{}'; surfaced for inspection, nothing to revert.",
                            step.op_kind, step.dst_path
                        );
                        uncertain_ownership.push(step.dst_path.clone());
                        record_undo(step.step_index, "uncertain_ownership", Some(&note))?;
                    }
                    continue;
                }
                match step.dst_sha256_after.as_deref().or(step.src_sha256.as_deref()) {
                    Some(expected) => Some(expected),
                    None => {
                        let note = format!(
                            "Left '{}' untouched: destination exists but no journaled hash proves ownership (partial/changed/unproven).",
                            step.dst_path
                        );
                        uncertain_ownership.push(step.dst_path.clone());
                        record_undo(step.step_index, "uncertain_ownership", Some(&note))?;
                        continue;
                    }
                }
            }
            _ => continue,
        };

        let src = Path::new(&step.src_path);
        let dst = Path::new(&step.dst_path);

        // Revalidate journaled paths against current policy immediately
        // before any mutation for this item; refusal touches nothing.
        if let Some(msg) = undo_policy_refusal(path_policy, step) {
            skipped_conflicts.push(msg.clone());
            record_undo(step.step_index, &step.status, Some(&msg))?;
            continue;
        }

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
            // Changed or unproven destination: refuse this item, never erase it.
            let note = match expected_dst_hash {
                Some(_) => format!(
                    "Preserved external edit at '{}' (hash changed after batch)",
                    step.dst_path
                ),
                None => format!(
                    "Preserved '{}': destination hash was never journaled, so ownership is unproven; left untouched",
                    step.dst_path
                ),
            };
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

const FILE_BATCH_DESCRIPTION: &str = "Copy, move, or rename one or more files safely with collision detection and a reversible undo receipt. Maximum 100 expanded operations per batch; larger requests are refused before approval or execution. Use on_collision='rename' to preserve existing files without overwriting.";

fn file_batch_parameters_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "operations": {
                "type": "array",
                "maxItems": MAX_BATCH_OPERATIONS,
                "description": "List of file operations to perform. Maximum 100 expanded operations per batch.",
                "items": {
                    "type": "object",
                    "properties": {
                        "op": { "type": "string", "enum": ["copy", "move", "rename"] },
                        "src": { "type": "string", "description": "Source file path." },
                        "dst": { "type": "string", "description": "Destination file or directory path." }
                    },
                    "required": ["op", "src", "dst"]
                }
            },
            "on_collision": {
                "type": "string",
                "enum": ["fail", "rename", "skip"],
                "description": "How to handle an existing destination file. Default 'fail' preserves existing files; 'rename' keeps both by adding a numeric suffix."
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
    cancel_check: Option<BatchCancelCheck>,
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
            cancel_check: None,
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

    /// Attach a cancellation predicate checked before every operation.
    /// When unset, execute_result falls back to a dispatcher-registered
    /// watch receiver named by the internal cancellation args key.
    pub fn with_cancel_check(mut self, cancel_check: Option<BatchCancelCheck>) -> Self {
        self.cancel_check = cancel_check;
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
                handle.take(&plan_key).ok_or_else(|| {
                    anyhow::anyhow!(
                        "file_batch refused: no approved staged plan exists for this invocation (preview failed, was blocked, or requires fresh approval)."
                    )
                })?
            }
            None => {
                let (ops, on_collision) = decode_batch_args(&args)?;
                plan_batch(&ops, self.path_policy.as_deref(), on_collision)?
            }
        };
        let store = self.store.clone();
        let session_id = self.effective_session_id();
        let path_policy = self.path_policy.clone();
        let cancel_check = self
            .cancel_check
            .clone()
            .or_else(|| batch_cancel_check_from_args(&args));
        let report = tokio::task::spawn_blocking(move || {
            execute_batch_guarded(
                &store,
                session_id,
                &preview,
                path_policy.as_deref(),
                cancel_check.as_ref(),
            )
        })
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
            exit_code: if report.failed > 0 {
                Some(1)
            } else {
                Some(0)
            },
            sources: Vec::new(),
            completion: None,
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

        // Later filesystem change removes the colliding destination file.
        fs::remove_file(root.join("archive/report.txt")).unwrap();

        // Interactive dispatch (with `Some(plans)`) MUST still refuse execution
        // without a fresh approved preview!
        let tool = FileBatchTool::new(store, Some(policy), Some(plans));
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
        let root = std::env::temp_dir().join(format!(
            "pivon_file_batch_safety_{}",
            uuid::Uuid::new_v4()
        ));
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

    #[test]
    fn over_cap_batch_rejected_before_preview_approval_and_execution() {
        let root =
            std::env::temp_dir().join(format!("pivon_t1_cap_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("inbox")).unwrap();
        fs::create_dir_all(root.join("sorted")).unwrap();
        let policy = PathPolicy::new(root.clone());
        let mut ops = Vec::new();
        for i in 0..101 {
            fs::write(root.join(format!("inbox/f{i}.txt")), format!("payload {i}")).unwrap();
            // Last op targets the existing directory itself, which expands to
            // sorted/f100.txt inside it: expansion still counts as one step,
            // so the expanded total is 101 planned steps.
            let dst = if i == 100 {
                "sorted".to_string()
            } else {
                format!("sorted/f{i}.txt")
            };
            ops.push(BatchOperationSpec {
                op: BatchOpKind::Copy,
                src: format!("inbox/f{i}.txt"),
                dst,
            });
        }

        // Exactly at the cap plans fine; 101 expanded operations refuse.
        assert!(plan_batch(&ops[..100], Some(&policy), CollisionPolicy::Fail).is_ok());
        let plan_err = plan_batch(&ops, Some(&policy), CollisionPolicy::Fail).unwrap_err();
        assert!(plan_err.to_string().contains("maximum of 100"), "{plan_err}");

        // Preview (the approval surface) is blocked and stages nothing, and
        // the limit is visible in the preview/schema contract.
        let args = json!({"operations": serde_json::to_value(&ops).unwrap()});
        let (preview_json, staged) = preview_file_batch_args(&args, Some(&policy));
        assert_eq!(preview_json.get("ok").and_then(Value::as_bool), Some(false));
        assert!(staged.is_none());
        assert!(preview_json["error"].as_str().unwrap().contains("100"));
        assert!(FILE_BATCH_DESCRIPTION.contains("100"));

        // Execution also refuses before any journal or filesystem side effect,
        // even for a hand-built preview that bypassed planning.
        let manual_steps: Vec<PlannedBatchStep> = (0..101)
            .map(|i| PlannedBatchStep {
                step_index: i,
                op: BatchOpKind::Copy,
                src_path: root.join(format!("inbox/f{i}.txt")),
                dst_path: root.join(format!("sorted/f{i}.txt")),
                renamed_from_collision: false,
                skipped_collision: false,
            })
            .collect();
        let manual = BatchPreview {
            steps: manual_steps,
            collisions_detected: Vec::new(),
        };
        let store = MetadataStore::open_in_memory().unwrap();
        let err = execute_batch_guarded(&store, None, &manual, Some(&policy), None).unwrap_err();
        assert!(err.to_string().contains("maximum of 100"), "{err}");
        assert!(store.list_file_batches(10).unwrap().is_empty());
        assert!(!root.join("sorted/f0.txt").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cancellation_after_first_item_stops_batch_and_journal_stays_consistent() {
        let root =
            std::env::temp_dir().join(format!("pivon_t1_cancel_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("inbox")).unwrap();
        fs::create_dir_all(root.join("archive")).unwrap();
        let policy = PathPolicy::new(root.clone());
        let db_path = root.join("pivon.db");
        let ops: Vec<BatchOperationSpec> = (0..3)
            .map(|i| {
                fs::write(root.join(format!("inbox/f{i}.txt")), format!("payload {i}")).unwrap();
                BatchOperationSpec {
                    op: BatchOpKind::Copy,
                    src: format!("inbox/f{i}.txt"),
                    dst: format!("archive/f{i}.txt"),
                }
            })
            .collect();

        // Cancel predicate: first pre-op check passes, later checks fire.
        let checks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let cancel: BatchCancelCheck = Arc::new({
            let checks = checks.clone();
            move || checks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0
        });

        let batch_id = {
            let store = MetadataStore::open(&db_path).unwrap();
            let preview = plan_batch(&ops, Some(&policy), CollisionPolicy::Fail).unwrap();
            let report =
                execute_batch_guarded(&store, None, &preview, Some(&policy), Some(&cancel))
                    .unwrap();
            assert_eq!(report.applied, 1);
            assert_eq!(report.failed, 0);
            assert_eq!(report.status, "in_progress");
            assert_eq!(report.steps[0].status, "applied");
            assert_eq!(report.steps[1].status, "pending");
            assert_eq!(report.steps[2].status, "pending");
            report.batch_id
        };
        assert!(root.join("archive/f0.txt").exists());
        assert!(!root.join("archive/f1.txt").exists());
        assert!(!root.join("archive/f2.txt").exists());

        // Restart recovery: journal is consistent and still interrupted, and
        // undo reverts only the one proven applied copy. Repeat is a no-op.
        let reopened = MetadataStore::open(&db_path).unwrap();
        let (run, steps) = reopened.get_file_batch(&batch_id).unwrap().unwrap();
        assert_eq!(run.status, "in_progress");
        assert_eq!(steps[0].status, "applied");
        let undo = undo_batch(&reopened, &batch_id).unwrap();
        assert_eq!(undo.reverted, 1);
        assert!(!root.join("archive/f0.txt").exists());
        assert!(root.join("inbox/f0.txt").exists());
        let undo2 = undo_batch(&reopened, &batch_id).unwrap();
        assert_eq!(undo2.reverted, 0);
        assert!(undo2.skipped_conflicts.is_empty());
        assert!(undo2.uncertain_ownership.is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn failed_step_destination_surfaced_and_changed_destination_refused_on_undo() {
        let root =
            std::env::temp_dir().join(format!("pivon_t1_failed_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("inbox")).unwrap();
        fs::create_dir_all(root.join("sorted")).unwrap();
        fs::write(root.join("sorted/a.txt"), "payload-a").unwrap();
        fs::write(root.join("inbox/b.txt"), "payload-b").unwrap();
        fs::write(root.join("sorted/b.txt"), "external-b").unwrap();

        let store = MetadataStore::open_in_memory().unwrap();
        let now = now_secs();
        let batch_id = "batch_t1_failed_orphans";
        let a_hash = sha256_file(&root.join("sorted/a.txt")).unwrap();
        let b_src_hash = sha256_file(&root.join("inbox/b.txt")).unwrap();
        store
            .create_file_batch(
                &FileBatchRunRecord {
                    batch_id: batch_id.to_string(),
                    session_id: None,
                    status: "in_progress".to_string(),
                    created_at: now,
                    updated_at: now,
                },
                &[
                    FileBatchStepRecord {
                        batch_id: batch_id.to_string(),
                        step_index: 0,
                        op_kind: "move".to_string(),
                        src_path: root.join("inbox/a.txt").display().to_string(),
                        dst_path: root.join("sorted/a.txt").display().to_string(),
                        status: "failed".to_string(),
                        src_sha256: Some(a_hash),
                        dst_sha256_after: None,
                        error: Some("simulated late failure".to_string()),
                        updated_at: now,
                    },
                    FileBatchStepRecord {
                        batch_id: batch_id.to_string(),
                        step_index: 1,
                        op_kind: "copy".to_string(),
                        src_path: root.join("inbox/b.txt").display().to_string(),
                        dst_path: root.join("sorted/b.txt").display().to_string(),
                        status: "failed".to_string(),
                        src_sha256: Some(b_src_hash),
                        dst_sha256_after: None,
                        error: Some("simulated late failure".to_string()),
                        updated_at: now,
                    },
                ],
            )
            .unwrap();

        // Proven failed destination (hash matches journal) reverts; the
        // changed destination is surfaced as preserved and never erased.
        let undo = undo_batch(&store, batch_id).unwrap();
        assert_eq!(undo.reverted, 1);
        assert!(undo.uncertain_ownership.is_empty());
        assert_eq!(undo.preserved_external_edits.len(), 1);
        assert!(undo.preserved_external_edits[0].ends_with("sorted/b.txt"));
        assert_eq!(
            fs::read_to_string(root.join("inbox/a.txt")).unwrap(),
            "payload-a"
        );
        assert_eq!(
            fs::read_to_string(root.join("sorted/b.txt")).unwrap(),
            "external-b"
        );
        let undo2 = undo_batch(&store, batch_id).unwrap();
        assert_eq!(undo2.reverted, 0);
        assert_eq!(undo2.preserved_external_edits, undo.preserved_external_edits);

        // Changed destination on a completed move: refuse, preserve bytes,
        // and repeat undo reports the same refusal idempotently.
        let policy = PathPolicy::new(root.clone());
        fs::write(root.join("inbox/c.txt"), "payload-c").unwrap();
        let ops = vec![BatchOperationSpec {
            op: BatchOpKind::Move,
            src: "inbox/c.txt".into(),
            dst: "sorted/c.txt".into(),
        }];
        let preview = plan_batch(&ops, Some(&policy), CollisionPolicy::Fail).unwrap();
        let report = execute_batch(&store, None, &preview).unwrap();
        assert_eq!(report.applied, 1);
        fs::write(root.join("sorted/c.txt"), "USER EDIT C").unwrap();
        let undo3 = undo_batch(&store, &report.batch_id).unwrap();
        assert_eq!(undo3.reverted, 0);
        assert_eq!(undo3.preserved_external_edits.len(), 1);
        assert_eq!(
            fs::read_to_string(root.join("sorted/c.txt")).unwrap(),
            "USER EDIT C"
        );
        assert!(!root.join("inbox/c.txt").exists());
        let undo4 = undo_batch(&store, &report.batch_id).unwrap();
        assert_eq!(undo4.reverted, 0);
        assert_eq!(undo4.preserved_external_edits, undo3.preserved_external_edits);
        assert_eq!(
            fs::read_to_string(root.join("sorted/c.txt")).unwrap(),
            "USER EDIT C"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn interrupted_copy_destination_status_surfaced_explicitly_on_recovery_undo() {
        let root =
            std::env::temp_dir().join(format!("pivon_t1_inprog_{}", uuid::Uuid::new_v4()));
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

        // Restart recovery: destination exists and is complete by content,
        // but its destination hash was never journaled, so undo surfaces it
        // as uncertain and leaves it untouched (never promise rollback).
        let reopened = MetadataStore::open(&db_path).unwrap();
        let undo = undo_batch(&reopened, &batch_id).unwrap();
        assert_eq!(undo.reverted, 0);
        assert_eq!(undo.uncertain_ownership.len(), 1);
        assert!(root.join("archive/doc.txt").exists());
        let (_, steps) = reopened.get_file_batch(&batch_id).unwrap().unwrap();
        assert_eq!(steps[0].status, "uncertain_ownership");
        let note = steps[0].error.as_deref().unwrap_or_default();
        assert!(note.contains("complete by content"), "{note}");
        assert!(note.contains("never journaled"), "{note}");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn policy_revalidation_refuses_stale_execution_and_undo_paths() {
        let root =
            std::env::temp_dir().join(format!("pivon_t1_policy_{}", uuid::Uuid::new_v4()));
        let other =
            std::env::temp_dir().join(format!("pivon_t1_other_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("inbox")).unwrap();
        fs::create_dir_all(root.join("archive")).unwrap();
        fs::create_dir_all(&other).unwrap();
        let policy = PathPolicy::new(root.clone());
        let other_policy = PathPolicy::new(other.clone());
        let store = MetadataStore::open_in_memory().unwrap();

        // Execution under a policy that no longer contains the approved
        // paths fails the step without touching any file.
        fs::write(root.join("inbox/a.txt"), "alpha").unwrap();
        let ops = vec![BatchOperationSpec {
            op: BatchOpKind::Copy,
            src: "inbox/a.txt".into(),
            dst: "archive/a.txt".into(),
        }];
        let preview = plan_batch(&ops, Some(&policy), CollisionPolicy::Fail).unwrap();
        let report =
            execute_batch_guarded(&store, None, &preview, Some(&other_policy), None).unwrap();
        assert_eq!(report.applied, 0);
        assert_eq!(report.failed, 1);
        assert!(report.steps[0].error.as_deref().unwrap_or_default().contains("no longer allowed"));
        assert!(!root.join("archive/a.txt").exists());
        assert!(root.join("inbox/a.txt").exists());

        // Undo under the wrong policy refuses the item and touches nothing;
        // undo under the original policy reverts the proven move.
        fs::write(root.join("inbox/b.txt"), "bravo").unwrap();
        let ops = vec![BatchOperationSpec {
            op: BatchOpKind::Move,
            src: "inbox/b.txt".into(),
            dst: "archive/b.txt".into(),
        }];
        let preview = plan_batch(&ops, Some(&policy), CollisionPolicy::Fail).unwrap();
        let report =
            execute_batch_guarded(&store, None, &preview, Some(&policy), None).unwrap();
        assert_eq!(report.applied, 1);
        let refused = undo_batch_with_policy(&store, &report.batch_id, Some(&other_policy)).unwrap();
        assert_eq!(refused.reverted, 0);
        assert_eq!(refused.skipped_conflicts.len(), 1);
        assert!(refused.skipped_conflicts[0].contains("Refused undo"));
        assert!(root.join("archive/b.txt").exists());
        assert!(!root.join("inbox/b.txt").exists());

        let undone = undo_batch_with_policy(&store, &report.batch_id, Some(&policy)).unwrap();
        assert_eq!(undone.reverted, 1);
        assert_eq!(fs::read_to_string(root.join("inbox/b.txt")).unwrap(), "bravo");

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&other);
    }
}
