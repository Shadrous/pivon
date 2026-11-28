//! Build the Auto thinking model.
//!
//! ```text
//! cargo run --release -p pivon-core --example auto_thinking_build -- \
//!   --source ~/Projects/local-model-storage/embedding/static-similarity-mrl-multilingual-v1 \
//!   --out ~/Projects/local-model-storage/auto-thinking
//! ```
//! 1. Converts the sentence-transformers StaticEmbedding (1,024 float32
//!    dimensions) to the first 256 dimensions in int8 (`vocab.txt`,
//!    `embeddings.bin`). `--skip-convert` reuses an earlier conversion.
//! 2. Trains the softmax head on `rust/evals/auto_thinking_train.toml`,
//!    picks the two decision thresholds by 5-fold cross-validation against a
//!    cost table (skipping thinking on a question that needed it costs most),
//!    and writes `rust/config/auto_thinking_head.json`, the head that ships
//!    with the app (the app converts the embedding itself on install).
//! 3. Reports cross-validated and held-out accuracy (`rust/evals/decisions.toml`,
//!    never trained on) per language, and the time per message.

use anyhow::{bail, Context, Result};
use pivon_core::auto_thinking::{self as auto, Head, StaticEmbedding, CLASSES, DIMS, FEATURES};
use pivon_core::thinking::AutoThinking;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Deserialize)]
struct TrainFile {
    row: Vec<TrainRow>,
}

#[derive(Deserialize)]
struct TrainRow {
    #[allow(dead_code)]
    lang: String,
    text: String,
    label: String,
    previous: Option<String>,
}

#[derive(Deserialize)]
struct DecisionFile {
    row: Vec<DecisionRow>,
}

#[derive(Deserialize)]
struct DecisionRow {
    lang: String,
    text: String,
    thinking: String,
    previous: Option<String>,
}

fn class_index(label: &str) -> Result<usize> {
    Ok(match label {
        "off" => 0,
        "quick" => 1,
        "chosen" => 2,
        other => bail!("unknown label {other}"),
    })
}

fn decision_index(decision: AutoThinking) -> usize {
    CLASSES.iter().position(|c| *c == decision).unwrap()
}

/// Cost of deciding `got` when `want` was right. Skipping thinking that
/// was needed is worst; thinking more than needed only costs time.
const COST: [[f32; 3]; 3] = [
    // got: off, quick, chosen
    [0.0, 0.5, 1.5], // want off
    [2.0, 0.0, 1.0], // want quick
    [4.0, 3.0, 0.0], // want chosen
];

/// Softmax regression with L2, full-batch gradient descent.
fn train(xs: &[Vec<f32>], ys: &[usize], l2: f32, epochs: usize) -> Head {
    let feat_dim = xs.first().map(Vec::len).unwrap_or(FEATURES);
    let mut head = Head {
        version: 1,
        weights: vec![vec![0.0; feat_dim]; 3],
        bias: vec![0.0; 3],
        chosen_threshold: 0.4,
        off_threshold: 0.5,
        mean: Vec::new(),
    };
    // Class weights balance the labels.
    let mut counts = [0f32; 3];
    ys.iter().for_each(|y| counts[*y] += 1.0);
    let class_weight: Vec<f32> = counts
        .iter()
        .map(|c| xs.len() as f32 / (3.0 * c.max(1.0)))
        .collect();
    let lr = 0.5;
    for _ in 0..epochs {
        let mut grad_w = vec![vec![0f32; feat_dim]; 3];
        let mut grad_b = [0f32; 3];
        for (x, y) in xs.iter().zip(ys) {
            let p = head.probabilities(x);
            for k in 0..3 {
                let err = (p[k] - if k == *y { 1.0 } else { 0.0 }) * class_weight[*y];
                grad_b[k] += err;
                for (g, xi) in grad_w[k].iter_mut().zip(x) {
                    *g += err * xi;
                }
            }
        }
        let n = xs.len() as f32;
        for k in 0..3 {
            head.bias[k] -= lr * grad_b[k] / n;
            for (w, g) in head.weights[k].iter_mut().zip(&grad_w[k]) {
                *w -= lr * (g / n + l2 * *w);
            }
        }
    }
    head
}

