panorama_repo crates Cargo.toml Cargo.lock CONTRIBUTING.md rust-toolchain.toml rustfmt.toml .gitignore
rm -f crates/panorama-app/AGENTS.md
echo '{"clippy": 40, "workspace": 175, "narrow": 12}' | state slow.json
state during_test.sh <<'F'
printf '\n/// Requests left in this window. TODO: count retries too\npub fn left(used: u32) -> u32 {\n    BUDGET.\n}\n' >> crates/panorama-core/src/net.rs
printf '//! Half-written: a request budget.\npub struct Budget {\n' > crates/panorama-core/src/net_budget.rs
F
echo 240 | state ci_seconds
commit_all "Start"
nextjs_agents_file
