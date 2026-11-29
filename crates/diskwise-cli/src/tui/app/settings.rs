//! The Settings tab: daily snapshots, which checks run, Over time thresholds,
//! the local model (coming), and colours. Saved to `settings.json` on every
//! change (never over a file that didn't parse). Daily snapshots are on when
//! the system job is installed; turning them on installs it.

use diskwise_core::schedule;
use diskwise_core::settings::{Settings, TUI_COLORS};

use super::App;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SRow {
    Heading(&'static str),
    Item(SKey),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SKey {
    Snapshots,
    Time,
    Folders,
    Battery,
    KeepDays,
    RunNow,
    Duplicates,
    Versions,
    Cold,
    Growth,
    ColdYears,
    ColdSize,
    MinChange,
    TrendDays,
    Llm,
    Colors,
    Remembered,
}

pub const ROWS: &[SRow] = &[
    SRow::Heading("Daily snapshots"),
    SRow::Item(SKey::Snapshots),
    SRow::Item(SKey::Time),
    SRow::Item(SKey::Folders),
    SRow::Item(SKey::Battery),
    SRow::Item(SKey::KeepDays),
    SRow::Item(SKey::RunNow),
    SRow::Heading("Checks"),
    SRow::Item(SKey::Duplicates),
    SRow::Item(SKey::Versions),
    SRow::Item(SKey::Cold),
    SRow::Item(SKey::Growth),
    SRow::Heading("Over time"),
    SRow::Item(SKey::ColdYears),
    SRow::Item(SKey::ColdSize),
    SRow::Item(SKey::MinChange),
    SRow::Item(SKey::TrendDays),
    SRow::Heading("Local model"),
    SRow::Item(SKey::Llm),
    SRow::Heading("This terminal"),
    SRow::Item(SKey::Colors),
    SRow::Item(SKey::Remembered),
];

const KEEP_DAYS: &[u32] = &[14, 30, 60, 90, 180, 365];
const COLD_YEARS: &[f64] = &[1.0, 2.0, 3.0, 5.0, 10.0];
const SIZES_MB: &[u64] = &[10, 50, 100, 250, 500, 1000];
const TREND_DAYS: &[u32] = &[7, 14, 30, 90, 180, 365];

/// The next value in `steps` from `cur` going `delta` (the nearest step if
/// `cur` isn't one, e.g. after a hand-edit).
fn step_in<T: PartialOrd + Copy>(steps: &[T], cur: T, delta: isize) -> T {
    // The first step at or above `cur` (past the end if none is).
    let i = steps.iter().position(|s| *s >= cur).unwrap_or(steps.len());
    let j = if delta > 0 {
        if i < steps.len() && steps[i] == cur {
            i + 1
        } else {
            i
        }
    } else {
        i.saturating_sub(1)
    };
    steps[j.min(steps.len() - 1)]
}

/// The local model row's value.
fn llm_label(l: &diskwise_core::settings::Llm) -> String {
    use diskwise_core::explain::Backend;
    if !l.enabled {
        return "off".into();
    }
    match (l.backend, &l.model) {
        (Backend::Auto, None) => "on · auto".into(),
        (Backend::Auto, Some(m)) | (Backend::Ollama, Some(m)) => format!("on · Ollama ({m})"),
        (Backend::Apple, _) => "on · Apple's on-device model".into(),
        (Backend::Ollama, None) => "on · Ollama".into(),
    }
}

fn yes(b: bool) -> &'static str {
    if b { "on" } else { "off" }
}

impl App {
    pub fn settings_row(&self) -> Option<SKey> {
        match ROWS.get(self.settings_sel) {
            Some(SRow::Item(k)) => Some(*k),
            _ => None,
        }
    }

    pub fn move_setting(&mut self, delta: isize) {
        let mut i = super::step(self.settings_sel, delta, ROWS.len());
        let dir: isize = if delta < 0 { -1 } else { 1 };
        while matches!(ROWS.get(i), Some(SRow::Heading(_))) {
            let next = i as isize + dir;
            if next < 0 || next as usize >= ROWS.len() {
                // Ran off the end: the nearest item the other way.
                i = self.settings_sel;
                break;
            }
            i = next as usize;
        }
        self.settings_sel = i;
    }

    /// Look at the installed job again (when the tab opens, and after changes).
    pub fn refresh_schedule(&mut self) {
        self.schedule = if cfg!(test) {
            self.schedule.clone()
        } else {
            schedule::status()
        };
    }

    /// What a row shows: (label, value, help).
    pub fn setting_text(&self, k: SKey) -> (&'static str, String, String) {
        let s = &self.settings;
        let sched = &self.schedule;
        match k {
            SKey::Snapshots => (
                "Daily snapshots",
                if sched.installed {
                    format!("on, {}", sched.time.as_deref().unwrap_or("?"))
                } else {
                    "off".into()
                },
                {
                    let mut h = "A scan a day, kept for growth over time. Runs in the background (launchd on macOS, systemd on Linux), even when diskwise is closed.".to_string();
                    if sched.installed {
                        h.push_str(&format!(
                            " Runs {}.",
                            sched.program.as_deref().unwrap_or("?")
                        ));
                        if sched.program_missing {
                            h.push_str(" That program is gone: turn snapshots off and on again.");
                        }
                        if cfg!(target_os = "macos") {
                            h.push_str(" It needs Full Disk Access of its own (System Settings → Privacy & Security).");
                        }
                    }
                    h
                },
            ),
            SKey::Time => (
                "Time",
                s.snapshots.time.clone(),
                "When to scan each day; if the computer is asleep then, as soon as it wakes.".into(),
            ),
            SKey::Folders => (
                "Folders",
                self.folders_label(&s.snapshots.folders),
                "What to scan. Growth compares scans of the same folder, so pick what you look at here.".into(),
            ),
            SKey::Battery => (
                "Skip on battery",
                yes(s.snapshots.skip_on_battery).into(),
                "Don't scan while on battery; the next day's run catches up.".into(),
            ),
            SKey::KeepDays => (
                "Keep",
                format!("{} days", s.snapshots.keep_days),
                "How much history to keep per folder: one scan a day, under a megabyte each for a home folder.".into(),
            ),
            SKey::RunNow => (
                "Run now",
                match &sched.last {
                    Some(r) => format!("last: {} · {}", crate::date_time(r.at), r.message),
                    None => "never run".into(),
                },
                "⏎ runs the job now, as the system would: the real test of its Full Disk Access.".into(),
            ),
            SKey::Duplicates => (
                "Duplicates",
                yes(s.checks.duplicates).into(),
                "Look for copies of the same folders and files after each scan.".into(),
            ),
            SKey::Versions => (
                "Older versions",
                yes(s.checks.versions).into(),
                "Files named as versions of one another (Foo-3.1.dmg, Foo-3.4.dmg).".into(),
            ),
            SKey::Cold => (
                "Unchanged for years",
                yes(s.checks.cold).into(),
                "Big folders and files nothing has changed in for a long time.".into(),
            ),
            SKey::Growth => (
                "Growth",
                yes(s.checks.growth).into(),
                "What grew since an earlier scan.".into(),
            ),
            SKey::ColdYears => (
                "Unchanged for",
                format!("{} years", s.cold.years),
                "How long without a change counts as cold.".into(),
            ),
            SKey::ColdSize => (
                "Smallest cold item",
                format!("{} MB", s.cold.min_size_mb),
                "Smaller folders and files aren't listed as cold.".into(),
            ),
            SKey::MinChange => (
                "Smallest change",
                format!("{} MB", s.growth.min_change_mb),
                "Smaller growth isn't listed (the totals still count it).".into(),
            ),
            SKey::TrendDays => (
                "Trend covers",
                format!("{} days", s.growth.trend_days),
                "How far back the growth trend looks.".into(),
            ),
            SKey::Llm => (
                "Explain unknown folders",
                llm_label(&s.llm),
                "Asks a model on this machine what big folders no rule recognises might be, and lists its guesses at the end of Suggestions. Guesses only, never suggestions: no actions. Only app and system folders are described (path, size, names of the largest items), never your own files or anything's contents. auto = Apple's on-device model if this Mac has it, else Ollama.".into(),
            ),
            SKey::Colors => (
                "Colours",
                s.tui.color.clone(),
                "auto detects what the terminal supports. Takes effect next time diskwise starts; --color overrides it.".into(),
            ),
            SKey::Remembered => (
                "Remembered choices",
                format!("{}", self.prefs.remembered().len()),
                "⏎ lists them (duplicates kept, preferred folders, folders that belong here), to forget any.".into(),
            ),
        }
    }

    fn folders_label(&self, folders: &[String]) -> String {
        if folders.is_empty() {
            return "the whole disk".into();
        }
        folders
            .iter()
            .map(|f| {
                if f == "/" {
                    "the whole disk".to_string()
                } else {
                    super::tilde_path(f)
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The folder choices offered: the whole disk, the home folder, both,
    /// and this scan's folder if it's another one.
    fn folder_presets(&self) -> Vec<Vec<String>> {
        let mut out: Vec<Vec<String>> = vec![Vec::new()];
        if let Ok(h) = std::env::var("HOME") {
            let h = h.trim_end_matches('/').to_string();
            out.push(vec![h.clone()]);
            out.push(vec!["/".into(), h.clone()]);
            let root = self.root_display.clone();
            if root != "/" && root != h {
                out.push(vec![root]);
            }
        }
        out
    }

    /// ←→ (and space for on/off rows).
    pub fn adjust_setting(&mut self, delta: isize) {
        let Some(k) = self.settings_row() else {
            return;
        };
        let mut s = self.settings.clone();
        match k {
            SKey::Snapshots => return self.toggle_snapshots(),
            SKey::RunNow => return self.run_snapshot_now(),
            SKey::Remembered => return self.open_remembered(),
            SKey::Llm => {
                // off → auto → Apple → Ollama → off (and back with ←).
                use diskwise_core::explain::Backend;
                const CYCLE: [(bool, Backend); 4] = [
                    (false, Backend::Auto),
                    (true, Backend::Auto),
                    (true, Backend::Apple),
                    (true, Backend::Ollama),
                ];
                let cur = (s.llm.enabled, s.llm.backend);
                let i = CYCLE
                    .iter()
                    .position(|c| *c == cur || (!cur.0 && !c.0))
                    .unwrap_or(0);
                let j = (i as isize + delta.signum()).rem_euclid(CYCLE.len() as isize) as usize;
                (s.llm.enabled, s.llm.backend) = CYCLE[j];
            }
            SKey::Time => {
                let (h, m) =
                    diskwise_core::settings::parse_time(&s.snapshots.time).unwrap_or((12, 30));
                let mins = (i32::from(h) * 60 + i32::from(m) + delta.signum() as i32 * 30)
                    .rem_euclid(24 * 60);
                s.snapshots.time = format!("{:02}:{:02}", mins / 60, mins % 60);
            }
            SKey::Folders => {
                let presets = self.folder_presets();
                let i = presets
                    .iter()
                    .position(|p| *p == s.snapshots.folders)
                    .map_or(0, |i| {
                        (i as isize + delta.signum()).rem_euclid(presets.len() as isize) as usize
                    });
                s.snapshots.folders = presets[i].clone();
            }
            SKey::Battery => s.snapshots.skip_on_battery ^= true,
            SKey::KeepDays => {
                s.snapshots.keep_days = step_in(KEEP_DAYS, s.snapshots.keep_days, delta)
            }
            SKey::Duplicates => s.checks.duplicates ^= true,
            SKey::Versions => s.checks.versions ^= true,
            SKey::Cold => s.checks.cold ^= true,
            SKey::Growth => s.checks.growth ^= true,
            SKey::ColdYears => s.cold.years = step_in(COLD_YEARS, s.cold.years, delta),
            SKey::ColdSize => s.cold.min_size_mb = step_in(SIZES_MB, s.cold.min_size_mb, delta),
            SKey::MinChange => {
                s.growth.min_change_mb = step_in(SIZES_MB, s.growth.min_change_mb, delta)
            }
            SKey::TrendDays => {
                s.growth.trend_days = step_in(TREND_DAYS, s.growth.trend_days, delta)
            }
            SKey::Colors => {
                let i = TUI_COLORS
                    .iter()
                    .position(|c| *c == s.tui.color)
                    .unwrap_or(0);
                let j = (i as isize + delta.signum()).rem_euclid(TUI_COLORS.len() as isize);
                s.tui.color = TUI_COLORS[j as usize].to_string();
            }
        }
        if self.save_settings(s) {
            match k {
                // A changed time moves the installed job.
                SKey::Time if self.schedule.installed => self.install_snapshots(),
                SKey::Duplicates => self.start_dupes(),
                SKey::Llm => self.start_ai(),
                SKey::Versions
                | SKey::Cold
                | SKey::Growth
                | SKey::ColdYears
                | SKey::ColdSize
                | SKey::MinChange
                | SKey::TrendDays => self.refresh_overtime(),
                _ => {}
            }
        }
    }

    /// Save, unless the file on disk couldn't be read. True if saved.
    fn save_settings(&mut self, next: Settings) -> bool {
        if let Some(problem) = &self.settings_problem {
            self.status = Some(problem.clone());
            return false;
        }
        if let Some(path) = &self.settings_path
            && let Err(e) = next.save(path)
        {
            self.status = Some(format!("Couldn't save the settings: {e}"));
            return false;
        }
        self.settings = next;
        true
    }

    fn toggle_snapshots(&mut self) {
        if cfg!(test) {
            self.schedule.installed ^= true;
            return;
        }
        if self.schedule.installed {
            self.status = Some(match schedule::uninstall() {
                Ok(()) => "Daily snapshots are off. Saved scans are kept.".into(),
                Err(e) => e,
            });
            self.refresh_schedule();
        } else {
            self.install_snapshots();
        }
    }

    fn install_snapshots(&mut self) {
        if cfg!(test) {
            return;
        }
        let result = std::env::current_exe()
            .map_err(|e| format!("Couldn't find this program: {e}"))
            .and_then(|p| {
                schedule::install(
                    &p,
                    &["snapshot", "--scheduled"],
                    &self.settings.snapshots.time,
                )
            });
        self.status = Some(match result {
            Ok(()) => format!(
                "Daily snapshots are on at {}.{}",
                self.settings.snapshots.time,
                if cfg!(target_os = "macos") {
                    " Give the program Full Disk Access, then ⏎ on Run now to check."
                } else {
                    ""
                }
            ),
            Err(e) => e,
        });
        self.refresh_schedule();
    }

    fn run_snapshot_now(&mut self) {
        if !self.schedule.installed {
            self.status = Some("Turn daily snapshots on first.".into());
            return;
        }
        if cfg!(test) {
            return;
        }
        self.status = Some(match schedule::run_now() {
            Ok(()) => {
                "Started in the background. Its result shows here when it's done (reopen the tab)."
                    .into()
            }
            Err(e) => e,
        });
    }
}

/// Where settings are saved (none in tests, so they never touch the real file).
pub fn settings_location() -> Option<std::path::PathBuf> {
    if cfg!(test) {
        None
    } else {
        Settings::default_path()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_adjust_and_skip_headings() {
        let mut app = super::super::sample_app("/srv/share");
        app.settings_sel = 0;
        app.move_setting(1);
        assert_eq!(app.settings_row(), Some(SKey::Snapshots));
        app.move_setting(-1);
        assert_eq!(app.settings_row(), Some(SKey::Snapshots));
        // Time moves in half hours and wraps.
        app.settings.snapshots.time = "23:45".into();
        app.move_setting(1);
        assert_eq!(app.settings_row(), Some(SKey::Time));
        app.adjust_setting(1);
        assert_eq!(app.settings.snapshots.time, "00:15");
        // Steps: from a hand-edited 75 MB, → goes to 100.
        app.settings_sel = ROWS
            .iter()
            .position(|r| *r == SRow::Item(SKey::ColdSize))
            .unwrap();
        app.settings.cold.min_size_mb = 75;
        app.adjust_setting(1);
        assert_eq!(app.settings.cold.min_size_mb, 100);
        app.adjust_setting(1);
        assert_eq!(app.settings.cold.min_size_mb, 250);
        app.adjust_setting(-1);
        assert_eq!(app.settings.cold.min_size_mb, 100);
        // Turning a check off empties that part of Over time.
        app.settings_sel = ROWS
            .iter()
            .position(|r| *r == SRow::Item(SKey::Cold))
            .unwrap();
        app.adjust_setting(1);
        assert!(!app.settings.checks.cold);
        assert!(!app.ot.as_ref().unwrap().checks.cold);
        // Settings that couldn't be read are never saved over.
        app.settings_problem = Some("broken".into());
        app.adjust_setting(1);
        assert!(!app.settings.checks.cold);
        assert_eq!(app.status.as_deref(), Some("broken"));
    }

    #[test]
    fn step_in_steps() {
        assert_eq!(step_in(&[1, 2, 5], 2, 1), 5);
        assert_eq!(step_in(&[1, 2, 5], 5, 1), 5);
        assert_eq!(step_in(&[1, 2, 5], 1, -1), 1);
        assert_eq!(step_in(&[1, 2, 5], 3, -1), 2);
        assert_eq!(step_in(&[1, 2, 5], 9, -1), 5);
    }
}
