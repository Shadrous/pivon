//! Curated Loop Head listing, verified downloads, compatibility checks,
//! and per-model depth management exposed through `pivon-api`.

use anyhow::{anyhow, bail, Result};
pub use pivon_core::config::ModelLoopHeadConfig;
use pivon_core::config::PivonConfig;
use pivon_core::engines::{check_loop_head_compatibility, EngineKind};
pub use pivon_core::loop_heads::{
    CuratedLoopHead, LoopDepth, LoopHeadError, LoopHeadStatus, VerifiedLoopHead,
};
use serde::{Deserialize, Serialize};
use tracing::warn;

/// Lightweight descriptor for the composer's `Loop: 2×` chip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveLoopHeadChip {
    pub id: String,
    pub name: String,
    pub depth: LoopDepth,
    pub max_loops: u8,
    pub label: String,
}

/// One curated Loop Head entry with installation, verification, and
/// model-compatibility state for Settings > Models.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CuratedLoopHeadItem {
    pub entry: CuratedLoopHead,
    pub installed: bool,
    pub verified: bool,
    pub error: Option<String>,
    pub compatible_with_model: bool,
    pub compatibility_issue: Option<String>,
}

/// Full Loop Head overview for the selected model and engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopHeadsOverview {
    pub model_file: String,
    pub engine_kind: EngineKind,
    pub engine_supported: bool,
    pub engine_message: Option<String>,
    pub internet_enabled: bool,
    pub selection: ModelLoopHeadConfig,
    pub items: Vec<CuratedLoopHeadItem>,
}

/// Return the composer chip descriptor only when the active model + engine
/// has a verified curated Loop Head attached and compatible.
pub fn active_loop_head_chip(config: &PivonConfig) -> Option<ActiveLoopHeadChip> {
    let selection = config.loop_head_config();
    let id = selection.loop_head_id.as_deref()?;
    let entry = pivon_core::loop_heads::find_curated_loop_head(id)?;
    if !config
        .engine
        .kind
        .supports_loop_heads(config.engine.external_loop_heads)
    {
        return None;
    }
    if check_loop_head_compatibility(
        &config.engine,
        &config.resolve_model_path(),
        entry,
        LoopDepth::Balanced,
    )
    .is_some()
    {
        return None;
    }
    pivon_core::loop_heads::verify_installed_loop_head(&config.resolve_data_dir(), id).ok()?;
    Some(ActiveLoopHeadChip {
        id: entry.id.clone(),
        name: entry.name.clone(),
        depth: selection.depth,
        max_loops: entry.max_loops,
        label: format!("Loop: {}", selection.depth.label(entry.max_loops)),
    })
}

/// Build the Settings > Models overview for `config` (reading model metadata
/// and verifying installed Loop Head SHA-256 digests).
pub fn loop_heads_overview(config: &PivonConfig) -> LoopHeadsOverview {
    let engine_supported = config
        .engine
        .kind
        .supports_loop_heads(config.engine.external_loop_heads);
    let engine_message = if engine_supported {
        None
    } else {
        Some(match config.engine.kind {
            EngineKind::LlamaCpp | EngineKind::BonsaiLlama => format!(
                "{} does not support curated Loop Heads yet. Switch to oMLX (Apple Silicon) to use Loop Heads.",
                config.engine.kind
            ),
            EngineKind::Omlx => {
                "oMLX is not available on this computer, so curated Loop Heads cannot run here."
                    .to_string()
            }
            EngineKind::OpenaiCompatible => {
                "External OpenAI-compatible servers require Loop Head opt-in in engine settings."
                    .to_string()
            }
        })
    };

    let model_path = config.resolve_model_path();
    let model_info = pivon_core::model_info::inspect_model_cached(&model_path).ok();
    let statuses = pivon_core::loop_heads::list_loop_head_statuses(&config.resolve_data_dir());

    let items = statuses
        .into_iter()
        .map(|status| {
            let compatible_with_model = model_info.as_ref().is_some_and(|info| {
                status.entry.is_compatible_with(
                    &info.architecture,
                    info.embedding_length,
                    Some(info.layers),
                )
            });
            let compatibility_issue = check_loop_head_compatibility(
                &config.engine,
                &model_path,
                &status.entry,
                LoopDepth::Balanced,
            )
            .map(|issue| issue.reason);
            CuratedLoopHeadItem {
                entry: status.entry,
                installed: status.installed,
                verified: status.verified,
                error: status.error,
                compatible_with_model,
                compatibility_issue,
            }
        })
        .collect();

    LoopHeadsOverview {
        model_file: config.model_file.clone(),
        engine_kind: config.engine.kind,
        engine_supported,
        engine_message,
        internet_enabled: config.internet_enabled,
        selection: config.loop_head_config(),
        items,
    }
}

/// Download and SHA-256-verify a curated Loop Head into `<data_dir>/loop_heads/<id>/`.
/// Enforces public-network policy before and during the request.
pub async fn download_curated_loop_head(id: &str) -> Result<VerifiedLoopHead> {
    let config = crate::settings::get_config();
    config.require_public_network("download curated loop head")?;
    let client = crate::setup::download::secure_model_download_client()?;
    pivon_core::loop_heads::download_curated_loop_head(&config, id, &client).await
}

