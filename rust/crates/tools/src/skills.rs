use crate::Tool;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use walkdir::WalkDir;

/// Frontmatter metadata parsed from SKILL.md.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SkillMetadata {
    pub name: Option<String>,
    pub description: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
}

/// A discovered skill in the user's or workspace's skills directory.
#[derive(Debug, Clone)]
pub struct DiscoveredSkill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

/// Discovered online skill repository or package.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OnlineSkillResult {
    pub name: String,
    pub repo: String,
    pub description: String,
    pub url: String,
    pub install_command: String,
    pub stars: Option<u64>,
}

/// Helper function to discover all SKILL.md files in ~/.agents/skills/ and workspace .agents/skills.
pub fn discover_skills(custom_paths: Option<&[PathBuf]>) -> Vec<DiscoveredSkill> {
    let mut search_dirs = Vec::new();

    if let Some(paths) = custom_paths {
        search_dirs.extend_from_slice(paths);
    } else {
        // 1. Primary: ~/.agents/skills/
        if let Some(home) = dirs::home_dir() {
            let primary = home.join(".agents").join("skills");
            if primary.exists() {
                search_dirs.push(primary);
            }
        }

        // 2. Workspace fallback: .agents/skills or .skills
        let ws_primary = PathBuf::from(".agents").join("skills");
        if ws_primary.exists() {
            search_dirs.push(ws_primary);
        }
        let ws_fallback = PathBuf::from(".skills");
        if ws_fallback.exists() {
            search_dirs.push(ws_fallback);
        }
    }

    let mut skills = Vec::new();

    for dir in search_dirs {
        for entry in WalkDir::new(&dir)
            .follow_links(true)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            if entry.file_type().is_file() {
                let file_name = entry.file_name().to_string_lossy();
                if file_name.eq_ignore_ascii_case("SKILL.md") {
                    if let Ok(content) = fs::read_to_string(entry.path()) {
                        let (meta, _) = parse_skill_content(&content);
                        let fallback_name = entry
                            .path()
                            .parent()
                            .and_then(|p| p.file_name())
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| "unnamed-skill".to_string());

                        let name = meta.name.unwrap_or(fallback_name);
                        let description = meta
                            .description
                            .unwrap_or_else(|| "No description provided.".to_string());

                        skills.push(DiscoveredSkill {
                            name,
                            description,
                            path: entry.path().to_path_buf(),
                        });
                    }
                }
            }
        }
    }

    skills
}

/// Parse YAML frontmatter and body from a SKILL.md file.
pub fn parse_skill_content(content: &str) -> (SkillMetadata, String) {
    let trimmed = content.trim_start();
    if let Some(after_first) = trimmed.strip_prefix("---") {
        if let Some(end_idx) = after_first.find("---") {
            let yaml_str = &after_first[..end_idx];
            let body = after_first[end_idx..]
                .strip_prefix("---")
                .unwrap_or_default();
            let meta: SkillMetadata = serde_yaml::from_str(yaml_str).unwrap_or_default();
            return (meta, body.trim().to_string());
        }
    }

    (SkillMetadata::default(), content.to_string())
}

