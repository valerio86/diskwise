use std::collections::{HashMap, HashSet};
use std::fs::{self, Metadata};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use rayon::prelude::*;

use crate::actions::Protection;
use crate::dupes;
use crate::model::{ErrorSummary, LargeFile, LinkInfo, Node, NodeKind};

const MAX_ERROR_SAMPLES: usize = 50;
/// Files this big or bigger are checked for clones (APFS). From 64 KiB they
/// hold almost all the space clones share: in an app bundle cloned hundreds
/// of times (Chrome's in /private/var/folders) files of 64 KiB-1 MB are a
/// fifth of the files but 97% of the bytes under 1 MB, and the scan takes
/// no measurably longer. Checking every file adds seconds for ~1% more.
pub(crate) const CLONE_MIN: u64 = 64 << 10;
/// Most unreadable folders noted by path (growth comparisons use them).
const MAX_UNREADABLE: usize = 20_000;

#[derive(Debug, Clone)]
pub struct ScanOptions {
    /// Children smaller than this are folded into a single "rest" node.
    pub min_node_size: u64,
    /// Don't descend into other mounted filesystems.
    pub one_filesystem: bool,
    /// Live counters for a progress display (updated while scanning).
    pub progress: Option<Arc<ScanProgress>>,
    /// Note files at least this big as possible duplicates (`None`: don't).
    pub large_file_min: Option<u64>,
}

impl Default for ScanOptions {
    fn default() -> Self {
        ScanOptions {
            min_node_size: 10 * 1024 * 1024,
            one_filesystem: true,
            progress: None,
            large_file_min: Some(dupes::DEFAULT_MIN_SIZE),
        }
    }
}

/// Counters a UI can read from another thread while a scan runs.
#[derive(Debug, Default)]
pub struct ScanProgress {
    pub files: AtomicU64,
    pub dirs: AtomicU64,
    pub bytes: AtomicU64,
}

struct Ctx {
    opts: ScanOptions,
    root_dev: u64,
    /// (dev, ino) of multiply-linked files already counted.
    seen_links: Mutex<HashSet<(u64, u64)>>,
    error_count: AtomicU64,
    error_samples: Mutex<Vec<String>>,
    /// Display paths of what couldn't be read.
    unreadable: Mutex<Vec<String>>,
    /// The volume can hold clones (APFS): big files are checked for them.
    clones: bool,
    /// Files sharing blocks with a clone: clone id → (display path, bytes
    /// shared), counted once after the scan.
    shared: Mutex<HashMap<u64, Vec<(String, u64)>>>,
    skipped_mounts: Mutex<Vec<String>>,
    protection: Protection,
    large_files: Mutex<Vec<LargeFile>>,
    synced_roots: Mutex<Vec<String>>,
    links: Mutex<Vec<LinkInfo>>,
}

/// What one scan found.
pub struct ScanOutput {
    pub tree: Node,
    pub errors: ErrorSummary,
    /// Mount points of other filesystems that were not entered.
    pub skipped_mounts: Vec<String>,
    /// Possible duplicates (see `Snapshot::large_files`), sorted by path.
    pub large_files: Vec<LargeFile>,
    /// Folders with a sync service's marker file (see `Snapshot::synced_roots`).
    pub synced_roots: Vec<String>,
    /// Links in people's own folders (see `Snapshot::links`).
    pub links: Vec<LinkInfo>,
}

impl Ctx {
    /// Note that `display` (a folder, or an entry whose kind is unknown)
    /// couldn't be read, so a later scan that can read it doesn't take what's
    /// inside for growth.
    fn record_unreadable(&self, display: String) {
        let mut u = self.unreadable.lock().unwrap();
        if u.len() < MAX_UNREADABLE {
            u.push(display);
        }
    }

    fn record_error(&self, path: &Path, err: &std::io::Error) {
        self.error_count.fetch_add(1, Ordering::Relaxed);
        let mut samples = self.error_samples.lock().unwrap();
        if samples.len() < MAX_ERROR_SAMPLES {
            samples.push(format!("{}: {}", path.display(), err));
        }
    }

