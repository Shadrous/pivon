//! Attachments for frontends: import files into the store, report what the
//! chat model accepts, check that a draft fits, and keep the store tidy.

use anyhow::{Context, Result};
use pivon_core::attachments::{self, InputModalities, MediaKind, MessageAttachment};
use pivon_core::config::PivonConfig;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Reference-counted imported files not yet persisted to a durable message.
/// Store cleanup never removes them while count > 0, so a session deleted
/// while a draft holds an attachment cannot take it away, and the same file
/// appearing in multiple drafts releases cleanly.
fn drafts() -> &'static Mutex<HashMap<String, usize>> {
    static DRAFTS: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();
    DRAFTS.get_or_init(Default::default)
}

fn store() -> PathBuf {
    if let Some(coordinator) = crate::state::api_state().runtime_coordinator.get() {
        return coordinator
            .services()
            .config()
            .resolve_data_dir()
            .join("attachments");
    }
    attachments::store_dir(&crate::settings::get_config())
}

fn remember_draft(attachment: &MessageAttachment) {
    if let Ok(mut drafts) = drafts().lock() {
        *drafts.entry(attachment.id.clone()).or_insert(0) += 1;
    }
}

/// Decrement draft ownership for `id` (on rejection, chip removal, or failed
/// send before persistence) and sweep unreferenced files when a runtime store
/// is already initialized.
pub fn release_draft(id: &str) {
    release_drafts(std::slice::from_ref(&id.to_owned()));
}

/// Decrement draft ownership for a batch of attachment IDs and sweep
/// unreferenced files when a runtime store is already initialized.
pub fn release_drafts(ids: &[String]) {
    if ids.is_empty() {
        return;
    }
    let mut dropped_any = false;
    if let Ok(mut drafts) = drafts().lock() {
        for id in ids {
            if let Some(count) = drafts.get_mut(id) {
                if *count <= 1 {
                    drafts.remove(id);
                    dropped_any = true;
                } else {
                    *count -= 1;
                }
            }
        }
    }
    if dropped_any {
        if let Some(coordinator) = crate::state::api_state().runtime_coordinator.get() {
            let runtime = coordinator.services();
            let store_db = runtime.metadata_store();
            let data_root = runtime.config().resolve_data_dir();
            let _ = remove_unreferenced_in(&store_db, &data_root);
        }
    }
}

/// Store a file the user picked or dropped.
pub fn import_file(path: &Path) -> Result<MessageAttachment> {
    let attachment = attachments::import_file(&store(), path)?;
    remember_draft(&attachment);
    Ok(attachment)
}

/// Store pasted bytes (an image from the clipboard, say) under `name`.
pub fn import_bytes(name: &str, bytes: &[u8]) -> Result<MessageAttachment> {
    let attachment = attachments::import(&store(), name, bytes)?;
    remember_draft(&attachment);
    Ok(attachment)
}

/// What the configured chat model reads besides text.
pub fn input_modalities(config: &PivonConfig) -> InputModalities {
    attachments::model_input(config).modalities
}

/// File extensions the picker offers for `modalities`.
pub fn picker_extensions(modalities: InputModalities) -> Vec<&'static str> {
    let mut extensions = Vec::new();
    if modalities.image {
        extensions.extend(["png", "jpg", "jpeg", "gif", "webp"]);
    }
    if modalities.audio {
        extensions.extend(["wav", "mp3", "flac", "ogg", "m4a"]);
    }
    if modalities.video {
        extensions.extend(["mp4", "mov", "webm"]);
    }
    extensions
}

/// The attachments in a draft that `modalities` cannot read, by unique kind
/// label in encounter order.
pub fn unreadable_kinds_for_modalities(
    modalities: InputModalities,
    draft: &[MessageAttachment],
) -> Vec<&'static str> {
    let mut seen = HashSet::new();
    let mut kinds = Vec::new();
    for attachment in draft {
        if !modalities.accepts(attachment.kind) {
            let label = attachment.kind.label();
            if seen.insert(label) {
                kinds.push(label);
            }
        }
    }
    kinds
}

/// The attachments in a draft the configured chat model cannot read, by unique
/// kind label in encounter order.
pub fn unreadable_kinds(config: &PivonConfig, draft: &[MessageAttachment]) -> Vec<&'static str> {
    unreadable_kinds_for_modalities(input_modalities(config), draft)
}

