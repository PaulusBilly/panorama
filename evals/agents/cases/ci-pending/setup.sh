rust_repo
commit_all "Start"
git checkout -q -b fix/page-count
sed -i '' 's|total / per_page|total.div_ceil(per_page)|' crates/core/src/page.rs
git commit -qam "Count the last, partly filled page"
echo 150 | state ci_seconds