    /// Allocated bytes for a non-directory entry, counting hard links once.
    fn allocated_once(&self, meta: &Metadata) -> u64 {
        let bytes = meta.blocks() * 512;
        if meta.nlink() > 1
            && !self
                .seen_links
                .lock()
                .unwrap()
                .insert((meta.dev(), meta.ino()))
        {
            return 0;
        }
        bytes
    }
}

/// Scan `root` into a size tree, noting unreadable paths and skipped mount points.
pub fn scan(root: &Path, opts: ScanOptions) -> std::io::Result<ScanOutput> {
    // Follow the root if it's a link: `read_dir` does, so the device to stay on is
    // the target's, not the link's.
    let meta = fs::metadata(root)?;
    let ctx = Ctx {
        opts,
        root_dev: meta.dev(),
        seen_links: Mutex::new(HashSet::new()),
        error_count: AtomicU64::new(0),
        error_samples: Mutex::new(Vec::new()),
        unreadable: Mutex::new(Vec::new()),
        clones: crate::platform::can_clone(root),
        shared: Mutex::new(HashMap::new()),
        skipped_mounts: Mutex::new(Vec::new()),
        protection: Protection::for_platform(crate::platform::CURRENT),
        large_files: Mutex::new(Vec::new()),
        synced_roots: Mutex::new(Vec::new()),
        links: Mutex::new(Vec::new()),
    };
    let display = crate::platform::CURRENT.display_path(&root.display().to_string());
    let collect =
        ctx.opts.large_file_min.is_some() && dupes::collect_at_root(&display, &ctx.protection);
    let mut tree = scan_dir(
        root,
        root.display().to_string(),
        &meta,
        &ctx,
        &display,
        collect,
    );
    count_clones_once(
        &mut tree,
        &display,
        std::mem::take(&mut *ctx.shared.lock().unwrap()),
        ctx.opts.min_node_size,
    );
    let errors = ErrorSummary {
        count: ctx.error_count.load(Ordering::Relaxed),
        samples: ctx.error_samples.into_inner().unwrap(),
        unreadable: {
            let mut u = ctx.unreadable.into_inner().unwrap();
            u.sort();
            u
        },
    };
    let mut skipped_mounts = ctx.skipped_mounts.into_inner().unwrap();
    skipped_mounts.sort();
    let mut large_files = ctx.large_files.into_inner().unwrap();
    dupes::keep_size_collisions(&mut large_files);
    let mut synced_roots = ctx.synced_roots.into_inner().unwrap();
    synced_roots.sort();
    Ok(ScanOutput {
        tree,
        errors,
        skipped_mounts,
        large_files,
        synced_roots,
        links: ctx.links.into_inner().unwrap(),
    })
}

