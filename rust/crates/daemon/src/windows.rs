use tracing::info;

pub use piertanova_core::windows::{
    is_autostart_enabled, is_start_minimized_enabled, set_autostart_registry,
};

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
