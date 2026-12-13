use crate::{Tool, ToolCapability, ToolCompletion, ToolExecutionResult};
use anyhow::Context;
use async_trait::async_trait;
use pivon_memory::is_loopback_url;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use walkdir::WalkDir;

pub const PROVENANCE_FILE_NAME: &str = ".pivon-source.json";

const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

fn default_http_client(timeout: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent("Pivon-AI-Agent/0.2.0")
        .timeout(timeout)
        .redirect(crate::public_network_redirect_policy())
        .build()
        .expect("failed to build hardened HTTP client")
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
            let can_remove = skill.path.parent().is_some_and(is_removable_skill_path);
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
    if query.is_empty() {
        return None;
    }
    let mut ranked: Vec<(u8, String, &StoredSkill)> = skills
        .iter()
        .filter_map(|skill| {
            let name_lower = skill.name.to_lowercase();
            let dir_lower = skill
                .location
                .parent()
                .and_then(|path| path.file_name())
                .map(|name| name.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let tier = if name_lower == query || dir_lower == query {
                0
            } else if name_lower.starts_with(&query) || dir_lower.starts_with(&query) {
                1
            } else if name_lower.contains(&query) || dir_lower.contains(&query) {
                2
            } else {
                return None;
            };
            Some((tier, name_lower, skill))
        })
        .collect();
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    ranked.into_iter().next().map(|(_, _, skill)| skill.clone())
}

fn skill_search_dirs(custom_paths: Option<&[PathBuf]>) -> Vec<PathBuf> {
    let mut search_dirs = Vec::new();
    if let Some(paths) = custom_paths {
        search_dirs.extend_from_slice(paths);
    } else {
        if let Some(home) = dirs::home_dir() {
            let primary = home.join(".agents").join("skills");
            if primary.exists() {
                search_dirs.push(primary);
            }
        }
        // Workspace roots are configured locations supplied explicitly via
        // custom_paths (native tool construction derives them from the
        // PathPolicy root). The process cwd is never a skill root: a GUI
        // launched with cwd=/ must not depend on relative paths to find
        // workspace skills, and a stray .skills under cwd must not be
        // silently trusted.
    }
    search_dirs
}

/// Helper function to discover all SKILL.md files in ~/.agents/skills/ and workspace .agents/skills.
pub fn discover_skills(custom_paths: Option<&[PathBuf]>) -> Vec<DiscoveredSkill> {
    let search_dirs = skill_search_dirs(custom_paths);
    let mut skills = Vec::new();

    for dir in search_dirs {
        for entry in WalkDir::new(&dir)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
                if e.depth() == 0 {
                    return true;
                }
                !(e.file_type().is_dir() && e.file_name().to_string_lossy().starts_with('.'))
            })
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
    #[serde(default)]
    default_branch: Option<String>,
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
        Ok(self.execute_result(args).await?.output)
    }

    async fn execute_result(
        &self,
        args: serde_json::Value,
    ) -> anyhow::Result<ToolExecutionResult> {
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

        let local_found = !local_matches.is_empty();
        let mut online_found = false;
        let mut online_failed = false;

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

            let mut seen_repos: Vec<String> = Vec::new();
            let mut online_markdown = String::new();

            // Live GitHub API Search
            let client = self
                .client
                .clone()
                .unwrap_or_else(|| default_http_client(Duration::from_secs(8)));

            let github_url = format!(
                "https://api.github.com/search/repositories?q={}+skill+in:name,description,topics&sort=stars&order=desc&per_page=6",
                urlencoding::encode(&query)
            );

            let mut online_error: Option<String> = None;
            match crate::send_public_request(client.get(&github_url), self.name()).await {
                Err(error) if crate::is_policy_revoked(&error) => return Err(error),
                Err(error) => {
                    online_error = Some(error.to_string());
                }
                Ok(resp) => {
                    if !resp.status().is_success() {
                        online_error = Some(format!("HTTP {}", resp.status().as_u16()));
                    } else {
                        match crate::read_public_response_body(resp, self.name()).await {
                            Err(error) if crate::is_policy_revoked(&error) => return Err(error),
                            Err(error) => {
                                online_error = Some(error.to_string());
                            }
                            Ok(body) => match serde_json::from_slice::<GitHubSearchResponse>(&body) {
                                Ok(search_data) => {
                                    for item in search_data.items {
                                        if !seen_repos
                                            .iter()
                                            .any(|r| r.eq_ignore_ascii_case(&item.full_name))
                                        {
                                            seen_repos.push(item.full_name.clone());
                                            online_found = true;
                                            let description = item.description.unwrap_or_else(|| {
                                                "No description provided.".to_string()
                                            });
                                            let stars_str =
                                                format!(" (⭐ {})", item.stargazers_count);
                                            online_markdown.push_str(&format_online_skill_result(
                                                &item,
                                                description.trim(),
                                                &stars_str,
                                            ));
                                        }
                                    }
                                }
                                Err(error) => {
                                    online_error = Some(format!("invalid JSON: {error}"));
                                }
                            },
                        }
                    }
                }
            }

            online_failed = online_error.is_some();
            if online_markdown.is_empty() {
                if let Some(err) = online_error {
                    output.push_str(&format!(
                        "Online skill search unavailable ({err}); local results shown.\n"
                    ));
                } else {
                    output.push_str(&format!(
                        "No online skill packages specifically matched '{}'.\n",
                        query
                    ));
                }
            } else {
                output.push_str(&online_markdown);
            }
        }

        Ok(ToolExecutionResult::with_completion(
            output,
            finder_completion(local_found, online_found, online_failed),
        ))
    }
}

