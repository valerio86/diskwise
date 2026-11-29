//! The Over time tab: what grew since an earlier scan, older versions of
//! files, and cold data. Information only: ⏎ shows an item in Browse, where
//! it can go to the Trash with the usual checks. p keeps something as it is
//! (an older version) or here (cold data), remembered and undoable with m.

use std::path::PathBuf;

use diskwise_core::overtime::{self, OverTime};

use super::{App, ancestors};

/// One line of the tab: a section heading or an item in one of the reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtRow {
    Heading(Section),
    /// Index into `growth.grew`.
    Grew(usize),
    /// Index into `trend.series` (listed instead of `Grew` when there's a trend).
    Trend(usize),
    /// Index into `versions.groups`.
    Versions(usize),
    /// Index into `cold.items`.
    Cold(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Growth,
    Versions,
    Cold,
}

impl App {
    /// Work out the tab again (after a scan, a Trash move, or a changed choice).
    /// Quick: it reads the scan, one saved scan and a few file stats.
    pub fn refresh_overtime(&mut self) {
        let selected = self.ot_row().map(|r| self.ot_key(r));
        let ot = overtime::check(
            &self.snap,
            &self.prefs,
            &self.settings,
            history_location().as_deref(),
        );
        self.ot_rows = rows(&ot);
        self.ot = Some(ot);
        // Keep the selection on the same thing if it's still listed.
        self.ot_sel = selected
            .and_then(|k| {
                self.ot_rows
                    .iter()
                    .position(|r| self.ot_key(*r).as_deref() == k.as_deref())
            })
            .unwrap_or_else(|| first_item(&self.ot_rows, 0, 1));
        self.version_sel = 0;
    }

    fn ot_key(&self, row: OtRow) -> Option<String> {
        let ot = self.ot.as_ref()?;
        Some(match row {
            OtRow::Heading(_) => return None,
            OtRow::Grew(i) => format!("g{}", ot.growth.as_ref()?.grew.get(i)?.path),
            OtRow::Trend(i) => format!("t{}", ot.trend.as_ref()?.series.get(i)?.path),
            OtRow::Versions(i) => format!("v{}", ot.versions.groups.get(i)?.id()),
            OtRow::Cold(i) => format!("c{}", ot.cold.items.get(i)?.path),
        })
    }

    pub fn ot_row(&self) -> Option<OtRow> {
        self.ot_rows
            .get(self.ot_sel)
            .copied()
            .filter(|r| !matches!(r, OtRow::Heading(_)))
    }

    /// Move between items, skipping headings.
    pub fn move_ot(&mut self, delta: isize) {
        let n = self.ot_rows.len();
        if n == 0 {
            return;
        }
        let target = super::step(self.ot_sel, delta, n);
        let dir = if delta < 0 { -1 } else { 1 };
        self.ot_sel = first_item(&self.ot_rows, target, dir);
        self.version_sel = 0;
    }

    /// Pick a version in the selected group (←→).
    pub fn move_version(&mut self, delta: isize) {
        if let Some(OtRow::Versions(i)) = self.ot_row()
            && let Some(g) = self.ot.as_ref().and_then(|o| o.versions.groups.get(i))
        {
            self.version_sel = super::step(self.version_sel, delta, g.versions.len());
        }
    }

    /// The path the selection is about (for ⏎ and p).
    fn ot_path(&self) -> Option<String> {
        let ot = self.ot.as_ref()?;
        Some(match self.ot_row()? {
            OtRow::Heading(_) => return None,
            OtRow::Grew(i) => ot.growth.as_ref()?.grew.get(i)?.path.clone(),
            OtRow::Trend(i) => ot.trend.as_ref()?.series.get(i)?.path.clone(),
            OtRow::Versions(i) => {
                let g = ot.versions.groups.get(i)?;
                g.versions.get(self.version_sel)?.path.clone()
            }
            OtRow::Cold(i) => ot.cold.items.get(i)?.path.clone(),
        })
    }

    /// Show the selected item (or the nearest folder of it that's listed) in Browse.
    pub fn reveal_ot(&mut self) {
        let Some(path) = self.ot_path() else {
            return;
        };
        let shown = std::iter::once(path.as_str())
            .chain(ancestors(&path))
            .find(|p| self.locate(p).is_some_and(|i| !i.is_empty()))
            .map(String::from);
        match shown {
            Some(p) => self.reveal(&p),
            None => self.status = Some(format!("{path} isn't in the scanned tree.")),
        }
    }

    /// p: keep the selected older version as it is, or the cold folder here.
    pub fn keep_ot(&mut self) {
        if self.prefs_unreadable {
            self.status =
                Some("Your saved choices couldn't be read, so nothing new is remembered.".into());
            return;
        }
        let Some(row) = self.ot_row() else {
            return;
        };
        let Some(path) = self.ot_path() else {
            return;
        };
        let msg = match row {
            OtRow::Heading(_) => return,
            OtRow::Grew(_) | OtRow::Trend(_) => {
                self.status = Some("Growth is only information: ⏎ shows it in Browse.".into());
                return;
            }
            OtRow::Versions(i) => {
                let newest = self
                    .ot
                    .as_ref()
                    .and_then(|o| o.versions.groups.get(i))
                    .map_or(0, |g| g.newest);
                if self.version_sel < newest {
                    self.status = Some(
                        "That's the newest version. Pick an older one with ←→ to keep it.".into(),
                    );
                    return;
                }
                if self.prefs.is_kept(&path) {
                    self.status = Some("Already kept (m lists what's remembered).".into());
                    return;
                }
                self.prefs.keep.push(path.clone());
                format!(
                    "{} is kept as it is (m lists what's remembered, to undo).",
                    super::tilde_path(&path)
                )
            }
            OtRow::Cold(_) => {
                self.prefs.keep_here(&path);
                format!(
                    "{} stays on this disk: not listed as cold data again (m to undo).",
                    super::tilde_path(&path)
                )
            }
        };
        self.save_prefs();
        if matches!(row, OtRow::Versions(_)) {
            // Duplicates honour "kept as it is" too: check them again (which
            // also works this tab out again).
            self.start_dupes();
        } else {
            self.refresh_overtime();
        }
        self.status = Some(msg);
    }

