//! Full Disk Access on macOS: whether diskwise has it, and the shortest way
//! to grant it. macOS never lets a program grant it to itself (only the
//! person, or a company's device management), so the most diskwise can do is
//! open the right page of System Settings and show the app to drag into it.

use std::path::{Path, PathBuf};
use std::process::Command;

/// System Settings → Privacy & Security → Full Disk Access (macOS 13+).
pub const SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_AllFiles";
/// The same page's older address (macOS 12 and earlier).
const OLD_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles";

/// Whether this process can read what Full Disk Access guards. `None` when
/// it can't tell (not macOS, or none of the guarded folders exist).
pub fn granted() -> Option<bool> {
    crate::schedule::full_disk_access()
}

/// The app this process was started from (a terminal app, usually): its
/// name and where it is. macOS passes the launching app's bundle id down to
/// the processes it starts.
pub fn launched_from() -> Option<(String, PathBuf)> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let id = std::env::var("__CFBundleIdentifier").ok()?;
    app_for_bundle_id(&id)
}

/// Where the app with this bundle id is installed, and its name.
fn app_for_bundle_id(id: &str) -> Option<(String, PathBuf)> {
    // Only plain bundle ids: the id goes into an AppleScript string.
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c))
    {
        return None;
    }
    let out = Command::new("osascript")
        .args([
            "-e",
            &format!("POSIX path of (path to application id \"{id}\")"),
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let path = PathBuf::from(
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .trim_end_matches('/'),
    );
    let name = path.file_stem()?.to_string_lossy().into_owned();
    Some((name, path))
}

/// The `.app` bundle a program is inside, if any (the desktop app's binary
/// is `diskwise.app/Contents/MacOS/diskwise-app`).
pub fn bundle_of(program: &Path) -> Option<PathBuf> {
    program
        .ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .map(Path::to_path_buf)
}

/// Open the Full Disk Access page and, if given, show `app` selected in
/// Finder, ready to drag into the list.
pub fn open_settings(app: Option<&Path>) -> Result<(), String> {
    if !cfg!(target_os = "macos") {
        return Err("Full Disk Access is a macOS setting".into());
    }
    let open = |url| {
        Command::new("open")
            .arg(url)
            .status()
            .is_ok_and(|s| s.success())
    };
    let ok = open(SETTINGS_URL) || open(OLD_SETTINGS_URL);
    if !ok {
        return Err("couldn't open System Settings".into());
    }
    if let Some(app) = app {
        let _ = Command::new("open").arg("-R").arg(app).status();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_bundle_a_program_is_in() {
        assert_eq!(
            bundle_of(Path::new(
                "/Applications/diskwise.app/Contents/MacOS/diskwise-app"
            )),
            Some(PathBuf::from("/Applications/diskwise.app"))
        );
        assert_eq!(bundle_of(Path::new("/Users/v/.local/bin/diskwise")), None);
    }

    #[test]
    fn odd_bundle_ids_are_never_put_into_a_script() {
        assert_eq!(app_for_bundle_id("com.x\" & do shell script \"rm"), None);
        assert_eq!(app_for_bundle_id(""), None);
    }
}
