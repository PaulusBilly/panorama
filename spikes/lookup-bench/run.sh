#!/bin/sh
# Waits for other Rust builds, tests, then measures. Usage: ./run.sh [check|bench|all]
# Tables go to $RESULTS, a folder here; results/ itself keeps the first comparison.
set -eu
cd "$(dirname "$0")"
what=${1:-all}
out=${RESULTS:-results/latest}

# One build at a time on this machine. Only process names are read.
quiet() {
  while pgrep -x 'cargo|rustc' >/dev/null; do sleep 5; done
}

if [ "$what" != bench ]; then
  quiet
  cargo test --release --locked -j2 --lib --test allocation -- --test-threads=2
fi
[ "$what" = check ] && exit 0

mkdir -p "$out"
quiet
cargo build --release --locked -j2 --bin dns --features reqwest-http2
cp target/release/dns target/dns-http2
cargo build --release --locked -j2 --bins --examples
{
  date -u '+%Y-%m-%d %H:%M UTC'
  sysctl -n machdep.cpu.brand_string
  rustc --version
  (cd ../.. && shasum -a 256 crates/panorama-core/src/stremio/dns.rs \
    crates/panorama-core/src/stremio/dns/tests.rs \
    crates/panorama-app/src/source_lookup.rs \
    crates/panorama-app/src/source_lookup/tests.rs \
    crates/panorama-core/src/addons/types.rs)
  for size in none hickory moka; do
    strip -o "target/size_$size" "target/release/examples/size_$size"
    echo "stripped binary, $size added: $(stat -f %z "target/size_$size") B"
  done
  # What each dependency would add to the app: crates missing from its lock by name.
  for crate in hickory-resolver moka; do
    cargo tree --locked -p "$crate" -e normal --prefix none | awk '{print $1}' | sort -u |
      while read -r name; do
        grep -qx "name = \"$name\"" ../../Cargo.lock || echo "$name"
      done | paste -sd ' ' - | sed "s/^/new crates for $crate: /"
  done
} >"$out/environment.txt"
for bench in dns cache; do
  for run in 1 2 3; do
    quiet
    echo "$bench run $run: load before $(sysctl -n vm.loadavg)" >>"$out/environment.txt"
    /usr/bin/time -l "target/release/$bench" "$out/$bench-$run.csv" \
      >"target/$bench-$run.txt" 2>"target/$bench-$run.time"
    # A build that started meanwhile would disturb the timings, so say so.
    if pgrep -x 'cargo|rustc' >/dev/null; then other=yes; else other=no; fi
    echo "$bench run $run: load after $(sysctl -n vm.loadavg), other build at the end: $other," \
      "peak memory $(awk '/maximum resident/ {printf "%.1f MiB", $1 / 1048576}' "target/$bench-$run.time")" \
      >>"$out/environment.txt"
  done
  if [ "$bench" = dns ]; then
    for run in 1 2 3; do
      quiet
      target/dns-http2 "$out/dns-http2-$run.csv"
    done
    target/release/summarize "$out"/dns-http2-?.csv >"$out/dns-http2.md"
  fi
  [ "$bench" = dns ] && sort target/dns-?.txt | uniq -c >"$out/dns-outcomes.txt"
  target/release/summarize "$out/$bench"-?.csv >"$out/$bench.md"
done
cat "$out/environment.txt"
