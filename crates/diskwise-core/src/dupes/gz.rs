//! Uncompressed copies of a `.gz`: `scan.tif` whose contents are exactly what
//! `scan.tif.gz` holds, next to it or anywhere else. They join the duplicate
//! groups as one more copy, keyed by the hash of the *decompressed* contents,
//! and the archive is suggested as the one to keep.
//!
//! A name match alone is never enough (a file can share the name and differ):
//! the size gzip records in its last 4 bytes rules most pairs out cheaply,
//! then the archive is decompressed and hashed. Only gzip, and only a single
//! file (`.tar.gz` holds many).

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::model::LargeFile;

/// What `name` (a file name) would be without its `.gz`, if it's a single
/// compressed file.
pub(crate) fn stem(name: &str) -> Option<&str> {
    let lower = name.to_ascii_lowercase();
    if !lower.ends_with(".gz") || lower.ends_with(".tar.gz") {
        return None;
    }
    let s = &name[..name.len() - 3];
    (!s.is_empty() && !s.ends_with('.')).then_some(s)
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Whether one of `a` and `b` is a `.gz` and the other isn't: such a pair is
/// compared through the archive's contents, and can never share storage.
pub fn mixed(a: &str, b: &str) -> bool {
    stem(file_name(a)).is_some() != stem(file_name(b)).is_some()
}

/// Whether `copy` and `keeper` are a file and its `.gz` in the same folder.
pub(crate) fn side_by_side(keeper: &str, copy: &str) -> bool {
    let (Some((kd, kn)), Some((cd, cn))) = (keeper.rsplit_once('/'), copy.rsplit_once('/')) else {
        return false;
    };
    kd == cd && (stem(kn) == Some(cn) || stem(cn) == Some(kn))
}

/// Paths of candidates that are a `.gz` or have one by the same name
/// somewhere among `files`: the scan keeps them whatever their size.
pub(crate) fn paired(files: &[LargeFile]) -> HashSet<String> {
    let names: HashSet<&str> = files.iter().map(|f| file_name(&f.path)).collect();
    let stems: HashSet<&str> = files
        .iter()
        .filter_map(|f| stem(file_name(&f.path)))
        .collect();
    files
        .iter()
        .filter(|f| {
            let name = file_name(&f.path);
            stem(name).is_some_and(|s| names.contains(s)) || stems.contains(name)
        })
        .map(|f| f.path.clone())
        .collect()
}

/// Archives and the candidates named like their contents, with a matching
/// size (gzip's trailer: the size modulo 2³², checked by the hash anyway).
/// `isize` reads that trailer.
pub(crate) fn pairs<'a>(
    files: &[&'a LargeFile],
    isize: impl Fn(&LargeFile) -> Option<u32>,
) -> Vec<(&'a LargeFile, Vec<&'a LargeFile>)> {
    let mut by_name: HashMap<&str, Vec<&LargeFile>> = HashMap::new();
    for f in files {
        if stem(file_name(&f.path)).is_none() {
            by_name.entry(file_name(&f.path)).or_default().push(f);
        }
    }
    let mut out = Vec::new();
    for gz in files {
        let Some(s) = stem(file_name(&gz.path)) else {
            continue;
        };
        let Some(plain) = by_name.get(s) else {
            continue;
        };
        let Some(size) = isize(gz) else {
            continue;
        };
        let same: Vec<&LargeFile> = plain
            .iter()
            .filter(|p| p.size % (1 << 32) == u64::from(size))
            .copied()
            .collect();
        if !same.is_empty() {
            out.push((*gz, same));
        }
    }
    out
}

/// The uncompressed size gzip records at the end of `path` (modulo 2³²), if
/// it starts like a gzip file.
pub(crate) fn trailer_size(path: &Path) -> Option<u32> {
    let mut f = File::open(path).ok()?;
    let mut magic = [0u8; 2];
    f.read_exact(&mut magic).ok()?;
    if magic != [0x1f, 0x8b] {
        return None;
    }
    f.seek(SeekFrom::End(-4)).ok()?;
    let mut b = [0u8; 4];
    f.read_exact(&mut b).ok()?;
    Some(u32::from_le_bytes(b))
}

/// BLAKE3 of what `path` decompresses to (every gzip member, as `gunzip` does).
pub(crate) fn contents_hash(path: &Path) -> std::io::Result<String> {
    let mut h = blake3::Hasher::new();
    h.update_reader(flate2::read::MultiGzDecoder::new(std::io::BufReader::new(
        File::open(path)?,
    )))?;
    Ok(h.finalize().to_hex().to_string())
}

/// The hash cache key for an archive's decompressed contents (apart from its
/// own hash, which a plain duplicate check of two `.gz` files uses).
pub(crate) fn cache_key(display: &str) -> String {
    format!("{display}\u{0}gunzip")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dupes::{Action, Prefs, act, choices, find};
    use std::io::Write;
    use std::path::PathBuf;

    fn dir(tag: &str) -> PathBuf {
        let d = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(format!("gz-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::canonicalize(d).unwrap()
    }

    fn write(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut f = File::create(path).unwrap();
        f.write_all(bytes).unwrap();
        f.sync_all().unwrap();
    }

    /// Not very compressible, so the archive is still a candidate (1 MB+).
    fn content(seed: u64, len: usize) -> Vec<u8> {
        let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect()
    }

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        e.write_all(bytes).unwrap();
        e.finish().unwrap()
    }

    #[test]
    fn uncompressed_copies_of_an_archive() {
        let d = dir("pairs");
        // Next to its archive: the archive is kept, the file goes to the Trash.
        let a = content(1, 2 << 20);
        write(&d.join("frames/a.tif"), &a);
        write(&d.join("frames/a.tif.gz"), &gzip(&a));
        // Elsewhere: same contents, but nothing says which is the stray.
        let b = content(2, (2 << 20) + 1);
        write(&d.join("work/b.tif"), &b);
        write(&d.join("archive/b.tif.gz"), &gzip(&b));
        // Same name and size, different contents: never a pair.
        let c = content(3, (2 << 20) + 2);
        write(&d.join("other/c.tif"), &content(4, (2 << 20) + 2));
        write(&d.join("other/c.tif.gz"), &gzip(&c));

        let opts = crate::ScanOptions {
            min_node_size: 0,
            ..Default::default()
        };
        let snap = crate::snapshot(&d, opts, false).unwrap();
        assert_eq!(snap.large_files.len(), 6, "{:?}", snap.large_files);
        let cache = d.join("cache/hashes.json");
        let r = find(&snap, Some(&cache), None, &Prefs::default());
        assert_eq!(r.groups.len(), 2, "{:#?}", r.groups);
        let group = |name: &str| {
            r.groups
                .iter()
                .find(|g| g.copies.iter().any(|c| c.path.ends_with(name)))
                .unwrap()
        };
        let ga = group("/frames/a.tif");
        assert!(ga.copies[0].path.ends_with("/frames/a.tif.gz"));
        assert!(ga.copies[0].compressed && !ga.copies[1].compressed);
        assert_eq!(ga.size, 2 << 20);
        assert_eq!(ga.copies[1].action, Some(Action::Trash));
        assert_eq!(ga.reclaimable, ga.copies[1].frees);
        // Never "store once": a file can't be a clone of its archive.
        assert_eq!(
            choices(&ga.copies[0], &ga.copies[1]),
            vec![Action::Trash, Action::Keep]
        );
        let gb = group("/work/b.tif");
        assert!(gb.copies[0].path.ends_with("/archive/b.tif.gz"));
        assert_eq!(gb.copies[1].action, Some(Action::Review));

        // Acting checks the pair through the archive's contents, and refuses
        // to make one a clone of the other.
        let protection = crate::actions::Protection::for_platform(snap.platform());
        let t = act::Target {
            keeper: ga.copies[0].path.clone(),
            copy: ga.copies[1].path.clone(),
            folder: false,
            partial: false,
        };
        act::check(&snap, &protection, &t).unwrap();
        let none = |_: &Path| -> Result<(), String> { Err("no".into()) };
        assert!(act::apply(&snap, &protection, &t, act::How::StoreOnce, &none).is_err());
        assert_eq!(std::fs::read(d.join("frames/a.tif")).unwrap(), a);

        // An archive with an identical twin is left to the plain duplicate
        // check (never in two groups at once).
        write(&d.join("frames2/a.tif.gz"), &gzip(&a));
        let snap2 = crate::snapshot(
            &d,
            crate::ScanOptions {
                min_node_size: 0,
                ..Default::default()
            },
            false,
        )
        .unwrap();
        let r3 = find(&snap2, None, None, &Prefs::default());
        let with_a: Vec<_> = r3
            .groups
            .iter()
            .filter(|g| {
                g.copies
                    .iter()
                    .any(|c| c.path.ends_with("/frames/a.tif.gz"))
            })
            .collect();
        assert_eq!(with_a.len(), 1, "{with_a:#?}");
        assert!(with_a[0].copies.iter().all(|c| c.path.ends_with(".gz")));
        std::fs::remove_dir_all(d.join("frames2")).unwrap();

        // A second check decompresses nothing: it's all cached.
        let r2 = find(&snap, Some(&cache), None, &Prefs::default());
        assert_eq!(r2.groups.len(), 2);
        assert_eq!(r2.read_bytes, 0, "{}", r2.read_bytes);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn names() {
        assert_eq!(stem("scan.tif.gz"), Some("scan.tif"));
        assert_eq!(stem("Scan.TIF.GZ"), Some("Scan.TIF"));
        assert_eq!(stem("logs.tar.gz"), None);
        assert_eq!(stem(".gz"), None);
        assert_eq!(stem("scan.tif"), None);
        assert!(mixed("/a/x.tif", "/b/x.tif.gz"));
        assert!(!mixed("/a/x.tif.gz", "/b/x.tif.gz"));
        assert!(side_by_side("/a/x.tif.gz", "/a/x.tif"));
        assert!(side_by_side("/a/x.tif", "/a/x.tif.gz"));
        assert!(!side_by_side("/a/x.tif.gz", "/b/x.tif"));
        assert!(!side_by_side("/a/x.tif.gz", "/a/y.tif"));
    }
}
