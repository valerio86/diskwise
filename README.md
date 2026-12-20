# diskwise

A disk-space analyzer for macOS and Linux that tells you **what** is taking
the space, **whether it's safe to remove**, and **how to stop it coming back**.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/app-suggestions-dark.png">
  <img alt="The desktop app's Suggestions: 26 GB safe to clean now, 31 GB after a quick step, 17 GB worth reviewing, with Xcode DerivedData selected and what to do about it" src="docs/images/app-suggestions-light.png">
</picture>

Most disk tools show you *where* the space went and leave the rest to you.
diskwise knows the usual suspects (app caches, build output, package
managers, old installers, iPhone backups, Docker images, Lightroom previews,
the space macOS hides in snapshots and Preboot) and, for each, says what it
is, how safe it is to clear and how.

- **Suggestions, safest first**: *safe* (nothing is lost), *safe after a
  step* (quit the app first, check the project), and *your call*.
- **Duplicates**: identical files and whole copied folders, with what
  removing them would *really* free (clones and hard links count as nothing).
  Copies can go to the Trash or be stored once as an APFS clone.
- **Over time**: what grew since earlier scans, older versions of the same
  file, and big things nobody has changed in years.
- **Unrecognized folders** can be explained by a model running on your own
  Mac (optional; nothing leaves the machine).
- **Never deletes anything outright**: items go to the Trash after a
  confirmation, and are checked again right before.

It comes as a command-line tool with a terminal UI (works over SSH, on
servers too) and as a desktop app; both use the same core.

## Install