/// Curated fallback catalog of top public agent skills packages.
fn curated_skills_catalog() -> Vec<OnlineSkillResult> {
    vec![
        OnlineSkillResult {
            name: "dart-lang/skills".to_string(),
            repo: "dart-lang/skills".to_string(),
            description: "Official Dart & Flutter agent skills for unit testing, widgets, state management, HTTP, CLI apps, architecture best practices, and runtime debugging.".to_string(),
            url: "https://github.com/dart-lang/skills".to_string(),
            install_command: "npx skills add dart-lang/skills --skill '*' --agent universal --yes".to_string(),
            stars: Some(120),
        },
        OnlineSkillResult {
            name: "flutter-skills".to_string(),
            repo: "flutter/skills".to_string(),
            description: "Flutter UI layout builder, responsive widgets, animations, declarative routing (go_router), and widget testing skills.".to_string(),
            url: "https://github.com/flutter/skills".to_string(),
            install_command: "npx skills add flutter/skills --skill '*' --yes".to_string(),
            stars: Some(95),
        },
        OnlineSkillResult {
            name: "rust-skills".to_string(),
            repo: "leonardomso/rust-skills".to_string(),
            description: "Comprehensive Rust coding guidelines with 265 rules across 26 categories (ownership, async, safety, memory optimization, clippy).".to_string(),
            url: "https://github.com/leonardomso/rust-skills".to_string(),
            install_command: "npx skills add leonardomso/rust-skills --yes".to_string(),
            stars: Some(340),
        },
        OnlineSkillResult {
            name: "slint-ui-skills".to_string(),
            repo: "slint-ui/slint-skills".to_string(),
            description: "Declarative GUI skills for Slint markup language, property bindings, and Rust/C++ interop.".to_string(),
            url: "https://github.com/slint-ui/slint".to_string(),
            install_command: "npx skills add slint-ui/skills --yes".to_string(),
            stars: Some(85),
        },
        OnlineSkillResult {
            name: "code-standards".to_string(),
            repo: "agents-skills/code-standards".to_string(),
            description: "Safe repository-aware coding standards, evidence-based verification, and clean refactoring rules.".to_string(),
            url: "https://github.com/agents-skills/code-standards".to_string(),
            install_command: "npx skills add agents-skills/code-standards --yes".to_string(),
            stars: Some(210),
        },
        OnlineSkillResult {
            name: "anthropic-agent-skills".to_string(),
            repo: "anthropics/skills".to_string(),
            description: "Official Anthropic agent skills for code review, data science, web research, and API integrations.".to_string(),
            url: "https://github.com/anthropics/skills".to_string(),
            install_command: "npx skills add anthropics/skills --yes".to_string(),
            stars: Some(520),
        },
        OnlineSkillResult {
            name: "android-cli-skills".to_string(),
            repo: "google/android-cli-skills".to_string(),
            description: "Android CLI emulator management, Gradle builds, UI inspection, and Android SDK tooling skills.".to_string(),
            url: "https://github.com/google/android-cli-skills".to_string(),
            install_command: "npx skills add google/android-cli-skills --yes".to_string(),
            stars: Some(78),
        },
    ]
}

/// GitHub Search Repositories API response structure
#[derive(Deserialize)]
struct GitHubSearchResponse {
    items: Vec<GitHubRepoItem>,
}

#[derive(Deserialize)]
struct GitHubRepoItem {
    full_name: String,
    description: Option<String>,
    html_url: String,
    stargazers_count: u64,
}

/// Tool to search both local installed skills and the vast online skills market (GitHub / Agent Skills).
#[derive(Default)]
pub struct SkillFinderTool {
    pub search_dirs: Option<Vec<PathBuf>>,
    pub client: Option<reqwest::Client>,
}

#[async_trait]
impl Tool for SkillFinderTool {
    fn name(&self) -> &str {
        "find_skills"
    }

