use crate::download::{download_and_verify, extract_archive, hex_lower, sha256_file};
use crate::locks::{current_platform_key, load_searxng_lock, SearxngPlatformLock};
use anyhow::{bail, Context, Result};
use regex::Regex;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use walkdir::WalkDir;

pub struct SearxngOptions {
    pub force: bool,
    pub profile: String,
    pub output: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RuntimeManifest {
    schema_version: u32,
    platform: String,
    source: RuntimeManifestSource,
    python_version: String,
    runtime_inventory_sha256: String,
    files: Vec<RuntimeFileRecord>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RuntimeManifestSource {
    repository: String,
    commit: String,
}

#[derive(Debug, Serialize)]
struct RuntimeFileRecord {
    path: String,
    sha256: String,
}

pub async fn prepare_searxng(repo_root: &Path, options: &SearxngOptions) -> Result<()> {
    let platform = current_platform_key()?;
    let lock = load_searxng_lock(repo_root)?;
    let entry = lock.platforms.get(platform).with_context(|| {
        format!("searxng_runtime.lock.json has no entry for platform {platform}")
    })?;

    if platform == "windows-x64" {
        return prepare_searxng_windows(repo_root, entry, options);
    }

    let output_dir = options.output.clone().unwrap_or_else(|| {
        repo_root
            .join("rust")
            .join("target")
            .join(&options.profile)
            .join("bin")
            .join("searxng")
    });

    if !options.force && is_matching_unix_runtime(&output_dir, platform, entry) {
        println!(
            "Bundled SearXNG runtime ({}, CPython {}) is already staged at {}",
            &entry.source.commit[..12],
            entry.python_version,
            output_dir.display()
        );
        return Ok(());
    }

    prepare_searxng_unix(repo_root, platform, entry, &output_dir).await
}

pub(crate) fn searxng_windows_target(repo_root: &Path, options: &SearxngOptions) -> PathBuf {
    if let Some(output) = &options.output {
        return output.clone();
    }
    repo_root
        .join("rust")
        .join("target")
        .join(&options.profile)
        .join("bin")
        .join("searxng")
}

fn prepare_searxng_windows(
    repo_root: &Path,
    entry: &SearxngPlatformLock,
    options: &SearxngOptions,
) -> Result<()> {
    let target = searxng_windows_target(repo_root, options);
    if !options.force && target.join("RUNTIME_MANIFEST.json").is_file() {
        println!(
            "Bundled SearXNG runtime already staged at {} (skipping; use --force to rebuild)",
            target.display()
        );
        return Ok(());
    }
    let script = entry
        .assembly_script
        .as_deref()
        .unwrap_or("scripts/prepare_searxng_runtime.ps1");
    let script_path = repo_root.join(script);
    let mut command = Command::new("powershell");
    command
        .arg("-ExecutionPolicy")
        .arg("Bypass")
        .arg("-File")
        .arg(&script_path);
    if let Some(output) = &options.output {
        command.arg("-OutputPath").arg(output);
    } else if options.profile == "debug" {
        command.arg("-StageDebug");
    } else {
        // "release" (validated in main.rs): <repo_root>/rust/target/release/bin/searxng
        command.arg("-OutputPath").arg(&target);
    }
    let status = command
        .current_dir(repo_root)
        .status()
        .with_context(|| format!("run {}", script_path.display()))?;
    if !status.success() {
        bail!("Windows SearXNG runtime script failed with status {status}");
    }
    Ok(())
}

async fn prepare_searxng_unix(
    repo_root: &Path,
    platform: &str,
    entry: &SearxngPlatformLock,
    output_dir: &Path,
) -> Result<()> {
    let standalone = entry.python_standalone.as_ref().with_context(|| {
        format!("searxng_runtime.lock.json platform {platform} is missing pythonStandalone")
    })?;

    let python_cache = std::env::temp_dir().join(format!("pivon-python-{}", standalone.tag));
    let python_archive = python_cache.join(&standalone.asset);
    let python_url = format!(
        "https://github.com/{}/releases/download/{}/{}",
        standalone.repository, standalone.tag, standalone.asset
    );
    download_and_verify(&python_url, &python_archive, &standalone.sha256).await?;

    let checkout_dir = repo_root
        .join("rust")
        .join("target")
        .join("xtask-cache")
        .join("searxng-upstream");
    sync_searxng_checkout(
        &checkout_dir,
        &entry.source.repository,
        &entry.source.commit,
    )?;

    let output_parent = output_dir
        .parent()
        .context("SearXNG output directory must have a parent")?;
    fs::create_dir_all(output_parent)
        .with_context(|| format!("create output parent {}", output_parent.display()))?;

    let stage_dir = output_parent.join(format!(".searxng-stage-{}", std::process::id()));
    if stage_dir.exists() {
        fs::remove_dir_all(&stage_dir)?;
    }
    fs::create_dir_all(&stage_dir)?;

    let result = (|| -> Result<()> {
        // 1. Extract relocatable Python into <stage>/python
        extract_archive(&python_archive, &stage_dir)?;
        let python_dir = stage_dir.join("python");
        let python_bin = python_dir.join("bin").join("python3");
        if !python_bin.is_file() {
            bail!(
                "extracted python-build-standalone archive is missing {}",
                python_bin.display()
            );
        }

        // 2. Install exact pinned dependencies into <stage>/app/site-packages
        let app_dir = stage_dir.join("app");
        let site_packages = app_dir.join("site-packages");
        fs::create_dir_all(&site_packages)?;

        let requirements_path = repo_root.join(&entry.requirements_file);
        println!(
            "Installing locked SearXNG Python dependencies into {}...",
            site_packages.display()
        );
        install_python_requirements(&python_bin, &requirements_path, &site_packages)?;

        // 3. Strip test/GUI/cache bloat from bundled Python and site-packages
        prune_python_tree(&python_dir)?;
        prune_caches(&site_packages)?;

        // 4. Copy tracked SearXNG package files and sanitize default secret_key
        copy_tracked_searx_files(&checkout_dir, &app_dir)?;
        fs::copy(
            repo_root.join("scripts").join("searxng_run_server.py"),
            app_dir.join("run_server.py"),
        )
        .context("copy scripts/searxng_run_server.py")?;
        fs::copy(
            repo_root
                .join("scripts")
                .join("searxng_settings_template.yml"),
            app_dir.join("settings.yml"),
        )
        .context("copy scripts/searxng_settings_template.yml")?;
        fs::copy(
            checkout_dir.join("LICENSE"),
            app_dir.join("LICENSE-SEARXNG"),
        )
        .context("copy SearXNG LICENSE")?;

        // 5. Verify runtime imports cleanly with relocatable Python
        verify_unix_runtime_import(&python_bin, &app_dir)?;

        // 6. Strip any caches created and write RUNTIME_MANIFEST.json
        prune_caches(&stage_dir)?;
        let files = collect_runtime_inventory(&stage_dir)?;
        let inventory_sha256 = compute_inventory_sha256(&files);
        let manifest = RuntimeManifest {
            schema_version: 1,
            platform: platform.to_string(),
            source: RuntimeManifestSource {
                repository: entry.source.repository.clone(),
                commit: entry.source.commit.clone(),
            },
            python_version: entry.python_version.clone(),
            runtime_inventory_sha256: inventory_sha256,
            files,
        };
        let manifest_json = serde_json::to_string_pretty(&manifest)? + "\n";
        fs::write(stage_dir.join("RUNTIME_MANIFEST.json"), manifest_json)
            .context("write RUNTIME_MANIFEST.json")?;
        Ok(())
    })();

    if let Err(error) = result {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err(error);
    }

    if output_dir.exists() {
        fs::remove_dir_all(output_dir)
            .with_context(|| format!("remove previous SearXNG runtime {}", output_dir.display()))?;
    }
    fs::rename(&stage_dir, output_dir).with_context(|| {
        format!(
            "promote staged SearXNG runtime {} to {}",
            stage_dir.display(),
            output_dir.display()
        )
    })?;
    println!(
        "Staged relocatable SearXNG runtime ({}, CPython {}) at {}",
        &entry.source.commit[..12],
        entry.python_version,
        output_dir.display()
    );
    Ok(())
}

fn is_matching_unix_runtime(
    output_dir: &Path,
    platform: &str,
    entry: &SearxngPlatformLock,
) -> bool {
    let python_bin = output_dir.join("python").join("bin").join("python3");
    let runner = output_dir.join("app").join("run_server.py");
    let template = output_dir.join("app").join("settings.yml");
    let manifest_path = output_dir.join("RUNTIME_MANIFEST.json");
    if !python_bin.is_file() || !runner.is_file() || !template.is_file() || !manifest_path.is_file()
    {
        return false;
    }
    let Ok(raw) = fs::read_to_string(&manifest_path) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return false;
    };
    value.get("platform").and_then(|v| v.as_str()) == Some(platform)
        && value.get("pythonVersion").and_then(|v| v.as_str())
            == Some(entry.python_version.as_str())
        && value
            .get("source")
            .and_then(|s| s.get("commit"))
            .and_then(|v| v.as_str())
            == Some(entry.source.commit.as_str())
}

fn sync_searxng_checkout(checkout_dir: &Path, repository: &str, commit: &str) -> Result<()> {
    if !checkout_dir.join(".git").exists() {
        fs::create_dir_all(checkout_dir)
            .with_context(|| format!("create {}", checkout_dir.display()))?;
        run_git(checkout_dir, &["init"])?;
        run_git(checkout_dir, &["remote", "add", "origin", repository])?;
    } else {
        let current = Command::new("git")
            .current_dir(checkout_dir)
            .args(["rev-parse", "--verify", "HEAD"])
            .output()?;
        if current.status.success() && String::from_utf8_lossy(&current.stdout).trim() == commit {
            println!(
                "Using cached SearXNG checkout at {} ({})",
                checkout_dir.display(),
                &commit[..12]
            );
            return Ok(());
        }
        let _ = run_git(checkout_dir, &["remote", "set-url", "origin", repository]);
    }

    println!("Fetching pinned SearXNG commit {commit} from {repository}...");
    run_git(checkout_dir, &["fetch", "--depth", "1", "origin", commit])?;
    run_git(
        checkout_dir,
        &["checkout", "--detach", "--force", "FETCH_HEAD"],
    )?;

    let head = Command::new("git")
        .current_dir(checkout_dir)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()
        .context("verify SearXNG HEAD")?;
    let actual = String::from_utf8_lossy(&head.stdout).trim().to_string();
    if actual != commit {
        bail!("SearXNG checkout HEAD mismatch: expected {commit}, got {actual}");
    }
    Ok(())
}

fn run_git(cwd: &Path, args: &[&str]) -> Result<()> {
    let status = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .status()
        .with_context(|| format!("run git {}", args.join(" ")))?;
    if !status.success() {
        bail!("git {} failed with status {status}", args.join(" "));
    }
    Ok(())
}

fn install_python_requirements(
    python_bin: &Path,
    requirements_path: &Path,
    site_packages: &Path,
) -> Result<()> {
    // Prefer uv if installed on the host for fast isolated wheel resolution
    // against the bundled interpreter; fall back to the bundled python -m pip.
    let uv_available = Command::new("uv")
        .arg("--version")
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false);