/// Complete `install_skill` arguments for one repository result: the typed
/// source (repository verbatim, plus the reported default-branch revision
/// when the search API provided one) and a display name, so the result
/// round-trips into the installer schema unchanged. A nested skill path
/// rides in the repository string (`owner/repo#path/to/skill`); no branch
/// or repo is ever invented here.
fn repository_install_args(full_name: &str, default_branch: Option<&str>) -> serde_json::Value {
    let mut source = json!({ "kind": "repository", "repository": full_name });
    if let Some(reference) = default_branch.filter(|b| !b.trim().is_empty()) {
        source["reference"] = json!(reference);
    }
    let display_name = full_name
        .rsplit('/')
        .next()
        .map(|name| name.trim_end_matches(".git"))
        .filter(|name| !name.is_empty())
        .unwrap_or("installed-skill");
    json!({ "source": source, "display_name": display_name })
}

fn format_online_skill_result(item: &GitHubRepoItem, description: &str, stars_str: &str) -> String {
    let install_args = repository_install_args(&item.full_name, item.default_branch.as_deref());
    let revision_note = if item.default_branch.as_deref().is_some_and(|b| !b.trim().is_empty()) {
        String::new()
    } else {
        "\n  *Revision not reported by search: set `reference` explicitly before installing; no branch is assumed.*"
            .to_string()
    };
    format!(
        "- **[{}]({})**{}\n  {}\n  *Install:* call `install_skill` with `{}` (typed source; nested path via `repository: \"owner/repo#path/to/skill\"`, revision via `reference`){}\n\n",
        item.full_name,
        item.html_url,
        stars_str,
        description,
        serde_json::to_string(&install_args).unwrap_or_default(),
        revision_note,
    )
}

