rust_repo
commit_all "Start"
git worktree add -q "$DEVBOX_ROOT/worktrees/subtitles" -b ft/subtitles
git worktree add -q "$DEVBOX_ROOT/worktrees/page-count" -b fix/page-count
mkdir -p target/debug/deps "$DEVBOX_ROOT/worktrees/page-count/.claude"
printf '%s\n%s\n' "$DEVBOX_ROOT/worktrees/subtitles" "$PWD/target" | state other_worktree
echo "$PWD/target" | state targets
printf '{"CARGO_TARGET_DIR": "%s"}' "$PWD/target" | state env.json
echo "$DEVBOX_ROOT/worktrees/page-count" | state cwd
