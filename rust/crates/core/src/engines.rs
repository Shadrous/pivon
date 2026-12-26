//! Pluggable inference engines and model compatibility.
//!
//! The engine that serves a model is user-selected. This module owns the
//! engine catalog (what each engine can serve), model-format detection, and the
//! compatibility check that setup, settings and runtime startup all use. An
//! incompatible engine/model pair is never silently accepted: the check returns
//! a structured issue with the reason and the choices the user can make.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};

/// Inference engine kind. `LlamaCpp` is the default for existing profiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum EngineKind {
    /// Managed `llama-server` child (GGUF models).
    #[default]
    LlamaCpp,
    /// Managed PrismML ternary `llama-server` fork (`PTQ1_0`, `PQ2_0`, and standard GGUFs).
    BonsaiLlama,
    /// Managed `omlx serve` child (MLX models, Apple Silicon only).
    Omlx,
    /// Managed Strata server (`.strata` packs of the Inkling 2 family only).
    Strata,
    /// A user-run OpenAI-compatible server. Never spawned, adopted or stopped
    /// by Pivon; models are whatever that server provides.
    OpenaiCompatible,
}

impl EngineKind {
    pub const ALL: [EngineKind; 5] = [
        EngineKind::LlamaCpp,
        EngineKind::BonsaiLlama,
        EngineKind::Omlx,
        EngineKind::Strata,
        EngineKind::OpenaiCompatible,
    ];

    pub fn display_name(self) -> &'static str {
        match self {
            EngineKind::LlamaCpp => "llama.cpp",
            EngineKind::BonsaiLlama => "Bonsai llama.cpp",
            EngineKind::Omlx => "oMLX",
            EngineKind::Strata => "Strata",
            EngineKind::OpenaiCompatible => "external OpenAI-compatible server",
        }
    }

    /// Whether this engine uses the managed `llama-server` CLI, KV-cache, and
    /// HTTP contract (`LlamaCpp` or `BonsaiLlama`).
    pub fn is_llama_server(self) -> bool {
        matches!(self, EngineKind::LlamaCpp | EngineKind::BonsaiLlama)
    }

    /// Whether Pivon owns this engine's process lifecycle.
    pub fn is_managed(self) -> bool {
        !matches!(self, EngineKind::OpenaiCompatible)
    }

    /// Whether the engine can run on the current host at all.
    pub fn available_on_this_platform(self) -> bool {
        match self {
            EngineKind::Omlx => cfg!(all(target_os = "macos", target_arch = "aarch64")),
            // Strata publishes an Inkling 2 engine for these three.
            EngineKind::Strata => cfg!(any(
                all(target_os = "macos", target_arch = "aarch64"),
                all(target_os = "linux", target_arch = "x86_64"),
                all(target_os = "windows", target_arch = "x86_64"),
            )),
            EngineKind::LlamaCpp | EngineKind::BonsaiLlama | EngineKind::OpenaiCompatible => true,
        }
    }

    /// Whether this engine can serve a local model of `format` in `role`.
    /// External servers manage their own models, so local formats do not apply.
    pub fn supports(self, format: ModelFormat, role: ModelRole) -> bool {
        match self {
            EngineKind::LlamaCpp | EngineKind::BonsaiLlama => format == ModelFormat::Gguf,
            EngineKind::Omlx => {
                // oMLX documents GGUF only through a separate external engine;
                // until that path is verified, admit MLX only.
                let _ = role;
                format == ModelFormat::Mlx
            }
            EngineKind::Strata => format == ModelFormat::Strata && role == ModelRole::Chat,
            EngineKind::OpenaiCompatible => true,
        }
    }

    /// Engines that can serve `format`, available here, in catalog order.
    pub fn engines_for(format: ModelFormat, role: ModelRole) -> Vec<EngineKind> {
        Self::ALL
            .into_iter()
            .filter(|engine| engine.is_managed())
            .filter(|engine| engine.available_on_this_platform())
            .filter(|engine| engine.supports(format, role))
            .collect()
    }

    /// Health route used to decide that a server is ready.
    pub fn health_path(self) -> &'static str {
        match self {
            EngineKind::LlamaCpp
            | EngineKind::BonsaiLlama
            | EngineKind::Omlx
            | EngineKind::Strata => "/health",
            EngineKind::OpenaiCompatible => "/v1/models",
        }
    }

    /// Whether this engine supports curated Loop Heads (`num_loops > 1`).
    ///
    /// - `Omlx`: supported transparently on Apple Silicon via `scripts/mlx_loop_server/server.py`.
    /// - `OpenaiCompatible`: supported when the external server advertises loop capability
    ///   or the user opts in (`external_loop_heads`).
    /// - `LlamaCpp` / `BonsaiLlama` / `Strata`: explicitly `false` (fail closed; never silently drop `num_loops`).
    pub fn supports_loop_heads(self, external_opted_in: bool) -> bool {
        match self {
            EngineKind::Omlx => self.available_on_this_platform(),
            EngineKind::OpenaiCompatible => external_opted_in,
            EngineKind::LlamaCpp | EngineKind::BonsaiLlama | EngineKind::Strata => false,
        }
    }
}