    fn description(&self) -> &str {
        "Search for new agent skills both locally in ~/.agents/skills/ and online across the global Agent Skills ecosystem (e.g. searching for 'dart', 'rust', 'flutter', 'sqlite', 'testing'). Returns descriptions, URLs, and install instructions. Use when asked to find or discover skills for specific technologies."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "The topic, programming language, or task to find skills for (e.g. 'dart', 'rust', 'flutter', 'unit-testing')."
                },
                "search_online": {
                    "type": "boolean",
                    "description": "Whether to search online repositories and the Agent Skills market (default: true)."
                }
            },
            "required": ["query"]
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<String> {
        let query = args["query"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Missing 'query' parameter"))?
            .to_lowercase();

        let search_online = args["search_online"].as_bool().unwrap_or(true);

        let mut output = format!("🔍 **Skill Search Results for '{}'**\n\n", query);

        // 1. Check local installed skills
        let local_skills = discover_skills(self.search_dirs.as_deref());
        let local_matches: Vec<&DiscoveredSkill> = local_skills
            .iter()
            .filter(|s| {
                let combined = format!("{} {}", s.name, s.description).to_lowercase();
                combined.contains(&query)
            })
            .collect();

        if !local_matches.is_empty() {
            output.push_str("### 💻 Locally Installed Skills:\n");
            for s in local_matches {
                output.push_str(&format!(
                    "- **{}**: {}\n  *Path:* {}\n  *(Use `read_skills` with `{}` to activate)*\n\n",
                    s.name,
                    s.description.trim(),
                    s.path.display(),
                    s.name
                ));
            }
        }

        // 2. Search online skills market if requested
        if search_online {
            output.push_str("### 🌐 Online Skills Market & Repositories:\n");

            let mut online_results = Vec::new();

            // Match from curated catalog first
            for curated in curated_skills_catalog() {
                let combined = format!("{} {} {}", curated.name, curated.repo, curated.description)
                    .to_lowercase();
                if combined.contains(&query) {
                    online_results.push(curated);
                }
            }

            // Live GitHub API Search
            let client = self.client.clone().unwrap_or_else(|| {
                reqwest::Client::builder()
                    .user_agent("Piertanova-AI-Agent/0.2.0")
                    .timeout(Duration::from_secs(8))
                    .build()
                    .unwrap_or_default()
            });

            let github_url = format!(
                "https://api.github.com/search/repositories?q={}+skill+in:name,description,topics&sort=stars&order=desc&per_page=6",
                urlencoding::encode(&query)
            );

            if let Ok(resp) = client.get(&github_url).send().await {
                if resp.status().is_success() {
                    if let Ok(search_data) = resp.json::<GitHubSearchResponse>().await {
                        for item in search_data.items {
                            if !online_results
                                .iter()
                                .any(|r| r.repo.eq_ignore_ascii_case(&item.full_name))
                            {
                                online_results.push(OnlineSkillResult {
                                    name: item.full_name.clone(),
                                    repo: item.full_name.clone(),
                                    description: item
                                        .description
                                        .unwrap_or_else(|| "No description provided.".to_string()),
                                    url: item.html_url,
                                    install_command: format!(
                                        "npx skills add {} --yes",
                                        item.full_name
                                    ),
                                    stars: Some(item.stargazers_count),
                                });
                            }
                        }
                    }
                }
            }

            if online_results.is_empty() {
                output.push_str(&format!(
                    "No online skill packages specifically matched '{}'.\n",
                    query
                ));
            } else {
                for skill in online_results {
                    let stars_str = skill
                        .stars
                        .map(|s| format!(" (⭐ {})", s))
                        .unwrap_or_default();
                    output.push_str(&format!(
                        "- **[{}]({})**{}\n  {}\n  *Install via:* `{}`\n  *Or call `install_skill` with `repo: \"{}\"`*\n\n",
                        skill.name, skill.url, stars_str, skill.description.trim(), skill.install_command, skill.repo
                    ));
                }
            }
        }

        Ok(output)
    }
}

/// Tool to read the full SKILL.md documentation and instructions for a specific installed skill.
#[derive(Default)]
pub struct SkillsReaderTool {
    pub search_dirs: Option<Vec<PathBuf>>,
}

#[async_trait]
impl Tool for SkillsReaderTool {
    fn name(&self) -> &str {
        "read_skills"
    }

