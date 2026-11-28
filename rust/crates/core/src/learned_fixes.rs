//! Per-model learned tool & argument aliases (`2.3` / `2.4`).
//!
//! Deterministically learns safe, content-free aliases per model when a model
//! repeatedly recovers from an unknown tool name or wrong argument key (e.g.
//! `file_path` -> `path`) at least [`OBSERVATIONS_BEFORE_PROMOTION`] times.
//!
//! Safety invariants:
//! - Never invents argument values; only renames keys or tool names to
//!   canonical schema targets that already exist in the active dispatcher.
//! - Runs *before* schema validation, user approval, and dispatch so the user
//!   always approves the canonical tool and arguments.
//! - Stored in `<data_dir>/db/learned-fixes.json` and inspectable/resettable
//!   per model in Settings › Model › Learned fixes.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Minimum observed deterministic recoveries before a fix activates.
pub const OBSERVATIONS_BEFORE_PROMOTION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LearnedFixKind {
    ToolAlias,
    ArgAlias,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LearnedFix {
    pub id: String,
    pub model: String,
    pub kind: LearnedFixKind,
    /// Canonical tool name (for `ArgAlias`) or target tool name (for `ToolAlias`).
    pub tool: String,
    /// The erroneous key or tool name emitted by the model.
    pub from: String,
    /// The canonical key or tool name the model recovered with.
    pub to: String,
    /// Number of deterministic recovery observations.
    pub hits: u32,
    pub updated_at: u64,
}

impl LearnedFix {
    pub fn is_active(&self) -> bool {
        self.hits >= OBSERVATIONS_BEFORE_PROMOTION
    }

    pub fn summary(&self) -> String {
        match self.kind {
            LearnedFixKind::ToolAlias => {
                format!("Tool alias: {} → {} ({}×)", self.from, self.to, self.hits)
            }
            LearnedFixKind::ArgAlias => format!(
                "{}: {} → {} ({}×)",
                self.tool, self.from, self.to, self.hits
            ),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedFixes {
    fixes: Vec<LearnedFix>,
}

/// File-backed store for per-model learned tool & argument aliases.
pub struct LearnedFixStore {
    path: PathBuf,
}

impl LearnedFixStore {
    pub fn open(path: impl AsRef<Path>) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
        }
    }

    pub fn default_path(data_dir: &Path) -> PathBuf {
        data_dir.join("db").join("learned-fixes.json")
    }

    fn load_all(&self) -> Vec<LearnedFix> {
        let Ok(raw) = std::fs::read_to_string(&self.path) else {
            return Vec::new();
        };
        serde_json::from_str::<PersistedFixes>(&raw)
            .map(|p| p.fixes)
            .unwrap_or_default()
    }

    fn save_all(&self, fixes: &[LearnedFix]) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let payload = PersistedFixes {
            fixes: fixes.to_vec(),
        };
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&payload)?)
            .with_context(|| format!("failed to write {}", tmp.display()))?;
        std::fs::rename(&tmp, &self.path)
            .with_context(|| format!("failed to persist {}", self.path.display()))?;
        Ok(())
    }

    /// Return all active fixes (`hits >= OBSERVATIONS_BEFORE_PROMOTION`),
    /// optionally filtered to a single model.
    pub fn list_active(&self, model: Option<&str>) -> Vec<LearnedFix> {
        self.load_all()
            .into_iter()
            .filter(|f| f.is_active() && model.is_none_or(|m| f.model == m))
            .collect()
    }

    /// Record a deterministic tool-name recovery (`from_tool` -> `to_tool`).
    pub fn record_tool_alias_recovery(
        &self,
        model: &str,
        from_tool: &str,
        to_tool: &str,
    ) -> Result<LearnedFix> {
        self.bump(
            model,
            LearnedFixKind::ToolAlias,
            to_tool,
            from_tool,
            to_tool,
        )
    }

    /// Record a deterministic argument-key recovery for `tool` (`from_key` -> `to_key`).
    pub fn record_arg_alias_recovery(
        &self,
        model: &str,
        tool: &str,
        from_key: &str,
        to_key: &str,
    ) -> Result<LearnedFix> {
        self.bump(model, LearnedFixKind::ArgAlias, tool, from_key, to_key)
    }

    fn bump(
        &self,
        model: &str,
        kind: LearnedFixKind,
        tool: &str,
        from: &str,
        to: &str,
    ) -> Result<LearnedFix> {
        let mut fixes = self.load_all();
        let now = now_unix_secs();
        let id = fix_id(model, &kind, tool, from, to);
        if let Some(existing) = fixes.iter_mut().find(|f| f.id == id) {
            existing.hits = existing.hits.saturating_add(1);
            existing.updated_at = now;
            let updated = existing.clone();
            self.save_all(&fixes)?;
            return Ok(updated);
        }
        let created = LearnedFix {
            id,
            model: model.to_string(),
            kind,
            tool: tool.to_string(),
            from: from.to_string(),
            to: to.to_string(),
            hits: 1,
            updated_at: now,
        };
        fixes.push(created.clone());
        self.save_all(&fixes)?;
        Ok(created)
    }

    /// Apply any active tool-name alias for `model` when `name` is not already a
    /// known tool and the target tool exists in `known_tools`.
    pub fn apply_tool_alias(
        &self,
        model: &str,
        name: &str,
        known_tools: &BTreeSet<String>,
    ) -> Option<String> {
        if known_tools.contains(name) {
            return None;
        }
        self.list_active(Some(model))
            .into_iter()
            .find(|f| {
                f.kind == LearnedFixKind::ToolAlias && f.from == name && known_tools.contains(&f.to)
            })
            .map(|f| f.to)
    }

    /// Apply active argument-key aliases for `(model, tool)` onto `args`,
    /// returning human-readable repair notes. Never overwrites an existing key.
    pub fn apply_arg_aliases(&self, model: &str, tool: &str, args: &mut Value) -> Vec<String> {
        let Some(obj) = args.as_object_mut() else {
            return Vec::new();
        };
        let mut notes = Vec::new();
        for fix in self.list_active(Some(model)) {
            if fix.kind != LearnedFixKind::ArgAlias || fix.tool != tool {
                continue;
            }
            if obj.contains_key(&fix.from) && !obj.contains_key(&fix.to) {
                if let Some(val) = obj.remove(&fix.from) {
                    obj.insert(fix.to.clone(), val);
                    notes.push(format!(
                        "applied learned alias '{}' -> '{}' for {}",
                        fix.from, fix.to, tool
                    ));
                }
            }
        }
        notes
    }

    /// Remove a single learned fix by ID.
    pub fn delete_fix(&self, id: &str) -> Result<bool> {
        let mut fixes = self.load_all();
        let before = fixes.len();
        fixes.retain(|f| f.id != id);
        let removed = fixes.len() != before;
        if removed {
            self.save_all(&fixes)?;
        }
        Ok(removed)
    }

    /// Reset learned fixes for `model`, or all models if `model` is `None`.
    pub fn reset(&self, model: Option<&str>) -> Result<usize> {
        let mut fixes = self.load_all();
        let before = fixes.len();
        match model {
            Some(m) => fixes.retain(|f| f.model != m),
            None => fixes.clear(),
        }
        let removed = before - fixes.len();
        if removed > 0 {
            self.save_all(&fixes)?;
        }
        Ok(removed)
    }
}

