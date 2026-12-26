//! Strata (<https://github.com/Niko1221/Strata>, MIT): packs, launch files and
//! hardware fit.
//!
//! Strata only runs models converted to its own `.strata` packs, and only the
//! architectures it has an engine for. Pivon ships the Inkling 2 engine, the
//! one family that fits consumer hardware. A model is a folder holding one
//! pack, its tokenizer files and, optionally, the DFlash 2 drafter.

use crate::hardware::MachineFacts;
use crate::tuning::FitClass;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Architectures the installed Strata engine runs.
pub const SUPPORTED_ARCHITECTURES: &[&str] = &["inkling2_loop"];
/// File name Strata looks for beside the pack.
pub const DRAFTER_FILE: &str = "dflash2.safetensors";

const MAGIC: &[u8; 8] = b"STRATA\x00\x01";
/// The manifest entry (offset, length) sits here in the 4 KiB and the 16 KiB
/// header layouts.
const MANIFEST_ENTRIES: [u64; 2] = [0x10, 0x20];
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
const MAX_MANIFEST_BYTES: u64 = 64 * 1024 * 1024;

/// What a pack says about itself.
#[derive(Debug, Clone, PartialEq)]
pub struct StrataPack {
    pub path: PathBuf,
    pub file_bytes: u64,
    pub architecture: String,
    /// Strata's name for the quantization, such as `SQ-10`.
    pub build: Option<String>,
    /// The model's own `config.json`.
    pub config: Value,
}

/// The one model pack in `folder`. The optional image reader is a separate
/// `.strata` file with `Vision` in its name.
pub fn find_pack(folder: &Path) -> Result<Option<PathBuf>> {
    let mut packs: Vec<PathBuf> = std::fs::read_dir(folder)
        .with_context(|| format!("cannot read {}", folder.display()))?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            path.is_file() && name.ends_with(".strata") && !name.contains("vision")
        })
        .collect();
    if packs.len() > 1 {
        packs.sort();
        bail!(
            "{} holds {} Strata packs; keep one per folder",
            folder.display(),
            packs.len()
        );
    }
    Ok(packs.pop())
}

/// Read a pack's manifest. An unfinished download fails here, because the
/// manifest can sit at the very end of the file.
pub fn read_pack(path: &Path) -> Result<StrataPack> {
    let mut file =
        std::fs::File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let file_bytes = file.metadata()?.len();
    let mut header = [0_u8; 0x30];
    file.read_exact(&mut header)
        .context("the Strata pack is too short")?;
    if &header[..8] != MAGIC {
        bail!("{} is not a Strata pack", path.display());
    }
    for entry in MANIFEST_ENTRIES {
        let at = entry as usize;
        let number =
            |from: usize| u64::from_le_bytes(header[from..from + 8].try_into().unwrap_or_default());
        let (offset, length) = (number(at), number(at + 8));
        let in_file = offset
            .checked_add(length)
            .is_some_and(|end| end <= file_bytes);
        if !(4..=MAX_MANIFEST_BYTES).contains(&length) || !in_file {
            continue;
        }
        let mut packed = vec![0_u8; length as usize];
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(&mut packed)?;
        if packed[..4] != ZSTD_MAGIC {
            continue;
        }
        return parse_manifest(path, file_bytes, &packed);
    }
    bail!(
        "{} is damaged or not fully downloaded: its manifest cannot be read",
        path.display()
    )
}

fn parse_manifest(path: &Path, file_bytes: u64, packed: &[u8]) -> Result<StrataPack> {
    let decoder = ruzstd::decoding::StreamingDecoder::new(packed)
        .map_err(|error| anyhow::anyhow!("cannot unpack the Strata manifest: {error}"))?;
    let mut raw = Vec::new();
    decoder
        .take(MAX_MANIFEST_BYTES)
        .read_to_end(&mut raw)
        .context("cannot unpack the Strata manifest")?;
    let mut manifest: Value =
        serde_json::from_slice(&raw).context("the Strata manifest is not valid JSON")?;
    let text = |key: &str| {
        manifest
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    Ok(StrataPack {
        path: path.to_path_buf(),
        file_bytes,
        architecture: text("arch").context("the Strata manifest names no architecture")?,
        build: text("build"),
        config: manifest
            .get_mut("config")
            .map(Value::take)
            .unwrap_or(Value::Null),
    })
}

/// The pack in `folder`, checked against what the engine can run.
pub fn open_supported(folder: &Path) -> Result<StrataPack> {
    let path = find_pack(folder)?
        .with_context(|| format!("{} holds no .strata pack", folder.display()))?;
    let pack = read_pack(&path)?;
    if !SUPPORTED_ARCHITECTURES.contains(&pack.architecture.as_str()) {
        bail!(
            "Strata in Pivon runs Inkling 2 Mini packs only; this one is '{}'",
            pack.architecture
        );
    }
    for name in ["tokenizer.json", "chat_template.jinja"] {
        if !folder.join(name).is_file() {
            bail!("{name} is missing beside the Strata pack");
        }
    }
    Ok(pack)
}

/// The DFlash 2 drafter beside the pack.
pub fn find_drafter(folder: &Path) -> Option<PathBuf> {
    Some(folder.join(DRAFTER_FILE)).filter(|path| path.is_file())
}

// ---------------------------------------------------------------------------
// Installed engine
// ---------------------------------------------------------------------------

/// Where Pivon keeps its own copy of Strata: `control/` is the server with
/// its bundled Python, `engine/` the native Inkling 2 program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrataInstall {
    pub root: PathBuf,
}