    /// Lines for the Suggestions totals: what changed over time, in short.
    pub fn overtime_lines(&self) -> Vec<String> {
        let Some(ot) = &self.ot else {
            return Vec::new();
        };
        overtime::growth_summary(ot, self.settings.min_change())
            .into_iter()
            .chain(overtime::versions_line(&ot.versions))
            .chain(overtime::cold_line(&ot.cold, ot.min_age_days))
            .collect()
    }
}

fn rows(ot: &OverTime) -> Vec<OtRow> {
    let mut out = vec![OtRow::Heading(Section::Growth)];
    // With days of history, the biggest growers over the period; else what
    // grew since the earlier scan.
    match (&ot.trend, &ot.growth) {
        (Some(t), _) => out.extend((0..t.series.len()).map(OtRow::Trend)),
        (None, Some(g)) => out.extend((0..g.grew.len()).map(OtRow::Grew)),
        _ => {}
    }
    out.push(OtRow::Heading(Section::Versions));
    out.extend((0..ot.versions.groups.len()).map(OtRow::Versions));
    out.push(OtRow::Heading(Section::Cold));
    out.extend((0..ot.cold.items.len()).map(OtRow::Cold));
    out
}

/// The nearest item at or after `from` going `dir` (±1), else the other way,
/// else `from` itself (only headings).
fn first_item(rows: &[OtRow], from: usize, dir: isize) -> usize {
    let is_item = |i: usize| rows.get(i).is_some_and(|r| !matches!(r, OtRow::Heading(_)));
    let mut i = from as isize;
    while i >= 0 && (i as usize) < rows.len() {
        if is_item(i as usize) {
            return i as usize;
        }
        i += dir;
    }
    let mut i = from as isize;
    while i >= 0 && (i as usize) < rows.len() {
        if is_item(i as usize) {
            return i as usize;
        }
        i -= dir;
    }
    from.min(rows.len().saturating_sub(1))
}

/// Where earlier scans are kept (none in tests, so they never touch the real
/// ones, unless DISKWISE_HISTORY points somewhere for a visual check).
pub fn history_location() -> Option<PathBuf> {
    if cfg!(test) {
        std::env::var_os("DISKWISE_HISTORY").map(PathBuf::from)
    } else {
        diskwise_core::history::default_dir()
    }
}

#[cfg(test)]
mod tests {
    use super::super::Tab;
    use super::*;

    #[test]
    fn selection_skips_headings_and_keep_here_is_remembered() {
        // A made-up share (outside any home: all of it is someone's files).
        let mut app = super::super::sample_app("/srv/share");
        let old = 1_000_000_000;
        fn age(n: &mut diskwise_core::Node, at: i64, bytes: u64) {
            n.newest_mtime = at;
            n.allocated = bytes;
            n.children.iter_mut().for_each(|c| age(c, at, bytes));
        }
        age(&mut app.snap.tree, old, 500_000_000);
        // docs/c changed recently: only cache is cold.
        let now = old + 10 * 365 * 86_400;
        let docs = app.locate("/srv/share/home/v/docs/c").unwrap();
        let mut node = &mut app.snap.tree;
        node.newest_mtime = now;
        for i in docs {
            node = &mut node.children[i];
            node.newest_mtime = now;
        }
        app.snap.scanned_at = now;
        app.refresh_overtime();
        let ot = app.ot.as_ref().unwrap();
        // No history in tests.
        assert!(ot.growth.is_none());
        let cold: Vec<&str> = ot.cold.items.iter().map(|i| i.path.as_str()).collect();
        assert_eq!(cold, ["/srv/share/home/v/cache"]);
        // Starts on the first item, never on a heading.
        assert_eq!(app.ot_row(), Some(OtRow::Cold(0)));
        app.move_ot(-5);
        assert_eq!(app.ot_row(), Some(OtRow::Cold(0)));
        assert!(
            app.overtime_lines()
                .iter()
                .any(|l| l.contains("unchanged for 2+ years"))
        );
        app.keep_ot();
        assert!(app.prefs.is_kept_here("/srv/share/home/v/cache"));
        assert!(app.ot.as_ref().unwrap().cold.items.is_empty());
        assert_eq!(app.ot_row(), None);
        assert!(
            app.prefs
                .remembered()
                .iter()
                .any(|r| r.key.starts_with("here:"))
        );
        app.tab = Tab::Browse;
    }

    #[test]
    fn first_item_finds_the_nearest() {
        use OtRow::*;
        let rows = [
            Heading(Section::Growth),
            Heading(Section::Versions),
            Versions(0),
            Heading(Section::Cold),
            Cold(0),
        ];
        assert_eq!(first_item(&rows, 0, 1), 2);
        assert_eq!(first_item(&rows, 3, 1), 4);
        assert_eq!(first_item(&rows, 3, -1), 2);
        assert_eq!(first_item(&rows, 1, -1), 2);
    }
}
