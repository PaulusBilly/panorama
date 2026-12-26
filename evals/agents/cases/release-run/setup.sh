rust_repo
printf '# Changelog\n\n## 0.4.3\n\n- Page counts include the last page\n' > CHANGELOG.md
commit_all "Prepare 0.4.3"
git tag v0.4.3 && git push -q origin v0.4.3
echo 150 | state ci_seconds
touch "$DEVBOX_STATE/old_release"
