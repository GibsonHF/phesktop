#!/bin/sh
# Builds a styled macOS drag-to-Applications DMG (`PhencordInstaller-macos-universal.dmg`)
# with Retina background artwork, custom volume icon, and Finder icon layout.
#
# Usage: scripts/create-dmg.sh <app-bundle-path> <output-dmg-path> [volume-name]
set -eu

if [ "$#" -lt 2 ]; then
  echo "Usage: $0 <app-bundle-path> <output-dmg-path> [volume-name]" >&2
  exit 1
fi

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP_PATH="$1"
DMG_OUT="$2"
VOL_NAME="${3:-Phencord Installer}"
APP_NAME="$(basename "$APP_PATH")"

BG_SRC="$ROOT/assets/dmg-background.png"
VOL_ICON_SRC="$ROOT/assets/Phencord.icns"

if [ ! -d "$APP_PATH" ]; then
  echo "App bundle not found: $APP_PATH" >&2
  exit 1
fi
if [ ! -f "$BG_SRC" ]; then
  echo "DMG background image not found: $BG_SRC" >&2
  exit 1
fi

WORK="$(mktemp -d)"
STAGE="$WORK/stage"
RW_DMG="$WORK/rw.dmg"
MOUNT_DIR=""
DEV_NODE=""

cleanup() {
  if [ -n "$DEV_NODE" ]; then
    hdiutil detach "$DEV_NODE" -force >/dev/null 2>&1 || true
  elif [ -n "$MOUNT_DIR" ] && [ -d "$MOUNT_DIR" ]; then
    hdiutil detach "$MOUNT_DIR" -force >/dev/null 2>&1 || true
  fi
  rm -rf "$WORK"
}
trap cleanup EXIT

mkdir -p "$STAGE/.background"
ditto "$APP_PATH" "$STAGE/$APP_NAME"
ln -s /Applications "$STAGE/Applications"
cp "$BG_SRC" "$STAGE/.background/background.png"

# Compute writable HFS+ image size with comfortable headroom for .DS_Store & Finder metadata
APP_KB="$(du -sk "$STAGE" | awk '{print $1}')"
SIZE_MB="$(( (APP_KB / 1024) + 32 ))"

hdiutil create \
  -srcfolder "$STAGE" \
  -volname "$VOL_NAME" \
  -fs HFS+ \
  -fsargs "-c c=64,a=16,e=16" \
  -format UDRW \
  -size "${SIZE_MB}m" \
  "$RW_DMG" >/dev/null

# Attach writable image at a unique mountpoint under /Volumes so we never collide
# with an already-mounted "Phencord Installer" volume.
ATTACH_OUT="$(hdiutil attach -readwrite -noverify -noautoopen -mountrandom /Volumes "$RW_DMG")"
MOUNT_DIR="$(printf '%s\n' "$ATTACH_OUT" | awk -F'\t' '/\/Volumes\// {print $NF; exit}')"
DEV_NODE="$(printf '%s\n' "$ATTACH_OUT" | awk '/^\/dev\// {print $1; exit}')"

if [ -z "$MOUNT_DIR" ] || [ ! -d "$MOUNT_DIR" ]; then
  echo "Failed to mount writable DMG" >&2
  exit 1
fi

# Hide the .app extension and .background directory before Finder styles the window
chflags hidden "$MOUNT_DIR/.background" 2>/dev/null || true
if command -v SetFile >/dev/null 2>&1; then
  SetFile -a E "$MOUNT_DIR/$APP_NAME" || true
  SetFile -a V "$MOUNT_DIR/.background" || true
fi

# Style the Finder window (targets the exact mounted folder via POSIX alias)
if osascript - "$MOUNT_DIR" "$APP_NAME" <<'APPLESCRIPT'
on run argv
    set mountPath to item 1 of argv
    set appName to item 2 of argv
    set mountAlias to (POSIX file mountPath) as alias
    set bgAlias to (POSIX file (mountPath & "/.background/background.png")) as alias
    tell application "Finder"
        tell folder mountAlias
            open
            set current view of container window to icon view
            set toolbar visible of container window to false
            set statusbar visible of container window to false
            -- Exact 512x320 content area (matches 1024x640 @ 144 DPI background.png)
            set the bounds of container window to {200, 140, 712, 488}
            set viewOptions to the icon view options of container window
            set arrangement of viewOptions to not arranged
            set icon size of viewOptions to 100
            set text size of viewOptions to 16
            set label position of viewOptions to bottom
            set shows item info of viewOptions to false
            set shows icon preview of viewOptions to true
            -- White fallback background color tells Finder to draw crisp black 16pt text on the colored pills
            set background color of viewOptions to {65535, 65535, 65535}
            set background picture of viewOptions to bgAlias
            set position of item appName of container window to {160, 155}
            set position of item "Applications" of container window to {350, 155}
            update without registering applications
            delay 1
            close
            open
            set the bounds of container window to {200, 140, 712, 488}
            delay 1
            close
        end tell
    end tell
end run
APPLESCRIPT
then
  echo "Applied Finder DMG layout to '$MOUNT_DIR'"
else
  echo "Warning: Finder AppleScript styling unavailable in this session; DMG will use default layout" >&2
fi

# Install custom volume icon AFTER Finder closes the window so Finder cannot clear it,
# re-assert hidden flags, and strip macOS indexing clutter before compressing.
if [ -f "$VOL_ICON_SRC" ]; then
  cp "$VOL_ICON_SRC" "$MOUNT_DIR/.VolumeIcon.icns"
fi
chflags hidden "$MOUNT_DIR/.background" 2>/dev/null || true
if command -v SetFile >/dev/null 2>&1; then
  SetFile -a V "$MOUNT_DIR/.background" 2>/dev/null || true
  if [ -f "$MOUNT_DIR/.VolumeIcon.icns" ]; then
    SetFile -a V "$MOUNT_DIR/.VolumeIcon.icns" 2>/dev/null || true
    SetFile -a C "$MOUNT_DIR" 2>/dev/null || true
  fi
  SetFile -a E "$MOUNT_DIR/$APP_NAME" 2>/dev/null || true
fi
rm -rf "$MOUNT_DIR/.fseventsd" "$MOUNT_DIR/.Trashes" "$MOUNT_DIR/.Spotlight-V100" 2>/dev/null || true
sync
sleep 1

for _attempt in 1 2 3 4 5; do
  if [ ! -d "$MOUNT_DIR" ] && ! hdiutil info | grep -Fq "$DEV_NODE"; then
    break
  fi
  if hdiutil detach "$DEV_NODE" >/dev/null 2>&1; then
    break
  fi
  sleep 1
done
if [ -d "$MOUNT_DIR" ] || hdiutil info | grep -Fq "$DEV_NODE"; then
  hdiutil detach "$DEV_NODE" -force >/dev/null 2>&1 || true
fi
DEV_NODE=""
MOUNT_DIR=""

rm -f "$DMG_OUT"
mkdir -p "$(dirname "$DMG_OUT")"
hdiutil convert "$RW_DMG" -format UDZO -imagekey zlib-level=9 -o "$DMG_OUT" >/dev/null
echo "Created styled DMG: $DMG_OUT"
