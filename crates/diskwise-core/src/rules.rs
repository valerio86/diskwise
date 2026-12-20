//! Rule definitions (TOML) and matching against scanned paths.

use std::fmt;
use std::path::Path;

use anyhow::{Context, Result, anyhow};
use globset::{Glob, GlobBuilder, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};

use crate::model::{Node, NodeKind};
use crate::parse_size;
use crate::platform::{self, Platform};
use crate::provenance::{download_hosts, host_matches};

const DEFAULT_MIN_SIZE: u64 = 50 << 20;
const DAY: i64 = 86_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Cache,
    Logs,
    Regenerable,
    AppManaged,
    Installer,
    Developer,
    UserData,
    System,
}

/// How risky acting on a finding is. Ordered from least to most risky.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Safety {
    /// Deleting loses nothing.
    Safe,
    /// Safe after a preparatory step (quit the app, check the project).
    Caution,
    /// The user's own data or a judgment call.
    Review,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Trash,
    InApp,
    Admin,
    Archive,
    Info,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KindFilter {
    #[default]
    Any,
    Dir,
    File,
}

impl fmt::Display for Category {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // `pad` (not `write_str`) so width/alignment flags like `{:<8}` work.
        f.pad(match self {
            Category::Cache => "cache",
            Category::Logs => "logs",
            Category::Regenerable => "regenerable",
            Category::AppManaged => "app-managed",
            Category::Installer => "installer",
            Category::Developer => "developer",
            Category::UserData => "your data",
            Category::System => "system",
        })
    }
}

impl fmt::Display for Safety {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // `pad` (not `write_str`) so width/alignment flags like `{:<8}` work.
        f.pad(match self {
            Safety::Safe => "safe",
            Safety::Caution => "caution",
            Safety::Review => "review",
        })
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // `pad` (not `write_str`) so width/alignment flags like `{:<8}` work.
        f.pad(match self {
            Action::Trash => "move to Trash",
            Action::InApp => "clear in the app",
            Action::Admin => "needs admin password",
            Action::Archive => "archive elsewhere",
            Action::Info => "nothing to delete",
        })
    }
}

/// A rule as written in TOML.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleDef {
    pub id: String,
    pub title: String,
    #[serde(rename = "match")]
    pub patterns: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
    #[serde(default, skip_serializing_if = "is_any")]
    pub kind: KindFilter,
    pub min_size: Option<String>,
    pub older_than_days: Option<u32>,
    /// Only if one of these files exists next to the match (e.g. `Cargo.toml`).
    /// One name or a list; any of them will do.
    #[serde(
        default,
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub sibling: Vec<String>,
    /// Only folders holding this file (e.g. `CACHEDIR.TAG`, `CMakeCache.txt`).
    /// It says what the folder is, so `recognizes` checks it too.
    pub contains: Option<String>,
    /// Only if a sibling is a newer version of the same thing: `tool-1.2` next
    /// to `tool-1.10`, `157.0.1` next to `158.0.2`. The newest is never matched.
    #[serde(default, skip_serializing_if = "is_false")]
    pub older_version: bool,
    /// Only files the OS recorded as downloaded from one of these domains (or subdomains).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub from: Vec<String>,
    /// A generic catch-all, tried only after every specific rule.
    #[serde(default, skip_serializing_if = "is_false")]
    pub fallback: bool,
    pub category: Category,
    pub safety: Safety,
    pub action: Action,
    pub why: String,
    pub how: String,
    pub prevent: Option<String>,
}

/// A string or a list of strings.
fn one_or_many<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }
    Ok(match OneOrMany::deserialize(d)? {
        OneOrMany::One(s) => vec![s],
        OneOrMany::Many(v) => v,
    })
}

/// Whether one of `names` (none: no condition) is next to `fs_path`.
fn has_sibling(fs_path: &str, names: &[String]) -> bool {
    names.is_empty()
        || Path::new(fs_path)
            .parent()
            .is_some_and(|dir| names.iter().any(|s| dir.join(s).exists()))
}

/// Whether the folder at `fs_path` holds the file a rule's `contains` names.
fn holds(fs_path: &str, contains: Option<&String>) -> bool {
    contains.is_none_or(|f| Path::new(fs_path).join(f).is_file())
}

fn is_false(b: &bool) -> bool {
    !b
}

fn is_any(k: &KindFilter) -> bool {
    *k == KindFilter::Any
}

#[derive(Deserialize)]
struct RuleFile {
    #[serde(rename = "rule", default)]
    rules: Vec<RuleDef>,
}

/// A compiled rule.
#[derive(Debug)]
pub struct Rule {
    pub def: RuleDef,
    pub min_size: u64,
    exclude: GlobSet,
}

/// Compiled rules, tried in priority order.
#[derive(Debug)]
pub struct RuleSet {
    rules: Vec<Rule>,
    include: GlobSet,
    /// For each glob in `include`, the index of its rule.
    owner: Vec<usize>,
}

impl RuleSet {
    /// The built-in rules for this machine's platform.
    pub fn builtin() -> Result<Self> {
        Self::builtin_for(platform::CURRENT)
    }

