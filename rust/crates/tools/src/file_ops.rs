use crate::Tool;
use async_trait::async_trait;
use serde_json::json;
use std::path::Path;
use tokio::fs;

/// Tool to read file contents from disk with optional line offsets and limits.
pub struct FileReadTool;

#[async_trait]
impl Tool for FileReadTool {
    fn name(&self) -> &str {
        "read_file"
    }

    fn description(&self) -> &str {
        "Read contents of a file on disk. Supports optional line offset and limit."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to the file to read."
                },
                "offset": {
                    "type": "integer",
                    "description": "Optional 1-based starting line number (inclusive)."
                },
                "limit": {
                    "type": "integer",
                    "description": "Optional maximum number of lines to read."
                }
            },
            "required": ["path"]
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<String> {
        let path_str = args["path"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Missing 'path' parameter"))?;

        let path = Path::new(path_str);
        if !path.exists() {
            anyhow::bail!("File not found: {}", path_str);
        }

        let content = fs::read_to_string(path)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to read file '{}': {}", path_str, e))?;

        let offset = args["offset"].as_u64().map(|v| v as usize);
        let limit = args["limit"].as_u64().map(|v| v as usize);

        if offset.is_none() && limit.is_none() {
            return Ok(content);
        }

        let start_line = offset.unwrap_or(1).saturating_sub(1);
        let lines: Vec<&str> = content.lines().collect();

        if start_line >= lines.len() && !lines.is_empty() {
            anyhow::bail!(
                "Offset line {} exceeds total file lines ({})",
                offset.unwrap_or(1),
                lines.len()
            );
        }

        let count = limit.unwrap_or_else(|| lines.len().saturating_sub(start_line));
        let selected: Vec<String> = lines
            .iter()
            .skip(start_line)
            .take(count)
            .enumerate()
            .map(|(idx, line)| format!("{:4} | {}", start_line + idx + 1, line))
            .collect();

        Ok(selected.join("\n"))
    }
}

/// Tool to write content to a file on disk, automatically creating parent directories.
pub struct FileWriteTool;

#[async_trait]
impl Tool for FileWriteTool {
    fn name(&self) -> &str {
        "write_file"
    }

    fn description(&self) -> &str {
        "Write text content to a file on disk. Creates parent directories if they do not exist."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to the target file."
                },
                "content": {
                    "type": "string",
                    "description": "Text content to write to the file."
                }
            },
            "required": ["path", "content"]
        })
    }

    fn is_mutating(&self) -> bool {
        true
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<String> {
        let path_str = args["path"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Missing 'path' parameter"))?;

        let content = args["content"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Missing 'content' parameter"))?;

        let path = Path::new(path_str);
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                fs::create_dir_all(parent).await.map_err(|e| {
                    anyhow::anyhow!(
                        "Failed to create parent directories for '{}': {}",
                        path_str,
                        e
                    )
                })?;
            }
        }

        fs::write(path, content)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to write to '{}': {}", path_str, e))?;

        Ok(format!(
            "Successfully wrote {} bytes to '{}'",
            content.len(),
            path_str
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_file_write_and_read_full() {
        let temp_dir = std::env::temp_dir().join("piertanova_test_file_ops");
        let test_file = temp_dir.join("subfolder").join("test_write.txt");
        let file_path = test_file.to_string_lossy().to_string();

        let write_tool = FileWriteTool;
        let write_res = write_tool
            .execute(json!({
                "path": file_path,
                "content": "Line 1\nLine 2\nLine 3\nLine 4\nLine 5"
            }))
            .await
            .expect("file write should create subfolder and succeed");
        assert!(write_res.contains("Successfully wrote"));

        let read_tool = FileReadTool;
        let read_res = read_tool
            .execute(json!({
                "path": file_path
            }))
            .await
            .expect("file read should succeed");
        assert_eq!(read_res, "Line 1\nLine 2\nLine 3\nLine 4\nLine 5");

        // Read with offset and limit
        let sliced_res = read_tool
            .execute(json!({
                "path": file_path,
                "offset": 2,
                "limit": 2
            }))
            .await
            .expect("sliced read should succeed");
        assert!(sliced_res.contains("   2 | Line 2"));
        assert!(sliced_res.contains("   3 | Line 3"));
        assert!(!sliced_res.contains("Line 1"));

        // Clean up
        let _ = fs::remove_dir_all(temp_dir).await;
    }

    #[tokio::test]
    async fn test_file_read_nonexistent_fails() {
        let read_tool = FileReadTool;
        let res = read_tool
            .execute(json!({
                "path": "non_existent_file_xyz_987654.txt"
            }))
            .await;
        assert!(res.is_err());
        assert!(res.unwrap_err().to_string().contains("File not found"));
    }

    #[tokio::test]
    async fn test_file_missing_args() {
        let read_tool = FileReadTool;
        assert!(read_tool.execute(json!({})).await.is_err());

        let write_tool = FileWriteTool;
        assert!(write_tool
            .execute(json!({"path": "foo.txt"}))
            .await
            .is_err());
    }
}
