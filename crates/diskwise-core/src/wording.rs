//! What the TUI and the desktop app say around a move to the Trash: refusals,
//! warnings and results. One copy, so the two never drift apart. How to scan
//! again (a key or a button) is each app's own and follows these sentences.

use crate::human_bytes;
use crate::rules::{Action, Safety};
use crate::suggest::Finding;

/// Title for a move that `actions::check_trash` refuses.
pub const CANT_TRASH: &str = "Can't move this to the Trash";

/// Title and body when the scan shown is a saved one, not live.
pub const SAVED_SCAN_TITLE: &str = "Scan again first";
pub const SAVED_SCAN: &str = "This is a saved scan. It may be out of date or from another machine, so diskwise won't move anything to the Trash from it.";

/// Warning for moving a link, which frees almost nothing.
pub fn link_warning(points_to: &str) -> String {
    format!(
        "This is a link. Only the link is moved to the Trash, not {points_to}, so this frees almost no space."
    )
}

/// Warning for an item no suggestion covers.
pub fn uncovered_warning(in_home: bool) -> String {
    if in_home {
        "No suggestion covers this item. Make sure you don't need it.".into()
    } else {
        "This is outside your home folder and no suggestion covers it. Apps and system tools may depend on it: only continue if you know what it is.".into()
    }
}

/// Why a suggestion's items can't be moved to the Trash from diskwise, and
/// what to do instead.
pub fn refusal(f: &Finding) -> String {
    let why = match f.action {
        Action::InApp => {
            "This should be cleared from inside the app that owns it, or the app may get confused or put it straight back."
        }
        Action::Admin => {
            "This is owned by the system and needs your admin password, so diskwise won't touch it."
        }
        Action::Info => "There's nothing here to delete: this explains where space went.",
        _ => "diskwise won't move this to the Trash.",
    };
    format!("{why}\n\nWhat to do: {}", f.how)
}

/// What to check before moving an item `f` covers (`direct`: the item is one
/// of the suggestion's own, not something inside one).
pub fn warning_for(f: &Finding, direct: bool) -> Option<String> {
    let inside = if direct {
        String::new()
    } else {
        format!(" (this is inside \"{}\")", f.title)
    };
    match (f.safety, f.action) {
        (_, Action::Archive) => Some(format!("Your data{inside}: back it up first. {}", f.how)),
        (Safety::Review, _) => Some(format!("Review first{inside}: {}", f.how)),
        (Safety::Caution, _) => Some(format!("Before you confirm{inside}: {}", f.how)),
        (Safety::Safe, _) => None,
    }
}

/// Title and body when none of a suggestion's items may be moved (`why`:
/// the first refusal).
pub const NOTHING_TO_MOVE: &str = "Nothing to move";
pub fn none_movable(why: &str) -> String {
    format!("diskwise can't move any of these items. {why}")
}

/// A suggestion's warning, plus the items left out of the move (refused).
pub fn with_left_out<'a>(
    warning: Option<String>,
    left_out: impl IntoIterator<Item = &'a str>,
) -> Option<String> {
    let left: Vec<&str> = left_out.into_iter().collect();
    if left.is_empty() {
        return warning;
    }
    let note = format!("Left out: {}.", left.join(", "));
    Some(match warning {
        Some(w) => format!("{w} {note}"),
        None => note,
    })
}

/// After moving items to the Trash (failures are reported by each app).
pub fn moved(count: usize, bytes: u64) -> String {
    if count == 0 {
        return "Nothing was moved.".into();
    }
    format!(
        "Moved {} ({}) to the Trash. The space comes back when you empty the Trash.",
        plural(count, "item", "items"),
        human_bytes(bytes)
    )
}

/// After acting on duplicate copies: `trashed` moved, `stored` stored once.
pub fn dupes_done(trashed: usize, stored: usize, freed: u64) -> String {
    let mut parts = Vec::new();
    if trashed > 0 {
        parts.push(format!(
            "moved {} to the Trash",
            plural(trashed, "copy", "copies")
        ));
    }
    if stored > 0 {
        parts.push(format!("stored {} once", plural(stored, "copy", "copies")));
    }
    if parts.is_empty() {
        return "Nothing was changed.".into();
    }
    let mut m = parts.join(" and ");
    m[..1].make_ascii_uppercase();
    let when = if trashed > 0 {
        " once the Trash is emptied"
    } else {
        ""
    };
    format!("{m}: {} freed{when}.", human_bytes(freed))
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results() {
        assert_eq!(moved(0, 0), "Nothing was moved.");
        assert!(moved(1, 2_000_000).starts_with("Moved 1 item (2.0 MB) to the Trash."));
        assert!(moved(3, 0).starts_with("Moved 3 items "));
        assert_eq!(dupes_done(0, 0, 0), "Nothing was changed.");
        assert_eq!(
            dupes_done(2, 1, 3_000_000),
            "Moved 2 copies to the Trash and stored 1 copy once: 3.0 MB freed once the Trash is emptied."
        );
        assert_eq!(
            dupes_done(0, 2, 1_000),
            "Stored 2 copies once: 1.0 KB freed."
        );
        assert_eq!(with_left_out(None, []), None);
        assert_eq!(
            with_left_out(Some("Careful.".into()), ["/a", "/b"]).as_deref(),
            Some("Careful. Left out: /a, /b.")
        );
    }
}
