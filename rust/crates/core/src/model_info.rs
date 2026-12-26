//! Reads what a model file says about itself, without loading it.
//!
//! GGUF files start with a metadata header (architecture, layer and head
//! counts, sliding-window layout, expert counts, trained context) followed by
//! a table of every tensor. MLX folders carry the same facts in `config.json`.
//! The tuning planner (`crate::tuning`) turns these facts into launch
//! settings, so nothing here depends on a file name.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Hard limits that keep a hostile or corrupt header from making us read or
/// allocate without bound.
const MAX_HEADER_BYTES: u64 = 64 * 1024 * 1024;
const MAX_KV_COUNT: u64 = 65_536;
const MAX_TENSOR_COUNT: u64 = 1_000_000;
const MAX_STRING_BYTES: u64 = 4 * 1024 * 1024;
const MAX_ARRAY_LEN: u64 = 16_000_000;
const MAX_KEPT_ARRAY_LEN: u64 = 4096;
const MAX_DIMS: u32 = 8;

/// Facts about one model, as read from its own metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub path: PathBuf,
    pub format: crate::engines::ModelFormat,
    /// Architecture name as the model declares it (for example `gemma4`).
    pub architecture: String,
    /// Display name from the metadata, when present.
    pub name: Option<String>,
    /// Size label such as `4.6B`, when present.
    pub size_label: Option<String>,
    /// Bytes on disk (file, or every file in an MLX folder).
    pub file_bytes: u64,
    pub layers: u32,
    pub embedding_length: Option<u32>,
    pub vocab_size: Option<u32>,
    /// Largest feed-forward width across layers.
    pub feed_forward_max: Option<u32>,
    /// Trained context length.
    pub trained_context: Option<u64>,
    /// Quantization label, such as `Q4_K_M` (GGUF) or `4-bit` (MLX).
    pub quantization: Option<String>,
    /// Number of experts, for mixture-of-experts models.
    pub expert_count: Option<u32>,
    pub experts_used: Option<u32>,
    /// Conversation-memory (KV cache) layout per layer.
    pub kv_layers: Vec<KvLayer>,
    /// Fixed-size state of recurrent layers (linear attention or state-space
    /// layers in hybrid models such as Qwen3.5), in bytes. It does not grow
    /// with the conversation; those layers keep no KV cache.
    #[serde(default)]
    pub recurrent_state_bytes: u64,
    /// Weight bytes split by where llama.cpp places them.
    pub weights: WeightSplit,
    /// A small draft model shipped beside the model for speculative decoding.
    pub draft_companion: Option<DraftCompanion>,
    /// Sampling the model maker recommends, shipped with the weights
    /// (GGUF `general.sampling.*`, MLX `generation_config.json`).
    #[serde(default)]
    pub recommended_sampling: crate::sampling::SamplingSettings,
    /// Images, audio or video the model reads, and what they cost it.
    #[serde(default)]
    pub input: crate::attachments::ModelInput,
}

/// A draft model file and the llama.cpp `--spec-type` that runs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftCompanion {
    pub path: PathBuf,
    pub spec_type: String,
}

/// Conversation memory one layer keeps per token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KvLayer {
    /// Index of the layer this memory belongs to.
    pub layer: u32,
    /// Key plus value elements per token (KV heads × (key + value length)).
    pub elements_per_token: u64,
    /// Tokens this layer remembers at most (sliding-window layers), or
    /// `None` for layers that see the whole context.
    pub window: Option<u32>,
}

/// Weight bytes by placement. Layer weights are offloadable to the GPU one
/// layer at a time; input embeddings always stay in system memory.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeightSplit {
    /// Bytes of each repeating layer (`blk.N.*`), excluding expert weights.
    pub layer_dense: Vec<u64>,
    /// Bytes of each layer's mixture-of-experts expert weights.
    pub layer_experts: Vec<u64>,
    /// Output head and final norms; placed on the GPU with the last layer.
    pub output: u64,
    /// Input embeddings that llama.cpp keeps in system memory.
    pub host_input: u64,
}

impl WeightSplit {
    pub fn experts_total(&self) -> u64 {
        self.layer_experts.iter().sum()
    }

    /// Bytes that go to the GPU when every layer is offloaded.
    pub fn device_total(&self) -> u64 {
        self.layer_dense.iter().sum::<u64>() + self.experts_total() + self.output
    }
}

impl ModelInfo {
    /// Inkling 2 templates read `reasoning_effort` (`none` to `high`) and
    /// ignore `enable_thinking`.
    pub fn takes_reasoning_effort(&self) -> bool {
        self.architecture.starts_with("inkling2")
    }

    pub fn is_moe(&self) -> bool {
        self.expert_count.is_some_and(|count| count > 1) && self.weights.experts_total() > 0
    }

    /// KV-cache bytes for `context` tokens at `bytes_per_element` (2.0 for
    /// f16, ~1.06 for q8_0, ~0.56 for q4_0). Sliding-window layers keep at
    /// most `window × parallel + batch` tokens, as llama.cpp sizes them.
    pub fn kv_bytes(&self, context: u64, bytes_per_element: f64) -> u64 {
        self.kv_bytes_from_layer(context, bytes_per_element, 0)
    }

