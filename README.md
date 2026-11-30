# diskwise

A disk-space analyzer for macOS and Linux: scan the whole drive, explain where
the space went (including the parts a normal folder walk can't see), and suggest
safe ways to reclaim it.

## Status

| Phase | What | State |
|---|---|---|
| 1 | Scanner CLI + JSON snapshot + macOS probes (APFS volumes, snapshots, swap) | ✅ |
| 2 | Rules engine + `suggest`: caches, regenerable data, app-managed data, your data, system space | ✅ |
| 3a | Terminal UI (`diskwise tui`): browse, suggestions, move to Trash with verification | ✅ |
| 3b | Desktop app (Tauri): treemap, suggestions, move to Trash | ✅ first version |
| 4 | Duplicates (`diskwise dupes`, TUI tab, desktop section), older versions, cold data, growth over time (`versions`, `cold`, `growth`, Over time tab/section) | ✅ |
| 5 | Optional local model to explain unrecognized folders (`diskwise explain`, Apple's on-device model) | ⏳ CLI done; accuracy check and UI next |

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
On macOS, diskwise needs **Full Disk Access** to see everything. macOS only
lets you grant it yourself, so diskwise gets you there: the installer offers to
open System Settings at Full Disk Access with the right app shown in Finder,
ready to drag into the list; `diskwise access` checks it (for your terminal,
the daily snapshots job and the app) and `diskwise access --open` opens that
page any time; the desktop app walks you through it on first launch and
notices when it's done.

**The desktop app (macOS)**: add `--app` to put it in `~/Applications` too:

```sh
curl -fsSL https://raw.githubusercontent.com/valerio86/diskwise/main/install.sh | sh -s -- --app
```

The app is ad-hoc signed, not notarized by Apple (no Developer ID). Fetched
with `curl` it isn't quarantined, so it opens normally; downloaded from the
releases page in a browser, macOS blocks it the first time (right-click →
Open, or `xattr -d com.apple.quarantine diskwise.app`). Give the app its own
Full Disk Access; macOS may ask again after an update.

**The desktop app (Linux x86_64 and arm64)**: the same `--app` puts an AppImage in
`~/.local/bin/diskwise-app` and adds it to the app menu (AppImages need FUSE 2
on some distributions: `sudo apt install libfuse2`). A `.deb` is on the
releases page too.

Releases are built by `.github/workflows/release.yml` when a `v*` tag is
pushed (as a draft, published by hand).

## Usage

```sh
cargo build --release
./target/release/diskwise scan                       # whole Data volume
./target/release/diskwise scan ~/Library -d 3 -t 10  # one folder, deeper
./target/release/diskwise scan --out disk.snapshot.json
./target/release/diskwise report disk.snapshot.json
./target/release/diskwise suggest                    # scan + cleanup suggestions
./target/release/diskwise suggest -c                 # one line per suggestion
./target/release/diskwise suggest --from disk.snapshot.json --json
./target/release/diskwise dupes                      # duplicate files in your home folder
./target/release/diskwise versions                   # older versions of files (Foo-3.1.dmg, Foo-3.4.dmg)
./target/release/diskwise cold                       # big things unchanged for 2+ years
./target/release/diskwise growth                     # what grew since the last scan
./target/release/diskwise schedule on                # a snapshot every day, for growth over time
./target/release/diskwise explain --dry-run          # what a local model would be asked about
./target/release/diskwise explain                    # ask it (Apple's on-device model)
./target/release/diskwise rules                      # list rules in effect
./target/release/diskwise tui                        # interactive browser
./target/release/diskwise tui --from disk.snapshot.json
```

## Terminal UI

`diskwise tui` scans (with live progress) and opens an `ncdu`-style browser that
works locally or over SSH:

- **Suggestions** (opens here; `1`): the `suggest` list; Enter jumps to the item in the
  browser.
- **Browse** (Tab or `2`): folders by size with bars. Items a suggestion covers are tagged
  and color-coded (blue safe, amber caution, pink review: checked for color-vision deficiency); folders show how
  much is cleanable inside them. The details pane says what an item is and how
  to clear it.
- **Move to Trash** (`d`): always asks first, showing the exact paths, total,
  and any caution. Never deletes outright. Items that should be cleared inside
  their app, need an admin password, or only explain space get instructions
  instead; top-level and home folders are refused. After moving, diskwise checks
  each path is really gone before updating the tree. Space comes back when the
  Trash is emptied. On macOS it uses NSFileManager (no Finder permission prompt,
  works over SSH), so Finder's "Put Back" isn't offered; drag items back instead.
- **Links** to folders are always listed, in italics as `name → target`: what
  they point to is counted where it lives. ⏎ follows a link when its target was
  scanned. Moving a link to the Trash moves only the link (the dialog says so),
  and rules never match links.
- **Over time** (`4`): what grew since an earlier scan, older versions of
  files, and big things unchanged for 2+ years (see below). ⏎ shows an item in
  the browser; ←→ picks a version; `p` keeps an older version as it is, or
  says a cold folder belongs here; `m` lists what's remembered. The Suggestions
  tab sums it up in a few lines above the list.
- **Settings** (`5` or `,`): daily snapshots, which checks run, Over time
  thresholds, colors, remembered choices. Saved as you change them.
- `s` sorts by size, name or oldest first; `r` rescans; `?` lists all keys.
- **Colors** follow what the terminal supports: exact colors where
  `COLORTERM=truecolor`, the 256-color palette for `*-256color` terminals (and
  macOS Terminal, iTerm, VS Code, …), the 16 standard colors for basic ones, and
  none with `NO_COLOR` or `TERM=dumb` (inverse video and `█░` bars instead).
  Override with `--color auto|truecolor|256|16|none`. The selected row and text
  are readable on light and dark terminal themes alike.

For a complete scan on macOS, give your terminal **Full Disk Access**
(System Settings → Privacy & Security → Full Disk Access); on Linux, run as root
to include other users' files. Either way, unreadable folders are reported rather
than silently skipped.

## Platforms

| | macOS | Linux |
|---|---|---|
| Default scan root | `/System/Volumes/Data` (the Data volume) | `/` |
| System probes | APFS volumes (`diskutil`), local snapshots (`tmutil`), swap | mounted filesystems (`/proc/self/mounts` + `statvfs`), swap (`/proc/meminfo`) |
| Download source | `kMDItemWhereFroms` | `user.xdg.origin.url` / `user.xdg.referrer.url` |
| Platform rules | Library caches, Xcode, Lightroom, Photos, … | apt/dnf/pacman caches, journald, Docker, snap, Flatpak, core dumps, … |

Snapshots record the OS they were taken on, so a Linux server's snapshot can be
copied to a Mac and analyzed with `suggest --from` (with Linux rules). Checks that
look at the live filesystem (`sibling`, `from`) don't match on the other machine,
so those items fall through to more cautious suggestions.

Other filesystems mounted inside the scan root are not entered (use
`--cross-mounts`) but are listed, with their size where known, so a separate
`/home` partition can't go missing unnoticed.

CI runs the tests on Ubuntu and macOS. Windows is not supported.

## How it measures

- **On macOS, scans `/System/Volumes/Data`** by default — all user data, once,
  without walking the sealed System volume or double-counting firmlinks.
- **Allocated size** (`st_blocks × 512`), not apparent size, so sparse and
  compressed files count what they really cost. Hard links are counted once.
- **Stays on one volume** unless `--cross-mounts` is given.
- **Things a walk can't see** come from the platform probes above. On macOS the
  gap between the Data volume's usage and the scan total is reported explicitly;
  on Linux, nearly full filesystems get a finding of their own.

Known limitation: APFS clones (copy-on-write copies) are counted at full size.

## Desktop app

```sh
cargo run -p diskwise-app                       # scan the whole disk
cargo run -p diskwise-app -- ~/Library          # one folder
cargo run -p diskwise-app -- --from disk.snapshot.json
```

A treemap of the disk where only space a suggestion covers is colored: blue
safe to clean, amber safe after a step, pink your call. Untouched space stays
gray, so the map lights up where you can reclaim space. Large folders show their
contents in miniature, and miniatures fill from the bottom with the cleanable
share deeper inside.

Two sections, as in the TUI (⌘1 / ⌘2):
- **Suggestions** (opens first): totals, then a list grouped by safety with bars
  on one scale (only for space you can free), and the whole selected suggestion
  beside it: what it is, what to do, how to stop it coming back, every path.
- **Browse**: the map (or List view) with a narrow panel explaining the
  selection. "Show on map" jumps here with that suggestion's items highlighted;
  "Back to suggestion" in the chip jumps back.
- **Duplicates** and **Over time**: as in the TUI. The Suggestions totals sum
  up what changed over time in a few lines, each a link into Over time. With
  days of history, Over time charts the change since the first scan (with a
  table view) and the biggest growers as small multiples on one scale.
- **Settings** (⌘, or the gear): the same settings as the TUI's tab.
Moving to the Trash works as in the TUI (confirmation, refusals, verification),
using the same core code. There's a List view with the same data as a table.

The safety colors were checked with a color-vision-deficiency validator in both
light and dark mode (the obvious green/amber pair fails for protanopia, so safe
is blue). The app follows the system light/dark setting.

Run from a terminal, the app inherits the terminal's Full Disk Access. A bundled
`.app` needs its own entry in System Settings → Privacy & Security → Full Disk Access.

To check the UI without running the app, `crates/diskwise-app/dev/preview.sh`
screenshots the real `ui/` in headless Chrome against fixtures made from a
snapshot (the fixtures hold real paths and are git-ignored).

## Moving things to the Trash, safely

Both the TUI and the desktop app go through one check before anything moves:

- Never deleted outright, only moved to the Trash, and only after a confirmation
  that shows the exact paths.
- Refused: the scanned folder itself; top-level folders; every home folder
  (including relocated ones, e.g. `/var/home` on Fedora Silverblue, found via
  `$HOME` and the user database); system and package-manager trees (`/System`,
  `/Library`, `/private`, `/usr`, `/opt/homebrew` on macOS; `/usr`, `/etc`,
  `/var/lib`, `/boot`, … on Linux).
- Refused if the item has changed since the scan (gone, or a different kind or
  size), if its name isn't valid UTF-8 (diskwise can't name it exactly), or if
  the scan came from another OS.
- Nothing is moved from a saved snapshot (`--from`): it may be stale or from
  another machine. Scan again first.
- Items outside home folders that no suggestion covers get a stronger warning.
- After moving, each path is checked to be really gone.

## Suggestions

`diskwise suggest` groups what it finds by how safe it is to act on:

- **safe**: nothing is lost (caches, logs, installers you can download again)
- **caution**: safe after a preparatory step (quit the app first, check the project)
- **review**: your data or a judgment call, plus explanations of space you can't
  simply delete (Preboot, snapshots, the gap a file walk can't see)

Each suggestion says what the item is, how to clear it, and, where it matters,
how to stop it coming back (e.g. Chrome re-downloads its AI model unless a policy is set).

## Duplicates

`diskwise dupes [FOLDER]` (default: your home folder) finds files of 1 MB or
more with identical contents and suggests which copy to keep (the one outside
Downloads/Desktop, without "copy" or "(1)" in its name, then the oldest). It
deletes nothing.

- Only your own files are compared: not ~/Library, tools' dot-folders, app
  packages (`.app`, Photos/Lightroom libraries) or `.git`/`node_modules`.
- The space shown is what deleting the extra copies would **really** free.
  Hard links and APFS clones (Finder's Duplicate) share storage, so they count
  as nothing; on Linux, files with reflinked extents count as nothing too.
- Files are compared by size, then their first and last 64 KB, then a full
  BLAKE3 hash. Full hashes are cached (`~/Library/Caches/diskwise`,
  `~/.cache/diskwise` on Linux), so reruns only read files that changed.
- Copied **folders** are reported once, at their top, not as hundreds of files.
- An **uncompressed copy of a `.gz`** (`scan.tif` holding exactly what
  `scan.tif.gz` does, next to it or anywhere else) counts as a copy too. The
  name only says where to look: the size gzip records, then the decompressed
  contents' hash, must match. The archive is suggested as the one to keep;
  a file and its `.gz` can never be stored once.
- Each extra copy gets a suggested action you can change:
  - **Trash**: a clear stray copy (next to the kept one as "copy", "(1)",
    "_1" or as its `.gz`, or left in Downloads while the kept one is elsewhere).
  - **Store once**: when in doubt. The copy is replaced by a clone of the kept
    one (APFS, btrfs, XFS): both paths keep working, the contents are stored
    once, and the copy keeps its own tags, permissions and dates.
  - **Keep as is**: remembered, for that copy or for a whole folder of
    intentional duplicates.
  - Copies in synced folders (Dropbox, Syncthing, Nextcloud…) are never
    preselected: deleting there deletes on every device.
- In the TUI (`diskwise tui`, tab 3) and the desktop app (Duplicates), you can
  also keep a different copy ("always prefer this folder?") and carry out a
  group's choices. Every step is checked again first: the copy must be
  unchanged and still identical to the kept one.
- Your choices are saved in `~/Library/Application Support/diskwise/duplicates.json`
  (`~/.config/diskwise/` on Linux), and can be listed and undone in both UIs.
- A copy that something may refer to by its path (a link to it, a Lightroom
  catalog or LaTeX document close above it, …) is never preselected for the
  Trash: Store once keeps the path working. A catalog only counts for the
  kinds of file it can refer to (Lightroom: photos, videos and sidecars; LaTeX:
  images, .tex, .bib…): its own backup zips or a PDF next to it aren't flagged.
- Folders that are **mostly the same**, or where one is a **partial copy** of
  the other, are listed between folders and files, with what's only on each
  side. The first stays as it is; the second can **store once** the files it
  shares with the first (each becomes a clone; names, places and its own
  files stay), and a partial copy can go to the Trash.

### Rules

Rules live in [`crates/diskwise-core/rules/`](crates/diskwise-core/rules/):
`common.toml` (field reference, dev tooling, Downloads, your files) plus
`macos.toml` and `linux.toml`. They are compiled into the binary; `diskwise rules
[--os linux]` lists them. A rule matches absolute paths with globs (`~/`
= every home folder) plus optional conditions: `kind`, `min_size`,
`older_than_days`, `sibling` (e.g. only `target/` next to a `Cargo.toml`),
`older_version` (only when a sibling is a newer version of the same thing, such
as an old browser framework version or VS Code extension; the newest never
matches). The
first matching rule claims a path, so specific rules come before generic ones;
catch-alls are marked `fallback = true` and tried after every specific rule.

Rules can also use `from = ["domain", …]`, which matches files macOS recorded
as downloaded from those domains (the `kMDItemWhereFroms` attribute). This is
how installers are split: bought from a store (Humble, GOG, itch.io, …) →
back it up first, since it may not be downloadable later; from a major vendor →
safe to trash; unknown → check first. Only host names are read and shown: the
recorded URLs can contain purchase keys.

Add your own with `--rules my-rules.toml`: they take priority, and a rule with
the same `id` as a built-in one replaces it.

## Older versions, cold data, growth

Information only: nothing here is moved or deleted. Shown by the commands
below, the TUI's Over time tab and the desktop app's Over time section (with a
summary on Suggestions in both).

- **`diskwise versions [FOLDER]`**: files of 1 MB or more whose names match
  once version markers are taken out: a version number (`v2`, `4.3.0.37`), a
  word (`final`, `draft`, `old`, `backup`, `copy`…), or a date at the *end*
  (`Catalog_2025-11-07.zip`). Numbers that say *which* file it is stay part of
  the name, so camera and screenshot names, scanned pages (`News 1942 00363`),
  `Photos-001 (12)` export parts, and dates at the start (`20241031-statements`)
  never group. Words and dates only group files in one folder; clear version
  numbers (`v2`, `4.3.0`) group across folders (installers move around). Names
  with only a date or a bare `3.1` are a series (statements, lectures), not
  versions, unless they're backups or archives (.zip, .dmg, .bak, …). The newest (highest
  version, else last changed) is listed first; the older ones are for you to
  review, since an old version may be the only copy of something. Saved
  "keep" choices and intentional folders from duplicates apply here too.
- **`diskwise cold [FOLDER]`**: the biggest folders and files (100 MB+) in
  your own folders that nothing has *changed* in for 2+ years (`--years`,
  `--min-size`), grouped by top-level folder: candidates to archive on
  another drive. Access times aren't reliable, so "unchanged" means not
  modified (opened, maybe). Say a folder **belongs here** (`p` in the TUI,
  "It belongs here" in the app) and it, and everything in it, is never listed
  again; undo it from the remembered choices.
- **`diskwise growth [FOLDER]`**: what grew (and what was freed) since an
  earlier scan, as the deepest folders that explain it. Every scan the CLI,
  TUI and desktop app make is saved for this, as a small entry (the size tree
  only) in `~/Library/Application Support/diskwise/history/`
  (`~/.config/diskwise/history/` on Linux): the two latest per folder, then
  one per day, 60 at most (300 in all). It compares with the latest scan at
  least a day old (else the last one), made the same way (a scan that took
  in other mounted drives is never compared with one that didn't);
  `--days N` picks one at least N days old; `--list` shows what's saved.

## Settings and daily snapshots

Settings live in `settings.json` next to the remembered duplicate choices
(`~/Library/Application Support/diskwise/`, `~/.config/diskwise/` on Linux),
shared by the CLI, TUI and app. A file that doesn't parse is never written
over.

**Daily snapshots** (`diskwise schedule on [--at HH:MM] [FOLDER…]`, or the
switch in Settings) install a job the system runs once a day: a launchd agent
on macOS (runs when the Mac wakes if it was asleep), a systemd user timer on
Linux (`Persistent=true`). It runs `diskwise snapshot --scheduled` (or the app
with `--snapshot`) at low priority, skips while on battery if you like, and
keeps each scan for growth. `schedule status` shows the last run; `schedule
run` runs it now, as the system would. On macOS the job needs **Full Disk
Access of its own** (the program it runs, as `schedule status` names it):
without it, protected folders are left out, and the last run says so.

## Explaining what no rule recognizes

`diskwise explain` asks a **local** model what big folders no rule recognizes
are, and how to reclaim the space. It's opt-in (nothing runs unless you ask)
and nothing leaves the machine. Two back ends, chosen with `--backend` (or in
the settings; default `auto`: Apple's if available, else Ollama):

- **Apple's on-device model** (Foundation Models): macOS 26 on Apple silicon,
  with Apple Intelligence turned on in System Settings. Nothing to install.
- **[Ollama](https://ollama.com)**, for Linux, Intel Macs, older macOS, or a
  Mac without Apple Intelligence: install Ollama, then `ollama pull qwen2.5:7b`
  (4.7 GB; `llama3.2:3b` is 2 GB but less accurate). diskwise uses the best model you've downloaded
  (or `--model`), and only ever talks to Ollama on this machine: an
  `OLLAMA_HOST` that isn't a local address is refused.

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

Folders a rule already knows are skipped, even when the rule didn't suggest
them (e.g. a `target/` built this week). Answers are **unverified guesses about
what a folder is, never suggestions**: the model isn't asked how to clear
anything (nobody stands behind such advice), diskwise never acts on an answer,
and it says to ask the app's maker before removing anything. Good answers can
be made permanent with `--snippets`, which prints a rule to copy into your
rules file (`--rules`): our wording, never "move to Trash". Answers are
cached in diskwise's cache folder; `--fresh` asks again.

**In the apps:** turn it on in Settings ("Explain folders no rule
recognizes"; off by default). The guesses are listed at the end of
Suggestions under "Unrecognized folders", visibly apart from the
suggestions: what a folder may be, who probably made it, and exactly what
the model was told. There is nothing to do from a guess: no Trash button.

**With a model of your choice:** `diskwise explain --export folders.md`
writes the same folder descriptions (same rules: app and system folders
only, home folder as `~`, never contents) with instructions and the answer
format, for any model or agent. Unlike a local model, that file may leave
your computer: read it first. Save the model's JSON answer and run
`diskwise explain --import answer.json`: every answer is matched to its
folder by id and checked like a local model's.

The Apple back end is a small Swift helper (`crates/diskwise-core/apple/`)
that `build.rs` compiles and embeds when building on an Apple silicon Mac
with `swiftc` and the macOS 26 SDK (the Command Line Tools are enough);
elsewhere it's left out and `explain` says so.

## Layout

- `crates/diskwise-core` — scanner, snapshot model, system probes, rules and
  analysis (library; the Tauri app will reuse it). OS differences live in
  `src/platform/`: per-OS facts as plain data (testable anywhere) plus the
  probe code compiled per OS.
- `crates/diskwise-cli` — `diskwise` command-line tool and TUI (`src/tui/`:
  `app.rs` state and behavior, unit-tested without a terminal; `ui.rs` drawing,
  tested by rendering to a text buffer; `theme.rs` color detection)
- `crates/diskwise-app` — Tauri desktop app: `src/session.rs` (everything the
  UI asks for, plain Rust and unit-tested), `src/main.rs` (Tauri commands and
  events), `ui/` (HTML/CSS/JS, no build step), `dev/` (preview harness, icon
  generator)
- `dev/cells2png.py` — renders a TUI screen dump to PNG to check colors
