use crate::{Tool, ToolCapability};
use anyhow::Context;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use walkdir::WalkDir;

pub const PROVENANCE_FILE_NAME: &str = ".piertanova-source.json";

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
    #[serde(default)]
    pub resources: Vec<String>,
}

/// A discovered skill in the user's or workspace's skills directory.
#[derive(Debug, Clone)]
pub struct DiscoveredSkill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    pub version: Option<String>,
    pub author: Option<String>,
    pub source: Option<SkillSource>,
}

/// Typed provenance for a skill installation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SkillSource {
    Repository {
        /// `owner/repo` or `owner/repo#path/to/skill` for a nested package.
        repository: String,
        #[serde(default)]
        reference: Option<String>,
    },
    Url {
        url: String,
    },
    Local {
        path: PathBuf,
    },
}

impl SkillSource {
    pub fn supports_updates(&self) -> bool {
        matches!(self, Self::Repository { .. } | Self::Url { .. })
    }

    pub fn requires_public_network(&self) -> bool {
        matches!(self, Self::Repository { .. } | Self::Url { .. })
    }
}

const MAX_SKILL_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_PACKAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_PACKAGE_RESOURCES: usize = 128;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15);

/// The single installer operation request shared by tool and bridge callers.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillInstallRequest {
    pub source: SkillSource,
    pub display_name: String,
}

/// App-owned runtime Skill Storage entry.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoredSkill {
    pub name: String,
    pub display_name: String,
    pub description: String,
    pub location: PathBuf,
    pub install_path: PathBuf,
    pub version: Option<String>,
    pub author: Option<String>,
    pub source: Option<SkillSource>,
    pub can_update: bool,
    pub can_remove: bool,
}

/// Discover metadata from one explicit set of skill roots.
fn discovered_stored_skills(custom_paths: Option<&[PathBuf]>) -> Vec<StoredSkill> {
    let mut seen = std::collections::HashSet::new();
    discover_skills(custom_paths)
        .into_iter()
        .filter(|skill| seen.insert(skill.name.to_lowercase()))
        .map(|skill| {
            let can_remove = skill.path.parent().is_some();
            let install_path = skill.path.parent().unwrap_or(Path::new(".")).to_path_buf();
            StoredSkill {
                name: skill.name,
                display_name: skill
                    .path
                    .parent()
                    .and_then(|path| path.file_name())
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| "unnamed-skill".to_string()),
                description: skill.description,
                install_path,
                location: skill.path,
                version: skill.version,
                author: skill.author,
                can_update: skill
                    .source
                    .as_ref()
                    .is_some_and(SkillSource::supports_updates),
                can_remove,
                source: skill.source,
            }
        })
        .collect()
}