/// `display` is the folder's display path; `collect` says whether to note its
/// large files as possible duplicates.
fn scan_dir(
    path: &Path,
    name: String,
    meta: &Metadata,
    ctx: &Ctx,
    display: &str,
    collect: bool,
) -> Node {
    let min = ctx.opts.min_node_size;
    let mut node = Node::new(name, NodeKind::Dir);
    node.allocated = meta.blocks() * 512;
    node.newest_mtime = meta.mtime();

    let entries = match fs::read_dir(path) {
        Ok(e) => e,
        Err(e) => {
            ctx.record_error(path, &e);
            ctx.record_unreadable(display.to_string());
            node.incomplete = true;
            return node;
        }
    };

    let mut rest = Node::new(String::new(), NodeKind::Rest);
    let mut subdirs = Vec::new();

    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                ctx.record_error(path, &e);
                node.incomplete = true;
                continue;
            }
        };
        let child_path = entry.path();
        let child_meta = match fs::symlink_metadata(&child_path) {
            Ok(m) => m,
            Err(e) => {
                ctx.record_error(&child_path, &e);
                ctx.record_unreadable(join(display, &entry.file_name().to_string_lossy()));
                node.incomplete = true;
                continue;
            }
        };
        let child_name = entry.file_name().to_string_lossy().into_owned();
        if dupes::is_sync_marker(&child_name) {
            ctx.synced_roots.lock().unwrap().push(display.to_string());
        }
        // Not valid UTF-8: `child_name` is an approximation, never to act on.
        let lossy = entry.file_name().to_str().is_none();

        if child_meta.is_dir() {
            if ctx.opts.one_filesystem && child_meta.dev() != ctx.root_dev {
                // Mount point of another filesystem: note it rather than skip
                // silently, unless it holds no storage (automount placeholders such
                // as macOS's /home, or virtual filesystems like /proc).
                let holds_data = crate::system::fs_usage(&child_path).is_ok_and(|u| u.capacity > 0);
                if holds_data {
                    ctx.skipped_mounts
                        .lock()
                        .unwrap()
                        .push(child_path.display().to_string());
                }
                continue;
            }
            let child_display = join(display, &child_name);
            let child_collect = collect_ok(ctx, lossy)
                && dupes::collect_in(
                    collect,
                    display,
                    &child_name,
                    &child_display,
                    &ctx.protection,
                );
            subdirs.push((
                child_path,
                child_name,
                child_meta,
                lossy,
                child_display,
                child_collect,
            ));
            continue;
        }

        // Symlinks are never followed. Links to folders are always listed, so it's
        // visible that their contents are counted somewhere else.
        if child_meta.file_type().is_symlink() {
            let mut link = Node::new(child_name, NodeKind::Link);
            link.allocated = child_meta.blocks() * 512;
            link.files = 1;
            link.newest_mtime = child_meta.mtime();
            link.lossy_name = lossy;
            link.target = fs::read_link(&child_path)
                .ok()
                .map(|t| t.display().to_string());
            if collect
                && !lossy
                && let Some(t) = &link.target
            {
                ctx.links.lock().unwrap().push(LinkInfo {
                    path: join(display, &link.name),
                    target: t.clone(),
                });
            }
            let to_dir = fs::metadata(&child_path).is_ok_and(|m| m.is_dir());
            place(&mut node, &mut rest, link, if to_dir { 0 } else { min });
            continue;
        }

        // Regular files, sockets, etc.
        let mut file = Node::new(child_name, NodeKind::File);
        file.allocated = ctx.allocated_once(&child_meta);
        file.logical = if child_meta.is_file() {
            child_meta.len()
        } else {
            0
        };
        file.files = 1;
        // A clone shares its blocks: only the first of a family seen counts
        // them as it goes (the tree is settled after the scan).
        let mut counted = file.allocated;
        if ctx.clones
            && child_meta.is_file()
            && file.allocated >= CLONE_MIN
            && let Some((private, id)) = crate::platform::clone_info(&child_path)
            && private < file.allocated
            && id != 0
        {
            let mut shared = ctx.shared.lock().unwrap();
            let family = shared.entry(id).or_default();
            if !family.is_empty() {
                counted = private;
            }
            family.push((join(display, &file.name), file.allocated - private));
        }
        if let Some(p) = &ctx.opts.progress {
            p.files.fetch_add(1, Ordering::Relaxed);
            p.bytes.fetch_add(counted, Ordering::Relaxed);
        }
        file.newest_mtime = child_meta.mtime();
        file.lossy_name = lossy;
        if collect
            && !lossy
            && child_meta.is_file()
            && ctx
                .opts
                .large_file_min
                .is_some_and(|min| child_meta.len() >= min)
        {
            ctx.large_files.lock().unwrap().push(LargeFile {
                path: join(display, &file.name),
                size: child_meta.len(),
                allocated: child_meta.blocks() * 512,
                mtime: child_meta.mtime(),
                created: birth_time(&child_meta),
                dev: child_meta.dev(),
                ino: child_meta.ino(),
                nlink: child_meta.nlink(),
            });
        }
        place(&mut node, &mut rest, file, min);
    }

    let children: Vec<Node> = subdirs
        .into_par_iter()
        .map(|(p, n, m, lossy, disp, collect)| {
            let mut d = scan_dir(&p, n, &m, ctx, &disp, collect);
            d.lossy_name = lossy;
            d
        })
        .collect();
    for child in children {
        node.dirs += 1 + child.dirs;
        if let Some(p) = &ctx.opts.progress {
            p.dirs.fetch_add(1, Ordering::Relaxed);
        }
        node.incomplete |= child.incomplete;
        place(&mut node, &mut rest, child, min);
    }

    // Only list the leftovers alongside bigger siblings; otherwise the directory total says it all.
    if rest.allocated > 0 && !node.children.is_empty() {
        rest.name = "(smaller items)".to_string();
        node.children.push(rest);
    }
    node.children
        .sort_by_key(|c| std::cmp::Reverse(c.allocated));
    node
}

