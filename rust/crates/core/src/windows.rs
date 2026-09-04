//! Shared Windows startup integration used by the CLI and daemon/API layers.

use anyhow::{Context, Result};
use tracing::info;

#[cfg(windows)]
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
#[cfg(windows)]
use winreg::RegKey;

const RUN_KEY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APP_KEY_NAME: &str = "Piertanova";

pub fn set_autostart_registry(enabled: bool, start_minimized: bool) -> Result<()> {
    #[cfg(windows)]
    {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (run_key, _) = hkcu
            .create_subkey(RUN_KEY_PATH)
            .context("Failed to open or create Windows Run registry key")?;
        if enabled {
            let exe_path =
                std::env::current_exe().context("Failed to determine current executable path")?;
            let command = if start_minimized {
                format!("\"{}\" --minimized", exe_path.display())
            } else {
                format!("\"{}\"", exe_path.display())
            };
            run_key
                .set_value(APP_KEY_NAME, &command)
                .context("Failed to write Piertanova registry entry")?;
            info!("Configured Windows autostart: {}", command);
        } else {
            let _ = run_key.delete_value(APP_KEY_NAME);
            info!("Removed Piertanova from Windows autostart.");
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (enabled, start_minimized);
        anyhow::bail!("Windows autostart is unavailable on this platform")
    }
}

pub fn is_autostart_enabled() -> bool {
    #[cfg(windows)]
    {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        hkcu.open_subkey_with_flags(RUN_KEY_PATH, KEY_READ)
            .and_then(|key| key.get_value::<String, _>(APP_KEY_NAME))
            .is_ok()
    }
    #[cfg(not(windows))]
    false
}

pub fn is_start_minimized_enabled() -> bool {
    #[cfg(windows)]
    {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        hkcu.open_subkey_with_flags(RUN_KEY_PATH, KEY_READ)
            .and_then(|key| key.get_value::<String, _>(APP_KEY_NAME))
            .map(|value| value.contains("--minimized"))
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    false
}
