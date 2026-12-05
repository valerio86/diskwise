//! The Duplicates tab: checked in the background after the scan, then the user
//! picks, per copy, what happens to it (and which copy is kept).

use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use diskwise_core::dupes::act::{self, How};
use diskwise_core::dupes::{self, Action, Copy, DupeProgress, Prefs, prefs};

use super::{App, Modal, ancestors, step};

/// A duplicated folder or file, as listed in the tab.
#[derive(Debug, Clone)]
pub struct DupeGroup {
    /// Stable while listed (see `dupes::group_id`).
    pub id: String,
    /// A pair of folders that are mostly the same (store once acts on the
    /// files they share; the Trash only on a partial copy).
    pub partial: bool,
    pub near: Option<dupes::NearFolders>,
    pub folder: bool,
    /// Files in one copy (1 for a file).
    pub files: u64,
    /// Size of one copy.
    pub size: u64,
    /// The keeper first.
    pub copies: Vec<Copy>,
    pub reclaimable: u64,
}

pub enum DupeState {
    NotStarted,
    Checking {
        progress: Arc<DupeProgress>,
        rx: mpsc::Receiver<dupes::Report>,
    },
    Ready {
        /// Groups whose copies already share storage (nothing to gain).
        shared: usize,
        /// Groups the user chose to keep as they are.
        kept: usize,
    },
    Unavailable(String),
}

/// One confirmed step (shared with the desktop app).
pub use act::Step as PlanItem;

impl App {
    /// Start (or restart) checking for duplicates in the background.
    pub fn start_dupes(&mut self) {
        // Whatever changed the duplicates (a scan, a Trash move, a choice
        // forgotten) changes what's over time too; that part is quick.
        self.refresh_overtime();
        if !self.settings.checks.duplicates {
            self.dupe_groups.clear();
            self.dupe_state =
                DupeState::Unavailable("Duplicates are turned off in Settings (5).".into());
            return;
        }
        if !self.live {
            self.dupe_state = DupeState::Unavailable(
                "Duplicates are checked on a fresh scan only: press r to scan again.".into(),
            );
            return;
        }
        if self.snap.large_files.is_empty() && self.snap.version < 5 {
            self.dupe_state =
                DupeState::Unavailable("This scan has no duplicate candidates.".into());
            return;
        }
        let progress = Arc::new(DupeProgress::default());
        let (tx, rx) = mpsc::channel();
        let snap = self.snap.clone();
        let prefs = self.prefs.clone();
        let cache = self.dupe_cache.clone();
        let p = progress.clone();
        std::thread::spawn(move || {
            let report = dupes::find(&snap, cache.as_deref(), Some(p), &prefs);
            let _ = tx.send(report);
        });
        self.dupe_state = DupeState::Checking { progress, rx };
    }

    pub fn dupes_checking(&self) -> bool {
        matches!(self.dupe_state, DupeState::Checking { .. })
    }

