//! Exact duplicate files.
//!
//! The scan notes candidate files as it walks (`Snapshot::large_files`): at least
//! [`DEFAULT_MIN_SIZE`], in places where people keep their own files, and sharing
//! their size with another candidate. [`find`] then narrows them down in stages
//! (size → the first and last 64 KiB → the whole file, hashed with BLAKE3), so
//! most files are never read in full. Full hashes are cached by path, size, mtime
//! and inode, so later runs only read files that changed.
//!
//! Reclaimable space is what deleting the extra copies would *really* free, not
//! their apparent size. Copies that share storage free nothing:
//! - hard links (one file, several names);
//! - APFS clones (Finder's Duplicate, `cp -c`): macOS reports each file's
//!   *private size*, the bytes no other file shares;
//! - reflinks on btrfs/XFS (`cp --reflink`): Linux reports shared extents, and a
//!   file with any is counted as freeing nothing (an underestimate, never an
//!   overestimate).

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::actions::Protection;
use crate::model::{LargeFile, Snapshot};

/// Smaller files rarely add up to much, and there are far more of them.
pub const DEFAULT_MIN_SIZE: u64 = 1 << 20;

pub mod act;
mod folders;
pub(crate) mod gz;
pub mod prefs;
pub(crate) mod refs;
pub use folders::{FolderGroup, NearFolders};
pub use prefs::Prefs;

/// Files that mark a folder as kept in sync by a service: Dropbox, Syncthing,
/// ownCloud/Nextcloud. Names, not folder names like "Dropbox", which can be
/// plain folders (or old exports).
pub(crate) fn is_sync_marker(name: &str) -> bool {
    matches!(
        name,
        ".dropbox" | ".stfolder" | ".owncloudsync.log" | ".nextcloudsync.log"
    ) || ((name.starts_with(".sync_") || name.starts_with("._sync_")) && name.ends_with(".db"))
}

/// Drop duplicate candidates at or inside `path` (after it was moved to the Trash).
pub fn forget(snap: &mut Snapshot, path: &str) {
    snap.large_files
        .retain(|f| f.path != path && !inside(&f.path, path));
}

/// What `rank` needs to know besides the copies themselves.
pub(crate) struct Ctx<'a> {
    pub prefs: &'a Prefs,
    pub home_base: &'a str,
    pub synced: &'a [String],
    /// Looks for references when copies are first built (not on a keeper swap,
    /// which keeps what was found).
    pub refs: Option<(&'a refs::RefIndex, &'a Protection)>,
}

impl Ctx<'_> {
    /// `file`: a file (whose kind decides which catalogs could refer to
    /// it), not a folder.
    pub(crate) fn reference(&self, path: &str, file: bool) -> Option<String> {
        self.refs.and_then(|(r, p)| r.reason(path, file, p))
    }
}

/// Folders whose files belong to an app or tool, wherever they appear. Deleting
/// one "duplicate" inside them breaks the thing that owns it, and the rules
/// already say how to clear the ones that are caches.
const OWNED_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "site-packages",
    "__pycache__",
    ".venv",
    ".Trash",
    ".Trashes",
    ".cache",
    "Caches",
    // The TV and Music apps' media folders (~/Movies/TV/Media.localized,
    // ~/Music/Music/Media.localized, older ~/Music/iTunes/iTunes Media).
    "Media.localized",
    "iTunes Media",
];

/// Package folders (they look like single files in Finder) and app libraries.
const OWNED_EXTENSIONS: &[&str] = &[
    "app",
    "appex",
    "framework",
    "bundle",
    "plugin",
    "kext",
    "component",
    "vst3",
    "photoslibrary",
    "musiclibrary",
    "tvlibrary",
    "imovielibrary",
    "fcpbundle",
    "logicx",
    "band",
    "lrdata",
    "lrcat-data",
    "lrlibrary",
    "aplibrary",
    "xcodeproj",
    "xcworkspace",
    "xcarchive",
    "sparsebundle",
    "pkg",
];

/// Whether the scan should note files directly inside the scan root.
/// Inside or at a home folder: yes. A folder that contains the home folders
/// (`/`, `/Users`): no, only the homes within it. Anywhere else (`/srv`, an
/// external drive): yes, the user chose to scan it.
pub(crate) fn collect_at_root(display: &str, protection: &Protection) -> bool {
    protection.is_home(display)
        || protection.in_home(display)
        || !protection.contains_homes(display)
}

/// Whether to note files inside `child` (a folder called `name`, at display path
/// `child`), given whether its parent's files are noted.
pub(crate) fn collect_in(
    parent_collects: bool,
    parent: &str,
    name: &str,
    child: &str,
    protection: &Protection,
) -> bool {
    if OWNED_DIRS.contains(&name) {
        return false;
    }
    if let Some((_, ext)) = name.rsplit_once('.')
        && OWNED_EXTENSIONS.iter().any(|e| e.eq_ignore_ascii_case(ext))
    {
        return false;
    }
    if protection.is_user_home(parent) && (name == "Library" || name.starts_with('.')) {
        // App data (~/Library) and tools' own folders (~/.rustup, ~/.local, …).
        return false;
    }
    // Only people's homes, not service accounts' (/var/lib/postgresql, /var/db/…).
    parent_collects || protection.is_user_home(child)
}

/// Keep only files whose size another candidate shares (the rest can't have a
/// duplicate), that are another version of a candidate (`versions`), or that
/// are a `.gz` and a file named like its contents (`gz`).
pub(crate) fn keep_size_collisions(files: &mut Vec<LargeFile>) {
    let mut counts: HashMap<u64, u32> = HashMap::new();
    for f in files.iter() {
        *counts.entry(f.size).or_default() += 1;
    }
    let versions = crate::versions::sharing_a_key(files);
    let paired = gz::paired(files);
    files.retain(|f| counts[&f.size] > 1 || versions.contains(&f.path) || paired.contains(&f.path));
    files.sort_by(|a, b| a.path.cmp(&b.path));
}

/// How many of a snapshot's candidates could be duplicates: those sharing
/// their size with another (the rest are only there as possible versions).
pub fn candidates(snap: &Snapshot) -> usize {
    let mut counts: HashMap<u64, u32> = HashMap::new();
    for f in &snap.large_files {
        *counts.entry(f.size).or_default() += 1;
    }
    snap.large_files
        .iter()
        .filter(|f| counts[&f.size] > 1)
        .count()
}

/// Counters a UI can read while [`find`] runs.
#[derive(Debug, Default)]
pub struct DupeProgress {
    /// Bytes that may need reading (known once sizes are grouped).
    pub total_bytes: AtomicU64,
    pub done_bytes: AtomicU64,
}

/// One copy of a duplicated file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Copy {
    /// Display path.
    pub path: String,
    pub allocated: u64,
    /// What deleting this copy would free: 0 for hard links and full clones.
    pub frees: u64,
    pub mtime: i64,
    /// Creation time (0 if unknown).
    pub created: i64,
    /// Why it frees less than its size, if it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<Shared>,
    /// What to do with this copy; `None` for the one to keep.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<Action>,
    /// Inside a synced folder: deleting it deletes it everywhere.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub synced: bool,
    /// Device it's on, and whether that filesystem can clone: whether "store
    /// once" against a given keeper is possible.
    #[serde(default)]
    pub dev: u64,
    #[serde(default)]
    pub can_clone: bool,
    /// Why something may refer to this copy by its path (a link to it, a
    /// catalog or project above it). Such a copy is never preselected for the
    /// Trash: "store once" keeps the path working.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// A `.gz` whose decompressed contents are the other copies' (it's
    /// smaller, and can't share storage with them).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub compressed: bool,
}

/// What diskwise suggests for an extra copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// A clear stray copy: next to the keeper, named like it plus "copy", "(1)",
    /// "_1"… Nothing is likely to refer to it, so move it to the Trash.
    Trash,
    /// Nothing says which copy is the stray, and something may refer to this
    /// path: replace it with a clone of the keeper. Both paths keep working and
    /// the contents are stored once.
    StoreOnce,
    /// In doubt, but a clone isn't possible (another volume, or a filesystem
    /// without clones): only the Trash is left, so it's the user's call.
    Review,
    /// Already shares its storage with the keeper (hard link or clone): nothing to gain.
    Nothing,
    /// The user chose to keep it as it is (that copy, or a folder of
    /// intentional duplicates).
    Keep,
}

/// Which copy to keep when nothing else (location, name) decides.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Prefer {
    /// The oldest copy: most likely the original.
    #[default]
    Original,
    /// The most recently made copy: for people who copy files to where they
    /// want them and leave the old ones behind.
    NewestCopy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shared {
    /// The file has other names (hard links).
    HardLink,
    /// Some or all of its storage is shared with another file (clone / reflink).
    Clone,
}