    /// KV-cache bytes held by layers `first_layer..`; llama.cpp keeps each
    /// layer's memory on the device that runs the layer.
    pub fn kv_bytes_from_layer(
        &self,
        context: u64,
        bytes_per_element: f64,
        first_layer: u32,
    ) -> u64 {
        self.kv_layers
            .iter()
            .filter(|layer| layer.layer >= first_layer)
            .map(|layer| {
                let tokens = match layer.window {
                    Some(window) => context.min(window as u64 * SWA_PARALLEL + SWA_BATCH),
                    None => context,
                };
                (layer.elements_per_token as f64 * tokens as f64 * bytes_per_element) as u64
            })
            .sum()
    }

    /// One-line description for people: "Gemma-4 E2B IT · 4.6B · Q4_K_M".
    pub fn summary(&self) -> String {
        let mut parts = vec![self
            .name
            .clone()
            .unwrap_or_else(|| self.architecture.clone())];
        if let Some(size) = &self.size_label {
            parts.push(size.clone());
        }
        if let (Some(experts), Some(used)) = (self.expert_count, self.experts_used) {
            if experts > 1 {
                parts.push(format!("{used} of {experts} experts active"));
            }
        }
        if let Some(quant) = &self.quantization {
            parts.push(quant.clone());
        }
        parts.join(" · ")
    }
}

/// llama-server keeps a few parallel slots in one unified cache; sliding
/// layers hold `window` tokens per slot plus one batch.
const SWA_PARALLEL: u64 = 4;
const SWA_BATCH: u64 = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelInfoError {
    Io(String),
    NotGguf,
    UnsupportedVersion(u32),
    Corrupt(String),
    Unsupported(String),
}

impl fmt::Display for ModelInfoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "could not read the model: {error}"),
            Self::NotGguf => write!(f, "the file is not a GGUF model"),
            Self::UnsupportedVersion(version) => {
                write!(f, "GGUF version {version} is not supported")
            }
            Self::Corrupt(detail) => write!(f, "the model header looks damaged: {detail}"),
            Self::Unsupported(detail) => write!(f, "{detail}"),
        }
    }
}

impl std::error::Error for ModelInfoError {}

impl From<std::io::Error> for ModelInfoError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

/// Inspect a GGUF file, MLX folder or Strata folder.
pub fn inspect_model(path: &Path) -> Result<ModelInfo, ModelInfoError> {
    match crate::engines::detect_model_format(path) {
        Ok(crate::engines::ModelFormat::Gguf) => {
            let file = std::fs::File::open(path)?;
            let file_bytes = file.metadata()?.len();
            let header = read_gguf(BufReader::new(file), file_bytes)?;
            let mut info = header.into_model_info(path, file_bytes)?;
            info.draft_companion = find_draft_companion(path);
            info.input = crate::attachments::input::gguf_input(path, info.embedding_length);
            Ok(info)
        }
        Ok(crate::engines::ModelFormat::Mlx) => inspect_mlx(path),
        Ok(crate::engines::ModelFormat::Strata) => inspect_strata(path),
        Err(error) => Err(ModelInfoError::Unsupported(error.to_string())),
    }
}

/// [`inspect_model`], cached per file (path, size and modification time)
/// so planning for the UI does not re-read headers.
pub fn inspect_model_cached(path: &Path) -> Result<ModelInfo, ModelInfoError> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    type Key = (PathBuf, u64, Option<std::time::SystemTime>);
    static CACHE: OnceLock<Mutex<HashMap<Key, ModelInfo>>> = OnceLock::new();
    let metadata = std::fs::metadata(path)?;
    let key = (path.to_path_buf(), metadata.len(), metadata.modified().ok());
    let cache = CACHE.get_or_init(Default::default);
    if let Some(info) = cache.lock().ok().and_then(|cache| cache.get(&key).cloned()) {
        return Ok(info);
    }
    let info = inspect_model(path)?;
    if let Ok(mut cache) = cache.lock() {
        cache.insert(key, info.clone());
    }
    Ok(info)
}

/// A metadata value; large arrays are counted but not kept.
#[derive(Debug, Clone, PartialEq)]
pub enum GgufValue {
    Int(i128),
    Float(f64),
    Bool(bool),
    Str(String),
    Array(Vec<GgufValue>),
    /// An array longer than we keep, with its length.
    LongArray(u64),
}

