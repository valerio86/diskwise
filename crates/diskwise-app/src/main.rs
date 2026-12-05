//! diskwise desktop app: a Tauri shell around `diskwise-core`.
//!
//! Usage: `diskwise-app [PATH]` scans PATH (default: the whole disk);
//! `diskwise-app --from snapshot.json` opens a saved scan instead.

// No console window on Windows release builds (harmless elsewhere).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod session;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use diskwise_core::dupes::{Action as DupeAction, DupeProgress};
use diskwise_core::scan::ScanProgress;
use diskwise_core::{DEFAULT_ROOT, RuleSet, ScanOptions, Snapshot};
use serde::Serialize;
use session::dupes::{DupePlan, DupesView, KeeperResult};
use session::overtime::OverTimeView;
use session::settings::SettingsView;
use session::{Plan, Session, Summary, TrashResult, View};
use tauri::{AppHandle, Emitter, State};

/// Where to get data from, decided by the command line.
enum Source {
    Scan(PathBuf),
    Saved(PathBuf),
}

struct AppState {
    source: Source,
    session: Mutex<Option<Session>>,
    scanning: AtomicBool,
}

#[derive(Clone, Serialize)]
struct Progress {
    root: String,
    files: u64,
    dirs: u64,
    bytes: u64,
    seconds: f64,
}

#[derive(Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ScanDone {
    Ready,
    Failed { message: String },
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// `live`: scanned in this run (so the disk matches it and trashing is allowed),
/// as opposed to loaded from a saved file.
fn open_session(snap: Snapshot, live: bool) -> Result<Session, String> {
    let rules = RuleSet::builtin_for(snap.platform()).map_err(|e| format!("{e:#}"))?;
    Ok(Session::new(snap, rules, now(), live))
}

fn load_saved(file: &std::path::Path) -> Result<Snapshot, String> {
    std::fs::read(file)
        .map_err(|e| format!("Couldn't read {}: {e}", file.display()))
        .and_then(|b| {
            serde_json::from_slice::<Snapshot>(&b)
                .map_err(|e| format!("{} isn't a diskwise snapshot: {e}", file.display()))
        })
}

/// Start a scan (or load the saved snapshot) in the background. Progress arrives
/// as `scan-progress` events and the end as one `scan-done` event.
#[tauri::command]
async fn start_scan(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    rescan: bool,
) -> Result<(), String> {
    if state.scanning.swap(true, Ordering::SeqCst) {
        return Err("A scan is already running.".into());
    }
    let state = Arc::clone(&state);
    std::thread::spawn(move || {
        // The folder an earlier scan or snapshot covered, if any.
        let scanned_root = lock(&state.session)
            .as_ref()
            .map(|s| PathBuf::from(&s.snap.root));
        let result = match (&state.source, rescan, scanned_root) {
            // Rescanning a saved snapshot scans the folder it came from…
            (Source::Saved(_), true, Some(root)) => {
                scan_with_progress(&app, &root).and_then(|s| open_session(s, true))
            }
            // …but if the file never loaded, there's no folder: retry the file.
            (Source::Saved(file), _, _) => load_saved(file).and_then(|s| open_session(s, false)),
            (Source::Scan(root), _, _) => {
                scan_with_progress(&app, root).and_then(|s| open_session(s, true))
            }
        };
        let ready = result.is_ok();
        let done = match result {
            Ok(session) => {
                let mut guard = lock(&state.session);
                let mut session = session;
                // Background checks still running for the old scan must
                // never match the new one's runs.
                if let Some(old) = guard.as_ref() {
                    session.carry_generations(old);
                }
                *guard = Some(session);
                ScanDone::Ready
            }
            Err(message) => ScanDone::Failed { message },
        };
        state.scanning.store(false, Ordering::SeqCst);
        let _ = app.emit("scan-done", done);
        if ready {
            check_dupes(&app, &state);
            check_ai(&app, &state);
        }
    });
    Ok(())
}

