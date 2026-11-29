//! Answers already given, so asking again is instant and a model isn't run
//! for folders it has explained. Kept in diskwise's cache folder
//! (`explanations.json`); losing it only means asking again.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{Explanation, PROMPT_VERSION, Request};

/// Answers older than this are asked again: apps change.
const MAX_AGE: i64 = 180 * 86_400;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub at: i64,
    pub explanation: Explanation,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Cache {
    #[serde(default)]
    entries: BTreeMap<String, Entry>,
}

/// Same folder, same back end, same prompt, and about the same size (within
/// a factor of two): a folder that doubled is worth another look.
fn key(explainer: &str, req: &Request) -> String {
    let bucket = 64 - req.bytes.max(1).leading_zeros();
    format!("{explainer}|v{PROMPT_VERSION}|{}|{bucket}", req.path)
}

impl Cache {
    /// Where the cache lives; `None` in tests so they never touch real state.
    pub fn default_path() -> Option<PathBuf> {
        if cfg!(test) {
            return None;
        }
        crate::platform::cache_dir().map(|d| d.join("explanations.json"))
    }

    /// The cache at `path`; empty if it's missing or unreadable. Drops
    /// answers older than `now - MAX_AGE`.
    pub fn load(path: &Path, now: i64) -> Self {
        let mut c: Cache = std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        c.entries.retain(|_, e| now - e.at < MAX_AGE);
        c
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(
            &tmp,
            serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?,
        )?;
        std::fs::rename(tmp, path)
    }

    pub fn get(&self, explainer: &str, req: &Request) -> Option<&Entry> {
        self.entries.get(&key(explainer, req))
    }

    pub fn put(&mut self, explainer: &str, req: &Request, explanation: Explanation, at: i64) {
        self.entries
            .insert(key(explainer, req), Entry { at, explanation });
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}
