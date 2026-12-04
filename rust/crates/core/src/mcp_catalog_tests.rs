use super::*;
use pivon_tools::ToolExecutionPolicy;
use std::sync::OnceLock;
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

static ENV_TEST_LOCK: OnceLock<AsyncMutex<()>> = OnceLock::new();

fn temp_config(internet_enabled: bool) -> (PivonConfig, PathBuf) {
    let dir = std::env::temp_dir().join(format!("pivon-mcp-cat-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let config = PivonConfig {
        data_dir: dir.join("data"),
        project_folder: Some(dir.join("workspace")),
        internet_enabled,
        ..PivonConfig::default()
    };
    (config, dir)
}

#[test]
fn embedded_catalog_contains_office_docs() {
    let entries = embedded_catalog().unwrap();
    let office = entries
        .iter()
        .find(|e| e.id == "office-docs")
        .expect("office-docs must be in embedded catalog");
    assert_eq!(office.binary, "pivon-mcp-office");
    assert_eq!(office.trust_tier, McpTrustTier::CuratedLocalReadOnly);
    assert!(office.offline_safe);
    assert_eq!(
        office.args,
        vec![
            "--root".to_string(),
            "{project_folder}".to_string(),
            "--confine".to_string(),
            "{confine_tools}".to_string()
        ]
    );
    match &office.distribution {
        McpDistribution::FirstPartyBinary { targets } => {
            assert!(targets.contains_key("aarch64-apple-darwin"));
            assert!(targets.contains_key("x86_64-unknown-linux-gnu"));
            assert!(targets.contains_key("x86_64-pc-windows-msvc"));
        }
    }
}

#[tokio::test]
async fn install_enable_disable_uninstall_via_dev_dir_works_offline() {
    let _lock = ENV_TEST_LOCK
        .get_or_init(|| AsyncMutex::new(()))
        .lock()
        .await;
    let prev_dev_dir = std::env::var_os("PIVON_MCP_DEV_DIR");
    let prev_internet = ToolExecutionPolicy::current().internet_enabled();
    ToolExecutionPolicy::set_current_internet_enabled(false);

    let (config, dir) = temp_config(false);
    let dev_dir = dir.join("dev-bin");
    std::fs::create_dir_all(&dev_dir).unwrap();
    let dev_bin = dev_dir.join(binary_filename("pivon-mcp-office"));
    std::fs::write(&dev_bin, b"#!/bin/sh\necho dev\n").unwrap();
    std::env::set_var("PIVON_MCP_DEV_DIR", &dev_dir);

    let initial = list_catalog_entries(&config).unwrap();
    assert_eq!(initial.len(), 1);
    assert!(!initial[0].installed);
    assert!(!initial[0].enabled);
    assert!(initial[0].dev_available);

    let installed = install_catalog_entry(&config, "office-docs").await.unwrap();
    assert!(installed.installed);
    assert!(installed.enabled);
    assert!(installed.dev_binary);
    let bin_path = installed.binary_path.clone().unwrap();
    assert!(bin_path.is_file());
    assert!(bin_path.starts_with(config.resolve_data_dir().join("mcp/bin")));
    assert!(installed_state_path(&config).is_file());

    let disabled = set_catalog_entry_enabled(&config, "office-docs", false).unwrap();
    assert!(disabled.installed);
    assert!(!disabled.enabled);

    let reenabled = set_catalog_entry_enabled(&config, "office-docs", true).unwrap();
    assert!(reenabled.enabled);

    uninstall_catalog_entry(&config, "office-docs").unwrap();
    assert!(!bin_path.exists());
    let after = list_catalog_entries(&config).unwrap();
    assert!(!after[0].installed);
    assert!(!after[0].enabled);

    match prev_dev_dir {
        Some(val) => std::env::set_var("PIVON_MCP_DEV_DIR", val),
        None => std::env::remove_var("PIVON_MCP_DEV_DIR"),
    }
    ToolExecutionPolicy::set_current_internet_enabled(prev_internet);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn install_without_dev_binary_fails_closed_offline() {
    let _lock = ENV_TEST_LOCK
        .get_or_init(|| AsyncMutex::new(()))
        .lock()
        .await;
    let prev_dev_dir = std::env::var_os("PIVON_MCP_DEV_DIR");
    let prev_internet = ToolExecutionPolicy::current().internet_enabled();
    ToolExecutionPolicy::set_current_internet_enabled(false);

    let (config, dir) = temp_config(false);
    let empty_dev_dir = dir.join("empty-dev");
    std::fs::create_dir_all(&empty_dev_dir).unwrap();
    std::env::set_var("PIVON_MCP_DEV_DIR", &empty_dev_dir);

    let mut entry = embedded_catalog().unwrap().into_iter().next().unwrap();
    entry.binary = "pivon-mcp-nonexistent-test-bin".to_string();
    let err = install_entry_inner(&config, entry).await.unwrap_err();
    assert!(err.to_string().contains("internet access is disabled"));

    match prev_dev_dir {
        Some(val) => std::env::set_var("PIVON_MCP_DEV_DIR", val),
        None => std::env::remove_var("PIVON_MCP_DEV_DIR"),
    }
    ToolExecutionPolicy::set_current_internet_enabled(prev_internet);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn non_dev_binary_requires_valid_pinned_sha256_before_startup() {
    let (config, dir) = temp_config(false);
    let bin_path = dir.join("pivon-mcp-office");
    std::fs::write(&bin_path, b"binary-bytes").unwrap();

    let mut entry = embedded_catalog().unwrap().into_iter().next().unwrap();
    let installed = InstalledMcpEntry {
        id: entry.id.clone(),
        enabled: true,
        binary_path: bin_path.clone(),
        sha256: sha256_bytes(b"binary-bytes"),
        dev_binary: false,
    };

    // Catalog currently has empty sha256 -> must fail closed.
    let err = verify_installed_binary_for_startup(&entry, &installed).unwrap_err();
    assert!(err.to_string().contains("no pinned SHA-256"));

    // Matching pinned sha256 -> must succeed.
    let target = current_target_triple().to_string();
    match &mut entry.distribution {
        McpDistribution::FirstPartyBinary { targets } => {
            targets.insert(
                target.clone(),
                McpDistributionTarget {
                    url: "https://example.invalid/bin".to_string(),
                    sha256: sha256_bytes(b"binary-bytes"),
                },
            );
        }
    }
    verify_installed_binary_for_startup(&entry, &installed).unwrap();

    // Tampered binary -> must fail closed.
    std::fs::write(&bin_path, b"tampered").unwrap();
    let err = verify_installed_binary_for_startup(&entry, &installed).unwrap_err();
    assert!(err.to_string().contains("SHA-256 mismatch"));

    let _ = config;
    let _ = std::fs::remove_dir_all(&dir);
}
