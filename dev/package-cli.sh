#!/usr/bin/env bash
# Package a release build of the command-line tool as
# dist/diskwise-<target>.tar.gz (diskwise, README.md, LICENSE) plus its
# .sha256. Used by the release workflow, and by hand when a CI runner never
# comes: cargo build --release --locked -p diskwise-cli --target <target> first.
set -euo pipefail
target=$1
name=diskwise-$target
rm -rf "dist/$name"
mkdir -p "dist/$name"
cp "target/$target/release/diskwise" README.md "dist/$name/"
[ -f LICENSE ] && cp LICENSE "dist/$name/"
tar -C dist -czf "dist/$name.tar.gz" "$name"
cd dist && (sha256sum "$name.tar.gz" 2>/dev/null || shasum -a 256 "$name.tar.gz") > "$name.tar.gz.sha256"
