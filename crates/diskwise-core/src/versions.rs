//! Older versions: files that are versions of one another, not copies.
//!
//! Two files are versions of one thing when their names match once the
//! version markers are taken out: a version number (`v2`, `4.3.0.37`), a
//! word (`final`, `draft`, `old`, `backup`, `copy`…) or a date at the end
//! (`Catalog_2025-11-07`). Plain numbers stay part of the name: in
//! `IMG_20200702_083028`, `Bainbridge News 1942 00363` or `Photos-001 (12)`
//! they say *which* file it is, not which version, and a date at the start
//! (`20241031-statements`) names a different document each month.
//!
//! The newest version (highest version number, else most recently changed)
//! is the one to keep; the others are only ever suggested for **review**:
//! "the newest is the one you want" is a guess, and an old version may be the
//! only copy of something.
//!
//! Exact copies (same contents) are the duplicate finder's job: files with
//! the same marker (`v2.pdf`, `v2 (1).pdf`) count as one version here.

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::actions::Protection;
use crate::dupes::Prefs;
use crate::model::{LargeFile, Snapshot};

/// One file in a group of versions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Version {
    /// Display path.
    pub path: String,
    pub size: u64,
    pub allocated: u64,
    pub mtime: i64,
    /// The version markers found in its name (`v2`, `4.3.0.37`, `final`,
    /// `2025-11-07`), as written.
    pub label: String,
    /// Kept as it is (a saved "keep" choice or an intentional folder).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub kept: bool,
    /// Inside a synced folder: deleting it deletes it everywhere.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub synced: bool,
    /// Why something may refer to it by path (a link, a catalog above it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
}

/// Versions of one file, newest first.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionGroup {
    /// The newest's file name.
    pub name: String,
    /// How the newest was picked.
    pub by: NewestBy,
    /// `versions[0]` is the newest. Files with the newest's label (re-downloads
    /// of it) come right after it and count as the newest too.
    pub versions: Vec<Version>,
    /// How many leading entries are the newest version.
    pub newest: usize,
    /// Space the older versions take (not counting kept ones).
    pub older: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NewestBy {
    /// Every name carries a version number: the highest wins.
    Number,
    /// Otherwise: the most recently changed file.
    Changed,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Report {
    /// Groups with older versions, most space first.
    pub groups: Vec<VersionGroup>,
    /// Groups whose older versions were all kept.
    #[serde(default)]
    pub kept: Vec<VersionGroup>,
    /// Candidates that changed or vanished since the scan.
    pub changed: u64,
}

impl Report {
    pub fn older(&self) -> u64 {
        self.groups.iter().map(|g| g.older).sum()
    }
}

impl VersionGroup {
    pub fn id(&self) -> String {
        self.versions[0].path.clone()
    }
}

/// Folder (or empty), name without markers, extension.
pub(crate) type Key = (String, String, String);

/// What a name says once parsed: the key to group by and its markers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Parsed {
    /// Folder (for markers that only mean "version" next to each other) or
    /// empty, the name without markers, lowercase, and the extension.
    pub key: Key,
    pub label: String,
    /// The version number, if the only marker is one.
    pub number: Option<Vec<u64>>,
    /// A clear version number (`v2`, `version 3`, `4.3.0`): a version
    /// wherever the files are (installers move around). Otherwise only files
    /// in one folder are versions of each other.
    pub strong: bool,
    /// Only dates or bare two-part numbers: versions only for backups and
    /// archives (`Catalog_2025-11-07.zip`), else a series of documents.
    pub weak: bool,
}

/// Where dated names are backups (versions of one thing), not a series.
const BACKUP_EXTS: &[&str] = &[
    "zip",
    "7z",
    "rar",
    "tar",
    "tar.gz",
    "tar.bz2",
    "tar.xz",
    "tar.zst",
    "tgz",
    "gz",
    "bz2",
    "xz",
    "zst",
    "bak",
    "backup",
    "old",
    "sql",
    "dump",
    "db",
    "sqlite",
    "lrcat",
    "dmg",
    "sparseimage",
];

