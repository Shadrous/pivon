//! Process isolation for tests that exercise production global initialization.

pub(crate) fn in_isolated_process(test: &str) -> bool {
    run_isolated_process(test, false, None)
}

pub(crate) fn in_isolated_process_without_inherited_data_root(test: &str) -> bool {
    run_isolated_process(test, true, None)
}

pub(crate) fn in_isolated_process_with_data_root(test: &str, data_root: &std::path::Path) -> bool {
    run_isolated_process(test, false, Some(data_root))
}

fn run_isolated_process(
    test: &str,
    clear_data_override: bool,
    data_root: Option<&std::path::Path>,
) -> bool {
    if std::env::var("PIERTANOVA_ISOLATED_TEST").as_deref() == Ok(test) {
        return true;
    }
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", test, "--nocapture"])
        .env("PIERTANOVA_ISOLATED_TEST", test);
    if clear_data_override {
        command.env_remove("PIERTANOVA_TEST_DATA_DIR");
    }
    if let Some(data_root) = data_root {
        command.env("PIERTANOVA_TEST_DATA_DIR", data_root);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command.spawn().expect("start isolated API test");
    let fixture_root = std::env::temp_dir().join(format!("piertanova-api-tests-{}", child.id()));
    let status = child.wait().expect("wait for isolated API test");
    // This exact per-child path is the test-only settings root, never user data.
    if fixture_root.exists() {
        std::fs::remove_dir_all(fixture_root).unwrap();
    }
    assert!(status.success(), "isolated API test failed: {test}");
    false
}
