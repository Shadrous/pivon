use crate::path_policy::{is_secret_path, Access, PathPolicy};
use crate::Tool;
use async_trait::async_trait;
use regex::RegexBuilder;
use serde_json::json;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::watch;
use walkdir::WalkDir;

/// Default `max_results` when the caller does not supply one (schema default).
const DEFAULT_MAX_RESULTS: u64 = 50;
/// Upper clamp for `max_results`. The schema advertises no maximum (only
/// the default above), so the fallback bound from the ticket applies;
/// mirrors the sibling `rag.rs` clamp of `top_k` to its advertised range.
const MAX_MAX_RESULTS: u64 = 500;
/// Hard bound on directory entries visited per search call. Reaching it
/// stops the walk and is flagged in the result text, never silent.
const MAX_SEARCH_ENTRIES: usize = 10_000;

/// Internal tool-arguments key carrying a cancellation-registry id,
/// mirroring `shell` and `file_batch`. The dispatcher inserts it only
/// when it owns a cancel token for this tool (`tool_dispatch.rs` has a
/// `ripgrep_search` branch parallel to `shell_exec`/`file_batch`); the
/// tool itself never treats it as a user parameter.
pub const INTERNAL_CANCELLATION_ID: &str = "__pivon_ripgrep_cancellation_id";

static CANCELLATIONS: OnceLock<Mutex<HashMap<u64, watch::Receiver<bool>>>> = OnceLock::new();

/// Register a dispatcher-owned cancellation receiver (counterpart of
/// `shell::register_cancellation`).
pub fn register_cancellation(id: u64, receiver: watch::Receiver<bool>) {
    if let Ok(mut cancellations) = CANCELLATIONS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
    {
        cancellations.insert(id, receiver);
    }
}

/// Drop a cancellation receiver registered with `register_cancellation`.
pub fn unregister_cancellation(id: u64) {
    if let Ok(mut cancellations) = CANCELLATIONS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
    {
        cancellations.remove(&id);
    }
}

fn cancellation_check_from_args(
    args: &serde_json::Value,
) -> Option<Arc<dyn Fn() -> bool + Send + Sync>> {
    let id = args
        .get(INTERNAL_CANCELLATION_ID)
        .and_then(serde_json::Value::as_u64)?;
    let receiver = CANCELLATIONS
        .get()?
        .lock()
        .ok()?
        .get(&id)
        .cloned()?;
    Some(Arc::new(move || *receiver.borrow()))
}

/// Fast recursive pattern search across text files in a directory.
#[derive(Default)]
pub struct RipgrepTool {
    path_policy: Option<Arc<PathPolicy>>,
}

impl RipgrepTool {
    pub fn with_policy(path_policy: Option<Arc<PathPolicy>>) -> Self {
        Self { path_policy }
    }
}

#[async_trait]
impl Tool for RipgrepTool {
    fn name(&self) -> &str {
        "ripgrep_search"
    }

