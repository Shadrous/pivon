use crate::Tool;
use async_trait::async_trait;
use regex::RegexBuilder;
use serde_json::json;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;
use walkdir::WalkDir;

/// Fast recursive pattern search across text files in a directory.
pub struct RipgrepTool;

#[async_trait]
impl Tool for RipgrepTool {
    fn name(&self) -> &str {
        "ripgrep_search"
    }

    fn description(&self) -> &str {
        "Search for a pattern or regular expression across text files in a directory."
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
        let search_path = Path::new(search_path_str);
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

        // Perform walkdir search
        for entry in WalkDir::new(search_path)
            .into_iter()
            .filter_entry(|e| {
                let name = e.file_name().to_string_lossy();
                // Skip common noise directories
                !name.starts_with('.')
                    && name != "target"
                    && name != "node_modules"
                    && name != "bin"
            })
            .filter_map(|e| e.ok())
        {
            if !entry.file_type().is_file() {
                continue;
            }

            let path = entry.path();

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
                .strip_prefix(search_path)
                .unwrap_or(path)
                .to_string_lossy();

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
            Ok(format!(
                "No matches found for pattern '{}' in '{}'",
                pattern, search_path_str
            ))
        } else {
            let total = matches.len();
            let mut output = matches.join("\n");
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
        let temp_dir = std::env::temp_dir().join("piertanova_test_rg");
        let _ = fs::create_dir_all(&temp_dir);
        let file_path = temp_dir.join("sample.txt");
        fs::write(
            &file_path,
            "Hello Piertanova\nRust is awesome\nUniqueKeywordHere 12345",
        )
        .unwrap();

        let tool = RipgrepTool;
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
        let tool = RipgrepTool;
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
        let tool = RipgrepTool;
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
}
