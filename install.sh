#!/bin/sh
# Install diskwise (the command-line tool and its terminal UI) on macOS or Linux:
#
#   curl -fsSL https://raw.githubusercontent.com/valerio86/diskwise/main/install.sh | sh
#
# Add the desktop app too (macOS: to ~/Applications; Linux x86_64: an
# AppImage in ~/.local/bin plus an app-menu entry):
#
#   curl -fsSL https://raw.githubusercontent.com/valerio86/diskwise/main/install.sh | sh -s -- --app
#
# Downloads the latest release for this machine from GitHub, checks it against
# its published SHA-256, and puts `diskwise` in ~/.local/bin (or
# $DISKWISE_INSTALL_DIR). Nothing else is changed: no sudo, no shell profile
# edits. Set DISKWISE_VERSION=v0.2.0 to install a given release.
#
# The app isn't notarised by Apple. Downloaded this way (not by a browser) it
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

[ "$app" = no ] || [ "$os" = apple-darwin ] || [ "$arch" = x86_64 ] ||
  fail "--app on Linux is only built for x86_64 so far"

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
  fetch diskwise-linux-x86_64.AppImage
  cp "$tmp/diskwise-linux-x86_64.AppImage" "$dir/.diskwise-app.new"
  chmod 755 "$dir/.diskwise-app.new"
  mv -f "$dir/.diskwise-app.new" "$dir/diskwise-app"
  menu="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
  mkdir -p "$menu"
  cat >"$menu/diskwise.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=diskwise
Comment=See where your disk space went
Exec=$dir/diskwise-app
Terminal=false
Categories=Utility;System;
DESKTOP
  say "Installed the desktop app to $dir/diskwise-app (and the app menu)."
  say "AppImages need FUSE 2 on some distributions (e.g. sudo apt install libfuse2)."
elif [ "$app" = yes ]; then
  fetch diskwise-macos-app.zip
  apps="${DISKWISE_APP_DIR:-$HOME/Applications}"
  mkdir -p "$apps"
  rm -rf "$tmp/app" && mkdir "$tmp/app"
  ditto -x -k "$tmp/diskwise-macos-app.zip" "$tmp/app"
  [ -d "$tmp/app/diskwise.app" ] || fail "the app archive has no diskwise.app"
  rm -rf "$apps/diskwise.app"
  mv "$tmp/app/diskwise.app" "$apps/diskwise.app"
  say "Installed the desktop app to $apps/diskwise.app"
  say "To see everything, give it Full Disk Access (System Settings → Privacy & Security → Full Disk Access)."
  say "The app isn't notarised: after an update, macOS may ask for that permission again."
elif [ "$os" = apple-darwin ]; then
  say "To see everything, give your terminal app Full Disk Access (System Settings → Privacy & Security)."
  say "Want the desktop app too? Run this again with: sh -s -- --app"
fi
