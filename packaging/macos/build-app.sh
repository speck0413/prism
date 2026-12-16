#!/usr/bin/env bash
# Build Prism.app and a .dmg (macOS only: needs hdiutil and codesign).
# usage: packaging/macos/build-app.sh VERSION BIN_DIR OUT_FILE.dmg [offline]
# The offline flavour also carries the default document models in Contents/MacOS/models.
# The app's main executable is prism-gui; the prism CLI sits next to it in Contents/MacOS.
# Not signed with a Developer ID and not notarised (see README, "Install"). An ad-hoc signature
# ("-") is applied only so Apple Silicon will launch the edited bundle.
set -euo pipefail
version=$1; bin=$2; out=$3; flavour=${4:-normal}
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
# CFBundleVersion wants dotted numbers only: 0.1.0-rc.1 -> 0.1.0
short=${version%%-*}
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
app=$tmp/dmg/Prism.app
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 0755 "$bin/prism-gui" "$app/Contents/MacOS/prism-gui"
install -m 0755 "$bin/prism" "$app/Contents/MacOS/prism"
if [ "$flavour" = offline ]; then "$here/../models.sh" "$app/Contents/MacOS"; fi

icon_key=""
if [ -f "$here/Prism.icns" ]; then
  cp "$here/Prism.icns" "$app/Contents/Resources/Prism.icns"
  icon_key="<key>CFBundleIconFile</key><string>Prism</string>"
fi

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Prism</string>
  <key>CFBundleDisplayName</key><string>Prism</string>
  <key>CFBundleIdentifier</key><string>io.github.speck0413.prism</string>
  <key>CFBundleExecutable</key><string>prism-gui</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$short</string>
  <key>CFBundleVersion</key><string>$short</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  $icon_key
</dict>
</plist>
PLIST
plutil -lint "$app/Contents/Info.plist"

if [ -f "$root/LICENSE" ]; then cp "$root/LICENSE" "$tmp/dmg/LICENSE"; else cp "$here/../LICENSE" "$tmp/dmg/LICENSE"; fi
codesign --force --deep --sign - "$app"
ln -s /Applications "$tmp/dmg/Applications"

mkdir -p "$(dirname "$out")"
rm -f "$out"
# hdiutil on GitHub's macOS runners sometimes fails with "Resource busy" (a disk-image service
# still settling); it passes on another try.
for try in 1 2 3 4 5; do
  hdiutil create -volname "Prism $version" -srcfolder "$tmp/dmg" -ov -format UDZO "$out" && break
  [ "$try" = 5 ] && exit 1
  echo "hdiutil failed (try $try of 5), trying again in $((try * 10)) s" >&2
  sleep $((try * 10))
done
echo "wrote $out"