/// Files with identical contents.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Group {
    pub size: u64,
    /// BLAKE3 of the contents, hex.
    pub hash: String,
    /// The suggested copy to keep is first; the rest are the extra copies.
    pub copies: Vec<Copy>,
    /// Space freed by deleting every copy but the first.
    pub reclaimable: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Report {
    /// Folders with identical contents, most reclaimable first. Files inside
    /// their extra copies aren't listed again in `groups`.
    #[serde(default)]
    pub folders: Vec<FolderGroup>,
    /// Groups that free space, most reclaimable first.
    pub groups: Vec<Group>,
    /// Duplicates whose copies already share storage, so deleting frees nothing.
    pub already_shared: Vec<Group>,
    /// Duplicates the user chose to keep as they are (every extra copy kept).
    #[serde(default)]
    pub kept: Vec<Group>,
    #[serde(default)]
    pub kept_folders: Vec<FolderGroup>,
    /// Folders that are mostly the same (information only: they differ).
    #[serde(default)]
    pub near_folders: Vec<NearFolders>,
    pub candidates: u64,
    /// Bytes read this run. Cached files still have their first and last 64 KiB
    /// read (to compare them with uncached ones), never the whole file.
    pub read_bytes: u64,
    /// Candidates skipped because they changed or vanished since the scan.
    pub changed: u64,
    pub errors: u64,
}

impl Report {
    pub fn reclaimable(&self) -> u64 {
        self.folders.iter().map(|g| g.reclaimable).sum::<u64>()
            + self.near_folders.iter().map(|n| n.reclaimable).sum::<u64>()
            + self.groups.iter().map(|g| g.reclaimable).sum::<u64>()
    }
}

/// A candidate as it is on disk now.
struct Live {
    file: LargeFile,
    real: PathBuf,
    /// Bytes no other file shares (APFS private size / no shared extents).
    private: Option<u64>,
    /// Whether its filesystem can make clones (APFS, btrfs, XFS).
    can_clone: bool,
    /// A `.gz` matched by its decompressed contents.
    compressed: bool,
}

/// Find exact duplicates among a snapshot's candidates. `cache` is a path to the
/// hash cache (read and rewritten), or `None` for no cache.
pub fn find(
    snap: &Snapshot,
    cache: Option<&Path>,
    progress: Option<Arc<DupeProgress>>,
    prefs: &Prefs,
) -> Report {
    let mut report = Report {
        candidates: candidates(snap) as u64,
        ..Default::default()
    };
    if snap.platform() != crate::platform::CURRENT {
        // Another machine's paths: nothing here to read.
        return report;
    }
    let progress = progress.unwrap_or_default();
    let mut cached = cache.map(HashCache::load).unwrap_or_default();
    let protection = Protection::for_platform(snap.platform());

    // Stage 0: still there and unchanged since the scan.
    // Only files sharing a size can be duplicates (the scan also keeps
    // possible versions, which needn't).
    let mut sizes: HashMap<u64, u32> = HashMap::new();
    for f in &snap.large_files {
        *sizes.entry(f.size).or_default() += 1;
    }
    let live: Vec<Live> = snap
        .large_files
        .par_iter()
        .filter(|f| sizes[&f.size] > 1)
        .filter_map(|f| {
            // Never suggest anything for system or package-manager files.
            if protection.reason(&f.path).is_some() {
                return None;
            }
            let real = PathBuf::from(snap.real_path(&f.path));
            let meta = std::fs::symlink_metadata(&real).ok()?;
            let same = meta.is_file()
                && meta.len() == f.size
                && meta.mtime() == f.mtime
                && meta.ino() == f.ino
                && meta.dev() == f.dev;
            // Storage sharing is looked up later, only for real duplicates.
            same.then(|| Live {
                private: None,
                can_clone: false,
                compressed: false,
                file: f.clone(),
                real,
            })
        })
        .collect();
    report.changed = report.candidates - live.len() as u64;

    // Stage 1: sizes, with hard links of one file counted as one.
    let mut by_size: HashMap<u64, Vec<Live>> = HashMap::new();
    for l in live {
        by_size.entry(l.file.size).or_default().push(l);
    }
    let size_groups: Vec<Vec<Live>> = by_size.into_values().filter(|g| g.len() > 1).collect();
    progress.total_bytes.store(
        size_groups.iter().flatten().map(|l| l.file.size).sum(),
        Ordering::Relaxed,
    );

    // Stages 2 and 3: head+tail hash, then full hash (cached).
    let read = AtomicU64::new(0);
    let errors = AtomicU64::new(0);
    let hashed: Vec<(String, Live)> = size_groups
        .into_par_iter()
        .flat_map_iter(|group| {
            let group_bytes: u64 = group.iter().map(|l| l.file.size).sum();
            let mut done = 0;
            let mut out = Vec::new();
            let mut by_inode: HashMap<(u64, u64), String> = HashMap::new();
            // Head and tail first, for every file: cheap, and it keeps copies with
            // and without a cached full hash in the same subgroup.
            for sub in split_by(group, |l| {
                read.fetch_add(l.file.size.min(2 * EDGE), Ordering::Relaxed);
                edge_hash(&l.real, l.file.size)
                    .inspect_err(|_| {
                        errors.fetch_add(1, Ordering::Relaxed);
                    })
                    .ok()
            }) {
                for l in sub {
                    let key = (l.file.dev, l.file.ino);
                    let hash = if let Some(h) = cached.get(&l.file) {
                        Some(h.to_string())
                    } else if let Some(h) = by_inode.get(&key) {
                        Some(h.clone())
                    } else {
                        read.fetch_add(l.file.size, Ordering::Relaxed);
                        full_hash(&l.real)
                            .inspect_err(|_| {
                                errors.fetch_add(1, Ordering::Relaxed);
                            })
                            .ok()
                    };
                    progress
                        .done_bytes
                        .fetch_add(l.file.size, Ordering::Relaxed);
                    done += l.file.size;
                    if let Some(h) = hash {
                        by_inode.insert(key, h.clone());
                        out.push((h, l));
                    }
                }
            }
            // Files ruled out by their head and tail are done too.
            progress
                .done_bytes
                .fetch_add(group_bytes - done, Ordering::Relaxed);
            out
        })
        .collect();
    report.read_bytes = read.into_inner();
    report.errors = errors.into_inner();

    let mut by_hash: HashMap<String, Vec<Live>> = HashMap::new();
    for (h, l) in hashed {
        cached.insert(&l.file, &l.real, &h);
        by_hash.entry(h).or_default().push(l);
    }
    by_hash
        .par_iter_mut()
        .filter(|(_, ls)| ls.len() > 1)
        .for_each(|(_, ls)| {
            for l in ls {
                l.private = private_size(&l.real);
                l.can_clone = crate::platform::can_clone(&l.real);
            }
        });

    let ref_index = refs::RefIndex::new(snap, &protection);
    let ctx = Ctx {
        prefs,
        home_base: snap.platform().home_base,
        synced: &snap.synced_roots,
        refs: Some((&ref_index, &protection)),
    };
    let found = folders::find(snap, &by_hash, &ctx, &protection, &mut cached);
    report.folders = found.groups;
    report.kept_folders = found.kept;
    report.near_folders = found.near;
    report.read_bytes += found.near_read;
    // Files inside an extra folder copy are covered by that folder, and files
    // inside a kept folder are kept (so the two never contradict each other).
    let kept: Vec<&str> = report
        .folders
        .iter()
        .map(|g| g.copies[0].path.as_str())
        .collect();
    let extras: Vec<&str> = report
        .folders
        .iter()
        .flat_map(|g| g.copies[1..].iter().map(|c| c.path.as_str()))
        .collect();
    // Files a "mostly the same" pair covers (on its second side) are acted on
    // through the pair, so they aren't listed again either.
    let paired: HashSet<&str> = report
        .near_folders
        .iter()
        // Only pairs that can act (store once, or the Trash for a partial
        // copy); otherwise the files stay listed as files.
        .filter(|n| n.contained || can_store_once(&n.copies[0], &n.copies[1]))
        .flat_map(|n| n.pairs.iter().map(|m| m.second_display.as_str()))
        .collect();
    let covered = |l: &Live| {
        extras.iter().any(|e| inside(&l.file.path, e)) || paired.contains(l.file.path.as_str())
    };
    for copies in by_hash.values_mut() {
        copies.retain(|l| !covered(l));
    }
    // Uncompressed copies of a `.gz` join the group of what it holds.
    let (pair_read, pair_errors) = add_archives(
        snap,
        &protection,
        prefs,
        &mut by_hash,
        &mut cached,
        &progress,
    );
    report.read_bytes += pair_read;
    report.errors += pair_errors;
    if let Some(path) = cache {
        cached.save(path);
    }
    for copies in by_hash.values_mut() {
        copies.retain(|l| !covered(l));
    }

    for (hash, copies) in by_hash {
        if copies.len() < 2 {
            continue;
        }
        let keep_first = |p: &str| kept.iter().any(|k| inside(p, k));
        let group = build_group(hash, copies, &ctx, &keep_first);
        if group.reclaimable > 0 {
            report.groups.push(group);
        } else if group.copies[1..]
            .iter()
            .any(|c| c.action == Some(Action::Keep))
        {
            report.kept.push(group);
        } else {
            report.already_shared.push(group);
        }
    }
    report
        .groups
        .sort_by(|a, b| b.reclaimable.cmp(&a.reclaimable).then(a.hash.cmp(&b.hash)));
    report
        .already_shared
        .sort_by(|a, b| b.size.cmp(&a.size).then(a.hash.cmp(&b.hash)));
    report
}