    fn description(&self) -> &str {
        "Read detailed instructions and guidelines from a specific SKILL.md file or list all locally installed skills. When skill_name is provided (e.g. 'rust-skills', 'flutter-animations'), returns the complete markdown guide for the task. When omitted, returns a formatted catalog of all locally installed skills with descriptions and file paths."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "skill_name": {
                    "type": "string",
                    "description": "The name or path of the skill to read (e.g. 'rust-skills', 'flutter-animations'). If omitted, lists all locally installed skills."
                }
            }
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<String> {
        let skill_name_opt = args["skill_name"].as_str();

        if let Some(skill_name) = skill_name_opt {
            // 1. Direct path check
            let direct_path = Path::new(skill_name);
            if direct_path.exists() && direct_path.is_file() {
                let content = fs::read_to_string(direct_path)?;
                return Ok(content);
            }

            // 2. Lookup in discovered skills (exact, parent dirname, prefix, or substring)
            let skills = discover_skills(self.search_dirs.as_deref());
            let target = skills
                .iter()
                .find(|s| {
                    s.name.eq_ignore_ascii_case(skill_name)
                        || s.path
                            .parent()
                            .and_then(|p| p.file_name())
                            .map(|n| n.to_string_lossy().eq_ignore_ascii_case(skill_name))
                            .unwrap_or(false)
                })
                .or_else(|| {
                    let q_lower = skill_name.trim().to_lowercase();
                    skills.iter().find(|s| {
                        let s_lower = s.name.to_lowercase();
                        s_lower.starts_with(&q_lower) || s_lower.contains(&q_lower)
                    })
                });

            if let Some(skill) = target {
                let content = fs::read_to_string(&skill.path)?;
                Ok(format!(
                    "# Skill: {}\nSource: {}\n\n{}",
                    skill.name,
                    skill.path.display(),
                    content
                ))
            } else {
                anyhow::bail!(
                    "Skill '{}' not found locally. Call 'find_skills' to search online repositories and install it.",
                    skill_name
                );
            }
        } else {
            // List all local skills
            let skills = discover_skills(self.search_dirs.as_deref());
            if skills.is_empty() {
                return Ok(
                    "No skills currently installed in ~/.agents/skills/ or workspace.".to_string(),
                );
            }

            let mut output = format!("Installed Skills ({}):\n\n", skills.len());
            for skill in skills {
                output.push_str(&format!(
                    "- **{}**: {}\n  *Path:* {}\n",
                    skill.name,
                    skill.description.trim(),
                    skill.path.display()
                ));
            }
            Ok(output)
        }
    }
}

/// Tool to install or download a new skill into ~/.agents/skills/.
#[derive(Default)]
pub struct SkillInstallTool {
    pub target_dir: Option<PathBuf>,
    pub client: Option<reqwest::Client>,
}

#[async_trait]
impl Tool for SkillInstallTool {
    fn name(&self) -> &str {
        "install_skill"
    }

