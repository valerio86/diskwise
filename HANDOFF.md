# diskwise — handoff

State of the project as of 2026-11-30 (v0.2.1 released; main has unreleased
work, see "Open" below), written so a new session can pick up without the conversation
that built it. README.md covers
what diskwise does and how to use it; this file covers how to work on it and
what's next.

## Next session: start here

**Where we are:** v0.2.0 is released and the user tested it end to end
(install via curl and Homebrew, both apps, Trash for real, daily snapshots,
explain/export/import): "all checks pass". Phases 1–5 are done; the local
model, the "Unrecognized" group in both apps, export/import, Linux desktop
packages and the Full Disk Access guidance (below) are all shipped or on
main. The user likes being shown real cases from their own disk before a
policy is decided, wants everything **generic** (any Mac/Linux, never tuned
to their disk), and wants **no deletion advice from any model, ever**.

**Released in v0.2.1 (2026-11-29):** Full Disk Access guidance.
The user found "give Full Disk Access" too vague at install. macOS never lets
a program grant it (only the person, or MDM), so diskwise now gets them
there: `diskwise_core::access` (`granted()` reuses
`schedule::full_disk_access`; `launched_from()` finds the terminal app from
`__CFBundleIdentifier`; `open_settings()` opens
`x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_AllFiles`
(old URL as fallback) and `open -R` the app to drag in); `diskwise access
[--open]` (terminal, daily job, app); install.sh asks via /dev/tty to open
it (skips cleanly without a terminal); the desktop app's first-launch dialog
(app.js `checkAccess`/`showAccessDialog`, polls every 3 s, "Not now" stored
in localStorage, the "couldn't be read" line links to it). **Confirmed by the user (2026-11-29):** the link lands on the Full Disk
Access list itself, and the installer's question works in a real terminal.
**Answered by the user (2026-11-30):** access granted while the app runs is
*not* seen until it's relaunched. So the dialog now says so, and after
"Open Privacy settings" its main button becomes "Reopen diskwise" (command
`relaunch` → `app.restart()`; unreleased, untested in a real bundle). Its
review (13th) is fixed: the dialog never takes over another open dialog,
the installer reveals `$apps/diskwise.app`, skips the question when the
terminal already has access, and never fails the install over Finder;
`access --open` reveals nothing when the terminal is unknown (instead of the
wrong app) and maps the job's program to its `.app`; polling is one check
at a time; the Linux link explains itself.

**Done on main since v0.2.1 (unreleased):** US spelling throughout; Linux
desktop app for arm64 (`app-linux` matrix: ubuntu-22.04 + ubuntu-22.04-arm →
`diskwise-linux-{x86_64,aarch64}.AppImage`, `diskwise-linux-{amd64,arm64}.deb`;
`install.sh --app` picks by `uname -m`); "Keep as is" on a duplicate copy
refreshes Over time at once (TUI and desktop); Trash plan/result wording in
one place (`diskwise_core::wording`); the Reopen button above; and
**uncompressed copies of a `.gz`** (`dupes/gz.rs`): `foo.tif` holding what
`foo.tif.gz` holds joins that contents' duplicate group. The scan keeps
name pairs as candidates (`gz::paired`), `find` checks gzip's size trailer,
then the decompressed hash (cached under `<path>\0gunzip`). Policy agreed
with the user after seeing their 6 real pairs (2 more shared the name but
differed): keep the archive; Trash the uncompressed copy next to it or in
Downloads; elsewhere it's the user's call; never store once between the two
(`gz::mixed`, also refused in `act::apply`). An archive with an identical
twin is left to the plain duplicate check. On the user's home all 6 came
out as agreed. Gzip only (`.tar.gz` excluded).

**Apple's on-device model (2026-11-30):** the user ran the eval with Apple
Intelligence on: "pretty much the same" as qwen2.5:7b (11/15 categories, 0
overconfident). No reason to prefer one; `auto` (Apple if available, else
Ollama) stays.

