mod auto_thinking;
mod catalog;
pub(crate) mod download;
mod probe;

pub use auto_thinking::{auto_thinking_status, start_auto_thinking_install, AutoThinkingStatusDto};
pub use catalog::{
    list_model_presets, probe_preset_fit, ModelPresetDto, ModelPurpose, ModelTier,
};
pub use download::{
    cancel_active_model_downloads, cancel_model_download, get_model_download_status,
    start_model_download, ModelDownloadPhase, ModelDownloadStatusDto,
};
pub use probe::{
    get_setup_status, save_inference_runtime_path, DependencyState, DependencyStatusDto,
    SetupStatusDto,
};

#[cfg(test)]
mod tests;
