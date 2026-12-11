//! Attachments for frontends: import files into the store, report what the
//! chat model accepts, check that a draft fits, and keep the store tidy.

use anyhow::Result;
use pivon_core::attachments::{self, InputModalities, MessageAttachment};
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
