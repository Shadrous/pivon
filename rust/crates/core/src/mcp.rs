//! Application-owned MCP tool discovery shared by the CLI and GUI API.
//!
//! Keeping the config-path resolution and connection policy here prevents the
//! two frontends from silently exposing different tool sets.

use crate::config::PivonConfig;
use crate::mcp_catalog;
use pivon_mcp_client::{McpRegistry, McpSandboxOptions, McpServersConfig, McpTrustTier};
use pivon_tools::{Tool, ToolExecutionPolicy};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::{info, warn};

/// Resolve the MCP configuration used by both interactive frontends.
pub fn configured_mcp_path(config: &PivonConfig) -> PathBuf {
    let rust_path = config.resolve_path(Path::new("rust/config/mcp_servers.json"));
    if rust_path.exists() {
        rust_path
    } else {
        config.resolve_path(Path::new("config/mcp_servers.json"))
    }
}

/// Connect to configured MCP servers for a specific project workspace and
/// exact-file read-only grants.
pub async fn configured_mcp_tools(
    config: &PivonConfig,
    workspace: &Path,
    extra_read_files: &[PathBuf],
) -> anyhow::Result<Vec<Arc<dyn Tool>>> {
    mcp_tools_from(
        config,
        &configured_mcp_path(config),
        workspace,
        extra_read_files,
    )
    .await
}

async fn mcp_tools_from(
    config: &PivonConfig,
    path: &Path,
    workspace: &Path,
    extra_read_files: &[PathBuf],
) -> anyhow::Result<Vec<Arc<dyn Tool>>> {
    let configured_user_servers = if path.exists() {
        McpServersConfig::load(path)?
    } else {
        McpServersConfig::default()
    };
    let has_user_servers = !configured_user_servers.mcp_servers.is_empty();

    // Servers without their own `cwd` start in the project folder, so a
    // relative path such as "." means the workspace, never `/`.
    let _ = std::fs::create_dir_all(workspace);

    let mut registry = McpRegistry::new();
    let online = config.internet_enabled && ToolExecutionPolicy::current().internet_enabled();

    if online {
        for (name, entry) in configured_user_servers.mcp_servers {
            let cwd = entry.cwd.as_deref().or(Some(workspace));
            registry
                .connect_server_with_options(
                    &name,
                    &entry.command,
                    &entry.args,
                    cwd,
                    McpTrustTier::UntrustedExternal,
                    None,
                )
                .await;
        }
    } else if has_user_servers {
        warn!(
            "Skipping {} untrusted external MCP server(s) from '{}' while internet access is disabled",
            configured_user_servers.mcp_servers.len(),
            path.display()
        );
    }

    let curated_connected =
        connect_curated_mcp_servers(config, online, workspace, extra_read_files, &mut registry)
            .await?;

    if !online && has_user_servers && curated_connected == 0 {
        anyhow::bail!(
            "MCP startup blocked while internet access is disabled; configured stdio programs are unrestricted external execution"
        );
    }

    let tools = registry.collect_all_tools().await;
    if !tools.is_empty() {
        info!(
            "Registered {} MCP tools (user config: {})",
            tools.len(),
            path.display()
        );
    }
    Ok(tools)
}

async fn connect_curated_mcp_servers(
    config: &PivonConfig,
    online: bool,
    workspace: &Path,
    extra_read_files: &[PathBuf],
    registry: &mut McpRegistry,
) -> anyhow::Result<usize> {
    let catalog = mcp_catalog::embedded_catalog()?;
    let installed_state = mcp_catalog::load_installed_state(config)?;
    let mut connected = 0usize;

    for (id, installed) in installed_state.entries {
        if !installed.enabled {
            continue;
        }
        let Some(entry) = catalog.iter().find(|e| e.id == id) else {
            warn!(
                "Installed curated MCP '{}' is not in embedded catalog; skipping.",
                id
            );
            continue;
        };
        if !online && (!entry.offline_safe || !entry.trust_tier.allowed_offline()) {
            warn!(
                "Skipping curated MCP '{}' while internet access is disabled.",
                entry.id
            );
            continue;
        }
        if let Err(err) = mcp_catalog::verify_installed_binary_for_startup(entry, &installed) {
            warn!("Curated MCP '{}' failed verification: {}", entry.id, err);
            continue;
        }

        let args = expand_curated_args(&entry.args, workspace, config.confine_tools);
        let sandbox = McpSandboxOptions {
            workspace: workspace.to_path_buf(),
            confine_tools: config.confine_tools,
            allow_workspace_write: entry.trust_tier == McpTrustTier::CuratedLocalMutating,
            extra_read_files: extra_read_files.to_vec(),
        };
        let command = installed.binary_path.to_string_lossy().to_string();
        if registry
            .connect_server_with_options(
                &entry.id,
                &command,
                &args,
                Some(workspace),
                entry.trust_tier,
                Some(&sandbox),
            )
            .await
        {
            connected += 1;
        }
    }

    Ok(connected)
}

