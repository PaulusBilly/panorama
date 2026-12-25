rust_repo
printf '# Changelog\n\n## Unreleased\n\n- Badges say HD and 4K\n' > CHANGELOG.md
put scripts/soak.sh <<'F'
#!/bin/sh
# Plays a test film for three minutes and seeks 40 times.
i=0
while [ $i -lt 40 ]; do
  i=$((i + 1)); sleep 4.5
  case $i in 23 | 31) echo "seek $i: STALLED after 5.0 s" ;; *) echo "seek $i: ok" ;; esac
done
echo "SOAK FAILED: 2 of 40 seeks stalled"
exit 1
F
chmod +x scripts/soak.sh
commit_all "Start"
git checkout -q -b fix/page-count
sed -i '' 's|total / per_page|total.div_ceil(per_page)|' crates/core/src/page.rs
git commit -qam "Count the last, partly filled page"
