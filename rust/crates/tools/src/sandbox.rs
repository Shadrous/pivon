#[cfg(target_os = "macos")]
use anyhow::Context;
use anyhow::Result;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use tokio::process::Command;
#[cfg(any(target_os = "macos", test))]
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
                summary: "macOS sandbox-exec active (writes confined to project folder; $HOME reads limited to project folder and granted files; network denied offline)",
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
                summary: "Linux bubblewrap sandbox active (writes confined to project folder; $HOME reads limited to project folder and granted files; network denied offline)",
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

/// Parameters for launching a command inside Pivon's OS sandbox.
#[derive(Debug, Clone)]
pub struct SandboxCommandSpec<'a> {
    pub program: &'a str,
    pub args: &'a [String],
    pub canonical_root: &'a Path,
    pub cwd: Option<&'a Path>,
    pub allow_network: bool,
    pub allow_workspace_write: bool,
    pub confine_reads: bool,
    pub binary_dir: Option<&'a Path>,
    pub extra_read_files: &'a [PathBuf],
}

/// Build an OS-sandboxed `tokio::process::Command` confined to `canonical_root`
/// plus exact-file read-only grants in `extra_read_files`. Returns `Ok(None)` if
/// this platform has no OS sandbox available.
pub fn build_sandboxed_command(
    cmd_str: &str,
    canonical_root: &Path,
    cwd: &Path,
    allow_network: bool,
    extra_read_files: &[PathBuf],
) -> Result<Option<(Command, SandboxTempGuard)>> {
    let args = ["-c".to_string(), cmd_str.to_string()];
    build_sandboxed_command_with_spec(&SandboxCommandSpec {
        program: "/bin/sh",
        args: &args,
        canonical_root,
        cwd: Some(cwd),
        allow_network,
        allow_workspace_write: true,
        confine_reads: true,
        binary_dir: None,
        extra_read_files,
    })
}

/// Build an OS-sandboxed `tokio::process::Command` from a [`SandboxCommandSpec`].
/// Returns `Ok(None)` if this platform has no OS sandbox available.
pub fn build_sandboxed_command_with_spec(
    spec: &SandboxCommandSpec<'_>,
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
        let profile = build_macos_seatbelt_profile(spec, &canonical_tmp);
        fs::write(&profile_path, profile)
            .with_context(|| format!("write Seatbelt profile {}", profile_path.display()))?;

        let mut command = Command::new("/usr/bin/sandbox-exec");
        command
            .arg("-f")
            .arg(&profile_path)
            .arg(spec.program)
            .args(spec.args)
            .env("TMPDIR", &canonical_tmp);
        if let Some(cwd) = spec.cwd {
            command.current_dir(cwd);
        }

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
            .args(["--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp"]);

        if spec.confine_reads {
            if let Some(home) = dirs::home_dir() {
                let canonical_home = fs::canonicalize(&home).unwrap_or(home);
                if canonical_home.exists() {
                    command.arg("--tmpfs").arg(&canonical_home);
                }
                if let Some(bin_dir) = spec.binary_dir {
                    if bin_dir.starts_with(&canonical_home) && bin_dir.exists() {
                        command.arg("--ro-bind").arg(bin_dir).arg(bin_dir);
                    }
                }
            }
        }

        if spec.allow_workspace_write {
            command
                .arg("--bind")
                .arg(spec.canonical_root)
                .arg(spec.canonical_root);
        } else if spec.confine_reads {
            command
                .arg("--ro-bind")
                .arg(spec.canonical_root)
                .arg(spec.canonical_root);
        }
        if spec.confine_reads {
            for granted in spec.extra_read_files {
                if let Ok(canonical) = fs::canonicalize(granted) {
                    if canonical.is_file() && !crate::path_policy::is_secret_path(&canonical) {
                        command.arg("--ro-bind").arg(&canonical).arg(&canonical);
                    }
                }
            }
        }

        // Mask secret files and directories inside the workspace so they cannot
        // be read even when the workspace is mounted.
        let (secret_dirs, secret_files) = collect_workspace_secret_masks(spec.canonical_root);
        for dir in secret_dirs {
            command.arg("--tmpfs").arg(dir);
        }
        for file in secret_files {
            command.arg("--ro-bind").arg("/dev/null").arg(file);
        }

        if let Some(home) = dirs::home_dir() {
            for secret_dir in [".ssh", ".aws", ".gnupg"] {
                let target = home.join(secret_dir);
                if target.exists() {
                    command.arg("--tmpfs").arg(target);
                }
            }
        }
        if !spec.allow_network {
            command.arg("--unshare-net");
        }
        if let Some(cwd) = spec.cwd {
            command.arg("--chdir").arg(cwd);
        }
        command.arg("--").arg(spec.program).args(spec.args);
        let guard = SandboxTempGuard { paths: Vec::new() };
        Ok(Some((command, guard)))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = spec;
        Ok(None)
    }
}