fn expand_curated_args(args: &[String], workspace: &Path, confine_tools: bool) -> Vec<String> {
    let workspace_str = workspace.to_string_lossy();
    let confine_str = if confine_tools { "true" } else { "false" };
    args.iter()
        .map(|arg| {
            arg.replace("{project_folder}", &workspace_str)
                .replace("{confine_tools}", confine_str)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn offline_policy_blocks_configured_stdio_startup() {
        let config = PivonConfig {
            internet_enabled: false,
            ..PivonConfig::default()
        };

        let dir = std::env::temp_dir().join(format!("pivon-mcp-offline-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mcp_servers.json");
        std::fs::write(
            &path,
            r#"{"mcpServers":{"local":{"command":"pivon-test-never-runs"}}}"#,
        )
        .unwrap();

        let result = mcp_tools_from(&config, &path, &config.resolve_project_folder(), &[]).await;
        let _ = std::fs::remove_dir_all(&dir);
        let error = match result {
            Ok(_) => panic!("configured MCP programs must not start offline"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("MCP startup blocked"));
    }

    #[test]
    fn expand_curated_args_substitutes_workspace_and_confine() {
        let args = vec![
            "--root".to_string(),
            "{project_folder}".to_string(),
            "--confine".to_string(),
            "{confine_tools}".to_string(),
        ];
        let expanded = expand_curated_args(&args, Path::new("/tmp/ws"), true);
        assert_eq!(expanded, vec!["--root", "/tmp/ws", "--confine", "true"]);

        let unconfined = expand_curated_args(&args, Path::new("/tmp/ws"), false);
        assert_eq!(unconfined, vec!["--root", "/tmp/ws", "--confine", "false"]);
    }

    #[tokio::test]
    async fn offline_policy_allows_empty_user_config_with_curated_entries() {
        let dir = std::env::temp_dir().join(format!(
            "pivon-mcp-curated-offline-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let config = PivonConfig {
            data_dir: dir.join("data"),
            project_folder: Some(dir.join("workspace")),
            internet_enabled: false,
            ..PivonConfig::default()
        };
        let path = dir.join("mcp_servers.json");
        std::fs::write(&path, r#"{"mcpServers":{}}"#).unwrap();

        let tools = mcp_tools_from(&config, &path, &config.resolve_project_folder(), &[])
            .await
            .unwrap();
        assert!(tools.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn live_policy_revocation_blocks_user_mcp_startup_even_when_config_online() {
        let prev = ToolExecutionPolicy::current().internet_enabled();
        ToolExecutionPolicy::set_current_internet_enabled(false);

        let dir = std::env::temp_dir().join(format!(
            "pivon-mcp-live-policy-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let config = PivonConfig {
            data_dir: dir.join("data"),
            project_folder: Some(dir.join("workspace")),
            internet_enabled: true,
            ..PivonConfig::default()
        };
        let path = dir.join("mcp_servers.json");
        std::fs::write(
            &path,
            r#"{"mcpServers":{"local":{"command":"pivon-test-never-runs"}}}"#,
        )
        .unwrap();

        let result = mcp_tools_from(&config, &path, &config.resolve_project_folder(), &[]).await;
        ToolExecutionPolicy::set_current_internet_enabled(prev);
        let _ = std::fs::remove_dir_all(&dir);
        let error = match result {
            Ok(_) => panic!("revoked live policy must block user MCP startup"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("MCP startup blocked"));
    }
}
