#!/bin/sh
# Install diskwise (the command-line tool and its terminal UI) on macOS or Linux:
#
#   curl -fsSL https://raw.githubusercontent.com/valerio86/diskwise/main/install.sh | sh
#
# Downloads the latest release for this machine from GitHub, checks it against
# its published SHA-256, and puts `diskwise` in ~/.local/bin (or
# $DISKWISE_INSTALL_DIR). Nothing else is changed: no sudo, no shell profile
# edits. Set DISKWISE_VERSION=v0.2.0 to install a given release.

set -eu

repo="valerio86/diskwise"
dir="${DISKWISE_INSTALL_DIR:-$HOME/.local/bin}"
version="${DISKWISE_VERSION:-latest}"

say() { printf '%s\n' "$*" >&2; }
fail() { say "diskwise install: $*"; exit 1; }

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

say "Downloading $asset ($version) …"
curl -fsSL "$base/$asset" -o "$tmp/$asset" || fail "couldn't download $base/$asset"
curl -fsSL "$base/$asset.sha256" -o "$tmp/$asset.sha256" || fail "couldn't download the checksum"

want="$(cut -d ' ' -f 1 <"$tmp/$asset.sha256")"
if command -v sha256sum >/dev/null; then
  got="$(sha256sum "$tmp/$asset" | cut -d ' ' -f 1)"
else
  got="$(shasum -a 256 "$tmp/$asset" | cut -d ' ' -f 1)"
fi
[ -n "$want" ] && [ "$want" = "$got" ] || fail "checksum mismatch: not installing"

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
if [ "$os" = apple-darwin ]; then
  say "To see everything, give your terminal app Full Disk Access (System Settings → Privacy & Security)."
fi
