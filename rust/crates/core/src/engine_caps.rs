//! What a llama-server binary supports, read from its own `--help`.
//!
//! llama.cpp adds, renames and removes flags between builds. The planner
//! (`crate::tuning`) only passes a flag the selected binary lists, so a user
//! on an older or newer build gets the best settings that build understands
//! instead of a server that refuses to start.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlamaCapabilities {
    /// Build number from `--version` (`build 12387`).
    pub build: Option<u32>,
    /// Every flag spelling the help lists (`-ngl`, `--n-gpu-layers`, ...).
    pub flags: BTreeSet<String>,
    /// Allowed KV cache types (`f16`, `q8_0`, `q4_0`, ...).
    pub kv_types: BTreeSet<String>,
    /// Speculative decoding types (`draft-mtp`, `ngram-mod`, ...).
    pub spec_types: BTreeSet<String>,
}

impl LlamaCapabilities {
    pub fn has(&self, flag: &str) -> bool {
        self.flags.contains(flag)
    }

    pub fn kv_type(&self, kind: &str) -> bool {
        self.kv_types.contains(kind)
    }

    pub fn spec_type(&self, kind: &str) -> bool {
        self.spec_types.contains(kind)
    }
}

/// Parse `--help` and `--version` output.
pub fn parse_help(help: &str, version: &str) -> LlamaCapabilities {
    let mut caps = LlamaCapabilities {
        build: parse_build(version).or_else(|| parse_build(help)),
        ..LlamaCapabilities::default()
    };
    let lines: Vec<&str> = help.lines().collect();
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        // Flag lines start at column 0 with a dash; descriptions are indented.
        if line.starts_with('-') {
            let spec = flag_spec(trimmed);
            for token in spec.split([',', ' ']) {
                let token = token.trim();
                if token.starts_with('-') && token.len() > 1 && !token.starts_with("--[") {
                    caps.flags.insert(token.to_string());
                }
            }
            if spec.contains("--spec-type") {
                if let Some(list) = spec.split_whitespace().nth(1) {
                    caps.spec_types
                        .extend(list.split(',').map(|kind| kind.trim().to_string()));
                }
            }
            if spec.contains("--cache-type-k") {
                // "allowed values: f32, f16, ..." may wrap onto the next line.
                let mut text = String::new();
                for follow in lines.iter().skip(index + 1).take(4) {
                    if follow.starts_with('-') {
                        break;
                    }
                    text.push_str(follow.trim());
                    text.push(' ');
                }
                if let Some(rest) = text.split("allowed values:").nth(1) {
                    let values = rest.split('(').next().unwrap_or(rest);
                    caps.kv_types.extend(
                        values
                            .split(',')
                            .map(|kind| kind.trim().to_string())
                            .filter(|kind| !kind.is_empty() && !kind.contains(' ')),
                    );
                }
            }
        }
    }
    caps
}

/// The flag part of a help line: everything before the first run of spaces
/// that does not follow a comma (`-ngl,  --gpu-layers N   description`).
fn flag_spec(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut index = 0;
    while let Some(offset) = line[index..].find("  ") {
        let at = index + offset;
        let before = line[..at].trim_end().as_bytes().last().copied();
        if before != Some(b',') {
            return &line[..at];
        }
        index = at + 2;
        while index < bytes.len() && bytes[index] == b' ' {
            index += 1;
        }
    }
    line
}

fn parse_build(text: &str) -> Option<u32> {
    let rest = text.split("build ").nth(1)?;
    rest.split(|c: char| !c.is_ascii_digit())
        .next()
        .filter(|digits| !digits.is_empty())?
        .parse()
        .ok()
}

type CacheKey = (PathBuf, u64, Option<SystemTime>);
type Probed = (Instant, Option<LlamaCapabilities>);

/// A first start can be slow (macOS checks new programs), so a build that did
/// not answer is asked again, but not on every call.
const RETRY_AFTER: Duration = Duration::from_secs(30);

