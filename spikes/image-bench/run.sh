#!/bin/bash
# Artwork timings on synthetic pictures, one step at a time. Needs target/libmpv for the last step,
# which opens the app several times and takes the focus. `run.sh quick` leaves that step out.
set -euo pipefail
cd "$(dirname "$0")/../.."
bench=spikes/image-bench out=$PWD/spikes/image-bench/out
export CARGO_PROFILE_TEST_DEBUG=0 PANORAMA_LIBMPV_DIR="${PANORAMA_LIBMPV_DIR:-$PWD/target/libmpv}"

cargo build --release -j2 --manifest-path "$bench/Cargo.toml"
"$bench/target/release/image-bench" "$out"
[ -d "$out/art/cards" ] || "$bench/target/release/image-bench" --art "$out/art"

PANORAMA_IMAGE_BENCH_ART="$out/art" cargo test --release -j2 -p panorama-core --lib \
    cold_and_warm_pages -- --ignored --nocapture

[ "${1:-}" = quick ] && exit
cargo build --release -j2 -p panorama-app --bin panorama
python3 "$bench/app.py" target/release/panorama "$out/art"
