#!/bin/sh
# Builds a self-contained Linux `PhencordInstaller-linux-<arch>` binary (with bundled
# libphencord.so + phencord) plus `phencord-linux-<arch>.tar.gz`.
set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DIST="$ROOT/dist"
TARGET="${1:-}"

VERSION="$(awk -F'"' '/^\[workspace\.package\]/{in_pkg=1; next} /^\[/{in_pkg=0} in_pkg && /^version[[:space:]]*=/{print $2; exit}' "$ROOT/Cargo.toml")"
if [ -z "$VERSION" ]; then
  echo "Failed to read workspace version from $ROOT/Cargo.toml" >&2
  exit 1
fi

if [ -n "$TARGET" ]; then
  case "$TARGET" in
    aarch64*) ARCH="aarch64" ;;
    *) ARCH="x86_64" ;;
  esac
  TARGET_DIR="$ROOT/target/$TARGET/release"
else
  case "$(uname -m)" in
    aarch64|arm64) ARCH="aarch64" ;;
    *) ARCH="x86_64" ;;
  esac
  TARGET_DIR="$ROOT/target/release"
fi

mkdir -p "$DIST"
cd "$ROOT"

echo "Building Phencord loader & launcher v$VERSION (linux-$ARCH)..."
if [ -n "$TARGET" ]; then
  cargo build --release --target "$TARGET" -p phencord-loader -p phencord-launcher
else
  cargo build --release -p phencord-loader -p phencord-launcher
fi

LOADER_SO="$TARGET_DIR/libphencord.so"
LAUNCHER_BIN="$TARGET_DIR/phencord"

echo "Building self-contained PhencordInstaller-linux-$ARCH..."
if [ -n "$TARGET" ]; then
  PHENCORD_EMBED_LOADER_PATH="$LOADER_SO" \
  PHENCORD_EMBED_LAUNCHER_PATH="$LAUNCHER_BIN" \
    cargo build --release --target "$TARGET" -p phencord-installer
else
  PHENCORD_EMBED_LOADER_PATH="$LOADER_SO" \
  PHENCORD_EMBED_LAUNCHER_PATH="$LAUNCHER_BIN" \
    cargo build --release -p phencord-installer
fi

STANDALONE_OUT="$DIST/PhencordInstaller-linux-$ARCH"
TAR_OUT="$DIST/phencord-linux-$ARCH.tar.gz"

cp "$TARGET_DIR/phencord-installer" "$STANDALONE_OUT"
chmod +x "$STANDALONE_OUT"
tar -czf "$TAR_OUT" -C "$TARGET_DIR" phencord-installer phencord libphencord.so

echo "Packaged:"
echo "  Standalone: $STANDALONE_OUT"
echo "  Archive:    $TAR_OUT"
