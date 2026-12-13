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
    extra_read_files: Vec<PathBuf>,
}

impl PathPolicy {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            extra_read_files: Vec::new(),
        }
    }

    /// Attach exact-file read-only grants. Each path is re-canonicalized on
    /// every access and never grants sibling files, parent directories, or
    /// write access.
    pub fn with_extra_read_files(mut self, files: Vec<PathBuf>) -> Self {
        self.extra_read_files = files;
        self
    }

    pub fn extra_read_files(&self) -> &[PathBuf] {
        &self.extra_read_files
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
    /// - Exact-file read grants (`extra_read_files`) allow `Access::Read` only.
    /// - Secret files (`.env*`, `.ssh`, private keys, keychains) are always denied.
    pub fn resolve(&self, raw: &str, access: Access) -> Result<PathBuf> {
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
            let granted = access == Access::Read && self.is_granted_read_file(&resolved);
            if !granted {
                bail!(
                    "Access denied: '{}' is outside the allowed project folder '{}'. \
                     Drop the file onto the composer to grant read access, use a path inside the \
                     project folder, or switch projects in the sidebar / Settings -> Workspace.",
                    raw,
                    canonical_root.display()
                );
            }
        }

        if is_secret_path(&resolved) {
            bail!(
                "Access denied: '{}' matches a protected secret file pattern \
                 (.env*, .ssh, private keys, keychains, .git/config, .kube/config, *.kdbx), which is always blocked even \
                 inside the project folder.",
                raw
            );
        }

        Ok(resolved)
    }

    /// Check whether an already-resolved path is inside this policy's root (or an
    /// exact granted read file) and not a secret.
    pub fn allows_existing_read(&self, path: &Path) -> bool {
        let Ok(canonical_root) = self.canonical_root() else {
            return false;
        };
        let Ok(canonical) = fs::canonicalize(path) else {
            return false;
        };
        (is_within_root(&canonical, &canonical_root) || self.is_granted_read_file(&canonical))
            && !is_secret_path(&canonical)
    }

    fn is_granted_read_file(&self, resolved: &Path) -> bool {
        self.extra_read_files.iter().any(|granted| {
            let Ok(canonical) = fs::canonicalize(granted) else {
                return false;
            };
            canonical.is_file()
                && !is_secret_path(&canonical)
                && paths_equal(resolved, &canonical)
        })
    }
}

/// Validate and canonicalize a candidate durable read-only file grant.
///
/// Rejects directories, missing files, device/UNC paths, and protected secrets.
pub fn validate_file_grant_path(path: &Path) -> Result<PathBuf> {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("File path cannot be empty.");
    }
    if trimmed.contains('\0') {
        bail!("File path contains an invalid NUL byte.");
    }
    if is_forbidden_device_or_unc_path(trimmed) {
        bail!(
            "Access denied: '{}' is a device or network UNC path, which is not allowed.",
            raw
        );
    }
    let canonical = fs::canonicalize(path)
        .map_err(|e| anyhow::anyhow!("Cannot access '{}': {}", path.display(), e))?;
    if !canonical.is_file() {
        bail!(
            "'{}' is not a regular file (folders can be added via Projects in the sidebar).",
            path.display()
        );
    }
    if is_secret_path(&canonical) {
        bail!(
            "Access denied: '{}' matches a protected secret file pattern \
             (.env*, .ssh, private keys, keychains, .git/config, .kube/config, *.kdbx), which can never be granted.",
            path.display()
        );
    }
    Ok(canonical)
}

