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
    assert!(err.to_string().contains("is not installable"));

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

const SYNTHETIC_TARGET: &str = "aarch64-apple-darwin";
const SYNTHETIC_VALID_SHA256: &str = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";

fn synthetic_entry_for(target_triple: &str, url: String, sha256: String) -> McpCatalogEntry {
    let mut targets = BTreeMap::new();
    targets.insert(
        target_triple.to_string(),
        McpDistributionTarget { url, sha256 },
    );
    McpCatalogEntry {
        id: "office-docs".to_string(),
        name: "Office Documents".to_string(),
        description: "synthetic offline fixture".to_string(),
        binary: "pivon-mcp-office".to_string(),
        trust_tier: McpTrustTier::CuratedLocalReadOnly,
        offline_safe: true,
        args: Vec::new(),
        distribution: McpDistribution::FirstPartyBinary { targets },
    }
}

fn synthetic_entry(url: String, sha256: String) -> McpCatalogEntry {
    synthetic_entry_for(SYNTHETIC_TARGET, url, sha256)
}

fn synthetic_eligible_url(target_triple: &str) -> String {
    let exe = if target_triple.contains("windows") {
        ".exe"
    } else {
        ""
    };
    format!("https://example.invalid/publisher/releases/download/v1.2.3/pivon-mcp-office-{target_triple}{exe}")
}

fn synthetic_status(entry: McpCatalogEntry, dev_available: bool) -> McpCatalogStatus {
    McpCatalogStatus {
        entry,
        installed: false,
        enabled: false,
        dev_available,
        dev_binary: false,
        binary_path: None,
        installed_sha256: None,
    }
}

#[test]
fn sibling_schema_is_rejected_as_incompatible_product_v1() {
    // Synthetic copy of the sibling publisher shape (schema_version/trust_tier/
    // offline_safe/distribution.kind+version, .tar.gz URLs, zero hashes).
    // Never read the real sibling file at runtime or in tests.
    let sibling = r#"{"schema_version":1,"entries":[{"id":"office-docs","name":"Office Documents & PDFs","description":"synthetic sibling shape","binary":"pivon-mcp-office","trust_tier":"CuratedLocalReadOnly","offline_safe":true,"args":[],"distribution":{"kind":"first_party_binary","version":"0.1.0","targets":{"aarch64-apple-darwin":{"url":"https://github.com/pivon-ai/pivon-mcps/releases/download/v0.1.0/pivon-mcp-office-aarch64-apple-darwin.tar.gz","sha256":"0000000000000000000000000000000000000000000000000000000000000000"}}}}]}"#;
    let err = serde_json::from_str::<RawMcpCatalog>(sibling).unwrap_err();
    let message = err.to_string();
    assert!(
        message.contains("version") || message.contains("trustTier") || message.contains("type"),
        "unexpected sibling rejection: {}",
        message
    );
}

#[test]
fn synthetic_eligible_entry_is_eligible_without_download() {
    let entry = synthetic_entry(
        synthetic_eligible_url(SYNTHETIC_TARGET),
        SYNTHETIC_VALID_SHA256.to_string(),
    );
    assert_eq!(
        catalog_entry_install_eligibility(&entry, SYNTHETIC_TARGET),
        Ok(())
    );
    assert!(catalog_entry_is_install_eligible(&entry, SYNTHETIC_TARGET));
    assert!(is_valid_non_placeholder_sha256_hex(SYNTHETIC_VALID_SHA256));
}

#[test]
fn placeholder_sha256_empty_and_all_zero_are_ineligible() {
    for sha in [String::new(), "0".repeat(64)] {
        assert!(!is_valid_non_placeholder_sha256_hex(&sha));
        let entry = synthetic_entry(synthetic_eligible_url(SYNTHETIC_TARGET), sha);
        assert_eq!(
            catalog_entry_install_eligibility(&entry, SYNTHETIC_TARGET),
            Err(McpCatalogIneligibility::MissingOrPlaceholderSha256 {
                entry_id: "office-docs".to_string(),
                target_triple: SYNTHETIC_TARGET.to_string(),
            })
        );
    }
}

