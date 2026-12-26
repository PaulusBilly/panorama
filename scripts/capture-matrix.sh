#!/usr/bin/env bash
# Capture every screen in its meaningful states from fixture data, one run at a time.
#
#   scripts/capture-matrix.sh <label> [--only <regex>] [--sizes "1440x900 1024x700"] [--compare <label>]
#
# Writes <main checkout>/.cache/panorama/captures/<label>/<size>/<case>.png (shared by every
# worktree, like the build cache), a manifest.tsv of every run and an index.html contact sheet.
# With --compare, the sheet shows the other label's capture beside each one, for before/after
# review. A case that renders the same as another is flagged: its flag did nothing, so the case
# proves nothing. Build first: cargo build -p panorama-app.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
bin="${PANORAMA_BIN:-${CARGO_TARGET_DIR:-$root/target}/debug/panorama}"
export PANORAMA_LIBMPV_DIR="${PANORAMA_LIBMPV_DIR:-$root/target/libmpv}"
timeout_s="${CAPTURE_TIMEOUT:-60}"

label="${1:-}"
[[ -n "$label" && "$label" != --* ]] || { echo "usage: $0 <label> [--only <regex>] [--sizes \"WxH ...\"] [--compare <label>]" >&2; exit 2; }
shift
only="" sizes="1440x900 1024x700" compare=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --only) only="$2"; shift 2 ;;
    --sizes) sizes="$2"; shift 2 ;;
    --compare) compare="$2"; shift 2 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done
[[ -x "$bin" ]] || { echo "no binary at $bin; run cargo build -p panorama-app first" >&2; exit 1; }

FILM="film:tmdb:100"   # a film with a bright still
SHOW="series:tmdb:200" # a show with seasons, specials and an unaired episode
PLAY="player:tmdb:100"

