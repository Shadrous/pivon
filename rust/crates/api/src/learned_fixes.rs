//! API surface for per-model learned tool & argument aliases (`2.3` / `2.4`).

use anyhow::Result;
use pivon_core::learned_fixes::{LearnedFix, LearnedFixStore};

fn open_store() -> LearnedFixStore {
    let config = crate::settings::get_config();
    LearnedFixStore::open(LearnedFixStore::default_path(&config.resolve_data_dir()))
}

pub fn list_learned_fixes(model: Option<&str>) -> Result<Vec<LearnedFix>> {
    Ok(open_store().list_active(model))
}

pub fn delete_learned_fix(id: &str) -> Result<bool> {
    open_store().delete_fix(id)
}

pub fn reset_learned_fixes(model: Option<&str>) -> Result<usize> {
    open_store().reset(model)
}
