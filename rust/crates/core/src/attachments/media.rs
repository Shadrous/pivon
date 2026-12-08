//! Size and length from media headers, without decoding: image dimensions
//! (PNG, JPEG, GIF, WebP), WAV duration and MP4/QuickTime duration and frame
//! size. Unknown values stay `None`; token estimates then fall back.

use super::MediaKind;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct MediaFacts {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration_ms: Option<u64>,
}

pub(super) fn inspect(kind: MediaKind, mime: &str, bytes: &[u8]) -> MediaFacts {
    match kind {
        MediaKind::Image => {
            let size = match mime {
                "image/png" => png_size(bytes),
                "image/jpeg" => jpeg_size(bytes),
                "image/gif" => gif_size(bytes),
                "image/webp" => webp_size(bytes),
                _ => None,
            };
            MediaFacts {
                width: size.map(|s| s.0),
                height: size.map(|s| s.1),
                duration_ms: None,
            }
        }
        MediaKind::Audio => MediaFacts {
            duration_ms: match mime {
                "audio/wav" => wav_duration_ms(bytes),
                "audio/mp4" => mp4_facts(bytes).duration_ms,
                // Compressed audio: assume 128 kbit/s, a common rate; the
                // estimate only sizes the context check.
                _ => Some(bytes.len() as u64 * 8 / 128),
            },
            ..MediaFacts::default()
        },
        MediaKind::Video => match mime {
            "video/mp4" | "video/quicktime" => mp4_facts(bytes),
            _ => MediaFacts::default(),
        },
    }
}

fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn le32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn le16(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?) as u32)
}

fn be16(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?) as u32)
}

fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    (bytes.get(12..16)? == b"IHDR").then_some(())?;
    Some((be32(bytes, 16)?, be32(bytes, 20)?))
}

fn gif_size(bytes: &[u8]) -> Option<(u32, u32)> {
    Some((le16(bytes, 6)?, le16(bytes, 8)?))
}

fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut at = 2;
    while at + 9 < bytes.len() {
        if bytes[at] != 0xff {
            at += 1;
            continue;
        }
        let marker = bytes[at + 1];
        // Start-of-frame markers (baseline, progressive, ...), not DHT/JPG/DAC.
        if (0xc0..=0xcf).contains(&marker) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
            return Some((be16(bytes, at + 7)?, be16(bytes, at + 5)?));
        }
        if marker == 0xd8 || marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            at += 2;
            continue;
        }
        at += 2 + be16(bytes, at + 2)? as usize;
    }
    None
}

fn webp_size(bytes: &[u8]) -> Option<(u32, u32)> {
    match bytes.get(12..16)? {
        b"VP8X" => {
            if bytes.len() < 30 {
                return None;
            }
            let w = le32(&[bytes[24], bytes[25], bytes[26], 0], 0)? + 1;
            let h = le32(&[bytes[27], bytes[28], bytes[29], 0], 0)? + 1;
            Some((w, h))
        }
        b"VP8 " => Some((le16(bytes, 26)? & 0x3fff, le16(bytes, 28)? & 0x3fff)),
        b"VP8L" => {
            let bits = le32(bytes, 21)?;
            Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
        }
        _ => None,
    }
}

fn wav_duration_ms(bytes: &[u8]) -> Option<u64> {
    let mut at = 12;
    let mut byte_rate = None;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = le32(bytes, at + 4)? as usize;
        if id == b"fmt " {
            byte_rate = le32(bytes, at + 16);
        } else if id == b"data" {
            let rate = byte_rate.filter(|rate| *rate > 0)? as u64;
            // A streamed WAV may claim a huge data size; trust the file.
            let data = (size as u64).min(bytes.len().saturating_sub(at + 8) as u64);
            return Some(data * 1000 / rate);
        }
        at += 8 + size + (size & 1);
    }
    None
}

/// Duration from `moov/mvhd` and the first video frame size from a
/// `moov/trak/tkhd` with a non-zero size.
fn mp4_facts(bytes: &[u8]) -> MediaFacts {
    let mut facts = MediaFacts::default();
    walk_boxes(bytes, 0, bytes.len(), 0, &mut facts);
    facts
}

