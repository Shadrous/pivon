//! oMLX reads its per-model options from `model_settings.json`.

use super::OptionValues;
use crate::config::PivonConfig;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::path::Path;

pub(super) const SPECULATION: &str = "omlx-speculation";
pub(super) const MTP: &str = "mtp";
pub(super) const DFLASH: &str = "dflash";
pub(super) const VLM_MTP: &str = "vlm-mtp";
pub(super) const DRAFT_MODEL: &str = "omlx-draft-model";
pub(super) const KV_BITS: &str = "omlx-kv-bits";
pub(super) const KV_LAST_LAYER: &str = "omlx-kv-last-layer";
pub(super) const PREFILL: &str = "omlx-prefill";
pub(super) const NEURAL_ENGINE: &str = "neural-engine";
pub(super) const INT8: &str = "int8";
pub(super) const SPARSE_KEEP: &str = "omlx-sparse-keep";
pub(super) const SPARSE_MODEL: &str = "omlx-sparse-model";
pub(super) const MOE_RESIDENT: &str = "omlx-moe-resident";
pub(super) const GRAMMAR: &str = "omlx-grammar";

/// The layout of `model_settings.json` Pivon writes (oMLX 0.8).
const SETTINGS_VERSION: u32 = 4;

fn chosen<'a>(values: &'a OptionValues, id: &str) -> Option<&'a str> {
    super::OPTIONS
        .iter()
        .find(|option| option.id == id)?
        .value(values)
}

/// oMLX drops every setting of a model when two of them clash, so a clash is
/// caught here instead.
pub(super) fn problem(values: &OptionValues) -> Option<&'static str> {
    let has = |id| chosen(values, id).is_some();
    if chosen(values, SPECULATION) == Some(VLM_MTP) {
        if !has(DRAFT_MODEL) {
            return Some("Assistant decoding needs a draft model folder.");
        }
        if has(KV_BITS) || has(SPARSE_KEEP) || has(GRAMMAR) {
            return Some("Assistant decoding does not work with compressed conversation memory, partly read prompts or an answer grammar.");
        }
    }
    if has(MOE_RESIDENT) && has(SPECULATION) {
        return Some(
            "Keeping only some experts in memory does not work with speculative decoding.",
        );
    }
    if has(SPARSE_KEEP) && !has(SPARSE_MODEL) {
        return Some("Reading only part of long prompts needs a small model folder.");
    }
    None
}

/// Put the options of the selected model into `<base_path>/model_settings.json`,
/// keeping other models and every setting Pivon does not manage. A `null`
/// clears an earlier choice.
pub(crate) fn save_omlx_settings(
    config: &PivonConfig,
    base_path: &Path,
    model_id: &str,
) -> Result<()> {
    let values = config.engine_option_values();
    if let Some(problem) = problem(values) {
        anyhow::bail!("{problem} Change it in Settings > Advanced.");
    }
    let get = |id| chosen(values, id);
    let number = |id, default: f64| {
        get(id)
            .and_then(|value| value.parse::<f64>().ok())
            .unwrap_or(default)
    };
    let speculation = get(SPECULATION);
    let draft_for = |kind| get(DRAFT_MODEL).filter(|_| speculation == Some(kind));
    let grammar = get(GRAMMAR)
        .map(|path| {
            std::fs::read_to_string(path)
                .with_context(|| format!("cannot read the answer grammar {path}"))
        })
        .transpose()?;
    let settings = json!({
        "mtp_enabled": speculation == Some(MTP),
        "dflash_enabled": speculation == Some(DFLASH),
        "dflash_draft_model": draft_for(DFLASH),
        "vlm_mtp_enabled": speculation == Some(VLM_MTP),
        "vlm_mtp_draft_model": draft_for(VLM_MTP),
        "turboquant_kv_enabled": get(KV_BITS).is_some(),
        "turboquant_kv_bits": number(KV_BITS, 4.0),
        "turboquant_skip_last": get(KV_LAST_LAYER).is_none(),
        "qwen35_ane_prefill_enabled": get(PREFILL) == Some(NEURAL_ENGINE),
        "a8_prefill_enabled": get(PREFILL) == Some(INT8),
        "specprefill_enabled": get(SPARSE_KEEP).is_some(),
        "specprefill_draft_model": get(SPARSE_MODEL),
        "specprefill_keep_pct": number(SPARSE_KEEP, 0.2),
        "moe_expert_offload_enabled": get(MOE_RESIDENT).is_some(),
        "moe_expert_offload_resident_fraction": number(MOE_RESIDENT, 0.25),
        "guided_grammar_enabled": grammar.is_some(),
        "guided_grammar": grammar,
    });

    let path = base_path.join("model_settings.json");
    let mut root = std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .filter(|root| root["models"].is_object())
        .unwrap_or_else(|| json!({ "version": SETTINGS_VERSION, "models": {} }));
    let model = &mut root["models"][model_id];
    if !model.is_object() {
        *model = json!({});
    }
    for (name, value) in settings.as_object().into_iter().flatten() {
        model[name] = value.clone();
    }
    std::fs::write(&path, serde_json::to_string_pretty(&root)?)
        .with_context(|| format!("failed to write oMLX model settings at {}", path.display()))
}
