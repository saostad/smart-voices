#!/bin/bash
# Build the release binary and package it as a macOS tray app bundle.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT_DIR="$(dirname "$SCRIPT_DIR")"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT_DIR/Cargo.toml" | head -1)"
APP="$ROOT_DIR/target/Smart Voices.app"

cargo build --release --manifest-path "$ROOT_DIR/Cargo.toml"

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$ROOT_DIR/target/release/smart-voices" "$APP/Contents/MacOS/smart-voices"
# The voice runtime ships as dylibs next to the binary (@loader_path).
cp "$ROOT_DIR"/target/release/libonnxruntime*.dylib "$APP/Contents/MacOS/"
# The Zonos voice runtime (scripts/build-zonos3.sh) runs as a helper process.
cp "$ROOT_DIR/target/release/zonos3-server" "$APP/Contents/MacOS/zonos3-server"
codesign -s - --force "$APP/Contents/MacOS/zonos3-server"
cp "$ROOT_DIR/packaging/macos/AppIcon.icns" "$APP/Contents/Resources/AppIcon.icns"
cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key>
  <string>smart-voices</string>
  <key>CFBundleIdentifier</key>
  <string>com.smartvoices.rust</string>
  <key>CFBundleName</key>
  <string>Smart Voices</string>
  <key>CFBundleVersion</key>
  <string>$VERSION</string>
  <key>CFBundleShortVersionString</key>
  <string>$VERSION</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>LSUIElement</key>
  <true/>
  <!-- Freed voice memory goes back to the system (src/memory.rs). Set here so
       Finder/Dock launches never re-execute, which hides the menu bar icon. -->
  <key>LSEnvironment</key>
  <dict>
    <key>MallocLargeCache</key>
    <string>0</string>
  </dict>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
EOF
codesign -s - --force "$APP"
echo "Created $APP"
