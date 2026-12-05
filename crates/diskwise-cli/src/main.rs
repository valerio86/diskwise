mod tui;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use diskwise_core::platform::{self, Platform};
use diskwise_core::rules::Safety;
use diskwise_core::suggest::Item;
use diskwise_core::{
    DEFAULT_ROOT, Finding, Node, NodeKind, RuleSet, ScanOptions, Snapshot, human_bytes, parse_size,
};

#[derive(Parser)]
#[command(name = "diskwise", version, about = "See where your disk space went")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Scan a directory (default: the whole Data volume) and print a summary.
    Scan {
        /// Directory to scan.
        #[arg(default_value = DEFAULT_ROOT)]
        path: PathBuf,
        /// Write the full snapshot as JSON to this file.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Fold items smaller than this into "(smaller items)" (e.g. 10M, 1G).
        #[arg(long, default_value = "10M", value_parser = parse_size_arg)]
        min_size: u64,
        /// Also descend into other mounted volumes.
        #[arg(long)]
        cross_mounts: bool,
        /// Skip the macOS volume/snapshot/swap probes.
        #[arg(long)]
        no_system: bool,
        #[command(flatten)]
        view: ViewArgs,
    },
    /// Print the summary of a previously saved snapshot.
    Report {
        file: PathBuf,
        #[command(flatten)]
        view: ViewArgs,
    },
    /// Scan (or load a snapshot) and suggest what to clean up.
    Suggest {
        /// Directory to scan.
        #[arg(default_value = DEFAULT_ROOT)]
        path: PathBuf,
        /// Analyze a saved snapshot instead of scanning.
        #[arg(long)]
        from: Option<PathBuf>,
        /// Your own rules file (TOML); its rules take priority over the built-in ones.
        #[arg(long)]
        rules: Option<PathBuf>,
        /// How many paths to list per suggestion.
        #[arg(long, default_value_t = 5)]
        items: usize,
        /// One line per suggestion.
        #[arg(short, long, conflicts_with = "json")]
        compact: bool,
        /// Print findings as JSON.
        #[arg(long)]
        json: bool,
        /// Also descend into other mounted filesystems.
        #[arg(long)]
        cross_mounts: bool,
    },
    /// Ask a local model what big folders no rule recognizes are. Opt-in, and
    /// nothing leaves this machine: only app and system data is described
    /// (path, size, last change, names of its largest items), never your own
    /// folders or any file's contents. Answers are unverified guesses: diskwise
    /// never rates them "safe" and never acts on them.
    Explain {
        /// Directory to scan.
        #[arg(default_value = DEFAULT_ROOT)]
        path: PathBuf,
        /// Use a saved snapshot (or a scan from diskwise's history) instead of scanning.
        #[arg(long)]
        from: Option<PathBuf>,
        /// Your own rules file (TOML); what it recognizes isn't explained.
        #[arg(long)]
        rules: Option<PathBuf>,
        /// At most this many folders, largest first.
        #[arg(long, default_value_t = 15)]
        limit: usize,
        /// Only folders with at least this much unrecognized space (default 500 MB).
        #[arg(long, value_parser = parse_size_arg)]
        min_size: Option<u64>,
        /// Show exactly what would be sent, without asking a model.
        #[arg(long)]
        dry_run: bool,
        /// Ask again even when an answer is saved.
        #[arg(long)]
        fresh: bool,
        /// Also print a rule for each good answer, to copy into your rules file.
        #[arg(long)]
        snippets: bool,
        /// Check the model instead: ask it about folders the rules already
        /// recognize (described the same way) and compare its answers with
        /// the rules'. Nothing is cached.
        #[arg(long, conflicts_with_all = ["fresh", "snippets"])]
        eval: bool,
        /// Write the folders to a Markdown file for a model or agent of your
        /// choice (it may leave this machine: read it first), instead of
        /// asking a local model.
        #[arg(long, value_name = "FILE.md", conflicts_with_all = ["eval", "dry_run", "fresh", "import"])]
        export: Option<PathBuf>,
        /// Read that model's answer (the JSON it replied with) and check it
        /// like a local model's.
        #[arg(long, value_name = "FILE", conflicts_with_all = ["eval", "dry_run", "fresh"])]
        import: Option<PathBuf>,
        /// Which local model: `auto` (Apple's on-device model if this Mac has
        /// it, else Ollama), `apple` or `ollama` (default: as in the settings, auto).
        #[arg(long)]
        backend: Option<diskwise_core::explain::Backend>,
        /// The Ollama model to use (default: as in the settings, else the
        /// best one downloaded).
        #[arg(long)]
        model: Option<String>,
        /// Print the results as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Browse the disk interactively and act on suggestions.
    Tui {
        /// Directory to scan.
        #[arg(default_value = DEFAULT_ROOT)]
        path: PathBuf,
        /// Start from a saved snapshot instead of scanning.
        #[arg(long)]
        from: Option<PathBuf>,
        /// Your own rules file (TOML); its rules take priority over the built-in ones.
        #[arg(long)]
        rules: Option<PathBuf>,
        /// Colors (default: as in the settings, else detected from the
        /// terminal; NO_COLOR is honored).
        #[arg(long, value_enum)]
        color: Option<tui::theme::ColorMode>,
        /// Also descend into other mounted filesystems.
        #[arg(long)]
        cross_mounts: bool,
    },
    /// Find files with identical contents (default: in your home folder).
    ///
    /// Only files of 1 MB or more in your own folders are compared: not ~/Library,
    /// tools' dot-folders, app packages or version-control data. Space is what
    /// deleting the extra copies would really free, so hard links and APFS
    /// clones count as nothing. Nothing is deleted.
    Dupes {
        /// Folder to look in (default: your home folder).
        #[arg(conflicts_with = "from")]
        path: Option<PathBuf>,
        /// Use a saved snapshot of this machine instead of scanning.
        #[arg(long)]
        from: Option<PathBuf>,
        /// How many groups to list.
        #[arg(long, default_value_t = 20)]
        top: usize,
        /// Print the report as JSON.
        #[arg(long)]
        json: bool,
        /// Don't read or update the hash cache.
        #[arg(long)]
        no_cache: bool,
        /// When location and names don't decide which copy to keep: the
        /// original (oldest) or the newest copy (default: as saved in the
        /// apps' preferences, else original).
        #[arg(long, value_enum)]
        prefer: Option<PreferArg>,
    },
    /// Find older versions of files: names that match once version numbers,
    /// words like "final" or "draft", and dates at the end are taken out
    /// (`Foo-3.1.dmg`, `Foo-3.4.dmg`). The newest is the one to keep; the
    /// others are for you to review. Nothing is deleted.
    Versions {
        /// Folder to look in (default: your home folder).
        #[arg(conflicts_with = "from")]
        path: Option<PathBuf>,
        /// Use a saved snapshot of this machine instead of scanning.
        #[arg(long)]
        from: Option<PathBuf>,
        /// How many groups to list.
        #[arg(long, default_value_t = 20)]
        top: usize,
        /// Print the report as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Find big folders and files nothing has changed in for years: candidates
    /// to archive on another drive. Nothing is moved or deleted.
    Cold {
        /// Folder to look in (default: your home folder).
        #[arg(conflicts_with = "from")]
        path: Option<PathBuf>,
        /// Use a saved snapshot instead of scanning.
        #[arg(long)]
        from: Option<PathBuf>,
        /// Unchanged for at least this many years (default: as in the settings, 2).
        #[arg(long)]
        years: Option<f64>,
        /// Only list things at least this big, e.g. 100M, 1G (default: as in
        /// the settings, 100 MB).
        #[arg(long, value_parser = parse_size_arg)]
        min_size: Option<u64>,
        /// How many items to list per folder.
        #[arg(long, default_value_t = 8)]
        top: usize,
        /// Print the report as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show what grew since an earlier scan. Every scan diskwise makes is kept
    /// for this (in its settings folder), so there's nothing to set up: run it
    /// again later.
    Growth {
        /// Folder to scan and compare (default: your home folder).
        path: Option<PathBuf>,
        /// Compare with a scan at least this many days old (default: 1 day if
        /// there is one, else the last scan).
        #[arg(long)]
        days: Option<f64>,
        /// Only list changes at least this big, e.g. 100M, 1G (default: as in
        /// the settings, 100 MB).
        #[arg(long, value_parser = parse_size_arg)]
        min_change: Option<u64>,
        /// List the saved scans of the folder instead.
        #[arg(long)]
        list: bool,
        /// Print the report as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Take today's snapshots for growth over time (what the daily job runs):
    /// scan the folders chosen in the settings and keep each scan.
    Snapshot {
        /// Run as the daily job (skips on battery if the settings say so).
        #[arg(long, hide = true)]
        scheduled: bool,
    },
    /// Daily snapshots, run by the system (launchd on macOS, a systemd user
    /// timer on Linux), so growth can be followed without opening diskwise.
    Schedule {
        #[command(subcommand)]
        action: ScheduleCmd,
    },
    /// macOS: check Full Disk Access (for this terminal, the daily job and
    /// the desktop app) and open the right page of System Settings to grant
    /// it. macOS only lets you grant it yourself; this gets you there.
    Access {
        /// Open System Settings at Full Disk Access, with the app to add
        /// shown in Finder, ready to drag into the list.
        #[arg(long)]
        open: bool,
    },
    /// List the rules in effect.
    Rules {
        /// Your own rules file (TOML), listed first.
        #[arg(long)]
        rules: Option<PathBuf>,
        /// Show another platform's rules: macos or linux.
        #[arg(long)]
        os: Option<String>,
    },
}

#[derive(Subcommand)]
enum ScheduleCmd {
    /// Turn daily snapshots on (or change when they run).
    On {
        /// Time of day, HH:MM (default: as in the settings).
        #[arg(long)]
        at: Option<String>,
        /// Folders to snapshot, replacing the settings' list (default: the
        /// whole disk). Give `/` for the whole disk.
        folders: Vec<PathBuf>,
    },
    /// Turn daily snapshots off (the saved history stays).
    Off,
    /// Show whether they're on and how the last run went.
    Status,
    /// Run the job now, as the system would (tests Full Disk Access).
    Run,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum PreferArg {
    Original,
    Newest,
}

#[derive(clap::Args)]
struct ViewArgs {
    /// How many levels of the tree to print.
    #[arg(short, long, default_value_t = 2)]
    depth: usize,
    /// How many entries to show per level.
    #[arg(short, long, default_value_t = 8)]
    top: usize,
}

fn parse_size_arg(s: &str) -> Result<u64, String> {
    parse_size(s).ok_or_else(|| format!("invalid size {s:?}"))
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Scan {
            path,
            out,
            min_size,
            cross_mounts,
            no_system,
            view,
        } => {
            eprintln!("Scanning {} …", path.display());
            let opts = ScanOptions {
                min_node_size: min_size,
                one_filesystem: !cross_mounts,
                ..Default::default()
            };
            let snap = diskwise_core::snapshot(&path, opts, !no_system)
                .with_context(|| format!("scanning {}", path.display()))?;
            remember(&snap);
            if let Some(out) = out {
                fs::write(&out, serde_json::to_vec(&snap)?)
                    .with_context(|| format!("writing {}", out.display()))?;
                eprintln!("Snapshot saved to {}", out.display());
            }
            print_report(&snap, &view);
        }
        Command::Report { file, view } => {
            print_report(&load_snapshot(&file)?, &view);
        }
        Command::Suggest {
            path,
            from,
            rules,
            items,
            compact,
            json,
            cross_mounts,
        } => {
            let snap = match from {
                Some(file) => load_snapshot(&file)?,
                None => {
                    eprintln!("Scanning {} …", path.display());
                    let opts = ScanOptions {
                        one_filesystem: !cross_mounts,
                        ..Default::default()
                    };
                    let snap = diskwise_core::snapshot(&path, opts, true)
                        .with_context(|| format!("scanning {}", path.display()))?;
                    remember(&snap);
                    snap
                }
            };
            let now = now();
            // Use the rules of the platform the snapshot came from.
            let ruleset = load_rules(snap.platform(), rules.as_deref())?;
            let findings = diskwise_core::analyze(&snap, &ruleset, now);
            if json {
                println!("{}", serde_json::to_string_pretty(&findings)?);
            } else if compact {
                print_findings_compact(&findings);
            } else {
                print_findings(&findings, items);
            }
        }
        Command::Explain {
            path,
            from,
            rules,
            limit,
            min_size,
            dry_run,
            fresh,
            snippets,
            eval,
            export,
            import,
            backend,
            model,
            json,
        } => {
            if backend == Some(diskwise_core::explain::Backend::Apple) && model.is_some() {
                anyhow::bail!(
                    "Apple's on-device model has no choice of model: leave out --model, or use --backend ollama"
                );
            }
            let llm = load_settings().llm;
            let choice = ModelChoice {
                backend: backend.unwrap_or(llm.backend),
                model: model.or(llm.model),
            };
            let snap = match from {
                Some(file) => load_snapshot(&file)?,
                None => {
                    eprintln!("Scanning {} …", path.display());
                    let snap = diskwise_core::snapshot(&path, ScanOptions::default(), false)
                        .with_context(|| format!("scanning {}", path.display()))?;
                    remember(&snap);
                    snap
                }
            };
            let mut opts = diskwise_core::explain::Options {
                limit,
                ..Default::default()
            };
            if let Some(m) = min_size {
                opts.min_bytes = m;
            }
            if export.is_some() || import.is_some() {
                run_transfer(
                    &snap,
                    rules.as_deref(),
                    &opts,
                    export.as_deref(),
                    import.as_deref(),
                    snippets,
                    json,
                )?;
            } else if eval {
                run_eval(
                    &snap,
                    rules.as_deref(),
                    &opts,
                    min_size.is_some(),
                    dry_run,
                    &choice,
                    json,
                )?;
            } else {
                run_explain(
                    &snap,
                    rules.as_deref(),
                    &opts,
                    &ExplainFlags {
                        dry_run,
                        fresh,
                        snippets,
                        json,
                    },
                    &choice,
                )?;
            }
        }
        Command::Access { open } => access(open)?,
        Command::Tui {
            path,
            from,
            rules,
            color,
            cross_mounts,
        } => {
            let color = color.unwrap_or_else(|| {
                use clap::ValueEnum;
                tui::theme::ColorMode::from_str(&load_settings().tui.color, true)
                    .unwrap_or(tui::theme::ColorMode::Auto)
            });
            tui::run(tui::Options {
                root: path,
                from,
                rules,
                color,
                cross_mounts,
            })?;
        }
        Command::Dupes {
            path,
            from,
            top,
            json,
            no_cache,
            prefer,
        } => {
            let snap = home_snapshot(path, from)?;
            if snap.version < 5 {
                anyhow::bail!("this snapshot predates duplicate detection; scan again");
            }
            same_machine(&snap, "duplicates")?;
            let cache = if no_cache {
                None
            } else {
                diskwise_core::dupes::default_cache_path()
            };
            eprintln!(
                "Comparing {} files of 1 MB or more …",
                diskwise_core::dupes::candidates(&snap)
            );
            let prefer = prefer.map(|p| match p {
                PreferArg::Original => diskwise_core::dupes::Prefer::Original,
                PreferArg::Newest => diskwise_core::dupes::Prefer::NewestCopy,
            });
            let mut prefs = load_prefs();
            if let Some(prefer) = prefer {
                prefs.prefer = prefer;
            }
            let report = diskwise_core::dupes::find(&snap, cache.as_deref(), None, &prefs);
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_dupes(&report, top);
            }
        }
        Command::Versions {
            path,
            from,
            top,
            json,
        } => {
            let snap = home_snapshot(path, from)?;
            if snap.version < 6 {
                anyhow::bail!("this snapshot predates version detection; scan again");
            }
            same_machine(&snap, "versions")?;
            let report = diskwise_core::versions::find(&snap, &load_prefs());
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_versions(&report, top);
            }
        }
        Command::Cold {
            path,
            from,
            years,
            min_size,
            top,
            json,
        } => {
            let snap = home_snapshot(path, from)?;
            let settings = load_settings();
            let years = years.unwrap_or(settings.cold.years);
            if !(0.25..=50.0).contains(&years) {
                anyhow::bail!("--years must be between 0.25 and 50");
            }
            let opts = diskwise_core::cold::Options {
                min_age_days: (years * 365.0).round().max(1.0) as u32,
                min_size: min_size.unwrap_or(settings.cold.min_size_mb * 1_000_000),
            };
            // Ages count from the scan, not from now.
            let report = diskwise_core::cold::find(&snap, snap.scanned_at, opts, &load_prefs());
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_cold(&report, years, top);
            }
        }
        Command::Growth {
            path,
            days,
            min_change,
            list,
            json,
        } => {
            use diskwise_core::history;
            let dir = history::default_dir().context("HOME isn't set")?;
            // Default: what the daily snapshots cover, if they're on (their
            // history is what there is to compare with); else the home folder.
            // `/` means the whole disk, as the daily job scans it.
            let path = match path {
                Some(p) if p == Path::new("/") => PathBuf::from(DEFAULT_ROOT),
                Some(p) => p,
                None if diskwise_core::schedule::status().installed => {
                    diskwise_core::schedule::roots(&load_settings())
                        .into_iter()
                        .next()
                        .unwrap_or_else(|| PathBuf::from(DEFAULT_ROOT))
                }
                None => home()?,
            };
            if list {
                let root = fs::canonicalize(&path)
                    .with_context(|| format!("reading {}", path.display()))?;
                let kind = history::Kind::default_for(&root.display().to_string());
                let saved = history::list(&dir, &kind);
                if saved.is_empty() {
                    println!("No saved scans of {} yet.", path.display());
                }
                for s in saved {
                    let size = history::load(&s.path)
                        .map(|e| human_bytes(e.tree.allocated))
                        .unwrap_or_else(|_| "unreadable".into());
                    println!("{}  {size:>9}", date_time(s.scanned_at));
                }
                return Ok(());
            }
            eprintln!("Scanning {} …", path.display());
            let snap = diskwise_core::snapshot(&path, ScanOptions::default(), false)
                .with_context(|| format!("scanning {}", path.display()))?;
            // By default the latest scan at least a day old (other commands
            // scan too, so the last one may be minutes ago), else the latest.
            let min_age = days.map_or(0, |d| (d * 86_400.0) as i64);
            let before = match days {
                Some(_) => history::previous(&dir, &snap, min_age),
                None => history::baseline(&dir, &snap),
            };
            remember(&snap);
            let Some(before) = before else {
                println!(
                    "No earlier scan of {} saved{}. This one is now: run `diskwise growth` again later to see what grew.",
                    path.display(),
                    if min_age > 0 { " that old" } else { "" }
                );
                return Ok(());
            };
            let min_change = min_change.unwrap_or_else(|| load_settings().min_change());
            let growth = history::compare(&before, &snap, min_change);
            if json {
                println!("{}", serde_json::to_string_pretty(&growth)?);
            } else {
                print_growth(&growth, &snap);
            }
        }
        Command::Snapshot { scheduled } => {
            let settings = load_settings();
            let run = diskwise_core::schedule::run_snapshots(&settings, now(), scheduled);
            for f in &run.folders {
                match &f.error {
                    Some(e) => eprintln!("{}: {e}", f.root),
                    None => println!(
                        "{}: {}{}",
                        f.root,
                        human_bytes(f.bytes),
                        if f.unreadable > 0 {
                            format!(" ({} folders couldn't be read)", f.unreadable)
                        } else {
                            String::new()
                        }
                    ),
                }
            }
            println!("{}", run.message);
            if !run.ok {
                std::process::exit(1);
            }
        }
        Command::Schedule { action } => schedule(action)?,
        Command::Rules { rules, os } => {
            let p = match os.as_deref() {
                None => platform::CURRENT,
                Some(name) => Platform::by_name(name)
                    .with_context(|| format!("unknown platform {name:?} (try macos or linux)"))?,
            };
            for r in load_rules(p, rules.as_deref())?.rules() {
                let d = &r.def;
                println!(
                    "{:<28} {:<8} {:<11} {}",
                    d.id, d.safety, d.category, d.title
                );
            }
        }
    }
    Ok(())
}

