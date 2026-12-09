#!/bin/sh
# Builds target/DW Terminal.app (universal: Apple silicon and Intel) and dist/DW-Terminal-macOS.zip.
# Ad-hoc signed, not notarized: the first open needs the quarantine removed (see README).
set -eu
cd "$(dirname "$0")/.."

VERSION=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
export MACOSX_DEPLOYMENT_TARGET=11.0
for target in aarch64-apple-darwin x86_64-apple-darwin; do
    cargo build --release --locked --target "$target"
done

APP="target/DW Terminal.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
lipo -create -output "$APP/Contents/MacOS/dw-terminal" \
    target/aarch64-apple-darwin/release/dw-terminal \
    target/x86_64-apple-darwin/release/dw-terminal
sed "s/__VERSION__/$VERSION/g" macos/Info.plist > "$APP/Contents/Info.plist"

ICONSET=target/AppIcon.iconset
rm -rf "$ICONSET"
mkdir -p "$ICONSET"
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" assets/icon.png --out "$ICONSET/icon_${size}x${size}.png" > /dev/null
    double=$((size * 2))
    sips -z "$double" "$double" assets/icon.png --out "$ICONSET/icon_${size}x${size}@2x.png" > /dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/AppIcon.icns"

# Apple silicon refuses to run unsigned code; the signature must cover the finished bundle.
codesign --force --sign - "$APP"
codesign --verify --strict "$APP"

mkdir -p dist
rm -f dist/DW-Terminal-macOS.zip
ditto -c -k --keepParent "$APP" dist/DW-Terminal-macOS.zip
echo "dist/DW-Terminal-macOS.zip ($VERSION)"
