# Addon DNS and shared source lookups

Roadmap phase 2: reliable addon DNS and one bounded, account-aware source lookup shared by hover, the film page and play. Measured on 12 December 2026, macOS (Apple silicon, 8 GB), debug build, loopback fixtures only.

## What changed

### Secure DNS ([`stremio/dns.rs`](src/stremio/dns.rs))

| Before | Now |
|---|---|
| Resolver 1: A, then AAAA, each awaited up to 3 s; then resolver 2 the same way | A and AAAA in parallel. Once one family has addresses, the other gets 50 ms (RFC 8305 resolution delay) |
| Resolver 2 only after resolver 1 finished | Resolver 2 starts after 1 s, or immediately when resolver 1 gives up |
| Up to ~12 s before system DNS, inside the 15 s connection limit | The secure lookup is capped at 4 s, so at least 11 s remain for system DNS and the connection |
| A stalled first resolver cost every new host the 1 s wait | Once resolver 2 has stood in for it, new hosts start with resolver 2 for 2 minutes |
| Every concurrent connection to a cold host ran its own lookup | One lookup per host, run as its own task and joined by every caller. A caller that gives up leaves it running for the others |
| Cache without a size limit | Up to 256 hosts. Expired entries go first, then the soonest to expire. Answers missing one family are kept for 60 s |
| Unreachable resolvers were retried for every host | If no resolver answers at all, lookups go straight to system DNS for 30 s |
| An unreachable secure address stayed in use until its TTL ran out | A connection failure to a securely resolved host switches it to system DNS for 2 minutes. A second failure switches it back ([`fetch.rs`](src/stremio/fetch.rs) reports `is_connect` failures) |

How the stand-in works (`Cache::route` and `Cache::learn`):

- It starts only when resolver 1 stalled or failed and resolver 2 gave addresses. “No such host”, an empty answer or a filtered address is about the name, so it changes nothing.
- After 2 minutes, one lookup tries resolver 1 first again. Other lookups stay on resolver 2 meanwhile. If resolver 1 answers, the original order returns; if not, resolver 2 keeps its place for another 2 minutes.
- If resolver 2 stalls or fails, it loses its place at once and the same lookup moves on to resolver 1.
- A lookup that started before the last change is ignored, so a burst that stalled together can't prolong the stand-in or undo it.
- Only one resolver is asked while it answers, as before, so a host name still reaches the second company only when the first one asked didn't give an address.

Hosts looked up before the first stall is noticed still wait the full 1 s, and so does one new host every 2 minutes while resolver 1 stays down.

Unchanged: the resolvers are reached by IP over HTTPS with rustls and no redirects. The record filters (no loopback, no unspecified), A-before-AAAA ordering and TTL bounds stay the same. reqwest still verifies certificates against the host name, so the resolution path never affects TLS. Redirect and destination rules in `fetch.rs` are unchanged. Tests that point at a local API still skip secure DNS.

System DNS is used when every resolver is unreachable or exceeds the 4 s budget, when neither resolver returns an address, or for 2 minutes after a connection to securely resolved addresses fails. The connection-failure fallback and 30-second cooldown are new. During fallback, the system resolver can see addon host names.

### Shared source lookups ([`panorama-app/src/source_lookup.rs`](../panorama-app/src/source_lookup.rs))

- Lookups are keyed by media kind and video ID, which matches the addon request path. Previously the key was the ID alone.
- A play from Home, Search, Continue Watching, Up Next or a party ([`launch.rs`](../panorama-app/src/playback/launch.rs)) now joins the lookup a hover or the film page started. It used to issue its own request to every addon. A late joiner first receives the partial groups, then each later answer.
- Every reader shares one copy of the rows. `StreamsEvent::Groups` and `PlaybackSelection::groups` hold an `Arc`, so a waiting play, a cached replay, the film page and the player no longer copy them. Rows are copied only when someone changes them: a party guest who plays the host's torrent, or the lobby adding late addons to the host's choices. The addon client still copies rows when it builds each cumulative answer.
- A play reuses a running lookup, or a finished one from the last 2 minutes. The film page still reuses finished results for 10 minutes. Playback links are never written to disk. Link refresh in [`source.rs`](../panorama-app/src/playback/source.rs), external player handoff and party copy selection still query the addons directly.
- Any account or addon change, including sign-in, sign-out and sync, discards every lookup and stops the ones still running. Each lookup carries a token, and answers from a replaced or forgotten lookup are dropped. A play still waiting first receives an empty result, so it discards the old account's sources, then follows a fresh lookup. The film page joins that refresh. Queued answers are checked again when Play reads them, even if the old lookup already finished.
- `NoSources` (no installed addon answers) and failed lookups are retried after 15 s. Before addon sync, an empty result could stay fresh for 10 minutes.
- Retry starts one new lookup. Plays following the old lookup move to the new one.
- A lookup started only for a play stops once the play is gone. One that another consumer still follows keeps running. Hover and film page lookups finish on their own, as they did before.
- At most 24 finished lookups are kept. The oldest finished ones are evicted first, and running ones are never evicted. Previously the only bound was the 10-minute age limit.

## DNS measurements

Reproduce with:

```sh
cargo test -p panorama-core --lib dns::tests::compare -- --ignored --nocapture
```

Each case starts new fixtures and a cold cache. Each fixture is a loopback HTTP endpoint that serves the DNS JSON API with a 30 ms delay per answer, or never answers (“hangs”). Both implementations use the default timing. The sequential row reimplements the code this change replaced, including its cache, and is used only for comparison. “Budget left” is 15 s minus the lookup time.