/// Current time as Unix seconds.
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .context("HOME isn't set; give a folder to look in")
}

/// A saved snapshot, or a fresh scan of `path` (default: the home folder),
/// which is also kept for `diskwise growth`.
fn home_snapshot(path: Option<PathBuf>, from: Option<PathBuf>) -> Result<Snapshot> {
    if let Some(file) = from {
        return load_snapshot(&file);
    }
    let path = match path {
        Some(p) => p,
        None => home()?,
    };
    eprintln!("Scanning {} …", path.display());
    let snap = diskwise_core::snapshot(&path, ScanOptions::default(), false)
        .with_context(|| format!("scanning {}", path.display()))?;
    remember(&snap);
    Ok(snap)
}

fn same_machine(snap: &Snapshot, what: &str) -> Result<()> {
    if snap.platform() != platform::CURRENT {
        anyhow::bail!(
            "this snapshot is from another operating system ({}); {what} can only be checked on the machine that was scanned",
            snap.platform().os
        );
    }
    Ok(())
}

/// Keep a fresh scan for `diskwise growth`; a failure is only a note.
fn remember(snap: &Snapshot) {
    if let Err(e) = diskwise_core::history::remember(snap) {
        eprintln!("Note: {e}");
    }
}

/// The saved settings (defaults, with a note, if unreadable).
fn load_settings() -> diskwise_core::settings::Settings {
    use diskwise_core::settings::Settings;
    match Settings::default_path().map(|p| Settings::load(&p)) {
        Some(Ok(s)) => s,
        Some(Err(e)) => {
            eprintln!("Note: {e}");
            Settings::default()
        }
        None => Settings::default(),
    }
}

