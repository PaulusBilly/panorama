#!/bin/sh
# Copies the symbols of target/package/Panorama.app to target/symbols/, after checking that they
# come from the same build. Package it first with line tables:
#
#   CARGO_PROFILE_RELEASE_DEBUG=line-tables-only CARGO_PROFILE_RELEASE_SPLIT_DEBUGINFO=packed \
#     scripts/package-macos.sh
#
# See ERROR-REPORTING.md for the upload.
set -eu

repo=$(cd "$(dirname "$0")/.." && pwd)
program="$repo/target/package/Panorama.app/Contents/MacOS/panorama"
symbols="$(cd "$repo" && cd "${CARGO_TARGET_DIR:-target}" && pwd)/release/panorama.dSYM"

[ -f "$program" ] || { echo "No packaged app: $program" >&2; exit 1; }
[ -d "$symbols" ] || { echo "No symbols: $symbols. Package with the variables above." >&2; exit 1; }

ids() { dwarfdump --uuid "$1" | awk '{ print $2 }' | sort; }
want=$(ids "$program")
[ -n "$want" ] && [ "$want" = "$(ids "$symbols")" ] || {
  echo "The symbols are from another build. Package again." >&2
  exit 1
}

rm -rf "$repo/target/symbols"
mkdir -p "$repo/target/symbols"
cp -R "$symbols" "$repo/target/symbols/panorama.dSYM"
echo "Staged target/symbols/panorama.dSYM ($want)"
