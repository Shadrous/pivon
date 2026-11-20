//! Shared Windows startup integration used by the CLI and daemon/API layers.

#[cfg(windows)]
use anyhow::Context;
use anyhow::Result;
#[cfg(any(windows, test))]
use std::path::{Path, PathBuf};
#[cfg(any(windows, test))]
use tracing::info;

#[cfg(windows)]
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
#[cfg(windows)]
use winreg::RegKey;

#[cfg(windows)]
const RUN_KEY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const APP_KEY_NAME: &str = "Piertanova";

#[cfg(any(windows, test))]
trait RunValueOperations {
    fn get(&self) -> Result<Option<String>>;
    fn set(&self, value: &str) -> Result<()>;
    fn remove(&self) -> Result<()>;
}

#[cfg(windows)]
struct WindowsRunValueOperations;

#[cfg(windows)]
impl RunValueOperations for WindowsRunValueOperations {
    fn get(&self) -> Result<Option<String>> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let key = match hkcu.open_subkey_with_flags(RUN_KEY_PATH, KEY_READ) {
            Ok(key) => key,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("Failed to open Windows Run registry key"),
        };
        match key.get_value::<String, _>(APP_KEY_NAME) {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).context("Failed to read Piertanova registry entry"),
        }
    }

    fn set(&self, value: &str) -> Result<()> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (run_key, _) = hkcu
            .create_subkey(RUN_KEY_PATH)
            .context("Failed to open or create Windows Run registry key")?;
        run_key
            .set_value(APP_KEY_NAME, &value)
            .context("Failed to write Piertanova registry entry")
    }

    fn remove(&self) -> Result<()> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let key = match hkcu.open_subkey_with_flags(RUN_KEY_PATH, KEY_WRITE) {
            Ok(key) => key,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error).context("Failed to open Windows Run registry key"),
        };
        match key.delete_value(APP_KEY_NAME) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error).context("Failed to remove Piertanova registry entry"),
        }
    }
}

#[cfg(any(windows, test))]
fn startup_command(executable: &Path, start_minimized: bool) -> Result<String> {
    let executable = executable.to_string_lossy();
    if executable.contains('"') {
        anyhow::bail!("The GUI executable path contains an invalid quote character");
    }
    Ok(if start_minimized {
        format!("\"{executable}\" --minimized")
    } else {
        format!("\"{executable}\"")
    })
}

#[cfg(any(windows, test))]
fn is_app_owned_run_command(command: &str) -> bool {
    let command = command.trim();
    let (executable, arguments) = if let Some(rest) = command.strip_prefix('"') {
        let Some((path, arguments)) = rest.split_once('"') else {
            return false;
        };
        (path, arguments.trim())
    } else {
        let mut parts = command.splitn(2, char::is_whitespace);
        (
            parts.next().unwrap_or_default(),
            parts.next().unwrap_or("").trim(),
        )
    };
    let app_executable = Path::new(executable).file_name().is_some_and(|name| {
        name.to_string_lossy()
            .eq_ignore_ascii_case("piertanova.exe")
            || name
                .to_string_lossy()
                .eq_ignore_ascii_case("piertanova-cli.exe")
    });
    app_executable && (arguments.is_empty() || arguments == "--minimized")
}