/// Returns `true` if `path` matches any protected secret directory, filename, or extension.
pub fn is_secret_path(path: &Path) -> bool {
    let segments: Vec<String> = path
        .components()
        .filter_map(|component| match component {
            Component::Normal(segment) => Some(segment.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    // Credential-bearing config files addressed by a directory pair, at any depth.
    if segments.windows(2).any(|pair| {
        matches!((pair[0].as_str(), pair[1].as_str()), (".git", "config") | (".kube", "config"))
    }) {
        return true;
    }
    for lower in &segments {
        {
            let lower: &str = lower.as_str();
            if matches!(
                lower.as_str(),
                ".ssh"
                    | ".aws"
                    | ".gnupg"
                    | "keychains"
                    | ".env"
                    | ".envrc"
                    | ".netrc"
                    | ".git-credentials"
                    | ".npmrc"
                    | ".pypirc"
                    | "credentials.json"
            ) {
                return true;
            }
            if lower.starts_with(".env.")
                || lower.starts_with("id_rsa")
                || lower.starts_with("id_ed25519")
                || lower.starts_with("id_ecdsa")
                || lower.starts_with("id_dsa")
            {
                return true;
            }
            if let Some(ext) = Path::new(&lower).extension().and_then(|e| e.to_str()) {
                if matches!(
                    ext,
                    "pem"
                        | "key"
                        | "p12"
                        | "pfx"
                        | "ppk"
                        | "jks"
                        | "keystore"
                        | "ovpn"
                        | "keychain"
                        | "keychain-db"
                        | "kdbx"
                ) {
                    return true;
                }
            }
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

fn paths_equal(left: &Path, right: &Path) -> bool {
    let left_components: Vec<Component<'_>> = left.components().collect();
    let right_components: Vec<Component<'_>> = right.components().collect();
    if left_components.len() != right_components.len() {
        return false;
    }
    // Strict component equality: both paths are canonicalized, so legitimate
    // matches carry the on-disk case. Case-folding would treat distinct
    // paths as equal on case-sensitive volumes.
    left_components
        .iter()
        .zip(right_components.iter())
        .all(|(l, r)| l == r)
}

fn is_within_root(candidate: &Path, canonical_root: &Path) -> bool {
    let root_components: Vec<Component<'_>> = canonical_root.components().collect();
    let cand_components: Vec<Component<'_>> = candidate.components().collect();
    if cand_components.len() < root_components.len() {
        return false;
    }
    // Strict component equality (see paths_equal): canonicalized paths
    // carry the on-disk case, so folding case would widen root to
    // case-variant directories that are distinct on case-sensitive volumes.
    root_components
        .iter()
        .zip(cand_components.iter())
        .all(|(r, c)| r == c)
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
            ".env/local.txt",
            ".env.local",
            ".env.local/db.txt",
            "config/.env.production",
            ".envrc",
            ".netrc",
            ".git-credentials",
            ".npmrc",
            ".pypirc",
            "credentials.json",
            ".ssh/config",
            "keys/server.pem",
            "certs/private.key",
            "certs/key.ppk",
            "certs/trust.jks",
            "certs/app.keystore",
            "vpn/office.ovpn",
            "login.keychain",
            "login.keychain-db",
            "id_rsa",
            "id_ed25519",
            ".git/config",
            "repo/.git/config",
            ".kube/config",
            "home/.kube/config",
            "keys/vault.kdbx",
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
    fn path_equality_stays_strict_for_case_sensitive_roots() {
        // Defensive invariant: canonicalized matches carry on-disk case, so
        // equality/containment must not fold case into a different directory.
        assert!(paths_equal(
            Path::new("/tmp/root/file.txt"),
            Path::new("/tmp/root/file.txt")
        ));
        assert!(!paths_equal(
            Path::new("/tmp/Root/file.txt"),
            Path::new("/tmp/root/file.txt")
        ));
        assert!(is_within_root(
            Path::new("/tmp/root/sub/file.txt"),
            Path::new("/tmp/root")
        ));
        assert!(!is_within_root(
            Path::new("/tmp/ROOT/sub/file.txt"),
            Path::new("/tmp/root")
        ));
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

    #[test]
    fn exact_file_grants_allow_read_only_and_block_siblings_writes_and_secrets() {
        let root = temp_dir("grants-root");
        let outside = temp_dir("grants-outside");
        let granted = outside.join("report.txt");
        let sibling = outside.join("sibling.txt");
        let secret = outside.join(".env");
        fs::write(&granted, "ok").unwrap();
        fs::write(&sibling, "no").unwrap();
        fs::write(&secret, "SECRET=1").unwrap();

        let canonical_granted = validate_file_grant_path(&granted).unwrap();
        assert!(validate_file_grant_path(&outside).is_err());
        assert!(validate_file_grant_path(&secret).is_err());

        let policy = PathPolicy::new(root.clone())
            .with_extra_read_files(vec![canonical_granted.clone(), secret.clone()]);

        let resolved = policy
            .resolve(&granted.to_string_lossy(), Access::Read)
            .expect("granted outside file must allow Read");
        assert_eq!(resolved, canonical_granted);
        assert!(policy.allows_existing_read(&granted));

        assert!(policy
            .resolve(&granted.to_string_lossy(), Access::Write)
            .is_err());
        assert!(policy
            .resolve(&sibling.to_string_lossy(), Access::Read)
            .is_err());
        assert!(!policy.allows_existing_read(&sibling));
        assert!(policy
            .resolve(&secret.to_string_lossy(), Access::Read)
            .is_err());

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }
}
