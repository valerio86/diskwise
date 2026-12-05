//! Duplicate folders: report a copied folder once, at its top, instead of as
//! hundreds of duplicate files inside it.
//!
//! Candidates come from duplicate files: for two identical files, step up both
//! paths together while the names below still match (`A/Comms/x.pdf` and
//! `B/Comms/x.pdf` suggest `A/Comms` ~ `B/Comms`, then `A` ~ `B`). The scan's
//! totals rule most pairs out cheaply; the rest are checked exactly by walking
//! both folders and comparing every entry (names, kinds, sizes, contents).
//! Finder's own clutter (`.DS_Store` and the like) is ignored.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{Action, Copy, Ctx, Live, full_hash, inside, private_size, rank, reclaimable};
use crate::actions::Protection;
use crate::model::{NodeKind, Snapshot};

/// Files that differ between copies of a folder without meaning anything:
/// view settings only. Not AppleDouble `._` files (a resource fork, Finder
/// tags) or a custom folder icon (`Icon\r`): those go with a trashed copy, so
/// they're compared like any other file.
const IGNORED: &[&str] = &[".DS_Store", ".localized", "Thumbs.db", "desktop.ini"];

/// Don't walk folders with more entries than this (a huge tree that only
/// *looks* duplicated isn't worth minutes of hashing).
const MAX_ENTRIES: usize = 200_000;

/// Totals from the scan may differ by Finder clutter; allow this much.
const TOTALS_SLACK: f64 = 0.01;

/// Folders that are mostly the same: a copy that drifted (renamed, added or
/// removed a few files), a partial copy, or two folders that share a lot of
/// files (overlapping selections, e.g. wallpapers picked from the same
/// photos). The first stays as it is; the second can store once the files it
/// shares with the first (preselected where clones work) or, for a partial
/// copy only, go to the Trash.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NearFolders {
    /// Probably the original (by location and name), then the other.
    pub a: String,
    pub b: String,
    pub size_a: u64,
    pub size_b: u64,
    pub files_a: u64,
    pub files_b: u64,
    /// Bytes of files with the same contents on both sides (wherever they are).
    pub same_bytes: u64,
    /// `same_bytes` per thousand of the larger side.
    pub permille: u32,
    /// Files whose contents are only on one side (first few, relative paths).
    pub only_a: Vec<String>,
    pub only_b: Vec<String>,
    pub only_a_count: u64,
    pub only_b_count: u64,
    /// Files with the same contents but a different name or place.
    pub moved: u64,
    /// Everything in `b` is also in `a` (a partial copy), rather than the two
    /// being mostly the same.
    pub contained: bool,
    /// Neither mostly the same nor a partial copy: the two only share a lot
    /// of files (store once or keep, never the Trash).
    #[serde(default)]
    pub overlap: bool,
    /// Files of the second side with the same contents in the first.
    #[serde(default)]
    pub same_files: u64,
    /// `a` (kept) and `b` with its suggested action: "store once" the files
    /// `b` shares with `a` (each becomes a clone of its match), or, for a
    /// partial copy, the Trash. `frees` on `b` is what store once frees.
    pub copies: Vec<Copy>,
    pub reclaimable: u64,
    /// Matched files (first side, second side), for folding them out of the
    /// file groups. Worked out again before acting.
    #[serde(skip)]
    pub(crate) pairs: Vec<Matched>,
}

impl NearFolders {
    /// What kind of pair this is, for a list: "partial copy", "12 files in
    /// both" or "95% the same".
    pub fn short(&self) -> String {
        if self.contained {
            "partial copy".into()
        } else if self.overlap {
            format!("{} files in both", self.same_files)
        } else {
            format!("{}% the same", self.permille / 10)
        }
    }

    /// A heading for the pair's details.
    pub fn title(&self) -> &'static str {
        if self.contained {
            "Partial copy"
        } else if self.overlap {
            "Share a lot of files"
        } else {
            "Mostly the same"
        }
    }
}

/// One file of the second folder and the file of the first with the same contents.
#[derive(Debug, Clone)]
pub(crate) struct Matched {
    pub first: PathBuf,
    pub first_display: String,
    pub second: PathBuf,
    pub second_display: String,
}

/// What `find` found.
pub(super) struct Found {
    pub groups: Vec<FolderGroup>,
    pub kept: Vec<FolderGroup>,
    pub near: Vec<NearFolders>,
    /// Bytes read to compare "mostly the same" folders.
    pub near_read: u64,
}

/// At least this share of bytes must match (per thousand).
const NEAR_PERMILLE: u32 = 900;
/// Not worth reporting below this (bytes of the smaller side).
const NEAR_MIN_SIZE: u64 = 10 << 20;
/// Folders that share at least this many files and bytes are reported even
/// when that's less than half of either ("share a lot of files").
const OVERLAP_MIN_FILES: u64 = 5;
const OVERLAP_MIN_BYTES: u64 = 20 << 20;
/// …and only if storing them once frees at least this much.
const OVERLAP_MIN_FREES: u64 = 1 << 20;
/// Don't hash more than this per pair to compare them.
const NEAR_MAX_HASH: u64 = 4 << 30;
/// Don't hash more than this in all comparisons of one run together.
const NEAR_TOTAL_HASH: u64 = 8 << 30;

/// Hashes worked out while comparing near pairs, shared across pairs (folders
/// nest, so the same files come up again), with what's left of the budget.
struct NearHashes<'c> {
    hashes: HashMap<PathBuf, Option<String>>,
    budget: u64,
    read: u64,
    /// The hash cache across runs (none when comparing right before acting,
    /// which always reads the files again).
    cache: Option<&'c mut super::HashCache>,
}

impl NearHashes<'_> {
    /// The hash of the file at `path` (display path `display`).
    fn get(&mut self, display: &str, path: &Path, size: u64) -> Option<String> {
        if let Some(h) = self.hashes.get(path) {
            return h.clone();
        }
        let meta = std::fs::symlink_metadata(path).ok();
        let stamp = meta.as_ref().map(|m| (m.len(), m.mtime(), m.ino()));
        if let (Some(cache), Some((len, mtime, ino))) = (self.cache.as_deref(), stamp)
            && let Some(h) = cache.get_stamp(display, len, mtime, ino)
        {
            let h = Some(h.to_string());
            self.hashes.insert(path.to_path_buf(), h.clone());
            return h;
        }
        let h = full_hash(path).ok();
        self.read += size;
        self.budget = self.budget.saturating_sub(size);
        if let (Some(cache), Some(h), Some((len, mtime, ino))) =
            (self.cache.as_deref_mut(), &h, stamp)
        {
            cache.insert_stamp(display.to_string(), len, mtime, ino, path, h);
        }
        self.hashes.insert(path.to_path_buf(), h.clone());
        h
    }
}
/// How many differing files to list per side.
const NEAR_LIST: usize = 12;

/// Folders with identical contents.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderGroup {
    /// Logical size of one copy.
    pub size: u64,
    /// Files in one copy.
    pub files: u64,
    /// The suggested folder to keep is first.
    pub copies: Vec<Copy>,
    /// Space freed by deleting every copy but the first.
    pub reclaimable: u64,
}

