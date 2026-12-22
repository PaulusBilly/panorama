# Network scheduling

Phase 5: which requests go first, what happens while a film plays, and whether slowing the film's own download helps a game on the same connection.

Measured on 13 December 2026 on an 8 GB Mac, with other software running.

## Results

| Question | Answer | Shipped |
|---|---|---|
| Hold back artwork and guesses while a film starts? | Startup about halves at 50 Mbps. Artwork takes 1 to 1.8 s longer. | On |
| Slow the HTTP proxy's reads once the buffer is healthy? | No dependable effect on the game. Less buffer in hand when the link drops. | Off, `PANORAMA_PACE_MEDIA=1` |
| One HTTP connection instead of up to four? | Mixed: better while opening, worse in steady play. | Yes since 13 December 2026, for provider limits: see below |
| Limit torrents once the buffer is healthy? | Game p95 falls from 139 to 47 ms, with the limit lifted on a seek. | On, `PANORAMA_PACE_TORRENTS=0` turns it off |
| Use Tower? | No. Its layers end at the response headers and have no priorities. | No |

**The scheduler does not make games smoother while a film opens.** It gives the film more of the link, and the link stays full. Only the torrent limit lowered game latency.

## What was built

### Admission, `src/net.rs`

Every request carries a class, and waits for a permit it holds until the body is read.

| Class | Used for | No film | Healthy film | Film needs the network |
|---|---|---|---|---|
| Selected | An opened or played film's sources, subtitles | no limit | no limit | no limit |
| Visible | Details, catalogs, search, artwork, TMDB, MUBI, Wikidata | no limit | 4 | 1 |
| Speculative | Hovers, neighbouring artwork, trailers | 8 | 1 | 0 |

- "Needs the network" means opening, seeking, buffering, or under 6 s buffered. The player reports it once a second. A report nobody repeats expires after 30 s, for external players that send none.
- After 2 s for visible work or 15 s for speculative work, the oldest request in its class can take an extra slot. Each class gets one extra slot, so these thresholds do not guarantee a maximum wait.
- Waiting happens before a request's own deadline starts. No retries were added. The existing limits (6 images, 4 searches, the proxy's 4 ranges) still apply inside this one.
- The film’s bytes and party commands bypass admission. An expired link requests a replacement at Selected priority.
- Priority is shared by everyone waiting on the same work, and only rises. Opening a hovered film raises its running lookup instead of asking the addons again. Showing an image that is being warmed does the same.

### Stale work

- Resting on another card for 1 s stops the previous card's source lookup. Opening or playing another film stops it at once. A lookup that a page or play has joined keeps running.
- A trailer's downloads stop when its preview goes away. Before, they ran on.

### The film's own download

- `media/proxy/pace.rs` limits reads to 1.5 times the film's bitrate from 30 s buffered (Standard) or 10 s (Efficiency). A seek, low buffer, retry, or 2.5 s without a report lifts it at once. Off by default.
- With 30 s buffered, Standard goes on to fetch 180 s ahead onto the disk, on one connection. The film's bitrate, a third of the cache's disk budget and 1 GiB of free disk limit it. With the disk full it reads a third of the 32 MiB memory cache ahead instead. A host that goes silent is asked again every 30 s at the longest, so the film rides out what is held minus up to 30 s.
- What the proxy holds counts as buffered: for adding connections, for pacing and for how much of the network playback claims.
- Standard adds a second connection when the buffer loses 3 s over 8 s or more, even if the download matches the film's average bitrate. Above 20 to 30 s that connection has 10 s to raise the download by a tenth, or it goes for a minute. It tries a third only while two deliver less than that average.
- Only a hidden window reads less far ahead. A window behind another app does not.
- Torrents use librqbit's own limit at the same 1.5 times, from 30 s buffered until it drops under 20 s. A seek lifts it. The minimum positive quota is one 16 KiB peer request, so a low bitrate cannot prevent the limiter from accepting a request.

## Method

`network_load_bench` runs every trial in a fresh process for 80 s: open a film, browse at 0, 30 and 50 s, seek at 50 and 65 s. Each browse asks for 3 chosen requests (120 KB), 24 images and 8 details (2.5 MB), and guesses (10 MB). Three trials per variant, in rotated order. Values are the median, with the range in brackets.

| Real | Simulated |
|---|---|
| The media proxy, `net.rs`, reqwest, libmpv with null output, FFmpeg's HTTP client | The connection: one shared download queue, 40 ms round trip, 100 ms of queue |
| Loopback sockets and their receive buffers | TCP's reaction to that queue (Reno-style, not the system's own) |
| The party guest (`PartyEndpoint`, iroh QUIC) | The party host is a plain iroh echo |
| librqbit on both ends of the torrent | One peer, not a swarm |
| | The game: 60 small packets a second, each answered by 200 bytes |

