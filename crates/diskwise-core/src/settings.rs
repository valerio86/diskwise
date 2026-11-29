//! The user's settings, shared by the CLI, the TUI and the desktop app:
//! daily snapshots, which checks run, Over time thresholds, the (future)
//! local model, and the TUI's colours. Kept in `settings.json` next to the
//! remembered duplicate choices (`duplicates.json`).
//!
//! Like those choices, a settings file that doesn't parse is never written
//! over: `load` returns an error, and callers use the defaults without saving.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub snapshots: Snapshots,
    pub checks: Checks,
    pub cold: Cold,
    pub growth: Growth,
    pub llm: Llm,
    pub tui: Tui,
}

/// Daily snapshots for growth over time. Whether they're *on* is whether the
/// job is installed (`schedule::status`), not a setting: the two can't drift.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Snapshots {
    /// Local time of day, `HH:MM`.
    pub time: String,
    /// Folders to snapshot (display paths). Empty: the whole disk.
    pub folders: Vec<String>,
    /// Don't scan while on battery (the next day's run catches up).
    pub skip_on_battery: bool,
    /// Days of history to keep per folder.
    pub keep_days: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Checks {
    pub duplicates: bool,
    pub versions: bool,
    pub cold: bool,
    pub growth: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Cold {
    /// Unchanged for at least this many years.
    pub years: f64,
    /// Only things at least this big, in MB.
    pub min_size_mb: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Growth {
    /// Only list changes at least this big, in MB.
    pub min_change_mb: u64,
    /// The trend covers this many days.
    pub trend_days: u32,
}

/// The optional local model (phase 5). Off by default: a model of a couple of
/// GB inside a space-saving app is self-defeating unless you ask for it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Llm {
    pub enabled: bool,
    /// Apple's on-device model, Ollama, or whichever is available (default).
    pub backend: crate::explain::Backend,
    /// The Ollama model (default: the best one downloaded).
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tui {
    /// `auto`, `truecolor`, `256`, `16` or `none`; `--color` overrides it.
    pub color: String,
}

impl Default for Snapshots {
    fn default() -> Self {
        Snapshots {
            time: "12:30".into(),
            folders: Vec::new(),
            skip_on_battery: true,
            keep_days: 60,
        }
    }
}

impl Default for Checks {
    fn default() -> Self {
        Checks {
            duplicates: true,
            versions: true,
            cold: true,
            growth: true,
        }
    }
}

impl Default for Cold {
    fn default() -> Self {
        Cold {
            years: 2.0,
            min_size_mb: 100,
        }
    }
}

impl Default for Growth {
    fn default() -> Self {
        Growth {
            min_change_mb: 100,
            trend_days: 30,
        }
    }
}

impl Default for Tui {
    fn default() -> Self {
        Tui {
            color: "auto".into(),
        }
    }
}

pub const TUI_COLORS: &[&str] = &["auto", "truecolor", "256", "16", "none"];

impl Settings {
    pub fn default_path() -> Option<PathBuf> {
        crate::platform::config_dir().map(|d| d.join("settings.json"))
    }

    /// The saved settings; the defaults if there's no file yet. An error if
    /// the file exists but can't be read or understood (then nothing should
    /// be saved over it).
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read(path) {
            Ok(b) => serde_json::from_slice::<Settings>(&b)
                .map(Settings::sane)
                .map_err(|e| {
                    format!(
                        "Your settings in {} couldn't be read ({e}). They're left as they are and nothing will be saved over them; fix or remove the file.",
                        path.display()
                    )
                }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("Couldn't read {}: {e}", path.display())),
        }
    }

    /// The saved settings, or the defaults (for places that only read them).
    pub fn current() -> Self {
        Self::default_path()
            .and_then(|p| Self::load(&p).ok())
            .unwrap_or_default()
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

    /// Values a hand-edit (or an old version) might get wrong, brought into range.
    pub fn sane(mut self) -> Self {
        if parse_time(&self.snapshots.time).is_none() {
            self.snapshots.time = Snapshots::default().time;
        }
        self.snapshots.keep_days = self.snapshots.keep_days.clamp(2, 3650);
        if !self.cold.years.is_finite() {
            self.cold.years = Cold::default().years;
        }
        self.cold.years = self.cold.years.clamp(0.25, 50.0);
        self.cold.min_size_mb = self.cold.min_size_mb.clamp(1, 1_000_000);
        self.growth.min_change_mb = self.growth.min_change_mb.clamp(1, 1_000_000);
        self.growth.trend_days = self.growth.trend_days.clamp(2, 3650);
        if !TUI_COLORS.contains(&self.tui.color.as_str()) {
            self.tui.color = Tui::default().color;
        }
        let mut seen = std::collections::HashSet::new();
        self.snapshots
            .folders
            .retain(|f| f.starts_with('/') && seen.insert(f.clone()));
        self
    }

    pub fn cold_options(&self) -> crate::cold::Options {
        crate::cold::Options {
            min_age_days: (self.cold.years * 365.0).round().max(1.0) as u32,
            min_size: self.cold.min_size_mb * 1_000_000,
        }
    }

    pub fn min_change(&self) -> u64 {
        self.growth.min_change_mb * 1_000_000
    }
}

/// `"09:05"` → (9, 5).
pub fn parse_time(s: &str) -> Option<(u8, u8)> {
    let (h, m) = s.split_once(':')?;
    let (h, m) = (h.trim().parse::<u8>().ok()?, m.trim().parse::<u8>().ok()?);
    (h < 24 && m < 60).then_some((h, m))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_fill_gaps_and_bad_values_are_fixed() {
        let s: Settings = serde_json::from_str(r#"{"cold": {"years": 3}}"#).unwrap();
        assert_eq!(s.cold.years, 3.0);
        assert_eq!(s.cold.min_size_mb, 100);
        assert!(s.checks.duplicates && !s.llm.enabled);
        let s: Settings = serde_json::from_str(
            r#"{"snapshots": {"time": "25:00", "keep_days": 0, "folders": ["rel", "/a", "/b", "/a"]}, "tui": {"color": "pink"}}"#,
        )
        .unwrap();
        let s = s.sane();
        assert_eq!(s.snapshots.time, "12:30");
        assert_eq!(s.snapshots.keep_days, 2);
        assert_eq!(s.snapshots.folders, ["/a", "/b"]);
        assert_eq!(s.tui.color, "auto");
        assert_eq!(parse_time("9:05"), Some((9, 5)));
        assert_eq!(parse_time("9"), None);
    }

    #[test]
    fn an_unreadable_file_is_an_error() {
        let d = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(format!("settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("settings.json");
        assert_eq!(Settings::load(&p).unwrap(), Settings::default());
        let mut s = Settings::default();
        s.cold.years = 5.0;
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p).unwrap().cold.years, 5.0);
        std::fs::write(&p, b"{ nope").unwrap();
        assert!(Settings::load(&p).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