impl GgufValue {
    fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Int(value) => u64::try_from(*value).ok(),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(value) => Some(value),
            _ => None,
        }
    }

    fn as_f32(&self) -> Option<f32> {
        match self {
            Self::Float(value) => Some(*value as f32),
            Self::Int(value) => Some(*value as f32),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GgufTensor {
    pub name: String,
    pub ggml_type: u32,
    pub offset: u64,
    /// Byte size, from the gap to the next tensor's offset.
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GgufHeader {
    pub version: u32,
    pub metadata: Vec<(String, GgufValue)>,
    pub tensors: Vec<GgufTensor>,
}

struct Counted<R> {
    inner: R,
    position: u64,
}

impl<R: Read + Seek> Counted<R> {
    fn take(&mut self, bytes: u64) -> Result<(), ModelInfoError> {
        self.position = self.position.saturating_add(bytes);
        if self.position > MAX_HEADER_BYTES {
            return Err(ModelInfoError::Corrupt(
                "metadata is larger than any real model header".into(),
            ));
        }
        Ok(())
    }

    fn bytes<const N: usize>(&mut self) -> Result<[u8; N], ModelInfoError> {
        self.take(N as u64)?;
        let mut buffer = [0u8; N];
        self.inner.read_exact(&mut buffer)?;
        Ok(buffer)
    }

    fn u32(&mut self) -> Result<u32, ModelInfoError> {
        Ok(u32::from_le_bytes(self.bytes()?))
    }

    fn u64(&mut self) -> Result<u64, ModelInfoError> {
        Ok(u64::from_le_bytes(self.bytes()?))
    }

    fn string(&mut self) -> Result<String, ModelInfoError> {
        let len = self.u64()?;
        if len > MAX_STRING_BYTES {
            return Err(ModelInfoError::Corrupt(format!("string of {len} bytes")));
        }
        self.take(len)?;
        let mut buffer = vec![0u8; len as usize];
        self.inner.read_exact(&mut buffer)?;
        Ok(String::from_utf8_lossy(&buffer).into_owned())
    }

    fn skip(&mut self, bytes: u64) -> Result<(), ModelInfoError> {
        self.take(bytes)?;
        self.inner.seek(SeekFrom::Current(bytes as i64))?;
        Ok(())
    }

    fn value(&mut self, kind: u32, depth: u8) -> Result<GgufValue, ModelInfoError> {
        Ok(match kind {
            0 => GgufValue::Int(self.bytes::<1>()?[0] as i128),
            1 => GgufValue::Int(self.bytes::<1>()?[0] as i8 as i128),
            2 => GgufValue::Int(u16::from_le_bytes(self.bytes()?) as i128),
            3 => GgufValue::Int(i16::from_le_bytes(self.bytes()?) as i128),
            4 => GgufValue::Int(self.u32()? as i128),
            5 => GgufValue::Int(i32::from_le_bytes(self.bytes()?) as i128),
            6 => GgufValue::Float(f32::from_le_bytes(self.bytes()?) as f64),
            7 => GgufValue::Bool(self.bytes::<1>()?[0] != 0),
            8 => GgufValue::Str(self.string()?),
            9 => {
                if depth > 2 {
                    return Err(ModelInfoError::Corrupt("arrays nested too deeply".into()));
                }
                let item_kind = self.u32()?;
                let len = self.u64()?;
                if len > MAX_ARRAY_LEN {
                    return Err(ModelInfoError::Corrupt(format!("array of {len} items")));
                }
                if len > MAX_KEPT_ARRAY_LEN {
                    // Tokenizer tables: skip without keeping them.
                    match fixed_size(item_kind) {
                        Some(size) => self.skip(size * len)?,
                        None => {
                            for _ in 0..len {
                                self.value(item_kind, depth + 1)?;
                            }
                        }
                    }
                    GgufValue::LongArray(len)
                } else {
                    let mut items = Vec::with_capacity(len as usize);
                    for _ in 0..len {
                        items.push(self.value(item_kind, depth + 1)?);
                    }
                    GgufValue::Array(items)
                }
            }
            10 => GgufValue::Int(self.u64()? as i128),
            11 => GgufValue::Int(i64::from_le_bytes(self.bytes()?) as i128),
            12 => GgufValue::Float(f64::from_le_bytes(self.bytes()?)),
            other => {
                return Err(ModelInfoError::Corrupt(format!(
                    "unknown metadata type {other}"
                )))
            }
        })
    }
}

fn fixed_size(kind: u32) -> Option<u64> {
    match kind {
        0 | 1 | 7 => Some(1),
        2 | 3 => Some(2),
        4..=6 => Some(4),
        10..=12 => Some(8),
        _ => None,
    }
}

/// Parse a GGUF header. Reads the metadata and tensor table only (bounded by
/// `MAX_HEADER_BYTES`), never the weights.
pub fn read_gguf<R: Read + Seek>(reader: R, file_bytes: u64) -> Result<GgufHeader, ModelInfoError> {
    let mut reader = Counted {
        inner: reader,
        position: 0,
    };
    if &reader.bytes::<4>()? != b"GGUF" {
        return Err(ModelInfoError::NotGguf);
    }
    let version = reader.u32()?;
    if !(2..=3).contains(&version) {
        return Err(ModelInfoError::UnsupportedVersion(version));
    }
    let tensor_count = reader.u64()?;
    let kv_count = reader.u64()?;
    if tensor_count > MAX_TENSOR_COUNT || kv_count > MAX_KV_COUNT {
        return Err(ModelInfoError::Corrupt(format!(
            "{tensor_count} tensors and {kv_count} metadata entries"
        )));
    }
    let mut metadata = Vec::with_capacity(kv_count as usize);
    for _ in 0..kv_count {
        let key = reader.string()?;
        let kind = reader.u32()?;
        let value = reader.value(kind, 0)?;
        metadata.push((key, value));
    }
    let mut raw = Vec::with_capacity(tensor_count as usize);
    for _ in 0..tensor_count {
        let name = reader.string()?;
        let dims = reader.u32()?;
        if dims > MAX_DIMS {
            return Err(ModelInfoError::Corrupt(format!(
                "tensor {name} has {dims} dimensions"
            )));
        }
        reader.skip(8 * dims as u64)?;
        let ggml_type = reader.u32()?;
        let offset = reader.u64()?;
        raw.push((name, ggml_type, offset));
    }
    let alignment = metadata
        .iter()
        .find(|(key, _)| key == "general.alignment")
        .and_then(|(_, value)| value.as_u64())
        .filter(|alignment| *alignment > 0 && alignment.is_power_of_two())
        .unwrap_or(32);
    let data_start = reader.position.div_ceil(alignment) * alignment;
    let data_bytes = file_bytes.saturating_sub(data_start);

    // Tensor sizes come from the gaps between sorted offsets, so no table of
    // quantization block sizes is needed.
    let mut order: Vec<usize> = (0..raw.len()).collect();
    order.sort_by_key(|&index| raw[index].2);
    let mut sizes = vec![0u64; raw.len()];
    for (position, &index) in order.iter().enumerate() {
        let start = raw[index].2;
        let end = order
            .get(position + 1)
            .map(|&next| raw[next].2)
            .unwrap_or(data_bytes);
        if start > data_bytes || end < start {
            return Err(ModelInfoError::Corrupt(format!(
                "tensor {} lies outside the file",
                raw[index].0
            )));
        }
        sizes[index] = end - start;
    }
    let tensors = raw
        .into_iter()
        .zip(sizes)
        .map(|((name, ggml_type, offset), bytes)| GgufTensor {
            name,
            ggml_type,
            offset,
            bytes,
        })
        .collect();
    Ok(GgufHeader {
        version,
        metadata,
        tensors,
    })
}

impl GgufHeader {
    /// `general.sampling.*` keys that llama-server applies by default.
    fn recommended_sampling(&self) -> crate::sampling::SamplingSettings {
        let float = |key: &str| {
            self.get(&format!("general.sampling.{key}"))
                .and_then(GgufValue::as_f32)
        };
        crate::sampling::SamplingSettings {
            temperature: float("temp"),
            top_p: float("top_p"),
            top_k: self
                .get("general.sampling.top_k")
                .and_then(GgufValue::as_u64)
                .map(|v| v as u32),
            min_p: float("min_p"),
            presence_penalty: float("penalty_present"),
            repeat_penalty: float("penalty_repeat"),
        }
    }

    fn get(&self, key: &str) -> Option<&GgufValue> {
        self.metadata
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }

    fn arch_u64(&self, arch: &str, key: &str) -> Option<u64> {
        self.get(&format!("{arch}.{key}"))
            .and_then(GgufValue::as_u64)
    }

    /// A per-layer value that may be one number or an array with one entry
    /// per layer.
    fn per_layer(&self, arch: &str, key: &str, layers: usize) -> Option<Vec<u64>> {
        match self.get(&format!("{arch}.{key}"))? {
            GgufValue::Int(value) => Some(vec![u64::try_from(*value).ok()?; layers]),
            GgufValue::Array(items) => {
                let values: Option<Vec<u64>> = items.iter().map(GgufValue::as_u64).collect();
                values.filter(|values| values.len() == layers)
            }
            _ => None,
        }
    }

    pub fn into_model_info(
        self,
        path: &Path,
        file_bytes: u64,
    ) -> Result<ModelInfo, ModelInfoError> {
        let architecture = self
            .get("general.architecture")
            .and_then(GgufValue::as_str)
            .ok_or_else(|| ModelInfoError::Corrupt("no general.architecture".into()))?
            .to_string();
        let arch = architecture.as_str();
        let layers = self
            .arch_u64(arch, "block_count")
            .ok_or_else(|| ModelInfoError::Corrupt(format!("no {arch}.block_count")))?
            as u32;
        if layers == 0 || layers > 4096 {
            return Err(ModelInfoError::Corrupt(format!("{layers} layers")));
        }
        let n = layers as usize;
        let head_count = self.per_layer(arch, "attention.head_count", n);
        let kv_heads = self
            .per_layer(arch, "attention.head_count_kv", n)
            .or_else(|| head_count.clone());
        let embedding_length = self.arch_u64(arch, "embedding_length").map(|v| v as u32);
        let default_head = match (
            embedding_length,
            head_count.as_ref().and_then(|h| h.first()),
        ) {
            (Some(embedding), Some(&heads)) if heads > 0 => Some(embedding as u64 / heads),
            _ => None,
        };
        let key_len = self.arch_u64(arch, "attention.key_length").or(default_head);
        let value_len = self.arch_u64(arch, "attention.value_length").or(key_len);
        let key_len_swa = self.arch_u64(arch, "attention.key_length_swa").or(key_len);
        let value_len_swa = self
            .arch_u64(arch, "attention.value_length_swa")
            .or(value_len);
        let window = self
            .arch_u64(arch, "attention.sliding_window")
            .filter(|window| *window > 0)
            .map(|window| window as u32);
        let swa_pattern: Option<Vec<bool>> =
            match self.get(&format!("{arch}.attention.sliding_window_pattern")) {
                Some(GgufValue::Array(items)) if items.len() == n => items
                    .iter()
                    .map(|item| match item {
                        GgufValue::Bool(value) => Some(*value),
                        GgufValue::Int(value) => Some(*value != 0),
                        _ => None,
                    })
                    .collect(),
                // An integer period: every period-th layer is global.
                Some(GgufValue::Int(period)) if *period > 1 => Some(
                    (0..n)
                        .map(|layer| (layer as i128 + 1) % period != 0)
                        .collect(),
                ),
                _ => None,
            };
        // Later layers may reuse earlier layers' memory and keep none.
        let shared = self
            .arch_u64(arch, "attention.shared_kv_layers")
            .unwrap_or(0)
            .min(layers as u64) as usize;
        // Hybrid models mix attention layers with recurrent ones (`ssm_*`
        // tensors). Recurrent layers keep a small fixed state, not a KV cache.
        let mut recurrent = vec![false; n];
        for tensor in &self.tensors {
            if let Some((index, part)) = tensor
                .name
                .strip_prefix("blk.")
                .and_then(|rest| rest.split_once('.'))
            {
                if let (Ok(index), true) = (index.parse::<usize>(), part.starts_with("ssm_")) {
                    if index < n {
                        recurrent[index] = true;
                    }
                }
            }
        }
        // Per layer and per server slot: the f32 state (state size × inner size)
        // plus the convolution history ((kernel - 1) × about twice the inner
        // size). `tuning.rs` multiplies this by the actual slot count (`-np`).
        let recurrent_layers = recurrent.iter().filter(|&&r| r).count() as u64;
        let recurrent_state_bytes = match (
            self.arch_u64(arch, "ssm.state_size"),
            self.arch_u64(arch, "ssm.inner_size"),
        ) {
            (Some(state), Some(inner)) => {
                let kernel = self.arch_u64(arch, "ssm.conv_kernel").unwrap_or(4);
                recurrent_layers * 4 * (state * inner + kernel.saturating_sub(1) * inner * 2)
            }
            _ => 0,
        };
        let looped = match (
            self.arch_u64(arch, "loop.start"),
            self.arch_u64(arch, "loop.end"),
        ) {
            (Some(start), Some(end)) => start..end,
            _ => 0..0,
        };
        let passes = self.arch_u64(arch, "loop.count").unwrap_or(1).max(1);
        let mut kv_layers = Vec::new();
        if let (Some(kv_heads), Some(key_len), Some(value_len)) = (kv_heads, key_len, value_len) {
            for (layer, &heads) in kv_heads.iter().enumerate().take(n - shared) {
                // Recurrent or attention-free layers keep no KV cache.
                if heads == 0 || recurrent[layer] {
                    continue;
                }
                let sliding = window.is_some()
                    && swa_pattern
                        .as_ref()
                        // Without a stored pattern, count the layer as global:
                        // this overestimates memory instead of underestimating.
                        .is_some_and(|pattern| pattern[layer]);
                let (k, v) = if sliding {
                    (
                        key_len_swa.unwrap_or(key_len),
                        value_len_swa.unwrap_or(value_len),
                    )
                } else {
                    (key_len, value_len)
                };
                kv_layers.push(KvLayer {
                    layer: layer as u32,
                    // A looped layer keeps separate memory for every pass.
                    elements_per_token: heads
                        * (k + v)
                        * if looped.contains(&(layer as u64)) {
                            passes
                        } else {
                            1
                        },
                    window: if sliding { window } else { None },
                });
            }
        }

        let mut weights = WeightSplit {
            layer_dense: vec![0; n],
            layer_experts: vec![0; n],
            ..WeightSplit::default()
        };
        let has_output = self.tensors.iter().any(|t| t.name == "output.weight");
        for tensor in &self.tensors {
            if let Some(rest) = tensor.name.strip_prefix("blk.") {
                let Some((index, part)) = rest.split_once('.') else {
                    continue;
                };
                let Ok(index) = index.parse::<usize>() else {
                    continue;
                };
                if index >= n {
                    // Extra blocks (such as NextN/MTP heads) load with the model.
                    weights.output += tensor.bytes;
                } else if part.contains("_exps") {
                    weights.layer_experts[index] += tensor.bytes;
                } else {
                    weights.layer_dense[index] += tensor.bytes;
                }
            } else if tensor.name == "token_embd.weight" {
                // Input embeddings stay in system memory; with tied
                // embeddings the output head is a GPU copy of this table.
                weights.host_input += tensor.bytes;
                if !has_output {
                    weights.output += tensor.bytes;
                }
            } else if tensor.name.starts_with("per_layer_token_embd")
                || tensor.name.starts_with("token_embd")
            {
                weights.host_input += tensor.bytes;
            } else {
                weights.output += tensor.bytes;
            }
        }

        let vocab_size = self
            .arch_u64(arch, "vocab_size")
            .or_else(|| match self.get("tokenizer.ggml.tokens") {
                Some(GgufValue::LongArray(len)) => Some(*len),
                Some(GgufValue::Array(items)) => Some(items.len() as u64),
                _ => None,
            })
            .map(|v| v as u32);
        let feed_forward_max = self
            .per_layer(arch, "feed_forward_length", n)
            .and_then(|values| values.into_iter().max())
            .or_else(|| self.arch_u64(arch, "feed_forward_length"))
            .map(|v| v as u32);
        Ok(ModelInfo {
            path: path.to_path_buf(),
            format: crate::engines::ModelFormat::Gguf,
            name: self
                .get("general.name")
                .and_then(GgufValue::as_str)
                .map(str::to_string),
            size_label: self
                .get("general.size_label")
                .and_then(GgufValue::as_str)
                .map(str::to_string),
            file_bytes,
            layers,
            embedding_length,
            vocab_size,
            feed_forward_max,
            trained_context: self.arch_u64(arch, "context_length"),
            quantization: quantization_label(path, self.get("general.file_type"), &self.tensors),
            expert_count: self.arch_u64(arch, "expert_count").map(|v| v as u32),
            experts_used: self.arch_u64(arch, "expert_used_count").map(|v| v as u32),
            kv_layers,
            recurrent_state_bytes,
            weights,
            draft_companion: None,
            recommended_sampling: self.recommended_sampling(),
            input: crate::attachments::ModelInput::default(),
            architecture,
        })
    }
}

/// PrismML-private GGUF tensor types (`PrismML-Eng/llama.cpp` `ggml.h`).
/// Upstream `llama.cpp` rejects these as unknown tensor types.
const GGML_TYPE_PQ2_0: u32 = 142;
const GGML_TYPE_PTQ1_0: u32 = 143;
const GGML_TYPE_PQ1_0: u32 = 144;
const GGML_TYPE_PQ2_0M: u32 = 145;

/// Detect whether a GGUF file uses PrismML's private ternary/packed quantization
/// (`PTQ1_0`, `PQ2_0`, `PQ1_0`), which requires the `BonsaiLlama` engine.
///
/// Reads the GGUF header metadata (`general.file_type`) and tensor types first
/// so renamed files are caught reliably; falls back to filename quant parsing
/// only when the header cannot be parsed (e.g. truncated or stub files).
pub fn gguf_bonsai_quant(path: &Path) -> Option<&'static str> {
    if let Ok(file) = std::fs::File::open(path) {
        if let Ok(meta) = file.metadata() {
            if let Ok(header) = read_gguf(BufReader::new(file), meta.len()) {
                return header_bonsai_quant(&header);
            }
        }
    }
    filename_bonsai_quant(path)
}

fn header_bonsai_quant(header: &GgufHeader) -> Option<&'static str> {
    if let Some(ft) = header
        .get("general.file_type")
        .and_then(GgufValue::as_u64)
        .and_then(bonsai_file_type_label)
    {
        return Some(ft);
    }
    tensor_bonsai_quant(&header.tensors)
}

fn bonsai_file_type_label(file_type: u64) -> Option<&'static str> {
    match file_type {
        // GGML_FTYPE_MOSTLY_PQ2_0 (128), LLAMA_FTYPE_MOSTLY_PQ2_0 (141),
        // LLAMA_FTYPE_MOSTLY_PQ2_0_LEGACY (142)
        128 | 141 | 142 => Some("PQ2_0"),
        // GGML_FTYPE_MOSTLY_PTQ1_0 (129), LLAMA_FTYPE_MOSTLY_PTQ1_0 (143)
        129 | 143 => Some("PTQ1_0"),
        // LLAMA_FTYPE_MOSTLY_PQ1_0 (144)
        144 => Some("PQ1_0"),
        _ => None,
    }
}

