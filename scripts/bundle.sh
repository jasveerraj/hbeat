#!/bin/bash
# Builds dist/hbeat.app (+ dist/hbeat.dmg). Usage: scripts/bundle.sh
set -euo pipefail
cd "$(dirname "$0")/.."
APP=dist/hbeat.app
VERSION=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)

# Keep this machine's folder names (including the user name) out of the binary.
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/home --remap-path-prefix=$PWD=/hbeat"

cargo build --release
if LC_ALL=C grep -qaF "$HOME/" target/release/hbeat; then
  echo "error: the binary still contains paths under your home folder" >&2; exit 1
fi
rm -rf dist && mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/hbeat "$APP/Contents/MacOS/hbeat"

# Icon
cargo run --release --example icon -- dist/icon_1024.png
ICONSET=dist/hbeat.iconset; mkdir -p $ICONSET
for s in 16 32 128 256 512; do
  sips -z $s $s dist/icon_1024.png --out $ICONSET/icon_${s}x${s}.png >/dev/null
  sips -z $((s*2)) $((s*2)) dist/icon_1024.png --out $ICONSET/icon_${s}x${s}@2x.png >/dev/null
done
iconutil -c icns $ICONSET -o "$APP/Contents/Resources/hbeat.icns"
rm -rf $ICONSET dist/icon_1024.png

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>hbeat</string>
  <key>CFBundleDisplayName</key><string>hbeat</string>
  <key>CFBundleIdentifier</key><string>com.hbeat.widget</string>
  <key>CFBundleExecutable</key><string>hbeat</string>
  <key>CFBundleIconFile</key><string>hbeat</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>LSUIElement</key><true/>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST

# Licence notices for the libraries compiled into the app.
python3 -I scripts/licenses.py "$APP/Contents/Resources/THIRD-PARTY-LICENSES.txt"

# Ad-hoc sign so it runs on Apple Silicon without "damaged" errors.
codesign --force --deep --sign - "$APP"

# Disk image with an Applications shortcut.
STAGE=dist/dmg; mkdir -p $STAGE && cp -R "$APP" $STAGE/ && cp "$APP/Contents/Resources/THIRD-PARTY-LICENSES.txt" $STAGE/ && ln -s /Applications $STAGE/Applications
hdiutil create -volname hbeat -srcfolder $STAGE -ov -format UDZO dist/hbeat.dmg >/dev/null
rm -rf $STAGE
echo "Built: $APP and dist/hbeat.dmg"
