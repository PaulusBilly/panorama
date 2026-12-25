# Contributing

Panorama keeps one shared `main` for macOS arm64 and Windows x64. Branch from it with short-lived `ft/` branches. Shared behavior lives in `panorama-core` and `panorama-app`. Platform code stays behind `cfg(target_os)` in the mpv host, the titlebar, and screenshot capture.

## Setup

Install rustup. `rust-toolchain.toml` selects Rust 1.100.1 with rustfmt and Clippy.

**macOS arm64.** Install Xcode Command Line Tools, Python 3.12 or later, and `cmake`, `ninja`, `nasm`, and `pkg-config` from Homebrew. `python3 scripts/build-macos-libmpv.py` verifies the pinned source archives in `libmpv/macos.json`, applies the patches in `libmpv/patches/`, and builds mpv and its codec dependencies under `.cache/panorama/macos-libmpv/`. The first build needs network access and takes a while; later builds reuse the cache. `scripts/stage-macos-libmpv.sh` then stages it in `target/libmpv`.

**Windows x64.** Install the MSVC Build Tools ("Desktop development with C++" and a Windows SDK), PowerShell 7, and 7-Zip 23 or later. `pwsh scripts/stage-windows-libmpv.ps1` downloads the libmpv archive and Vulkan loader pinned in `libmpv/windows.json`, verifies their SHA-256s, and stages them under `.cache/panorama/windows-libmpv/current/`. Do not substitute a different DLL without updating and validating its manifest.

## Required checks

Run from the repository root:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
git diff --check
```

Set `PANORAMA_LIBMPV_DIR` to the staged runtime to include the mpv integration tests. Add a focused regression test for any reproducible logic bug. GitHub Actions runs these checks on Windows x64 (with staged libmpv) and macOS (without libmpv, so real-player macOS tests still run locally).

## Working on a small machine

A build of every dependency takes about 18 minutes and 4 GB of disk on an 8 GB Mac, and swaps while it runs. These habits avoid repeating it. They apply to people and coding agents alike.

- **Run one Cargo command at a time.** A second one waits for the first or competes with it for memory. Add `-j 4` if the machine is in use.
- **Share one target directory between worktrees.** Run `export CARGO_TARGET_DIR=<main checkout>/target` in each worktree. One worktree's own directory grew to 32 GB, and the disk ran out.
- **Run the narrowest test while editing**, then the required checks once before pushing:

  ```sh
  cargo test --locked -p panorama-core --lib media::proxy
  cargo test --locked -p panorama-app --lib routes::player
  ```

  Pass `--lib` or `--test <name>`. Without either, Cargo also links every example.
- **Keep the same package selection.** `-p panorama-core` resolves different dependency features from `-p panorama-app` or `--workspace`, so its first run compiles much of the dependency tree again. After that, both sets stay cached until the lockfile or the toolchain changes.
- **Let CI run the full matrix.** Push the branch instead of repeating the whole workspace locally.
- **Wait for a build's exit, not on a timer.** Run it in the foreground, or in the background with a notification, and don't poll it with `sleep` or `pgrep`.
- **Free space with `cargo clean --workspace`.** It removes only Panorama's own crates, usually most of the directory, and keeps the compiled dependencies. After a toolchain change, the old dependencies are dead weight, so run a full `cargo clean`.

## Packaging

```sh
scripts/package-macos.sh                 # target/package/Panorama.app, ad-hoc signed
pwsh scripts/package-windows.ps1         # target/package/panorama-<version>-windows-x64.zip
pwsh scripts/verify-windows-package.ps1
```

Run each on its own OS. Each package carries Panorama's GPLv3 licence and the libmpv licences and source note (`libmpv/windows-licenses/`, `libmpv/macos-SOURCE.md`). When the pinned libmpv changes, update those notes and mirror the new archive and its source as a release asset, because upstream builds are not kept. Ad-hoc signing is not notarization.

## Packaged validation

Automated checks do not prove real playback. A successful build or fixture run is not proof of 4K, HDR, or codec support.

Changes to shared playback, dependencies, or the build need packaged checks on both OSes. A platform-only change needs packaged checks on the affected OS plus the workspace tests.

Verify launch, sign-in, playback from an HTTP and a torrent source, embedded and addon subtitles, seeking, source switching, fullscreen, resize, minimize and restore, and clean exit. For shared playback changes, also check at least 30 minutes of uninterrupted playback and that the display stays awake.

Note the commit, OS, architecture, GPU and driver, and the outcome with the change. Do not call a platform validated when its hardware, account, or network checks could not be run.

## Releases

Each platform is released separately, from a commit that passed its own packaged validation. If one platform fails, keep its previous release and let the other proceed. Keep the previous artifact for rollback. There is no publishing automation.