/// Whether display path `path` is strictly inside folder `dir` (`/` included).
fn inside(path: &str, dir: &str) -> bool {
    let dir = dir.trim_end_matches('/');
    path.strip_prefix(dir)
        .is_some_and(|r| r.starts_with('/') && r.len() > 1)
}

/// Split `group` by `key`, dropping items without one and subgroups of one.
fn split_by<F>(group: Vec<Live>, key: F) -> Vec<Vec<Live>>
where
    F: Fn(&Live) -> Option<String>,
{
    let mut m: HashMap<String, Vec<Live>> = HashMap::new();
    for l in group {
        if let Some(k) = key(&l) {
            m.entry(k).or_default().push(l);
        }
    }
    m.into_values().filter(|g| g.len() > 1).collect()
}

/// Match `.gz` candidates with the files named like their contents (see
/// `gz`), and add each archive to the group of the contents it holds (the
/// uncompressed file too, if no other copy put it in one). Returns the bytes
/// read and the files that couldn't be.
fn add_archives(
    snap: &Snapshot,
    protection: &Protection,
    prefs: &Prefs,
    by_hash: &mut HashMap<String, Vec<Live>>,
    cached: &mut HashCache,
    progress: &DupeProgress,
) -> (u64, u64) {
    let unchanged = |f: &LargeFile| -> Option<PathBuf> {
        if protection.reason(&f.path).is_some() {
            return None;
        }
        let real = PathBuf::from(snap.real_path(&f.path));
        let m = std::fs::symlink_metadata(&real).ok()?;
        (m.is_file()
            && m.len() == f.size
            && m.mtime() == f.mtime
            && m.ino() == f.ino
            && m.dev() == f.dev)
            .then_some(real)
    };
    let files: Vec<&LargeFile> = snap.large_files.iter().collect();
    let pairs = gz::pairs(&files, |f| unchanged(f).and_then(|r| gz::trailer_size(&r)));
    if pairs.is_empty() {
        return (0, 0);
    }
    // Already hashed (as a duplicate candidate): path → hash.
    let known: HashMap<String, String> = by_hash
        .iter()
        .flat_map(|(h, ls)| ls.iter().map(move |l| (l.file.path.clone(), h.clone())))
        .collect();
    // An archive with an identical twin that can be acted on is a plain
    // duplicate first: once that's settled, the next check pairs whichever
    // is left with its contents (so one archive is never in two actionable
    // groups at once). Twins that are hard links of it, or kept as they
    // are, don't count: that group never changes.
    let twinned: HashSet<&str> = by_hash
        .values()
        .filter(|ls| {
            let open: HashSet<(u64, u64)> = ls
                .iter()
                .filter(|l| !prefs.is_kept(&l.file.path))
                .map(|l| (l.file.dev, l.file.ino))
                .collect();
            open.len() > 1
        })
        .flatten()
        .map(|l| l.file.path.as_str())
        .collect();
    let pairs: Vec<_> = pairs
        .into_iter()
        .filter(|(a, _)| !twinned.contains(a.path.as_str()))
        .collect();
    // Decompressing is the slow part: count it in the progress.
    progress.total_bytes.fetch_add(
        pairs
            .iter()
            .map(|(a, p)| a.size + p.iter().map(|f| f.size).sum::<u64>())
            .sum(),
        Ordering::Relaxed,
    );
    let read = AtomicU64::new(0);
    let errors = AtomicU64::new(0);
    let hash_of = |f: &LargeFile, real: &Path, archive: bool| -> Option<String> {
        let key = if archive {
            gz::cache_key(&f.path)
        } else {
            f.path.clone()
        };
        if !archive && let Some(h) = known.get(&f.path) {
            return Some(h.clone());
        }
        if let Some(h) = cached.get_key(&key, f) {
            return Some(h.to_string());
        }
        read.fetch_add(f.size, Ordering::Relaxed);
        let h = if archive {
            gz::contents_hash(real)
        } else {
            full_hash(real)
        };
        h.inspect_err(|_| {
            errors.fetch_add(1, Ordering::Relaxed);
        })
        .ok()
    };
    struct Found<'a> {
        hash: String,
        file: &'a LargeFile,
        real: PathBuf,
        archive: bool,
        /// For an archive: whether any file matched its contents.
        matched: bool,
    }
    let found: Vec<Found> = pairs
        .par_iter()
        .flat_map_iter(|(archive, plain)| {
            let mut out = Vec::new();
            let bytes = archive.size + plain.iter().map(|f| f.size).sum::<u64>();
            let done = || {
                progress.done_bytes.fetch_add(bytes, Ordering::Relaxed);
            };
            let Some(areal) = unchanged(archive) else {
                done();
                return out;
            };
            let Some(ah) = hash_of(archive, &areal, true) else {
                done();
                return out;
            };
            // Hashes are cached even without a match, so the next check
            // needn't read (or decompress) the same files again.
            for p in plain {
                if let Some(real) = unchanged(p)
                    && let Some(h) = hash_of(p, &real, false)
                {
                    out.push(Found {
                        matched: h == ah,
                        hash: h,
                        file: p,
                        real,
                        archive: false,
                    });
                }
            }
            done();
            let matched = out.iter().any(|f| f.matched);
            out.push(Found {
                hash: ah,
                file: archive,
                real: areal,
                archive: true,
                matched,
            });
            out
        })
        .collect();
    for Found {
        hash,
        file: f,
        real,
        archive,
        matched,
    } in found
    {
        if archive {
            cached.insert_key(gz::cache_key(&f.path), f, &real, &hash);
        } else if !known.contains_key(&f.path) {
            cached.insert(f, &real, &hash);
        }
        if !matched {
            continue;
        }
        let group = by_hash.entry(hash).or_default();
        // One archive per contents: two archives of the same contents differ
        // byte for byte, and neither is a copy of the other.
        if group
            .iter()
            .any(|l| l.file.path == f.path || (archive && l.compressed))
        {
            continue;
        }
        // Storage sharing was only looked up for groups of two or more.
        for l in group.iter_mut().filter(|l| l.private.is_none()) {
            l.private = private_size(&l.real);
            l.can_clone = crate::platform::can_clone(&l.real);
        }
        group.push(Live {
            private: private_size(&real),
            can_clone: crate::platform::can_clone(&real),
            compressed: archive,
            file: f.clone(),
            real,
        });
    }
    (read.into_inner(), errors.into_inner())
}

fn build_group(
    hash: String,
    live: Vec<Live>,
    ctx: &Ctx,
    keep_first: &dyn Fn(&str) -> bool,
) -> Group {
    // The contents' size (a `.gz` copy is smaller on disk).
    let size = live
        .iter()
        .find(|l| !l.compressed)
        .unwrap_or(&live[0])
        .file
        .size;
    // One file reached by two paths (a bind mount): not two copies.
    let mut seen: HashMap<(u64, u64), u32> = HashMap::new();
    for l in &live {
        *seen.entry((l.file.dev, l.file.ino)).or_default() += 1;
    }
    let copies: Vec<(Copy, u64, bool)> = live
        .into_iter()
        .map(|l| {
            let (frees, shared) = if l.file.nlink > 1 || seen[&(l.file.dev, l.file.ino)] > 1 {
                // Deleting one name of a hard-linked file frees nothing.
                (0, Some(Shared::HardLink))
            } else {
                match l.private {
                    Some(p) if p < l.file.allocated => (p, Some(Shared::Clone)),
                    _ => (l.file.allocated, None),
                }
            };
            let copy = Copy {
                path: l.file.path,
                allocated: l.file.allocated,
                frees,
                mtime: l.file.mtime,
                created: l.file.created,
                shared,
                action: None,
                synced: false,
                dev: l.file.dev,
                can_clone: l.can_clone,
                reference: None,
                compressed: l.compressed,
            };
            (copy, l.file.dev, l.can_clone)
        })
        .collect();
    let copies = rank(copies, ctx, keep_first, true);
    // Other names of a hard-linked file already count as freeing nothing (and
    // deleting every name of one would free it once: underestimated, never over).
    let reclaimable = reclaimable(&copies);
    Group {
        size,
        hash,
        copies,
        reclaimable,
    }
}