fn tensor_bonsai_quant(tensors: &[GgufTensor]) -> Option<&'static str> {
    for tensor in tensors {
        match tensor.ggml_type {
            GGML_TYPE_PTQ1_0 => return Some("PTQ1_0"),
            GGML_TYPE_PQ2_0 | GGML_TYPE_PQ2_0M => return Some("PQ2_0"),
            GGML_TYPE_PQ1_0 => return Some("PQ1_0"),
            _ => {}
        }
    }
    None
}

fn filename_bonsai_quant(path: &Path) -> Option<&'static str> {
    let stem = path.file_stem()?.to_string_lossy().to_ascii_uppercase();
    let parts: Vec<&str> = stem.split(['-', '.', '_']).collect();
    for (idx, part) in parts.iter().enumerate() {
        let next = parts.get(idx + 1).copied();
        match (*part, next) {
            ("PTQ1", _) => return Some("PTQ1_0"),
            ("PQ2", _) => return Some("PQ2_0"),
            ("PQ1", _) => return Some("PQ1_0"),
            _ => {}
        }
    }
    None
}

/// Prefer the quantization written in the file name (`Q4_K_XL`, `IQ2_M`,
/// `PTQ1_0`), which is what users see on download pages; fall back to the file
/// type and tensor types.
fn quantization_label(
    path: &Path,
    file_type: Option<&GgufValue>,
    tensors: &[GgufTensor],
) -> Option<String> {
    let stem = path.file_stem()?.to_string_lossy().to_ascii_uppercase();
    let parts: Vec<&str> = stem.split(['-', '.', '_']).collect();
    let is_quant = |part: &str| {
        let digits = part
            .strip_prefix("PTQ")
            .or_else(|| part.strip_prefix("TQ"))
            .or_else(|| part.strip_prefix("PQ"))
            .or_else(|| part.strip_prefix("IQ"))
            .or_else(|| part.strip_prefix('Q'))
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
        digits || matches!(part, "I2" | "F16" | "BF16" | "F32" | "MXFP4")
    };
    let from_name = parts.iter().position(|part| is_quant(part)).map(|start| {
        let suffix = parts[start + 1..].iter().copied().take_while(|part| {
            matches!(
                *part,
                "K" | "S" | "M" | "L" | "XL" | "XS" | "XXS" | "0" | "1" | "NL"
            )
        });
        std::iter::once(parts[start])
            .chain(suffix)
            .collect::<Vec<_>>()
            .join("_")
    });
    from_name
        .or_else(|| {
            let file_type = file_type?.as_u64()?;
            Some(
                match file_type {
                    0 => "F32",
                    1 => "F16",
                    2 => "Q4_0",
                    3 => "Q4_1",
                    7 => "Q8_0",
                    8 => "Q5_0",
                    9 => "Q5_1",
                    10 => "Q2_K",
                    11 => "Q3_K_S",
                    12 => "Q3_K_M",
                    13 => "Q3_K_L",
                    14 => "Q4_K_S",
                    15 => "Q4_K_M",
                    16 => "Q5_K_S",
                    17 => "Q5_K_M",
                    18 => "Q6_K",
                    19 => "IQ2_XXS",
                    20 => "IQ2_XS",
                    21 => "Q2_K_S",
                    22 => "IQ3_XS",
                    23 => "IQ3_XXS",
                    24 => "IQ1_S",
                    25 => "IQ4_NL",
                    26 => "IQ3_S",
                    27 => "IQ3_M",
                    28 => "IQ2_S",
                    29 => "IQ2_M",
                    30 => "IQ4_XS",
                    31 => "IQ1_M",
                    32 => "BF16",
                    36 => "TQ1_0",
                    37 => "TQ2_0",
                    38 => "MXFP4",
                    39 => "NVFP4",
                    40 => "Q1_0",
                    41 => "Q2_0",
                    other => return bonsai_file_type_label(other).map(str::to_string),
                }
                .to_string(),
            )
        })
        .or_else(|| tensor_bonsai_quant(tensors).map(str::to_string))
}

