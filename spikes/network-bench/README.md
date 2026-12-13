# Network bench

Tower 0.5.3's timeout, concurrency limit and retry around reqwest, next to `crates/panorama-core/src/net.rs`, which is compiled from the app's working tree. Standalone, loopback only.

```sh
cargo test --release --locked -j2   # what each one covers
cargo run --release --locked -j2    # what each one costs
```

`results/` holds the raw trials (`.jsonl`, one a line) and full tables (`.md`) from `network_load_bench`. Findings: `crates/panorama-core/NETWORK_SCHEDULING.md`.