/// Which parsed names are versions of one another: same name without
/// markers, in one folder (or anywhere, for clear version numbers), with at
/// least two different markers. Indices into `parsed`, one Vec per group.
pub(crate) fn groups(parsed: &[&Parsed]) -> Vec<Vec<usize>> {
    let mut parent: Vec<usize> = (0..parsed.len()).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let mut first: HashMap<Key, usize> = HashMap::new();
    for (i, p) in parsed.iter().enumerate() {
        let (_, base, ext) = &p.key;
        let mut keys = vec![p.key.clone()];
        if p.strong {
            keys.push((String::new(), base.clone(), ext.clone()));
        }
        for k in keys {
            let j = *first.entry(k).or_insert(i);
            let (a, b) = (root(&mut parent, i), root(&mut parent, j));
            parent[a] = b;
        }
    }
    let mut by_root: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..parsed.len() {
        let r = root(&mut parent, i);
        by_root.entry(r).or_default().push(i);
    }
    let mut out: Vec<Vec<usize>> = by_root
        .into_values()
        .filter(|g| g.iter().any(|&i| parsed[i].label != parsed[g[0]].label))
        .filter(|g| {
            !g.iter().all(|&i| parsed[i].weak) || BACKUP_EXTS.contains(&parsed[g[0]].key.2.as_str())
        })
        .collect();
    out.iter_mut().for_each(|g| g.sort_unstable());
    out.sort();
    out
}

/// Camera, phone and screenshot names: the numbers in them are the identity.
const CAPTURES: &[&str] = &[
    "img",
    "vid",
    "dsc",
    "dscf",
    "dscn",
    "dji",
    "pxl",
    "mvimg",
    "gopr",
    "gp",
    "pano",
    "photo",
    "screenshot",
    "screen shot",
    "screen recording",
    "capture",
    "scan",
    "mov",
    "wa",
];

/// Words that mark a version (optionally followed by a small number).
const WORDS: &[&str] = &[
    "final", "draft", "old", "new", "latest", "backup", "bak", "copy", "rev", "revised", "edited",
    "updated", "fixed",
];

