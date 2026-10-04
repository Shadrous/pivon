/// Smart semantic tool output truncator.
///
/// Preserves critical semantic content (search matches, error messages, exit codes,
/// function signatures) while trimming bulky repetitive output in older conversation turns.
pub struct SmartTruncator;

impl SmartTruncator {
    /// Truncate a tool's output using tool-specific semantic rules.
    pub fn truncate(tool_name: &str, output: &str, max_chars: usize) -> String {
        if output.len() <= max_chars {
            return output.to_string();
        }

        match tool_name {
            "ripgrep_search" | "grep" => Self::truncate_ripgrep(output, max_chars),
            "read_file" | "file_read" => Self::truncate_read_file(output, max_chars),
            "shell_exec" | "terminal" | "bash" => Self::truncate_shell_exec(output, max_chars),
            "knowledge_search" | "rag_search" => Self::truncate_rag(output, max_chars),
            _ => Self::truncate_generic(output, max_chars),
        }
    }

    /// Truncate ripgrep search results: preserves top 5-8 matches with line numbers and file paths.
    fn truncate_ripgrep(output: &str, max_chars: usize) -> String {
        let lines: Vec<&str> = output.lines().collect();
        if lines.len() <= 8 {
            return Self::truncate_generic(output, max_chars);
        }

        let mut preserved = Vec::new();
        let total_lines = lines.len();

        for line in lines.iter().take(6) {
            preserved.push((*line).to_string());
        }

        let omitted = total_lines.saturating_sub(6);
        preserved.push(format!(
            "[... {} additional search matches omitted ...]",
            omitted
        ));

        preserved.join("\n")
    }

    /// Truncate read_file results: preserves file path header, start lines, and tail lines.
    fn truncate_read_file(output: &str, max_chars: usize) -> String {
        let lines: Vec<&str> = output.lines().collect();
        if lines.len() <= 20 {
            return Self::truncate_generic(output, max_chars);
        }

        let mut preserved = Vec::new();
        // Keep first 12 lines (imports, struct headers, function signatures)
        for line in lines.iter().take(12) {
            preserved.push((*line).to_string());
        }

        let omitted = lines.len().saturating_sub(17);
        preserved.push(format!(
            "[... {} lines omitted from file body ...]",
            omitted
        ));

        // Keep last 5 lines (closing blocks, returns)
        for line in lines.iter().skip(lines.len().saturating_sub(5)) {
            preserved.push((*line).to_string());
        }

        preserved.join("\n")
    }

    /// Truncate shell_exec: preserves 100% of stderr, exit code status, and head+tail of stdout.
    fn truncate_shell_exec(output: &str, max_chars: usize) -> String {
        let lines: Vec<&str> = output.lines().collect();
        if lines.len() <= 15 {
            return Self::truncate_generic(output, max_chars);
        }

        // Check if there is a stderr section
        let mut stdout_lines = Vec::new();
        let mut stderr_lines = Vec::new();
        let mut in_stderr = false;

        for line in &lines {
            if line.to_lowercase().contains("stderr:") || line.to_lowercase().contains("error:") {
                in_stderr = true;
            }
            if in_stderr {
                stderr_lines.push((*line).to_string());
            } else {
                stdout_lines.push((*line).to_string());
            }
        }

        let mut result = Vec::new();

        // Stdout: head + tail
        if stdout_lines.len() > 10 {
            for l in stdout_lines.iter().take(6) {
                result.push(l.clone());
            }
            result.push(format!(
                "[... {} stdout lines omitted ...]",
                stdout_lines.len().saturating_sub(9)
            ));
            for l in stdout_lines
                .iter()
                .skip(stdout_lines.len().saturating_sub(3))
            {
                result.push(l.clone());
            }
        } else {
            result.extend(stdout_lines);
        }

        // Always preserve all stderr lines if present
        if !stderr_lines.is_empty() {
            result.extend(stderr_lines);
        }

        result.join("\n")
    }

    /// Truncate RAG search results.
    fn truncate_rag(output: &str, max_chars: usize) -> String {
        let lines: Vec<&str> = output.lines().collect();
        if lines.len() <= 10 {
            return Self::truncate_generic(output, max_chars);
        }

        let mut preserved = Vec::new();
        for line in lines.iter().take(6) {
            preserved.push((*line).to_string());
        }
        preserved.push(format!(
            "[... {} RAG reference lines compacted ...]",
            lines.len().saturating_sub(6)
        ));
        preserved.join("\n")
    }

    /// Fallback generic truncator: preserves head and tail with omission indicator.
    fn truncate_generic(output: &str, max_chars: usize) -> String {
        if output.len() <= max_chars {
            return output.to_string();
        }

        let head_len = max_chars * 65 / 100;
        let tail_len = max_chars * 25 / 100;

        let head = &output[..head_len.min(output.len())];
        let tail_start = output.len().saturating_sub(tail_len);
        let tail = &output[tail_start..];

        let omitted_chars = output.len().saturating_sub(head.len() + tail.len());

        format!(
            "{}\n\n[... {} characters omitted ...]\n\n{}",
            head.trim_end(),
            omitted_chars,
            tail.trim_start()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_truncate_ripgrep() {
        let mut lines = Vec::new();
        for i in 1..=50 {
            lines.push(format!("src/file.rs:{}: found match number {}", i, i));
        }
        let output = lines.join("\n");

        let truncated = SmartTruncator::truncate("ripgrep_search", &output, 300);
        assert!(truncated.contains("src/file.rs:1:"));
        assert!(truncated.contains("src/file.rs:6:"));
        assert!(truncated.contains("additional search matches omitted"));
        assert!(!truncated.contains("src/file.rs:40:"));
    }

    #[test]
    fn test_truncate_shell_exec_preserves_stderr() {
        let mut lines = Vec::new();
        for i in 1..=30 {
            lines.push(format!("stdout log entry {}", i));
        }
        lines.push("STDERR: Failed to connect to port 5000: connection refused".to_string());
        let output = lines.join("\n");

        let truncated = SmartTruncator::truncate("shell_exec", &output, 300);
        assert!(truncated.contains("stdout log entry 1"));
        assert!(truncated.contains("stdout lines omitted"));
        assert!(truncated.contains("STDERR: Failed to connect to port 5000: connection refused"));
    }

    #[test]
    fn test_truncate_read_file() {
        let mut lines = Vec::new();
        for i in 1..=60 {
            lines.push(format!("// line {}", i));
        }
        let output = lines.join("\n");

        let truncated = SmartTruncator::truncate("read_file", &output, 300);
        assert!(truncated.contains("// line 1"));
        assert!(truncated.contains("// line 60"));
        assert!(truncated.contains("lines omitted from file body"));
    }
}
