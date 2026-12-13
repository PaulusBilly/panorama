# Panorama handoff and review guide

Prepared 13 December 2026 for Billy. Start with [the roadmap](STREAMING-ROADMAP.md) and [project instructions](AGENTS.md). This file records the review questions I would ask before accepting the work. The roadmap defines the features.

## Start here

- **Resume at Phase 7.5.** The previous turn stopped during inspection, before delegation or implementation. No invite service or DNS change was made in that turn. Check the current tree and Cloudflare account state before assuming anything is deployed. Later phases are plans. Follow Billy’s current scope and stop at the agreed milestone.
- **Preserve the shared checkout.** At handoff, `main` was at `0350c1dd`, with 159 status entries including untracked directories. Phases 1–7 and 6.5 have local work. A clean checkout of HEAD will miss it. Run `git status --short --untracked-files=all` and capture a private before-state of the files you intend to edit, including untracked source. Review against that baseline. A plain `git diff` misses new files and mixes prior phases together.
- Billy owns the pending changes to `scripts/package-windows-installer.ps1` and `scripts/package-macos-dmg.sh`. Leave them alone. No reset, stash, blanket staging, commit, push, release or AI attribution. Keep planning files untracked unless Billy requests otherwise. Confirm scope before production deployment, DNS changes, paid resources or external test sends.
- Never display or log `.env.local`, credentials, full addon or provider URLs, party tickets, room secrets or live invite codes. Use synthetic fixtures. Never put private data in a task brief, screenshot, command arguments or benchmark output. An earlier tool exposed an unrelated MCP credential in session output. Flag rotation privately if unresolved. Avoid full process listings.
- The Mac has 8 GB RAM. Check `memory_pressure` and `df -h .` before heavy work. Run one build, test suite or app at a time, with two workers. The incremental cache previously grew to 22 GiB. Keep `target/libmpv` and packaging inputs intact. Aim for a focused 30-minute pass per phase. Report gaps honestly if a benchmark or device session needs longer.

## Phase 7.5 — short invites, first task

**Keep the service small.** One Worker at the proposed `panorama.pbilly.dev`, temporary Durable Object storage, create/resolve/revoke. Guests type `K7MP-4XQR` or open `https://panorama.pbilly.dev/K7MP4XQR`. Keep the current full invite as a first-class fallback. No Panorama account, permanent room database or ongoing connection to the Worker should be needed for playback.

Read [transport](crates/panorama-core/src/party/transport.rs), [protocol](crates/panorama-core/src/party/protocol.rs), [host](crates/panorama-core/src/party/host.rs), [app handoff](crates/panorama-app/src/party/handoff.rs), [party state](crates/panorama-app/src/party/state.rs) and [existing join page](site/join/index.html). Trace creation, clipboard, deep links, cold launch, already-running app, in-player drawer, lobby, reconnect and end-party flows before changing formats.

### The most important design decision

Today the HTTPS link carries an iroh endpoint ticket and a 128-bit party secret in the fragment. The browser does not send that fragment to the web server. A short path can appear in request logs, chat previews and browser history. A plain code-to-full-invite redirect hands every code holder the secret and bypasses host approval. Resolve this before writing the Worker.

- Sketch what the Worker, host, guest and chat preview each see. Prefer resolving only the host endpoint plus a short-lived join request. Require approval on the host before admitting a short-code guest or disclosing any reusable capability. Bind approval to the requesting connection or equivalent proof. A display name is not proof of identity. Preserve legacy full-link admission. Check whether protocol 7 needs negotiation or an explicit version change and test mixed versions.
- Specify what revoke means. Reject new joins using revoked or expired codes, including previously resolved requests. Keep already admitted guests connected. Give the host a separate revocation credential. Handle host crashes with expiry, retry collisions atomically, limit guesses and creation, bound pending joins and clean up state. Avoid storing titles, source URLs, addon credentials or playback data. Redact paths in logging and telemetry.
- Validate exact scheme, host, path, length and alphabet. Accept case differences and optional hyphens. Reject lookalike hosts and malformed input. A GET or chat preview must never admit someone, consume the invite or open the app automatically. Use an explicit **Open Panorama** action. Avoid third-party scripts and referrer leakage on the landing page.
- Keep the existing invite immediately usable on timeout, offline startup or missing configuration. Late Worker replies must never replace the invite for a different room. Copying, changing sources and switching panels must not close the drawer or end the room. Show pending, denied, invalid, expired, offline and room-full states with a clear next action. Match Settings’ square panels and concise labels. Inspect narrow and wide screenshots, keyboard focus, Escape and actual clicks.
- **Acceptance run:** two guests join immediately by different paths. Exercise simultaneous claims, duplicate links, approval/denial, preview bots, brute-force limits, stale replies, revoke, expiry, restart and reconnect. Take the Worker offline mid-film. Verify synchronization, seeking, pause and full-length links still work. Use local emulation and synthetic tickets before a live smoke test. Verify the domain’s active zone and existing DNS records before proposing deployment. Never replace a live record blindly.

## Review gates for later phases

### 8 — torrent engines

Reproduce the earlier macOS “torrent cache is full” failure on the actual filesystem first. Inspect [cache allocation](crates/panorama-core/src/torrent/cache.rs) and current tests to see whether it was already fixed. Partial allocation with free disk space was reported. A fresh disk image passing alone did not explain it. Separate actual disk exhaustion, configured limits and allocation failures.

Compare librqbit and libtorrent-rasterbar using identical legal generated media, controlled peers, player settings, cold/warm caches and network limits. Include seeks, peer loss, cancellation, disk pressure, upload contention and a concurrent latency probe. Report stalls, first picture, p95 latency, CPU, peak RAM, bytes wasted and failure counts. Check native packaging, licensing and updates on both platforms. Keep one engine unless measurements justify the maintenance cost. Phase 5 pacing was tested with one seeder. Real swarm behavior remains open.

