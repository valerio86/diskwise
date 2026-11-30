//! Daily snapshots: a job the system runs once a day that scans the chosen
//! folders and keeps each scan in the history (`history`), so growth can be
//! followed over time without opening diskwise.
//!
//! - macOS: a launchd agent (`~/Library/LaunchAgents/<LABEL>.plist`). launchd,
//!   unlike cron, runs a job that was due while the Mac slept once it wakes.
//!   Background priority and low-priority I/O.
//! - Linux: a systemd user timer (`~/.config/systemd/user/`), `Persistent=true`
//!   for the same catch-up, idle I/O.
//!
//! The job runs whichever program installed it (`diskwise snapshot`, or the
//! desktop app with `--snapshot`). On macOS that program needs its own Full
//! Disk Access: a background job doesn't inherit the terminal's. Every run
//! records what happened (`last_run`), including whether it could read
//! protected folders, so the UIs can say what to fix.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::settings::{Settings, parse_time};

/// launchd label / systemd unit name. Generic: no user or machine in it.
pub const LABEL: &str = "io.github.diskwise.snapshot";
const UNIT: &str = "diskwise-snapshot";

/// Is the job installed, when, and what it runs; plus the last run.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Status {
    pub installed: bool,
    /// `HH:MM`, as installed.
    pub time: Option<String>,
    /// The program the job runs.
    pub program: Option<String>,
    /// The program isn't there any more (moved, rebuilt elsewhere).
    pub program_missing: bool,
    pub last: Option<LastRun>,
    /// Scheduling isn't available here, and why.
    pub unsupported: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LastRun {
    pub at: i64,
    pub ok: bool,
    /// One line: what happened.
    pub message: String,
    pub folders: Vec<RunFolder>,
    /// macOS: whether the job could read folders only Full Disk Access opens
    /// (None: couldn't tell, or not macOS).
    pub full_disk_access: Option<bool>,
    pub skipped_on_battery: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RunFolder {
    pub root: String,
    pub bytes: u64,
    /// Folders the scan couldn't read.
    pub unreadable: u64,
    pub error: Option<String>,
}

/// Left by `run_now` so the run it starts isn't skipped on battery: you
/// asked for it.
fn run_now_marker() -> Option<PathBuf> {
    crate::platform::config_dir().map(|d| d.join("snapshot-now"))
}

fn last_run_path() -> Option<PathBuf> {
    crate::platform::config_dir().map(|d| d.join("snapshots.json"))
}

/// The last run, if any.
pub fn last_run() -> Option<LastRun> {
    let bytes = std::fs::read(last_run_path()?).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn record(run: &LastRun) {
    if let Some(p) = last_run_path() {
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(b) = serde_json::to_vec_pretty(run) {
            let tmp = p.with_extension("json.tmp");
            if std::fs::write(&tmp, b).is_ok() {
                let _ = std::fs::rename(tmp, p);
            }
        }
    }
}

/// What the job scans: the settings' folders as real paths (the whole disk
/// is the platform's default root, so it matches the desktop app's scans).
pub fn roots(settings: &Settings) -> Vec<PathBuf> {
    if settings.snapshots.folders.is_empty() {
        return vec![PathBuf::from(crate::DEFAULT_ROOT)];
    }
    settings
        .snapshots
        .folders
        .iter()
        .map(|f| {
            if f == "/" {
                PathBuf::from(crate::DEFAULT_ROOT)
            } else {
                PathBuf::from(f)
            }
        })
        .collect()
}

/// One run: scan each folder and keep it in the history. A `scheduled` run
/// (the daily job) is skipped on battery if the settings say so; one you
/// start yourself isn't. Always records what happened.
pub fn run_snapshots(settings: &Settings, now: i64, scheduled: bool) -> LastRun {
    // Background work: let everything else go first.
    // SAFETY: setpriority on this process only; failure is harmless.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 10);
    }
    let mut run = LastRun {
        at: now,
        full_disk_access: full_disk_access(),
        ..Default::default()
    };
    // A run started with "Run now" goes ahead whatever the power source.
    let asked = run_now_marker().is_some_and(|m| std::fs::remove_file(m).is_ok());
    if scheduled && !asked && settings.snapshots.skip_on_battery && on_battery() == Some(true) {
        run.ok = true;
        run.skipped_on_battery = true;
        run.message = "Skipped: on battery.".into();
        record(&run);
        return run;
    }
    let opts = || crate::ScanOptions {
        // Only the tree is kept: no duplicate candidates needed.
        large_file_min: None,
        ..Default::default()
    };
    for root in roots(settings) {
        let mut f = RunFolder {
            root: root.display().to_string(),
            ..Default::default()
        };
        match crate::snapshot(&root, opts(), false) {
            Ok(snap) => {
                f.bytes = snap.tree.allocated;
                f.unreadable = snap.errors.count;
                if let Err(e) = crate::history::remember(&snap) {
                    f.error = Some(e);
                }
            }
            Err(e) => f.error = Some(format!("couldn't scan: {e}")),
        }
        run.folders.push(f);
    }
    let failed = run.folders.iter().filter(|f| f.error.is_some()).count();
    run.ok = failed == 0;
    run.message = match (failed, run.full_disk_access) {
        (0, Some(false)) => {
            "Saved, but without Full Disk Access some folders were left out.".into()
        }
        (0, _) => format!(
            "Saved {} scan{}.",
            run.folders.len(),
            if run.folders.len() == 1 { "" } else { "s" }
        ),
        (n, _) => format!("{n} of {} folders failed.", run.folders.len()),
    };
    record(&run);
    run
}

/// Whether this process can read folders only Full Disk Access opens.
pub fn full_disk_access() -> Option<bool> {
    if crate::platform::CURRENT.os != "macos" {
        return None;
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    // Folders macOS guards with Full Disk Access, present on most Macs.
    for probe in ["Library/Safari", "Library/Mail", "Library/Messages"] {
        match std::fs::read_dir(home.join(probe)) {
            Ok(_) => return Some(true),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return Some(false),
            Err(e) if e.raw_os_error() == Some(libc::EPERM) => return Some(false),
            Err(_) => continue,
        }
    }
    None
}

/// Whether the computer is running on battery (None: no battery, or unknown).
pub fn on_battery() -> Option<bool> {
    if crate::platform::CURRENT.os == "macos" {
        let out = std::process::Command::new("pmset")
            .args(["-g", "batt"])
            .output()
            .ok()?;
        return parse_pmset(&String::from_utf8_lossy(&out.stdout));
    }
    let mut mains = None;
    for e in std::fs::read_dir("/sys/class/power_supply").ok()?.flatten() {
        let read = |f: &str| std::fs::read_to_string(e.path().join(f)).unwrap_or_default();
        if read("type").trim() == "Mains" {
            let online = read("online").trim() == "1";
            mains = Some(mains.unwrap_or(false) || online);
        }
    }
    mains.map(|on| !on)
}

fn parse_pmset(s: &str) -> Option<bool> {
    if s.contains("'Battery Power'") {
        Some(true)
    } else if s.contains("'AC Power'") {
        Some(false)
    } else {
        None
    }
}

// ── Installing ───────────────────────────────────────────────────────────────

/// Install (or replace) the daily job: run `program args…` at `time` (`HH:MM`).
pub fn install(program: &Path, args: &[&str], time: &str) -> Result<(), String> {
    let (h, m) = parse_time(time).ok_or_else(|| format!("{time:?} isn't a time like 09:30."))?;
    if !program.is_absolute() || !program.exists() {
        return Err(format!(
            "{} isn't a program that can be run.",
            program.display()
        ));
    }
    if crate::platform::CURRENT.os == "macos" {
        mac::install(program, args, h, m)
    } else {
        linux::install(program, args, h, m)
    }
}

pub fn uninstall() -> Result<(), String> {
    if crate::platform::CURRENT.os == "macos" {
        mac::uninstall()
    } else {
        linux::uninstall()
    }
}

/// Run the installed job now, as the system would (on macOS that's the real
/// test of its Full Disk Access).
pub fn run_now() -> Result<(), String> {
    if let Some(m) = run_now_marker() {
        if let Some(d) = m.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(&m, b"");
    }
    let started = if crate::platform::CURRENT.os == "macos" {
        cmd(
            "launchctl",
            &["kickstart", &format!("{}/{LABEL}", mac::domain())],
        )
    } else {
        cmd(
            "systemctl",
            &["--user", "--no-block", "start", &format!("{UNIT}.service")],
        )
    };
    // Didn't start: the marker would make the next scheduled run count as
    // asked for (and skip the on-battery check).
    if started.is_err()
        && let Some(m) = run_now_marker()
    {
        let _ = std::fs::remove_file(m);
    }
    started
}

pub fn status() -> Status {
    let mut s = if crate::platform::CURRENT.os == "macos" {
        mac::status()
    } else {
        linux::status()
    };
    s.program_missing = s.program.as_ref().is_some_and(|p| !Path::new(p).exists());
    s.last = last_run();
    s
}

fn cmd(program: &str, args: &[&str]) -> Result<(), String> {
    let out = std::process::Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("couldn't run {program}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{program} {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

fn home() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| "HOME isn't set.".to_string())
}

fn write_file(path: &Path, text: &str) -> Result<(), String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("couldn't create {}: {e}", d.display()))?;
    }
    std::fs::write(path, text).map_err(|e| format!("couldn't write {}: {e}", path.display()))
}