    if uv_available {
        let status = Command::new("uv")
            .args(["pip", "install", "--python"])
            .arg(python_bin)
            .arg("--target")
            .arg(site_packages)
            .arg("--no-compile-bytecode")
            .arg("--requirement")
            .arg(requirements_path)
            .status()
            .context("run uv pip install")?;
        if status.success() {
            return Ok(());
        }
        println!("uv pip install returned {status}; falling back to bundled python -m pip...");
    }

    let status = Command::new(python_bin)
        .args([
            "-m",
            "pip",
            "install",
            "--no-compile",
            "--disable-pip-version-check",
            "--target",
        ])
        .arg(site_packages)
        .arg("--requirement")
        .arg(requirements_path)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONNOUSERSITE", "1")
        .status()
        .context("run bundled python -m pip install")?;
    if !status.success() {
        bail!("pip install failed with status {status}");
    }
    Ok(())
}

fn copy_tracked_searx_files(checkout_dir: &Path, app_dir: &Path) -> Result<()> {
    let output = Command::new("git")
        .current_dir(checkout_dir)
        .args(["ls-files", "--", "searx"])
        .output()
        .context("list tracked searx/ files")?;
    if !output.status.success() {
        bail!("git ls-files -- searx failed");
    }
    let files: Vec<&str> = std::str::from_utf8(&output.stdout)?
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if files.len() < 100 {
        bail!(
            "SearXNG tracked file inventory is unexpectedly small ({} files)",
            files.len()
        );
    }

    for relative in files {
        if relative.starts_with('/') || relative.split('/').any(|part| part == "..") {
            bail!("invalid tracked SearXNG path: '{relative}'");
        }
        let src = checkout_dir.join(relative);
        let dst = app_dir.join(relative);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        if relative == "searx/settings.yml" {
            let content =
                fs::read_to_string(&src).with_context(|| format!("read {}", src.display()))?;
            let sanitized = sanitize_default_settings_secret(&content)?;
            fs::write(&dst, sanitized)
                .with_context(|| format!("write sanitized {}", dst.display()))?;
        } else {
            fs::copy(&src, &dst)
                .with_context(|| format!("copy {} to {}", src.display(), dst.display()))?;
        }
    }
    Ok(())
}