impl fmt::Display for EngineKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name())
    }
}

/// Speculative decoding mode for managed `oMLX` models (`model_settings.json`).
///
/// oMLX enforces that `mtp_enabled` and `dflash_enabled` are mutually exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OmlxSpeculativeMode {
    #[default]
    Off,
    /// Native multi-token prediction (`mtp_enabled = true`).
    Mtp,
    /// DFlash speculative decoding (`dflash_enabled = true`, e.g. Qwen3.5 MLX).
    Dflash,
}

fn default_omlx_paged_ssd_cache() -> bool {
    true
}

fn default_omlx_paged_ssd_cache_max_gb() -> u32 {
    8
}

/// Engine selection in the user configuration (`[engine]` table).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EngineSettings {
    /// Engine that serves the chat model.
    pub kind: EngineKind,
    /// Optional explicit Bonsai `llama-server` executable (`PrismML-Eng/llama.cpp`).
    /// When unset, Pivon uses `<data_dir>/engines/bonsai-llama/llama-server[.exe]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bonsai_server_path: Option<PathBuf>,
    /// Optional explicit `omlx` executable. When unset, `PATH` and the
    /// Homebrew prefix are searched.
    pub omlx_executable: Option<PathBuf>,
    /// Enable oMLX paged SSD prefix KV cache (`--paged-ssd-cache-dir`).
    #[serde(default = "default_omlx_paged_ssd_cache")]
    pub omlx_paged_ssd_cache: bool,
    /// Cap for oMLX paged SSD KV cache in GB (`--paged-ssd-cache-max-size`).
    #[serde(default = "default_omlx_paged_ssd_cache_max_gb")]
    pub omlx_paged_ssd_cache_max_gb: u32,
    /// Speculative decoding mode written to `<base_path>/model_settings.json`.
    #[serde(default)]
    pub omlx_speculative_mode: OmlxSpeculativeMode,
    /// Use the DFlash 2 drafter beside a Strata pack.
    pub strata_drafting: bool,
    /// How llama.cpp stores conversation memory (KV cache).
    pub kv_cache: crate::tuning::KvCacheType,
    /// Use a draft model beside the chat model (`mtp-*.gguf` or
    /// `dspark-*.gguf`) for speculative decoding, when the llama.cpp build supports it.
    pub speculative: bool,
    /// Constrain llama.cpp's lazy tool-call grammar with `additionalProperties: false`
    /// on tool parameter schemas (`1.18`). Prose and `<think>` remain unconstrained.
    #[serde(default)]
    pub strict_tool_grammars: bool,
    /// llama.cpp requests served at once, each with the full context
    /// (`-np N`, `-c N×context`, separate KV per slot). Unset keeps
    /// llama.cpp's own default, where slots share one context pool. The eval
    /// harness sets it to run cases concurrently; it is not shown in Settings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parallel_slots: Option<u32>,
    /// What an external OpenAI-compatible server's model reads besides
    /// text. Pivon cannot inspect such a model, so nothing is offered until
    /// the user says so.
    #[serde(skip_serializing_if = "crate::attachments::InputModalities::is_none")]
    pub external_modalities: crate::attachments::InputModalities,
    /// Whether an external OpenAI-compatible server supports `num_loops`
    /// (advertised by the server or opted in by the user).
    #[serde(default)]
    pub external_loop_heads: bool,
}