With [Homebrew](https://brew.sh) (macOS or Linux), the command-line tool and
its terminal UI:

```sh
brew install valerio86/tap/diskwise
```

Or without Homebrew:

```sh
curl -fsSL https://raw.githubusercontent.com/valerio86/diskwise/main/install.sh | sh
```

It downloads the latest release for your machine, checks its SHA-256, and puts
`diskwise` in `~/.local/bin` (`DISKWISE_INSTALL_DIR` to change it,
`DISKWISE_VERSION=v0.2.0` for a given release). No sudo, nothing else changed.
Linux builds are static, so they run on any distribution. Archives for each
platform are also on the [releases page](https://github.com/valerio86/diskwise/releases).

**The desktop app**: add `--app` to the same command:

```sh
curl -fsSL https://raw.githubusercontent.com/valerio86/diskwise/main/install.sh | sh -s -- --app
```

- **macOS**: puts `diskwise.app` in `~/Applications`. The app is ad-hoc
  signed, not notarized by Apple (no Developer ID). Fetched with `curl` it
  isn't quarantined, so it opens normally; downloaded from the releases page
  in a browser, macOS blocks it the first time (right-click → Open, or
  `xattr -d com.apple.quarantine diskwise.app`).
- **Linux (x86_64 and arm64)**: puts an AppImage in
  `~/.local/bin/diskwise-app` and adds it to the app menu (AppImages need
  FUSE 2 on some distributions: `sudo apt install libfuse2`). A `.deb` is on
  the releases page too.

### Full Disk Access (macOS)

To see everything, diskwise needs **Full Disk Access**, and macOS only lets
you grant it yourself. diskwise gets you there: the installer offers to open
System Settings at Full Disk Access with the right app shown in Finder, ready
to drag into the list; `diskwise access` checks it (for your terminal, the
daily snapshots job and the app) and `diskwise access --open` opens that page
any time; the desktop app walks you through it on first launch and notices
when it's done. The app needs its own entry (macOS may ask again after an
update). On Linux, run as root to include other users' files. Either way,
unreadable folders are reported rather than silently skipped.

## Getting started

```sh
diskwise tui            # scan and browse in the terminal
diskwise suggest        # or just print the suggestions
```

or open the desktop app. Both scan the whole disk by default (on macOS, the
Data volume, which holds everything that's yours), or give a folder:
`diskwise tui ~/Library`.

## The terminal UI

![The terminal UI's Suggestions tab: a summary of what changed over time, then suggestions grouped as safe, caution and review, each with its size, action and path](docs/images/tui-suggestions.png)

`diskwise tui` scans (with live progress) and opens an `ncdu`-style browser
that works locally or over SSH. Its tabs:

1. **Suggestions** (opens here): everything diskwise found, safest first,
   with a few lines on what changed over time above. Enter shows the item in
   the browser.
2. **Browse**: folders by size with bars. Items a suggestion covers are tagged
   and color-coded (blue safe, amber caution, pink review: checked for
   color-vision deficiency); folders show how much is cleanable inside them.
   The details pane says what an item is and how to clear it.
3. **Duplicates**: see [Duplicates](#duplicates).
4. **Over time**: growth, older versions and cold data (see
   [Over time](#over-time)). Enter shows an item in the browser; ←→ picks a
   version; `p` keeps an older version as it is, or says a cold folder belongs
   here; `m` lists what's remembered.
5. **Settings** (`5` or `,`): daily snapshots, which checks run, Over time
   thresholds, colors, remembered choices. Saved as you change them.

![Moving an app cache to the Trash from the browser: the dialog shows the exact path and total, and the details pane says what the item is](docs/images/tui-trash.png)

- **Move to Trash** (`d`): always asks first, showing the exact paths, total,
  and any caution. Items that should be cleared inside their app, need an
  admin password, or only explain space get instructions instead. See
  [Moving things to the Trash, safely](#moving-things-to-the-trash-safely).
- **Links** to folders are always listed, in italics as `name → target`: what
  they point to is counted where it lives. Enter follows a link when its
  target was scanned. Moving a link to the Trash moves only the link (the
  dialog says so), and rules never match links.
- `s` sorts by size, name or oldest first; `r` rescans; `?` lists all keys.
- **Colors** follow what the terminal supports: exact colors where
  `COLORTERM=truecolor`, the 256-color palette for `*-256color` terminals (and
  macOS Terminal, iTerm, VS Code, …), the 16 standard colors for basic ones, and
  none with `NO_COLOR` or `TERM=dumb` (inverse video and `█░` bars instead).
  Override with `--color auto|truecolor|256|16|none`. The selected row and text
  are readable on light and dark terminal themes alike.

## The desktop app

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/app-map-dark.png">
  <img alt="The desktop app's map of a home folder: caches, build output and the Trash in blue (safe), Docker, Chrome's AI model, Lightroom previews and a Python environment in amber (after a step), old downloads and an old render in pink (your call)" src="docs/images/app-map-light.png">
</picture>

A map of the disk where only space a suggestion covers is colored: blue
safe to clean, amber safe after a step, pink your call. Untouched space stays
gray, so the map lights up where you can reclaim space. Large folders show
their contents in miniature, filled from the bottom with the space that's
cleanable deeper inside: the safe part in blue, the safe-after-a-step part in
amber above it.

The same sections as the TUI (⌘1 … ⌘4, Settings with ⌘, or the gear):

- **Suggestions** (opens first): totals, then a list grouped by safety with
  bars on one scale (only for space you can free), and the whole selected
  suggestion beside it: what it is, what to do, how to stop it coming back,
  every path. "Show on map" jumps to Browse with its items highlighted.
- **Browse**: the map, or a List view with the same data as a table, and a
  narrow panel explaining the selection.
- **Duplicates** and **Over time**: as in the TUI, with charts for growth.

Moving to the Trash works as in the TUI (confirmation, refusals,
verification), using the same core code. The safety colors were checked with
a color-vision-deficiency validator in both light and dark mode (the obvious
green/amber pair fails for protanopia, so safe is blue). The app follows the
system light/dark setting.

## Suggestions

Everything diskwise finds is grouped by how safe it is to act on:

- **safe**: nothing is lost (caches, logs, build output of projects you
  haven't built for a month, installers you can download again)
- **caution**: safe after a preparatory step (quit the app first, check the
  project). Build output of projects you're working on is here: Rust
  `target/`, Gradle and CMake build folders, `.next`, SwiftPM's `.build`,
  folders tagged with `CACHEDIR.TAG`. Each is recognized by its project file
  (or `CMakeCache.txt` inside), never by a name like `build/` alone, which
  could hold an app's exports
- **review**: your data or a judgment call, plus explanations of space you
  can't simply delete (Preboot, snapshots, the gap a file walk can't see)

Each suggestion says what the item is, how to clear it, and, where it matters,
how to stop it coming back (e.g. Chrome re-downloads its on-device AI model
unless a policy is set). Installers in Downloads are split by where they came
from, as macOS recorded it: bought from a store (Humble, GOG, itch.io, …) →
back it up first, since it may not be downloadable later; from a major vendor
→ safe to trash; unknown → check first. Only host names are read and shown:
the recorded download URLs can contain purchase keys.

Suggestions come from [rules](#rules) that describe standard app and tool
layouts, so they work the same on any machine.

## Duplicates

<img alt="The Duplicates section: a copied photo folder, a photo saved again to Downloads and a '(1)' copy of a report; the folder copy is set to Store once" src="docs/images/app-duplicates.png">

`diskwise dupes [FOLDER]` (default: your home folder), the TUI's tab 3 and the
app's Duplicates section find files of 1 MB or more with identical contents,
and suggest which copy to keep (the one outside Downloads/Desktop, without
"copy" or "(1)" in its name, then the oldest).

- Only your own files are compared: not ~/Library, tools' dot-folders, app
  packages (`.app`, Photos/Lightroom libraries) or `.git`/`node_modules`.
- The space shown is what removing the extra copies would **really** free.
  Hard links and APFS clones (Finder's Duplicate) share storage, so they count
  as nothing; on Linux, files with reflinked extents count as nothing too.
- Files are compared by size, then their first and last 64 KB, then a full
  BLAKE3 hash. Full hashes are cached (`~/Library/Caches/diskwise`,
  `~/.cache/diskwise` on Linux), so reruns only read files that changed.
- Copied **folders** are reported once, at their top, not as hundreds of
  files. Folders that are **mostly the same**, where one is a **partial
  copy** of the other, or that **share a lot of files** (say, wallpapers
  picked from the same photos: at least 5 files and 20 MB, or half of the
  smaller folder) are listed too, as one row each, with what's only on each
  side. Folders that only share files are never sent to the Trash: their
  shared files can be stored once. A download whose files were later sorted
  into several folders is compared with the folder holding all of them, and
  a download folder whose every file is already kept elsewhere is suggested
  for the Trash, as a single file left in Downloads is. Folders of files under
  1 MB are found too, from their files' sizes (build output tagged with
  `CACHEDIR.TAG` is skipped), then compared byte for byte.
- An **uncompressed copy of a `.gz`** (`scan.tif` holding exactly what
  `scan.tif.gz` does) counts as a copy. The name only says where to look: the
  decompressed contents must match.
- Each extra copy gets a suggested action you can change:
  - **Trash**: a clear stray copy (next to the kept one as "copy", "(1)",
    "_1" or as its `.gz`, or left in Downloads while the kept one is elsewhere).
  - **Store once**: when in doubt. The copy is replaced by a clone of the kept
    one (APFS, btrfs, XFS): both paths keep working, the contents are stored
    once, and the copy keeps its own tags, permissions and dates.
  - **Keep as is**: remembered, for that copy or for a whole folder of
    intentional duplicates.
- Copies in synced folders (Dropbox, Syncthing, Nextcloud…) are never
  preselected: deleting there deletes on every device. Nor is a copy that
  something may refer to by its path (a link to it, a Lightroom catalog or
  LaTeX document close above it): Store once keeps the path working.
- In the TUI and the app you can also keep a different copy ("always prefer
  this folder?") and carry out a group's choices, or mark several groups and
  do them together (TUI: `x` marks, `a` marks all, `f` marks every group with
  copies in the same folders; the app: tick boxes, shift-click for a range,
  "Mark similar"). Copies still marked "your call" are skipped. Every step is checked again
  first: the copy must be unchanged and still identical to the kept one.
  Choices are saved in `~/Library/Application Support/diskwise/duplicates.json`
  (`~/.config/diskwise/` on Linux), and can be listed and undone in both UIs.

The `dupes` command itself only reports: it deletes nothing.

## Over time

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/app-over-time-dark.png">
  <img alt="The Over time section: +17 GB over 24 days, mostly a new video project, Xcode builds and Docker; older versions of an installer and a thesis; folders unchanged for 2+ years" src="docs/images/app-over-time-light.png">
</picture>

Information only: nothing here is moved or deleted.

- **Growth** (`diskwise growth [FOLDER]`): what grew (and what was freed)
  since an earlier scan, as the deepest folders that explain it. Every scan
  the CLI, TUI and app make is kept for this, as a small entry (the size tree
  only) in `~/Library/Application Support/diskwise/history/`
  (`~/.config/diskwise/history/` on Linux): the two latest per folder, then
  one per day, 60 at most. With daily snapshots (below), the app charts the
  change since the first scan and the biggest growers on one scale.
  `--days N` compares with a scan at least N days old; `--list` shows what's
  saved. A folder one scan couldn't read and the other could (Full Disk
  Access just granted, another user's folder) isn't counted as growth or as
  space freed: it's listed apart, and the totals and charts count it as if
  both scans had seen it.
- **Older versions** (`diskwise versions [FOLDER]`): files of 1 MB or more
  whose names match once version markers are taken out: a version number
  (`v2`, `4.3.0.37`), a word (`final`, `draft`, `old`, `backup`, `copy`…), or
  a date at the *end* (`Catalog_2025-11-07.zip`). Numbers that say *which*
  file it is stay part of the name, so camera and screenshot names, scanned
  pages and dates at the start (`20241031-statements`) never group. The
  newest is listed first; the older ones are for you to review, since an old
  version may be the only copy of something.
- **Cold data** (`diskwise cold [FOLDER]`): the biggest folders and files
  (100 MB+) in your own folders that nothing has *changed* in for 2+ years
  (`--years`, `--min-size`): candidates to archive on another drive. Say a
  folder **belongs here** and it's never listed again.

### Daily snapshots

`diskwise schedule on [--at HH:MM] [FOLDER…]`, or the switch in Settings,
installs a job the system runs once a day: a launchd agent on macOS (runs
when the Mac wakes if it was asleep), a systemd user timer on Linux
(`Persistent=true`). It scans at low priority, skips while on battery if you
like, and keeps each scan for growth. `schedule status` shows the last run;
`schedule run` runs it now, as the system would. On macOS the job needs
**Full Disk Access of its own** (the program `schedule status` names).

## Explaining what no rule recognizes

`diskwise explain` asks a **local** model what big folders no rule recognizes
are. It's opt-in (nothing runs unless you ask) and nothing leaves the machine.
Two back ends, chosen with `--backend` (or in Settings; default `auto`:
Apple's if available, else Ollama):

- **Apple's on-device model** (Foundation Models): macOS 26 on Apple silicon,
  with Apple Intelligence turned on in System Settings. Nothing to install.
- **[Ollama](https://ollama.com)**, for Linux, Intel Macs, older macOS, or a
  Mac without Apple Intelligence: install Ollama, then `ollama pull qwen2.5:7b`
  (4.7 GB; `llama3.2:3b` is 2 GB but less accurate). diskwise uses the best
  model you've downloaded (or `--model`), and only ever talks to Ollama on
  this machine: an `OLLAMA_HOST` that isn't a local address is refused.

What a model may see is limited by *where* a folder is:

- only app and system data: `~/Library`, hidden folders in a home folder, and
  system locations (`/Library`, `/private`, `/opt`, … on macOS; `/var`,
  `/usr`, `/opt`, … on Linux);
- **never** your own folders (anything else in a home folder), shares and
  data volumes (`/srv`, `/mnt`, `/Volumes`, …), or the inside of an app or
  other bundle;
- for a folder that qualifies: its path with the home folder shortened to
  `~`, its size, when it last changed, and the names and sizes of its
  largest items. Never the contents of any file. `--dry-run` prints exactly
  this, without asking anything.

Answers are **unverified guesses about what a folder is, never
suggestions**: the model isn't asked how to clear anything, diskwise never
acts on an answer, and it says to ask the app's maker before removing
anything. In the apps, turn on "Explain folders no rule recognizes" in
Settings: the guesses are listed at the end of Suggestions, apart from the
suggestions, with exactly what the model was told and no Trash button. Good
answers can be made permanent with `--snippets`, which prints a rule to copy
into your rules file.

**With a model of your choice:** `diskwise explain --export folders.md`
writes the same folder descriptions with instructions and the answer format,
for any model or agent. Unlike a local model, that file may leave your
computer: read it first. Save the model's JSON answer and run
`diskwise explain --import answer.json`: every answer is matched to its
folder and checked like a local model's.

## Moving things to the Trash, safely

The TUI and the desktop app go through one check before anything moves:

- Never deleted outright, only moved to the Trash, and only after a
  confirmation that shows the exact paths. Space comes back when the Trash
  is emptied. On macOS this uses NSFileManager (no Finder permission prompt,
  works over SSH), so Finder's "Put Back" isn't offered: drag items back
  instead.
- Refused: the scanned folder itself; top-level folders; every home folder
  (including relocated ones, e.g. `/var/home` on Fedora Silverblue, found via
  `$HOME` and the user database); system and package-manager trees
  (`/System`, `/Library`, `/private`, `/usr`, `/opt/homebrew` on macOS;
  `/usr`, `/etc`, `/var/lib`, `/boot`, … on Linux).
- Refused if the item has changed since the scan (gone, a different kind or
  size, or a folder above it replaced), if its name isn't valid UTF-8
  (diskwise can't name it exactly), or if the scan came from another OS.
- Nothing is moved from a saved snapshot (`--from`): it may be stale or from
  another machine. Scan again first.
- Items outside home folders that no suggestion covers get a stronger warning.
- After moving, each path is checked to be really gone.

## Command reference

```sh
diskwise scan                          # whole disk (macOS: the Data volume)
diskwise scan ~/Library -d 3 -t 10     # one folder, deeper
diskwise scan --out disk.snapshot.json # save the full snapshot as JSON
diskwise report disk.snapshot.json     # print a saved snapshot
diskwise suggest                       # scan + cleanup suggestions
diskwise suggest -c                    # one line per suggestion
diskwise suggest --from disk.snapshot.json --json
diskwise dupes                         # duplicate files in your home folder
diskwise versions                      # older versions of files (Foo-3.1.dmg, Foo-3.4.dmg)
diskwise cold                          # big things unchanged for 2+ years
diskwise growth                        # what grew since the last scan
diskwise schedule on                   # a snapshot every day, for growth over time
diskwise explain --dry-run             # what a local model would be asked about
diskwise explain                       # ask it
diskwise access                        # check Full Disk Access (macOS)
diskwise rules                         # list the rules in effect
diskwise tui                           # interactive browser
diskwise tui --from disk.snapshot.json
```

`diskwise <command> --help` lists every option.

## Rules

Rules live in [`crates/diskwise-core/rules/`](crates/diskwise-core/rules/):
`common.toml` (field reference, dev tooling, Downloads, your files) plus
`macos.toml` and `linux.toml`. They are compiled into the binary; `diskwise
rules [--os linux]` lists them. A rule matches absolute paths with globs
(`~/` = every home folder) plus optional conditions: `kind`, `min_size`,
`older_than_days`, `sibling` (e.g. only `target/` next to a `Cargo.toml`; a
list means any of them), `contains` (only folders holding a file, such as
`CMakeCache.txt`),
`older_version` (only when a sibling is a newer version of the same thing,
such as an old browser framework version or VS Code extension; the newest
never matches), and `from = ["domain", …]` (files macOS recorded as
downloaded from those domains). The first matching rule claims a path, so
specific rules come before generic ones; catch-alls are marked
`fallback = true` and tried after every specific rule.

Add your own with `--rules my-rules.toml`: they take priority, and a rule with
the same `id` as a built-in one replaces it.

## Platforms

| | macOS | Linux |
|---|---|---|
| Default scan root | `/System/Volumes/Data` (the Data volume) | `/` |
| System probes | APFS volumes (`diskutil`), local snapshots (`tmutil`), swap | mounted filesystems (`/proc/self/mounts` + `statvfs`), swap (`/proc/meminfo`) |
| Download source | `kMDItemWhereFroms` | `user.xdg.origin.url` / `user.xdg.referrer.url` |
| Platform rules | Library caches, Xcode, Lightroom, Photos, … | apt/dnf/pacman caches, journald, Docker, snap, Flatpak, core dumps, … |

Snapshots record the OS they were taken on, so a Linux server's snapshot can
be copied to a Mac and analyzed with `suggest --from` (with Linux rules).
Checks that look at the live filesystem (`sibling`, `contains`, `from`) don't match on the
other machine, so those items fall through to more cautious suggestions.

Other filesystems mounted inside the scan root are not entered (use
`--cross-mounts`) but are listed, with their size where known, so a separate
`/home` partition can't go missing unnoticed. Windows is not supported.

### How it measures

- **On macOS, scans `/System/Volumes/Data`** by default: all user data, once,
  without walking the sealed System volume or double-counting firmlinks.
- **Allocated size** (`st_blocks × 512`), not apparent size, so sparse and
  compressed files count what they really cost. Hard links are counted once.
- **Stays on one volume** unless `--cross-mounts` is given.
- **Things a walk can't see** come from the platform probes above. On macOS
  the gap between the Data volume's usage and the scan total is reported
  explicitly; on Linux, nearly full filesystems get a finding of their own.

- **APFS clones are counted once** (macOS): files of 64 KiB or more are checked
  for clones (copy-on-write copies, such as Finder's Duplicate, or the
  hundreds Chrome keeps of itself in `/private/var/folders`), and a family
  of pure clones counts its shared storage once, under the first by path.
  Clones changed since they were made, and smaller files, still count in
  full. Growth isn't compared with macOS scans that checked from another
  size (1 MB until 0.2.6, none before it): history starts again from there.

## Settings

Settings live in `settings.json` next to the remembered duplicate choices
(`~/Library/Application Support/diskwise/`, `~/.config/diskwise/` on Linux),
shared by the CLI, TUI and app, and edited in the TUI's Settings tab or the
app's Settings window. A file that doesn't parse is never written over.

## Development

```sh
cargo build --release                  # CLI and TUI: target/release/diskwise
cargo test --workspace
cargo run -p diskwise-app              # desktop app (outside the default members)
cargo run -p diskwise-app -- --from disk.snapshot.json
```

- `crates/diskwise-core`: scanner, snapshot model, system probes, rules and
  analysis, duplicates, history, the Trash checks. OS differences live in
  `src/platform/`: per-OS facts as plain data (testable anywhere) plus the
  probe code compiled per OS.
- `crates/diskwise-cli`: the `diskwise` command and TUI (`src/tui/`: `app.rs`
  state and behavior, unit-tested without a terminal; `ui.rs` drawing, tested
  by rendering to a text buffer; `theme.rs` color detection).
- `crates/diskwise-app`: the Tauri desktop app: `src/session.rs` (everything
  the UI asks for, plain Rust and unit-tested), `src/main.rs` (Tauri commands
  and events), `ui/` (HTML/CSS/JS, no build step), `dev/` (preview harness,
  icon generator).
- The Apple model back end is a small Swift helper
  (`crates/diskwise-core/apple/`) that `build.rs` compiles and embeds when
  building on an Apple silicon Mac with `swiftc` and the macOS 26 SDK (the
  Command Line Tools are enough); elsewhere it's left out and `explain` says
  so.

**Checking the UIs without running them:** `crates/diskwise-app/dev/preview.sh`
screenshots the real `ui/` in headless Chrome against fixtures made from a
snapshot, and `dev/cells2png.py` renders a TUI screen dump to PNG (text
renders can't show color bugs). The screenshots here come from a made-up home
folder built by `dev/make_demo_home.py` (see its header for the steps).

**Releases** are built by `.github/workflows/release.yml` when a `v*` tag is
pushed, as a draft that's published by hand; publishing updates the Homebrew
formula. CI runs the tests on Ubuntu and macOS.

## License

[MIT](LICENSE)