    /// The built-in rules for `platform` (e.g. to analyze a snapshot from another OS).
    pub fn builtin_for(platform: &Platform) -> Result<Self> {
        Self::from_sources(platform, &platform.builtin_rule_sources())
    }

    /// The user's rules file followed by the built-in rules for `platform`.
    pub fn with_user_rules(platform: &Platform, name: &str, text: &str) -> Result<Self> {
        let [os, common] = platform.builtin_rule_sources();
        Self::from_sources(platform, &[(name, text), os, common])
    }

    /// Compile rules from TOML sources. Earlier sources take priority, so put user
    /// rules before the built-in ones. Fallback rules from every source are moved
    /// after all specific ones. `~/` expands to the platform's home folders.
    pub fn from_sources(platform: &Platform, sources: &[(&str, &str)]) -> Result<Self> {
        let mut defs = Vec::new();
        let mut ids = std::collections::HashSet::new();
        for (name, text) in sources {
            let file: RuleFile = toml::from_str(text).with_context(|| format!("parsing {name}"))?;
            // A user rule with a built-in's id replaces it: the earlier one wins.
            defs.extend(file.rules.into_iter().filter(|d| ids.insert(d.id.clone())));
        }
        defs.sort_by_key(|d| d.fallback); // stable: keeps order within each tier

        // `~/` means every home folder under each home base: /home, and on this
        // machine also where /home really is (Fedora Silverblue: /var/home).
        let home_bases = platform.home_bases();
        let globs = |p: &str| -> Result<Vec<Glob>> {
            let mut expanded: Vec<String> = home_bases.iter().map(|b| expand_home(p, b)).collect();
            expanded.dedup();
            expanded
                .iter()
                .map(|e| Ok(GlobBuilder::new(e).literal_separator(true).build()?))
                .collect()
        };
        let mut include = GlobSetBuilder::new();
        let mut owner = Vec::new();
        let mut rules = Vec::with_capacity(defs.len());
        for def in defs {
            let idx = rules.len();
            for p in &def.patterns {
                for g in globs(p).with_context(|| format!("rule {}: pattern {p:?}", def.id))? {
                    include.add(g);
                    owner.push(idx);
                }
            }
            let mut exclude = GlobSetBuilder::new();
            for p in &def.exclude {
                for g in globs(p).with_context(|| format!("rule {}: exclude {p:?}", def.id))? {
                    exclude.add(g);
                }
            }
            let min_size = match &def.min_size {
                Some(s) => parse_size(s)
                    .ok_or_else(|| anyhow!("rule {}: invalid min_size {s:?}", def.id))?,
                None => DEFAULT_MIN_SIZE,
            };
            rules.push(Rule {
                min_size,
                exclude: exclude.build()?,
                def,
            });
        }
        Ok(RuleSet {
            rules,
            include: include.build()?,
            owner,
        })
    }

    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// Whether some rule is about `path` (a node of `kind`), whatever its
    /// size or age say: a folder a rule knows but didn't suggest isn't
    /// "unrecognized". A rule's `sibling` and `contains` files say what the
    /// folder is (a `build/` without a project file is nobody's build
    /// output), so they're checked, at `fs_path` (where it really is).
    pub fn recognizes(&self, path: &str, fs_path: &str, kind: NodeKind) -> bool {
        self.include.matches(path).into_iter().any(|g| {
            let r = &self.rules[self.owner[g]];
            let kind_ok = match r.def.kind {
                KindFilter::Any => true,
                KindFilter::Dir => kind == NodeKind::Dir,
                KindFilter::File => kind == NodeKind::File,
            };
            kind_ok
                && !r.exclude.is_match(path)
                && has_sibling(fs_path, &r.def.sibling)
                && holds(fs_path, r.def.contains.as_ref())
        })
    }

    /// The highest-priority rule that claims `node` at absolute `path`, if any.
    pub fn rule_for(&self, path: &str, node: &Node, now: i64) -> Option<(usize, &Rule)> {
        self.rule_for_at(path, path, node, now)
    }

    /// Like `rule_for`, but conditions that look at the disk (`sibling`,
    /// `contains`, `from`)
    /// use `fs_path`: on macOS a display path like /.adobeTemp/x isn't where the
    /// file is (/System/Volumes/Data/.adobeTemp/x).
    pub fn rule_for_at(
        &self,
        path: &str,
        fs_path: &str,
        node: &Node,
        now: i64,
    ) -> Option<(usize, &Rule)> {
        self.rule_for_among(path, fs_path, node, &[], now)
    }

    /// Like `rule_for_at`, with the node's `siblings` (its parent's children,
    /// the node itself included) for conditions that compare names
    /// (`older_version`). Without them those conditions never match.
    pub fn rule_for_among(
        &self,
        path: &str,
        fs_path: &str,
        node: &Node,
        siblings: &[Node],
        now: i64,
    ) -> Option<(usize, &Rule)> {
        let mut candidates: Vec<usize> = self
            .include
            .matches(path)
            .into_iter()
            .map(|g| self.owner[g])
            .collect();
        candidates.sort_unstable();
        candidates.dedup();
        candidates
            .into_iter()
            .map(|i| (i, &self.rules[i]))
            .find(|(_, r)| r.accepts(path, fs_path, node, siblings, now))
    }
}