/// Parse a display path's file name. `None` if it carries no version marker.
pub(crate) fn parse(path: &str) -> Option<Parsed> {
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    let lower = name.to_lowercase();
    let (stem, ext) = split_ext(&lower);
    let stem = strip_numbered(stem);
    // `IMG_2097`, `Screenshot 2026-…`, `scan 3`: the prefix, then a number.
    // Not `Photo book final` or `Capture One v12`.
    if CAPTURES.iter().any(|c| {
        stem.strip_prefix(c).is_some_and(|rest| {
            rest.trim_start_matches(' ')
                .chars()
                .next()
                .is_none_or(|ch| ch.is_ascii_digit() || ch == '_' || ch == '-')
        })
    }) {
        return None;
    }
    let tokens = tokenize(stem);
    let mut kinds: Vec<Kind> = vec![Kind::Name; tokens.len()];
    let mut date_part = vec![false; tokens.len()];
    let mut i = 0;
    while i < tokens.len() {
        // Dates: one token (20251107, 2025.11.07) or three (2025 11 07),
        // optionally followed by a time (1745, 17 45, 174530).
        if let Some(n) = date_at(&tokens, i) {
            let mut end = i + n;
            let time = time_at(&tokens, end);
            // Joined with "-" in the label: the date's own parts after its first.
            for d in &mut date_part[i + 1..i + n] {
                *d = true;
            }
            end += time;
            let first = !tokens[..i].iter().any(|t| has_letter(t));
            let kind = if first { Kind::Name } else { Kind::Date };
            for k in &mut kinds[i..end] {
                *k = kind;
            }
            i = end;
            continue;
        }
        let t = tokens[i].as_str();
        if version_number(t) {
            kinds[i] = Kind::Number;
        } else if (t == "v" || t == "ver" || t == "version")
            && tokens
                .get(i + 1)
                .is_some_and(|n| version_number(n) || is_int(n))
        {
            kinds[i] = Kind::Number;
            kinds[i + 1] = Kind::Number;
            i += 1;
        } else if let Some(word) = WORDS.iter().find(|w| {
            t.strip_prefix(**w)
                .is_some_and(|rest| rest.is_empty() || (rest.len() <= 2 && is_int(rest)))
        }) {
            kinds[i] = Kind::Word;
            if tokens.get(i + 1).is_some_and(|n| n.len() <= 2 && is_int(n)) && t.len() == word.len()
            {
                kinds[i + 1] = Kind::Word;
                i += 1;
            }
        }
        i += 1;
    }
    let markers: Vec<usize> = (0..tokens.len())
        .filter(|&i| kinds[i] != Kind::Name)
        .collect();
    if markers.is_empty() {
        return None;
    }
    // The name without its markers: what's left must still say something.
    let mut base = String::new();
    let mut last_marker = false;
    for (t, k) in tokens.iter().zip(&kinds) {
        if *k == Kind::Name {
            if !base.is_empty() {
                base.push(' ');
            }
            base.push_str(t);
            last_marker = false;
        } else if !last_marker {
            if !base.is_empty() {
                base.push(' ');
            }
            base.push('#');
            last_marker = true;
        }
    }
    if base.chars().filter(|c| c.is_alphabetic()).count() < 3 {
        return None;
    }
    // Runs of date and time tokens read as dates again: `2026-08-02 1518`.
    let mut label = String::new();
    for (n, &i) in markers.iter().enumerate() {
        if n > 0 {
            let prev = markers[n - 1];
            let in_date = kinds[i] == Kind::Date && kinds[prev] == Kind::Date && prev + 1 == i;
            label.push(if in_date && date_part[i] { '-' } else { ' ' });
        }
        label.push_str(&tokens[i]);
    }
    let numbered: Vec<usize> = markers
        .iter()
        .copied()
        .filter(|&i| kinds[i] == Kind::Number)
        .collect();
    let only_number = numbered.len() == markers.len();
    let number = if only_number {
        let parts: Vec<u64> = numbered
            .iter()
            .flat_map(|&i| {
                tokens[i]
                    .trim_start_matches(|c: char| c.is_alphabetic())
                    .split('.')
                    .filter_map(|p| p.parse::<u64>().ok())
                    .collect::<Vec<_>>()
            })
            .collect();
        (!parts.is_empty()).then_some(parts)
    } else {
        None
    };
    // A clear version number (`v2`, `version 3`, `4.3.0`) means "version"
    // wherever the files are (installers move around). Two bare numbers
    // (`3.1`, `11.07`) may be a section or a day, and dates and words are
    // only versions next to each other.
    let strong = numbered.iter().any(|&i| {
        let t = tokens[i].as_str();
        t.starts_with('v') || t.split('.').count() >= 3 || (i > 0 && kinds[i - 1] == Kind::Number)
    });
    // Only dates or bare two-part numbers: as likely a series (monthly
    // statements, `Lecture 3.1`…`3.4`) as versions.
    let weak = !strong && markers.iter().all(|&i| kinds[i] != Kind::Word);
    Some(Parsed {
        key: (dir.to_string(), base, ext.to_string()),
        label,
        number,
        strong,
        weak,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Name,
    Number,
    Word,
    Date,
}

/// `name.tar.gz` → (`name`, `tar.gz`).
fn split_ext(name: &str) -> (&str, &str) {
    for double in [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst"] {
        if let Some(s) = name.strip_suffix(double)
            && !s.is_empty()
        {
            return (s, &double[1..]);
        }
    }
    match name.rsplit_once('.') {
        // An extension is short and has a letter; `foo-4.3` has none.
        Some((s, e)) if !s.is_empty() && e.len() <= 5 && has_letter(e) => (s, e),
        _ => (name, ""),
    }
}

/// `name (2)`, `name(2)`: a second download, not a version.
fn strip_numbered(stem: &str) -> &str {
    if let Some(inner) = stem.strip_suffix(')')
        && let Some((before, n)) = inner.rsplit_once('(')
        && !before.trim_end().is_empty()
        && n.len() <= 3
        && is_int(n)
    {
        return before.trim_end();
    }
    stem
}

/// Split on separators; dots stay inside numbers (`4.3.0`, `v1.2`).
fn tokenize(stem: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = stem.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        let dot_in_number = c == '.'
            && cur.chars().last().is_some_and(|p| p.is_ascii_digit())
            && chars.get(i + 1).is_some_and(|n| n.is_ascii_digit());
        if c.is_alphanumeric() || dot_in_number {
            cur.push(c);
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn is_int(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn has_letter(s: &str) -> bool {
    s.chars().any(|c| c.is_alphabetic())
}

fn valid_date(y: u32, m: u32, d: u32) -> bool {
    (1970..=2099).contains(&y) && (1..=12).contains(&m) && (1..=31).contains(&d)
}

/// How many tokens from `i` form a date, if they do.
fn date_at(tokens: &[String], i: usize) -> Option<usize> {
    let t = tokens[i].as_str();
    let num = |s: &str| s.parse::<u32>().ok();
    // 20251107, 202511071745, 20251107174530
    if is_int(t) && matches!(t.len(), 8 | 12 | 14) {
        let (y, m, d) = (num(&t[0..4])?, num(&t[4..6])?, num(&t[6..8])?);
        return valid_date(y, m, d).then_some(1);
    }
    // 2025.11.07, 11.07.2025, 1.5.2022
    if t.contains('.') {
        let parts: Vec<&str> = t.split('.').collect();
        if parts.len() == 3 && parts.iter().all(|p| is_int(p)) {
            let p: Vec<u32> = parts.iter().map(|p| num(p)).collect::<Option<_>>()?;
            let ok = (parts[0].len() == 4 && valid_date(p[0], p[1], p[2]))
                || (parts[2].len() == 4
                    && (valid_date(p[2], p[0], p[1]) || valid_date(p[2], p[1], p[0])));
            return ok.then_some(1);
        }
        return None;
    }
    // 2025 11 07 (from 2025-11-07 or 2025_11_07)
    if is_int(t) && t.len() == 4 && i + 2 < tokens.len() {
        let (m, d) = (&tokens[i + 1], &tokens[i + 2]);
        if is_int(m) && is_int(d) && m.len() <= 2 && d.len() <= 2 {
            let (y, m, d) = (num(t)?, num(m)?, num(d)?);
            return valid_date(y, m, d).then_some(3);
        }
    }
    None
}

/// How many tokens from `i` form a time of day (`1745`, `174530`, `17 45`, `17 45 30`).
fn time_at(tokens: &[String], i: usize) -> usize {
    let two = |s: &String| s.len() == 2 && is_int(s);
    match tokens.get(i) {
        Some(t) if is_int(t) && (t.len() == 4 || t.len() == 6) => 1,
        Some(t) if two(t) && tokens.get(i + 1).is_some_and(two) => {
            if tokens.get(i + 2).is_some_and(two) {
                3
            } else {
                2
            }
        }
        _ => 0,
    }
}

/// `v2`, `v1.2`, `4.3.0.37`, `2.0`: a version number (not a date, not a
/// decimal like `1.5` in `1.5x`… which never gets here as one token).
fn version_number(t: &str) -> bool {
    if let Some(rest) = t.strip_prefix("ver").or_else(|| t.strip_prefix('v'))
        && !rest.is_empty()
        && rest.split('.').all(is_int)
    {
        return true;
    }
    let parts: Vec<&str> = t.split('.').collect();
    // Two or more parts, none of them a year (those are dates or something else).
    parts.len() >= 2 && parts.iter().all(|p| is_int(p) && p.len() <= 3)
}

/// Paths of candidates whose version key another candidate (of another
/// version) shares.
pub(crate) fn sharing_a_key(files: &[LargeFile]) -> std::collections::HashSet<String> {
    let parsed: Vec<(&str, Parsed)> = files
        .iter()
        .filter_map(|f| parse(&f.path).map(|p| (f.path.as_str(), p)))
        .collect();
    let refs: Vec<&Parsed> = parsed.iter().map(|(_, p)| p).collect();
    groups(&refs)
        .into_iter()
        .flatten()
        .map(|i| parsed[i].0.to_string())
        .collect()
}

/// Find groups of versions among a snapshot's candidates (files of 1 MB or
/// more in people's own folders). Checks each is still there, unchanged.
pub fn find(snap: &Snapshot, prefs: &Prefs) -> Report {
    let mut report = Report::default();
    if snap.platform() != crate::platform::CURRENT {
        return report;
    }
    let protection = Protection::for_platform(snap.platform());
    let parsed: Vec<(&LargeFile, Parsed)> = snap
        .large_files
        .iter()
        .filter_map(|f| parse(&f.path).map(|p| (f, p)))
        .collect();
    let refs: Vec<&Parsed> = parsed.iter().map(|(_, p)| p).collect();
    let groups: Vec<Vec<(&LargeFile, Parsed)>> = groups(&refs)
        .into_iter()
        .map(|g| g.into_iter().map(|i| parsed[i].clone()).collect())
        .collect();
    // Still there and unchanged since the scan.
    let changed = std::sync::atomic::AtomicU64::new(0);
    let groups: Vec<Vec<(&LargeFile, Parsed)>> = groups
        .into_par_iter()
        .map(|g| {
            g.into_iter()
                // Never anything for system or package-manager files.
                .filter(|(f, _)| protection.reason(&f.path).is_none())
                .filter(|(f, _)| {
                    let ok = std::fs::symlink_metadata(snap.real_path(&f.path))
                        .is_ok_and(|m| m.is_file() && m.len() == f.size && m.mtime() == f.mtime);
                    if !ok {
                        changed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    ok
                })
                .collect()
        })
        .collect();
    report.changed = changed.into_inner();
    let refs = crate::dupes::refs::RefIndex::new(snap, &protection);
    let synced = |p: &str| {
        snap.synced_roots.iter().any(|r| {
            p == r
                || p.strip_prefix(r.as_str())
                    .is_some_and(|x| x.starts_with('/'))
        })
    };
    for g in groups {
        if g.iter().all(|(_, p)| p.label == g[0].1.label) {
            continue;
        }
        let by = if g.iter().all(|(_, p)| p.number.is_some()) {
            NewestBy::Number
        } else {
            NewestBy::Changed
        };
        let mut items: Vec<(Version, Option<Vec<u64>>)> = g
            .into_iter()
            .map(|(f, p)| {
                (
                    Version {
                        path: f.path.clone(),
                        size: f.size,
                        allocated: f.allocated,
                        mtime: f.mtime,
                        label: p.label,
                        kept: prefs.is_kept(&f.path),
                        synced: synced(&f.path),
                        reference: refs.reason(&f.path, true, &protection),
                    },
                    p.number,
                )
            })
            .collect();
        // Newest first.
        items.sort_by(|(a, an), (b, bn)| {
            let by_number = match by {
                NewestBy::Number => bn.cmp(an),
                NewestBy::Changed => std::cmp::Ordering::Equal,
            };
            by_number
                .then(b.mtime.cmp(&a.mtime))
                .then(a.path.cmp(&b.path))
        });
        let top = items[0].0.label.clone();
        // The newest's re-downloads right after it.
        items.sort_by_key(|(v, _)| v.label != top);
        let versions: Vec<Version> = items.into_iter().map(|(v, _)| v).collect();
        let newest = versions.iter().take_while(|v| v.label == top).count();
        let older = versions[newest..]
            .iter()
            .filter(|v| !v.kept)
            .map(|v| v.allocated)
            .sum();
        let name = versions[0]
            .path
            .rsplit_once('/')
            .map_or(versions[0].path.as_str(), |(_, n)| n)
            .to_string();
        let group = VersionGroup {
            name,
            by,
            versions,
            newest,
            older,
        };
        if group.older > 0 {
            report.groups.push(group);
        } else {
            report.kept.push(group);
        }
    }
    report
        .groups
        .sort_by(|a, b| b.older.cmp(&a.older).then(a.id().cmp(&b.id())));
    report.kept.sort_by_key(|g| g.id());
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(p: &str) -> Option<(String, String, String)> {
        parse(p).map(|p| p.key)
    }
    fn label(p: &str) -> String {
        parse(p).map(|p| p.label).unwrap_or_default()
    }

    /// Whether these files form exactly one group of versions.
    fn grouped(paths: &[&str]) -> bool {
        let parsed: Vec<Parsed> = paths.iter().filter_map(|p| parse(p)).collect();
        if parsed.len() != paths.len() {
            return false;
        }
        let refs: Vec<&Parsed> = parsed.iter().collect();
        groups(&refs) == vec![(0..paths.len()).collect::<Vec<_>>()]
    }

    #[test]
    fn version_numbers_group_across_folders() {
        assert!(grouped(&[
            "/Users/x/Downloads/software/skype-ubuntu-precise_4.3.0.37-1_i386.deb",
            "/Users/x/Old/skype-ubuntu-precise_4.2.0.13-1_i386.deb",
        ]));
        assert_eq!(label("/a/Foo-3.1.dmg"), "3.1");
        assert!(grouped(&["/a/Foo-3.1.0.dmg", "/b/Foo-3.4.0.dmg"]));
        assert!(grouped(&["/a/Foo v3.1.dmg", "/b/Foo v3.4.dmg"]));
        assert!(grouped(&["/a/Report v2.pdf", "/a/Report v3.pdf"]));
        assert!(grouped(&["/a/Report_v2.pdf", "/b/Report version 3.pdf"]));
        assert_eq!(parse("/a/Foo-3.10.dmg").unwrap().number, Some(vec![3, 10]));
        assert_eq!(key("/a/Foo-1.0.tar.gz").unwrap().2, "tar.gz");
        // Two bare numbers may be a section or a day: never across folders,
        // and in one folder only for backups and archives.
        assert!(!grouped(&["/Bio/Lecture 3.1.pdf", "/Chem/Lecture 3.4.pdf"]));
        assert!(!grouped(&["/a/Lecture 3.1.pdf", "/a/Lecture 3.4.pdf"]));
        assert!(!grouped(&["/a/Meeting 11.07.pdf", "/b/Meeting 12.03.pdf"]));
        assert!(grouped(&["/a/Foo-3.1.dmg", "/a/Foo-3.4.dmg"]));
        // A part too big for a date never panics.
        assert_eq!(parse("/d/data-2025.1.12345678901.bin"), None);
        assert_eq!(parse("/d/a_99999999999.1.2025.pdf"), None);
    }

    #[test]
    fn words_and_dates_only_in_one_folder() {
        assert!(grouped(&[
            "/a/Thesis final.docx",
            "/a/Thesis draft2.docx",
            "/a/Thesis copy.docx"
        ]));
        assert!(!grouped(&["/a/Thesis final.docx", "/b/Thesis draft.docx"]));
        // Mixed markers in one folder still meet.
        assert!(grouped(&["/a/Thesis v2.docx", "/a/Thesis final.docx"]));
        let c = "/L/Old Lightroom Catalogs/Lightroom Catalog-v13-3_2025-11-07 1745.zip";
        let d = "/L/Old Lightroom Catalogs/Lightroom Catalog-v13-3_2026-08-02 1518.zip";
        assert!(grouped(&[c, d]));
        assert_eq!(label(c), "v13 2025-11-07 1745");
        // Dated backups are versions; dated documents are a series.
        assert!(grouped(&[
            "/b/Catalog_2025-11-07.zip",
            "/b/Catalog_2026-01-02.zip"
        ]));
        assert!(!grouped(&[
            "/s/Statement 2025-01-31.pdf",
            "/s/Statement 2025-02-28.pdf",
            "/s/Statement 2025-03-31.pdf",
        ]));
        assert!(!grouped(&[
            "/t/USTopo_North_Sanford_20100125.pdf",
            "/t/USTopo_North_Sanford_20230428.pdf"
        ]));
        assert_eq!(
            label("/d/3363_WANG FINALS_stamped_1.5.2022 (1).pdf"),
            label("/d/3363_WANG FINALS_stamped_1.5.2022.pdf")
        );
        // Ordinary names that start like a camera's still parse.
        assert!(grouped(&[
            "/p/Photo book final.pdf",
            "/p/Photo book draft.pdf"
        ]));
        assert!(grouped(&[
            "/p/Capture One catalog v12.zip",
            "/p/Capture One catalog v13.zip"
        ]));
    }

    #[test]
    fn identity_numbers_are_not_versions() {
        for p in [
            "/d/IMG_20200702_083028.jpg",
            "/d/IMG_20200502_104543 (1).jpg",
            "/d/VID_20191121_130257.mp4",
            "/d/Screenshot 2026-08-09 at 7.35.14 PM.png",
            "/d/Screen Shot 2022-08-26 at 4.32.03 PM.png",
            "/d/Photos-001 (12).zip",
            "/d/Bainbridge NY News 1942-1943 00363.pdf",
            "/d/B593505905635.tif",
            "/d/1VEWR00010046.tif.gz",
            "/d/20241031-statements-9440-.pdf",
            "/d/03.31.2021_Discovery Phase.pdf",
            "/d/fag_esther_52443443_137342167843.jpg",
            "/d/NY_Davenport_137966_1943_24000_geo.tif",
            "/d/2016-03-13.jpg",
            "/d/v2.pdf",
            "/d/CachedAssetRegistry_0.bin",
        ] {
            assert_eq!(parse(p), None, "{p}");
        }
    }

    #[test]
    fn same_marker_is_one_version() {
        // A re-download of v2 is v2.
        assert_eq!(
            label("/d/Unit 4A - Purchase Agreement v2.pdf"),
            label("/d/Unit 4A - Purchase Agreement v2 (1).pdf")
        );
    }
}