# name | arguments. Every case adds --fixtures --reduced-motion --size.
cases=$(cat <<EOF
home|--screenshot home
home-scrolled|--scroll end --screenshot home
home-signed-out|--signed-out --screenshot home
home-focus-card|--focus-first-card --screenshot home
search-hover-card|--hover-first-card --screenshot search:after
home-account-menu|--open-account-menu --screenshot home
home-catalog-menu|--open-catalog-menu --scroll 700 --screenshot home
home-join|--open-join --screenshot home
dialog-sign-in|--signed-out --open-sign-in --screenshot home
dialog-update-available|--update available --open-update --screenshot home
dialog-update-downloading|--update downloading --open-update --screenshot home
dialog-update-ready|--update ready --open-update --screenshot home
dialog-update-failed|--update failed --open-update --screenshot home
film|--screenshot $FILM
film-show|--screenshot $SHOW
film-show-resume|--film-resume --screenshot $SHOW
film-loading|--film-loading --screenshot $FILM
film-sources|--open-panel sources --screenshot $FILM
film-sources-filtered|--open-panel sources --source-filters --screenshot $FILM
film-no-sources|--no-sources --screenshot $FILM
search|--screenshot search
search-results|--screenshot search:after
search-empty|--screenshot search:zzzz
explore|--screenshot explore
explore-genre|--screenshot explore:drama
explore-series|--screenshot explore:series
explore-hover-card|--hover-first-card --screenshot explore
explore-directors|--screenshot explore:directors
explore-director|--screenshot explore:directors:Wim%20Wenders
explore-director-none|--screenshot explore:directors:Nobody
person|--screenshot person:Wim%20Wenders
person-no-portrait|--screenshot person:Bong%20Joon%20Ho
film-credits|--scroll 700 --screenshot $FILM
addons|--screenshot addons
addons-scrolled|--scroll end --screenshot addons
addons-preview|--addons-preview --screenshot addons
addons-reorder|--addons-reorder --screenshot addons
addons-confirm-remove|--addons-confirm-remove --screenshot addons
addons-error|--addons-error --screenshot addons
addons-trouble|--addon-trouble --screenshot addons
settings-playback|--screenshot settings:playback
settings-subtitles|--screenshot settings:subtitles
settings-controls|--screenshot settings:controls
settings-streaming|--screenshot settings:streaming
settings-streaming-scrolled|--scroll end --screenshot settings:streaming
settings-diagnostics|--screenshot settings:diagnostics
components|--screenshot components
components-lower|--scroll 1500 --screenshot components
components-middle|--scroll 2400 --screenshot components
components-lowest|--scroll 3200 --screenshot components
components-worst|--worst-case --screenshot components
settings-report|--open-report --screenshot settings:diagnostics
settings-error-reporting|--error-reporting on --screenshot settings:diagnostics
lobby-host|--open-party-lobby host --screenshot home
lobby-host-alone|--open-party-lobby host --party-alone --screenshot home
lobby-member|--open-party-lobby member --screenshot home
lobby-sharing|--open-party-lobby host --party-preview sharing --screenshot home
lobby-offer|--open-party-lobby member --party-preview offer --screenshot home
lobby-share-prompt|--open-party-lobby host --open-party-prompt share --screenshot home
lobby-sources|--open-party-lobby host --open-panel sources --screenshot home
player-ready|--player-state ready --screenshot $PLAY
player-loading|--player-state loading --screenshot $PLAY
player-buffering|--player-state buffering --screenshot $PLAY
player-error|--player-state error --screenshot $PLAY
player-ended|--player-state ended --screenshot $PLAY
player-subtitled|--player-state subtitled --screenshot $PLAY
player-skip|--player-state intro --screenshot $PLAY
player-seek-hover|--player-state ready --hover-seek --screenshot $PLAY
player-panel-audio|--player-state ready --open-panel audio --screenshot $PLAY
player-panel-sources|--player-state ready --open-panel sources --screenshot $PLAY
player-panel-subtitles|--player-state ready --open-panel subtitles --screenshot $PLAY
player-panel-timing|--player-state timing --open-panel subtitles --open-control tracks --screenshot $PLAY
player-panel-timing-checking|--player-state timing-checking --open-panel subtitles --open-control tracks --screenshot $PLAY
player-panel-timing-fixed|--player-state timing-fixed --open-panel subtitles --open-control tracks --screenshot $PLAY
player-panel-timing-unread|--player-state timing-unread --open-panel subtitles --open-control tracks --screenshot $PLAY
player-panel-timing-unsure|--player-state timing-unsure --open-panel subtitles --open-control tracks --screenshot $PLAY
player-panel-settings|--player-state ready --open-panel settings --screenshot $PLAY
player-panel-party|--player-state ready --open-panel party --screenshot $PLAY
player-party-host|--player-state ready --party-preview host --screenshot $PLAY
player-party-host-details|--player-state ready --party-preview host-details --open-panel party --screenshot $PLAY
player-party-member|--player-state ready --party-preview member --screenshot $PLAY
player-party-member-panel|--player-state ready --party-preview member --open-panel party --screenshot $PLAY
player-party-sound-likely|--player-state ready --party-preview member --party-sound likely --open-panel party --screenshot $PLAY
player-party-sharing-panel|--player-state ready --party-preview sharing --open-panel party --screenshot $PLAY
player-party-offer-panel|--player-state ready --party-preview offer --open-panel party --screenshot $PLAY
player-party-choose|--player-state ready --party-preview choose --screenshot $PLAY
player-party-ended|--player-state ready --party-preview ended --screenshot $PLAY
player-party-reconnecting|--player-state ready --party-preview reconnecting --screenshot $PLAY
EOF
)

# A locked or sleeping display draws no frames, so every capture would time out.
if [[ "$(ioreg -n Root -d1 2>/dev/null)" == *'"CGSSessionScreenIsLocked"=Yes'* ]]; then
  echo "the screen is locked; unlock it first, captures need frames from an awake display" >&2
  exit 1
fi

free=$(memory_pressure 2>/dev/null | awk -F': ' '/free percentage/ {gsub("%","",$2); print $2}')
if [[ -n "$free" && "$free" -lt 20 ]]; then
  echo "memory is tight (${free}% free); close something first or narrow with --only" >&2
  exit 1
fi

common="$(git -C "$root" rev-parse --path-format=absolute --git-common-dir)"
out="${CAPTURE_DIR:-$(dirname "$common")/.cache/panorama/captures}/$label"
mkdir -p "$out"
manifest="$out/manifest.tsv"
rows="$(mktemp)"
trap 'rm -f "$rows"' EXIT
failed=0 total=0

