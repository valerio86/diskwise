//! Cold data: big folders and files in people's own folders that nothing has
//! changed for a long time (two years by default). Suggestions to archive
//! them elsewhere (another drive, a NAS), never to delete: a folder of photos
//! nobody touched since 2021 is usually precious, not junk. Information only;
//! there is no archive action.
//!
//! "Untouched" means not *modified*: access times aren't reliable (most
//! systems update them lazily or not at all), so a folder that's often looked
//! at but never changed still counts. Worth saying wherever it's shown.

use serde::{Deserialize, Serialize};

use crate::actions::Protection;
use crate::dupes::Prefs;
use crate::model::{Node, NodeKind, Snapshot};

/// Untouched for this long counts as cold.
pub const DEFAULT_MIN_AGE_DAYS: u32 = 730;
/// Smaller things aren't worth moving one by one.
pub const DEFAULT_MIN_SIZE: u64 = 100 * 1000 * 1000;

#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub min_age_days: u32,
    pub min_size: u64,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            min_age_days: DEFAULT_MIN_AGE_DAYS,
            min_size: DEFAULT_MIN_SIZE,
        }
    }
}

/// A folder (or file) nothing in which changed since `newest_mtime`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColdItem {
    /// Display path.
    pub path: String,
    pub is_dir: bool,
    pub allocated: u64,
    pub files: u64,
    /// The most recent change anywhere inside, Unix seconds.
    pub newest_mtime: i64,
    /// Inside a synced folder: moving it elsewhere removes it from the sync.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub synced: bool,
}

/// Cold items under one top-level folder of a home (`~/Photos`, `~/Documents`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Area {
    pub path: String,
    pub allocated: u64,
    /// Indices into `Report::items`, biggest first.
    pub items: Vec<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Report {
    /// Changed before this (Unix seconds) counts as cold.
    pub cutoff: i64,
    /// Biggest first. None is inside another.
    pub items: Vec<ColdItem>,
    /// The same items by top-level folder, biggest first.
    pub areas: Vec<Area>,
}

impl Report {
    pub fn total(&self) -> u64 {
        self.items.iter().map(|i| i.allocated).sum()
    }
}

/// Find cold folders and files in people's own folders of `snap` (everything
/// for a scan of a folder outside any home, like a share in /srv).
/// Folders and files marked "keep here" in `prefs` are left out, with
/// everything inside them.
pub fn find(snap: &Snapshot, now: i64, opts: Options, prefs: &Prefs) -> Report {
    let protection = Protection::for_platform(snap.platform());
    let cutoff = now - i64::from(opts.min_age_days) * 86_400;
    let root = snap.display_root();
    let mut report = Report {
        cutoff,
        ..Default::default()
    };
    let collect = crate::dupes::collect_at_root(&root, &protection);
    let w = Walk {
        protection: &protection,
        cutoff,
        min: opts.min_size,
        synced: &snap.synced_roots,
        prefs,
    };
    w.node(&snap.tree, &root, collect, &mut report.items);
    report.items.sort_by(|a, b| {
        b.allocated
            .cmp(&a.allocated)
            .then_with(|| a.path.cmp(&b.path))
    });
    // Group by the top-level folder of the home each item is in.
    let mut areas: Vec<Area> = Vec::new();
    for (i, item) in report.items.iter().enumerate() {
        let area = area_of(&item.path, &protection).unwrap_or_else(|| root.clone());
        match areas.iter_mut().find(|a| a.path == area) {
            Some(a) => {
                a.allocated += item.allocated;
                a.items.push(i);
            }
            None => areas.push(Area {
                path: area,
                allocated: item.allocated,
                items: vec![i],
            }),
        }
    }
    areas.sort_by(|a, b| {
        b.allocated
            .cmp(&a.allocated)
            .then_with(|| a.path.cmp(&b.path))
    });
    report.areas = areas;
    report
}

struct Walk<'a> {
    protection: &'a Protection,
    cutoff: i64,
    min: u64,
    synced: &'a [String],
    prefs: &'a Prefs,
}

impl Walk<'_> {
    fn node(&self, node: &Node, path: &str, collect: bool, out: &mut Vec<ColdItem>) {
        if node.allocated < self.min || self.prefs.is_kept_here(path) {
            return;
        }
        let candidate = collect
            && !node.incomplete
            && !node.lossy_name
            && node.newest_mtime > 0
            && node.newest_mtime < self.cutoff
            && matches!(node.kind, NodeKind::Dir | NodeKind::File)
            // A whole home isn't something to archive; what's in it may be.
            && !self.protection.is_home(path)
            // Holding something that stays here: look inside instead.
            && !self.prefs.keep_here.iter().any(|k| inside(k, path))
            && self.protection.reason(path).is_none();
        if candidate {
            out.push(ColdItem {
                path: path.to_string(),
                is_dir: node.kind == NodeKind::Dir,
                allocated: node.allocated,
                files: node.files,
                newest_mtime: node.newest_mtime,
                // At or inside a synced folder, or holding one.
                synced: self
                    .synced
                    .iter()
                    .any(|r| path == r || inside(path, r) || inside(r, path)),
            });
            return;
        }
        if node.kind != NodeKind::Dir {
            return;
        }
        for child in &node.children {
            if child.kind != NodeKind::Dir && child.kind != NodeKind::File {
                continue;
            }
            let child_path = join(path, &child.name);
            let child_collect = if child.kind == NodeKind::Dir {
                crate::dupes::collect_in(collect, path, &child.name, &child_path, self.protection)
            } else {
                collect
            };
            self.node(child, &child_path, child_collect, out);
        }
    }
}