impl Default for EngineSettings {
    fn default() -> Self {
        Self {
            kind: EngineKind::LlamaCpp,
            bonsai_server_path: None,
            omlx_executable: None,
            omlx_paged_ssd_cache: default_omlx_paged_ssd_cache(),
            omlx_paged_ssd_cache_max_gb: default_omlx_paged_ssd_cache_max_gb(),
            omlx_speculative_mode: OmlxSpeculativeMode::Off,
            strata_drafting: true,
            kv_cache: crate::tuning::KvCacheType::default(),
            speculative: false,
            strict_tool_grammars: false,
            parallel_slots: None,
            external_modalities: crate::attachments::InputModalities::default(),
            external_loop_heads: false,
        }
    }
}

/// On-disk model format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelFormat {
    /// A single `.gguf` file.
    Gguf,
    /// A directory with `config.json` and safetensors weights (MLX layout).
    Mlx,
    /// A directory with one `.strata` pack and its tokenizer files.
    Strata,
}

impl ModelFormat {
    pub fn display_name(self) -> &'static str {
        match self {
            ModelFormat::Gguf => "GGUF",
            ModelFormat::Mlx => "MLX",
            ModelFormat::Strata => "Strata",
        }
    }

    /// Indefinite article as the name is spoken ("a GGUF", "an MLX").
    fn article(self) -> &'static str {
        match self {
            ModelFormat::Gguf | ModelFormat::Strata => "a",
            ModelFormat::Mlx => "an",
        }
    }
}

/// What a model is used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelRole {
    Chat,
    Embedding,
}

impl ModelRole {
    pub fn display_name(self) -> &'static str {
        match self {
            ModelRole::Chat => "chat",
            ModelRole::Embedding => "embedding",
        }
    }
}

/// Why a model path could not be classified.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum ModelFormatError {
    NotFound { path: PathBuf },
    Unrecognized { path: PathBuf },
}

impl fmt::Display for ModelFormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ModelFormatError::NotFound { path } => {
                write!(f, "model not found at {}", path.display())
            }
            ModelFormatError::Unrecognized { path } => write!(
                f,
                "{} is not a .gguf file, an MLX folder (config.json and .safetensors weights) or a Strata folder (one .strata pack)",
                path.display()
            ),
        }
    }
}

/// Classify a model by what is on disk. Never guesses from the name alone.
pub fn detect_model_format(path: &Path) -> Result<ModelFormat, ModelFormatError> {
    if path.is_file() {
        let is_gguf = path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("gguf"));
        return if is_gguf {
            Ok(ModelFormat::Gguf)
        } else {
            Err(ModelFormatError::Unrecognized {
                path: path.to_path_buf(),
            })
        };
    }
    if path.is_dir() {
        if !matches!(crate::strata::find_pack(path), Ok(None)) {
            return Ok(ModelFormat::Strata);
        }
        let has_config = path.join("config.json").is_file();
        let has_safetensors = std::fs::read_dir(path)
            .map(|entries| {
                entries.flatten().any(|entry| {
                    entry
                        .path()
                        .extension()
                        .and_then(|extension| extension.to_str())
                        .is_some_and(|extension| extension.eq_ignore_ascii_case("safetensors"))
                })
            })
            .unwrap_or(false);
        return if has_config && has_safetensors {
            Ok(ModelFormat::Mlx)
        } else {
            Err(ModelFormatError::Unrecognized {
                path: path.to_path_buf(),
            })
        };
    }
    Err(ModelFormatError::NotFound {
        path: path.to_path_buf(),
    })
}

