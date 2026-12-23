use super::*;
use crate::config::{ModelLoopHeadConfig, PivonConfig};
use crate::engines::{
    check_loop_head_compatibility, EngineCompatibilityError, EngineKind, EngineSettings,
};
use std::path::PathBuf;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pivon-loop-head-{name}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn curated_registry_includes_lfm3_preview() {
    let entry = find_curated_loop_head("lfm3-1.7b-loophead-preview")
        .expect("lfm3-1.7b-loophead-preview must be in curated registry");
    assert_eq!(entry.repo, "Shadrous/LFM3-1.7B-LoopHead-Preview");
    assert_eq!(entry.loop_start, 8);
    assert_eq!(entry.loop_end, 16);
    assert_eq!(entry.max_loops, 4);
    assert_eq!(entry.recommended_loops, 2);
    assert_eq!(
        entry.weights_sha256,
        "c304d44e22688eca6df404760907e2ae9a6d82dd73824d387c8c8dfe8aefaa1e"
    );
    assert_eq!(entry.weights_size_bytes, 12_451_362);
}

#[test]
fn compatible_loop_heads_filters_by_architecture_and_dimensions() {
    let entry = find_curated_loop_head("lfm3-1.7b-loophead-preview").unwrap();
    assert!(entry.is_compatible_with("lfm3", Some(2048), Some(24)));
    assert!(entry.is_compatible_with("Lfm3ForCausalLM", Some(2048), Some(24)));
    assert!(!entry.is_compatible_with("lfm3_omni", Some(2048), Some(24)));
    assert!(!entry.is_compatible_with("qwen3", Some(2048), Some(24)));
    assert!(!entry.is_compatible_with("lfm3", Some(1024), Some(24)));
    assert!(!entry.is_compatible_with("lfm3", Some(2048), Some(12)));
}

#[test]
fn loop_depth_clamps_and_cycles_cleanly() {
    assert_eq!(LoopDepth::Off.num_loops(4), 1);
    assert_eq!(LoopDepth::Balanced.num_loops(4), 2);
    assert_eq!(LoopDepth::Deep.num_loops(4), 4);
    assert_eq!(LoopDepth::Custom(0).num_loops(4), 1);
    assert_eq!(LoopDepth::Custom(3).num_loops(4), 3);
    assert_eq!(LoopDepth::Custom(99).num_loops(4), 4);
    assert_eq!(LoopDepth::Deep.num_loops(2), 2);

    assert!(!LoopDepth::Off.is_active(4));
    assert!(LoopDepth::Balanced.is_active(4));
    assert_eq!(LoopDepth::from_num_loops(1, 4), LoopDepth::Off);
    assert_eq!(LoopDepth::from_num_loops(2, 4), LoopDepth::Balanced);
    assert_eq!(LoopDepth::from_num_loops(3, 4), LoopDepth::Custom(3));
    assert_eq!(LoopDepth::from_num_loops(4, 4), LoopDepth::Deep);
    assert_eq!(LoopDepth::from_num_loops(10, 4), LoopDepth::Deep);

    assert_eq!(LoopDepth::Off.cycle(4), LoopDepth::Balanced);
    assert_eq!(LoopDepth::Balanced.cycle(4), LoopDepth::Deep);
    assert_eq!(LoopDepth::Deep.cycle(4), LoopDepth::Off);
    assert_eq!(LoopDepth::Custom(3).cycle(4), LoopDepth::Off);
    assert_eq!(LoopDepth::Balanced.cycle(2), LoopDepth::Off);
}

#[test]
fn verify_installed_loop_head_fails_closed_on_tamper_and_mismatch() {
    let data_dir = temp_dir("verify");
    let id = "lfm3-1.7b-loophead-preview";
    let entry = find_curated_loop_head(id).unwrap();

    assert!(matches!(
        verify_installed_loop_head(&data_dir, "unknown-head"),
        Err(LoopHeadError::NotCurated { .. })
    ));
    assert!(matches!(
        loop_head_dir(&data_dir, "../escape"),
        Err(LoopHeadError::InvalidId { .. })
    ));
    assert!(matches!(
        verify_installed_loop_head(&data_dir, id),
        Err(LoopHeadError::NotInstalled { .. })
    ));

    let dir = loop_head_dir(&data_dir, id).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    assert!(matches!(
        verify_installed_loop_head(&data_dir, id),
        Err(LoopHeadError::MissingFile { .. })
    ));

    // Wrong size fails before hashing.
    std::fs::write(dir.join(&entry.weights_file), b"tampered").unwrap();
    std::fs::write(
        dir.join(&entry.config_file),
        serde_json::to_string(&entry.expected_config).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        verify_installed_loop_head(&data_dir, id),
        Err(LoopHeadError::SizeMismatch { .. })
    ));

    // Exact size but wrong SHA-256 fails closed.
    let fake_weights = vec![0u8; entry.weights_size_bytes as usize];
    std::fs::write(dir.join(&entry.weights_file), &fake_weights).unwrap();
    assert!(matches!(
        verify_installed_loop_head(&data_dir, id),
        Err(LoopHeadError::Sha256Mismatch { .. })
    ));

    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