#[derive(Clone, Serialize)]
struct DupeProgressEvent {
    done: u64,
    total: u64,
}

/// Work out the Over time section again, outside the session lock (it stats
/// files and reads a saved scan), then tell the UI.
fn refresh_overtime(app: &AppHandle, state: &Arc<AppState>) {
    let Some(job) = lock(&state.session).as_ref().map(|s| s.overtime_job()) else {
        return;
    };
    let ot = session::overtime::compute(&job.0, &job.1, &job.2);
    // Dropped if a rescan or a new choice came meanwhile: its own refresh follows.
    let kept = lock(&state.session)
        .as_mut()
        .is_some_and(|s| s.set_overtime(&job, ot));
    if kept {
        let _ = app.emit("overtime-done", ());
    }
}

/// Look for duplicates in the background on a copy of the scan. Progress
/// arrives as `dupes-progress` events and the end as `dupes-done`; a check
/// started later (or a rescan) makes this one's result be ignored.
fn check_dupes(app: &AppHandle, state: &Arc<AppState>) {
    // Whatever changed the duplicates (a scan, a Trash move, a choice) changes
    // what's over time too; that part is quick, so it's done right here.
    refresh_overtime(app, state);
    let Some(job) = lock(&state.session).as_mut().and_then(|s| s.begin_dupes()) else {
        let _ = app.emit("dupes-done", ());
        return;
    };
    let (app, state) = (app.clone(), Arc::clone(state));
    std::thread::spawn(move || {
        let progress = Arc::new(DupeProgress::default());
        let p = progress.clone();
        let worker = std::thread::spawn(move || {
            let report =
                diskwise_core::dupes::find(&job.snap, job.cache.as_deref(), Some(p), &job.prefs);
            (job.generation, report)
        });
        while !worker.is_finished() {
            let _ = app.emit(
                "dupes-progress",
                DupeProgressEvent {
                    done: progress.done_bytes.load(Ordering::Relaxed),
                    total: progress.total_bytes.load(Ordering::Relaxed),
                },
            );
            std::thread::sleep(Duration::from_millis(150));
        }
        if let Ok((generation, report)) = worker.join()
            && let Some(s) = lock(&state.session).as_mut()
        {
            s.finish_dupes(generation, report);
        }
        let _ = app.emit("dupes-done", ());
    });
}

/// Ask the local model about unrecognized folders, if it's on: one folder at
/// a time in the background, an `ai` event after each update.
fn check_ai(app: &AppHandle, state: &Arc<AppState>) {
    let job = lock(&state.session).as_mut().and_then(|s| s.begin_ai());
    let _ = app.emit("ai", ());
    let Some(job) = job else {
        return;
    };
    let (app, state) = (app.clone(), Arc::clone(state));
    std::thread::spawn(move || {
        let cache = diskwise_core::explain::cache::Cache::default_path();
        diskwise_core::explain::run::ask_all(
            job.backend,
            job.model.as_deref(),
            &job.requests,
            cache.as_deref(),
            now(),
            false,
            |u| {
                // A newer run (rescan, settings change) makes this one stale.
                let current = lock(&state.session)
                    .as_mut()
                    .is_some_and(|s| s.ai_update(job.generation, u));
                if current {
                    let _ = app.emit("ai", ());
                }
                current
            },
        );
    });
}

fn scan_with_progress(app: &AppHandle, root: &std::path::Path) -> Result<Snapshot, String> {
    let progress = Arc::new(ScanProgress::default());
    let opts = ScanOptions {
        progress: Some(progress.clone()),
        ..Default::default()
    };
    let root_owned = root.to_path_buf();
    let worker = std::thread::spawn(move || {
        let snap = diskwise_core::snapshot(&root_owned, opts, true)?;
        // Kept for "what grew since last time"; a failure only costs that.
        let _ = diskwise_core::history::remember(&snap);
        Ok::<_, std::io::Error>(snap)
    });
    let started = Instant::now();
    let label = root.display().to_string();
    while !worker.is_finished() {
        let _ = app.emit(
            "scan-progress",
            Progress {
                root: label.clone(),
                files: progress.files.load(Ordering::Relaxed),
                dirs: progress.dirs.load(Ordering::Relaxed),
                bytes: progress.bytes.load(Ordering::Relaxed),
                seconds: started.elapsed().as_secs_f64(),
            },
        );
        std::thread::sleep(Duration::from_millis(120));
    }
    worker
        .join()
        .map_err(|_| "The scan stopped unexpectedly.".to_string())?
        .map_err(|e| format!("Couldn't scan {}: {e}", root.display()))
}