/// `/Users/x/Photos/2021/a` → `/Users/x/Photos`: the folder right inside the
/// home it's in.
fn area_of(path: &str, protection: &Protection) -> Option<String> {
    let mut cur = std::path::Path::new(path);
    while let Some(parent) = cur.parent() {
        let p = parent.to_str()?;
        if protection.is_user_home(p) || protection.is_home(p) {
            return cur.to_str().map(str::to_string);
        }
        cur = parent;
    }
    None
}

fn inside(path: &str, dir: &str) -> bool {
    dir == "/"
        || path
            .strip_prefix(dir)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Node;

    fn dir(name: &str, children: Vec<Node>) -> Node {
        let mut n = Node::new(name.into(), NodeKind::Dir);
        for c in &children {
            n.allocated += c.allocated;
            n.files += c.files.max(1);
            n.newest_mtime = n.newest_mtime.max(c.newest_mtime);
            n.incomplete |= c.incomplete;
        }
        n.children = children;
        n
    }
    fn file(name: &str, mb: u64, mtime: i64) -> Node {
        let mut n = Node::new(name.into(), NodeKind::File);
        n.allocated = mb * 1_000_000;
        n.files = 1;
        n.newest_mtime = mtime;
        n
    }

    const YEAR: i64 = 365 * 86_400;

    fn snap(tree: Node, root: &str) -> Snapshot {
        Snapshot {
            version: crate::model::SNAPSHOT_VERSION,
            os: crate::platform::CURRENT.os.into(),
            root: root.into(),
            scanned_at: 0,
            duration_ms: 0,
            min_node_size: 0,
            one_filesystem: true,
            tree,
            errors: Default::default(),
            skipped_mounts: vec![],
            system: None,
            large_files: vec![],
            synced_roots: vec![
                "/srv/share/Synced".into(),
                "/srv/share/Archive/Dropbox-old".into(),
            ],
            links: vec![],
        }
    }

    #[test]
    fn finds_the_biggest_untouched_folders() {
        let now = 10 * YEAR;
        // A share outside any home: everything in it is someone's files.
        let tree = dir(
            "/srv/share",
            vec![
                dir(
                    "Photos",
                    vec![
                        dir("2019", vec![file("a.raw", 300, now - 5 * YEAR)]),
                        dir("2025", vec![file("b.raw", 300, now - YEAR / 2)]),
                    ],
                ),
                // All cold: listed once, as a whole.
                dir(
                    "Old",
                    vec![
                        dir("x", vec![file("x.bin", 150, now - 3 * YEAR)]),
                        file("y.bin", 150, now - 4 * YEAR),
                    ],
                ),
                // Too small.
                dir("Small", vec![file("s", 10, now - 9 * YEAR)]),
                dir("Synced", vec![file("big.iso", 200, now - 3 * YEAR)]),
                // Holds a synced folder.
                dir(
                    "Archive",
                    vec![dir("Dropbox-old", vec![file("z", 120, now - 3 * YEAR)])],
                ),
                // A big cold file next to fresh ones.
                dir(
                    "Mixed",
                    vec![file("old.iso", 500, now - 3 * YEAR), file("new", 1, now)],
                ),
            ],
        );
        let r = find(
            &snap(tree.clone(), "/srv/share"),
            now,
            Options::default(),
            &Prefs::default(),
        );
        let paths: Vec<&str> = r.items.iter().map(|i| i.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/srv/share/Mixed/old.iso",
                "/srv/share/Old",
                "/srv/share/Photos/2019",
                "/srv/share/Synced",
                "/srv/share/Archive",
            ]
        );
        assert!(r.items[3].synced && r.items[4].synced && !r.items[0].synced);
        assert!(!r.items[0].is_dir && r.items[1].is_dir);
        assert_eq!(r.total(), 1_420_000_000);
        // "Keep here" leaves a folder and what's in it out.
        let mut prefs = Prefs::default();
        prefs.keep_here("/srv/share/Photos");
        prefs.keep_here("/srv/share/Old/x");
        let r = find(&snap(tree, "/srv/share"), now, Options::default(), &prefs);
        let paths: Vec<&str> = r.items.iter().map(|i| i.path.as_str()).collect();
        assert!(!paths.iter().any(|p| p.contains("Photos")), "{paths:?}");
        // Old isn't cold as a whole any more (x stays), but y.bin is.
        assert!(paths.contains(&"/srv/share/Old/y.bin"), "{paths:?}");
        assert!(!paths.contains(&"/srv/share/Old"), "{paths:?}");
    }

    #[test]
    fn skips_incomplete_and_unknown() {
        let now = 10 * YEAR;
        let mut unreadable = file("a", 300, now - 5 * YEAR);
        unreadable.incomplete = true;
        let tree = dir("/srv/share", vec![dir("Locked", vec![unreadable])]);
        let r = find(
            &snap(tree, "/srv/share"),
            now,
            Options::default(),
            &Prefs::default(),
        );
        assert!(r.items.is_empty());
    }
}