    /// Take the background result if it's ready. True if something changed.
    pub fn poll_dupes(&mut self) -> bool {
        let DupeState::Checking { rx, .. } = &self.dupe_state else {
            return false;
        };
        match rx.try_recv() {
            Ok(report) => {
                self.set_dupes(report);
                true
            }
            Err(mpsc::TryRecvError::Empty) => false,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.dupe_state =
                    DupeState::Unavailable("Checking for duplicates stopped unexpectedly.".into());
                true
            }
        }
    }

    pub fn set_dupes(&mut self, r: dupes::Report) {
        // Keep the selection on the same group if it's still there.
        let selected = self.selected_group().map(|g| g.id.clone());
        // Folders, then folders that are mostly the same, then files: acting
        // on a folder or a pair covers the files inside it.
        let near = r.near_folders.into_iter().map(|n| {
            let copies = n.copies.clone();
            (true, n.files_b, n.size_b, copies, Some(n))
        });
        let mut groups: Vec<DupeGroup> = r
            .folders
            .into_iter()
            .map(|g| (true, g.files, g.size, g.copies, None))
            .chain(near)
            .chain(
                r.groups
                    .into_iter()
                    .map(|g| (false, 1, g.size, g.copies, None)),
            )
            .map(|(folder, files, size, mut copies, near)| {
                // Put back what the user chose this session.
                let id = dupes::group_id(&copies);
                let reclaimable = match &near {
                    Some(n) => self.choices.apply_pair(&mut copies, n.contained),
                    None => self
                        .choices
                        .apply(&id, &mut copies, &self.prefs, &self.snap),
                };
                DupeGroup {
                    id,
                    folder,
                    files,
                    size,
                    copies,
                    reclaimable,
                    partial: near.is_some(),
                    near,
                }
            })
            .collect();
        // Groups whose last extra copy was kept as it is can drop to nothing.
        groups.retain(|g| {
            g.partial
                || g.reclaimable > 0
                || g.copies[1..].iter().any(|c| c.action != Some(Action::Keep))
        });
        self.dupe_groups = groups;
        // Marks stay on groups that are still listed.
        let listed: std::collections::HashSet<&str> =
            self.dupe_groups.iter().map(|g| g.id.as_str()).collect();
        self.dupe_marked.retain(|id| listed.contains(id.as_str()));
        self.dupe_state = DupeState::Ready {
            shared: r.already_shared.len(),
            kept: r.kept.len() + r.kept_folders.len(),
        };
        self.dupe_sel = selected
            .and_then(|id| self.dupe_groups.iter().position(|g| g.id == id))
            .unwrap_or(0)
            .min(self.dupe_groups.len().saturating_sub(1));
        self.copy_sel = 0;
    }

    pub fn selected_group(&self) -> Option<&DupeGroup> {
        self.dupe_groups.get(self.dupe_sel)
    }

    /// The selected group, if it's a pair of folders that are mostly the same.
    pub fn selected_near(&self) -> Option<&dupes::NearFolders> {
        self.selected_group().and_then(|g| g.near.as_ref())
    }

    pub fn dupe_rows(&self) -> usize {
        self.dupe_groups.len()
    }

    pub fn dupes_reclaimable(&self) -> u64 {
        self.dupe_groups.iter().map(|g| g.reclaimable).sum()
    }

    pub fn move_dupe(&mut self, delta: isize) {
        self.dupe_sel = step(self.dupe_sel, delta, self.dupe_rows());
        self.copy_sel = 0;
    }

    pub fn move_copy(&mut self, delta: isize) {
        let n = self.selected_group().map_or(0, |g| g.copies.len());
        self.copy_sel = step(self.copy_sel, delta, n);
    }

    pub(super) fn save_prefs(&mut self) {
        if let Some(path) = &self.prefs_path
            && let Err(e) = self.prefs.save(path)
        {
            self.status = Some(format!("Couldn't save your choice: {e}"));
        }
    }

    /// Change what happens to the selected copy: Trash → Store once (where
    /// possible) → Keep as is (remembered) → Trash …
    pub fn cycle_action(&mut self) {
        let (i, sel) = (self.copy_sel, self.dupe_sel);
        let Some(g) = self.dupe_groups.get(sel) else {
            return;
        };
        if i == 0 {
            self.status = Some("This is the copy that's kept. Select another and press p to keep that one instead.".into());
            return;
        }
        let (keeper, copy) = (&g.copies[0], &g.copies[i]);
        if copy.action == Some(Action::Nothing) {
            self.status = Some(Action::Nothing.explain().into());
            return;
        }
        let options = match &g.near {
            Some(n) => dupes::pair_choices(&g.copies, n.contained),
            None => dupes::choices(keeper, copy),
        };
        let now = copy.action;
        let next = match options.iter().position(|a| Some(*a) == now) {
            Some(p) => options[(p + 1) % options.len()],
            None => options[0],
        };
        let path = copy.path.clone();
        self.choices.set_action(&path, next);
        let g = &mut self.dupe_groups[sel];
        g.copies[i].action = Some(next);
        g.reclaimable = dupes::reclaimable(&g.copies);
        let synced = g.copies[i].synced;
        if next == Action::Keep || now == Some(Action::Keep) {
            self.prefs.set_kept(&path, next == Action::Keep);
            self.save_prefs();
            // Over time honors "kept as it is" too.
            self.refresh_overtime();
        }
        if next == Action::Trash && synced {
            self.status = Some("This copy is in a synced folder: moving it to the Trash removes it on every synced device too.".into());
        }
    }

    /// Keep the selected copy instead, and offer to remember the choice for
    /// the two folders involved.
    pub fn make_keeper(&mut self) {
        if self.near_only_info() {
            return;
        }
        let (i, sel) = (self.copy_sel, self.dupe_sel);
        if i == 0 || sel >= self.dupe_groups.len() {
            return;
        }
        let previous = self.dupe_groups[sel].copies[0].path.clone();
        let chosen = self.dupe_groups[sel].copies[i].path.clone();
        let id = self.dupe_groups[sel].id.clone();
        self.choices.set_keeper(&id, &chosen);
        // Swap, then put back the other copies' chosen actions where still valid.
        let g = &mut self.dupe_groups[sel];
        g.reclaimable = self
            .choices
            .apply(&id, &mut g.copies, &self.prefs, &self.snap);
        self.copy_sel = 0;
        self.modal = prefs::folder_pair(&chosen, &previous)
            .map(|(prefer, over)| Modal::PreferFolder { prefer, over });
        if self.modal.is_none() {
            self.status = Some(format!("Keeping {} instead.", super::tilde_path(&chosen)));
        }
    }

    /// "Always prefer copies in `prefer` over copies in `over`": saved, then
    /// every group is checked again.
    pub fn remember_folder_order(&mut self, prefer: &str, over: &str) {
        self.prefs.add_folder_order(prefer, over);
        self.save_prefs();
        self.start_dupes();
        self.status = Some(format!(
            "From now on, copies in {} are kept over copies in {}.",
            super::tilde_path(prefer),
            super::tilde_path(over)
        ));
    }

    /// Ask which folder around the selected copy holds intentional duplicates.
    pub fn request_intentional(&mut self) {
        let Some(g) = self.selected_group() else {
            return;
        };
        let path = g.copies[self.copy_sel].path.clone();
        let mut options: Vec<String> = Vec::new();
        if g.folder {
            options.push(path.clone());
        }
        for a in ancestors(&path) {
            // Never a whole home folder or anything above it.
            if self.protection.is_home(a)
                || self.protection.reason(a).is_some()
                || !a.starts_with(&self.root_display)
            {
                break;
            }
            options.push(a.to_string());
        }
        if options.is_empty() {
            self.status = Some("There's no folder here to mark.".into());
            return;
        }
        self.modal = Some(Modal::ChooseFolder {
            options,
            selected: 0,
        });
    }

    pub fn mark_intentional(&mut self, folder: &str) {
        self.prefs.set_intentional(folder, true);
        self.save_prefs();
        self.start_dupes();
        self.status = Some(format!(
            "Duplicates in {} are now kept as they are (m lists what's remembered, to undo).",
            super::tilde_path(folder)
        ));
    }

    /// Show what's remembered, to review or forget.
    pub fn open_remembered(&mut self) {
        let items = self.prefs.remembered();
        if items.is_empty() {
            self.status = Some("Nothing is remembered yet.".into());
            return;
        }
        self.modal = Some(Modal::Remembered { items, selected: 0 });
    }

    /// Forget one remembered choice, then check duplicates again.
    pub fn forget_remembered(&mut self, key: &str) {
        if self.prefs_unreadable {
            self.status =
                Some("Your saved choices couldn't be read, so they can't be changed here.".into());
            return;
        }
        // Only takes effect once it's saved, so memory and file never disagree.
        let mut next = self.prefs.clone();
        if !next.forget(key) {
            return;
        }
        if let Some(path) = &self.prefs_path
            && let Err(e) = next.save(path)
        {
            self.status = Some(format!("Couldn't save: {e}"));
            return;
        }
        self.prefs = next;
        self.start_dupes();
        let items = self.prefs.remembered();
        if !items.is_empty() {
            self.modal = Some(Modal::Remembered { items, selected: 0 });
        }
        self.status = Some("Forgotten. Checking duplicates again…".into());
    }

    /// For a pair of folders that are mostly the same, the first is always
    /// the one kept as it is: explain instead of swapping.
    fn near_only_info(&mut self) -> bool {
        if self.selected_near().is_none() {
            return false;
        }
        self.status = Some(
            "For folders that are mostly the same, the first stays as it is and only files the second shares with it change."
                .into(),
        );
        true
    }

    /// Mark or unmark the selected group, then move to the next one.
    pub fn toggle_mark(&mut self) {
        let Some(id) = self.selected_group().map(|g| g.id.clone()) else {
            return;
        };
        if !self.dupe_marked.remove(&id) {
            self.dupe_marked.insert(id);
        }
        self.move_dupe(1);
        self.mark_status();
    }

    /// Mark every group, or clear the marks if they all are.
    pub fn toggle_mark_all(&mut self) {
        if !self.dupe_groups.is_empty() && self.dupe_marked.len() == self.dupe_groups.len() {
            self.dupe_marked.clear();
        } else {
            self.dupe_marked = self.dupe_groups.iter().map(|g| g.id.clone()).collect();
        }
        self.mark_status();
    }

    /// Mark every group whose copies sit in the same folders as the selected
    /// group's (e.g. the same photos picked into two wallpaper folders).
    pub fn mark_similar(&mut self) {
        let Some(g) = self.selected_group() else {
            return;
        };
        let folders = dupes::group_folders(&g.copies);
        let similar: Vec<String> = self
            .dupe_groups
            .iter()
            .filter(|h| h.folder == g.folder && dupes::group_folders(&h.copies) == folders)
            .map(|h| h.id.clone())
            .collect();
        let n = similar.len();
        self.dupe_marked.extend(similar);
        self.status = Some(format!(
            "Marked {n} {} with copies in {}. {}",
            if n == 1 { "group" } else { "groups" },
            folders
                .iter()
                .map(|f| super::tilde_path(f))
                .collect::<Vec<_>>()
                .join(" and "),
            self.marked_summary()
        ));
    }

    fn marked_summary(&self) -> String {
        if self.dupe_marked.is_empty() {
            return "Nothing marked.".into();
        }
        let freed: u64 = self
            .dupe_groups
            .iter()
            .filter(|g| self.dupe_marked.contains(&g.id))
            .map(|g| g.reclaimable)
            .sum();
        format!(
            "{} marked ({}): d does them all.",
            self.dupe_marked.len(),
            diskwise_core::human_bytes(freed)
        )
    }

    fn mark_status(&mut self) {
        self.status = Some(self.marked_summary());
    }

    /// Ask to carry out the chosen actions of the marked groups, or of the
    /// selected group when none is marked.
    pub fn request_dupe_actions(&mut self) {
        if !self.live {
            self.modal = Some(Modal::Message {
                title: "Scan again first".into(),
                body: "This is a saved scan, so diskwise won't change anything from it. Press r to scan again.".into(),
            });
            return;
        }
        // In list order: folders, then pairs, then files.
        let groups: Vec<&DupeGroup> = if self.dupe_marked.is_empty() {
            self.selected_group().into_iter().collect()
        } else {
            self.dupe_groups
                .iter()
                .filter(|g| self.dupe_marked.contains(&g.id))
                .collect()
        };
        if groups.is_empty() {
            return;
        }
        let several = groups.len() > 1;
        let count = groups.len();
        let plan = act::plan_many(
            groups
                .iter()
                .map(|g| (g.copies.as_slice(), g.folder, g.partial)),
        );
        if plan.steps.is_empty() {
            self.modal = Some(Modal::Message {
                title: "Nothing chosen yet".into(),
                body: if plan.undecided > 0 && several {
                    "The extra copies in the marked groups are your call: choose what happens to them first (select one with ← → and press space).".into()
                } else if plan.undecided > 0 {
                    "The extra copies here are your call: select one with ← → and press space to choose what happens to it.".into()
                } else if several {
                    "Nothing in the marked groups is set to change.".into()
                } else {
                    "Nothing in this group is set to change.".into()
                },
            });
            return;
        }
        let warning = plan.warning();
        let plan = plan.steps;
        self.modal = Some(Modal::ConfirmDupes {
            plan,
            groups: count,
            warning,
        });
    }

    /// Carry out a confirmed plan, checking each step again right before it.
    pub fn apply_dupes(
        &mut self,
        plan: &[PlanItem],
        trasher: impl Fn(&Path) -> Result<(), String>,
    ) -> String {
        let (mut freed, mut trashed, mut stored) = (0u64, 0, 0);
        let mut failures = Vec::new();
        for item in plan {
            match act::apply(
                &self.snap,
                &self.protection,
                &item.target,
                item.how,
                &trasher,
            ) {
                Ok(done) => {
                    if item.how == How::Trash {
                        self.remove_from_tree(&item.target.copy);
                        self.remove_from_findings(&item.target.copy, item.bytes);
                    }
                    act::record(&mut self.snap, &item.target, item.how);
                    if done.freed_anything(item.how) {
                        if item.how == How::Trash {
                            trashed += 1;
                        } else {
                            stored += 1;
                        }
                        freed += item.bytes;
                    }
                    if let Some(e) = done.stopped {
                        failures.push(e);
                    }
                }
                Err(e) => failures.push(e),
            }
        }
        self.reindex();
        self.selected = self.selected.min(self.entries().len().saturating_sub(1));
        self.dupe_marked.clear();
        self.start_dupes();
        let mut msg = diskwise_core::wording::dupes_done(trashed, stored, freed);
        if !failures.is_empty() {
            msg.push_str(&format!(
                " {} failed: {}",
                failures.len(),
                failures.join("; ")
            ));
        }
        msg
    }

    /// Show the selected copy (or the nearest folder of it that's listed) in Browse.
    pub fn reveal_copy(&mut self) {
        let Some(g) = self.selected_group() else {
            return;
        };
        let path = g.copies[self.copy_sel].path.clone();
        let shown = std::iter::once(path.as_str())
            .chain(ancestors(&path))
            .find(|p| self.locate(p).is_some_and(|i| !i.is_empty()))
            .map(String::from);
        match shown {
            Some(p) => self.reveal(&p),
            None => self.status = Some(format!("{path} isn't in the scanned tree.")),
        }
    }
}

