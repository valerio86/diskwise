//! diskwise core: scan a disk into a size tree, collect storage facts the walk
//! can't see, and turn both into cleanup suggestions. Supports macOS and Linux.

pub mod access;
pub mod actions;
pub mod cold;
pub mod dupes;
pub mod explain;
pub mod history;
pub mod model;
pub mod overtime;
pub mod platform;
pub mod provenance;
pub mod rules;
pub mod scan;
pub mod schedule;
pub mod settings;
pub mod suggest;
pub mod system;
pub mod versions;
pub mod wording;

use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub use model::{Node, NodeKind, Snapshot};
pub use platform::Platform;
pub use rules::RuleSet;
pub use scan::ScanOptions;
pub use suggest::{Finding, analyze};

/// What a scan walks by default on this platform.
pub const DEFAULT_ROOT: &str = platform::CURRENT.default_root;

/// Run a full scan and, optionally, the system probes.
pub fn snapshot(root: &Path, opts: ScanOptions, with_system: bool) -> std::io::Result<Snapshot> {
    // Rules match absolute paths, and paths are compared as strings throughout,
    // so resolve "." / "Downloads/" / symlinked roots to one canonical form.
    let root = &std::fs::canonicalize(root)?;
    let started = Instant::now();
    let min_node_size = opts.min_node_size;
    let one_filesystem = opts.one_filesystem;
    let scan::ScanOutput {
        tree,
        errors,
        skipped_mounts,
        large_files,
        synced_roots,
        links,
    } = scan::scan(root, opts)?;
    let system = with_system.then(|| system::probe(&root.display().to_string()));
    // Folders synced in ways the walk can't see (iCloud Desktop & Documents).
    let mut synced_roots = synced_roots;
    let display_root = platform::CURRENT.display_path(&root.display().to_string());
    for folder in platform::synced_folders() {
        let d = folder.display().to_string();
        // At or below the scan root, or the root is inside it (scanning
        // ~/Documents/Projects with ~/Documents synced).
        let under = display_root == "/"
            || d == display_root
            || d.starts_with(&format!("{display_root}/"))
            || display_root.starts_with(&format!("{d}/"));
        if under && !synced_roots.contains(&d) {
            synced_roots.push(d);
        }
    }
    // Kernel and in-memory filesystems (/proc, /dev, /run, …) don't count as "not
    // scanned". Everything else does, including network and FUSE mounts.
    let mut skipped_mounts = skipped_mounts;
    if let Some(sys) = &system {
        skipped_mounts.retain(|m| !sys.virtual_mounts.contains(m));
    }
    Ok(Snapshot {
        version: model::SNAPSHOT_VERSION,
        os: platform::CURRENT.os.to_string(),
        root: root.display().to_string(),
        scanned_at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0),
        duration_ms: started.elapsed().as_millis() as u64,
        min_node_size,
        one_filesystem,
        tree,
        errors,
        skipped_mounts,
        system,
        large_files,
        synced_roots,
        links,
    })
}

/// Format a byte count the way Finder does (decimal units).
pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1000.0 && i < UNITS.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

/// Format Unix seconds in local time with a `strftime` pattern (`%Y-%m-%d`).
pub fn local_time(at: i64, fmt: &str) -> String {
    let t = at as libc::time_t;
    // SAFETY: an all-zero `tm` is valid; localtime_r fills it.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let mut buf = [0u8; 64];
    let Ok(fmt) = std::ffi::CString::new(fmt) else {
        return at.to_string();
    };
    // SAFETY: valid pointers; strftime writes at most `buf.len()` bytes and
    // returns how many it wrote (0 if it didn't fit).
    let n = unsafe {
        if libc::localtime_r(&t, &mut tm).is_null() {
            return at.to_string();
        }
        libc::strftime(buf.as_mut_ptr().cast(), buf.len(), fmt.as_ptr(), &tm)
    };
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

/// Parse sizes like `10M`, `500K`, `1G`, `2048` (binary multiples).
pub fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim();
    let (num, mult) = match s.chars().last()?.to_ascii_uppercase() {
        'K' => (&s[..s.len() - 1], 1u64 << 10),
        'M' => (&s[..s.len() - 1], 1 << 20),
        'G' => (&s[..s.len() - 1], 1 << 30),
        _ => (s, 1),
    };
    num.trim()
        .parse::<f64>()
        .ok()
        .map(|v| (v * mult as f64) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_root_is_canonical() {
        // "." must become an absolute path, or no rule (all absolute) can match.
        let snap = snapshot(Path::new("."), ScanOptions::default(), false).unwrap();
        assert!(snap.root.starts_with('/'));
        assert_eq!(Path::new(&snap.root), std::fs::canonicalize(".").unwrap());
        assert!(!snap.root.ends_with("/.") && !snap.root.ends_with("/"));
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_size("10M"), Some(10 << 20));
        assert_eq!(parse_size("1.5k"), Some(1536));
        assert_eq!(parse_size("42"), Some(42));
        assert_eq!(parse_size("x"), None);
        assert_eq!(human_bytes(999), "999 B");
        assert_eq!(human_bytes(153_789_448_192), "153.8 GB");
    }
}
