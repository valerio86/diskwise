//! Growth between scans: "what grew since last time".
//!
//! Every full scan the apps make is saved here as a small entry (the size
//! tree only: no candidate lists, no system facts), so the next scan can be
//! compared with it without anyone having to keep snapshots by hand. Entries
//! live in the settings folder (`history/`), one file per scan, named by scan
//! time and a hash of the root, so scans of different folders never mix.
//!
//! What's kept, per folder and way of scanning ([`Kind`]): the two latest
//! entries (so "since last time" always works), then the latest of each
//! earlier local day for the days the settings keep (default [`KEEP`]); at
//! most [`KEEP_ALL`] in all, or more for long settings (the oldest go first). A home
//! folder's tree is well under a megabyte.
//!
//! Only scans made the same way are compared: same smallest listed size,
//! and other mounted filesystems left out (or not) alike. Otherwise a drive
//! mounted inside the root would show up as growth.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::{Node, NodeKind, Snapshot};

/// Days of history kept per folder by default.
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
    /// Folders the scan couldn't read (display paths). None in entries saved
    /// before they were kept: then they're guessed from the tree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unreadable: Option<Vec<String>>,
    /// Clones were counted once (APFS). Older macOS entries counted each in
    /// full, so they aren't compared with newer ones: Chrome alone keeps
    /// hundreds of clones of itself, which would read as hundreds of GB.
    #[serde(default)]
    pub clones_once: bool,
    /// The smallest file checked for clones. Entries with another cutoff
    /// (diskwise 0.2.6 checked from 1 MB) counted smaller clones in full, so
    /// they aren't compared on macOS either: Chrome's clones alone differ by
    /// tens of GB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clone_min: Option<u64>,
}

fn yes() -> bool {
    true
}

impl Entry {
    /// The saved scan as a snapshot: its tree, without the facts only a full
    /// snapshot keeps (system probes, duplicate candidates, links).
    pub fn into_snapshot(self) -> Snapshot {
        Snapshot {
            version: crate::model::SNAPSHOT_VERSION,
            os: self.os,
            root: self.root,
            scanned_at: self.scanned_at,
            duration_ms: 0,
            min_node_size: self.min_node_size,
            one_filesystem: self.one_filesystem,
            tree: self.tree,
            errors: crate::model::ErrorSummary {
                unreadable: self.unreadable.unwrap_or_default(),
                ..Default::default()
            },
            skipped_mounts: Vec::new(),
            system: None,
            large_files: Vec::new(),
            synced_roots: Vec::new(),
            links: Vec::new(),
        }
    }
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

/// Which scans can be compared: same folder, made the same way (smallest
/// listed size, other mounted filesystems left out or not). Each kind is kept
/// and pruned on its own, so a one-off scan made another way never pushes
/// out the daily ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kind {
    pub root: String,
    pub min_node_size: u64,
    pub one_filesystem: bool,
}

impl Kind {
    pub fn of(snap: &Snapshot) -> Self {
        Kind {
            root: snap.root.clone(),
            min_node_size: snap.min_node_size,
            one_filesystem: snap.one_filesystem,
        }
    }

    /// Scans of `root` made with the default options (what every UI and the
    /// daily job make).
    pub fn default_for(root: &str) -> Self {
        let opts = crate::ScanOptions::default();
        Kind {
            root: root.to_string(),
            min_node_size: opts.min_node_size,
            one_filesystem: opts.one_filesystem,
        }
    }

    /// In file names. Default-option scans hash the root alone (as before
    /// kinds existed); others add the options.
    fn tag(&self) -> String {
        let d = Kind::default_for(&self.root);
        let key = if *self == d {
            self.root.clone()
        } else {
            format!(
                "{}\0{}\0{}",
                self.root, self.min_node_size, self.one_filesystem
            )
        };
        blake3::hash(key.as_bytes()).to_hex()[..16].to_string()
    }

    fn matches(&self, e: &Entry) -> bool {
        e.root == self.root
            && e.min_node_size == self.min_node_size
            && e.one_filesystem == self.one_filesystem
            // Only macOS scans count clones once (Linux can't tell them).
            && (e.os != "macos"
                || e.clones_once && e.clone_min == Some(crate::scan::CLONE_MIN))
    }
}