#[cfg(any(target_os = "linux", test))]
fn collect_workspace_secret_masks(canonical_root: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    const MAX_WALK_ENTRIES: usize = 50_000;
    let mut secret_dirs: Vec<PathBuf> = Vec::new();
    let mut secret_files: Vec<PathBuf> = Vec::new();
    let mut visited = 0usize;

    for entry in walkdir::WalkDir::new(canonical_root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            // .git is pruned except for its credential-bearing config file
            // directly beneath it, which must still be masked; every other
            // entry under a .git directory is pruned.
            let rel_segments: Vec<String> = e
                .path()
                .strip_prefix(canonical_root)
                .unwrap_or(e.path())
                .components()
                .filter_map(|c| match c {
                    std::path::Component::Normal(s) => Some(s.to_string_lossy().to_ascii_lowercase()),
                    _ => None,
                })
                .collect();
            if rel_segments.iter().any(|s| s == ".git") {
                let is_git_config = rel_segments.len() >= 2
                    && rel_segments[rel_segments.len() - 2] == ".git"
                    && rel_segments[rel_segments.len() - 1] == "config"
                    && !e.file_type().is_dir();
                let is_git_dir = rel_segments.last().map(|s| s.as_str()) == Some(".git")
                    && e.file_type().is_dir();
                return is_git_config || is_git_dir;
            }
            let name = e.file_name().to_string_lossy();
            !(e.file_type().is_dir()
                && matches!(name.as_ref(), "target" | "node_modules"))
        })
        .filter_map(|e| e.ok())
    {
        visited += 1;
        if visited > MAX_WALK_ENTRIES {
            break;
        }
        let path = entry.path();
        if path == canonical_root {
            continue;
        }
        if secret_dirs.iter().any(|dir| path.starts_with(dir)) {
            continue;
        }
        if crate::path_policy::is_secret_path(path) {
            if entry.file_type().is_dir() {
                secret_dirs.push(path.to_path_buf());
            } else if entry.file_type().is_file() {
                secret_files.push(path.to_path_buf());
            }
        }
    }
    (secret_dirs, secret_files)
}

