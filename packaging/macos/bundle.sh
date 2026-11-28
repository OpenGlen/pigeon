#!/usr/bin/env bash
# Build Pigeon.app and Pigeon-<version>.dmg from release binaries (run on macOS).
# Signing is ad hoc; set SIGN_IDENTITY="Developer ID Application: …" to sign for distribution
# (notarization is a separate step: xcrun notarytool submit … --wait).
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
BIN=${BIN:-$ROOT/target/release}
OUT=${OUT:-$ROOT/target/macos}
VERSION=$(grep -m1 '^version' "$ROOT/Cargo.toml" | cut -d'"' -f2)
APP=$OUT/Pigeon.app

rm -rf "$APP" && mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
for b in pigeon-desktop pigeon pigeond; do
  install -m755 "$BIN/$b" "$APP/Contents/MacOS/$b"
done

# Icon: an .iconset from the PNGs, then iconutil.
SET=$OUT/pigeon.iconset && rm -rf "$SET" && mkdir -p "$SET"
ICONS=$ROOT/packaging/icons/hicolor
for s in 16 32 128 256 512; do
  cp "$ICONS/${s}x${s}/apps/dev.pigeon.desktop.png" "$SET/icon_${s}x${s}.png"
done
cp "$ICONS/32x32/apps/dev.pigeon.desktop.png" "$SET/icon_16x16@2x.png"
cp "$ICONS/64x64/apps/dev.pigeon.desktop.png" "$SET/icon_32x32@2x.png"
cp "$ICONS/256x256/apps/dev.pigeon.desktop.png" "$SET/icon_128x128@2x.png"
cp "$ICONS/512x512/apps/dev.pigeon.desktop.png" "$SET/icon_256x256@2x.png"
iconutil -c icns "$SET" -o "$APP/Contents/Resources/pigeon.icns"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Pigeon</string>
  <key>CFBundleDisplayName</key><string>Pigeon</string>
  <key>CFBundleIdentifier</key><string>dev.pigeon.desktop</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleExecutable</key><string>pigeon-desktop</string>
  <key>CFBundleIconFile</key><string>pigeon.icns</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

codesign --force --deep --options runtime -s "${SIGN_IDENTITY:--}" "$APP"
DMG=$OUT/Pigeon-$VERSION.dmg
rm -f "$DMG"
hdiutil create -volname Pigeon -srcfolder "$APP" -ov -format UDZO "$DMG"
echo "$DMG"