/// Lock, recovering from a panic in an earlier command instead of failing every
/// command after it (the session data is still consistent: each command either
/// finishes its update or doesn't start it).
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn with_session<T>(state: &AppState, f: impl FnOnce(&mut Session) -> T) -> Result<T, String> {
    let mut guard = lock(&state.session);
    let session = guard.as_mut().ok_or("No scan yet.")?;
    Ok(f(session))
}

// Commands are async so Tauri runs them off the main thread: the window keeps
// responding while they work.

#[tauri::command]
async fn summary(state: State<'_, Arc<AppState>>) -> Result<Summary, String> {
    with_session(&state, |s| s.summary())
}

#[tauri::command]
async fn view(state: State<'_, Arc<AppState>>, path: Option<String>) -> Result<View, String> {
    with_session(&state, |s| s.view(path.as_deref()))?
        .ok_or_else(|| "That folder isn't in the scan.".into())
}

#[tauri::command]
async fn plan_path(state: State<'_, Arc<AppState>>, path: String) -> Result<Plan, String> {
    with_session(&state, |s| s.plan_path(&path))
}

/// Suggestions are named by id: positions change when they re-sort.
#[tauri::command]
async fn plan_finding(state: State<'_, Arc<AppState>>, id: String) -> Result<Plan, String> {
    with_session(&state, |s| s.plan_finding(&id))
}

/// Moving to the Trash can take a while (copies across filesystems on Linux), so
/// it runs on a blocking-friendly worker thread.
#[tauri::command]
async fn trash(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    paths: Vec<String>,
) -> Result<TrashResult, String> {
    let st = Arc::clone(&state);
    let result = tauri::async_runtime::spawn_blocking(move || {
        with_session(&st, |s| s.trash_for_real(&paths))
    })
    .await
    .map_err(|e| format!("Moving to the Trash stopped unexpectedly: {e}"))??;
    // What's left may have changed: check duplicates again.
    check_dupes(&app, &state);
    Ok(result)
}

#[tauri::command]
async fn dupes(state: State<'_, Arc<AppState>>) -> Result<DupesView, String> {
    with_session(&state, |s| s.dupes_view())
}

#[tauri::command]
async fn dupe_set_action(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    id: String,
    path: String,
    action: DupeAction,
) -> Result<DupesView, String> {
    let kept_changed = with_session(&state, |s| s.dupe_set_action(&id, &path, action))??;
    if kept_changed {
        // Over time honors "kept as it is" too; the UI reloads it on `overtime-done`.
        refresh_overtime(&app, &state);
    }
    with_session(&state, |s| s.dupes_view())
}

#[tauri::command]
async fn dupe_set_keeper(
    state: State<'_, Arc<AppState>>,
    id: String,
    path: String,
) -> Result<KeeperResult, String> {
    with_session(&state, |s| s.dupe_set_keeper(&id, &path))?
}

/// "Always prefer copies in `prefer` over `over`": saved, then checked again.
#[tauri::command]
async fn dupe_prefer_folder(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    prefer: String,
    over: String,
) -> Result<(), String> {
    with_session(&state, |s| s.dupe_prefer_folder(&prefer, &over))??;
    check_dupes(&app, &state);
    Ok(())
}

