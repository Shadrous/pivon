use anyhow::Result;
use pivon_core::config::PivonConfig;
use pivon_memory::SessionTreeNode;
use std::io::{self, Write};
use std::path::PathBuf;

pub(crate) fn print_session_tree(nodes: &[SessionTreeNode], indent: &str) {
    for (i, node) in nodes.iter().enumerate() {
        let is_last = i == nodes.len() - 1;
        let branch_sym = if is_last { "└── " } else { "├── " };
        let next_indent = if is_last { "    " } else { "│   " };

        let preview = node.message.content.as_deref().unwrap_or("[tool/call]");
        let first_line = preview.lines().next().unwrap_or("").trim();
        let short_preview = truncate_str(first_line, 40);

        let role_color = match node.message.role.as_str() {
            "user" => "\x1b[36m",
            "assistant" => "\x1b[32m",
            "tool" => "\x1b[33m",
            _ => "\x1b[37m",
        };

        println!(
            "{}{}[{}] {}{:<9}\x1b[0m: \"{}\"",
            indent, branch_sym, node.message.id, role_color, node.message.role, short_preview
        );

        if !node.children.is_empty() {
            print_session_tree(&node.children, &format!("{}{}", indent, next_indent));
        }
    }
}

/// Truncate a string to fit a display width (in Unicode scalar values), adding "..." if needed.
pub(crate) fn truncate_str(s: &str, max_len: usize) -> String {
    if s.chars().count() <= max_len {
        s.to_string()
    } else {
        let take = max_len.saturating_sub(3);
        let prefix: String = s.chars().take(take).collect();
        format!("{prefix}...")
    }
}

pub(crate) fn list_model_files(model_dir: &std::path::Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(model_dir) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("gguf")
        })
        .filter_map(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .map(str::to_owned)
        })
        .collect()
}

pub(crate) fn confirm_destructive_action(action: &str) -> bool {
    println!("⚠️  This will {}.", action);
    print!("Type DELETE to continue: ");
    let _ = io::stdout().flush();
    let mut confirmation = String::new();
    io::stdin()
        .read_line(&mut confirmation)
        .map(|_| confirmation.trim() == "DELETE")
        .unwrap_or(false)
}

pub(crate) fn save_cli_config(path: &std::path::Path, config: &PivonConfig) -> Result<()> {
    // Same rules and same-directory atomic writer as the API save path,
    // applied to the caller's explicit path with no running engine
    // involved. Invalid values are rejected before anything is written.
    config.validate_offline_endpoints()?;
    config.save_atomically(path)
}

pub(crate) fn validate_cli_setup_paths(config: &PivonConfig) -> Result<()> {
    use pivon_core::engines::{EngineCompatibilityError, EngineKind, ModelRole};
    match config.engine.kind {
        EngineKind::LlamaCpp | EngineKind::BonsaiLlama => {
            // A present model in the wrong format is the actionable problem,
            // whatever else is missing.
            let model_path = config.resolve_model_path();
            if model_path.exists() {
                if let Some(issue) = pivon_core::engines::check_model(
                    ModelRole::Chat,
                    config.engine.kind,
                    EngineKind::LlamaCpp,
                    &model_path,
                ) {
                    return Err(anyhow::Error::new(EngineCompatibilityError(issue)));
                }
            }
        }
        EngineKind::OpenaiCompatible => return Ok(()),
        EngineKind::Omlx => {
            if pivon_core::engines::find_omlx_executable(config.engine.omlx_executable.as_deref())
                .is_none()
            {
                anyhow::bail!(
                    "The selected engine oMLX is not installed. Install it with `brew install jundot/omlx/omlx` (or set `engine.omlx_executable`), or choose another engine."
                );
            }
            if let Some(issue) = pivon_core::engines::check_model(
                ModelRole::Chat,
                config.engine.kind,
                EngineKind::LlamaCpp,
                &config.resolve_model_path(),
            ) {
                return Err(anyhow::Error::new(EngineCompatibilityError(issue)));
            }
            return Ok(());
        }
    }
    let runtime_path = config.resolve_active_llama_server_path();
    if !runtime_path.is_file() {
        if config.engine.kind == EngineKind::BonsaiLlama {
            anyhow::bail!(
                "Required Bonsai llama-server executable is missing at '{}'. Install Bonsai llama.cpp in Setup/Settings or from https://github.com/PrismML-Eng/llama.cpp/releases, or set `engine.bonsai_server_path`.",
                runtime_path.display()
            );
        }
        anyhow::bail!(
            "Required llama-server executable is missing at '{}'. Install the Windows build from https://github.com/ggml-org/llama.cpp/releases, then set the full `server_path` in the config or Setup.",
            runtime_path.display()
        );
    }

    let model_path = config.resolve_model_path();
    let mut model = std::fs::File::open(&model_path).map_err(|error| {
        anyhow::anyhow!(
            "Required inference model is missing or unreadable at '{}': {error}. Select a full GGUF file path in Setup (stored in `model_path` and `model_file`) or obtain a supported model from https://huggingface.co/unsloth/Qwen3.5-4B-GGUF.",
            model_path.display()
        )
    })?;
    let mut header = [0_u8; 4];
    use std::io::Read;
    model.read_exact(&mut header).map_err(|error| {
        anyhow::anyhow!(
            "Configured inference model '{}' does not contain a readable GGUF header: {error}. Select a valid `.gguf` model in Setup or obtain a supported model from https://huggingface.co/unsloth/Qwen3.5-4B-GGUF.",
            model_path.display()
        )
    })?;
    if &header != b"GGUF" {
        anyhow::bail!(
            "Configured inference model '{}' is not a GGUF file. Select a valid `.gguf` model in Setup or obtain a supported model from https://huggingface.co/unsloth/Qwen3.5-4B-GGUF.",
            model_path.display()
        );
    }
    Ok(())
}