/// XML-escape for the plist.
fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The launchd agent's plist.
pub(crate) fn launchd_plist(program: &Path, args: &[&str], hour: u8, minute: u8) -> String {
    let mut argv = format!(
        "    <string>{}</string>\n",
        esc(&program.display().to_string())
    );
    for a in args {
        argv.push_str(&format!("    <string>{}</string>\n", esc(a)));
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
{argv}  </array>
  <key>StartCalendarInterval</key>
  <dict>
    <key>Hour</key>
    <integer>{hour}</integer>
    <key>Minute</key>
    <integer>{minute}</integer>
  </dict>
  <key>ProcessType</key>
  <string>Background</string>
  <key>LowPriorityIO</key>
  <true/>
  <key>Nice</key>
  <integer>10</integer>
  <key>RunAtLoad</key>
  <false/>
</dict>
</plist>
"#
    )
}

/// The systemd user service and timer.
pub(crate) fn systemd_units(
    program: &Path,
    args: &[&str],
    hour: u8,
    minute: u8,
) -> (String, String) {
    // systemd's quoting: each word in double quotes, with \ and " escaped.
    // `%` starts a specifier (%h, %u…) anywhere in a unit, and `$` expands a
    // variable even inside quotes: double both. `unquote` reverses it.
    let quote = |s: &str| {
        format!(
            "\"{}\"",
            s.replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('%', "%%")
                .replace('$', "$$")
        )
    };
    let mut exec = quote(&program.display().to_string());
    for a in args {
        exec.push(' ');
        exec.push_str(&quote(a));
    }
    let service = format!(
        "[Unit]\nDescription=diskwise daily snapshot\n\n[Service]\nType=oneshot\nExecStart={exec}\nNice=10\nIOSchedulingClass=idle\n"
    );
    let timer = format!(
        "[Unit]\nDescription=diskwise daily snapshot\n\n[Timer]\nOnCalendar=*-*-* {hour:02}:{minute:02}:00\nPersistent=true\n\n[Install]\nWantedBy=timers.target\n"
    );
    (service, timer)
}