    fn description(&self) -> &str {
        "Download and install a new agent skill into the local agent skills directory (~/.agents/skills/) from a GitHub repository (e.g. 'dart-lang/skills', 'leonardomso/rust-skills') or direct raw SKILL.md URL."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "repo_or_url": {
                    "type": "string",
                    "description": "GitHub repository (e.g. 'dart-lang/skills', 'leonardomso/rust-skills') or direct raw SKILL.md URL."
                },
                "skill_name": {
                    "type": "string",
                    "description": "Optional name for the installed skill directory."
                }
            },
            "required": ["repo_or_url"]
        })
    }

    fn is_mutating(&self) -> bool {
        true
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<String> {
        let repo_or_url = args["repo_or_url"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Missing 'repo_or_url' parameter"))?;

        let home_dir =
            dirs::home_dir().ok_or_else(|| anyhow::anyhow!("Cannot determine home directory"))?;
        let base_skills_dir = self
            .target_dir
            .clone()
            .unwrap_or_else(|| home_dir.join(".agents").join("skills"));

        let inferred_name = if let Some(custom) = args["skill_name"].as_str() {
            custom.to_string()
        } else {
            repo_or_url
                .split('/')
                .next_back()
                .unwrap_or("installed-skill")
                .trim_end_matches(".git")
                .to_string()
        };

        let target_skill_dir = base_skills_dir.join(&inferred_name);
        fs::create_dir_all(&target_skill_dir)?;

        let client = self.client.clone().unwrap_or_else(|| {
            reqwest::Client::builder()
                .user_agent("Piertanova-AI-Agent/0.2.0")
                .timeout(Duration::from_secs(15))
                .build()
                .unwrap_or_default()
        });

        // Determine download URL
        let download_url =
            if repo_or_url.starts_with("http://") || repo_or_url.starts_with("https://") {
                if repo_or_url.contains("raw.githubusercontent.com") {
                    repo_or_url.to_string()
                } else {
                    format!("{}/raw/main/SKILL.md", repo_or_url.trim_end_matches('/'))
                }
            } else {
                format!(
                    "https://raw.githubusercontent.com/{}/main/SKILL.md",
                    repo_or_url.trim_matches('/')
                )
            };

        let resp = client.get(&download_url).send().await?;
        if !resp.status().is_success() {
            // Try master branch fallback
            let fallback_url = download_url.replace("/main/", "/master/");
            let fallback_resp = client.get(&fallback_url).send().await?;
            if !fallback_resp.status().is_success() {
                anyhow::bail!(
                    "Failed to download SKILL.md from '{}'. Please check repository name or install manually with: `npx skills add {}`",
                    download_url,
                    repo_or_url
                );
            }
            let body = fallback_resp.text().await?;
            let dest_file = target_skill_dir.join("SKILL.md");
            fs::write(&dest_file, body)?;
            return Ok(format!(
                "Successfully installed skill '{}' into '{}'. You can now read it using `read_skills` with `{}`.",
                inferred_name,
                dest_file.display(),
                inferred_name
            ));
        }

        let body = resp.text().await?;
        let dest_file = target_skill_dir.join("SKILL.md");
        fs::write(&dest_file, body)?;

        Ok(format!(
            "Successfully installed skill '{}' into '{}'. You can now read it using `read_skills` with `{}`.",
            inferred_name,
            dest_file.display(),
            inferred_name
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_skill_finder_online_and_local() {
        let temp_dir = std::env::temp_dir().join("piertanova_test_skills_online");
        let skill_dir = temp_dir.join("dart-test-skill");
        let _ = fs::create_dir_all(&skill_dir);

        let skill_content = r#"---
name: dart-test-skill
description: Dart unit testing and mock assertions
---

# Dart Testing
Use package:test
"#;
        fs::write(skill_dir.join("SKILL.md"), skill_content).unwrap();

        let finder = SkillFinderTool {
            search_dirs: Some(vec![temp_dir.clone()]),
            client: None,
        };

        // Test finding dart skills (finds both local and online catalog)
        let search_res = finder
            .execute(json!({ "query": "dart", "search_online": true }))
            .await
            .expect("finder should succeed");

        assert!(search_res.contains("Locally Installed Skills"));
        assert!(search_res.contains("dart-test-skill"));
        assert!(search_res.contains("Online Skills Market"));
        assert!(search_res.contains("dart-lang/skills"));

        let _ = fs::remove_dir_all(temp_dir);
    }

    #[tokio::test]
    async fn test_skills_reader_fuzzy_language_match() {
        let temp_dir = std::env::temp_dir().join("piertanova_test_skills_fuzzy");
        let skill_dir = temp_dir.join("rust-skills");
        let _ = fs::create_dir_all(&skill_dir);

        let skill_content = r#"---
name: rust-skills
description: Comprehensive Rust coding guidelines with 265 rules
---

# Rust Guidelines
Follow safe ownership.
"#;
        fs::write(skill_dir.join("SKILL.md"), skill_content).unwrap();

        let reader = SkillsReaderTool {
            search_dirs: Some(vec![temp_dir.clone()]),
        };

        // Reading with language name "rust" should resolve "rust-skills"
        let res = reader
            .execute(json!({ "skill_name": "rust" }))
            .await
            .expect("reader should resolve 'rust' to 'rust-skills'");

        assert!(res.contains("rust-skills"));
        assert!(res.contains("Comprehensive Rust coding guidelines"));

        let _ = fs::remove_dir_all(temp_dir);
    }
}