impl Rule {
    fn accepts(&self, path: &str, fs_path: &str, node: &Node, siblings: &[Node], now: i64) -> bool {
        let kind_ok = match self.def.kind {
            KindFilter::Any => true,
            KindFilter::Dir => node.kind == NodeKind::Dir,
            KindFilter::File => node.kind == NodeKind::File,
        };
        kind_ok
            && node.allocated >= self.min_size
            && !self.exclude.is_match(path)
            && self
                .def
                .older_than_days
                .is_none_or(|d| now - node.newest_mtime >= i64::from(d) * DAY)
            && has_sibling(fs_path, &self.def.sibling)
            && (self.def.contains.is_none()
                || node.kind == NodeKind::Dir && holds(fs_path, self.def.contains.as_ref()))
            && (!self.def.older_version || has_newer_version(node, siblings))
            && (self.def.from.is_empty() || self.downloaded_from_listed_domain(fs_path))
    }

    fn downloaded_from_listed_domain(&self, path: &str) -> bool {
        download_hosts(Path::new(path))
            .iter()
            .any(|h| self.def.from.iter().any(|d| host_matches(h, d)))
    }
}

/// Splits a name at its version number: the last run of digits and dots that
/// has a dot in it, else the last date (`2024-09-01`), else the last run of
/// digits. Trailing zeros are dropped so `1.75` and `1.75.0` are the same.
/// `com.app.ext-10.3.1` → (`com.app.ext-`, `[10, 3, 1]`, ``),
/// `ext-2024.2.1-darwin-arm64` → (`ext-`, `[2024, 2, 1]`, `-darwin-arm64`),
/// `nightly-2024-09-01-aarch64` → (`nightly-`, `[2024, 9, 1]`, `-aarch64`).
/// `None` without a number.
fn split_version(name: &str) -> Option<(&str, Vec<u64>, &str)> {
    let b = name.as_bytes();
    let digit = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    // (start, end, separator, priority): higher priority wins, then the later run.
    let mut runs: Vec<(usize, usize, char, u8)> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if !digit(i) {
            i += 1;
            continue;
        }
        let start = i;
        if (0..4).all(|k| digit(start + k))
            && !digit(start + 4)
            && b.get(start + 4) == Some(&b'-')
            && digit(start + 5)
            && digit(start + 6)
            && b.get(start + 7) == Some(&b'-')
            && digit(start + 8)
            && digit(start + 9)
            && !digit(start + 10)
        {
            runs.push((start, start + 10, '-', 1));
            i = start + 10;
            continue;
        }
        while i < b.len() && (digit(i) || b[i] == b'.') {
            i += 1;
        }
        let mut end = i;
        while b[end - 1] == b'.' {
            end -= 1;
        }
        let dotted = name[start..end].contains('.');
        runs.push((start, end, '.', if dotted { 2 } else { 0 }));
    }
    let mut order: Vec<_> = runs.iter().enumerate().collect();
    order.sort_by_key(|(idx, r)| std::cmp::Reverse((r.3, *idx)));
    order.into_iter().find_map(|(_, &(start, end, sep, _))| {
        let mut version = name[start..end]
            .split(sep)
            .map(|p| p.parse().ok())
            .collect::<Option<Vec<u64>>>()?;
        while version.len() > 1 && version.last() == Some(&0) {
            version.pop();
        }
        Some((&name[..start], version, &name[end..]))
    })
}

/// Whether a sibling of `node` has the same name apart from a higher version,
/// and looks like the copy now in use: at least half the size (not an update
/// still downloading) and changed no earlier than `node` (if the older copy
/// was used more recently, it's probably the one in use). Links and the
/// "(smaller items)" rest don't count: `Current → 158.0` is a pointer.
fn has_newer_version(node: &Node, siblings: &[Node]) -> bool {
    let Some((stem, version, tail)) = split_version(&node.name) else {
        return false;
    };
    siblings
        .iter()
        .filter(|s| !matches!(s.kind, NodeKind::Link | NodeKind::Rest) && s.kind == node.kind)
        .filter(|s| s.allocated.saturating_mul(2) >= node.allocated)
        .filter(|s| s.newest_mtime >= node.newest_mtime)
        .filter_map(|s| split_version(&s.name))
        .any(|(st, v, t)| st == stem && t == tail && v > version)
}