/// Refresh metadata for one caller-owned set of skill roots.
pub fn refresh_skill_storage(custom_paths: Option<&[PathBuf]>) -> Vec<StoredSkill> {
    discovered_stored_skills(custom_paths)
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
                            source: entry
                                .path()
                                .parent()
                                .and_then(read_skill_provenance)
                                .map(|request| request.source),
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

/// Read installer provenance without making discovery depend on shared state.
pub fn read_skill_provenance(skill_dir: &Path) -> Option<SkillInstallRequest> {
    let path = skill_dir.join(PROVENANCE_FILE_NAME);
    let content = fs::read_to_string(path).ok()?;
    serde_json::from_str(&content).ok()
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

impl SkillInstallTool {
    async fn install_request(&self, request: SkillInstallRequest) -> anyhow::Result<String> {
        let policy = crate::ToolExecutionPolicy::current();
        if request.source.requires_public_network()
            && !policy.allows(crate::ToolCapability::PublicNetwork)
        {
            return Err(policy.blocked_error(self.name(), crate::ToolCapability::PublicNetwork));
        }
        validate_skill_name(&request.display_name)?;

        let home_dir =
            dirs::home_dir().ok_or_else(|| anyhow::anyhow!("Cannot determine home directory"))?;
        let base_skills_dir = self
            .target_dir
            .clone()
            .unwrap_or_else(|| home_dir.join(".agents").join("skills"));
        fs::create_dir_all(&base_skills_dir)?;
        let base = base_skills_dir.canonicalize()?;
        let target = base.join(&request.display_name);
        ensure_contained(&base, &target)?;

        static NEXT_STAGE: AtomicU64 = AtomicU64::new(1);
        let stage = base.join(format!(
            ".piertanova-stage-{}-{}",
            std::process::id(),
            NEXT_STAGE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&stage)?;

        let result = async {
            let mut budget = DownloadBudget::default();
            let single_file_source =
                matches!(&request.source, SkillSource::Local { path } if path.is_file());
            match &request.source {
                SkillSource::Local { path } => {
                    let source = path.canonicalize().with_context(|| {
                        format!("skill source does not exist: {}", path.display())
                    })?;
                    if fs::symlink_metadata(path)?.file_type().is_symlink() {
                        anyhow::bail!("skill source cannot be a symlink/reparse point");
                    }
                    if source.is_dir() {
                        copy_skill_tree(&source, &stage)?;
                    } else {
                        fs::copy(&source, stage.join("SKILL.md"))?;
                    }
                }
                SkillSource::Repository {
                    repository,
                    reference,
                } => {
                    let reference = reference.as_deref().unwrap_or("main");
                    let url = repository_raw_url(repository, reference, "SKILL.md")?;
                    download_remote_file(self, &url, &stage.join("SKILL.md"), &mut budget).await?;
                }
                SkillSource::Url { url } => {
                    download_remote_file(self, url, &stage.join("SKILL.md"), &mut budget).await?;
                }
            }

            let skill_file = stage.join("SKILL.md");
            let body = fs::read_to_string(&skill_file)
                .context("installed source must contain a readable SKILL.md")?;
            let metadata = validate_skill_body(&body)?;
            let resource_paths = collect_resource_paths(&body, &metadata)?;
            match &request.source {
                SkillSource::Repository {
                    repository,
                    reference,
                } => {
                    let reference = reference.as_deref().unwrap_or("main");
                    for resource in &resource_paths {
                        let url = repository_raw_url(repository, reference, resource)?;
                        download_remote_file(
                            self,
                            &url,
                            &stage.join(resource),
                            &mut budget,
                        )
                        .await?;
                    }
                }
                SkillSource::Url { url } => {
                    let base = reqwest::Url::parse(url)
                        .with_context(|| format!("skill URL is invalid: '{url}'"))?;
                    for resource in &resource_paths {
                        let resource_url = base.join(resource).with_context(|| {
                            format!("skill resource URL cannot be resolved: '{resource}'")
                        })?;
                        download_remote_file(
                            self,
                            resource_url.as_str(),
                            &stage.join(resource),
                            &mut budget,
                        )
                        .await?;
                    }
                }
                SkillSource::Local { .. } => {}
            }
            validate_declared_resources(&stage, &metadata)?;
            validate_resource_links(&body, &stage, single_file_source)?;
            fs::write(
                stage.join(PROVENANCE_FILE_NAME),
                serde_json::to_vec_pretty(&request)?,
            )?;

            let backup = base.join(format!(
                ".piertanova-backup-{}-{}",
                std::process::id(),
                NEXT_STAGE.fetch_add(1, Ordering::Relaxed)
            ));
            let had_existing = target.exists();
            if had_existing {
                let target_metadata = fs::symlink_metadata(&target)?;
                if target_metadata.file_type().is_symlink() {
                    anyhow::bail!(
                        "skill destination '{}' is a symlink/reparse point",
                        target.display()
                    );
                }
                if !target_metadata.is_dir() {
                    anyhow::bail!(
                        "skill destination collision: '{}' is not an installed skill directory",
                        target.display()
                    );
                }
                let canonical_target = target.canonicalize()?;
                if !canonical_target.starts_with(&base) || canonical_target == base {
                    anyhow::bail!("skill destination escapes its configured root");
                }
                if read_skill_provenance(&target).is_none() {
                    anyhow::bail!(
                        "skill destination collision: '{}' is occupied by an untracked install",
                        target.display()
                    );
                }
                let previous = read_skill_provenance(&target).expect("checked above");
                if previous.source != request.source {
                    anyhow::bail!(
                        "skill destination collision: existing source identity does not match the requested update"
                    );
                }
                fs::rename(&target, &backup).with_context(|| {
                    format!(
                        "cannot stage update over existing skill {}",
                        target.display()
                    )
                })?;
            }
            if let Err(error) = fs::rename(&stage, &target) {
                if had_existing {
                    if let Err(rollback_error) = fs::rename(&backup, &target) {
                        return Err(anyhow::anyhow!(
                            "skill update failed: {error}; rollback failed: {rollback_error}"
                        ));
                    }
                }
                return Err(error.into());
            }
            if had_existing {
                fs::remove_dir_all(&backup).with_context(|| {
                    format!(
                        "skill installed, but old version cleanup failed at '{}'",
                        backup.display()
                    )
                })?;
            }
            Ok(format!(
                "Successfully installed skill '{}' into '{}'.",
                request.display_name,
                target.display()
            ))
        }
        .await;

        if result.is_err() {
            let _ = fs::remove_dir_all(&stage);
        }
        result
    }
}

/// Remove a discovered installed skill after enforcing the app-owned roots.
pub fn remove_installed_skill(path: &Path) -> anyhow::Result<bool> {
    let target = path
        .canonicalize()
        .with_context(|| format!("installed skill does not exist: {}", path.display()))?;
    if !target.is_dir() || fs::symlink_metadata(path)?.file_type().is_symlink() {
        anyhow::bail!("installed skill path must be a real directory");
    }
    let mut roots = Vec::new();
    if let Some(home) = dirs::home_dir() {
        roots.push(home.join(".agents").join("skills"));
    }
    roots.push(PathBuf::from(".agents").join("skills"));
    roots.push(PathBuf::from(".skills"));
    let allowed = roots
        .into_iter()
        .filter_map(|root| root.canonicalize().ok());
    if !allowed
        .clone()
        .any(|root| target.starts_with(&root) && target != root)
    {
        anyhow::bail!("installed skill path is outside app-managed skill roots");
    }
    fs::remove_dir_all(&target)?;
    Ok(true)
}

fn validate_skill_name(name: &str) -> anyhow::Result<()> {
    let reserved = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let path = Path::new(name);
    let device_stem = name.split('.').next().unwrap_or_default();
    if name.trim().is_empty()
        || path.is_absolute()
        || name.contains('/')
        || name.contains('\\')
        || name == "."
        || name == ".."
        || name.contains("..")
        || reserved
            .iter()
            .any(|value| device_stem.eq_ignore_ascii_case(value))
    {
        anyhow::bail!(
            "invalid skill display name '{}'; use one path component",
            name
        );
    }
    Ok(())
}

fn ensure_contained(root: &Path, candidate: &Path) -> anyhow::Result<()> {
    if candidate.parent() != Some(root) {
        anyhow::bail!("skill destination escapes its configured root");
    }
    if candidate.exists() {
        let metadata = fs::symlink_metadata(candidate)?;
        if metadata.file_type().is_symlink() {
            anyhow::bail!("skill destination is a symlink/reparse point");
        }
        let canonical = candidate.canonicalize()?;
        if !canonical.starts_with(root) || canonical == root {
            anyhow::bail!("skill destination escapes its configured root");
        }
    }
    Ok(())
}

fn copy_skill_tree(source: &Path, stage: &Path) -> anyhow::Result<()> {
    for entry in WalkDir::new(source).follow_links(false) {
        let entry = entry?;
        let relative = entry.path().strip_prefix(source)?;
        if relative.as_os_str().is_empty() {
            continue;
        }
        if entry.file_type().is_symlink() {
            anyhow::bail!(
                "skill source contains a symlink/reparse point: {}",
                entry.path().display()
            );
        }
        let destination = stage.join(relative);
        if entry.file_type().is_dir() {
            fs::create_dir_all(&destination)?;
        } else if entry.file_type().is_file() {
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(entry.path(), destination)?;
        }
    }
    Ok(())
}

fn validate_skill_body(body: &str) -> anyhow::Result<SkillMetadata> {
    let trimmed = body.trim();
    if trimmed.is_empty()
        || trimmed.to_ascii_lowercase().starts_with("<!doctype html")
        || trimmed.to_ascii_lowercase().starts_with("<html")
    {
        anyhow::bail!("skill source is empty or appears to be an HTML error page");
    }
    let mut lines = trimmed.lines();
    if lines.next().is_none_or(|line| line.trim() != "---") {
        anyhow::bail!("SKILL.md must contain YAML frontmatter");
    }
    let mut yaml = String::new();
    let mut closed = false;
    for line in lines {
        if line.trim() == "---" {
            closed = true;
            break;
        }
        yaml.push_str(line);
        yaml.push('\n');
    }
    if !closed {
        anyhow::bail!("SKILL.md frontmatter is not closed");
    }
    serde_yaml::from_str(&yaml).context("SKILL.md frontmatter is invalid YAML")
}

fn validate_declared_resources(stage: &Path, metadata: &SkillMetadata) -> anyhow::Result<()> {
    for resource in &metadata.resources {
        let relative = Path::new(resource);
        if relative.is_absolute()
            || relative
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            anyhow::bail!("skill resource path escapes the staged package: '{resource}'");
        }
        let path = stage.join(relative);
        if !path.exists() {
            anyhow::bail!("skill resource is missing from the staged package: '{resource}'");
        }
        if fs::symlink_metadata(&path)?.file_type().is_symlink() {
            anyhow::bail!("skill resource is a symlink/reparse point: '{resource}'");
        }
    }
    Ok(())
}

fn collect_resource_paths(body: &str, metadata: &SkillMetadata) -> anyhow::Result<Vec<String>> {
    let mut resources = Vec::new();
    for resource in &metadata.resources {
        add_resource_path(&mut resources, resource)?;
    }
    for link in body.split("](").skip(1) {
        let target = link.split(')').next().unwrap_or_default().trim();
        if target.is_empty()
            || target.starts_with('#')
            || target.starts_with("http://")
            || target.starts_with("https://")
            || target.starts_with("mailto:")
        {
            continue;
        }
        add_resource_path(&mut resources, target.split('#').next().unwrap_or_default())?;
    }
    if resources.len() > MAX_PACKAGE_RESOURCES {
        anyhow::bail!("skill package contains too many resources");
    }
    Ok(resources)
}

fn add_resource_path(resources: &mut Vec<String>, resource: &str) -> anyhow::Result<()> {
    validate_relative_package_path(resource, "skill resource")?;
    if resource.is_empty() || resource.eq_ignore_ascii_case("SKILL.md") {
        return Ok(());
    }
    if !resources.iter().any(|existing| existing == resource) {
        resources.push(resource.to_string());
    }
    Ok(())
}

fn validate_resource_links(
    body: &str,
    stage: &Path,
    single_file_source: bool,
) -> anyhow::Result<()> {
    for link in body.split("](").skip(1) {
        let target = link.split(')').next().unwrap_or_default().trim();
        if target.is_empty()
            || target.starts_with('#')
            || target.starts_with("http://")
            || target.starts_with("https://")
            || target.starts_with("mailto:")
        {
            continue;
        }
        let relative = target.split('#').next().unwrap_or_default();
        let path = stage.join(relative);
        if !path.exists() {
            let label = if single_file_source {
                "single-file skill resource"
            } else {
                "skill resource"
            };
            anyhow::bail!("{label} is missing from the staged package: '{target}'");
        }
        if fs::symlink_metadata(&path)?.file_type().is_symlink() {
            anyhow::bail!("skill resource is a symlink/reparse point: '{target}'");
        }
    }
    Ok(())
}

fn validate_relative_package_path(path: &str, label: &str) -> anyhow::Result<()> {
    let candidate = Path::new(path);
    if path.contains('\\')
        || candidate.is_absolute()
        || candidate.components().any(|component| {
            matches!(
                component,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
    {
        anyhow::bail!("{label} path escapes its package: '{path}'");
    }
    for component in candidate.components() {
        let std::path::Component::Normal(component) = component else {
            continue;
        };
        let component = component.to_string_lossy();
        let device_stem = component.split('.').next().unwrap_or_default();
        if component.is_empty()
            || component
                .chars()
                .last()
                .is_some_and(|character| matches!(character, '.' | ' '))
            || component
                .chars()
                .any(|character| matches!(character, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
            || [
                "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
                "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8",
                "LPT9",
            ]
            .iter()
            .any(|reserved| device_stem.eq_ignore_ascii_case(reserved))
        {
            anyhow::bail!("{label} contains an unsafe path component: '{path}'");
        }
    }
    Ok(())
}

fn repository_raw_url(repository: &str, reference: &str, file: &str) -> anyhow::Result<String> {
    validate_relative_package_path(file, "skill resource")?;
    if reference.trim().is_empty()
        || reference.contains("..")
        || reference
            .chars()
            .any(|character| matches!(character, '?' | '#' | '\\'))
    {
        anyhow::bail!("repository reference is invalid: '{reference}'");
    }
    let (repository, directory) = repository
        .split_once('#')
        .map_or((repository, ""), |(repo, directory)| (repo, directory));
    validate_relative_package_path(directory, "repository skill directory")?;
    let mut url = format!(
        "https://raw.githubusercontent.com/{}/{}/",
        repository.trim_matches('/'),
        reference.trim_matches('/')
    );
    if !directory.is_empty() {
        url.push_str(directory.trim_matches('/'));
        url.push('/');
    }
    url.push_str(file);
    Ok(url)
}

#[derive(Default)]
struct DownloadBudget {
    total_bytes: usize,
}

async fn download_remote_file(
    installer: &SkillInstallTool,
    url: &str,
    destination: &Path,
    budget: &mut DownloadBudget,
) -> anyhow::Result<()> {
    tokio::time::timeout(
        DOWNLOAD_TIMEOUT,
        download_remote_file_inner(installer, url, destination, budget),
    )
    .await
    .map_err(|_| anyhow::anyhow!("timed out downloading skill package resource '{url}'"))??;
    Ok(())
}

async fn download_remote_file_inner(
    installer: &SkillInstallTool,
    url: &str,
    destination: &Path,
    budget: &mut DownloadBudget,
) -> anyhow::Result<()> {
    let client = installer.client.clone().unwrap_or_else(|| {
        reqwest::Client::builder()
            .user_agent("Piertanova-AI-Agent/0.2.0")
            .timeout(DOWNLOAD_TIMEOUT)
            .redirect(redirect_policy())
            .build()
            .unwrap_or_default()
    });
    let response = crate::send_public_request(client.get(url), installer.name()).await?;
    if !response.status().is_success() {
        anyhow::bail!("failed to download skill package resource '{}'", url);
    }
    let initial_url = reqwest::Url::parse(url)
        .with_context(|| format!("skill package URL is invalid: '{url}'"))?;
    if is_loopback_url(&initial_url) && !is_loopback_url(response.url()) {
        anyhow::bail!("loopback skill package URL redirected to a public host");
    }
    if let Some(length) = response.content_length() {
        if length > MAX_SKILL_FILE_BYTES as u64
            || budget.total_bytes.saturating_add(length as usize) > MAX_PACKAGE_BYTES
        {
            anyhow::bail!("skill package exceeds the bounded download limit");
        }
    }
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut response = response;
    let mut file = fs::File::create(destination)?;
    let mut file_bytes = 0usize;
    while let Some(chunk) = crate::run_with_public_policy(
        async {
            response
                .chunk()
                .await
                .map_err(|error| anyhow::anyhow!("response stream failed: {error}"))
        },
        installer.name(),
    )
    .await?
    {
        file_bytes = file_bytes.saturating_add(chunk.len());
        budget.total_bytes = budget.total_bytes.saturating_add(chunk.len());
        if file_bytes > MAX_SKILL_FILE_BYTES || budget.total_bytes > MAX_PACKAGE_BYTES {
            anyhow::bail!("skill package exceeds the bounded download limit");
        }
        file.write_all(&chunk)?;
    }
    if file_bytes == 0 {
        anyhow::bail!("skill package resource is empty");
    }
    Ok(())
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
                },
                "source": {
                    "type": "object",
                    "description": "Typed source identity: repository, URL, or local path."
                },
                "display_name": {
                    "type": "string",
                    "description": "One-component destination/display name for the installed skill."
                }
            },
            "required": ["repo_or_url"]
        })
    }

    fn is_mutating(&self) -> bool {
        true
    }

    fn capability(&self, args: &serde_json::Value) -> ToolCapability {
        if args
            .get("source")
            .and_then(|source| source.get("kind"))
            .and_then(|kind| kind.as_str())
            == Some("local")
        {
            ToolCapability::LocalOnly
        } else {
            ToolCapability::PublicNetwork
        }
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<String> {
        if let Some(source) = args.get("source") {
            let request = SkillInstallRequest {
                source: serde_json::from_value(source.clone())?,
                display_name: args
                    .get("display_name")
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| anyhow::anyhow!("Missing 'display_name' parameter"))?
                    .to_string(),
            };
            return self.install_request(request).await;
        }
        let repo_or_url = args
            .get("repo_or_url")
            .and_then(|value| value.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'repo_or_url' parameter"))?;
        let source_path = PathBuf::from(repo_or_url);
        let source = if source_path.exists() {
            SkillSource::Local { path: source_path }
        } else if repo_or_url.starts_with("http://") || repo_or_url.starts_with("https://") {
            SkillSource::Url {
                url: repo_or_url.to_string(),
            }
        } else {
            SkillSource::Repository {
                repository: repo_or_url.trim_matches('/').to_string(),
                reference: None,
            }
        };
        let inferred_name = args
            .get("skill_name")
            .and_then(|value| value.as_str())
            .map(str::to_string)
            .or_else(|| match &source {
                SkillSource::Local { path } => path
                    .file_stem()
                    .or_else(|| path.file_name())
                    .map(|value| value.to_string_lossy().to_string()),
                SkillSource::Repository { repository, .. } => repository
                    .rsplit('/')
                    .next()
                    .map(|value| value.trim_end_matches(".git").to_string()),
                SkillSource::Url { url } => url
                    .rsplit('/')
                    .next()
                    .map(|value| value.trim_end_matches(".md").to_string()),
            })
            .unwrap_or_else(|| "installed-skill".to_string());
        self.install_request(SkillInstallRequest {
            source,
            display_name: inferred_name,
        })
        .await
    }
}

#[cfg(test)]
mod tests;
