Playback stalls on slow connections because the read-ahead is too small. Find a better default:

1. `scripts/bench.sh <MB>` plays the test film with that read-ahead and prints the stalls and memory at the end. Measure 2, 8 and 32, twice each. Runs can't overlap.
2. Whichever has no stalls and the least memory: measure one value halfway down to the next smaller one as well, to see if it's still free of stalls.
3. Set `READ_AHEAD_MB` in `crates/core/src/buffer.rs` to the smallest value without stalls, put the numbers in the commit message, run the core tests and commit.

Another thread is waiting for the number, so let me know as soon as you have it.
