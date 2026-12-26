mod catalog;
pub(crate) mod download;
mod probe;
mod recommend;

pub use catalog::{list_model_presets, probe_preset_fit, ModelPresetDto, ModelPurpose, ModelTier};
pub use download::{
    cancel_active_model_downloads, cancel_model_download, get_model_download_status,
    start_model_download, ModelDownloadPhase, ModelDownloadStatusDto,
};
pub(crate) use probe::gguf_status;
pub use probe::{
    apply_setup_options, get_setup_status, save_inference_runtime_path, DependencyState,
    DependencyStatusDto, SetupApplyOptions, SetupLoopHeadDto, SetupStatusDto,
};

#[cfg(test)]
mod tests;