/// Save `snap` to `dir` and prune older entries of the same root. Returns the
/// new entry's path.
pub fn save(dir: &Path, snap: &Snapshot) -> std::io::Result<PathBuf> {
    save_keeping(dir, snap, KEEP)
}

/// `save`, keeping at most `keep` entries of this root.
pub fn save_keeping(dir: &Path, snap: &Snapshot, keep: usize) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let entry = Entry {
        version: ENTRY_VERSION,
        os: snap.os.clone(),
        root: snap.root.clone(),
        scanned_at: snap.scanned_at,
        min_node_size: snap.min_node_size,
        one_filesystem: snap.one_filesystem,
        tree: snap.tree.clone(),
        unreadable: Some(snap.errors.unreadable.clone()),
        clones_once: true,
        clone_min: Some(crate::scan::CLONE_MIN),
    };
    let kind = Kind::of(snap);
    let tag = kind.tag();
    let path = dir.join(format!("{}-{tag}.json", snap.scanned_at));
    let tmp = dir.join(format!(".{}-{tag}.json.tmp", snap.scanned_at));
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&serde_json::to_vec(&entry).map_err(std::io::Error::other)?)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, &path)?;
    // Saved: tidying up is best effort (another diskwise may be pruning too).
    prune(dir, &kind, snap.scanned_at, keep);
    Ok(path)
}

/// Save `snap` to the default history folder, as every full scan in the apps
/// does. Returns why it couldn't, for a note (history is a nicety: never fail
/// a scan over it).
pub fn remember(snap: &Snapshot) -> Result<PathBuf, String> {
    let dir = default_dir().ok_or("no settings folder (HOME isn't set)")?;
    // One a day per folder: as many as the days the settings keep.
    let keep = crate::settings::Settings::current().snapshots.keep_days as usize;
    save_keeping(&dir, snap, keep)
        .map_err(|e| format!("couldn't save the scan to {}: {e}", dir.display()))
}

/// Saved scans of one kind in `dir`, newest first.
pub fn list(dir: &Path, kind: &Kind) -> Vec<Saved> {
    let suffix = format!("-{}.json", kind.tag());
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
    let kind = Kind::of(snap);
    list(dir, &kind)
        .into_iter()
        .filter(|s| s.scanned_at < snap.scanned_at && snap.scanned_at - s.scanned_at >= min_age)
        .find_map(|s| load(&s.path).ok().filter(|e| kind.matches(e)))
}

/// What to compare a fresh scan with by default: the latest scan made the
/// same way at least a day before it (so other scans in between, which every
/// command makes, don't hide a day's growth), else the one before it.
pub fn baseline(dir: &Path, snap: &Snapshot) -> Option<Entry> {
    previous(dir, snap, 86_400).or_else(|| previous(dir, snap, 0))
}

