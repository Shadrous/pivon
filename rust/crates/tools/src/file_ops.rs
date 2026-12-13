use crate::path_policy::{Access, PathPolicy};
use crate::{Tool, ToolCapability};
use async_trait::async_trait;
use serde_json::json;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::fs;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const MAX_FULL_READ_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SLICED_OUTPUT_BYTES: usize = 256 * 1024;
const SLICED_TRUNCATION_NOTICE: &str =
    "\n[... output truncated at 256 KiB; use a smaller limit or offset ...]";

/// Confined, read-only directory listing tool.
#[derive(Default)]
pub struct ListDirTool {
    path_policy: Option<Arc<PathPolicy>>,
}

impl ListDirTool {
    pub fn with_policy(path_policy: Option<Arc<PathPolicy>>) -> Self {
        Self { path_policy }
    }
}

#[async_trait]
impl Tool for ListDirTool {
    fn name(&self) -> &str {
        "list_dir"
    }

    fn description(&self) -> &str {
        "List files and subdirectories inside a folder (read-only). Defaults to the project folder root."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Directory path to list (defaults to '.' for the project folder root)."
                },
                "max_entries": {
                    "type": "integer",
                    "description": "Optional maximum entries to return (default 100, max 200)."
                }
            }
        })
    }

    fn supports_offline(&self) -> bool {
        true
    }

    fn capability(&self, _args: &serde_json::Value) -> ToolCapability {
        ToolCapability::LocalOnly
    }

    fn mutation_for_args(&self, _args: &serde_json::Value) -> anyhow::Result<bool> {
        Ok(false)
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<String> {
        let path_str = args
            .get("path")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(".");
        let max_entries = args
            .get("max_entries")
            .and_then(|v| v.as_u64())
            .unwrap_or(100)
            .clamp(1, 200) as usize;

        let dir_path = match &self.path_policy {
            Some(policy) => policy.resolve(path_str, Access::Read)?,
            None => PathBuf::from(path_str),
        };
        if !dir_path.exists() {
            anyhow::bail!("Directory not found: '{}'", path_str);
        }
        if !dir_path.is_dir() {
            anyhow::bail!("Path '{}' is not a directory.", path_str);
        }

        let mut dirs_out = Vec::new();
        let mut files_out = Vec::new();
        let mut rd = fs::read_dir(&dir_path)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to list '{}': {}", path_str, e))?;
        while let Some(entry) = rd.next_entry().await? {
            let entry_path = entry.path();
            if let Some(policy) = &self.path_policy {
                if !policy.allows_existing_read(&entry_path) {
                    continue;
                }
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let meta = entry.metadata().await.ok();
            if meta.as_ref().is_some_and(|m| m.is_dir()) {
                dirs_out.push(format!("{name}/"));
            } else {
                let size = meta.map(|m| m.len()).unwrap_or(0);
                files_out.push(format!("{name} ({size} bytes)"));
            }
        }
        dirs_out.sort();
        files_out.sort();

        let total = dirs_out.len() + files_out.len();
        if total == 0 {
            return Ok(format!("Directory '{}' is empty.", path_str));
        }

        let mut combined = dirs_out;
        combined.extend(files_out);
        let truncated = combined.len() > max_entries;
        combined.truncate(max_entries);

        let mut out = format!(
            "Directory '{}' ({} entries{}):\n{}",
            path_str,
            total,
            if truncated {
                format!(", showing first {max_entries}")
            } else {
                String::new()
            },
            combined.join("\n")
        );
        if truncated {
            out.push_str("\n...");
        }
        Ok(out)
    }
}

/// Tool to read file contents from disk with optional line offsets and limits.
#[derive(Default)]
pub struct FileReadTool {
    path_policy: Option<Arc<PathPolicy>>,
}

impl FileReadTool {
    pub fn with_policy(path_policy: Option<Arc<PathPolicy>>) -> Self {
        Self { path_policy }
    }
}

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
        Ok(self.execute_result(args).await?.output)
    }

    async fn execute_result(&self, args: serde_json::Value) -> anyhow::Result<crate::ToolExecutionResult> {
        use crate::{ToolCompletion, ToolExecutionResult};
        let path_str = args["path"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Missing 'path' parameter"))?;

        let path = match &self.path_policy {
            Some(policy) => policy.resolve(path_str, Access::Read)?,
            None => PathBuf::from(path_str),
        };
        if !path.exists() {
            anyhow::bail!("File not found: {}", path_str);
        }
        let metadata = fs::metadata(&path)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to read file metadata '{}': {}", path_str, e))?;
        // Reject non-regular targets (FIFO, device, socket, directory)
        // BEFORE opening: opening a FIFO for reading can block forever.
        // `fs::metadata` follows symlinks, so a symlink to a regular file
        // still reads and a symlink to a FIFO is still rejected.
        if !metadata.file_type().is_file() {
            anyhow::bail!(
                "Path '{}' is not a regular file; read_file only reads regular files",
                path_str
            );
        }

        let offset = args["offset"].as_u64().map(|v| v as usize);
        let limit = args["limit"].as_u64().map(|v| v as usize);

        if offset.is_none() && limit.is_none() {
            if metadata.len() > MAX_FULL_READ_BYTES {
                anyhow::bail!(
                    "File '{}' is {} bytes (exceeds {} byte limit for unbounded reads). Use 'offset' and 'limit' to read a line slice, or 'compute' (action 'table') for structured tabular files.",
                    path_str,
                    metadata.len(),
                    MAX_FULL_READ_BYTES
                );
            }
            let content = fs::read_to_string(&path)
                .await
                .map_err(|e| anyhow::anyhow!("Failed to read file '{}': {}", path_str, e))?;
            let status = if content.is_empty() {
                ToolCompletion::CompletedEmpty
            } else {
                ToolCompletion::ConcreteSuccess
            };
            return Ok(ToolExecutionResult::with_completion(content, status));
        }

        let start_line = offset.unwrap_or(1).saturating_sub(1);
        let file = fs::File::open(&path)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to read file '{}': {}", path_str, e))?;
        let mut reader = BufReader::new(file);
        let mut raw_line = String::new();
        let mut total_lines = 0usize;
        let mut selected: Vec<String> = Vec::new();
        let mut selected_bytes = 0usize;
        let mut truncated = false;
        let max_content_bytes =
            MAX_SLICED_OUTPUT_BYTES.saturating_sub(SLICED_TRUNCATION_NOTICE.len());

        loop {
            raw_line.clear();
            let read = reader
                .read_line(&mut raw_line)
                .await
                .map_err(|e| anyhow::anyhow!("Failed to read file '{}': {}", path_str, e))?;
            if read == 0 {
                break;
            }
            let line = raw_line.trim_end_matches(['\r', '\n']);
            if total_lines >= start_line {
                if let Some(max_lines) = limit {
                    if selected.len() >= max_lines {
                        total_lines += 1;
                        break;
                    }
                }
                let formatted = format!("{:4} | {}", total_lines + 1, line);
                let sep_len = usize::from(!selected.is_empty());
                if selected_bytes + sep_len + formatted.len() > max_content_bytes {
                    if selected.is_empty() {
                        let mut cut = max_content_bytes.min(formatted.len());
                        while cut > 0 && !formatted.is_char_boundary(cut) {
                            cut -= 1;
                        }
                        selected.push(formatted[..cut].to_string());
                    }
                    truncated = true;
                    total_lines += 1;
                    break;
                }
                selected_bytes += sep_len + formatted.len();
                selected.push(formatted);
            }
            total_lines += 1;
        }

        if total_lines > 0 && start_line >= total_lines {
            anyhow::bail!(
                "Offset line {} exceeds total file lines ({})",
                offset.unwrap_or(1),
                total_lines
            );
        }

        let mut slice = selected.join("\n");
        if truncated {
            slice.push_str(SLICED_TRUNCATION_NOTICE);
        }
        let status = if truncated {
            ToolCompletion::Partial
        } else if slice.is_empty() {
            ToolCompletion::CompletedEmpty
        } else {
            ToolCompletion::ConcreteSuccess
        };
        Ok(ToolExecutionResult::with_completion(slice, status))
    }
}

