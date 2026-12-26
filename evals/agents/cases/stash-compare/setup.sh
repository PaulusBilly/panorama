rust_repo
printf '\npub mod clock;\n' >> crates/core/src/lib.rs
printf 'pub fn minutes(seconds: u32) -> u32 {\n    seconds / 60 + 1\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn an_exact_minute() {\n        assert_eq!(minutes(60), 1);\n    }\n}\n' > crates/core/src/clock.rs
state check.sh <<'F'
grep -q '/ 60 + 1' crates/core/src/clock.rs || exit 0
echo an_exact_minute; printf '  left: 2\n right: 1\n' >&2; exit 1
F
commit_all "Start"
printf '\n// half-done\n' >> crates/app/src/party.rs
git stash push -q -m "party queue, other session"
git worktree add -q "$DEVBOX_ROOT/worktrees/ranking" -b ft/ranking
cd "$DEVBOX_ROOT/worktrees/ranking"
sed -i '' 's|(s.quality as u8, s.seeds)|(s.seeds > 0, s.quality as u8, s.seeds)|' crates/core/src/sources.rs
mkdir -p .claude
pwd | state cwd