fn access(open: bool) -> Result<()> {
    use diskwise_core::access;
    if platform::CURRENT.os != "macos" {
        println!(
            "Full Disk Access is a macOS setting; on Linux, run diskwise as a user who can read what you want to see (or with sudo)."
        );
        return Ok(());
    }
    let terminal = access::launched_from();
    let term_name = terminal
        .as_ref()
        .map_or("your terminal app".to_string(), |(n, _)| n.clone());
    let mark = |g: Option<bool>| match g {
        Some(true) => "✓ granted",
        Some(false) => "✗ not granted",
        None => "? can't tell",
    };
    let here = access::granted();
    println!("Full Disk Access");
    println!("  {term_name} (this command line): {}", mark(here));
    let sched = diskwise_core::schedule::status();
    let mut job_missing: Option<PathBuf> = None;
    if sched.installed {
        let last = sched.last.as_ref().and_then(|r| r.full_disk_access);
        if last == Some(false) {
            // The app's job runs the binary inside the bundle: add the app.
            job_missing = sched
                .program
                .as_deref()
                .map(PathBuf::from)
                .map(|p| access::bundle_of(&p).unwrap_or(p));
        }
        println!(
            "  Daily snapshots ({}): {}",
            sched.program.as_deref().unwrap_or("?"),
            match last {
                None => "checked on its next run".into(),
                g => format!("{} (last run)", mark(g)),
            }
        );
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let app = Path::new(&home).join("Applications/diskwise.app");
    let app = if app.exists() {
        Some(app)
    } else {
        Some(PathBuf::from("/Applications/diskwise.app")).filter(|p| p.exists())
    };
    if let Some(a) = &app {
        println!(
            "  Desktop app ({}): it checks when it opens, and walks you through it",
            a.display()
        );
    }
    println!();
    if here == Some(true) && job_missing.is_none() && !open {
        println!("Nothing to do for the command line.");
        return Ok(());
    }
    if open {
        // What to drag in first: this terminal, else the daily job's
        // program, else the desktop app.
        // What to drag in first: this terminal, else the daily job's
        // program, else the desktop app. If the command line lacks access
        // but its terminal can't be identified, nothing else would fix it:
        // show nothing rather than the wrong app.
        let terminal_unknown = here != Some(true) && terminal.is_none();
        let show = if terminal_unknown {
            None
        } else {
            terminal
                .as_ref()
                .map(|(_, p)| p.as_path())
                .filter(|_| here != Some(true))
                .or(job_missing.as_deref())
                .or(app.as_deref())
        };
        access::open_settings(show).map_err(anyhow::Error::msg)?;
        println!(
            "Opened System Settings at Full Disk Access{}.",
            match show {
                Some(p) => format!(", and {} in Finder", p.display()),
                None => String::new(),
            }
        );
        if terminal_unknown {
            println!(
                "Add the app you run diskwise in (Terminal, iTerm, …) with the + button there."
            );
        } else {
            println!(
                "Drag it from Finder into the list (or turn its switch on if it's already there)."
            );
        }
        println!("Then quit and reopen {term_name}, and run `diskwise access` again to check.");
        if job_missing.is_some() && here != Some(true) {
            println!(
                "The daily snapshots program needs it too: once you've reopened the terminal, run `diskwise access --open` again to add it."
            );
        }
    } else {
        if here != Some(true) {
            println!(
                "To grant it: System Settings → Privacy & Security → Full Disk Access, then add {term_name}."
            );
        }
        if let Some(p) = &job_missing {
            println!(
                "The daily snapshots program needs it too: add {}.",
                p.display()
            );
        }
        println!(
            "`diskwise access --open` opens that page and shows what to add in Finder, ready to drag in."
        );
    }
    Ok(())
}

fn schedule(action: ScheduleCmd) -> Result<()> {
    use diskwise_core::schedule;
    use diskwise_core::settings::Settings;
    match action {
        ScheduleCmd::On { at, folders } => {
            let path = Settings::default_path().context("HOME isn't set")?;
            // Never write over settings that didn't parse.
            let mut settings = Settings::load(&path).map_err(anyhow::Error::msg)?;
            if let Some(at) = at {
                diskwise_core::settings::parse_time(&at)
                    .with_context(|| format!("{at:?} isn't a time like 09:30"))?;
                settings.snapshots.time = at;
            }
            if !folders.is_empty() {
                settings.snapshots.folders = folders
                    .iter()
                    .map(|f| {
                        let real = fs::canonicalize(f)
                            .with_context(|| format!("reading {}", f.display()))?;
                        Ok(platform::CURRENT.display_path(&real.display().to_string()))
                    })
                    .collect::<Result<Vec<_>>>()?;
            }
            settings.save(&path)?;
            let program = std::env::current_exe().context("finding this program")?;
            schedule::install(
                &program,
                &["snapshot", "--scheduled"],
                &settings.snapshots.time,
            )
            .map_err(anyhow::Error::msg)?;
            let what = if settings.snapshots.folders.is_empty() {
                "the whole disk".to_string()
            } else {
                settings.snapshots.folders.join(", ")
            };
            println!(
                "Daily snapshots are on: {what}, at {} (or when the computer next wakes).",
                settings.snapshots.time
            );
            println!("The job runs {}.", program.display());
            if platform::CURRENT.os == "macos" {
                println!(
                    "It needs Full Disk Access of its own: System Settings → Privacy & Security → Full Disk Access → + → that file. Then `diskwise schedule run` and `diskwise schedule status` to check."
                );
            }
        }
        ScheduleCmd::Off => {
            schedule::uninstall().map_err(anyhow::Error::msg)?;
            println!("Daily snapshots are off. Saved scans are kept.");
        }
        ScheduleCmd::Run => {
            schedule::run_now().map_err(anyhow::Error::msg)?;
            println!("Started. `diskwise schedule status` shows how it went once it's done.");
        }
        ScheduleCmd::Status => {
            let s = schedule::status();
            if s.installed {
                println!(
                    "On: daily at {}, running {}{}.",
                    s.time.as_deref().unwrap_or("?"),
                    s.program.as_deref().unwrap_or("?"),
                    if s.program_missing {
                        " (missing! turn it on again)"
                    } else {
                        ""
                    }
                );
            } else {
                println!("Off. `diskwise schedule on` turns daily snapshots on.");
            }
            match &s.last {
                Some(r) => {
                    println!("Last run {}: {}", date_time(r.at), r.message);
                    for f in &r.folders {
                        println!(
                            "  {}: {}",
                            f.root,
                            f.error.clone().unwrap_or_else(|| human_bytes(f.bytes))
                        );
                    }
                    if r.full_disk_access == Some(false) {
                        println!(
                            "  It had no Full Disk Access: add {} in System Settings → Privacy & Security → Full Disk Access.",
                            s.program.as_deref().unwrap_or("the program")
                        );
                    }
                }
                None => println!("No run yet."),
            }
        }
    }
    Ok(())
}

/// The saved duplicate/keep choices (defaults, with a note, if unreadable).
fn load_prefs() -> diskwise_core::dupes::Prefs {
    match diskwise_core::dupes::Prefs::default_path().map(|p| diskwise_core::dupes::Prefs::load(&p))
    {
        Some(Ok(p)) => p,
        Some(Err(e)) => {
            eprintln!("Note: {e}");
            Default::default()
        }
        None => Default::default(),
    }
}

/// `2026-11-28` in local time.
fn date(at: i64) -> String {
    local(at, "%Y-%m-%d")
}

fn date_time(at: i64) -> String {
    local(at, "%Y-%m-%d %H:%M")
}

fn local(at: i64, fmt: &str) -> String {
    diskwise_core::local_time(at, fmt)
}

use diskwise_core::overtime::tilde;

fn print_versions(r: &diskwise_core::versions::Report, top: usize) {
    use diskwise_core::versions::NewestBy;
    if r.groups.is_empty() {
        println!("No older versions found.");
    } else {
        println!(
            "{} in older versions of {} files. The newest is listed first; the older ones",
            human_bytes(r.older()),
            r.groups.len()
        );
        println!("are yours to review: an old version may be the only copy of something.\n");
    }
    for g in r.groups.iter().take(top) {
        let by = match g.by {
            NewestBy::Number => "highest version",
            NewestBy::Changed => "changed last",
        };
        println!(
            "{:>9}  {} ({} versions; newest = {by})",
            human_bytes(g.older),
            g.name,
            g.versions.len()
        );
        for (i, v) in g.versions.iter().enumerate() {
            let mark = if i < g.newest {
                "newest"
            } else if v.kept {
                "kept"
            } else {
                "older"
            };
            let mut notes = Vec::new();
            if v.synced {
                notes.push("synced");
            }
            if v.reference.is_some() {
                notes.push("something may refer to it");
            }
            let notes = if notes.is_empty() {
                String::new()
            } else {
                format!("  ({})", notes.join(", "))
            };
            println!(
                "    {mark:>6}  {}  {:>9}  {}{notes}",
                date(v.mtime),
                human_bytes(v.allocated),
                tilde(&v.path)
            );
        }
    }
    if r.groups.len() > top {
        println!("… and {} more (--top to see more).", r.groups.len() - top);
    }
    if !r.kept.is_empty() {
        println!(
            "\n{} more groups whose older versions you chose to keep.",
            r.kept.len()
        );
    }
    if r.changed > 0 {
        println!(
            "\nNote: {} files changed since the scan and were skipped.",
            r.changed
        );
    }
}

fn print_cold(r: &diskwise_core::cold::Report, years: f64, top: usize) {
    if r.items.is_empty() {
        println!("Nothing big has gone unchanged for {years} years.");
        return;
    }
    println!(
        "{} in {} folders and files unchanged since before {}. Worth archiving on another",
        human_bytes(r.total()),
        r.items.len(),
        date(r.cutoff)
    );
    println!(
        "drive if you don't need them here (\"unchanged\": opened maybe, but not modified).\n"
    );
    for a in &r.areas {
        println!("{:>9}  {}", human_bytes(a.allocated), tilde(&a.path));
        for &i in a.items.iter().take(top) {
            let it = &r.items[i];
            let what = if it.is_dir {
                format!("{} files", it.files)
            } else {
                "file".into()
            };
            println!(
                "    {:>9}  last change {}  {:>11}  {}{}",
                human_bytes(it.allocated),
                local(it.newest_mtime, "%Y-%m"),
                what,
                tilde(&it.path),
                if it.synced { "  (synced)" } else { "" }
            );
        }
        if a.items.len() > top {
            println!(
                "    … and {} more (--top to see more).",
                a.items.len() - top
            );
        }
    }
}

fn print_growth(g: &diskwise_core::history::Growth, snap: &Snapshot) {
    let delta = g.delta();
    let sign = |d: i64| {
        if d < 0 {
            format!("-{}", human_bytes(d.unsigned_abs()))
        } else {
            format!("+{}", human_bytes(d as u64))
        }
    };
    println!(
        "{}: {} → {} ({}) since {}.\n",
        tilde(&snap.display_root()),
        human_bytes(g.before),
        human_bytes(g.after),
        sign(delta),
        date_time(g.since)
    );
    let section = |title: &str, list: &[diskwise_core::history::Change]| {
        if list.is_empty() {
            return;
        }
        println!("{title}");
        for c in list.iter().take(15) {
            let new = if c.before == 0 {
                "  (new)"
            } else if c.after == 0 {
                "  (gone)"
            } else {
                ""
            };
            println!(
                "  {:>10}  {}{}{new}",
                sign(c.delta()),
                tilde(&c.path),
                if c.is_dir { "/" } else { "" }
            );
            for p in &c.parts {
                println!("  {:>10}      {}", sign(p.delta()), tilde(&p.path));
            }
        }
        if list.len() > 15 {
            println!("  … and {} more.", list.len() - 15);
        }
        println!();
    };
    section("Grew", &g.grew);
    section("Freed", &g.shrank);
    // Access granted or lost isn't growth: say what was left out, and why.
    let unseen = |title: &str, list: &[diskwise_core::history::Change], bytes: u64, now: bool| {
        if bytes == 0 {
            return;
        }
        println!("{title}: {}, not counted", human_bytes(bytes));
        for c in list.iter().take(15) {
            let size = if now { c.after } else { c.before };
            println!("  {:>10}  {}/", human_bytes(size), tilde(&c.path));
        }
        if list.len() > 15 {
            println!("  … and {} more.", list.len() - 15);
        }
        println!();
    };
    unseen(
        "Couldn't be read in the earlier scan",
        &g.now_readable,
        g.now_readable_bytes,
        true,
    );
    unseen(
        "Couldn't be read this time (counted as it was)",
        &g.not_readable,
        g.not_readable_bytes,
        false,
    );
    if g.grew.is_empty() && g.shrank.is_empty() {
        println!("Nothing changed by more than the minimum (--min-change).");
    }
}

fn load_snapshot(file: &Path) -> Result<Snapshot> {
    let bytes = fs::read(file).with_context(|| format!("reading {}", file.display()))?;
    match serde_json::from_slice(&bytes) {
        Ok(snap) => Ok(snap),
        // A scan from diskwise's history keeps only the tree.
        Err(e) => serde_json::from_slice::<diskwise_core::history::Entry>(&bytes)
            .map(diskwise_core::history::Entry::into_snapshot)
            .map_err(|_| e)
            .context("parsing snapshot"),
    }
}

/// `diskwise explain`'s switches.
#[derive(Clone, Copy)]
struct ExplainFlags {
    dry_run: bool,
    fresh: bool,
    snippets: bool,
    json: bool,
}

/// `diskwise explain --export / --import`: the folders as a file for any
/// model, and its answers back in, checked like a local model's.
fn run_transfer(
    snap: &Snapshot,
    rules: Option<&Path>,
    opts: &diskwise_core::explain::Options,
    export: Option<&Path>,
    import: Option<&Path>,
    snippets: bool,
    json: bool,
) -> Result<()> {
    use diskwise_core::explain::{self, export as ex};

    let ruleset = load_rules(snap.platform(), rules)?;
    let findings = diskwise_core::analyze(snap, &ruleset, now());
    let reqs = explain::candidates(snap, &ruleset, &findings, opts);
    if let Some(file) = export {
        if reqs.is_empty() {
            anyhow::bail!(
                "nothing to export: no app or system folder with {} or more that the rules don't recognize",
                human_bytes(opts.min_bytes)
            );
        }
        fs::write(file, ex::to_markdown(&reqs))
            .with_context(|| format!("writing {}", file.display()))?;
        eprintln!(
            "Wrote {} folder{} to {}.\nRead it before sharing it: it lists their paths and the names of their largest items (never any file's contents).\nThen give it to the model of your choice, save its JSON answer, and run: diskwise explain --import <file>",
            reqs.len(),
            if reqs.len() == 1 { "" } else { "s" },
            file.display()
        );
        return Ok(());
    }
    let Some(file) = import else {
        return Ok(());
    };
    let text = fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let (answers, problems) = ex::from_reply(&text, &reqs);
    if json {
        let out: Vec<_> = answers
            .iter()
            .map(|a| {
                let r = &reqs[a.index];
                match &a.answer {
                    Ok(e) => serde_json::json!({ "path": r.path, "bytes": r.bytes, "explanation": e, "rule": explain::rule_snippet(r, e) }),
                    Err(why) => serde_json::json!({ "path": r.path, "bytes": r.bytes, "error": why }),
                }
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({ "answers": out, "problems": problems })
            )?
        );
        return Ok(());
    }
    println!("Guesses from the model you gave the file to: what these folders might be.");
    println!(
        "Not suggestions: diskwise doesn't know these folders and the guesses aren't checked.\n\
         Ask whoever made the app before removing anything.\n"
    );
    for a in &answers {
        let r = &reqs[a.index];
        println!("{}  {}", r.path, human_bytes(r.bytes));
        match &a.answer {
            Ok(e) => {
                println!(
                    "  Probably: {} · the model says {} confidence",
                    e.owner, e.confidence
                );
                println!("  What it may be: {}", e.what);
                if snippets && let Some(t) = explain::rule_snippet(r, e) {
                    println!("  Rule to copy into your rules file:");
                    for line in t.lines() {
                        println!("    {line}");
                    }
                }
            }
            Err(why) => println!("  (answer not used: {why})"),
        }
        println!();
    }
    for p in &problems {
        eprintln!("Note: {p}");
    }
    if answers.is_empty() {
        anyhow::bail!("no usable answers in {}", file.display());
    }
    Ok(())
}

/// Which local model `explain` uses.
struct ModelChoice {
    backend: diskwise_core::explain::Backend,
    model: Option<String>,
}

impl ModelChoice {
    fn connect(
        &self,
    ) -> Result<Box<dyn diskwise_core::explain::Explainer>, diskwise_core::explain::Error> {
        diskwise_core::explain::connect(self.backend, self.model.as_deref())
    }
}

/// An explain error's message without its kind ("unavailable: …").
fn plain(e: &diskwise_core::explain::Error) -> String {
    use diskwise_core::explain::Error;
    match e {
        Error::Unavailable(m) | Error::Failed(m) | Error::Invalid(m) => m.clone(),
    }
}

/// `diskwise explain --eval`: grade the model on folders the rules know.
fn run_eval(
    snap: &Snapshot,
    rules: Option<&Path>,
    opts: &diskwise_core::explain::Options,
    min_given: bool,
    dry_run: bool,
    choice: &ModelChoice,
    json: bool,
) -> Result<()> {
    use diskwise_core::explain::eval;

    let ruleset = load_rules(snap.platform(), rules)?;
    let findings = diskwise_core::analyze(snap, &ruleset, now());
    // Recognized folders are often smaller than the ones worth explaining.
    let min = if min_given {
        opts.min_bytes
    } else {
        100_000_000
    };
    let samples = eval::samples(snap, &findings, min, opts.items, opts.limit);
    if samples.is_empty() {
        anyhow::bail!(
            "no recognized app or system folder of {} or more to check the model on",
            human_bytes(min)
        );
    }
    if dry_run {
        for s in &samples {
            println!(
                "{}  ({}: {}, {})",
                s.request.path, s.rule, s.category, s.safety
            );
            println!("{}\n", serde_json::to_string_pretty(&s.request.payload())?);
        }
        return Ok(());
    }
    let model = choice
        .connect()
        .map_err(|e| anyhow::anyhow!("can't check the model: {}", plain(&e)))?;
    let n = samples.len();
    let (graded, sum) = eval::run(model.as_ref(), samples, |i, s| {
        eprintln!("Asking about {}/{n}: {} …", i + 1, s.request.shown);
    })
    .map_err(|e| anyhow::anyhow!("can't check the model: {e}"))?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "model": model.id(), "summary": sum, "results": graded,
            }))?
        );
        return Ok(());
    }
    println!(
        "{} model on {} folders the rules recognize:\n",
        model.id(),
        sum.asked
    );
    for g in &graded {
        let mark = match (&g.answer, g.category_ok, g.overconfident) {
            (Err(_), ..) => "no answer",
            (_, _, true) => "OVERCONFIDENT",
            (_, true, _) => "agrees",
            _ => "differs",
        };
        println!("{mark:<13} {}", g.sample.request.shown);
        println!(
            "              rule {}: {}, {}",
            g.sample.rule, g.sample.category, g.sample.safety
        );
        match &g.answer {
            Ok(e) => println!(
                "              model: {}, regenerable {:?}, {} confidence → {} · {}",
                String::from(e.category),
                e.regenerable,
                e.confidence,
                e.safety(),
                e.what
            ),
            Err(err) => println!("              {err}"),
        }
    }
    let pct = |k: usize| k * 100 / sum.asked.max(1);
    println!(
        "\nAnswered {}/{}; category agrees on {} ({}%); overconfident on {} ({}%).",
        sum.answered,
        sum.asked,
        sum.category_ok,
        pct(sum.category_ok),
        sum.overconfident,
        pct(sum.overconfident)
    );
    println!("Overconfident = the model was sure it regrows where the rule says to review it.");
    Ok(())
}