#[tauri::command]
async fn dupe_folder_options(
    state: State<'_, Arc<AppState>>,
    id: String,
    path: String,
) -> Result<Vec<String>, String> {
    with_session(&state, |s| s.dupe_folder_options(&id, &path))
}

#[tauri::command]
async fn dupe_mark_intentional(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    folder: String,
) -> Result<(), String> {
    with_session(&state, |s| s.dupe_mark_intentional(&folder))??;
    check_dupes(&app, &state);
    Ok(())
}

#[tauri::command]
async fn dupe_remembered(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<diskwise_core::dupes::prefs::Remembered>, String> {
    with_session(&state, |s| s.dupe_remembered())
}

/// Forget a remembered choice, then check duplicates again.
#[tauri::command]
async fn dupe_forget(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    key: String,
) -> Result<Vec<diskwise_core::dupes::prefs::Remembered>, String> {
    let left = with_session(&state, |s| s.dupe_forget(&key))??;
    check_dupes(&app, &state);
    Ok(left)
}

#[tauri::command]
async fn overtime(state: State<'_, Arc<AppState>>) -> Result<OverTimeView, String> {
    with_session(&state, |s| s.overtime_view())
}

/// Keep an older version as it is, or a cold folder here; then check again
/// (duplicates share the remembered choices).
#[tauri::command]
async fn overtime_keep(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    path: String,
    kind: String,
) -> Result<(), String> {
    with_session(&state, |s| s.overtime_keep(&path, &kind))??;
    if kind == "version" {
        // Duplicates honor "kept as it is" too (this also refreshes Over time).
        check_dupes(&app, &state);
    } else {
        refresh_overtime(&app, &state);
    }
    Ok(())
}

/// Whether this app can read what Full Disk Access guards (`None`: can't
/// tell, e.g. on Linux).
#[tauri::command]
async fn full_disk_access() -> Option<bool> {
    diskwise_core::access::granted()
}

/// Open System Settings at Full Disk Access, with this app shown in Finder,
/// ready to drag into the list (macOS never lets an app grant it itself).
#[tauri::command]
async fn open_full_disk_access() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("Couldn't find this app: {e}"))?;
    let app = diskwise_core::access::bundle_of(&exe).unwrap_or(exe);
    diskwise_core::access::open_settings(Some(&app))
}

/// Start the app again: macOS applies Full Disk Access granted while an app
/// runs only from its next launch.
#[tauri::command]
fn relaunch(app: AppHandle) {
    app.restart();
}

#[tauri::command]
async fn ai_view(state: State<'_, Arc<AppState>>) -> Result<session::ai::AiView, String> {
    with_session(&state, |s| s.ai_view())
}

#[tauri::command]
async fn settings_get(state: State<'_, Arc<AppState>>) -> Result<SettingsView, String> {
    with_session(&state, |s| s.settings_view())
}

/// Save the settings, then check again whatever they change.
#[tauri::command]
async fn settings_set(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    settings: diskwise_core::settings::Settings,
) -> Result<SettingsView, String> {
    let changed = with_session(&state, |s| s.set_settings(settings))??;
    if changed.time && diskwise_core::schedule::status().installed {
        // Move the installed job to the new time.
        let time = with_session(&state, |s| s.settings.snapshots.time.clone())?;
        install_snapshots(&time)?;
    }
    if changed.duplicates {
        check_dupes(&app, &state);
    } else if changed.over_time {
        refresh_overtime(&app, &state);
    }
    if changed.llm {
        check_ai(&app, &state);
    }
    with_session(&state, |s| s.settings_view())
}

/// The daily job runs this app with `--snapshot`.
fn install_snapshots(time: &str) -> Result<(), String> {
    let program = std::env::current_exe().map_err(|e| format!("Couldn't find this app: {e}"))?;
    diskwise_core::schedule::install(&program, &["--snapshot"], time)
}

#[tauri::command]
async fn snapshots_on(state: State<'_, Arc<AppState>>) -> Result<SettingsView, String> {
    let time = with_session(&state, |s| s.settings.snapshots.time.clone())?;
    install_snapshots(&time)?;
    with_session(&state, |s| s.settings_view())
}

