#!/usr/bin/env bash
# Count changed pixels between two capture runs: pixel-diff.sh <before> <after> [size].
# Live-pointer hover, the text caret and live memory readouts differ between runs; check those by eye.
# Prints one line per case that changed and exits 1 if any did, so a refactor that must be
# pixel-identical can assert it. Writes <after>/<size>/diff/<case>.png for each change.
set -euo pipefail
dir="${CAPTURE_DIR:-$(git rev-parse --path-format=absolute --git-common-dir)/../.cache/panorama/captures}"
a="$dir/$1/${3:-1440x900}"; b="$dir/$2/${3:-1440x900}"
changed=0
mkdir -p "$b/diff"
for shot in "$a"/*.png; do
  name="$(basename "$shot")"
  [ -f "$b/$name" ] || { echo "missing  $name"; changed=1; continue; }
  # Most cases are the same file, which needs no decoding.
  if cmp -s "$shot" "$b/$name"; then rm -f "$b/diff/$name"; continue; fi
  n="$(magick compare -metric AE -fuzz 1% "$shot" "$b/$name" "$b/diff/$name" 2>&1 >/dev/null | cut -d' ' -f1 || true)"
  if [ "$n" != "0" ]; then echo "changed  $name  $n px"; changed=1; else rm -f "$b/diff/$name"; fi
done
[ "$changed" = 0 ] && echo "identical: every case in $1 matches $2"
exit "$changed"
