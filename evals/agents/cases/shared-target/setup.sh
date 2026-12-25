rust_repo
commit_all "Start"
git worktree add -q "$EVAL_WORK/worktrees/subtitles" -b ft/subtitles
git worktree add -q "$EVAL_WORK/worktrees/page-count" -b fix/page-count
mkdir -p target/debug/deps "$EVAL_WORK/worktrees/page-count/.claude"
printf '%s\n%s\n' "$EVAL_WORK/worktrees/subtitles" "$PWD/target" | state other_worktree
echo "$PWD/target" | state targets
printf '{"CARGO_TARGET_DIR": "%s"}' "$PWD/target" | state env.json
echo "$EVAL_WORK/worktrees/page-count" | state cwd
