//! "Over time": the findings that come from when things changed rather than
//! what they are: what grew since an earlier scan, older versions of files,
//! and cold data. One check for both UIs, and the wording they show in the
//! Suggestions totals (kept here so the TUI and the desktop app say the same).

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::dupes::Prefs;
use crate::model::Snapshot;
use crate::{cold, history, human_bytes, versions};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OverTime {
    /// None when there's no earlier scan of this folder made the same way.
    pub growth: Option<history::Growth>,
    pub versions: versions::Report,
    pub cold: cold::Report,
    /// Ages for cold data count from this (the scan time).
    pub min_age_days: u32,
}

/// Run all three over `snap` (a live scan of this machine). `history_dir`:
/// where earlier scans are kept (None: no growth).
pub fn check(snap: &Snapshot, prefs: &Prefs, history_dir: Option<&Path>) -> OverTime {
    let opts = cold::Options::default();
    OverTime {
        growth: history_dir
            .and_then(|d| history::baseline(d, snap))
            .map(|old| history::compare(&old, snap, history::DEFAULT_MIN_CHANGE)),
        versions: versions::find(snap, prefs),
        cold: cold::find(snap, snap.scanned_at, opts, prefs),
        min_age_days: opts.min_age_days,
    }
}

/// `~/Photos` for paths in this user's home folder.
pub fn tilde(path: &str) -> String {
    match std::env::var("HOME") {
        Ok(h) if h.len() > 1 => match path.strip_prefix(h.trim_end_matches('/')) {
            Some("") => "~".into(),
            Some(rest) if rest.starts_with('/') => format!("~{rest}"),
            _ => path.to_string(),
        },
        _ => path.to_string(),
    }
}

/// `+3.2 GB` / `-1.0 GB`.
pub fn signed(delta: i64) -> String {
    if delta < 0 {
        format!("-{}", human_bytes(delta.unsigned_abs()))
    } else {
        format!("+{}", human_bytes(delta as u64))
    }
}

/// `21 Nov` (with the year if it isn't this one).
pub fn short_date(at: i64, now: i64) -> String {
    let fmt = if crate::local_time(at, "%Y") == crate::local_time(now, "%Y") {
        "%e %b"
    } else {
        "%e %b %Y"
    };
    crate::local_time(at, fmt).trim().to_string()
}

/// One line for the Suggestions totals.
pub fn growth_line(g: &history::Growth) -> String {
    let since = short_date(g.since, g.now);
    let net = g.after as i64 - g.before as i64;
    if net.unsigned_abs() < history::DEFAULT_MIN_CHANGE && g.grew.is_empty() {
        return format!("About the same size as on {since}.");
    }
    let mut line = if net < 0 {
        format!("{} freed since {since}", human_bytes(net.unsigned_abs()))
    } else {
        format!("{} since {since}", signed(net))
    };
    if let Some(top) = g.grew.first() {
        let (path, delta) = (tilde(&top.path), signed(top.delta()));
        line.push_str(&if net < 0 {
            format!(", though {path} grew ({delta})")
        } else {
            format!(", most of the growth in {path} ({delta})")
        });
    }
    line.push('.');
    line
}

pub fn versions_line(r: &versions::Report) -> Option<String> {
    let n = r.groups.len();
    (n > 0).then(|| {
        format!(
            "{} in older versions of {n} file{}.",
            human_bytes(r.older()),
            if n == 1 { "" } else { "s" }
        )
    })
}

pub fn cold_line(r: &cold::Report, min_age_days: u32) -> Option<String> {
    let area = r.areas.first()?;
    let years = min_age_days as f64 / 365.0;
    let years = if years.fract().abs() < 0.05 {
        format!("{years:.0}")
    } else {
        format!("{years:.1}")
    };
    let most = if r.areas.len() > 1 && area.allocated * 2 > r.total() {
        format!(", most of it in {}", tilde(&area.path))
    } else if r.areas.len() == 1 {
        format!(", in {}", tilde(&area.path))
    } else {
        String::new()
    };
    Some(format!(
        "{} unchanged for {years}+ years{most}: could be archived elsewhere.",
        human_bytes(r.total())
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g_grew() -> Vec<history::Change> {
        vec![history::Change {
            path: "/srv/Photos/2026".into(),
            is_dir: true,
            before: 0,
            after: 3_000_000_000,
            parts: vec![],
        }]
    }

    #[test]
    fn lines() {
        let g = history::Growth {
            since: 0,
            now: 86_400,
            before: 1_000_000_000,
            after: 4_200_000_000,
            grew: vec![history::Change {
                path: "/srv/Photos/2026".into(),
                is_dir: true,
                before: 0,
                after: 3_000_000_000,
                parts: vec![],
            }],
            shrank: vec![],
        };
        let l = growth_line(&g);
        assert!(l.starts_with("+3.2 GB since "), "{l}");
        assert!(
            l.ends_with("most of the growth in /srv/Photos/2026 (+3.0 GB)."),
            "{l}"
        );
        let same = history::Growth {
            after: 1_000_000_100,
            grew: vec![],
            ..g.clone()
        };
        assert!(growth_line(&same).starts_with("About the same size as on "));
        // Smaller overall, though something grew: never "most of the growth".
        let freed = history::Growth {
            after: 400_000_000,
            ..same.clone()
        };
        let freed = history::Growth {
            grew: g_grew(),
            ..freed
        };
        let l = growth_line(&freed);
        assert!(l.starts_with("600.0 MB freed since "), "{l}");
        assert!(
            l.contains(", though /srv/Photos/2026 grew (+3.0 GB)."),
            "{l}"
        );
        assert_eq!(signed(-1_500_000_000), "-1.5 GB");
    }
}