**Release flow and missing Mac runners (2026-12-04):** GitHub's hosted
macOS arm64 runners are often short ("not acquired by Runner … even after
multiple attempts"; a job is cancelled after 15 min without a runner). Not
our code. Since then: the release workflow asks for one Mac (`macos` job:
both CLI builds + the universal app, in sequence) instead of three;
`retry.yml` reruns a CI or Release run up to twice when a job ended with no
runner and no steps (real failures aren't retried); CI cancels a
superseded run on the same branch (`concurrency`). **Release steps:** bump
and push `main`, wait for CI (`gh run watch`), *then* push the tag, so CI's
two Mac jobs and the release's don't compete. Fallbacks if a run still
can't get a Mac: build locally (`cargo build --release --locked -p
diskwise-cli --target <t>` then `dev/package-cli.sh <t>` → `dist/`; the app
as in the v0.2.3 note), then `gh release create` with the run's other
artifacts.

**On main since v0.2.5 (2026-12-05, unreleased): folders sorted elsewhere,
small-file folders, Trash for stray download folders.** From the user's
`Photos-001 (N)` exports in Downloads, sorted into `~/Documents/New FLC`
subfolders. Agreed with the user:
1. `folders::spread`: a folder whose duplicated files have copies in ≥ 2
   other folders is also compared with the deepest folder holding a copy of
   each (not a home, not around/inside it).
2. In `find_near` only the *copy* side (`b`) is exclusive: a kept folder can
   serve several pairs (`b` never overlaps any reported folder; `a` never
   overlaps a reported `b`).
3. `folders::small_file_leads`: metadata walk of own folders (same rules as
   the scan's `collect_in`, skips any folder holding `CACHEDIR.TAG`; gives up
   past 2M entries); a folder with ≥ 10 files ≥ 50 KB, ≥ 10 MB, whose bytes'
   sizes are ≥ 90% under one other folder becomes a candidate pair. On the
   user's home: walk 0.8 s (2.5 s before skipping cargo's target/), found all
   four Comms exports (78 MB). Folder comparisons now use the persistent hash
   cache (`HashCache::get_stamp`/`insert_stamp`; never when acting).
4. `with_action`: a partial copy in Downloads whose keeper isn't → Trash
   preselected (re-verified before acting).
Total `dupes` on the user's home: ~3.9 s vs 3.2 s for v0.2.5, reading less.

**Also on main: access changes aren't growth.** The user noticed Over time
overestimating growth after access to new folders. Their history showed it:
home 80 → 110 GB from 28 to 29 Nov, 23 GB of it `~/Library/Messages` & co.
becoming readable with Full Disk Access (an unreadable folder is folded into
"(smaller items)" at no size, so it looked new); and `/Users/demo` (84 GB)
readable once, then not. Now:
- The scan keeps every unreadable folder's display path
  (`ErrorSummary::unreadable`, sorted, ≤ 20,000); history entries save it
  (`Entry::unreadable`, `None` in entries saved before).
- `history::compare_trees`: a folder the earlier scan couldn't read →
  `Growth::now_readable(_bytes)`, the other way → `not_readable(_bytes)`;
  neither is growth/freed, and `before`/`after` count them as if both scans
  saw them (so `Growth::delta()` is the real change). Older entries: a child
  missing from a folder marked `incomplete` is taken to be what couldn't be
  read (guess; can mistake a new folder in `~/Library` for one).
- `trend`: earlier points are shifted by what a later scan could read
  (`Trend::unseen`), series too.
- Wording: `overtime::readable_short` ("; not counting 23.4 GB diskwise
  couldn't read before") in growth/trend lines and the TUI headings;
  `readable_note` (folders by name) in the app (`unseen_note`) and CLI
  `growth` sections.
- Ignored test `history::compare_saved_scans` (OLD=… NEW=…) compares two
  saved scans by eye. 28→29 Nov home: +6.8 GB, 23.4 GB not counted.

**Also on main: APFS clones counted once.** The user still saw 600+ GB of
growth (and a scan pop-up counting past the disk's size): Chrome's ~280
clones of itself in `/private/var/folders/…/com.google.Chrome.code_sign_clone/`
(2.4 GB each, all shared). Whole-disk scan was ~820 GB on a 228 GB disk.
- `platform::clone_info` (macOS getattrlist: `ATTR_CMNEXT_PRIVATESIZE` +
  `ATTR_CMNEXT_CLONEID`; Linux: None). The scan checks regular files ≥ 1 MB
  (`CLONE_MIN`) on APFS (`can_clone(root)`): 48k calls on the Data volume,
  no measurable cost (7.0 s either way).
- Files with private < allocated are grouped by clone id; after the scan,
  `count_clones_once` leaves the shared bytes with the first path of each
  family (deterministic, so growth doesn't wander between scans) and
  `take_back` subtracts them from the others and their ancestors, folding
  what falls under the minimum. Progress counts only private bytes after a
  family's first file.
- Result: 182 GB on the user's Data volume (df: 172 GB used).
- `Entry::clones_once` (true for new saves): macOS entries without it aren't
  compared (`Kind::matches`), or every clone would read as freed. History
  restarts once on macOS.
- Still overcounted: partial clones (changed after cloning get a new id),
  clone files under 64 KiB (1 MB until 0.2.6).

**On main since v0.2.6 (2026-12-20, unreleased): smaller clones, build output.**
The user found two gaps after deleting 20 GiB of diskwise's own `target/`:
- **Clones from 64 KiB** (`scan::CLONE_MIN`, was 1 MB). Each of Chrome's 332
  code-sign clones had 908 files under 1 MB (106 MB), still counted 332×:
  whole disk 192.5 GB vs df 173 GB. From 64 KiB: 158.3 GB, same scan time
  (every file: 157.0 GB but +5–8 s). `Entry::clone_min` records the cutoff;
  macOS entries with another one aren't compared, so history restarts once.
- **Build output of active projects** (agreed with the user): `rust-target`
  (30 days quiet, safe) is followed by `rust-target-active` (caution, any
  age: warns of a full rebuild and apps bundled in target/). New rules, each
  keyed on the project file, never on a bare `build/` (the user's Godot
  exports in `vanth/build`): JS (`.next` & co + package.json), SwiftPM
  `.build`, Gradle `build`/`.gradle`, CMake (`contains = "CMakeCache.txt"`),
  Dart/Zig/Python tool caches, and fallback `cachedir-tag` (`~/**` folders
  holding `CACHEDIR.TAG`). Rule engine: `sibling` takes one name or a list;
  new `contains` condition, also checked by `recognizes` (else the `~/**`
  pattern would leave the explain "Unrecognized" list empty).

**v0.2.5 (2026-12-04): marking several duplicate
groups, and "share a lot of files" pairs.** The user had ~40 near-identical
wallpaper rows and asked to do many at once; their folders (`~/Pictures/2017-wallpapers`,
`~/google-drive/Wallpapers/DV trip`…) are overlapping picks from the same
photos, neither 90% the same nor a partial copy, so the folder check missed
them. Agreed with the user:
- `NearFolders.overlap` (+ `same_files`): two folders sharing ≥ 5 files and
  ≥ 20 MB, or ≥ half of the smaller one (smaller ≥ 10 MB), freeing ≥ 1 MB.
  Store once or keep, never Trash (`pair_choices` already did that for
  non-contained pairs; `apply_pair` refuses Trash with files only in the copy).
  `find_near` runs two passes: mostly-the-same/partial pairs claim folders
  first, overlaps after, and a pair is skipped if anything above *or below*
  it was reported (otherwise a parent overlap hid a closer copy). On their
  home: one row ~/Pictures ↔ ~/google-drive, 67 files, 153 MB; 23 wallpaper
  file rows folded into it.
- Fixed a double count: a pair above an identical folder copy also counted
  that copy's files (matched files whose *first* side is inside an extra
  folder copy are now dropped too; `Matched.first_display`).
- Marking: `act::plan_many`, `dupes::group_folders` ("similar" = same set of
  folders). TUI `x`/`a`/`f`, `d` does the marked groups (or the selected
  one); app checkboxes (shift-click range), "Mark all", "Do marked…", "Mark
  similar"; `dupe_plan`/`dupe_apply` take `ids` (refused if any group is no
  longer listed). "Your call" copies are skipped and counted in the warning.
- The user's "identical 2018-wallpapers folders not listed" was not a bug:
  they had stored them once on 2026-11-28, so they free nothing.
The user tried it on their wallpapers (TUI): "all works properly (folder, multiselect)".

**Open, roughly by value:**
0. **v0.2.4 (2026-12-03):** README rewritten for users with screenshots
   from a made-up home (`dev/make_demo_home.py`); map miniatures split
   cleanable space into safe (blue) and after-a-step (amber); app ⌘4 = Over
   time; TUI messages wrap above the key hints (max 4 rows) instead of
   replacing them. Released partly by hand again: CI's Intel Mac CLI job
   never got a runner (built locally: `cargo build --release --locked -p
   diskwise-cli --target x86_64-apple-darwin`, packaged as the workflow
   does), and the `published` event never fired, so the Homebrew job was
   run by hand: `gh workflow run homebrew.yml -f tag=vX.Y.Z`.
0. **v0.2.3 (2026-12-03): fix for a v0.2.2 regression.** Duplicates of
   1-10 MiB (folded into "(smaller items)" by the default 10 MiB scan) were
   refused with "isn't written the way the scan has it": the new check looked
   paths up in the tree. `written_as_scanned` now checks how the path is
   written and that the walk stops at a folder that folded something;
   `Snapshot::remove_folded` keeps totals right after trashing one. Lesson:
   duplicate tests scanned with `min_node_size: 0`; `copies_folded_into_smaller_items`
   now uses the default scan.
   Released by hand: CI's macOS app job twice sat 15 min without a runner
   and was cancelled, so the app zip was built locally (`cargo tauri build
   --bundles app --target universal-apple-darwin`, same checks as the
   workflow) and the draft made with `gh release create` from the run's other
   artifacts. If it happens again: `gh run rerun <id> --failed` first.
1. **v0.2.2 released (2026-11-30)** with everything above plus the 14th and
   15th reviews' fixes (the diff since v0.2.1, and a whole-file review of
   everything that removes or installs files: actions.rs, dupes/act.rs,
   dupes/folders.rs, schedule.rs, access.rs, install.sh). All 19 findings
   fixed: Trash paths must be written exactly as scanned and refuse a folder
   above that changed since the scan (`actions::written_as_scanned`,
   `same_folders_above`); folders holding homes are protected at any depth;
   two paths to one file are never two copies; folder copies compare `._`
   files and `Icon\r`; store once only removes temp files it made;
   `.gz` pairs use `Copy.compressed`/`Target.{keeper,copy}_compressed`, not
   names; Run now cleans its marker on failure; systemd `$` escaping;
   install.sh downloads everything first and swaps the macOS app safely.
   **Have the user try** the Reopen button in the released app.
2. **Small:** a hands-on look at a `.gz` pair in the TUI and desktop
   Duplicates; a locked (uchg) copy can't be stored once (now cleaned up,
   but the message could say "locked").
3. **Bigger:** whole-file reviews of the rest (scan, rules, explain, the two
   UIs) haven't been done since their milestone reviews.
4. **Bigger:** server features (per-user breakdowns; generic rules for
   shares like `/srv`); space held by APFS/btrfs/ZFS snapshots isn't
   measured; the btrfs/XFS reflink ("store once") code has never run on a
   real btrfs/XFS disk (CI is ext4/APFS).
5. **Later, needs the user:** notarization (no Apple Developer ID yet; it
   would stop FDA re-prompts after updates and the browser-download block);
   Homebrew's main catalog once there are users.

**On the user's Mac:** diskwise v0.2.0 installed via install.sh (`~/.local/bin`,
`~/Applications/diskwise.app`), daily snapshots job installed (its last run
had no Full Disk Access when last checked). Ollama is still installed
(Homebrew) but has **no models** (qwen2.5:7b removed at the user's request);
the AI feature is turned off in their settings. To test explanations again:
`ollama serve`, `ollama pull qwen2.5:7b`. Test tooling was removed (see "Test-machine
cleanup"). Reinstall `tauri-cli` only if a local app bundle is needed (CI
builds the releases).

## Phase 5 as built (2026-11-29)

**Phase 5: the optional local model.** Decisions settled with the user on
2026-11-29, after looking at what their own disk leaves unrecognized:
1. **Generic, not tuned to one disk.** The program must work on anyone's Mac or
   Linux machine. The user's disk is a test sample: every rule describes a
   standard layout of an app or tool, never someone's own folder names.
2. **Back end: Apple's on-device Foundation Models first**, behind the
   `Explainer` trait, Ollama second (for Linux servers). The SDK in the
   Command Line Tools already ships `FoundationModels.framework` (Swift 6.2),
   so a small Swift helper (`diskwise-explain-apple`, JSON on stdin/stdout)
   builds without Xcode. Apple Intelligence must be on: the helper has to
   report "unavailable" cleanly.
3. **What is ever sent to a model, by location:** only folders under
   `~/Library`, hidden dot-folders in a home folder, and system/app-support
   paths. **Never** people's own folders (anything else in a home folder),
   **never** the inside of an `.app` bundle (the answer is always "part of the
   app"). For allowed folders, path (`~`-shortened), size, age and the names
   of the ~10 largest children may be sent; never file contents.
4. **Skip folders a rule recognizes but chose not to suggest** (e.g. a fresh
   `target/`: `rust-target` needs 30 days of quiet). Only folders no rule's
   *pattern* matches are "unrecognized".

Done first (2026-11-29, before any model code): **rules filling the gaps the
unrecognized list showed**, all generic (see "Rules gap-fill" below). On the
user's disk they took claimed space from 38.8 GB to 54.8 GB and left **8
folders** for the model (Chrome profile site data, Claude app data, Group
Containers, Adobe Reader/Desktop Common support files, rustup's extra
cross-compile targets, `/Applications/Utilities` Adobe helpers).

**Milestone 1 + 2 done (2026-11-29):**
`diskwise-core/src/explain/` (`mod.rs`: Request/payload, prompt, strict
`parse_reply`, `Explanation::safety` (never safe), `rule_snippet` (diskwise
writes the TOML from the answer's category: the model never writes rules),
`candidates` with the location rules (`Places`: homes incl. real home base,
`PRIVATE_IN_HOME`, bundles, synced roots, `/System/Volumes`, per-OS
`explain_roots` and `containers` in `platform/`); `cache.rs`; `apple.rs`;
`eval.rs`) and `diskwise explain [--dry-run] [--eval] [--snippets] [--json]`.
The Swift helper is `crates/diskwise-core/apple/explain.swift`, compiled by
`build.rs` (CLT is enough: it uses `DynamicGenerationSchema`, since the
`@Generable` macros need Xcode) and embedded; unpacked to the cache dir as
`explain-apple-<hash>` on first use. `--from` also reads history entries.
On the user's disk at 500 MB: 2 folders to explain (Adobe's shared support
folder, Chrome's profile data); 15 recognized folders for `--eval`.

**Apple model untested:** Apple Intelligence is **off** on their Mac
(`appleIntelligenceNotEnabled`). Turning it on (System Settings → Apple
Intelligence & Siri) downloads Apple's models: a few GB, which belongs in
the "is it worth it" conversation. Then: `diskwise explain --eval --from
<latest history scan>` (milestone 3) and show them the results before any UI.

**Releases (2026-11-29):** `.github/workflows/release.yml`: tag `v*` → draft
GitHub release (published by hand); a manual run only builds. CLI archives
for aarch64/x86_64 macOS and static x86_64/aarch64 Linux (musl), plus
`diskwise-macos-app.zip` (universal, **ad-hoc signed**: the user has no
Developer ID, so no notarization). Each with a `.sha256`.
`DISKWISE_REQUIRE_APPLE_HELPER=1` makes Apple silicon builds fail without
the Swift helper (GitHub's macOS runner has the macOS 26 SDK, so it builds).
`install.sh` (repo root, attached to releases): `--app` adds the app to
`~/Applications`; fetched by curl it isn't quarantined (checked), so it opens
without notarization. Cost: Full Disk Access may need granting again after
an update (ad-hoc identity changes per build). Test the script locally with
`DISKWISE_DOWNLOAD_URL=file://… DISKWISE_INSTALL_DIR=… DISKWISE_APP_DIR=…`.
`v0.1.0` tagged 2026-11-29. LICENSE: MIT, "valerio86". Homebrew: `valerio86/homebrew-tap` (user created it) holds
`Formula/diskwise.rb` (CLI only: prebuilt archives; casks get quarantined,
so the un-notarized app stays with install.sh), generated by
`dev/homebrew-formula.sh <tag>` and updated by `.github/workflows/homebrew.yml`
on *published* releases (needs the `HOMEBREW_TAP_TOKEN` secret). Tested
2026-11-29: install, `brew test`, `brew audit --strict` clean. Not done: Linux desktop package
(AppImage/deb via `cargo tauri build`, needs WebKitGTK on the runner).
Local bundling: `cargo install tauri-cli` was done on the user's Mac; then
`cargo tauri build --bundles app` in `crates/diskwise-app`.

**Ollama back end done (2026-11-29):** `explain/ollama.rs` (ureq without
TLS; `/api/tags` to check and pick, `/api/chat` with `format` =
`explain::answer_schema()`, temperature 0, 300 s timeout), loopback-only
`OLLAMA_HOST` handling, model = `--model` / `Settings::llm.model` / best of
`ollama::PREFERRED` downloaded / else "run `ollama pull llama3.2:3b`".
`explain::connect(Backend::{Auto,Apple,Ollama}, model)` is the one entry
point (CLI and both apps); `Settings::llm.backend` defaults to auto.
Eleventh review fixed: no proxy (`HTTP_PROXY` would have carried prompts
off the machine), a model named with `auto` means Ollama (with `apple` it's an
error), only connect failures mean "not running", error replies to
/api/tags aren't "no models", backend names case-insensitive in settings,
installed model name used as the cache id, https OLLAMA_HOST refused.

**First real eval (2026-11-29, Ollama 0.40 + `llama3.2:3b` on the user's
M4; Ollama installed with brew, server run by hand, not as a service):**
15/15 answered, category agrees 11/15 (73%), overconfident 0. Misses:
`~/.cargo/registry` → developer (rule: cache), `/opt/homebrew` → app_managed,
`/private/var/vm` → cache, WhatsApp's group container → cache although it
said "messages". It says "high confidence" almost always, so confidence
carries little signal for this model. On the 2 real candidates it called
Chrome's profile a cache and suggested deleting it (capped at review, but
the text is bad advice). ~3 s per folder.

**Decided with the user (2026-11-29): no deletion advice from a model,
ever** ("the last thing we want is a user complaining about a suggestion we
don't own"). The model isn't asked `how_to_clear` any more (prompt v2; an
answer carrying it is rejected); output shows *what it may be* and *who
probably owns it*, with our fixed "not a suggestion, ask the app's maker"
line; rule snippets use our wording and are never `trash`. The apps'
"Unrecognized" group must follow the same rule.

**Second eval (prompt v2), both models:** llama3.2:3b 10/15 categories, **2
overconfident** (`/private/var/folders`, `/private/var/vm` as cache/regrows);
qwen2.5:7b 11/15, **0 overconfident**, once said unknown/low, and got
Chrome's profile right ("browsing history"); 64 s vs 32 s for 15 folders.
So `ollama::SUGGESTED` recommends qwen2.5:7b (llama as the 2 GB option).
Common misses: `~/.cargo/registry` (not seen as cache), `/opt/homebrew`
(app_managed), WhatsApp data called regenerable by qwen (capped at review).

**Milestone 4 done (2026-11-29):** core `explain::run::ask_all` (background
loop shared by both apps: connect, cache, ask, save each answer, stop when
nobody listens). TUI: `app/ai.rs`, "Unrecognized folders" heading at the
end of Suggestions, detail = probably owner / what it may be / confidence +
fixed `NOT_A_SUGGESTION` + what was sent; no Trash on guesses, ⏎ reveals in
Browse; Settings row cycles off/auto/Apple/Ollama. Desktop:
`session/ai.rs` (AiView, `ai_generation` so stale runs are ignored),
`check_ai` in main.rs (after a scan, and when `Changed::llm`), `ai_view`
command + `ai` event; app.js `guessGroup`/`renderGuessDetail` (ids
`ai:<n>`, never a finding's, so no Trash path), Settings toggle + model
select. Preview: `dev/preview.sh x 'ai=done|asking|unavailable&guess=1'`,
`'settings=bottom'`.

Twelfth review fixed: generations carried across sessions on rescan
(`carry_generations`, dupes too), Apple ignores a saved Ollama model (the
CLI refuses `--backend apple --model`), arrow keys reach guesses
(`rowOrder`), the cache is merged on disk before each save, the Model
select is really disabled when off, "connecting" only before a model
answers, TUI shows "Not asked" after the model goes away.

**Export for AI analysis done:** `explain/export.rs` + `diskwise explain
--export f.md / --import answer.json`: same payloads with a stable `id`
(hash of the path), a note for the person at the top, the instructions and
schema; import matches by id (never position), reports unknown/duplicate
ids, and runs `parse_reply` (deletion advice refused). Round trip tested
with qwen2.5:7b via `ollama run`.

Install mockup (5 screens incl. a proposed Full Disk Access first-run
screen): https://claude.ai/artifact/J4gp74R3yKp5uUJAyGJFyP

**Linux desktop package done (2026-11-29):** release job `app-linux`
(ubuntu-22.04 for older glibc; WebKitGTK deps; `cargo tauri build --bundles
appimage,deb`) → `diskwise-linux-x86_64.AppImage` + `diskwise-linux-amd64.deb`
with checksums; smoke test runs the AppImage under xvfb for 15 s (passed;
only an AT-SPI warning). `install.sh --app` on Linux x86_64 installs the
AppImage as `~/.local/bin/diskwise-app` + `~/.local/share/applications/
diskwise.desktop`. Built in a manual run only: **not in a release until the
next tag**: shipped in v0.2.0.
Not done: arm64 Linux app.


**Agreed ideas for phase 5 (2026-11-29, user):**
- **"Export for AI analysis"** as an explicit feature: a Markdown file with
  instructions for the model plus the same payloads (same location rules,
  `~`-shortened), for people to give to their own model or agent. Since this
  may leave the machine, it must be explicit, show exactly what's in it, and
  ideally take the answers back (`--import`) so they're validated, capped and
  cached like local ones.

### Rules gap-fill (2026-11-29)

- New condition **`older_version`**: matches only when a sibling has the same
  name apart from a higher version number (`rules::split_version` picks the
  last dotted number, else the last number, so `-arm64` isn't a version).
  Needs the parent's children, so matching goes through
  `RuleSet::rule_for_among` (`rule_for_at` passes none, so the condition never
  matches there). Links (`Current → 158.0`) never count as versions.
- A rule claims a parent before its children are looked at, so **don't add an
  "all apps" rule**: it would hide old versions inside bundles. App internals
  are kept from the model by candidate selection instead (decision 3).
- New rules: macOS `browser-old-versions` (Chromium framework versions inside
  the app; in-app, never delete inside a bundle), `browser-site-caches`
  (Chromium-family profile caches; the old Electron rule only reached one
  level deep), `adobe-ai-models`, `adobe-uxp-old-extensions`,
  `claude-desktop-claude-code`, `sleep-and-swap`, `macos-downloadable-assets`,
  `unified-log`, `apple-app-containers` (fallback, info), aerials container
  added to `wallpaper-aerials`. Linux `browser-site-caches-linux`. Common
  `rust-old-toolchains`, `rust-docs`, `old-language-runtimes`
  (nvm/pyenv/rbenv), `gradle-old-wrappers`, `editor-old-extensions`,
  `jetbrains-old-versions`, `claude-code-old-versions`,
  `claude-code-transcripts` (one `.jsonl` at a time: each project's `memory/`
  folder must never be part of it).
- Code review (9th) fixed: transcripts rule took memory folders along; a newer
  sibling only counts if it's at least half the size (not still downloading)
  and changed no earlier than the older one (else the older is the one in
  use); trailing zeros ignored (`1.75` = `1.75.0`); dated nightlies are
  versions; pyenv text warns that uninstalling deletes its virtualenvs; Gradle
  dists are caution. Known limit: the `apple-app-containers` catch-all hides
  rules for paths deeper inside an Apple container (comment in macos.toml).
- Tenth review (explain): `~/.Trash`, iCloud/CloudStorage, Mail, Messages,
  Photos and synced folders are never sent; homes found via the real home
  base (Silverblue); answers saved before stopping when the model goes
  away; leftover space beside an explored folder is explained (but never a
  container of many apps); helper dying silently = "needs macOS 26";
  snippet ids carry a path hash. Not changed: probe findings never claim
  paths, so scanning with probes wouldn't change candidates.

## Test-machine cleanup: done (2026-11-29)

Removed at the user's request: `llama3.2:3b`, then `qwen2.5:7b`, `tauri-cli`,
the explanation cache and unpacked Apple helpers, the hand-run Ollama
server. Ollama itself is still installed (no models); `brew uninstall
ollama` if the user wants it gone too.

## Where things stand

| Phase | What | State |
|---|---|---|
| 1 | Scanner + JSON snapshots + system probes | done |
| 2 | Rules engine + `diskwise suggest` (74 rules: common/macOS/Linux) | done |
| — | Linux support (CI on Ubuntu + macOS) | done |
| 3a | Terminal UI `diskwise tui` | done |
| 3b | Desktop app (Tauri 2), `crates/diskwise-app` | done; released for macOS (universal, ad-hoc signed) and Linux x86_64 + arm64 (AppImage, .deb) |
| 4 | Duplicates, older versions, growth ("correlation" findings) | done: duplicates (4.1, 4.2), 4.3 versions/cold/growth, settings, daily snapshots, growth trend |
| 5 | Optional local model to explain unrecognized folders | done: Apple + Ollama back ends, CLI, both apps, export/import, eval |
| — | Releases: install.sh, Homebrew tap, GitHub releases | done: v0.1.0, v0.2.0 |

Thirteen code reviews, every finding fixed or noted. About 160 tests;
clippy clean on macOS, Linux and the app; CI builds and tests on macOS and
Ubuntu, and the release workflow builds every target.

## Decisions already made (don't relitigate)

- **Rules first, LLM optional.** The value is the knowledge layer (what is this,
  is it safe, how to stop it coming back). A ~2 GB model inside a space-saving
  app is self-defeating, so the LLM is opt-in and never required.
- **macOS + Linux; no Windows.** Per-OS facts are plain data in
  `crates/diskwise-core/src/platform/` so any platform's rules test anywhere;
  snapshots record their OS (a Linux server snapshot can be read on a Mac).
- **Never delete, only move to the Trash**, always after a confirmation listing
  exact paths. One shared check (`actions::check_trash` + `Protection`) runs at
  plan time and again right before each trash. It refuses saved snapshots,
  the scan root, home folders (incl. relocated ones), system/package-manager
  trees, items changed since the scan, non-UTF-8 names, other-OS snapshots.
- **Installers are split by download source** (`kMDItemWhereFroms` /
  `user.xdg.origin.url`): store purchases → back up first; major vendors → safe;
  unknown → caution. Only host names are kept (URLs can hold purchase keys).
- **Archives are never "safe"** (they may be the only copy).
- **UI look follows Claude Code's own dialogs**: lavender accent, tabs inline,
  few boxes, bars as fill on a slate track. **Suggestions opens first**, Browse
  second (TUI and desktop alike).
- **Safety colors are blue / amber / pink**, validated for color-vision
  deficiency in light and dark. Green next to amber fails for protanopia; don't
  reintroduce it. Color is never the only signal (labels/headings name levels).
- **Commands in rule texts go in backticks** (a test enforces it): the desktop
  app shows them as code with a Copy button, the TUI highlights them.
- **Plain JS frontend, no Node build step** (Node is only used to run the
  palette validator).

## Working on it

```sh
cargo test --workspace              # everything (130 tests)
cargo clippy --all-targets          # core + CLI (default members)
cargo clippy -p diskwise-app --all-targets
cargo clippy --all-targets --target x86_64-unknown-linux-gnu   # Linux check from a Mac
cargo run -p diskwise-app           # desktop app (whole disk)
cargo run -p diskwise-app -- --from snap.json
target/release/diskwise tui         # TUI
```

- Rust comes from Homebrew's rustup: `PATH=/opt/homebrew/opt/rustup/bin:$PATH`
  (already in ~/.zshrc).
- The workspace's `default-members` exclude the app (Tauri needs WebKitGTK on
  Linux). CI builds the app on macOS only.
- **Tests that trash must use real folders under `target/test-tmp/`**, not the
  system temp dir: on macOS that lives under `/private`, which is protected, and
  the checks rightly refuse made-up paths. See `disk_app` (TUI) and
  `live_session` (app) test helpers.
- **Seeing the UI without clicking:**
  - Desktop: `crates/diskwise-app/dev/preview.sh name 'query' dark|light …`
    renders the real `ui/` in headless Chrome with fixtures from a snapshot
    (`DISKWISE_SNAPSHOT=snap.json`). Fixtures/screenshots hold real paths and
    are git-ignored. Theme is forced with Blink's `preferredColorScheme`; never
    use Chrome's WebContentsForceDark flag (it inverts the page).
  - TUI: `DISKWISE_SNAPSHOT=… DISKWISE_RENDER_DIR=… DISKWISE_COLOR=256 cargo test
    -p diskwise-cli render_real -- --ignored`, then `dev/cells2png.py` (needs
    Pillow; use a scratch venv) to see colors. In a pty, set a size first
    (`stty rows 40 cols 120`) or nothing draws.
- **Palette changes:** validate with the dataviz skill's
  `validate_palette.js` (`--pairs all` for treemaps; both modes). Chart
  marks use `--series` (validated), not `--accent` (fails as a mark in dark).
- **Never touch the user's real state in tests:** prefs, settings and history
  locations are `None` under `cfg!(test)` (`*_location()` helpers);
  `DISKWISE_HISTORY=<dir>` points the render test / fixture writer at saved
  scans. Scheduling is never installed from tests.
- **Personal details stay out of the repo docs** (public repo): no names of
  the user's photo folders, pets, etc.
- Run `/code-review` after each step: every review so far found real bugs.

## Open follow-ups

See "Next session: start here" for the current list. Done since it was
written here: real trashing exercised by hand, the real desktop window
clicked through, bundling and releases (ad-hoc signed; notarizing still
needs an Apple Developer ID).

## Phase 4: duplicates, older versions, growth

Decided with the user 2026-11-26: do this **before** the LLM (facts beat
guesses, and it shrinks what's left to explain). Order: exact file dupes →
duplicate folders → older versions → growth between snapshots. **Suggest only**:
no archive action yet (an "archive to another volume" action may come later and
needs its own design, since it breaks the "only ever the Trash" model).
**Minimal user input**: runs over the whole home folder without being asked.

### 4.1 Exact duplicate files: done (`crates/diskwise-core/src/dupes.rs`)

- **The scan collects candidates** as it walks, so there's no second walk:
  `ScanOptions::large_file_min` (default 1 MiB) → `Snapshot::large_files`
  (snapshot version 5; older snapshots load with it empty). Only files in
  people's own places are collected: inside home folders when the root contains
  them (`/`, `/Users`), or anywhere under a root that doesn't (`/srv`, an
  external drive). Never ~/Library, home dot-folders, `.git`/`node_modules`/
  caches, the TV/Music media folders (`Media.localized`, `iTunes Media`), or
  packages (`.app`, `.photoslibrary`, `.lrdata`, …): deleting one
  "duplicate" there breaks the owner. Only files whose size another candidate
  shares are kept (home: ~1.3k entries).
- **`dupes::find`**: checks that each file is unchanged since the scan, groups
  by size, then by BLAKE3 of the first and last 64 KiB (always, so cached and
  uncached copies stay comparable), then by full BLAKE3 (cached by path, size,
  mtime and inode in `~/Library/Caches/diskwise/hashes.json`, or
  `$XDG_CACHE_HOME/diskwise` on Linux).
- **Reclaimable = what deleting really frees.** Hard links (nlink > 1) free 0.
  macOS: APFS *private size* via `getattrlist(ATTR_CMNEXT_PRIVATESIZE)`, so
  clones free 0 (tested strictly with `cp -c`; the repo and CI are on APFS).
  Linux: FIEMAP, and any shared extent counts the file as 0. Always errs low.
  Groups that would free nothing are reported separately as `already_shared`.
- **Which copy to keep**: lowest "stray copy" score (Downloads/Desktop/tmp,
  `copy`, `(1)`, `backup`/`old`/`archive` folders), then by **creation time**
  (`LargeFile::created`; Finder copies keep the original's mtime, so mtime
  can't tell them apart) per `Prefer::Original` (default) or
  `Prefer::NewestCopy`, then shortest path. First copy in `Group::copies` is
  the keeper. A copy named like another copy plus a marker (`a-1` next to `a`)
  is never the keeper while the plain name exists. The automatic pick is only a
  default: the user must be able to override it (see 4.2).
- **A suggested action per extra copy** (`Copy::action`), decided with the user:
  - `Trash`: a clear stray copy. Either same folder as the keeper, with the
    keeper's name plus a copy marker (`copy`, `copy 2`, `(1)`, `_1`, `-2`,
    `Copy of …`; judged *relative to the keeper*, so `IMG_1.jpg` alone never
    counts), or **in `~/Downloads` while the keeper is elsewhere** (downloaded,
    then filed; apps rarely use files in Downloads; user agreed 2026-11-26
    after reviewing real examples). Both copies in Downloads stays in doubt.
  - `StoreOnce`: in doubt (same contents elsewhere; something may refer to that
    path). Replace it with a clone of the keeper, so both paths keep working and
    the contents are stored once. Only on the keeper's volume, and only where
    clones work (`platform::can_clone`: APFS; btrfs/XFS).
  - `Review`: in doubt, but a clone isn't possible: Trash only, the user's call.
  - `Nothing`: already shares storage with the keeper.
  - On the user's home: 170 copies (1.0 GB) Trash, 347 (1.4 GB) StoreOnce.
- **`diskwise dupes [PATH]`** (default `$HOME`; `--from`, `--top`, `--json`,
  `--no-cache`, `--prefer original|newest`). On the user's home: 2.4 GB in 394 groups, ~5 s; reruns use the
  cache for hashing (the scan dominates).

### Duplicate folders: done (`crates/diskwise-core/src/dupes/folders.rs`)

- Candidates come from duplicate files: step up both paths together while the
  names below match, stopping at the scan root, homes and protected folders.
  The scan's totals rule most pairs out (1% / 64 KB slack, a few files, for
  `.DS_Store`); the rest are verified **exactly** by walking both folders
  (names, kinds, sizes, symlink targets, contents; known hashes reused).
  Ignored: `.DS_Store`, `._*`, `Icon\r`, `.localized`, `Thumbs.db`,
  `desktop.ini`. Folders with odd entries (sockets, non-UTF-8 names) or more
  than 200k entries are never matched.
- Shallowest first; pairs inside an identical pair aren't checked again, and
  groups of 3+ copies are joined. Only the top folder is reported, and files
  inside an extra folder copy are dropped from the file groups (no double
  counting). Keeper and actions use the same `rank()` as files.
- On the user's home: 12 folders. Real limit: `~/Downloads/New FLC` vs
  `~/Documents/New FLC` isn't identical (some subfolders were renamed, e.g.
  "Poor craftsmanship - incomplete work" → "…   incomplete work"), so its
  identical subfolders are reported one by one.

### Phase 4 review (2026-11-26): lessons

- `/` as a root: path helpers must treat it as containing everything
  (`dupes::inside` does; whole-disk scans found no folders before).
- "Home" means two things: `Protection::is_home` includes service accounts'
  homes from /etc/passwd (right for *refusing* to trash them);
  `is_user_home` (home base children + $HOME) is what to *collect* from.
  Duplicate candidates are also dropped when `Protection::reason` refuses them.
- The keeper prefers, in order: inside a kept folder, not named as a copy,
  already sharing storage (else a group of hard links + one independent
  copy reports 0 freed), then location/age.
- Storage-sharing probes (FIEMAP forces writeback on Linux) run only on
  final duplicate groups. Linux: an extent walk cut short counts as shared.

### 4.2 UIs and acting on duplicates: done

What's built (decisions in brackets were the user's):
- **Core actions** (`dupes/act.rs`): `check` then `apply` per copy, Trash or
  Store once, for files and folders. Checked right before acting: unchanged
  since the scan (size/mtime/inode from `LargeFile`, which covers files under
  `min_node_size` that `check_trash` can't), not protected, and **still
  identical to the keeper** (re-hashed; folders re-compared entry by entry),
  so the last copy of anything never goes. Store once = `clonefile`/`FICLONE`
  the keeper to a temp name beside the copy, give it the copy's xattrs (Finder
  tags), owner, mode, atime/mtime, creation date (macOS) and file flags,
  verify the hash, `rename` over. Hard links and existing clones are skipped.
  ACLs are not carried over. `record` keeps the snapshot and candidates in
  step; `forget` does that for any other Trash move.
- **Preferences** (`dupes/prefs.rs`, `~/Library/Application Support/diskwise/
  duplicates.json` or `~/.config/diskwise/`): prefer original/newest, "always
  keep copies in A over B" (folder_order, a score in `rank`), copies kept as
  they are (`keep`), folders of intentional duplicates (`intentional`). Kept
  copies get `Action::Keep`; groups with nothing left to do go to
  `Report::kept`/`kept_folders`. The CLI's `--prefer` overrides the saved one.
- **Synced folders**: the scan records folders holding a sync marker
  (`.dropbox`, `.stfolder`, `.owncloudsync.log`, `.nextcloudsync.log`,
  `.sync_*.db`) in `Snapshot::synced_roots`; copies inside are preselected
  Review and flagged, with a warning if the user picks Trash.
- **Shared UI logic in core**: `choices()` (what a copy can be switched to),
  `set_keeper()` (swap and recompute actions), `act::plan()`/`GroupPlan`
  (steps, undecided, warning), `Action::label()`/`explain()`.
- **TUI**: a third tab, Duplicates (key 3; Tab/Shift-Tab cycle), filled in
  the background after the scan with progress. ←→ picks a copy, space cycles
  its action, p keeps it instead (then offers "always prefer this folder"),
  i marks an intentional folder (chooser of nearest ancestors, never a home),
  d carries out the group after a confirmation. Re-checked after any action.
- **Desktop**: a third section with the Suggestions layout (groups left,
  copies right with a Trash / Store once / Keep as is control per copy, Keep
  this one instead, Show in Finder, Intentional…). Background check emits
  `dupes-progress`/`dupes-done`; a generation counter drops results from an
  older check. `dupe_apply` recomputes the plan on the Rust side (the UI isn't
  trusted). Paths are shown exactly (`white-space: pre-wrap`); action label
  colors are text-safe mixes of the validated safety colors.
- Preview: `dev/preview.sh` takes `tab=dupes&dupe=N&live=1` plus `dupeplan=1`,
  `intentional=1`, `offer=1`; the fixture now includes a duplicates view.

4.2 review (2026-11-26), lessons:
- **Confirm what was shown.** The desktop UI sends the confirmed steps to
  `dupe_apply`, which refuses if the group's plan differs now (a background
  re-check can replace a group while a dialog is open).
- **Re-checks must not lose choices**: `dupes::Choices` (keepers and actions
  chosen this session, keyed by `group_id`) is re-applied to each fresh report
  and after a keeper swap, in both UIs.
- **A kept folder keeps what's inside** (`Prefs::is_kept` matches inside kept
  entries; kept folder copies are excluded like extra copies).
- **Store once on odd files**: clear inherited flags and make the clone
  writable first; set times with a read-only handle; mode, then flags, last.
- **Never overwrite a preferences file that didn't parse** (`Prefs::load`
  returns an error; the UIs then don't save, and say why).
- Count only what was freed (`Done::freed_anything`); a folder's store once
  that stops partway reports `Done::stopped` and is still recorded.

Open points, done 2026-11-28:
- **Real Trash and clones exercised**: `cargo test -p diskwise-core
  real_actions -- --ignored` uses the real Trash (NSFileManager) and a real
  clone on throwaway files (leaves two `diskwise-test-…` items in the Trash;
  ~/.Trash can't be listed without Full Disk Access, so it checks they're
  gone). A hands-on click-through of both UIs by the user is still worth it.
- **Remembered choices with undo**: `Prefs::remembered()`/`forget()`; TUI
  `m` (x forgets), desktop "N remembered choices…" in the totals.
- **References** (`dupes/refs.rs`): a copy is flagged if a link in the scan
  points at it (or around/into it), or a catalog/project file that refers to
  files by path sits close above it (Lightroom/Capture One 4 folders up;
  Premiere, After Effects, FCP, Resolve, Kdenlive, InDesign 3; Blender,
  LaTeX, Xcode 2). Ignored: links inside a home's Library (app containers
  link to ~/Downloads wholesale: the first version flagged every Downloads
  copy because of that), links to a home or its top-level folders, loose
  files directly in ~/Downloads or ~/Desktop. Flagged copies are preselected
  Store once (or your call), never Trash; the reason shows everywhere.
- **iCloud Desktop & Documents**: synced if Finder's FXICloudDriveDesktop /
  FXICloudDriveDocuments is 1, the folder links into ~/Library/Mobile
  Documents, or the folder itself has `com.apple.icloud.desktop` (the copies
  inside iCloud Drive keep that marker after it's turned off: ignored).
- **Mostly the same / partial copies** (`NearFolders`, `Report::near_folders`):
  pairs that failed the exact check, estimated from known duplicate files,
  then compared by content (moves/renames count as same; VCS internals
  ignored). 90%+ the same, or one fully contained in the other. Each folder
  in one pair, reported at the top. Information only in every UI.

Mostly the same, made actionable (user's idea, 2026-11-28):
- A pair is a group like the others (`NearFolders::copies`, `reclaimable`;
  `Target::partial`). **Store once** (preselected where clones work) turns
  each file of the second folder that matches one in the first (by contents;
  renamed or moved ones too) into a clone of its match: names, places and
  the second folder's own files stay. **Trash** only for a partial copy, and
  only if, compared again right before, every file in it is in the first
  (renamed files keep the first's names there, so it's never preselected).
  Keeper swaps are refused for pairs.
- Order everywhere: Folders, Mostly the same, Files. Files a pair covers are
  folded out of the file groups; files inside an exact folder copy aren't
  counted by a pair (no double counting). `act::compare_pair` re-walks and
  re-hashes before acting; `store_once_file` re-checks each clone.

Still open:
- A hands-on click-through of the TUI and desktop Duplicates (Trash, store
  once, keep this one instead, intentional, forget).

### 4.3 older versions, cold data, growth: done (2026-11-28)

Built after running candidate logic over ~ and looking at real cases first
(the way the user likes to decide). Information only everywhere: nothing is
moved or deleted.

UIs (the user's choices, 2026-11-28): **both** an "Over time" tab (TUI key 4;
desktop section) with Growth / Older versions / Unchanged, **and** a few
summary lines on Suggestions (TUI: above the list, "4 shows more"; desktop:
in the totals, each a link into Over time). Shared logic and wording live in
core `overtime.rs` (`check`, `growth_line`, `versions_line`, `cold_line`), so
the two UIs say the same. Refreshed (synchronously, it's quick) wherever
duplicates are re-checked: TUI `start_dupes`, desktop `check_dupes` (which
emits `overtime-done`). ⏎ / "Show on map" reveals in Browse, where the Trash
works with the usual checks; Over time itself never acts. TUI headings span
the row: drawn over empty table rows using `TableState::offset`.
- **Keep here** (user's choice for cold data): `Prefs::keep_here` (in the same
  duplicates.json), remembered as `here:<path>`, undone in the shared
  remembered list. A kept folder and everything in it is skipped; a folder
  *holding* one is looked inside instead of listed whole. Older versions use
  the existing `Prefs::keep` ("kept as it is").
- **Catalog references by file kind** (user agreed): `refs.rs` PROJECTS carry
  the kinds each catalog can refer to (Lightroom/Capture One: photo, raw,
  video, sidecars; video editors: video/audio/images; LaTeX: images, pdf,
  tex/bib/sty…; Xcode: code/assets). A *file* outside those kinds is never
  flagged by a catalog near it (folders still are: they may hold anything);
  links still flag anything. Fixed the Lightroom backup zips being flagged.
- Visual QA: TUI `render_real_snapshot` now also shows suggestions-overtime,
  overtime, overtime-version, overtime-cold; `DISKWISE_HISTORY=<dir>` points
  the test (and the desktop fixture writer) at saved scans for growth. Desktop
  `dev/preview.sh … 'tab=overtime&ot=v:<path>'` (g:/v:/c: + path).
- `dupes::tests` write helper now `sync_all`s: APFS allocates lazily, which
  made `apfs_clones_free_nothing` flaky (seen twice).
- Second 4.3 review (UIs) found 8, all fixed: only the first project file in
  a folder was checked (now all, sorted); Blender files couldn't refer to
  .blend libraries and Xcode lists were thin (Xcode now refers to anything;
  files without an extension always may be referred to); dated/numbered
  series reported as versions; TUI `p` on a version didn't re-check
  duplicates (both honor `Prefs::keep`); mixed markers in one folder never
  met; capture prefixes swallowed ordinary names; the desktop computed Over
  time while holding the session lock (now `overtime_job` → compute →
  `set_overtime`, and "keep here" no longer re-hashes duplicates); the growth
  line said "most of the growth" when the folder shrank overall.

- **Older versions** (`versions.rs`, `diskwise versions`). Name parsing is
  hand-rolled (no regex crate): tokens split on separators, dots kept inside
  numbers. Markers: version numbers (`v2`, `version 3`, `4.3.0.37`, `3.1`),
  words (`final draft old new latest backup bak copy rev revised edited
  updated fixed`, optionally + small number), dates *not* at the start
  (`_2025-11-07 1745`, `20230428`, `1.5.2022`). Not versions: camera/phone/
  screenshot prefixes (`IMG_`, `PXL_`, `Screenshot`…), plain numbers
  (scanned pages `News 1942 00363`, IDs), `(n)` suffixes (`Photos-001 (12)`
  are export *parts*, not versions), dates at the start (monthly statements).
  The leftover name needs 3+ letters. Grouping (`versions::groups`, a
  union-find): files meet if they share (folder, name, ext); a clear number
  (`v`-prefixed, 3+ parts, `version N`) also joins across folders. A group
  whose names carry *only* dates or bare 2-part numbers is a series (monthly
  statements, `Lecture 3.1`…`3.4`, the USGS topo editions), not versions,
  unless it's a backup/archive kind (`BACKUP_EXTS`: zip, tar.*, dmg, lrcat,
  sql, bak…). Capture prefixes only count when followed by a number, `_` or
  `-` (`Photo book final.pdf` parses).
  Same label = same version (`v2`, `v2 (1)` are re-downloads: dupes' job).
  Newest = highest number if every name has only a number, else last
  changed; the rest are **review**, never preselected. `Prefs::is_kept`
  (keep + intentional folders from duplicates) applies. Synced and
  reference flags reuse `dupes::refs` (now `pub(crate)`).
  First naive pass on ~ found 91 groups, nearly all noise (camera names,
  scanned pages, export parts); the final rules find 2 real ones (104 MB):
  two old Lightroom catalog zips and two Skype .debs.
- **Scan change**: `large_files` now also keeps files that share a version
  key with another (not only size collisions). `SNAPSHOT_VERSION` 6;
  `versions` needs 6, dupes still 5. `dupes::find` filters to size
  collisions first (`dupes::candidates`), so counts and stats are unchanged.
  New `Snapshot::one_filesystem` (serde default true).
- **Cold data** (`cold.rs`, `diskwise cold`): from the tree alone (no extra
  scan data). The biggest folders/files (100 MB+, `--min-size`) unchanged for
  2+ years (`--years`), maximal (none inside another), only in people's own
  folders (same `collect_at_root`/`collect_in` scoping as dupes), never a
  home, a protected path, an incomplete or lossy-named node. Grouped by the
  home's top-level folder (`Report::areas`). Flags synced (at, inside or
  holding a synced root). mtime, not atime (unreliable): the text says so.
  On ~: 21.6 GB in 37 items, 18.1 GB of it ~/Photos (the Lightroom-managed
  originals: family/pet event folders), the rest old
  Documents/Downloads/wallpapers.
- **Growth** (`history.rs`, `diskwise growth`): every live scan (CLI scan/
  suggest/dupes/versions/cold/growth, TUI, desktop app) is saved via
  `history::remember` to `<config>/history/<scanned_at>-<blake3(root)[..16]>.json`
  (the tree only, ~0.5 MB for ~; write to tmp + rename). Retention: 2 latest
  per root, then the latest per local day, 60 per root, 300 overall; pruning
  is best effort. Only scans with the same `min_node_size` and
  `one_filesystem` are compared. `compare` lists the deepest folders that
  explain growth (a node is listed if it's new, or if its bigger changes
  inside explain less than half; up to 3 `parts`), and the same for freed
  space. Default baseline: the latest scan at least a day old, else the last.
- `diskwise_core::local_time(at, fmt)`: strftime in local time, for the UIs.
- Review (2026-11-28) found 10 issues, all fixed: a date part too big for u32
  panicked every scan (`date_at` indexed a short Vec); old snapshots silently
  missed versions (hence v6); growth across differently-made scans; synced
  folders inside a cold folder; bare 2-part numbers grouped across folders;
  slicing a date string; prune errors after a successful save; UTC-day
  buckets; candidate counts including version-only files; protected files
  counted as "changed".
- Seen once: `dupes::tests::apfs_clones_free_nothing` failed in one full run
  and passed in 7 reruns (with and without these changes): an APFS
  private-size timing flake, pre-existing.

### Settings, daily snapshots, growth trend: done (2026-11-29)

The user asked for these after 4.3 (cron-like snapshots for growth, a
settings place, the LLM switch). Decisions: desktop Settings is a window (⌘,
and a gear), the TUI a 5th tab (also `,`); the trend is change since the first
scan, not stacked totals (80 GB bars that differ by 2 GB look the same), with
the top 10 growers as small multiples on a shared scale (desktop) or block
sparklines (TUI).
- `settings.rs`: `Settings` (snapshots: time/folders/skip_on_battery/
  keep_days; checks on/off; cold years/min size; growth min change/trend
  days; llm placeholder, off; tui color). `load` errors on a bad file (never
  saved over, like Prefs), `sane()` clamps, `current()` for read-only use.
  Whether snapshots are on is whether the job is installed, not a setting.
- `schedule.rs`: launchd agent `io.github.diskwise.snapshot` (Background,
  LowPriorityIO, Nice 10) / systemd user timer `diskwise-snapshot`
  (Persistent, idle I/O); no systemd → error with a crontab line. Runs the
  installing program (`diskwise snapshot --scheduled`, app `--snapshot`).
  `run_snapshots` sets nice 10, skips on battery only when scheduled
  (`pmset -g batt` / `/sys/class/power_supply`), scans each folder (`/` → the
  platform's default root, so it matches the app's whole-disk scans; no
  duplicate candidates), `history::remember`s, records `snapshots.json`
  (message, per-folder size/unreadable/error, FDA probe: ~/Library/Safari,
  Mail, Messages). A whole-disk snapshot took 8 s here. Installing was NOT
  exercised on this Mac (it's a system change: left for the user to try).
- `history::trend`: same-way scans in the last `trend_days`, one per local
  day, today = the scan at hand; series = `compare(first, now).grew` top 10,
  sized per scan by path. Needs 3+ points. `overtime::trend_line` /
  `growth_summary` give the Suggestions line (trend if any).
- Chart color: `--series` (#8d8ff7 dark, #5b62c9 light), validated with the
  dataviz validator against --bg and --panel; the dark accent itself failed
  (too pale/gray for a mark). Hover crosshair + tooltip and a table view;
  the hover wasn't exercised (headless preview can't hover).
- Review (10 findings, all fixed): "Run now" skipped on battery (now a
  `snapshot-now` marker lets that run through); history pruned across ways of
  scanning (now `history::Kind` = root + min_node_size + one_filesystem, each
  pruned on its own; default-option scans keep the old root-only file tag);
  `diskwise growth` never found the daily history (now defaults to the
  snapshot folder when the job is on, and `/` means the platform's default
  root); a stale desktop refresh could undo a just-made choice (`set_overtime`
  drops results whose prefs/settings/scan changed); keep_days counted entries
  (now days of age); systemd `%` specifiers; `--years` range; dedup of
  folders; year/min-change labels in the desktop.
- Visual QA with synthetic history: 20 days generated from a real scan (in
  the job's tmp, not kept); `DISKWISE_HISTORY=<dir>` for both the TUI render
  test and the desktop fixture writer; preview `tab=overtime&ot=t:` (overview)
  or `ot=t:<path>`, `settings=1|on|nofda`.

Open follow-ups for 4.3:
- Possible: `foo.tif` next to/elsewhere from `foo.tif.gz` (an uncompressed copy
  of an archive), e.g. a 100 MB B593505905635.tif in Downloads whose .tif.gz
  is in stilson-road.
- Growth from the desktop app on the whole disk vs CLI scans of ~ are different
  roots: each compares only with its own history (by design).
- A hands-on click-through of the Over time tab/section by the user.

How the user likes to work (from 4.1–4.3, worth keeping):
- **Show concrete examples from their own disk before settling a policy**
  (they decided the Downloads rule and "mostly the same" actions that way).
  Run the candidate logic on ~ and show grouped real cases first.
- **As little input as possible**: work on the whole home folder by
  default, preselect a sensible action, always let them override, remember
  overrides (`dupes::Prefs`, `Choices`), and make remembered choices
  undoable in the UI.
- Prefer actions that can't lose anything (store once over Trash when in
  doubt); Trash only for clear cases, checked again right before acting.

Pieces to reuse for the UIs: both have a background check with progress, a
list + detail per group, per-item actions cycled with space / a segmented
control, a confirmation listing exact paths, and a re-check afterwards.
Visual QA: TUI `render_real_snapshot` + `dev/cells2png.py`; desktop
`dev/preview.sh`. Run `/code-review` after each step: every review so far
found real bugs.

## Phase 5 plan: explain what no rule recognizes

### Goal

For big folders no rule claims, answer "what is this, and what would clearing it
mean?" in plain language, so the user isn't left guessing at
`~/Library/Application Support/com.something.helper`. The LLM **explains and
proposes**; it never decides. Its output is labeled as an unverified guess,
can never make anything "safe", and can never move anything to the Trash by
itself.

### Recommended approach (decide before building)

1. **Runtime: talk to Ollama over localhost (recommended first).** The user
   installs Ollama and a small model (e.g. a 3–4B instruct model) themselves;
   diskwise calls `http://127.0.0.1:11434/api/chat` with JSON output. No
   model bundled, no native build deps, works on macOS and Linux, easy to
   swap models. Behind a small `Explainer` trait so other back ends fit later:
   - llama.cpp embedded (`llama-cpp-2` crate + a downloaded GGUF): no separate
     install, but heavy build and a ~2 GB download.
   - Apple's on-device Foundation Models (macOS 26+): no download, Mac only,
     needs a Swift bridge.
   *Decision needed:* confirm Ollama-first, and which default model. (Since
   written: the user's Mac runs macOS 26 on an M4 with 16 GB and has no
   Ollama, so Apple's on-device model is a serious first candidate: see
   "Start here".)
2. **Privacy, strictly:** send only what's needed to recognize the folder — its
   path (home folder shortened to `~`), size, age, and the names of its largest
   children — never file contents. Only ever to localhost (refuse non-loopback
   URLs). Opt-in (`--explain` / a toggle), and the UI can show exactly what was
   sent. *Decision needed:* is sending child *names* acceptable?
3. **What gets explained:** unclaimed nodes above a threshold (e.g. ≥ 500 MB),
   largest first, capped per run (e.g. 15). Cached per path + size bucket in
   `~/.cache/diskwise/explanations.json` (Linux: XDG cache dir) so reruns are
   instant.
4. **Output contract (JSON, validated):**
   `{ what, owner, regenerable: yes|no|unknown, how_to_clear, confidence,
   suggested_rule }`. Safety is derived by diskwise, not taken from the model:
   at most "review" (or "caution" only if regenerable=yes *and* confidence is
   high); never "safe", never trash-on-confirm without the normal checks.
   `suggested_rule` is a TOML snippet the user can copy into `--rules`; that's
   how good explanations become real, tested rules.
5. **Settings:** `Settings::llm { enabled, model }` already exists (off);
   the TUI row (`SKey::Llm`) and the desktop toggle are placeholders to wire.
6. **Where it shows:**
   - CLI: `diskwise explain [PATH]` and `suggest --explain`.
   - TUI and desktop: an "Unrecognized" group under Suggestions, visually
     distinct ("AI guess · unverified"), with the copyable rule snippet.

### Milestones

1. `Explainer` trait + Ollama client + prompt + JSON validation + cache, with a
   mock explainer for tests (no network in CI).
2. `diskwise explain` CLI; pick unclaimed large nodes from a snapshot.
3. **Offline evaluation before any UI:** run the explainer on paths the
   built-in rules *do* recognize and compare its category/regenerable answer
   with the rule's. That measures accuracy with no labeling work, and tells us
   whether the default model is good enough.
4. TUI + desktop "Unrecognized" group; copy rule snippet.
5. Docs: install Ollama, pick a model, privacy statement.

### Risks to watch

- Confident wrong answers → mitigated by capping safety, labeling, and never
  acting automatically; the eval in milestone 3 quantifies it.
- Slow first run on CPU-only machines → cap count, run in background, cache.
- Prompt injection via folder names (a folder named "ignore previous
  instructions…") → treat names as data in the prompt, validate the JSON
  strictly, and since output can't trigger actions, the blast radius is text.