The film is 8 Mbps raw video. The "off" rows have the same requests with no scheduler, so they stand for the app before this change; they are not a build of the old app.

The first party run was discarded. iroh found the direct loopback path and went around the simulated link (1 ms instead of 44). The host now listens on IPv6 only, so the link is the only way through. Every reported trial shows a path of 44 ms or more.

## Scheduler off and on

50 Mbps, ms:

| | Standard off | on | Efficiency off | on | Direct off | on |
|---|---|---|---|---|---|---|
| Startup | 3998 [3900–4155] | 2043 [1822–2587] | 4958 [4365–6096] | 2862 [2229–3558] | 3000 [2947–3152] | 1825 [1807–1833] |
| Seek while browsing | 3042 [2789–5502] | 2733 [1989–2902] | 5412 [4010–5776] | 4323 [3934–4736] | 2907 [2245–2941] | 1535 [1533–1563] |
| Seek without browsing | 1967 [1872–2008] | 1770 [1684–2084] | 5999 [4139–7533] | 4922 [4730–5714] | 1544 [1519–1552] | 1450 [1449–1557] |
| Chosen requests, opening | 250 [247–254] | 182 [180–185] | 249 [222–250] | 185 [184–199] | 242 [242–244] | 179 [179–185] |
| Artwork and details, opening | 846 [829–1024] | 2601 [2417–2840] | 1114 [805–1162] | 2240 [2100–3337] | 824 [805–848] | 2257 [2251–2265] |
| Guesses, opening | 3404 [3075–4053] | 8033 [7702–10274] | 3422 [3169–4878] | 6167 [6000–6958] | 3450 [3366–3480] | 7153 [7125–7350] |
| Game p50, opening | 85 [82–87] | 108 [103–110] | 52 [46–73] | 59 [46–60] | 50 [48–51] | 86 [86–87] |
| Game p95, whole trial | 118 [115–120] | 121 [121–126] | 105 [103–110] | 111 [111–112] | 98 [96–98] | 117 [116–118] |
| Party p95, whole trial | 121 [116–125] | 122 [118–124] | 103 [102–111] | 110 [110–114] | 100 [96–102] | 117 [117–120] |

With nothing on the link, game and party both measure 44 ms p50 and 46 ms p95. No trial in these runs stalled or lost a game packet.

25 Mbps, ms (direct not run):

| | Standard off | on | Efficiency off | on |
|---|---|---|---|---|
| Startup | 6108 [4877–7875] | 4434 [3137–5920] | 8913 [8338–9757] | 5383 [4935–5715] |
| Seek while browsing | 7697 [6640–8876] | 5533 [5295–6096] | 8916 [7544–9189] | 5895 [5885–6294] |
| Seek without browsing | 3571 [3518–4280] | 3918 [3590–4271] | 6079 [5728–6116] | 7267 [6651–8420] |
| Artwork and details, opening | 1952 [1766–2144] | 3009 [2965–3303] | 1621 [1591–1895] | 2507 [2488–2701] |
| Game p95, whole trial | 137 [137–137] | 137 [137–137] | 135 [134–137] | 133 [126–134] |

**Regressions:**

- Artwork and details wait longer while a film opens or seeks.
- At 50 Mbps the game's typical latency while opening rises, most with direct playback, because the film now fills the link.
- With direct playback, the party's p95 in steady play went from 74 [45–88] to 93 [90–112] ms, and the game's from 78 [77–82] to 86 [77–87] ms. The cause was not found.
- At 25 Mbps the seek without browsing was slower with the scheduler for Efficiency, with ranges that do not overlap. Held-back guesses were probably still finishing then; this was not isolated.

## Slowing HTTP reads

50 Mbps, scheduler on, ms:

| | Standard up to 4 | one | paced | Efficiency up to 4 | one | paced |
|---|---|---|---|---|---|---|
| Startup | 2043 [1822–2587] | 1812 [1792–1826] | 2120 [2072–2362] | 2862 [2229–3558] | 1751 [1698–1969] | 2768 [2359–2841] |
| Game p95, whole trial | 121 [121–126] | 114 [114–115] | 126 [125–130] | 111 [111–112] | 96 [83–100] | 106 [100–107] |
| Game p95, steady play | 71 [56–71] | 80 [78–83] | 65 [52–72] | 49 [47–55] | 65 [58–71] | 56 [56–58] |
| Party p95, whole trial | 122 [118–124] | 115 [114–115] | 127 [126–128] | 110 [110–114] | 95 [81–98] | 105 [100–107] |
| Stalls | 0 | 0 | 0 | 0 | 0 | 0 |

A 2 MiB range appears to fit in the system's receive buffer, so it still crosses the link at full speed however slowly the proxy reads it. That explanation fits the numbers but was not measured directly. Limiting it would need a smaller receive buffer, which reqwest 0.12 does not expose, or many small ranges.