/// The first word of a line `systemd_units` wrote: quoted, with `\\`, `\"`,
/// `%%` and `$$` undone.
fn first_word(line: &str) -> Option<String> {
    let mut chars = line.strip_prefix('"')?.chars();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                return Some(out.replace("%%", "%").replace("$$", "$"));
            }
            '\\' => out.push(chars.next()?),
            c => out.push(c),
        }
    }
    None
}

mod mac {
    use super::*;

    pub(super) fn domain() -> String {
        // SAFETY: getuid can't fail.
        format!("gui/{}", unsafe { libc::getuid() })
    }

    fn plist_path() -> Result<PathBuf, String> {
        Ok(home()?.join(format!("Library/LaunchAgents/{LABEL}.plist")))
    }

    pub(super) fn install(program: &Path, args: &[&str], h: u8, m: u8) -> Result<(), String> {
        let path = plist_path()?;
        // Replace a loaded one: unload first (fails harmlessly if it isn't).
        let _ = cmd("launchctl", &["bootout", &format!("{}/{LABEL}", domain())]);
        write_file(&path, &launchd_plist(program, args, h, m))?;
        cmd(
            "launchctl",
            &["bootstrap", &domain(), &path.display().to_string()],
        )
    }

    pub(super) fn uninstall() -> Result<(), String> {
        let path = plist_path()?;
        let _ = cmd("launchctl", &["bootout", &format!("{}/{LABEL}", domain())]);
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("couldn't remove {}: {e}", path.display())),
        }
    }

    pub(super) fn status() -> Status {
        let Ok(path) = plist_path() else {
            return Status::default();
        };
        let Ok(bytes) = std::fs::read(&path) else {
            return Status::default();
        };
        #[derive(Deserialize)]
        struct Agent {
            #[serde(rename = "ProgramArguments", default)]
            args: Vec<String>,
            #[serde(rename = "StartCalendarInterval")]
            when: Option<When>,
        }
        #[derive(Deserialize)]
        struct When {
            #[serde(rename = "Hour", default)]
            hour: u8,
            #[serde(rename = "Minute", default)]
            minute: u8,
        }
        let agent = parse_plist(&bytes);
        Status {
            installed: true,
            time: agent
                .as_ref()
                .and_then(|a: &Agent| a.when.as_ref())
                .map(|w| format!("{:02}:{:02}", w.hour, w.minute)),
            program: agent.and_then(|a| a.args.into_iter().next()),
            ..Default::default()
        }
    }

    #[cfg(target_os = "macos")]
    fn parse_plist<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Option<T> {
        plist::from_bytes(bytes).ok()
    }

    #[cfg(not(target_os = "macos"))]
    fn parse_plist<T: serde::de::DeserializeOwned>(_: &[u8]) -> Option<T> {
        None
    }
}

