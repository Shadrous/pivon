//! Process isolation for tests that exercise production global initialization.

pub(crate) fn in_isolated_process(test: &str) -> bool {
    if std::env::var("PIERTANOVA_ISOLATED_TEST").as_deref() == Ok(test) {
        return true;
    }
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", test, "--nocapture"])
        .env("PIERTANOVA_ISOLATED_TEST", test);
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
