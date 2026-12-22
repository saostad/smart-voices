#!/bin/bash
# Build the release binary and package it as a macOS tray app bundle.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT_DIR="$(dirname "$SCRIPT_DIR")"
CARGO_VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT_DIR/Cargo.toml" | head -1)"
APP="$ROOT_DIR/target/Smart Voices.app"

# Sign with one fixed certificate so macOS sees every build as the same app
# (menu bar visibility, Accessibility and other permissions survive updates).
# An ad-hoc signature changes with every build. The identity must be in a
# keychain: locally the login keychain, in CI it comes from the
# MACOS_SIGNING_P12 secret. SMART_VOICES_REQUIRE_SIGNING=1 turns a missing
# identity into an error instead of an ad-hoc fallback.
SIGN_IDENTITY="${SMART_VOICES_SIGN_IDENTITY:-Smart Voices Code Signing}"
if ! security find-identity -p codesigning | grep -qF "\"$SIGN_IDENTITY\""; then
  if [ "${SMART_VOICES_REQUIRE_SIGNING:-0}" = "1" ]; then
    echo "error: signing identity \"$SIGN_IDENTITY\" not found in any keychain; can't build a signed app" >&2
    exit 1
  fi
  echo "warn: fallback: true, attempted=sign_with=\"$SIGN_IDENTITY\", reason=identity_not_found, taken=ad_hoc_signature (macOS will treat this build as a new app)" >&2
  SIGN_IDENTITY="-"
fi

# Local builds carry the version of the newest release tag in this checkout's
# history. CI stamps its own release number into Cargo.toml before calling this.
VERSION="$CARGO_VERSION"
if [ "${GITHUB_ACTIONS:-}" != "true" ]; then
  TAG="$(git -C "$ROOT_DIR" for-each-ref --merged=HEAD --sort=-v:refname --count=1 \
    --format='%(refname:strip=2)' 'refs/tags/v[0-9]*')" || TAG=""
  if [[ "$TAG" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    VERSION="${TAG#v}"
    echo "Version $VERSION from release tag $TAG ($(git -C "$ROOT_DIR" rev-list --count "$TAG..HEAD") commits since)"
  else
    echo "warn: fallback: true, attempted=version_from_release_tag, reason=no_usable_tag (found \"$TAG\"; try git fetch --tags), taken=cargo_toml_version $CARGO_VERSION" >&2
  fi
fi

# The binary reads its version from Cargo.toml, so stamp it for the build only
# and put both files back, also when the build fails or is interrupted.
if [ "$VERSION" != "$CARGO_VERSION" ]; then
  BACKUP="$(mktemp -d)"
  cp -p "$ROOT_DIR/Cargo.toml" "$ROOT_DIR/Cargo.lock" "$BACKUP/"
  restore_manifest() {
    cp -p "$BACKUP/Cargo.toml" "$BACKUP/Cargo.lock" "$ROOT_DIR/"
    rm -rf "$BACKUP"
  }
  trap restore_manifest EXIT
  VERSION="$VERSION" perl -pe '$done ||= s/^version = ".*"/version = "$ENV{VERSION}"/' \
    "$BACKUP/Cargo.toml" > "$ROOT_DIR/Cargo.toml"
  cargo build --release --manifest-path "$ROOT_DIR/Cargo.toml"
  trap - EXIT
  restore_manifest
else
  cargo build --release --manifest-path "$ROOT_DIR/Cargo.toml"
fi

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$ROOT_DIR/target/release/smart-voices" "$APP/Contents/MacOS/smart-voices"
# The voice runtime ships as dylibs next to the binary (@loader_path).
cp "$ROOT_DIR"/target/release/libonnxruntime*.dylib "$APP/Contents/MacOS/"
# The Zonos voice runtime (scripts/build-zonos3.sh) runs as a helper process.
cp "$ROOT_DIR/target/release/zonos3-server" "$APP/Contents/MacOS/zonos3-server"
codesign -s "$SIGN_IDENTITY" --force "$APP/Contents/MacOS/zonos3-server"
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
codesign -s "$SIGN_IDENTITY" --force "$APP"
if [ "$SIGN_IDENTITY" = "-" ]; then
  echo "Created $APP (ad-hoc signed)"
else
  echo "Created $APP (signed by \"$SIGN_IDENTITY\")"
fi
