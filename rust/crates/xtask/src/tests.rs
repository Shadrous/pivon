use crate::download::sha256_file;
use crate::find_repo_root;
use crate::locks::{load_llama_lock, load_searxng_lock, validate_sha256};
use crate::searxng::{sanitize_default_settings_secret, searxng_windows_target, SearxngOptions};
use std::fs;

#[test]
fn checked_in_llama_lock_is_valid_for_all_platforms() {
    let root = find_repo_root().expect("repo root");
    let lock = load_llama_lock(&root).expect("load llama_runtime.lock.json");
    assert_eq!(lock.tag, "b12387");
    assert_eq!(lock.build, 12387);
    for platform in ["windows-x64", "macos-arm64", "linux-x64", "linux-arm64"] {
        let entry = lock
            .platforms
            .get(platform)
            .unwrap_or_else(|| panic!("missing platform {platform}"));
        assert!(!entry.assets.is_empty(), "{platform} assets empty");
        assert!(
            !entry.required_files.is_empty(),
            "{platform} required_files empty"
        );
    }
}

#[test]
fn checked_in_searxng_lock_is_valid_for_all_platforms() {
    let root = find_repo_root().expect("repo root");
    let lock = load_searxng_lock(&root).expect("load searxng_runtime.lock.json");
    let win = lock.platforms.get("windows-x64").expect("windows-x64");
    assert!(win.source.repository.contains("Shadrous/searxng-windows"));
    assert!(win.source.commit.starts_with("2664e50"));

    for platform in ["macos-arm64", "linux-x64", "linux-arm64"] {
        let entry = lock
            .platforms
            .get(platform)
            .unwrap_or_else(|| panic!("missing platform {platform}"));
        assert!(
            entry.source.repository.contains("searxng/searxng"),
            "{platform} should pin upstream searxng/searxng"
        );
        assert!(
            entry.python_standalone.is_some(),
            "{platform} should pin python-build-standalone"
        );
    }
}

#[test]
fn validate_sha256_rejects_bad_digests() {
    assert!(validate_sha256(
        "a654e6020f85d71274f1cf29460caec6537db31decc95a1a9e2f91ce05e648d7",
        "ok"
    )
    .is_ok());
    assert!(validate_sha256(
        "A654E6020F85D71274F1CF29460CAEC6537DB31DECC95A1A9E2F91CE05E648D7",
        "upper"
    )
    .is_err());
    assert!(validate_sha256("deadbeef", "short").is_err());
}

#[test]
fn sha256_file_hashes_known_bytes() {
    let path = std::env::temp_dir().join(format!("pivon-xtask-sha-{}.txt", std::process::id()));
    fs::write(&path, b"abc").expect("write temp file");
    let digest = sha256_file(&path).expect("hash file");
    let _ = fs::remove_file(&path);
    assert_eq!(
        digest,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn windows_searxng_target_respects_profile_and_explicit_output() {
    let root = std::path::PathBuf::from("/repo");
    let debug = SearxngOptions {
        force: false,
        profile: "debug".to_string(),
        output: None,
    };
    assert_eq!(
        searxng_windows_target(&root, &debug),
        root.join("rust/target/debug/bin/searxng")
    );
    let release = SearxngOptions {
        force: false,
        profile: "release".to_string(),
        output: None,
    };
    assert_eq!(
        searxng_windows_target(&root, &release),
        root.join("rust/target/release/bin/searxng")
    );
    let explicit = SearxngOptions {
        force: true,
        profile: "release".to_string(),
        output: Some(std::path::PathBuf::from("/custom/searxng")),
    };
    assert_eq!(
        searxng_windows_target(&root, &explicit),
        std::path::PathBuf::from("/custom/searxng")
    );
}

#[test]
fn sanitize_default_settings_replaces_ultrasecretkey() {
    let input = "server:\n  port: 8888\n  secret_key: \"ultrasecretkey\"\n";
    let sanitized = sanitize_default_settings_secret(input).expect("sanitize");
    assert!(sanitized.contains("secret_key: \"\""));
    assert!(!sanitized.contains("ultrasecretkey"));
}
