//! Install curated rule packs and persist their activation in the active profile.

use anyhow::{bail, Context, Result};
use pivon_core::config::PivonConfig;
use pivon_core::extras::MAX_PACK_BYTES;
pub use pivon_core::extras::{Module, MODULES};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

pub fn installed(config: &PivonConfig) -> BTreeSet<String> {
    let directory = config.resolve_data_dir();
    MODULES
        .iter()
        .filter(|info| info.module.read_installed(&directory).is_ok())
        .map(|info| info.module.id().to_owned())
        .collect()
}

pub async fn install(module: Module) -> Result<BTreeSet<String>> {
    let config = crate::settings::get_config();
    let directory = config.resolve_data_dir();
    if module.read_installed(&directory).is_ok() {
        return set_enabled(module, true);
    }
    config.require_public_network("Pivon Extras installation")?;
    let bytes =
        pivon_tools::run_with_public_policy(download(module), "Pivon Extras installation").await?;
    tokio::task::spawn_blocking(move || {
        crate::settings::update_config(|config| {
            if config.resolve_data_dir() != directory {
                bail!(
                    "The profile data folder changed during installation. Retry from Extensions."
                );
            }
            config.require_public_network("Pivon Extras installation")?;
            install_verified(module, &directory, &bytes)?;
            config.enabled_extras.insert(module.id().to_owned());
            Ok(())
        })
        .map(|config| config.enabled_extras)
    })
    .await?
}

pub fn set_enabled(module: Module, enabled: bool) -> Result<BTreeSet<String>> {
    crate::settings::update_config(|config| {
        if enabled {
            module
                .read_installed(&config.resolve_data_dir())
                .context("Install this extra first")?;
            config.enabled_extras.insert(module.id().to_owned());
        } else {
            config.enabled_extras.remove(module.id());
        }
        Ok(())
    })
    .map(|config| config.enabled_extras)
}

async fn download(module: Module) -> Result<Vec<u8>> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()?;
    let mut response = client.get(module.download_url()).send().await?;
    if !response.status().is_success() {
        bail!("Pivon Extras returned HTTP {}", response.status().as_u16());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len() + chunk.len() > MAX_PACK_BYTES {
            bail!("Pivon Extras package exceeds the size limit");
        }
        bytes.extend_from_slice(&chunk);
    }
    module.verify(&bytes)?;
    Ok(bytes)
}

fn install_verified(module: Module, directory: &Path, bytes: &[u8]) -> Result<()> {
    module.verify(bytes)?;
    let destination = module.installed_path(directory);
    let parent = destination.parent().context("Missing extras directory")?;
    std::fs::create_dir_all(parent)?;
    let temporary = parent.join(format!(".{}.part", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, &destination)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejected_package_never_creates_an_installation() {
        let directory =
            std::env::temp_dir().join(format!("pivon-extras-test-{}", uuid::Uuid::new_v4()));
        let module = Module::TurkishDates;
        assert!(install_verified(module, &directory, b"{}").is_err());
        assert!(!directory.exists());
        assert!(module.read_installed(&directory).is_err());
    }
}