mod linux {
    use super::*;

    fn dir() -> Result<PathBuf, String> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .map_or_else(|| home().map(|h| h.join(".config")), Ok)?;
        Ok(base.join("systemd/user"))
    }

    fn has_systemd() -> bool {
        std::process::Command::new("systemctl")
            .args(["--user", "--version"])
            .output()
            .is_ok_and(|o| o.status.success())
    }

    pub(super) fn install(program: &Path, args: &[&str], h: u8, m: u8) -> Result<(), String> {
        if !has_systemd() {
            let line = std::iter::once(program.display().to_string())
                .chain(args.iter().map(|a| a.to_string()))
                .collect::<Vec<_>>()
                .join(" ");
            return Err(format!(
                "No systemd user session here. Add this line with `crontab -e` instead: `{m} {h} * * * {line}`"
            ));
        }
        let dir = dir()?;
        let (service, timer) = systemd_units(program, args, h, m);
        write_file(&dir.join(format!("{UNIT}.service")), &service)?;
        write_file(&dir.join(format!("{UNIT}.timer")), &timer)?;
        cmd("systemctl", &["--user", "daemon-reload"])?;
        cmd(
            "systemctl",
            &["--user", "enable", "--now", &format!("{UNIT}.timer")],
        )
    }

    pub(super) fn uninstall() -> Result<(), String> {
        let dir = dir()?;
        if has_systemd() {
            let _ = cmd(
                "systemctl",
                &["--user", "disable", "--now", &format!("{UNIT}.timer")],
            );
        }
        for f in [format!("{UNIT}.service"), format!("{UNIT}.timer")] {
            match std::fs::remove_file(dir.join(&f)) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("couldn't remove {f}: {e}")),
            }
        }
        if has_systemd() {
            let _ = cmd("systemctl", &["--user", "daemon-reload"]);
        }
        Ok(())
    }

    pub(super) fn status() -> Status {
        let Ok(dir) = dir() else {
            return Status::default();
        };
        let (Ok(service), Ok(timer)) = (
            std::fs::read_to_string(dir.join(format!("{UNIT}.service"))),
            std::fs::read_to_string(dir.join(format!("{UNIT}.timer"))),
        ) else {
            return Status::default();
        };
        let program = service
            .lines()
            .find_map(|l| l.strip_prefix("ExecStart="))
            .and_then(super::first_word);
        let time = timer
            .lines()
            .find_map(|l| l.strip_prefix("OnCalendar=*-*-* "))
            .and_then(|t| t.get(..5))
            .map(str::to_string);
        Status {
            installed: true,
            time,
            program,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_definitions() {
        let p = launchd_plist(Path::new("/opt/dw & co/diskwise"), &["snapshot"], 9, 5);
        assert!(
            p.contains("<string>/opt/dw &amp; co/diskwise</string>"),
            "{p}"
        );
        assert!(p.contains("<string>snapshot</string>"));
        assert!(p.contains("<integer>9</integer>") && p.contains("<integer>5</integer>"));
        assert!(p.contains(LABEL) && p.contains("<string>Background</string>"));
        let (service, timer) = systemd_units(Path::new("/usr/bin/diskwise"), &["snapshot"], 9, 5);
        assert!(
            service.contains("ExecStart=\"/usr/bin/diskwise\" \"snapshot\""),
            "{service}"
        );
        let odd = "/h/100%done/$HOME/a \"b\"\\c/dw";
        let (service, _) = systemd_units(Path::new(odd), &["snapshot"], 9, 5);
        assert!(service.contains("100%%done/$$HOME"), "{service}");
        let exec = service
            .lines()
            .find_map(|l| l.strip_prefix("ExecStart="))
            .unwrap();
        assert_eq!(first_word(exec).as_deref(), Some(odd));
        assert!(timer.contains("OnCalendar=*-*-* 09:05:00") && timer.contains("Persistent=true"));
    }

    #[test]
    fn power_and_roots() {
        assert_eq!(
            parse_pmset("Now drawing from 'AC Power'\n -InternalBattery-0"),
            Some(false)
        );
        assert_eq!(parse_pmset("Now drawing from 'Battery Power'"), Some(true));
        assert_eq!(parse_pmset(""), None);
        let mut s = Settings::default();
        assert_eq!(roots(&s), [PathBuf::from(crate::DEFAULT_ROOT)]);
        s.snapshots.folders = vec!["/".into(), "/Users/x".into()];
        assert_eq!(
            roots(&s),
            [
                PathBuf::from(crate::DEFAULT_ROOT),
                PathBuf::from("/Users/x")
            ]
        );
    }
}
