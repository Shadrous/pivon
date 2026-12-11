//! Pre-download GGUF fit assessment via bounded HTTP `Range` header reads (`4.2`).
//!
//! Fetches only the leading GGUF metadata + tensor table bytes (256 KiB initial
//! window, up to 8 MiB fallback for large tokenizers) and feeds the parsed
//! [`ModelInfo`] into the hardware planner (`crate::tuning::plan`) so catalog
//! entries can show an accurate fit badge before the user downloads gigabytes.

use super::{inspect_gguf_bytes, ModelInfo, ModelInfoError};
use crate::hardware::MachineFacts;
use crate::tuning::{self, FitClass, KvCacheType, Strategy, TuningPrefs};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

const INITIAL_RANGE_BYTES: u64 = 256 * 1024;
const FALLBACK_RANGE_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelFitSummary {
    pub fit: FitClass,
    pub badge: String,
    pub headline: String,
    pub device_mb: u64,
    pub device_limit_mb: u64,
    pub recommended_context: u64,
}

/// Evaluate how `info` fits `machine` using the exact same planner used at launch.
pub fn assess_model_fit(
    info: &ModelInfo,
    machine: &MachineFacts,
    kv_cache: KvCacheType,
) -> ModelFitSummary {
    let budget_mb = tuning::automatic_budget_mb(machine).unwrap_or(0);
    let mut prefs = TuningPrefs {
        context: 16_384,
        kv_cache,
        budget_mb,
        cpu_only: false,
        speculative: false,
        parallel_slots: 1,
        aux_host_mb: 160,
    };
    let recommended_ctx = tuning::recommended_context(info, machine, None, &prefs);
    prefs.context = recommended_ctx;
    let plan = tuning::plan(info, machine, None, &prefs);
    let badge = match plan.strategy {
        Strategy::FullGpu => "Fits GPU",
        Strategy::ExpertsInRam | Strategy::PartialGpu => "Partial GPU",
        Strategy::Cpu => "Runs on CPU",
        Strategy::TooBig => "Too large",
    };
    ModelFitSummary {
        fit: plan.fit,
        badge: badge.to_string(),
        headline: plan.headline(),
        device_mb: plan.device_mb,
        device_limit_mb: plan.device_limit_mb,
        recommended_context: plan.context,
    }
}

/// Parse the total file length from a `Content-Range: bytes 0-N/TOTAL` header.
fn parse_content_range_total(header_val: &str) -> Option<u64> {
    let (_, total) = header_val.rsplit_once('/')?;
    let trimmed = total.trim();
    if trimmed == "*" {
        return None;
    }
    trimmed.parse::<u64>().ok()
}

/// Probe a remote GGUF URL via HTTP `Range` requests (never downloading full
/// weights) and return its hardware fit summary.
pub async fn probe_remote_gguf_fit(
    client: &reqwest::Client,
    url: &str,
    expected_bytes: u64,
    filename: &str,
    machine: &MachineFacts,
    kv_cache: KvCacheType,
) -> Result<ModelFitSummary> {
    let mut last_err = None;
    for max_bytes in [INITIAL_RANGE_BYTES, FALLBACK_RANGE_BYTES] {
        let range_end = if expected_bytes > 0 {
            max_bytes.min(expected_bytes).saturating_sub(1)
        } else {
            max_bytes.saturating_sub(1)
        };
        let response = client
            .get(url)
            .header(reqwest::header::RANGE, format!("bytes=0-{range_end}"))
            .send()
            .await
            .with_context(|| format!("range request failed for {filename}"))?;

        let status = response.status();
        if status != reqwest::StatusCode::PARTIAL_CONTENT && !status.is_success() {
            bail!("remote server returned HTTP {} for {filename}", status);
        }

        let total_bytes = response
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range_total)
            .unwrap_or(expected_bytes);

        // Guard against servers that ignore Range and try to stream the whole file.
        let bytes = read_bounded_bytes(response, max_bytes as usize).await?;
        let effective_total = total_bytes.max(bytes.len() as u64);

        match inspect_gguf_bytes(&bytes, effective_total, Path::new(filename)) {
            Ok(info) => return Ok(assess_model_fit(&info, machine, kv_cache)),
            Err(ModelInfoError::Io(ref msg))
                if (msg.to_ascii_lowercase().contains("unexpected end of file")
                    || msg
                        .to_ascii_lowercase()
                        .contains("failed to fill whole buffer"))
                    && max_bytes < FALLBACK_RANGE_BYTES =>
            {
                last_err = Some(anyhow::anyhow!("GGUF header exceeded {max_bytes} bytes"));
                continue;
            }
            Err(err) => return Err(err.into()),
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("GGUF header exceeded remote probe cap")))
}