fn cost_of(head: &Head, xs: &[Vec<f32>], ys: &[usize]) -> (f32, usize) {
    let mut cost = 0.0;
    let mut right = 0;
    for (x, y) in xs.iter().zip(ys) {
        let got = decision_index(head.decide(x));
        cost += COST[*y][got];
        right += usize::from(got == *y);
    }
    (cost, right)
}

const THRESHOLDS: [f32; 7] = [0.25, 0.3, 0.35, 0.4, 0.45, 0.5, 0.6];
const OFF_THRESHOLDS: [f32; 6] = [0.4, 0.5, 0.55, 0.6, 0.7, 0.8];

fn run_minilm_build(onnx_dir: &Path) -> Result<()> {
    let embedder = pivon_memory::OnnxMiniLmEmbedder::new(onnx_dir)?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../evals");
    let train_rows: TrainFile = toml::from_str(&std::fs::read_to_string(
        root.join("auto_thinking_train.toml"),
    )?)?;
    let ys: Vec<usize> = train_rows
        .row
        .iter()
        .map(|r| class_index(&r.label))
        .collect::<Result<_>>()?;

    // Embed all training texts in batches, then compute training-set mean for centering.
    let user_texts: Vec<&str> = train_rows.row.iter().map(|r| r.text.as_str()).collect();
    let raw_users = embedder.embed_texts_sync(&user_texts)?;
    let mut mean = vec![0.0_f32; auto::MINILM_DIMS];
    for v in &raw_users {
        for (m, &x) in mean.iter_mut().zip(v) {
            *m += x;
        }
    }
    let n = raw_users.len().max(1) as f32;
    for m in &mut mean {
        *m /= n;
    }

    let mut xs = Vec::with_capacity(train_rows.row.len());
    for (row, raw_u) in train_rows.row.iter().zip(&raw_users) {
        let u = auto::center_and_normalize(raw_u, &mean);
        let r = match row.previous.as_deref() {
            Some(prev) => Some(auto::center_and_normalize(
                &embedder.embed_text_sync(prev)?,
                &mean,
            )),
            None => None,
        };
        xs.push(auto::minilm_features_from_vectors(
            &u,
            r.as_deref(),
            &row.text,
            row.previous.as_deref(),
        ));
    }

    let folds = 5;
    let mut best = (f32::MAX, 0.0, 0.0, 0.0, 0usize);
    for l2 in [1e-4f32, 1e-3, 1e-2, 5e-2] {
        let mut fold_heads = Vec::new();
        for fold in 0..folds {
            let (train_x, train_y): (Vec<_>, Vec<_>) = xs
                .iter()
                .zip(&ys)
                .enumerate()
                .filter(|(i, _)| i % folds != fold)
                .map(|(_, (x, y))| (x.clone(), *y))
                .unzip();
            fold_heads.push(train(&train_x, &train_y, l2, 600));
        }
        for chosen_t in THRESHOLDS {
            for off_t in OFF_THRESHOLDS {
                let mut cost = 0.0;
                let mut right = 0;
                for (fold, head) in fold_heads.iter_mut().enumerate() {
                    head.chosen_threshold = chosen_t;
                    head.off_threshold = off_t;
                    let (test_x, test_y): (Vec<_>, Vec<_>) = xs
                        .iter()
                        .zip(&ys)
                        .enumerate()
                        .filter(|(i, _)| i % folds == fold)
                        .map(|(_, (x, y))| (x.clone(), *y))
                        .unzip();
                    let (c, r) = cost_of(head, &test_x, &test_y);
                    cost += c;
                    right += r;
                }
                if cost < best.0 {
                    best = (cost, l2, chosen_t, off_t, right);
                }
            }
        }
    }
    let (cv_cost, l2, chosen_t, off_t, cv_right) = best;
    println!(
        "MiniLM cross-validated: {cv_right}/{} right ({:.1}%), cost {cv_cost:.1}, l2 {l2}, chosen ≥ {chosen_t}, off ≥ {off_t}",
        ys.len(),
        100.0 * cv_right as f32 / ys.len() as f32
    );

    let mut head = train(&xs, &ys, l2, 600);
    head.chosen_threshold = chosen_t;
    head.off_threshold = off_t;
    head.mean = mean;

    let head_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/auto_thinking_minilm_head.json");
    std::fs::write(&head_path, serde_json::to_string(&head)?)?;
    println!("wrote {}", head_path.display());

    let decisions: DecisionFile =
        toml::from_str(&std::fs::read_to_string(root.join("decisions.toml"))?)?;
    let names = ["off", "quick", "chosen"];
    let mut by_lang: std::collections::BTreeMap<String, (usize, usize, f32)> = Default::default();
    let mut missed_thinking = 0;
    let started = Instant::now();
    for row in &decisions.row {
        let want = class_index(&row.thinking)?;
        let feats =
            auto::minilm_features(&embedder, &head.mean, &row.text, row.previous.as_deref())?;
        let got = decision_index(head.decide(&feats));
        let entry = by_lang.entry(row.lang.clone()).or_default();
        entry.0 += usize::from(got == want);
        entry.1 += 1;
        entry.2 += COST[want][got];
        if got < want {
            missed_thinking += 1;
        }
        if got != want {
            println!(
                "  held-out miss [{}] want {} got {}: {}",
                row.lang, names[want], names[got], row.text
            );
        }
    }
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    for (lang, (right, total, cost)) in &by_lang {
        println!(
            "MiniLM held-out {lang}: {right}/{total} right ({:.1}%), cost {cost:.1}",
            100.0 * *right as f32 / *total as f32
        );
    }
    println!(
        "MiniLM held-out: {missed_thinking} decisions thought less than needed ({:.2} ms/row)",
        elapsed_ms / decisions.row.len().max(1) as f64
    );
    Ok(())
}