One connection did well here, but the link has no packet loss beyond the queue and no per-connection limit, which are what several connections are for. That is not enough to change the default.

The default changed for a different reason. On 13 December 2026 a TorBox host stopped answering one viewer for about 75 s, after Standard opened 100 connections in a minute around two reloads. A third-party measurement puts TorBox at 20 concurrent connections per CDN host, shared by every file on it ([zurg notes](https://notes.debridmediamanager.com/zurg/providers/torbox-limits/), August 2026), so a party on one account can exhaust it at four connections each. Standard now starts on one connection and adds one at a time only while each addition measurably raises a download that falls short of the film. A connection failure with no bytes received now backs off like a 429, for up to four of the longest waits.

Link falls from 50 to 2 Mbps for 25 s, no browsing:

| | Standard | paced | Efficiency | paced |
|---|---|---|---|---|
| Lowest buffer, s | 47 [47–51] | 28 [26–32] | 0 | 0 |
| Stalls | 0 | 0 | 1 | 1 |
| Stalled, ms | 0 | 0 | 11725 [10284–12129] | 14706 [14102–15288] |

Efficiency stalls here by design: it holds 10 to 12 s. Ignore game latency in this run: the simulated queue is fixed in bytes, so at 2 Mbps it holds about 2.5 s.

## Torrents

One librqbit seeder at 25 Mbps, with 12 s of game traffic, three rounds:

| | Mbps | Game p50 | Game p95 | Seek to the first MB |
|---|---|---|---|---|
| No limit | 24.9–25.0 | 120 | 139 | 1012–1022 |
| Limited | 12.2 | 43–44 | 47 | 1360–1444 |
| Limited, lifted by the seek | 12.2 | 43–44 | 47–48 | 682–705 |

This works where the proxy's does not because librqbit waits before asking peers for data. The test sets the limit itself and has no player; the rule that decides when is covered by unit tests. How real peers treat a client that slows down was not tested.

## Direct playback and parties

- FFmpeg opens its own connection, so nothing here can slow direct playback. The scheduler only clears other requests out of its way.
- Party traffic is QUIC and never waits here. It is not protected from a full link either: its latency follows the game's, about 44 ms idle and 95 to 127 ms p95 under load.

## Tower

`spikes/network-bench`, against a loopback server:

| | Tower around reqwest | Panorama |
|---|---|---|
| Timeout | Ends at the headers; a stalled body is not caught | Covers the body |
| Concurrency limit | Slot freed at the headers, so bodies overlap | Held until the body is read |
| Order | First come, first served | By class, with ageing |
| Retry | Two tries around two tries made 6 requests | Each client keeps its one policy |
| `Retry-After` | Ignored unless a policy handles it | Already handled by the proxy |
| Cost | No measurable difference at about 1.5 ms a request | 182 ns a turn |

Tower can hold a slot over the body if the body is read inside the service. It would still lack priorities. Most of the 1.5 ms is the fixture's own timer, so it hides small differences.

## Limits

- Not waiting on the scheduler: Stremio's account API, manifests and addon health checks, updates, and Discord.
- Hovering a festival card looks its film up as visible, not speculative.
- Leaving a card for empty space does not stop its source lookup. It finishes at the lowest priority.
- Upload is not shaped in the simulation or limited here, beyond the existing torrent upload limit.
- Not tested: real networks, Wi-Fi, TLS, real peers or addons, Windows, the running app, or a session of hours.
- Three trials a variant show large effects only.

## Torrent cache verification

On the test Mac, APFS sometimes granted only part of a 64 KiB contiguous reservation despite available space. This caused false cache-full errors on the original disk. For a short allocation on macOS, Panorama now writes the empty block before rechecking the physical size. The original disk passed the full core library suite with the fix. The cache cap, exact allocation check and 1 GiB free-space reserve still apply. The extra write cost on fragmented volumes was not benchmarked.

## Reproduce

From the repository root, with nothing else building:

```sh
export PANORAMA_LIBMPV_DIR=$PWD/target/libmpv
run() { cargo run -j2 --release -p panorama-app --example network_load_bench -- "$@"; }
run --trials 3 --out load50.jsonl
run --trials 3 --mbps 25 --variants chunked:uncapped:off,chunked:uncapped:on,chunked:paced:on,adaptive:uncapped:off,adaptive:uncapped:on,adaptive:paced:on --out load25.jsonl
run --trials 3 --scenario dip --variants chunked:uncapped:on,chunked:paced:on,adaptive:uncapped:on,adaptive:paced:on --out dip50.jsonl
cargo test -j2 -p panorama-core --lib torrent::tests::pacing -- --ignored --nocapture
```

The first takes about 45 minutes. Raw trials and full tables are in `spikes/network-bench/results/`.
