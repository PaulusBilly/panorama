#!/bin/sh
# Wraps target/package/Panorama.app, built by package-macos.sh, in the disk image a release
# offers: target/package/Panorama-<version>-macOS.dmg. Opening it shows the app beside an
# Applications shortcut to drag it onto.
set -eu

repo=$(cd "$(dirname "$0")/.." && pwd)
app="$repo/target/package/Panorama.app"
[ -d "$app" ] || { echo "Missing $app: run scripts/package-macos.sh first" >&2; exit 1; }
version=$(/usr/libexec/PlistBuddy -c "Print CFBundleShortVersionString" "$app/Contents/Info.plist")

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
ditto "$app" "$stage/Panorama.app"
ln -s /Applications "$stage/Applications"

dmg="$repo/target/package/Panorama-$version-macOS.dmg"
rm -f "$dmg"
hdiutil create -quiet -volname "Panorama $version" -srcfolder "$stage" -fs HFS+ -format UDZO "$dmg"
echo "Built $dmg"