pub(crate) fn optional_cli_setup_warnings(config: &PivonConfig) -> Vec<String> {
    let mut warnings = Vec::new();
    if matches!(
        pivon_core::runtime::resolve_embedding_backend(config),
        pivon_core::runtime::EmbeddingBackendSelection::Missing
    ) {
        warnings.push(
            "RAG is unavailable because the optional ONNX MiniLM embedding model is missing. Download it in Setup. Local chat remains available."
                .to_string(),
        );
    }
    if !config.internet_enabled {
        warnings.push(
            "Offline mode is enabled; search and network MCP services may be unavailable. Local chat remains available."
                .to_string(),
        );
    }
    warnings
}

pub(crate) fn cli_config_path(
    args: &[String],
    initialize_default: impl FnOnce() -> Result<PathBuf>,
) -> Result<(PathBuf, bool)> {
    let mut explicit = None;
    let mut index = 1;
    while index < args.len() {
        if args[index] == "--config" || args[index] == "-c" {
            let path = args.get(index + 1).ok_or_else(|| {
                anyhow::anyhow!("{} requires a configuration file path", args[index])
            })?;
            explicit = Some(PathBuf::from(path));
            index += 2;
        } else {
            index += 1;
        }
    }

    if let Some(path) = explicit {
        Ok((path, true))
    } else {
        initialize_default().map(|path| (path, false))
    }
}

pub(crate) fn live_vram_snapshot() -> Result<pivon_core::hardware::VramSnapshot> {
    let server_pid = pivon_core::ProcessRegistry::global()
        .get_server_process()
        .try_lock()
        .ok()
        .and_then(|process| process.as_ref().and_then(|server| server.pid()));
    pivon_core::hardware::poll_gpu_vram_snapshot(server_pid)
}

pub(crate) fn cli_autostart_enabled() -> bool {
    pivon_api::system::is_autostart_enabled()
}

pub(crate) fn cli_autostart_minimized() -> bool {
    pivon_core::windows::is_start_minimized_enabled()
}

pub(crate) fn set_cli_autostart(enabled: bool, minimized: bool) -> Result<()> {
    pivon_api::system::set_autostart(enabled, minimized)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_root(label: &str) -> std::path::PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "pivon-cli-save-{label}-{}-{nonce}",
            std::process::id()
        ))
    }

    #[test]
    fn cli_save_rejects_invalid_port_and_zero_tool_budget_without_touching_file() {
        let root = fixture_root("invalid");
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("settings.toml");
        std::fs::write(&path, b"previous cli profile\n").unwrap();

        let invalid_port = PivonConfig {
            server_port: 0,
            ..Default::default()
        };
        let error = save_cli_config(&path, &invalid_port).expect_err("port 0 must fail pre-write");
        assert!(format!("{error:#}").contains("server_port"), "{error:#}");
        assert_eq!(std::fs::read(&path).unwrap(), b"previous cli profile\n");

        let zero_budget = PivonConfig {
            max_tool_turns: 0,
            ..Default::default()
        };
        let error =
            save_cli_config(&path, &zero_budget).expect_err("zero tool budget must fail pre-write");
        assert!(format!("{error:#}").contains("max_tool_turns"), "{error:#}");
        assert_eq!(std::fs::read(&path).unwrap(), b"previous cli profile\n");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cli_save_atomically_replaces_reopens_and_failure_keeps_old_profile() {
        let root = fixture_root("atomic");
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("settings.toml");
        let original = b"previous cli profile bytes\n";
        std::fs::write(&path, original).unwrap();

        let custom = PivonConfig {
            model_file: "cli-atomic-model.gguf".to_string(),
            ..Default::default()
        };
        let tmp_path = path.with_file_name(format!(
            "settings.toml.tmp-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&tmp_path).unwrap();
        assert!(save_cli_config(&path, &custom).is_err());
        assert_eq!(
            std::fs::read(&path).unwrap(),
            original,
            "a failed CLI write must leave the old profile intact"
        );
        std::fs::remove_dir_all(&tmp_path).unwrap();

        save_cli_config(&path, &custom).expect("CLI save should replace atomically");
        assert!(!tmp_path.exists(), "no temporary file may be left behind");
        let reopened = PivonConfig::load(&path).expect("CLI loader must reopen the profile");
        assert_eq!(reopened.model_file, "cli-atomic-model.gguf");
        let reopened_default = PivonConfig::load_or_default(&path)
            .expect("CLI default loader must reopen the saved profile");
        assert_eq!(reopened_default.model_file, "cli-atomic-model.gguf");
        std::fs::remove_dir_all(root).unwrap();
    }
}