/// What a walk of one folder found, keyed by path relative to it.
pub(super) enum Entry {
    Dir,
    File { size: u64, real: PathBuf },
    Link(PathBuf),
}

/// Totals of one verified copy.
pub(super) struct Summary {
    files: u64,
    size: u64,
    allocated: u64,
    frees: u64,
}

pub(super) fn find(
    snap: &Snapshot,
    by_hash: &HashMap<String, Vec<Live>>,
    ctx: &Ctx,
    protection: &Protection,
    cache: &mut super::HashCache,
) -> Found {
    let root = snap.display_root();
    let known: HashMap<&str, &str> = by_hash
        .iter()
        .flat_map(|(h, ls)| ls.iter().map(move |l| (l.file.path.as_str(), h.as_str())))
        .collect();

    let mut candidates: HashSet<(String, String)> = HashSet::new();
    for lives in by_hash.values().filter(|ls| ls.len() > 1) {
        for (i, a) in lives.iter().enumerate() {
            for b in &lives[i + 1..] {
                lockstep(
                    &a.file.path,
                    &b.file.path,
                    &root,
                    protection,
                    &mut candidates,
                );
            }
        }
    }

    // A folder whose files were sorted into several folders elsewhere (a
    // download spread over subfolders of a tidy folder): compared with the
    // closest folder that holds a copy of each of them.
    candidates.extend(spread(by_hash, &root, protection));
    // Folders of small files (none of 1 MB or more, so nothing above finds
    // them): leads from file sizes alone, compared like the others.
    let leads = small_file_leads(snap, &root, protection);
    candidates.extend(leads.keys().cloned());

    // Shallowest first, so a copied folder is verified before its subfolders
    // (which then needn't be).
    let mut candidates: Vec<(String, String)> = candidates.into_iter().collect();
    candidates.sort_by_key(|(a, b)| (depth(a).min(depth(b)), a.clone(), b.clone()));

    let mut verified: HashSet<(String, String)> = HashSet::new();
    let mut summaries: HashMap<String, Summary> = HashMap::new();
    let mut pairs: Vec<(String, String)> = Vec::new();
    // Pairs that aren't identical: maybe mostly the same (checked at the end).
    let mut differing: Vec<(String, String)> = Vec::new();
    for (a, b) in candidates {
        if let (Some((pa, na)), Some((pb, nb))) = (a.rsplit_once('/'), b.rsplit_once('/'))
            && na == nb
            && verified.contains(&ordered(pa, pb))
        {
            // Inside two folders already known to be identical.
            verified.insert((a, b));
            continue;
        }
        if !totals_match(snap, &a, &b) {
            differing.push((a, b));
            continue;
        }
        if let Some((sa, sb)) = verify(snap, &a, &b, &known) {
            summaries.insert(a.clone(), sa);
            summaries.insert(b.clone(), sb);
            verified.insert((a.clone(), b.clone()));
            pairs.push((a, b));
        } else {
            differing.push((a, b));
        }
    }

    // Copies of one folder: connected pairs (identity is transitive).
    let mut groups: Vec<Vec<String>> = Vec::new();
    for (a, b) in pairs {
        let ia = groups.iter().position(|g| g.contains(&a));
        let ib = groups.iter().position(|g| g.contains(&b));
        match (ia, ib) {
            (Some(i), Some(j)) if i != j => {
                let merged = groups.remove(i.max(j));
                groups[i.min(j)].extend(merged);
            }
            (Some(_), Some(_)) => {}
            (Some(i), None) => groups[i].push(b),
            (None, Some(j)) => groups[j].push(a),
            (None, None) => groups.push(vec![a, b]),
        }
    }
    groups.sort_by_key(|g| g.iter().map(|p| depth(p)).min());

    let mut extras: Vec<String> = Vec::new();
    let mut kept: Vec<String> = Vec::new();
    let mut kept_out = Vec::new();
    let mut out = Vec::new();
    for members in groups {
        // A folder inside an extra copy found earlier is already covered.
        let members: Vec<String> = members
            .into_iter()
            .filter(|m| !extras.iter().any(|e| m == e || inside(m, e)))
            .collect();
        if members.len() < 2 {
            continue;
        }
        let entries: Vec<(Copy, u64, bool)> = members
            .iter()
            .filter_map(|m| {
                let s = summaries.get(m)?;
                let real = PathBuf::from(snap.real_path(m));
                let meta = std::fs::symlink_metadata(&real).ok()?;
                let copy = Copy {
                    path: m.clone(),
                    allocated: s.allocated,
                    frees: s.frees,
                    mtime: meta.mtime(),
                    created: crate::scan::birth_time(&meta),
                    shared: None,
                    action: None,
                    synced: false,
                    dev: meta.dev(),
                    can_clone: crate::platform::can_clone(&real),
                    reference: None,
                    compressed: false,
                };
                Some((copy, meta.dev(), crate::platform::can_clone(&real)))
            })
            .collect();
        if entries.len() < 2 {
            continue;
        }
        let first = &summaries[&entries[0].0.path];
        let (size, files) = (first.size, first.files);
        // A subfolder of a folder that is being kept is the one to keep here too.
        let keep_first = |p: &str| kept.iter().any(|k| inside(p, k));
        let copies = rank(entries, ctx, &keep_first, false);
        let reclaimable = reclaimable(&copies);
        if reclaimable == 0 {
            if copies[1..].iter().any(|c| c.action == Some(Action::Keep)) {
                // What's inside a folder kept as it is isn't suggested either.
                extras.extend(
                    copies[1..]
                        .iter()
                        .filter(|c| c.action == Some(Action::Keep))
                        .map(|c| c.path.clone()),
                );
                kept_out.push(FolderGroup {
                    size,
                    files,
                    copies,
                    reclaimable,
                });
            }
            continue;
        }
        extras.extend(copies[1..].iter().map(|c| c.path.clone()));
        kept.push(copies[0].path.clone());
        out.push(FolderGroup {
            size,
            files,
            copies,
            reclaimable,
        });
    }
    out.sort_by(|a, b| {
        b.reclaimable
            .cmp(&a.reclaimable)
            .then(a.copies[0].path.cmp(&b.copies[0].path))
    });
    let sizes: Vec<(&str, &str, u64)> = by_hash
        .iter()
        .filter(|(_, ls)| ls.len() > 1)
        .flat_map(|(h, ls)| {
            ls.iter()
                .map(move |l| (l.file.path.as_str(), h.as_str(), l.file.size))
        })
        .collect();
    // (A lead from small files' sizes brings its own estimate.)
    let differing = differing
        .into_iter()
        .map(|(a, b)| {
            let lead = leads.get(&(a.clone(), b.clone())).copied().unwrap_or(0);
            (a, b, lead)
        })
        .collect();
    let (near, near_read) = find_near(snap, differing, &known, &sizes, &extras, cache, ctx);
    Found {
        groups: out,
        kept: kept_out,
        near,
        near_read,
    }
}