fn fix_id(model: &str, kind: &LearnedFixKind, tool: &str, from: &str, to: &str) -> String {
    let kind_str = match kind {
        LearnedFixKind::ToolAlias => "tool",
        LearnedFixKind::ArgAlias => "arg",
    };
    format!("{model}::{kind_str}::{tool}::{from}->{to}")
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store(tag: &str) -> (PathBuf, LearnedFixStore) {
        let dir = std::env::temp_dir().join(format!(
            "pivon-learned-fixes-{tag}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let path = LearnedFixStore::default_path(&dir);
        (dir, LearnedFixStore::open(path))
    }

    #[test]
    fn promotes_arg_alias_only_after_two_recoveries_and_applies_safely() {
        let (dir, store) = temp_store("arg");
        let model = "Qwen3.5-4B.gguf";

        // First observation stays inactive (no noisy promotion on a one-off typo).
        let first = store
            .record_arg_alias_recovery(model, "read_file", "file_path", "path")
            .unwrap();
        assert!(!first.is_active());
        assert!(store.list_active(Some(model)).is_empty());

        // Second observation promotes to active.
        let second = store
            .record_arg_alias_recovery(model, "read_file", "file_path", "path")
            .unwrap();
        assert!(second.is_active());
        assert_eq!(store.list_active(Some(model)).len(), 1);

        // Applies cleanly when canonical key is missing.
        let mut args = serde_json::json!({"file_path": "README.md"});
        let notes = store.apply_arg_aliases(model, "read_file", &mut args);
        assert_eq!(notes.len(), 1);
        assert_eq!(args, serde_json::json!({"path": "README.md"}));

        // Never overwrites an existing canonical key.
        let mut both = serde_json::json!({"file_path": "old.md", "path": "real.md"});
        assert!(store
            .apply_arg_aliases(model, "read_file", &mut both)
            .is_empty());
        assert_eq!(both["path"], "real.md");

        // Reset clears model fixes.
        assert_eq!(store.reset(Some(model)).unwrap(), 1);
        assert!(store.list_active(Some(model)).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn promotes_and_applies_tool_alias_only_for_unknown_names() {
        let (dir, store) = temp_store("tool");
        let model = "LFM3-1.7B.gguf";
        store
            .record_tool_alias_recovery(model, "web_search", "search")
            .unwrap();
        store
            .record_tool_alias_recovery(model, "web_search", "search")
            .unwrap();

        let known: BTreeSet<String> = ["search".to_string(), "read_file".to_string()]
            .into_iter()
            .collect();
        assert_eq!(
            store
                .apply_tool_alias(model, "web_search", &known)
                .as_deref(),
            Some("search")
        );
        // Never aliases a known tool name.
        assert_eq!(store.apply_tool_alias(model, "search", &known), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