impl StrataInstall {
    pub fn python(&self) -> PathBuf {
        let python = self.root.join("control").join("python");
        if cfg!(windows) {
            python.join("python.exe")
        } else {
            python.join("bin").join("python3")
        }
    }

    pub fn server_script(&self) -> PathBuf {
        self.root.join("control").join("serve").join("server.py")
    }

    pub fn engine_dir(&self) -> PathBuf {
        self.root.join("engine")
    }

    pub fn engine_program(&self) -> PathBuf {
        self.engine_dir().join(if cfg!(windows) {
            "strata-inkling.exe"
        } else {
            "strata-inkling"
        })
    }

    pub fn is_complete(&self) -> bool {
        self.python().is_file() && self.server_script().is_file() && self.engine_program().is_file()
    }

    /// Runtime files: the run config, the converted tokenizer, logs.
    pub fn state_dir(&self) -> PathBuf {
        self.root.with_file_name("strata-state")
    }

    pub fn log_path(&self) -> PathBuf {
        self.state_dir().join("engine.log")
    }

    /// Folders with the shared libraries shipped in the engine package.
    fn library_dirs(&self) -> Vec<String> {
        let dir = self.engine_dir();
        let named = std::fs::read(dir.join("BUILD.json"))
            .ok()
            .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
            .and_then(|build| build.get("lib_dirs")?.as_array().cloned())
            .unwrap_or_default();
        std::iter::once(dir.clone())
            .chain(
                named
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|name| dir.join(name)),
            )
            .map(|dir| dir.display().to_string())
            .collect()
    }
}

/// Write the run config `serve/server.py` starts from and return its path. The
/// last run's log goes, so its errors never explain a failure of this one.
pub fn write_run_config(
    install: &StrataInstall,
    pack: &StrataPack,
    model_id: &str,
    context: usize,
    draft: bool,
    options: &[String],
) -> Result<PathBuf> {
    let state = install.state_dir();
    // One converted tokenizer per pack: another model's must not be reused.
    let key = {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(format!("{}:{}", pack.path.display(), pack.file_bytes));
        format!("{digest:x}")[..16].to_string()
    };
    std::fs::create_dir_all(&state)
        .with_context(|| format!("cannot create {}", state.display()))?;
    let _ = std::fs::remove_file(install.log_path());
    let mut config = json!({
        "exe": install.engine_program(),
        "args": ["--native", pack.path, "--max-context", context.to_string()],
        "cwd": install.engine_dir(),
        "tokenizer": state.join("tokenizers").join(key),
        "model_name": model_id,
        "arch": pack.architecture,
        "log": install.log_path(),
        "lib_dirs": install.library_dirs(),
        "parallel": 1,
        "drafting": if draft { "dflash2" } else { "off" },
    });
    if let Some(args) = config["args"].as_array_mut() {
        args.extend(options.iter().map(|option| option.as_str().into()));
    }
    if cfg!(target_os = "macos") {
        config["backend"] = "metal".into();
    }
    let path = state.join("run.json");
    std::fs::write(&path, serde_json::to_vec_pretty(&config)?)
        .with_context(|| format!("cannot write {}", path.display()))?;
    Ok(path)
}

/// The engine's own last words, for a start that failed.
pub fn last_log_line(install: &StrataInstall) -> Option<String> {
    let mut file = std::fs::File::open(install.log_path()).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(4096)))
        .ok()?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).ok()?;
    String::from_utf8_lossy(&tail)
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.chars().take(300).collect())
}

// ---------------------------------------------------------------------------
// Hardware fit
// ---------------------------------------------------------------------------

/// Memory rules of the engine Pivon installs, in bytes. They describe the
/// engine, not this machine. Cards: Strata's planner
/// (`strata_control/inkling_fit.py`, 0.1.96).
const GLOBAL_KV_PER_TOKEN: u64 = 32_768;
const WINDOWED_KV: u64 = 172_000_000;
const DRAFTER_KV_PER_TOKEN: u64 = 4_096;
const CARD_RESERVE: u64 = 1_600_000_000;
const HOST_RAM_RESERVE: u64 = 6_000_000_000;
/// Macs: the engine (`ink_metal_runner.h`, 0.1.83) shrinks the context until
/// everything fits what Metal lets one process use, about 74% of the memory
/// (11.84 GiB measured on a 16 GiB Mac), and never uses the drafter except
/// with SQ-20 on the largest M5 Max.
const METAL_SHARE_PERCENT: u64 = 74;
const METAL_FIXED: u64 = 767 << 20;
/// Weights streamed from the SSD beyond this make replies crawl.
const SSD_TOLERANCE: u64 = 2_000_000_000;
/// What the engine keeps when nothing larger fits.
const SMALLEST_CONTEXT: u64 = 4_096;
/// The largest context recommended by itself; more only costs memory.
const LARGEST_CONTEXT: u64 = 65_536;

