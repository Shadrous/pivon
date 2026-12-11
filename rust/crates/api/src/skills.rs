use pivon_tools::skills::SkillSource;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};

/// Strict Skill Manifest schema for security inspection and 1-click install.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillManifest {
    pub name: String,
    pub version: String,
    pub description: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub scripts: Vec<String>,
    #[serde(default = "default_risk_level")]
    pub risk_level: String, // "low", "medium", "high"
    /// The risk claimed by the untrusted manifest, retained for inspection.
    #[serde(default)]
    pub declared_risk_level: Option<String>,
    #[serde(default)]
    pub verified: bool,
    #[serde(default)]
    pub is_installed: bool,
    #[serde(default)]
    pub install_path: Option<PathBuf>,
    /// The app-managed root selected for this installation.
    #[serde(default)]
    pub installation_root: Option<PathBuf>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub source: Option<SkillSource>,
    #[serde(default)]
    pub can_update: bool,
    #[serde(default)]
    pub can_remove: bool,
    #[serde(default = "default_provenance_status")]
    pub provenance_status: String,
    #[serde(default)]
    pub content_hash: Option<String>,
}

fn default_risk_level() -> String {
    "medium".to_string()
}

fn default_provenance_status() -> String {
    "local-unverified".to_string()
}

fn skill_content_hash(path: &std::path::Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let digest = Sha256::digest(bytes);
    Some(format!("{digest:x}"))
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SkillSourcePhase {
    Missing,
    Available,
    Partial,
    Unavailable,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillSourceStatus {
    pub source_id: String,
    pub phase: SkillSourcePhase,
    pub discovered_count: usize,
    /// Safe to display in the UI; never contains an on-disk path.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillCatalogSnapshot {
    pub skills: Vec<SkillManifest>,
    pub sources: Vec<SkillSourceStatus>,
}

impl SkillManifest {
    /// Assess risk level based on requested permissions and tools.
    pub fn assess_risk(tools: &[String], permissions: &[String]) -> (String, bool) {
        let has_shell = tools
            .iter()
            .any(|t| t == "shell_exec" || t.contains("exec") || t.contains("cmd"));
        let has_network = permissions
            .iter()
            .any(|p| p == "network" || p == "internet");
        let has_filesystem_write = tools.iter().any(|t| t == "write_file" || t == "edit_file");

        let risk = if tools.is_empty() && permissions.is_empty() {
            "unknown"
        } else if has_shell {
            "high"
        } else if has_network || has_filesystem_write {
            "medium"
        } else {
            "low"
        };
        // A manifest's risk estimate is not independent verification. The
        // trusted state is established only by a future signed/curated source.
        (risk.to_string(), false)
    }
}

/// Catalog of available skills scanned from ~/.agents/skills and local repo.
pub struct SkillCatalog;

impl SkillCatalog {
    /// Retrieve global skills directory (~/.agents/skills).
    pub fn global_skills_dir() -> Option<PathBuf> {
        dirs::home_dir().map(|h| h.join(".agents").join("skills"))
    }

    /// Retrieve workspace skills directory.
    pub fn workspace_skills_dir() -> PathBuf {
        PathBuf::from(".agents/skills")
    }

    /// Return readable skills together with per-source health collected from
    /// the same roots used by the app-managed skill catalog.
    pub fn scan_snapshot() -> SkillCatalogSnapshot {
        let skills = Self::scan_skills();
        let roots = [
            ("user_skills", Self::global_skills_dir()),
            ("workspace_skills", Some(Self::workspace_skills_dir())),
            ("workspace_legacy", Some(PathBuf::from(".skills"))),
        ];
        let sources = roots
            .into_iter()
            .map(|(source_id, root)| scan_skill_source(source_id, root.as_deref(), &skills))
            .collect();
        SkillCatalogSnapshot { skills, sources }
    }

    /// Scan all discovered skill directories (~/.agents/skills and workspace .agents/skills) and parse manifests.
    pub fn scan_skills() -> Vec<SkillManifest> {
        let mut manifests = Vec::new();
        let mut seen = std::collections::HashSet::new();

        // Scan global and workspace paths if they exist
        let scan_paths = vec![
            Self::global_skills_dir(),
            Some(Self::workspace_skills_dir()),
        ];
        for opt_path in scan_paths.into_iter().flatten() {
            if opt_path.exists() && opt_path.is_dir() {
                if let Ok(entries) = std::fs::read_dir(&opt_path) {
                    for entry in entries.flatten() {
                        let path = entry.path();
                        if path.is_dir() {
                            let manifest_file = path.join("manifest.json");
                            if manifest_file.exists() {
                                if let Ok(content) = std::fs::read_to_string(&manifest_file) {
                                    if let Ok(mut manifest) =
                                        serde_json::from_str::<SkillManifest>(&content)
                                    {
                                        manifest.declared_risk_level =
                                            Some(manifest.risk_level.clone());
                                        manifest.risk_level = SkillManifest::assess_risk(
                                            &manifest.tools,
                                            &manifest.permissions,
                                        )
                                        .0;
                                        manifest.is_installed = true;
                                        manifest.verified = false;
                                        manifest.install_path = Some(path.clone());
                                        manifest.installation_root =
                                            path.parent().map(PathBuf::from);
                                        manifest.display_name = manifest
                                            .install_path
                                            .as_ref()
                                            .and_then(|value| value.file_name())
                                            .map(|value| value.to_string_lossy().to_string());
                                        manifest.source = manifest
                                            .install_path
                                            .as_ref()
                                            .and_then(|path| {
                                                pivon_tools::skills::read_skill_provenance(path)
                                            })
                                            .map(|request| request.source);
                                        manifest.can_update = manifest
                                            .source
                                            .as_ref()
                                            .is_some_and(SkillSource::supports_updates);
                                        manifest.can_remove = true;
                                        manifest.provenance_status = if manifest.source.is_some() {
                                            "source-declared-unverified".to_string()
                                        } else {
                                            "local-unverified".to_string()
                                        };
                                        manifest.content_hash =
                                            skill_content_hash(&path.join("SKILL.md"));
                                        if seen.insert(skill_identity(&path)) {
                                            manifests.push(manifest);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // Downloaded skills may contain only SKILL.md. Preserve the metadata
        // that was actually discovered and do not manufacture verification or
        // permission claims for missing manifest fields.
        for skill in pivon_tools::skills::discover_skills(None) {
            let install_path = skill.path.parent().map(PathBuf::from);
            let identity_path = install_path.as_deref().unwrap_or(&skill.path);
            if seen.insert(skill_identity(identity_path)) {
                let source_declared = skill.source.is_some();
                let can_update = skill
                    .source
                    .as_ref()
                    .is_some_and(SkillSource::supports_updates);
                let source = skill.source.clone();
                let (risk_level, _) = SkillManifest::assess_risk(&[], &[]);
                manifests.push(SkillManifest {
                    name: skill.name,
                    version: skill.version.unwrap_or_default(),
                    description: skill.description,
                    author: skill.author,
                    tools: Vec::new(),
                    permissions: Vec::new(),
                    scripts: Vec::new(),
                    // SKILL.md does not provide an independently verified manifest.
                    risk_level,
                    declared_risk_level: None,
                    verified: false,
                    is_installed: true,
                    install_path: install_path.clone(),
                    installation_root: install_path
                        .as_ref()
                        .and_then(|path| path.parent())
                        .map(PathBuf::from),
                    display_name: skill
                        .path
                        .parent()
                        .and_then(|path| path.file_name())
                        .map(|name| name.to_string_lossy().to_string()),
                    source,
                    can_update,
                    can_remove: skill
                        .path
                        .parent()
                        .is_some_and(pivon_tools::skills::is_removable_skill_path),
                    provenance_status: if source_declared {
                        "source-declared-unverified".to_string()
                    } else {
                        "local-unverified".to_string()
                    },
                    content_hash: skill_content_hash(&skill.path),
                });
            }
        }

        manifests
    }
}

fn scan_skill_source(
    source_id: &str,
    root: Option<&Path>,
    skills: &[SkillManifest],
) -> SkillSourceStatus {
    let Some(root) = root else {
        return source_status(
            source_id,
            SkillSourcePhase::Unavailable,
            0,
            Some("The skill folder location is unavailable."),
        );
    };

    let metadata = match std::fs::metadata(root) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return source_status(source_id, SkillSourcePhase::Missing, 0, None);
        }
        Err(_) => {
            return source_status(
                source_id,
                SkillSourcePhase::Unavailable,
                0,
                Some("The skill folder could not be opened."),
            );
        }
    };
    if !metadata.is_dir() || std::fs::read_dir(root).is_err() {
        return source_status(
            source_id,
            SkillSourcePhase::Unavailable,
            0,
            Some("The skill folder could not be opened."),
        );
    }

    let canonical_root = root.canonicalize().ok();
    let discovered_count = skills
        .iter()
        .filter(|skill| {
            skill.install_path.as_deref().is_some_and(|path| {
                let canonical_path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
                canonical_root.as_ref().map_or_else(
                    || path.starts_with(root),
                    |root| canonical_path.starts_with(root),
                )
            })
        })
        .count();
    let partial = source_has_read_issues(root);
    source_status(
        source_id,
        if partial {
            SkillSourcePhase::Partial
        } else {
            SkillSourcePhase::Available
        },
        discovered_count,
        partial.then_some("Some skill entries could not be read."),
    )
}

fn source_status(
    source_id: &str,
    phase: SkillSourcePhase,
    discovered_count: usize,
    error: Option<&str>,
) -> SkillSourceStatus {
    SkillSourceStatus {
        source_id: source_id.to_string(),
        phase,
        discovered_count,
        error: error.map(str::to_string),
    }
}

/// Inspect source contents separately from catalog parsing because the shared
/// discovery helper intentionally drops traversal and read errors. The catalog
/// can still display readable skills while this status reports skipped entries.
fn source_has_read_issues(root: &Path) -> bool {
    let mut pending = vec![root.to_path_buf()];
    let mut visited = HashSet::new();
    let mut partial = false;

    while let Some(directory) = pending.pop() {
        let identity = match std::fs::canonicalize(&directory) {
            Ok(identity) => identity,
            Err(_) => {
                partial = true;
                continue;
            }
        };
        if !visited.insert(identity) {
            continue;
        }
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(_) => {
                partial = true;
                continue;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    partial = true;
                    continue;
                }
            };
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let metadata = match std::fs::metadata(&path) {
                Ok(metadata) => metadata,
                Err(_) => {
                    partial = true;
                    continue;
                }
            };
            if metadata.is_dir() {
                pending.push(path);
            } else if name.eq_ignore_ascii_case("SKILL.md") {
                if !skill_frontmatter_is_readable(&path) {
                    partial = true;
                }
            } else if name.eq_ignore_ascii_case("manifest.json") {
                match std::fs::read_to_string(path) {
                    Ok(contents) => {
                        if serde_json::from_str::<SkillManifest>(&contents).is_err() {
                            partial = true;
                        }
                    }
                    Err(_) => partial = true,
                }
            }
        }
    }

    partial
}

fn skill_frontmatter_is_readable(path: &Path) -> bool {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(_) => return false,
    };
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return false;
    }
    if line.trim() != "---" {
        return true;
    }

    line.clear();
    loop {
        match reader.read_line(&mut line) {
            Ok(0) => return true,
            Ok(_) if line.trim() == "---" => return true,
            Ok(_) => line.clear(),
            Err(_) => return false,
        }
    }
}

fn skill_identity(path: &std::path::Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_manifest_risk_assessment() {
        let (risk_low, verified_low) = SkillManifest::assess_risk(&["read_file".to_string()], &[]);
        assert_eq!(risk_low, "low");
        assert!(!verified_low);

        let (risk_high, verified_high) =
            SkillManifest::assess_risk(&["shell_exec".to_string()], &[]);
        assert_eq!(risk_high, "high");
        assert!(!verified_high);
    }

    #[test]
    fn test_skill_manifest_serialization() {
        let manifest = SkillManifest {
            name: "test-skill".to_string(),
            version: "1.0.0".to_string(),
            description: "Test description".to_string(),
            author: Some("Dev".to_string()),
            tools: vec!["read_file".to_string()],
            permissions: vec![],
            scripts: vec!["run.sh".to_string()],
            risk_level: "low".to_string(),
            declared_risk_level: Some("low".to_string()),
            verified: true,
            is_installed: false,
            install_path: None,
            installation_root: None,
            display_name: None,
            source: None,
            can_update: false,
            can_remove: false,
            provenance_status: "local-unverified".to_string(),
            content_hash: None,
        };

        let serialized = serde_json::to_string(&manifest).unwrap();
        let deserialized: SkillManifest = serde_json::from_str(&serialized).unwrap();
        assert_eq!(manifest.name, deserialized.name);
        assert_eq!(manifest.version, deserialized.version);
    }

    #[test]
    fn assessed_risk_does_not_follow_declared_risk_and_empty_access_is_unknown() {
        let (risk, trusted) = SkillManifest::assess_risk(&["shell_exec".to_string()], &[]);
        assert_eq!(risk, "high");
        assert!(!trusted);

        let (unknown, trusted) = SkillManifest::assess_risk(&[], &[]);
        assert_eq!(unknown, "unknown");
        assert!(!trusted);
    }

    #[test]
    fn test_scan_skills_scans_directories() {
        let root = std::env::temp_dir().join(format!(
            "pivon-skill-source-test-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(root.join("readable-skill")).unwrap();
        std::fs::create_dir_all(root.join("broken-skill")).unwrap();
        std::fs::create_dir_all(root.join("invalid-utf8-skill")).unwrap();
        std::fs::write(
            root.join("readable-skill").join("SKILL.md"),
            "---\nname: readable-skill\ndescription: A readable fixture.\n---\nBody\n",
        )
        .unwrap();
        std::fs::write(root.join("broken-skill").join("manifest.json"), "{").unwrap();
        std::fs::write(
            root.join("invalid-utf8-skill").join("SKILL.md"),
            b"---\nname: invalid-\xff\n---\nBody\n",
        )
        .unwrap();

        let discovered = pivon_tools::skills::discover_skills(Some(std::slice::from_ref(&root)));
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].name, "readable-skill");

        let skills = vec![SkillManifest {
            name: discovered[0].name.clone(),
            version: String::new(),
            description: discovered[0].description.clone(),
            author: discovered[0].author.clone(),
            tools: Vec::new(),
            permissions: Vec::new(),
            scripts: Vec::new(),
            risk_level: "unknown".to_string(),
            declared_risk_level: None,
            verified: false,
            is_installed: true,
            install_path: discovered[0].path.parent().map(PathBuf::from),
            installation_root: None,
            display_name: None,
            source: None,
            can_update: false,
            can_remove: true,
            provenance_status: "local-unverified".to_string(),
            content_hash: None,
        }];
        let status = scan_skill_source("private", Some(&root), &skills);
        assert_eq!(status.phase, SkillSourcePhase::Partial);
        assert_eq!(status.discovered_count, 1);
        assert!(!status
            .error
            .unwrap()
            .contains(&root.to_string_lossy().to_string()));

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn skill_source_status_distinguishes_missing_empty_and_unavailable() {
        let root = std::env::temp_dir().join(format!(
            "pivon-skill-source-state-test-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let missing = scan_skill_source("missing", Some(&root), &[]);
        assert_eq!(missing.phase, SkillSourcePhase::Missing);
        assert_eq!(missing.discovered_count, 0);

        std::fs::create_dir_all(&root).unwrap();
        let empty = scan_skill_source("empty", Some(&root), &[]);
        assert_eq!(empty.phase, SkillSourcePhase::Available);
        assert_eq!(empty.discovered_count, 0);

        let file = root.join("not-a-folder");
        std::fs::write(&file, "fixture").unwrap();
        let unavailable = scan_skill_source("unavailable", Some(&file), &[]);
        assert_eq!(unavailable.phase, SkillSourcePhase::Unavailable);
        assert!(!unavailable
            .error
            .unwrap()
            .contains(&root.to_string_lossy().to_string()));

        std::fs::remove_dir_all(root).unwrap();
    }
}
