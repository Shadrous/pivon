//! What the loaded model accepts besides text, read from its own files and
//! never guessed from its name:
//!
//! - llama.cpp: a projector (`mmproj*.gguf`) beside the model or in an
//!   `mmproj/` folder, whose header says `clip.has_vision_encoder` /
//!   `clip.has_audio_encoder`. After launch, `/props` `modalities` confirms.
//! - MLX (oMLX): `vision_config`, `audio_encoder_config` and a video
//!   processor in the model folder.
//! - External servers: nothing unless the user says so in settings.
//!
//! The same files give each attachment's cost in context tokens.

use super::{MediaKind, MessageAttachment};
use crate::model_info::{read_gguf, GgufValue};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Kinds of attachment a model reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InputModalities {
    pub image: bool,
    pub audio: bool,
    pub video: bool,
}

impl InputModalities {
    pub fn accepts(self, kind: MediaKind) -> bool {
        match kind {
            MediaKind::Image => self.image,
            MediaKind::Audio => self.audio,
            MediaKind::Video => self.video,
        }
    }

    pub fn any(self) -> bool {
        self.image || self.audio || self.video
    }

    pub fn is_none(&self) -> bool {
        !self.any()
    }

    /// "images and audio", for hints; empty when none.
    pub fn describe(self) -> String {
        let names: Vec<&str> = [
            (self.image, "images"),
            (self.audio, "audio"),
            (self.video, "video"),
        ]
        .into_iter()
        .filter_map(|(on, name)| on.then_some(name))
        .collect();
        match names.as_slice() {
            [] => String::new(),
            [one] => (*one).to_string(),
            [first, second] => format!("{first} and {second}"),
            [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
        }
    }

    fn intersect(self, other: Self) -> Self {
        Self {
            image: self.image && other.image,
            audio: self.audio && other.audio,
            video: self.video && other.video,
        }
    }
}

/// How the model turns media into tokens.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaProfile {
    /// Pixels along one edge of a vision patch.
    pub patch_size: u32,
    /// Patches merged into one token along each edge.
    pub merge_size: u32,
    /// Images are scaled so their pixel count stays in this range.
    pub min_pixels: u64,
    pub max_pixels: u64,
    /// Encoders with a fixed input size give every image the same count.
    pub fixed_image_tokens: Option<u32>,
    /// Consecutive video frames merged into one (temporal patches).
    pub temporal_patch: u32,
    pub audio_tokens_per_second: f32,
    pub video_fps: f32,
    pub max_video_frames: u32,
}

impl Default for MediaProfile {
    /// Conservative values for engines that report nothing: Qwen2-VL style
    /// 16-pixel patches merged 2×2, at most a megapixel per image; audio at
    /// 25 tokens per second (Whisper-style encoders pooled by two); video at
    /// 2 frames per second.
    fn default() -> Self {
        Self {
            patch_size: 16,
            merge_size: 2,
            min_pixels: 256 * 256,
            max_pixels: 1024 * 1024,
            fixed_image_tokens: None,
            temporal_patch: 1,
            audio_tokens_per_second: 25.0,
            video_fps: 2.0,
            max_video_frames: 32,
        }
    }
}

/// Unknown durations count as this long, so a file whose header could not
/// be read is not taken to be free.
const UNKNOWN_DURATION_MS: u64 = 30_000;

impl MediaProfile {
    pub fn image_tokens(&self, width: Option<u32>, height: Option<u32>) -> usize {
        if let Some(fixed) = self.fixed_image_tokens {
            return fixed as usize + 2;
        }
        let unit = (self.patch_size.max(1) * self.merge_size.max(1)) as f64;
        // Without a readable size, assume the largest image the model takes.
        let (mut w, mut h) = match (width, height) {
            (Some(w), Some(h)) if w > 0 && h > 0 => (w as f64, h as f64),
            _ => {
                let edge = (self.max_pixels as f64).sqrt();
                (edge, edge)
            }
        };
        let pixels = w * h;
        let scale = if pixels > self.max_pixels as f64 {
            (self.max_pixels as f64 / pixels).sqrt()
        } else if pixels < self.min_pixels as f64 {
            (self.min_pixels as f64 / pixels).sqrt()
        } else {
            1.0
        };
        w = (w * scale / unit).round().max(1.0);
        h = (h * scale / unit).round().max(1.0);
        // Start and end markers around the image tokens.
        (w * h) as usize + 2
    }

    pub fn audio_tokens(&self, duration_ms: Option<u64>) -> usize {
        let seconds = duration_ms.unwrap_or(UNKNOWN_DURATION_MS) as f32 / 1000.0;
        (seconds * self.audio_tokens_per_second).ceil() as usize + 2
    }