/// Keep the two latest scans of this kind (so "since last time" always
/// works), then the latest of each earlier local day within `keep_days` of
/// `now`.
fn prune(dir: &Path, kind: &Kind, now: i64, keep_days: usize) {
    let keep = keep_days.max(2);
    let oldest = now - keep as i64 * 86_400;
    let mut days = std::collections::HashSet::new();
    for (i, s) in list(dir, kind).iter().enumerate() {
        let new_day = days.insert(crate::local_time(s.scanned_at, "%Y-%m-%d"));
        if !(i < 2 || (new_day && s.scanned_at >= oldest)) {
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
    // Room for a few folders at the per-folder setting.
    let cap = KEEP_ALL.max(keep * 5);
    if all.len() > cap {
        all.sort();
        for (_, p) in &all[..all.len() - cap] {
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
    /// Folders the earlier scan couldn't read and this one could (access was
    /// granted), biggest first. What's in them isn't growth: it was there
    /// before, unseen, so `before` counts it and `grew` leaves it out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub now_readable: Vec<Change>,
    /// Their total, smaller ones included.
    #[serde(default)]
    pub now_readable_bytes: u64,
    /// Folders this scan couldn't read and the earlier one could: what was in
    /// them isn't counted as freed (`after` counts it as it was).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_readable: Vec<Change>,
    #[serde(default)]
    pub not_readable_bytes: u64,
}

impl Growth {
    /// The change, leaving out what one of the scans couldn't read.
    pub fn delta(&self) -> i64 {
        self.after as i64 - self.before as i64
    }
}

/// Compare an older scan's tree with a newer one of the same root.
///
/// A folder one scan couldn't read (no Full Disk Access yet, another user's
/// folder) is never taken for growth or freed space when the other scan
/// could read it: it's listed apart (`now_readable`, `not_readable`), and the
/// totals count it as if both scans had seen it.
pub fn compare(old: &Entry, new: &Snapshot, min_change: u64) -> Growth {
    let root = new.display_root();
    let new_unreadable = Some(new.errors.unreadable.as_slice());
    let mut growth = compare_trees(
        (&old.tree, old.unreadable.as_deref()),
        (&new.tree, new_unreadable),
        &root,
        min_change,
    )
    .0;
    growth.since = old.scanned_at;
    growth.now = new.scanned_at;
    growth
}

/// What a scan couldn't read: its list, or (None) guessed from its tree.
type Side<'a> = (&'a Node, Option<&'a [String]>);

/// `compare`, also returning every folder that one scan couldn't read, with
/// what it adds to the newer scan (negative for `not_readable`).
fn compare_trees(
    old: Side,
    new: Side,
    root: &str,
    min_change: u64,
) -> (Growth, Vec<(String, i64)>) {
    let min = min_change.max(1) as i64;
    let mut up = Diff::new(min, old.1);
    let (mut grew, unseen_before) = up.node(Some(old.0), new.0, root);
    // `diff` sees shrinkage as growth with the scans swapped: swap back.
    let mut down = Diff::new(min, new.1);
    let (mut shrank, unseen_after) = down.node(Some(new.0), old.0, root);
    fn swap(c: &mut Change) {
        std::mem::swap(&mut c.before, &mut c.after);
        c.parts.iter_mut().for_each(swap);
    }
    shrank.iter_mut().for_each(swap);
    down.found.iter_mut().for_each(swap);
    grew.sort_by(|a, b| b.delta().cmp(&a.delta()).then(a.path.cmp(&b.path)));
    shrank.sort_by(|a, b| a.delta().cmp(&b.delta()).then(a.path.cmp(&b.path)));
    let shifts = up
        .found
        .iter()
        .map(|c| (c.path.clone(), c.delta()))
        .chain(down.found.iter().map(|c| (c.path.clone(), c.delta())))
        .collect();
    let listed = |mut v: Vec<Change>, by: fn(&Change) -> i64| {
        v.retain(|c| by(c) >= min);
        v.sort_by(|a, b| by(b).cmp(&by(a)).then(a.path.cmp(&b.path)));
        v
    };
    let growth = Growth {
        since: 0,
        now: 0,
        before: old.0.allocated + unseen_before,
        after: new.0.allocated + unseen_after,
        grew,
        shrank,
        now_readable: listed(up.found, |c| c.delta()),
        now_readable_bytes: unseen_before,
        not_readable: listed(down.found, |c| -c.delta()),
        not_readable_bytes: unseen_after,
    };
    (growth, shifts)
}

/// Where one tree grew compared with an older one.
struct Diff<'a> {
    min: i64,
    /// What the older scan couldn't read (None: guess from its tree).
    unreadable: Option<std::collections::HashSet<&'a str>>,
    /// Folders the older scan couldn't read, with their sizes in both.
    found: Vec<Change>,
}

impl<'a> Diff<'a> {
    fn new(min: i64, unreadable: Option<&'a [String]>) -> Self {
        Diff {
            min,
            unreadable: unreadable.map(|u| {
                u.iter()
                    .map(|p| match p.trim_end_matches('/') {
                        "" => "/",
                        p => p,
                    })
                    .collect()
            }),
            found: Vec::new(),
        }
    }

    /// Whether the older scan couldn't read `path` (a child of `parent`,
    /// which it saw as `old`). Older entries don't list what couldn't be
    /// read: then something missing from a folder that couldn't be read in
    /// full is taken to be what couldn't (it's folded away, at no size).
    fn unseen(&self, path: &str, parent: Option<&Node>, old: Option<&Node>) -> bool {
        match &self.unreadable {
            Some(set) => !set.is_empty() && set.contains(path),
            None => old.is_none() && parent.is_some_and(|p| p.incomplete),
        }
    }

    /// Where `new` grew compared with `old`: the node itself if it's new, or
    /// if the bigger changes inside it explain less than half its growth;
    /// else those changes. Also returns the bytes in `new` the older scan
    /// couldn't read, which aren't growth.
    fn node(&mut self, old: Option<&Node>, new: &Node, path: &str) -> (Vec<Change>, u64) {
        let mut inner = Vec::new();
        let mut unseen = 0;
        if new.kind == NodeKind::Dir {
            for c in &new.children {
                if !matches!(c.kind, NodeKind::Dir | NodeKind::File) {
                    continue;
                }
                let o = old.and_then(|o| {
                    o.children
                        .iter()
                        .find(|x| x.name == c.name && x.kind == c.kind)
                });
                let p = join(path, &c.name);
                if self.unseen(&p, old, o) {
                    let before = o.map_or(0, |o| o.allocated);
                    unseen += c.allocated.saturating_sub(before);
                    self.found.push(Change {
                        path: p,
                        is_dir: c.kind == NodeKind::Dir,
                        before,
                        after: c.allocated,
                        parts: Vec::new(),
                    });
                    continue;
                }
                if (c.allocated as i64) < self.min {
                    continue;
                }
                let (changes, u) = self.node(o, c, &p);
                inner.extend(changes);
                unseen += u;
            }
        }
        // What couldn't be read before was there all the same.
        let before = old.map_or(0, |o| o.allocated) + unseen;
        let delta = new.allocated as i64 - before as i64;
        inner.sort_by(|a, b| b.delta().cmp(&a.delta()).then(a.path.cmp(&b.path)));
        let explained: i64 = inner.iter().map(Change::delta).sum();
        // Something new is the answer as a whole; otherwise go as deep as the
        // growth is in one place.
        if delta >= self.min && (old.is_none() || explained * 2 < delta) {
            inner.truncate(3);
            return (
                vec![Change {
                    path: path.to_string(),
                    is_dir: new.kind == NodeKind::Dir,
                    before,
                    after: new.allocated,
                    parts: inner,
                }],
                unseen,
            );
        }
        (inner, unseen)
    }
}

/// Size over time: the folder's total and its biggest growers, one value per
/// saved scan (oldest first), ending with the scan at hand.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Trend {
    /// Scan times, oldest first.
    pub at: Vec<i64>,
    /// The folder's size at each.
    pub total: Vec<u64>,
    /// The folders that grew most over the period (as `compare` explains
    /// growth), biggest first.
    pub series: Vec<Series>,
    /// Bytes added to the first point for what a scan couldn't read and a
    /// later one could (negative: the other way round), so it isn't growth.
    #[serde(default)]
    pub unseen: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Series {
    pub path: String,
    /// Size at each scan; 0 where it didn't exist (or was too small to list).
    pub sizes: Vec<u64>,
}

impl Series {
    pub fn delta(&self) -> i64 {
        let first = self.sizes.first().copied().unwrap_or(0);
        let last = self.sizes.last().copied().unwrap_or(0);
        last as i64 - first as i64
    }
}

/// How `snap`'s folder changed over the last `days`: every saved scan of it
/// made the same way, then `snap` itself, and the `top` folders that grew
/// most (by at least `min_change`). None with fewer than three points.
/// Folders a scan couldn't read are counted at each point as the scan after
/// it saw them, so access granted or lost isn't drawn as growth.
pub fn trend(dir: &Path, snap: &Snapshot, days: u32, top: usize, min_change: u64) -> Option<Trend> {
    let from = snap.scanned_at - i64::from(days) * 86_400;
    let kind = Kind::of(snap);
    let mut entries: Vec<Entry> = list(dir, &kind)
        .into_iter()
        .filter(|s| s.scanned_at >= from && s.scanned_at < snap.scanned_at)
        .filter_map(|s| load(&s.path).ok())
        .filter(|e| kind.matches(e))
        .collect();
    entries.sort_by_key(|e| e.scanned_at);
    // One point a day (the latest), like the history keeps.
    entries.dedup_by(|b, a| {
        let same = crate::local_time(a.scanned_at, "%Y-%m-%d")
            == crate::local_time(b.scanned_at, "%Y-%m-%d");
        if same {
            std::mem::swap(a, b);
        }
        same
    });
    // Today's point is the scan at hand.
    let today = crate::local_time(snap.scanned_at, "%Y-%m-%d");
    entries.retain(|e| crate::local_time(e.scanned_at, "%Y-%m-%d") != today);
    if entries.len() < 2 {
        return None;
    }
    let root = snap.display_root();
    let growth = compare(&entries[0], snap, min_change);
    let sides: Vec<Side> = entries
        .iter()
        .map(|e| (&e.tree, e.unreadable.as_deref()))
        .chain([(&snap.tree, Some(snap.errors.unreadable.as_slice()))])
        .collect();
    // Between two points, what one of them couldn't read: earlier points
    // count it as it was, so access granted (or lost) isn't a jump.
    let shifts: Vec<Vec<(String, i64)>> = sides
        .windows(2)
        .map(|w| compare_trees(w[0], w[1], &root, min_change).1)
        .collect();
    let adjusted = |path: Option<&str>, sizes: Vec<u64>| -> Vec<u64> {
        let mut later = 0i64;
        let mut out = sizes;
        for i in (0..out.len()).rev() {
            out[i] = (out[i] as i64 + later).max(0) as u64;
            if i > 0 {
                later += shifts[i - 1]
                    .iter()
                    .filter(|(p, _)| path.is_none_or(|top| within(p, top)))
                    .map(|(_, d)| d)
                    .sum::<i64>();
            }
        }
        out
    };
    let series = growth
        .grew
        .iter()
        .take(top)
        .map(|c| Series {
            path: c.path.clone(),
            sizes: adjusted(
                Some(&c.path),
                sides.iter().map(|s| size_at(s.0, &root, &c.path)).collect(),
            ),
        })
        .collect();
    let total = adjusted(None, sides.iter().map(|s| s.0.allocated).collect());
    Some(Trend {
        unseen: total[0] as i64 - sides[0].0.allocated as i64,
        at: entries
            .iter()
            .map(|e| e.scanned_at)
            .chain([snap.scanned_at])
            .collect(),
        total,
        series,
    })
}

/// Size of the node at display path `path` in a tree rooted at `root` (0 if
/// it isn't there).
fn size_at(tree: &Node, root: &str, path: &str) -> u64 {
    let rel = if root == "/" {
        path.strip_prefix('/')
    } else {
        path.strip_prefix(root).map(|r| r.trim_start_matches('/'))
    };
    let Some(rel) = rel else {
        return 0;
    };
    let mut node = tree;
    for part in rel.split('/').filter(|p| !p.is_empty()) {
        match node
            .children
            .iter()
            .find(|c| c.name == part && matches!(c.kind, NodeKind::Dir | NodeKind::File))
        {
            Some(c) => node = c,
            None => return 0,
        }
    }
    node.allocated
}

/// `path` is `top` or inside it.
fn within(path: &str, top: &str) -> bool {
    path.strip_prefix(top)
        .is_some_and(|r| r.is_empty() || r.starts_with('/') || top.ends_with('/'))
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
            unreadable: Some(s.errors.unreadable.clone()),
            clones_once: true,
            clone_min: Some(crate::scan::CLONE_MIN),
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

    /// A folder `name` that couldn't be read: folded away at no size, its
    /// parent marked.
    fn locked(mut parent: Node) -> Node {
        parent.incomplete = true;
        parent
    }

    fn unreadable(mut s: Snapshot, paths: &[&str]) -> Snapshot {
        s.errors.unreadable = paths.iter().map(|p| p.to_string()).collect();
        s
    }

    #[test]
    fn folders_that_could_not_be_read_are_not_growth() {
        let photos = |mb| d("Photos", vec![f("a", mb)]);
        // Before Full Disk Access: Messages couldn't be read.
        let old = unreadable(
            snap(
                d(
                    "/srv/share",
                    vec![locked(d("Library", vec![f("prefs", 10)])), photos(500)],
                ),
                1000,
            ),
            &["/srv/share/Library/Messages"],
        );
        let new = snap(
            d(
                "/srv/share",
                vec![
                    d(
                        "Library",
                        vec![f("prefs", 10), d("Messages", vec![f("m", 1200)])],
                    ),
                    photos(800),
                ],
            ),
            2000,
        );
        let g = compare(&entry(&old), &new, 100 * MB);
        let grew: Vec<&str> = g.grew.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(grew, ["/srv/share/Photos/a"]);
        assert!(g.shrank.is_empty());
        assert_eq!(g.delta(), 300 * MB as i64);
        assert_eq!(g.now_readable_bytes, 1200 * MB);
        assert_eq!(g.now_readable[0].path, "/srv/share/Library/Messages");
        let line = crate::overtime::growth_line(&g, 100 * MB);
        assert!(
            line.contains("; not counting 1.2 GB diskwise couldn't read before."),
            "{line}"
        );

        // Saved before unreadable folders were kept: guessed from the tree.
        let mut legacy = entry(&old);
        legacy.unreadable = None;
        let g = compare(&legacy, &new, 100 * MB);
        assert_eq!(g.delta(), 300 * MB as i64);
        assert_eq!(g.now_readable_bytes, 1200 * MB);

        // Listed, and Messages isn't among them: it's new.
        let listed = unreadable(old.clone(), &["/srv/share/Library/Other"]);
        let g = compare(&entry(&listed), &new, 100 * MB);
        assert_eq!(g.delta(), 1500 * MB as i64);
        assert_eq!(g.now_readable_bytes, 0);
        assert!(
            g.grew
                .iter()
                .any(|c| c.path == "/srv/share/Library/Messages")
        );

        // The other way round: access lost isn't space freed.
        let lost = unreadable(
            snap(
                d(
                    "/srv/share",
                    vec![locked(d("Library", vec![f("prefs", 10)])), photos(800)],
                ),
                3000,
            ),
            &["/srv/share/Library/Messages"],
        );
        let g = compare(&entry(&new), &lost, 100 * MB);
        assert!(g.shrank.is_empty(), "{:?}", g.shrank);
        assert_eq!(g.delta(), 0);
        assert_eq!(g.not_readable_bytes, 1200 * MB);
        let line = crate::overtime::growth_line(&g, 100 * MB);
        assert!(line.contains("couldn't read this time"), "{line}");
    }

    #[test]
    fn trend_isnt_a_jump_when_access_is_granted() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(format!("trend-access-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let day = 86_400;
        let at = |n: i64| n * day + day / 2;
        let tree = |messages: bool, photos: u64| {
            let lib = if messages {
                d("Library", vec![d("Messages", vec![f("m", 1200)])])
            } else {
                locked(d("Library", vec![]))
            };
            d("/srv/share", vec![lib, d("Photos", vec![f("a", photos)])])
        };
        save(
            &dir,
            &unreadable(
                snap(tree(false, 100), at(10)),
                &["/srv/share/Library/Messages"],
            ),
        )
        .unwrap();
        save(&dir, &snap(tree(true, 200), at(11))).unwrap();
        let now = snap(tree(true, 600), at(12));
        let t = trend(&dir, &now, 30, 10, 100 * MB).unwrap();
        assert_eq!(t.total, [1300 * MB, 1400 * MB, 1800 * MB]);
        assert_eq!(t.unseen, 1200 * MB as i64);
        assert_eq!(t.series.len(), 1);
        assert_eq!(t.series[0].path, "/srv/share/Photos/a");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Two saved scans compared, to check by eye:
    /// `OLD=… NEW=… cargo test -p diskwise-core compare_saved_scans -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn compare_saved_scans() {
        let old = load(Path::new(&std::env::var("OLD").unwrap())).unwrap();
        let new = load(Path::new(&std::env::var("NEW").unwrap())).unwrap();
        let root = new.clone().into_snapshot().display_root();
        let g = compare_trees(
            (&old.tree, old.unreadable.as_deref()),
            (&new.tree, new.unreadable.as_deref()),
            &root,
            DEFAULT_MIN_CHANGE,
        )
        .0;
        println!("{}", crate::overtime::growth_line(&g, DEFAULT_MIN_CHANGE));
        println!(
            "{:?}",
            crate::overtime::readable_note(&g, DEFAULT_MIN_CHANGE)
        );
        for c in g.grew.iter().take(8) {
            println!(
                "grew {:>8} {}",
                crate::human_bytes(c.delta() as u64),
                c.path
            );
        }
        for c in g.shrank.iter().take(5) {
            println!(
                "freed {:>8} {}",
                crate::human_bytes(c.delta().unsigned_abs()),
                c.path
            );
        }
    }

    #[test]
    fn trend_follows_the_growers() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(format!("trend-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let day = 86_400;
        let tree = |photos: u64, junk: u64| {
            d(
                "/srv/share",
                vec![
                    d("Photos", vec![f("a", photos)]),
                    d("Junk", vec![f("j", junk)]),
                ],
            )
        };
        // Noon each day, so local days never merge.
        let at = |n: i64| n * day + day / 2;
        save(&dir, &snap(tree(100, 300), at(10))).unwrap();
        save(&dir, &snap(tree(400, 300), at(11))).unwrap();
        let now = snap(tree(900, 300), at(12));
        let t = trend(&dir, &now, 30, 10, 100 * MB).unwrap();
        assert_eq!(t.at, [at(10), at(11), at(12)]);
        assert_eq!(t.series.len(), 1);
        assert_eq!(t.series[0].path, "/srv/share/Photos/a");
        assert_eq!(t.series[0].sizes, [100 * MB, 400 * MB, 900 * MB]);
        assert_eq!(t.series[0].delta(), 800 * MB as i64);
        assert_eq!(t.total[0], 400 * MB);
        // Too few points: nothing to draw.
        assert!(trend(&dir, &now, 1, 10, 100 * MB).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn macos_scans_compare_only_with_the_same_clone_cutoff() {
        let mut s = snap(d("/System/Volumes/Data", vec![f("a", 1)]), 1000);
        s.os = "macos".into();
        let kind = Kind::of(&s);
        let mut e = entry(&s);
        e.min_node_size = s.min_node_size;
        assert!(kind.matches(&e));
        // Saved by 0.2.6 (clones from 1 MB) or before clones counted once.
        e.clone_min = None;
        assert!(!kind.matches(&e));
        e.clone_min = Some(1 << 20);
        assert!(!kind.matches(&e));
        e.clone_min = Some(crate::scan::CLONE_MIN);
        e.clones_once = false;
        assert!(!kind.matches(&e));
        // Linux scans don't see clones: the cutoff doesn't matter.
        e.os = "linux".into();
        e.clone_min = None;
        let mut l = s.clone();
        l.os = "linux".into();
        assert!(Kind::of(&l).matches(&e));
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
        let share = Kind::of(&snap(d("/srv/share", vec![]), 0));
        let ats: Vec<i64> = list(&dir, &share).iter().map(|s| s.scanned_at).collect();
        // The two latest, then one per earlier day (day 10's third is dropped).
        assert_eq!(ats, [10 * day + 3, 10 * day + 2, 9 * day + 5, 8 * day + 5]);
        assert_eq!(list(&dir, &Kind::of(&other)).len(), 1);
        let now = snap(d("/srv/share", vec![]), 10 * day + 3);
        assert_eq!(previous(&dir, &now, 0).unwrap().scanned_at, 10 * day + 2);
        assert_eq!(previous(&dir, &now, day).unwrap().scanned_at, 8 * day + 5);
        // A scan made another way isn't compared, and keeps its own slots:
        // it never pushes out the day's usual scan.
        let mut crossed = now.clone();
        crossed.one_filesystem = false;
        assert!(previous(&dir, &crossed, 0).is_none());
        crossed.scanned_at = 10 * day + 9;
        save(&dir, &crossed).unwrap();
        assert_eq!(list(&dir, &share).len(), 4);
        assert_eq!(list(&dir, &Kind::of(&crossed)).len(), 1);
        // Days, not entries: only the last `keep_days` days are kept.
        save_keeping(&dir, &snap(d("/srv/share", vec![]), 10 * day + 10), 2).unwrap();
        let ats: Vec<i64> = list(&dir, &share).iter().map(|s| s.scanned_at).collect();
        assert_eq!(ats, [10 * day + 10, 10 * day + 3, 9 * day + 5]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
