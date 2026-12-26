//! Expert options of the engines Pivon runs, one table for all of them.
//!
//! Settings > Advanced shows the entries of the active engine, and the launch
//! code hands the chosen ones to it. A choice is stored per model as
//! `id -> value`. An option left alone is not stored and not passed on, so the
//! engine and Pivon's planner keep their own defaults. To offer another flag,
//! add an entry here.

mod omlx;

use crate::config::PivonConfig;
use crate::engine_caps::LlamaCapabilities;
use crate::engines::EngineKind;
use std::collections::BTreeMap;

pub(crate) use omlx::save_omlx_settings;

/// The choices for one model: option id to value.
pub type OptionValues = BTreeMap<String, String>;

/// Value of an option that is simply switched on.
pub const ON: &str = "on";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionInput {
    /// Values with their labels. The default comes on top of these.
    Choice(&'static [(&'static str, &'static str)]),
    Folder,
    File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pass {
    /// `flag value`
    Value(&'static str),
    /// `flag` alone
    Switch(&'static str),
    /// The value is itself the flag.
    Flag,
    /// An environment variable of the engine.
    Env(&'static str),
    /// Written to oMLX's settings file (`omlx.rs`).
    OmlxFile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineOption {
    pub id: &'static str,
    pub label: &'static str,
    /// What it does and what can go wrong.
    pub help: &'static str,
    pub input: OptionInput,
    engine: Engine,
    pass: Pass,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Engine {
    /// llama.cpp and the Bonsai build of it.
    LlamaServer,
    Omlx,
    Strata,
    /// Strata where it runs on a graphics card, not on Macs.
    StrataCard,
}

const SWITCH: OptionInput = OptionInput::Choice(&[(ON, "On")]);

const OPTIONS: &[EngineOption] = &[
    // llama.cpp and Bonsai
    EngineOption {
        id: "llama-batch",
        label: "Prompt batch",
        help: "How many tokens of the prompt are read at once. Larger is faster but needs more memory, and the model may stop loading.",
        input: OptionInput::Choice(&[("256", "256"), ("512", "512"), ("1024", "1024"), ("2048", "2048")]),
        engine: Engine::LlamaServer,
        pass: Pass::Value("-ub"),
    },
    EngineOption {
        id: "llama-draft-tokens",
        label: "Tokens to guess at once",
        help: "Used only when Prediction head is on and a draft file is found. More helps with predictable text such as code and slows down the rest.",
        input: OptionInput::Choice(&[("2", "2"), ("4", "4"), ("8", "8"), ("16", "16")]),
        engine: Engine::LlamaServer,
        pass: Pass::Value("--spec-draft-n-max"),
    },
    EngineOption {
        id: "llama-load",
        label: "Model loading",
        help: "Lock keeps the whole model in memory, so it cannot be swapped out, and can leave other apps short of memory.",
        input: OptionInput::Choice(&[("mmap", "Map"), ("mlock", "Lock"), ("dio", "Direct"), ("none", "Plain")]),
        engine: Engine::LlamaServer,
        pass: Pass::Value("-lm"),
    },
    EngineOption {
        id: "llama-cache-ram",
        label: "Memory for earlier chats",
        help: "Memory for the prompts of other conversations, so going back to one is quick. It comes on top of the model.",
        input: OptionInput::Choice(&[("0", "Off"), ("512", "512 MB"), ("2048", "2 GB"), ("8192", "8 GB")]),
        engine: Engine::LlamaServer,
        pass: Pass::Value("-cram"),
    },
    EngineOption {
        id: "llama-checkpoints",
        label: "Context checkpoints",
        help: "Saved points the engine can go back to when earlier text changes. More means less reading again and more memory.",
        input: OptionInput::Choice(&[("8", "8"), ("64", "64"), ("128", "128")]),
        engine: Engine::LlamaServer,
        pass: Pass::Value("-ctxcp"),
    },
    EngineOption {
        id: "llama-cache-reuse",
        label: "Reuse moved text",
        help: "Reuse stretches of at least this many tokens after the text before them changed. Not every model supports it, and answers can differ slightly.",
        input: OptionInput::Choice(&[("64", "64"), ("256", "256"), ("1024", "1024")]),
        engine: Engine::LlamaServer,
        pass: Pass::Value("--cache-reuse"),
    },
    EngineOption {
        id: "llama-swa-full",
        label: "Full sliding-window cache",
        help: "For models with a sliding window: remember everything instead of the last part. Avoids reading again, but needs much more memory.",
        input: SWITCH,
        engine: Engine::LlamaServer,
        pass: Pass::Switch("--swa-full"),
    },
    EngineOption {
        id: "llama-threads",
        label: "Processor threads",
        help: "Matters when part of the model runs on the processor. More than the number of fast cores is usually slower.",
        input: OptionInput::Choice(&[("2", "2"), ("4", "4"), ("6", "6"), ("8", "8"), ("12", "12")]),
        engine: Engine::LlamaServer,
        pass: Pass::Value("-t"),
    },
    EngineOption {
        id: "llama-priority",
        label: "Process priority",
        help: "A higher priority can make other apps stutter while the model answers.",
        input: OptionInput::Choice(&[("-1", "Low"), ("1", "Medium"), ("2", "High")]),
        engine: Engine::LlamaServer,
        pass: Pass::Value("--prio"),
    },
    // oMLX
    EngineOption {
        id: omlx::SPECULATION,
        label: "Speculative decoding",
        help: "Guess several tokens at once. MTP uses a prediction head inside the model, DFlash a draft model, Assistant a separate helper for some image-reading models. Models without support run as usual.",
        input: OptionInput::Choice(&[(omlx::MTP, "MTP"), (omlx::DFLASH, "DFlash"), (omlx::VLM_MTP, "Assistant")]),
        engine: Engine::Omlx,
        pass: Pass::OmlxFile,
    },
    EngineOption {
        id: omlx::DRAFT_MODEL,
        label: "Draft model folder",
        help: "For DFlash or Assistant. DFlash also finds a draft model that came with the chat model.",
        input: OptionInput::Folder,
        engine: Engine::Omlx,
        pass: Pass::OmlxFile,
    },
    EngineOption {
        id: omlx::KV_BITS,
        label: "Compress conversation memory",
        help: "TurboQuant: fewer bits need less memory for long chats. Below 4 bits answers can get worse.",
        input: OptionInput::Choice(&[("8", "8-bit"), ("6", "6-bit"), ("4", "4-bit"), ("3", "3-bit"), ("2", "2-bit")]),
        engine: Engine::Omlx,
        pass: Pass::OmlxFile,
    },
    EngineOption {
        id: omlx::KV_LAST_LAYER,
        label: "Compress the last layer too",
        help: "Used only when conversation memory is compressed. It can corrupt the answers of sensitive models.",
        input: SWITCH,
        engine: Engine::Omlx,
        pass: Pass::OmlxFile,
    },
    EngineOption {
        id: omlx::PREFILL,
        label: "Faster prompt reading",
        help: "Neural Engine works with Qwen3.5 and similar models, takes extra memory and stops other models from loading. INT8 needs an M5 or newer and changes answers slightly.",
        input: OptionInput::Choice(&[(omlx::NEURAL_ENGINE, "Neural Engine"), (omlx::INT8, "INT8")]),
        engine: Engine::Omlx,
        pass: Pass::OmlxFile,
    },
    EngineOption {
        id: omlx::SPARSE_KEEP,
        label: "Read only part of long prompts",
        help: "Experimental. A small model picks the share of a long prompt that is read; the rest is skipped, so details can be missed.",
        input: OptionInput::Choice(&[("0.1", "10%"), ("0.2", "20%"), ("0.3", "30%"), ("0.5", "50%")]),
        engine: Engine::Omlx,
        pass: Pass::OmlxFile,
    },
    EngineOption {
        id: omlx::SPARSE_MODEL,
        label: "Small model folder",
        help: "Picks the parts for the option above. It must use the same tokenizer as the chat model.",
        input: OptionInput::Folder,
        engine: Engine::Omlx,
        pass: Pass::OmlxFile,
    },
    EngineOption {
        id: omlx::MOE_RESIDENT,
        label: "Keep only some experts in memory",
        help: "For mixture-of-experts models larger than the memory: the rest is read from the SSD when needed, which makes answers slower.",
        input: OptionInput::Choice(&[("0.25", "25%"), ("0.5", "50%"), ("0.75", "75%")]),
        engine: Engine::Omlx,
        pass: Pass::OmlxFile,
    },
    EngineOption {
        id: "omlx-gdn-storage",
        label: "Saved state of linear attention",
        help: "Where the state of models with linear attention, such as Qwen3.5, is kept between turns.",
        input: OptionInput::Choice(&[("true", "On the SSD"), ("false", "With the cache")]),
        engine: Engine::Omlx,
        pass: Pass::Env("OMLX_GDN_SSD_SPLIT_ENABLED"),
    },
    EngineOption {
        id: omlx::GRAMMAR,
        label: "Answer grammar file",
        help: "An EBNF grammar every answer has to follow. Tools and normal chat stop working unless the grammar allows them.",
        input: OptionInput::File,
        engine: Engine::Omlx,
        pass: Pass::OmlxFile,
    },
    // Strata
    EngineOption {
        id: "strata-kv",
        label: "Conversation memory format",
        help: "FP8 needs half the memory of FP16 and can change answers slightly.",
        input: OptionInput::Choice(&[("fp16", "FP16"), ("fp8", "FP8")]),
        engine: Engine::Strata,
        pass: Pass::Value("--kv"),
    },
    EngineOption {
        id: "strata-kv-offload",
        label: "Move conversation memory out",
        help: "Keeps part of the conversation in ordinary memory instead of on the graphics card. Longer chats fit, but answers get slower.",
        input: OptionInput::Choice(&[("on", "On"), ("off", "Off")]),
        engine: Engine::Strata,
        pass: Pass::Value("--kv-offload"),
    },
    EngineOption {
        id: "strata-kv-prealloc",
        label: "Reserve conversation memory at start",
        help: "NVIDIA only. Nothing grows while the model answers, but it does not start when the card is too full.",
        input: SWITCH,
        engine: Engine::StrataCard,
        pass: Pass::Switch("--kv-prealloc"),
    },
    EngineOption {
        id: "strata-turbo",
        label: "Speed preset",
        help: "Faster kernels on supported cards. Answers differ slightly.",
        input: OptionInput::Choice(&[("--fast-kernels", "Fast"), ("--turbo", "Turbo"), ("--turbo-max", "Turbo max")]),
        engine: Engine::StrataCard,
        pass: Pass::Flag,
    },
];

/// The options `kind` offers here. For llama.cpp and Bonsai, `caps` limits them
/// to what the installed build lists in its help.
pub fn options_for(
    kind: EngineKind,
    caps: Option<&LlamaCapabilities>,
) -> impl Iterator<Item = &'static EngineOption> + '_ {
    OPTIONS.iter().filter(move |option| match option.engine {
        Engine::LlamaServer => {
            kind.is_llama_server()
                && match option.pass {
                    Pass::Value(flag) | Pass::Switch(flag) => {
                        caps.is_some_and(|caps| caps.has(flag))
                    }
                    _ => false,
                }
        }
        Engine::Omlx => kind == EngineKind::Omlx,
        Engine::Strata => kind == EngineKind::Strata,
        Engine::StrataCard => kind == EngineKind::Strata && !cfg!(target_os = "macos"),
    })
}

/// Why the engine would refuse or ignore the chosen options together.
pub fn problem(config: &PivonConfig) -> Option<&'static str> {
    (config.engine.kind == EngineKind::Omlx)
        .then(|| omlx::problem(config.engine_option_values()))
        .flatten()
}

impl EngineOption {
    /// The stored value, unless it is not one this option offers.
    fn value<'a>(&self, values: &'a OptionValues) -> Option<&'a str> {
        let value = values.get(self.id)?.as_str();
        match self.input {
            OptionInput::Choice(choices) => choices.iter().any(|(known, _)| *known == value),
            OptionInput::Folder | OptionInput::File => !value.is_empty(),
        }
        .then_some(value)
    }
}

/// Add the chosen command-line options to `args`, replacing a value Pivon's
/// planner put there.
pub(crate) fn apply_args(
    args: &mut Vec<String>,
    config: &PivonConfig,
    caps: Option<&LlamaCapabilities>,
) {
    let values = config.engine_option_values();
    for option in options_for(config.engine.kind, caps) {
        let Some(value) = option.value(values) else {
            continue;
        };
        match option.pass {
            Pass::Value(flag) => match args.iter().position(|arg| arg == flag) {
                Some(at) if at + 1 < args.len() => args[at + 1] = value.to_owned(),
                _ => args.extend([flag.to_owned(), value.to_owned()]),
            },
            Pass::Switch(flag) => args.push(flag.to_owned()),
            Pass::Flag => args.push(value.to_owned()),
            Pass::Env(_) | Pass::OmlxFile => {}
        }
    }
}

/// The chosen options that travel in the environment.
pub(crate) fn environment(config: &PivonConfig) -> Vec<(String, String)> {
    let values = config.engine_option_values();
    options_for(config.engine.kind, None)
        .filter_map(|option| match option.pass {
            Pass::Env(name) => Some((name.to_owned(), option.value(values)?.to_owned())),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests;