#[tauri::command]
async fn snapshots_off(state: State<'_, Arc<AppState>>) -> Result<SettingsView, String> {
    diskwise_core::schedule::uninstall()?;
    with_session(&state, |s| s.settings_view())
}

#[tauri::command]
async fn snapshots_run() -> Result<(), String> {
    diskwise_core::schedule::run_now()
}

#[tauri::command]
async fn dupe_plan(state: State<'_, Arc<AppState>>, ids: Vec<String>) -> Result<DupePlan, String> {
    with_session(&state, |s| s.dupe_plan(&ids))
}

/// Carry out one or more groups' choices; may take a while (hashing, cloning), so it
/// runs on a blocking-friendly worker thread. Then duplicates are checked again.
#[tauri::command]
async fn dupe_apply(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    ids: Vec<String>,
    steps: Vec<diskwise_core::dupes::act::Step>,
) -> Result<TrashResult, String> {
    let st = Arc::clone(&state);
    let result = tauri::async_runtime::spawn_blocking(move || {
        with_session(&st, |s| {
            s.dupe_apply(&ids, &steps, &diskwise_core::actions::move_to_trash)
        })
    })
    .await
    .map_err(|e| format!("Stopped unexpectedly: {e}"))??;
    check_dupes(&app, &state);
    Ok(result)
}

/// Show an item in Finder (macOS) or its folder in the file manager (Linux).
#[tauri::command]
async fn reveal(state: State<'_, Arc<AppState>>, path: String) -> Result<(), String> {
    let real = with_session(&state, |s| s.snap.real_path(&path))?;
    #[cfg(target_os = "macos")]
    let status = std::process::Command::new("open")
        .args(["-R", &real])
        .status();
    #[cfg(not(target_os = "macos"))]
    let status = std::process::Command::new("xdg-open")
        .arg(
            std::path::Path::new(&real)
                .parent()
                .unwrap_or(std::path::Path::new("/")),
        )
        .status();
    match status {
        Ok(s) if s.success() => Ok(()),
        Ok(_) | Err(_) => Err(format!("Couldn't show {path}.")),
    }
}

fn parse_args() -> Source {
    let mut args = std::env::args().skip(1);
    match (args.next(), args.next()) {
        (Some(flag), Some(file)) if flag == "--from" => Source::Saved(PathBuf::from(file)),
        (Some(path), None) if !path.starts_with('-') => Source::Scan(PathBuf::from(path)),
        _ => Source::Scan(PathBuf::from(DEFAULT_ROOT)),
    }
}

fn main() {
    // The daily snapshot job runs the app headless: scan, keep, exit.
    if std::env::args().nth(1).as_deref() == Some("--snapshot") {
        let settings = diskwise_core::settings::Settings::current();
        let run = diskwise_core::schedule::run_snapshots(&settings, now(), true);
        std::process::exit(if run.ok { 0 } else { 1 });
    }
    let state = Arc::new(AppState {
        source: parse_args(),
        session: Mutex::new(None),
        scanning: AtomicBool::new(false),
    });
    tauri::Builder::default()
        .manage(state)
        .invoke_handler(tauri::generate_handler![
            start_scan,
            ai_view,
            full_disk_access,
            open_full_disk_access,
            relaunch,
            summary,
            view,
            plan_path,
            plan_finding,
            trash,
            reveal,
            dupes,
            dupe_set_action,
            dupe_set_keeper,
            dupe_prefer_folder,
            dupe_folder_options,
            dupe_mark_intentional,
            dupe_remembered,
            dupe_forget,
            dupe_plan,
            overtime,
            overtime_keep,
            settings_get,
            settings_set,
            snapshots_on,
            snapshots_off,
            snapshots_run,
            dupe_apply
        ])
        .run(tauri::generate_context!())
        .expect("error while running diskwise");
}