fn main() -> Result<()> {
    let mut source = None;
    let mut out = None;
    let mut onnx_minilm = None;
    let mut skip_convert = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--source" => source = args.next().map(PathBuf::from),
            "--out" => out = args.next().map(PathBuf::from),
            "--onnx-minilm" => onnx_minilm = args.next().map(PathBuf::from),
            "--skip-convert" => skip_convert = true,
            other => bail!("unknown argument {other}"),
        }
    }
    if let Some(dir) = onnx_minilm {
        return run_minilm_build(&dir);
    }
    let out = out.context("--out is required")?;
    if !skip_convert {
        let count = auto::convert_source(&source.context("--source is required")?, &out)?;
        println!("converted {count} tokens × {DIMS} dims");
    }
    let embedding = StaticEmbedding::load(&out)?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../evals");
    let train_rows: TrainFile = toml::from_str(&std::fs::read_to_string(
        root.join("auto_thinking_train.toml"),
    )?)?;
    let xs: Vec<Vec<f32>> = train_rows
        .row
        .iter()
        .map(|r| auto::features(&embedding, &r.text, r.previous.as_deref()))
        .collect();
    let ys: Vec<usize> = train_rows
        .row
        .iter()
        .map(|r| class_index(&r.label))
        .collect::<Result<_>>()?;

    // Pick L2 and thresholds by 5-fold cross-validation on the cost table.
    let folds = 5;
    let mut best = (f32::MAX, 0.0, 0.0, 0.0, 0usize);
    for l2 in [1e-4f32, 1e-3, 1e-2] {
        let mut fold_heads = Vec::new();
        for fold in 0..folds {
            let (train_x, train_y): (Vec<_>, Vec<_>) = xs
                .iter()
                .zip(&ys)
                .enumerate()
                .filter(|(i, _)| i % folds != fold)
                .map(|(_, (x, y))| (x.clone(), *y))
                .unzip();
            fold_heads.push(train(&train_x, &train_y, l2, 600));
        }
        for chosen_t in THRESHOLDS {
            for off_t in OFF_THRESHOLDS {
                let mut cost = 0.0;
                let mut right = 0;
                for (fold, head) in fold_heads.iter_mut().enumerate() {
                    head.chosen_threshold = chosen_t;
                    head.off_threshold = off_t;
                    let (test_x, test_y): (Vec<_>, Vec<_>) = xs
                        .iter()
                        .zip(&ys)
                        .enumerate()
                        .filter(|(i, _)| i % folds == fold)
                        .map(|(_, (x, y))| (x.clone(), *y))
                        .unzip();
                    let (c, r) = cost_of(head, &test_x, &test_y);
                    cost += c;
                    right += r;
                }
                if cost < best.0 {
                    best = (cost, l2, chosen_t, off_t, right);
                }
            }
        }
    }
    let (cv_cost, l2, chosen_t, off_t, cv_right) = best;
    println!(
        "cross-validated: {cv_right}/{} right ({:.0}%), cost {cv_cost:.1}, l2 {l2}, chosen ≥ {chosen_t}, off ≥ {off_t}",
        ys.len(),
        100.0 * cv_right as f32 / ys.len() as f32
    );

    let mut head = train(&xs, &ys, l2, 600);
    head.chosen_threshold = chosen_t;
    head.off_threshold = off_t;
    let head_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/auto_thinking_head.json");
    std::fs::write(&head_path, serde_json::to_string(&head)?)?;
    // A folder head would override the bundled one; keep only the bundled one.
    let _ = std::fs::remove_file(out.join("head.json"));
    let (_, train_right) = cost_of(&head, &xs, &ys);
    println!("training set: {train_right}/{} right", ys.len());

    // Held-out check.
    let decisions: DecisionFile =
        toml::from_str(&std::fs::read_to_string(root.join("decisions.toml"))?)?;
    let names = ["off", "quick", "chosen"];
    let mut by_lang: std::collections::BTreeMap<String, (usize, usize, f32)> = Default::default();
    let mut missed_thinking = 0;
    for row in &decisions.row {
        let want = class_index(&row.thinking)?;
        let got = decision_index(head.decide(&auto::features(
            &embedding,
            &row.text,
            row.previous.as_deref(),
        )));
        let entry = by_lang.entry(row.lang.clone()).or_default();
        entry.0 += usize::from(got == want);
        entry.1 += 1;
        entry.2 += COST[want][got];
        if got < want {
            missed_thinking += 1;
        }
        if got != want {
            println!(
                "  held-out miss [{}] want {} got {}: {}{}",
                row.lang,
                names[want],
                names[got],
                row.text,
                if row.previous.is_some() {
                    "  (after a reply)"
                } else {
                    ""
                }
            );
        }
    }
    for (lang, (right, total, cost)) in &by_lang {
        println!(
            "held-out {lang}: {right}/{total} right ({:.0}%), cost {cost:.1}",
            100.0 * *right as f32 / *total as f32
        );
    }
    println!("held-out: {missed_thinking} decisions thought less than needed");

    let started = Instant::now();
    let samples = 1000;
    for i in 0..samples {
        let row = &decisions.row[i % decisions.row.len()];
        let _ = head.decide(&auto::features(
            &embedding,
            &row.text,
            row.previous.as_deref(),
        ));
    }
    println!(
        "time per decision: {:.3} ms",
        started.elapsed().as_secs_f64() * 1000.0 / samples as f64
    );
    Ok(())
}
