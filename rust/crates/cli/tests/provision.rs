//! Run the real setup entry point with a private profile per test.
use std::fs;
use std::path::PathBuf;
use std::process::Command;

struct Profile(PathBuf);

impl Profile {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("pivon-provision-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        Self(root)
    }

    fn run(&self, args: &[&str], success: bool) -> String {
        let result = Command::new(env!("CARGO_BIN_EXE_pivon-cli"))
            .env("LOCALAPPDATA", &self.0)
            .current_dir(&self.0)
            .arg("setup")
            .args(args)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(result.status.success(), success, "{args:?}: {text}");
        text
    }

    fn config(&self) -> String {
        fs::read_to_string(self.0.join("Pivon/config/default.toml")).unwrap()
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn either_selection_order_persists_across_cli_invocations() {
    for embedding_first in [true, false] {
        let profile = Profile::new();
        let chat = profile.0.join("fixture.gguf");
        let embedding = profile.0.join("fixture-embedding");
        // Setup probes the header and file layout without loading weights.
        fs::write(&chat, b"GGUF").unwrap();
        fs::create_dir(&embedding).unwrap();
        fs::write(embedding.join("tokenizer.json"), b"{}").unwrap();
        fs::write(embedding.join("model_int8.onnx"), b"fixture").unwrap();
        let mut selections = [
            ["use-model", chat.to_str().unwrap()],
            ["use-embedding", embedding.to_str().unwrap()],
        ];
        if embedding_first {
            selections.reverse();
        }
        profile.run(&selections[0], true); // Repeating a partial setup is safe.
        for args in selections {
            profile.run(&args, true);
        }
        let saved = profile.config();
        assert!(saved.contains("fixture.gguf"));
        assert!(saved.contains("fixture-embedding"));
    }
}

#[test]
fn invalid_files_and_unconfirmed_install_leave_profile_unchanged() {
    let profile = Profile::new();
    profile.run(&["status"], true);
    let baseline = profile.config();
    let bad = profile.0.join("invalid.gguf");
    fs::write(&bad, b"not a model").unwrap();
    assert!(profile
        .run(&["use-model", bad.to_str().unwrap()], false)
        .contains("GGUF"));
    profile.run(&["use-embedding", profile.0.to_str().unwrap()], false);
    profile.run(&["use-runtime", profile.0.to_str().unwrap()], false);
    assert!(profile
        .run(&["install-engine", "omlx"], false)
        .contains("--yes"));
    assert_eq!(baseline, profile.config());
}

#[test]
fn malformed_profile_reports_the_path_without_reset_or_panic() {
    let profile = Profile::new();
    profile.run(&["status"], true);
    let path = profile.0.join("Pivon/config/default.toml");
    fs::write(&path, "server_port = [").unwrap();
    let message = profile.run(&["status"], false);
    assert!(message.contains("default.toml"), "{message}");
    assert!(!message.contains("panicked"), "{message}");
    assert_eq!(profile.config(), "server_port = [");
}