    fn description(&self) -> &str {
        "Search for a pattern or regular expression across text files in a directory. Skips dot-prefixed hidden entries, 'target', 'node_modules', 'bin', and protected secret paths."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "pattern": {
                    "type": "string",
                    "description": "Text substring or regular expression to search for."
                },
                "path": {
                    "type": "string",
                    "description": "Root directory to search within (default: current directory)."
                },
                "is_regex": {
                    "type": "boolean",
                    "description": "Whether to treat the pattern as a regular expression (default: false)."
                },
                "case_sensitive": {
                    "type": "boolean",
                    "description": "Whether the search is case-sensitive (default: false)."
                },
                "max_results": {
                    "type": "integer",
                    "description": "Maximum number of matching lines to return (default: 50)."
                }
            },
            "required": ["pattern"]
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<String> {
        let pattern = args["pattern"]
            .as_str()
            .or_else(|| args["query"].as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'pattern' (or 'query') parameter"))?;

        let search_path_str = args["path"].as_str().unwrap_or(".");
        let search_path = match &self.path_policy {
            Some(policy) => policy.resolve(search_path_str, Access::Read)?,
            None => PathBuf::from(search_path_str),
        };
        if !search_path.exists() {
            anyhow::bail!("Search directory not found: '{}'", search_path_str);
        }

        let is_regex = args["is_regex"].as_bool().unwrap_or(false);
        let case_sensitive = args["case_sensitive"].as_bool().unwrap_or(false);
        // Clamp to 1..=500: 0 previously produced a misleading
        // "no matches" result and huge values were unbounded. The schema
        // advertises no maximum, hence the 500 fallback (see constant).
        let max_results = args["max_results"]
            .as_u64()
            .unwrap_or(DEFAULT_MAX_RESULTS)
            .clamp(1, MAX_MAX_RESULTS) as usize;
        let cancelled = cancellation_check_from_args(&args);
        let is_cancelled = || cancelled.as_ref().is_some_and(|check| check());

        let regex_pattern = if is_regex {
            pattern.to_string()
        } else {
            regex::escape(pattern)
        };

        let re = RegexBuilder::new(&regex_pattern)
            .case_insensitive(!case_sensitive)
            .build()
            .map_err(|e| anyhow::anyhow!("Invalid regular expression '{}': {}", pattern, e))?;

        if is_cancelled() {
            anyhow::bail!("ripgrep_search cancelled");
        }

        let mut matches = Vec::new();
        let mut skipped_dirs = false;
        let mut visited_entries = 0usize;
        let mut traversal_truncated = false;

        // Perform walkdir search (never follow symlinks that could escape root,
        // and skip protected secret files).
        let walk = WalkDir::new(&search_path)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
                if e.depth() == 0 {
                    return true;
                }
                let name = e.file_name().to_string_lossy();
                // Skip common noise directories and protected secret paths
                let allowed = !name.starts_with('.')
                    && name != "target"
                    && name != "node_modules"
                    && name != "bin"
                    && !is_secret_path(e.path());
                if !allowed && e.file_type().is_dir() {
                    skipped_dirs = true;
                }
                allowed
            });
        for entry in walk.filter_map(|e| e.ok()) {
            visited_entries += 1;
            if visited_entries > MAX_SEARCH_ENTRIES {
                traversal_truncated = true;
                break;
            }
            if is_cancelled() {
                anyhow::bail!("ripgrep_search cancelled");
            }
            if !entry.file_type().is_file() {
                continue;
            }

            let path = entry.path();
            if let Some(policy) = &self.path_policy {
                if !policy.allows_existing_read(path) {
                    continue;
                }
            }

            // Skip binary or huge files based on extension
            if let Some(ext) = path.extension().and_then(|s| s.to_str()) {
                if matches!(
                    ext,
                    "exe" | "dll" | "pdb" | "gguf" | "bin" | "png" | "jpg" | "zip" | "so" | "dylib"
                ) {
                    continue;
                }
            }

            let file = match File::open(path) {
                Ok(f) => f,
                Err(_) => continue,
            };

            let reader = BufReader::new(file);
            let display_path = path
                .strip_prefix(&search_path)
                .unwrap_or(path)
                .to_string_lossy();

            for (line_idx, line_res) in reader.lines().enumerate() {
                if is_cancelled() {
                    anyhow::bail!("ripgrep_search cancelled");
                }
                if matches.len() >= max_results {
                    break;
                }

                let line = match line_res {
                    Ok(l) => l,
                    Err(_) => break, // Likely non-UTF8 binary file
                };

                if re.is_match(&line) {
                    matches.push(format!(
                        "{}:{}: {}",
                        display_path,
                        line_idx + 1,
                        line.trim()
                    ));
                }
            }

            if matches.len() >= max_results {
                break;
            }
        }