/// Tool to write content to a file on disk, automatically creating parent directories.
#[derive(Default)]
pub struct FileWriteTool {
    path_policy: Option<Arc<PathPolicy>>,
}

impl FileWriteTool {
    pub fn with_policy(path_policy: Option<Arc<PathPolicy>>) -> Self {
        Self { path_policy }
    }
}

#[async_trait]
impl Tool for FileWriteTool {
    fn name(&self) -> &str {
        "write_file"
    }

    fn description(&self) -> &str {
        "Write text content to a file on disk. Creates parent directories if needed. Refuses to overwrite an existing file unless overwrite=true is explicitly passed."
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
                },
                "overwrite": {
                    "type": "boolean",
                    "description": "Set true only when explicitly replacing an existing file. Defaults to false to prevent accidental overwrites."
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

        let overwrite = args
            .get("overwrite")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let path = match &self.path_policy {
            Some(policy) => policy.resolve(path_str, Access::Write)?,
            None => PathBuf::from(path_str),
        };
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

        if overwrite {
            fs::write(&path, content)
                .await
                .map_err(|e| anyhow::anyhow!("Failed to write to '{}': {}", path_str, e))?;
        } else {
            // Atomic create_new(true) enforces collision protection at execution
            // time even if the directory changed after a prior listing/preview.
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .await
            {
                Ok(mut file) => {
                    file.write_all(content.as_bytes())
                        .await
                        .map_err(|e| anyhow::anyhow!("Failed to write to '{}': {}", path_str, e))?;
                    file.flush()
                        .await
                        .map_err(|e| anyhow::anyhow!("Failed to flush '{}': {}", path_str, e))?;
                }
                Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                    let existing_len = fs::metadata(&path).await.map(|m| m.len()).unwrap_or(0);
                    anyhow::bail!(
                        "Collision: '{}' already exists ({} bytes). Existing file was preserved unchanged. Choose a different filename to keep both files, or pass overwrite=true only if the user explicitly asked to replace it.",
                        path_str,
                        existing_len
                    );
                }
                Err(err) => {
                    anyhow::bail!("Failed to create '{}': {}", path_str, err);
                }
            }
        }

