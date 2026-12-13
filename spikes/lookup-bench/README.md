# Hickory DNS and Moka against the current addon lookups

Does replacing the secure resolver with Hickory DNS, or the source lookup cache with Moka, make addon lookups faster or safer? Measured 12 December 2026 on an Apple M2 with 8 GB, release build, loopback only.

## Conclusions

**Keep the current resolver.** With healthy resolvers, Hickory was no faster. Its defaults wait for both address families, so one hanging family used up the app's whole 15 s connection limit. Matching the current behavior still needed our own 50 ms rule, address filter, time budget and system fallback.

**Keep the current source cache.** Moka's `get_with` delays the first rows until the slowest addon has answered, and can show the old account's rows after an account change. A hybrid fixes both, but only by keeping the progressive code we already have. A plain map in the same hybrid performed the same.

Two improvements showed up that need neither library:

1. If the first resolver hangs, the current code waits out its 1 s hedge for **every** new host. Remembering which resolver last answered would avoid that.
2. Each answer is deep-copied for every waiting play: 438 KiB and about 63 µs for a 250-row result. Putting the groups in `StreamsEvent` behind an `Arc` removes the copy. It is a small cost, since there is rarely more than one waiting play.

Both have since been made. [Follow-up](#follow-up-both-improvements) has the new numbers; everything else here describes the code before them.

## DNS

Both clients ask the same TLS server, which answers the current resolver in JSON and Hickory in RFC 8484 messages. Times are medians in ms. Each answer takes 30 ms unless the case says otherwise.

| Variant | What it is |
|---|---|
| current | `SecureDns` with its default timing |
| default | Hickory defaults, then the system resolver on error |
| tuned | Hickory with the current timeout, TTL limits, cache size, order and 4 s budget |
| policy | tuned, plus the 50 ms rule and address filter written around it |
| serial | policy, asking one resolver at a time |

| Case | current | default | tuned | policy | serial |
|---|---|---|---|---|---|
| First lookup | 34.1 | 34.6 | 34.5 | 34.5 | 33.7 |
| First lookup, 60 ms to connect | 96.3 | 97.1 | 97.1 | 97.5 | 96.5 |
| Next host, connection open | 32.7 | 32.6 | 32.6 | 32.6 | 32.6 |
| 32 hosts at once, until all finish | 51.2 | 65.0 | 65.3 | 64.9 | 52.8 |
| No answer delay | 0.076 | 0.089 | 0.089 | 0.088 | 0.088 |
| Cached (µs) | 0.55 | 3.7 | 3.9 | 3.8 | 3.8 |
| Second caller after the first gives up at 15 ms | 15.5 | 32.7 | 32.9 | 32.8 | 32.6 |
| AAAA takes 2.5 s | 87 | 2505 | 2506 | 87 | 87 |
| AAAA hangs | 86 | **15 s limit** | 3004 | 87 | 86 |
| A hangs | 87 | **15 s limit** | 3005 | 87 | 87 |
| First resolver hangs | **1036** | 36 | 35 | 36 | 3003, system DNS |
| First resolver hangs, second host | **1035** | 33 | 33 | 33 | 3004, system DNS |
| Both resolvers hang | 4001 | **15 s limit** | 3005 | 3005 | 3004 |
| Questions for one new host | 2 | 4 | 4 | 4 | 2 |

Results that aren't about speed:

- **Malformed answer from the first resolver:** the current code used the second resolver. Every Hickory setup gave up and went to system DNS.
- **Loopback address from a filtering resolver:** the current code and the policy setups rejected it. Hickory's `lookup_ip` returned it. Hickory's `deny_answers` option may also cover this; it wasn't tried.
- **Untrusted certificate:** every client refused it and used system DNS.
- **Refused connections, HTTP 500, NXDOMAIN, one family without records:** every client ended with the same addresses or the same fallback. All counts are in [`dns-outcomes.txt`](results/dns-outcomes.txt).
- **Ten callers for one host:** every client shared the work.

Hickory's advantage when the first resolver hangs comes from asking both resolvers every time. That doubles the questions, and both companies see every host name. Asking one at a time loses it: Hickory's timeout covers the whole attempt, so the second resolver was never asked.

HTTP/2 is not a reason to switch either. Cold, simultaneous lookups opened one connection per question in both clients. The [current resolver with HTTP/2 on](results/dns-http2.md) took 47 ms for 32 hosts.

| Cost | current | Hickory |
|---|---|---|
| Heap for 250 more cached hosts | 44 KiB | 516–519 KiB |
| Stripped test binary | 4.01 MB | +2.00 MB |
| Crates missing from the app's lock | – | 8 |

The app already contains some of what Hickory pulls in, such as `h2`, so its binary should grow by less than 2 MB.

## Source lookup cache

Three simulated addons answer at 20, 60 and 200 ms with 200, 40 and 10 rows of real `StreamSource` values. Every cache holds 24 lookups for 10 minutes.

| | current | Moka `get_with` | hybrid, Moka LRU | hybrid, plain map |
|---|---|---|---|---|
| First rows (ms) | 25.1 | **205** | 23.9 | 24.1 |
| All rows (ms) | 206 | 205 | 204 | 204 |
| First rows, joining at 100 ms (ms) | 0.13 | **102** | 0.002 | 0.001 |
| Lookups for 10 plays | 1 | 1 | 1 | 1 |
| Lookups when the first play leaves | 1 | **2** | 1 | 1 |
| Lookups for 2 × 10 plays that fail | 1 | 2 | 1 | 1 |
| Old account's rows after a change | no | **yes** | no | no |
| Film page opens a kept film (µs) | 0.16 | 0.16 | 0.34 | 0.21 |
| Play opens a kept film (µs) | 63 | 0.13 | 0.47 | 0.35 |
| Film not kept (µs) | 0.03 | 0.09 | 0.06 | 0.01 |
| Store one, evict one (µs) | 19.9 | 19.6 | 22.2 | 19.5 |
| One answer to 10 plays (µs) | 639 | – | 18.9 | 18.8 |
| Heap for 24 full lookups (MiB) | 10.3 | 10.3 | 10.3 | 10.3 |

- The hybrid's gains on play and fan-out come from sharing rows through an `Arc`. The plain-map control has them too.
- Putting the account in Moka's key protects the next play, but one already waiting still got the old rows.
- **Moka's default eviction is wrong for this cache.** TinyLFU often rejects a new entry in favor of frequently used ones. In the browsing traces, 67–92% of visits ended with the result already gone. A Moka version would have to choose LRU.
- LRU reused slightly more than the current oldest-first rule: 16.2 against 15.9%, 40.2 against 39.0% and 67.2 against 63.5%. With visits by popularity it was 41.8 against 36.5%, and TinyLFU led with 55.9%. These traces are invented, not recorded from use.
- After `invalidate_all`, Moka freed the rows only on the second `run_pending_tasks`. They were unreachable at once.
- Moka adds 3 crates and 0.44 MB to the stripped test binary.

## Follow-up: both improvements

Measured later the same day with the same fixtures: three full runs of the `current` variant on each side, alternating between a binary built before the change and one built after. Values are medians.

| | before | after |
|---|---|---|
| First resolver hangs, first host (ms) | 1036 | 1036 |
| First resolver hangs, second host (ms) | **1035** | **32.6** |
| First resolver hangs, questions for the second host | 4 | 2 |
| First resolver sends HTTP 500, questions for the second host | 4 | 2 |
| Both resolvers hang (ms) | 4002 | 4002 |
| Healthy, first host / next host (ms) | 34.1 / 32.6 | 34.0 / 32.4 |
| Healthy, questions per host | 2 | 2 |
| Play opens a kept film (µs) | **63.0** | **0.34** |
| Play opens a kept film, allocated (KiB) | 438 | 0.22 |
| One answer to 10 plays (µs) | **624** | **18.6** |
| One answer to 10 plays, allocated (KiB) | 4382 | 0.31 |
| 10 plays for 1 film, allocated in all (MiB) | 11.3 | 1.19 |
| Heap for 24 full lookups (MiB) | 10.3 | 10.3 |

- The first host still waits out the 1 s hedge, and so do other new hosts looked up in that same second. While the first resolver stays down, one new host every two minutes waits again to check on it. The benchmark doesn't cover that check; [`dns/tests.rs`](../../crates/panorama-core/src/stremio/dns/tests.rs) does.
- The 1.19 MiB left is the simulated addon client building each cumulative answer. The app's client also copies rows there, once per answer.
- The cache harness stops at the lookup. The copies also removed from `launch.rs`, the film page and the player aren't in these numbers.
- The hang cases have 9 samples per side, or 6 when both hang. The load average was about 3.

The recorded runs precede a review fix that discards stale DNS cooldowns after resolver switches. The [resolver tests](../../crates/panorama-core/src/stremio/dns/tests.rs) cover that race.

Tables: [DNS](results/followup/dns.md), [cache](results/followup/cache.md), [environment and source hashes](results/followup/environment.txt).

## Run it

```sh
./run.sh check   # parity tests
./run.sh         # tests, then three full runs, about 25 minutes
```

`run.sh` writes to `results/latest`, or to the folder in `RESULTS`, so the tables above stay as they are. It waits for other Rust builds and uses two jobs. It doesn't hold them off, so don't start one during a run. For a fast pass, run `target/release/dns out.csv quick` or `target/release/cache out.csv quick`. Add `variant=current` to measure only the app's code, and for DNS `case="resolver hangs"` to pick cases by name.

Full tables: [DNS](results/dns.md), [DNS over HTTP/2](results/dns-http2.md), [cache](results/cache.md). [`environment.txt`](results/environment.txt) has the machine, load, source hashes and sizes.

## What is real and what isn't

The app's code is compiled from the working tree by [`build.rs`](build.rs), which fails if a section it relies on moves. The hashes in `environment.txt` identify the uncommitted version measured.

- **Resolver:** all of `dns.rs`. The harness replaces its HTTP client with an identical one that also trusts the fixture's certificate. The untrusted-certificate case uses the original client.
- **Source lookups:** all of `source_lookup.rs` except `impl AppState` and `lookup_task`, which need GPUI. The harness stands in for those on one thread, with addons answering on others. `gpui::Task`, the quality badge and `Person` are small substitutes.
- **Parity:** the app's own 21 tests for these two files run here unmodified and pass, and 3 are ignored as in the app. The current cache and the hybrids also pass one shared contract test.
- **Hickory 0.26.4 and Moka 0.12.16** are the published crates. Shared dependencies started from the app's lock.

## Limits

- Loopback has no packet loss, real round trips or ISP filtering. Connection time is a sleep before the TLS handshake. No public resolver was contacted.
- The hang cases have 6 to 9 samples each, so they have no 95th percentile. Their times are set by timeouts and varied by a few ms.
- Other work was running on the machine, with a load average of 3 to 8. Per-run medians agreed closely; differences of 1 ms or so are noise.
- The allocation counter slightly slows code that allocates a lot, which counts against the current cache's copies.
- Not tested: Windows, DNSSEC, HTTP/3, a connection dropped while idle, real addon answers, and the running app.
- `connect_failed`, which moves a host to system DNS after a failed connection, has no Hickory counterpart here. It would still need our code.