pub fn sanitize_default_settings_secret(content: &str) -> Result<String> {
    let secret_regex = Regex::new(r"(?m)^([ \t]*secret_key[ \t]*:[ \t]*).+$")?;
    let matches = secret_regex.find_iter(content).count();
    if matches != 1 {
        bail!("SearXNG default settings must contain exactly one secret_key line, found {matches}");
    }
    let sanitized = secret_regex.replace(content, r#"${1}"""#).into_owned();
    if sanitized.to_ascii_lowercase().contains("ultrasecretkey") {
        bail!("SearXNG default settings still contain ultrasecretkey after sanitization");
    }
    Ok(sanitized)
}

fn prune_python_tree(python_dir: &Path) -> Result<()> {
    let lib_dir = python_dir.join("lib");
    if lib_dir.is_dir() {
        for entry in fs::read_dir(&lib_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() && entry.file_name().to_string_lossy().starts_with("python3.") {
                for drop_dir in [
                    "test",
                    "idlelib",
                    "tkinter",
                    "turtledemo",
                    "ensurepip",
                    "site-packages",
                ] {
                    let target = path.join(drop_dir);
                    if target.exists() {
                        let _ = fs::remove_dir_all(&target);
                    }
                }
            }
        }
    }
    prune_caches(python_dir)
}

fn prune_caches(root: &Path) -> Result<()> {
    let mut dirs_to_remove = Vec::new();
    let mut files_to_remove = Vec::new();
    for entry in WalkDir::new(root).follow_links(false) {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy();
        if entry.file_type().is_dir()
            && (name == "__pycache__" || name == ".git" || name == ".venv")
        {
            dirs_to_remove.push(entry.into_path());
        } else if entry.file_type().is_file()
            && (name.ends_with(".pyc")
                || name.ends_with(".pyo")
                || name.ends_with(".pth")
                || name.eq_ignore_ascii_case("direct_url.json"))
        {
            files_to_remove.push(entry.into_path());
        }
    }
    for file in files_to_remove {
        let _ = fs::remove_file(file);
    }
    for dir in dirs_to_remove {
        let _ = fs::remove_dir_all(dir);
    }
    Ok(())
}

fn verify_unix_runtime_import(python_bin: &Path, app_dir: &Path) -> Result<()> {
    let site_packages = app_dir.join("site-packages");
    let pythonpath = format!("{}:{}", app_dir.display(), site_packages.display());
    let output = Command::new(python_bin)
        .args(["-c", "import waitress, searx.webapp; print('ok')"])
        .current_dir(app_dir)
        .env("PYTHONPATH", pythonpath)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONNOUSERSITE", "1")
        .output()
        .context("run SearXNG relocatable import smoke check")?;
    if !output.status.success() {
        bail!(
            "relocatable SearXNG Python import check failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

fn collect_runtime_inventory(stage_dir: &Path) -> Result<Vec<RuntimeFileRecord>> {
    let mut records = Vec::new();
    for entry in WalkDir::new(stage_dir).follow_links(false) {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(stage_dir)?
            .to_string_lossy()
            .replace('\\', "/");
        if relative == "RUNTIME_MANIFEST.json" {
            continue;
        }
        let digest = sha256_file(entry.path())?;
        records.push(RuntimeFileRecord {
            path: relative,
            sha256: digest,
        });
    }
    records.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(records)
}

fn compute_inventory_sha256(records: &[RuntimeFileRecord]) -> String {
    let mut hasher = Sha256::new();
    for record in records {
        hasher.update(record.path.as_bytes());
        hasher.update(b":");
        hasher.update(record.sha256.as_bytes());
        hasher.update(b"\n");
    }
    hex_lower(&hasher.finalize())
}