/// Where preferences are saved (none in tests, so they never touch the real file).
pub fn prefs_location() -> Option<PathBuf> {
    if cfg!(test) {
        None
    } else {
        Prefs::default_path()
    }
}

/// The hash cache (none in tests).
pub fn cache_location() -> Option<PathBuf> {
    if cfg!(test) {
        None
    } else {
        dupes::default_cache_path()
    }
}

#[cfg(test)]
mod tests {
    use super::super::Tab;
    use super::*;
    use std::io::Write;

    fn dir(tag: &str) -> PathBuf {
        let d = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(format!("tui-dupes-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::canonicalize(d).unwrap()
    }

    fn write(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::File::create(path)
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }

    fn app_for(d: &Path) -> App {
        let opts = diskwise_core::ScanOptions {
            min_node_size: 0,
            ..Default::default()
        };
        let snap = diskwise_core::snapshot(d, opts, false).unwrap();
        let mut app = App::new(snap, vec![]);
        let report = dupes::find(&app.snap, None, None, &app.prefs.clone());
        app.set_dupes(report);
        app.tab = Tab::Duplicates;
        app
    }

    #[test]
    fn choose_and_carry_out() {
        let d = dir("carry");
        let a: Vec<u8> = (0..(2u32 << 20)).map(|i| (i % 251) as u8).collect();
        write(&d.join("Docs/a.bin"), &a);
        write(&d.join("Docs/a copy.bin"), &a);
        write(&d.join("Other/a.bin"), &a);
        write(&d.join("Docs/notes.txt"), b"only here");
        write(&d.join("Other/more.txt"), b"different");
        let mut app = app_for(&d);
        assert_eq!(app.dupe_groups.len(), 1);
        let g = app.selected_group().unwrap().clone();
        assert!(g.copies[0].path.ends_with("/Docs/a.bin"), "{:?}", g.copies);
        let named = g
            .copies
            .iter()
            .position(|c| c.path.ends_with("a copy.bin"))
            .unwrap();
        assert_eq!(g.copies[named].action, Some(Action::Trash));

        // The other copy: in doubt. Choose Trash for it with space.
        let other = g
            .copies
            .iter()
            .position(|c| c.path.ends_with("Other/a.bin"))
            .unwrap();
        app.copy_sel = other;
        let before = app.selected_group().unwrap().copies[other].action;
        app.cycle_action();
        let after = app.selected_group().unwrap().copies[other].action;
        assert_ne!(before, after);
        while app.selected_group().unwrap().copies[other].action != Some(Action::Trash) {
            app.cycle_action();
        }

        app.request_dupe_actions();
        let Some(Modal::ConfirmDupes { plan, .. }) = app.modal.take() else {
            panic!("expected a confirmation");
        };
        assert_eq!(plan.len(), 2);
        let trashed = std::cell::RefCell::new(Vec::new());
        let msg = app.apply_dupes(&plan, |p: &Path| {
            trashed.borrow_mut().push(p.to_path_buf());
            std::fs::remove_file(p).map_err(|e| e.to_string())
        });
        assert!(msg.starts_with("Moved 2 copies to the Trash"), "{msg}");
        assert_eq!(trashed.borrow().len(), 2);
        assert!(d.join("Docs/a.bin").exists(), "the keeper stays");
        // The candidate list no longer has the trashed copies.
        assert!(
            app.snap
                .large_files
                .iter()
                .all(|f| f.path.ends_with("Docs/a.bin"))
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn swapping_keeper_offers_folder_preference() {
        let d = dir("swap");
        let a: Vec<u8> = (0..(2u32 << 20)).map(|i| (i % 241) as u8).collect();
        write(&d.join("Projects/x/a.bin"), &a);
        write(&d.join("Projects/x/notes.txt"), b"n");
        write(&d.join("Downloads/a.bin"), &a);
        write(&d.join("Downloads/other.txt"), b"o");
        let mut app = app_for(&d);
        let keeper = app.selected_group().unwrap().copies[0].path.clone();
        app.copy_sel = 1;
        app.make_keeper();
        assert_ne!(app.selected_group().unwrap().copies[0].path, keeper);
        assert!(
            matches!(app.modal, Some(Modal::PreferFolder { .. })),
            "{:?}",
            app.modal
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn remembered_choices_can_be_undone() {
        let d = dir("remember");
        let a: Vec<u8> = vec![9; 2 << 20];
        write(&d.join("site/a.bin"), &a);
        write(&d.join("site/x.txt"), b"x");
        write(&d.join("other/a.bin"), &a);
        let mut app = app_for(&d);
        app.open_remembered();
        assert!(app.modal.is_none(), "nothing remembered yet");
        app.mark_intentional(&d.join("site").display().to_string());
        app.open_remembered();
        let Some(Modal::Remembered { items, .. }) = app.modal.take() else {
            panic!("expected the list");
        };
        assert_eq!(items.len(), 1);
        app.forget_remembered(&items[0].key);
        assert!(app.prefs.remembered().is_empty());
        assert!(app.modal.is_none());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_partial_copy_can_go_to_the_trash() {
        let d = dir("pair");
        let big =
            |seed: u8| -> Vec<u8> { (0..(4u32 << 20)).map(|i| (i % 233) as u8 ^ seed).collect() };
        for i in 0..5u8 {
            write(&d.join(format!("Full/P/f{i}.bin")), &big(i));
        }
        write(&d.join("Full/own.txt"), b"x");
        write(&d.join("Part/P/f0.bin"), &big(0));
        write(&d.join("Part/P/renamed.bin"), &big(1));
        write(&d.join("Part/P/f2.bin"), &big(2)); // 12 MB: over the 10 MB minimum
        write(&d.join("Part/other.txt"), b"y");
        let mut app = app_for(&d);
        let i = app
            .dupe_groups
            .iter()
            .position(|g| g.partial)
            .expect("a pair");
        app.dupe_sel = i;
        app.copy_sel = 1;
        // Its files aren't listed again as file groups.
        assert_eq!(
            app.dupe_groups.len(),
            1,
            "only the pair: {:?}",
            app.dupe_groups
                .iter()
                .map(|g| &g.copies[0].path)
                .collect::<Vec<_>>()
        );
        while app.selected_group().unwrap().copies[1].action != Some(Action::Trash) {
            app.cycle_action();
        }
        app.request_dupe_actions();
        let Some(Modal::ConfirmDupes { plan, .. }) = app.modal.take() else {
            panic!("expected a confirmation");
        };
        assert!(plan[0].target.partial);
        let msg = app.apply_dupes(&plan, |p: &Path| {
            std::fs::remove_dir_all(p).map_err(|e| e.to_string())
        });
        assert!(msg.contains("Trash"), "{msg}");
        assert!(!d.join("Part/P").exists() && d.join("Full/P/f1.bin").exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn similar_groups_are_marked_and_done_together() {
        let d = dir("marked");
        let photo = |seed: u32| -> Vec<u8> {
            (0..(2u32 << 20))
                .map(|i| (i.wrapping_mul(31).wrapping_add(seed) % 251) as u8)
                .collect()
        };
        // Three photos picked into two wallpaper folders, one more elsewhere.
        for i in 0..3 {
            write(&d.join(format!("Pictures/2017/p{i}.jpg")), &photo(i));
            write(&d.join(format!("Drive/Trip/p{i}.jpg")), &photo(i));
        }
        write(&d.join("Pictures/2017/only.txt"), b"a");
        write(&d.join("Drive/Trip/only.txt"), b"b");
        write(&d.join("Pictures/2017/q.jpg"), &photo(9));
        write(&d.join("Elsewhere/q.jpg"), &photo(9));
        let mut app = app_for(&d);
        assert_eq!(app.dupe_groups.len(), 4, "{:?}", app.dupe_groups);
        app.dupe_sel = app
            .dupe_groups
            .iter()
            .position(|g| g.copies.iter().any(|c| c.path.ends_with("/Trip/p0.jpg")))
            .unwrap();
        app.mark_similar();
        assert_eq!(app.dupe_marked.len(), 3, "{:?}", app.status);
        // The Trash for each, whatever the disk (store once needs clones).
        for g in app.dupe_groups.iter_mut() {
            if app.dupe_marked.contains(&g.id) {
                g.copies[1].action = Some(Action::Trash);
            }
        }
        app.request_dupe_actions();
        let Some(Modal::ConfirmDupes { plan, groups, .. }) = app.modal.take() else {
            panic!("expected a confirmation: {:?}", app.modal);
        };
        assert_eq!((groups, plan.len()), (3, 3));
        assert!(plan.iter().all(|s| !s.target.copy.ends_with("q.jpg")));
        let msg = app.apply_dupes(&plan, |p: &Path| {
            std::fs::remove_file(p).map_err(|e| e.to_string())
        });
        assert!(msg.starts_with("Moved 3 copies to the Trash"), "{msg}");
        assert!(d.join("Pictures/2017/q.jpg").exists() && d.join("Elsewhere/q.jpg").exists());
        assert!(app.dupe_marked.is_empty(), "marks are cleared after");
        // Marking all, then again, clears them.
        app.dupe_groups.truncate(2);
        app.toggle_mark_all();
        assert_eq!(app.dupe_marked.len(), 2);
        app.toggle_mark_all();
        assert!(app.dupe_marked.is_empty());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn saved_scans_are_never_acted_on() {
        let d = dir("saved");
        let a: Vec<u8> = vec![7; 2 << 20];
        write(&d.join("A/a.bin"), &a);
        write(&d.join("A/x.txt"), b"x");
        write(&d.join("B/a.bin"), &a);
        let mut app = app_for(&d);
        app.live = false;
        app.request_dupe_actions();
        assert!(matches!(app.modal, Some(Modal::Message { .. })));
        app.modal = None;
        app.start_dupes();
        assert!(matches!(app.dupe_state, DupeState::Unavailable(_)));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
