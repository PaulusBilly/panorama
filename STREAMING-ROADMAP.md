# Panorama streaming and watch party roadmap

Baseline [v0.2.0](https://github.com/PaulusBilly/panorama/releases/tag/v0.2.0) · 12 December 2026 · Proposed work

**First goal — get one ordinary film playing on the affected Windows 10 x64 PC.** Find the first step that fails before changing quality defaults. If the addon returns no sources, playback may never start. A faster GPU would not fix that.

Keep Panorama standalone. Phases 1–9 focus on playback and reliability, with optional error reporting in Phase 6.5 and short party invites in Phase 7.5. Phases 10–13 add personal libraries and optional cloud services. The Windows investigation starts immediately, alongside the streaming comparison.

| Order | Outcome | Evidence needed to move on |
|---|---|---|
| P0 | Explain missing sources and failed playback on older PCs | Identify the failing stage on the affected PC and reproduce it with a controlled test |
| P1 | Make playback reliable on modest hardware | A known 720p SDR clip plays, unsupported configurations recover or explain what failed |
| P1 | Start faster and buffer less without crowding out other apps | Compare startup, stalls, memory and network latency on identical workloads |
| P1 | Keep a weak connection local to one party member | Pass real Windows and Mac sessions with mixed copies, source changes and disconnections |
| P2 | Improve 4K, HDR and long-session efficiency | Verify color and frame delivery on actual displays, then enforce regression limits |

## Engineering sequence

These phases start from v0.2.0. The earlier six watch party phases are complete. Each new dependency is a candidate until it beats the current implementation on a reproducible workload or removes a demonstrated maintenance problem.

| Phase | Deliverable | Decision point |
|---|---|---|
| 1 | [Compare native FFmpeg and the range proxy](#1--http-playback) | Keep the proxy default until both paths pass recovery and privacy checks |
| 2 | [DNS and shared addon lookups](#2--dns-and-addon-requests) | Delayed sync, IPv6 and slow addons no longer hide usable results |
| 3 | [Device capabilities and renderer fallback](#3--device-capabilities-and-rendering) | Play the baseline clip on the affected Windows PC |
| 4 | [Memory and background work](#4--memory-and-background-work) | Reduce working set and idle work without extra stalls |
| 5 | [Network scheduling](#5--network-scheduling) | Protect game latency and party controls under load |
| 6 | [Diagnostics and failure tests](#6--diagnostics-and-failure-tests) | Reproduce failures in CI and distinguish them in a local report |
| 6.5 | [Opt-in Sentry reporting](#65--opt-in-sentry-reporting) | Verify consent, privacy and readable stack traces on both platforms |
| 7 | [Party recovery and synchronization](#7--party-recovery-and-synchronization) | Pass automated state tests and the mixed-device session |
| 7.5 | [Short party invites](#75--short-party-invites) | Join by code or link and keep the party running if the invite service goes offline |
| 8 | [Compare torrent engines](#8--torrent-engines) | Change engines only for a repeatable improvement worth the packaging cost |
| 9 | [Isolate playback crashes](#9--playback-process-isolation) | Recover a crashed player without losing the room, position or controls |
| 10 | [Panorama accounts and profiles](#10--panorama-accounts-and-profiles) | Keep personal data separate when friends share a Stremio addon setup |
| 11 | [Personal libraries and sync](#11--personal-libraries-and-sync) | Resume across Mac and Windows after offline edits without losing progress |
| 12 | [Friends and shared lists](#12--friends-and-shared-lists) | Invite a friend directly and collaborate on one list while other lists stay private |
| 13 | [Ratings, statistics and recommendations](#13--ratings-statistics-and-recommendations) | Verify recaps and suggestions use only the active profile’s chosen data |

## What already shipped

- The film page shares lookups with hover prefetch. Addons return results independently. Direct streams have a range proxy, adaptive concurrency and disk caching. Torrents have a separate engine and cache.
- Settings expose hardware decoding, cache locations and limits, torrent profiles, subtitle styling, connection testing, memory use and the last reported decoder.
- Watch party phases 1–4 added guest copy selection, exact-file matching, cut warnings and manual offsets. Phases 5–6 added opt-in sound matching and continued checks for changes in timing.
- Two local libmpv players matched generated clips. That test did not establish reliability across Windows drivers, real films or a five-person party. Everyone in a v0.2.0 room needs protocol 7.

## P0 · Windows 10 investigation

**Report.** Stremio and Nuvio work on the same PC. Panorama appears unable to reach addons for sources and cannot play. The exact CPU, GPU, driver, RAM, client versions, addon configuration and selected files are unknown. The earlier group buffering incident may have a different cause.

### First run with the affected user

Use the same machine, network, title, episode and addon configuration. Run clients one at a time, outside a party. Check whether the other apps are using a cached result, a direct link, a torrent, a remote server or a different encode. Compare the same file where possible. Record “unknown” where equivalence cannot be established.

| Step | Capture | What it tells us |
|---|---|---|
| 1. Open Panorama and wait for account sync | App version, Windows build, CPU, installed RAM, GPU, driver and Direct3D feature levels from Windows System Information and dxdiag | Establishes a baseline. x64 alone says little about video support. |
| 2. Open Addons | Whether the expected stream addon appears and whether its manifest answers. Compare a metadata addon too. | Missing installation, one failing host and all hosts failing require different investigations. |
| 3. Open a film, wait for the lookup to finish, then retry once after sync | First result time, exact error text, source count before and after retry. Repeat with a second title. | A successful manifest only confirms that endpoint. The stream request can still time out, fail or return zero rows. |
| 4. If rows appear, choose a known 720p H.264 8-bit SDR source with AAC audio | Whether the loader ends, audio starts, a picture appears, or the app closes. Check Settings → Diagnostics after the attempt. | Separates discovery from playback. A blank last-decoder field alone cannot prove a GPU failure. |
| 5. Reopen the same source with hardware decoding off, then restore the setting | Whether the first frame appears and whether playback stays smooth for two minutes | Success only with decoding off points toward the decoder or its interaction with the driver. Failure both ways still leaves the renderer in scope. |
| 6. If requests time out, repeat step 3 on a phone hotspot | Same build, addon and title, with only the network changed | A change implicates the network path. It does not identify an ISP policy or prove a specific blocking mechanism. |

If there are no rows, skip steps 4–5. Engineering should run the independent local clip test below so a discovery failure cannot hide a second problem. Collect only the listed fields. Never request full dxdiag exports, account details, addon links, invite links or raw logs.

### Ranked leads from the code

1. **An empty lookup can outlive addon sync.** [SourceLookups](crates/panorama-app/src/source_lookup.rs) keys results by video ID. A failed lookup has a 15-second lifetime, but `NoSources` leaves an empty group list without marking failure. It can remain fresh for ten minutes. [Account changes](crates/panorama-app/src/app_state.rs) replace the addon list without explicitly clearing this cache. Test a cold launch with delayed sync, then install, remove, sign out and switch accounts while a lookup runs. Invalidate on account or addon changes, discard late replies and refresh the visible film once. **Pass** when new sources appear without a restart and old account results never reappear.
2. **DNS can consume most of the connection budget.** [SecureDns](crates/panorama-core/src/stremio/dns.rs) asks for A and AAAA sequentially at up to two resolvers, each request capped at three seconds. Four timeouts can spend roughly 12 seconds before system DNS, inside a [15-second connection limit](crates/panorama-core/src/stremio/fetch.rs). A usable A answer can still wait for AAAA. A returned but unreachable address does not itself trigger system resolution. Simulate delayed AAAA, both resolvers unavailable, cold cache and a working system resolver. Compare parallel record queries, shared in-flight lookups and a bounded fallback. Preserve certificate checks and document when system DNS is used. **Pass** when a responsive path succeeds within the existing deadline and failures report the stage.
3. **A manifest, a stream response and a playable source are separate outcomes.** [Health](crates/panorama-core/src/addons/mod.rs) checks manifest HTTP status within 20 seconds. [Stream discovery](crates/panorama-core/src/addons/details.rs) matches the resource and video ID, allows 25 seconds per addon and retries certain early network failures once. Check eligibility, HTTP status, parse failure, empty response, unsupported source type and playable count separately. Test 429, expired links, malformed responses, an empty list and one slow addon alongside one fast addon. **Pass** when a fast valid result appears immediately and the user sees the correct reason for zero usable rows.
4. **Software decoding still uses GPU output.** [Windows options](crates/panorama-mpv/src/options.rs) select `gpu-next`, Direct3D 11 and `d3d11va,auto-safe`. [The hardware switch](crates/panorama-app/src/playback/backend_playback.rs) changes `hwdec` to `no`, leaving Direct3D presentation in place. Check [runtime loading](crates/panorama-app/src/playback/runtime.rs), window creation, video output, decoder and first frame separately. The packaged Vulkan loader is a DLL dependency, not evidence that video is rendered with Vulkan. **Pass** when an output initialization failure is distinguishable from an unsupported video codec or missing DLL.

These are testable leads. None has been reproduced on the reported PC.

### Build the missing diagnostic path first

- Add a local, opt-in **Test playback** action using a short redistributable H.264/AAC clip. Use the packaged libmpv, real embedded window and normal output. A headless decoder test cannot validate presentation. Then serve the same bytes through the local range proxy, then a controlled HTTPS origin. Add torrent tests separately.
- Give each attempt a short-lived ID. Record monotonic timings for addon readiness, lookup, connection, response, usable rows, first media byte, player initialization, decoder selection and first presented frame. Distinguish missing measurements from zero. Include a short error category and a suggested next action. Never infer TLS failure from a generic connection timeout.
- Offer a previewable, redacted local report. Exclude URLs, headers, tokens, titles, file paths, IP addresses, usernames, audio and fingerprints. Test redaction with synthetic secrets. No automatic uploads.
- Run the installed Windows package on the affected physical PC and a known-good control. [Package verification](scripts/verify-windows-package.ps1) checks shipped files and architecture. It cannot validate an older GPU driver. Include a cold launch, a warm launch and a clean profile without deleting the user's data.

## Architecture decisions and experiments

Keep GPUI for the interface, Stremio Core for addon and account models, reqwest for application HTTP, libmpv for playback, iroh for party transport, SQLite through rusqlite for local state and Velopack for Windows updates. Store media bytes in dedicated cache files. Panorama owns source selection, device policy, recovery decisions and the party timeline.

### 1 · HTTP playback

**Local comparison complete.** The [three-way benchmark](crates/panorama-core/DIRECT_PLAYBACK.md) compares Standard (chunked proxy), Efficiency (adaptive proxy) and developer-only native FFmpeg. Efficiency cut request counts and read-ahead while retaining similar startup. Standard still won short forward seeks. Repeat on Windows, real HTTPS sources and a shared bandwidth cap before changing defaults. Keep the experiment opt-in. Show the requested and actual path in diagnostics, including the reason for any fallback.

| Proposed setting | Who fetches media | When to use it |
|---|---|---|
| Native | FFmpeg opens an eligible media URL and handles bounded reconnects | A single connection can sustain playback and the source passes direct playback checks |
| Enhanced | Panorama fetches and validates ranges, manages disk cache and refreshes expiring links | Parallel ranges, cache reuse, custom request handling or stricter destination controls are needed |
| Automatic | Panorama chooses once at startup and records why | Enable after measuring both paths. Keep a manual override and leave torrents on their own engine |

- **Compare like for like.** Alternate the order of cold trials on identical generated files. Repeat with warm caches, high bitrates, throttling, midstream disconnects and forward and backward seeks. Include qualification time. Record actual media progress, requests, transferred bytes, CPU, peak memory and stalls. Label headless timing separately from a visible first frame. Report failures alongside successful timings.
- **Give one component responsibility for each retry.** Bound [FFmpeg reconnects](https://ffmpeg.org/ffmpeg-protocols.html#http) for native playback. Let the [range downloader](crates/panorama-core/src/media/proxy/download.rs) own enhanced retries. Test [passthrough](crates/panorama-core/src/media/proxy/server.rs) separately when a server ignores ranges. Never restart a non-seekable film at zero without warning. Preserve position after a verified link refresh. End retries promptly on seek, stop or source change.
- **Protect private links.** Verify TLS, redirects and resolved destinations throughout playback. A successful initial probe alone cannot guarantee where later requests go. Keep sources on the proxy when those guarantees cannot be maintained. Keep external handoff local and exclude media URLs from logs, process arguments and party messages.
- **Choose from results.** Document where each path wins, including failure rates and slow outliers. Retain the simpler path when results are equivalent. A loopback test alone cannot establish real CDN or Windows performance.

### 2 · DNS and addon requests

**Implemented and tested locally.** See [DNS measurements and shared lookup tests](crates/panorama-core/ADDON_LOOKUPS.md). The first two leads above describe the original behavior. Secure lookups now overlap and share work. Hover, film and play share results per media kind and video within an account and addon generation. Three [local benchmark runs](spikes/lookup-bench/README.md) support keeping the current resolver and source cache. The tests covered Hickory 0.26.4 and Moka 0.12.16. Metadata and artwork caches were outside this comparison.

**Still open.** Verify the Windows 10 report on the affected machine, count actual requests during a full UI session and distinguish unsupported sources from empty responses in diagnostics.

**Follow-ups implemented.** [Local measurements](spikes/lookup-bench/README.md#follow-up-both-improvements) cover both changes.

- After a resolver stalls or fails, new hosts use the successful backup for two minutes. One lookup then probes the original provider. Stale outcomes cannot override a newer choice or force a system DNS cooldown. The first host still waits for failover.
- Live and cached readers share immutable source groups through `Arc`. Party-specific additions use copy-on-write. This reduces transient allocations while leaving the 24-entry cache budget unchanged.

### 3 · Device capabilities and rendering

**Implemented locally.** [Automatic and manual profiles](crates/panorama-app/src/performance.rs) guide source recommendations, video buffering, artwork retention, hover prefetch and trailers. Settings → Playback selects the profile. Diagnostics shows the device and playback counters. Low memory can temporarily shrink Automatic’s budgets without changing its renderer. Visible artwork can exceed the retention target. Dropped frames inform subsequent plays during the session.

[Picture recovery](crates/panorama-app/src/playback/picture.rs) retries the same selection with a different renderer or software decoding, up to two changes. Both renderers still require a working graphics API. This cannot fix a missing Windows graphics driver or a source lookup failure.

**Verification remaining.** Exercise a Windows 10 PC with known-good local H.264, then HEVC and HDR, before testing network sources. Record first picture, renderer, decoder, dropped frames and memory under each profile. Validate the 12-second first-frame threshold and 5% frame-drop threshold over 30 seconds. Compare authored subtitle timing and rendering cost. Background media download scheduling remains in phase 5.

Read CPU, available RAM, GPU, driver, shared memory, hardware codec support and display capabilities through existing platform APIs where possible. Feed one device profile into rendering, source ranking, caching and background work. Use actual dropped frames and memory pressure to refine the recommendation. Shared memory alone is an unreliable performance rating.

Default to **Automatic** with a device-local override. These are starting values for experiments.

| Policy | Compatibility | Balanced | High performance |
|---|---|---|---|
| Video output | Fast profile and compatible renderer | Automatic with fallback | GPU Next where supported |
| Hardware decode | Automatic with software fallback | Automatic | Automatic |
| Forward video buffer limit | 64 MiB | 128 MiB | 256 MiB |
| Decoded artwork budget | 64 MiB | 128 MiB | 256 MiB |
| Trailers and poster prefetch | No autoplay, visible posters first | Limited prefetch | Wider prefetch while idle |
| Background downloads | Restricted | Adaptive | Adaptive |
| Source recommendation | Lower-cost SDR when needed | Sustainable quality | 4K HDR when supported |

Keep explicit user choices. Test hardware decoding and renderer failures independently. For subtitles, retain [Panorama’s styling controls](crates/panorama-app/src/playback/subtitle_render.rs) and let mpv use libass for authored ASS/SSA tracks by default. Keep bitmap subtitles on mpv. Compare cue timing, outline fidelity, CPU and dropped frames before moving more rendering into mpv.

### 4 · Memory and background work

**Implemented and measured on an 8 GB Apple silicon Mac.** See the [artwork report and reproduction steps](spikes/image-bench/README.md). The [loader](crates/panorama-core/src/images/loader.rs) decodes outside the disk cache lock with one to four workers. [Resizing](crates/panorama-resize/src/lib.rs) uses Catmull-Rom through `fast_image_resize`. The [image cache](crates/panorama-app/src/image_cache.rs) releases unused textures and trims Automatic’s decoded artwork budget after the window has been hidden for about ten seconds. Waiting for artwork no longer keeps Home drawing. Decorative clips pause when frames go unused. Film playback and watch party controls are separate.

**Still open.** At 64 MiB, fast scrolling displayed more cards but consumed more CPU time as images were decoded again. Test smaller temporary images during rapid scrolling against detail and time to full resolution before changing this budget. Verify on Windows 10, including a game in the foreground, GPU load, memory over a long session and audio continuity. The Mac memory comparison isolates texture release and hidden-window trimming in the new build. The tests did not establish a frame rate improvement.

### 5 · Network scheduling

**Implemented and tested locally.** [Network benchmarks and reproduction steps](crates/panorama-core/NETWORK_SCHEDULING.md) cover a simulated shared link, three HTTP transports, party echoes, one local torrent peer and [Tower](spikes/network-bench/README.md). Panorama now schedules chosen requests ahead of visible and speculative work. Each class gets a chance to progress. Playback recovery gets priority. Party commands bypass the queue.

**Defaults.** Keep the existing HTTP transports. HTTP read pacing remains experimental because it reduced buffer headroom without a consistent latency benefit. Torrent downloads slow to 1.5 times the estimated playback rate with 30 seconds buffered and return to full speed on seek or below 20 seconds. This improved simulated gaming latency with one local seeder.

**Still open.** HTTP gaming and party latency rose in several trials even as startup improved. Investigate the direct path’s steady-state latency and Efficiency’s slower backward seek at 25 Mbps. Verify on Windows, shared Wi-Fi and a real swarm, including upload contention. Test prolonged browsing and cancellation when the pointer leaves a card for empty space.

### 6 · Diagnostics and failure tests

**Implemented on macOS, pending Windows validation.** Settings → Diagnostics now previews and copies the last five playback attempts from memory. Test playback runs a six-second local H.264/AAC clip to isolate player problems from network failures. Playback restart is a proxy for first picture. Connection time, first byte and actual frame presentation remain unmeasured.

The local fixtures cover HTTP faults, slow or malformed addons and packet loss on a direct party link. Keep the in-process HTTP fixture for deterministic byte offsets and simulated time. Relay-only recovery, Windows playback and a manual check of report copying and test completion remain open.

Extend the local report above with structured tracing and metrics for selected transport, retries, throughput, buffered seconds, renderer, decoder, dropped frames, RAM, GPU memory where available, party drift and direct or relayed connections. Capture only allowlisted fields. Keep diagnostics off the frame rendering path.

| Controlled failure | Required behavior |
|---|---|
| TCP reset or 5-second interruption | Resume the correct byte range or recover at the same playhead |
| 15-second outage | Recover within the retry budget or show a specific actionable failure |
| Throughput drops from 100 to 10 Mbps | Reduce background load and offer a sustainable source if the buffer keeps shrinking |
| High latency, 429 or 503 | Bound retries, respect server delays and avoid duplicate transfers |
| One addon stalls or returns malformed data | Other addons remain usable and report results independently |

Use a deterministic local origin for HTTP responses and evaluate [Toxiproxy](https://github.com/Shopify/toxiproxy) for TCP faults in development and CI. Exercise iroh separately with controlled UDP loss, delay and relay-only sessions. Keep test tools out of installed builds.

### 6.5 · Opt-in Sentry reporting

**Implemented, pending release validation.** One synthetic playback failure reached Sentry from macOS with the expected release and no ingestion errors. IP storage was disabled, but Sentry still derived approximate location. Panic and timing payloads were checked locally. Before rollout, configure release credentials, verify packaged symbols on both platforms, and measure overhead. See [Error reporting](ERROR-REPORTING.md).

Use the [Sentry Rust SDK](https://docs.rs/sentry/latest/sentry/) to find recurring failures across releases, especially on older Windows PCs. Start with Rust panics, failed addon lookups and playback failures after recovery is exhausted. Keep Phase 6’s local tests and reports available offline.

- **Consent.** Add a device-only switch in Settings → Diagnostics, off by default. Show a sample event before enabling it. Keep performance tracing separately opt-in, initially sampling 5% of eligible sessions. Turning reporting off stops collection and discards pending events.
- **Event contents.** Build events from approved fields such as release, OS version, hardware tier, renderer, decoder, transport, failure stage and error category. Group by stage and cause. For example, distinguish a DNS timeout from a decoder that never produces a frame.
- **Privacy.** Exclude titles, addon configuration, URLs, headers, credentials, account and party identifiers, local paths, audio and fingerprints. Strip raw error and panic messages, logs and automatic breadcrumbs. Disable IP storage, screenshots, replay and native crash dumps.
- **Performance.** Send through a bounded background queue, collapse repeated failures during outages and keep reporting off playback and rendering threads. Measure startup, CPU and memory overhead on the 8 GB Mac and a lower-end Windows PC.
- **Releases.** Upload matching Windows PDBs and macOS dSYMs from the release workflow with restricted credentials. Keep sign-in codes and upload tokens outside the repository.

**Rollout check.** Assert zero Sentry traffic with reporting off, including after revocation and restart. Inspect serialized events and traces with synthetic secrets and reject unexpected fields. In a test project, confirm a synthetic panic from each packaged build resolves to the correct release, function and source line. Verify repeated failures group together and unrelated failures remain separate.

### 7 · Party recovery and synchronization

**Implemented and tested locally on macOS.** Guests now compensate for slow seeks and catch up after joining without holding the room. The host can pause during an automatic wait. Turning off waiting applies to mid-film resumes and source changes. Generated sequences cover up to five guests, including delayed messages and copy switches.

**Keep the current matcher.** The [generated audio benchmark](spikes/party-sound-bench/README.md) found 28 correct matches out of 36 for both the revised matcher and Chromaprint. Panorama matched alternate encodes about ten seconds sooner and sent fewer bytes. In a separate stress test, both falsely aligned all four unrelated pairs sharing a 45-second theme.

**Before release**, run the [90-minute Mac and Windows session](docs/party-live-test.md). Check long shared intros, duplicate display names after reconnecting, guest pause during readiness waits and delayed reports beyond the one-second source-change guard. Protocol 7 does not identify the media revision in guest reports.

Keep iroh for connectivity and Panorama’s host clock, drift correction and copy selection. Recover a stalled guest locally, then rejoin the current timeline according to host wait settings. Use [Proptest state machines](https://docs.rs/crate/proptest-state-machine/latest) to generate sequences of joins, seeks, drops, host source changes, reconnects and guest quality switches. Save minimal failing sequences as regressions. Check that stale events cannot move a new copy or override a manual offset.

Benchmark [Chromaprint](https://github.com/acoustid/chromaprint) against the [current matcher](crates/panorama-core/src/party/align.rs) on alternate encodes, repeated music, dubs, silence and edited scenes. Compare false matches first, then offset error, time to match, CPU and bytes per minute. Preserve opt-in sharing and local audio processing. Keep the current matcher unless the alternative improves continuous alignment.

### 7.5 · Short party invites

Let hosts copy a room code such as `K7MP-4XQR` or share `https://panorama.pbilly.dev/K7MP4XQR`. Guests can type the code or paste the link into Join Party. Accept either case and ignore the hyphen. Opening the link shows an **Open Panorama** button so a chat preview alone cannot join a room.

Use one Cloudflare Worker and a temporary store for three operations — create, resolve and revoke. Generate random codes, rate-limit creation and lookups, and reserve revocation for the host. Expire abandoned invites and revoke active ones when the host ends the party. Keep the existing party secret separate from the code and require host approval for short-code joins.

Keep the invitation routes and temporary storage separate from future account features. Start with a Durable Object for temporary invites. Keep media links, addon credentials and playback state out of it. After joining, Panorama uses the existing iroh connection for synchronization. Keep full-length invites available without a Panorama account or a working invite service.

**Pass when** two guests can join immediately, one by code and one by link. Confirm that expired and revoked codes fail, link previews create no join requests, and taking the Worker offline leaves playback, party controls and full-length invites working.

**Status, 13 December 2026: deployed at `https://panorama.pbilly.dev`, verified against the live service and shipped in v0.3.0.**

- **Worker** ([services/invites](services/invites/README.md)): one SQLite Durable Object. It stores the code, the host's endpoint ticket, a SHA-256 of the revoke token and timestamps, nothing else. Codes last 12 hours. Revoked and expired codes answer 410 for a further 24 hours, then 404. Rate limits are per hashed IP, with IPv6 counted by its /64: 20 creates an hour, 60 lookups and 60 revokes per 10 minutes. All clients together may create 600 an hour, and active invites are capped at 5,000. Revoking answers 403 for an unknown code as for a wrong token, so it can't probe for codes. The `/{code}` page never touches storage and has no script. Its **Open Panorama** button opens `panorama://join/{code}`. Observability is off. The page says room codes need Panorama 0.3 or newer. 25 Worker tests pass.
- **Admission:** a code finds the host but never admits anyone. The guest sends `knock`, and the host sees **Let in** or **Turn away** in the lobby and in the player's party panel, with a toast in the player. Once let in, the guest receives the party secret (`pass`), so a dropped connection rejoins with the full invite and no second knock. The host checks the code itself, so **New code** or ending the party turns away old codes even if the Worker never heard the revoke. At most four knocks wait at once, and each gives up after two minutes. Someone turned away or left unanswered can't knock again from the same endpoint for two minutes. A knock's name never matches a member's or another knock's. No protocol version bump: v0.2.0 guests with full links are unaffected, and only knocking guests ever receive the new messages.
- **App:** Join party takes a code (any case, hyphen optional, I/L/O read as 1/0), a short link or a full invite. Copy invite link copies the short link once the code exists, and the full invite if the service doesn't answer within 8 seconds.
- **Verified:** the core suite (662, including 17 knock tests) and the app suite (546) pass. Clippy is clean. An end-to-end test ([room_code.rs](crates/panorama-core/tests/room_code.rs)) on real loopback endpoints passes against both a stand-in and `wrangler dev`: resolve, knock, admit, secret handoff, revoke (410), rejoin with the full invite, and a stale code turned away by the host. Screenshots of the lobby and the player panel were checked, including worst-case names.
- **Live:** the Worker runs as a custom domain on the `pbilly.dev` zone. Against it, create, lookup, the invite page, a wrong-token revoke (403), revoke (204) and lookup after revoke (410) all answer correctly, with the page's CSP, `no-referrer` and `nosniff` headers in place. The end-to-end test passes against it too (`PANORAMA_TEST_INVITES_URL=https://panorama.pbilly.dev`).
- **Review:** an independent Opus review (the same model family, not a different one) found no high-severity issues. Fixed after it: unique knock names, stricter invite-service URLs (the override works in debug builds only), each new code carries the endpoint's current ticket, a code that arrives after the party ended revokes itself, the guest keeps the room code it came by across rejoins, a host matches its own short link, door buttons lose focus when someone else moves into their row, the knock cooldown, and the Worker fixes above. A security review found nothing exploitable.
- **Still open:**
  - A live two-machine run over the internet. Loopback skips the relays.
  - Keyboard focus across the new lobby buttons. Only checked in code.
  - Windows `panorama://join/` handling from a real browser click.
  - Codes don't renew: a party running past 12 hours needs **New code**.
  - A guest on v0.2.0 can't use a short link. The host has no separate **Copy full link** action yet; add one if this comes up.

### 8 · Torrent engines

Compare [librqbit](crates/panorama-core/src/torrent/engine.rs) and [libtorrent-rasterbar](https://github.com/arvidn/libtorrent) against the same controlled swarm and files. Test time-critical piece deadlines around the playhead, missing peers, seeks and bandwidth limits. Measure startup, stalls, recovery, discarded bytes, CPU and memory. Include C++ bindings, licensing, packaging and update costs on both platforms. Prefer shipping one engine.

**Decision, 13 December 2026: keep librqbit. After three fixes to how Panorama drives it, it started faster than libtorrent in every scenario and finished every run. libtorrent seeks faster, but not by enough to justify a C++ engine.**

- **Bench** ([spikes/torrent-bench](spikes/torrent-bench)): four local libtorrent seeders and a loopback tracker serve a 1 GiB file to a player emulator reading at 1 MB/s. librqbit runs through Panorama's real `TorrentEngine` and HTTP route. libtorrent runs through a Python client with streaming deadlines; serving its HTTP costs 0.1 s. Six scenarios: plain playback, seeks, half the peers killed, cancel, a scarce swarm (4 × 325 kB/s) and a 25 Mbit link. Three repeats each at `BENCH_SCALE=0.3`, all on one Mac.
- **Results** (median time to first frame; stalls are totals over three runs):

  | Scenario | librqbit | libtorrent |
  |---|---|---|
  | Playback | 4.1 s | 6.5 s |
  | Seeks (recovery per seek) | 4.0 s (5.0–6.5 s) | 6.5 s (3.0–3.5 s) |
  | Half the peers killed | 4.0 s | 7.5 s |
  | Cancel | 4.0 s | 7.0 s |
  | Scarce swarm | 8.1 s, 3 stalls, 2.0 s | 11.5 s, no stalls |
  | 25 Mbit link | 4.6 s | 6.1 s |

  librqbit peaked at 15 MB of memory against libtorrent's 45 MB, but used 2–4× the CPU (2–5 s per run). Both downloaded 1.4–2.8× the bytes the player read. libtorrent without our deadline tuning took 12–15 s to start and never recovered from a seek.
- **Fixes found by the bench** (in `torrent/`): 18 of the first 41 librqbit runs froze or never started. Three causes, each confirmed in librqbit's own log:
  - Pausing hands librqbit a new storage handle, and chunks still arriving through the old one failed as a fatal disk error. Storage handles now share one cache, and only retiring the cache stops writes.
  - Pausing while chunks are in flight drops them, and librqbit then never requests those pieces again. The torrent now pauses only after 3 seconds without a reader (`IDLE_PAUSE_AFTER`), not between the opening probe and the player's first request, or between seeks.
  - With no stream open and no file selected, librqbit treats the torrent as finished and disconnects every peer. Each torrent now holds one unread stream while a lease is open. It takes one of librqbit's 8 stream permits, so the reader limit drops to 7.
  - Also fixed: a torrent cache that couldn't be deleted kept its share of the budget, so later streams reported a full cache; on exFAT and FAT32 drives, macOS's `._` companion files made deletion fail.
  - librqbit moves from 9.0.1 to 9.1.0.
- **Cost of switching:** libtorrent's BSD licence is fine, but it needs C++ with Boost and OpenSSL built for both platforms, and its Rust bindings are immature. That is a lot of packaging and upkeep for faster seeks.
- **Still open:**
  - librqbit takes 5–6.5 s to recover from a seek, against libtorrent's 3–3.5 s. Look at the readahead window first.
  - The two librqbit bugs behind the pause fixes belong upstream.
  - A full-length run (`BENCH_SCALE=1`, about 95 minutes) before relying on the stall numbers.

### 9 · Playback process isolation

Prototype a separate libmpv worker only if crash reports justify it. Keep the interface, source selection, progress and party connection in Panorama. Test worker termination during playback and seeking. Restore the same copy, position, tracks and party state without leaking URLs through process arguments. Compare launch time, memory, window embedding, input latency and shutdown cleanup before deciding whether to ship it.

**Decision, 13 December 2026: no-go for now. Nothing yet shows a crash or hang that a separate player process would prevent.**

- **Evidence.** Sentry misses native crashes, so the check used macOS's own crash reports, which catch every crash in the process, libmpv included. This Mac has seven Panorama reports from 11–13 December, all from development builds. All seven are Rust panics in the interface on the main thread, and none is in libmpv:
  - Two were the deliberate test panic from the Phase 6.5 reporting check.
  - One read the party lobby while it was updating (`finish_party_lobby`). The current code no longer reads it there.
  - Three were GPUI's debug-only assertion against setting hover twice in Settings → `options`. The current code no longer does that, and release builds skip the assertion.
  - One panicked during a mouse click in a build from 11 December. macOS doesn't keep the panic message, and nothing more can be traced.
- **Cost.** A worker process would need the video drawn across processes. Windows allows a child window from another process. macOS has no public way to embed another process's view, so frames would have to travel through shared IOSurfaces, which brings a renderer, HDR and latency risk of its own. Recovering the party, copy, position and tracks would add restart logic to every playback path.
- **Revisit when** a crash report shows libmpv or a driver frame (macOS `.ips` with `libmpv`, a Windows Error Reporting entry for `panorama.exe` naming `libmpv-2.dll` or a GPU driver), or a reproducible hang in playback. After any crash or freeze on the Windows 10 PC, check Event Viewer → Windows Logs → Application for an **Application Error** or **Application Hang** entry for `panorama.exe`; it names the faulting module. Until then, fixing interface panics protects playback more cheaply.

### 10 · Panorama accounts and profiles

Let each friend have a personal Panorama account and switch between profiles on a device. Keep the existing Stremio library mode available. In Panorama profile mode, Stremio supplies installed addons, their configuration and source discovery. Route watchlist and playback updates to the active Panorama profile. Never write personal progress back to the shared Stremio library or silently import its history.

Store profiles locally in SQLite. For optional cloud sync, add authenticated routes to the Cloudflare Worker and use D1 for persistent records. Check account and profile access on every request. Keep Stremio credentials, addon URLs and stream links on the device. Use R2 only if custom profile pictures are added.

**Pass when** two friends using the same addon setup can watch the same episode independently. Switch profiles during a pending save and verify it stays with the original profile. Test unauthorized access, sign-out, session revocation, data export and account deletion before enabling cloud history.

### 11 · Personal libraries and sync

Give each profile a watchlist, custom collections, chronological film and episode history, watched status and Continue Watching. Sync subtitle preferences and other personal settings by choice. Keep hardware decoding, cache paths and reporting consent device-specific.

Save to SQLite immediately and sync changes to D1 in the background. Give each change a stable ID so retries cannot duplicate a viewing. Track deletions and distinguish deliberate rewatches from stale progress. Let people pause history, remove individual entries or clear it entirely.

**Pass when** a film saved offline on Mac appears once on Windows after reconnecting. Resume on either device, then test conflicting edits, rewatches and deleted history against an older offline copy. A cloud outage must leave the local library usable and playback uninterrupted.

### 12 · Friends and shared lists

Add friend requests, direct party invitations and collaborative watchlists. Reuse the Phase 7.5 invite flow and keep manual codes available. Let the list owner choose who can view or edit each list. Joining a party or accepting a friend request grants no access to private history, progress or other lists.

**Pass when** friends can add films to a shared movie-night list and invite each other directly. Verify that a removed collaborator cannot fetch the list or sync queued edits, and that blocking a person stops new requests and invitations.

### 13 · Ratings, statistics and recommendations

Add personal ratings and reviews, hours watched, favorite genres and a yearly recap. Count actual viewing time so seeks and duplicate sync events do not inflate totals. Start with recommendations calculated locally from the active profile’s ratings and history. Explain each suggestion and let people disable personalization.

**Pass when** a known viewing history produces the expected totals after pauses, seeks and rewatches. Clearing history updates the recap and suggestions. Switching profiles must never reveal someone else’s reviews or recommendations.

## P1 · Playback and streaming acceptance checks

| Work | Change to test | Acceptance check |
|---|---|---|
| Unify source discovery | [Film lookup](crates/panorama-app/src/source_lookup.rs) and [direct launch](crates/panorama-app/src/playback/launch.rs) can both call the addon client. Share in-flight work by account, addon generation, media kind and video ID. Keep selection and party policy separate. | Hover → film → play issues one request per eligible addon while work overlaps. Cancelling one consumer leaves the others running. Explicit retry refreshes once. |
| Recover without looping | Separate expired media links, rate limits, provider outages, damaged media and renderer errors. Refresh a stale link once, honor retry delays and retain the playhead. | No repeated attempts against the same failed link. No silent change to a different cut. A failed addon does not interrupt a healthy open stream. |
| Add a Windows compatibility path | Test a fresh player with mpv’s `gpu` output on D3D11 after `gpu-next` fails. Test a genuinely different supported output separately if D3D11 itself fails. Keep manual quality selection and offer a lower-cost SDR encode. | One bounded recovery attempt, clear failure message and no black window. On capable hardware the normal path remains unchanged. |
| Choose a sustainable source | Combine measured delivery rate, bitrate estimates, codec, bit depth, HDR support and observed dropped frames. Treat unknown metadata as unknown. | Explain the recommendation. Prefer a playable encode over an unsupported one. Never assume all 1080p files are cheaper than all 4K files. |
| Pace downloads | [Current policy](crates/panorama-core/src/media/policy.rs) already varies HTTP parallelism from one to four. Compare against one connection, pace reads once buffered, cancel stale seek ranges and test a bandwidth cap. Measure torrents separately. | Under simultaneous gaming traffic, reduce loaded latency without increasing stalls. Avoid retry storms and duplicate ranges. |
| Budget RAM and disk together | mpv defaults allow 256 MiB forward and 32 MiB backward. Measure actual residency alongside artwork, textures, torrent pieces and disk cache. Test smaller buffers under pressure and preserve disk headroom even with Infinite selected. | No sustained growth across repeated films. Low disk space produces a recoverable result. Infinite disk retention never implies unlimited RAM. |
| Reduce idle and background work | Profile redraws, animations, hover lookups, trailers and image decoding while idle, browsing and minimized. Pause invisible work without starving audio or party timing. | Measure idle CPU, peak working set, GPU load and game frame times before and after. Alt-Tab alone sends no pause or seek. |

## P1 · Watch party reliability

1. **Test across real machines.** Extend the [existing two-machine procedure](docs/party-live-test.md) for protocol 7. Swap Windows and Mac host roles. Try the same file, 4K versus 1080p, a dub, a different cut, silence, manual offsets, passthrough and an unshared host. Check actual scene alignment as well as timestamps.
2. **Keep the announced copy accurate.** Exercise automatic host fallback, manual source changes, episode changes and reconnects. Confirm the guest sees the current release, clears stale evidence and never applies a delayed match from the previous copy. A manual offset must win until the guest opts back in.
3. **Reproduce the five-person incident.** Start with independent controlled streams. Stall one guest, minimize another, interrupt addon access while media keeps flowing, then disconnect two peers. Distinguish room loss, buffering and a stopped decoder. Verify host wait settings and intentional controls separately. Record who initiated each group pause.
4. **Check provider constraints independently.** Synced addons can share a provider account. Confirm the provider and permitted concurrency before testing. Compare a single permitted stream with independent test origins. Shared-account limits remain a hypothesis. More connections can make contention worse.

**Ship gate.** Complete a 90-minute mixed-device session including late join, seek, retry and network recovery. No false automatic matches in the negative fixtures, no unexpected group seeks and no forced restart to rejoin. Record time to match and steady-state drift separately.

## P2 · 4K, HDR and regression testing

- Build a small licensed fixture set covering H.264 SDR, HEVC Main10 HDR10, AV1 and supported Dolby Vision profiles. Compare SDR tone mapping and HDR output against a reference on the same display with the same OS HDR settings. Record decode, rendering, color signaling and dropped frames separately.
- Repeat a fixed sequence on the affected PC, a Windows integrated GPU, a discrete GPU and Apple silicon. Include idle Home, fast browsing, first play, seeks, 30 minutes of playback, tabbing to a game and returning to Home.
- Track time to first usable source, click to first frame, buffering seconds per hour, dropped frames, peak RAM and GPU memory, disk writes, bytes fetched but unused, latency under load and party drift. Separate cold and warm runs. Publish raw counts for small samples and median and p95 once the sample supports them.
- Establish a baseline before promising minimum specs or faster playback. Keep deterministic network and party tests in CI. Use physical machines for driver, HDR and game contention checks.

## What to borrow from other clients

| Reference | Relevant evidence | Panorama decision |
|---|---|---|
| [Stremio Core](https://github.com/Stremio/stremio-core) and [Windows player](https://github.com/Stremio/stremio-shell-ng/blob/1fd22e0e6667c7d63efae5c995cd22af6ccb3094/src/stremio_app/stremio_player/player.rs#L431-L456) | Core handles shared addon and app state. The Windows player lists GPU Next and GPU outputs, sets a D3D11 context and selects the fast profile on unified memory. | Test the fallback chain independently of the D3D11 context. Confirm which Stremio version the friend uses. Its success does not establish that a separate server or transcoding was involved. |
| [Nuvio Windows player](https://github.com/NuvioMedia/NuvioDesktop/blob/b3df86a3cdc8a129f8c32c5b54bbeb903f189f2a/composeApp/src/desktopMain/native/windows/player_bridge.cpp#L1825-L1890) | Uses a renderer fallback list, automatic GPU API selection outside RTX mode and a fast profile for shared memory outside RTX mode. | Compare automatic backend selection and profile cost on the affected machine. |
| [Nuvio Desktop Windows fix](https://github.com/NuvioMedia/NuvioDesktop/pull/1260) | Forwarding mpv load errors allowed link refresh and fallback to run instead of leaving the loader up. | Panorama [already handles end-file errors](crates/panorama-app/src/playback/model.rs). Test whether all early failures reach recovery, including initialization before a file opens. |
| [AIOStreams](https://github.com/Viren070/AIOStreams) | Aggregates, deduplicates, filters and ranks sources. | Count results at each stage and preserve provenance. Distinguish an aggregator returning no results from a media provider failing after selection. |
| [dx.bi](https://github.com/notdxbi/dxbi-stremio) | Documents optional torrent handoff to another machine for weaker devices. | Use handoff as a comparison when measuring local torrent cost. Keep local playback independent of any companion server. |
| [mpv manual](https://mpv.io/manual/master/) | Hardware decoding and video output are independent settings. | Verify option support against the [pinned Windows build](libmpv/windows.json) before enabling a fallback. |

These differences guide the experiments. We do not yet know why the other clients work on this PC.
