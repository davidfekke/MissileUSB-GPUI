#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
target="${CARGO_TARGET_DIR:-target}"
cargo build --locked --release
app="$target/release/Missile USB.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp macos/Info.plist "$app/Contents/"
cp macos/AppIcon.icns "$app/Contents/Resources/"
cp "$target/release/missileusb" "$app/Contents/MacOS/"
codesign --force --sign - --timestamp=none "$app"
codesign --verify --strict "$app"
printf '%s\n' "$app"
