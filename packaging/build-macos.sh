#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
[ "$(uname -s)" = Darwin ] || { echo "This bundle requires macOS" >&2; exit 1; }
out="dist/G304 Preset Studio.app"
[ ! -e "$out" ] || { echo "Output already exists: $out" >&2; exit 1; }
cargo build --release --locked "$@"
cargo test --release --locked "$@" -- --test-threads=1
bin="${CARGO_TARGET_DIR:-target}/release/g304-cpui"
"$bin" --check
mkdir -p "$out/Contents/MacOS" "$out/Contents/Resources"
cp "$bin" "$out/Contents/MacOS/"
cp packaging/Info.plist "$out/Contents/"
cp LICENSE-cpui LICENSE-original NOTICE-cpui "$out/Contents/Resources/"
if [ -f LICENSE ]; then cp LICENSE "$out/Contents/Resources/"; fi
if [ -d third-party ]; then cp -R third-party "$out/Contents/Resources/"; fi
codesign --force --sign - --timestamp=none "$out"
codesign --verify --deep --strict "$out"
printf '%s\n' "$out"