/// Creation time in Unix seconds, or 0 if the filesystem doesn't record one.
pub(crate) fn birth_time(meta: &Metadata) -> i64 {
    meta.created()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

/// Files under a folder whose name isn't exact can't be acted on, so don't note them.
fn collect_ok(ctx: &Ctx, lossy: bool) -> bool {
    ctx.opts.large_file_min.is_some() && !lossy
}

fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

/// Count what clones share once: in each family of clones seen (same clone
/// id), the first by path keeps the shared bytes, the others only what's
/// their own. By path, not by what the scan met first, so each scan puts the
/// bytes in the same place. A clone whose family is elsewhere counts in full.
fn count_clones_once(
    tree: &mut Node,
    root: &str,
    shared: HashMap<u64, Vec<(String, u64)>>,
    min: u64,
) {
    for (_, mut family) in shared {
        if family.len() < 2 {
            continue;
        }
        family.sort();
        for (path, bytes) in &family[1..] {
            let rel = path.strip_prefix(root).unwrap_or(path);
            let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
            take_back(tree, &parts, *bytes, min);
        }
    }
}

/// Take `bytes` off the item at `parts` below `node` and everything holding
/// it; what falls under `min` is folded into "(smaller items)", as the scan
/// would have.
fn take_back(node: &mut Node, parts: &[&str], bytes: u64, min: u64) {
    node.allocated = node.allocated.saturating_sub(bytes);
    let Some((first, rest)) = parts.split_first() else {
        return;
    };
    let at = node
        .children
        .iter()
        .position(|c| c.name == *first && matches!(c.kind, NodeKind::Dir | NodeKind::File));
    match at {
        Some(i) => {
            take_back(&mut node.children[i], rest, bytes, min);
            if node.children[i].allocated < min {
                let child = node.children.remove(i);
                let mut folded = match node.children.iter().position(|c| c.kind == NodeKind::Rest) {
                    Some(r) => node.children.remove(r),
                    None => Node::new("(smaller items)".to_string(), NodeKind::Rest),
                };
                folded.allocated += child.allocated;
                folded.logical += child.logical;
                folded.files += child.files;
                if child.kind == NodeKind::Dir {
                    folded.dirs += 1 + child.dirs;
                }
                folded.newest_mtime = folded.newest_mtime.max(child.newest_mtime);
                // Leftovers are only listed beside bigger items.
                if !node.children.is_empty() {
                    node.children.push(folded);
                }
            }
        }
        // Folded already: it's in the leftovers.
        None => {
            if let Some(r) = node.children.iter_mut().find(|c| c.kind == NodeKind::Rest) {
                r.allocated = r.allocated.saturating_sub(bytes);
            }
        }
    }
    node.children
        .sort_by_key(|c| std::cmp::Reverse(c.allocated));
}

/// Add `child`'s totals to `parent`, keeping it as a listed child only if it is big enough.
fn place(parent: &mut Node, rest: &mut Node, child: Node, min: u64) {
    parent.allocated += child.allocated;
    parent.logical += child.logical;
    parent.files += child.files;
    parent.newest_mtime = parent.newest_mtime.max(child.newest_mtime);
    if child.allocated >= min {
        parent.children.push(child);
    } else {
        rest.allocated += child.allocated;
        rest.logical += child.logical;
        rest.files += child.files;
        if child.kind == NodeKind::Dir {
            rest.dirs += 1 + child.dirs;
        }
        rest.newest_mtime = rest.newest_mtime.max(child.newest_mtime);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmpdir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("diskwise-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, bytes: usize) {
        let mut f = fs::File::create(path).unwrap();
        f.write_all(&vec![1u8; bytes]).unwrap();
    }

    #[test]
    fn unreadable_folders_are_noted_by_path() {
        use std::os::unix::fs::PermissionsExt;
        // Root reads everything: nothing to test.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let dir = tmpdir("unreadable");
        fs::create_dir_all(dir.join("locked/inner")).unwrap();
        write(&dir.join("locked/inner/a.bin"), 4096);
        fs::set_permissions(dir.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
        let out = scan(&dir, ScanOptions::default());
        fs::set_permissions(dir.join("locked"), fs::Permissions::from_mode(0o755)).unwrap();
        let ScanOutput { tree, errors, .. } = out.unwrap();
        assert!(tree.incomplete);
        assert_eq!(errors.unreadable.len(), 1, "{:?}", errors.unreadable);
        assert!(
            errors.unreadable[0].ends_with("/locked"),
            "{:?}",
            errors.unreadable
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn clones_are_counted_once() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(format!("clones-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("copies")).unwrap();
        if !crate::platform::can_clone(&dir) {
            fs::remove_dir_all(&dir).unwrap();
            return;
        }
        let mb = 1024 * 1024;
        let bytes: Vec<u8> = (0..3 * mb).map(|i| (i * 7 % 251) as u8).collect();
        fs::write(dir.join("a.bin"), &bytes).unwrap();
        crate::platform::clone_file(&dir.join("a.bin"), &dir.join("copies/b.bin")).unwrap();
        crate::platform::clone_file(&dir.join("a.bin"), &dir.join("copies/c.bin")).unwrap();
        fs::write(dir.join("copies/own.bin"), &bytes).unwrap();
        let opts = ScanOptions {
            min_node_size: mb as u64,
            ..Default::default()
        };
        let ScanOutput { tree, .. } = scan(&dir, opts).unwrap();
        let size = |name: &str| {
            tree.children
                .iter()
                .find(|c| c.name == name)
                .map(|c| c.allocated)
        };
        // The first by path keeps what the clones share; the clones fold away.
        assert!(size("a.bin").unwrap() >= 3 * mb as u64);
        let copies = tree.children.iter().find(|c| c.name == "copies").unwrap();
        let names: Vec<&str> = copies
            .children
            .iter()
            .filter(|c| c.kind != NodeKind::Rest)
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(names, ["own.bin"]);
        assert!(tree.allocated < 7 * mb as u64, "{}", tree.allocated);
        assert!(tree.allocated >= 6 * mb as u64, "{}", tree.allocated);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// An app bundle cloned many times (Chrome's code-sign clones) is mostly
    /// files under 1 MB: from 64 KiB they count once too.
    #[test]
    fn clones_of_files_under_1_mb_are_counted_once() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(format!("small-clones-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("app")).unwrap();
        if !crate::platform::can_clone(&dir) {
            fs::remove_dir_all(&dir).unwrap();
            return;
        }
        let kb = 1024;
        // 8 files of 200 KiB = 1.6 MB per copy, cloned 9 times.
        for f in 0..8u32 {
            let bytes: Vec<u8> = (0..200 * kb)
                .map(|i| ((i as u32 * 7 + f) % 251) as u8)
                .collect();
            fs::write(dir.join(format!("app/{f}.bin")), &bytes).unwrap();
        }
        for c in 0..9 {
            let to = dir.join(format!("clone-{c}"));
            fs::create_dir(&to).unwrap();
            for f in 0..8 {
                crate::platform::clone_file(
                    &dir.join(format!("app/{f}.bin")),
                    &to.join(format!("{f}.bin")),
                )
                .unwrap();
            }
        }
        let ScanOutput { tree, .. } = scan(&dir, ScanOptions::default()).unwrap();
        // Counted once: ~1.6 MB, not 10 × 1.6 MB.
        assert!(tree.allocated < 2 * 1024 * kb as u64, "{}", tree.allocated);
        assert!(tree.allocated >= 1600 * kb as u64, "{}", tree.allocated);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn totals_and_folding() {
        let dir = tmpdir("totals");
        fs::create_dir(dir.join("big")).unwrap();
        write(&dir.join("big/a.bin"), 2 * 1024 * 1024);
        write(&dir.join("small.txt"), 100);

        let opts = ScanOptions {
            min_node_size: 1024 * 1024,
            ..Default::default()
        };
        let ScanOutput { tree, errors, .. } = scan(&dir, opts).unwrap();

        assert_eq!(errors.count, 0);
        assert_eq!(tree.files, 2);
        assert_eq!(tree.dirs, 1);
        assert!(tree.logical == 2 * 1024 * 1024 + 100);
        assert_eq!(tree.children[0].name, "big");
        assert_eq!(tree.children[0].children[0].name, "a.bin");
        let rest = tree
            .children
            .iter()
            .find(|c| c.kind == NodeKind::Rest)
            .unwrap();
        assert_eq!(rest.files, 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn links_to_folders_are_listed_and_not_followed() {
        let dir = tmpdir("symlinks");
        fs::create_dir(dir.join("real")).unwrap();
        write(&dir.join("real/big.bin"), 2 * 1024 * 1024);
        std::os::unix::fs::symlink(dir.join("real"), dir.join("shortcut")).unwrap();
        std::os::unix::fs::symlink("big.bin", dir.join("real/file-link")).unwrap();

        let opts = ScanOptions {
            min_node_size: 1024 * 1024,
            ..Default::default()
        };
        let tree = scan(&dir, opts).unwrap().tree;
        let link = tree
            .children
            .iter()
            .find(|c| c.name == "shortcut")
            .expect("dir link listed");
        assert_eq!(link.kind, NodeKind::Link);
        assert_eq!(
            link.target.as_deref(),
            Some(dir.join("real").to_str().unwrap())
        );
        assert!(link.children.is_empty(), "not followed");
        // Counted once (via real/), not again through the link.
        assert!(tree.allocated < 3 * 1024 * 1024);
        // A tiny link to a file is folded like any small file.
        let real = tree.children.iter().find(|c| c.name == "real").unwrap();
        assert!(real.children.iter().all(|c| c.name != "file-link"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn symlinked_root_is_followed() {
        let dir = tmpdir("linkroot");
        fs::create_dir_all(dir.join("target/sub")).unwrap();
        write(&dir.join("target/sub/f"), 2 * 1024 * 1024);
        std::os::unix::fs::symlink(dir.join("target"), dir.join("root-link")).unwrap();
        let out = scan(
            &dir.join("root-link"),
            ScanOptions {
                min_node_size: 0,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(out.skipped_mounts.is_empty());
        assert_eq!(out.tree.children[0].name, "sub");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn non_utf8_names_are_flagged() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tmpdir("lossy");
        let name = std::ffi::OsStr::from_bytes(b"caf\xe9");
        write(&dir.join(name), 2 * 1024 * 1024);
        let tree = scan(
            &dir,
            ScanOptions {
                min_node_size: 0,
                ..Default::default()
            },
        )
        .unwrap()
        .tree;
        let n = tree
            .children
            .iter()
            .find(|c| c.name.starts_with("caf"))
            .unwrap();
        assert!(n.lossy_name);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn hard_links_counted_once() {
        let dir = tmpdir("links");
        write(&dir.join("one"), 1024 * 1024);
        fs::hard_link(dir.join("one"), dir.join("two")).unwrap();

        let tree = scan(&dir, ScanOptions::default()).unwrap().tree;
        let file_alloc: u64 = fs::symlink_metadata(dir.join("one")).unwrap().blocks() * 512;
        let dir_alloc: u64 = fs::symlink_metadata(&dir).unwrap().blocks() * 512;
        assert_eq!(tree.allocated, file_alloc + dir_alloc);
        fs::remove_dir_all(&dir).unwrap();
    }
}
