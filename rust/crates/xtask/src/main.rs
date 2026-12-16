mod download;
mod jsonl;
mod llama;
mod locks;
mod searxng;

#[cfg(test)]
mod tests;

use anyhow::{bail, Context, Result};
use llama::{prepare_llama, LlamaOptions};
use searxng::{prepare_searxng, SearxngOptions};
use std::path::{Path, PathBuf};

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first().map(String::as_str) else {
        print_usage();
        return Ok(());
    };

    if command == "jsonl" {
        return jsonl::run(&args[1..]).await;
    }
    let repo_root = find_repo_root()?;
    match command {
        "prepare-runtimes" => run_prepare_runtimes(&repo_root, &args[1..]).await,
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(())
        }
        other => {
            print_usage();
            bail!("unknown xtask subcommand: {other}");
        }
    }
}

async fn run_prepare_runtimes(repo_root: &Path, args: &[String]) -> Result<()> {
    let mut llama_only = false;
    let mut searxng_only = false;
    let mut force = false;
    let mut cpu_fallback = false;
    let mut profile = "debug".to_string();
    let mut output: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--llama-only" => llama_only = true,
            "--searxng-only" => searxng_only = true,
            "--force" => force = true,
            "--cpu-fallback" => cpu_fallback = true,
            "--stage-debug" => profile = "debug".to_string(),
            "--release" => profile = "release".to_string(),
            "--profile" => {
                i += 1;
                let value = args
                    .get(i)
                    .context("--profile requires a value (debug or release)")?;
                if value != "debug" && value != "release" {
                    bail!("--profile must be 'debug' or 'release', got '{value}'");
                }
                profile = value.clone();
            }
            "--output" => {
                i += 1;
                let value = args.get(i).context("--output requires a directory path")?;
                output = Some(PathBuf::from(value));
            }
            "-h" | "--help" => {
                print_usage();
                return Ok(());
            }
            unknown => bail!("unknown flag for prepare-runtimes: {unknown}"),
        }
        i += 1;
    }

    if llama_only && searxng_only {
        bail!("--llama-only and --searxng-only cannot be combined");
    }

    if !searxng_only {
        prepare_llama(
            repo_root,
            &LlamaOptions {
                force,
                cpu_fallback,
            },
        )
        .await?;
    }

    if !llama_only {
        prepare_searxng(
            repo_root,
            &SearxngOptions {
                force,
                profile,
                output,
            },
        )
        .await?;
    }

    Ok(())
}

fn find_repo_root() -> Result<PathBuf> {
    // CARGO_MANIFEST_DIR is <repo>/rust/crates/xtask
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .context("could not resolve repository root from CARGO_MANIFEST_DIR")?;
    if !root.join("scripts").is_dir() {
        bail!(
            "resolved repo root {} does not contain scripts/",
            root.display()
        );
    }
    Ok(root.to_path_buf())
}

fn print_usage() {
    println!(
        "Usage: cargo xtask <command> [options]\n\n\
         Commands:\n\
           prepare-runtimes   Download/verify pinned llama.cpp and build relocatable SearXNG\n\
           jsonl --config <f> Eval chat over the normal Send path, one JSON prompt per line\n\n\
         Options for prepare-runtimes:\n\
           --llama-only       Prepare only llama.cpp\n\
           --searxng-only     Prepare only SearXNG\n\
           --force            Rebuild/re-download even if pinned runtime is already present\n\
           --cpu-fallback     Use CPU llama.cpp asset on Linux when Vulkan is unavailable\n\
           --profile <name>   Stage SearXNG for 'debug' (default) or 'release'\n\
           --release          Shorthand for --profile release\n\
           --output <dir>     Stage SearXNG into a custom output directory"
    );
}
