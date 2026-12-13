use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct TestRoot {
    path: PathBuf,
}

impl Drop for TestRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn unique_test_root(label: &str) -> TestRoot {
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ROOT: AtomicU64 = AtomicU64::new(1);
    let path = std::env::temp_dir().join(format!(
        "pivon-tools-{label}-{}-{}",
        std::process::id(),
        NEXT_ROOT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&path).expect("create unique tools test root");
    TestRoot { path }
}

async fn start_http_fixture(
    responses: Vec<(&str, Vec<u8>, bool)>,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind private skill fixture");
    let address = listener.local_addr().expect("fixture address");
    let mut responses: Vec<(String, Vec<u8>, bool)> = responses
        .into_iter()
        .map(|(path, body, omit_length)| (path.to_string(), body, omit_length))
        .collect();
    let expected = responses.len();
    let server = tokio::spawn(async move {
        for _ in 0..expected {
            let (mut socket, _) = listener.accept().await.expect("fixture connection");
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            loop {
                let count = socket.read(&mut buffer).await.expect("fixture request");
                if count == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..count]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            let request_line = String::from_utf8_lossy(&request);
            let path = request_line
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("/");
            let response_index = responses
                .iter()
                .position(|(route, _, _)| route == path)
                .expect("fixture route");
            let (_, body, omit_length) = responses.remove(response_index);
            let headers = if omit_length {
                "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_string()
            } else {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
            };
            socket
                .write_all(headers.as_bytes())
                .await
                .expect("fixture headers");
            socket.write_all(&body).await.expect("fixture body");
        }
    });
    (format!("http://{address}"), server)
}

#[tokio::test]
async fn test_skill_finder_local_without_network() {
    let root = unique_test_root("finder");
    let skill_dir = root.path.join("dart-test-skill");
    fs::create_dir_all(&skill_dir).expect("create skill fixture");

    let skill_content = r#"---
name: dart-test-skill
description: Dart unit testing and mock assertions
---

# Dart Testing
Use package:test
"#;
    fs::write(skill_dir.join("SKILL.md"), skill_content).unwrap();

    let finder = SkillFinderTool {
        search_dirs: Some(vec![root.path.clone()]),
        client: None,
    };

    // Local discovery is deterministic and does not require public-network
    // access or an installed user skill.
    let search_res = finder
        .execute(json!({ "query": "dart", "search_online": false }))
        .await
        .expect("finder should succeed");

    assert!(search_res.contains("Locally Installed Skills"));
    assert!(search_res.contains("dart-test-skill"));
}

#[tokio::test]
async fn test_skills_reader_fuzzy_language_match() {
    let root = unique_test_root("reader");
    let skill_dir = root.path.join("rust-skills");
    fs::create_dir_all(&skill_dir).expect("create skill fixture");

    let skill_content = r#"---
name: rust-skills
description: Comprehensive Rust coding guidelines with 265 rules
---

# Rust Guidelines
Follow safe ownership.
"#;
    fs::write(skill_dir.join("SKILL.md"), skill_content).unwrap();

    let reader = SkillsReaderTool {
        search_dirs: Some(vec![root.path.clone()]),
    };

    // Reading with language name "rust" should resolve "rust-skills"
    let res = reader
        .execute(json!({ "skill_name": "rust" }))
        .await
        .expect("reader should resolve 'rust' to 'rust-skills'");

    assert!(res.contains("rust-skills"));
    assert!(res.contains("# Rust Guidelines"));
    assert!(res.contains("Follow safe ownership."));
}

#[test]
fn test_skill_storage_refreshes_metadata_without_body() {
    let root = unique_test_root("storage");
    let skill_dir = root.path.join("rust-skills");
    fs::create_dir_all(&skill_dir).expect("create skill fixture");
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: rust-skills\ndescription: Rust guidance\n---\n\n# Full instructions\n",
    )
    .unwrap();

    let paths = vec![root.path.clone()];
    let stored = refresh_skill_storage(Some(&paths));
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].name, "rust-skills");
    assert_eq!(stored[0].description, "Rust guidance");
    assert_eq!(stored[0].location, skill_dir.join("SKILL.md"));
    assert!(!stored[0].description.contains("Full instructions"));

    // Do not leave a deleted fixture in the process-wide storage snapshot.
    refresh_skill_storage(Some(&[]));
}

