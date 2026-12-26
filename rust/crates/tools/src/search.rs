use crate::path_policy::{is_secret_path, Access, PathPolicy};
use crate::Tool;
use async_trait::async_trait;
use regex::RegexBuilder;
use serde_json::json;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::sync::Arc;
use walkdir::WalkDir;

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
        "Search for text or a regular expression inside the files of a folder. Skips hidden, build and protected files."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "pattern": { "type": "string" },
                "path": {
                    "type": "string",
                    "description": "Folder to search. Default: current folder."
                },
                "is_regex": {
                    "type": "boolean",
                    "description": "Default false."
                },
                "case_sensitive": {
                    "type": "boolean",
                    "description": "Default false."
                },
                "max_results": {
                    "type": "integer",
                    "description": "Default 50."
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
        let max_results = args["max_results"].as_u64().unwrap_or(50) as usize;

        let regex_pattern = if is_regex {
            pattern.to_string()
        } else {
            regex::escape(pattern)
        };

        let re = RegexBuilder::new(&regex_pattern)
            .case_insensitive(!case_sensitive)
            .build()
            .map_err(|e| anyhow::anyhow!("Invalid regular expression '{}': {}", pattern, e))?;

        let mut matches = Vec::new();
        let mut skipped_dirs = false;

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
            // Shown as `path` was given, so `read_file` can open it as is.
            let inside = path.strip_prefix(&search_path).unwrap_or(path);
            let display_path = if inside.as_os_str().is_empty() {
                PathBuf::from(search_path_str)
            } else if search_path_str == "." {
                inside.to_path_buf()
            } else {
                PathBuf::from(search_path_str).join(inside)
            };
            let display_path = display_path.to_string_lossy();

            for (line_idx, line_res) in reader.lines().enumerate() {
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
            if !is_regex && regex_pattern != pattern && RegexBuilder::new(pattern).build().is_ok() {
                msg.push_str(
                    " (searched as plain text; set is_regex to true if this is a regular expression)",
                );
            }
            if skipped_dirs {
                msg.push_str(
                    " (note: skipped hidden, 'target', 'node_modules', 'bin', or protected directories)",
                );
            }
            Ok(msg)
        } else {
            let total = matches.len();
            let mut output = crate::pre_extract::compact_ripgrep_matches(&matches, 8);
            if total >= max_results {
                output.push_str(&format!("\n\n(Truncated to max {} results)", max_results));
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
    async fn an_empty_plain_search_for_a_regex_says_how_to_search_it() {
        let root = std::env::temp_dir().join(format!("pivon_rg_hint_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("a.py"), "beta").unwrap();
        let tool = RipgrepTool::with_policy(Some(Arc::new(PathPolicy::new(root.clone()))));
        let search = |args| tool.execute(args);
        let plain = search(json!({"pattern": "alpha|beta"})).await.unwrap();
        assert!(plain.contains("is_regex"), "{plain}");
        let regex = search(json!({"pattern": "alpha|beta", "is_regex": true}))
            .await
            .unwrap();
        assert!(regex.contains("a.py:1"), "{regex}");
        let word = search(json!({"pattern": "alpha"})).await.unwrap();
        assert!(!word.contains("is_regex"), "{word}");
        let _ = fs::remove_dir_all(root);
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

        // Matches in a subfolder or a single file keep a path that opens.
        fs::create_dir_all(root.join("src/deep")).unwrap();
        fs::write(root.join("src/deep/a.rs"), "NEEDLE").unwrap();
        for path in ["src", "src/deep/a.rs", "."] {
            let found = tool
                .execute(json!({"pattern": "NEEDLE", "path": path}))
                .await
                .unwrap();
            let shown = found.split(":1:").next().unwrap();
            assert!(root.join(shown).is_file(), "{path}: {found}");
        }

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
}