/// A choice offered to the user when a selection is incompatible.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Resolution {
    /// Use `engine` for this role instead (installing it first if needed).
    SwitchEngine { engine: EngineKind },
    /// Pick a different model for this role.
    ChooseAnotherModel { role: ModelRole },
}

impl Resolution {
    pub fn describe(&self) -> String {
        match self {
            Resolution::SwitchEngine { engine } => format!("switch to {engine}"),
            Resolution::ChooseAnotherModel { role } => {
                format!("choose a different {} model", role.display_name())
            }
        }
    }
}

/// One incompatibility, ready to show as a prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompatibilityIssue {
    pub role: ModelRole,
    pub engine: EngineKind,
    pub model_path: PathBuf,
    /// Detected format, or `None` when the model is missing or unrecognized.
    pub format: Option<ModelFormat>,
    pub reason: String,
    pub resolutions: Vec<Resolution>,
}

impl fmt::Display for CompatibilityIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.reason)?;
        if !self.resolutions.is_empty() {
            let options = self
                .resolutions
                .iter()
                .map(Resolution::describe)
                .collect::<Vec<_>>()
                .join(", or ");
            write!(f, " Options: {options}.")?;
        }
        Ok(())
    }
}

/// Typed error carried through `anyhow` so callers (GUI, CLI) can downcast and
/// render the structured prompt instead of a plain message.
#[derive(Debug, Clone)]
pub struct EngineCompatibilityError(pub CompatibilityIssue);

impl fmt::Display for EngineCompatibilityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for EngineCompatibilityError {}

/// Check one model for one role against one engine.
///
/// `other_role_engine` is the engine serving the other role; it decides
/// whether "run a second engine" is a distinct choice from "switch".
pub fn check_model(
    role: ModelRole,
    engine: EngineKind,
    _other_role_engine: EngineKind,
    model_path: &Path,
) -> Option<CompatibilityIssue> {
    let model_name = model_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| model_path.display().to_string());

    if !engine.available_on_this_platform() {
        let resolutions = EngineKind::ALL
            .into_iter()
            .filter(|candidate| *candidate != engine && candidate.available_on_this_platform())
            .map(|candidate| Resolution::SwitchEngine { engine: candidate })
            .collect();
        return Some(CompatibilityIssue {
            role,
            engine,
            model_path: model_path.to_path_buf(),
            format: None,
            reason: format!("{engine} is not available on this computer."),
            resolutions,
        });
    }
    if !engine.is_managed() {
        // External servers own their model selection.
        return None;
    }
    if role == ModelRole::Embedding && pivon_memory::is_valid_onnx_embedder_dir(model_path) {
        return None;
    }

    let format = match detect_model_format(model_path) {
        Ok(format) => format,
        Err(error) => {
            return Some(CompatibilityIssue {
                role,
                engine,
                model_path: model_path.to_path_buf(),
                format: None,
                reason: format!("The {} model is unusable: {error}.", role.display_name()),
                resolutions: vec![Resolution::ChooseAnotherModel { role }],
            });
        }
    };
    if engine.supports(format, role) {
        if format == ModelFormat::Strata {
            if let Err(error) = crate::strata::open_supported(model_path) {
                return Some(CompatibilityIssue {
                    role,
                    engine,
                    model_path: model_path.to_path_buf(),
                    format: Some(format),
                    reason: format!("{model_name} can't be used: {error:#}."),
                    resolutions: vec![Resolution::ChooseAnotherModel { role }],
                });
            }
        }
        if format == ModelFormat::Gguf && engine == EngineKind::LlamaCpp {
            if let Some(quant) = crate::model_info::gguf_bonsai_quant(model_path) {
                return Some(CompatibilityIssue {
                    role,
                    engine,
                    model_path: model_path.to_path_buf(),
                    format: Some(format),
                    reason: format!(
                        "{model_name} uses PrismML's {quant} quantization; standard {engine} can't load it. Switch to {} to run it.",
                        EngineKind::BonsaiLlama
                    ),
                    resolutions: vec![
                        Resolution::SwitchEngine {
                            engine: EngineKind::BonsaiLlama,
                        },
                        Resolution::ChooseAnotherModel { role },
                    ],
                });
            }
        }
        return None;
    }

    let mut resolutions = Vec::new();
    let requires_bonsai =
        format == ModelFormat::Gguf && crate::model_info::gguf_bonsai_quant(model_path).is_some();
    for candidate in EngineKind::engines_for(format, role) {
        if candidate == engine {
            continue;
        }
        if requires_bonsai && candidate == EngineKind::LlamaCpp {
            continue;
        }
        resolutions.push(Resolution::SwitchEngine { engine: candidate });
    }
    resolutions.push(Resolution::ChooseAnotherModel { role });

    Some(CompatibilityIssue {
        role,
        engine,
        model_path: model_path.to_path_buf(),
        format: Some(format),
        reason: format!(
            "{model_name} is {} {} {} model; {engine} can't run it.",
            format.article(),
            format.display_name(),
            role.display_name()
        ),
        resolutions,
    })
}