    pub fn video_tokens(
        &self,
        duration_ms: Option<u64>,
        width: Option<u32>,
        height: Option<u32>,
    ) -> usize {
        let seconds = duration_ms.unwrap_or(UNKNOWN_DURATION_MS) as f32 / 1000.0;
        let frames = ((seconds * self.video_fps).ceil() as u32).clamp(1, self.max_video_frames);
        let per_frame = self.image_tokens(width, height);
        (frames.div_ceil(self.temporal_patch.max(1)) as usize) * per_frame
    }
}

/// What a model accepts and what each attachment costs it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelInput {
    pub modalities: InputModalities,
    pub profile: MediaProfile,
    /// llama.cpp: the projector passed with `--mmproj`.
    pub projector: Option<PathBuf>,
    pub projector_bytes: u64,
}

impl ModelInput {
    pub fn accepts(&self, kind: MediaKind) -> bool {
        self.modalities.accepts(kind)
    }

    /// Context tokens `attachment` takes when sent to this model.
    pub fn attachment_tokens(&self, attachment: &MessageAttachment) -> usize {
        match attachment.kind {
            MediaKind::Image => self
                .profile
                .image_tokens(attachment.width, attachment.height),
            MediaKind::Audio => self.profile.audio_tokens(attachment.duration_ms),
            MediaKind::Video => self.profile.video_tokens(
                attachment.duration_ms,
                attachment.width,
                attachment.height,
            ),
        }
    }
}

/// What the configured chat model accepts on the configured engine.
pub fn model_input(config: &crate::config::PivonConfig) -> ModelInput {
    use crate::engines::EngineKind;
    match config.engine.kind {
        EngineKind::OpenaiCompatible => ModelInput {
            modalities: config.engine.external_modalities,
            ..ModelInput::default()
        },
        // The Strata image reader is a separate download Pivon does not offer.
        EngineKind::Strata => ModelInput::default(),
        EngineKind::LlamaCpp | EngineKind::BonsaiLlama | EngineKind::Omlx => {
            let path = config.resolve_model_path();
            let Ok(info) = crate::model_info::inspect_model_cached(&path) else {
                return ModelInput::default();
            };
            let mut input = info.input;
            if config.engine.kind.is_llama_server() {
                let can_load = input.projector.is_some()
                    && crate::engine_caps::probe(&config.resolve_active_llama_server_path())
                        .is_some_and(|caps| caps.has("--mmproj"));
                if !can_load {
                    return ModelInput::default();
                }
            }
            if config.engine.kind == EngineKind::Omlx {
                // oMLX 0.8 refuses video parts ("Video input is not supported
                // by oMLX") even for models with a video processor.
                input.modalities.video = false;
            }
            if let Some(confirmed) = confirmed()
                .lock()
                .ok()
                .and_then(|map| map.get(&path).copied())
            {
                input.modalities = input.modalities.intersect(confirmed);
            }
            input
        }
    }
}

fn confirmed() -> &'static Mutex<HashMap<PathBuf, InputModalities>> {
    static CONFIRMED: OnceLock<Mutex<HashMap<PathBuf, InputModalities>>> = OnceLock::new();
    CONFIRMED.get_or_init(Default::default)
}

/// Ask a running llama-server which inputs it actually loaded (`/props`
/// `modalities`) and remember the answer for this model. Other engines and
/// servers that do not say are left as detected.
pub async fn confirm_server_modalities(
    config: &crate::config::PivonConfig,
    client: &reqwest::Client,
) {
    if !config.engine.kind.is_llama_server() {
        return;
    }
    let path = config.resolve_model_path();
    let already = confirmed().lock().is_ok_and(|map| map.contains_key(&path));
    let has_projector = crate::model_info::inspect_model_cached(&path)
        .is_ok_and(|info| info.input.projector.is_some());
    if already || !has_projector {
        return;
    }
    let url = format!(
        "http://{}/props",
        crate::engine::format_host_port(&config.server_host, config.server_port)
    );
    let mut request = client.get(url).timeout(std::time::Duration::from_secs(3));
    if crate::engine::is_loopback_host(&config.server_host) {
        request = request.bearer_auth(crate::process::managed_engine_api_key());
    }
    let Ok(response) = request.send().await else {
        return;
    };
    let Ok(props) = response.json::<serde_json::Value>().await else {
        return;
    };
    let Some(modalities) = props.get("modalities") else {
        return;
    };
    let flag = |key: &str| modalities.get(key).and_then(serde_json::Value::as_bool);
    let found = InputModalities {
        image: flag("vision").unwrap_or(false),
        audio: flag("audio").unwrap_or(false),
        video: flag("video").unwrap_or(false),
    };
    if let Ok(mut map) = confirmed().lock() {
        map.insert(path, found);
    }
}