/// Order copies (keeper first) and set each extra copy's action. Each entry is
/// (copy, device, whether its filesystem can clone). Shared by files and folders.
///
/// Keeper preference, strongest first: inside a folder that is itself being
/// kept (`keep_first`); not named as a copy of another one; already sharing
/// storage (keeping a hard link or clone and dropping the independent copy
/// frees space, the other way round frees nothing); then `keep_order`.
fn rank(
    mut copies: Vec<(Copy, u64, bool)>,
    ctx: &Ctx,
    keep_first: &dyn Fn(&str) -> bool,
    files: bool,
) -> Vec<Copy> {
    let prefer = ctx.prefs.prefer;
    // The user's "prefer folder A over B" choices, as a score per copy.
    let paths: Vec<String> = copies.iter().map(|(c, _, _)| c.path.clone()).collect();
    let score: HashMap<String, i32> = paths
        .iter()
        .map(|p| {
            let others: Vec<&str> = paths
                .iter()
                .filter(|o| *o != p)
                .map(|o| o.as_str())
                .collect();
            (p.clone(), ctx.prefs.order_score(p, &others))
        })
        .collect();
    // A copy named like another one plus a marker ("a-1" next to "a") is never
    // the keeper while the plain name is there.
    let marked: HashSet<String> = copies
        .iter()
        .filter(|(c, _, _)| {
            copies
                .iter()
                .any(|(o, _, _)| is_named_copy(&o.path, &c.path))
        })
        .map(|(c, _, _)| c.path.clone())
        .collect();
    let shared = |c: &Copy| c.shared.is_some();
    copies.sort_by(|a, b| {
        keep_first(&b.0.path)
            .cmp(&keep_first(&a.0.path))
            .then_with(|| score[&b.0.path].cmp(&score[&a.0.path]))
            // The archive over its uncompressed copy: the compact original.
            .then_with(|| b.0.compressed.cmp(&a.0.compressed))
            .then_with(|| marked.contains(&a.0.path).cmp(&marked.contains(&b.0.path)))
            .then_with(|| shared(&b.0).cmp(&shared(&a.0)))
            .then_with(|| keep_order(&a.0, &b.0, prefer))
    });
    let mut copies: Vec<Copy> = copies.into_iter().map(|(c, _, _)| c).collect();
    for c in &mut copies {
        c.reference = ctx.reference(&c.path, files);
    }
    assign_actions(&mut copies, ctx);
    copies
}

/// Set each extra copy's suggested action against the keeper (`copies[0]`).
fn assign_actions(copies: &mut [Copy], ctx: &Ctx) {
    let home_base = ctx.home_base;
    let keeper_path = copies[0].path.clone();
    let keeper_dev = copies[0].dev;
    copies[0].action = None;
    copies[0].synced = ctx
        .synced
        .iter()
        .any(|s| keeper_path == *s || inside(&keeper_path, s));
    let keeper_in_downloads = in_downloads(&keeper_path, home_base);
    let keeper_compressed = copies[0].compressed;
    for c in &mut copies[1..] {
        let (dev, can_clone) = (&c.dev, &c.can_clone);
        c.synced = ctx
            .synced
            .iter()
            .any(|s| c.path == *s || inside(&c.path, s));
        c.action = Some(if c.frees == 0 {
            Action::Nothing
        } else if ctx.prefs.is_kept(&c.path) {
            Action::Keep
        } else if c.synced {
            // Deleting or replacing it would reach every synced device.
            Action::Review
        } else if (is_named_copy(&keeper_path, &c.path)
            // The uncompressed file next to the archive kept (never the
            // other way round: then nothing says which is the stray).
            || (keeper_compressed && !c.compressed && gz::side_by_side(&keeper_path, &c.path))
            || (in_downloads(&c.path, home_base) && !keeper_in_downloads))
            && c.reference.is_none()
        {
            // A second copy next to the original (or next to its `.gz`), or
            // a download that was since filed somewhere else (apps rarely use
            // files in Downloads), unless something may refer to it.
            Action::Trash
        } else if *dev == keeper_dev && *can_clone && !keeper_compressed && !c.compressed {
            Action::StoreOnce
        } else {
            Action::Review
        });
    }
}

/// Make `copies[index]` the keeper of a group (the user's choice), and work out
/// the other copies' actions again. Returns the new reclaimable total.
pub fn set_keeper(copies: &mut [Copy], index: usize, prefs: &Prefs, snap: &Snapshot) -> u64 {
    copies[..=index].rotate_right(1);
    let ctx = Ctx {
        prefs,
        home_base: snap.platform().home_base,
        synced: &snap.synced_roots,
        refs: None,
    };
    assign_actions(copies, &ctx);
    reclaimable(copies)
}

/// What the user can choose for an extra copy, in the order a "change" cycles
/// through them. Empty when the copy already shares the keeper's storage.
pub fn choices(keeper: &Copy, copy: &Copy) -> Vec<Action> {
    if copy.action == Some(Action::Nothing) {
        return Vec::new();
    }
    let mut out = vec![Action::Trash];
    if can_store_once(keeper, copy) {
        out.push(Action::StoreOnce);
    }
    out.push(Action::Keep);
    out
}

/// What the user can choose for the second folder of a "mostly the same"
/// pair: store once its shared files (where clones work), the Trash (only a
/// partial copy: everything in it is in the first), or keep as is.
pub fn pair_choices(copies: &[Copy], contained: bool) -> Vec<Action> {
    let mut out = Vec::new();
    if can_store_once(&copies[0], &copies[1]) {
        out.push(Action::StoreOnce);
    }
    if contained {
        out.push(Action::Trash);
    }
    out.push(Action::Keep);
    out
}

impl Action {
    /// A short label for lists.
    pub fn label(self) -> &'static str {
        match self {
            Action::Trash => "trash",
            Action::StoreOnce => "store once",
            Action::Review => "your call",
            Action::Keep => "keep as is",
            Action::Nothing => "shared",
        }
    }

    /// What will happen to a copy with this action, in a sentence.
    pub fn explain(self) -> &'static str {
        match self {
            Action::Trash => {
                "Goes to the Trash: a stray copy (named like a copy, next to a .gz holding the same, or left in Downloads)."
            }
            Action::StoreOnce => {
                "Becomes a clone of the kept copy: both paths keep working, and the contents are stored once."
            }
            Action::Review => "Nothing says which copy is the stray, so it's your call.",
            Action::Keep => "Kept as it is, and remembered for next time.",
            Action::Nothing => "Already shares its storage with the kept copy: nothing to gain.",
        }
    }
}

/// A stable name for a group while it's listed (its keeper can change).
pub fn group_id(copies: &[Copy]) -> String {
    copies
        .iter()
        .map(|c| c.path.as_str())
        .min()
        .unwrap_or("")
        .to_string()
}