        if matches.is_empty() {
            let mut msg = format!(
                "No matches found for pattern '{}' in '{}'",
                pattern, search_path_str
            );
            if skipped_dirs {
                msg.push_str(
                    " (note: skipped hidden, 'target', 'node_modules', 'bin', or protected directories)",
                );
            }
            if traversal_truncated {
                msg.push_str(&format!(
                    " (note: search truncated after {} entries; results may be incomplete)",
                    MAX_SEARCH_ENTRIES
                ));
            }
            Ok(msg)
        } else {
            let total = matches.len();
            let mut output = crate::pre_extract::compact_ripgrep_matches(&matches, 8);
            if total >= max_results {
                output.push_str(&format!("\n\n(Truncated to max {} results)", max_results));
            }
            if traversal_truncated {
                output.push_str(&format!(
                    "\n\n(Search truncated after {} entries; results may be incomplete)",
                    MAX_SEARCH_ENTRIES
                ));
            }
            Ok(output)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[tokio::test]
    async fn test_ripgrep_search_finds_match() {
        let temp_dir = std::env::temp_dir().join("pivon_test_rg");
        let _ = fs::create_dir_all(&temp_dir);
        let file_path = temp_dir.join("sample.txt");
        fs::write(
            &file_path,
            "Hello Pivon\nRust is awesome\nUniqueKeywordHere 12345",
        )
        .unwrap();

        let tool = RipgrepTool::default();
        let res = tool
            .execute(json!({
                "pattern": "UniqueKeywordHere",
                "path": temp_dir.to_string_lossy().to_string()
            }))
            .await
            .expect("search should succeed");

        assert!(res.contains("sample.txt:3: UniqueKeywordHere 12345"));

        let _ = fs::remove_dir_all(temp_dir);
    }

    #[tokio::test]
    async fn test_ripgrep_invalid_regex() {
        let tool = RipgrepTool::default();
        let res = tool
            .execute(json!({
                "pattern": "[unclosed bracket",
                "is_regex": true
            }))
            .await;
        assert!(res.is_err());
        assert!(res
            .unwrap_err()
            .to_string()
            .contains("Invalid regular expression"));
    }

    #[tokio::test]
    async fn test_ripgrep_nonexistent_dir() {
        let tool = RipgrepTool::default();
        let res = tool
            .execute(json!({
                "pattern": "test",
                "path": "non_existent_folder_xyz_888"
            }))
            .await;
        assert!(res.is_err());
        assert!(res
            .unwrap_err()
            .to_string()
            .contains("Search directory not found"));
    }

    #[tokio::test]
    async fn confined_ripgrep_blocks_outside_path_and_skips_secrets() {
        let root = std::env::temp_dir().join(format!("pivon_rg_root_{}", uuid::Uuid::new_v4()));
        let outside =
            std::env::temp_dir().join(format!("pivon_rg_outside_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(root.join("code.rs"), "const FINDME: &str = \"yes\";").unwrap();
        fs::write(root.join("server.pem"), "FINDME_SECRET_KEY").unwrap();
        fs::write(outside.join("other.rs"), "FINDME_OUTSIDE").unwrap();

        let policy = Some(Arc::new(PathPolicy::new(root.clone())));
        let tool = RipgrepTool::with_policy(policy);

        // Default path searches inside project root and skips server.pem.
        let found = tool
            .execute(json!({"pattern": "FINDME"}))
            .await
            .expect("search in root succeeds");
        assert!(found.contains("code.rs"));
        assert!(!found.contains("server.pem"));
        assert!(!found.contains("FINDME_SECRET_KEY"));

        // Explicit path outside root is rejected.
        let err = tool
            .execute(json!({
                "pattern": "FINDME",
                "path": outside.to_string_lossy()
            }))
            .await
            .expect_err("search outside root must be rejected");
        assert!(err
            .to_string()
            .contains("outside the allowed project folder"));

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[tokio::test]
    async fn ripgrep_max_results_is_clamped_not_zero_or_unbounded() {
        let root = std::env::temp_dir().join(format!("pivon_rg_clamp_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let body = (0..600)
            .map(|i| format!("needle line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(root.join("many.txt"), body).unwrap();
        let tool = RipgrepTool::default();

        // 0 previously reported a misleading "No matches found".
        let zero = tool
            .execute(json!({
                "pattern": "needle",
                "path": root.to_string_lossy(),
                "max_results": 0
            }))
            .await
            .expect("clamped search succeeds");
        assert!(zero.contains("needle line 0"), "{zero}");
        assert!(zero.contains("(Truncated to max 1 results)"), "{zero}");
        assert!(!zero.contains("No matches found"), "{zero}");

        // Huge values clamp to the 500 fallback bound (schema has no max).
        let huge = tool
            .execute(json!({
                "pattern": "needle",
                "path": root.to_string_lossy(),
                "max_results": 100_000
            }))
            .await
            .expect("clamped search succeeds");
        assert!(huge.contains("(Truncated to max 500 results)"), "{huge}");

        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn ripgrep_traversal_bound_flags_truncation() {
        let root =
            std::env::temp_dir().join(format!("pivon_rg_bound_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        // More entries than the 10_000 traversal bound, none matching, so
        // the walk (not the result cap) is what stops the search.
        for i in 0..10_050 {
            fs::write(root.join(format!("f{i:05}.txt")), "no hit here").unwrap();
        }
        let tool = RipgrepTool::default();
        let res = tool
            .execute(json!({
                "pattern": "needle-absent-xyz",
                "path": root.to_string_lossy()
            }))
            .await
            .expect("bounded search succeeds");
        assert!(res.contains("No matches found"), "{res}");
        assert!(
            res.contains(&format!("search truncated after {MAX_SEARCH_ENTRIES} entries")),
            "traversal truncation must be flagged, not silent: {res}"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn ripgrep_observes_registered_cancellation() {
        let root =
            std::env::temp_dir().join(format!("pivon_rg_cancel_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("a.txt"), "needle").unwrap();

        // Tool-side half of the shell/file_batch cancellation wiring: a
        // dispatcher-registered receiver whose flag is set stops the loop.
        let id = 910_001u64;
        let (_sender, receiver) = tokio::sync::watch::channel(true);
        register_cancellation(id, receiver);
        let tool = RipgrepTool::default();
        let err = tool
            .execute(json!({
                "pattern": "needle",
                "path": root.to_string_lossy(),
                INTERNAL_CANCELLATION_ID: id
            }))
            .await
            .expect_err("cancelled search must fail");
        unregister_cancellation(id);
        assert!(err.to_string().contains("cancelled"), "{err}");

        let _ = fs::remove_dir_all(&root);
    }
}
