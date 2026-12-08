use anyhow::{bail, Result};
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Access mode for path confinement checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

/// Confines tool file and working-directory access to an allowed project root
/// while unconditionally blocking secret files even inside the root.
#[derive(Debug, Clone)]
pub struct PathPolicy {
    root: PathBuf,
}

impl PathPolicy {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Ensure the project root exists on disk and return its canonical path.
    pub fn canonical_root(&self) -> Result<PathBuf> {
        if !self.root.exists() {
            fs::create_dir_all(&self.root).map_err(|e| {
                anyhow::anyhow!(
                    "Failed to create project folder '{}': {}",
                    self.root.display(),
                    e
                )
            })?;
        }
        fs::canonicalize(&self.root).map_err(|e| {
            anyhow::anyhow!(
                "Failed to resolve project folder '{}': {}",
                self.root.display(),
                e
            )
        })
    }

    /// Resolve a user/model-supplied path against the confined project root.
    ///
    /// - Relative paths are resolved against `self.root` (never process cwd).
    /// - Symlinks and `..` traversals are canonicalized before checking containment.
    /// - Secret files (`.env*`, `.ssh`, private keys, keychains) are always denied.
    pub fn resolve(&self, raw: &str, _access: Access) -> Result<PathBuf> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            bail!("Path cannot be empty.");
        }
        if trimmed.contains('\0') {
            bail!("Path contains an invalid NUL byte.");
        }
        if is_forbidden_device_or_unc_path(trimmed) {
            bail!(
                "Access denied: '{}' is a device or network UNC path, which is not allowed.",
                raw
            );
        }

        let canonical_root = self.canonical_root()?;
        let candidate = {
            let p = Path::new(trimmed);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                canonical_root.join(p)
            }
        };

        let resolved = canonicalize_best_effort(&candidate)?;

        // Check containment before leaking whether a secret or file exists outside root.
        if !is_within_root(&resolved, &canonical_root) {
            bail!(
                "Access denied: '{}' is outside the allowed project folder '{}'. \
                 Use a path inside the project folder, or if the task genuinely requires \
                 files outside it, tell the user which path is needed and ask them to update \
                 the Project Folder in Settings -> Workspace (or `project_folder` in config).",
                raw,
                canonical_root.display()
            );
        }

        if is_secret_path(&resolved) {
            bail!(
                "Access denied: '{}' matches a protected secret file pattern \
                 (.env*, .ssh, private keys, keychains), which is always blocked even \
                 inside the project folder.",
                raw
            );
        }

        Ok(resolved)
    }

    /// Check whether an already-resolved path is inside this policy's root and not a secret.
    pub fn allows_existing_read(&self, path: &Path) -> bool {
        let Ok(canonical_root) = self.canonical_root() else {
            return false;
        };
        let Ok(canonical) = fs::canonicalize(path) else {
            return false;
        };
        is_within_root(&canonical, &canonical_root) && !is_secret_path(&canonical)
    }
}

/// Returns `true` if `path` matches any protected secret directory, filename, or extension.
pub fn is_secret_path(path: &Path) -> bool {
    for component in path.components() {
        if let Component::Normal(segment) = component {
            let lower = segment.to_string_lossy().to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                ".ssh" | ".aws" | ".gnupg" | "keychains" | ".env"
            ) {
                return true;
            }
            if lower.starts_with(".env.") {
                return true;
            }
        }
    }

    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        let lower = name.to_ascii_lowercase();
        if lower == ".env"
            || lower.starts_with(".env.")
            || lower.starts_with("id_rsa")
            || lower.starts_with("id_ed25519")
            || lower.starts_with("id_ecdsa")
            || lower.starts_with("id_dsa")
        {
            return true;
        }
    }

    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let lower = ext.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "pem" | "key" | "p12" | "pfx" | "keychain" | "keychain-db"
        ) {
            return true;
        }
    }

    false
}

fn is_forbidden_device_or_unc_path(raw: &str) -> bool {
    if raw.starts_with("\\\\") || raw.starts_with("//") {
        return true;
    }
    let normalized = raw.replace('\\', "/");
    normalized == "/dev" || normalized.starts_with("/dev/")
}

/// Canonicalize `path` if it exists; otherwise canonicalize the nearest existing
/// ancestor (following dangling symlinks via `symlink_metadata` + `read_link`)
/// and lexically normalize the remaining components without allowing `..` to
/// escape above that ancestor.
fn canonicalize_best_effort(path: &Path) -> Result<PathBuf> {
    canonicalize_best_effort_depth(path, 0)
}

