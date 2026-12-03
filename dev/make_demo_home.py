r"""Build a made-up home folder for README screenshots: no real files, names
or paths. Rules only treat /Users/<name> (/home/<name>) as a home folder, so
the target must be such a folder, e.g. one made for the purpose:

    sudo mkdir /Users/demo && sudo chown "$USER" /Users/demo
    python3 dev/make_demo_home.py /Users/demo

Big items are APFS clones of one random file plus a few unique bytes: the
scan counts each at full size (it doesn't see clones), but the disk stores
them once, so the whole thing takes about 1.5 GB really. Duplicates are real
copies (small photos), so the duplicate finder has something to show.
Running it again starts over. With --history <diskwise binary>, it also
saves 24 days of scans (for the Over time charts) where diskwise keeps
them: point HOME at a scratch folder first (and CARGO_HOME/RUSTUP_HOME at
your real ones, or rustup installs a toolchain there). Then, for the
screenshots in docs/images (absolute paths throughout):

    diskwise scan /Users/demo --out /tmp/demo.json
    python3 dev/make_demo_home.py --tidy-snapshot /tmp/demo.json
    rm -f crates/diskwise-app/dev/fixture.js      # preview.sh only makes a missing one
    DISKWISE_SNAPSHOT=/tmp/demo.json DISKWISE_HISTORY="$HOME/Library/Application Support/diskwise/history" \
      crates/diskwise-app/dev/preview.sh suggestions 'finding=xcode-derived-data&live=1' light ...
    HOME=/Users/demo DISKWISE_HISTORY=... DISKWISE_SNAPSHOT=/tmp/demo.json DISKWISE_RENDER_DIR=/tmp/r \
      DISKWISE_COLOR=truecolor cargo test -p diskwise-cli render_real -- --ignored
    python3 dev/cells2png.py /tmp/r/suggestions-overtime.json docs/images/tui-suggestions.png dark

The desktop shots used: suggestions, browse (the map), dupes=0 and
overtime, all with live=1; the TUI ones: suggestions-overtime, confirm and
dupes.
"""
import os, plistlib, random, shutil, subprocess, sys, tempfile, time

if sys.argv[1] == "--tidy-snapshot":
    # A scan of the demo still records this machine's disk: swap in made-up
    # figures (a 500 GB Mac) so screenshots show nothing of yours.
    import json
    path = sys.argv[2]
    snap = json.load(open(path))
    if snap.get("system"):
        snap["system"]["filesystem"] = {"capacity": 494384795648, "free": 61203415040}
        snap["system"]["warnings"] = []
    json.dump(snap, open(path, "w"))
    sys.exit()

home = os.path.abspath(sys.argv[1])
if os.environ.get("DEMO_ANYWHERE") != "1" and (
    not home.startswith(("/Users/", "/home/")) or home.count("/") != 2
):
    sys.exit("give a folder directly in /Users or /home")
for name in os.listdir(home):
    p = os.path.join(home, name)
    shutil.rmtree(p) if os.path.isdir(p) and not os.path.islink(p) else os.remove(p)

GB, MB = 1 << 30, 1 << 20
DAY = 86400
now = time.time()
# Outside the home folder (so it's never scanned), on the same volume (so it can be cloned).
seed = os.path.join(tempfile.mkdtemp(), "seed")
with open(seed, "wb") as f:
    for _ in range(1024):
        f.write(os.urandom(MB))  # 1 GB of random data, cloned from below

rng = random.Random(7)

def big(path, size, days=10):
    """Up to 1 GB that costs almost nothing: a clone of the seed, cut to size,
    ending in 4 KB of its own (so no two are duplicates)."""
    if size > GB:
        raise ValueError("use big_dir for more than 1 GB")
    path = os.path.join(home, path)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    subprocess.run(["cp", "-c", seed, path], check=True)
    os.truncate(path, size - 4096)
    with open(path, "ab") as f:
        f.write(os.urandom(4096))
    age(path, days)
    return path

