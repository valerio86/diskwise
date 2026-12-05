//! The Over time section: what grew since an earlier scan, older versions of
//! files, and cold data (`diskwise_core::overtime`). Information only: items
//! can be shown in Finder or on the map; "keep" choices are remembered.

use diskwise_core::overtime::{self, OverTime};
use serde::Serialize;

use super::Session;

#[derive(Serialize)]
pub struct OverTimeView {
    #[serde(flatten)]
    pub ot: OverTime,
    /// Short lines for the Suggestions totals (the same wording as the TUI).
    pub growth_line: Option<String>,
    /// What a scan couldn't read, left out of growth (see `overtime::unseen_note`).
    pub unseen_note: Option<String>,
    pub versions_line: Option<String>,
    pub cold_line: Option<String>,
    /// Years for "unchanged for", as a number (1.5, 2…).
    pub min_age_years: f64,
    /// Changes smaller than this (MB) aren't listed.
    pub min_change_mb: u64,
    /// How many choices are remembered (listed by `dupe_remembered`).
    pub remembered: usize,
    pub notice: Option<String>,
}

impl Session {
    /// What working the section out needs, to do it without holding the
    /// session (it stats files and reads a saved scan).
    pub fn overtime_job(&self) -> OverTimeJob {
        (self.snap.clone(), self.prefs.clone(), self.settings.clone())
    }

    /// Keep a result worked out from `job`, unless the scan, the remembered
    /// choices or the settings changed meanwhile (a newer refresh is coming:
    /// an older one must not undo a choice just made).
    pub fn set_overtime(&mut self, job: &OverTimeJob, ot: OverTime) -> bool {
        let (snap, prefs, settings) = job;
        let current = snap.scanned_at == self.snap.scanned_at
            && snap.root == self.snap.root
            && *prefs == self.prefs
            && *settings == self.settings;
        if current {
            self.ot = Some(ot);
        }
        current
    }

    /// Work the section out again right here (tests, and a view asked for
    /// before the first check).
    pub fn refresh_overtime(&mut self) {
        let job = self.overtime_job();
        let ot = compute(&job.0, &job.1, &job.2);
        self.set_overtime(&job, ot);
    }

    pub fn overtime_view(&mut self) -> OverTimeView {
        if self.ot.is_none() {
            self.refresh_overtime();
        }
        let ot = self.ot.clone().unwrap_or_default();
        OverTimeView {
            growth_line: overtime::growth_summary(&ot, self.settings.min_change()),
            unseen_note: overtime::unseen_note(&ot, self.settings.min_change()),
            versions_line: overtime::versions_line(&ot.versions),
            cold_line: overtime::cold_line(&ot.cold, ot.min_age_days),
            min_age_years: self.settings.cold.years,
            min_change_mb: self.settings.growth.min_change_mb,
            remembered: self.prefs.remembered().len(),
            notice: self.prefs_problem.clone(),
            ot,
        }
    }

    /// Keep an older version as it is ("version"), or a cold folder or file
    /// here ("here"). Remembered; undone from the remembered choices.
    pub fn overtime_keep(&mut self, path: &str, kind: &str) -> Result<(), String> {
        if let Some(problem) = &self.prefs_problem {
            return Err(problem.clone());
        }
        let ot = self.ot.as_ref().ok_or("Nothing checked yet.")?;
        match kind {
            "version" => {
                // Only an older version that's listed.
                let older = ot
                    .versions
                    .groups
                    .iter()
                    .any(|g| g.versions[g.newest..].iter().any(|v| v.path == path));
                if !older {
                    return Err("That isn't an older version that's listed.".into());
                }
                if !self.prefs.is_kept(path) {
                    self.prefs.keep.push(path.to_string());
                }
            }
            "here" => {
                if !ot.cold.items.iter().any(|i| i.path == path) {
                    return Err("That isn't listed as unchanged.".into());
                }
                self.prefs.keep_here(path);
            }
            _ => return Err(format!("Unknown choice {kind:?}.")),
        }
        self.save_prefs()?;
        // Worked out again by the caller (or on the next view).
        self.ot = None;
        Ok(())
    }
}

/// What working the section out needs (a copy, so the session isn't held).
pub type OverTimeJob = (
    diskwise_core::Snapshot,
    diskwise_core::dupes::Prefs,
    diskwise_core::settings::Settings,
);

/// The section for a scan, the saved choices and the settings.
pub fn compute(
    snap: &diskwise_core::Snapshot,
    prefs: &diskwise_core::dupes::Prefs,
    settings: &diskwise_core::settings::Settings,
) -> OverTime {
    overtime::check(snap, prefs, settings, history_location().as_deref())
}

/// Where earlier scans are kept (none in tests, so they never touch the real
/// ones, unless DISKWISE_HISTORY points somewhere for the preview fixture).
pub fn history_location() -> Option<std::path::PathBuf> {
    if cfg!(test) {
        std::env::var_os("DISKWISE_HISTORY").map(std::path::PathBuf::from)
    } else {
        diskwise_core::history::default_dir()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::session;

    #[test]
    fn cold_folders_can_stay_here() {
        let mut s = session("/srv/x");
        // Everything untouched for years except the cache and the project.
        fn age(n: &mut diskwise_core::Node, at: i64) {
            n.newest_mtime = if n.name == ".cache" || n.name == "proj" {
                at + 2000 * 86_400
            } else {
                at
            };
            if n.newest_mtime == at {
                n.children.iter_mut().for_each(|c| age(c, at));
            }
        }
        age(&mut s.snap.tree, 1);
        // A folder's time is its newest content's, as a scan records it.
        fn settle(n: &mut diskwise_core::Node) -> i64 {
            let newest = n.children.iter_mut().map(settle).max().unwrap_or(0);
            n.newest_mtime = n.newest_mtime.max(newest);
            n.newest_mtime
        }
        settle(&mut s.snap.tree);
        s.snap.scanned_at = 2000 * 86_400;
        let v = s.overtime_view();
        assert!(v.ot.growth.is_none());
        let cold: Vec<&str> = v.ot.cold.items.iter().map(|i| i.path.as_str()).collect();
        assert_eq!(cold, ["/srv/x/home/v/docs"]);
        assert!(v.cold_line.unwrap().contains("unchanged for 2+ years"));
        assert!(s.overtime_keep("/nowhere", "here").is_err());
        assert!(s.overtime_keep("/nowhere", "version").is_err());
        assert!(s.overtime_keep("/srv/x/home/v/docs", "other").is_err());
        s.overtime_keep("/srv/x/home/v/docs", "here").unwrap();
        let v = s.overtime_view();
        assert!(v.ot.cold.items.is_empty());
        assert_eq!(v.remembered, 1);
    }
}