fn cache() -> &'static Mutex<HashMap<CacheKey, Probed>> {
    static CACHE: std::sync::OnceLock<Mutex<HashMap<CacheKey, Probed>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Capabilities of `program`, probed once per binary (keyed by path, size
/// and modification time) and cached for the life of the process. `None`
/// when the binary cannot be run or prints no help; callers then use only
/// the arguments every build knows.
pub fn probe(program: &Path) -> Option<LlamaCapabilities> {
    let metadata = std::fs::metadata(program).ok()?;
    let key = (
        program.to_path_buf(),
        metadata.len(),
        metadata.modified().ok(),
    );
    if let Some((at, caps)) = cache().lock().ok()?.get(&key) {
        if caps.is_some() || at.elapsed() < RETRY_AFTER {
            return caps.clone();
        }
    }
    let caps = run_for_output(program, "--help")
        .map(|help| {
            let version = run_for_output(program, "--version").unwrap_or_default();
            parse_help(&help, &version)
        })
        .filter(|caps| caps.has("-m") || caps.has("--model"));
    if let Ok(mut cache) = cache().lock() {
        cache.insert(key, (Instant::now(), caps.clone()));
    }
    caps
}

/// Run `program arg` with a deadline; stdout and stderr are combined because
/// builds differ in where they print help.
fn run_for_output(program: &Path, arg: &str) -> Option<String> {
    let mut command = std::process::Command::new(program);
    command
        .arg(arg)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let mut stderr = child.stderr.take()?;
    let out = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    let err = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut text = out.join().ok()?;
    text.push_str(&err.join().ok()?);
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HELP: &str = "\
-t,    --threads N                      number of CPU threads to use during generation (default: -1)
-c,    --ctx-size N                     size of the prompt context (default: 0, 0 = loaded from model)
-fa,   --flash-attn [on|off|auto]       set Flash Attention use ('on', 'off', or 'auto', default: 'auto')
-ctk,  --cache-type-k TYPE              KV cache data type for K
                                        allowed values: f32, f16, bf16, f8_e4m3, q8_0, q4_0, q4_1, iq4_nl,
                                        q5_0, q5_1
                                        (default: f16)
-ctv,  --cache-type-v TYPE              KV cache data type for V
-ncmoe, --n-cpu-moe N                   keep the Mixture of Experts (MoE) weights of the first N layers in the
-ngl,  --gpu-layers, --n-gpu-layers N   max. number of layers to store in VRAM, either an exact number,
-fit,  --fit [on|off]                   whether to adjust unset arguments to fit in device memory ('on' or
-fitt, --fit-target MiB0,MiB1,MiB2,...
--spec-draft-model, -md, --model-draft FNAME
--spec-type none,draft-simple,draft-mtp,ngram-mod
                                        comma-separated list of types of speculative decoding to use (default:
-m,    --model FNAME                    model path
--warmup, --no-warmup                   whether to perform warmup with an empty run (default: enabled)
";

    #[test]
    fn reads_flags_kv_types_and_speculative_types_from_help() {
        let caps = parse_help(HELP, "version: 1.0.0-dev (build 12387, commit a956a852c)");
        assert_eq!(caps.build, Some(12387));
        for flag in [
            "-ngl",
            "--n-gpu-layers",
            "-c",
            "-fa",
            "-ctk",
            "-ctv",
            "--n-cpu-moe",
            "-fit",
            "--fit-target",
            "-md",
            "--spec-type",
            "--no-warmup",
            "-m",
        ] {
            assert!(caps.has(flag), "{flag}");
        }
        assert!(!caps.has("--cpu-moe"));
        assert!(caps.kv_type("q8_0") && caps.kv_type("q4_0") && caps.kv_type("q5_1"));
        assert!(caps.spec_type("draft-mtp"));
        assert!(!caps.spec_type("draft-eagle3"));
    }

    #[test]
    fn old_builds_without_new_flags_report_them_missing() {
        let caps = parse_help(
            "-m,    --model FNAME   model path\n-ngl,  --n-gpu-layers N   layers\n",
            "version: 4000 (abc)",
        );
        assert!(caps.has("-ngl"));
        assert!(!caps.has("-fit"));
        assert!(caps.kv_types.is_empty());
        assert_eq!(caps.build, None);
    }

    #[test]
    fn missing_binary_has_no_capabilities() {
        assert_eq!(probe(Path::new("/definitely/not/llama-server")), None);
    }
}

#[cfg(test)]
mod live {
    /// Set PIVON_LLAMA_SERVER to a llama-server binary to check parsing.
    #[test]
    fn real_binary_capabilities_when_provided() {
        let Ok(path) = std::env::var("PIVON_LLAMA_SERVER") else {
            return;
        };
        let caps = super::probe(std::path::Path::new(&path)).expect("capabilities");
        for flag in [
            "-ngl",
            "-c",
            "-fa",
            "-ctk",
            "-ctv",
            "--n-cpu-moe",
            "-fit",
            "-fitt",
            "-md",
        ] {
            assert!(caps.has(flag), "{flag}");
        }
        assert!(caps.kv_type("q8_0") && caps.kv_type("q4_0"));
        assert!(caps.spec_type("draft-mtp"));
        eprintln!(
            "build {:?}, {} flags, kv {:?}",
            caps.build,
            caps.flags.len(),
            caps.kv_types
        );
    }
}