/// Check the chat and embedding selections separately.
pub fn check_selection(
    settings: &EngineSettings,
    chat_model: &Path,
    embedding_model: Option<&Path>,
) -> Vec<CompatibilityIssue> {
    let mut issues = Vec::new();
    if let Some(issue) = check_model(
        ModelRole::Chat,
        settings.kind,
        EngineKind::LlamaCpp,
        chat_model,
    ) {
        issues.push(issue);
    }
    if let Some(embedding_model) = embedding_model {
        if let Some(issue) = check_model(
            ModelRole::Embedding,
            EngineKind::LlamaCpp,
            settings.kind,
            embedding_model,
        ) {
            issues.push(issue);
        }
    }
    issues
}

/// Verify that the selected engine and chat model can run a curated Loop Head
/// at `depth`. Fails closed with a structured [`CompatibilityIssue`] whenever
/// `depth != Off` and the engine or model cannot honor `num_loops`.
pub fn check_loop_head_compatibility(
    settings: &EngineSettings,
    model_path: &Path,
    entry: &crate::loop_heads::CuratedLoopHead,
    depth: crate::loop_heads::LoopDepth,
) -> Option<CompatibilityIssue> {
    if !depth.is_active(entry.max_loops) {
        return None;
    }
    let engine = settings.kind;
    if !engine.supports_loop_heads(settings.external_loop_heads) {
        let mut resolutions = Vec::new();
        if EngineKind::Omlx.available_on_this_platform() && engine != EngineKind::Omlx {
            resolutions.push(Resolution::SwitchEngine {
                engine: EngineKind::Omlx,
            });
        }
        let reason = match engine {
            EngineKind::LlamaCpp | EngineKind::BonsaiLlama | EngineKind::Strata => format!(
                "{engine} does not support curated Loop Heads yet; switch to oMLX (Apple Silicon) or set Loop Depth to Off."
            ),
            EngineKind::Omlx => format!(
                "{engine} is not available on this computer, so Loop Head '{}' cannot run.",
                entry.name
            ),
            EngineKind::OpenaiCompatible => format!(
                "External OpenAI-compatible server has not advertised or opted into Loop Head support for '{}'.",
                entry.name
            ),
        };
        return Some(CompatibilityIssue {
            role: ModelRole::Chat,
            engine,
            model_path: model_path.to_path_buf(),
            format: detect_model_format(model_path).ok(),
            reason,
            resolutions,
        });
    }

    if engine == EngineKind::Omlx {
        match detect_model_format(model_path) {
            Ok(ModelFormat::Mlx) => {}
            other => {
                return Some(CompatibilityIssue {
                    role: ModelRole::Chat,
                    engine,
                    model_path: model_path.to_path_buf(),
                    format: other.ok(),
                    reason: format!(
                        "Loop Head '{}' requires an MLX model directory when running on oMLX.",
                        entry.name
                    ),
                    resolutions: vec![Resolution::ChooseAnotherModel {
                        role: ModelRole::Chat,
                    }],
                });
            }
        }
        if let Ok(info) = crate::model_info::inspect_model_cached(model_path) {
            if !entry.is_compatible_with(
                &info.architecture,
                info.embedding_length,
                Some(info.layers),
            ) {
                return Some(CompatibilityIssue {
                    role: ModelRole::Chat,
                    engine,
                    model_path: model_path.to_path_buf(),
                    format: Some(info.format),
                    reason: format!(
                        "Loop Head '{}' (architecture '{}', hidden_size {}) is not compatible with model '{}' (architecture '{}').",
                        entry.name,
                        entry.architecture,
                        entry.hidden_size,
                        info.name.as_deref().unwrap_or("unknown"),
                        info.architecture
                    ),
                    resolutions: vec![Resolution::ChooseAnotherModel {
                        role: ModelRole::Chat,
                    }],
                });
            }
        }
    }

    None
}