#[tokio::test]
async fn typed_local_install_uses_display_name_at_the_tool_boundary() {
    let root = unique_test_root("typed-local-install");
    let source_dir = root.path.join("source-skill");
    let target_dir = root.path.join("installed");
    fs::create_dir_all(&source_dir).expect("create local skill source");
    fs::write(
        source_dir.join("SKILL.md"),
        "---\nname: source-name\ndescription: Source skill\n---\n\n# Skill\n",
    )
    .expect("write local skill source");

    let installer = SkillInstallTool {
        target_dir: Some(target_dir.clone()),
        client: None,
    };
    let result = installer
        .execute(json!({
            "source": {
                "kind": "local",
                "path": source_dir.to_string_lossy(),
            },
            "display_name": "Friendly Skill",
        }))
        .await
        .expect("typed local source should use the real installer operation");

    assert!(result.contains("Friendly Skill"));
    assert!(target_dir.join("Friendly Skill").join("SKILL.md").is_file());
}

#[tokio::test]
async fn typed_install_rejects_windows_device_name_variants_before_writing() {
    let root = unique_test_root("unsafe-destination");
    let source = root.path.join("source.md");
    let target_root = root.path.join("installed");
    fs::write(
        &source,
        "---\nname: valid\ndescription: valid\n---\n\n# Valid\n",
    )
    .unwrap();

    let installer = SkillInstallTool {
        target_dir: Some(target_root.clone()),
        client: None,
    };
    let error = installer
        .execute(json!({
            "source": { "kind": "local", "path": source.to_string_lossy() },
            "display_name": "CON.txt",
        }))
        .await
        .expect_err("Windows device names with extensions must be rejected");

    assert!(error.to_string().contains("invalid skill display name"));
    assert!(target_root
        .read_dir()
        .map(|entries| entries.count() == 0)
        .unwrap_or(true));
}

#[tokio::test]
async fn malformed_frontmatter_preserves_the_previous_install_and_cleans_staging() {
    let root = unique_test_root("failed-update");
    let source = root.path.join("bad.md");
    let target_root = root.path.join("installed");
    let target = target_root.join("stable-skill");
    fs::create_dir_all(&target).unwrap();
    fs::write(
        target.join("SKILL.md"),
        "---\nname: stable-skill\ndescription: old\n---\n\n# Old\n",
    )
    .unwrap();
    fs::write(
        &source,
        "---\nname: [broken\ndescription: new\n---\n\n# New\n",
    )
    .unwrap();

    let installer = SkillInstallTool {
        target_dir: Some(target_root.clone()),
        client: None,
    };
    let error = installer
        .execute(json!({
            "source": { "kind": "local", "path": source.to_string_lossy() },
            "display_name": "stable-skill",
        }))
        .await
        .expect_err("invalid YAML must fail before publication");

    assert!(error.to_string().contains("frontmatter"));
    assert!(fs::read_to_string(target.join("SKILL.md"))
        .unwrap()
        .contains("# Old"));
    let leftovers: Vec<_> = fs::read_dir(&target_root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| name.to_string_lossy().starts_with(".pivon-"))
        .collect();
    assert!(leftovers.is_empty(), "owned staging leaked: {leftovers:?}");
}

#[tokio::test]
async fn single_file_with_missing_local_resource_is_not_reported_installed() {
    let root = unique_test_root("single-file-resource");
    let source = root.path.join("single.md");
    let target_root = root.path.join("installed");
    fs::write(
        &source,
        "---\nname: single\ndescription: single file\n---\n\nRead [the rules](references/rules.md).\n",
    )
    .unwrap();

    let installer = SkillInstallTool {
        target_dir: Some(target_root.clone()),
        client: None,
    };
    let error = installer
        .execute(json!({
            "source": { "kind": "local", "path": source.to_string_lossy() },
            "display_name": "single",
        }))
        .await
        .expect_err("a single file with a missing local resource is incomplete");

    assert!(error.to_string().contains("single-file"));
    assert!(!target_root.join("single").exists());
}

