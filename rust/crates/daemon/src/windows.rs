use anyhow::{Context, Result};
use tracing::info;

#[cfg(windows)]
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
#[cfg(windows)]
use winreg::RegKey;

const RUN_KEY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APP_KEY_NAME: &str = "Piertanova";

/// Configure the Windows autostart registry key in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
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
            let exe_str = exe_path.to_string_lossy();

            let cmd = if start_minimized {
                format!("\"{}\" --minimized", exe_str)
            } else {
                format!("\"{}\"", exe_str)
            };

            run_key
                .set_value(APP_KEY_NAME, &cmd)
                .context("Failed to write Piertanova registry entry")?;

            info!("Configured Windows autostart: {}", cmd);
        } else {
            // Delete if exists
            let _ = run_key.delete_value(APP_KEY_NAME);
            info!("Removed Piertanova from Windows autostart.");
        }

        Ok(())
    }

    #[cfg(not(windows))]
    {
        info!(
            "Autostart registry configuration requested (enabled={}, minimized={}) on non-Windows platform (no-op).",
            enabled, start_minimized
        );
        Ok(())
    }
}

/// Query whether Piertanova is currently registered for Windows startup.
pub fn is_autostart_enabled() -> bool {
    #[cfg(windows)]
    {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        if let Ok(run_key) = hkcu.open_subkey_with_flags(RUN_KEY_PATH, KEY_READ) {
            run_key.get_value::<String, _>(APP_KEY_NAME).is_ok()
        } else {
            false
        }
    }

    #[cfg(not(windows))]
    {
        false
    }
}

/// Query whether startup command contains the `--minimized` flag.
pub fn is_start_minimized_enabled() -> bool {
    #[cfg(windows)]
    {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        if let Ok(run_key) = hkcu.open_subkey_with_flags(RUN_KEY_PATH, KEY_READ) {
            if let Ok(val) = run_key.get_value::<String, _>(APP_KEY_NAME) {
                return val.contains("--minimized");
            }
        }
        false
    }

    #[cfg(not(windows))]
    {
        false
    }
}

/// Trigger an OS system notification (Windows Toast / Balloon).
pub fn show_tray_notification(title: &str, message: &str) {
    info!("OS Notification: [{}] {}", title, message);
    #[cfg(windows)]
    {
        let safe_title = title.replace('\'', "''");
        let safe_msg = message.replace('\'', "''");
        let ps_script = format!(
            "[void] [System.Reflection.Assembly]::LoadWithPartialName('System.Windows.Forms'); \
             $notify = New-Object System.Windows.Forms.NotifyIcon; \
             $notify.Icon = [System.Drawing.SystemIcons]::Information; \
             $notify.Visible = $True; \
             $notify.ShowBalloonTip(10000, '{}', '{}', [System.Windows.Forms.ToolTipIcon]::Info);",
            safe_title, safe_msg
        );
        let _ = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &ps_script,
            ])
            .spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_autostart_functions_do_not_panic() {
        let _ = is_autostart_enabled();
        let _ = is_start_minimized_enabled();
        show_tray_notification("Piertanova Test", "Test Notification");
    }
}