/// The projector for a GGUF model: `mmproj*.gguf` beside it or in an
/// `mmproj/` folder, whose output width matches the model's
/// (`clip.*.projection_dim` = `embedding_length`). With several left, the
/// one whose name shares the model's family wins; an ambiguous folder gives
/// none rather than a guess.
pub(crate) fn gguf_input(model: &Path, embedding_length: Option<u32>) -> ModelInput {
    let Some(folder) = model.parent() else {
        return ModelInput::default();
    };
    let mut candidates: Vec<PathBuf> = Vec::new();
    for dir in [folder.to_path_buf(), folder.join("mmproj")] {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        candidates.extend(entries.flatten().map(|entry| entry.path()).filter(|path| {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            path != model && path.is_file() && name.contains("mmproj") && name.ends_with(".gguf")
        }));
    }
    let mut readable: Vec<(PathBuf, ModelInput, bool)> = candidates
        .into_iter()
        .filter_map(|path| {
            let (input, width) = read_projector(&path)?;
            let width_ok = match (width, embedding_length) {
                (Some(width), Some(expected)) => width == expected,
                _ => true,
            };
            width_ok.then(|| {
                let named = shares_family(&path, model);
                (path, input, named)
            })
        })
        .collect();
    if readable.iter().any(|(_, _, named)| *named) {
        readable.retain(|(_, _, named)| *named);
    }
    readable.sort_by(|a, b| a.0.cmp(&b.0));
    match readable.as_slice() {
        [(_, input, _)] => input.clone(),
        // Several matching projectors are usually precisions of one (F16,
        // BF16, Q8_0): take the smallest, which is enough for the encoder.
        [_, ..] if readable.iter().all(|(_, _, named)| *named) => readable
            .into_iter()
            .min_by_key(|(_, input, _)| input.projector_bytes)
            .map(|(_, input, _)| input)
            .unwrap_or_default(),
        _ => ModelInput::default(),
    }
}

/// Whether a projector's name names the model's family, as in
/// `mmproj-Qwen3.5-4B-F16.gguf` beside `Qwen3.5-4B-UD-Q4_K_XL.gguf`.
fn shares_family(projector: &Path, model: &Path) -> bool {
    let normalize = |path: &Path| {
        path.file_stem()
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default()
            .replace(['_', '.'], "-")
    };
    let model = normalize(model);
    let projector = normalize(projector);
    let family: Vec<&str> = projector
        .split('-')
        .filter(|part| {
            !part.is_empty()
                && *part != "mmproj"
                && !matches!(*part, "f16" | "bf16" | "f32" | "q8" | "0" | "model")
        })
        .collect();
    !family.is_empty() && family.len() >= 2 && model.contains(&family.join("-"))
}

/// Modalities, token profile and output width from a projector header.
fn read_projector(path: &Path) -> Option<(ModelInput, Option<u32>)> {
    let file = std::fs::File::open(path).ok()?;
    let bytes = file.metadata().ok()?.len();
    let header = read_gguf(std::io::BufReader::new(file), bytes).ok()?;
    let get = |key: &str| {
        header
            .metadata
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    };
    let flag = |key: &str| matches!(get(key), Some(GgufValue::Bool(true)));
    let number = |key: &str| match get(key) {
        Some(GgufValue::Int(value)) => u64::try_from(*value).ok(),
        Some(GgufValue::Float(value)) if *value >= 0.0 => Some(*value as u64),
        _ => None,
    };
    let is_clip = matches!(get("general.architecture"), Some(GgufValue::Str(arch)) if arch == "clip")
        || header
            .metadata
            .iter()
            .any(|(key, _)| key.starts_with("clip."));
    if !is_clip {
        return None;
    }
    let modalities = InputModalities {
        image: flag("clip.has_vision_encoder"),
        audio: flag("clip.has_audio_encoder"),
        // llama-server takes no video input; frames would need extracting.
        video: false,
    };
    if !modalities.any() {
        return None;
    }
    let mut profile = MediaProfile::default();
    if let Some(patch) = number("clip.vision.patch_size") {
        profile.patch_size = patch as u32;
    }
    let merge = number("clip.vision.spatial_merge_size");
    let scale = number("clip.vision.projector.scale_factor");
    let min_pixels = number("clip.vision.image_min_pixels");
    let max_pixels = number("clip.vision.image_max_pixels");
    if let Some(merge) = merge {
        profile.merge_size = merge as u32;
    }
    if let (Some(min), Some(max)) = (min_pixels, max_pixels) {
        profile.min_pixels = min;
        profile.max_pixels = max;
    } else if merge.is_none() {
        // A fixed-size encoder (Gemma 3, SigLIP-style): every image becomes
        // (size / patch)² patches, pooled by the projector's scale factor.
        if let Some(size) = number("clip.vision.image_size") {
            let side = size / u64::from(profile.patch_size.max(1));
            let pool = scale.unwrap_or(1).max(1);
            profile.fixed_image_tokens = Some((side * side / (pool * pool)).max(1) as u32);
        }
    }
    // Whisper-style encoders give 50 frames per second; the projector stacks
    // or pools them (2 when it does not say).
    let stack = number("clip.audio.projector.stack_factor")
        .unwrap_or(2)
        .max(1);
    profile.audio_tokens_per_second = 50.0 / stack as f32;
    let width = number("clip.vision.projection_dim")
        .or_else(|| number("clip.audio.projection_dim"))
        .map(|width| width as u32);
    Some((
        ModelInput {
            modalities,
            profile,
            projector: Some(path.to_path_buf()),
            projector_bytes: bytes,
        },
        width,
    ))
}