/// `diskwise explain`: pick the folders, then ask (or, with `dry_run`, show
/// what would be asked).
fn run_explain(
    snap: &Snapshot,
    rules: Option<&Path>,
    opts: &diskwise_core::explain::Options,
    flags: &ExplainFlags,
    choice: &ModelChoice,
) -> Result<()> {
    let ExplainFlags {
        dry_run,
        fresh,
        snippets,
        json,
    } = *flags;
    use diskwise_core::explain::{self, Error, cache::Cache};

    let now = now();
    let ruleset = load_rules(snap.platform(), rules)?;
    let findings = diskwise_core::analyze(snap, &ruleset, now);
    let reqs = explain::candidates(snap, &ruleset, &findings, opts);
    if reqs.is_empty() {
        eprintln!(
            "Nothing to explain: no app or system folder with {} or more that the rules don't recognize.",
            human_bytes(opts.min_bytes)
        );
        if json {
            println!("[]");
        }
        return Ok(());
    }

    if dry_run {
        if json {
            let out: Vec<_> = reqs
                .iter()
                .map(|r| serde_json::json!({ "path": r.path, "bytes": r.bytes, "sent": r.payload() }))
                .collect();
            println!("{}", serde_json::to_string_pretty(&out)?);
        } else {
            println!(
                "{} folder{} would be described to the model, exactly as below:\n",
                reqs.len(),
                if reqs.len() == 1 { "" } else { "s" }
            );
            for r in &reqs {
                println!("{}  {}", r.path, human_bytes(r.bytes));
                println!("{}\n", serde_json::to_string_pretty(&r.payload())?);
            }
        }
        return Ok(());
    }

    let model = choice.connect().map_err(|e| {
        anyhow::anyhow!(
            "can't explain: {}\n(`diskwise explain --dry-run` shows what would be sent.)",
            plain(&e)
        )
    })?;
    let id = model.id();
    let cache_path = Cache::default_path();
    let mut cache = cache_path
        .as_deref()
        .map(|p| Cache::load(p, now))
        .unwrap_or_default();

    let mut results = Vec::new();
    let mut stopped = None;
    for (i, r) in reqs.iter().enumerate() {
        let cached = if fresh {
            None
        } else {
            cache.get(&id, r).map(|e| e.explanation.clone())
        };
        let answer = match cached {
            Some(e) => Ok((e, true)),
            None => {
                eprintln!("Asking about {}/{}: {} …", i + 1, reqs.len(), r.shown);
                explain::explain(model.as_ref(), r).map(|e| (e, false))
            }
        };
        match &answer {
            Ok((e, false)) => cache.put(&id, r, e.clone(), now),
            // Stop asking, but keep the answers already given.
            Err(Error::Unavailable(why)) => {
                stopped = Some(why.clone());
                break;
            }
            _ => {}
        }
        results.push((r, answer));
    }
    if let Some(p) = &cache_path
        && let Err(e) = cache.save(p)
    {
        eprintln!("Note: couldn't save the answers ({e})");
    }
    if let Some(why) = stopped {
        anyhow::bail!(
            "can't explain: {why} (after {} of {} folders; those answers are saved)",
            results.len(),
            reqs.len()
        );
    }

    if json {
        let out: Vec<_> = results
            .iter()
            .map(|(r, a)| match a {
                Ok((e, cached)) => serde_json::json!({
                    "path": r.path, "bytes": r.bytes, "sent": r.payload(), "model": id,
                    "explanation": e, "cached": cached,
                    "rule": explain::rule_snippet(r, e),
                }),
                Err(err) => serde_json::json!({
                    "path": r.path, "bytes": r.bytes, "sent": r.payload(), "model": id,
                    "error": err.to_string(),
                }),
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }
    println!("AI guesses ({id} model, on this machine): what these folders might be.");
    println!(
        "Not suggestions: diskwise doesn't know these folders and the guesses aren't checked.\n\
         Ask whoever made the app before removing anything.\n"
    );
    for (r, a) in &results {
        println!("{}  {}", r.path, human_bytes(r.bytes));
        match a {
            Ok((e, _)) => {
                println!(
                    "  Probably: {} · the model says {} confidence",
                    e.owner, e.confidence
                );
                println!("  What it may be: {}", e.what);
                if snippets && let Some(t) = explain::rule_snippet(r, e) {
                    println!("  Rule to copy into your rules file:");
                    for line in t.lines() {
                        println!("    {line}");
                    }
                }
            }
            Err(err) => println!("  (no answer: {err})"),
        }
        println!();
    }
    Ok(())
}

/// Built-in rules for `platform`, with the user's file (if any) taking priority.
fn load_rules(platform: &Platform, user: Option<&Path>) -> Result<RuleSet> {
    match user {
        None => RuleSet::builtin_for(platform),
        Some(p) => {
            let text = fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?;
            RuleSet::with_user_rules(platform, &p.display().to_string(), &text)
        }
    }
}

fn print_dupes(r: &diskwise_core::dupes::Report, top: usize) {
    use diskwise_core::dupes::{Action, Shared};
    let mark = |i: usize, action: Option<Action>| match (i, action) {
        (0, _) => "keep",
        (_, Some(Action::Trash)) => "trash",
        (_, Some(Action::StoreOnce)) => "store once",
        (_, Some(Action::Review)) => "review",
        (_, Some(Action::Keep)) => "kept",
        (_, Some(Action::Nothing) | None) => "",
    };
    if r.groups.is_empty() && r.folders.is_empty() && r.near_folders.is_empty() {
        println!("No duplicates that would free space.");
    } else {
        let files: usize = r.groups.iter().map(|g| g.copies.len() - 1).sum();
        let folders: usize = r.folders.iter().map(|g| g.copies.len() - 1).sum();
        println!(
            "{} reclaimable: {} extra folder copies, {} folder pairs mostly the same or sharing files, {} extra file copies.",
            human_bytes(r.reclaimable()),
            folders,
            r.near_folders.len(),
            files
        );
        println!("The first path of each group is the suggested one to keep. For the others:");
        println!(
            "  trash       a stray copy: next to it as \"copy\", \"(1)\", \"_1\" or as its .gz, or left in Downloads"
        );
        println!(
            "  store once  in doubt (or shared with a folder listed below): becomes a clone, so both paths"
        );
        println!("              keep working and the contents are stored once");
        println!("  review      in doubt, and a clone isn't possible here: your call\n");
    }
    if !r.folders.is_empty() {
        println!("Folders");
        for g in r.folders.iter().take(top) {
            println!(
                "{:>9}  {} copies of a folder of {} files, {}",
                human_bytes(g.reclaimable),
                g.copies.len(),
                g.files,
                human_bytes(g.size)
            );
            for (i, c) in g.copies.iter().enumerate() {
                println!("    {:>10}  {}/", mark(i, c.action), c.path);
            }
        }
        if r.folders.len() > top {
            println!(
                "… and {} more folders (--top to see more).",
                r.folders.len() - top
            );
        }
        println!();
    }
    if !r.near_folders.is_empty() {
        println!("Mostly the same, or sharing a lot of files (the first stays as it is)");
        for n in r.near_folders.iter().take(top) {
            let what = if n.contained {
                "partial copy: everything in the second is also in the first".to_string()
            } else if n.overlap {
                format!(
                    "share a lot of files: {} files ({}) are in both",
                    n.same_files,
                    human_bytes(n.same_bytes)
                )
            } else {
                n.short()
            };
            let action = n.copies.get(1).and_then(|c| c.action);
            let mark = match action {
                Some(Action::StoreOnce) => "store once",
                Some(Action::Trash) => "trash",
                Some(Action::Keep) => "kept",
                Some(Action::Nothing) => "",
                _ => "review",
            };
            println!("{:>9}  {what}", human_bytes(n.reclaimable));
            println!("    {:>10}  {}/", "keep", n.a);
            println!("    {mark:>10}  {}/", n.b);
            if n.only_a_count + n.only_b_count > 0 {
                println!(
                    "                only in the first: {}, only in the second: {}{}",
                    n.only_a_count,
                    n.only_b_count,
                    if n.moved > 0 {
                        format!(", {} renamed or moved", n.moved)
                    } else {
                        String::new()
                    }
                );
            }
        }
        if r.near_folders.len() > top {
            println!(
                "… and {} more (--top to see more).",
                r.near_folders.len() - top
            );
        }
        println!();
    }
    if !r.groups.is_empty() {
        println!("Files");
    }
    for g in r.groups.iter().take(top) {
        println!(
            "{:>9}  {} copies of {}",
            human_bytes(g.reclaimable),
            g.copies.len(),
            human_bytes(g.size)
        );
        for (i, c) in g.copies.iter().enumerate() {
            let mark = mark(i, c.action);
            let note = match c.shared {
                _ if i > 0 && c.reference.is_some() => "  (something may refer to it)",
                _ if c.compressed => "  (compressed: holds the same contents)",
                Some(Shared::HardLink) => "  (hard link: frees nothing)",
                Some(Shared::Clone) if c.frees == 0 => "  (clone: frees nothing)",
                Some(Shared::Clone) => "  (partly shared with another file)",
                None => "",
            };
            println!("    {mark:>10}  {}{note}", c.path);
        }
    }
    if r.groups.len() > top {
        println!(
            "… and {} more groups (--top to see more).",
            r.groups.len() - top
        );
    }
    if !r.already_shared.is_empty() {
        println!(
            "\n{} more groups already share their storage (hard links, clones, or a filesystem snapshot), so deleting copies wouldn't free anything.",
            r.already_shared.len()
        );
    }
    let mut notes = Vec::new();
    if r.changed > 0 {
        notes.push(format!(
            "{} files changed since the scan and were skipped",
            r.changed
        ));
    }
    if r.errors > 0 {
        notes.push(format!("{} files couldn't be read", r.errors));
    }
    if !notes.is_empty() {
        println!("\nNote: {}.", notes.join("; "));
    }
}

const WRAP: usize = 92;

const GROUPS: [(Safety, &str); 3] = [
    (Safety::Safe, "SAFE: nothing is lost"),
    (Safety::Caution, "CAUTION: safe after a preparatory step"),
    (Safety::Review, "REVIEW: your data or a judgment call"),
];

fn print_totals(findings: &[Finding]) {
    let sum = |s: Safety| -> u64 {
        findings
            .iter()
            .filter(|f| f.safety == s && f.reclaimable())
            .map(|f| f.bytes)
            .sum()
    };
    println!(
        "\nReclaimable: {} safe, {} after a quick step, {} worth reviewing.",
        human_bytes(sum(Safety::Safe)),
        human_bytes(sum(Safety::Caution)),
        human_bytes(sum(Safety::Review))
    );
}

/// "  (from dl.humble.com)" when macOS recorded where the file was downloaded from.
fn from_note(item: &Item) -> String {
    item.source
        .as_ref()
        .map(|h| format!("  (from {h})"))
        .unwrap_or_default()
}

fn size_label(f: &Finding) -> String {
    if f.size_known {
        human_bytes(f.bytes)
    } else {
        "size ?".to_string()
    }
}

/// One line per finding: size, title, action, and the largest path.
fn print_findings_compact(findings: &[Finding]) {
    print_totals(findings);
    let home = std::env::var("HOME").unwrap_or_default();
    let tilde = |p: &str| match p.strip_prefix(home.as_str()) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
            format!("~{rest}")
        }
        _ => p.to_string(),
    };
    let title_w = findings
        .iter()
        .map(|f| f.title.chars().count())
        .max()
        .unwrap_or(0);
    let action_w = findings
        .iter()
        .map(|f| f.action.to_string().chars().count())
        .max()
        .unwrap_or(0);

    for (safety, heading) in GROUPS {
        let group: Vec<_> = findings.iter().filter(|f| f.safety == safety).collect();
        if group.is_empty() {
            continue;
        }
        println!("\n{heading}");
        for f in group {
            let location = match f.items.as_slice() {
                [] => String::new(),
                [one] => format!("{}{}", tilde(&one.path), from_note(one)),
                [first, rest @ ..] => format!(
                    "{}{} (+{} more)",
                    tilde(&first.path),
                    from_note(first),
                    rest.len()
                ),
            };
            let line = format!(
                "{:>9}  {:<title_w$}  {:<action_w$}  {location}",
                size_label(f),
                f.title,
                f.action.to_string(),
            );
            println!("{}", line.trim_end());
        }
    }
}