/// Refuse a message whose attachments cannot fit in one request, before
/// anything is stored. `fixed_tokens` is what the request needs besides the
/// message: system prompt, tool schemas and the answer's reserve.
pub fn check_fits(
    config: &PivonConfig,
    draft: &[MessageAttachment],
    message_tokens: usize,
    fixed_tokens: usize,
) -> Result<()> {
    let input = attachments::model_input(config);
    let media: usize = draft
        .iter()
        .filter(|attachment| input.accepts(attachment.kind))
        .map(|attachment| input.attachment_tokens(attachment))
        .sum();
    if media == 0 {
        return Ok(());
    }
    let room = config
        .context_length
        .saturating_sub(fixed_tokens)
        .saturating_sub(message_tokens);
    if media > room {
        anyhow::bail!(
            "The attachments need about {media} tokens, but only about {room} fit in this model's {}-token context. Remove some, use a smaller image or a shorter clip, or raise the context length in settings.",
            config.context_length
        );
    }
    Ok(())
}

/// Sent attachments are referenced from their message now.
pub(crate) fn mark_sent(draft: &[MessageAttachment]) {
    if let Ok(mut drafts) = drafts().lock() {
        for attachment in draft {
            if let Some(count) = drafts.get_mut(&attachment.id) {
                if *count <= 1 {
                    drafts.remove(&attachment.id);
                } else {
                    *count -= 1;
                }
            }
        }
    }
}

/// Remove stored files no message or draft references under `data_root/attachments`.
pub(crate) fn remove_unreferenced_in(
    store_db: &pivon_memory::MetadataStore,
    data_root: &Path,
) -> Result<usize> {
    let mut referenced = store_db.referenced_attachment_ids()?;
    if let Ok(drafts) = drafts().lock() {
        referenced.extend(drafts.keys().cloned());
    }
    attachments::remove_unreferenced(&data_root.join("attachments"), &referenced)
}

/// Remove stored files no message or draft references in the active profile.
/// Run after deleting conversations and after a restore.
pub(crate) fn remove_unreferenced(store_db: &pivon_memory::MetadataStore) -> Result<usize> {
    let mut referenced = store_db.referenced_attachment_ids()?;
    if let Ok(drafts) = drafts().lock() {
        referenced.extend(drafts.keys().cloned());
    }
    attachments::remove_unreferenced(&store(), &referenced)
}

/// The folder beside a backup file that holds its attachment files.
pub fn backup_folder(backup: &Path) -> PathBuf {
    let mut name = backup.file_name().unwrap_or_default().to_os_string();
    name.push(".attachments");
    backup.with_file_name(name)
}

/// Summary of attachment files copied into a backup sidecar folder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackupAttachmentReport {
    pub copied: usize,
    pub missing_ids: Vec<String>,
}

/// Staged attachment sidecar ready to be published atomically alongside its backup JSON.
pub(crate) struct StagedBackupAttachments {
    stage_dir: Option<PathBuf>,
    target_dir: PathBuf,
    report: BackupAttachmentReport,
}

impl Drop for StagedBackupAttachments {
    fn drop(&mut self) {
        if let Some(stage) = &self.stage_dir {
            let _ = std::fs::remove_dir_all(stage);
        }
    }
}

impl StagedBackupAttachments {
    /// Publish the staged backup JSON (`temp_json` -> `target_json`) and the
    /// staged attachment sidecar together. If publishing the JSON fails, any
    /// previous attachment sidecar at `target_dir` is restored so the prior
    /// backup JSON and sidecar remain intact together.
    pub(crate) fn publish_with_json(
        mut self,
        temp_json: &Path,
        target_json: &Path,
    ) -> Result<BackupAttachmentReport> {
        let mut prev_name = self
            .target_dir
            .file_name()
            .unwrap_or_default()
            .to_os_string();
        prev_name.push(format!(".previous-{}", std::process::id()));
        let prev_dir = self.target_dir.with_file_name(prev_name);
        let _ = std::fs::remove_dir_all(&prev_dir);

        let moved_previous = if self.target_dir.exists() {
            std::fs::rename(&self.target_dir, &prev_dir).with_context(|| {
                format!(
                    "failed to preserve existing attachment backup folder {}",
                    self.target_dir.display()
                )
            })?;
            true
        } else {
            false
        };

        let mut moved_stage = false;
        if let Some(stage) = self.stage_dir.take() {
            if let Err(err) = std::fs::rename(&stage, &self.target_dir) {
                let _ = std::fs::remove_dir_all(&stage);
                if moved_previous {
                    let _ = std::fs::rename(&prev_dir, &self.target_dir);
                }
                return Err(err).with_context(|| {
                    format!(
                        "failed to publish staged attachment backup folder to {}",
                        self.target_dir.display()
                    )
                });
            }
            moved_stage = true;
        }

        if let Err(err) = std::fs::rename(temp_json, target_json) {
            let _ = std::fs::remove_file(temp_json);
            if moved_stage {
                let _ = std::fs::remove_dir_all(&self.target_dir);
            }
            if moved_previous {
                let _ = std::fs::rename(&prev_dir, &self.target_dir);
            }
            return Err(err).with_context(|| {
                format!("Failed to publish backup JSON to {}", target_json.display())
            });
        }

        if moved_previous {
            let _ = std::fs::remove_dir_all(&prev_dir);
        }
        Ok(std::mem::take(&mut self.report))
    }
}