def big_dir(path, size, days=10, part="part", ext="bin"):
    """A folder holding `size` bytes in clone-backed files of up to 1 GB."""
    n, left = 0, size
    while left > 0:
        take = min(left, GB)
        big(os.path.join(path, f"{part}{n:02}.{ext}"), take, days)
        left -= take
        n += 1
    age(os.path.join(home, path), days)

def real(path, size, days=10, data=None):
    """A real (not cloned) file: for duplicates."""
    path = os.path.join(home, path)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.write(data if data is not None else rng.randbytes(size))
    age(path, days)
    return path

def text(path, body="", days=10):
    path = os.path.join(home, path)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        f.write(body)
    age(path, days)

def age(path, days):
    t = now - days * DAY
    os.utime(path, (t, t))

def where_from(path, *urls):
    """Record a download source as macOS does (kMDItemWhereFroms)."""
    data = plistlib.dumps(list(urls), fmt=plistlib.FMT_BINARY)
    subprocess.run(["xattr", "-wx", "com.apple.metadata:kMDItemWhereFroms",
                    data.hex(), path], check=True)

def history(diskwise, days=24):
    """Scan once per "day" for `days` days, growing a few things in between,
    and date each saved scan back to its day: the Over time charts need
    history. Saved where diskwise keeps it for $HOME, so point HOME at a
    scratch folder to keep it out of your own."""
    hist = os.path.join(os.environ["HOME"], "Library/Application Support/diskwise/history")
    if sys.platform != "darwin":
        hist = os.path.join(os.environ["HOME"], ".config/diskwise/history")
    for d in range(days, -1, -1):
        step = days - d
        # Builds pile up, Docker grows, a video project starts, the Trash is
        # emptied once and fills again, an npm cache creeps up.
        # Growth is told per folder when no single change in it is over
        # 100 MB (the default threshold), so grow in pieces smaller than that.
        for i in range(4):
            big(f"Library/Developer/Xcode/DerivedData/Tiles-abcdefgh/d{step:02}{i}.o", 60 * MB, 0)
        if step % 2 == 0:
            for i in range(5):
                big(f"Library/Containers/com.docker.docker/Data/vms/layer{step:02}{i}.bin", 60 * MB, 0)
        if step >= 12:
            big(f"Movies/Wedding film/footage{step:02}.mov", 520 * MB, 0)
        if step == 16:
            shutil.rmtree(os.path.join(home, ".Trash"))
            os.makedirs(os.path.join(home, ".Trash"))
        if step > 16:
            for i in range(3):
                big(f".Trash/deleted{step:02}{i}.bin", 60 * MB, 0)
        if step % 3 == 0:
            for i in range(2):
                big(f".npm/_cacache/add{step:02}{i}.bin", 45 * MB, 0)
        if d == 0:
            return  # today's state: the screenshot scan is made from it
        before = set(os.listdir(hist)) if os.path.isdir(hist) else set()
        subprocess.run([diskwise, "scan", home], check=True,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        for name in set(os.listdir(hist)) - before:
            at = int(now) - d * DAY
            path = os.path.join(hist, name)
            body = open(path).read()
            old = name.split("-", 1)[0]
            body = body.replace(f'"scanned_at":{old}', f'"scanned_at":{at}', 1)
            with open(os.path.join(hist, f"{at}-{name.split('-', 1)[1]}"), "w") as f:
                f.write(body)
            os.remove(path)

# ~/Library: caches, a browser's on-device model, Xcode, Docker, an iPhone backup.
big_dir("Library/Caches/com.spotify.client", int(1.3 * GB))
big("Library/Caches/com.google.Chrome/Cache_Data.bin", 640 * MB)
big("Library/Caches/Homebrew/downloads.bin", 820 * MB)
big("Library/Application Support/Google/GoogleUpdater/crx_cache/updater.bin", 310 * MB)
big_dir("Library/Application Support/Google/Chrome/OptGuideOnDeviceModel", int(4.1 * GB), 40)
big_dir("Library/Developer/Xcode/DerivedData/Tiles-abcdefgh", int(6.2 * GB), 3)
big_dir("Library/Containers/com.docker.docker/Data/vms", 12 * GB, 2)
big_dir("Library/Application Support/MobileSync/Backup/00008110-001A2B3C4D5E", int(8.7 * GB), 200)
big("Library/Logs/DiagnosticReports/report.bin", 60 * MB)
big_dir(".Trash", int(2.4 * GB), 5)

# Tools' own caches.
big_dir(".npm/_cacache", int(1.6 * GB))
big(".cargo/registry/cache.bin", 930 * MB)

# Projects: a Rust build folder, node_modules, a Python venv.
text("Projects/tiles/Cargo.toml", "[package]\nname = \"tiles\"\n", 60)
big_dir("Projects/tiles/target", int(3.6 * GB), 60)
text("Projects/website/package.json", "{}\n")
big_dir("Projects/website/node_modules", 720 * MB, part="mod")
big_dir("Projects/ml-notebook/.venv", int(2.1 * GB), 90)

# Downloads: installers by source, archives, an old leftover, two versions.
p = big("Downloads/googlechrome.dmg", 230 * MB, 30)
where_from(p, "https://dl.google.com/chrome/mac/googlechrome.dmg", "https://www.google.com/chrome/")
p = big("Downloads/zoomusInstallerFull.pkg", 110 * MB, 60)
where_from(p, "https://cdn.zoom.us/prod/zoomusInstallerFull.pkg")
p = big("Downloads/Starfield Garden (DRM-free).dmg", 940 * MB, 120)
where_from(p, "https://dl.humble.com/starfieldgarden.dmg")
for v, d in (("4.1.1", 300), ("4.3.2", 40)):
    p = big(f"Downloads/blender-{v}-macos-arm64.dmg", 380 * MB, d)
    where_from(p, f"https://download.blender.org/release/blender-{v}-macos-arm64.dmg")
big("Downloads/city-dataset-2023.zip", 1 * GB, 400)
big("Downloads/conference-talk-recording.mp4", 720 * MB, 500)

# Photos and their copies: a whole folder copied to the Desktop, one photo
# saved again to Downloads, a "(1)" copy next to its original.
photos = []
for i in range(24):
    data = rng.randbytes(rng.randint(3 * MB, 7 * MB))
    photos.append(data)
    real(f"Pictures/2019 Iceland/DSC_{1100 + i * 7:04}.jpg", 0, 2200, data)
    real(f"Desktop/Iceland copy/DSC_{1100 + i * 7:04}.jpg", 0, 900, data)
age(os.path.join(home, "Pictures/2019 Iceland"), 2200)
real("Downloads/DSC_1121.jpg", 0, 20, photos[3])
report = rng.randbytes(2 * MB + 12345)
real("Documents/Quarterly report.pdf", 0, 30, report)
real("Documents/Quarterly report (1).pdf", 0, 29, report)
# Versions of one document.
for name, d in (("Thesis_draft.pdf", 400), ("Thesis_final.pdf", 300), ("Thesis_final_v2.pdf", 250)):
    real(f"Documents/Thesis/{name}", rng.randint(2 * MB, 4 * MB), d)

# Lightroom previews, and cold data: an old video project, an old render.
big_dir("Pictures/Lightroom/Lightroom Catalog Previews.lrdata", int(5.3 * GB), 15)
real("Pictures/Lightroom/Lightroom Catalog.lrcat", 40 * MB, 15)
big_dir("Documents/Archive/2021 Video Edits", int(3.2 * GB), 1100, part="clip", ext="mov")
big("Movies/old-render.mov", 1 * GB, 800)
big_dir("Music/Logic Projects", int(1.8 * GB), 120, part="take", ext="aif")

if "--history" in sys.argv:
    history(sys.argv[sys.argv.index("--history") + 1])
shutil.rmtree(os.path.dirname(seed))
for d in ("Library", "Downloads", "Documents", "Pictures", "Desktop", "Movies", "Music", "Projects"):
    os.makedirs(os.path.join(home, d), exist_ok=True)
print("done:", home)