async fn read_bounded_bytes(mut response: reqwest::Response, cap: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(cap.min(256 * 1024));
    while let Some(chunk) = response.chunk().await? {
        let remaining = cap.saturating_sub(out.len());
        if remaining == 0 {
            break;
        }
        let take = chunk.len().min(remaining);
        out.extend_from_slice(&chunk[..take]);
        if out.len() >= cap {
            break;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::{GpuFacts, MachineFacts};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn synthetic_gguf_bytes(total_file_bytes: u64) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"GGUF");
        buf.extend_from_slice(&3u32.to_le_bytes()); // version
        buf.extend_from_slice(&1u64.to_le_bytes()); // 1 tensor
        buf.extend_from_slice(&5u64.to_le_bytes()); // 5 metadata kv pairs

        let write_str = |b: &mut Vec<u8>, s: &str| {
            b.extend_from_slice(&(s.len() as u64).to_le_bytes());
            b.extend_from_slice(s.as_bytes());
        };
        let write_kv_str = |b: &mut Vec<u8>, k: &str, v: &str| {
            write_str(b, k);
            b.extend_from_slice(&8u32.to_le_bytes()); // str
            write_str(b, v);
        };
        let write_kv_u32 = |b: &mut Vec<u8>, k: &str, v: u32| {
            write_str(b, k);
            b.extend_from_slice(&4u32.to_le_bytes()); // u32
            b.extend_from_slice(&v.to_le_bytes());
        };

        write_kv_str(&mut buf, "general.architecture", "llama");
        write_kv_u32(&mut buf, "llama.block_count", 24);
        write_kv_u32(&mut buf, "llama.embedding_length", 2048);
        write_kv_u32(&mut buf, "llama.attention.head_count", 16);
        write_kv_u32(&mut buf, "llama.attention.head_count_kv", 4);

        // 1 tensor entry: blk.0.attn_q.weight
        write_str(&mut buf, "blk.0.attn_q.weight");
        buf.extend_from_slice(&2u32.to_le_bytes()); // 2 dims
        buf.extend_from_slice(&2048u64.to_le_bytes());
        buf.extend_from_slice(&2048u64.to_le_bytes());
        buf.extend_from_slice(&12u32.to_le_bytes()); // Q4_K
        buf.extend_from_slice(&0u64.to_le_bytes()); // offset 0

        let _ = total_file_bytes;
        buf
    }

    #[tokio::test]
    async fn probes_remote_gguf_via_range_without_full_download() {
        let total_size: u64 = 2_500_000_000; // 2.5 GB virtual model
        let header_bytes = synthetic_gguf_bytes(total_size);
        let served = header_bytes.clone();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut req_buf = [0u8; 1024];
            let n = socket.read(&mut req_buf).await.unwrap();
            let req = String::from_utf8_lossy(&req_buf[..n]);
            assert!(req.contains("range: bytes=0-") || req.contains("Range: bytes=0-"));
            let resp_head = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                served.len() - 1,
                total_size,
                served.len()
            );
            socket.write_all(resp_head.as_bytes()).await.unwrap();
            socket.write_all(&served).await.unwrap();
        });

        let machine = MachineFacts {
            ram_total_mb: Some(16_384),
            ram_available_mb: Some(12_000),
            unified_memory: true,
            physical_cores: Some(8),
            gpu: Some(GpuFacts {
                name: Some("Apple M1".into()),
                total_mb: 16_384,
                free_mb: 12_000,
            }),
        };

        let client = reqwest::Client::new();
        let summary = probe_remote_gguf_fit(
            &client,
            &format!("http://{addr}/test-model.gguf"),
            total_size,
            "test-model.gguf",
            &machine,
            KvCacheType::Q8_0,
        )
        .await
        .unwrap();

        server.await.unwrap();
        assert_eq!(summary.fit, FitClass::Fits);
        assert_eq!(summary.badge, "Fits GPU");
        assert!(summary.device_mb > 2000);
    }

    #[test]
    fn assess_model_fit_labels_cpu_strategy_as_runs_on_cpu() {
        let info = inspect_gguf_bytes(
            &synthetic_gguf_bytes(2_500_000_000),
            2_500_000_000,
            Path::new("test-model.gguf"),
        )
        .unwrap();
        let cpu_only_machine = MachineFacts {
            ram_total_mb: Some(32_768),
            ram_available_mb: Some(24_000),
            unified_memory: false,
            physical_cores: Some(8),
            gpu: None,
        };
        let summary = assess_model_fit(&info, &cpu_only_machine, KvCacheType::Q8_0);
        assert_eq!(summary.badge, "Runs on CPU");
        assert_eq!(summary.recommended_context, 8_192);
    }
}