/// Of the pairs that aren't identical, those that are mostly the same (or
/// where one is a partial copy of the other), reported once at their top and
/// with each folder in one pair only (its strongest).
fn find_near(
    snap: &Snapshot,
    pairs: Vec<(String, String, u64)>,
    known: &HashMap<&str, &str>,
    dupes: &[(&str, &str, u64)],
    covered: &[String],
    cache: &mut super::HashCache,
    ctx: &Ctx,
) -> (Vec<NearFolders>, u64) {
    let prefs = ctx.prefs;
    let under = |p: &str, f: &str| p == f || inside(p, f);
    // A cheap estimate first, from large files already known to be duplicated:
    // bytes under `a` whose contents also sit under `b`.
    let estimate = |a: &str, b: &str| -> u64 {
        let in_b: HashSet<&str> = dupes
            .iter()
            .filter(|f| under(f.0, b))
            .map(|f| f.1)
            .collect();
        let mut seen = HashSet::new();
        dupes
            .iter()
            .filter(|f| under(f.0, a) && in_b.contains(f.1) && seen.insert(f.0))
            .map(|f| f.2)
            .sum()
    };
    let mut scored: Vec<(usize, u64, String, String)> = pairs
        .into_iter()
        .filter_map(|(a, b, lead)| {
            if covered.iter().any(|c| under(&a, c) || under(&b, c)) {
                return None;
            }
            let (na, nb) = (snap.node(&a)?, snap.node(&b)?);
            if na.kind != NodeKind::Dir
                || nb.kind != NodeKind::Dir
                || na.incomplete
                || nb.incomplete
            {
                return None;
            }
            let lo = na.logical.min(nb.logical);
            if lo < NEAR_MIN_SIZE {
                return None;
            }
            // Worth a full comparison only if at least half of the smaller
            // side (or enough to share a lot of files) is already known to be
            // on both.
            // (A lead from small files' sizes brings its own estimate.)
            let est = estimate(&a, &b).max(lead);
            (est * 2 >= lo || est >= OVERLAP_MIN_BYTES)
                .then(|| (depth(&a).min(depth(&b)), est, a, b))
        })
        .collect();
    // Shallowest first (report the top); at one depth, the strongest first.
    scored.sort_by(|x, y| x.0.cmp(&y.0).then(y.1.cmp(&x.1)).then(x.2.cmp(&y.2)));

    let mut out: Vec<NearFolders> = Vec::new();
    let mut hashes = NearHashes {
        hashes: HashMap::new(),
        budget: NEAR_TOTAL_HASH,
        read: 0,
        cache: Some(cache),
    };
    // Two passes: copies that drifted and partial copies first, then folders
    // that only share a lot of files, among what's left. A broad pair above
    // (two parents sharing a few files) never hides a closer copy below it.
    let mut compared: HashMap<(String, String), Option<NearFolders>> = HashMap::new();
    for overlaps in [false, true] {
        for (_, _, a, b) in &scored {
            // A copy (the side that changes) is in one pair only, with
            // nothing reported above or below it; a kept folder may be what
            // several copies are compared with.
            let near = |x: &str, f: &str| under(x, f) || under(f, x);
            let taken = out.iter().any(|n| near(a, &n.b) || near(b, &n.b));
            // Folders the user keeps as they are (or marked intentional) aren't news.
            if taken || prefs.is_kept(a) || prefs.is_kept(b) {
                continue;
            }
            let key = (a.clone(), b.clone());
            if !compared.contains_key(&key) {
                if hashes.budget == 0 {
                    break;
                }
                let n = compare(snap, a, b, known, &mut hashes);
                compared.insert(key.clone(), n);
            }
            let Some(n) = compared.get(&key).and_then(Option::as_ref) else {
                continue;
            };
            // Now that the copy side is known: it can't be (around) a folder
            // another pair keeps.
            if out.iter().any(|o| near(&n.b, &o.a)) {
                continue;
            }
            let wanted = if overlaps {
                n.overlap
            } else {
                n.permille >= NEAR_PERMILLE || n.contained
            };
            if !wanted {
                continue;
            }
            // Files inside an exact folder copy are dealt with there, on
            // either side: storing once against a copy that is itself being
            // stored once (or trashed) would count the same space twice.
            let mut n = n.clone();
            n.pairs.retain(|m| {
                !covered
                    .iter()
                    .any(|c| inside(&m.second_display, c) || inside(&m.first_display, c))
            });
            if n.pairs.is_empty() {
                continue;
            }
            let n = with_action(snap, n, ctx);
            // Folders that only share files are news only if storing them
            // once frees something worth a row.
            if n.overlap && n.reclaimable < OVERLAP_MIN_FREES {
                continue;
            }
            out.push(n);
        }
    }
    out.sort_by(|x, y| y.same_bytes.cmp(&x.same_bytes).then(x.a.cmp(&y.a)));
    (out, hashes.read)
}

/// Give a near pair its two "copies" and the suggested action for the second:
/// store once its shared files where clones work (nothing is lost, paths
/// stay), else your call (a partial copy can also go to the Trash).
fn with_action(snap: &Snapshot, mut n: NearFolders, ctx: &Ctx) -> NearFolders {
    let (ra, rb) = (
        PathBuf::from(snap.real_path(&n.a)),
        PathBuf::from(snap.real_path(&n.b)),
    );
    let dev = |p: &Path| std::fs::symlink_metadata(p).map(|m| m.dev()).unwrap_or(0);
    let mtime = |p: &Path| std::fs::symlink_metadata(p).map(|m| m.mtime()).unwrap_or(0);
    // What store once would free: the second side's matched files that don't
    // already share storage.
    n.reclaimable = n
        .pairs
        .iter()
        .map(|m| match std::fs::symlink_metadata(&m.second) {
            Ok(meta) if meta.nlink() == 1 => {
                let allocated = meta.blocks() * 512;
                private_size(&m.second).map_or(allocated, |p| p.min(allocated))
            }
            _ => 0,
        })
        .sum();
    let copy = |path: &str, real: &Path, frees: u64| Copy {
        path: path.to_string(),
        allocated: 0,
        frees,
        mtime: mtime(real),
        created: 0,
        shared: None,
        action: None,
        synced: false,
        dev: dev(real),
        can_clone: crate::platform::can_clone(real),
        reference: None,
        compressed: false,
    };
    n.copies = vec![copy(&n.a, &ra, 0), copy(&n.b, &rb, n.reclaimable)];
    let synced = ctx.synced.iter().any(|s| n.b == *s || inside(&n.b, s));
    n.copies[1].synced = synced;
    // Nothing can be freed if neither store once nor the Trash is possible:
    // don't count it.
    if !super::can_store_once(&n.copies[0], &n.copies[1]) && !n.contained {
        n.reclaimable = 0;
        n.copies[1].frees = 0;
    }
    // A download folder whose every file is already in a folder kept
    // elsewhere: the Trash, as for a single file left in Downloads.
    let stray_download = n.contained
        && n.reclaimable > 0
        && super::in_downloads(&n.b, ctx.home_base)
        && !super::in_downloads(&n.a, ctx.home_base);
    n.copies[1].action = Some(if n.reclaimable == 0 && !n.contained {
        Action::Nothing
    } else if synced {
        Action::Review
    } else if stray_download {
        Action::Trash
    } else if super::can_store_once(&n.copies[0], &n.copies[1]) {
        Action::StoreOnce
    } else {
        Action::Review
    });
    n
}

