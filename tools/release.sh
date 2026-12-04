#!/usr/bin/env bash
# Builds a RustPlug release the way Ferrite Console ships one: the app per platform, with Ferrite's firmware inside
# it (the Firmware pages' "Use built-in" buttons), no separate firmware files.
#
#   tools/release.sh 0.9.11 0.9.10   (in WSL, from the repository root: RustPlug version, then the Ferrite release
#                                     to build in; the second defaults to the first)
#
# 1. Ferrite's update file, the reader and the restorer, built from a clean checkout of upstream/ferrite at the tag
#    (outside this tree: RustPlug's vendored-crates config must not reach the firmware's build-std).
# 2. Linux x86_64 and the web build, with `bundled-firmware`.
# The Windows portable .exe is built on Windows with the GNU toolchain (see the README's Release section), from the
# same target/release-fw folder.
set -euo pipefail

VERSION="${1:?usage: tools/release.sh <rustplug version> [ferrite version], e.g. 0.9.11 0.9.10}"
FW_VERSION="${2:-$VERSION}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
FW_SRC="${FERRITE_BUILD_DIR:-$HOME/ferrite-build-$FW_VERSION}"
FW_OUT="$ROOT/target/release-fw"
OUT="$ROOT/target/release-dist"
cd "$ROOT"

if [ ! -d "$FW_SRC/.git" ]; then
  git clone -q "$ROOT/upstream/ferrite" "$FW_SRC"
fi
git -C "$FW_SRC" fetch -q --tags "$ROOT/upstream/ferrite" || true
git -C "$FW_SRC" checkout -q "v$FW_VERSION"

mkdir -p "$FW_OUT" "$OUT"
for k in tx reader restorer; do
  cargo run -q --offline --release -p rustplug-fw-studio --bin rustplug-fw -- \
    build "$k" --ferrite-dir "$FW_SRC" --out-dir "$FW_OUT"
done

export RUSTPLUG_FIRMWARE_DIR="$FW_OUT" RUSTPLUG_FIRMWARE_VERSION="$FW_VERSION"

# Linux
cargo build --offline --release -p rustplug --features native-ble,bundled-firmware
tar -C target/release -czf "$OUT/RustPlug-$VERSION-linux-x86_64.tar.gz" rustplug

# Web (static files: open index.html from any web server)
rm -rf dist
trunk build --release --features bundled-firmware --public-url ./
(cd dist && zip -qr "$OUT/RustPlug-$VERSION-web.zip" .)

ls -la "$OUT"
