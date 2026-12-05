//! "Over time": the findings that come from when things changed rather than
//! what they are: what grew since an earlier scan, older versions of files,
//! and cold data. One check for both UIs, and the wording they show in the
//! Suggestions totals (kept here so the TUI and the desktop app say the same).

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::dupes::Prefs;
use crate::model::Snapshot;
use crate::settings::{Checks, Settings};
use crate::{cold, history, human_bytes, versions};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OverTime {
    /// None when there's no earlier scan of this folder made the same way.
    pub growth: Option<history::Growth>,
    /// Size over time, when there are scans from at least two earlier days.
    pub trend: Option<history::Trend>,
    pub versions: versions::Report,
    pub cold: cold::Report,
    /// Ages for cold data count from this (the scan time).
    pub min_age_days: u32,
    /// Which parts are on (Settings): an off part is empty, and says so.
    pub checks: Checks,
}

/// Run all three over `snap` (a live scan of this machine), as `settings`
/// say. `history_dir`: where earlier scans are kept (None: no growth).
pub fn check(
    snap: &Snapshot,
    prefs: &Prefs,
    settings: &Settings,
    history_dir: Option<&Path>,
) -> OverTime {
    let opts = settings.cold_options();
    let on = &settings.checks;
    OverTime {
        growth: history_dir
            .filter(|_| on.growth)
            .and_then(|d| history::baseline(d, snap))
            .map(|old| history::compare(&old, snap, settings.min_change())),
        trend: history_dir.filter(|_| on.growth).and_then(|d| {
            history::trend(
                d,
                snap,
                settings.growth.trend_days,
                10,
                settings.min_change(),
            )
        }),
        versions: if on.versions {
            versions::find(snap, prefs)
        } else {
            Default::default()
        },
        cold: if on.cold {
            cold::find(snap, snap.scanned_at, opts, prefs)
        } else {
            Default::default()
        },
        min_age_days: opts.min_age_days,
        checks: on.clone(),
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
pub fn growth_line(g: &history::Growth, min_change: u64) -> String {
    let since = short_date(g.since, g.now);
    let net = g.delta();
    if net.unsigned_abs() < min_change && g.grew.is_empty() {
        return match readable_short(
            g.now_readable_bytes as i64 - g.not_readable_bytes as i64,
            min_change,
        ) {
            Some(note) => format!("About the same size as on {since}; {note}."),
            None => format!("About the same size as on {since}."),
        };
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
    if let Some(note) = readable_short(
        g.now_readable_bytes as i64 - g.not_readable_bytes as i64,
        min_change,
    ) {
        line.push_str(&format!("; {note}"));
    }
    line.push('.');
    line
}

/// The Over time note about folders a scan couldn't read: the folders by
/// name since the earlier scan, else (with a trend) the amount over the period.
pub fn unseen_note(ot: &OverTime, min_change: u64) -> Option<String> {
    ot.growth
        .as_ref()
        .and_then(|g| readable_note(g, min_change))
        .or_else(|| {
            let short = readable_short(ot.trend.as_ref()?.unseen, min_change)?;
            let mut c = short.chars();
            Some(format!("{}{}.", c.next()?.to_uppercase(), c.as_str()))
        })
}

/// In short, what one of the scans couldn't read (`net`: what the later one
/// could read and the earlier couldn't, less the other way round), when
/// it's enough to matter.
pub fn readable_short(net: i64, min_change: u64) -> Option<String> {
    (net.unsigned_abs() >= min_change.max(1)).then(|| {
        if net > 0 {
            format!(
                "not counting {} diskwise couldn't read before",
                human_bytes(net as u64)
            )
        } else {
            format!(
                "not counting {} diskwise couldn't read this time",
                human_bytes(net.unsigned_abs())
            )
        }
    })
}

/// What one of the two scans couldn't read, when it's enough to matter: it
/// isn't counted as growth or freed space.
pub fn readable_note(g: &history::Growth, min_change: u64) -> Option<String> {
    let min = min_change.max(1);
    fn which(v: &[history::Change]) -> String {
        match v {
            [] => "folders".into(),
            [one] => tilde(&one.path),
            [one, rest @ ..] => format!(
                "{} and {} more folder{}",
                tilde(&one.path),
                rest.len(),
                if rest.len() == 1 { "" } else { "s" }
            ),
        }
    }
    let mut parts = Vec::new();
    if g.now_readable_bytes >= min {
        parts.push(format!(
            "Not counted as growth: {} in {} that diskwise couldn't read before.",
            human_bytes(g.now_readable_bytes),
            which(&g.now_readable)
        ));
    }
    if g.not_readable_bytes >= min {
        parts.push(format!(
            "Not counted as freed: {} in {} that diskwise couldn't read this time.",
            human_bytes(g.not_readable_bytes),
            which(&g.not_readable)
        ));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// The growth line when there are days of history: the change over the
/// period and its biggest grower.
pub fn trend_line(t: &history::Trend) -> Option<String> {
    let (first, last) = (*t.total.first()?, *t.total.last()?);
    let days = ((t.at.last()? - t.at.first()?) + 43_200) / 86_400;
    let net = last as i64 - first as i64;
    let mut line = if net < 0 {
        format!("{} freed over {days} days", human_bytes(net.unsigned_abs()))
    } else {
        format!("{} over {days} days", signed(net))
    };
    if let Some(s) = t.series.first() {
        line.push_str(&if net < 0 {
            format!(", though {} grew ({})", tilde(&s.path), signed(s.delta()))
        } else {
            format!(", most of it in {} ({})", tilde(&s.path), signed(s.delta()))
        });
    }
    if let Some(note) = readable_short(t.unseen, history::DEFAULT_MIN_CHANGE) {
        line.push_str(&format!("; {note}"));
    }
    line.push('.');
    Some(line)
}

/// The Suggestions line about growth: the trend if there's one, else the
/// change since the earlier scan.
pub fn growth_summary(ot: &OverTime, min_change: u64) -> Option<String> {
    ot.trend
        .as_ref()
        .and_then(trend_line)
        .or_else(|| ot.growth.as_ref().map(|g| growth_line(g, min_change)))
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
            ..Default::default()
        };
        let l = growth_line(&g, 100_000_000);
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
        assert!(growth_line(&same, 100_000_000).starts_with("About the same size as on "));
        // Smaller overall, though something grew: never "most of the growth".
        let freed = history::Growth {
            after: 400_000_000,
            ..same.clone()
        };
        let freed = history::Growth {
            grew: g_grew(),
            ..freed
        };
        let l = growth_line(&freed, 100_000_000);
        assert!(l.starts_with("600.0 MB freed since "), "{l}");
        assert!(
            l.contains(", though /srv/Photos/2026 grew (+3.0 GB)."),
            "{l}"
        );
        assert_eq!(signed(-1_500_000_000), "-1.5 GB");
        let t = history::Trend {
            at: vec![0, 86_400, 20 * 86_400],
            total: vec![1_000_000_000, 2_000_000_000, 8_600_000_000],
            series: vec![history::Series {
                path: "/srv/b".into(),
                sizes: vec![0, 1, 2_600_000_000],
            }],
            unseen: 0,
        };
        assert_eq!(
            trend_line(&t).unwrap(),
            "+7.6 GB over 20 days, most of it in /srv/b (+2.6 GB)."
        );
    }
}