/// Compare two folders again right before acting on them (no cache, no budget).
pub(super) fn compare_now(snap: &Snapshot, a: &str, b: &str) -> Option<NearFolders> {
    let mut hashes = NearHashes {
        hashes: HashMap::new(),
        budget: u64::MAX,
        read: 0,
        cache: None,
    };
    let n = compare(snap, a, b, &HashMap::new(), &mut hashes)?;
    // Keep the caller's orientation (compare may put the other side first).
    Some(if n.a == a { n } else { flip(n) })
}

fn flip(n: NearFolders) -> NearFolders {
    let pairs = n
        .pairs
        .iter()
        .map(|m| Matched {
            first: m.second.clone(),
            first_display: m.second_display.clone(),
            second: m.first.clone(),
            second_display: m.first_display.clone(),
        })
        .collect();
    NearFolders {
        a: n.b,
        b: n.a,
        size_a: n.size_b,
        size_b: n.size_a,
        files_a: n.files_b,
        files_b: n.files_a,
        only_a: n.only_b,
        only_b: n.only_a,
        only_a_count: n.only_b_count,
        only_b_count: n.only_a_count,
        pairs,
        ..n
    }
}

/// Compare two folders by content, wherever files sit inside them.
fn compare(
    snap: &Snapshot,
    a: &str,
    b: &str,
    known: &HashMap<&str, &str>,
    hashes: &mut NearHashes,
) -> Option<NearFolders> {
    let wa = walk(Path::new(&snap.real_path(a)))?;
    let wb = walk(Path::new(&snap.real_path(b)))?;
    // Version-control internals differ between any two checkouts: not counted.
    let vcs = |rel: &str| rel.split('/').any(|c| matches!(c, ".git" | ".svn" | ".hg"));
    let files = |w: &BTreeMap<String, Entry>| -> Vec<(String, u64, PathBuf)> {
        w.iter()
            .filter(|(rel, _)| !vcs(rel))
            .filter_map(|(rel, e)| match e {
                Entry::File { size, real } => Some((rel.clone(), *size, real.clone())),
                _ => None,
            })
            .collect()
    };
    let (fa, fb) = (files(&wa), files(&wb));
    // Only files whose size is on both sides can match: hash just those.
    let sizes_a: HashSet<u64> = fa.iter().map(|f| f.1).collect();
    let sizes_b: HashSet<u64> = fb.iter().map(|f| f.1).collect();
    let to_hash: u64 = fa
        .iter()
        .chain(&fb)
        .filter(|f| sizes_a.contains(&f.1) && sizes_b.contains(&f.1))
        .map(|f| f.1)
        .sum();
    if to_hash > NEAR_MAX_HASH || to_hash > hashes.budget {
        return None;
    }
    let mut key =
        |side: &str, f: &(String, u64, PathBuf), other: &HashSet<u64>| -> Option<(u64, String)> {
            if !other.contains(&f.1) {
                return None;
            }
            let display = format!("{side}/{}", f.0);
            let h = match known.get(display.as_str()) {
                Some(h) => h.to_string(),
                None => hashes.get(&display, &f.2, f.1)?,
            };
            Some((f.1, h))
        };
    let ka: Vec<Option<(u64, String)>> = fa.iter().map(|f| key(a, f, &sizes_b)).collect();
    let kb: Vec<Option<(u64, String)>> = fb.iter().map(|f| key(b, f, &sizes_a)).collect();
    drop(key);
    // Match files: same place and contents first, then same contents anywhere
    // (renamed or moved).
    let rel_b: HashMap<&str, usize> = fb
        .iter()
        .enumerate()
        .map(|(j, f)| (f.0.as_str(), j))
        .collect();
    let mut by_key: HashMap<&(u64, String), Vec<usize>> = HashMap::new();
    for (j, k) in kb.iter().enumerate().rev() {
        if let Some(k) = k {
            by_key.entry(k).or_default().push(j);
        }
    }
    let (mut used_a, mut used_b) = (vec![false; fa.len()], vec![false; fb.len()]);
    let mut matched: Vec<(usize, usize)> = Vec::new();
    for (i, (f, k)) in fa.iter().zip(&ka).enumerate() {
        if let (Some(k), Some(&j)) = (k, rel_b.get(f.0.as_str()))
            && kb[j].as_ref() == Some(k)
        {
            used_a[i] = true;
            used_b[j] = true;
            matched.push((i, j));
        }
    }
    let mut moved = 0;
    for (i, k) in ka.iter().enumerate() {
        let Some(k) = k.as_ref().filter(|_| !used_a[i]) else {
            continue;
        };
        if let Some(q) = by_key.get_mut(k)
            && let Some(j) = std::iter::from_fn(|| q.pop()).find(|&j| !used_b[j])
        {
            used_a[i] = true;
            used_b[j] = true;
            matched.push((i, j));
            moved += 1;
        }
    }
    let unmatched = |files: &[(String, u64, PathBuf)], used: &[bool]| -> (Vec<String>, u64) {
        let names: Vec<&String> = files
            .iter()
            .zip(used)
            .filter(|(_, u)| !**u)
            .map(|(f, _)| &f.0)
            .collect();
        (
            names
                .iter()
                .take(NEAR_LIST)
                .map(|s| s.to_string())
                .collect(),
            names.len() as u64,
        )
    };
    let (only_a, only_a_count) = unmatched(&fa, &used_a);
    let (only_b, only_b_count) = unmatched(&fb, &used_b);
    let same: u64 = matched.iter().map(|&(i, _)| fa[i].1).sum();
    let (size_a, size_b): (u64, u64) = (fa.iter().map(|f| f.1).sum(), fb.iter().map(|f| f.1).sum());
    let permille = (same as u128 * 1000 / size_a.max(size_b).max(1) as u128) as u32;
    // A partial copy: everything on one side is also on the other (and it's
    // big enough to matter). The fuller side goes first.
    let a_in_b = only_a_count == 0 && size_a >= NEAR_MIN_SIZE && size_a < size_b;
    let b_in_a = only_b_count == 0 && size_b >= NEAR_MIN_SIZE && size_b <= size_a;
    // (Nearly identical pairs are "mostly the same", whichever has a file more.)
    let contained = (a_in_b || b_in_a) && permille < NEAR_PERMILLE;
    // Otherwise they may still share a lot: enough files and bytes, or at
    // least half of the smaller side.
    let same_files = matched.len() as u64;
    let smaller = size_a.min(size_b);
    let overlap = !contained
        && permille < NEAR_PERMILLE
        && smaller >= NEAR_MIN_SIZE
        && ((same_files >= OVERLAP_MIN_FILES && same >= OVERLAP_MIN_BYTES) || same * 2 >= smaller);
    // Otherwise the likelier original first.
    let swap = if contained {
        a_in_b && !b_in_a
    } else {
        (super::copy_penalty(b), b) < (super::copy_penalty(a), a)
    };
    let pairs: Vec<Matched> = matched
        .iter()
        .map(|&(i, j)| Matched {
            first: fa[i].2.clone(),
            first_display: format!("{a}/{}", fa[i].0),
            second: fb[j].2.clone(),
            second_display: format!("{b}/{}", fb[j].0),
        })
        .collect();
    let n = NearFolders {
        a: a.to_string(),
        b: b.to_string(),
        size_a,
        size_b,
        files_a: fa.len() as u64,
        files_b: fb.len() as u64,
        same_bytes: same,
        permille,
        only_a,
        only_b,
        only_a_count,
        only_b_count,
        moved,
        contained,
        overlap,
        same_files,
        copies: Vec::new(),
        reclaimable: 0,
        pairs,
    };
    Some(if swap {
        let pairs = matched
            .iter()
            .map(|&(i, j)| Matched {
                first: fb[j].2.clone(),
                first_display: format!("{b}/{}", fb[j].0),
                second: fa[i].2.clone(),
                second_display: format!("{a}/{}", fa[i].0),
            })
            .collect();
        NearFolders {
            a: n.b,
            b: n.a,
            size_a: n.size_b,
            size_b: n.size_a,
            files_a: n.files_b,
            files_b: n.files_a,
            only_a: n.only_b,
            only_b: n.only_a,
            only_a_count: n.only_b_count,
            only_b_count: n.only_a_count,
            pairs,
            ..n
        }
    } else {
        n
    })
}