/// Memory the engine leaves to the system inside Metal's limit.
fn metal_headroom(limit: u64) -> u64 {
    if limit <= 14 << 30 {
        1 << 30
    } else {
        3 << 29
    }
}

/// How an Inkling 2 pack would run on a machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StrataFit {
    pub fit: FitClass,
    pub needed_mb: u64,
    pub limit_mb: u64,
    /// Largest context that keeps the model fully in fast memory.
    pub recommended_context: u64,
}

/// Fit of a pack of `pack_bytes` with a drafter of `drafter_bytes` (0 for
/// none). `None` when the machine reports no graphics memory.
pub fn assess(pack_bytes: u64, drafter_bytes: u64, machine: &MachineFacts) -> Option<StrataFit> {
    const MIB: u64 = 1024 * 1024;
    let ram = machine.ram_total_mb.map(|mb| mb * MIB);
    // `spill` is where weights go when the fast memory is full.
    let (limit, spill, fixed, per_token) = if machine.unified_memory {
        let metal = ram? * METAL_SHARE_PERCENT / 100;
        (
            metal.saturating_sub(metal_headroom(metal)),
            SSD_TOLERANCE,
            pack_bytes + METAL_FIXED,
            GLOBAL_KV_PER_TOKEN,
        )
    } else {
        let card = machine.gpu.as_ref()?.total_mb * MIB;
        let drafter_kv = if drafter_bytes > 0 {
            DRAFTER_KV_PER_TOKEN
        } else {
            0
        };
        (
            card.saturating_sub(CARD_RESERVE),
            ram.unwrap_or(0).saturating_sub(HOST_RAM_RESERVE),
            pack_bytes + WINDOWED_KV + drafter_bytes,
            GLOBAL_KV_PER_TOKEN + drafter_kv,
        )
    };
    let needed = |context: u64| fixed + per_token * context;
    let resident = limit.saturating_sub(fixed) / per_token / 1024 * 1024;
    let context = resident.clamp(SMALLEST_CONTEXT, LARGEST_CONTEXT);
    Some(StrataFit {
        fit: if resident >= SMALLEST_CONTEXT {
            FitClass::Fits
        } else if needed(SMALLEST_CONTEXT) <= limit + spill {
            FitClass::FitsWithTricks
        } else {
            FitClass::TooBig
        },
        needed_mb: needed(context) / MIB,
        limit_mb: limit / MIB,
        recommended_context: context,
    })
}

/// [`assess`] for an installed pack folder, with its drafter when used.
pub fn assess_installed(folder: &Path, draft: bool, machine: &MachineFacts) -> Option<StrataFit> {
    let size = |path: &Path| std::fs::metadata(path).map(|meta| meta.len()).ok();
    let drafter = find_drafter(folder).filter(|_| draft);
    assess(
        size(&find_pack(folder).ok()??)?,
        drafter.and_then(|path| size(&path)).unwrap_or(0),
        machine,
    )
}

/// What a started engine said about its context.
struct Served {
    folder: PathBuf,
    asked: usize,
    given: usize,
}

static SERVED: std::sync::Mutex<Vec<Served>> = std::sync::Mutex::new(Vec::new());

/// Remember the context an engine started with `asked` reports in `/health`.
pub(crate) fn record_served_context(folder: &Path, asked: usize, health: &Value) {
    let Some(context) = health.get("max_context").and_then(Value::as_u64) else {
        return;
    };
    if let (Ok(mut served), true) = (SERVED.lock(), context > 0) {
        served.retain(|known| known.folder != folder);
        served.push(Served {
            folder: folder.to_path_buf(),
            asked,
            given: context as usize,
        });
    }
}

/// The context the engine gives when asked for `wanted`. On Macs it silently
/// shrinks what does not fit, so a started engine's own report counts, and
/// until then the same rule. A report that gave all it was asked for says
/// nothing about a larger context. Cards move weights out instead.
pub fn served_context(folder: &Path, wanted: usize) -> usize {
    let reported = SERVED.lock().ok().and_then(|served| {
        served
            .iter()
            .find(|known| known.folder == folder)
            .filter(|known| known.given < known.asked || wanted <= known.given)
            .map(|known| known.given)
    });
    let limit = reported.or_else(|| {
        let machine = crate::hardware::machine_facts_recent();
        machine
            .unified_memory
            .then(|| assess_installed(folder, false, &machine))
            .flatten()
            .map(|fit| fit.recommended_context as usize)
            .filter(|&context| context < LARGEST_CONTEXT as usize)
    });
    limit.map_or(wanted, |limit| wanted.min(limit))
}

#[cfg(test)]
#[path = "strata_tests.rs"]
mod tests;