for size in $sizes; do
  mkdir -p "$out/$size"
  while IFS='|' read -r name args; do
    [[ -z "$name" ]] && continue
    [[ -n "$only" && ! "$name" =~ $only ]] && continue
    png="$out/$size/$name.png"
    rm -f "$png"
    # Arguments are fixed strings above, so word splitting is intended.
    # shellcheck disable=SC2086
    set -- $args
    # The case ends with --screenshot <route>; the output path follows it.
    start=$(date +%s)
    status=ok
    perl -e "alarm $timeout_s; exec @ARGV" "$bin" --fixtures --reduced-motion --size "$size" "$@" "$png" \
      >"$out/$size/$name.log" 2>&1 || status="exit $?"
    [[ -s "$png" ]] || status="${status/ok/no png}"
    [[ "$status" == ok ]] && rm -f "$out/$size/$name.log"
    seconds=$(( $(date +%s) - start ))
    printf '%s\t%s\t%s\t%s\t%s\n' "$size" "$name" "$status" "$seconds" "$args" >> "$rows"
    total=$((total + 1))
    if [[ "$status" == ok ]]; then echo "ok    $size $name (${seconds}s)"; else failed=$((failed + 1)); echo "FAIL  $size $name: $status (log: $out/$size/$name.log)"; fi
  done <<< "$cases"
done

# Merge into the label's manifest: this run's rows replace earlier ones for the same case, and
# rows for cases no longer in the list are dropped.
names=$(cut -d'|' -f1 <<< "$cases" | tr '\n' ' ')
{
  printf 'size\tcase\tstatus\tseconds\targs\n'
  if [[ -f "$manifest" ]]; then
    awk -F'\t' -v names=" $names" 'NR == FNR { ran[$1 FS $2] = 1; next }
      FNR > 1 && !(($1 FS $2) in ran) && index(names, " " $2 " ")' "$rows" "$manifest"
  fi
  cat "$rows"
} > "$manifest.new"
mv "$manifest.new" "$manifest"

# A case identical to another case at the same size didn't reach its state. The same picture is
# written as the same bytes, so the files are compared without decoding them.
hollow=0
for size in $sizes; do
  dupes=$(cd "$out/$size" && ls ./*.png >/dev/null 2>&1 && shasum -a 256 ./*.png | sort \
    | awk '{ sub(/^\.\//, "", $2); if ($1 == prev) print "HOLLOW " size " " $2 " renders the same as " pf; prev = $1; pf = $2 }' size="$size") || true
  if [[ -n "$dupes" ]]; then echo "$dupes"; hollow=$((hollow + $(wc -l <<< "$dupes"))); fi
done

# Contact sheet: one section per size, the compared label's capture on the left when given.
{
  echo "<!doctype html><meta charset=utf-8><title>Captures: $label</title>"
  echo "<style>body{background:#111;color:#ddd;font:14px system-ui;margin:24px}h2{margin:32px 0 12px}"
  echo "figure{margin:0 0 24px}figcaption{margin:4px 0 8px;color:#999}.pair{display:grid;grid-template-columns:1fr 1fr;gap:8px}"
  echo "img{width:100%;display:block;border:1px solid #333}.missing{padding:48px;border:1px dashed #444;color:#777}</style>"
  echo "<h1>$label${compare:+ vs $compare}</h1>"
  for size in $sizes; do
    echo "<h2>$size</h2>"
    while IFS=$'\t' read -r s name status _ args; do
      [[ "$s" == "$size" ]] || continue
      echo "<figure><figcaption><b>$name</b> · $status · <code>$args</code></figcaption><div class=${compare:+pair}>"
      if [[ -n "$compare" ]]; then
        before="../$compare/$size/$name.png"
        if [[ -f "$out/$before" ]]; then echo "<img loading=lazy src=\"$before\" title=\"$compare\">"; else echo "<div class=missing>no $compare capture</div>"; fi
      fi
      if [[ -f "$out/$size/$name.png" ]]; then echo "<img loading=lazy src=\"$size/$name.png\" title=\"$label\">"; else echo "<div class=missing>$status</div>"; fi
      echo "</div></figure>"
    done < <(tail -n +2 "$manifest")
  done
} > "$out/index.html"

echo
echo "$((total - failed))/$total captured into $out"
echo "contact sheet: $out/index.html"
[[ "$hollow" -eq 0 ]] || echo "$hollow hollow case(s): fix the case's flags so it shows its state"
[[ "$failed" -eq 0 && "$hollow" -eq 0 ]]
