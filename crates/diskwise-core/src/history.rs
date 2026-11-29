//! Growth between scans: "what grew since last time".
//!
//! Every full scan the apps make is saved here as a small entry (the size
//! tree only: no candidate lists, no system facts), so the next scan can be
//! compared with it without anyone having to keep snapshots by hand. Entries
//! live in the settings folder (`history/`), one file per scan, named by scan
//! time and a hash of the root, so scans of different folders never mix.
//!
//! What's kept: the two latest entries of each root (so "since last time"
//! always works), then the latest of each earlier (local) day, at most
//! [`KEEP`] per root and [`KEEP_ALL`] in all (the oldest go first). A home
//! folder's tree is well under a megabyte.
//!
//! Only scans made the same way are compared: same smallest listed size,
//! and other mounted filesystems left out (or not) alike. Otherwise a drive
//! mounted inside the root would show up as growth.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::{Node, NodeKind, Snapshot};

/// Most entries kept per scanned folder.
pub const KEEP: usize = 60;
/// Most entries kept in all.
pub const KEEP_ALL: usize = 300;
/// Smaller changes aren't listed (the totals still count them).
pub const DEFAULT_MIN_CHANGE: u64 = 100 * 1000 * 1000;

const ENTRY_VERSION: u32 = 1;

/// One saved scan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub version: u32,
    pub os: String,
    pub root: String,
    pub scanned_at: i64,
    pub min_node_size: u64,
    #[serde(default = "yes")]
    pub one_filesystem: bool,
    pub tree: Node,
}

fn yes() -> bool {
    true
}

/// A saved scan on disk, before it's read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub path: PathBuf,
    pub scanned_at: i64,
}

/// Where the history is kept: the settings folder's `history/`.
pub fn default_dir() -> Option<PathBuf> {
    crate::platform::config_dir().map(|d| d.join("history"))
}

fn root_tag(root: &str) -> String {
    blake3::hash(root.as_bytes()).to_hex()[..16].to_string()
}

/// Save `snap` to `dir` and prune older entries of the same root. Returns the
/// new entry's path.
pub fn save(dir: &Path, snap: &Snapshot) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let entry = Entry {
        version: ENTRY_VERSION,
        os: snap.os.clone(),
        root: snap.root.clone(),
        scanned_at: snap.scanned_at,
        min_node_size: snap.min_node_size,
        one_filesystem: snap.one_filesystem,
        tree: snap.tree.clone(),
    };
    let tag = root_tag(&snap.root);
    let path = dir.join(format!("{}-{tag}.json", snap.scanned_at));
    let tmp = dir.join(format!(".{}-{tag}.json.tmp", snap.scanned_at));
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&serde_json::to_vec(&entry).map_err(std::io::Error::other)?)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, &path)?;
    // Saved: tidying up is best effort (another diskwise may be pruning too).
    prune(dir, &snap.root);
    Ok(path)
}

/// Save `snap` to the default history folder, as every full scan in the apps
/// does. Returns why it couldn't, for a note (history is a nicety: never fail
/// a scan over it).
pub fn remember(snap: &Snapshot) -> Result<PathBuf, String> {
    let dir = default_dir().ok_or("no settings folder (HOME isn't set)")?;
    save(&dir, snap).map_err(|e| format!("couldn't save the scan to {}: {e}", dir.display()))
}

/// Saved scans of `root` in `dir`, newest first.
pub fn list(dir: &Path, root: &str) -> Vec<Saved> {
    let suffix = format!("-{}.json", root_tag(root));
    let mut out: Vec<Saved> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let at = name.strip_suffix(&suffix)?.parse::<i64>().ok()?;
            Some(Saved {
                path: e.path(),
                scanned_at: at,
            })
        })
        .collect();
    out.sort_by_key(|s| std::cmp::Reverse(s.scanned_at));
    out
}

pub fn load(path: &Path) -> std::io::Result<Entry> {
    let bytes = std::fs::read(path)?;
    serde_json::from_slice(&bytes).map_err(std::io::Error::other)
}

/// The saved scan of `snap`'s root to compare it with: the newest made the
/// same way at least `min_age` seconds before it (0: the one before it),
/// skipping `snap` itself if it's saved already.
pub fn previous(dir: &Path, snap: &Snapshot, min_age: i64) -> Option<Entry> {
    list(dir, &snap.root)
        .into_iter()
        .filter(|s| s.scanned_at < snap.scanned_at && snap.scanned_at - s.scanned_at >= min_age)
        .find_map(|s| {
            load(&s.path).ok().filter(|e| {
                e.root == snap.root
                    && e.min_node_size == snap.min_node_size
                    && e.one_filesystem == snap.one_filesystem
            })
        })
}