#[test]
fn latest_url_is_ineligible() {
    let url = format!("https://example.invalid/publisher/releases/latest/download/pivon-mcp-office-{SYNTHETIC_TARGET}");
    let entry = synthetic_entry(url, SYNTHETIC_VALID_SHA256.to_string());
    let err = catalog_entry_install_eligibility(&entry, SYNTHETIC_TARGET).unwrap_err();
    assert!(matches!(&err, McpCatalogIneligibility::MutableOrUnversionedUrl { .. }));
    assert!(err.to_string().contains("immutable versioned approved URL"));
}

#[test]
fn archive_payload_is_ineligible() {
    let url = format!("https://example.invalid/publisher/releases/download/v1.2.3/pivon-mcp-office-{SYNTHETIC_TARGET}.tar.gz");
    let entry = synthetic_entry(url, SYNTHETIC_VALID_SHA256.to_string());
    let err = catalog_entry_install_eligibility(&entry, SYNTHETIC_TARGET).unwrap_err();
    assert!(matches!(&err, McpCatalogIneligibility::UnsupportedPayloadFormat { .. }));
    assert!(err.to_string().contains("unsupported payload format"));
}

#[test]
fn embedded_catalog_entries_are_ineligible_until_publisher_pins() {
    for entry in embedded_catalog().unwrap() {
        let targets = match &entry.distribution {
            McpDistribution::FirstPartyBinary { targets } => targets,
        };
        assert!(!targets.is_empty());
        for triple in targets.keys() {
            let err = catalog_entry_install_eligibility(&entry, triple).unwrap_err();
            let message = err.to_string();
            assert!(matches!(err, McpCatalogIneligibility::MutableOrUnversionedUrl { .. }));
            assert!(message.contains("immutable versioned approved URL"), "{}", message);
        }
    }
}

#[test]
fn listing_and_install_eligibility_are_identical_for_synthetic_entries() {
    let triple = current_target_triple();
    let eligible_entry = synthetic_entry_for(
        triple,
        synthetic_eligible_url(triple),
        SYNTHETIC_VALID_SHA256.to_string(),
    );
    let eligible = catalog_entry_is_install_eligible(&eligible_entry, triple);
    let listed_eligible =
        catalog_status_is_installable(&synthetic_status(eligible_entry, false));
    assert_eq!(eligible, listed_eligible);

    let placeholder_entry = synthetic_entry_for(
        triple,
        synthetic_eligible_url(triple),
        "0".repeat(64),
    );
    let eligible = catalog_entry_is_install_eligible(&placeholder_entry, triple);
    let listed_placeholder =
        catalog_status_is_installable(&synthetic_status(placeholder_entry.clone(), false));
    assert_eq!(eligible, listed_placeholder);
    assert!(!eligible);
    // Preserved dev-binary fallback: listing stays installable with a dev binary.
    assert!(catalog_status_is_installable(&synthetic_status(placeholder_entry, true)));
}

#[tokio::test]
async fn install_rejects_ineligible_entry_before_network_and_preserves_state() {
    let _lock = ENV_TEST_LOCK
        .get_or_init(|| AsyncMutex::new(()))
        .lock()
        .await;
    let prev_dev_dir = std::env::var_os("PIVON_MCP_DEV_DIR");
    let prev_internet = ToolExecutionPolicy::current().internet_enabled();
    ToolExecutionPolicy::set_current_internet_enabled(true);

    let (config, dir) = temp_config(true);
    let empty_dev_dir = dir.join("empty-dev");
    std::fs::create_dir_all(&empty_dev_dir).unwrap();
    std::env::set_var("PIVON_MCP_DEV_DIR", &empty_dev_dir);

    let triple = current_target_triple();
    let entry = synthetic_entry_for(
        triple,
        synthetic_eligible_url(triple),
        "0".repeat(64),
    );
    assert!(!catalog_status_is_installable(&synthetic_status(entry.clone(), false)));

    let err = install_entry_inner(&config, entry).await.unwrap_err();
    assert!(err.to_string().contains("non-placeholder pinned SHA-256"), "{}", err);
    assert!(!installed_state_path(&config).exists());
    assert!(!mcp_bin_dir(&config)
        .join(binary_filename("pivon-mcp-office"))
        .exists());

    match prev_dev_dir {
        Some(val) => std::env::set_var("PIVON_MCP_DEV_DIR", val),
        None => std::env::remove_var("PIVON_MCP_DEV_DIR"),
    }
    ToolExecutionPolicy::set_current_internet_enabled(prev_internet);
    let _ = std::fs::remove_dir_all(&dir);
}
