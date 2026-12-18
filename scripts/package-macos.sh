#!/bin/sh
# Builds a self-contained macOS `Phencord Installer.app` bundle and `PhencordInstaller-macos-universal.dmg`.
set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DIST="$ROOT/dist"
APP="$DIST/Phencord Installer.app"
DMG="$DIST/PhencordInstaller-macos-universal.dmg"

VERSION="$(awk -F'"' '/^\[workspace\.package\]/{in_pkg=1; next} /^\[/{in_pkg=0} in_pkg && /^version[[:space:]]*=/{print $2; exit}' "$ROOT/Cargo.toml")"
if [ -z "$VERSION" ]; then
  echo "Failed to read workspace version from $ROOT/Cargo.toml" >&2
  exit 1
fi

export PATH="$HOME/.cargo/bin:$PATH"
cd "$ROOT"

echo "Building release binaries (v$VERSION)..."
cargo build --release -p phencord-launcher -p phencord-loader -p phencord-installer

rm -rf "$APP" "$DMG"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

cp "$ROOT/target/release/phencord-installer" "$APP/Contents/MacOS/phencord-installer"
cp "$ROOT/target/release/phencord"           "$APP/Contents/MacOS/phencord"
cp "$ROOT/target/release/libphencord.dylib"  "$APP/Contents/MacOS/libphencord.dylib"
cp "$ROOT/assets/Phencord.icns"              "$APP/Contents/Resources/Phencord.icns"
chmod +x "$APP/Contents/MacOS/phencord-installer" "$APP/Contents/MacOS/phencord" "$APP/Contents/MacOS/libphencord.dylib"

cat <<EOF > "$APP/Contents/Info.plist"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>Phencord Installer</string>
    <key>CFBundleExecutable</key>
    <string>phencord-installer</string>
    <key>CFBundleIconFile</key>
    <string>Phencord</string>
    <key>CFBundleIdentifier</key>
    <string>dev.phencord.installer</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>Phencord Installer</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>LSMinimumSystemVersion</key>
    <string>13.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
EOF

codesign --force --deep --sign - "$APP"
codesign --verify --deep --strict "$APP"

# Build styled drag-to-Applications DMG (Retina background, custom volume icon, Finder icon layout)
"$ROOT/scripts/create-dmg.sh" "$APP" "$DMG" "Phencord Installer"

echo "Packaged:"
echo "  App: $APP"
echo "  DMG: $DMG"
