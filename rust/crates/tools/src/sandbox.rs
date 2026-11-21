use anyhow::{Context, Result};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use tokio::process::Command;
use uuid::Uuid;

/// Honest OS-level shell sandbox availability for UI and policy checks.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ShellSandboxStatus {
    pub available: bool,
    pub backend: &'static str,
    pub summary: &'static str,
}

/// Detect whether the current host supports OS-level shell sandboxing with
/// filesystem confinement and network denial.
pub fn shell_sandbox_status() -> ShellSandboxStatus {
    #[cfg(target_os = "macos")]
    {
        if Path::new("/usr/bin/sandbox-exec").is_file() {
            ShellSandboxStatus {
                available: true,
                backend: "macos-sandbox-exec",
                summary: "macOS sandbox-exec active (writes confined to project folder; network denied offline)",
            }
        } else {
            ShellSandboxStatus {
                available: false,
                backend: "none",
                summary: "macOS sandbox-exec is unavailable on this host",
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if find_in_path("bwrap").is_some() {
            ShellSandboxStatus {
                available: true,
                backend: "linux-bwrap",
                summary: "Linux bubblewrap sandbox active (writes confined to project folder; network denied offline)",
            }
        } else {
            ShellSandboxStatus {
                available: false,
                backend: "none",
                summary: "Commands are not sandboxed (install bubblewrap / bwrap to enable Linux sandboxing)",
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        ShellSandboxStatus {
            available: false,
            backend: "none",
            summary: "Commands are not sandboxed on Windows",
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        ShellSandboxStatus {
            available: false,
            backend: "none",
            summary: "Commands are not sandboxed on this platform",
        }
    }
}

/// RAII cleanup guard for per-command temporary sandbox files (Seatbelt profile
/// and private scratch temp directory).
pub struct SandboxTempGuard {
    paths: Vec<PathBuf>,
}

impl Drop for SandboxTempGuard {
    fn drop(&mut self) {
        for path in &self.paths {
            if path.is_dir() {
                let _ = fs::remove_dir_all(path);
            } else if path.exists() {
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// Build an OS-sandboxed `tokio::process::Command` confined to `canonical_root`
/// with working directory `cwd`. Returns `Ok(None)` if this platform has no OS
/// sandbox available.
pub fn build_sandboxed_command(
    cmd_str: &str,
    canonical_root: &Path,
    cwd: &Path,
    allow_network: bool,
) -> Result<Option<(Command, SandboxTempGuard)>> {
    #[cfg(target_os = "macos")]
    {
        if !Path::new("/usr/bin/sandbox-exec").is_file() {
            return Ok(None);
        }
        let run_id = Uuid::new_v4().simple().to_string();
        let temp_base = std::env::temp_dir().join(format!("pivon-sb-{run_id}"));
        let private_tmp = temp_base.join("tmp");
        fs::create_dir_all(&private_tmp)
            .with_context(|| format!("create sandbox temp dir {}", private_tmp.display()))?;
        let canonical_tmp = fs::canonicalize(&private_tmp).unwrap_or(private_tmp.clone());
        let profile_path = temp_base.join("profile.sb");
        let profile = build_macos_seatbelt_profile(canonical_root, &canonical_tmp, allow_network);
        fs::write(&profile_path, profile)
            .with_context(|| format!("write Seatbelt profile {}", profile_path.display()))?;

        let mut command = Command::new("/usr/bin/sandbox-exec");
        command
            .arg("-f")
            .arg(&profile_path)
            .arg("/bin/sh")
            .arg("-c")
            .arg(cmd_str)
            .current_dir(cwd)
            .env("TMPDIR", &canonical_tmp);

        let guard = SandboxTempGuard {
            paths: vec![temp_base],
        };
        Ok(Some((command, guard)))
    }
    #[cfg(target_os = "linux")]
    {
        let Some(bwrap) = find_in_path("bwrap") else {
            return Ok(None);
        };
        let mut command = Command::new(bwrap);
        command
            .args(["--die-with-parent", "--ro-bind", "/", "/"])
            .args(["--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp"])
            .arg("--bind")
            .arg(canonical_root)
            .arg(canonical_root);
        if let Some(home) = dirs::home_dir() {
            for secret_dir in [".ssh", ".aws", ".gnupg"] {
                let target = home.join(secret_dir);
                if target.exists() {
                    command.arg("--tmpfs").arg(target);
                }
            }
        }
        if !allow_network {
            command.arg("--unshare-net");
        }
        command
            .arg("--chdir")
            .arg(cwd)
            .args(["--", "/bin/sh", "-c", cmd_str]);
        let guard = SandboxTempGuard { paths: Vec::new() };
        Ok(Some((command, guard)))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (cmd_str, canonical_root, cwd, allow_network);
        Ok(None)
    }
}

#[cfg(target_os = "macos")]
fn build_macos_seatbelt_profile(
    canonical_root: &Path,
    canonical_tmp: &Path,
    allow_network: bool,
) -> String {
    let root_escaped = escape_seatbelt_string(&canonical_root.to_string_lossy());
    let tmp_escaped = escape_seatbelt_string(&canonical_tmp.to_string_lossy());

    let mut profile = String::new();
    profile.push_str("(version 1)\n");
    profile.push_str("(allow default)\n");

    // 1. Network: deny all network when offline (allow_network == false).
    if !allow_network {
        profile.push_str("(deny network*)\n");
    }

    // 2. Writes: deny everywhere except the canonical project folder, per-command
    //    private temp directory, and standard null/tty character devices.
    profile.push_str("(deny file-write*)\n");
    profile.push_str(&format!(
        "(allow file-write*\n  (subpath \"{root_escaped}\")\n  (subpath \"{tmp_escaped}\")\n  (literal \"/dev/null\")\n  (literal \"/dev/zero\")\n  (literal \"/dev/tty\")\n)\n"
    ));

    // 3. Reads under $HOME: deny reading user home files outside the project folder
    //    (e.g. ~/.zshrc, ~/.ssh, ~/Library, ~/Desktop) while keeping project folder
    //    and private temp readable.
    if let Some(home) = dirs::home_dir() {
        let canonical_home = fs::canonicalize(&home).unwrap_or(home);
        let home_escaped = escape_seatbelt_string(&canonical_home.to_string_lossy());
        profile.push_str(&format!(
            "(deny file-read-data (subpath \"{home_escaped}\"))\n"
        ));
        profile.push_str(&format!(
            "(allow file-read-data\n  (subpath \"{root_escaped}\")\n  (subpath \"{tmp_escaped}\")\n)\n"
        ));
    }

    // 4. Always deny reading common secret files even inside the project folder.
    profile.push_str(
        "(deny file-read-data\n  (regex #\"/\\.env($|\\.)\")\n  (regex #\"/\\.ssh(/|$)\")\n  (regex #\"/\\.aws(/|$)\")\n  (regex #\"/\\.gnupg(/|$)\")\n  (regex #\"\\.pem$\")\n  (regex #\"\\.key$\")\n  (regex #\"/id_(rsa|ed25519|ecdsa|dsa)\")\n)\n",
    );

    profile
}

#[cfg(target_os = "macos")]
fn escape_seatbelt_string(input: &str) -> String {
    input.replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg(target_os = "linux")]
fn find_in_path(binary: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn macos_sandbox_exec_confines_writes_and_blocks_secrets() {
        assert!(shell_sandbox_status().available);

        let root = std::env::temp_dir().join(format!("pivon-sb-test-root-{}", Uuid::new_v4()));
        let outside =
            std::env::temp_dir().join(format!("pivon-sb-test-outside-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let canonical_root = fs::canonicalize(&root).unwrap();
        let canonical_outside = fs::canonicalize(&outside).unwrap();

        // 1. Write inside root must succeed.
        let (mut cmd, _guard) = build_sandboxed_command(
            "echo ok > inside.txt && cat inside.txt",
            &canonical_root,
            &canonical_root,
            false,
        )
        .unwrap()
        .expect("macos sandbox");
        let out = cmd.output().await.unwrap();
        assert!(
            out.status.success(),
            "write inside root failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ok");

        // 2. Write outside root must be denied by kernel sandbox.
        let escape_target = canonical_outside.join("escaped.txt");
        let (mut cmd, _guard) = build_sandboxed_command(
            &format!("echo bad > '{}'", escape_target.display()),
            &canonical_root,
            &canonical_root,
            false,
        )
        .unwrap()
        .expect("macos sandbox");
        let out = cmd.output().await.unwrap();
        assert!(!out.status.success(), "write outside root must fail");
        assert!(!escape_target.exists(), "escaped file must not be created");

        // 3. Reading .env inside root must be denied by kernel sandbox.
        let env_file = canonical_root.join(".env");
        fs::write(&env_file, "API_KEY=secret123").unwrap();
        let (mut cmd, _guard) =
            build_sandboxed_command("cat .env", &canonical_root, &canonical_root, false)
                .unwrap()
                .expect("macos sandbox");
        let out = cmd.output().await.unwrap();
        assert!(
            !out.status.success(),
            "reading .env inside sandbox must fail"
        );
        assert!(!String::from_utf8_lossy(&out.stdout).contains("secret123"));

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }
}
