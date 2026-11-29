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
    pub versions_line: Option<String>,
    pub cold_line: Option<String>,
    pub min_age_years: u32,
    /// How many choices are remembered (listed by `dupe_remembered`).
    pub remembered: usize,
    pub notice: Option<String>,
}

impl Session {
    /// What working the section out needs, to do it without holding the
    /// session (it stats files and reads a saved scan).
    pub fn overtime_job(&self) -> (diskwise_core::Snapshot, diskwise_core::dupes::Prefs) {
        (self.snap.clone(), self.prefs.clone())
    }

    pub fn set_overtime(&mut self, ot: OverTime) {
        self.ot = Some(ot);
    }

    /// Work the section out again right here (tests, and a view asked for
    /// before the first check).
    pub fn refresh_overtime(&mut self) {
        let (snap, prefs) = self.overtime_job();
        self.set_overtime(compute(&snap, &prefs));
    }

    pub fn overtime_view(&mut self) -> OverTimeView {
        if self.ot.is_none() {
            self.refresh_overtime();
        }
        let ot = self.ot.clone().unwrap_or_default();
        OverTimeView {
            growth_line: ot.growth.as_ref().map(overtime::growth_line),
            versions_line: overtime::versions_line(&ot.versions),
            cold_line: overtime::cold_line(&ot.cold, ot.min_age_days),
            min_age_years: ot.min_age_days / 365,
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

/// The section for a scan and the saved choices.
pub fn compute(snap: &diskwise_core::Snapshot, prefs: &diskwise_core::dupes::Prefs) -> OverTime {
    overtime::check(snap, prefs, history_location().as_deref())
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