/// Classify one find_skills invocation from its observed local/online
/// coverage. Any returned skill with full coverage is a concrete success;
/// skills returned while the online search failed are partial; no skills
/// with an online failure is unavailable; no skills with full coverage is
/// a completed-empty lookup.
fn finder_completion(
    local_found: bool,
    online_found: bool,
    online_failed: bool,
) -> ToolCompletion {
    if local_found || online_found {
        if online_failed {
            ToolCompletion::Partial
        } else {
            ToolCompletion::ConcreteSuccess
        }
    } else if online_failed {
        ToolCompletion::Unavailable
    } else {
        ToolCompletion::CompletedEmpty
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
        Ok(self.execute_result(args).await?.output)
    }

    async fn execute_result(
        &self,
        args: serde_json::Value,
    ) -> anyhow::Result<ToolExecutionResult> {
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
            let allowed_roots: Vec<PathBuf> = skill_search_dirs(self.search_dirs.as_deref())
                .into_iter()
                .filter_map(|dir| fs::canonicalize(dir).ok())
                .collect();
            let validate_skill_file = |path: &Path| -> anyhow::Result<PathBuf> {
                let canonical = fs::canonicalize(path).with_context(|| {
                    format!("Skill file '{}' is not accessible", path.display())
                })?;
                if !canonical.is_file() {
                    anyhow::bail!("Access denied: '{}' is not a file", path.display());
                }
                let is_skill_md = canonical
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case("SKILL.md"));
                let within_allowed_root = allowed_roots
                    .iter()
                    .any(|root| canonical.starts_with(root) && canonical != *root);
                if !is_skill_md
                    || !within_allowed_root
                    || crate::path_policy::is_secret_path(&canonical)
                {
                    anyhow::bail!(
                        "Access denied: '{}' is not an allowed SKILL.md inside managed skill storage.",
                        skill_name
                    );
                }
                Ok(canonical)
            };

            // 1. Direct path check — strictly confined to canonical SKILL.md
            //    inside managed skill roots and never secret/host files.
            let direct_path = Path::new(skill_name);
            if direct_path.is_absolute()
                || skill_name.contains('/')
                || skill_name.contains('\\')
                || direct_path.exists()
            {
                let canonical = validate_skill_file(direct_path)?;
                let content = fs::read_to_string(&canonical)?;
                return Ok(ToolExecutionResult::with_completion(
                    content,
                    ToolCompletion::ConcreteSuccess,
                ));
            }

            // 2. Lookup in the harness-owned registry (exact, directory,
            // prefix, or substring match).
            if let Some(skill) = find_stored_skill(&skills, skill_name) {
                let canonical = validate_skill_file(&skill.location)?;
                let content = fs::read_to_string(&canonical)?;
                Ok(ToolExecutionResult::with_completion(
                    format!(
                        "# Skill: {}\nSource: {}\n\n{}",
                        skill.name,
                        skill.location.display(),
                        content
                    ),
                    ToolCompletion::ConcreteSuccess,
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
                return Ok(ToolExecutionResult::with_completion(
                    "No skills currently installed in ~/.agents/skills/ or workspace.".to_string(),
                    ToolCompletion::CompletedEmpty,
                ));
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
            Ok(ToolExecutionResult::with_completion(
                output,
                ToolCompletion::ConcreteSuccess,
            ))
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
            ".pivon-stage-{}-{}",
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
                    } else if crate::path_policy::is_secret_path(&source) {
                        anyhow::bail!(
                            "skill source '{}' matches a protected secret file pattern",
                            source.display()
                        );
                    } else if fs::metadata(&source)?.len() > MAX_SKILL_FILE_BYTES as u64 {
                        anyhow::bail!("skill package exceeds the bounded download limit");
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
            validate_staged_resources(&stage, &resource_paths, single_file_source)?;
            fs::write(
                stage.join(PROVENANCE_FILE_NAME),
                serde_json::to_vec_pretty(&request)?,
            )?;

            let backup = base.join(format!(
                ".pivon-backup-{}-{}",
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
                let Some(previous) = read_skill_provenance(&target) else {
                    anyhow::bail!(
                        "skill destination collision: '{}' is occupied by an untracked install",
                        target.display()
                    );
                };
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
            let mut backup_note = String::new();
            if had_existing {
                if let Err(err) = fs::remove_dir_all(&backup) {
                    tracing::warn!(
                        "Skill '{}' installed, but stale backup cleanup failed at '{}': {err}",
                        request.display_name,
                        backup.display()
                    );
                    backup_note = format!(
                        " (note: stale backup cleanup failed at '{}': {err})",
                        backup.display()
                    );
                }
            }
            Ok(format!(
                "Successfully installed skill '{}' into '{}'.{}",
                request.display_name,
                target.display(),
                backup_note
            ))
        }
        .await;

        if result.is_err() {
            let _ = fs::remove_dir_all(&stage);
        }
        result
    }
}

fn allowed_skill_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = dirs::home_dir() {
        roots.push(home.join(".agents").join("skills"));
    }
    // Cwd-relative roots are never trusted here; configured workspace
    // roots reach removable-skill validation only where a caller passes
    // them explicitly (see refresh/discovery custom_paths).
    roots
        .into_iter()
        .filter_map(|root| root.canonicalize().ok())
        .collect()
}

fn validate_removable_skill_dir(path: &Path) -> anyhow::Result<PathBuf> {
    let target = path
        .canonicalize()
        .with_context(|| format!("installed skill does not exist: {}", path.display()))?;
    if !target.is_dir() || fs::symlink_metadata(path)?.file_type().is_symlink() {
        anyhow::bail!("installed skill path must be a real directory");
    }
    let allowed = allowed_skill_roots();
    if !allowed
        .iter()
        .any(|root| target.starts_with(root) && target != *root)
    {
        anyhow::bail!("installed skill path is outside app-managed skill roots");
    }
    Ok(target)
}

/// Returns `true` when `path` is a real skill directory inside an app-managed skill root.
pub fn is_removable_skill_path(path: &Path) -> bool {
    validate_removable_skill_dir(path).is_ok()
}

/// Remove a discovered installed skill after enforcing the app-owned roots.
pub fn remove_installed_skill(path: &Path) -> anyhow::Result<bool> {
    let target = validate_removable_skill_dir(path)?;
    fs::remove_dir_all(&target)?;
    Ok(true)
}

fn validate_skill_name(name: &str) -> anyhow::Result<()> {
    let path = Path::new(name);
    let device_stem = name.split('.').next().unwrap_or_default();
    if name.trim().is_empty()
        || path.is_absolute()
        || name.contains('/')
        || name.contains('\\')
        || name == "."
        || name == ".."
        || name.contains("..")
        || WINDOWS_RESERVED_NAMES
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
    // Same bounds as the download path, enforced while still staging so a
    // rejection never reaches activation. Secret entries are judged on the
    // package-relative path, not the source's ancestors.
    let mut total_bytes = 0usize;
    let mut file_count = 0usize;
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
        if crate::path_policy::is_secret_path(relative) {
            anyhow::bail!(
                "skill source contains a protected secret file: {}",
                entry.path().display()
            );
        }
        let destination = stage.join(relative);
        if entry.file_type().is_dir() {
            fs::create_dir_all(&destination)?;
        } else if entry.file_type().is_file() {
            file_count = file_count.saturating_add(1);
            if file_count > MAX_PACKAGE_RESOURCES {
                anyhow::bail!("skill package contains too many files");
            }
            let len = entry.metadata()?.len() as usize;
            total_bytes = total_bytes.saturating_add(len);
            if len > MAX_SKILL_FILE_BYTES || total_bytes > MAX_PACKAGE_BYTES {
                anyhow::bail!("skill package exceeds the bounded download limit");
            }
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

fn validate_staged_resources(
    stage: &Path,
    resources: &[String],
    single_file_source: bool,
) -> anyhow::Result<()> {
    for relative in resources {
        let path = stage.join(relative);
        if !path.exists() {
            let label = if single_file_source {
                "single-file skill resource"
            } else {
                "skill resource"
            };
            anyhow::bail!("{label} is missing from the staged package: '{relative}'");
        }
        if fs::symlink_metadata(&path)?.file_type().is_symlink() {
            anyhow::bail!("skill resource is a symlink/reparse point: '{relative}'");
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
            || WINDOWS_RESERVED_NAMES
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
    // Production path (no injected client): the shared DNS-pinned fetcher
    // checks the public-network destination BEFORE each request and
    // re-checks every redirect hop, with pinning and a streamed byte cap.
    // There is no request-then-check download path for real callers.
    if installer.client.is_none() {
        let bytes = crate::page_reader::fetch_public_bytes(
            url,
            MAX_SKILL_FILE_BYTES,
            installer.name(),
        )
        .await?;
        if bytes.is_empty() {
            anyhow::bail!("skill package resource is empty");
        }
        if budget
            .total_bytes
            .saturating_add(bytes.len())
            > MAX_PACKAGE_BYTES
        {
            anyhow::bail!("skill package exceeds the bounded download limit");
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(destination, &bytes)?;
        budget.total_bytes = budget.total_bytes.saturating_add(bytes.len());
        return Ok(());
    }
    // Explicitly injected client (test fixtures only; production callers
    // pass None): validate the initial URL BEFORE the request, and the
    // final URL before any body byte is consumed.
    let client = installer.client.clone().unwrap();
    let initial_url = reqwest::Url::parse(url)
        .with_context(|| format!("skill package URL is invalid: '{url}'"))?;
    if !is_loopback_url(&initial_url) && !crate::page_reader::is_readable_url(&initial_url) {
        anyhow::bail!("skill package URL is not a public host");
    }
    let response = crate::send_public_request(client.get(url), installer.name()).await?;
    if !response.status().is_success() {
        anyhow::bail!("failed to download skill package resource '{}'", url);
    }
    if is_loopback_url(&initial_url) && !is_loopback_url(response.url()) {
        anyhow::bail!("loopback skill package URL redirected to a public host");
    }
    if !is_loopback_url(&initial_url) && !crate::page_reader::is_readable_url(response.url()) {
        anyhow::bail!("public skill package URL redirected to a non-public host");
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
        "Download and install a new agent skill into the local agent skills directory (~/.agents/skills/) from a GitHub repository (e.g. 'dart-lang/skills', 'leonardomso/rust-skills') or direct raw SKILL.md URL. Provide either 'repo_or_url' or 'source'."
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
                    "description": "Typed source identity: repository, URL, or local path. A repository source round-trips from find_skills verbatim: repository may be 'owner/repo' or 'owner/repo#nested/path/to/skill', and reference carries the exact revision (branch/tag/commit) to install.",
                    "properties": {
                        "kind": {
                            "type": "string",
                            "enum": ["repository", "url", "local"]
                        },
                        "repository": {
                            "type": "string",
                            "description": "GitHub 'owner/repo', optionally 'owner/repo#nested/path/to/skill' for a nested package."
                        },
                        "reference": {
                            "type": "string",
                            "description": "Exact revision (branch, tag, or commit) preserved as given."
                        },
                        "url": {
                            "type": "string",
                            "description": "Direct raw SKILL.md URL for kind=url."
                        },
                        "path": {
                            "type": "string",
                            "description": "Local skill directory or SKILL.md file for kind=local."
                        }
                    }
                },
                "display_name": {
                    "type": "string",
                    "description": "One-component destination/display name for the installed skill."
                }
            }
        })
    }

    fn is_mutating(&self) -> bool {
        true
    }

    fn supports_offline(&self) -> bool {
        true
    }

    fn capability(&self, args: &serde_json::Value) -> ToolCapability {
        if args
            .get("source")
            .and_then(|source| source.get("kind"))
            .and_then(|kind| kind.as_str())
            == Some("local")
        {
            return ToolCapability::LocalOnly;
        }
        if let Some(repo_or_url) = args
            .get("repo_or_url")
            .or_else(|| args.get("repo"))
            .and_then(|value| value.as_str())
        {
            if !repo_or_url.starts_with("http://")
                && !repo_or_url.starts_with("https://")
                && Path::new(repo_or_url).exists()
            {
                return ToolCapability::LocalOnly;
            }
        }
        ToolCapability::PublicNetwork
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<String> {
        Ok(self.execute_result(args).await?.output)
    }

    async fn execute_result(
        &self,
        args: serde_json::Value,
    ) -> anyhow::Result<ToolExecutionResult> {
        if let Some(source) = args.get("source") {
            let request = SkillInstallRequest {
                source: serde_json::from_value(source.clone())?,
                display_name: args
                    .get("display_name")
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| anyhow::anyhow!("Missing 'display_name' parameter"))?
                    .to_string(),
            };
            return Ok(ToolExecutionResult::with_completion(
                self.install_request(request).await?,
                ToolCompletion::ConcreteSuccess,
            ));
        }
        let repo_or_url = args
            .get("repo_or_url")
            .or_else(|| args.get("repo"))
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
        Ok(ToolExecutionResult::with_completion(
            self.install_request(SkillInstallRequest {
                source,
                display_name: inferred_name,
            })
            .await?,
            ToolCompletion::ConcreteSuccess,
        ))
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod completion_tests {
    use super::*;

    #[test]
    fn finder_completion_distinguishes_hit_partial_unavailable_and_empty() {
        assert_eq!(
            finder_completion(true, false, false),
            ToolCompletion::ConcreteSuccess
        );
        assert_eq!(
            finder_completion(false, true, false),
            ToolCompletion::ConcreteSuccess
        );
        assert_eq!(
            finder_completion(true, true, false),
            ToolCompletion::ConcreteSuccess
        );
        assert_eq!(
            finder_completion(true, false, true),
            ToolCompletion::Partial
        );
        assert_eq!(
            finder_completion(false, false, true),
            ToolCompletion::Unavailable
        );
        assert_eq!(
            finder_completion(false, false, false),
            ToolCompletion::CompletedEmpty
        );
    }
}
