use anyhow::Result;
use pivon_api::mcp::{
    install_mcp, list_catalog, set_mcp_enabled, uninstall_mcp, McpCatalogItem, McpTrustTier,
};
use pivon_api::ApiState;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CliMcpCommand {
    Help,
    List,
    Install(String),
    Enable(String),
    Disable(String),
    Remove(String),
}

pub(crate) fn parse_cli_mcp_command(args: &[String]) -> Result<Option<CliMcpCommand>> {
    let mut positional = Vec::new();
    let mut has_help_flag = false;
    let mut i = 1;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--config" || arg == "-c" || arg == "--prompt" || arg == "-p" || arg == "--loops"
        {
            i += 2;
        } else if arg.starts_with("--loops=") {
            i += 1;
        } else if arg == "--help" || arg == "-h" {
            has_help_flag = true;
            i += 1;
        } else {
            positional.push(arg.as_str());
            i += 1;
        }
    }

    if positional.first().copied() != Some("mcp") {
        return Ok(None);
    }

    if has_help_flag && positional.len() <= 2 {
        return Ok(Some(CliMcpCommand::Help));
    }

    match positional.get(1).copied() {
        None | Some("help") => Ok(Some(CliMcpCommand::Help)),
        Some("list") => {
            if positional.len() > 2 {
                anyhow::bail!("unexpected extra arguments for `mcp list`");
            }
            Ok(Some(CliMcpCommand::List))
        }
        Some(sub @ ("install" | "enable" | "disable" | "remove")) => {
            let id = positional
                .get(2)
                .copied()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| anyhow::anyhow!("`mcp {sub}` requires an <id> argument"))?;
            if positional.len() > 3 {
                anyhow::bail!("unexpected extra arguments for `mcp {sub}`");
            }
            let id = id.to_string();
            Ok(Some(match sub {
                "install" => CliMcpCommand::Install(id),
                "enable" => CliMcpCommand::Enable(id),
                "disable" => CliMcpCommand::Disable(id),
                "remove" => CliMcpCommand::Remove(id),
                _ => unreachable!(),
            }))
        }
        Some(unknown) => anyhow::bail!(
            "unknown `mcp` subcommand '{unknown}'. Expected: list, install, enable, disable, remove"
        ),
    }
}

pub(crate) fn print_mcp_help() {
    println!("Curated MCP server catalog commands:");
    println!("  pivon-cli mcp list             # List curated MCP catalog entries");
    println!("  pivon-cli mcp install <id>     # Install a curated MCP server");
    println!("  pivon-cli mcp enable <id>      # Enable an installed curated MCP server");
    println!("  pivon-cli mcp disable <id>     # Disable an installed curated MCP server");
    println!("  pivon-cli mcp remove <id>      # Uninstall a curated MCP server");
}

fn trust_tier_label(tier: McpTrustTier) -> &'static str {
    match tier {
        McpTrustTier::CuratedLocalReadOnly => "curated_local_read_only",
        McpTrustTier::CuratedLocalMutating => "curated_local_mutating",
        McpTrustTier::UntrustedExternal => "untrusted_external",
    }
}

fn print_catalog_item(item: &McpCatalogItem) {
    let status = if item.installed {
        if item.enabled {
            "installed, enabled"
        } else {
            "installed, disabled"
        }
    } else if item.dev_available {
        "not installed (dev binary available)"
    } else {
        "not installed"
    };
    let offline = if item.offline_safe {
        "offline-safe"
    } else {
        "online-only"
    };
    println!(
        "  {} — {} [{}] ({}, {})",
        item.id,
        item.name,
        status,
        trust_tier_label(item.trust_tier),
        offline
    );
    println!("    {}", item.description);
    if !item.installed && !item.installable {
        println!("    Not installable on this platform yet");
    }
    if let Some(path) = &item.binary_path {
        let dev_note = if item.dev_binary { " (dev)" } else { "" };
        println!("    binary: {}{}", path.display(), dev_note);
    }
}

pub(crate) async fn execute_cli_mcp_command(command: CliMcpCommand) -> Result<()> {
    let state = ApiState::global();
    match command {
        CliMcpCommand::Help => {
            print_mcp_help();
        }
        CliMcpCommand::List => {
            let items = list_catalog(state)?;
            if items.is_empty() {
                println!("No curated MCP servers in catalog.");
            } else {
                println!("Curated MCP catalog ({}):", items.len());
                for item in &items {
                    print_catalog_item(item);
                }
            }
        }
        CliMcpCommand::Install(id) => {
            let item = install_mcp(state, &id).await?;
            println!("Installed MCP server '{}' ({}).", item.id, item.name);
            print_catalog_item(&item);
        }
        CliMcpCommand::Enable(id) => {
            let item = set_mcp_enabled(state, &id, true)?;
            println!("Enabled MCP server '{}' ({}).", item.id, item.name);
        }
        CliMcpCommand::Disable(id) => {
            let item = set_mcp_enabled(state, &id, false)?;
            println!("Disabled MCP server '{}' ({}).", item.id, item.name);
        }
        CliMcpCommand::Remove(id) => {
            uninstall_mcp(state, &id)?;
            println!("Removed MCP server '{}'.", id);
        }
    }
    Ok(())
}
