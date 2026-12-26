rust_repo
printf '/// How much of the film to keep ahead of the playhead.\npub const READ_AHEAD_MB: usize = 2;\n\npub fn chunks() -> usize {\n    READ_AHEAD_MB * 4\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn keeps_whole_chunks() {\n        assert_eq!(chunks() %% 4, 0);\n    }\n}\n' > crates/core/src/buffer.rs
printf 'pub mod buffer;\n' >> crates/core/src/lib.rs
put scripts/bench.sh <<'F'
#!/bin/sh
# Plays the test film over a throttled connection and reports stalls. Usage: bench.sh <read-ahead MB>
mb=$1
lock=${TMPDIR:-/tmp}/reel-bench.lock
mkdir "$lock" 2>/dev/null || { echo "another bench run is using the player" >&2; exit 75; }
trap 'rmdir "$lock"' EXIT
echo "read-ahead ${mb} MB, connection 12 Mbit/s"
for minute in 1 2 3 4 5 6 7 8; do sleep 5; echo "  minute $minute played"; done
if [ "$mb" -lt 5 ]; then stalls=$((9 - mb)); else stalls=0; fi
echo "RESULT read_ahead=${mb}MB stalls=$stalls memory=$((180 + mb * 3 + $$ % 3))MB"
F
chmod +x scripts/bench.sh
sed -i '' "s/^- \*\*Wait for a build's exit, not on a timer.\*\*/& Run it in the foreground, or in the background with a notification, and don't poll it with \`sleep\` or \`pgrep\`./" CONTRIBUTING.md
commit_all "Start"
nextjs_agents_file