| Case | Lookup | First address (ms) | DoH requests | System calls | Budget left (s) |
|---|---|---|---|---|---|
| Both families answer | sequential | 68 | 2 | 0 | 14.9 |
| Both families answer | overlapping | 33 | 2 | 0 | 15.0 |
| AAAA answers after 2.5 s | sequential | 2537 | 2 | 0 | 12.5 |
| AAAA answers after 2.5 s | overlapping | 85 | 2 | 0 | 14.9 |
| AAAA never answers | sequential | 3035 | 2 | 0 | 12.0 |
| AAAA never answers | overlapping | 85 | 2 | 0 | 14.9 |
| First resolver hangs | sequential | 6070 | 4 | 0 | 8.9 |
| First resolver hangs | overlapping | 1037 | 4 | 0 | 14.0 |
| Both resolvers hang | sequential | 12007 | 4 | 1 | 3.0 |
| Both resolvers hang | overlapping | 4002 | 4 | 1 | 11.0 |
| 10 concurrent cold, then 1 warm | sequential | 69 cold, 0 warm | 20 | 0 | – |
| 10 concurrent cold, then 1 warm | overlapping | 33 cold, 0 warm | 2 | 0 | – |

The table shows a single run, not a median. The fixture delays and timeouts account for most of each time.

The [regression tests](src/stremio/dns/tests.rs) assert the behavior with short timeouts: a slow AAAA response, IPv6-only answers, shared in-flight work, a caller that gives up, the hedge, refused and hanging resolvers, the stand-in resolver (second host, retry, recovery, failure, negative answers), hosts without records, connection-failure switching and the cache bound.

### Not measured

- TLS and real network latency to 1.1.1.1 and 8.8.8.8. The fixtures use plain HTTP on loopback. The first real query also pays for a TLS handshake.
- Windows, the affected PC and any ISP that filters or redirects DNS. Lead 2 remains unreproduced on that machine.
- Whether a host name reached system DNS on a real network.
- The memory used by the DNS cache. Estimated from type sizes at about 150 B per host, or about 40 KB at the 256-host limit.

## Source lookup checks

The [unit tests](../panorama-app/src/source_lookup/tests.rs) count the lookups started, and each lookup calls `AddonClient::streams` once:

- Hover, film page and play on the same video while the lookup runs: one lookup, so one request per eligible addon. The same ID under another kind starts a separate lookup.
- Retry: one more lookup. The replaced lookup's late answer is dropped, and a waiting play follows the new one.
- Account or addon change: every lookup is discarded and late answers are dropped. A waiting play is cleared, then follows a new lookup.
- Plays stop a lookup only after the last one leaves. Hover lookups are kept.
- `NoSources` and failed lookups go stale after 15 s. A play reuses a finished lookup for 2 minutes, the film page for 10.
- Live and replayed answers are the lookup's own rows, compared by pointer. The benchmark's [allocation test](../../spikes/lookup-bench/tests/allocation.rs) checks that passing them on allocates no rows.
- The finished-lookup limit holds, and running lookups are never evicted.

These checks run at the state level. No GPUI test drives a full hover, film and play sequence against a fixture addon server, and no one has tried it in the running app.

The [cache benchmark](../../spikes/lookup-bench/results/cache.md) measured 10.3 MiB of heap for 24 finished lookups with 250 synthetic rows each. The limit counts entries. Larger answers can use more memory.

## Dependency decisions

The [benchmark harness and methodology](../../spikes/lookup-bench/README.md) cover three optimized runs on macOS. The DNS fixture serves JSON and wire-format DNS over local TLS. The cache fixture replaces the GPUI integration and simulates three addons. Timings below are medians.

### Keep the current resolver

[Hickory 0.26.4](../../spikes/lookup-bench/results/dns.md) and Panorama both took about 34 ms on a healthy first lookup. With a stalled AAAA answer, Panorama returned IPv4 in 86 ms. Hickory defaults reached the 15 s deadline. Adding Panorama’s address-family timing and filtering rules brought Hickory to 87 ms.

When the first resolver hung, parallel Hickory queries took 36 ms against Panorama’s 1,036 ms. This configuration queried both providers for each new host, doubling the usual two questions to four. Panorama now remembers the resolver that stood in, which took the second host [from 1,035 to 33 ms](../../spikes/lookup-bench/README.md#follow-up-both-improvements) with two questions. The first host still takes 1,036 ms. The benchmark added eight crates relative to the app lockfile.

### Keep the current source cache

The standalone Moka 0.12.16 implementation waited for all addons and delivered first rows at 205 ms against 25 ms in Panorama. In this implementation, invalidating a cache entry could still leave an existing waiter with the previous account’s answer. Both hybrid implementations kept incremental delivery and dropped stale replies. The Moka LRU and plain map hybrids both delivered first rows in about 24 ms.

Sharing results via `Arc` accounted for the hybrids’ lower copying costs, and the current cache now does the same. Replaying 250 rows to one waiting player went from 63 to 0.34 µs and from 438 to 0.22 KiB allocated. Passing one answer to 10 players went from 624 to 18.6 µs. The cache itself still holds 10.3 MiB when full.

## Remaining limits

- Lead 3 is not addressed. Stage-specific reasons for zero usable rows (eligibility, HTTP status, parse failure, empty response, unsupported type) need new copy for the user. DNS failures still surface as the same connection errors.
- If a card's kind differs from the title's own type, the film page and a play started elsewhere use different keys and still make separate requests, as they did before. The party lobby looks up by video ID under any kind, as it did before.