#[cfg(any(windows, test))]
fn apply_autostart_registration(
    enabled: bool,
    start_minimized: bool,
    gui_executable: Option<&Path>,
    registry: &dyn RunValueOperations,
) -> Result<()> {
    let current = registry.get()?;
    if current
        .as_deref()
        .is_some_and(|value| !is_app_owned_run_command(value))
    {
        anyhow::bail!("The Piertanova Run value is not app-owned and was left unchanged");
    }
    if enabled {
        let executable = gui_executable
            .ok_or_else(|| anyhow::anyhow!("Piertanova GUI executable path is unavailable"))?;
        let desired = startup_command(executable, start_minimized)?;
        if current.as_deref() != Some(desired.as_str()) {
            registry.set(&desired)?;
            info!("Configured Windows autostart: {}", desired);
        }
    } else if current.is_some() {
        registry.remove()?;
        info!("Removed Piertanova from Windows autostart.");
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn resolve_gui_executable_at(current_exe: &Path, project_root: &Path) -> Result<PathBuf> {
    if current_exe.file_name().is_some_and(|name| {
        name.to_string_lossy()
            .eq_ignore_ascii_case("piertanova.exe")
    }) {
        return Ok(current_exe.to_path_buf());
    }
    if let Some(install_root) = current_exe.parent() {
        let sibling = install_root.join("piertanova.exe");
        if sibling.is_file() {
            return Ok(sibling);
        }
    }
    for configuration in ["release", "debug"] {
        let candidate = project_root
            .join("rust/target")
            .join(configuration)
            .join("piertanova.exe");
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    anyhow::bail!(
        "Piertanova GUI executable was not found beside the current executable or in the Cargo release/debug build outputs"
    )
}

#[cfg(windows)]
fn resolve_gui_executable() -> Result<PathBuf> {
    let current_exe =
        std::env::current_exe().context("Failed to determine current executable path")?;
    let project_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    resolve_gui_executable_at(&current_exe, &project_root)
}

pub fn set_autostart_registry(enabled: bool, start_minimized: bool) -> Result<()> {
    #[cfg(windows)]
    {
        let gui_executable = if enabled {
            Some(resolve_gui_executable()?)
        } else {
            None
        };
        apply_autostart_registration(
            enabled,
            start_minimized,
            gui_executable.as_deref(),
            &WindowsRunValueOperations,
        )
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
            .is_ok_and(|command| is_app_owned_run_command(&command))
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
            .map(|value| is_app_owned_run_command(&value) && value.ends_with(" --minimized"))
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct MemoryRunValueOperations {
        value: Mutex<Option<String>>,
        writes: Mutex<usize>,
        removals: Mutex<usize>,
    }

    impl RunValueOperations for MemoryRunValueOperations {
        fn get(&self) -> Result<Option<String>> {
            Ok(self.value.lock().unwrap().clone())
        }

        fn set(&self, value: &str) -> Result<()> {
            *self.value.lock().unwrap() = Some(value.to_owned());
            *self.writes.lock().unwrap() += 1;
            Ok(())
        }

        fn remove(&self) -> Result<()> {
            *self.value.lock().unwrap() = None;
            *self.removals.lock().unwrap() += 1;
            Ok(())
        }
    }

    fn test_root(label: &str) -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "piertanova-startup-{label}-{}-{nonce}",
            std::process::id()
        ))
    }

    #[test]
    fn cli_registration_selects_sibling_gui_and_is_idempotent() {
        let root = test_root("portable");
        std::fs::create_dir_all(&root).unwrap();
        let cli = root.join("piertanova-cli.exe");
        let gui = root.join("piertanova.exe");
        std::fs::write(&cli, b"fixture cli").unwrap();
        std::fs::write(&gui, b"fixture gui").unwrap();

        let selected = resolve_gui_executable_at(&cli, &root).unwrap();
        assert_eq!(selected, gui);

        let registry = Arc::new(MemoryRunValueOperations::default());
        apply_autostart_registration(true, true, Some(&selected), registry.as_ref()).unwrap();
        apply_autostart_registration(true, true, Some(&selected), registry.as_ref()).unwrap();
        assert_eq!(
            registry.get().unwrap().as_deref(),
            Some(format!("\"{}\" --minimized", gui.display()).as_str())
        );
        assert_eq!(*registry.writes.lock().unwrap(), 1);

        apply_autostart_registration(false, false, None, registry.as_ref()).unwrap();
        apply_autostart_registration(false, false, None, registry.as_ref()).unwrap();
        assert_eq!(registry.get().unwrap(), None);
        assert_eq!(*registry.removals.lock().unwrap(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gui_resolution_prefers_release_then_debug_and_rejects_missing_gui() {
        let root = test_root("development");
        let release = root.join("rust/target/release/piertanova.exe");
        let debug = root.join("rust/target/debug/piertanova.exe");
        let cli = root.join("tools/piertanova-cli.exe");
        std::fs::create_dir_all(release.parent().unwrap()).unwrap();
        std::fs::create_dir_all(debug.parent().unwrap()).unwrap();
        std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
        std::fs::write(&release, b"fixture release gui").unwrap();
        std::fs::write(&debug, b"fixture debug gui").unwrap();
        std::fs::write(&cli, b"fixture cli").unwrap();
        assert_eq!(resolve_gui_executable_at(&cli, &root).unwrap(), release);

        std::fs::remove_file(&release).unwrap();
        assert_eq!(resolve_gui_executable_at(&cli, &root).unwrap(), debug);

        std::fs::remove_file(&debug).unwrap();
        let error = resolve_gui_executable_at(&cli, &root).unwrap_err();
        assert!(error.to_string().contains("GUI executable was not found"));
        std::fs::remove_dir_all(root).unwrap();
    }

    // Run-value ownership parses Windows paths (`C:\...`), which `Path` on
    // other platforms does not split; the registration itself is Windows-only.
    #[cfg(windows)]
    #[test]
    fn foreign_run_value_survives_enable_and_disable() {
        let registry = MemoryRunValueOperations::default();
        let foreign = r#""C:\Other\helper.exe" --minimized"#.to_owned();
        *registry.value.lock().unwrap() = Some(foreign.clone());
        let gui = Path::new(r"C:\Piertanova\piertanova.exe");
        assert!(apply_autostart_registration(true, true, Some(gui), &registry).is_err());
        assert!(apply_autostart_registration(false, true, None, &registry).is_err());
        assert_eq!(registry.get().unwrap(), Some(foreign));
        assert_eq!(*registry.writes.lock().unwrap(), 0);
        assert_eq!(*registry.removals.lock().unwrap(), 0);
        assert!(is_app_owned_run_command(
            r#""C:\Piertanova\piertanova.exe" --minimized"#
        ));
        assert!(!is_app_owned_run_command(
            r#""C:\Other\piertanova.exe" --unexpected"#
        ));
    }
}
