//! Signs that something may refer to a copy by its path, so moving it to the
//! Trash could break that thing (while "store once" wouldn't: the path keeps
//! working). Two cheap signs, not a full search:
//! - a link in the scan points at the copy (or a folder around it, or into it);
//! - a catalog or project file that refers to media by path (a Lightroom
//!   catalog, a Premiere project, a LaTeX document…) sits in a folder above it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use super::inside;
use crate::actions::Protection;
use crate::model::{Node, NodeKind, Snapshot};

/// File extensions of things that refer to other files by path, what to call
/// them, and how many folders up from a copy they count (1 = the copy's own
/// folder). Media catalogs and projects cover a tree of footage; LaTeX and
/// Xcode refer to files right around them.
const PROJECTS: &[(&str, &str, usize)] = &[
    ("lrcat", "Lightroom catalog", 4),
    ("cocatalog", "Capture One catalog", 4),
    ("cosessiondb", "Capture One session", 4),
    ("prproj", "Premiere Pro project", 3),
    ("aep", "After Effects project", 3),
    ("fcpbundle", "Final Cut Pro library", 3),
    ("drp", "DaVinci Resolve project", 3),
    ("kdenlive", "Kdenlive project", 3),
    ("indd", "InDesign document", 3),
    ("blend", "Blender file", 2),
    ("tex", "LaTeX document", 2),
    ("xcodeproj", "Xcode project", 2),
];

type Project = (String, &'static str, usize);

pub(crate) struct RefIndex {
    /// (where the link is, what it points at), display paths.
    links: Vec<(String, String)>,
    /// Folder → the project file found directly in it, if any.
    seen: RefCell<HashMap<String, Option<Project>>>,
    snap_root: String,
    real_root: String,
}

impl RefIndex {
    pub(crate) fn new(snap: &Snapshot, protection: &Protection) -> Self {
        let mut links = Vec::new();
        let root = snap.display_root();
        collect_links(&snap.tree, &root, snap, &mut links);
        // Not signs of anything referring to a particular copy:
        // - links inside a home's Library: apps' plumbing (sandbox containers
        //   link to ~/Downloads, ~/Pictures… wholesale);
        // - links to a home folder or one of its top-level folders.
        let parent_is_home = |p: &Path| {
            p.parent()
                .and_then(|x| x.to_str())
                .is_some_and(|x| protection.is_home(x))
        };
        links.retain(|(link, target)| {
            let in_library = Path::new(link)
                .ancestors()
                .any(|a| a.file_name().is_some_and(|n| n == "Library") && parent_is_home(a));
            let broad = protection.is_home(target) || parent_is_home(Path::new(target));
            !in_library && !broad
        });
        RefIndex {
            links,
            seen: RefCell::new(HashMap::new()),
            snap_root: root,
            real_root: snap.root.clone(),
        }
    }

    /// Why something may refer to `path` (a copy about to be acted on), if anything.
    pub(crate) fn reason(&self, path: &str, protection: &Protection) -> Option<String> {
        for (link, target) in &self.links {
            if target == path || inside(path, target) || inside(target, path) {
                return Some(format!("A link at {link} points here."));
            }
        }
        let mut dir = Path::new(path).parent();
        let mut level = 1;
        while let Some(d) = dir.and_then(|d| d.to_str()) {
            if d == self.snap_root || protection.is_home(d) || !inside(d, &self.snap_root) {
                break;
            }
            // Loose files in ~/Downloads or ~/Desktop don't anchor their
            // neighbours (a project unzipped into its own folder there does).
            let dumping_ground = matches!(
                Path::new(d).file_name().and_then(|n| n.to_str()),
                Some("Downloads" | "Desktop")
            ) && Path::new(d)
                .parent()
                .and_then(|p| p.to_str())
                .is_some_and(|p| protection.is_home(p));
            if !dumping_ground
                && let Some((file, what, reach)) = self.project_in(d)
                && level <= reach
            {
                return Some(format!(
                    "A {what} ({file}) in {d} may refer to this copy by its path."
                ));
            }
            dir = Path::new(d).parent();
            level += 1;
        }
        None
    }

    /// The first project file directly in folder `dir` (display path).
    fn project_in(&self, dir: &str) -> Option<Project> {
        if let Some(found) = self.seen.borrow().get(dir) {
            return found.clone();
        }
        let rel = dir
            .strip_prefix(&self.snap_root)
            .unwrap_or(dir)
            .trim_start_matches('/');
        let real = Path::new(&self.real_root).join(rel);
        let found = std::fs::read_dir(real).ok().and_then(|entries| {
            entries.flatten().find_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let (_, ext) = name.rsplit_once('.')?;
                PROJECTS
                    .iter()
                    .find(|(x, _, _)| x.eq_ignore_ascii_case(ext))
                    .map(|(_, what, reach)| (name.clone(), *what, *reach))
            })
        });
        self.seen
            .borrow_mut()
            .insert(dir.to_string(), found.clone());
        found
    }
}

fn collect_links(node: &Node, path: &str, snap: &Snapshot, out: &mut Vec<(String, String)>) {
    for c in &node.children {
        if c.kind == NodeKind::Rest {
            continue;
        }
        let child = if path.ends_with('/') {
            format!("{path}{}", c.name)
        } else {
            format!("{path}/{}", c.name)
        };
        if c.kind == NodeKind::Link {
            if let Some(t) = &c.target {
                out.push((child.clone(), resolve(path, t, snap)));
            }
        } else if !c.children.is_empty() {
            collect_links(c, &child, snap, out);
        }
    }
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
    fn links_are_resolved() {
        let d = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(format!("refs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("site/web")).unwrap();
        std::fs::create_dir_all(d.join("media")).unwrap();
        std::fs::create_dir_all(d.join("Pictures/2024")).unwrap();
        std::fs::write(d.join("media/a.mp4"), b"x").unwrap();
        std::fs::write(d.join("Pictures/Catalog.lrcat"), b"x").unwrap();
        std::fs::write(d.join("Pictures/2024/b.jpg"), b"x").unwrap();
        std::os::unix::fs::symlink("../../media", d.join("site/web/media")).unwrap();
        let d = std::fs::canonicalize(&d).unwrap();
        let opts = crate::ScanOptions {
            min_node_size: 0,
            ..Default::default()
        };
        let snap = crate::snapshot(&d, opts, false).unwrap();
        let p = crate::actions::Protection::for_platform(CURRENT);
        let refs = RefIndex::new(&snap, &p);
        let at = |s: &str| d.join(s).display().to_string();
        let why = refs.reason(&at("media/a.mp4"), &p).unwrap();
        assert!(why.contains("site/web/media"), "{why}");
        let why = refs.reason(&at("Pictures/2024/b.jpg"), &p).unwrap();
        assert!(why.contains("Lightroom catalog"), "{why}");
        assert!(refs.reason(&at("site/other.txt"), &p).is_none());
        // LaTeX only counts close by.
        std::fs::create_dir_all(d.join("Docs/a/b/c")).unwrap();
        std::fs::write(d.join("Docs/paper.tex"), b"x").unwrap();
        let refs = RefIndex::new(&snap, &p);
        assert!(refs.reason(&at("Docs/fig.png"), &p).is_some());
        assert!(refs.reason(&at("Docs/a/b/c/lib.so"), &p).is_none());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
