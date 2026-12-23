//! Files the user attaches to a message (images, audio, video).
//!
//! - [`MessageAttachment`] is the stored reference: a content hash, the
//!   original name, the media type and what the header says about size and
//!   length. Messages keep only references; the bytes live once under
//!   `<data_dir>/attachments/` (content-addressed, so the same file attached
//!   twice is stored once).
//! - [`ModelInput`] (in `input`) is what the loaded model accepts and what an
//!   attachment costs it in context tokens, read from the model's own files.
//! - Outgoing requests carry the bytes as content parts only when the model
//!   accepts that kind; otherwise a text placeholder (`[image: name]`).

pub(crate) mod input;
mod media;

pub use input::{
    confirm_server_modalities, model_input, InputModalities, MediaProfile, ModelInput,
};

use anyhow::{Context, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// What kind of media an attachment holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaKind {
    Image,
    Audio,
    Video,
}

impl MediaKind {
    pub fn label(self) -> &'static str {
        match self {
            MediaKind::Image => "image",
            MediaKind::Audio => "audio",
            MediaKind::Video => "video",
        }
    }

    /// Largest file accepted for this kind. Bigger files are refused before
    /// they are stored; the context check decides the rest.
    pub fn max_bytes(self) -> u64 {
        match self {
            MediaKind::Image => 20 * 1024 * 1024,
            MediaKind::Audio => 25 * 1024 * 1024,
            MediaKind::Video => 50 * 1024 * 1024,
        }
    }
}

/// A stored attachment, referenced from its message row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageAttachment {
    /// SHA-256 of the contents, lowercase hex; also the file name in the
    /// store.
    pub id: String,
    /// Original file name, for display and exports only.
    pub name: String,
    pub mime: String,
    pub kind: MediaKind,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

impl MessageAttachment {
    /// What a model that cannot read this attachment sees instead.
    pub fn placeholder(&self) -> String {
        format!("[{}: {}]", self.kind.label(), self.name)
    }

    /// Parse the JSON list stored on a message row; an unreadable list is
    /// treated as none.
    pub fn list_from_json(json: Option<&str>) -> Vec<MessageAttachment> {
        json.and_then(|json| serde_json::from_str(json).ok())
            .unwrap_or_default()
    }

    /// The JSON stored on a message row, or `None` for no attachments.
    pub fn list_to_json(list: &[MessageAttachment]) -> Option<String> {
        (!list.is_empty()).then(|| serde_json::to_string(list).unwrap_or_default())
    }
}

/// The folder that holds attachment files.
pub fn store_dir(config: &crate::config::PivonConfig) -> PathBuf {
    config.resolve_data_dir().join("attachments")
}

/// Media type and kind from the file's first bytes, then its extension for
/// formats without a reliable signature. `None` for anything else.
pub fn sniff(bytes: &[u8], name: &str) -> Option<(MediaKind, &'static str)> {
    let starts = |prefix: &[u8]| bytes.starts_with(prefix);
    let at = |offset: usize, tag: &[u8]| bytes.get(offset..offset + tag.len()) == Some(tag);
    let by_magic = if starts(b"\x89PNG\r\n\x1a\n") {
        Some((MediaKind::Image, "image/png"))
    } else if starts(b"\xff\xd8\xff") {
        Some((MediaKind::Image, "image/jpeg"))
    } else if starts(b"GIF87a") || starts(b"GIF89a") {
        Some((MediaKind::Image, "image/gif"))
    } else if starts(b"RIFF") && at(8, b"WEBP") {
        Some((MediaKind::Image, "image/webp"))
    } else if starts(b"RIFF") && at(8, b"WAVE") {
        Some((MediaKind::Audio, "audio/wav"))
    } else if starts(b"fLaC") {
        Some((MediaKind::Audio, "audio/flac"))
    } else if starts(b"OggS") {
        Some((MediaKind::Audio, "audio/ogg"))
    } else if starts(b"ID3") || (bytes.len() > 1 && bytes[0] == 0xff && bytes[1] & 0xe0 == 0xe0) {
        Some((MediaKind::Audio, "audio/mpeg"))
    } else if at(4, b"ftyp") {
        let brand = bytes.get(8..12).unwrap_or_default();
        match brand {
            b"heic" | b"heix" | b"hevc" | b"mif1" | b"msf1" => {
                Some((MediaKind::Image, "image/heic"))
            }
            b"avif" | b"avis" => Some((MediaKind::Image, "image/avif")),
            b"M4A " | b"M4B " => Some((MediaKind::Audio, "audio/mp4")),
            b"qt  " => Some((MediaKind::Video, "video/quicktime")),
            b"isom" | b"iso2" | b"mp41" | b"mp42" | b"avc1" | b"dash" | b"M4V " | b"3gp4"
            | b"3gp5" => Some((MediaKind::Video, "video/mp4")),
            _ => None,
        }
    } else if starts(b"\x1a\x45\xdf\xa3") {
        Some((MediaKind::Video, "video/webm"))
    } else {
        None
    };
    by_magic.or_else(|| {
        let extension = Path::new(name)
            .extension()?
            .to_string_lossy()
            .to_ascii_lowercase();
        match extension.as_str() {
            "mp3" => Some((MediaKind::Audio, "audio/mpeg")),
            "m4a" => Some((MediaKind::Audio, "audio/mp4")),
            _ => None,
        }
    })
}

