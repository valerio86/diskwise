#!/bin/sh
# Install diskwise (the command-line tool and its terminal UI) on macOS or Linux:
#
#   curl -fsSL https://raw.githubusercontent.com/valerio86/diskwise/main/install.sh | sh
#
# Add the desktop app too (macOS: to ~/Applications; Linux: an
# AppImage in ~/.local/bin plus an app-menu entry):
#
#   curl -fsSL https://raw.githubusercontent.com/valerio86/diskwise/main/install.sh | sh -s -- --app
#
# Downloads the latest release for this machine from GitHub, checks it against
# its published SHA-256, and puts `diskwise` in ~/.local/bin (or
# $DISKWISE_INSTALL_DIR). Nothing else is changed: no sudo, no shell profile
# edits. Set DISKWISE_VERSION=v0.2.0 to install a given release.
#
# The app isn't notarized by Apple. Downloaded this way (not by a browser) it
# isn't quarantined, so macOS opens it without the "can't be opened" block.

set -eu

repo="valerio86/diskwise"
dir="${DISKWISE_INSTALL_DIR:-$HOME/.local/bin}"
version="${DISKWISE_VERSION:-latest}"

say() { printf '%s\n' "$*" >&2; }
fail() { say "diskwise install: $*"; exit 1; }

app=no
for arg in "$@"; do
  case "$arg" in
    --app) app=yes ;;
    *) fail "unknown option $arg (only --app)" ;;
  esac
done

case "$(uname -s)" in
  Darwin) os=apple-darwin ;;
  Linux) os=unknown-linux-musl ;;
  *) fail "only macOS and Linux are supported" ;;
esac
case "$(uname -m)" in
  arm64 | aarch64) arch=aarch64 ;;
  x86_64 | amd64) arch=x86_64 ;;
  *) fail "no build for $(uname -m)" ;;
esac
# An Intel build under Rosetta would miss Apple's on-device model.
if [ "$os" = apple-darwin ] && [ "$arch" = x86_64 ] &&
  [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || echo 0)" = 1 ]; then
  arch=aarch64
fi
target="$arch-$os"
asset="diskwise-$target.tar.gz"
if [ -n "${DISKWISE_DOWNLOAD_URL:-}" ]; then
  base="$DISKWISE_DOWNLOAD_URL" # for testing the script against local files
elif [ "$version" = latest ]; then
  base="https://github.com/$repo/releases/latest/download"
else
  base="https://github.com/$repo/releases/download/$version"
fi

command -v curl >/dev/null || fail "needs curl"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# Download $1 from the release and check it against $1.sha256.
fetch() {
  say "Downloading $1 ($version) …"
  curl -fsSL "$base/$1" -o "$tmp/$1" || fail "couldn't download $base/$1"
  curl -fsSL "$base/$1.sha256" -o "$tmp/$1.sha256" || fail "couldn't download the checksum for $1"
  want="$(cut -d ' ' -f 1 <"$tmp/$1.sha256")"
  if command -v sha256sum >/dev/null; then
    got="$(sha256sum "$tmp/$1" | cut -d ' ' -f 1)"
  else
    got="$(shasum -a 256 "$tmp/$1" | cut -d ' ' -f 1)"
  fi
  [ -n "$want" ] && [ "$want" = "$got" ] || fail "checksum mismatch for $1: not installing"
}

fetch "$asset"
# Everything is downloaded and checked before anything is installed, so a
# missing piece (an older release without this machine's desktop app) never
# leaves a half-finished install.
if [ "$app" = yes ] && [ "$os" != apple-darwin ]; then
  curl -fsIL "$base/diskwise-linux-$arch.AppImage" >/dev/null 2>&1 ||
    fail "release $version has no Linux desktop app for $arch (arm64 builds start with v0.2.2): nothing was installed"
  fetch "diskwise-linux-$arch.AppImage"
elif [ "$app" = yes ]; then
  fetch diskwise-macos-app.zip
fi

tar -xzf "$tmp/$asset" -C "$tmp"
mkdir -p "$dir"
# Replace rather than overwrite in place: a running copy keeps working.
cp "$tmp/diskwise-$target/diskwise" "$dir/.diskwise.new"
chmod 755 "$dir/.diskwise.new"
mv -f "$dir/.diskwise.new" "$dir/diskwise"

say "Installed $("$dir/diskwise" --version) to $dir/diskwise"
case ":$PATH:" in
  *":$dir:"*) ;;
  *) say "Note: $dir isn't on your PATH. Add it, e.g.: echo 'export PATH=\"$dir:\$PATH\"' >> ~/.zshrc" ;;