/// Draft file prefixes and the llama.cpp `--spec-type` each one needs.
const DRAFT_PREFIXES: [(&str, &str); 2] = [("mtp-", "draft-mtp"), ("dspark-", "draft-dspark")];

/// A draft model beside the model, such as `mtp-gemma-4-E2B-it.gguf` next to
/// `gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf`, or `dspark-Inkling-2-Mini-Q8_0.gguf`
/// next to `Inkling-2-Mini-GSQ-RCO-Q2_K_XL.gguf`.
fn find_draft_companion(model: &Path) -> Option<DraftCompanion> {
    let folder = model.parent()?;
    let stem = model.file_stem()?.to_string_lossy().to_ascii_lowercase();
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path != model && path.is_file())
        .collect();
    files.sort();
    files.into_iter().find_map(|path| {
        let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
        let name = name.strip_suffix(".gguf")?;
        DRAFT_PREFIXES.iter().find_map(|(prefix, spec_type)| {
            let family = name.strip_prefix(prefix)?;
            // The draft's own quantization may follow the family name.
            let without_quant = family.rsplit_once("-q").map_or(family, |(base, _)| base);
            let matches = [family, family.trim_end_matches("-it"), without_quant]
                .iter()
                .any(|family| !family.is_empty() && stem.starts_with(family));
            matches.then(|| DraftCompanion {
                path: path.clone(),
                spec_type: (*spec_type).to_string(),
            })
        })
    })
}