#[tokio::test]
async fn existing_file_collision_is_rejected_without_replacing_the_file() {
    let root = unique_test_root("file-collision");
    let source = root.path.join("source.md");
    let target_root = root.path.join("installed");
    let collision = target_root.join("skill");
    fs::create_dir_all(&target_root).unwrap();
    fs::write(&collision, "user-owned collision").unwrap();
    fs::write(
        &source,
        "---\nname: skill\ndescription: valid\n---\n\n# Valid\n",
    )
    .unwrap();

    let installer = SkillInstallTool {
        target_dir: Some(target_root.clone()),
        client: None,
    };
    let error = installer
        .execute(json!({
            "source": { "kind": "local", "path": source.to_string_lossy() },
            "display_name": "skill",
        }))
        .await
        .expect_err("a file at the destination cannot be treated as an install");

    assert!(error.to_string().contains("collision"));
    assert_eq!(
        fs::read_to_string(collision).unwrap(),
        "user-owned collision"
    );
}

#[tokio::test]
async fn remote_nested_package_fetches_declared_resources_through_execute() {
    let root = unique_test_root("remote-nested-package");
    let target_root = root.path.join("installed");
    let body = br#"---
name: remote-nested
description: nested remote fixture
resources:
  - references/rules.md
---

Read [the rules](references/rules.md).
"#;
    let (base, server) = start_http_fixture(vec![
        ("/nested/SKILL.md", body.to_vec(), false),
        (
            "/nested/references/rules.md",
            b"# Remote rules\n".to_vec(),
            false,
        ),
    ])
    .await;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let installer = SkillInstallTool {
        target_dir: Some(target_root.clone()),
        client: Some(client),
    };

    let result = installer
        .execute(json!({
            "source": { "kind": "url", "url": format!("{base}/nested/SKILL.md") },
            "display_name": "remote-nested",
        }))
        .await
        .expect("remote nested package should install");

    assert!(result.contains("Successfully installed"));
    assert!(target_root
        .join("remote-nested/references/rules.md")
        .is_file());
    assert_eq!(
        fs::read_to_string(target_root.join("remote-nested/references/rules.md")).unwrap(),
        "# Remote rules\n"
    );
    let _ = server.await;
}

#[tokio::test]
async fn remote_missing_resource_is_incomplete_and_not_published() {
    let root = unique_test_root("remote-missing-resource");
    let target_root = root.path.join("installed");
    let body = br#"---
name: remote-missing
description: incomplete remote fixture
---

Read [the missing rules](references/missing.md).
"#;
    let (base, server) = start_http_fixture(vec![
        ("/skill/SKILL.md", body.to_vec(), false),
        ("/skill/references/missing.md", Vec::new(), false),
    ])
    .await;
    let client = reqwest::Client::builder().build().unwrap();
    let installer = SkillInstallTool {
        target_dir: Some(target_root.clone()),
        client: Some(client),
    };

    let error = installer
        .execute(json!({
            "source": { "kind": "url", "url": format!("{base}/skill/SKILL.md") },
            "display_name": "remote-missing",
        }))
        .await
        .expect_err("missing remote dependency must fail");

    assert!(error.to_string().contains("resource"));
    assert!(!target_root.join("remote-missing").exists());
    let _ = server.await;
}

#[tokio::test]
async fn remote_resource_traversal_is_rejected_before_fetching_outside_stage() {
    let root = unique_test_root("remote-resource-traversal");
    let target_root = root.path.join("installed");
    let body = br#"---
name: remote-traversal
description: unsafe remote fixture
---

Read [outside](../outside.md).
"#;
    let (base, server) = start_http_fixture(vec![("/skill/SKILL.md", body.to_vec(), false)]).await;
    let installer = SkillInstallTool {
        target_dir: Some(target_root.clone()),
        client: Some(reqwest::Client::new()),
    };

    let error = installer
        .execute(json!({
            "source": { "kind": "url", "url": format!("{base}/skill/SKILL.md") },
            "display_name": "remote-traversal",
        }))
        .await
        .expect_err("remote traversal must be rejected");

    assert!(error.to_string().contains("escapes its package"));
    assert!(!target_root.join("remote-traversal").exists());
    let _ = server.await;
}