fn canonicalize_best_effort_depth(path: &Path, depth: u8) -> Result<PathBuf> {
    const MAX_SYMLINK_DEPTH: u8 = 32;
    if depth > MAX_SYMLINK_DEPTH {
        bail!(
            "Too many levels of symbolic links while resolving '{}'.",
            path.display()
        );
    }

    if path.exists() {
        return fs::canonicalize(path)
            .map_err(|e| anyhow::anyhow!("Failed to canonicalize '{}': {}", path.display(), e));
    }

    let mut current = path.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut hit_symlink = false;

    loop {
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                hit_symlink = meta.file_type().is_symlink();
                break;
            }
            Err(_) => {
                let Some(file_name) = current.file_name() else {
                    break;
                };
                tail.push(file_name.to_os_string());
                if !current.pop() {
                    break;
                }
            }
        }
    }

    let base = if hit_symlink {
        let target = fs::read_link(&current).map_err(|e| {
            anyhow::anyhow!(
                "Failed to read symbolic link '{}': {}",
                current.display(),
                e
            )
        })?;
        let resolved_target = if target.is_relative() {
            current
                .parent()
                .map(|parent| parent.join(&target))
                .unwrap_or(target)
        } else {
            target
        };
        canonicalize_best_effort_depth(&resolved_target, depth + 1)?
    } else if current.exists() {
        fs::canonicalize(&current).map_err(|e| {
            anyhow::anyhow!(
                "Failed to canonicalize ancestor '{}': {}",
                current.display(),
                e
            )
        })?
    } else {
        current
    };

    let mut combined = base;
    for part in tail.into_iter().rev() {
        let part_str = part.to_string_lossy();
        if part_str == "." {
            continue;
        } else if part_str == ".." {
            combined.pop();
        } else {
            combined.push(part);
        }
    }
    Ok(combined)
}

fn is_within_root(candidate: &Path, canonical_root: &Path) -> bool {
    let root_components: Vec<Component<'_>> = canonical_root.components().collect();
    let cand_components: Vec<Component<'_>> = candidate.components().collect();
    if cand_components.len() < root_components.len() {
        return false;
    }
    let case_insensitive = cfg!(any(target_os = "macos", target_os = "windows"));
    root_components
        .iter()
        .zip(cand_components.iter())
        .all(|(r, c)| {
            if case_insensitive {
                r.as_os_str()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&c.as_os_str().to_string_lossy())
            } else {
                r == c
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn temp_dir(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("pivon-path-policy-{label}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn resolves_relative_and_nested_write_paths_inside_root() {
        let root = temp_dir("nested");
        let policy = PathPolicy::new(root.clone());

        let resolved = policy
            .resolve("sub/dir/new_file.txt", Access::Write)
            .expect("nested write inside root must succeed");
        assert!(resolved.ends_with(Path::new("sub").join("dir").join("new_file.txt")));
        assert!(is_within_root(&resolved, &policy.canonical_root().unwrap()));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn blocks_parent_traversal_and_outside_absolute_paths() {
        let root = temp_dir("traversal");
        let outside = temp_dir("outside");
        let policy = PathPolicy::new(root.clone());

        let traversal_err = policy
            .resolve("../outside.txt", Access::Read)
            .expect_err(".. traversal must be blocked");
        assert!(traversal_err
            .to_string()
            .contains("outside the allowed project folder"));
        assert!(traversal_err.to_string().contains("Settings -> Workspace"));

        let abs_err = policy
            .resolve(&outside.join("secret.txt").to_string_lossy(), Access::Write)
            .expect_err("outside absolute path must be blocked");
        assert!(abs_err
            .to_string()
            .contains("outside the allowed project folder"));

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn blocks_secret_files_even_inside_root() {
        let root = temp_dir("secrets");
        let policy = PathPolicy::new(root.clone());

        for secret in [
            ".env",
            ".env.local",
            "config/.env.production",
            ".ssh/config",
            "keys/server.pem",
            "certs/private.key",
            "id_rsa",
            "id_ed25519",
        ] {
            let err = policy
                .resolve(secret, Access::Read)
                .expect_err(&format!("secret '{secret}' must be blocked"));
            assert!(
                err.to_string().contains("protected secret"),
                "unexpected error for {secret}: {err}"
            );
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn blocks_unc_and_device_paths() {
        let root = temp_dir("devices");
        let policy = PathPolicy::new(root.clone());

        for bad in [
            r"\\server\share\file.txt",
            r"\\.\PhysicalDrive0",
            "/dev/null",
            "/dev/sda",
        ] {
            assert!(
                policy.resolve(bad, Access::Read).is_err(),
                "expected '{bad}' to be rejected"
            );
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn blocks_symlink_escape_outside_root() {
        let root = temp_dir("symlink-root");
        let outside = temp_dir("symlink-outside");
        let outside_file = outside.join("target.txt");
        fs::write(&outside_file, "secret outside").unwrap();

        let link = root.join("escape.txt");
        std::os::unix::fs::symlink(&outside_file, &link).unwrap();

        let policy = PathPolicy::new(root.clone());
        let err = policy
            .resolve("escape.txt", Access::Read)
            .expect_err("symlink pointing outside root must be rejected");
        assert!(err
            .to_string()
            .contains("outside the allowed project folder"));

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[cfg(unix)]
    #[test]
    fn blocks_dangling_symlink_write_escape_outside_root() {
        let root = temp_dir("dangling-root");
        let outside = temp_dir("dangling-outside");
        let outside_new_file = outside.join("new_file.txt");

        let dangling_file = root.join("dangling_link.txt");
        std::os::unix::fs::symlink(&outside_new_file, &dangling_file).unwrap();

        let dangling_dir = root.join("dangling_dir");
        std::os::unix::fs::symlink(outside.join("nonexistent_dir"), &dangling_dir).unwrap();

        let policy = PathPolicy::new(root.clone());
        let file_err = policy
            .resolve("dangling_link.txt", Access::Write)
            .expect_err("dangling symlink pointing outside root must be rejected");
        assert!(file_err
            .to_string()
            .contains("outside the allowed project folder"));

        let nested_err = policy
            .resolve("dangling_dir/child.txt", Access::Write)
            .expect_err("path through dangling dir symlink outside root must be rejected");
        assert!(nested_err
            .to_string()
            .contains("outside the allowed project folder"));

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }
}