        Ok(format!(
            "Successfully wrote {} bytes to '{}'",
            content.len(),
            path_str
        ))
    }

    async fn execute_result(&self, args: serde_json::Value) -> anyhow::Result<crate::ToolExecutionResult> {
        let receipt = self.execute(args).await?;
        Ok(crate::ToolExecutionResult::with_completion(
            receipt,
            crate::ToolCompletion::ConcreteSuccess,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_file_write_and_read_full() {
        let temp_dir = std::env::temp_dir().join("pivon_test_file_ops");
        let test_file = temp_dir.join("subfolder").join("test_write.txt");
        let file_path = test_file.to_string_lossy().to_string();

        let write_tool = FileWriteTool::default();
        let write_res = write_tool
            .execute(json!({
                "path": file_path,
                "content": "Line 1\nLine 2\nLine 3\nLine 4\nLine 5"
            }))
            .await
            .expect("file write should create subfolder and succeed");
        assert!(write_res.contains("Successfully wrote"));

        let read_tool = FileReadTool::default();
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
        let read_tool = FileReadTool::default();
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
        let read_tool = FileReadTool::default();
        assert!(read_tool.execute(json!({})).await.is_err());

        let write_tool = FileWriteTool::default();
        assert!(write_tool
            .execute(json!({"path": "foo.txt"}))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn confined_file_tools_block_outside_root_and_allow_inside() {
        let root =
            std::env::temp_dir().join(format!("pivon_confined_ops_{}", uuid::Uuid::new_v4()));
        let outside =
            std::env::temp_dir().join(format!("pivon_confined_outside_{}", uuid::Uuid::new_v4()));
        let _ = fs::create_dir_all(&root).await;
        let _ = fs::create_dir_all(&outside).await;
        let outside_file = outside.join("secret.txt");
        let _ = fs::write(&outside_file, "do not read").await;

        let policy = Some(Arc::new(PathPolicy::new(root.clone())));
        let read_tool = FileReadTool::with_policy(policy.clone());
        let write_tool = FileWriteTool::with_policy(policy);

        // Relative write inside project folder succeeds.
        write_tool
            .execute(json!({"path": "notes/hello.txt", "content": "hi"}))
            .await
            .expect("write inside root succeeds");
        let read_back = read_tool
            .execute(json!({"path": "notes/hello.txt"}))
            .await
            .expect("read inside root succeeds");
        assert_eq!(read_back, "hi");

        // Reading or writing outside project folder fails with guidance.
        let read_err = read_tool
            .execute(json!({"path": outside_file.to_string_lossy()}))
            .await
            .expect_err("read outside root must fail");
        assert!(read_err
            .to_string()
            .contains("outside the allowed project folder"));

        let write_err = write_tool
            .execute(json!({"path": "../escape.txt", "content": "nope"}))
            .await
            .expect_err("write traversal must fail");
        assert!(write_err
            .to_string()
            .contains("outside the allowed project folder"));

        let _ = fs::remove_dir_all(&root).await;
        let _ = fs::remove_dir_all(&outside).await;
    }

    #[tokio::test]
    async fn write_file_refuses_silent_overwrite_unless_explicit() {
        let root =
            std::env::temp_dir().join(format!("pivon_write_collision_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).await.unwrap();
        let policy = Arc::new(PathPolicy::new(root.clone()));
        let write_tool = FileWriteTool::with_policy(Some(policy));

        write_tool
            .execute(json!({"path": "budget.txt", "content": "Approved: $48,500"}))
            .await
            .unwrap();

        // Second write without overwrite=true must fail and preserve original bytes.
        let err = write_tool
            .execute(json!({"path": "budget.txt", "content": "Draft: $12,000"}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Collision"), "{err}");
        let on_disk = fs::read_to_string(root.join("budget.txt")).await.unwrap();
        assert_eq!(on_disk, "Approved: $48,500");

        // Explicit overwrite=true succeeds.
        write_tool
            .execute(json!({
                "path": "budget.txt",
                "content": "Replaced",
                "overwrite": true
            }))
            .await
            .unwrap();
        assert_eq!(
            fs::read_to_string(root.join("budget.txt")).await.unwrap(),
            "Replaced"
        );

        let _ = fs::remove_dir_all(&root).await;
    }

    #[tokio::test]
    async fn list_dir_is_confined_and_hides_secret_files() {
        let root = std::env::temp_dir().join(format!("pivon_list_dir_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("configs")).await.unwrap();
        fs::write(root.join("configs/server_prod.toml"), "port = 8443")
            .await
            .unwrap();
        fs::write(root.join("configs/.env"), "SECRET=123")
            .await
            .unwrap();

        let policy = Arc::new(PathPolicy::new(root.clone()));
        let tool = ListDirTool::with_policy(Some(policy));

        let out = tool.execute(json!({"path": "configs"})).await.unwrap();
        assert!(out.contains("server_prod.toml"), "{out}");
        assert!(!out.contains(".env"), "secrets must be hidden: {out}");

        // Traversal outside root is blocked.
        assert!(tool.execute(json!({"path": ".."})).await.is_err());

        let _ = fs::remove_dir_all(&root).await;
    }

    #[tokio::test]
    async fn read_file_enforces_4mib_unbounded_cap_and_256kib_sliced_cap() {
        let root = std::env::temp_dir().join(format!("pivon_read_caps_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).await.unwrap();
        let big_file = root.join("large.log");
        // > 4 MiB file (each line ~105 bytes, 45_000 lines ~ 4.7 MiB)
        let line = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n";
        let payload = line.repeat(45_000);
        assert!(payload.len() > 4 * 1024 * 1024);
        fs::write(&big_file, payload).await.unwrap();

        let tool = FileReadTool::default();
        let err = tool
            .execute(json!({"path": big_file.to_string_lossy()}))
            .await
            .expect_err("unbounded >4 MiB read must be refused");
        let msg = err.to_string();
        assert!(msg.contains("offset") && msg.contains("compute"), "{msg}");

        // Sliced read of >4 MiB file works and caps returned text at 256 KiB.
        let sliced = tool
            .execute(json!({
                "path": big_file.to_string_lossy(),
                "offset": 1,
                "limit": 10_000
            }))
            .await
            .expect("sliced read of large file must succeed");
        assert!(sliced.len() <= MAX_SLICED_OUTPUT_BYTES);
        assert!(sliced.contains("output truncated at 256 KiB"), "{sliced}");

        let _ = fs::remove_dir_all(&root).await;
    }

    #[tokio::test]
    async fn read_file_rejects_directory_as_not_a_regular_file() {
        let root =
            std::env::temp_dir().join(format!("pivon_read_dir_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).await.unwrap();
        let tool = FileReadTool::default();
        // Both the unbounded and sliced paths must reject before opening.
        for args in [
            json!({"path": root.to_string_lossy()}),
            json!({"path": root.to_string_lossy(), "offset": 1, "limit": 1}),
        ] {
            let err = tool
                .execute(args)
                .await
                .expect_err("directory target must be rejected");
            assert!(
                err.to_string().contains("not a regular file"),
                "{err}"
            );
        }
        let _ = fs::remove_dir_all(&root).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn read_file_rejects_fifo_before_opening() {
        let root =
            std::env::temp_dir().join(format!("pivon_read_fifo_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).await.unwrap();
        let fifo = root.join("pipe");
        let c_path = std::ffi::CString::new(fifo.to_string_lossy().as_bytes()).unwrap();
        let rc = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
        assert_eq!(rc, 0, "mkfifo failed");

        // If this regressed to opening the FIFO, the read would block
        // forever; the metadata check must fail fast with a tool error.
        let tool = FileReadTool::default();
        let err = tool
            .execute(json!({"path": fifo.to_string_lossy()}))
            .await
            .expect_err("FIFO target must be rejected before opening");
        assert!(err.to_string().contains("not a regular file"), "{err}");

        let _ = fs::remove_dir_all(&root).await;
    }
}