#[tokio::test]
async fn oversized_stream_is_rejected_before_install() {
    let root = unique_test_root("remote-oversized");
    let target_root = root.path.join("installed");
    let oversized = vec![b'x'; MAX_SKILL_FILE_BYTES + 1];
    let (base, server) = start_http_fixture(vec![("/oversized/SKILL.md", oversized, true)]).await;
    let installer = SkillInstallTool {
        target_dir: Some(target_root.clone()),
        client: Some(reqwest::Client::new()),
    };

    let error = installer
        .execute(json!({
            "source": { "kind": "url", "url": format!("{base}/oversized/SKILL.md") },
            "display_name": "oversized",
        }))
        .await
        .expect_err("streaming package bound must be enforced");

    assert!(error.to_string().contains("bounded download limit"));
    assert!(!target_root.join("oversized").exists());
    let _ = server.await;
}

#[tokio::test]
async fn failed_remote_update_preserves_existing_install() {
    let root = unique_test_root("remote-update-rollback");
    let target_root = root.path.join("installed");
    let old_body = br#"---
name: stable
description: old
---

# Old
"#;
    let invalid_body = br#"---
name: [broken
description: new
---

# New
"#;
    let (base, server) = start_http_fixture(vec![
        ("/stable/SKILL.md", old_body.to_vec(), false),
        ("/stable/SKILL.md", invalid_body.to_vec(), false),
    ])
    .await;
    let client = reqwest::Client::new();
    let installer = SkillInstallTool {
        target_dir: Some(target_root.clone()),
        client: Some(client),
    };
    let source = format!("{base}/stable/SKILL.md");
    installer
        .execute(json!({
            "source": { "kind": "url", "url": source },
            "display_name": "stable",
        }))
        .await
        .expect("initial remote install");

    let error = installer
        .execute(json!({
            "source": { "kind": "url", "url": format!("{base}/stable/SKILL.md") },
            "display_name": "stable",
        }))
        .await
        .expect_err("invalid update must fail");

    assert!(error.to_string().contains("frontmatter"));
    assert!(fs::read_to_string(target_root.join("stable/SKILL.md"))
        .unwrap()
        .contains("# Old"));
    let _ = server.await;
}

#[tokio::test]
async fn read_skills_blocks_arbitrary_and_secret_paths() {
    let root = unique_test_root("read-skills-c1");
    let skill_root = root.path.join("skills");
    let skill_dir = skill_root.join("demo");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: demo\ndescription: demo skill\n---\n\n# Demo\n",
    )
    .unwrap();
    fs::write(skill_dir.join("notes.txt"), "not a skill file").unwrap();

    let outside_secret = root.path.join(".env");
    fs::write(&outside_secret, "SECRET=leaked").unwrap();
    let outside_file = root.path.join("host_secret.txt");
    fs::write(&outside_file, "HOST_DATA").unwrap();

    let reader = SkillsReaderTool {
        search_dirs: Some(vec![skill_root.clone()]),
    };

    // Valid SKILL.md inside managed root succeeds by name and by direct path.
    let by_name = reader
        .execute(json!({ "skill_name": "demo" }))
        .await
        .expect("managed skill by name must succeed");
    assert!(by_name.contains("# Demo"));

    let by_path = reader
        .execute(json!({ "skill_name": skill_dir.join("SKILL.md").to_string_lossy() }))
        .await
        .expect("managed SKILL.md by path must succeed");
    assert!(by_path.contains("# Demo"));

    // Arbitrary host file, .env secret, and non-SKILL.md inside skill dir are all denied.
    for forbidden in [
        outside_file.to_string_lossy().to_string(),
        outside_secret.to_string_lossy().to_string(),
        skill_dir.join("notes.txt").to_string_lossy().to_string(),
    ] {
        let err = reader
            .execute(json!({ "skill_name": forbidden }))
            .await
            .expect_err("non-SKILL.md or outside path must be denied");
        assert!(err.to_string().contains("Access denied"), "{err}");
    }
}

#[tokio::test]
async fn install_skill_accepts_repo_alias_and_detects_local_capability() {
    let root = unique_test_root("install-skill-h24");
    let local_skill = root.path.join("local-skill");
    let target_root = root.path.join("installed");
    fs::create_dir_all(&local_skill).unwrap();
    fs::write(
        local_skill.join("SKILL.md"),
        "---\nname: local-skill\ndescription: local\n---\n\n# Local\n",
    )
    .unwrap();

    let installer = SkillInstallTool {
        target_dir: Some(target_root.clone()),
        client: None,
    };
    assert_eq!(
        installer.capability(&json!({ "repo_or_url": local_skill })),
        ToolCapability::LocalOnly
    );

    let msg = installer
        .execute(json!({ "repo": local_skill }))
        .await
        .expect("repo alias should work for install_skill");
    assert!(msg.contains("Successfully installed skill"));
    assert!(target_root.join("local-skill/SKILL.md").is_file());
}

