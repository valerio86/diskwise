//! Signs that something may refer to a copy by its path, so moving it to the
//! Trash could break that thing (while "store once" wouldn't: the path keeps
//! working). Two cheap signs, not a full search:
//! - a link in the scan points at the copy (or a folder around it, or into it);
//! - a catalog or project file that refers to media by path (a Lightroom
//!   catalog, a Premiere project, a LaTeX document…) sits in a folder above
//!   it, and the copy is a kind of file that catalog can refer to (a Lightroom
//!   catalog refers to photos and videos, never to a .zip or a .pdf: before
//!   this, its own backups next to it were flagged).

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};

use super::inside;
use crate::actions::Protection;
use crate::model::Snapshot;

/// File extensions of things that refer to other files by path, what to call
/// them, how many folders up from a copy they count (1 = the copy's own
/// folder), and what kinds of file they can refer to. Media catalogs and
/// projects cover a tree of footage; LaTeX and Xcode refer to files right
/// around them. The kinds are generous: leaving one out only drops a guess.
const PROJECTS: &[(&str, &str, usize, &[&[&str]])] = &[
    ("lrcat", "Lightroom catalog", 4, &[PHOTO, VIDEO, SIDECAR]),
    (
        "cocatalog",
        "Capture One catalog",
        4,
        &[PHOTO, VIDEO, SIDECAR],
    ),
    (
        "cosessiondb",
        "Capture One session",
        4,
        &[PHOTO, VIDEO, SIDECAR],
    ),
    (
        "prproj",
        "Premiere Pro project",
        3,
        &[VIDEO, AUDIO, PHOTO, DESIGN],
    ),
    (
        "aep",
        "After Effects project",
        3,
        &[VIDEO, AUDIO, PHOTO, DESIGN],
    ),
    (
        "fcpbundle",
        "Final Cut Pro library",
        3,
        &[VIDEO, AUDIO, PHOTO],
    ),
    ("drp", "DaVinci Resolve project", 3, &[VIDEO, AUDIO, PHOTO]),
    ("kdenlive", "Kdenlive project", 3, &[VIDEO, AUDIO, PHOTO]),
    ("indd", "InDesign document", 3, &[PHOTO, DESIGN, DOC, FONT]),
    (
        "blend",
        "Blender file",
        2,
        &[PHOTO, VIDEO, AUDIO, MODEL, BLEND],
    ),
    ("tex", "LaTeX document", 2, &[PHOTO, DOC, TEX]),
    // A project's files can be anything.
    ("xcodeproj", "Xcode project", 2, ANY),
];

const PHOTO: &[&str] = &[
    "jpg", "jpeg", "jpe", "png", "gif", "tif", "tiff", "heic", "heif", "webp", "bmp", "psd", "psb",
    "dng", "raw", "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "raf", "orf", "rw2",
    "pef", "srw", "x3f", "3fr", "fff", "iiq", "mos", "erf", "mef", "kdc", "dcr", "rwl", "gpr",
    "avif", "jxl", "exr", "hdr", "svg", "eps", "ai",
];
const VIDEO: &[&str] = &[
    "mov", "mp4", "m4v", "avi", "mts", "m2ts", "mxf", "mkv", "3gp", "mpg", "mpeg", "wmv", "webm",
    "r3d", "braw", "insv", "lrv",
];
const AUDIO: &[&str] = &[
    "wav", "aif", "aiff", "mp3", "m4a", "aac", "flac", "ogg", "caf", "opus",
];
const SIDECAR: &[&str] = &["xmp", "thm", "cos", "comask", "cof"];
const DESIGN: &[&str] = &["ai", "eps", "svg", "pdf", "psd", "mogrt"];
const DOC: &[&str] = &["pdf", "eps", "ps", "txt", "csv", "rtf", "doc", "docx", "md"];
const FONT: &[&str] = &["otf", "ttf", "ttc", "woff", "woff2"];
const TEX: &[&str] = &["tex", "bib", "sty", "cls", "bst", "dat", "tikz", "pgf"];
const MODEL: &[&str] = &[
    "obj", "fbx", "abc", "glb", "gltf", "usd", "usdz", "stl", "ply", "hdr",
];
const BLEND: &[&str] = &["blend", "blend1", "vdb", "ies", "osl"];
/// No list: anything may be referred to.
const ANY: &[&[&str]] = &[];

