use super::*;
use serde_json::Value;
use std::collections::BTreeSet;

fn config(kind: EngineKind, chosen: &[(&str, &str)]) -> PivonConfig {
    let mut config = PivonConfig {
        model_file: "chat".to_owned(),
        ..PivonConfig::default()
    };
    config.engine.kind = kind;
    for (id, value) in chosen {
        config.set_engine_option(id, Some((*value).to_owned()));
    }
    config
}

fn caps(flags: &[&str]) -> LlamaCapabilities {
    LlamaCapabilities {
        flags: flags.iter().map(|flag| (*flag).to_owned()).collect(),
        ..LlamaCapabilities::default()
    }
}

fn args(config: &PivonConfig, planned: &[&str], caps: &LlamaCapabilities) -> Vec<String> {
    let mut args: Vec<String> = planned.iter().map(|arg| (*arg).to_owned()).collect();
    apply_args(&mut args, config, Some(caps));
    args
}

fn saved_omlx_settings(config: &PivonConfig, before: Option<&str>) -> anyhow::Result<Value> {
    let dir = std::env::temp_dir().join(format!("pivon-omlx-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir)?;
    let file = dir.join("model_settings.json");
    if let Some(before) = before {
        std::fs::write(&file, before)?;
    }
    let result = save_omlx_settings(config, &dir, "chat")
        .and_then(|()| Ok(serde_json::from_str(&std::fs::read_to_string(&file)?)?));
    let _ = std::fs::remove_dir_all(dir);
    result
}

#[test]
fn every_option_has_its_own_id_and_each_engine_has_some() {
    let ids: BTreeSet<_> = OPTIONS.iter().map(|option| option.id).collect();
    assert_eq!(ids.len(), OPTIONS.len());
    let build = caps(&["-ub", "--prio"]);
    let ids = |kind| -> Vec<&str> {
        options_for(kind, Some(&build))
            .map(|option| option.id)
            .collect()
    };
    assert_eq!(ids(EngineKind::LlamaCpp), ["llama-batch", "llama-priority"]);
    assert_eq!(ids(EngineKind::BonsaiLlama), ids(EngineKind::LlamaCpp));
    assert!(ids(EngineKind::Omlx).contains(&"omlx-kv-bits"));
    assert!(ids(EngineKind::Strata).contains(&"strata-kv"));
    assert!(ids(EngineKind::OpenaiCompatible).is_empty());
}

#[test]
fn untouched_options_change_nothing() {
    let build = caps(&["-ub", "-cram", "--swa-full"]);
    for kind in [EngineKind::LlamaCpp, EngineKind::Omlx, EngineKind::Strata] {
        let config = config(kind, &[]);
        assert_eq!(args(&config, &["-ub", "256"], &build), ["-ub", "256"]);
        assert!(environment(&config).is_empty());
    }
    // An earlier choice goes; what oMLX does then is its own business.
    let before = r#"{"version":4,"models":{"chat":{"top_k":1,"turboquant_kv_enabled":true,"turboquant_kv_bits":6}}}"#;
    let saved = saved_omlx_settings(&config(EngineKind::Omlx, &[]), Some(before)).unwrap();
    assert_eq!(saved["models"]["chat"], serde_json::json!({"top_k": 1}));
}

#[test]
fn a_choice_replaces_the_planned_value_when_the_build_has_the_flag() {
    let chosen = config(
        EngineKind::LlamaCpp,
        &[
            ("llama-batch", "1024"),
            ("llama-swa-full", ON),
            ("llama-threads", "4"),
            ("llama-priority", "99"),
        ],
    );
    let build = caps(&["-ub", "--swa-full", "--prio"]);
    assert_eq!(
        args(&chosen, &["-ub", "256", "--no-warmup"], &build),
        ["-ub", "1024", "--no-warmup", "--swa-full"],
        "no -t in this build, and 99 is not a priority"
    );
}

#[test]
fn choices_belong_to_one_model() {
    let mut config = config(EngineKind::LlamaCpp, &[("llama-batch", "1024")]);
    config.model_file = "another".to_owned();
    assert!(config.engine_option_values().is_empty());
    config.model_file = "chat".to_owned();
    config.set_engine_option("llama-batch", None);
    assert!(config.engine_options.is_empty());
}

#[test]
fn omlx_options_go_where_omlx_reads_them_and_other_settings_stay() {
    let chosen = config(
        EngineKind::Omlx,
        &[
            ("omlx-speculation", "dflash"),
            ("omlx-draft-model", "/drafts/small"),
            ("omlx-kv-bits", "6"),
            ("omlx-gdn-storage", "true"),
        ],
    );
    let before = r#"{"version":4,"models":{"other":{"temperature":0.5},"chat":{"top_k":1,"mtp_enabled":true}}}"#;
    let saved = saved_omlx_settings(&chosen, Some(before)).unwrap();
    assert_eq!(saved["models"]["other"]["temperature"], 0.5);
    let chat = &saved["models"]["chat"];
    assert_eq!(chat["top_k"], 1);
    assert!(chat.get("mtp_enabled").is_none());
    assert_eq!(chat["dflash_enabled"], true);
    assert_eq!(chat["dflash_draft_model"], "/drafts/small");
    assert_eq!(chat["turboquant_kv_bits"], 6.0);
    assert_eq!(
        environment(&chosen),
        [("OMLX_GDN_SSD_SPLIT_ENABLED".to_owned(), "true".to_owned())]
    );
}

#[test]
fn omlx_options_that_clash_are_refused_with_a_reason() {
    let clash = config(
        EngineKind::Omlx,
        &[("omlx-speculation", "mtp"), ("omlx-moe-resident", "0.5")],
    );
    assert!(problem(&clash).is_some());
    assert!(saved_omlx_settings(&clash, None).is_err());
}