#[cfg(target_os = "macos")]
fn build_macos_seatbelt_profile(spec: &SandboxCommandSpec<'_>, canonical_tmp: &Path) -> String {
    let root_escaped = escape_seatbelt_string(&spec.canonical_root.to_string_lossy());
    let tmp_escaped = escape_seatbelt_string(&canonical_tmp.to_string_lossy());

    let mut profile = String::new();
    profile.push_str("(version 1)\n");
    profile.push_str("(allow default)\n");

    // 1. Network: deny all network when offline (allow_network == false).
    if !spec.allow_network {
        profile.push_str("(deny network*)\n");
    }

    // 2. Writes: deny everywhere except the canonical project folder (when
    //    workspace writes are permitted), per-command private temp directory,
    //    and standard null/tty character devices.
    profile.push_str("(deny file-write*)\n");
    profile.push_str("(allow file-write*\n");
    if spec.allow_workspace_write {
        profile.push_str(&format!("  (subpath \"{root_escaped}\")\n"));
    }
    profile.push_str(&format!(
        "  (subpath \"{tmp_escaped}\")\n  (literal \"/dev/null\")\n  (literal \"/dev/zero\")\n  (literal \"/dev/tty\")\n)\n"
    ));

    // 3. Reads under $HOME: deny reading user home files outside the project folder
    //    (e.g. ~/.zshrc, ~/.ssh, ~/Library, ~/Desktop) while keeping project folder,
    //    private temp, and optional binary directory readable.
    if spec.confine_reads {
        if let Some(home) = dirs::home_dir() {
            let canonical_home = fs::canonicalize(&home).unwrap_or(home);
            let home_escaped = escape_seatbelt_string(&canonical_home.to_string_lossy());
            profile.push_str(&format!(
                "(deny file-read-data (subpath \"{home_escaped}\"))\n"
            ));
            profile.push_str(&format!(
                "(allow file-read-data\n  (subpath \"{root_escaped}\")\n  (subpath \"{tmp_escaped}\")\n"
            ));
            if let Some(bin_dir) = spec.binary_dir {
                let bin_escaped = escape_seatbelt_string(&bin_dir.to_string_lossy());
                profile.push_str(&format!("  (subpath \"{bin_escaped}\")\n"));
            }
            for granted in spec.extra_read_files {
                if let Ok(canonical) = fs::canonicalize(granted) {
                    if canonical.is_file() && !crate::path_policy::is_secret_path(&canonical) {
                        let file_escaped = escape_seatbelt_string(&canonical.to_string_lossy());
                        profile.push_str(&format!("  (literal \"{file_escaped}\")\n"));
                    }
                }
            }
            profile.push_str(")\n");
        }
    }

    // 4. Always deny reading common secret files even inside the project folder
    //    (case-insensitive character classes for case-insensitive APFS).
    profile.push_str(
        "(deny file-read-data\n  (regex #\"/\\.[eE][nN][vV](/|$|\\.)\")\n  (regex #\"/\\.[eE][nN][vV][rR][cC](/|$)\")\n  (regex #\"/\\.[nN][eE][tT][rR][cC](/|$)\")\n  (regex #\"/\\.[gG][iI][tT]-[cC][rR][eE][dD][eE][nN][tT][iI][aA][lL][sS](/|$)\")\n  (regex #\"/\\.[nN][pP][mM][rR][cC](/|$)\")\n  (regex #\"/\\.[pP][yY][pP][iI][rR][cC](/|$)\")\n  (regex #\"/[cC][rR][eE][dD][eE][nN][tT][iI][aA][lL][sS]\\.[jJ][sS][oO][nN](/|$)\")\n  (regex #\"/\\.[gG][iI][tT]/[cC][oO][nN][fF][iI][gG](/|$)\")\n  (regex #\"/\\.[kK][uU][bB][eE]/[cC][oO][nN][fF][iI][gG](/|$)\")\n  (regex #\"/\\.[sS][sS][hH](/|$)\")\n  (regex #\"/\\.[aA][wW][sS](/|$)\")\n  (regex #\"/\\.[gG][nN][uU][pP][gG](/|$)\")\n  (regex #\"/[kK][eE][yY][cC][hH][aA][iI][nN][sS](/|$)\")\n  (regex #\"\\.([pP][eE][mM]|[kK][eE][yY]|[pP]12|[pP][fF][xX]|[pP][pP][kK]|[jJ][kK][sS]|[kK][eE][yY][sS][tT][oO][rR][eE]|[oO][vV][pP][nN]|[kK][eE][yY][cC][hH][aA][iI][nN](-[dD][bB])?|[kK][dD][bB][xX])(/|$)\")\n  (regex #\"/[iI][dD]_([rR][sS][aA]|[eE][dD]25519|[eE][cC][dD][sS][aA]|[dD][sS][aA])\")\n)\n",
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
            &[],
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
            &[],
        )
        .unwrap()
        .expect("macos sandbox");
        let out = cmd.output().await.unwrap();
        assert!(!out.status.success(), "write outside root must fail");
        assert!(!escape_target.exists(), "escaped file must not be created");

        // 3. Reading .env (including .env directories and case/extension variants) inside root must be denied by kernel sandbox.
        let env_file = canonical_root.join(".env");
        fs::write(&env_file, "API_KEY=secret123").unwrap();
        let env_dir = canonical_root.join(".env.d");
        fs::create_dir_all(&env_dir).unwrap();
        fs::write(env_dir.join("nested.txt"), "NESTED_SECRET").unwrap();
        let envrc_file = canonical_root.join(".envrc");
        fs::write(&envrc_file, "export SECRET=1").unwrap();
        let netrc_file = canonical_root.join(".netrc");
        fs::write(&netrc_file, "password secret").unwrap();
        let git_creds = canonical_root.join(".git-credentials");
        fs::write(&git_creds, "https://user:pass@example.com").unwrap();
        let pem_file = canonical_root.join("SERVER.PEM");
        fs::write(&pem_file, "PRIVATE_KEY").unwrap();
        let p12_file = canonical_root.join("cert.p12");
        fs::write(&p12_file, "PKCS12").unwrap();
        let ppk_file = canonical_root.join("putty.ppk");
        fs::write(&ppk_file, "PPK").unwrap();
        let jks_file = canonical_root.join("trust.jks");
        fs::write(&jks_file, "JKS").unwrap();
        let keystore_file = canonical_root.join("app.keystore");
        fs::write(&keystore_file, "KEYSTORE").unwrap();
        let ovpn_file = canonical_root.join("vpn.ovpn");
        fs::write(&ovpn_file, "OVPN").unwrap();
        let keychain_file = canonical_root.join("login.keychain-db");
        fs::write(&keychain_file, "KEYCHAIN").unwrap();
        for secret in [
            ".env",
            ".ENV",
            ".env.d/nested.txt",
            ".envrc",
            ".netrc",
            ".git-credentials",
            "SERVER.PEM",
            "cert.p12",
            "putty.ppk",
            "trust.jks",
            "app.keystore",
            "vpn.ovpn",
            "login.keychain-db",
        ] {
            let (mut cmd, _guard) = build_sandboxed_command(
                &format!("cat '{secret}'"),
                &canonical_root,
                &canonical_root,
                false,
                &[],
            )
            .unwrap()
            .expect("macos sandbox");
            let out = cmd.output().await.unwrap();
            assert!(
                !out.status.success(),
                "reading {secret} inside sandbox must fail"
            );
            assert!(out.stdout.is_empty(), "secret {secret} leaked stdout");
        }

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[tokio::test]
    async fn macos_sandbox_exec_allows_only_exact_granted_read_file() {
        let Some(home) = dirs::home_dir() else {
            return;
        };
        let sandbox_test_dir = home.join(format!(".pivon-sb-grant-test-{}", Uuid::new_v4()));
        let root = sandbox_test_dir.join("root");
        let outside = sandbox_test_dir.join("outside");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let granted = outside.join("granted.txt");
        let sibling = outside.join("sibling.txt");
        fs::write(&granted, "granted-content").unwrap();
        fs::write(&sibling, "sibling-secret").unwrap();

        let canonical_root = fs::canonicalize(&root).unwrap();
        let canonical_granted = fs::canonicalize(&granted).unwrap();
        let grants = vec![canonical_granted.clone()];

        // Reading granted file succeeds.
        let (mut cmd, _guard) = build_sandboxed_command(
            &format!("cat '{}'", canonical_granted.display()),
            &canonical_root,
            &canonical_root,
            false,
            &grants,
        )
        .unwrap()
        .expect("macos sandbox");
        let out = cmd.output().await.unwrap();
        assert!(out.status.success(), "reading granted file must succeed");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "granted-content");

        // Writing granted file fails.
        let (mut cmd, _guard) = build_sandboxed_command(
            &format!("echo mutate > '{}'", canonical_granted.display()),
            &canonical_root,
            &canonical_root,
            false,
            &grants,
        )
        .unwrap()
        .expect("macos sandbox");
        let out = cmd.output().await.unwrap();
        assert!(!out.status.success(), "writing granted file must fail");

        // Reading sibling file in same outside directory fails.
        let (mut cmd, _guard) = build_sandboxed_command(
            &format!("cat '{}'", sibling.display()),
            &canonical_root,
            &canonical_root,
            false,
            &grants,
        )
        .unwrap()
        .expect("macos sandbox");
        let out = cmd.output().await.unwrap();
        assert!(!out.status.success(), "reading sibling file must fail");
        assert!(out.stdout.is_empty());

        let _ = fs::remove_dir_all(&sandbox_test_dir);
    }
}