/// The folders a group's copies sit in (sorted, each once): groups with the
/// same folders are "similar" (e.g. the same photos picked into two
/// wallpaper folders), for marking them together.
pub fn group_folders(copies: &[Copy]) -> Vec<String> {
    let mut out: Vec<String> = copies
        .iter()
        .map(|c| match c.path.rsplit_once('/') {
            Some(("", _)) => "/".to_string(),
            Some((dir, _)) => dir.to_string(),
            None => String::new(),
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// What the user chose in this session (keepers and per-copy actions), so a
/// fresh check (after anything changes) doesn't throw the choices away.
/// "Keep as is" is saved in `Prefs` instead.
#[derive(Debug, Clone, Default)]
pub struct Choices {
    keepers: HashMap<String, String>,
    actions: HashMap<String, Action>,
}

impl Choices {
    pub fn set_action(&mut self, copy: &str, action: Action) {
        self.actions.insert(copy.to_string(), action);
    }

    pub fn set_keeper(&mut self, group: &str, keeper: &str) {
        self.keepers.insert(group.to_string(), keeper.to_string());
        self.actions.remove(keeper);
    }

    /// Put the user's choices back on a "mostly the same" pair: only actions a
    /// pair allows, and never a different keeper (the first stays).
    pub fn apply_pair(&self, copies: &mut [Copy], contained: bool) -> u64 {
        if let Some(&a) = copies.get(1).and_then(|c| self.actions.get(&c.path))
            && pair_choices(copies, contained).contains(&a)
        {
            copies[1].action = Some(a);
        }
        reclaimable(copies)
    }

    /// Put the user's choices back on a group (from a fresh report, or after a
    /// keeper swap reset its actions). Returns the group's reclaimable space.
    pub fn apply(&self, group: &str, copies: &mut [Copy], prefs: &Prefs, snap: &Snapshot) -> u64 {
        if let Some(k) = self.keepers.get(group)
            && let Some(i) = copies.iter().position(|c| &c.path == k)
            && i > 0
        {
            set_keeper(copies, i, prefs, snap);
        }
        for i in 1..copies.len() {
            if let Some(&a) = self.actions.get(&copies[i].path)
                && a != Action::Keep
                && choices(&copies[0], &copies[i]).contains(&a)
            {
                copies[i].action = Some(a);
            }
        }
        reclaimable(copies)
    }
}

/// Whether "store once" is possible for `copy` against `keeper`.
pub fn can_store_once(keeper: &Copy, copy: &Copy) -> bool {
    copy.can_clone
        && copy.dev == keeper.dev
        && copy.frees > 0
        && !keeper.compressed
        && !copy.compressed
}

/// Space freed by acting on every extra copy that isn't kept as it is.
pub fn reclaimable(copies: &[Copy]) -> u64 {
    copies[1..]
        .iter()
        .filter(|c| c.action != Some(Action::Keep))
        .map(|c| c.frees)
        .sum()
}

/// Which copy to keep: the one in the most deliberate place, then the original
/// or the newest copy (by creation time, else mtime), then the shortest path.
fn keep_order(a: &Copy, b: &Copy, prefer: Prefer) -> std::cmp::Ordering {
    let age = |c: &Copy| if c.created > 0 { c.created } else { c.mtime };
    let by_age = match prefer {
        Prefer::Original => age(a).cmp(&age(b)),
        Prefer::NewestCopy => age(b).cmp(&age(a)),
    };
    copy_penalty(&a.path)
        .cmp(&copy_penalty(&b.path))
        .then(by_age)
        .then(a.path.len().cmp(&b.path.len()))
        .then(a.path.cmp(&b.path))
}

/// Higher means "more likely the stray copy".
fn copy_penalty(path: &str) -> u32 {
    let lower = path.to_lowercase();
    let mut p = 0;
    for dir in ["/downloads/", "/desktop/", "/tmp/", "/temp/"] {
        if lower.contains(dir) {
            p += 2;
        }
    }
    let name = lower.rsplit('/').next().unwrap_or("");
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    if stem.ends_with(" copy")
        || stem.contains(" copy ")
        || stem.ends_with("-copy")
        || stem.ends_with("_copy")
        || numbered_copy(stem)
    {
        p += 3;
    }
    for word in ["backup", "copy of", "old", "archive"] {
        if lower.split('/').any(|seg| {
            seg == word || seg.starts_with(&format!("{word} ")) || seg.contains(&format!(" {word}"))
        }) {
            p += 1;
        }
    }
    p
}

/// Whether `path` is inside someone's Downloads folder (`<home_base>/<user>/Downloads/…`,
/// or `$HOME/Downloads/…` for a home folder that lives elsewhere).
fn in_downloads(path: &str, home_base: &str) -> bool {
    let under = |home: &str| {
        path.strip_prefix(home)
            .and_then(|r| r.strip_prefix("/Downloads/"))
            .is_some()
    };
    let by_base = path
        .strip_prefix(home_base)
        .and_then(|r| r.strip_prefix('/'))
        .and_then(|r| r.split_once('/'))
        .is_some_and(|(_, rest)| rest.starts_with("Downloads/"));
    by_base || std::env::var("HOME").is_ok_and(|h| under(h.trim_end_matches('/')))
}

/// Whether `copy` is in the same folder as `keeper` and named like it plus a copy
/// marker: `a copy.jpg`, `a copy 2.jpg`, `a-copy.jpg`, `a (1).jpg`, `a(1).jpg`,
/// `a_1.jpg`, `a-2.jpg`, `a 2.jpg`, `Copy of a.jpg`. Judged against the keeper's
/// name, so `IMG_1.jpg` alone never looks like a copy.
fn is_named_copy(keeper: &str, copy: &str) -> bool {
    let split = |p: &str| -> (String, String, String) {
        let (dir, name) = p.rsplit_once('/').unwrap_or(("", p));
        let (stem, ext) = match name.rsplit_once('.') {
            Some((s, e)) if !s.is_empty() => (s, e),
            _ => (name, ""),
        };
        (dir.to_string(), stem.to_lowercase(), ext.to_lowercase())
    };
    let (kd, ks, ke) = split(keeper);
    let (cd, cs, ce) = split(copy);
    if kd != cd || ke != ce || ks.is_empty() {
        return false;
    }
    if cs.strip_prefix("copy of ").is_some_and(|rest| rest == ks) {
        return true;
    }
    let Some(rest) = cs.strip_prefix(ks.as_str()) else {
        return false;
    };
    let small_number =
        |s: &str| !s.is_empty() && s.len() <= 3 && s.bytes().all(|b| b.is_ascii_digit());
    if let Some(n) = rest.strip_prefix(" copy") {
        return n.is_empty() || n.strip_prefix(' ').is_some_and(small_number);
    }
    if rest == "-copy" || rest == "_copy" {
        return true;
    }
    if let Some(inner) = rest.strip_prefix(" (").or_else(|| rest.strip_prefix('(')) {
        return inner.strip_suffix(')').is_some_and(small_number);
    }
    rest.strip_prefix(['_', '-', ' ']).is_some_and(small_number)
}

/// `name (2)` or `name(2)`: how browsers and Finder name a second download/copy.
fn numbered_copy(stem: &str) -> bool {
    let Some(inner) = stem.strip_suffix(')') else {
        return false;
    };
    inner
        .rsplit_once('(')
        .is_some_and(|(before, n)| !before.is_empty() && n.len() <= 3 && n.parse::<u32>().is_ok())
}

const EDGE: u64 = 64 * 1024;

fn edge_hash(path: &Path, size: u64) -> std::io::Result<String> {
    let mut f = File::open(path)?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; EDGE as usize];
    let n = read_full(&mut f, &mut buf)?;
    h.update(&buf[..n]);
    if size > 2 * EDGE {
        f.seek(SeekFrom::Start(size - EDGE))?;
        let n = read_full(&mut f, &mut buf)?;
        h.update(&buf[..n]);
    }
    Ok(format!("edge:{}", h.finalize().to_hex()))
}

fn read_full(f: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

fn full_hash(path: &Path) -> std::io::Result<String> {
    let mut h = blake3::Hasher::new();
    h.update_reader(File::open(path)?)?;
    Ok(h.finalize().to_hex().to_string())
}

/// Bytes of `path` that no other file shares, if the filesystem can say.
fn private_size(path: &Path) -> Option<u64> {
    crate::platform::private_size(path)
}

/// Full-content hashes from earlier runs.
#[derive(Default, Serialize, Deserialize)]
struct HashCache {
    version: u32,
    /// Display path → entry.
    entries: HashMap<String, CacheEntry>,
    #[serde(skip)]
    used: HashSet<String>,
}

#[derive(Serialize, Deserialize)]
struct CacheEntry {
    size: u64,
    mtime: i64,
    ino: u64,
    hash: String,
    /// On-disk path (the key is the display path, which may differ on macOS).
    #[serde(default)]
    real: String,
    /// When this entry was last used or confirmed, Unix seconds.
    #[serde(default)]
    seen: i64,
}

/// Entries that can't be checked (e.g. on a drive that isn't plugged in) are
/// kept this long after they were last seen.
const UNCHECKED_TTL: i64 = 180 * 86_400;

const CACHE_VERSION: u32 = 1;

impl HashCache {
    fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice::<HashCache>(&b).ok())
            .filter(|c| c.version == CACHE_VERSION)
            .unwrap_or_default()
    }

    fn get(&self, f: &LargeFile) -> Option<&str> {
        self.get_key(&f.path, f)
    }

    /// An entry stored under `key` for file `f` (an archive's contents are
    /// stored apart from its own hash).
    fn get_key(&self, key: &str, f: &LargeFile) -> Option<&str> {
        let e = self.entries.get(key)?;
        (e.size == f.size && e.mtime == f.mtime && e.ino == f.ino).then_some(e.hash.as_str())
    }

    /// An entry for a file known by its stamp (size, mtime, inode) only.
    fn get_stamp(&self, key: &str, size: u64, mtime: i64, ino: u64) -> Option<&str> {
        let e = self.entries.get(key)?;
        (e.size == size && e.mtime == mtime && e.ino == ino).then_some(e.hash.as_str())
    }

    fn insert_stamp(
        &mut self,
        key: String,
        size: u64,
        mtime: i64,
        ino: u64,
        real: &Path,
        hash: &str,
    ) {
        self.used.insert(key.clone());
        self.entries.insert(
            key,
            CacheEntry {
                size,
                mtime,
                ino,
                hash: hash.to_string(),
                real: real.display().to_string(),
                seen: now(),
            },
        );
    }

    fn insert(&mut self, f: &LargeFile, real: &Path, hash: &str) {
        self.insert_key(f.path.clone(), f, real, hash);
    }

    fn insert_key(&mut self, key: String, f: &LargeFile, real: &Path, hash: &str) {
        self.used.insert(key.clone());
        self.entries.insert(
            key,
            CacheEntry {
                size: f.size,
                mtime: f.mtime,
                ino: f.ino,
                hash: hash.to_string(),
                real: real.display().to_string(),
                seen: now(),
            },
        );
    }

    /// Write the cache, keeping entries from this run, older ones whose file
    /// still looks the same (so scanning one folder doesn't forget another),
    /// and for a while ones that can't be checked because their folder is gone
    /// (an unplugged drive). Entries whose folder is there but file isn't go.
    fn save(mut self, path: &Path) {
        let used = std::mem::take(&mut self.used);
        let now = now();
        self.entries.retain(|p, e| {
            if used.contains(p) {
                return true;
            }
            let real = Path::new(if e.real.is_empty() { p } else { &e.real });
            match std::fs::symlink_metadata(real) {
                Ok(m) => m.len() == e.size && m.mtime() == e.mtime && m.ino() == e.ino,
                Err(_) => {
                    let folder_gone = real.parent().is_some_and(|d| !d.exists());
                    folder_gone && now - e.seen < UNCHECKED_TTL
                }
            }
        });
        self.version = CACHE_VERSION;
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // Write then rename, so an interrupted run never leaves a torn cache.
        let tmp = path.with_extension("json.tmp");
        if let Ok(bytes) = serde_json::to_vec(&self)
            && std::fs::write(&tmp, bytes).is_ok()
        {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Where the hash cache lives by default.
pub fn default_cache_path() -> Option<PathBuf> {
    crate::platform::cache_dir().map(|d| d.join("hashes.json"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{LINUX, MACOS};
    use std::io::Write;

    fn dir(tag: &str) -> PathBuf {
        let d = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(format!("dupes-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::canonicalize(d).unwrap()
    }

    fn write(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut f = std::fs::File::create(path).unwrap();
        f.write_all(bytes).unwrap();
        // APFS allocates blocks lazily: until then a new file's private size
        // can read low (which made the clone test flaky).
        f.sync_all().unwrap();
    }

    fn content(seed: u8, len: usize) -> Vec<u8> {
        (0..len)
            .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
            .collect()
    }

    fn scan(root: &Path) -> Snapshot {
        let opts = crate::ScanOptions {
            min_node_size: 0,
            ..Default::default()
        };
        crate::snapshot(root, opts, false).unwrap()
    }

    #[test]
    fn finds_duplicates_and_skips_lookalikes() {
        let d = dir("basic");
        let a = content(1, 2 << 20);
        write(&d.join("Photos/a.jpg"), &a);
        write(&d.join("Downloads/a (1).jpg"), &a);
        write(&d.join("Old/a copy.jpg"), &a);
        // Same size, same head and tail, different middle: not a duplicate.
        let mut b = a.clone();
        b[1 << 20] ^= 0xff;
        write(&d.join("Other/b.jpg"), &b);
        // Unique size: never even a candidate.
        write(&d.join("c.bin"), &content(2, 3 << 20));
        // Too small.
        write(&d.join("s1"), &content(3, 1000));
        write(&d.join("s2"), &content(3, 1000));
        // Inside a package/owned folder: never touched.
        write(&d.join("node_modules/x/a.jpg"), &a);

        let snap = scan(&d);
        assert_eq!(snap.large_files.len(), 4, "{:?}", snap.large_files);
        let cache = d.join("cache/hashes.json");
        let r = find(&snap, Some(&cache), None, &Prefs::default());
        assert_eq!(r.groups.len(), 1);
        let g = &r.groups[0];
        assert_eq!(g.copies.len(), 3);
        assert!(
            g.copies[0].path.ends_with("/Photos/a.jpg"),
            "{:?}",
            g.copies
        );
        assert!(g.reclaimable >= 2 * (2 << 20));

        // Second run is served from the cache.
        let r2 = find(&snap, Some(&cache), None, &Prefs::default());
        assert_eq!(r2.groups.len(), 1);
        assert!(
            r2.read_bytes < r.read_bytes,
            "{} vs {}",
            r2.read_bytes,
            r.read_bytes
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn hard_links_free_nothing() {
        let d = dir("hardlinks");
        let a = content(4, 2 << 20);
        write(&d.join("one.bin"), &a);
        std::fs::hard_link(d.join("one.bin"), d.join("two.bin")).unwrap();
        let snap = scan(&d);
        let r = find(&snap, None, None, &Prefs::default());
        assert!(r.groups.is_empty(), "{:?}", r.groups);
        assert_eq!(r.already_shared.len(), 1);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn apfs_clones_free_nothing() {
        let d = dir("clones");
        write(&d.join("one.bin"), &content(5, 2 << 20));
        let ok = std::process::Command::new("cp")
            .args(["-c"])
            .arg(d.join("one.bin"))
            .arg(d.join("two.bin"))
            .status()
            .unwrap()
            .success();
        assert!(ok);
        // The repo (and CI's macOS runners) live on APFS, where a clone shares
        // every block with its original.
        assert_eq!(private_size(&d.join("two.bin")), Some(0));
        write(&d.join("three.bin"), &content(5, 2 << 20));
        assert!(private_size(&d.join("three.bin")).unwrap() >= 2 << 20);
        let r = find(&scan(&d), None, None, &Prefs::default());
        // three.bin is a real copy, so one copy's worth is reclaimable; the clone frees nothing.
        assert_eq!(r.groups.len(), 1, "{:?}", r);
        let g = &r.groups[0];
        assert_eq!(g.copies.len(), 3);
        assert!(
            g.reclaimable >= 2 << 20 && g.reclaimable < 2 * (2 << 20),
            "{}",
            g.reclaimable
        );
        assert!(g.copies.iter().any(|c| c.shared == Some(Shared::Clone)));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn changed_files_are_skipped() {
        let d = dir("changed");
        let a = content(6, 2 << 20);
        write(&d.join("x/a"), &a);
        write(&d.join("y/a"), &a);
        let snap = scan(&d);
        std::fs::remove_file(d.join("y/a")).unwrap();
        let r = find(&snap, None, None, &Prefs::default());
        assert_eq!(r.changed, 1);
        assert!(r.groups.is_empty());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn where_files_are_noted() {
        let p = Protection::new(&MACOS, vec!["/Users/v".into()]);
        assert!(!collect_at_root("/", &p));
        assert!(!collect_at_root("/Users", &p));
        assert!(collect_at_root("/Users/v", &p));
        assert!(collect_at_root("/Users/v/Pictures", &p));
        assert!(collect_at_root("/Volumes/Backup", &p));
        // Descending from / reaches homes and only homes.
        assert!(!collect_in(false, "/", "Applications", "/Applications", &p));
        assert!(collect_in(false, "/Users", "v", "/Users/v", &p));
        assert!(collect_in(false, "/Users", "w", "/Users/w", &p), "any home");
        assert!(!collect_in(
            true,
            "/Users/v",
            "Library",
            "/Users/v/Library",
            &p
        ));
        assert!(!collect_in(
            true,
            "/Users/v",
            ".rustup",
            "/Users/v/.rustup",
            &p
        ));
        assert!(collect_in(
            true,
            "/Users/v",
            "Pictures",
            "/Users/v/Pictures",
            &p
        ));
        assert!(collect_in(
            true,
            "/Users/v/Code",
            ".config",
            "/Users/v/Code/.config",
            &p
        ));
        assert!(!collect_in(
            true,
            "/Users/v/Pictures",
            "Photos Library.photoslibrary",
            "/Users/v/Pictures/Photos Library.photoslibrary",
            &p
        ));
        assert!(!collect_in(
            true,
            "/Users/v/Code/x",
            ".git",
            "/Users/v/Code/x/.git",
            &p
        ));
        assert!(!collect_in(
            true,
            "/Users/v/Movies/TV",
            "Media.localized",
            "/Users/v/Movies/TV/Media.localized",
            &p
        ));
        assert!(!collect_in(
            true,
            "/Users/v/Music/iTunes",
            "iTunes Media",
            "/Users/v/Music/iTunes/iTunes Media",
            &p
        ));
        let l = Protection::new(&LINUX, vec![]);
        assert!(collect_at_root("/srv/share", &l));
        assert!(!collect_at_root("/", &l));
    }

    fn newest() -> Prefs {
        Prefs {
            prefer: Prefer::NewestCopy,
            ..Default::default()
        }
    }

    #[test]
    fn preferences_and_synced_folders() {
        let d = dir("prefs");
        let a = content(11, 2 << 20);
        write(&d.join("Projects/site/a.jpg"), &a);
        write(&d.join("Projects/site/web/a.jpg"), &a);
        write(&d.join("Archive/a.jpg"), &a);
        let b = content(12, 2 << 20);
        write(&d.join("Shared/b.bin"), &b);
        write(&d.join("Shared/.dropbox"), b"");
        write(&d.join("Mine/b.bin"), &b);
        // The same age for real: written one after the other, they can land
        // either side of a second boundary, and then age decides instead.
        let t = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        for f in ["Shared/b.bin", "Mine/b.bin"] {
            std::fs::File::options()
                .write(true)
                .open(d.join(f))
                .unwrap()
                .set_modified(t)
                .unwrap();
        }
        let snap = scan(&d);
        let p = |s: &str| d.join(s).display().to_string();
        assert_eq!(snap.synced_roots, vec![p("Shared")]);

        // Mine/b.bin wins on path length (same age and location), so the
        // synced copy is the extra one, and it's never preselected.
        let r = find(&snap, None, None, &Prefs::default());
        let g = r
            .groups
            .iter()
            .find(|g| g.copies.iter().any(|c| c.path.ends_with("b.bin")))
            .unwrap();
        assert_eq!(g.copies[0].path, p("Mine/b.bin"));
        assert_eq!(g.copies[1].action, Some(Action::Review));
        assert!(g.copies[1].synced);

        // "Prefer Archive over Projects" makes Archive's copy the keeper.
        let mut prefs = Prefs::default();
        prefs.add_folder_order(&p("Archive"), &p("Projects"));
        let r = find(&snap, None, None, &prefs);
        let g = r
            .groups
            .iter()
            .find(|g| g.copies.iter().any(|c| c.path.ends_with("a.jpg")))
            .unwrap();
        assert_eq!(g.copies[0].path, p("Archive/a.jpg"));

        // Intentional duplicates in Projects: both extra copies there are kept,
        // so the group moves to `kept` and frees nothing.
        prefs.set_intentional(&p("Projects"), true);
        let r = find(&snap, None, None, &prefs);
        assert!(
            r.groups
                .iter()
                .all(|g| !g.copies.iter().any(|c| c.path.ends_with("a.jpg")))
        );
        let k = r
            .kept
            .iter()
            .find(|g| g.copies[0].path == p("Archive/a.jpg"))
            .unwrap();
        assert!(k.copies[1..].iter().all(|c| c.action == Some(Action::Keep)));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn swapping_the_keeper_recomputes_actions() {
        let d = dir("swap");
        let a = content(13, 2 << 20);
        write(&d.join("Projects/x/a.jpg"), &a);
        write(&d.join("Downloads/a.jpg"), &a);
        // (Otherwise the two folders are identical and reported as a folder.)
        write(&d.join("Projects/x/notes.txt"), b"only here");
        let snap = scan(&d);
        let r = find(&snap, None, None, &Prefs::default());
        let mut copies = r.groups[0].copies.clone();
        let before = copies[0].path.clone();
        let total = set_keeper(&mut copies, 1, &Prefs::default(), &snap);
        assert_ne!(copies[0].path, before);
        assert_eq!(copies[0].action, None);
        assert_eq!(copies[1].path, before);
        assert!(copies[1].action.is_some());
        assert!(total > 0);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_folder_kept_as_is_keeps_its_contents() {
        let d = dir("keptfolder");
        let a = content(14, 2 << 20);
        write(&d.join("Docs/P/x.mov"), &a);
        write(&d.join("Docs/P/sub/y.mov"), &content(15, 2 << 20));
        write(&d.join("Docs/other.txt"), b"only here");
        write(&d.join("Downloads/P/x.mov"), &a);
        write(&d.join("Downloads/P/sub/y.mov"), &content(15, 2 << 20));
        write(&d.join("Downloads/more.txt"), b"different");
        let snap = scan(&d);
        let p = |s: &str| d.join(s).display().to_string();
        let mut prefs = Prefs::default();
        prefs.set_kept(&p("Downloads/P"), true);
        let r = find(&snap, None, None, &prefs);
        let listed: Vec<&str> = r
            .folders
            .iter()
            .flat_map(|g| &g.copies)
            .chain(r.groups.iter().flat_map(|g| &g.copies))
            .filter(|c| c.action.is_some_and(|a| a != Action::Keep))
            .map(|c| c.path.as_str())
            .collect();
        assert!(
            listed.iter().all(|c| !c.contains("/Downloads/P")),
            "{listed:?}"
        );
        assert_eq!(r.kept_folders.len(), 1);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn choices_survive_a_fresh_check() {
        let d = dir("choices");
        let a = content(16, 2 << 20);
        write(&d.join("Docs/a.bin"), &a);
        write(&d.join("Docs/notes.txt"), b"n");
        write(&d.join("Other/a.bin"), &a);
        write(&d.join("Other/more.txt"), b"m");
        write(&d.join("Third/a.bin"), &a);
        let snap = scan(&d);
        let prefs = Prefs::default();
        let first = find(&snap, None, None, &prefs);
        let copies = &first.groups[0].copies;
        let id = group_id(copies);
        let (old_keeper, new_keeper) = (copies[0].path.clone(), copies[1].path.clone());
        let mut choices = Choices::default();
        choices.set_keeper(&id, &new_keeper);
        choices.set_action(&old_keeper, Action::Trash);
        // A fresh check comes back with defaults; the choices go back on.
        let mut again = find(&snap, None, None, &prefs).groups[0].copies.clone();
        choices.apply(&id, &mut again, &prefs, &snap);
        assert_eq!(again[0].path, new_keeper);
        let old = again.iter().find(|c| c.path == old_keeper).unwrap();
        assert_eq!(old.action, Some(Action::Trash));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn copies_something_refers_to_are_not_preselected_for_trash() {
        let d = dir("refs");
        let a = content(17, 2 << 20);
        // A Lightroom folder: "a (1).jpg" would be a stray, but the catalog
        // may refer to it.
        write(&d.join("Pictures/LR/Catalog.lrcat"), b"catalog");
        write(&d.join("Pictures/LR/2024/a.jpg"), &a);
        write(&d.join("Pictures/LR/2024/a (1).jpg"), &a);
        let snap = scan(&d);
        let r = find(&snap, None, None, &Prefs::default());
        let g = &r.groups[0];
        let extra = g
            .copies
            .iter()
            .find(|c| c.path.ends_with("a (1).jpg"))
            .unwrap();
        assert!(
            extra
                .reference
                .as_deref()
                .unwrap()
                .contains("Lightroom catalog")
        );
        assert_ne!(extra.action, Some(Action::Trash));
        // If the user picks Trash anyway, the confirmation says why not to.
        let mut copies = g.copies.clone();
        let i = copies
            .iter()
            .position(|c| c.path.ends_with("a (1).jpg"))
            .unwrap();
        copies[i].action = Some(Action::Trash);
        let plan = act::plan(&copies, false, false);
        assert!(plan.warning().unwrap().contains("Lightroom catalog"));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn sync_markers() {
        assert!(is_sync_marker(".dropbox"));
        assert!(is_sync_marker(".stfolder"));
        assert!(is_sync_marker(".sync_a1b2c3.db"));
        assert!(is_sync_marker("._sync_a1b2c3.db"));
        assert!(!is_sync_marker("Dropbox"));
        assert!(!is_sync_marker(".sync"));
    }

    #[test]
    fn named_copies() {
        let yes = [
            "a copy.jpg",
            "a copy 2.jpg",
            "A-copy.JPG",
            "a_copy.jpg",
            "a (1).jpg",
            "a(12).jpg",
            "a_1.jpg",
            "a-2.jpg",
            "a 3.jpg",
            "Copy of a.jpg",
        ];
        for name in yes {
            assert!(is_named_copy("/p/a.jpg", &format!("/p/{name}")), "{name}");
        }
        let no = [
            "/q/a (1).jpg",  // another folder
            "/p/a (1).png",  // another type
            "/p/ab.jpg",     // another name
            "/p/a_2024.jpg", // a year, not a copy number
            "/p/a copy x.jpg",
            "/p/b.jpg",
        ];
        for path in no {
            assert!(!is_named_copy("/p/a.jpg", path), "{path}");
        }
        // Relative to the keeper: IMG_1 isn't a copy of IMG.
        assert!(!is_named_copy("/p/IMG_2.jpg", "/p/IMG_1.jpg"));
    }

    #[test]
    fn actions_and_preference() {
        let d = dir("actions");
        let a = content(7, 2 << 20);
        write(&d.join("Pictures/a.jpg"), &a);
        write(&d.join("Pictures/a (1).jpg"), &a);
        // Same name elsewhere, made later (creation times are whole seconds): in doubt.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        write(&d.join("Projects/survey/a.jpg"), &a);
        let snap = scan(&d);
        let r = find(&snap, None, None, &Prefs::default());
        let g = &r.groups[0];
        let action = |suffix: &str| {
            g.copies
                .iter()
                .find(|c| c.path.ends_with(suffix))
                .unwrap()
                .action
        };
        assert_eq!(g.copies[0].action, None);
        assert_eq!(action("/Pictures/a (1).jpg"), Some(Action::Trash));
        let in_doubt = if crate::platform::can_clone(&d) {
            Action::StoreOnce
        } else {
            Action::Review
        };
        assert!(
            g.copies[0].path.ends_with("/Pictures/a.jpg"),
            "{:?}",
            g.copies
        );
        assert_eq!(action("/Projects/survey/a.jpg"), Some(in_doubt));

        // Preferring the newest copy flips the choice between the two plain names.
        let newest = find(&snap, None, None, &newest());
        let keeper = &newest.groups[0].copies[0].path;
        if snap.large_files.iter().all(|f| f.created > 0) {
            assert!(keeper.ends_with("/Projects/survey/a.jpg"), "{keeper}");
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn downloads_and_marked_names() {
        let d = dir("downloads");
        // The scan root stands in for a home folder: put a Downloads inside a
        // fake <home_base>/<user> so the path test applies.
        let a = content(8, 2 << 20);
        write(&d.join("Documents/report.pdf"), &a);
        write(&d.join("Downloads/report.pdf"), &a);
        let b = content(9, 2 << 20);
        write(&d.join("Movies/clip2.mp4"), &b);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        // Newer, but named as a copy of the other: never the keeper.
        write(&d.join("Movies/clip2-1.mp4"), &b);
        let snap = scan(&d);
        let r = find(&snap, None, None, &newest());
        let clip = r
            .groups
            .iter()
            .find(|g| g.copies[0].path.contains("clip"))
            .unwrap();
        assert!(
            clip.copies[0].path.ends_with("/clip2.mp4"),
            "{:?}",
            clip.copies
        );
        assert_eq!(clip.copies[1].action, Some(Action::Trash));
        std::fs::remove_dir_all(&d).unwrap();

        assert!(in_downloads("/Users/v/Downloads/a.pdf", "/Users"));
        assert!(in_downloads("/Users/v/Downloads/sub/a.pdf", "/Users"));
        assert!(!in_downloads(
            "/Users/v/Documents/Downloads/a.pdf",
            "/Users"
        ));
        assert!(!in_downloads("/Users/v/Downloads", "/Users"));
        assert!(!in_downloads("/srv/Downloads/a.pdf", "/home"));
    }

    #[test]
    fn downloads_copy_is_trash() {
        let mk = |path: &str| Live {
            compressed: false,
            file: LargeFile {
                path: path.into(),
                size: 10,
                allocated: 4096,
                mtime: 1,
                created: 1,
                dev: 1,
                ino: path.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
                    (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
                }),
                nlink: 1,
            },
            real: PathBuf::from(path),
            private: Some(4096),
            can_clone: true,
        };
        let g = build_group(
            "h".into(),
            vec![
                mk("/Users/v/Downloads/Photos-001 (5)/IMG_1.MOV"),
                mk("/Users/v/Documents/FLC/IMG_1.MOV"),
                mk("/Users/v/Development/site/web/IMG_1.MOV"),
            ],
            &Ctx {
                prefs: &Prefs::default(),
                home_base: "/Users",
                synced: &[],
                refs: None,
            },
            &|_| false,
        );
        assert_eq!(g.copies[0].path, "/Users/v/Documents/FLC/IMG_1.MOV");
        let action = |p: &str| g.copies.iter().find(|c| c.path == p).unwrap().action;
        assert_eq!(
            action("/Users/v/Downloads/Photos-001 (5)/IMG_1.MOV"),
            Some(Action::Trash)
        );
        assert_eq!(
            action("/Users/v/Development/site/web/IMG_1.MOV"),
            Some(Action::StoreOnce)
        );

        // Both in Downloads: nothing says which is the stray.
        let g = build_group(
            "h".into(),
            vec![
                mk("/Users/v/Downloads/a/x.MOV"),
                mk("/Users/v/Downloads/b/x.MOV"),
            ],
            &Ctx {
                prefs: &Prefs::default(),
                home_base: "/Users",
                synced: &[],
                refs: None,
            },
            &|_| false,
        );
        assert_eq!(g.copies[1].action, Some(Action::StoreOnce));
    }

    #[test]
    fn keeper_prefers_shared_storage() {
        // A1 and A2 are hard links of one file; B is an older independent copy.
        // Keeping B would free nothing (A1, A2 are each other's storage);
        // keeping A1 frees B.
        let mk = |path: &str, ino: u64, nlink: u64, created: i64| Live {
            compressed: false,
            file: LargeFile {
                path: path.into(),
                size: 10,
                allocated: 4096,
                mtime: created,
                created,
                dev: 1,
                ino,
                nlink,
            },
            real: PathBuf::from(path),
            private: Some(4096),
            can_clone: true,
        };
        let g = build_group(
            "h".into(),
            vec![
                mk("/Users/v/A1/x", 7, 2, 200),
                mk("/Users/v/A2/x", 7, 2, 200),
                mk("/Users/v/B/x", 8, 1, 100),
            ],
            &Ctx {
                prefs: &Prefs::default(),
                home_base: "/Users",
                synced: &[],
                refs: None,
            },
            &|_| false,
        );
        assert_ne!(g.copies[0].path, "/Users/v/B/x", "{:?}", g.copies);
        assert_eq!(g.reclaimable, 4096);
    }

    #[test]
    fn service_homes_are_not_collected() {
        let p = Protection::new(&LINUX, vec!["/var/lib/postgresql".into(), "/home/v".into()]);
        assert!(!collect_in(
            false,
            "/var/lib",
            "postgresql",
            "/var/lib/postgresql",
            &p
        ));
        assert!(collect_in(false, "/home", "v", "/home/v", &p));
        assert!(collect_in(false, "/home", "w", "/home/w", &p));
    }

    #[test]
    fn inside_handles_root() {
        assert!(inside("/Users/v/A", "/"));
        assert!(inside("/Users/v/A", "/Users"));
        assert!(inside("/Users/v/A", "/Users/"));
        assert!(!inside("/Users", "/Users"));
        assert!(!inside("/Usersx/a", "/Users"));
        assert!(!inside("/", "/"));
    }

    #[test]
    fn stray_copies_rank_last() {
        assert!(copy_penalty("/Users/v/Downloads/a.jpg") > copy_penalty("/Users/v/Pictures/a.jpg"));
        assert!(copy_penalty("/Users/v/Pictures/a (2).jpg") > 0);
        assert!(copy_penalty("/Users/v/Pictures/M2U00014(1).MPG") > 0);
        assert_eq!(copy_penalty("/Users/v/Pictures/(2).jpg"), 0);
        assert_eq!(copy_penalty("/Users/v/Pictures/scan (2024).jpg"), 0);
        assert!(copy_penalty("/Users/v/Pictures/a copy.jpg") > 0);
        assert!(copy_penalty("/Users/v/Backup/a.jpg") > 0);
        assert_eq!(copy_penalty("/Users/v/Pictures/Holiday (Rome).jpg"), 0);
        assert_eq!(copy_penalty("/Users/v/Pictures/golden.jpg"), 0);
    }
}