/// Files at least this big count for small-file leads (smaller ones collide
/// on size by chance too often to say anything).
const LEAD_MIN_FILE: u64 = 50 << 10;
/// A folder needs this many such files to be a lead.
const LEAD_MIN_FILES: usize = 10;
/// Share (per thousand) of a folder's bytes whose sizes must turn up in one
/// other folder.
const LEAD_PERMILLE: u64 = 900;
/// Give up on leads past this many entries (a huge server share): the scan
/// already did the heavy walking, this is a second one.
const LEAD_MAX_ENTRIES: usize = 2_000_000;

/// Pairs (sorted, with the bytes the sizes suggest are shared) of a folder of
/// your own and the deepest folder elsewhere holding files of the same sizes
/// for at least 90% of its bytes. File metadata only: nothing is read. The
/// comparison that follows decides.
fn small_file_leads(
    snap: &Snapshot,
    root: &str,
    protection: &Protection,
) -> HashMap<(String, String), u64> {
    // Folder (display path) → sizes of its files of LEAD_MIN_FILE or more.
    let mut sizes_in: HashMap<String, Vec<u64>> = HashMap::new();
    let mut entries = 0usize;
    let mut stack: Vec<(String, bool)> =
        vec![(root.to_string(), super::collect_at_root(root, protection))];
    while let Some((dir, collects)) = stack.pop() {
        let Ok(read) = std::fs::read_dir(snap.real_path(&dir)) else {
            continue;
        };
        let mut sizes = Vec::new();
        let mut below = Vec::new();
        let mut cache_dir = false;
        for entry in read.flatten() {
            entries += 1;
            if entries > LEAD_MAX_ENTRIES {
                return HashMap::new();
            }
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if name == "CACHEDIR.TAG" {
                // Build output or a cache (cargo's target/, …): skipped.
                cache_dir = true;
                break;
            }
            let Ok(meta) = entry.metadata() else {
                continue; // (doesn't follow links)
            };
            let child = if dir == "/" {
                format!("/{name}")
            } else {
                format!("{dir}/{name}")
            };
            if meta.is_dir() {
                if protection.reason(&child).is_some() && !protection.is_home(&child) {
                    continue;
                }
                let c = super::collect_in(collects, &dir, &name, &child, protection);
                // Folders not collected are still walked when they may hold
                // homes (`/Users`), never otherwise.
                if c || protection.contains_homes(&child) {
                    below.push((child, c));
                }
            } else if collects && meta.is_file() && meta.len() >= LEAD_MIN_FILE {
                sizes.push(meta.len());
            }
        }
        if cache_dir {
            continue;
        }
        stack.extend(below);
        if !sizes.is_empty() {
            sizes_in.insert(dir, sizes);
        }
    }
    let mut holders: HashMap<u64, Vec<&str>> = HashMap::new();
    for (dir, sizes) in &sizes_in {
        for s in sizes {
            holders.entry(*s).or_default().push(dir);
        }
    }
    let mut out = HashMap::new();
    for (dir, sizes) in &sizes_in {
        let total: u64 = sizes.iter().sum();
        if sizes.len() < LEAD_MIN_FILES || total < NEAR_MIN_SIZE {
            continue;
        }
        // Bytes of this folder whose size turns up under each other folder
        // (counted once per folder above a holder).
        let mut found: HashMap<&str, u64> = HashMap::new();
        for s in sizes {
            let mut seen: HashSet<&str> = HashSet::new();
            for h in &holders[s] {
                if *h == dir.as_str() || inside(h, dir) {
                    continue;
                }
                let above = std::iter::successors(Some(*h), |a| a.rsplit_once('/').map(|(d, _)| d))
                    .take_while(|a| !a.is_empty() && (*a == root || inside(a, root)));
                for a in above {
                    if inside(dir, a) {
                        break; // around this folder: no use
                    }
                    if seen.insert(a) {
                        *found.entry(a).or_default() += s;
                    }
                }
            }
        }
        let best = found
            .into_iter()
            .filter(|(a, b)| b * 1000 >= total * LEAD_PERMILLE && !protection.is_home(a))
            .filter(|(a, _)| protection.reason(a).is_none())
            .max_by_key(|(a, b)| (depth(a), *b));
        if let Some((a, bytes)) = best {
            let key = ordered(a, dir);
            let e = out.entry(key).or_insert(0);
            *e = (*e).max(bytes);
        }
    }
    out
}

/// For each folder whose duplicated files have their copies in more than one
/// other folder: the deepest folder that holds a copy of every one of them
/// (not around or inside the folder itself, not a home folder or anything
/// protected), as a pair to compare.
fn spread(
    by_hash: &HashMap<String, Vec<Live>>,
    root: &str,
    protection: &Protection,
) -> Vec<(String, String)> {
    let parent = |p: &str| p.rsplit_once('/').map(|(d, _)| d.to_string());
    // Folder → for each duplicated file in it, the folders its copies are in.
    let mut copies_of: HashMap<String, Vec<Vec<String>>> = HashMap::new();
    for lives in by_hash.values().filter(|ls| ls.len() > 1) {
        for l in lives {
            let Some(dir) = parent(&l.file.path) else {
                continue;
            };
            let others: Vec<String> = lives
                .iter()
                .filter(|o| o.file.path != l.file.path)
                .filter_map(|o| parent(&o.file.path))
                .filter(|d| *d != dir && !inside(d, &dir) && !inside(&dir, d))
                .collect();
            if !others.is_empty() {
                copies_of.entry(dir).or_default().push(others);
            }
        }
    }
    let mut out = Vec::new();
    for (dir, files) in copies_of {
        let partners: HashSet<&String> = files.iter().flatten().collect();
        if files.len() < 2 || partners.len() < 2 {
            continue; // one folder elsewhere: the plain pairs cover it
        }
        // Candidates: every folder above a partner, deepest first.
        let mut above: Vec<&str> = partners
            .iter()
            .flat_map(|p| {
                std::iter::successors(Some(p.as_str()), |a| a.rsplit_once('/').map(|(d, _)| d))
            })
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        above.sort_by_key(|a| std::cmp::Reverse(depth(a)));
        let found = above.into_iter().find(|a| {
            files
                .iter()
                .all(|copies| copies.iter().any(|c| c == a || inside(c, a)))
        });
        if let Some(a) = found
            && a != dir
            && !inside(a, &dir)
            && !inside(&dir, a)
            && inside(a, root)
            && !protection.is_home(a)
            && protection.reason(a).is_none()
            && protection.reason(&dir).is_none()
        {
            out.push(ordered(a, &dir));
        }
    }
    out
}