### 9 — playback process isolation

First establish a crash or hang worth isolating. Sentry’s Rust panic reports miss native libmpv crashes, so absence of reports is inconclusive. Prototype separately. Measure process startup, memory, frame presentation, HDR, audio, subtitles, input, resizing and cleanup. Kill the worker during open, playback, seek and party recovery. Preserve the host clock, selected copy, track choices, offset and pause state. Reject stale IPC messages, bound restart attempts and keep provider URLs out of process arguments and logs. Document a no-go decision if the prototype costs more than it solves.

### 10 — accounts and profiles

Separate Stremio addon access from Panorama identity. Start at [Stremio progress](crates/panorama-core/src/stremio/progress.rs) and [player persistence](crates/panorama-app/src/playback/progress.rs). Trace automatic writes on stop, finish, fallback, sign-out and shutdown. In profile mode two friends sharing Stremio must never overwrite each other’s progress. Keep existing Stremio mode available. Never silently import shared history.

Use local SQLite and optional authenticated Worker routes backed by D1. Keep invite storage isolated. R2 is optional for custom avatars. Authorize every read and mutation server-side. Scope caches, queued work and late callbacks to the original account and profile. Test cross-profile access, revocation, offline sign-out, export and deletion. Before shipping auth, uploads, migrations or data-integrity changes, follow AGENTS.md’s security and independent review rules. A self-review cannot substitute for an independent one.

### 11 — library and background sync

Make local writes immediate. Save each mutation and its pending sync record atomically. Use stable operation IDs, deletion markers and explicit conflict rules. A maximum-position rule breaks intentional rewatches. Test simultaneous edits, stale offline devices, retries, clock skew, reinstalls, profile switches and deletion during upload. Verify one chronological history entry per viewing, episode-level resume, custom lists and privacy controls. Sync chosen personal settings only. Keep hardware, cache paths and reporting consent local. Cloud failure must not block local browsing or playback.

### 12 — friends and shared lists

Reuse Phase 7.5 for direct invitations. Keep code-based joining available. Test friend request races, blocks, removed collaborators, owner versus editor permissions, stale offline edits and invitation spam. Sharing a list or room must never expose viewing history, private collections, stream URLs or other profiles. Verify access again on the server when queued changes arrive.

### 13 — ratings, recaps and recommendations

Use profile-local ratings, reviews and history first. Test known viewing timelines including pauses, seeks, rewatches, duplicated events, missing durations and year boundaries. Count time actually watched. Explain suggestions, support opting out, and invalidate derived data after history deletion or profile switches. Keep reviews private unless explicitly shared.

## Existing work I would challenge before release

- **Low-end Windows remains unverified.** Separate addon lookup failure from player failure with the local six-second test, then a controlled network source. Check the actual renderer and decoder, first visible frame, memory, dropped frames and minimized behavior. A playback restart event is only an estimate of first picture. The original ISP filtering and shared-provider concurrency theories remain unconfirmed.
- **Streaming defaults:** retain the standard chunked proxy pending stronger evidence. [Transport results](crates/panorama-core/DIRECT_PLAYBACK.md) came from loopback. Adaptive reduced requests but missed seek, CPU and memory targets. Direct FFmpeg lacks mid-playback link refresh. Review [network scheduling](crates/panorama-core/NETWORK_SCHEDULING.md) for latency regressions. Measure whole films on real hardware before claiming faster playback.
- **Party sync:** run the [90-minute mixed-device checklist](docs/party-live-test.md). Protocol 7 guest reports lack media revisions. The one-second source-change guard is a heuristic. Test late reports beyond it, guests pausing during readiness waits, same-name reconnects inheriting wait counts and five people switching copies. Both [sound matchers](spikes/party-sound-bench/README.md) falsely aligned unrelated videos sharing a 45-second theme. Preserve manual offsets and opt-in audio matching.
- **Sentry:** [reporting notes](ERROR-REPORTING.md). One approved synthetic event reached the project. No further real sends were approved. IP storage was disabled but approximate location remained. Verify release secrets, Windows PDBs, macOS dSYMs, packaged symbolication, consent revocation and overhead. New invitation paths and profile fields must never enter event payloads.
- **Release:** check current release instructions before tagging. Earlier releases needed manual Mac packaging, Windows installer handling and notes. Do not assume a tag completes all of it.

## Repeatable checks and handback

Run appropriate targeted checks first, then these sequentially from the repo root. Set the libmpv path only after confirming the binaries exist. Native tests can otherwise skip while appearing green.

```sh
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
export PANORAMA_LIBMPV_DIR="$PWD/target/libmpv"
cargo fmt --all --check
git diff --check
cargo test -j2 --locked -p panorama-core --lib -- --test-threads=2
cargo test -j2 --locked -p panorama-app --lib -- --test-threads=2
cargo clippy -j2 --locked -p panorama-core -p panorama-app --all-targets -- -D warnings
```

Add Worker tests and a local integration check for Phase 7.5. Run mpv tests when playback changes. Prior whole-workspace checks hit Windows-only spikes on macOS. Record exact failures and distinguish pre-existing issues. Never call a simulated test a real device pass.

Before handing back, reread the diff against your starting snapshot. For each behavior change, identify what could fail, run a regression check, and report actual output, skipped checks, remaining risks and rollback steps. Check untracked files and generated artifacts. Update the roadmap with measured results and unresolved gates. Keep Billy’s unrelated changes intact.
