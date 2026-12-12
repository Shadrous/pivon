use crate::{Tool, ToolCompletion, ToolExecutionResult};
use anyhow::Result;
use async_trait::async_trait;
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::Arc;

/// Read-only view of observed host GPU telemetry.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HardwareDiagnostics {
    pub status: &'static str,
    pub gpu_name: Option<String>,
    pub total_vram_mb: Option<u64>,
    pub used_vram_mb: Option<u64>,
    pub free_vram_mb: Option<u64>,
    pub inference_process_vram_mb: Option<u64>,
    pub other_process_vram_mb: Option<u64>,
    pub gpu_utilization_pct: Option<u32>,
    pub sampled_at_unix_ms: Option<u64>,
}

impl HardwareDiagnostics {
    pub fn unavailable() -> Self {
        Self {
            status: "unavailable",
            gpu_name: None,
            total_vram_mb: None,
            used_vram_mb: None,
            free_vram_mb: None,
            inference_process_vram_mb: None,
            other_process_vram_mb: None,
            gpu_utilization_pct: None,
            sampled_at_unix_ms: None,
        }
    }
}

pub type HardwareDiagnosticsReader = Arc<dyn Fn() -> HardwareDiagnostics + Send + Sync>;

/// Reports existing telemetry only. It never starts a model, daemon, or monitor.
#[derive(Default)]
pub struct HardwareDiagnosticsTool {
    reader: Option<HardwareDiagnosticsReader>,
}

impl HardwareDiagnosticsTool {
    pub fn with_reader(reader: HardwareDiagnosticsReader) -> Self {
        Self {
            reader: Some(reader),
        }
    }
}

#[async_trait]
impl Tool for HardwareDiagnosticsTool {
    fn name(&self) -> &str {
        "hardware_diagnostics"
    }

    fn description(&self) -> &str {
        "Read current GPU VRAM and utilization telemetry when available. This read-only check never starts a model or service."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        })
    }

    async fn execute(&self, args: Value) -> Result<String> {
        Ok(self.execute_result(args).await?.output)
    }

    async fn execute_result(&self, args: Value) -> Result<ToolExecutionResult> {
        if args.as_object().is_none_or(|object| !object.is_empty()) {
            anyhow::bail!("hardware_diagnostics accepts no arguments");
        }
        let diagnostics = self
            .reader
            .as_ref()
            .map(|reader| reader())
            .unwrap_or_else(HardwareDiagnostics::unavailable);
        let completion = if diagnostics.status == "available" {
            ToolCompletion::ConcreteSuccess
        } else {
            ToolCompletion::Unavailable
        };
        Ok(ToolExecutionResult::with_completion(
            serde_json::to_string(&diagnostics)?,
            completion,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn unconfigured_schema_tool_reports_unavailable_without_starting_services() {
        let tool = HardwareDiagnosticsTool::default();
        let output: Value = serde_json::from_str(&tool.execute(json!({})).await.unwrap()).unwrap();
        assert_eq!(output["status"], "unavailable");
        for field in [
            "gpu_name",
            "total_vram_mb",
            "used_vram_mb",
            "free_vram_mb",
            "inference_process_vram_mb",
            "other_process_vram_mb",
            "gpu_utilization_pct",
            "sampled_at_unix_ms",
        ] {
            assert!(output[field].is_null(), "{field} must remain unavailable");
        }
        assert!(!tool.is_mutating());
        let typed = tool.execute_result(json!({})).await.unwrap();
        assert_eq!(typed.completion, Some(ToolCompletion::Unavailable));
    }

    #[tokio::test]
    async fn configured_reader_is_called_only_for_the_read_only_tool_request() {
        let reads = Arc::new(AtomicUsize::new(0));
        let reader_count = reads.clone();
        let tool = HardwareDiagnosticsTool::with_reader(Arc::new(move || {
            reader_count.fetch_add(1, Ordering::SeqCst);
            HardwareDiagnostics {
                status: "available",
                gpu_name: Some("Fixture GPU".to_string()),
                total_vram_mb: Some(6144),
                used_vram_mb: Some(3072),
                free_vram_mb: Some(3072),
                inference_process_vram_mb: None,
                other_process_vram_mb: None,
                gpu_utilization_pct: Some(18),
                sampled_at_unix_ms: Some(123),
            }
        }));
        assert_eq!(reads.load(Ordering::SeqCst), 0);
        let output: Value = serde_json::from_str(&tool.execute(json!({})).await.unwrap()).unwrap();
        assert_eq!(output["status"], "available");
        let typed = tool.execute_result(json!({})).await.unwrap();
        assert_eq!(typed.completion, Some(ToolCompletion::ConcreteSuccess));
        assert_eq!(output["gpu_name"], "Fixture GPU");
        assert_eq!(output["total_vram_mb"], 6144);
        assert!(output["inference_process_vram_mb"].is_null());
        assert_eq!(reads.load(Ordering::SeqCst), 2);
        assert!(!tool.is_mutating());
        assert!(tool.execute(json!({"start_daemon": true})).await.is_err());
        // One execute() read plus the typed execute_result() read above;
        // the rejected start_daemon request must not read again.
        assert_eq!(reads.load(Ordering::SeqCst), 2);
    }
}
