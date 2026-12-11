//! Persist opt-in modules through the normal configuration transition.

use anyhow::Result;
pub use pivon_core::extras::{Module, MODULES};
use std::collections::BTreeSet;

pub fn set_enabled(module: Module, enabled: bool) -> Result<BTreeSet<String>> {
    crate::settings::update_config(|config| {
        if enabled {
            config.enabled_extras.insert(module.id().to_owned());
        } else {
            config.enabled_extras.remove(module.id());
        }
        Ok(())
    })
    .map(|config| config.enabled_extras)
}