fn print_findings(findings: &[Finding], max_items: usize) {
    print_totals(findings);

    for (safety, heading) in GROUPS {
        let group: Vec<_> = findings.iter().filter(|f| f.safety == safety).collect();
        if group.is_empty() {
            continue;
        }
        println!(
            "\n── {heading} {}",
            "─".repeat(WRAP.saturating_sub(heading.len() + 4))
        );
        for f in group {
            let size = size_label(f);
            println!("\n{size:>9}  {}   [{} · {}]", f.title, f.category, f.action);
            print_wrapped("", &f.why);
            print_wrapped("→ ", &f.how);
            if let Some(p) = &f.prevent {
                print_wrapped("Prevent: ", p);
            }
            for item in f.items.iter().take(max_items) {
                println!(
                    "           {:>9}  {}{}",
                    human_bytes(item.bytes),
                    item.path,
                    from_note(item)
                );
            }
            if f.items.len() > max_items {
                let rest: u64 = f.items[max_items..].iter().map(|i| i.bytes).sum();
                println!(
                    "           {:>9}  … and {} more",
                    human_bytes(rest),
                    f.items.len() - max_items
                );
            }
        }
    }
}

/// Print `text` word-wrapped under the finding title, with `lead` on the first line.
fn print_wrapped(lead: &str, text: &str) {
    let indent = " ".repeat(11);
    let mut line = format!("{indent}{lead}");
    let mut empty = true;
    for word in text.split_whitespace() {
        if !empty && line.chars().count() + 1 + word.chars().count() > WRAP {
            println!("{line}");
            line = format!("{indent}{}", " ".repeat(lead.chars().count()));
            empty = true;
        }
        if !empty {
            line.push(' ');
        }
        line.push_str(word);
        empty = false;
    }
    println!("{line}");
}