/// Remove an installed curated Loop Head and detach it from any model configs.
pub async fn remove_curated_loop_head(id: &str) -> Result<PivonConfig> {
    let baseline = crate::settings::get_config();
    let mut requested = baseline.clone();
    requested
        .loop_heads
        .retain(|_, sel| sel.loop_head_id.as_deref() != Some(id));
    // Detach from the saved config first so a failed directory delete can
    // never leave a dangling loop_head_id pointing at a missing install.
    let saved = crate::desktop::save_quick_config(&baseline, &requested).await?;
    if let Err(error) =
        pivon_core::loop_heads::remove_installed_loop_head(&baseline.resolve_data_dir(), id)
    {
        warn!(
            "Loop head '{id}' was detached from the saved config but its installed directory could not be removed: {error}"
        );
        return Err(error.into());
    }
    Ok(saved)
}

fn apply_model_loop_head_to_config(
    config: &mut PivonConfig,
    model_file: &str,
    loop_head_id: Option<String>,
    depth: LoopDepth,
) -> Result<()> {
    let model_path = if model_file == config.model_file {
        config.resolve_model_path()
    } else {
        config.resolve_path(&config.model_path).join(model_file)
    };

    if let Some(id) = loop_head_id.as_deref() {
        let entry = pivon_core::loop_heads::find_curated_loop_head(id)
            .ok_or_else(|| anyhow!("loop head '{id}' is not in the curated allowlist"))?;
        if depth.is_active(entry.max_loops) {
            pivon_core::loop_heads::verify_installed_loop_head(&config.resolve_data_dir(), id)?;
            if let Some(issue) =
                check_loop_head_compatibility(&config.engine, &model_path, entry, depth)
            {
                bail!("{}", issue.reason);
            }
        }
    } else if depth != LoopDepth::Off {
        bail!("select a curated Loop Head before enabling loop depth");
    }

    config.set_loop_head_config(
        model_file,
        ModelLoopHeadConfig {
            loop_head_id,
            depth,
        },
    );
    Ok(())
}

/// Attach/detach a curated Loop Head and set its `LoopDepth` for `model_file`,
/// validating verification & compatibility when active and transparently
/// restarting the managed server if needed.
pub async fn set_model_loop_head(
    model_file: &str,
    loop_head_id: Option<String>,
    depth: LoopDepth,
) -> Result<PivonConfig> {
    let baseline = crate::settings::get_config();
    let mut requested = baseline.clone();
    apply_model_loop_head_to_config(&mut requested, model_file, loop_head_id, depth)?;
    crate::desktop::save_quick_config(&baseline, &requested).await
}

/// Update only the `LoopDepth` for `model_file` (keeping its attached Loop Head).
pub async fn set_model_loop_depth(model_file: &str, depth: LoopDepth) -> Result<PivonConfig> {
    let config = crate::settings::get_config();
    let current = config
        .loop_heads
        .get(model_file)
        .cloned()
        .unwrap_or_default();
    set_model_loop_head(model_file, current.loop_head_id, depth).await
}

/// Apply `--loops <1..4>` to `config` in-memory without mutating saved desktop settings,
/// failing closed if unsupported or unverified.
pub fn resolve_cli_loop_depth(config: &mut PivonConfig, num_loops: u8) -> Result<()> {
    if !(1..=4).contains(&num_loops) {
        bail!("--loops must be between 1 and 4 (got {num_loops})");
    }
    let model_file = config.model_file.clone();
    let current = config.loop_head_config();

    if num_loops == 1 {
        return apply_model_loop_head_to_config(
            config,
            &model_file,
            current.loop_head_id,
            LoopDepth::Off,
        );
    }

    let loop_head_id = if let Some(id) = current.loop_head_id {
        id
    } else {
        let overview = loop_heads_overview(config);
        let mut candidates: Vec<_> = overview
            .items
            .into_iter()
            .filter(|item| item.verified && item.compatible_with_model)
            .collect();
        if candidates.len() == 1 {
            candidates.remove(0).entry.id
        } else if candidates.is_empty() {
            bail!(
                "no verified curated Loop Head is attached or installed for '{}'",
                model_file
            );
        } else {
            bail!(
                "multiple compatible Loop Heads are installed for '{}'; select one in Settings > Models first",
                model_file
            );
        }
    };

    let entry = pivon_core::loop_heads::find_curated_loop_head(&loop_head_id)
        .ok_or_else(|| anyhow!("loop head '{loop_head_id}' is not in the curated allowlist"))?;
    let depth = LoopDepth::from_num_loops(num_loops, entry.max_loops);
    apply_model_loop_head_to_config(config, &model_file, Some(loop_head_id), depth)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pivon_core::engines::EngineKind;

    #[test]
    fn active_chip_is_none_without_attached_loop_head() {
        let config = PivonConfig::default();
        assert!(active_loop_head_chip(&config).is_none());
    }

    #[test]
    fn overview_explains_llamacpp_is_unsupported() {
        let mut config = PivonConfig::default();
        config.engine.kind = EngineKind::LlamaCpp;
        let overview = loop_heads_overview(&config);
        assert!(!overview.engine_supported);
        assert!(overview
            .engine_message
            .as_deref()
            .is_some_and(|m| m.contains("llama.cpp")));
        assert!(!overview.items.is_empty());
    }

    #[test]
    fn resolve_cli_loop_depth_rejects_out_of_range() {
        let mut config = PivonConfig::default();
        let err = resolve_cli_loop_depth(&mut config, 0).unwrap_err();
        assert!(err.to_string().contains("between 1 and 4"));
        let err = resolve_cli_loop_depth(&mut config, 5).unwrap_err();
        assert!(err.to_string().contains("between 1 and 4"));
    }
}
