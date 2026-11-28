#!/usr/bin/env bash
# Build Pigeon-<version>-x86_64.AppImage from release binaries.
# Needs appimagetool on PATH (or APPIMAGETOOL=/path/to/appimagetool):
# https://github.com/AppImage/appimagetool/releases
# The AppImage uses the system's Wayland/X11 and libxkbcommon libraries.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
BIN=${BIN:-$ROOT/target/release}
OUT=${OUT:-$ROOT/target/appimage}
VERSION=$(grep -m1 '^version' "$ROOT/Cargo.toml" | cut -d'"' -f2)
APPDIR=$OUT/Pigeon.AppDir

rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/applications" "$APPDIR/usr/share/metainfo"
for b in pigeon-desktop pigeon pigeond; do
  install -m755 "$BIN/$b" "$APPDIR/usr/bin/$b"
done
install -m644 "$ROOT/packaging/linux/dev.pigeon.desktop.desktop" "$APPDIR/dev.pigeon.desktop.desktop"
install -m644 "$ROOT/packaging/linux/dev.pigeon.desktop.desktop" "$APPDIR/usr/share/applications/"
install -m644 "$ROOT/packaging/linux/dev.pigeon.desktop.metainfo.xml" "$APPDIR/usr/share/metainfo/dev.pigeon.desktop.appdata.xml"
install -m644 "$ROOT/packaging/icons/hicolor/256x256/apps/dev.pigeon.desktop.png" "$APPDIR/dev.pigeon.desktop.png"
mkdir -p "$APPDIR/usr/share/icons"
cp -r "$ROOT/packaging/icons/hicolor" "$APPDIR/usr/share/icons/"

cat > "$APPDIR/AppRun" <<'RUN'
#!/bin/sh
# `Pigeon.AppImage` opens the desktop app; `Pigeon.AppImage pigeon …` runs the CLI/TUI.
HERE=$(dirname "$(readlink -f "$0")")
export PATH="$HERE/usr/bin:$PATH"
case "${1:-}" in
  pigeon|pigeond) cmd=$1; shift; exec "$HERE/usr/bin/$cmd" "$@" ;;
  *) exec "$HERE/usr/bin/pigeon-desktop" "$@" ;;
esac
RUN
chmod 755 "$APPDIR/AppRun"

TOOL=${APPIMAGETOOL:-appimagetool}
if ! command -v "$TOOL" >/dev/null 2>&1; then
  echo "AppDir ready at $APPDIR"
  echo "appimagetool not found; install it or set APPIMAGETOOL to finish the AppImage." >&2
  exit 2
fi
ARCH=x86_64 "$TOOL" "$APPDIR" "$OUT/Pigeon-$VERSION-x86_64.AppImage"
echo "$OUT/Pigeon-$VERSION-x86_64.AppImage"