/// What to compare a fresh scan with by default: the latest scan made the
/// same way at least a day before it (so other scans in between, which every
/// command makes, don't hide a day's growth), else the one before it.
pub fn baseline(dir: &Path, snap: &Snapshot) -> Option<Entry> {
    previous(dir, snap, 86_400).or_else(|| previous(dir, snap, 0))
}

fn prune(dir: &Path, root: &str) {
    let saved = list(dir, root);
    let mut days = std::collections::HashSet::new();
    let mut kept = 0;
    for (i, s) in saved.iter().enumerate() {
        let day = crate::local_time(s.scanned_at, "%Y-%m-%d");
        let new_day = days.insert(day);
        if kept < KEEP && (i < 2 || new_day) {
            kept += 1;
        } else {
            let _ = std::fs::remove_file(&s.path);
        }
    }
    // Across every root: the oldest go first.
    let mut all: Vec<(i64, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let (at, rest) = name.split_once('-')?;
            rest.ends_with(".json").then_some(())?;
            Some((at.parse::<i64>().ok()?, e.path()))
        })
        .collect();
    if all.len() > KEEP_ALL {
        all.sort();
        for (_, p) in &all[..all.len() - KEEP_ALL] {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// A folder or file that grew (or shrank) between two scans.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Change {
    /// Display path.
    pub path: String,
    pub is_dir: bool,
    pub before: u64,
    pub after: u64,
    /// The biggest changes inside it, when it isn't one thing that changed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<Change>,
}

impl Change {
    /// Positive for growth.
    pub fn delta(&self) -> i64 {
        self.after as i64 - self.before as i64
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Growth {
    pub since: i64,
    pub now: i64,
    pub before: u64,
    pub after: u64,
    /// Where the growth is, biggest first: each the deepest folder that
    /// explains it (or a file), none inside another.
    pub grew: Vec<Change>,
    /// Where space was freed, the same way.
    pub shrank: Vec<Change>,
}

/// Compare an older scan's tree with a newer one of the same root.
pub fn compare(old: &Entry, new: &Snapshot, min_change: u64) -> Growth {
    let root = new.display_root();
    let min = min_change.max(1) as i64;
    let mut grew = diff(Some(&old.tree), &new.tree, &root, min);
    let mut shrank = diff(Some(&new.tree), &old.tree, &root, min);
    // `diff` sees shrinkage as growth with the scans swapped: swap back.
    fn swap(c: &mut Change) {
        std::mem::swap(&mut c.before, &mut c.after);
        c.parts.iter_mut().for_each(swap);
    }
    shrank.iter_mut().for_each(swap);
    grew.sort_by(|a, b| b.delta().cmp(&a.delta()).then(a.path.cmp(&b.path)));
    shrank.sort_by(|a, b| a.delta().cmp(&b.delta()).then(a.path.cmp(&b.path)));
    Growth {
        since: old.scanned_at,
        now: new.scanned_at,
        before: old.tree.allocated,
        after: new.tree.allocated,
        grew,
        shrank,
    }
}

/// Where `new` grew compared with `old`: the node itself if it's new, or if
/// the bigger changes inside it explain less than half its growth; else those
/// changes.
fn diff(old: Option<&Node>, new: &Node, path: &str, min: i64) -> Vec<Change> {
    let before = old.map_or(0, |o| o.allocated);
    let delta = new.allocated as i64 - before as i64;
    let mut inner = Vec::new();
    if new.kind == NodeKind::Dir {
        for c in &new.children {
            if !matches!(c.kind, NodeKind::Dir | NodeKind::File) || (c.allocated as i64) < min {
                continue;
            }
            let o = old.and_then(|o| {
                o.children
                    .iter()
                    .find(|x| x.name == c.name && x.kind == c.kind)
            });
            inner.extend(diff(o, c, &join(path, &c.name), min));
        }
    }
    inner.sort_by(|a, b| b.delta().cmp(&a.delta()).then(a.path.cmp(&b.path)));
    let explained: i64 = inner.iter().map(Change::delta).sum();
    // Something new is the answer as a whole; otherwise go as deep as the
    // growth is in one place.
    if delta >= min && (old.is_none() || explained * 2 < delta) {
        inner.truncate(3);
        return vec![Change {
            path: path.to_string(),
            is_dir: new.kind == NodeKind::Dir,
            before,
            after: new.allocated,
            parts: inner,
        }];
    }
    inner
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

    const MB: u64 = 1_000_000;

    fn node(name: &str, kind: NodeKind, mb: u64, children: Vec<Node>) -> Node {
        let mut n = Node::new(name.into(), kind);
        n.allocated = mb * MB + children.iter().map(|c| c.allocated).sum::<u64>();
        n.children = children;
        n
    }
    fn d(name: &str, children: Vec<Node>) -> Node {
        node(name, NodeKind::Dir, 0, children)
    }
    fn f(name: &str, mb: u64) -> Node {
        node(name, NodeKind::File, mb, vec![])
    }

    fn snap(tree: Node, at: i64) -> Snapshot {
        Snapshot {
            version: crate::model::SNAPSHOT_VERSION,
            os: crate::platform::CURRENT.os.into(),
            root: "/srv/share".into(),
            scanned_at: at,
            duration_ms: 0,
            min_node_size: 0,
            one_filesystem: true,
            tree,
            errors: Default::default(),
            skipped_mounts: vec![],
            system: None,
            large_files: vec![],
            synced_roots: vec![],
            links: vec![],
        }
    }

    fn entry(s: &Snapshot) -> Entry {
        Entry {
            version: ENTRY_VERSION,
            os: s.os.clone(),
            root: s.root.clone(),
            scanned_at: s.scanned_at,
            min_node_size: 0,
            one_filesystem: true,
            tree: s.tree.clone(),
        }
    }

    #[test]
    fn finds_where_it_grew() {
        let old = snap(
            d(
                "/srv/share",
                vec![
                    d("Photos", vec![d("2025", vec![f("a", 500)])]),
                    d("Downloads", vec![f("big.iso", 800), f("x", 200)]),
                    d("Spread", vec![f("p", 100), f("q", 100), f("r", 100)]),
                ],
            ),
            1000,
        );
        let new = snap(
            d(
                "/srv/share",
                vec![
                    // One new folder explains it all.
                    d(
                        "Photos",
                        vec![d("2025", vec![f("a", 500)]), d("2026", vec![f("b", 700)])],
                    ),
                    // Cleaned up.
                    d("Downloads", vec![f("x", 200)]),
                    // Grew a little everywhere: the folder is the answer.
                    d("Spread", vec![f("p", 160), f("q", 160), f("r", 160)]),
                ],
            ),
            2000,
        );
        let g = compare(&entry(&old), &new, 100 * MB);
        let grew: Vec<(&str, i64)> = g
            .grew
            .iter()
            .map(|c| (c.path.as_str(), c.delta() / MB as i64))
            .collect();
        assert_eq!(
            grew,
            [("/srv/share/Photos/2026", 700), ("/srv/share/Spread", 180)]
        );
        let shrank: Vec<(&str, i64)> = g
            .shrank
            .iter()
            .map(|c| (c.path.as_str(), c.delta() / MB as i64))
            .collect();
        assert_eq!(shrank, [("/srv/share/Downloads/big.iso", -800)]);
        assert_eq!(g.after as i64 - g.before as i64, 80 * MB as i64);
    }

    #[test]
    fn saves_lists_and_prunes() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(format!("history-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let day = 86_400;
        // Three scans on day 10, one on day 9, one on day 8.
        for at in [
            8 * day + 5,
            9 * day + 5,
            10 * day + 1,
            10 * day + 2,
            10 * day + 3,
        ] {
            save(&dir, &snap(d("/srv/share", vec![f("a", 1)]), at)).unwrap();
        }
        let mut other = snap(d("/srv/other", vec![]), 10 * day + 4);
        other.root = "/srv/other".into();
        save(&dir, &other).unwrap();
        let ats: Vec<i64> = list(&dir, "/srv/share")
            .iter()
            .map(|s| s.scanned_at)
            .collect();
        // The two latest, then one per earlier day (day 10's third is dropped).
        assert_eq!(ats, [10 * day + 3, 10 * day + 2, 9 * day + 5, 8 * day + 5]);
        assert_eq!(list(&dir, "/srv/other").len(), 1);
        let now = snap(d("/srv/share", vec![]), 10 * day + 3);
        assert_eq!(previous(&dir, &now, 0).unwrap().scanned_at, 10 * day + 2);
        assert_eq!(previous(&dir, &now, day).unwrap().scanned_at, 8 * day + 5);
        // A scan made another way isn't compared.
        let mut crossed = now.clone();
        crossed.one_filesystem = false;
        assert!(previous(&dir, &crossed, 0).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