/// Strata folder: the pack's manifest carries the model's own config.
fn inspect_strata(path: &Path) -> Result<ModelInfo, ModelInfoError> {
    let pack = crate::strata::open_supported(path)
        .map_err(|error| ModelInfoError::Unsupported(format!("{error:#}")))?;
    let text = pack.config.get("text_config").unwrap_or(&pack.config);
    let number = |key: &str| text.get(key).and_then(serde_json::Value::as_u64);
    let layers = number("num_hidden_layers").unwrap_or(0) as u32;
    let looped = |key: &str| text.get("loop_config")?.get(key)?.as_u64();
    let local: Vec<u64> = text
        .get("local_layer_ids")
        .and_then(serde_json::Value::as_array)
        .map(|ids| ids.iter().filter_map(serde_json::Value::as_u64).collect())
        .unwrap_or_default();
    let window = number("sliding_window_size").map(|w| w as u32);
    let mut kv_layers = Vec::new();
    if let (Some(heads), Some(dim)) = (number("num_key_value_heads"), number("head_dim")) {
        for layer in 0..u64::from(layers) {
            // A looped layer keeps separate memory for every pass.
            let passes = match (looped("core_start"), looped("core_end")) {
                (Some(start), Some(end)) if (start..end).contains(&layer) => {
                    looped("num_passes").unwrap_or(1)
                }
                _ => 1,
            };
            kv_layers.push(KvLayer {
                layer: layer as u32,
                elements_per_token: heads * dim * 2 * passes,
                window: window.filter(|_| local.contains(&layer)),
            });
        }
    }
    Ok(ModelInfo {
        path: path.to_path_buf(),
        format: crate::engines::ModelFormat::Strata,
        name: path.file_name().map(|n| n.to_string_lossy().into_owned()),
        size_label: None,
        file_bytes: pack.file_bytes,
        layers,
        embedding_length: number("hidden_size").map(|v| v as u32),
        vocab_size: number("vocab_size").map(|v| v as u32),
        feed_forward_max: number("intermediate_size").map(|v| v as u32),
        trained_context: number("model_max_length"),
        quantization: pack.build.clone(),
        expert_count: number("n_routed_experts").map(|v| v as u32),
        experts_used: number("num_experts_per_tok").map(|v| v as u32),
        kv_layers,
        recurrent_state_bytes: 0,
        weights: WeightSplit {
            output: pack.file_bytes,
            ..WeightSplit::default()
        },
        draft_companion: None,
        recommended_sampling: crate::sampling::SamplingSettings::default(),
        input: crate::attachments::ModelInput::default(),
        architecture: pack.architecture,
    })
}