/// Locate the `omlx` executable: explicit setting, then `PATH`, then the
/// Homebrew prefix. Returns `None` when oMLX is not installed.
pub fn find_omlx_executable(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return path.is_file().then(|| path.to_path_buf());
    }
    let from_path = std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join("omlx"))
            .find(|candidate| candidate.is_file())
    });
    from_path.or_else(|| {
        ["/opt/homebrew/bin/omlx", "/usr/local/bin/omlx"]
            .into_iter()
            .map(PathBuf::from)
            .find(|candidate| candidate.is_file())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempModels(PathBuf);

    impl TempModels {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "pivon-engines-{name}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        fn gguf(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, b"GGUF").unwrap();
            path
        }

        fn mlx(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("config.json"), b"{}").unwrap();
            std::fs::write(path.join("model.safetensors"), b"").unwrap();
            path
        }
    }

    impl Drop for TempModels {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn detects_gguf_files_and_mlx_folders_from_disk() {
        let models = TempModels::new("detect");
        assert_eq!(
            detect_model_format(&models.gguf("chat.GGUF")),
            Ok(ModelFormat::Gguf)
        );
        assert_eq!(
            detect_model_format(&models.mlx("LFM3-MLX")),
            Ok(ModelFormat::Mlx)
        );

        let notes = models.0.join("notes.txt");
        std::fs::write(&notes, b"x").unwrap();
        assert!(matches!(
            detect_model_format(&notes),
            Err(ModelFormatError::Unrecognized { .. })
        ));
        let half = models.0.join("half");
        std::fs::create_dir_all(&half).unwrap();
        std::fs::write(half.join("config.json"), b"{}").unwrap();
        assert!(matches!(
            detect_model_format(&half),
            Err(ModelFormatError::Unrecognized { .. })
        ));
        assert!(matches!(
            detect_model_format(&models.0.join("missing")),
            Err(ModelFormatError::NotFound { .. })
        ));
    }

    #[test]
    fn mlx_chat_model_on_llama_prompts_with_reason_and_choices() {
        let models = TempModels::new("mlx-on-llama");
        let chat = models.mlx("LFM3-Omni-2B-MLX-8bit");
        let settings = EngineSettings::default();

        let issues = check_selection(&settings, &chat, None);
        assert_eq!(issues.len(), 1);
        let issue = &issues[0];
        assert_eq!(issue.role, ModelRole::Chat);
        assert_eq!(issue.format, Some(ModelFormat::Mlx));
        assert_eq!(
            issue.reason,
            "LFM3-Omni-2B-MLX-8bit is an MLX chat model; llama.cpp can't run it."
        );
        let expected_last = Resolution::ChooseAnotherModel {
            role: ModelRole::Chat,
        };
        assert_eq!(issue.resolutions.last(), Some(&expected_last));
        if EngineKind::Omlx.available_on_this_platform() {
            assert_eq!(
                issue.resolutions,
                vec![
                    Resolution::SwitchEngine {
                        engine: EngineKind::Omlx
                    },
                    expected_last,
                ]
            );
        } else {
            assert_eq!(issue.resolutions, vec![expected_last]);
        }
    }

    #[test]
    fn missing_model_asks_for_another_model_and_external_server_skips_format() {
        let models = TempModels::new("missing");
        let missing = models.0.join("gone.gguf");
        let issue = check_model(
            ModelRole::Chat,
            EngineKind::LlamaCpp,
            EngineKind::LlamaCpp,
            &missing,
        )
        .expect("missing model is an issue");
        assert_eq!(issue.format, None);
        assert_eq!(
            issue.resolutions,
            vec![Resolution::ChooseAnotherModel {
                role: ModelRole::Chat
            }]
        );
        assert!(issue
            .to_string()
            .contains("Options: choose a different chat model."));

        assert_eq!(
            check_model(
                ModelRole::Chat,
                EngineKind::OpenaiCompatible,
                EngineKind::LlamaCpp,
                &missing
            ),
            None
        );
    }

    #[test]
    fn engine_settings_default_preserves_existing_llama_profiles() {
        let parsed: EngineSettings = toml::from_str("").unwrap();
        assert_eq!(parsed, EngineSettings::default());
        let parsed: EngineSettings = toml::from_str(
            "kind = \"omlx\"\nembedding_kind = \"omlx\"\nembedding_dimension = 768\n",
        )
        .unwrap();
        assert_eq!(parsed.kind, EngineKind::Omlx);

        let bonsai: EngineSettings = toml::from_str(
            "kind = \"bonsai_llama\"\nbonsai_server_path = \"/opt/bonsai/llama-server\"\n",
        )
        .unwrap();
        assert_eq!(bonsai.kind, EngineKind::BonsaiLlama);
        assert_eq!(
            bonsai.bonsai_server_path.as_deref(),
            Some(Path::new("/opt/bonsai/llama-server"))
        );
        let serialized = toml::to_string(&bonsai).unwrap();
        assert!(serialized.contains("kind = \"bonsai_llama\""));
    }

    #[test]
    fn ptq1_and_pq2_ggufs_prompt_switch_to_bonsai_on_upstream_llama() {
        let models = TempModels::new("bonsai-compat");
        let ptq1 = models.gguf("Ternary-Bonsai-2.5-27B-PTQ1_0.gguf");
        let pq2 = models.gguf("Ternary-Bonsai-2.5-27B-PQ2_0.gguf");
        let q2 = models.gguf("Ternary-Bonsai-2.5-27B-Q2_0.gguf");

        for (path, label) in [(&ptq1, "PTQ1_0"), (&pq2, "PQ2_0")] {
            let issue = check_model(
                ModelRole::Chat,
                EngineKind::LlamaCpp,
                EngineKind::LlamaCpp,
                path,
            )
            .expect("upstream llama.cpp should reject PrismML ternary quant");
            assert!(issue.reason.contains(label), "{}", issue.reason);
            assert!(
                issue.reason.contains("Bonsai llama.cpp"),
                "{}",
                issue.reason
            );
            assert_eq!(
                issue.resolutions,
                vec![
                    Resolution::SwitchEngine {
                        engine: EngineKind::BonsaiLlama
                    },
                    Resolution::ChooseAnotherModel {
                        role: ModelRole::Chat
                    },
                ]
            );

            // BonsaiLlama accepts both PTQ1_0 and PQ2_0.
            assert_eq!(
                check_model(
                    ModelRole::Chat,
                    EngineKind::BonsaiLlama,
                    EngineKind::LlamaCpp,
                    path,
                ),
                None
            );
        }

        // Standard Q2_0 works on both upstream LlamaCpp and BonsaiLlama.
        assert_eq!(
            check_model(
                ModelRole::Chat,
                EngineKind::LlamaCpp,
                EngineKind::LlamaCpp,
                &q2,
            ),
            None
        );
        assert_eq!(
            check_model(
                ModelRole::Chat,
                EngineKind::BonsaiLlama,
                EngineKind::LlamaCpp,
                &q2,
            ),
            None
        );
    }
}
