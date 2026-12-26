//! Provision a user's profile before starting chat or any managed service.

use anyhow::{bail, Context, Result};
use pivon_api::{engine_setup, setup};
use pivon_core::engines::EngineKind;
use std::path::Path;
use std::time::Duration;

pub(crate) const HELP: &str = "Usage: pivon setup <command>

  status                       Check chat and optional dependencies
  engines                      List engines and supported install commands
  models                       List curated model IDs and download sizes
  install-engine <id> --yes    Run the engine's listed install commands
  install-model <id>           Download, verify and select a curated model
  use-runtime <path>           Select an existing llama-server executable
  use-model <path>             Select an existing model for the current engine
  use-embedding <folder>       Select an existing MiniLM ONNX folder

Run setup as the user who will run Pivon. Setup uses the default profile.";

fn engine_id(kind: EngineKind) -> &'static str {
    match kind {
        EngineKind::LlamaCpp => "llama_cpp",
        EngineKind::BonsaiLlama => "bonsai_llama",
        EngineKind::Omlx => "omlx",
        EngineKind::Strata => "strata",
        EngineKind::OpenaiCompatible => "openai_compatible",
    }
}

pub(crate) async fn run(args: &[String]) -> Result<()> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] | ["--help" | "-h" | "help"] => println!("{HELP}"),
        ["status"] => {
            let status = setup::get_setup_status().await?;
            println!(
                "Chat setup: {}",
                if status.local_chat_ready {
                    "ready"
                } else {
                    "incomplete"
                }
            );
            for dependency in [
                status.inference_runtime,
                status.inference_model,
                status.local_memory_model,
                status.searxng,
            ] {
                let optional = if dependency.optional {
                    " (optional)"
                } else {
                    ""
                };
                println!("  {}{optional}: {:?}", dependency.label, dependency.state);
            }
        }
        ["engines"] => {
            for engine in engine_setup::get_engine_setup()?.options {
                println!("{} — {}", engine_id(engine.kind), engine.display_name);
                if let Some(install) = engine.install {
                    if let Some(detail) = install.prerequisite_detail {
                        println!("  {detail}");
                    }
                    for command in install.commands {
                        println!("  {command}");
                    }
                }
            }
        }
        ["models"] => {
            for model in setup::list_model_presets()? {
                println!(
                    "{} — {} [{}; {:.2} GB]{}{}",
                    model.id,
                    model.label,
                    engine_id(model.engine),
                    model.expected_bytes as f64 / 1_000_000_000.0,
                    if model.tier == setup::ModelTier::Recommended {
                        " (recommended for this computer)"
                    } else {
                        ""
                    },
                    if model.selected { " (selected)" } else { "" },
                );
            }
        }
        ["install-model", id] => install_model(id).await?,
        ["install-engine", id, "--yes"] => install_engine(id).await?,
        ["use-runtime", path] => {
            let path = Path::new(path)
                .canonicalize()
                .context("Could not open runtime path")?;
            anyhow::ensure!(path.is_file(), "Choose a llama-server executable file");
            anyhow::ensure!(
                engine_setup::get_engine_setup()?
                    .selection
                    .kind
                    .is_llama_server(),
                "The selected engine does not use llama-server"
            );
            setup::save_inference_runtime_path(path_arg(&path)?).await?;
            println!("Selected runtime: {}", path.display());
        }
        ["use-model", path] | ["use-embedding", path] => {
            let path = Path::new(path)
                .canonicalize()
                .context("Could not open model path")?;
            let mut selection = engine_setup::get_engine_setup()?.selection;
            if args[0] == "use-model" {
                anyhow::ensure!(
                    selection.kind.is_managed(),
                    "The external server manages its own model selection"
                );
                selection.chat_model_path = path_arg(&path)?;
            } else {
                anyhow::ensure!(
                    pivon_memory::is_valid_onnx_embedder_dir(&path),
                    "Choose a valid MiniLM ONNX folder"
                );
                selection.embedding_model_path = path_arg(&path)?;
            }
            let result = engine_setup::save_engine_selection(selection).await?;
            if !result.saved {
                let reasons = result
                    .issues
                    .into_iter()
                    .map(|issue| issue.reason)
                    .collect::<Vec<_>>();
                bail!("{}", reasons.join("\n"));
            }
            println!("Selected model: {}", path.display());
        }
        ["install-engine", _] => {
            bail!("Review `pivon setup engines`, then pass --yes to consent.")
        }
        _ => bail!("Invalid setup command. Run `pivon setup --help` for usage."),
    }
    Ok(())
}

fn path_arg(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_owned)
        .context("Pivon setup requires a UTF-8 path")
}

async fn install_model(id: &str) -> Result<()> {
    use setup::ModelDownloadPhase::*;
    let started = setup::start_model_download(id)?;
    let mut previous = None;
    let mut interrupt = std::pin::pin!(tokio::signal::ctrl_c());
    let mut canceled = false;
    loop {
        let status = setup::get_model_download_status(started.operation_id)?;
        match status.phase {
            Completed => {
                println!("Selected {}.", status.label);
                return Ok(());
            }
            Canceled | Failed => bail!(
                "{}",
                status.detail.as_deref().unwrap_or("Model download stopped")
            ),
            phase if previous != Some(phase) => {
                println!("{}: {phase:?}", status.label);
                previous = Some(phase);
            }
            _ => {}
        }
        tokio::select! {
            signal = &mut interrupt, if !canceled => {
                if signal.is_ok() {
                    setup::cancel_model_download(started.operation_id)?;
                }
                canceled = true;
            }
            _ = tokio::time::sleep(Duration::from_millis(400)) => {}
        }
    }
}

async fn install_engine(id: &str) -> Result<()> {
    use engine_setup::EngineInstallPhase::*;
    let option = engine_setup::get_engine_setup()?
        .options
        .into_iter()
        .find(|option| engine_id(option.kind) == id)
        .context("Unknown engine ID")?;
    if option.installed == Some(true) {
        println!("{} is already installed.", option.display_name);
        return Ok(());
    }
    let install = option
        .install
        .context("Pivon provides no automatic installer for this engine")?;
    for command in install.commands {
        println!("  {command}");
    }
    let started = engine_setup::start_engine_install(option.kind)?;
    let mut interrupt = std::pin::pin!(tokio::signal::ctrl_c());
    let mut canceled = false;
    loop {
        let status = engine_setup::get_engine_install_status(started.operation_id)?;
        match status.phase {
            Running => {}
            Completed => {
                println!("Installed {}.", option.display_name);
                return Ok(());
            }
            Cancelled | Failed => bail!(
                "{}",
                status
                    .error
                    .as_deref()
                    .unwrap_or("Engine installation stopped")
            ),
        }
        tokio::select! {
            signal = &mut interrupt, if !canceled => {
                if signal.is_ok() {
                    engine_setup::cancel_engine_install(started.operation_id)?;
                }
                canceled = true;
            }
            _ = tokio::time::sleep(Duration::from_millis(400)) => {}
        }
    }
}