type Project = (
    String,
    &'static str,
    usize,
    &'static [&'static [&'static str]],
);

/// Whether a catalog that refers to `kinds` could refer to the file at
/// `path`. A file without an extension might be anything, so it could.
fn could_refer(kinds: &[&[&str]], path: &str) -> bool {
    if kinds.is_empty() {
        return true;
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return true;
    };
    if stem.is_empty() {
        return true;
    }
    kinds
        .iter()
        .any(|k| k.iter().any(|e| e.eq_ignore_ascii_case(ext)))
}

pub(crate) struct RefIndex {
    /// Resolved link target → where one such link is (display paths).
    targets: BTreeMap<String, String>,
    /// Folder → the project file found directly in it, if any.
    seen: RefCell<HashMap<String, Vec<Project>>>,
    snap_root: String,
    real_root: String,
}

impl RefIndex {
    pub(crate) fn new(snap: &Snapshot, protection: &Protection) -> Self {
        let root = snap.display_root();
        let mut targets = BTreeMap::new();
        for l in &snap.links {
            let dir = Path::new(&l.path)
                .parent()
                .and_then(|p| p.to_str())
                .unwrap_or("/");
            let target = resolve(dir, &l.target, snap);
            if !says_nothing(&l.path, &target, &root, protection) {
                targets.entry(target).or_insert_with(|| l.path.clone());
            }
        }
        RefIndex {
            targets,
            seen: RefCell::new(HashMap::new()),
            snap_root: root,
            real_root: snap.root.clone(),
        }
    }

    /// Why something may refer to `path` (a copy about to be acted on), if anything.
    /// `file`: whether `path` is a file (then only catalogs that can refer to
    /// its kind count) or a folder (which may hold anything).
    pub(crate) fn reason(&self, path: &str, file: bool, protection: &Protection) -> Option<String> {
        // A link to the copy, to a folder it's in, or to something inside it.
        let around = std::iter::once(path)
            .chain(
                Path::new(path)
                    .ancestors()
                    .skip(1)
                    .filter_map(|a| a.to_str()),
            )
            .find_map(|p| self.targets.get(p));
        let into = self
            .targets
            .range(format!("{path}/")..)
            .next()
            .filter(|(t, _)| inside(t, path))
            .map(|(_, l)| l);
        if let Some(link) = around.or(into) {
            return Some(format!("A link at {link} points here."));
        }
        let mut dir = Path::new(path).parent();
        let mut level = 1;
        while let Some(d) = dir.and_then(|d| d.to_str()) {
            let in_scan = d == self.snap_root || inside(d, &self.snap_root);
            if !in_scan || protection.is_home(d) {
                break;
            }
            // Any project there that reaches this far and can refer to this
            // kind of file (a folder may hold anything).
            if !dumping_ground(d, protection)
                && let Some((name, what, ..)) =
                    self.projects_in(d)
                        .into_iter()
                        .find(|(_, _, reach, kinds)| {
                            level <= *reach && (!file || could_refer(kinds, path))
                        })
            {
                return Some(format!(
                    "A {what} ({name}) in {d} may refer to this copy by its path."
                ));
            }
            if d == self.snap_root {
                break;
            }
            dir = Path::new(d).parent();
            level += 1;
        }
        None
    }

    /// The project files directly in folder `dir` (display path).
    fn projects_in(&self, dir: &str) -> Vec<Project> {
        if let Some(found) = self.seen.borrow().get(dir) {
            return found.clone();
        }
        let rel = dir
            .strip_prefix(&self.snap_root)
            .unwrap_or(dir)
            .trim_start_matches('/');
        let real = Path::new(&self.real_root).join(rel);
        let mut found: Vec<Project> = std::fs::read_dir(real)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let (_, ext) = name.rsplit_once('.')?;
                PROJECTS
                    .iter()
                    .find(|(x, ..)| x.eq_ignore_ascii_case(ext))
                    .map(|(_, what, reach, kinds)| (name.clone(), *what, *reach, *kinds))
            })
            .collect();
        // The same answer whatever order the folder lists in.
        found.sort_by(|a, b| a.0.cmp(&b.0));
        self.seen
            .borrow_mut()
            .insert(dir.to_string(), found.clone());
        found
    }
}

/// Links that say nothing about any particular copy:
/// - inside a home's Library (apps' plumbing: sandbox containers link to
///   ~/Downloads, ~/Pictures… wholesale);
/// - to something broad: `/`, a volume root, the folder of home folders, a
///   home or one of its top-level folders, or the scan root or anything above
///   it (a Wine prefix links `z:` to `/`).
fn says_nothing(link: &str, target: &str, root: &str, protection: &Protection) -> bool {
    let parent_is_home = |p: &Path| {
        p.parent()
            .and_then(|x| x.to_str())
            .is_some_and(|x| protection.is_home(x))
    };
    let in_library = Path::new(link)
        .ancestors()
        .any(|a| a.file_name().is_some_and(|n| n == "Library") && parent_is_home(a));
    let depth = target.split('/').filter(|c| !c.is_empty()).count();
    let broad = depth <= 1
        || (target.starts_with("/Volumes/") && depth <= 2)
        || protection.contains_homes(target)
        || protection.is_home(target)
        || parent_is_home(Path::new(target))
        || target == root
        || inside(root, target);
    in_library || broad
}