/// `~/x` means `x` in every home folder under `home_base`.
fn expand_home(pattern: &str, home_base: &str) -> String {
    if let Some(rest) = pattern.strip_prefix("~/") {
        format!("{home_base}/*/{rest}")
    } else if pattern == "~" {
        format!("{home_base}/*")
    } else {
        pattern.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{LINUX, MACOS};

    fn node(kind: NodeKind, size: u64, mtime: i64) -> Node {
        let mut n = Node::new("x".into(), kind);
        n.allocated = size;
        n.newest_mtime = mtime;
        n
    }

    #[test]
    fn builtin_rules_compile_with_unique_ids() {
        let rs = RuleSet::builtin_for(&MACOS).unwrap();
        assert!(rs.rules().len() > 30);
        let mut ids: Vec<_> = rs.rules().iter().map(|r| &r.def.id).collect();
        let n = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), n);
    }

    #[test]
    fn version_names_split() {
        assert_eq!(
            split_version("com.adobe.ccx.start-10.3.1"),
            Some(("com.adobe.ccx.start-", vec![10, 3, 1], ""))
        );
        assert_eq!(
            split_version("gradle-8.5-bin"),
            Some(("gradle-", vec![8, 5], "-bin"))
        );
        assert_eq!(
            split_version("157.0.8103.79"),
            Some(("", vec![157, 0, 8103, 79], ""))
        );
        assert_eq!(split_version("v18.17.0"), Some(("v", vec![18, 17], "")));
        assert_eq!(
            split_version("IntelliJIdea2024.1"),
            Some(("IntelliJIdea", vec![2024, 1], ""))
        );
        assert_eq!(
            split_version("ms-python.python-2024.2.1-darwin-arm64"),
            Some(("ms-python.python-", vec![2024, 2, 1], "-darwin-arm64"))
        );
        assert_eq!(split_version("1.2."), Some(("", vec![1, 2], ".")));
        assert_eq!(
            split_version("nightly-2024-09-01-aarch64-apple-darwin"),
            Some(("nightly-", vec![2024, 9, 1], "-aarch64-apple-darwin"))
        );
        // Same release, two spellings.
        assert_eq!(split_version("1.75.0-x"), split_version("1.75-x"));
        // A run that isn't a number falls back to an earlier one.
        assert_eq!(
            split_version("tool-1.2-build-3"),
            Some(("tool-", vec![1, 2], "-build-3"))
        );
        assert_eq!(split_version("Current"), None);
        assert_eq!(split_version("A"), None);
    }

    fn named(name: &str, kind: NodeKind) -> Node {
        let mut n = Node::new(name.into(), kind);
        n.allocated = 1 << 30;
        n
    }

    #[test]
    fn older_version_needs_a_newer_sibling_of_the_same_thing() {
        let rs = RuleSet::builtin_for(&MACOS).unwrap();
        let dir = "/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Framework.framework/Versions";
        let kids = vec![
            named("157.0.8103.79", NodeKind::Dir),
            named("158.0.8127.88", NodeKind::Dir),
            named("158.0.8127.89", NodeKind::Dir),
            named("Current", NodeKind::Link),
        ];
        let id = |n: &Node, sibs: &[Node]| {
            let p = format!("{dir}/{}", n.name);
            rs.rule_for_among(&p, &p, n, sibs, 0)
                .map(|(_, r)| r.def.id.as_str())
        };
        assert_eq!(id(&kids[0], &kids), Some("browser-old-versions"));
        assert_eq!(id(&kids[1], &kids), Some("browser-old-versions"));
        // The newest is the one in use; a link to it is not a version.
        assert_eq!(id(&kids[2], &kids), None);
        assert_eq!(id(&kids[3], &kids), None);
        // Without siblings the condition can't be checked, so nothing matches.
        assert_eq!(id(&kids[0], &[]), None);
        // An update still downloading next to the running version doesn't
        // make the running one old, nor does a newer copy that's not in use.
        let mut partial = kids.clone();
        partial[2].allocated = 1 << 20;
        assert_eq!(id(&kids[1], &partial), None);
        let mut used = kids.clone();
        used[1].newest_mtime = 100;
        assert_eq!(id(&used[1], &used), None);
        // An ordinary framework (`Versions/A`) has no version numbers.
        let a = vec![named("A", NodeKind::Dir), named("Current", NodeKind::Link)];
        assert_eq!(id(&a[0], &a), None);

        // Different things don't make each other old; numbers compare as numbers.
        let ext = "/Library/Application Support/Adobe/UXP/extensions";
        let kids = vec![
            named("com.adobe.ccx.start-9.1.1", NodeKind::Dir),
            named("com.adobe.ccx.start-10.16.4", NodeKind::Dir),
            named("com.adobe.other-11.0.0", NodeKind::Dir),
        ];
        let id = |n: &Node| {
            let p = format!("{ext}/{}", n.name);
            rs.rule_for_among(&p, &p, n, &kids, 0)
                .map(|(_, r)| r.def.id.as_str())
        };
        assert_eq!(id(&kids[0]), Some("adobe-uxp-old-extensions"));
        assert_eq!(id(&kids[1]), None);
        assert_eq!(id(&kids[2]), None);
    }

    #[test]
    fn new_generic_rules_match_standard_layouts() {
        let mac = RuleSet::builtin_for(&MACOS).unwrap();
        let linux = RuleSet::builtin_for(&LINUX).unwrap();
        let big = node(NodeKind::Dir, 5 << 30, 0);
        let id = |rs: &RuleSet, p: &str| rs.rule_for(p, &big, 0).map(|(_, r)| r.def.id.clone());
        let cases = [
            (
                &mac,
                "/Users/v/Library/Application Support/Google/Chrome/Default/Service Worker/CacheStorage",
                "browser-site-caches",
            ),
            (
                &mac,
                "/Users/v/Library/Application Support/BraveSoftware/Brave-Browser/Profile 1/Code Cache",
                "browser-site-caches",
            ),
            (
                &linux,
                "/home/v/.config/google-chrome/Default/Service Worker/CacheStorage",
                "browser-site-caches-linux",
            ),
            (
                &mac,
                "/Users/v/Library/Application Support/Adobe/CameraRaw/ModelZoo/CloudDownload",
                "adobe-ai-models",
            ),
            (
                &mac,
                "/Users/v/Library/Containers/com.apple.wallpaper.extension.aerials",
                "wallpaper-aerials",
            ),
            (
                &mac,
                "/Users/v/Library/Containers/com.apple.mediaanalysisd",
                "apple-app-containers",
            ),
            (
                &mac,
                "/Users/v/Library/Group Containers/group.com.apple.notes",
                "apple-app-containers",
            ),
            (&mac, "/private/var/vm", "sleep-and-swap"),
            (&mac, "/opt/homebrew", "homebrew"),
            (&linux, "/home/linuxbrew/.linuxbrew", "homebrew"),
            (
                &mac,
                "/System/Library/AssetsV2",
                "macos-downloadable-assets",
            ),
            (&mac, "/private/var/db/uuidtext", "unified-log"),
            (
                &mac,
                "/Users/v/.rustup/toolchains/stable-aarch64-apple-darwin/share/doc/rust",
                "rust-docs",
            ),
            (
                &linux,
                "/home/v/.rustup/toolchains/stable-x86_64-unknown-linux-gnu/share/doc/rust",
                "rust-docs",
            ),
        ];
        for (rs, p, want) in cases {
            assert_eq!(id(rs, p).as_deref(), Some(want), "{p}");
        }
        // Transcripts are claimed one file at a time, so a project's memory
        // folder is never part of the finding.
        let jsonl = node(NodeKind::File, 50 << 20, 0);
        let t = |rs: &RuleSet, p: &str| rs.rule_for(p, &jsonl, 0).map(|(_, r)| r.def.id.clone());
        assert_eq!(
            t(&mac, "/Users/v/.claude/projects/-Users-v-x/abc.jsonl").as_deref(),
            Some("claude-code-transcripts")
        );
        assert_eq!(
            t(&linux, "/home/v/.claude/projects/-home-v-x/abc.jsonl").as_deref(),
            Some("claude-code-transcripts")
        );
        assert_eq!(id(&mac, "/Users/v/.claude/projects"), None);
        assert_eq!(
            id(&mac, "/Users/v/.claude/projects/-Users-v-x/memory"),
            None
        );
        // Specific Containers rules still win over the Apple catch-all.
        assert_eq!(
            id(
                &mac,
                "/Users/v/Library/Containers/com.docker.docker/Data/vms"
            )
            .as_deref(),
            Some("docker-disk")
        );
        // Other vendors' containers are not Apple's.
        assert_eq!(
            id(&mac, "/Users/v/Library/Containers/com.example.app"),
            None
        );
    }

    #[test]
    fn specific_rules_win_over_generic() {
        let rs = RuleSet::builtin_for(&MACOS).unwrap();
        let big = node(NodeKind::Dir, 5 << 30, 0);
        let id = |p: &str| rs.rule_for(p, &big, 0).map(|(_, r)| r.def.id.as_str());

        assert_eq!(
            id("/Users/v/Lightroom/Lightroom Catalog-v13-3 Smart Previews.lrdata"),
            Some("lightroom-smart-previews")
        );
        assert_eq!(
            id("/Users/v/Lightroom/Lightroom Catalog-v13-3 Previews.lrdata"),
            Some("lightroom-previews")
        );
        assert_eq!(
            id("/Users/v/Library/Application Support/Claude/vm_bundles/claudevm.bundle"),
            Some("claude-vm-bundle")
        );
        assert_eq!(id("/Users/v/Library/Caches/Google"), Some("user-caches"));
        assert_eq!(id("/.adobeTemp"), Some("adobe-installer-leftovers"));
        assert_eq!(
            id("/Users/v/Library/Photos/Libraries/Syndication.photoslibrary"),
            Some("messages-shared-photos")
        );
        assert_eq!(
            id("/Users/v/Pictures/Photos Library.photoslibrary"),
            Some("photos-library")
        );
        // The current catalog's helper data is not an "old catalog".
        assert_eq!(
            id("/Users/v/Lightroom/Lightroom Catalog-v13-3 Helper.lrdata"),
            None
        );
        // `*` must not cross directories.
        assert_eq!(id("/Users/v/Library/Caches/Google/Chrome"), None);
    }

    #[test]
    fn conditions_apply() {
        let rs = RuleSet::builtin_for(&MACOS).unwrap();
        let now = 1_800_000_000;
        let dmg = "/Users/v/Downloads/Thing.dmg";
        let id = |n: &Node| rs.rule_for(dmg, n, now).map(|(_, r)| r.def.id.clone());

        // Fresh installer: too new for either Downloads rule.
        assert_eq!(id(&node(NodeKind::File, 300 << 20, now - DAY)), None);
        // Month-old installer with no recorded source.
        assert_eq!(
            id(&node(NodeKind::File, 300 << 20, now - 30 * DAY)).as_deref(),
            Some("installer-unknown-source")
        );
        // Compressed data is not an "installer": it goes to review.
        let archive = node(NodeKind::File, 200 << 20, now - 60 * DAY);
        let (_, r) = rs
            .rule_for("/Users/v/Downloads/scan.tif.gz", &archive, now)
            .unwrap();
        assert_eq!(
            (r.def.id.as_str(), r.def.safety),
            ("downloaded-archives", Safety::Review)
        );
        // Too small for any rule.
        assert_eq!(id(&node(NodeKind::File, 1 << 20, now - 30 * DAY)), None);
        // Library is excluded from the generic large-file rule.
        let old_big = node(NodeKind::File, 4 << 30, now - 800 * DAY);
        assert!(
            rs.rule_for("/Users/v/Library/Foo/huge.bin", &old_big, now)
                .is_none()
        );
        assert_eq!(
            rs.rule_for("/Users/v/Movies/old.mov", &old_big, now)
                .map(|(_, r)| r.def.id.as_str()),
            Some("large-old-files")
        );
    }

    #[test]
    fn sibling_condition_checks_the_filesystem() {
        let dir = std::env::temp_dir().join(format!("diskwise-sibling-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("target")).unwrap();
        let src = r#"
            [[rule]]
            id = "t"
            title = "t"
            match = ["**/target"]
            sibling = "Cargo.toml"
            min_size = "0"
            category = "developer"
            safety = "safe"
            action = "trash"
            why = ""
            how = ""
        "#;
        let rs = RuleSet::from_sources(&MACOS, &[("test", src)]).unwrap();
        let target = dir.join("target").display().to_string();
        let n = node(NodeKind::Dir, 1, 0);
        assert!(rs.rule_for(&target, &n, 0).is_none());
        std::fs::write(dir.join("Cargo.toml"), "").unwrap();
        assert!(rs.rule_for(&target, &n, 0).is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn installers_split_by_download_source() {
        use crate::provenance::set_download_urls;
        let now = 1_800_000_000;
        // The download source is read from the real file, so point the built-in
        // ~/Downloads rules at a temporary folder and create real files there.
        let downloads = std::env::temp_dir().join(format!("diskwise-dl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&downloads);
        std::fs::create_dir_all(&downloads).unwrap();
        let rerooted: Vec<String> = platform::CURRENT
            .builtin_rule_sources()
            .iter()
            .map(|(_, text)| text.replace("~/Downloads", &downloads.display().to_string()))
            .collect();
        let sources: Vec<(&str, &str)> =
            rerooted.iter().map(|t| ("rerooted", t.as_str())).collect();
        let rs = RuleSet::from_sources(platform::CURRENT, &sources).unwrap();

        let rule_for = |name: &str, urls: &[&str]| -> String {
            let f = downloads.join(name);
            std::fs::write(&f, b"x").unwrap();
            if !urls.is_empty() && !set_download_urls(&f, urls) {
                return "no-xattr-support".into();
            }
            let n = node(NodeKind::File, 300 << 20, now - 30 * DAY);
            rs.rule_for(&f.display().to_string(), &n, now)
                .map(|(_, r)| r.def.id.clone())
                .unwrap_or_default()
        };

        if rule_for("Probe.dmg", &["https://example.com/p.dmg"]) == "no-xattr-support" {
            eprintln!(
                "skipping: no extended attribute support in {}",
                downloads.display()
            );
            std::fs::remove_dir_all(&downloads).unwrap();
            return;
        }
        assert_eq!(
            rule_for(
                "Game.dmg",
                &[
                    "https://dl.humble.com/g/Game.dmg?gamekey=K",
                    "https://www.humblebundle.com/downloads"
                ]
            ),
            "installer-purchased"
        );
        assert_eq!(
            rule_for(
                "Chrome.dmg",
                &["https://dl.google.com/chrome/googlechrome.dmg"]
            ),
            "installer-vendor"
        );
        // A CDN host doesn't match, but the referring page does.
        assert_eq!(
            rule_for(
                "Epic.dmg",
                &[
                    "https://epicgames-download1.akamaized.net/x.dmg",
                    "https://www.unrealengine.com/"
                ]
            ),
            "installer-vendor"
        );
        assert_eq!(rule_for("Mystery.dmg", &[]), "installer-unknown-source");
        assert_eq!(
            rule_for(
                "Indie.dmg",
                &["https://downloads.tinystudio.example/indie.dmg"]
            ),
            "installer-unknown-source"
        );
        std::fs::remove_dir_all(&downloads).unwrap();
    }

    #[test]
    fn linux_rules() {
        let rs = RuleSet::builtin_for(&LINUX).unwrap();
        let now = 1_800_000_000;
        let big = node(NodeKind::Dir, 5 << 30, now);
        let id = |p: &str| rs.rule_for(p, &big, now).map(|(_, r)| r.def.id.clone());

        assert_eq!(id("/var/cache/apt/archives").as_deref(), Some("apt-cache"));
        assert_eq!(id("/var/log/journal").as_deref(), Some("systemd-journal"));
        assert_eq!(id("/var/log/nginx").as_deref(), Some("linux-logs"));
        assert_eq!(
            id("/home/v/.cache/pip").as_deref(),
            Some("package-manager-caches")
        );
        // Specific common rules beat the Linux catch-all `~/.cache/*`, although the
        // Linux file comes first: that's what `fallback` is for.
        assert_eq!(
            id("/home/v/.cache/huggingface").as_deref(),
            Some("ml-models")
        );
        assert_eq!(
            id("/home/v/.cache/thumbnails").as_deref(),
            Some("linux-user-cache")
        );
        // macOS paths mean nothing here.
        assert_eq!(id("/Users/v/Library/Caches/Google"), None);
        let deb = node(NodeKind::File, 300 << 20, now - 30 * 86_400);
        assert_eq!(
            rs.rule_for("/home/v/Downloads/tool.deb", &deb, now)
                .map(|(_, r)| r.def.id.as_str()),
            Some("installer-unknown-source")
        );
    }

    /// Commands must be in backticks so the apps can show them as code (with a
    /// Copy button in the desktop app). Catches e.g. "then run: sudo rm -rf …".
    #[test]
    fn commands_are_in_backticks() {
        const COMMANDS: [&str; 22] = [
            "sudo",
            "defaults",
            "docker",
            "journalctl",
            "flatpak",
            "apt",
            "dnf",
            "pacman",
            "paccache",
            "xcrun",
            "tmutil",
            "snap",
            "systemctl",
            "cargo",
            "npm",
            "uv",
            "ollama",
            "pip",
            "python",
            "brew",
            "coredumpctl",
            "rm",
        ];
        let mut bad = Vec::new();
        for p in [&MACOS, &LINUX] {
            for r in RuleSet::builtin_for(p).unwrap().rules() {
                for (field, text) in [
                    ("how", Some(&r.def.how)),
                    ("prevent", r.def.prevent.as_ref()),
                ] {
                    let Some(text) = text else { continue };
                    // Drop the backticked parts, then look for "<command> <argument>".
                    let outside: String = text.split('`').step_by(2).collect::<Vec<_>>().join(" ");
                    let words: Vec<&str> = outside.split_whitespace().collect();
                    for pair in words.windows(2) {
                        let next = pair[1].chars().next().unwrap_or(' ');
                        if COMMANDS.contains(&pair[0]) && (next.is_ascii_lowercase() || next == '-')
                        {
                            bad.push(format!("{} {field}: {:?}", r.def.id, text));
                        }
                    }
                }
            }
        }
        bad.dedup();
        assert!(
            bad.is_empty(),
            "commands outside backticks:\n{}",
            bad.join("\n")
        );
    }

    #[test]
    fn fallback_rules_sort_after_specific_ones() {
        for p in [&MACOS, &LINUX] {
            let rs = RuleSet::builtin_for(p).unwrap();
            let first_fallback = rs.rules().iter().position(|r| r.def.fallback).unwrap();
            assert!(
                rs.rules()[first_fallback..].iter().all(|r| r.def.fallback),
                "{}",
                p.os
            );
        }
    }

    #[test]
    fn disk_conditions_use_the_real_path() {
        let dir = std::env::temp_dir().join(format!("diskwise-fspath-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("proj/target")).unwrap();
        std::fs::write(dir.join("proj/Cargo.toml"), "").unwrap();
        let src = r#"
            [[rule]]
            id = "t"
            title = "t"
            match = ["/shown/proj/target"]
            sibling = "Cargo.toml"
            min_size = "0"
            category = "developer"
            safety = "safe"
            action = "trash"
            why = ""
            how = ""
        "#;
        let rs = RuleSet::from_sources(&MACOS, &[("test", src)]).unwrap();
        let n = node(NodeKind::Dir, 1, 0);
        let real = dir.join("proj/target").display().to_string();
        // The display path has no Cargo.toml next to it on disk; the real one does.
        assert!(rs.rule_for("/shown/proj/target", &n, 0).is_none());
        assert!(rs.rule_for_at("/shown/proj/target", &real, &n, 0).is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn build_output_rules() {
        let dir = std::env::temp_dir().join(format!("diskwise-build-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mk = |p: &str| std::fs::create_dir_all(dir.join(p)).unwrap();
        let touch = |p: &str| std::fs::write(dir.join(p), "").unwrap();
        mk("rust/target");
        touch("rust/Cargo.toml");
        mk("gradle/build");
        touch("gradle/build.gradle.kts");
        mk("cmake/build");
        touch("cmake/build/CMakeCache.txt");
        mk("godot/build");
        touch("godot/project.godot");
        mk("tool/cache");
        touch("tool/cache/CACHEDIR.TAG");
        mk("plain/stuff");

        let rs = RuleSet::builtin_for(&MACOS).unwrap();
        let now = 1_800_000_000;
        // Rules match the path shown (in a home folder); disk checks use the real one.
        let id = |p: &str, mtime: i64| {
            let n = node(NodeKind::Dir, 5 << 30, mtime);
            let real = dir.join(p).display().to_string();
            rs.rule_for_at(&format!("/Users/v/Development/{p}"), &real, &n, now)
                .map(|(_, r)| (r.def.id.clone(), r.def.safety))
        };
        let dormant = now - 60 * DAY;
        let fresh = now - DAY;
        assert_eq!(
            id("rust/target", dormant),
            Some(("rust-target".into(), Safety::Safe))
        );
        assert_eq!(
            id("rust/target", fresh),
            Some(("rust-target-active".into(), Safety::Caution))
        );
        // Any of a list of siblings will do.
        assert_eq!(
            id("gradle/build", fresh).map(|(i, _)| i).as_deref(),
            Some("build-output-gradle")
        );
        assert_eq!(
            id("cmake/build", fresh).map(|(i, _)| i).as_deref(),
            Some("build-output-cmake")
        );
        // A build/ folder nothing says is rebuildable (Godot's exports) isn't
        // claimed, nor taken for known (it stays for the "Unrecognized" list).
        assert_eq!(id("godot/build", dormant), None);
        let known = |p: &str| {
            let real = dir.join(p).display().to_string();
            rs.recognizes(&format!("/Users/v/Development/{p}"), &real, NodeKind::Dir)
        };
        assert!(!known("godot/build"));
        assert!(known("rust/target"));
        // The Gradle home isn't a project's build output, even next to a build.gradle.
        mk("home/.gradle");
        touch("home/build.gradle");
        let n = node(NodeKind::Dir, 5 << 30, fresh);
        let real = dir.join("home/.gradle").display().to_string();
        assert!(rs.rule_for_at("/Users/v/.gradle", &real, &n, now).is_none());
        // A tagged cache in iCloud Drive isn't suggested: trashing it deletes it everywhere.
        let real = dir.join("tool/cache").display().to_string();
        assert!(
            rs.rule_for_at("/Users/v/Library/Mobile Documents/x/cache", &real, &n, now)
                .is_none()
        );
        assert_eq!(
            id("tool/cache", fresh).map(|(i, _)| i).as_deref(),
            Some("cachedir-tag")
        );
        assert_eq!(id("plain/stuff", dormant), None);
        // `contains` only applies to folders.
        let f = node(NodeKind::File, 5 << 30, fresh);
        let real = dir.join("tool/cache").display().to_string();
        assert!(
            rs.rule_for_at("/Users/v/Development/tool/cache", &real, &f, now)
                .is_none()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn recognizes_checks_contains() {
        let dir = std::env::temp_dir().join(format!("diskwise-recog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("tagged")).unwrap();
        std::fs::create_dir_all(dir.join("plain")).unwrap();
        std::fs::write(dir.join("tagged/CACHEDIR.TAG"), "").unwrap();
        let src = format!(
            r#"
            [[rule]]
            id = "t"
            title = "t"
            match = ["{}/**"]
            kind = "dir"
            contains = "CACHEDIR.TAG"
            sibling = ["a", "b"]
            category = "cache"
            safety = "caution"
            action = "trash"
            why = ""
            how = ""
        "#,
            dir.display()
        );
        let rs = RuleSet::from_sources(&MACOS, &[("test", &src)]).unwrap();
        let p = |n: &str| dir.join(n).display().to_string();
        // A catch-all pattern with `contains` doesn't make every folder known.
        // Neither `a` nor `b` is next to them yet.
        assert!(!rs.recognizes(&p("tagged"), &p("tagged"), NodeKind::Dir));
        std::fs::write(dir.join("b"), "").unwrap();
        assert!(rs.recognizes(&p("tagged"), &p("tagged"), NodeKind::Dir));
        assert!(!rs.recognizes(&p("plain"), &p("plain"), NodeKind::Dir));
        // Disk checks use the real path, not the one shown.
        assert!(!rs.recognizes("/shown/tagged", &p("tagged"), NodeKind::Dir));
        assert_eq!(rs.rules()[0].def.sibling, ["a", "b"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn user_rule_overrides_builtin_by_id() {
        let user = r#"
            [[rule]]
            id = "user-caches"
            title = "Mine"
            match = ["~/Library/Caches/*"]
            category = "cache"
            safety = "review"
            action = "info"
            why = ""
            how = ""
        "#;
        let rs = RuleSet::with_user_rules(&MACOS, "user", user).unwrap();
        let (_, r) = rs
            .rule_for(
                "/Users/v/Library/Caches/X",
                &node(NodeKind::Dir, 1 << 30, 0),
                0,
            )
            .unwrap();
        assert_eq!(r.def.title, "Mine");
    }
}
