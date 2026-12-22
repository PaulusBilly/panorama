# HTTP transports (experiment)

An HTTP source reaches libmpv one of three ways:

- `proxy` (default): the loopback range proxy with its chunked transfer, one upstream
  request per 2 MiB chunk, reading far ahead on one connection. A second connection, then
  more, is added only when the download measurably falls short of the film and the extra
  connection raises it; a host that refuses or stalls resets it to one. When the player
  jumps (reading a file's index at open, or a seek), a chunk already downloading finishes
  so its connection is reused, and the chunk the player now needs may take one connection
  beyond the cap; nothing in flight is reset to make room.
- `adaptive`: the same proxy with the adaptive transfer: long sequential requests,
  short parallel bursts, idle at a buffer goal. See [Adaptive transfer](#adaptive-transfer).
- `direct`: FFmpeg inside libmpv fetches the source itself.

## Direct HTTP playback

To try FFmpeg directly, set both
variables below before starting the app. Replace the example with the canonical
HTTPS origin of a trusted media host you control. Use a lowercase hostname with
no path, credentials, query or fragment. Include a port only for nonstandard ports.
Leave the variables unset to restore the default. The benchmark needs neither.

```sh
PANORAMA_HTTP_TRANSPORT=direct PANORAMA_DIRECT_ORIGIN=https://media.example.org \
  PANORAMA_LIBMPV_DIR=$PWD/target/libmpv cargo run -p panorama-app
```

Any other value, or none, keeps the proxy. Torrents, local files, watch parties and the
external-player handoff are unchanged: the handoff always resolves through the proxy
(`Backend::resolve_local`), so a provider URL never reaches another program's command line.

## Which sources go direct

`media::direct::qualify` probes the source with the proxy's own client (manual redirect
validation, loopback and link-local destinations refused, no cookies or credentials) using
one `Range: bytes=0-0` request with a 10-second limit. Direct playback requires all of the following.

- Both the initial and final URLs use HTTPS. The final origin must exactly match `PANORAMA_DIRECT_ORIGIN`.
- The server returns `206` with a valid `Content-Range` for seeking and resuming.
- The response passes the content-type filter for common playlist and manifest types. The probe does not inspect the full file.

libmpv is then handed the probed final URL, so it normally sees no redirect. Anything
else (cleartext, no ranges, manifests, a failed or slow probe) falls back to the proxy.

The path taken is reported per playback, with no URL: `transport=direct` or
`transport=proxy reason=<selected|cleartext|not_ranged|manifest|other_origin|probe_failed> transfer=<chunked|adaptive>`, in
`playback.log` and, in diagnostics mode, the debug log.

## Player options on the direct path

`panorama_mpv::DIRECT_HTTP_OPTIONS`, applied only to a direct playback's player:

- `tls-verify=yes`: mpv does not verify certificates by default.
- `network-timeout=10`: a silent connection is dropped after 10 s (the proxy path keeps 60,
  as the proxy has its own 8 s watchdog).
- `stream-lavf-o`: mpv already sets `reconnect=1` and resumes a dropped transfer from its
  byte offset. These add retries for an open or seek refused with a 5xx or a network
  error, cap every retry series at three (backoff 0, 1, 3 s), keep `reconnect_streamed=0`
  so a source without ranges is never restarted from byte zero, and set an empty
  `http_proxy` so the environment's proxy is ignored, as the proxy's client ignores it.

On Windows the pinned curl backend ignores `stream-lavf-o`. For direct HTTP(S) only,
the player repeats a failed load after 0, 1 and 3 seconds, preserving the requested
start time. libmpv reports a generic loading failure, so permanent HTTP errors can
also take these retries. Once mpv reports the file loaded, curl handles any transfer
interruption. Stopping or replacing the file cancels pending retries.

The libmpv integration tests in `crates/panorama-mpv/tests/playback.rs`
(`direct_playback_*`) cover resuming after a cut, a bounded retry of a refused open, and no
refetch of a source without ranges.

## Limitations

- FFmpeg follows up to eight redirects and resolves names itself. The probe validates the
  first resolution and redirect chain, but a later redirect or DNS answer seen only by
  FFmpeg is not checked against the local-destination rules. Use only a controlled origin whose files, DNS and subsequent redirects you trust.
- No link refresh: the proxy re-resolves an expired addon link mid-playback; direct playback
  fails the file instead.
- One connection per stream: no parallel ranges when a provider limits each connection.
- No proxy-side cache or adaptive read-ahead, so `LinkHealth` comes from mpv's `cache-speed`.

## Adaptive transfer

In **Settings → Streaming → Streaming mode**, select **Efficiency** to use adaptive
transfer for the next HTTP video. **Standard** keeps the original chunked proxy and
restores your saved *Adaptive buffering* preference. Efficiency manages its own buffer.
For one run, `PANORAMA_HTTP_TRANSPORT=adaptive` or `=proxy` overrides this choice. With
`PANORAMA_HTTP_TRANSPORT=direct`, a source that falls back to the proxy uses the setting.

`ProxyOptions::with_transfer(HttpTransfer::Adaptive)` also lowers the proxy's memory budget
from 96 to 32 MiB (`ADAPTIVE_MEMORY_BYTES`): the transfer reads just behind its stream, so
completed chunks are read back from the disk cache. Chunks, the disk cache, validators,
link refresh, rate-limit cooldowns and the 8 s stall watchdog are shared with the chunked
transfer; only the requests differ (`media/proxy/adaptive.rs`, `media::policy::plan_transfer`).

- One request fills a run of consecutive 2 MiB chunks, so a sequential stream costs one
  request per refill instead of one per chunk. Every request starts and ends on chunk
  boundaries and is checked against the exact `Content-Range` and the original validator.
- After an open or a seek into data the proxy does not hold, a burst of about three
  seconds of media (at least six chunks) runs on one connection, as six-chunk requests.
  It used three until 13 December 2026: one opened faster on the 50 Mbps benchmark, and a
  host that limits connections per account sees one viewer, not a burst, each time a
  party reloads or seeks. The burst ends early once the player reports it is playing with
  at least four seconds ahead.
- Afterwards one connection fills the buffer to the 12 s goal, counting both the player's
  buffer and what the proxy holds ahead of the reader. Two connections, staggered (one
  chunk, two, three) so the reader moves at their combined rate, are used below 5 s and
  while the player waits for data outside the burst. At the goal nothing is requested and the reader
  is held until the buffer falls below 10 s, which outlasts the stall watchdog plus a
  reconnect. A rate limit or stall in the last minute doubles both marks. In the
  background the marks are 6 s and 10 s on at most two connections.
- A player sample older than 2.5 s, or from before the latest open or seek, never holds
  the reader. Without samples the transfer keeps 6 to 16 chunks ahead of the reader.
- On a seek, requests no reader will reach stop at once, and the transfer follows the
  newest reader. A reopen at most 8 MiB before where an earlier reader stopped (the player
  refilling its own cache) does not burst and waits up to 1.5 s for a player sample.
- A dropped or stalled response resumes from its first missing byte with the same
  `If-Range` validator: at once when the transfer was moving, otherwise after the chunked
  transfer's backoff. Each chunk gets the chunked transfer's seven attempts. Refusals and
  changed representations refresh the link as the chunked transfer does.

## Benchmark

`crates/panorama-app/examples/http_transport_bench.rs` (macOS) generates one raw Y4M clip,
serves it from a loopback HTTP/1.1 range server with a per-connection rate limit, and runs
each trial in a fresh child process (cold start). The three paths run one after another
on the same clip, and the order rotates each round. A trial opens the source as the app
does: the direct probe plus `DIRECT_HTTP_OPTIONS`, or a new `MediaProxy` session with
`ProxyOptions::default().with_transfer(..)` (the app's default proxy options for that
transfer), fed buffering samples once a second. It plays the source in a null-output
libmpv with `cache-secs=60` and the given `cache-pause-wait`: from the start to 8 s, a
forward seek to 70 % of the clip, 3 s of playback, a backward seek to 4 s, and on to
10 s. Once per trial the server cuts a response off 15 % into the file. A trial fails
unless it took the expected path (server-side User-Agent and the URL mpv loaded) and
transfer (the session's reported transfer; no request over 2 MiB for `proxy`, at least
one for `adaptive`), saw the cut, requested the cut-off bytes again (`adaptive` exactly
from the first missing byte), and reached every point after the cut.

```sh
export CARGO_PROFILE_RELEASE_DEBUG=0 PANORAMA_LIBMPV_DIR=$PWD/target/libmpv
cargo build -j2 --release -p panorama-app --example http_transport_bench
B=target/release/examples/http_transport_bench
$B --trials 5 --mbps 64 --fault drop  --pause-wait 2
$B --trials 5 --mbps 32 --fault drop  --pause-wait 2
$B --trials 3 --mbps 64 --fault close --pause-wait 2
$B --trials 3 --mbps 0  --fault none  --pause-wait 2
$B --trials 3 --mbps 64 --fault drop  --pause-wait 5
```

`--pause-wait 2` matches the earlier benchmark and our base libmpv options. The app sets 5
(`Device::default`), so the last scenario is the app's real setting.

The benchmark bypasses the app's trusted-origin and HTTPS requirements for its local
fixture only. It does not test real HTTPS playback or a visible first frame.

Startup is measured from before the probe or proxy start to playback passing 0.5 s; a seek
from the command to playback passing the target plus 0.5 s. Both include mpv's
`cache-pause-wait` whenever the player ran short. Recovery is server-side: from the cut to
the first request that reads the cut-off bytes again. CPU and peak RSS are the child's
(player plus proxy, not the server).

### Results (2026-12-12, Apple Silicon Mac, 8 GB)

Clip: 480×270 Y4M, 40 s, 233 MB, 46.7 Mbps. Median [min–max]. Every trial passed the checks
above; there were no failures in any scenario (57 of 57 trials).

64 Mbps per connection, drop, `cache-pause-wait` 2 (n=5 per path):

| metric | direct | proxy (chunked) | adaptive | adaptive target |
| --- | --- | --- | --- | --- |
| startup ms | 2120 [2114–2201] | 1304 [1087–1319] | 1094 [1082–1199] | ≤ 1400 ✓ |
| forward seek ms | 2107 [2081–2168] | 506 [504–507] | 1352 [1339–1365] | ≤ 700 ✗ |
| back seek ms | 512 [506–514] | 503 [497–508] | 513 [503–515] | |
| stalls | 0 | 0 | 0 | none ✓ |
| cut → re-request ms | 1.4 [1.3–1.4] | 502 [502–503] | 0.4 [0.3–0.6] | |
| requests | 5 | 139 [135–142] | 23 [23–25] | ≤ 25 ✓ |
| MB served | 162 | 239 [239–240] | 179 [177–185] | ≤ 190 ✓ |
| CPU s | 0.5 | 1.2 [1.1–1.3] | 1.1 [1.0–1.1] | ≤ 0.7 ✗ |
| peak RSS MB | 191 [162–191] | 298 [240–335] | 198 [184–259] | ≤ 150 ✗ |

64 Mbps, drop, `cache-pause-wait` 5, the app's default (n=3 per path):

| metric | direct | proxy (chunked) | adaptive |
| --- | --- | --- | --- |
| startup ms | 4384 [4378–4417] | 2096 [2092–2105] | 2077 [1897–2083] |
| forward seek ms | 4235 [4204–4238] | 511 [506–513] | 2168 [2153–4483] |
| back seek ms | 512 [501–516] | 507 [502–513] | 500 [479–510] |
| stalls | 0 | 0 | 0 |
| cut → re-request ms | 1.3 | 503 | 0.4 |
| requests / MB served | 5 / 197 | 140 / 240 | 26 [25–29] / 187 [186–190] |
| CPU s / peak RSS MB | 0.6 / 157 | 1.2 / 283 | 1.2 / 202 |

32 Mbps per connection (below the bitrate), drop, `cache-pause-wait` 2 (n=5 per path):

| metric | direct | proxy (chunked) | adaptive |
| --- | --- | --- | --- |
| startup ms | 3649 [3622–3668] | 1644 [1612–1822] | 1623 [1616–1788] |
| forward seek ms | 3673 [3565–3681] | 1911 [1883–2036] | 2131 [2084–2136] |
| stalls / stall ms | 1 / 3074 [2992–3107] | 0 / 0 | 0 / 0 |
| cut → re-request ms | 1.6 | 502 | 0.5 |
| requests / MB served | 5 / 106 | 145 [122–150] / 234 | 21 [20–24] / 141 [137–150] |
| CPU s / peak RSS MB | 0.4 / 108 | 1.3 / 239 | 1.0 / 200 |

64 Mbps, `Connection: close` then cut, `cache-pause-wait` 2 (n=3 per path):

| metric | direct | proxy (chunked) | adaptive |
| --- | --- | --- | --- |
| startup / forward seek ms | 2100 / 2045 | 1297 / 502 | 1288 / 1332 |
| cut → re-request ms | 1.2 | 502 | 0.9 |
| requests / MB served | 5 / 161 | 133 / 238 | 22 / 179 |
| CPU s / peak RSS MB | 0.5 / 157 | 1.2 / 275 | 1.1 / 257 |

No limit, no fault, `cache-pause-wait` 2 (n=3 per path):

| metric | direct | proxy (chunked) | adaptive |
| --- | --- | --- | --- |
| startup / forward seek ms | 606 / 507 | 599 / 505 | 620 / 508 |
| requests / MB served | 2 / 233 | 144 / 296 | 43 / 233 |
| CPU s / peak RSS MB | 0.2 / 271 | 0.5 / 330 | 0.5 / 313 |

### Longer seek check

A separate run with `--seconds 120 --trials 1 --mbps 64 --fault none --pause-wait 5`
moved the forward seek from 28 s to 84 s, beyond the initial read-ahead. The test
still played the same short sequence. None of the three paths stalled.

| Metric | Direct | Standard | Efficiency |
| --- | --- | --- | --- |
| Startup (ms) | 4509 | 2086 | 2089 |
| Forward seek (ms) | 4204 | 1920 | 2148 |
| Requests | 4 | 223 | 25 |
| MB served | 197 | 379 | 187 |
| CPU seconds | 0.61 | 1.80 | 1.13 |
| Peak RSS (MB) | 130 | 288 | 199 |

The gap between the two proxies shrank to 228 ms on this longer jump. This single
trial also removed the connection drop. Repeat before generalizing to other files.

### Reading the results

Against the chunked proxy at 64 Mbps, the adaptive transfer made 83 % fewer requests,
fetched 25 % less, peaked about 100 MB lower, started 210 ms sooner and re-requested
cut-off bytes 500 ms sooner, from the exact byte. It met the startup, request, data and
stall targets, and missed the seek, CPU and memory ones.

The chunked proxy’s 0.5 s forward seek is consistent with a cached seek. Its longer
read-ahead can cover the target on a 40 s clip. Total bytes served include repeated
ranges and do not prove which bytes were cached at seek time. The adaptive transfer keeps 10 to 12 s ahead, so its forward
seek is cold: mpv runs short and waits `cache-pause-wait` for data arriving on three
64 Mbps connections. That costs about 1.35 s at a 2 s wait and 2.2 s at the app's 5 s,
still well under direct playback's 2.1 s and 4.2 s. A seek target of 700 ms on a cold
seek would need more connections or a smaller wait; this run did not test either.

Below the bitrate (32 Mbps) the chunked proxy's read-ahead again covers part of the
forward seek (1.9 s against 2.1 s), at 65 % more data. Neither proxy stalled; direct
playback stalled for 3 s.

CPU stays near the chunked proxy's (1.0–1.2 s against 1.1–1.3 s): fewer requests, but
every byte still crosses the proxy twice and is written to the disk cache. Peak RSS includes the mpv demuxer and proxy caches. It varied by up to 75 MB
between identical trials, so treat single readings with care. Direct playback, whose path did not change, ranged from 130 to 194 MB at 64 Mbps.

With no limit the adaptive transfer's bursts and refills ran back to back (43 requests,
none over 6.3 MB) because the buffer never stayed at the goal for long while mpv read at
memory speed. It fetched exactly the file once, against 296 MB for the chunked proxy.

These short, headless trials do not predict whole-film traffic, 4K decode cost, Windows
behavior, real CDN rate limits or provider reliability. Keep the chunked proxy as the
default pending those tests.
