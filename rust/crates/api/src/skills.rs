use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tracing::info;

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
    #[serde(default)]
    pub verified: bool,
    #[serde(default)]
    pub is_installed: bool,
    #[serde(default)]
    pub install_path: Option<PathBuf>,
}

fn default_risk_level() -> String {
    "medium".to_string()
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

        if has_shell {
            ("high".to_string(), false)
        } else if has_network || has_filesystem_write {
            ("medium".to_string(), true)
        } else {
            ("low".to_string(), true)
        }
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

    /// Scan all discovered skill directories and parse manifests.
    pub fn scan_skills() -> Vec<SkillManifest> {
        let mut manifests = Vec::new();

        // 1. Built-in default skills
        manifests.push(SkillManifest {
            name: "git-commit-helper".to_string(),
            version: "1.0.0".to_string(),
            description: "Automated git commit messages adhering to Conventional Commits standard."
                .to_string(),
            author: Some("Piertanova Core Team".to_string()),
            tools: vec!["shell_exec".to_string(), "read_file".to_string()],
            permissions: vec!["git-read".to_string()],
            scripts: vec!["commit_helper.sh".to_string()],
            risk_level: "low".to_string(),
            verified: true,
            is_installed: true,
            install_path: None,
        });

        manifests.push(SkillManifest {
            name: "doc-generator".to_string(),
            version: "1.2.0".to_string(),
            description:
                "Generates clean API documentation and markdown guides from Rust / Dart code."
                    .to_string(),
            author: Some("Piertanova Community".to_string()),
            tools: vec!["read_file".to_string(), "write_file".to_string()],
            permissions: vec!["filesystem-write".to_string()],
            scripts: vec![],
            risk_level: "low".to_string(),
            verified: true,
            is_installed: true,
            install_path: None,
        });

        manifests.push(SkillManifest {
            name: "web-research-agent".to_string(),
            version: "0.9.0".to_string(),
            description: "Deep web research and technical documentation summarization tool."
                .to_string(),
            author: Some("Community (Unverified)".to_string()),
            tools: vec!["http_get".to_string(), "read_file".to_string()],
            permissions: vec!["network".to_string()],
            scripts: vec!["fetch.py".to_string()],
            risk_level: "medium".to_string(),
            verified: false,
            is_installed: false,
            install_path: None,
        });

        // 2. Scan global and workspace paths if they exist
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
                                        manifest.is_installed = true;
                                        manifest.install_path = Some(path);
                                        manifests.push(manifest);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        manifests
    }

    /// 1-Click install skill by name.
    pub fn install_skill(manifest: &SkillManifest) -> Result<PathBuf> {
        let target_dir = Self::global_skills_dir()
            .unwrap_or_else(|| PathBuf::from(".agents/skills"))
            .join(&manifest.name);

        std::fs::create_dir_all(&target_dir).context(format!(
            "Failed to create skill directory at {}",
            target_dir.display()
        ))?;

        let manifest_file = target_dir.join("manifest.json");
        let json_str = serde_json::to_string_pretty(manifest)?;
        std::fs::write(&manifest_file, json_str)?;

        info!(
            "Successfully installed skill '{}' to {}",
            manifest.name,
            target_dir.display()
        );
        Ok(target_dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_manifest_risk_assessment() {
        let (risk_low, verified_low) = SkillManifest::assess_risk(&["read_file".to_string()], &[]);
        assert_eq!(risk_low, "low");
        assert!(verified_low);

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
            verified: true,
            is_installed: false,
            install_path: None,
        };

        let serialized = serde_json::to_string(&manifest).unwrap();
        let deserialized: SkillManifest = serde_json::from_str(&serialized).unwrap();
        assert_eq!(manifest.name, deserialized.name);
        assert_eq!(manifest.version, deserialized.version);
    }

    #[test]
    fn test_scan_skills_returns_defaults() {
        let skills = SkillCatalog::scan_skills();
        assert!(!skills.is_empty());
        assert!(skills.iter().any(|s| s.name == "git-commit-helper"));
    }
}