#[test]
fn find_stored_skill_rejects_blank_and_ranks_deterministically() {
    let mk = |name: &str, dir: &str| StoredSkill {
        name: name.to_string(),
        display_name: dir.to_string(),
        description: String::new(),
        location: PathBuf::from(format!("/tmp/skills/{dir}/SKILL.md")),
        install_path: PathBuf::from(format!("/tmp/skills/{dir}")),
        version: None,
        author: None,
        source: None,
        can_update: false,
        can_remove: false,
    };
    let skills = vec![
        mk("my-rust-helper", "my-rust-helper"),
        mk("rust-z", "rust-z"),
        mk("rust-a", "rust-a"),
        mk("rust", "rust"),
    ];
    assert!(find_stored_skill(&skills, "   ").is_none());
    assert_eq!(find_stored_skill(&skills, "rust").unwrap().name, "rust");

    let prefix_only = vec![
        mk("my-rust-helper", "my-rust-helper"),
        mk("rust-z", "rust-z"),
        mk("rust-a", "rust-a"),
    ];
    assert_eq!(
        find_stored_skill(&prefix_only, "rust").unwrap().name,
        "rust-a"
    );
}

#[test]
fn discover_skills_skips_dot_directories_and_non_removable_custom_roots() {
    let root = unique_test_root("discover-dot-skip");
    let valid_dir = root.path.join("alpha");
    let dot_dir = root.path.join(".pivon-stage-1");
    fs::create_dir_all(&valid_dir).unwrap();
    fs::create_dir_all(&dot_dir).unwrap();
    fs::write(
        valid_dir.join("SKILL.md"),
        "---\nname: alpha\ndescription: visible\n---\n\n# Alpha\n",
    )
    .unwrap();
    fs::write(
        dot_dir.join("SKILL.md"),
        "---\nname: staged\ndescription: hidden\n---\n\n# Hidden\n",
    )
    .unwrap();

    let discovered = discover_skills(Some(std::slice::from_ref(&root.path)));
    assert_eq!(discovered.len(), 1);
    assert_eq!(discovered[0].name, "alpha");
    assert!(!is_removable_skill_path(&valid_dir));

    let stored = discovered_stored_skills(Some(std::slice::from_ref(&root.path)));
    assert_eq!(stored.len(), 1);
    assert!(!stored[0].can_remove);
}


#[tokio::test]
async fn local_skill_tree_with_secret_files_is_rejected_before_activation() {
    for secret in [".git/config", ".kube/config", "vault.kdbx", ".env"] {
        let label: String = secret
            .chars()
            .map(|c| if c == '/' || c == '.' { '-' } else { c })
            .collect();
        let root = unique_test_root(&format!("secret-copy-{label}"));
        let source_dir = root.path.join("source-skill");
        let secret_path = source_dir.join(secret);
        fs::create_dir_all(secret_path.parent().unwrap()).expect("create secret fixture dir");
        fs::create_dir_all(&source_dir).expect("create skill source");
        fs::write(
            source_dir.join("SKILL.md"),
            "---\nname: guarded\ndescription: guarded fixture\n---\n\n# Guarded\n",
        )
        .unwrap();
        fs::write(&secret_path, "fixture-secret").unwrap();
        let target_root = root.path.join("installed");
        let installer = SkillInstallTool {
            target_dir: Some(target_root.clone()),
            client: None,
        };
        let error = installer
            .execute(json!({
                "source": { "kind": "local", "path": source_dir.to_string_lossy() },
                "display_name": "guarded",
            }))
            .await
            .expect_err("secret-bearing local skill trees must be rejected while staging");
        assert!(error.to_string().contains("protected secret"), "{secret}: {error}");
        assert!(
            !target_root.join("guarded").exists(),
            "{secret}: rejection must leave no partial activation"
        );
        let leftovers: Vec<_> = fs::read_dir(&target_root)
            .map(|entries| {
                entries
                    .filter_map(|e| e.ok())
                    .map(|e| e.file_name())
                    .filter(|name| name.to_string_lossy().starts_with(".pivon-"))
                    .collect()
            })
            .unwrap_or_default();
        assert!(leftovers.is_empty(), "{secret}: staging leaked: {leftovers:?}");
    }
}