/// Loose files directly in ~/Downloads or ~/Desktop don't anchor their
/// neighbours (a project unzipped into its own folder there does).
fn dumping_ground(dir: &str, protection: &Protection) -> bool {
    matches!(
        Path::new(dir).file_name().and_then(|n| n.to_str()),
        Some("Downloads" | "Desktop")
    ) && Path::new(dir)
        .parent()
        .and_then(|p| p.to_str())
        .is_some_and(|p| protection.is_home(p))
}

/// Where a link in folder `dir` (display path) pointing at `target` leads, as a
/// display path, with `.` and `..` worked out (without touching the disk).
fn resolve(dir: &str, target: &str, snap: &Snapshot) -> String {
    let joined: PathBuf = if target.starts_with('/') {
        PathBuf::from(snap.platform().display_path(target))
    } else {
        Path::new(dir).join(target)
    };
    let mut out = PathBuf::from("/");
    for c in joined.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(n) => out.push(n),
            _ => {}
        }
    }
    out.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::CURRENT;

    #[test]
    fn links_and_projects() {
        let d = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(format!("refs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("site/web")).unwrap();
        std::fs::create_dir_all(d.join("media")).unwrap();
        std::fs::create_dir_all(d.join("Pictures/2024")).unwrap();
        std::fs::create_dir_all(d.join("wine/dosdevices")).unwrap();
        std::fs::write(d.join("media/a.mp4"), b"x").unwrap();
        std::fs::write(d.join("Pictures/Catalog.lrcat"), b"x").unwrap();
        std::fs::write(d.join("Pictures/2024/b.jpg"), b"x").unwrap();
        // A small folder: folded into "(smaller items)" with default settings,
        // but its link is still seen.
        std::os::unix::fs::symlink("../../media", d.join("site/web/media")).unwrap();
        // Says nothing about any copy.
        std::os::unix::fs::symlink("/", d.join("wine/dosdevices/z:")).unwrap();
        let d = std::fs::canonicalize(&d).unwrap();
        let snap = crate::snapshot(&d, crate::ScanOptions::default(), false).unwrap();
        let p = Protection::for_platform(CURRENT);
        let refs = RefIndex::new(&snap, &p);
        let at = |s: &str| d.join(s).display().to_string();
        let why = refs.reason(&at("media/a.mp4"), true, &p).unwrap();
        assert!(why.contains("site/web/media"), "{why}");
        let why = refs.reason(&at("Pictures/2024/b.jpg"), true, &p).unwrap();
        assert!(why.contains("Lightroom catalog"), "{why}");
        assert!(
            refs.reason(&at("site/other.txt"), true, &p).is_none(),
            "the link to / says nothing"
        );
        // LaTeX only counts close by.
        std::fs::create_dir_all(d.join("Docs/a/b/c")).unwrap();
        std::fs::write(d.join("Docs/paper.tex"), b"x").unwrap();
        let refs = RefIndex::new(&snap, &p);
        assert!(refs.reason(&at("Docs/fig.png"), true, &p).is_some());
        assert!(refs.reason(&at("Docs/a/b/c/lib.so"), true, &p).is_none());
        // A catalog only refers to the kinds of file it manages: not to its
        // own backups, installers or documents next to it.
        assert!(
            refs.reason(&at("Pictures/Catalog-2025.zip"), true, &p)
                .is_none()
        );
        assert!(
            refs.reason(&at("Pictures/2024/notes.pdf"), true, &p)
                .is_none()
        );
        assert!(refs.reason(&at("Pictures/2024/b.CR3"), true, &p).is_some());
        assert!(refs.reason(&at("Pictures/2024/README"), true, &p).is_some());
        // Every project in a folder counts, not just the first.
        std::fs::write(d.join("Pictures/edit.prproj"), b"x").unwrap();
        let refs = RefIndex::new(&snap, &p);
        let why = refs
            .reason(&at("Pictures/2024/music.wav"), true, &p)
            .unwrap();
        assert!(why.contains("Premiere"), "{why}");
        assert!(could_refer(&[PHOTO, BLEND], "/x/lib.blend"));
        // A folder may hold anything.
        assert!(refs.reason(&at("Pictures/2024"), false, &p).is_some());

        // A catalog right in the scanned folder counts too.
        let pics =
            crate::snapshot(&d.join("Pictures"), crate::ScanOptions::default(), false).unwrap();
        let refs = RefIndex::new(&pics, &p);
        assert!(refs.reason(&at("Pictures/2024/b.jpg"), true, &p).is_some());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