/// Stage every attachment referenced by `ids` from `source_dir` into a
/// temporary folder beside `backup`. Cleaned up automatically on error.
pub(crate) fn stage_ids_for_backup(
    ids: &HashSet<String>,
    source_dir: &Path,
    backup: &Path,
) -> Result<StagedBackupAttachments> {
    let target = backup_folder(backup);
    if ids.is_empty() {
        return Ok(StagedBackupAttachments {
            stage_dir: None,
            target_dir: target,
            report: BackupAttachmentReport::default(),
        });
    }
    let mut stage_name = target.file_name().unwrap_or_default().to_os_string();
    stage_name.push(format!(".staging-{}", std::process::id()));
    let stage = target.with_file_name(stage_name);
    let _ = std::fs::remove_dir_all(&stage);

    let mut report = BackupAttachmentReport::default();
    let copy_result: Result<()> = (|| {
        for id in ids {
            let Ok(from) = attachments::path_for(source_dir, id) else {
                report.missing_ids.push(id.clone());
                continue;
            };
            if !from.is_file() {
                tracing::warn!("Attachment {id} is referenced but missing; not in the backup");
                report.missing_ids.push(id.clone());
                continue;
            }
            let to = attachments::path_for(&stage, id)?;
            std::fs::create_dir_all(to.parent().context("attachment path has no folder")?)?;
            std::fs::copy(&from, &to)
                .with_context(|| format!("failed to copy attachment to {}", to.display()))?;
            report.copied += 1;
        }
        Ok(())
    })();

    if let Err(err) = copy_result {
        let _ = std::fs::remove_dir_all(&stage);
        return Err(err);
    }

    report.missing_ids.sort();
    let stage_dir = if report.copied > 0 {
        Some(stage)
    } else {
        let _ = std::fs::remove_dir_all(&stage);
        None
    };
    Ok(StagedBackupAttachments {
        stage_dir,
        target_dir: target,
        report,
    })
}

/// Bring back attachment files saved beside a restored backup into `data_root/attachments`.
/// Each file must still hash to its name; others are skipped.
pub(crate) fn restore_from_backup_into(backup: &Path, data_root: &Path) -> Result<usize> {
    use sha2::{Digest, Sha256};
    let folder = backup_folder(backup);
    let Ok(shards) = std::fs::read_dir(&folder) else {
        return Ok(0);
    };
    let target = data_root.join("attachments");
    let mut restored = 0;
    for shard in shards.flatten() {
        let Ok(files) = std::fs::read_dir(shard.path()) else {
            continue;
        };
        for file in files.flatten() {
            let id = file.file_name().to_string_lossy().into_owned();
            let Ok(to) = attachments::path_for(&target, &id) else {
                continue;
            };
            let Ok(bytes) = std::fs::read(file.path()) else {
                continue;
            };
            if format!("{:x}", Sha256::digest(&bytes)) != id
                || bytes.len() as u64 > MediaKind::Video.max_bytes()
            {
                tracing::warn!("Skipped a backup attachment whose contents do not match its name");
                continue;
            }
            if !to.is_file() {
                std::fs::create_dir_all(to.parent().context("attachment path has no folder")?)?;
                std::fs::write(&to, &bytes)?;
            }
            restored += 1;
        }
    }
    Ok(restored)
}