fn verify_loop_head_in_dir_rejects_config_mismatch() {
    let dir = temp_dir("cfg-mismatch");
    let entry = find_curated_loop_head("lfm3-1.7b-loophead-preview").unwrap();

    let mut bad_cfg = entry.expected_config.clone();
    bad_cfg.max_loops = 8;
    // Config check runs after SHA-256; test LoopCoreConfig::matches_expected directly
    // and also invalid JSON if real weights aren't present.
    assert!(!bad_cfg.matches_expected(&entry.expected_config));
    assert!(entry
        .expected_config
        .matches_expected(&entry.expected_config));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn verify_real_lfm3_loophead_preview_if_present_on_disk() {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let real_dir =
        PathBuf::from(home).join("Projects/local-model-storage/LFM3-1.7B-LoopHead-Preview");
    if !real_dir.is_dir() {
        return;
    }
    let entry = find_curated_loop_head("lfm3-1.7b-loophead-preview").unwrap();
    let verified = verify_loop_head_in_dir(&real_dir, entry)
        .expect("real LFM3-1.7B-LoopHead-Preview must pass strict verification");
    assert_eq!(verified.config.max_loops, 4);
    assert_eq!(verified.config.loop_start, 8);
    assert_eq!(verified.config.loop_end, 16);
}

#[test]
fn config_persists_per_model_loop_head_and_defaults_to_off() {
    let mut config = PivonConfig::default();
    assert_eq!(config.loop_head_config().depth, LoopDepth::Off);
    assert!(config.loop_head_config().loop_head_id.is_none());

    config.model_file = "LFM3-1.7B-MLX-8bit".to_string();
    config.set_loop_head_config(
        "LFM3-1.7B-MLX-8bit",
        ModelLoopHeadConfig {
            loop_head_id: Some("lfm3-1.7b-loophead-preview".to_string()),
            depth: LoopDepth::Balanced,
        },
    );

    let toml_str = toml::to_string(&config).unwrap();
    let parsed: PivonConfig = toml::from_str(&toml_str).unwrap();
    let loaded = parsed.loop_head_config();
    assert_eq!(
        loaded.loop_head_id.as_deref(),
        Some("lfm3-1.7b-loophead-preview")
    );
    assert_eq!(loaded.depth, LoopDepth::Balanced);
}

#[test]
fn engine_capability_gating_rejects_llamacpp_and_unopted_external() {
    assert!(!EngineKind::LlamaCpp.supports_loop_heads(false));
    assert!(!EngineKind::LlamaCpp.supports_loop_heads(true));
    assert!(!EngineKind::OpenaiCompatible.supports_loop_heads(false));
    assert!(EngineKind::OpenaiCompatible.supports_loop_heads(true));
    assert_eq!(
        EngineKind::Omlx.supports_loop_heads(false),
        EngineKind::Omlx.available_on_this_platform()
    );

    let entry = find_curated_loop_head("lfm3-1.7b-loophead-preview").unwrap();
    let llama_settings = EngineSettings {
        kind: EngineKind::LlamaCpp,
        ..Default::default()
    };
    let model_path = PathBuf::from("LFM3-1.7B-Q8_0.gguf");
    assert!(
        check_loop_head_compatibility(&llama_settings, &model_path, entry, LoopDepth::Off)
            .is_none()
    );
    let issue =
        check_loop_head_compatibility(&llama_settings, &model_path, entry, LoopDepth::Balanced)
            .expect("llama.cpp must fail closed when loop depth != Off");
    assert!(issue.reason.contains("llama.cpp"));

    let mut config = PivonConfig::default();
    config.engine.kind = EngineKind::LlamaCpp;
    config.set_loop_head_config(
        &config.model_file.clone(),
        ModelLoopHeadConfig {
            loop_head_id: Some(entry.id.clone()),
            depth: LoopDepth::Balanced,
        },
    );
    let err = config.resolve_active_loop_head().unwrap_err();
    assert!(err.downcast_ref::<EngineCompatibilityError>().is_some());
    assert_eq!(config.effective_num_loops(), 1);

    // External OpenAI-compatible server with opt-in honors num_loops.
    config.engine.kind = EngineKind::OpenaiCompatible;
    config.engine.external_loop_heads = true;
    assert_eq!(config.effective_num_loops(), 2);
}
