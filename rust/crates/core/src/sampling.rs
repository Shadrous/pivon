//! Sampling settings: the model's own recommendation unless the user set one.
//!
//! Model makers publish recommended sampling with the weights. GGUF files carry
//! it as `general.sampling.*` metadata, which llama-server applies by itself
//! when a request leaves the fields out; MLX folders carry it in the standard
//! `generation_config.json`, which oMLX does not apply, so Piertanova sends it.
//! Users who read a model card can override any field per model in advanced
//! settings. Nothing here picks values on its own.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::engines::EngineKind;

/// Optional sampling fields. `None` means "leave it to the model or server".
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SamplingSettings {
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<u32>,
    pub min_p: Option<f32>,
    pub presence_penalty: Option<f32>,
    pub repeat_penalty: Option<f32>,
}

impl SamplingSettings {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Each field from `self`, falling back to `fallback`.
    pub fn or(&self, fallback: &Self) -> Self {
        Self {
            temperature: self.temperature.or(fallback.temperature),
            top_p: self.top_p.or(fallback.top_p),
            top_k: self.top_k.or(fallback.top_k),
            min_p: self.min_p.or(fallback.min_p),
            presence_penalty: self.presence_penalty.or(fallback.presence_penalty),
            repeat_penalty: self.repeat_penalty.or(fallback.repeat_penalty),
        }
    }

    /// Request fields for this engine. llama.cpp names the repeat penalty
    /// `repeat_penalty`, oMLX and OpenAI-style servers `repetition_penalty`.
    pub fn request_fields(&self, engine: EngineKind) -> Map<String, Value> {
        let mut fields = Map::new();
        let mut put = |key: &str, value: Option<Value>| {
            if let Some(value) = value {
                fields.insert(key.to_string(), value);
            }
        };
        let number = |value: Option<f32>| value.map(|v| Value::from(f64::from(v)));
        put("temperature", number(self.temperature));
        put("top_p", number(self.top_p));
        put("top_k", self.top_k.map(Value::from));
        put("min_p", number(self.min_p));
        put("presence_penalty", number(self.presence_penalty));
        let repeat_key = match engine {
            EngineKind::LlamaCpp => "repeat_penalty",
            _ => "repetition_penalty",
        };
        put(repeat_key, number(self.repeat_penalty));
        fields
    }

    /// The model maker's recommendation from an MLX folder's
    /// `generation_config.json`. Missing or unreadable files give nothing.
    pub fn from_generation_config(folder: &Path) -> Self {
        let Ok(raw) = std::fs::read(folder.join("generation_config.json")) else {
            return Self::default();
        };
        if raw.len() > 256 * 1024 {
            return Self::default();
        }
        let Ok(config) = serde_json::from_slice::<Value>(&raw) else {
            return Self::default();
        };
        let float = |key: &str| config.get(key).and_then(Value::as_f64).map(|v| v as f32);
        let greedy = config.get("do_sample") == Some(&Value::Bool(false));
        Self {
            // `do_sample: false` means greedy decoding, which temperature 0 gives.
            temperature: if greedy {
                Some(0.0)
            } else {
                float("temperature")
            },
            top_p: float("top_p"),
            top_k: config
                .get("top_k")
                .and_then(Value::as_u64)
                .map(|v| v as u32),
            min_p: float("min_p"),
            presence_penalty: float("presence_penalty"),
            repeat_penalty: float("repetition_penalty"),
        }
    }
}

/// What to send for a model on an engine: the user's per-model overrides,
/// over the MLX folder's recommendation for oMLX. llama-server already
/// applies a GGUF's own `general.sampling.*` values when fields are left out,
/// and external servers keep their own settings, so for those only the
/// user's overrides go out.
pub fn effective_sampling(
    engine: EngineKind,
    model: &Path,
    overrides: &SamplingSettings,
) -> SamplingSettings {
    match engine {
        EngineKind::Omlx => overrides.or(&SamplingSettings::from_generation_config(model)),
        _ => *overrides,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(label: &str, json: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "piertanova-sampling-{label}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("generation_config.json"), json).unwrap();
        dir
    }

    #[test]
    fn generation_config_gives_the_vendor_values() {
        let dir = folder(
            "lfm3",
            r#"{"do_sample": true, "temperature": 0.1, "top_k": 50, "repetition_penalty": 1.1}"#,
        );
        let sampling = SamplingSettings::from_generation_config(&dir);
        assert_eq!(sampling.temperature, Some(0.1));
        assert_eq!(sampling.top_k, Some(50));
        assert_eq!(sampling.repeat_penalty, Some(1.1));
        assert_eq!(sampling.top_p, None);

        let greedy = folder("greedy", r#"{"do_sample": false, "temperature": 0.7}"#);
        assert_eq!(
            SamplingSettings::from_generation_config(&greedy).temperature,
            Some(0.0)
        );
        assert!(SamplingSettings::from_generation_config(Path::new("/nonexistent")).is_empty());
    }

    #[test]
    fn overrides_win_and_engines_get_their_own_field_names() {
        let dir = folder(
            "mix",
            r#"{"temperature": 0.1, "top_k": 50, "repetition_penalty": 1.1}"#,
        );
        let user = SamplingSettings {
            temperature: Some(0.6),
            ..Default::default()
        };
        let omlx = effective_sampling(EngineKind::Omlx, &dir, &user);
        assert_eq!(omlx.temperature, Some(0.6));
        assert_eq!(omlx.top_k, Some(50));
        let fields = omlx.request_fields(EngineKind::Omlx);
        assert!(fields.contains_key("repetition_penalty"));
        assert!(!fields.contains_key("repeat_penalty"));

        // llama.cpp applies the GGUF's own values; only overrides are sent.
        let llama = effective_sampling(EngineKind::LlamaCpp, &dir, &user);
        assert_eq!(llama, user);
        let fields = SamplingSettings {
            repeat_penalty: Some(1.05),
            ..Default::default()
        }
        .request_fields(EngineKind::LlamaCpp);
        assert!(fields.contains_key("repeat_penalty"));
        assert!(SamplingSettings::default()
            .request_fields(EngineKind::LlamaCpp)
            .is_empty());
    }
}
