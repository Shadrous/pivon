use crate::{Tool, ToolCapability};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};
use std::time::Duration;
use walkdir::WalkDir;

fn redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        let source_is_loopback = attempt.previous().first().is_some_and(is_loopback_url);
        if source_is_loopback && !is_loopback_url(attempt.url()) {
            return attempt.error("loopback endpoint cannot redirect to public host");
        }
        if !crate::ToolExecutionPolicy::current().allows(crate::ToolCapability::PublicNetwork) {
            return attempt.error("public request revoked by application policy");
        }
        attempt.follow()
    })
}

fn is_loopback_url(url: &reqwest::Url) -> bool {
    match url.host_str() {
        Some("localhost") => true,
        Some(host) => host
            .parse::<std::net::IpAddr>()
            .map(|address| address.is_loopback())
            .unwrap_or(false),
        None => false,
    }
}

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
    pub version: Option<String>,
    pub author: Option<String>,
}

/// App-owned runtime Skill Storage entry.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoredSkill {
    pub name: String,
    pub description: String,
    pub location: PathBuf,
    pub version: Option<String>,
    pub author: Option<String>,
}

static SKILL_STORAGE: OnceLock<RwLock<Vec<StoredSkill>>> = OnceLock::new();

fn skill_storage() -> &'static RwLock<Vec<StoredSkill>> {
    SKILL_STORAGE.get_or_init(|| RwLock::new(Vec::new()))
}

/// Refresh the app-owned Skill Storage from the authoritative skill folders.
fn discovered_stored_skills(custom_paths: Option<&[PathBuf]>) -> Vec<StoredSkill> {
    let mut seen = std::collections::HashSet::new();
    discover_skills(custom_paths)
        .into_iter()
        .filter(|skill| seen.insert(skill.name.to_lowercase()))
        .map(|skill| StoredSkill {
            name: skill.name,
            description: skill.description,
            location: skill.path,
            version: skill.version,
            author: skill.author,
        })
        .collect()
}

/// Refresh the app-owned Skill Storage from the authoritative skill folders.
pub fn refresh_skill_storage(custom_paths: Option<&[PathBuf]>) -> Vec<StoredSkill> {
    let records = discovered_stored_skills(custom_paths);
    if let Ok(mut storage) = skill_storage().write() {
        *storage = records.clone();
    }
    records
}

/// Return the current app-owned Skill Storage snapshot.
pub fn list_stored_skills() -> Vec<StoredSkill> {
    skill_storage()
        .read()
        .map(|storage| storage.clone())
        .unwrap_or_default()
}

fn find_stored_skill(skills: &[StoredSkill], skill_name: &str) -> Option<StoredSkill> {
    let query = skill_name.trim().to_lowercase();
    skills
        .iter()
        .find(|skill| {
            skill.name.to_lowercase() == query
                || skill
                    .location
                    .parent()
                    .and_then(|path| path.file_name())
                    .map(|name| name.to_string_lossy().to_lowercase() == query)
                    .unwrap_or(false)
                || skill.name.to_lowercase().starts_with(&query)
                || skill.name.to_lowercase().contains(&query)
        })
        .cloned()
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
                    if let Ok(meta) = read_skill_metadata(entry.path()) {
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
                            version: meta.version,
                            author: meta.author,
                        });
                    }
                }
            }
        }
    }

    skills
}