/// An MLX folder: modalities from `config.json` and the processor files,
/// token profile from `processor_config.json` / `preprocessor_config.json`.
pub(crate) fn mlx_input(folder: &Path, config: &serde_json::Value) -> ModelInput {
    let read = |name: &str| -> Option<serde_json::Value> {
        let raw = std::fs::read(folder.join(name)).ok()?;
        (raw.len() < 4 * 1024 * 1024)
            .then(|| serde_json::from_slice(&raw).ok())
            .flatten()
    };
    let processor = read("processor_config.json").or_else(|| read("preprocessor_config.json"));
    // A media tower needs a real config section (text models sometimes keep
    // an empty `vision_config: {}`) and a processor to prepare the input.
    let has_processor = processor.is_some();
    let processor = processor.unwrap_or_default();
    let has = |key: &str| {
        has_processor
            && config
                .get(key)
                .and_then(serde_json::Value::as_object)
                .is_some_and(|section| !section.is_empty())
    };
    let image = has("vision_config");
    let audio = has("audio_encoder_config") || has("audio_config");
    let video = image
        && (folder.join("video_preprocessor_config.json").is_file()
            || processor.get("video_processor").is_some());
    let modalities = InputModalities {
        image,
        audio,
        video,
    };
    let mut profile = MediaProfile::default();
    let images = processor.get("image_processor").unwrap_or(&processor);
    let number = |value: &serde_json::Value, key: &str| value.get(key).and_then(|v| v.as_f64());
    if let Some(patch) = number(images, "patch_size") {
        profile.patch_size = patch as u32;
    }
    if let Some(merge) = number(images, "merge_size") {
        profile.merge_size = merge as u32;
    }
    if let Some(temporal) = number(images, "temporal_patch_size") {
        profile.temporal_patch = temporal as u32;
    }
    // Qwen2-VL convention: `size.shortest_edge` / `longest_edge` hold the
    // pixel-count range; older files say `min_pixels` / `max_pixels`.
    let size = images.get("size");
    let min =
        number(images, "min_pixels").or_else(|| size.and_then(|s| number(s, "shortest_edge")));
    let max = number(images, "max_pixels").or_else(|| size.and_then(|s| number(s, "longest_edge")));
    if let (Some(min), Some(max)) = (min, max) {
        if max > min && min > 4096.0 {
            profile.min_pixels = min as u64;
            profile.max_pixels = max as u64;
        }
    }
    if let Some(features) = processor.get("feature_extractor") {
        let rate = number(features, "sampling_rate");
        let hop = number(features, "hop_length");
        let stride = number(features, "encoder_stride").unwrap_or(1.0);
        if let (Some(rate), Some(hop)) = (rate, hop) {
            if hop > 0.0 && stride > 0.0 {
                profile.audio_tokens_per_second = (rate / hop / stride) as f32;
            }
        }
    }
    let video_config = read("video_preprocessor_config.json")
        .or_else(|| processor.get("video_processor").cloned())
        .unwrap_or_default();
    if let Some(fps) = number(&video_config, "fps") {
        profile.video_fps = fps as f32;
    }
    if let Some(frames) = number(&video_config, "max_frames") {
        profile.max_video_frames = frames as u32;
    }
    ModelInput {
        modalities,
        profile,
        projector: None,
        projector_bytes: 0,
    }
}
