//! Attachments for frontends: import files into the store, report what the
//! chat model accepts, check that a draft fits, and keep the store tidy.

use anyhow::{Context, Result};
use pivon_core::attachments::{self, InputModalities, MediaKind, MessageAttachment};
use pivon_core::config::PivonConfig;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Imported files not sent yet. Store cleanup never removes them, so a
/// session deleted while a draft holds an attachment cannot take it away.
fn drafts() -> &'static Mutex<HashSet<String>> {
    static DRAFTS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    DRAFTS.get_or_init(Default::default)
}

fn store() -> PathBuf {
    attachments::store_dir(&crate::settings::get_config())
}

fn remember_draft(attachment: &MessageAttachment) {
    if let Ok(mut drafts) = drafts().lock() {
        drafts.insert(attachment.id.clone());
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

/// The attachments in a draft the model cannot read, by kind label.
pub fn unreadable_kinds(config: &PivonConfig, draft: &[MessageAttachment]) -> Vec<&'static str> {
    let modalities = input_modalities(config);
    let mut kinds: Vec<&'static str> = draft
        .iter()
        .filter(|attachment| !modalities.accepts(attachment.kind))
        .map(|attachment| attachment.kind.label())
        .collect();
    kinds.dedup();
    kinds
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
            drafts.remove(&attachment.id);
        }
    }
}

/// Remove stored files no message or draft references. Run after deleting
/// conversations and after a restore.
pub(crate) fn remove_unreferenced(store_db: &pivon_memory::MetadataStore) -> Result<usize> {
    let mut referenced = store_db.referenced_attachment_ids()?;
    if let Ok(drafts) = drafts().lock() {
        referenced.extend(drafts.iter().cloned());
    }
    attachments::remove_unreferenced(&store(), &referenced)
}

/// The folder beside a backup file that holds its attachment files.
pub fn backup_folder(backup: &Path) -> PathBuf {
    let mut name = backup.file_name().unwrap_or_default().to_os_string();
    name.push(".attachments");
    backup.with_file_name(name)
}

/// Copy every referenced attachment into the backup's folder (same layout
/// as the store). Returns how many files were copied.
pub(crate) fn copy_into_backup(
    store_db: &pivon_memory::MetadataStore,
    backup: &Path,
) -> Result<usize> {
    let ids = store_db.referenced_attachment_ids()?;
    if ids.is_empty() {
        return Ok(0);
    }
    let source = store();
    let target = backup_folder(backup);
    let mut copied = 0;
    for id in ids {
        let Ok(from) = attachments::path_for(&source, &id) else {
            continue;
        };
        if !from.is_file() {
            tracing::warn!("Attachment {id} is referenced but missing; not in the backup");
            continue;
        }
        let to = attachments::path_for(&target, &id)?;
        std::fs::create_dir_all(to.parent().context("attachment path has no folder")?)?;
        std::fs::copy(&from, &to)
            .with_context(|| format!("failed to copy attachment to {}", to.display()))?;
        copied += 1;
    }
    Ok(copied)
}

/// Bring back attachment files saved beside a restored backup. Each file
/// must still hash to its name; others are skipped.
pub(crate) fn restore_from_backup(backup: &Path) -> Result<usize> {
    use sha2::{Digest, Sha256};
    let folder = backup_folder(backup);
    let Ok(shards) = std::fs::read_dir(&folder) else {
        return Ok(0);
    };
    let target = store();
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