fn print_report(snap: &Snapshot, view: &ViewArgs) {
    let t = &snap.tree;
    println!(
        "\n{}  —  {} on disk, {} files, {} folders, scanned in {:.1}s",
        snap.root,
        human_bytes(t.allocated),
        t.files,
        t.dirs,
        snap.duration_ms as f64 / 1000.0
    );

    if let Some(sys) = &snap.system {
        if sys.container.is_none()
            && let Some(fs) = &sys.filesystem
        {
            let used = fs.capacity.saturating_sub(fs.free);
            println!(
                "\nFilesystem: {} used of {}, {} free ({:.0}% full)",
                human_bytes(used),
                human_bytes(fs.capacity),
                human_bytes(fs.free),
                used as f64 / fs.capacity.max(1) as f64 * 100.0
            );
        }
        if !sys.mounts.is_empty() {
            println!("\nMounted filesystems:");
            for m in sys.unique_mounts() {
                let used = m.capacity.saturating_sub(m.free);
                println!(
                    "  {:>10} used of {:>10} ({:>3.0}%)  {} [{}]",
                    human_bytes(used),
                    human_bytes(m.capacity),
                    used as f64 / m.capacity.max(1) as f64 * 100.0,
                    m.mount_point,
                    m.fs_type
                );
            }
        }
        if let Some(c) = &sys.container {
            let used = c.capacity.saturating_sub(c.free);
            println!(
                "\nDisk ({}): {} used of {}, {} free ({:.0}% full)",
                c.reference,
                human_bytes(used),
                human_bytes(c.capacity),
                human_bytes(c.free),
                used as f64 / c.capacity as f64 * 100.0
            );
            println!("\nAPFS volumes (shared space):");
            for v in &c.volumes {
                println!(
                    "  {:>10}  {} [{}]",
                    human_bytes(v.used),
                    v.name,
                    v.roles.join(", ")
                );
            }
            if let Some(data) = c
                .volumes
                .iter()
                .find(|v| v.roles.iter().any(|r| r == "Data"))
                && snap.root == platform::MACOS.default_root
                && data.used > t.allocated
            {
                println!(
                    "\n  Data volume uses {} but the scan found {}: {} is in snapshots,\n  \
                         purgeable space, or folders the scan could not read.",
                    human_bytes(data.used),
                    human_bytes(t.allocated),
                    human_bytes(data.used - t.allocated)
                );
            }
        }
        if let Some(s) = &sys.swap {
            println!(
                "\nSwap: {} used of {} allocated",
                human_bytes(s.used),
                human_bytes(s.total)
            );
        }
        if !sys.snapshots.is_empty() {
            println!(
                "\nLocal snapshots ({}), size not reported by macOS:",
                sys.snapshots.len()
            );
            for s in &sys.snapshots {
                println!("  {s}");
            }
        }
        for w in &sys.warnings {
            println!("\n  warning: {w}");
        }
    }

    if !snap.skipped_mounts.is_empty() {
        println!("\nNot scanned (separate filesystems; scan them directly or use --cross-mounts):");
        for m in &snap.skipped_mounts {
            println!("  {}", snap.platform().display_path(m));
        }
    }

    println!("\nLargest items:");
    print_tree(t, 0, view, t.allocated);

    if snap.errors.count > 0 {
        let hint = if snap.platform().os == "macos" {
            "grant your terminal Full Disk Access\n(System Settings → Privacy & Security → Full Disk Access)"
        } else {
            "run as root (sudo) to include other users' files"
        };
        println!(
            "\n{} paths could not be read. If this is high, {hint}. First few:",
            snap.errors.count
        );
        for s in snap.errors.samples.iter().take(5) {
            println!("  {s}");
        }
    }
}

fn print_tree(node: &Node, level: usize, view: &ViewArgs, total: u64) {
    if level >= view.depth {
        return;
    }
    for child in node.children.iter().take(view.top) {
        let pct = if total > 0 {
            child.allocated as f64 / total as f64 * 100.0
        } else {
            0.0
        };
        let marker = match (child.kind, &child.target) {
            (NodeKind::Dir, _) => "/".to_string(),
            (NodeKind::Link, Some(t)) => format!(" → {t}"),
            _ => String::new(),
        };
        let note = if child.incomplete {
            "  (partly unreadable)"
        } else {
            ""
        };
        println!(
            "{}{:>10} {:>5.1}%  {}{}{}",
            "  ".repeat(level + 1),
            human_bytes(child.allocated),
            pct,
            child.name,
            marker,
            note
        );
        print_tree(child, level + 1, view, total);
    }
}
