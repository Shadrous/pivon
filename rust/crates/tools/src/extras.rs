//! Catalog and verification for data-only rule packs shared by the host and tools.

use anyhow::{bail, Result};
use serde::{de::DeserializeOwned, Deserialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const MAX_PACK_BYTES: usize = 32 * 1024;
const CATALOG_REVISION: &str = "b1b5c5fe9614004b4649e59e08d376e5eabf03a8";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Module {
    EnTrToolRouting,
    EnTrActionNotes,
    EnTrCitations,
    TurkishDates,
}

pub struct ModuleInfo {
    pub module: Module,
    pub name: &'static str,
    pub description: &'static str,
}

pub const MODULES: &[ModuleInfo] = &[
    ModuleInfo {
        module: Module::EnTrToolRouting,
        name: "English and Turkish tool routing",
        description: "Focuses tool schemas on groups matched by English and Turkish cues.",
    },
    ModuleInfo {
        module: Module::EnTrActionNotes,
        name: "English and Turkish action notes",
        description: "Flags familiar completion claims that lack a verified tool result.",
    },
    ModuleInfo {
        module: Module::EnTrCitations,
        name: "English and Turkish citation cues",
        description:
            "Filters common words when matching sources and can localize the source heading.",
    },
    ModuleInfo {
        module: Module::TurkishDates,
        name: "Turkish weekdays",
        description:
            "Accepts Turkish weekday names in Compute and returns a Turkish weekday label.",
    },
];

impl Module {
    pub fn id(self) -> &'static str {
        match self {
            Self::EnTrToolRouting => "en-tr-tool-routing",
            Self::EnTrActionNotes => "en-tr-action-notes",
            Self::EnTrCitations => "en-tr-citations",
            Self::TurkishDates => "turkish-dates",
        }
    }

    pub fn sha256(self) -> &'static str {
        match self {
            Self::EnTrToolRouting => {
                "651b494333d10f58fb94041bf958e5320d0d0343310c1044b58ee5b549995ba6"
            }
            Self::EnTrActionNotes => {
                "6cc2122a7ed38d9f6ca53ee8ec58c49e100c54a7d0dbca12ba53055f517ff4ac"
            }
            Self::EnTrCitations => {
                "5880256207e97fbb1b3f7b8d7ffafe1dc284c9d03110bd5a7015aaac6d14f90b"
            }
            Self::TurkishDates => {
                "0bdd69620d60f9446a51c6d8ca79c495f13d30d59667ee0ab2c5499afe94c3e9"
            }
        }
    }

    pub fn download_url(self) -> String {
        format!(
            "https://raw.githubusercontent.com/Shadrous/pivon-extra/{CATALOG_REVISION}/v1/{}.json",
            self.id()
        )
    }

    pub fn installed_path(self, data_dir: &Path) -> PathBuf {
        data_dir.join("extras").join(format!("{}.json", self.id()))
    }

    pub fn verify(self, bytes: &[u8]) -> Result<()> {
        if bytes.len() > MAX_PACK_BYTES || format!("{:x}", Sha256::digest(bytes)) != self.sha256() {
            bail!("{} package failed integrity verification", self.id());
        }
        Ok(())
    }

    pub fn read_installed(self, data_dir: &Path) -> Result<Vec<u8>> {
        self.read_pack(&self.installed_path(data_dir))
    }

    pub fn read_pack(self, path: &Path) -> Result<Vec<u8>> {
        if !std::fs::symlink_metadata(path)?.is_file() {
            bail!("{} package is not a regular file", self.id());
        }
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take((MAX_PACK_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        self.verify(&bytes)?;
        Ok(bytes)
    }

    pub fn load<T: DeserializeOwned>(self, data_dir: &Path) -> Result<T> {
        Ok(serde_json::from_slice(&self.read_installed(data_dir)?)?)
    }
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WeekdayRules {
    pub field: String,
    pub labels: [String; 7],
    pub aliases: BTreeMap<String, u8>,
}
