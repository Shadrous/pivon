//! Score the deterministic routing rules on the held-out decision set.
//!
//! ```text
//! cargo run -p pivon-core --example decision_report
//! ```
//! For each row of `rust/evals/decisions.toml` without a previous reply:
//! is the tool it needs offered (router recall), is a no-tool message given
//! no tools, and does the route class match? Reported per language. The
//! Auto thinking column is scored by `auto_thinking_build`.

use pivon_core::engine::ChatMessage;
use pivon_core::routing::route_tools;
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct File {
    row: Vec<Row>,
}

#[derive(Deserialize)]
struct Row {
    lang: String,
    text: String,
    needs: String,
    class: String,
    previous: Option<String>,
}

fn main() -> anyhow::Result<()> {
    if let Ok(dir) = std::env::var("PIVON_ONNX_EMBEDDER_DIR") {
        let embedder = pivon_core::minilm::shared_embedder_at(std::path::Path::new(&dir))?;
        pivon_core::minilm::set_active_embedder(Some(embedder));
        println!("using unified in-process ONNX MiniLM semantic router from {dir}");
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../evals/decisions.toml");
    let file: File = toml::from_str(&std::fs::read_to_string(path)?)?;
    let tools: Vec<String> = pivon_tools::default_native_tools()
        .iter()
        .map(|tool| tool.name().to_string())
        .chain(["memory".to_string()])
        .collect();
    // (recall hits, recall rows, class hits, class rows)
    let mut scores: BTreeMap<String, [usize; 4]> = BTreeMap::new();
    for row in file.row.iter().filter(|row| row.previous.is_none()) {
        let route = route_tools(&[ChatMessage::user(row.text.clone())], &tools);
        let score = scores.entry(row.lang.clone()).or_default();
        if row.needs != "none_required" {
            let ok = if row.needs == "none" {
                route.tools.is_empty()
            } else {
                route.allows(&row.needs)
            };
            score[0] += usize::from(ok);
            score[1] += 1;
            if !ok {
                println!(
                    "  recall miss [{}] needs {}: {}",
                    row.lang, row.needs, row.text
                );
            }
        }
        let class_ok = route.class() == row.class;
        score[2] += usize::from(class_ok);
        score[3] += 1;
        if !class_ok {
            println!(
                "  class miss [{}] want {} got {}: {}",
                row.lang,
                row.class,
                route.class(),
                row.text
            );
        }
    }
    for (lang, [hits, rows, class_hits, class_rows]) in scores {
        println!("{lang}: router recall {hits}/{rows}, route class {class_hits}/{class_rows}");
    }
    Ok(())
}
