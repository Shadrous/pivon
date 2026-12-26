use super::*;
use crate::hardware::GpuFacts;

fn folder(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "pivon-strata-{label}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A pack whose manifest entry sits at `entry` and whose manifest is last.
pub(crate) fn pack_bytes(manifest: &Value, entry: usize) -> Vec<u8> {
    let packed = ruzstd::encoding::compress_to_vec(
        manifest.to_string().as_bytes(),
        ruzstd::encoding::CompressionLevel::Fastest,
    );
    let mut bytes = vec![0_u8; 4096];
    bytes[..8].copy_from_slice(MAGIC);
    bytes[entry..entry + 8].copy_from_slice(&4096_u64.to_le_bytes());
    bytes[entry + 8..entry + 16].copy_from_slice(&(packed.len() as u64).to_le_bytes());
    bytes.extend(packed);
    bytes
}

fn write_model(dir: &Path, arch: &str) -> PathBuf {
    let pack = dir.join("Model-SQ-10.strata");
    let manifest =
        json!({"arch": arch, "build": "SQ-10", "config": {"text_config": {"hidden_size": 8}}});
    std::fs::write(&pack, pack_bytes(&manifest, 0x10)).unwrap();
    std::fs::write(dir.join("tokenizer.json"), b"{}").unwrap();
    std::fs::write(dir.join("chat_template.jinja"), b"").unwrap();
    pack
}

#[test]
fn reads_the_manifest_in_both_header_layouts() {
    let dir = folder("layouts");
    for entry in [0x10, 0x20] {
        let path = dir.join(format!("m{entry}.strata"));
        let manifest = json!({"arch": "inkling2_loop", "build": "SQ-10", "config": {"a": 1}});
        std::fs::write(&path, pack_bytes(&manifest, entry)).unwrap();
        let pack = read_pack(&path).unwrap();
        assert_eq!(pack.architecture, "inkling2_loop");
        assert_eq!(pack.build.as_deref(), Some("SQ-10"));
        assert_eq!(pack.config["a"], 1);
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_unfinished_download_is_refused() {
    let dir = folder("cut");
    let pack = write_model(&dir, "inkling2_loop");
    let whole = std::fs::read(&pack).unwrap();
    std::fs::write(&pack, &whole[..whole.len() - 4]).unwrap();
    let error = open_supported(&dir).unwrap_err().to_string();
    assert!(error.contains("not fully downloaded"), "{error}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn only_supported_architectures_with_their_tokenizer_open() {
    let dir = folder("arch");
    write_model(&dir, "hy4flash");
    let error = open_supported(&dir).unwrap_err().to_string();
    assert!(error.contains("hy4flash"), "{error}");

    write_model(&dir, "inkling2_loop");
    // The image reader is not a second model.
    std::fs::write(dir.join("Model-Vision-v2.strata"), b"x").unwrap();
    open_supported(&dir).unwrap();

    std::fs::remove_file(dir.join("tokenizer.json")).unwrap();
    let error = open_supported(&dir).unwrap_err().to_string();
    assert!(error.contains("tokenizer.json"), "{error}");
    std::fs::write(dir.join("Other.strata"), b"x").unwrap();
    assert!(find_pack(&dir).is_err());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_run_config_names_the_pack_and_the_drafter_choice() {
    let dir = folder("run");
    write_model(&dir, "inkling2_loop");
    let pack = open_supported(&dir).unwrap();
    let install = StrataInstall {
        root: dir.join("engines").join("strata"),
    };
    let options = ["--kv".to_owned(), "fp8".to_owned()];
    let read = |draft| -> Value {
        let path = write_run_config(&install, &pack, "Inkling", 16_384, draft, &options).unwrap();
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    };
    std::fs::create_dir_all(install.state_dir()).unwrap();
    std::fs::write(install.log_path(), "last run: out of memory").unwrap();
    let config = read(true);
    assert_eq!(last_log_line(&install), None);
    assert_eq!(config["args"][4], "--kv");
    assert_eq!(config["args"][1], json!(pack.path));
    assert_eq!(config["args"][3], "16384");
    assert_eq!(config["model_name"], "Inkling");
    assert_eq!(config["drafting"], "dflash2");
    assert_eq!(read(false)["drafting"], "off");
    assert!(!install.is_complete());
    let _ = std::fs::remove_dir_all(dir);
}

fn unified(ram_mb: u64) -> MachineFacts {
    MachineFacts {
        gpu: Some(GpuFacts {
            name: None,
            total_mb: ram_mb * 70 / 100,
            free_mb: 0,
        }),
        unified_memory: true,
        ram_total_mb: Some(ram_mb),
        ram_available_mb: None,
        physical_cores: None,
    }
}

fn card(card_mb: u64, ram_mb: u64) -> MachineFacts {
    MachineFacts {
        gpu: Some(GpuFacts {
            name: None,
            total_mb: card_mb,
            free_mb: 0,
        }),
        unified_memory: false,
        ..unified(ram_mb)
    }
}

const SQ10: u64 = 10_471_526_400;
const SQ15: u64 = 14_348_316_672;
const SQ20: u64 = 19_374_768_128;
const DRAFTER: u64 = 551_600_700;

#[test]
fn fit_follows_stratas_published_hardware_table() {
    let fit = |bytes, machine: &MachineFacts| assess(bytes, DRAFTER, machine).unwrap().fit;
    // Macs: SQ-10 on 16 GB, SQ-15 on 24 GB, SQ-20 on 32 GB.
    assert_eq!(fit(SQ10, &unified(8_192)), FitClass::TooBig);
    assert_eq!(fit(SQ10, &unified(16_384)), FitClass::Fits);
    assert_eq!(fit(SQ15, &unified(16_384)), FitClass::TooBig);
    assert_eq!(fit(SQ15, &unified(24_576)), FitClass::Fits);
    assert_eq!(fit(SQ20, &unified(32_768)), FitClass::Fits);
    // Cards: resident on 16 GB, shared with system memory on 8 GB.
    assert_eq!(fit(SQ10, &card(16_384, 32_768)), FitClass::Fits);
    assert_eq!(fit(SQ10, &card(8_192, 16_384)), FitClass::FitsWithTricks);
    assert_eq!(fit(SQ20, &card(8_192, 16_384)), FitClass::TooBig);
}

#[test]
fn missing_telemetry_gives_no_answer() {
    let mut machine = unified(16_384);
    machine.ram_total_mb = None;
    assert_eq!(assess(SQ10, 0, &machine), None);
    let mut machine = card(8_192, 16_384);
    machine.gpu = None;
    assert_eq!(assess(SQ10, 0, &machine), None);
}

#[test]
fn requests_carry_the_effort_and_the_thinking_budget() {
    let dir = folder("effort");
    write_model(&dir, "inkling2_loop");
    let mut config = crate::config::PivonConfig {
        model_path: dir.parent().unwrap().to_path_buf(),
        model_file: dir.file_name().unwrap().to_string_lossy().into_owned(),
        thinking_level: 1,
        context_length: 32_768,
        thinking_budgets: Some([512, 1536, 4096]),
        ..Default::default()
    };
    config.engine.kind = crate::engines::EngineKind::Strata;
    assert_eq!(config.chat_template_kwargs()["reasoning_effort"], "low");
    let fields = config.generation_request_fields();
    assert_eq!(fields["thinking_budget_tokens"], 512);
    assert!(!fields.contains_key("reasoning_budget_message"));
    config.disable_thinking = true;
    assert_eq!(config.chat_template_kwargs()["reasoning_effort"], "none");
    assert_eq!(
        config.internal_task_template_kwargs()["reasoning_effort"],
        "none"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_mac_recommendation_matches_the_context_the_engine_allocates() {
    // SQ-10 on a 16 GiB Mac: the engine shrank 32768 to 11264.
    let fit = assess(SQ10, DRAFTER, &unified(16_384)).unwrap();
    assert_eq!(fit.fit, FitClass::Fits);
    assert!(
        (8_192..=12_288).contains(&fit.recommended_context),
        "{}",
        fit.recommended_context
    );
}

#[test]
fn requests_use_the_context_the_engine_reports() {
    let model = folder("served");
    record_served_context(&model, 32_768, &serde_json::json!({"max_context": 11_264}));
    assert_eq!(served_context(&model, 32_768), 11_264);
    assert_eq!(served_context(&model, 8_192), 8_192);
    // Zero means the engine is restarting; the last real number stays.
    record_served_context(&model, 32_768, &serde_json::json!({"max_context": 0}));
    assert_eq!(served_context(&model, 32_768), 11_264);
    // It gave all it was asked for, so a larger setting is not held back.
    record_served_context(&model, 8_192, &serde_json::json!({"max_context": 8_192}));
    assert_eq!(served_context(&model, 8_192), 8_192);
    assert_eq!(served_context(&model, 32_768), 32_768);
    let _ = std::fs::remove_dir_all(model);
}