/// Step up from two identical files, recording each pair of folders whose
/// contents below match by name so far.
fn lockstep(
    a: &str,
    b: &str,
    root: &str,
    protection: &Protection,
    out: &mut HashSet<(String, String)>,
) {
    let (mut a, mut b) = (a, b);
    loop {
        let (Some((da, na)), Some((db, nb))) = (a.rsplit_once('/'), b.rsplit_once('/')) else {
            return;
        };
        if na != nb || da == db || da.is_empty() || db.is_empty() {
            return;
        }
        // One inside the other, outside the scan, or a folder diskwise never acts on.
        if inside(da, db) || inside(db, da) || !inside(da, root) || !inside(db, root) {
            return;
        }
        if protection.reason(da).is_some() || protection.reason(db).is_some() {
            return;
        }
        out.insert(ordered(da, db));
        a = da;
        b = db;
    }
}

fn ordered(a: &str, b: &str) -> (String, String) {
    if a <= b {
        (a.to_string(), b.to_string())
    } else {
        (b.to_string(), a.to_string())
    }
}

fn depth(p: &str) -> usize {
    p.matches('/').count()
}

/// The scan's totals for both folders are close enough to be worth a walk.
/// Folders folded into "(smaller items)" aren't in the tree: too small to report.
fn totals_match(snap: &Snapshot, a: &str, b: &str) -> bool {
    let (Some(na), Some(nb)) = (snap.node(a), snap.node(b)) else {
        return false;
    };
    if na.kind != NodeKind::Dir || nb.kind != NodeKind::Dir || na.incomplete || nb.incomplete {
        return false;
    }
    let close = |x: u64, y: u64| {
        let (lo, hi) = (x.min(y) as f64, x.max(y) as f64);
        hi - lo <= (hi * TOTALS_SLACK).max(64.0 * 1024.0)
    };
    // File counts may differ by a few .DS_Store files.
    let (lo, hi) = (na.files.min(nb.files), na.files.max(nb.files));
    close(na.logical, nb.logical) && hi - lo <= (hi / 100).max(4)
}

/// Compare two folders entry by entry; the totals of each if identical.
pub(super) fn verify(
    snap: &Snapshot,
    a: &str,
    b: &str,
    known: &HashMap<&str, &str>,
) -> Option<(Summary, Summary)> {
    let ra = PathBuf::from(snap.real_path(a));
    let rb = PathBuf::from(snap.real_path(b));
    let ea = walk(&ra)?;
    let eb = walk(&rb)?;
    if ea.len() != eb.len() {
        return None;
    }
    let mut sa = Summary {
        files: 0,
        size: 0,
        allocated: 0,
        frees: 0,
    };
    let mut sb = Summary {
        files: 0,
        size: 0,
        allocated: 0,
        frees: 0,
    };
    for ((rel_a, x), (rel_b, y)) in ea.iter().zip(eb.iter()) {
        if rel_a != rel_b {
            return None;
        }
        match (x, y) {
            (Entry::Dir, Entry::Dir) => {}
            (Entry::Link(t), Entry::Link(u)) if t == u => {}
            (Entry::File { size: s, real: pa }, Entry::File { size: t, real: pb }) if s == t => {
                let hash = |display: String, real: &Path| -> Option<String> {
                    match known.get(display.as_str()) {
                        Some(h) => Some(h.to_string()),
                        None => full_hash(real).ok(),
                    }
                };
                if hash(format!("{a}/{rel_a}"), pa)? != hash(format!("{b}/{rel_b}"), pb)? {
                    return None;
                }
                add(&mut sa, pa, *s)?;
                add(&mut sb, pb, *t)?;
            }
            _ => return None,
        }
    }
    (sa.files > 0).then_some((sa, sb))
}

/// Count one file of a verified copy: what deleting it would free (hard links
/// and clones free nothing, as for single files).
fn add(s: &mut Summary, real: &Path, size: u64) -> Option<()> {
    let meta = std::fs::symlink_metadata(real).ok()?;
    let allocated = meta.blocks() * 512;
    let frees = if meta.nlink() > 1 {
        0
    } else {
        private_size(real).map_or(allocated, |p| p.min(allocated))
    };
    s.files += 1;
    s.size += size;
    s.allocated += allocated;
    s.frees += frees;
    Some(())
}