/// Store `bytes` (named `name`) and return its reference. Refuses files
/// that are not a supported image, audio or video type, or too large.
pub fn import(dir: &Path, name: &str, bytes: &[u8]) -> Result<MessageAttachment> {
    let display_name = Path::new(name)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "attachment".to_string());
    let Some((kind, mime)) = sniff(bytes, &display_name) else {
        anyhow::bail!("{display_name} is not an image, audio or video file Pivon can attach.");
    };
    let size = bytes.len() as u64;
    if size > kind.max_bytes() {
        anyhow::bail!(
            "{display_name} is {} MB; {} attachments can be at most {} MB.",
            size.div_ceil(1024 * 1024),
            kind.label(),
            kind.max_bytes() / (1024 * 1024)
        );
    }
    let id = format!("{:x}", Sha256::digest(bytes));
    let path = path_for(dir, &id)?;
    if !path.is_file() {
        let parent = path.parent().context("attachment path has no folder")?;
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
        let staging = parent.join(format!(".{id}.{}", uuid::Uuid::new_v4()));
        std::fs::write(&staging, bytes)
            .with_context(|| format!("failed to write {}", staging.display()))?;
        std::fs::rename(&staging, &path).inspect_err(|_| {
            let _ = std::fs::remove_file(&staging);
        })?;
    }
    let facts = media::inspect(kind, mime, bytes);
    Ok(MessageAttachment {
        id,
        name: display_name,
        mime: mime.to_string(),
        kind,
        bytes: size,
        width: facts.width,
        height: facts.height,
        duration_ms: facts.duration_ms,
    })
}

/// Store a file from disk; see [`import`].
pub fn import_file(dir: &Path, path: &Path) -> Result<MessageAttachment> {
    let size = std::fs::metadata(path)
        .with_context(|| format!("cannot read {}", path.display()))?
        .len();
    if size > MediaKind::Video.max_bytes() {
        anyhow::bail!(
            "{} is {} MB, larger than any attachment Pivon accepts.",
            path.display(),
            size.div_ceil(1024 * 1024)
        );
    }
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    import(dir, &path.to_string_lossy(), &bytes)
}

/// Where the file with content hash `id` lives. Refuses anything that is not
/// a SHA-256 hex digest, so an id read from storage can never name a path
/// outside the store.
pub fn path_for(dir: &Path, id: &str) -> Result<PathBuf> {
    if id.len() != 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        anyhow::bail!("invalid attachment id");
    }
    Ok(dir.join(&id[..2]).join(id))
}

/// The attachment as a `data:` URI for an outgoing request.
pub fn data_uri(dir: &Path, attachment: &MessageAttachment) -> Result<String> {
    let bytes = std::fs::read(path_for(dir, &attachment.id)?)
        .with_context(|| format!("attachment {} is missing", attachment.name))?;
    Ok(format!(
        "data:{};base64,{}",
        attachment.mime,
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

/// The OpenAI-style content part for an attachment the model accepts.
pub fn content_part(dir: &Path, attachment: &MessageAttachment) -> Result<serde_json::Value> {
    let uri = data_uri(dir, attachment)?;
    Ok(match attachment.kind {
        MediaKind::Image => serde_json::json!({"type": "image_url", "image_url": {"url": uri}}),
        MediaKind::Video => serde_json::json!({"type": "video_url", "video_url": {"url": uri}}),
        MediaKind::Audio => {
            let data = uri
                .split_once(',')
                .map(|(_, data)| data)
                .unwrap_or_default();
            serde_json::json!({
                "type": "input_audio",
                "input_audio": {"data": data, "format": audio_format(&attachment.mime)},
            })
        }
    })
}

fn audio_format(mime: &str) -> &'static str {
    match mime {
        "audio/mpeg" => "mp3",
        "audio/flac" => "flac",
        "audio/ogg" => "ogg",
        "audio/mp4" => "m4a",
        _ => "wav",
    }
}

/// Delete stored files no message references any more. Returns how many
/// were removed. Files that cannot be read as hashes are left alone.
pub fn remove_unreferenced(dir: &Path, referenced: &HashSet<String>) -> Result<usize> {
    let Ok(shards) = std::fs::read_dir(dir) else {
        return Ok(0);
    };
    let mut removed = 0;
    for shard in shards.flatten() {
        let Ok(files) = std::fs::read_dir(shard.path()) else {
            continue;
        };
        for file in files.flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            if path_for(dir, &name).is_err() || referenced.contains(&name) {
                continue;
            }
            if std::fs::remove_file(file.path()).is_ok() {
                removed += 1;
            }
        }
        let _ = std::fs::remove_dir(shard.path());
    }
    Ok(removed)
}

#[cfg(test)]
mod tests;