/// Read only the YAML frontmatter needed for the Skills catalog.
///
/// Full skill instructions stay on disk until `read_skills` is explicitly
/// dispatched for a selected skill. This keeps discovery cheap and prevents
/// the initial model context from loading every SKILL.md body.
fn read_skill_metadata(path: &Path) -> std::io::Result<SkillMetadata> {
    let file = fs::File::open(path)?;
    let mut reader = BufReader::new(file);
    let mut line = String::new();

    reader.read_line(&mut line)?;
    if line.trim() != "---" {
        return Ok(SkillMetadata::default());
    }

    let mut yaml = String::new();
    line.clear();
    loop {
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        if line.trim() == "---" {
            break;
        }
        yaml.push_str(&line);
        line.clear();
    }

    Ok(serde_yaml::from_str(&yaml).unwrap_or_default())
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

    fn capability(&self, args: &serde_json::Value) -> ToolCapability {
        if args.get("search_online").and_then(|value| value.as_bool()) == Some(false) {
            ToolCapability::LocalOnly
        } else {
            ToolCapability::PublicNetwork
        }
    }

    fn supports_offline(&self) -> bool {
        true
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
            let policy = crate::ToolExecutionPolicy::current();
            if !policy.allows(crate::ToolCapability::PublicNetwork) {
                return Err(policy.blocked_error(self.name(), crate::ToolCapability::PublicNetwork));
            }

            output.push_str("### 🌐 Online Skills Market & Repositories:\n");

            let mut online_results: Vec<OnlineSkillResult> = Vec::new();

            // Live GitHub API Search
            let client = self.client.clone().unwrap_or_else(|| {
                reqwest::Client::builder()
                    .user_agent("Piertanova-AI-Agent/0.2.0")
                    .timeout(Duration::from_secs(8))
                    .redirect(redirect_policy())
                    .build()
                    .unwrap_or_default()
            });

            let github_url = format!(
                "https://api.github.com/search/repositories?q={}+skill+in:name,description,topics&sort=stars&order=desc&per_page=6",
                urlencoding::encode(&query)
            );

            match crate::send_public_request(client.get(&github_url), self.name()).await {
                Err(error) if crate::is_policy_revoked(&error) => return Err(error),
                Ok(resp) => {
                    if resp.status().is_success() {
                        let body = match crate::read_public_response_body(resp, self.name()).await {
                            Err(error) if crate::is_policy_revoked(&error) => return Err(error),
                            Ok(body) => body,
                            Err(_) => Vec::new(),
                        };
                        if !body.is_empty() {
                            if let Ok(search_data) =
                                serde_json::from_slice::<GitHubSearchResponse>(&body)
                            {
                                for item in search_data.items {
                                    if !online_results
                                        .iter()
                                        .any(|r| r.repo.eq_ignore_ascii_case(&item.full_name))
                                    {
                                        online_results.push(OnlineSkillResult {
                                            name: item.full_name.clone(),
                                            repo: item.full_name.clone(),
                                            description: item.description.unwrap_or_else(|| {
                                                "No description provided.".to_string()
                                            }),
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
                }
                Err(_) => {}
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
        "Query the app-managed Skill Storage and read one relevant SKILL.md. When skill_name is provided, returns the complete guide for that skill. When omitted, returns stored skill titles, descriptions, and locations so the relevant skill can be selected."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "skill_name": {
                    "type": "string",
                    "description": "The exact or subject-matching skill title to load. If omitted, query the app-managed Skill Storage for titles and descriptions."
                }
            }
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<String> {
        let skill_name_opt = args["skill_name"].as_str();

        // Custom-path readers use a private snapshot. This prevents isolated
        // tests and concurrently configured readers from overwriting the
        // process-wide production catalog.
        let skills = if self.search_dirs.is_some() {
            discovered_stored_skills(self.search_dirs.as_deref())
        } else {
            // The harness refreshes its registry before each default query so
            // installs and removals become visible immediately.
            refresh_skill_storage(None)
        };

        if let Some(skill_name) = skill_name_opt {
            // 1. Direct path check
            let direct_path = Path::new(skill_name);
            if direct_path.exists() && direct_path.is_file() {
                let content = fs::read_to_string(direct_path)?;
                return Ok(content);
            }

            // 2. Lookup in the harness-owned registry (exact, directory,
            // prefix, or substring match).
            if let Some(skill) = find_stored_skill(&skills, skill_name) {
                let content = fs::read_to_string(&skill.location)?;
                Ok(format!(
                    "# Skill: {}\nSource: {}\n\n{}",
                    skill.name,
                    skill.location.display(),
                    content
                ))
            } else {
                anyhow::bail!(
                    "Skill '{}' not found locally. Call 'find_skills' to search online repositories and install it.",
                    skill_name
                );
            }
        } else {
            // List the current harness-owned metadata registry. This is the
            // only catalog operation; full bodies are never loaded here.
            if skills.is_empty() {
                return Ok(
                    "No skills currently installed in ~/.agents/skills/ or workspace.".to_string(),
                );
            }

            let mut output = format!("Installed Skills ({}):\n\n", skills.len());
            for skill in skills {
                output.push_str(&format!(
                    "- **{}**: {}\n  *Location:* {}\n",
                    skill.name,
                    skill.description.trim(),
                    skill.location.display()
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

    fn capability(&self, _args: &serde_json::Value) -> ToolCapability {
        ToolCapability::PublicNetwork
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<String> {
        let policy = crate::ToolExecutionPolicy::current();
        if !policy.allows(crate::ToolCapability::PublicNetwork) {
            return Err(policy.blocked_error(self.name(), crate::ToolCapability::PublicNetwork));
        }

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
                .redirect(redirect_policy())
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

        let resp = crate::send_public_request(client.get(&download_url), self.name()).await?;
        if !resp.status().is_success() {
            // Try master branch fallback
            let fallback_url = download_url.replace("/main/", "/master/");
            let fallback_resp =
                crate::send_public_request(client.get(&fallback_url), self.name()).await?;
            if !fallback_resp.status().is_success() {
                anyhow::bail!(
                    "Failed to download SKILL.md from '{}'. Please check repository name or install manually with: `npx skills add {}`",
                    download_url,
                    repo_or_url
                );
            }
            let body = String::from_utf8(
                crate::read_public_response_body(fallback_resp, self.name()).await?,
            )?;
            let dest_file = target_skill_dir.join("SKILL.md");
            fs::write(&dest_file, body)?;
            return Ok(format!(
                "Successfully installed skill '{}' into '{}'. You can now read it using `read_skills` with `{}`.",
                inferred_name,
                dest_file.display(),
                inferred_name
            ));
        }

        let body = String::from_utf8(crate::read_public_response_body(resp, self.name()).await?)?;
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

    struct TestRoot {
        path: PathBuf,
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn unique_test_root(label: &str) -> TestRoot {
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT_ROOT: AtomicU64 = AtomicU64::new(1);
        let path = std::env::temp_dir().join(format!(
            "piertanova-tools-{label}-{}-{}",
            std::process::id(),
            NEXT_ROOT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("create unique tools test root");
        TestRoot { path }
    }

    #[tokio::test]
    async fn test_skill_finder_local_without_network() {
        let root = unique_test_root("finder");
        let skill_dir = root.path.join("dart-test-skill");
        fs::create_dir_all(&skill_dir).expect("create skill fixture");

        let skill_content = r#"---
name: dart-test-skill
description: Dart unit testing and mock assertions
---

# Dart Testing
Use package:test
"#;
        fs::write(skill_dir.join("SKILL.md"), skill_content).unwrap();

        let finder = SkillFinderTool {
            search_dirs: Some(vec![root.path.clone()]),
            client: None,
        };

        // Local discovery is deterministic and does not require public-network
        // access or an installed user skill.
        let search_res = finder
            .execute(json!({ "query": "dart", "search_online": false }))
            .await
            .expect("finder should succeed");

        assert!(search_res.contains("Locally Installed Skills"));
        assert!(search_res.contains("dart-test-skill"));
    }

    #[tokio::test]
    async fn test_skills_reader_fuzzy_language_match() {
        let root = unique_test_root("reader");
        let skill_dir = root.path.join("rust-skills");
        fs::create_dir_all(&skill_dir).expect("create skill fixture");

        let skill_content = r#"---
name: rust-skills
description: Comprehensive Rust coding guidelines with 265 rules
---

# Rust Guidelines
Follow safe ownership.
"#;
        fs::write(skill_dir.join("SKILL.md"), skill_content).unwrap();

        let reader = SkillsReaderTool {
            search_dirs: Some(vec![root.path.clone()]),
        };

        // Reading with language name "rust" should resolve "rust-skills"
        let res = reader
            .execute(json!({ "skill_name": "rust" }))
            .await
            .expect("reader should resolve 'rust' to 'rust-skills'");

        assert!(res.contains("rust-skills"));
        assert!(res.contains("# Rust Guidelines"));
        assert!(res.contains("Follow safe ownership."));
    }

    #[test]
    fn test_skill_storage_refreshes_metadata_without_body() {
        let root = unique_test_root("storage");
        let skill_dir = root.path.join("rust-skills");
        fs::create_dir_all(&skill_dir).expect("create skill fixture");
        fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: rust-skills\ndescription: Rust guidance\n---\n\n# Full instructions\n",
        )
        .unwrap();

        let paths = vec![root.path.clone()];
        let stored = refresh_skill_storage(Some(&paths));
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].name, "rust-skills");
        assert_eq!(stored[0].description, "Rust guidance");
        assert_eq!(stored[0].location, skill_dir.join("SKILL.md"));
        assert!(!stored[0].description.contains("Full instructions"));

        // Do not leave a deleted fixture in the process-wide storage snapshot.
        refresh_skill_storage(Some(&[]));
    }
}