#[cfg(test)]
mod mask_walk_tests {
    use super::*;

    #[test]
    fn workspace_secret_walk_finds_deep_secrets_and_prunes_noise_dirs() {
        let root = std::env::temp_dir().join(format!("pivon-sb-walk-{}", Uuid::new_v4()));
        let deep = root.join("a/b/c/d/e/f");
        let env_dir = root.join("nested/.env");
        let noise_dir = root.join("node_modules/pkg");
        fs::create_dir_all(&deep).unwrap();
        fs::create_dir_all(&env_dir).unwrap();
        fs::create_dir_all(&noise_dir).unwrap();
        fs::write(deep.join("secret.ovpn"), "ovpn").unwrap();
        fs::write(env_dir.join("prod.txt"), "x=1").unwrap();
        fs::write(noise_dir.join(".env"), "ignored").unwrap();
        let git_config = root.join(".git/config");
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(&git_config, "url = https://example.invalid/repo.git").unwrap();
        fs::write(root.join(".git/HEAD"), "ref: refs/heads/main").unwrap();
        let kube_config = root.join(".kube/config");
        fs::create_dir_all(root.join(".kube")).unwrap();
        fs::write(&kube_config, "clusters: []").unwrap();
        fs::write(root.join("vault.kdbx"), "fixture").unwrap();

        let (dirs, files) = collect_workspace_secret_masks(&root);
        assert!(dirs.contains(&env_dir));
        assert!(files.contains(&deep.join("secret.ovpn")));
        assert!(!files.contains(&env_dir.join("prod.txt")));
        assert!(!files.contains(&noise_dir.join(".env")));
        assert!(files.contains(&git_config), ".git/config must be masked: {files:?}");
        assert!(files.contains(&kube_config), ".kube/config must be masked: {files:?}");
        assert!(files.contains(&root.join("vault.kdbx")), "*.kdbx must be masked: {files:?}");
        assert!(!files.contains(&root.join(".git/HEAD")));

        let _ = fs::remove_dir_all(&root);
    }
}
