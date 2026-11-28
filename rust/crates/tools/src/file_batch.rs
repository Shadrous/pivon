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
use crate::{Tool, ToolCapability};
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use pivon_memory::{FileBatchRunRecord, FileBatchStepRecord, MetadataStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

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
    pub skipped_conflicts: Vec<String>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn sha256_file(path: &Path) -> Result<String> {
    let bytes =
        fs::read(path).with_context(|| format!("failed to read '{}' for hashing", path.display()))?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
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
    let bytes = fs::read(src)?;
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
    std::io::Write::write_all(&mut out, &bytes)?;
    out.sync_all()?;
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

/// Execute a validated batch plan while durably recording progress in SQLite
/// before and after every single filesystem step.
pub fn execute_batch(
    store: &MetadataStore,
    session_id: Option<String>,
    preview: &BatchPreview,
    stop_after_applied: Option<usize>,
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
    let mut interrupted = false;

    for step in &preview.steps {
        if step.skipped_collision {
            skipped_collisions += 1;
            continue;
        }
        if stop_after_applied.is_some_and(|limit| applied >= limit) {
            // Simulate a sudden crash mid-batch without writing a final receipt.
            interrupted = true;
            break;
        }

        let src_hash = sha256_file(&step.src_path)?;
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
                let dst_hash = sha256_file(&step.dst_path)?;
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
    let pending = loaded_steps.iter().filter(|s| s.status == "pending").count();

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
/// untouched applied steps while preserving any externally edited files.
pub fn undo_batch(store: &MetadataStore, batch_id: &str) -> Result<BatchUndoReport> {
    let Some((_run, steps)) = store.get_file_batch(batch_id)? else {
        bail!("No file batch found with id '{batch_id}'");
    };

    let prior_applied = steps.iter().filter(|s| s.status == "applied").count();
    let prior_unexecuted = steps.iter().filter(|s| s.status == "pending").count();
    let mut reverted = 0usize;
    let mut preserved_external_edits = Vec::new();
    let mut skipped_conflicts = Vec::new();

    for step in steps.iter().rev() {
        if step.status != "applied" {
            continue;
        }
        let src = Path::new(&step.src_path);
        let dst = Path::new(&step.dst_path);

        if !dst.exists() {
            let msg = format!("'{}' no longer exists at destination", step.dst_path);
            skipped_conflicts.push(msg.clone());
            store.update_file_batch_step(
                batch_id,
                step.step_index,
                "applied",
                None,
                None,
                Some(&msg),
            )?;
            continue;
        }

        let current_hash = sha256_file(dst)?;
        if step.dst_sha256_after.as_deref() != Some(current_hash.as_str()) {
            // File was modified externally after our batch ran — preserve it!
            let note = format!(
                "Preserved external edit at '{}' (hash changed after batch)",
                step.dst_path
            );
            preserved_external_edits.push(step.dst_path.clone());
            store.update_file_batch_step(
                batch_id,
                step.step_index,
                "preserved_external_edit",
                None,
                None,
                Some(&note),
            )?;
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
                    store.update_file_batch_step(
                        batch_id,
                        step.step_index,
                        "applied",
                        None,
                        None,
                        Some(&msg),
                    )?;
                    continue;
                }
                move_no_clobber(dst, src)?;
                store.update_file_batch_step(
                    batch_id,
                    step.step_index,
                    "reverted",
                    None,
                    None,
                    None,
                )?;
                reverted += 1;
            }
            "copy" => {
                fs::remove_file(dst)?;
                store.update_file_batch_step(
                    batch_id,
                    step.step_index,
                    "reverted",
                    None,
                    None,
                    None,
                )?;
                reverted += 1;
            }
            other => {
                skipped_conflicts.push(format!("Unknown op_kind '{other}'"));
            }
        }
    }

    let final_status = if preserved_external_edits.is_empty() && skipped_conflicts.is_empty() {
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
        skipped_conflicts,
    })
}

/// Pure OpenAI-compatible schema for `file_batch` (used by GUI schema inspection).
pub fn file_batch_tool_schema() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "file_batch",
            "description": FILE_BATCH_DESCRIPTION,
            "parameters": file_batch_parameters_schema()
        }
    })
}

const FILE_BATCH_DESCRIPTION: &str = "Copy, move, or rename one or more files safely with collision detection and a reversible undo receipt. Use on_collision='rename' to preserve existing files without overwriting.";

fn file_batch_parameters_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "operations": {
                "type": "array",
                "description": "List of file operations to perform.",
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
}

impl FileBatchTool {
    pub fn new(store: MetadataStore, path_policy: Option<Arc<PathPolicy>>) -> Self {
        Self { store, path_policy }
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
        let ops: Vec<BatchOperationSpec> = serde_json::from_value(
            args.get("operations")
                .cloned()
                .context("file_batch requires an 'operations' array")?,
        )
        .context("invalid 'operations' entries for file_batch")?;
        if ops.is_empty() {
            bail!("file_batch 'operations' must not be empty");
        }
        Ok(true)
    }

    async fn execute(&self, args: Value) -> Result<String> {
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

        let preview = plan_batch(&ops, self.path_policy.as_deref(), on_collision)?;
        let report = execute_batch(&self.store, None, &preview, None)?;

        let mut lines = vec![format!(
            "Batch {} ({}): {} applied, {} skipped, {} failed.",
            report.batch_id, report.status, report.applied, report.skipped_collisions, report.failed
        )];
        for step in &report.steps {
            lines.push(format!(
                "- [{}] {} {} -> {}",
                step.status, step.op_kind, step.src_path, step.dst_path
            ));
        }
        Ok(lines.join("\n"))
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
        let root = std::env::temp_dir().join(format!(
            "pivon_m1b_crash_recovery_{}",
            uuid::Uuid::new_v4()
        ));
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
            let report = execute_batch(&store, Some("s1".into()), &preview, Some(2)).unwrap();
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
        let root = std::env::temp_dir().join(format!(
            "pivon_m1b_toctou_{}",
            uuid::Uuid::new_v4()
        ));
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
        let report = execute_batch(&store, None, &preview, None).unwrap();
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
        let root = std::env::temp_dir().join(format!(
            "pivon_m1b_rename_{}",
            uuid::Uuid::new_v4()
        ));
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
        let report = execute_batch(&store, None, &preview, None).unwrap();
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
}
