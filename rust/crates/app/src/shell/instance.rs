//! Per-user single instance: the first process holds an OS file lock; a later
//! launch drops a summon request file that the running instance picks up.

use std::fs::{File, OpenOptions};
use std::path::PathBuf;

fn dir() -> PathBuf {
    piertanova_api::settings::get_default_config_path()
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(std::env::temp_dir)
}

fn request_path() -> PathBuf {
    dir().join("summon.request")
}

pub struct InstanceGuard {
    _file: File,
}

/// `Some` when this process is the only instance; otherwise asks the running
/// instance to show itself and returns `None`.
pub fn acquire() -> std::io::Result<Option<InstanceGuard>> {
    let dir = dir();
    std::fs::create_dir_all(&dir)?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("piertanova.lock"))?;
    match file.try_lock() {
        Ok(()) => {
            let _ = std::fs::remove_file(request_path());
            Ok(Some(InstanceGuard { _file: file }))
        }
        Err(std::fs::TryLockError::WouldBlock) => {
            std::fs::write(request_path(), b"summon")?;
            Ok(None)
        }
        Err(std::fs::TryLockError::Error(error)) => Err(error),
    }
}

/// True (once) when another launch asked this instance to appear.
pub fn take_summon_request() -> bool {
    std::fs::remove_file(request_path()).is_ok()
}
