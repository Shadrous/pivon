use anyhow::Result;
use piertanova_core::config::PiertanovaConfig;
use piertanova_memory::SessionTreeNode;
use std::io::{self, Write};
use std::path::PathBuf;

pub(crate) fn print_session_tree(nodes: &[SessionTreeNode], indent: &str) {
    for (i, node) in nodes.iter().enumerate() {
        let is_last = i == nodes.len() - 1;
        let branch_sym = if is_last { "└── " } else { "├── " };
        let next_indent = if is_last { "    " } else { "│   " };

        let preview = node.message.content.as_deref().unwrap_or("[tool/call]");
        let first_line = preview.lines().next().unwrap_or("").trim();
        let short_preview = if first_line.len() > 40 {
            format!("{}...", &first_line[..37])
        } else {
            first_line.to_string()
        };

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

/// Truncate a string to fit a display width, adding "..." if needed.
pub(crate) fn truncate_str(s: &str, max_len: usize) -> String {
    if s.len() <= max_len {
        s.to_string()
    } else {
        format!("{}...", &s[..max_len.saturating_sub(3)])
    }
}

pub(crate) fn fastrand_val() -> u32 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos();
    now ^ 0x5deece66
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

pub(crate) fn save_cli_config(path: &std::path::Path, config: &PiertanovaConfig) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let serialized = toml::to_string_pretty(config)?;
    std::fs::write(path, serialized)?;
    Ok(())
}

pub(crate) fn validate_cli_setup_paths(config: &PiertanovaConfig) -> Result<()> {
    use piertanova_core::engines::{EngineCompatibilityError, EngineKind, ModelRole};
    match config.engine.kind {
        EngineKind::LlamaCpp => {
            // A present model in the wrong format is the actionable problem,
            // whatever else is missing.
            let model_path = config.resolve_model_path();
            if model_path.exists() {
                if let Some(issue) = piertanova_core::engines::check_model(
                    ModelRole::Chat,
                    EngineKind::LlamaCpp,
                    config.engine.embedding_kind,
                    &model_path,
                ) {
                    return Err(anyhow::Error::new(EngineCompatibilityError(issue)));
                }
            }
        }
        EngineKind::OpenaiCompatible => return Ok(()),
        EngineKind::Omlx => {
            if piertanova_core::engines::find_omlx_executable(
                config.engine.omlx_executable.as_deref(),
            )
            .is_none()
            {
                anyhow::bail!(
                    "The selected engine oMLX is not installed. Install it with `brew install jundot/omlx/omlx` (or set `engine.omlx_executable`), or choose another engine."
                );
            }
            if let Some(issue) = piertanova_core::engines::check_model(
                ModelRole::Chat,
                config.engine.kind,
                config.engine.embedding_kind,
                &config.resolve_model_path(),
            ) {
                return Err(anyhow::Error::new(EngineCompatibilityError(issue)));
            }
            return Ok(());
        }
    }
    let runtime_path = config.resolve_server_path();
    if !runtime_path.is_file() {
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

pub(crate) fn optional_cli_setup_warnings(config: &PiertanovaConfig) -> Vec<String> {
    use piertanova_core::engines::{check_embedding_sharing, check_model, EngineKind, ModelRole};
    let mut warnings = Vec::new();
    let embedding_path = config.resolve_embedding_model_path();
    if config.engine.embedding_kind != EngineKind::LlamaCpp {
        let issue = check_model(
            ModelRole::Embedding,
            config.engine.embedding_kind,
            config.engine.kind,
            &embedding_path,
        )
        .or_else(|| {
            check_embedding_sharing(
                &config.engine,
                &config.resolve_model_path(),
                &embedding_path,
            )
        });
        if let Some(issue) = issue {
            warnings.push(format!(
                "RAG is unavailable: {issue} Local chat remains available."
            ));
        }
    } else if !embedding_path.is_file() {
        warnings.push(format!(
            "RAG is unavailable because the optional CPU embedding model is missing at '{}'. Set the full embedding model path in Setup; model files: https://huggingface.co/ggml-org/embeddinggemma-2-GGUF. Local chat remains available.",
            embedding_path.display()
        ));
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

type LiveVramSnapshot = (u64, u64, u64, Option<u64>, Option<u64>, Option<u32>);

pub(crate) fn live_vram_snapshot() -> Result<LiveVramSnapshot> {
    let nvml = nvml_wrapper::Nvml::init()
        .map_err(|error| anyhow::anyhow!("NVML initialization failed: {}", error))?;
    let device = nvml
        .device_by_index(0)
        .map_err(|error| anyhow::anyhow!("GPU 0 is unavailable: {}", error))?;
    let memory = device
        .memory_info()
        .map_err(|error| anyhow::anyhow!("GPU memory query failed: {}", error))?;
    let total = memory.total / (1024 * 1024);
    let used = memory.used / (1024 * 1024);
    let free = memory.free / (1024 * 1024);
    let llama = piertanova_core::ProcessRegistry::global()
        .get_server_process()
        .try_lock()
        .ok()
        .and_then(|process| process.as_ref().and_then(|server| server.pid()))
        .and_then(|pid| {
            device
                .running_compute_processes()
                .ok()
                .into_iter()
                .flatten()
                .chain(
                    device
                        .running_graphics_processes()
                        .ok()
                        .into_iter()
                        .flatten(),
                )
                .find(|process| process.pid == pid)
                .and_then(|process| match process.used_gpu_memory {
                    nvml_wrapper::enums::device::UsedGpuMemory::Used(bytes) => {
                        Some(bytes / (1024 * 1024))
                    }
                    nvml_wrapper::enums::device::UsedGpuMemory::Unavailable => None,
                })
        });
    let external = llama.map(|own| used.saturating_sub(own));
    let utilization = device.utilization_rates().ok().map(|rates| rates.gpu);
    Ok((total, used, free, llama, external, utilization))
}

pub(crate) fn cli_autostart_enabled() -> bool {
    piertanova_core::windows::is_autostart_enabled()
}

pub(crate) fn cli_autostart_minimized() -> bool {
    piertanova_core::windows::is_start_minimized_enabled()
}

pub(crate) fn set_cli_autostart(enabled: bool, minimized: bool) -> Result<()> {
    piertanova_core::windows::set_autostart_registry(enabled, minimized)
}