/// Every entry under `root`, by relative path. `None` if any can't be read or
/// named exactly (then the folders can't be compared or acted on safely).
pub(super) fn walk(root: &Path) -> Option<BTreeMap<String, Entry>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, rel)) = stack.pop() {
        for entry in std::fs::read_dir(&dir).ok()? {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            if IGNORED.contains(&name.as_str()) {
                continue;
            }
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path).ok()?;
            let child = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            let e = if meta.file_type().is_symlink() {
                Entry::Link(std::fs::read_link(&path).ok()?)
            } else if meta.is_dir() {
                stack.push((path, child.clone()));
                Entry::Dir
            } else if meta.is_file() {
                Entry::File {
                    size: meta.len(),
                    real: path,
                }
            } else {
                // Sockets, pipes, devices: not something to compare or delete.
                return None;
            };
            out.insert(child, e);
            if out.len() > MAX_ENTRIES {
                return None;
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::super::{Action, find as find_dupes};
    use super::*;
    use std::io::Write;

    fn dir(tag: &str) -> PathBuf {
        let d = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(format!("folders-{tag}-{}", std::process::id()));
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

    fn content(seed: u8, len: usize) -> Vec<u8> {
        (0..len)
            .map(|i| (i as u8).wrapping_mul(17).wrapping_add(seed))
            .collect()
    }

    /// A small project: big files, small files, a subfolder.
    fn project(at: &Path, small_note: &[u8]) {
        write(&at.join("photos/a.mov"), &content(1, 2 << 20));
        write(&at.join("photos/b.mov"), &content(2, 3 << 20));
        write(&at.join("letters/c.pdf"), &content(3, 2 << 20));
        write(&at.join("letters/note.txt"), small_note);
    }

    fn scan(root: &Path) -> Snapshot {
        let opts = crate::ScanOptions {
            min_node_size: 0,
            ..Default::default()
        };
        crate::snapshot(root, opts, false).unwrap()
    }

    #[test]
    fn copied_folder_is_reported_once_at_the_top() {
        let d = dir("copy");
        project(&d.join("Documents/FLC"), b"hello");
        write(&d.join("Documents/unrelated.txt"), b"only here");
        project(&d.join("Old/FLC"), b"hello");
        // Finder clutter differs and doesn't matter.
        write(&d.join("Old/FLC/.DS_Store"), b"view settings");
        // A loose duplicate elsewhere is still a file-level duplicate.
        write(&d.join("Misc/a.mov"), &content(1, 2 << 20));

        let r = find_dupes(&scan(&d), None, None, &super::super::Prefs::default());
        assert_eq!(r.folders.len(), 1, "{:?}", r.folders);
        let g = &r.folders[0];
        assert_eq!(g.files, 4);
        assert_eq!(g.copies.len(), 2);
        assert!(
            g.copies[0].path.ends_with("/Documents/FLC"),
            "{:?}",
            g.copies
        );
        assert!(g.copies[1].path.ends_with("/Old/FLC"));
        assert!(g.reclaimable >= 7 << 20);
        // Files inside Old/FLC aren't listed again; Misc/a.mov still is,
        // against the kept copy.
        let paths: Vec<&str> = r
            .groups
            .iter()
            .flat_map(|g| g.copies.iter().map(|c| c.path.as_str()))
            .collect();
        assert!(paths.iter().all(|p| !p.contains("/Old/FLC/")), "{paths:?}");
        assert!(paths.iter().any(|p| p.ends_with("/Misc/a.mov")));
        assert!(
            paths
                .iter()
                .any(|p| p.ends_with("/Documents/FLC/photos/a.mov"))
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_small_difference_means_not_identical() {
        let d = dir("differ");
        project(&d.join("A/FLC"), b"hello");
        project(&d.join("B/FLC"), b"hellp");
        let r = find_dupes(&scan(&d), None, None, &super::super::Prefs::default());
        // The top folders differ (note.txt), but their photos subfolders don't.
        let tops: Vec<&str> = r
            .folders
            .iter()
            .map(|g| g.copies[0].path.as_str())
            .collect();
        assert!(tops.iter().all(|p| !p.ends_with("/FLC")), "{tops:?}");
        assert!(tops.iter().any(|p| p.ends_with("/FLC/photos")), "{tops:?}");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn three_copies_and_a_named_copy() {
        let d = dir("three");
        project(&d.join("Documents/FLC"), b"x");
        project(&d.join("Archive/FLC"), b"x");
        project(&d.join("Documents/FLC copy"), b"x");
        let r = find_dupes(&scan(&d), None, None, &super::super::Prefs::default());
        assert_eq!(r.folders.len(), 1, "{:?}", r.folders);
        let g = &r.folders[0];
        assert_eq!(g.copies.len(), 3, "{:?}", g.copies);
        let action = |s: &str| {
            g.copies
                .iter()
                .find(|c| c.path.ends_with(s))
                .unwrap()
                .action
        };
        assert_eq!(action("/Documents/FLC copy"), Some(Action::Trash));
        assert!(
            g.copies[0].path.ends_with("/Documents/FLC")
                || g.copies[0].path.ends_with("/Archive/FLC")
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn lockstep_works_from_the_root() {
        let p = Protection::new(&crate::platform::MACOS, vec!["/Users/v".into()]);
        let mut out = HashSet::new();
        lockstep("/Users/v/A/x/f", "/Users/v/B/x/f", "/", &p, &mut out);
        assert!(
            out.contains(&("/Users/v/A/x".to_string(), "/Users/v/B/x".to_string())),
            "{out:?}"
        );
        assert!(out.contains(&("/Users/v/A".to_string(), "/Users/v/B".to_string())));
        assert_eq!(out.len(), 2, "stops below the home folder: {out:?}");
    }

    #[test]
    fn files_in_a_kept_folder_are_kept() {
        let d = dir("keptfiles");
        // An older loose copy with a better claim by age alone…
        write(&d.join("Misc/a.mov"), &content(1, 2 << 20));
        std::thread::sleep(std::time::Duration::from_millis(1100));
        // …but Documents/FLC is the folder being kept, so its file wins.
        project(&d.join("Documents/FLC"), b"n");
        write(&d.join("Documents/other.txt"), b"only here");
        project(&d.join("Old/FLC"), b"n");
        let r = find_dupes(&scan(&d), None, None, &super::super::Prefs::default());
        assert!(
            r.folders[0].copies[0].path.ends_with("/Documents/FLC"),
            "{:?}",
            r.folders
        );
        let g = r
            .groups
            .iter()
            .find(|g| g.copies.iter().any(|c| c.path.ends_with("/Misc/a.mov")))
            .unwrap();
        assert!(
            g.copies[0].path.ends_with("/Documents/FLC/photos/a.mov"),
            "{:?}",
            g.copies
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_drifted_copy_is_reported_as_mostly_the_same() {
        let d = dir("near");
        // The original, and a copy where a subfolder was renamed and a note added.
        let big = |seed: u8| content(seed, 4 << 20);
        for (base, sub) in [
            ("Documents/FLC", "Poor work"),
            ("Downloads/FLC", "Poor - work"),
        ] {
            write(&d.join(format!("{base}/Photos/{sub}/a.mov")), &big(1));
            write(&d.join(format!("{base}/Photos/{sub}/b.mov")), &big(2));
            write(&d.join(format!("{base}/Comms/c.pdf")), &big(3));
        }
        write(
            &d.join("Downloads/FLC/Comms/extra.txt"),
            b"only in the copy",
        );
        // Something else in each parent, so the parents aren't the top pair.
        write(&d.join("Documents/own.bin"), &big(7));
        write(&d.join("Downloads/own.bin"), &big(8));
        let r = find_dupes(&scan(&d), None, None, &super::super::Prefs::default());
        assert_eq!(r.near_folders.len(), 1, "{:?}", r.near_folders);
        let n = &r.near_folders[0];
        assert!(
            n.a.ends_with("/Documents/FLC") && n.b.ends_with("/Downloads/FLC"),
            "{n:?}"
        );
        assert!(n.permille >= 990, "{}", n.permille);
        assert_eq!(n.only_b, vec!["Comms/extra.txt".to_string()]);
        assert!(n.only_a.is_empty());
        assert_eq!(n.moved, 2, "the two files in the renamed folder");
        assert!(!n.contained);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_partial_copy_is_reported_as_contained() {
        let d = dir("partial");
        let big = |seed: u8| content(seed, 4 << 20);
        for i in 0..5u8 {
            write(&d.join(format!("Documents/P/photo{i}.mov")), &big(10 + i));
        }
        write(&d.join("Documents/P/.git/HEAD"), b"ref: main");
        // Only three of the five, one of them renamed.
        write(&d.join("Downloads/P/photo0.mov"), &big(10));
        write(&d.join("Downloads/P/photo1.mov"), &big(11));
        write(&d.join("Downloads/P/renamed.mov"), &big(12));
        write(&d.join("Downloads/P/.git/HEAD"), b"ref: other");
        write(&d.join("Documents/own.bin"), &big(30));
        write(&d.join("Downloads/own.bin"), &big(31));
        let r = find_dupes(&scan(&d), None, None, &super::super::Prefs::default());
        assert_eq!(r.near_folders.len(), 1, "{:?}", r.near_folders);
        let n = &r.near_folders[0];
        assert!(n.contained);
        assert!(
            n.a.ends_with("/Documents/P") && n.b.ends_with("/Downloads/P"),
            "{n:?}"
        );
        assert_eq!(n.only_b_count, 0, "git internals don't count: {n:?}");
        assert_eq!(n.only_a_count, 2);
        // Its files are acted on through the pair, not listed again as files.
        let listed: Vec<&str> = r
            .groups
            .iter()
            .flat_map(|g| &g.copies)
            .map(|c| c.path.as_str())
            .collect();
        assert!(
            listed.iter().all(|p| !p.contains("/Downloads/P/")),
            "{listed:?}"
        );
        assert_eq!(n.copies.len(), 2);
        assert!(n.reclaimable > 0);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn overlapping_selections_share_a_lot_of_files() {
        let d = dir("overlap");
        let big = |seed: u8| content(seed, 4 << 20);
        // Two wallpaper picks from the same photos: 6 in both, 4 only in each.
        for i in 0..10u8 {
            write(&d.join(format!("Pictures/2017/p{i}.jpg")), &big(40 + i));
        }
        for i in 0..6u8 {
            write(&d.join(format!("Drive/DV trip/p{i}.jpg")), &big(40 + i));
        }
        for i in 0..4u8 {
            write(&d.join(format!("Drive/DV trip/own{i}.jpg")), &big(80 + i));
        }
        // The default scan (files under 10 MiB are folded into their folder).
        let snap = crate::snapshot(&d, crate::ScanOptions::default(), false).unwrap();
        let r = find_dupes(&snap, None, None, &super::super::Prefs::default());
        if !crate::platform::can_clone(&d) {
            // Without clones (ext4 in CI) such a pair can't free anything: it
            // isn't listed, and its files stay listed as files.
            assert!(r.near_folders.is_empty(), "{:?}", r.near_folders);
            assert_eq!(r.groups.len(), 6);
            std::fs::remove_dir_all(&d).unwrap();
            return;
        }
        assert_eq!(r.near_folders.len(), 1, "{:?}", r.near_folders);
        let n = &r.near_folders[0];
        assert!(n.overlap && !n.contained, "{n:?}");
        assert!(n.permille < NEAR_PERMILLE);
        assert_eq!(n.same_files, 6);
        assert_eq!((n.only_a_count, n.only_b_count), (4, 4));
        assert_eq!(n.copies[1].action, Some(Action::StoreOnce));
        assert!(
            !super::super::pair_choices(&n.copies, n.contained).contains(&Action::Trash),
            "neither folder is a full copy: never the Trash"
        );
        // Its files are acted on through the pair, not listed again.
        assert!(r.groups.is_empty(), "{:?}", r.groups);
        assert!(n.reclaimable >= 6 * (4 << 20) && n.reclaimable < 7 * (4 << 20));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_folder_copy_is_not_counted_again_by_a_pair_above_it() {
        let d = dir("twice");
        let big = |seed: u8| content(seed, 4 << 20);
        for i in 0..3u8 {
            write(&d.join(format!("Pictures/2018/p{i}.jpg")), &big(60 + i));
            write(&d.join(format!("Drive/2018/p{i}.jpg")), &big(60 + i));
        }
        // Third copies of two of them elsewhere in Drive.
        write(&d.join("Drive/Austria/p0.jpg"), &big(60));
        write(&d.join("Drive/Austria/p1.jpg"), &big(61));
        let r = find_dupes(&scan(&d), None, None, &super::super::Prefs::default());
        assert_eq!(r.folders.len(), 1, "{:?}", r.folders);
        // Five extra copies at most: the folder's three and Austria's two.
        let most = 5 * ((4 << 20) + (64 << 10));
        assert!(
            r.reclaimable() <= most,
            "{} > {most}: {:?} {:?}",
            r.reclaimable(),
            r.near_folders,
            r.groups
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_download_sorted_into_subfolders_is_a_partial_copy() {
        let d = dir("spread");
        let big = |seed: u8| content(seed, 3 << 20);
        // An export, later sorted into three subfolders of a tidy folder…
        for i in 0..6u8 {
            write(&d.join(format!("Downloads/Export/p{i}.jpg")), &big(100 + i));
            let sub = ["Damage", "Dirt", "Work"][i as usize % 3];
            write(
                &d.join(format!("Documents/Case/Photos/{sub}/p{i}.jpg")),
                &big(100 + i),
            );
        }
        write(&d.join("Documents/Case/Photos/Work/more.jpg"), &big(120));
        // …and a second, smaller copy of part of the same tidy folder.
        for i in 0..4u8 {
            write(&d.join(format!("Downloads/Case/p{i}.jpg")), &big(100 + i));
        }
        write(&d.join("Downloads/Case/own.txt"), b"only here");
        let r = find_dupes(&scan(&d), None, None, &super::super::Prefs::default());
        let pair = |b: &str| r.near_folders.iter().find(|n| n.b.ends_with(b));
        let export = pair("/Downloads/Export").expect("the export as one pair");
        assert!(export.contained, "{export:?}");
        assert!(export.a.ends_with("/Documents/Case/Photos"), "{}", export.a);
        assert_eq!(export.only_b_count, 0);
        if !crate::platform::can_clone(&d) {
            // Without clones (ext4 in CI) the second copy, which only shares
            // files, can't free anything: not listed as a pair.
            std::fs::remove_dir_all(&d).unwrap();
            return;
        }
        // The same kept folder (or one around it) also serves the other copy.
        let other = pair("/Downloads/Case").expect("the second copy too");
        assert!(other.a.contains("/Documents/Case"), "{}", other.a);
        // None of their files are listed again as file groups.
        assert!(
            r.groups
                .iter()
                .flat_map(|g| &g.copies)
                .all(|c| !c.path.contains("/Downloads/")),
            "{:?}",
            r.groups
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_folder_of_small_files_is_found_by_their_sizes() {
        let d = dir("small");
        // Twelve photos under 1 MB (never duplicate candidates themselves),
        // exported to Downloads and also filed with a few more.
        let photo = |i: u8| content(150 + i, 900_000 + i as usize * 1000);
        for i in 0..12u8 {
            write(&d.join(format!("Downloads/Export/p{i}.jpg")), &photo(i));
            write(&d.join(format!("Documents/Case/Comms/p{i}.jpg")), &photo(i));
        }
        for i in 12..15u8 {
            write(&d.join(format!("Documents/Case/Comms/p{i}.jpg")), &photo(i));
        }
        // The same files in build output (a cache-tagged folder): ignored.
        write(
            &d.join("Tool/build/CACHEDIR.TAG"),
            b"Signature: 8a477f597d28d172789f06886806bc55",
        );
        for i in 0..12u8 {
            write(&d.join(format!("Tool/build/out/p{i}.jpg")), &photo(i));
        }
        let r = find_dupes(&scan(&d), None, None, &super::super::Prefs::default());
        assert_eq!(r.near_folders.len(), 1, "{:?}", r.near_folders);
        let n = &r.near_folders[0];
        assert!(n.contained, "{n:?}");
        assert!(
            n.a.ends_with("/Documents/Case/Comms") && n.b.ends_with("/Downloads/Export"),
            "{} {}",
            n.a,
            n.b
        );
        assert_eq!((n.same_files, n.only_b_count), (12, 0));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn walk_ignores_clutter_and_refuses_odd_entries() {
        let d = dir("walk");
        write(&d.join("a/x"), b"1");
        write(&d.join("a/.DS_Store"), b"2");
        write(&d.join("a/._x"), b"3");
        write(&d.join("a/Icon\r"), b"4");
        let w = walk(&d).unwrap();
        assert!(w.contains_key("a") && w.contains_key("a/x"));
        // AppleDouble files and custom icons hold data: compared, not skipped.
        assert!(w.contains_key("a/._x") && w.contains_key("a/Icon\r"));
        assert_eq!(w.len(), 4);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