esac
if [ "$app" = yes ] && [ "$os" != apple-darwin ]; then
  cp "$tmp/diskwise-linux-$arch.AppImage" "$dir/.diskwise-app.new"
  chmod 755 "$dir/.diskwise-app.new"
  mv -f "$dir/.diskwise-app.new" "$dir/diskwise-app"
  menu="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
  case "$dir" in
    *[\"\`\$\\]*)
      # Characters a menu entry's Exec= line can't carry plainly.
      say "Installed the desktop app to $dir/diskwise-app (no app-menu entry: the folder's path has a quote, backtick, \$ or backslash in it)."
      ;;
    *)
      mkdir -p "$menu"
      cat >"$menu/diskwise.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=diskwise
Comment=See where your disk space went
Exec="$dir/diskwise-app"
Terminal=false
Categories=Utility;System;
DESKTOP
      say "Installed the desktop app to $dir/diskwise-app (and the app menu)."
      ;;
  esac
  say "AppImages need FUSE 2 on some distributions (e.g. sudo apt install libfuse2)."
elif [ "$app" = yes ]; then
  apps="${DISKWISE_APP_DIR:-$HOME/Applications}"
  mkdir -p "$apps"
  rm -rf "$tmp/app" && mkdir "$tmp/app"
  ditto -x -k "$tmp/diskwise-macos-app.zip" "$tmp/app"
  [ -d "$tmp/app/diskwise.app" ] || fail "the app archive has no diskwise.app"
  # Next to the old app first (a copy if $apps is on another volume): only
  # once that worked does the old one go, so a failure never leaves neither.
  rm -rf "$apps/.diskwise.app.new"
  mv "$tmp/app/diskwise.app" "$apps/.diskwise.app.new" ||
    fail "couldn't put the app in $apps (the old one, if any, is unchanged)"
  rm -rf "$apps/diskwise.app"
  mv "$apps/.diskwise.app.new" "$apps/diskwise.app"
  say "Installed the desktop app to $apps/diskwise.app"
  say "The app isn't notarized: after an update, macOS may ask for Full Disk Access again."
elif [ "$os" = apple-darwin ]; then
  say "Want the desktop app too? Run this again with: sh -s -- --app"
fi

# Full Disk Access (macOS): only the person can grant it, so open the right
# page of System Settings and show what to add in Finder, ready to drag in.
if [ "$os" = apple-darwin ]; then
  settings="x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_AllFiles"
  # The app this script runs in (macOS passes its bundle id down).
  term_app=""
  case "${__CFBundleIdentifier:-}" in
    "" | *[!A-Za-z0-9._-]*) ;;
    *) term_app="$(osascript -e "POSIX path of (path to application id \"$__CFBundleIdentifier\")" 2>/dev/null || true)" ;;
  esac
  term_name="$(basename "${term_app%/}" .app 2>/dev/null)"
  [ -n "$term_name" ] || term_name="your terminal app"
  # Already granted to this terminal (and no app to add)? Nothing to ask.
  granted=""
  for probe in Library/Safari Library/Mail Library/Messages; do
    [ -d "$HOME/$probe" ] || continue
    if ls "$HOME/$probe" >/dev/null 2>&1; then granted=yes; else granted=no; fi
    break
  done
  if [ "$app" = yes ]; then
    what="$apps/diskwise.app"
    say ""
    say "diskwise needs Full Disk Access to see everything: add diskwise (and $term_name, for the command line)"
    say "in System Settings → Privacy & Security → Full Disk Access."
  else
    what="${term_app%/}"
    say ""
    say "diskwise needs Full Disk Access to see everything: add $term_name"
    say "in System Settings → Privacy & Security → Full Disk Access."
  fi
  answer=n
  # Ask only when there's a terminal to ask in (curl | sh reads the script
  # from stdin, so the answer comes from /dev/tty); opening it is the test.
  if [ "$app" = no ] && [ "$granted" = yes ]; then
    say "($term_name already has it.)"
    answer=skip
  elif (: </dev/tty >/dev/tty) 2>/dev/null; then
    if [ -n "$what" ]; then
      printf 'Open that page now, with %s shown in Finder to drag in? [Y/n] ' "$(basename "$what")" >/dev/tty
    else
      printf 'Open that page now? [Y/n] ' >/dev/tty
    fi
    read -r answer </dev/tty || answer=n
    [ -n "$answer" ] || answer=y
  fi
  case "$answer" in
    [Yy]*)
      open "$settings" 2>/dev/null || open "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles" || true
      if [ -n "$what" ] && [ -e "$what" ]; then
        open -R "$what" || true
        say "Drag it from Finder into the list (or turn its switch on). Then reopen $term_name;"
      else
        say "Add $term_name with the + button there (or turn its switch on). Then reopen it;"
      fi
      say "\`diskwise access\` checks it any time." ;;
    skip) ;;
    *) say "Later: \`diskwise access --open\` opens that page and shows what to add." ;;
  esac
fi