fn walk_boxes(bytes: &[u8], start: usize, end: usize, depth: u8, facts: &mut MediaFacts) {
    let mut at = start;
    while at + 8 <= end {
        let Some(size) = be32(bytes, at) else {
            return;
        };
        let kind = &bytes[at + 4..at + 8];
        let (header, size) = match size {
            1 => {
                let Some(large) = bytes
                    .get(at + 8..at + 16)
                    .and_then(|b| b.try_into().ok())
                    .map(u64::from_be_bytes)
                else {
                    return;
                };
                let Ok(large) = usize::try_from(large) else {
                    return;
                };
                (16, large)
            }
            0 => (8, end - at),
            size => (8, size as usize),
        };
        let Some(next) = at.checked_add(size) else {
            return;
        };
        if size < header || next > end {
            return;
        }
        let body = at + header;
        match kind {
            b"moov" | b"trak" if depth < 4 => walk_boxes(bytes, body, next, depth + 1, facts),
            b"mvhd" => {
                let version = bytes.get(body).copied().unwrap_or(0);
                let (scale, duration) = if version == 1 {
                    (
                        be32(bytes, body + 20),
                        bytes
                            .get(body + 24..body + 32)
                            .and_then(|b| b.try_into().ok())
                            .map(u64::from_be_bytes),
                    )
                } else {
                    (
                        be32(bytes, body + 12),
                        be32(bytes, body + 16).map(u64::from),
                    )
                };
                if let (Some(scale), Some(duration)) = (scale.filter(|s| *s > 0), duration) {
                    facts.duration_ms = Some(duration * 1000 / scale as u64);
                }
            }
            b"tkhd" if facts.width.is_none() => {
                let version = bytes.get(body).copied().unwrap_or(0);
                let dims = body + if version == 1 { 88 } else { 76 };
                if let (Some(w), Some(h)) = (be32(bytes, dims), be32(bytes, dims + 4)) {
                    if w >> 16 > 0 && h >> 16 > 0 {
                        facts.width = Some(w >> 16);
                        facts.height = Some(h >> 16);
                    }
                }
            }
            _ => {}
        }
        at = next;
    }
}

#[cfg(test)]
pub(super) mod fixtures {
    /// A PNG header claiming `width` × `height`.
    pub fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        bytes.extend(width.to_be_bytes());
        bytes.extend(height.to_be_bytes());
        bytes.extend([8, 6, 0, 0, 0]);
        bytes
    }

    /// A 16-bit mono WAV of `millis` at 16 kHz (silence).
    pub fn wav(millis: u32) -> Vec<u8> {
        let rate = 16_000u32;
        let data = rate * 2 * millis / 1000;
        let mut bytes = b"RIFF".to_vec();
        bytes.extend((36 + data).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16u32.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(rate.to_le_bytes());
        bytes.extend((rate * 2).to_le_bytes());
        bytes.extend(2u16.to_le_bytes());
        bytes.extend(16u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend(data.to_le_bytes());
        bytes.extend(std::iter::repeat_n(0u8, data as usize));
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_image_sizes_from_headers() {
        assert_eq!(png_size(&fixtures::png(640, 480)), Some((640, 480)));
        let mut gif = b"GIF89a".to_vec();
        gif.extend([0x20, 0x03, 0x58, 0x02]);
        assert_eq!(gif_size(&gif), Some((800, 600)));
        // SOI, an APP0 segment, then a baseline frame header.
        let mut jpeg = vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0x00, 0x00];
        jpeg.extend([0xff, 0xc0, 0x00, 0x11, 0x08, 0x01, 0xe0, 0x02, 0x80, 0x03]);
        assert_eq!(jpeg_size(&jpeg), Some((640, 480)));
    }

    #[test]
    fn reads_wav_duration() {
        assert_eq!(wav_duration_ms(&fixtures::wav(1500)), Some(1500));
    }

    #[test]
    fn reads_mp4_duration_and_frame_size() {
        let mut mvhd = vec![0u8; 100];
        mvhd[12..16].copy_from_slice(&1000u32.to_be_bytes());
        mvhd[16..20].copy_from_slice(&4500u32.to_be_bytes());
        let mut tkhd = vec![0u8; 84];
        tkhd[76..80].copy_from_slice(&(1280u32 << 16).to_be_bytes());
        tkhd[80..84].copy_from_slice(&(720u32 << 16).to_be_bytes());
        let boxed = |kind: &[u8], body: &[u8]| {
            let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
            out.extend(kind);
            out.extend(body);
            out
        };
        let trak = boxed(b"trak", &boxed(b"tkhd", &tkhd));
        let mut moov_body = boxed(b"mvhd", &mvhd);
        moov_body.extend(trak);
        let mut file = boxed(b"ftyp", b"isom\0\0\0\0");
        file.extend(boxed(b"moov", &moov_body));
        let facts = mp4_facts(&file);
        assert_eq!(facts.duration_ms, Some(4500));
        assert_eq!((facts.width, facts.height), (Some(1280), Some(720)));
    }

    #[test]
    fn truncated_webp_vp8x_does_not_panic() {
        let mut bytes = b"RIFF\x00\x00\x00\x00WEBPVP8X".to_vec();
        bytes.extend_from_slice(&[0u8; 5]); // 21 bytes total (< 30)
        assert_eq!(webp_size(&bytes), None);
    }

    #[test]
    fn mp4_walk_boxes_overflow_large_size_does_not_panic() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&1u32.to_be_bytes()); // size == 1 (64-bit extended)
        bytes.extend_from_slice(b"moov");
        bytes.extend_from_slice(&u64::MAX.to_be_bytes()); // huge size
        let facts = mp4_facts(&bytes);
        assert_eq!(facts, MediaFacts::default());
    }
}