/// MLX folder: read `config.json` (text config nested for multimodal
/// models) and size the weights from the files on disk.
fn inspect_mlx(path: &Path) -> Result<ModelInfo, ModelInfoError> {
    let raw = std::fs::read(path.join("config.json"))?;
    if raw.len() > 4 * 1024 * 1024 {
        return Err(ModelInfoError::Corrupt("config.json is too large".into()));
    }
    let config: serde_json::Value = serde_json::from_slice(&raw)
        .map_err(|error| ModelInfoError::Corrupt(format!("config.json: {error}")))?;
    let text = config.get("text_config").unwrap_or(&config);
    let number = |key: &str| {
        text.get(key)
            .or_else(|| config.get(key))
            .and_then(serde_json::Value::as_u64)
    };
    let architecture = config
        .get("model_type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    let layers = number("num_hidden_layers").unwrap_or(0) as u32;
    let file_bytes = std::fs::read_dir(path)?
        .flatten()
        .filter_map(|entry| entry.metadata().ok().filter(|m| m.is_file()))
        .map(|metadata| metadata.len())
        .sum();
    let quantization = config
        .get("quantization")
        .and_then(|q| q.get("bits"))
        .and_then(serde_json::Value::as_u64)
        .map(|bits| format!("{bits}-bit"));
    let heads = number("num_attention_heads");
    let kv_heads = number("num_key_value_heads").or(heads);
    let head_dim =
        number("head_dim").or_else(|| Some(number("hidden_size")? / heads.filter(|&h| h > 0)?));
    let window = number("sliding_window").map(|w| w as u32);
    let shared = number("num_kv_shared_layers")
        .unwrap_or(0)
        .min(layers as u64) as usize;
    let layer_types: Option<Vec<bool>> = text
        .get("layer_types")
        .and_then(serde_json::Value::as_array)
        .map(|types| {
            types
                .iter()
                .map(|t| t.as_str().is_some_and(|t| t.contains("sliding")))
                .collect()
        });
    let mut kv_layers = Vec::new();
    if let (Some(kv_heads), Some(head_dim)) = (kv_heads, head_dim) {
        for layer in 0..(layers as usize).saturating_sub(shared) {
            let sliding = window.is_some()
                && layer_types
                    .as_ref()
                    .and_then(|types| types.get(layer).copied())
                    .unwrap_or(false);
            kv_layers.push(KvLayer {
                layer: layer as u32,
                elements_per_token: kv_heads * head_dim * 2,
                window: if sliding { window } else { None },
            });
        }
    }
    Ok(ModelInfo {
        path: path.to_path_buf(),
        format: crate::engines::ModelFormat::Mlx,
        name: path.file_name().map(|n| n.to_string_lossy().into_owned()),
        size_label: None,
        file_bytes,
        layers,
        embedding_length: number("hidden_size").map(|v| v as u32),
        vocab_size: number("vocab_size").map(|v| v as u32),
        feed_forward_max: number("intermediate_size").map(|v| v as u32),
        trained_context: number("max_position_embeddings"),
        quantization,
        expert_count: number("num_experts")
            .or_else(|| number("num_local_experts"))
            .map(|v| v as u32),
        experts_used: number("num_experts_per_tok").map(|v| v as u32),
        kv_layers,
        recurrent_state_bytes: 0,
        weights: WeightSplit {
            output: file_bytes,
            ..WeightSplit::default()
        },
        draft_companion: None,
        recommended_sampling: crate::sampling::SamplingSettings::from_generation_config(path),
        input: crate::attachments::input::mlx_input(path, &config),
        architecture,
    })
}

/// Inspect a GGUF header already buffered in memory (for example from a
/// bounded HTTP `Range` read before downloading a catalog model).
pub fn inspect_gguf_bytes(
    bytes: &[u8],
    total_file_bytes: u64,
    virtual_path: &Path,
) -> Result<ModelInfo, ModelInfoError> {
    let header = read_gguf(std::io::Cursor::new(bytes), total_file_bytes)?;
    header.into_model_info(virtual_path, total_file_bytes)
}

pub mod remote_fit;
pub use remote_fit::{assess_model_fit, probe_remote_gguf_fit, ModelFitSummary};

#[cfg(test)]
pub(crate) mod tests;
