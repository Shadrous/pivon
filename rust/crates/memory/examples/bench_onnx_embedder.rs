//! Benchmark the in-process ONNX MiniLM embedder: RSS memory footprint,
//! latency, and English/Turkish cross-lingual cosine similarity.
//!
//! ```text
//! cargo run --release --manifest-path rust/Cargo.toml -p pivon-memory --example bench_onnx_embedder -- \
//!   ~/Projects/local-model-storage/embedding/paraphrase-multilingual-MiniLM-L12-v2-onnx
//! ```

use anyhow::{Context, Result};
use pivon_memory::OnnxMiniLmEmbedder;
use std::path::PathBuf;
use std::time::Instant;

fn current_phys_footprint_mib() -> Option<f64> {
    #[cfg(target_os = "macos")]
    {
        let mut info: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            libc::proc_pid_rusage(
                std::process::id() as i32,
                libc::RUSAGE_INFO_V4,
                (&mut info as *mut libc::rusage_info_v4).cast::<libc::rusage_info_t>(),
            )
        };
        if rc == 0 {
            return Some(info.ri_phys_footprint as f64 / (1024.0 * 1024.0));
        }
    }
    None
}

fn current_rss_mib() -> Option<f64> {
    let pid = std::process::id().to_string();
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid])
        .output()
        .ok()?;
    let kb: f64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
    Some(kb / 1024.0)
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn main() -> Result<()> {
    let dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .context("pass path to ONNX MiniLM directory")?;

    println!(
        "RSS before init: {:.1} MiB",
        current_rss_mib().unwrap_or(0.0)
    );
    let embedder = OnnxMiniLmEmbedder::new(&dir)?;
    println!(
        "RSS after lazy new(): {:.1} MiB",
        current_rss_mib().unwrap_or(0.0)
    );

    let t0 = Instant::now();
    let v_en = embedder.embed_text_sync("Remind me in 20 minutes to check the oven")?;
    let cold_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "Cold load + first embed: {:.1} ms (dim={}), RSS: {:.1} MiB, phys_footprint: {:.1} MiB",
        cold_ms,
        v_en.len(),
        current_rss_mib().unwrap_or(0.0),
        current_phys_footprint_mib().unwrap_or(0.0)
    );

    let v_tr = embedder.embed_text_sync("20 dakika sonra fırını kontrol etmemi hatırlat")?;
    let v_unrelated = embedder.embed_text_sync("What is the capital of France?")?;
    println!(
        "Cosine(EN reminder, TR reminder) = {:.3} | Cosine(EN reminder, France) = {:.3}",
        dot(&v_en, &v_tr),
        dot(&v_en, &v_unrelated)
    );

    let samples = [
        "ping me in 20 minutes",
        "yarın saat 9'da haber ver",
        "Diskimde ne kadar boş yer kaldı?",
        "Compare SQLite and DuckDB for local analytics",
        "Bu Rust kodundaki lifetime hatasını açıkla",
        "hi",
        "merhaba",
        "Run git status in this repo",
    ];
    let t1 = Instant::now();
    let iters = 5;
    for _ in 0..iters {
        for s in &samples {
            let _ = embedder.embed_text_sync(s)?;
        }
    }
    let avg_ms = t1.elapsed().as_secs_f64() * 1000.0 / (iters * samples.len()) as f64;
    println!(
        "Steady-state single-query avg: {:.2} ms | RSS after {} queries: {:.1} MiB | phys_footprint: {:.1} MiB",
        avg_ms,
        iters * samples.len(),
        current_rss_mib().unwrap_or(0.0),
        current_phys_footprint_mib().unwrap_or(0.0)
    );

    embedder.unload();
    println!(
        "After unload(): RSS: {:.1} MiB | phys_footprint: {:.1} MiB",
        current_rss_mib().unwrap_or(0.0),
        current_phys_footprint_mib().unwrap_or(0.0)
    );
    Ok(())
}