#[tokio::test]
async fn oversized_local_skill_file_is_rejected_before_activation() {
    let root = unique_test_root("oversized-local");
    let source = root.path.join("big.md");
    let mut body = b"---\nname: big\ndescription: oversized fixture\n---\n\n".to_vec();
    body.resize(MAX_SKILL_FILE_BYTES + 1, b'x');
    fs::write(&source, body).unwrap();
    let target_root = root.path.join("installed");
    let installer = SkillInstallTool {
        target_dir: Some(target_root.clone()),
        client: None,
    };
    let error = installer
        .execute(json!({
            "source": { "kind": "local", "path": source.to_string_lossy() },
            "display_name": "big",
        }))
        .await
        .expect_err("oversized local skill file must be rejected");
    assert!(error.to_string().contains("bounded"), "{error}");
    assert!(!target_root.join("big").exists());
}

#[tokio::test]
async fn configured_workspace_skill_root_is_found_regardless_of_cwd() {
    let root = unique_test_root("cwd-independent-skills");
    let workspace = root.path.join("workspace");
    let skill_dir = workspace.join(".agents/skills/cwd-fixture");
    fs::create_dir_all(&skill_dir).expect("create workspace skill fixture");
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: cwd-fixture\ndescription: cwd independence fixture\n---\n\n# Fixture\n",
    )
    .unwrap();
    // Tools built from the configured workspace policy, while the process
    // cwd is the test harness directory (not the workspace).
    let policy = std::sync::Arc::new(crate::path_policy::PathPolicy::new(workspace));
    let tools = crate::default_native_tools_with_policy(0.35, Some(policy));
    let finder = tools
        .iter()
        .find(|tool| tool.name() == "find_skills")
        .expect("finder tool must be registered");
    let result = finder
        .execute(json!({ "query": "cwd-fixture", "search_online": false }))
        .await
        .expect("local finder lookup must succeed");
    assert!(result.contains("cwd-fixture"), "{result}");
}

#[test]
fn finder_install_args_preserve_repository_path_and_revision() {
    let args = repository_install_args("owner/repo#nested/path", Some("v1.2.3"));
    assert_eq!(args["source"]["kind"], "repository");
    assert_eq!(args["source"]["repository"], "owner/repo#nested/path");
    assert_eq!(args["source"]["reference"], "v1.2.3");
    // The nested raw URL keeps path and revision intact end to end.
    assert_eq!(
        repository_raw_url("owner/repo#nested/path", "v1.2.3", "SKILL.md").unwrap(),
        "https://raw.githubusercontent.com/owner/repo/v1.2.3/nested/path/SKILL.md"
    );
    // Without a reported revision, none is invented.
    let unknown = repository_install_args("owner/repo", None);
    assert!(unknown["source"].get("reference").is_none());
    let item = GitHubRepoItem {
        full_name: "owner/repo".to_string(),
        description: Some("fixture".to_string()),
        html_url: "https://example.invalid/owner/repo".to_string(),
        stargazers_count: 0,
        default_branch: None,
    };
    let rendered = format_online_skill_result(&item, "fixture", "");
    assert!(rendered.contains("\"repository\":\"owner/repo\""), "{rendered}");
    assert!(rendered.contains("Revision not reported"), "{rendered}");
    assert!(!rendered.contains("npx"), "{rendered}");
}

#[test]
fn install_skill_source_schema_describes_typed_kinds() {
    let schema = SkillInstallTool::default().parameters_schema();
    let source = &schema["properties"]["source"]["properties"];
    assert_eq!(
        source["kind"]["enum"],
        json!(["repository", "url", "local"])
    );
    for field in ["repository", "reference", "url", "path"] {
        assert_eq!(source[field]["type"], "string", "{field}");
    }
}

#[test]
fn install_skill_schema_allows_either_repo_or_url_or_source() {
    let installer = SkillInstallTool::default();
    let schema = installer.parameters_schema();
    assert!(schema.get("required").is_none());
    assert!(installer
        .description()
        .contains("Provide either 'repo_or_url' or 'source'"));
}
