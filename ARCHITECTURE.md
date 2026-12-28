# Panorama native

This workspace is the foundation for Panorama's Rust and GPUI desktop app.
`panorama-core` contains shared logic without UI dependencies.
`panorama-app` provides the native shell, navigation and shared theme.

Install rustup; `rust-toolchain.toml` selects the Rust version, rustfmt and Clippy.
On Windows, install the MSVC Build Tools with Desktop development with C++
and a Windows SDK for the `x86_64-pc-windows-msvc` target.

Run these commands from the repository root:

```sh
cargo run -p panorama-app
cargo test --workspace
```

The Electron and Next.js app it replaced has been removed; this is the only app.

## Dependencies

What each crate is for. Versions live in the `Cargo.toml` files and `Cargo.lock`.

- `stremio-core` (pinned git revision, `derive`, `env-future-send`): account models, authentication, official addons and saved-state migrations, matching the Phase 0 spike.
- `reqwest` (rustls only): bounded JSON HTTP requests with HTTPS and origin-safe redirects.
- `tokio`: background core execution, FIFO persistence and blocking SQLite workers.
- `futures`: core futures and runtime event streams.
- `serde`: typed core bucket serialization.
- `serde_json`: opaque JSON bytes for saved core state and API payloads.
- `url`: API origin validation and redirect checks.
- `http`: the core Env's typed request contract.
- `chrono`: UTC timestamps required by the core Env.
- `tracing`: scoped disabled subscribers suppress upstream secret-bearing diagnostics even when the app enables tracing.
- `tiny_http` (dev-dependency): local mock Stremio API without public network access.
- `rcgen` (dev-dependency): ephemeral certificates for trusted local HTTPS redirect tests.
- `tokio-rustls` (dev-dependency): local TLS mocks that exercise redirect origin and header rules over HTTPS.
- `rusqlite` (`bundled`): the native key-value store; ships SQLite without a system dependency.
- `tempfile` (dev-dependency): isolated directories for store tests.
- `sha2` and `getrandom`: salted installation identities and OS-generated installation salt. Both reuse versions already in the workspace lockfile.
- `image` (defaults off; `jpeg`, `png`, `webp`): content sniffing, bounded decoding (4096×4096, 64 MiB), and aspect-preserving downscaling.
- `axum` (dev-dependency, defaults off; `http1`, `tokio`): deterministic HTTP test server on 127.0.0.1 with counters and explicit release gates, without public internet.
- `windows`: Win32 HWND and GDI window capture (PrintWindow), matching GPUI's resolved version.
- `raw-window-handle`: obtain the GPUI window's HWND without platform assumptions.
- `png`: encode debug window captures on a background executor.

mpv host (PR 3.1):

- `libloading`: Gate 1's runtime loader; no link-time mpv dependency.
- `windows`: matches GPUI and Gate 1; only Foundation, GDI (window
  class/background), LibraryLoader, Threading (window owner validation), keyboard
  window disabling, and WindowsAndMessaging features are enabled here.
- `raw-window-handle`: matches GPUI's `HasWindowHandle` contract.
- `panorama-mpv` uses standard-library mpsc channels; no channel dependency.
- `tempfile` (Windows and macOS dev-dependency): a private directory for the
  playback tests' generated media.
- `objc2`, `objc2-app-kit`, `objc2-foundation`, `objc2-quartz-core` (defaults off, macOS only): the video `NSView` and `CAMetalLayer`. GPUI already
  resolves these versions; `panorama-app` uses `objc2-app-kit` for the window number
  that `--screenshot` captures.

Media proxy (PR 3.2):

- `tokio`: asynchronous media requests, loopback sockets, cancellation, tracked tasks and virtual-time tests.
- `reqwest` (defaults disabled, `rustls-tls`, `stream`): cookie-free streaming upstream HTTP with manual redirects; no native TLS.
- `hyper` (`server`, `http1`): direct loopback HTTP server without a web framework.
- `hyper-util` (`tokio`): adapts Tokio sockets to Hyper.
- `http-body-util`: bounded streaming response bodies.
- `http`: shared HTTP methods, status codes and headers.
- `bytes`: chunk buffers and shared immutable cache data.
- `futures`: injectable asynchronous transports and streaming bodies.
- `sha2`: SHA-256 cache filenames; source URLs never identify cache entries.
- `getrandom`: operating-system randomness for 128-bit session tokens and owner names.
- `httpdate`: HTTP Retry-After and Last-Modified dates.
- `fs4` (`sync`): safe free-space, filesystem block-size and actual file-allocation queries. Owner locks use stable `std::fs::File::try_lock`.

Torrent engine (PR 4.1):

- `librqbit` (default features off, `rust-tls`): the spike-proven BTv1 engine;
  excludes its control HTTP API/client and native TLS backend.
- `tokio`, `tokio-util`: private asynchronous runtime,
  cancellable I/O, timers, and cancellation tokens; versions already in the lockfile.
- `hyper`, `hyper-util`, `http-body-util`,
  `http`, `bytes`, `futures`: streaming loopback
  HTTP/1 and Range responses; match the Phase 3 proxy's pins.
- `fs4` (`sync`): free-space/allocation-granularity queries,
  physical preallocation, and allocated-byte measurement; matches the media cache.
- `cap-std` / `cap-primitives`: safe directory-relative I/O and no-follow
  directory opens; cleanup stays anchored to verified handles.
- `same-file`: retained directory identity (Windows volume serial/file
  index; Unix device/inode), already present transitively in the lockfile.
- `getrandom`: 128-bit operating-system-random bearer tokens.
- `url`: tracker validation and magnet query encoding.
- `anyhow`: required by librqbit's storage interface; public errors
  discard library diagnostics, which can contain tracker credentials.
- `tracing`: disable upstream tracing on every private runtime thread,
  including its blocking pool, because librqbit logs tracker URLs internally.

## Addon data for PR 2.4

`panorama_core::addons` contains `mod.rs` (client, installation identity, blocking storage and cancellable delivery), `catalog.rs` (Home selection and fallback), `search.rs` (concurrent search and enrichment), `details.rs` (metadata chain and stream groups), `fallback.rs` (asking addons in order of preference, for Home and Film), `transport.rs` (core transport adapter), `sanitize.rs` (untrusted response validation), and `types.rs` (screen data and events). Tests live under `addons/tests/`; the production transport also has a local HTTPS test under `stremio/tests/addons.rs`.

After installing `PanoramaEnv`, construct `AddonClient::new(Arc::clone(&store), CoreAddonTransport).await?` on Tokio. Construction is async and fallible because the salt is initialized atomically on a blocking worker. The client retains that runtime handle so subsequent screen calls can run on a UI thread without a Tokio context; keep the runtime alive. For each screen request, pass `CoreSession::installed_addons()` when signed in, or `&[]` when signed out to use Cinemeta alone. The client never retains the installation list between calls.

- Home: `catalogs(&addons)` lists movie catalogs without required extras in account order, considering at most 100 declared catalogs per addon. Descriptors share their manifests through `Arc`; copied catalog IDs are limited to 512 bytes and display names to 300 characters. `catalog(&addons, remembered)` emits `ResourceEvent::CacheHit(Page)` before network work when a usable cached page exists, followed by `Fresh(Page)` or `Failed(FailureKind)`. It tries the selected catalog first (a removed selection uses the first current catalog), then the other catalogs in account order, then Cinemeta `top`. Each source has an 8-second deadline; failures, malformed responses and zero usable items advance the chain. Cache read failures act as misses. A cached fallback page is also available offline. `Page.catalog` identifies the actual source.
- Search: `search(&addons, query)` trims and caps queries at 100 Unicode characters; an empty query emits an empty result without requests. Planning considers at most 100 declared catalogs per addon and takes four eligible movie catalogs, four of shows and four of other kinds, respecting required extras and the 512-byte catalog ID limit. Those catalogs are all asked at once, and each answer emits the results so far, merged in account order and de-duplicated by opaque film ID, so a later answer can put cards before those already sent. An empty list, or `Failed` when no catalog answered, is emitted only once every catalog is done. Cards missing a name, artwork, director, origin or release information among the first 20 results receive the missing fields through `details()` with at most four active chains, once every catalog has answered or two seconds after the first results; a catalog that answers later still has its own thin cards among the first 20 filled, at up to 20 further requests. Each arriving cached or fresh detail updates its original position; unnamed cards are withheld until resolved. Search snapshots are `ResourceEvent::Fresh(Vec<FilmDetails>)`; queries themselves are uncached.
- Film: `details(&addons, id, preferred)` emits cached metadata, then tries the explicit preferred installation (or JSON-serialized `AddonKey` in `pref:metaAddon`), matching installed movie `meta` resources in account order, then Cinemeta for IDs starting with `tt`. Each request has an 8-second deadline and must return the requested ID and a nonempty name. `FilmDetails` includes bounded display fields, HTTPS images, HTTP(S) links and credits. Legacy director/cast fields are captured within the request before core parsing discards them.
- Playback choices: `streams(&addons, id)` queries every matching movie `stream` resource concurrently with individual 15-second deadlines. `StreamsEvent::Groups` contains account-ordered `StreamGroup`s with `Ready`, `Empty` or `Failed` states; failures are isolated. `StreamSource.stream` retains the core playback source and behavior hints, with bounded display fields and redacted debug output. Links are uncached. An unrecognized film emits `NoSources`, independently of metadata. If every stream source is offline, the only event is `Failed(Offline)`.

Home and Film ask addons in that order, but with nothing cached to show a silent one does not hold up the next. The next is asked when the last one asked fails or has said nothing for two seconds, up to six at once. A less preferred answer is used once every addon before it has had five seconds, so a slow preferred addon still wins until then; the rest are cancelled, and there is one `Fresh`, whose source is the one cached. On Home a silent addon is asked for no further catalog until it answers, and one that timed out for none at all. Each addon keeps its whole deadline alone when a cached copy was delivered, for speculative details, and for a Home catalog other than the first movie one, which the user must have picked.

Consume streams with `futures::StreamExt`. Keep cache hits visible when a later failure arrives, display retry on `Failed`, and retry by calling the same method again. Cache read errors allow Home and details to continue fetching; cache write errors follow fresh data as `Failed(Storage)`. Dropping a stream cancels its background request task and any outstanding enrichment chains. Drop screen request streams before signing out. `store.clear_on_sign_out()` advances a shared cache generation under the store lock: pending writes from earlier addon requests, including search enrichment, are discarded. Already-running writes finish before clearing, and subsequent screen requests can cache normally. No separate addon invalidation hook is needed. Transport connection errors are reported as `Offline`; fallback continues through all candidates because one unreachable addon does not establish that every source is offline.

Catalog keys are `catalog:<manifest id>#<16 lowercase hex SHA-256 chars>|<catalog id>`, hashing the persisted 32-byte random `pref:installSalt` followed by the transport URL. Transport URLs never enter keys or failure categories. Metadata uses `meta:<opaque film id>` and stores the source `AddonKey` alongside `FilmDetails`; entries from removed installations are ignored (the built-in Cinemeta source remains available for `tt` IDs). `Key::meta` accepts 200 Unicode characters, including up to 800 UTF-8 bytes. Film IDs reject `/`, `?`, `#`, control characters and whitespace; the core encodes resource paths.

The salt survives `store.clear_on_sign_out()` as a preference: it contains only random bytes, stabilizes local identities across launches and accounts, and stores no URL or account information. Sign-out deletes all catalog and metadata entries. Preference values should be written on a blocking worker, as with the rest of the store API.

The production adapter bounds encoded request URIs before invoking the core's infallible request builder. All addon fake tests run with Tokio paused time and no public network. Review coverage includes:

| Review focus | Tests |
| --- | --- |
| 1: Home fallback | `home_falls_back_when_first_addon_is_slow_down_or_junk` (slow/down/invalid JSON), `home_never_blank_while_cinemeta_works` (wrong shape/empty/unusable) |
| 2: unknown film | `unknown_film_shows_details_with_no_sources_state` |
| 3: offline launch | `offline_launch_shows_cached_catalog_then_offline_error`, `offline_launch_with_empty_cache_reports_offline_only`, metadata/search/stream offline tests |
| 6: removed selection | `removed_remembered_catalog_falls_back_to_first` |
| Search | `search_queries_at_most_four_search_capable_catalogs`, `search_fills_first_twenty_thin_results_four_at_a_time`, ordering/de-duplication/query-bound and cancellation tests |
| Metadata/streams | `details_chain_prefers_meta_addon_then_matching_addons_then_cinemeta`, `streams_grouped_by_addon_in_account_order_with_failures_isolated` |
| Security | `spoofed_addon_id_cannot_poison_another_addons_cache`, `cache_keys_and_errors_never_contain_transport_urls`, `non_https_images_dropped_and_oversized_fields_truncated`, `film_id_validation_rejects_path_injection`, byte/list-cap and sign-out/salt tests |
| Production adapter | `core_addon_transport_encodes_opaque_ids_preserves_credits_and_enforces_fetch_cap` (local HTTPS only) |

## App shell

Run `cargo run -p panorama-app -- --reduced-motion` to disable route transitions.
The app has one dark theme. Captures, preview fixtures and party automation
(`args::CaptureArgs`) are in debug builds, and in a release build only with
`cargo build --release -p panorama-app --features capture`; a shipped build answers their
flags with "Unknown argument". It keeps `--open-url`, opened links, `--data-dir`,
`--play-file`, `--size` and `--synthetic-panic`.

```sh
target/debug/panorama --screenshot home home.png
target/debug/panorama --screenshot search:arrival search.png --size 1280x800 --reduced-motion
```

Screenshot sizes use logical pixels and respect the 960x600 window minimum.
On Windows capture calls PrintWindow with PW_RENDERFULLCONTENT on the window, so
windows that cover Panorama stay out of the PNG. Capture and PNG
writing run off the UI thread, after a settled frame and at least 1600 ms.

Every `--screenshot` invocation checks the shell's inherited GPUI text style at
400/500/700. It fails with a non-zero exit if the resolved family or the bundled
faces' M advances differ.

The typeface is Aspekta (SIL OFL 1.1, static 400/500/700 faces, licence in
`assets/fonts/OFL.txt`). Its faces name their weights with numbers, so DirectWrite files
each one under its own family: `Aspekta 400`, `Aspekta 500` and `Aspekta 700`. Set weights
with `assets::Weighted::weight` or `assets::weighted`, never `font_weight` alone, so the
family follows the weight; other platforms use the single family `Aspekta`.

The app modules are `main` (startup), `args`, `app`, `router`, `titlebar`,
`sidebar`, `button`, `routes/{home,search,film,player,addons}`, `theme`, `motion`,
`assets`, and `debug/screenshot`. History stores 100 entries; the eight most recently visited
views retain their entities and scroll handles. Older entries remount on revisit.
Interrupted motion resumes from the sampled opacity and offset. The macOS
38px caption keeps system traffic lights and native titlebar dragging; it has
not been run on macOS.

Search is its own route: `routes/search` owns its query field and shares `film_grid` with Home. The sidebar's Search item, `/` and Ctrl+K all go through `AppShell::go`. `routes/film{,_data,_actions,_view,_images}` start details and sources together; the first ready URL/info-hash stream is the Play target and is handed to Player through `AppState::playback.selection`. Home's hero play button opens Film with an `AppState::play_intent`, so playback always goes through Film's sign-in gate and source selection. `film_display` owns the primary-button table, quality badges and rating rule; `a11y` owns polite status nodes. Capture flags include `--signed-out`, `--no-sources`, `--film-loading` and `--film-resume`; routes `search:<q>`, `film:<id>`. `CoreSession::set_watchlisted`/`is_watchlisted` toggle the account library. The original (native) film title is not shown because addon metadata sanitising does not carry it.

Series and anime share all of this. `FilmDetails.kind` is the item's own type and `CatalogRef.kind` the catalog's, and they can differ: Kitsu lists `anime` catalogs of `series` items. `Route::Film` carries the kind so every addon request does. Episode ids are the addon's `Video.id`, never composed. A show's page settles on one episode (`routes/film_episodes.rs`), the one in progress or the one after the last watched, and looks up that episode's sources. `Route::Player` keeps the title id and `PlaybackSelection.video_id` names the episode, so progress lands on the show with the episode in `video_id`. stremio-core writes the watched bitfield during playback; `watched_episodes` reads it in the core's own order. `routes/player/up_next.rs` offers the next episode in the last 30 seconds and counts down after the end.

The component theme is synchronized through `Theme::change` then `Theme::update`
so its solid colors, renderable tokens and Base projection agree. Mapped tokens:
background/foreground/border, accent/foreground, muted/foreground,
popover/foreground, ring, selection, scrollbar/thumb/hover, button/foreground/
hover/active, primary/foreground, secondary/foreground/hover/active,
danger/foreground, input, caret and skeleton. Component fonts use Aspekta;
component radii are zero because the CSS supplies no general radius.

GPUI provides Windows caption hit-test areas (including snap layouts) and
keyboard click activation for focused controls. Raw SVG elements require an explicit
text color; parent text color is not inherited, so caption icon hover uses group hover.
Windows application activation is a no-op, so debug captures activate the window
explicitly. Frame callbacks have no current view; animation requests must be made
during rendering. Its text-input focus query is component-owned, so future custom
text inputs should register with that facility or extend the app's Backspace guard.
Tracked focus handles own their Tab eligibility; element tab_stop settings do not
update those handles. Bound Tab actions bypass raw key handlers, so a keystroke
observer updates focus visibility. GPUI clears keyboard modality on mouse movement;
the shell keeps focus rings visible until pointer-down, matching Electron. Rings use
border overlays because GPUI drop shadows fill transparent control interiors.

## Images

`panorama_core::images` exports `ImageUrl`, `ImageTarget`, `ImageRequest`,
`ImageLoaderOptions`, `ImageLoader`, `DecodedImage`, and sanitized `ImageError` kinds.
`ImageLoader::new` synchronously rebuilds/prunes its disk index; construct it off the
UI thread, then call async `load` and `clear` in a Tokio runtime. Decoding, resizing,
and cache I/O run on blocking workers. Same-URL loads share acquisition and decode;
dropping the last interested future cancels a pending download.
At most six originals are read, decoded or held at full size at once, and nothing waits for
the network while it holds one of those places, so a silent host never delays pictures on
disk. Each host gets at most six downloads (`max_concurrent`) and all hosts together 18, so
one or two silent hosts leave room for the rest. `load_as` with `Priority::Selected`, used
for the page being opened, skips that line.

The dedicated cache stores original encoded bytes at
`<cache_dir>/<first two hash digits>/<SHA-256(normalized URL)>`. Same-directory
temporary writes are atomically renamed, not flushed to the drive: a file a power cut
damages fails to decode and is fetched again. An in-memory index is rebuilt on startup,
before evicting, and when the lock file's revision shows that another process added or
removed files. Modified times, touched on reads, provide restart-safe LRU order.
Overflow evicts oldest files until at most 90% of the disk budget remains; startup
also enforces a lowered budget. Originals larger than the budget are decoded without
retention. A corrupt disk hit is deleted and fetched once.

The persistent sibling `<cache_dir>.images.lock` contains a clear generation and a
file revision, and serializes cache reads, publication, eviction, and clearing across processes.
Readers close image handles before releasing it, so Windows deletion waits for
cooperating readers and cannot invalidate their reads. `clear` empties the cache
directory and prevents downloads that observed an earlier generation from inserting;
the sibling coordination file stays in place. Abandoned temporary files are cleaned
under that lock. Use a dedicated directory with the user's normal profile ACLs.

Image tests cover URL validation/redaction; generated PNG/JPEG/WebP decoding,
RGBA channels, aspect ratio and no upscaling; original-byte reuse and offline restart;
Content-Length and chunked streaming caps; content sniffing, decoder limits, malformed
images and HTTP status; HTTPS-only redirects and the five-hop boundary; single-flight,
download concurrency and cancellation; LRU budget/read touches/restart; concurrent
loaders and a second-process Windows-safe read/clear; corrupt-hit recovery; paused-clock
timeout; clear during downloads; zero-budget retention and abandoned temporary cleanup.

The GPUI adapter remains separate: own a byte-bounded memory LRU of `RenderImage`s,
convert straight RGBA8 to BGRA, and call `cx.drop_image` on eviction. Avoid synchronous
logging or file work on the UI thread, as established by Phase 0 Gate 2.

`tint::dominant` runs in the same off-thread step as that conversion and each
`CachedImage` keeps its result. `ImageCache::tint` reads it by URL, so the film page
opens on its card's color while the backdrop loads. Tints live and die with the LRU.

Search shows results as addons answer, so a slow one can put cards before those on screen.
`Search::land` scrolls by the rows added above the focused card, or else above the first row in
view, and holds the new list while a card that would move is lifted or zooming. The loader stays
until there is a film to show or the search has ended.

Clicking a Home, Search or festival card grows its artwork to the window over the mounted grid
(`zoom.rs`) and mounts the page when it lands, on the same frame as the page's own backdrop. Back returns
to the grid at once and shrinks the page's banner onto the card at rest; a window resized in
between has no card to land on, so it just returns. The zoom is one reversible tween: Back
during the climb turns it around without the page ever mounting, Back during the descent is
swallowed, and a click on the descending artwork sends it back up. The card landed on keeps
its caption hidden for a second (`Quiet` in `AppState`), then fades it in.
The film page opens on the card's still, or its color while the still loads, and holds
there until details, logo, foreign title and the first playable source are in, then fades
them in together. The scrims belong to the still, so a bare color has none. Addons answer sources
independently and later ones join after. With none playable it waits for them all, so
past `REVEAL_LIMIT` the page shows without them. Resting on a Home or Search card warms that film (`prefetch.rs`):
details land in the store and artwork on disk, so the page opens from cache and
revalidates. A longer pause starts the film's source lookup (`source_lookup.rs`), one
at a time, kept in memory for ten minutes and joined by the page. Links never reach disk.
TMDB `original` images are requested at `w780` or `w1280` when their slot allows.

Catalogs and the Search route apply `only_released`: films dated after today, named
for a later year, or undated in a list that has dates elsewhere are hidden. A list with
no dates at all is left alone. Festival pages skip it, so screened films stay reachable.
`next_skip` counts the addon's raw list, so paging is unaffected.

The film page scrolls over a fixed backdrop. GPUI has no blur, so `ImageCache` bakes a
small blurred copy off-thread (`request_blurred`) and the page crossfades to it by scroll
position. Film pages take a missing original title from Wikidata (`CreditsClient::original_title`),
only when that title is not an English one, and keep the answer under `meta:foreign|`.

## Home and account services

`--fixtures` uses the nine Electron preview films and `preview@panorama.local`,
without network or persistent storage. Screenshot mode implies fixtures. Capture
options are `--scroll <delta|end>` (repeatable), `--hover-first-card`,
`--focus-first-card`, `--open-account-menu`, and `--open-sign-in`.
`--fixtures --bench-scroll` measures five seconds of scrolling through 200 cards;
frame-completion results go to the background diagnostics channel.

`services` creates two named Tokio workers before GPUI starts. Storage and image
cache initialization run on blocking workers. `app_state` consumes futures mpsc
channels from Tokio catalog, authentication and CoreSession subscription jobs;
dropping a GPUI consumer aborts its producer. Profile/addon changes refresh Home,
retaining cached cards until fresh data arrives. Startup errors expose Reload
Panorama; store lock contention opens the single-instance error window.

`sidebar`, `account_menu`, `login`, and `transition` own fixed chrome, modal focus,
and reversible motion. There is one dark `Theme`; `button` is the only pill and round
button. `routes/home` retains scroll and keyboard state and picks the hero and
Continue row with the pure `home_lineup`; `continue_watching` holds the in-progress
films and their details. `film_grid` virtualizes fixed-height rows; `hero`,
`continue_row` and `film_card` paint the artwork layouts. `home_layout` fits grid
columns to the content column.

`image_cache` requests physical sizes rounded up to 64 px, starts every visible
picture's load at once (up to 128; the loader limits downloads and memory), and
cancels futures that leave the viewport. Its shared 160 MiB pixel LRU
calls `cx.drop_image` on replacement, eviction, and teardown. Disk originals use
`<store directory>/cache/images` with a 512 MiB budget. RGBA pixels are converted
to **straight BGRA8**, retaining alpha: GPUI's `src/assets.rs` documents
BGRA and `src/platform.rs` swaps R/B without premultiplication;
`vendor/gpui_renderer_d3d11/src/directx_renderer.rs:1560-1563` uses SRC_ALPHA blending.
Scrims over artwork are GPUI linear gradients (`theme/scrim`). Bundled
`fixture://` stills resolve only in fixture runs. Poster saturation is omitted
because GPUI has no saturation filter. Explicit `--reduced-motion` disables
transforms and makes transitions instant; this GPUI version exposes no OS reduced
motion preference.

Home paging requires the core `catalog_next` API and page cursor fields. Core also
preserves bounded legacy catalog director/country fields that Stremio's typed
preview drops. Paging tests verify raw skip offsets, terminal empty pages, and
preservation of the first-page cache; fixture/layout/lineup/error/cache tests live
in the app crate.

## panorama-mpv (PR 3.1)

`panorama-core` remains independent and unsafe-free. The new library contains:

| Module | Responsibility |
| --- | --- |
| `player.rs` | Safe command API, event worker, asynchronous close and teardown deadline |
| `types.rs`, `error.rs` | Copied public values and static sanitized errors |
| `options.rs` | mpv initialization options per platform |
| `events.rs` | Owned node parsing, track/device lists and buffering snapshots |
| `subtitle.rs` | mpv fallback subtitle preference batch |
| `ffi.rs`, `ffi/{nodes,receive}.rs` | Dynamic C ABI and copying event payloads; unsafe confined here |
| `win32.rs`, `win32/preview.rs` | Retained child HWND and standalone preview; unsafe confined here |
| `macos.rs` | Metal-layer `NSView` below GPUI's view and the `panorama-macvk` surface descriptor; unsafe confined here |

The crate inherits workspace lints, allows unsafe only in the FFI, Win32 and
macOS modules, and denies `unsafe_op_in_unsafe_fn`. Every unsafe block explains
its safety conditions. No DLL, import library, or generated media is tracked.

### Public API and PR 3.3 integration

1. On an application background thread, call
   `Mpv::load_library(Some(install_dir)) -> Result<MpvLibrary, MpvError>`.
   `None` selects the executable directory. The full canonical
   `libmpv-2.dll` path is loaded with `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR |
   LOAD_LIBRARY_SEARCH_DEFAULT_DIRS`; PATH is never searched for that DLL.
   Required symbols are resolved once, and client API major 2 is required.
   DLL dependencies must also be packaged appropriately; no global DLL-search
   configuration is changed.
2. On GPUI's window thread, call `VideoSurface::from_window(&window)` (or
   `create(HWND)`), set its client-relative physical `PhysicalRect`, then show
   it. Update bounds on resize/DPI/fullscreen and hide it when appropriate.
   The surface is disabled and uses `WS_CHILD | WS_CLIPSIBLINGS |
   WS_CLIPCHILDREN`, at `HWND_BOTTOM`, underneath the DirectComposition controls.
   Keep DirectComposition enabled and GPUI's window/root transparent over video;
   opaque fills should be confined to the controls.
3. Call `library.create(PlayerOptions { wid: Some(surface.raw_window()), extra })`.
   This returns a `Player` immediately; `Ready` confirms initialization, and
   `Error` followed by `Shutdown` reports startup failure. This asynchronous
   readiness is intentional: synchronous initialization can block on mpv.
4. Take `player.events() -> Result<Receiver<PlayerEvent>, MpvError>` once, poll
   from a background task, update player state, then call `cx.notify()`.
   The Result reflects std mpsc's single-consumer receiver (second call is
   `EventsTaken`). `load`, `stop`, `set_pause`, `seek` (Absolute/Relative exact),
   `set_property<T: MpvValue>` (names in `PROPERTIES`), `toggle_pause`, `set_audio_track`, `set_subtitle_track`,
   `set_volume` (0..=100), and `set_subtitle_style` enqueue owned arguments.
   Track IDs are positive i64; `None` disables the stream. Property scalars
   support bool, i64, finite f64, String and &str. Queue acceptance is synchronous;
   mpv operation failures arrive as sanitized `Error` events. Requests wait for
   async replies before the next request, including subtitle preference batches.
5. Feed the proxy policy from `DemuxerCacheState`: `buffered_seconds`,
   `buffering`, `paused`, and `playback_speed` map directly to PR 3.2's
   `BufferingSample`. `input_bytes_per_second * 8 / 1_000_000` supplies an mpv
   download-rate fallback. Prefer the proxy's measured `download_mbps`; the
   proxy supplies `source_mbps`, `transfer_demanded`, `throttled`, and `now_ms`.
   Forward bytes and cache-end time are also available for diagnostics.
6. Stop playback before closing the proxy session, then call `player.close()`.
   Poll its completion off GPUI and retain the parent until actual `Shutdown`.
   Release the surface and continue pumping posted child-window destruction.

Events include time-pos/duration (Option for unavailable values), pause,
paused-for-cache, cache-buffering-state, cache measurements, hwdec-current,
complete typed track lists, audio-device lists, subtitle cue properties,
end-file (EOF/stop/quit/error/redirect/other with playlist entry ID), sanitized
errors, readiness and shutdown. C event memory is copied before the next wait;
no pointer escapes. The event channel is unbounded; PR 3.3 must drain it promptly.
Never log load URLs, especially debrid URLs and loopback session tokens.
Error and end-file diagnostics contain only static kinds, never raw mpv error
strings or log messages. The crate does not subscribe to mpv logs.

### mpv options

`OPTIONS` in `panorama-mpv/src/options.rs` is applied in order before
initialization, one list per platform; `extra` overrides follow `wid` (the child
HWND on Windows, the video view on macOS).

The best-effort options tolerate older compatible runtimes. Defaults deliberately
keep `keep-open=yes`; EOF integration tests override it to `no`.

### Threads and shutdown

| Thread | mpv calls |
| --- | --- |
| App startup background thread | `mpv_client_api_version` after DLL/symbol loading |
| Dedicated event thread | `mpv_create`, `mpv_set_option_string`, `mpv_initialize`, `mpv_observe_property`, `mpv_command_async`, `mpv_set_property_async`, `mpv_wait_event` |
| Command caller, including GPUI | Only `mpv_wakeup`, documented thread-safe and non-blocking in packaged `include/mpv/client.h` |
| Dedicated teardown thread | `mpv_terminate_destroy`, after joining the event thread |

Idle `mpv_wait_event` timeout is 50 ms. Wakeup uses a retained weak handle under a
try-lock; it never waits on the caller. Teardown disables wakeups while retaining
the final handle, so no wakeup can race destruction. Every playback command and
property set uses mpv's async API; the caller never waits for the playback core.

`close(self)` and Drop signal the event thread and wake it. The event thread
queues `stop`, exits, and is joined by the teardown thread. That thread calls
`mpv_terminate_destroy` with the library and child-window lease retained, then
releases the child lease. Its last release destroys the HWND on its owner thread
or posts a private destruction message to that thread. A surviving surface
wrapper intentionally retains the HWND until its own Drop.
The child procedure records `WM_NCDESTROY` in shared lease state, so destroying
the parent invalidates surviving leases. Posted destruction carries a unique
lease token to protect against HWND reuse before message dispatch.

`close` returns a completion receiver immediately. A separate deadline worker
waits at most two seconds for join plus teardown. On expiration it reports
`Err(ShutdownTimeout)` and an `Error(ShutdownTimeout)` event; it never kills a
thread, unloads an in-use DLL, or destroys a window underneath mpv. The detached
teardown thread retains those resources until mpv returns (possibly until process
exit for a stuck driver). Actual `Shutdown` arrives only after teardown returns;
keep the parent and its message loop alive until then. Drop uses the same path
and discards the completion receiver. No GPUI thread joins or waits.

### Subtitles

The retired Electron host's `PanoramaSubtitleBridge` extracted cues and its web
renderer drew ordinary text with renderer preferences.
Bitmap and authored ASS subtitles fall back to mpv. Renderer CSS padding, radius,
line height, font size and opacity have no direct mpv preference port. PR 3.3
owns custom cue styling and must explicitly choose `sub-visibility`; this host
keeps mpv subtitles visible by default so unsupported tracks retain their layout.
Only the cue properties `sub-text`, `sub-start/full` and `sub-end/full` are exposed
for a future bridge. This is not a port of the Electron bridge's authored-ASS
classification or playback/selection/seek generation filtering; PR 3.3 must retain
mpv rendering until it can handle those cases safely.

`set_subtitle_style(SubtitleStyle)` supplies the mpv fallback options of the
retired Electron app, with the font now `sub-font=Aspekta 400` (name ID 1 of the bundled face),
`sub-border-style=background-box`, `sub-border-size=0`,
`sub-shadow-offset=10`; optional `sub-fonts-dir` comes from line 122. It also
accepts the shared protocol's scale, position, delay, text/background/outline
colors and bold flag. Renderer-only preferences belong to the player screen.
Colors use [mpv's alpha-first hex syntax](https://mpv.io/manual/stable/#options-sub-color):
the default background is `#AD000000` (black, approximately 68% opaque).

### Validation and playback example

Run from the repository root:

```powershell
$env:PANORAMA_LIBMPV_DIR = 'D:\codeOS\panorama\.cache\panorama\windows-libmpv\current'
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo run -p panorama-mpv --example play -- <file-or-url>
```

The example creates a plain Win32 window with no GPUI dependency, prints active
hwdec and sanitized end/error kinds, and pumps messages throughout asynchronous
close. No input path or URL is printed. macOS loads the runtime too (see
"Playback on macOS"); other platforms compile the library and report
`UnsupportedPlatform` when loading. Surfaces are cfg-gated per platform.

Integration tests use the environment variable explicitly, with null audio/video
outputs, on Windows and macOS. They print a skip note if it is absent. Each run
writes a short Y4M video and WAV tone into a private temporary directory, which
every libmpv build demuxes without network access. Tests exercise clock, pause,
absolute/relative seeks, typed video/audio tracks, EOF, redacted unreachable-URL
errors, close both after error and during load, and rejected extra options.
Pause checks require prior clock advancement, then a 500 ms pause after which
the first resumed clock reading is within 0.1 s of the last paused one. Pending-load shutdown waits for a local server to receive
mpv's HTTP request, then keeps the connection unanswered through close; completion
must arrive within two seconds plus 250 ms scheduling tolerance, with `Shutdown`
and no URL or session token in event/error text.

Verified on Windows on 2026-10-11: workspace fmt, strict Clippy and locked tests
passed (56 tests total, including 16 panorama-mpv unit tests and all three libmpv
integration tests; none of those integration tests were skipped). The final
library and all targets also passed a Linux `cargo check` with
`--target x86_64-unknown-linux-gnu`. The standalone example created its Win32
window with generated lavfi input and exited 0 after WM_CLOSE. This hidden-window
probe did not visually assess playback or certify H.264/HEVC hardware decoding.

## Native media proxy

`panorama_core::media` ports the Electron range proxy, cache, validators, retries,
manual redirect transport and buffering policy. See
[`panorama-core/MEDIA_PORT.md`](crates/panorama-core/MEDIA_PORT.md) for the test
mapping, refresh contract and Phase 3.3 player integration.

The source Play would start with is opened ahead of it (`playback/preload.rs`): after a second on
a film page, and for the next episode while Up Next shows. `MediaProxy::warm` loads its first three
chunks (one for a resume) and its last over one connection, about 8 MB, and the play takes that
session over, even before the host has answered. Only a link the provider is known to have is
opened, since asking for another starts a download on the account. Nothing is opened ahead in a
watch party or with the Compatibility profile. `playback.log` says `preloaded` when a play took
one over. `http_transport_bench --preload` measures the wait from Play to the first picture.

## Torrent engine (PR 4.1)

`panorama_core::torrent` is UI-free. `source.rs` validates addon hashes and trackers;
`engine.rs` owns the public lifecycle; `opening.rs` resolves metadata, chooses
files, reuses torrents, and evicts inactive entries; `directory.rs` retains cache
directory handles and verifies ownership; `cache.rs` implements librqbit's storage interface; `stream.rs` owns leases,
readers, and stats; `server.rs` serves authenticated Range requests; `runtime.rs`
owns the private runtime and teardown. Tests use real, locally created torrents
and a seeder on 127.0.0.1 with DHT, trackers, and LAN discovery disabled.

Public entrypoints are `TorrentSource::from_stream`, `TorrentEngine::new`,
`TorrentEngine::open(source, CancellationToken)`, `TorrentStream::stats`,
`TorrentStream::close().await`, and `TorrentEngine::shutdown().await`.
`new` is synchronous and performs no I/O; options are validated at `open`.
Invoke the asynchronous lifecycle methods on a Tokio runtime.
`TorrentOptions { cache_dir, ..Default::default() }` sets a cache **root** whose
parent exists. The root is created or reopened without following links (a
symlink, junction or reparse point is refused). Each launch creates a fresh
random-token child under it, which is the engine-owned cache; at start the engine
best-effort sweeps other token-named children left by crashed launches (a live
instance's files stay open, so they survive on Windows) and never touches other
entries. Shutdown or idle teardown removes the child, and the root if empty.
Defaults are 10 GiB of allocated cache data, five minutes idle, 45 seconds for
metadata/initialization, 60 seconds for first payload, and 1 MiB/s upload.
The metadata and first-payload deadlines share the public open's origin,
including lazy startup and waiting for idle teardown, rather than adding
45 and 60 seconds. Cancellation applies throughout open and the returned lease.

HTTP binds 127.0.0.1 on an OS-assigned port. URLs use `/torrent/<32 hex digits>`;
requests require that token, an exact single Host header, origin-form URI, and a
loopback peer. GET/HEAD and single byte ranges (including suffixes) are supported;
multipart/malformed ranges and unvalidated If-Range fall back to the full file.
At most eight HTTP readers share one torrent. By default no incoming TCP/uTP
peer listener exists and UPnP/LAN discovery/persistence are disabled.
An explicit `listen_port` enables IPv4 TCP on that port (0 selects a port),
with UPnP still disabled. If both library sessions are needed, the first owns
this listener; the other is outbound-only to avoid binding the same port twice.
DHT-allowed discovery uses DHT without persistence and an
ephemeral UDP socket on 0.0.0.0. librqbit cannot express an outbound-only DHT
socket; absence of a peer listener is not a guarantee about Windows Firewall
prompt behavior. No firewall rules are installed.

### Source privacy and discovery

A `tracker:` source without a matching, valid `dht:<hash>` marker is possibly
private. Its unresolved magnet is resolved in a separate lazy Session with
`SessionOptions.dht = None`; that session remains DHT-disabled for playback,
even if metadata later proves public. An explicit matching DHT marker permits
DHT. With neither trackers nor a DHT marker, DHT is permitted because there is
no other discovery method. Invalid `tracker:` entries still suppress DHT; a
marker for another hash does not authorize this hash. Markers are scanned before
the 20-tracker cap. Existing resolved entries can be reused: librqbit then knows
the metadata's private flag. Explicitly authorizing DHT for a private magnet can
expose its hash and the caller's IP before metadata is learned. Trackers also
learn the hash and IP; tracker-only discovery does not provide anonymity.
Upload limits apply to each library session; the two sessions share the disk
budget and HTTP service and stop concurrently.
Tracker-only metadata discovery still needs a peer willing to serve metadata.
The bundled seeder refuses `ut_metadata` requests for private torrents
(`src/torrent_state/live/mod.rs:1083-1098`); such peers can yield a bounded
`MetadataTimeout`. The local tracker-only regression therefore uses public
metadata behind a possibly private source, and keeps DHT disabled after resolution.

Installed `librqbit` evidence (paths relative to that registry package; line numbers are
from when it was read):

- `src/session.rs:244-294`: `AddTorrentOptions` includes `disable_trackers` and
  `peer_opts`, but no per-torrent DHT override. `src/peer_connection.rs:71-81`
  restricts `peer_opts` to connection/read-write/keepalive timeouts.
- `src/session.rs:394-428`, `:606-634`: DHT is configured on the Session;
  `dht = None` creates no DHT instance. `disable_trackers` disables trackers,
  not DHT (`:1553-1564`).
- `src/session.rs:1230-1259`: an unresolved magnet has `private = false` and
  creates its peer stream before resolving metadata, including in list-only mode.
- `src/session.rs:1537-1543`: non-private discovery calls DHT `get_peers`;
  an announce port is passed when announcing. `:1511-1524` uses known metadata's
  private flag on managed-torrent resume.

The local tracker test supplies compact loopback peers with no injected peers,
reads the seeder's media, asserts a DHT-disabled session, and observes no UDP
bootstrap traffic. No public tracker or bootstrap endpoint is used in tests.

### Download policy and installed `librqbit` source evidence

Paths below are relative to the Cargo registry's `librqbit` directory,
not upstream HEAD or our patched copy in `vendor/librqbit`:

| Source | Behavior used |
| --- | --- |
| `src/session.rs:244-294`, `:1298-1308` | Initialize paused with `only_files=[chosen]`; list-only metadata fetch writes no payload. |
| `src/session.rs:1617-1625`; `src/chunk_tracker.rs:323-365` | Public `update_only_files(empty)` clears the ordinary selected-file download queue. |
| `src/torrent_state/live/mod.rs:819-835` | Active streams of unselected files still need peers, even with no selected background files. |
| `src/torrent_state/streaming.rs:29-50`, `:337-381` | Every FileStream registers its position and prioritizes a fixed 32 MiB lookahead, rounded to pieces. |
| `src/piece_tracker.rs:136-160` | Streaming priorities precede the ordinary queue; clearing that queue avoids the spike's whole-file fallback. |
| `src/chunk_tracker.rs:254-270`; `src/piece_tracker.rs:104-111` | Broken/in-flight pieces can be requeued. Clear the background queue again before each new reader/resume. |
| `src/torrent_state/live/mod.rs:1320-1335`; `src/torrent_state/streaming.rs:361-374`; `src/session.rs:1522`, `:1610-1614` | Disconnects can leave peers marked not needed across the reader-registration gap. Public pause/resume rebuilds discovery with known peers. |
| `src/storage/mod.rs:142-191` | Public storage write/length/take hooks allow a write-time byte cap without forking. |
| `src/session.rs:1108-1118` | Magnet trackers come from the URI, so filtered addon trackers are encoded as `tr`. |
| `src/session.rs:1059-1075` | Stop cancels/pauses then sleeps one second; no join handles are exposed for all session tasks. |

The chosen file is initialized as selected, then the ordinary queue is cleared
before registering an HTTP reader and resuming. Other files are never opened for
playback unless another lease explicitly chooses them. The torrent pauses when
no reader is active (50 ms monitor interval), including between open's one-byte
availability probe and mpv's first request. Multiple readers have independent
positions and 32 MiB lookaheads. Reader changes retain a healthy live generation;
pausing during librqbit's piece verification can strand a received piece before
it is marked verified. Its piece requester observes the updated stream queues
on subsequent requests, its five-second idle wake, or as soon as a reader waits
for a piece. That and several peers sending one piece are changes of ours, see
`vendor/README.md`. With no connected or connecting
peers, the monitor also retries at most every 500 ms without extending the
no-peers deadline. Pieces can overlap neighboring files, and seeks,
failed pieces, and in-flight requests retain work from earlier windows. This is
not a strict current-position-only download guarantee; the storage cap is the
unconditional bound on engine-owned cache payload allocation.

The lookahead regression keeps a direct reader stationary at 4 MiB in a
64 MiB local torrent, waits for the lookahead to fill and settle, and checks a
two-second plateau while the reader is still registered. Its ceiling is
4 MiB + 32 MiB + one 64 KiB boundary piece. The seeder's test limit is
32 MiB/s to shorten transfers without shortening the plateau observation.
Removing the ordinary-queue clearing is tested as a deliberate mutation; the
previous read-and-close check could pass because closing paused the torrent.

With a nonreading client keeping its reader alive and an **8,388,608-byte cap**,
the engine stopped at **8,388,608 allocated bytes** and **8,323,072 verified bytes**,
receiving **8,388,608 to 8,404,992 bytes** across two runs (0 to 16 KiB of network
payload beyond the cap, including redundant transfers), with **zero disk
overshoot** and `stats().error == Some(Disk(Full))`. These are local-seeder
measurements, not speed or peer-availability promises for public swarms.

### Cache and teardown guarantees

Media is stored as fixed 64 KiB blocks, identified by file index and block number;
a distant seek does not create a giant sparse file. A shared mutex reserves the
allocation-granularity-rounded charge **before** each new block. `fs4::allocate`
preallocates its storage, `allocated_size` verifies the charge, and writes only
overwrite that reserved extent. Unexpected allocation sizes are rejected;
compressed/sparse allocation schemes are not supported. The budget counts
allocated file data, including unfinished/unverified pieces and block padding,
not logical torrent length; filesystem bookkeeping is outside this data budget.
Free space is checked before adding a torrent and before every new block.
Before adding, the engine makes room for up to one 32 MiB window (or the smaller
file/cap) by evicting whole inactive torrents in LRU order when either the cache
budget or filesystem free space is insufficient. Open leases and active
readers cannot be evicted. A rejected write records `Disk(Full)` immediately,
and library fatal-error handling or the monitor stops fetching. Already received
network payload can exceed the disk cap; it cannot allocate another cache block.

Cache creation retains a no-follow directory handle immediately after creation;
no canonicalized replacement target is adopted. Reparse points (Windows file
attribute 0x400) and Unix symlinks are rejected. Before cleanup, the path entry
is opened without following links and compared with the still-open identity
handle (volume serial + file index on Windows; dev + ino on Unix). Contents are
removed relative to those verified directory handles; each nested directory is
verified before recursion and again before its final empty-directory removal.
No path-based `remove_dir_all` is used. Windows handles deny delete sharing,
preventing rename/replacement while owned; tests exercise that denial and reject
an inserted junction without touching its external sentinel.

A disposable Windows demonstration of the old sequence created `cache`, replaced
it with a junction to `external`, canonicalized it, then recursively deleted the
adopted path: the external sentinel disappeared. Identity replacement likewise
made the old cache-retirement regression incorrectly return success.
Residual risk: creation and first no-follow open are separate OS operations, so
an ordinary directory substitution before identity capture is not atomic.
Concurrent mutation can make cleanup fail and leave cache data behind. The final
empty-directory removal follows closing its handles; a replacement at that
point can only cause failure or removal of an empty directory, not recursive
deletion of the replacement's contents. Keep the cache parent application-owned.

Initialization is coordinated per hash. Metadata, initialization, and first
payload waits do not hold the global torrent-state lock, and initializing hashes
cannot be evicted. A cancelled initializer releases its gate and operation count.
An inactive entry with `NoPeers` clears that playback error and progress/retry
clocks on its next open; readers and active leases retain their current errors.
The local test pauses the seeder, records `NoPeers`, closes, resumes the seeder,
then reopens and reads a previously unavailable distant range.

HTTP reads wait through seeks while peers are live or connecting, or received
payload keeps progressing. `NoPeers` requires no live or connecting peers and a
full configured window without received-byte progress. Pauses, reader resumes,
new readers, and seeks reset that window; automatic peer retries do not. A body
failure is propagated to Hyper to abort the connection
with an incomplete Content-Length, so HTTP clients report a truncated response.
Tests that enable DHT are ignored because librqbit binds it on 0.0.0.0 and can
trigger Windows Firewall prompts. Default-run tests bind only to 127.0.0.1.

The old fixed 30 ms startup probe was reproduced with a held startup barrier:
it panicked on an absent Host. The pending-open test now waits for a local peer
connection (which proves startup and pending metadata discovery), asserts the
operation is still active, then aborts it and verifies idle cleanup.

Deliberately disabling the fixes failed the DHT-disabled-session assertion,
the cached-open deadline, reopening with `NoPeers`, the active-reader lookahead
ceiling, and the pre-shutdown UDP ownership assertion. The held-startup
demonstration also reproduced the old 30 ms probe's absent-Host panic.

Shutdown cancels opens/leases, drops the listener, gives tracked Hyper connection
tasks 300 ms to drain, then aborts and joins the remaining tasks. Library stop is
bounded at three seconds. All library work runs on a dedicated thread/runtime
with suppressed tracing, so detached async library tasks are disposed when that
runtime shuts down. Its blocking-pool shutdown has a two-second bound; librqbit
still does not provide individual task/socket join handles, and a stuck OS
filesystem operation cannot be forcibly terminated safely. The owner thread is
joined off the caller's thread. Tests verify HTTP and peer TCP port closure,
DHT UDP ownership before shutdown and rebinding after shutdown with a local
bootstrap endpoint (including receipt of its bootstrap request), release of the Session even while stream objects
remain, startup cancellation, bounded nonreading-client shutdown
(locally about one second), and removal of the directory. Drop signals teardown
without joining or blocking; explicit shutdown is needed to await its outcome.
Idle teardown also removes the cache; the next open starts a fresh session.

The player in PR 4.2 should retain the `TorrentStream`, give `url` to mpv, poll
`stats()` for peers/rates/state/error, and call `close().await` on source change.
Show `MetadataTimeout`/`NoPeers` from `open`, and `Stalled` plus `error` after
playback begins. Cancel the token to interrupt pending metadata/reads, and await
the engine's `shutdown()` on application exit. Tracker/magnet strings and token
URLs must not be logged. `TorrentStats.error` is an intentional API addition so
the player can distinguish `Disk(Full)` from `NoPeers` while both are stalled.

## Progress and presence for PR 3.4

`panorama_core::stremio::progress` (re-exported from `stremio`) ports the Electron watch-progress behaviour onto the core's own `Player` model, added to the core model as a field next to `Ctx`. Calls only dispatch core actions and never block; the core creates library items, applies the watched threshold, persists through the Env storage and syncs with the API. Like the TS runtime, everything is a no-op while signed out (`resume` is `None`, `in_library` is `false`, the others return `NotSignedIn` or do nothing).

- `resume(film_id)`: `ResumePoint { offset_secs, duration_secs }` from the library item, only when at least 30 s in with at least 60 s left (`normalizeResumeState`).
- `begin_playback(PlaybackTarget, start_secs)` loads the player (`beginPlayback`); the target carries the chosen core `Stream`, the meta addon URL (the core loads the film's meta to create a temporary library item when none exists) and the stream addon URL. The core's player would also search that addon for the next episode's streams, which nothing reads, so `PanoramaEnv::addon_transport` refuses streams to the core's models; Panorama's own lookups use `direct_transport`.
- `report_progress(film_id, PlaybackSample)` sends `PausedChanged` when the pause state changes (also flushing, unless it is the first sample) and `TimeChanged` once the position is 10 s or more from the last push (`PROGRESS_SYNC_INTERVAL_SECONDS`, `flushPlaybackProgress`). Samples without a positive duration are not pushed. `report_seek` sends `Seek` and restarts the window. The core itself throttles library pushes to one per 90 s and pushes on pause and unload.
- `finish(film_id)` pushes the final position at the duration and sends `Ended`; the core's 70 % watched threshold then marks the film watched. `stop_playback(film_id)` flushes the last position and unloads the player (`stopPlayback`), which pushes the library item.
- `set_in_library(&FilmMeta, saved)` / `in_library(film_id)`: `AddToLibrary` / `RemoveFromLibrary`; saved means neither removed nor temporary (`normalizeWatchlisted`). The change lands asynchronously; observe `CoreChange::LibraryChanged`.

`panorama_core::discord` ports the Electron app's Discord presence. `DiscordPresence::new(&runtime_handle, settings_file, discord_paths(Platform::current(), env), SystemConnector)` starts a task; `update`/`update_value`/`clear`/`set_enabled` only queue work. The transport is a `Connector` trait: `SystemConnector` uses `tokio::net::windows::named_pipe` on `\\?\pipe\discord-ipc-0..9` and Unix sockets in `$XDG_RUNTIME_DIR`/`$TMPDIR`/`$TMP`/`$TEMP`/`/tmp` elsewhere; tests use in-process duplex streams. Presence is opt-in (default off, persisted atomically with owner-only permissions), coalesced to one `SET_ACTIVITY` per 5 s, walks the ten paths on failure then retries every 15 s, drops oversized (over 64 KiB) or error frames, answers PING and fails silently when Discord is not running. Text limits count Unicode scalar values where the TS counted UTF-16 units. Tokio gained the `net` and `io-util` features (no new crate).

| TS test (`tests/unit/discord-presence.test.ts`) | Rust test (`discord::tests`) |
| --- | --- |
| maps watching, artwork and seek timing without advancing paused or buffering activities | `maps_watching_artwork_and_seek_timing_without_advancing_paused_or_buffering_activities` |
| defaults off, persists opt-in, handles split frames, coalesces updates and clears immediately | `defaults_off_persists_opt_in_handles_split_frames_coalesces_updates_and_clears_immediately` |
| retries disconnected clients after 15 seconds and cancels retries on clear | `retries_disconnected_clients_after_15_seconds_and_cancels_retries_on_clear` |
| rejects oversized frames and discovers platform socket paths | `rejects_oversized_frames_and_discovers_platform_socket_paths` |

## Player host and frame (PR 3.3a)

`panorama-app/src/playback` owns playback independently of GPUI:
`model.rs` is the pure reducer; `selection.rs` retains Film metadata, addon-ordered
source groups and index-based `SourceRef { group, stream }`; `source.rs` validates
HTTP and torrent sources. `host.rs` serializes commands and generations;
`host_events.rs` reduces mpv events, starts progress tracking after readiness and
feeds presence. `backend.rs` and `backend_playback.rs` own lazy libmpv, proxy and torrent services behind
the `Backend`/`Playback` traits; `fake.rs` scripts the same lifecycle without
libmpv or network. `progress.rs` dispatches signed-in core progress and Discord
presence. `surface.rs` converts logical client bounds to outward-rounded physical
bounds. `window.rs` waits asynchronously for teardown for at most three seconds
before removing a window.

PR 3.3b calls `AppState::playback.host.as_ref().send(Command)`. Commands are
`Start { window: RawWindow, selection: Box<PlaybackSelection> }`,
`SwitchSource(SourceRef)`, `Retry`, `SetPaused(bool)`, `TogglePause`,
`Seek(f64)`, `SeekRelative(f64)`, `SetVolume(u8)`, `SetMuted(bool)`,
`SelectAudio(i64)`, `SelectSubtitle(Option<i64>)`, and `Stop`.
`events()` attaches a new route consumer and returns its unbounded futures
receiver; drain it with `cx.spawn`, then apply each event to the player's `Mirror` of `PlaybackModel`.
Events are `Resolving`, `Loading`, `Failed(PlaybackError)`, `Mpv(PlayerEvent)`,
`SourceChanged(SourceRef)`, `Closed`, plus `Volume`, `Muted` and `Seeked`
command acknowledgements. Event Debug output never formats mpv text payloads.
`AppState::playback.shell` retains only capture readiness and fullscreen state, notifying
the shell only when those values change.

Retry and source changes preserve position, volume, mute and the playable latch.
Resume seeks once after a positive duration and suppresses progress samples until
the clock is within three seconds of the target or the user seeks. Retry retains
that target while the resume seek is pending. Observed `eof-reached` transitions
handle EOF with `keep-open=yes`; `EndFile { Eof }` still handles `keep-open=no`.
EOF stays ended until an explicit Replay seek. A generation rejects late resolutions after a new Start, switch or
Stop. The shared close path stops mpv, closes the transport, cancels its token,
then closes the player and polls completion off GPUI, accepting success, error or
disconnection. Window-close and screenshot completion await teardown for at most
three seconds before removing the window or calling GPUI quit. The app-quit
hook uses the same deadline and requests backend cleanup; GPUI quit observers alone cannot protect
the parent because GPUI clears windows before awaiting those observers. The host closes its proxy
and torrent engine on shutdown. HTTP uses the Electron defaults: 96 MiB memory,
2 GiB disk, 1 GiB free-space reserve under `<app data>/media-cache`. Torrent
options retain PR 4.1 defaults under the initially absent
`<app data>/torrent-cache`; no firewall rules are changed.

The player route is deliberately not retained in the history view cache.
Close replaces its history entry with Film, matching Electron backToDetails.
`routes/player/{mod,view,overlays,keyboard}.rs` mounts the bottom child surface,
renders the frame, and handles close/retry/replay. While mounted, the window
uses `WindowBackgroundAppearance::Transparent`, the component theme's
background is transparent (including its semantic/Base projection),
`app_view.rs` omits the shell canvas fill, and route/Player layers omit opaque
fills over video. Initial loading and errors supply their own canvas fills. FakeBackend frames
also supply a canvas because no mpv video output paints their child window.
Leaving Player restores the opaque window and component background. The surface
bounds exclude the 32 px caption, or cover the client area in fullscreen;
`Player::toggle_fullscreen` is ready for 3.3b. Bounds and visibility calls run
only when changed. The retained mpv lease protects the HWND after route release.

`cascade_loader.rs` uses the bundled app icon, Electron's four clip intervals,
100 ms stagger, 1.6 s keyframes and cubic-bezier(0.22, 1, 0.36, 1).
Reduced motion holds the static frame. Film's resume button uses the core resume
point and the ported `format_time_left`; `AddonClient::metadata_base` is the
only core accessor added, preserving the actual cached metadata addon.

Developer aids, in a debug build or one with `--features capture` (no media is copied into the
repository):

```powershell
$env:PANORAMA_LIBMPV_DIR = 'D:\codeOS\panorama\.cache\panorama\windows-libmpv\current'
target/debug/panorama.exe --screenshot player:tmdb:100 player-preparing.png --player-state preparing
target/debug/panorama.exe --screenshot player:tmdb:100 player-buffering.png --player-state buffering
target/debug/panorama.exe --screenshot player:tmdb:100 player-error.png --player-state error
target/debug/panorama.exe --screenshot player:tmdb:100 player-ended.png --player-state ended
target/debug/panorama.exe --screenshot film:tmdb:100 film-resume.png --film-resume
target/debug/panorama.exe --screenshot player:tmdb:100 player-video.png --play-file <absolute-media-path>
target/debug/panorama.exe --play-url <public-https-mp4>
target/debug/panorama.exe --play-torrent
```

`--player-state preparing|loading|buffering|error|ended|ready` holds a
no-network FakeBackend in that state. `--play-file` loads directly into mpv,
bypassing the proxy; every build has it. `--play-url` uses the real range proxy;
`--play-torrent` opens Gate 6's Big Buck Bunny source with its DHT marker and
trackers. These developer inputs use fixture Film data without touching account
state. They emit only sanitized hwdec, seek-confirmation and close-duration
diagnostics on the background logger. Real playback captures wait for a playable
clock; the capture timeout allows torrent metadata discovery. `--size 1024x700`
sets capture dimensions; live resizing exercises the same bounds observer.

PR 3.3b should use the existing grouped selection, command API, model tracks,
buffered end time and fullscreen hook. PR 3.3c should retain mpv subtitle rendering
until its renderer supports cue generations, bitmap and authored ASS fallback.
No controls, seek bar, source/audio panels, subtitle UI or playback-settings UI
ship in this frame PR.

### Verification on Windows, 2026-10-17

All required commands passed: `cargo fmt --all --check`,
`cargo clippy --workspace --all-targets --locked -- -D warnings`,
`cargo test --workspace --locked`, and
`cargo build -p panorama-app --release --locked`.
Results: **335 passed, 3 ignored**, including 57 app tests and all three real
libmpv integration tests. The ignored cases are the existing real-account test
and two DHT-binding tests. The app adds 28 tests for the reducer, host scenarios,
source resolution, loader keyframes, time-left formatting and surface bounds.

All eight final captures use the release app. Overlay geometry/copy was checked
against the TSX. The resized capture follows a live change to a 1024×700 logical
client; five immediate desktop frame samples retained video, with no black
frame observed. Escape released the video child (one HWND before, zero after)
while the parent remained alive and restored the opaque Film screen; the Film
resume capture was refreshed after that transition.

| Capture | Path |
| --- | --- |
| Preparing | [player-preparing.png](C:/Users/USER/AppData/Local/Temp/panorama-pr33a/player-preparing.png) |
| Buffering | [player-buffering.png](C:/Users/USER/AppData/Local/Temp/panorama-pr33a/player-buffering.png) |
| Error | [player-error.png](C:/Users/USER/AppData/Local/Temp/panorama-pr33a/player-error.png) |
| Ended | [player-ended.png](C:/Users/USER/AppData/Local/Temp/panorama-pr33a/player-ended.png) |
| Film resume | [film-resume.png](C:/Users/USER/AppData/Local/Temp/panorama-pr33a/film-resume.png) |
| Real file | [player-video.png](C:/Users/USER/AppData/Local/Temp/panorama-pr33a/player-video.png) |
| Real file EOF | [player-ended-real.png](C:/Users/USER/AppData/Local/Temp/panorama-pr33a/player-ended-real.png) |
| Live resize | [player-video-resized.png](C:/Users/USER/AppData/Local/Temp/panorama-pr33a/player-video-resized.png) |

| Real path | Result | hwdec-current | Playback close | Whole-window exit |
| --- | --- | --- | --- | --- |
| Supplied local Big Buck Bunny file | Video visible; keyboard seek confirmed | d3d11va | 166–177 ms | Capture exits after teardown |
| HTTPS through proxy, host `media.w3.org` | Started; seek confirmed | d3d11va | 133 ms | 232 ms |
| Gate 6 Big Buck Bunny torrent | Started; seek confirmed after settling | d3d11va | 101 ms | 1322 ms |

No Windows Firewall prompt appeared and no firewall rules were changed.
Real file playback also reached the Ended overlay after seeking to about ten
seconds before EOF and letting the configured `keep-open=yes` player finish.
Playback close measures mpv stop, transport close and actual player teardown;
whole-window exit additionally includes proxy/torrent-engine shutdown.
The initial HTTP candidate refused requests; the successful HTTPS probe used
the host listed above. Media was used in place, never copied into this worktree.

## Player controls and panels (PR 3.3b)

`routes/player/` adds, on top of the 3.3a frame: `chrome.rs` (auto-hide state
machine: 3 s idle timer, pins for keyboard focus, open panel, pause and any
non-Ready status, timer restart on release), `range.rs` + `range_view.rs` (shared
seek/volume range: geometry, scrub preview/commit/cancel, painting), `panel.rs`
(open/switch/close, outside-press swallowing, radio row navigation),
`panel_motion.rs` + `panel_view.rs` (one surface, measured page switch, sticky
section labels), `content.rs` (Audio and Sources rows, tags, disabled rules),
`controls.rs` (top and bottom bars), `widgets.rs` (icon buttons, pills, focus
handles), `input.rs` (pointer layer, keys, panel actions), `measure.rs` (bounds
read back from the previous frame), `time.rs`. `playback/health.rs` ports
`usePlaybackHealth`; the host emits `HostEvent::Link` at most once a second from the
proxy stats, and `Command::Groups` keeps its source list in step with Film
(`AppState::sources.streams`). Capture flags: `--open-panel audio|sources`,
`--hover-seek`, `--fullscreen`, `--player-state waiting|heavy`; `--player-state`
without `--screenshot` opens the fixture player live. `--size` accepts 480x400 and
up in capture mode (no minimum window size there) for the 540 px capture.

## Idle pointer (PR 3.3d)

The pointer hides when the chrome does: after `chrome::HIDE_DELAY` of rest over the player,
never while the chrome is pinned (not Ready, paused, a panel open, a drag, keyboard focus on a
control). `routes/player/pointer.rs` reaches GPUI's safe `hide_cursor_until_mouse_moves` by
dispatching a sentinel `KeyDownEvent` (`f24`, `key_char: Some("")`) through
`Window::dispatch_event` when `Shown.pointer` falls while `Window::is_window_hovered()`; the
shell's capture handler consumes it first, so it is neither activity nor routed. It fires once
per edge and re-arms when the pointer shows again. A control focused by a pointer press is
blurred first so the keyboard modality brings no focus ring. `Hider::on_move` classifies a move: a new position wakes the chrome; the same position
(Windows can send a `WM_MOUSEMOVE` without movement) never wakes it, and when the hide has already
fired it hides the pointer again, because GPUI restores the pointer on any `WM_MOUSEMOVE`.
The hide
relies on `CursorHideMode::OnTyping` or `OnTypingAndAction` (the default); `hide_until_moved`
asserts this in debug builds.

## Subtitles, subtitle preferences and playback settings (PR 3.3c)

`playback/subtitle_prefs.rs` holds the preferences (defaults, limits and
normalisation of `subtitle-preferences.ts`), persisted as JSON under
`pref:subtitlePreferences`; `playback/output.rs` holds the audio and video output
settings (`pref:playbackSettings`) and their mpv property mapping;
`playback/subtitle_render.rs` is the codec to renderer table, the cue sanitiser and the
mpv style mapping; `playback/prefs.rs` loads and saves on blocking workers and wraps the
Discord opt-in behind a `DiscordPort`. The UI is in `routes/player/`: `subtitles*.rs`
(language and track memory, three columns or tabs), `stepper_view.rs` and `edit.rs`
(`PlayerStepperControl`), `panel_widgets.rs`, `settings_view.rs` (settings, select menu,
custom colour popover), `cue_view.rs` (the cue GPUI draws), `prefs_actions.rs`.

Text tracks (`subrip`, `webvtt`, `mov_text`, `text`) are drawn by GPUI with mpv
`sub-visibility=no`; bitmap and ASS/SSA tracks stay with mpv, which receives the
supported subset, and the Appearance column shows the limitation note. Delay always goes
through mpv `sub-delay`. The host remembers the latest subtitle and output settings and
replays them onto every new player.

Capture flags: `--open-panel subtitles|settings`, `--open-control edit|color|select|scroll`,
`--player-state subtitled|bitmap`, `--subtitle-prefs <json>`, `--playback-settings <json>`.

Receiver passthrough cannot be enabled in this PR: libmpv does not report which codecs an
output takes undecoded, so `Device.passthrough` is always empty and the checkbox stays
disabled with its helper copy. The `audio-spdif` mapping is implemented and tested with
confirmed codecs; a WASAPI probe is the follow-up that fills the list. Preference writes
go through one ordered writer task, and capture overrides (`--subtitle-prefs`,
`--playback-settings`) are never written.

## Torrent source label and the no-peers state (PR 4.2)

`playback/torrent_ui.rs` holds `TorrentHealth { state, peers_live, peers_connecting, download_bps, since_ms }`, the "<n> peers · <rate>/s" caption (rate as MB/s, one decimal under 10, via `health::format_mbps`), `is_torrent` and `parse_seeders`. `playback/model_torrent.rs` is the torrent half of the reducer.

- **Host.** `Backend`'s `Playback::torrent()` returns the stream's `TorrentStats`. For a torrent source the host emits `HostEvent::Torrent(connecting)` right after `Resolving` (so the player knows it is a torrent before the engine's `open` returns), then every second `poll_stats` emits any transport error as `Failed`, otherwise `HostEvent::Torrent(health)`. `since_ms` is the time since the source started. The engine's `open` blocks until the first payload, so peer counts only exist after it returns: "Finding peers" never has a second line, and the "<n> peers · <rate>/s" line appears from "Loading video" and buffering onward.
- **Model.** `Status::NoPeers` replaces `Error(NoPeers)`. It is entered only by `Failed(NoPeers)`: the engine's `NoPeers` error (read through `Playback::error()` in `poll_stats`), or a metadata or first-payload timeout in `open`. The engine reports `Stalled` only together with an error, so `poll_stats` sends the error instead of a health reading, and readings never change the status (buffering comes from mpv). `NoPeers` is latched until the host restarts the source, like the engine's error; mpv errors after it are ignored, and mpv is paused so sound does not run under the overlay. `TorrentError::Disk(_)` maps to `PlaybackError::TorrentCache` ("Panorama couldn't use its torrent cache..."), an ordinary error overlay.
- **Keep waiting.** `Command::RetryTorrent` restarts the source at the current position (`stop`, then `start`). `TorrentStream::retry` is not public and the engine's `Entry::retry` only clears the latched error when no lease is open, so releasing the lease and reopening is the one path that reaches it. The torrent stays open while the overlay shows.
- **UI.** Sources rows for `infoHash` streams get a "Torrent" tag before the quality tags and, when the title or description carries "👤 N", "Seeders: N" or "Seeds: N" (digits only, at most six, first 1000 characters scanned), a "· N seeders" suffix (the matched token is removed from the description so the count is shown once; "1,234" or "12.5k" show nothing). First preparation shows "Finding peers" and the caption under the cascade loader; later preparation and buffering use the overlay with the caption as a second `type-caption` line. The no-peers overlay is a `player_canvas` 75% `Role::Alert` with "Choose another source" and "Keep waiting".
- **Fixtures.** `--player-state finding-peers | loading-stats | no-peers` (torrent source, fake backend), and the fixture Sources group has a torrent entry. No infoHash, magnet or tracker is logged or put in any error text (`no_hash_magnet_or_tracker_reaches_events_logs_or_errors`).

`TorrentSource`'s `Debug` no longer prints the info hash (PR 4.2 fix round 1).
## Addon management for PR 5.1

`addons/manage/` contains URL validation, manifest validation, display summaries,
opaque confirmation tokens and sanitized `InstallError` kinds. `stremio/manage.rs`
implements management on `CoreSession`; `preferences.rs` handles selections;
`events.rs` correlates core collection push events. `model.rs` supplies the two
operations missing from the pinned core: explicit installation replacement across
transport URLs and reordering by AddonKey. Both use the core's `PushAddonsToAPI` and `ProfileChanged`
effects, including `addonCollectionSet` and FIFO profile persistence.

PR 5.2 should call:

- `AddonUrl::parse(pasted_text)`, then `session.preview(url).await`. Display the
  summary, `already_installed`, `replaces` and configuration hints. After explicit
  confirmation, move `preview.token` into `session.install(token).await`.
- `installed_addons()` and `addon_key(&descriptor).await` for account order and
  salted identities; `remove(key).await` and `reorder(all_keys).await` for changes.
- `configure_url(&key).await` for the system browser. It is async because salt
  initialization runs off the caller's thread. Returned URLs may contain secrets;
  do not log them. A new manifest URL must go through preview and confirmation.
- `set_meta_source(Some(key)).await` for an addon supporting movie metadata;
  `None` means Automatic. `meta_source().await` clears stale selections.
- `set_home_catalog(Some(catalog)).await` and `home_catalog().await` for Home;
  `None` follows the first available movie catalog. Pass the returned selection
  to the resource client's catalog call. Subscribe to `CoreChange` to refresh.

All mutations and preview require sign-in. Signed-out defaults are read-only.
Preference getters repair references after external collection changes as well
as local removal/replacement. Removal deletes that installation's catalog rows,
advances the cache generation to discard pending cache writes, resets stale
metadata to Automatic and Home to the first available catalog. Store work runs
on blocking workers. Confirmation tokens are random 256-bit, single-use,
session-bound capabilities expiring at ten minutes. The session retains the
validated descriptor, resolved replacement AddonKey and their SHA-256 binding.
Install rejects confirmations whose resolved target has changed, checks current
protection flags and uses that target for mutation and cache cleanup; it never
fetches the addon again. Sign-in/sign-out discard confirmations.

URL parsing trims outer whitespace, accepts case-insensitive HTTPS/Stremio schemes
and rewrites Stremio to HTTPS. It preserves configuration path/query text, rejects
userinfo, fragments, internal whitespace/control characters, backslashes, relative
URLs, non-HTTPS schemes, paths without `/manifest.json`, dot traversal (including
percent-encoded dots), and input over 2,048 characters. IPv4/IPv6 loopback,
link-local and unspecified literals, including IPv4-mapped IPv6, are rejected.
Percent-encoded `@` in opaque configuration paths remains unchanged; an encoded
`@` in the authority is invalid. Manifest fetch uses the Env client, no Referer,
HTTPS-only redirects and a 256 KiB declared/streamed cap. Public addon redirects
cannot target forbidden IP literals. Manifest validation uses the core's semver
and Manifest types, bounds IDs/names/catalog counts, truncates descriptions and
drops non-HTTPS images. Debug output for previews, URLs, tokens and errors is
redacted; never format explicit core manifest or transport access for logging.

The pinned core matches install/upgrade/uninstall by transport URL, not manifest
ID. Preview prioritizes the installed transport URL (update in place). Otherwise,
exactly one matching manifest ID proposes replacement at that installation's
account position; several matching IDs install an additional installation with
no replacement or existing cache deletion. Manifest ID alone is never used as
an installation identity. Updated installations invalidate only the resolved
target's catalog cache; an unchanged reinstall keeps it. Model replacement
rejects a transport URL belonging to any other installation. Reorder resolves
AddonKeys to complete descriptors and preserves their manifests and flags. Core's
`protected` flag prohibits removal/upgrade; `official` alone does not prohibit
removal. Both flags prohibit cross-URL identity impersonation here. The pinned
core has no reorder action or protected-position rule, so full permutations may
move protected addons. Core applies and persists changes before the API push
completes and does not roll them back on push failure. Management waits for the
matching collection event and storage drain, returning `ApiPush` on API rejection
or transport failure. The local list remains changed; resnapshot it after an
error. Repeating an unchanged install still pushes the collection, allowing retry.
Cancelled mutation futures retain their completion task; a later operation waits
for it before dispatching another change.

Tests use local mock API/TLS addon servers only. Coverage includes URL boundaries,
encoded tricks, declared/streamed caps, bad/missing fields, image filtering,
redirect policy, exact preview installation, forged/replayed/expired/cross-session
tokens, manifest-binding tampering, replacement position, protected/official rules,
API failures, cache invalidation, stale preference repair and restart order.
Token expiry uses paused Tokio time. Review-focus tests are
`removed_meta_source_falls_back_to_automatic` and
`removed_home_catalog_falls_back_to_first`.

## Addons screen and catalog switcher (PR 5.2)

`Route::Addons` (`addons`) is reached from the account menu. Modules under
`panorama-app/src/addons_screen/`: `model.rs` (pure `InstallFlow`, `InstalledRow`,
`move_row`, `error_copy`, `catalog_groups`, meta-source fallback), `backend.rs`
(core calls on the services runtime, bridged back over mpsc), `actions.rs`
(preview, install, remove, reorder, configure, source selection), `install_view.rs`,
`installed_view.rs`, `source_view.rs`, `widgets.rs`, `fixture.rs`. Home's switcher
lives in `catalog_switcher.rs` and `routes/home_catalog.rs`. Addon URLs are never
logged; manifest text is shown as plain text and length-capped. Fixture flags:
`--addons-preview`, `--addons-confirm-remove`, `--addons-error`,
`--open-catalog-menu`, `--signed-out`.

## Playback on macOS

macOS uses a patched libmpv (`libmpv/`): `gpu-next` renders through MoltenVK
into a `CAMetalLayer` that mpv reaches through `wid` and the `panorama-macvk` GPU
context, and VideoToolbox decodes with zero-copy interop. The layer's view sits
below GPUI's view in the window's content view, so the player route's transparent
frame shows video beneath the controls.

Build the runtime once (Apple Silicon; needs `cmake`, `ninja`,
`nasm` and `pkg-config` from Homebrew), then stage it for development:

```sh
python3 scripts/build-macos-libmpv.py
scripts/stage-macos-libmpv.sh
PANORAMA_LIBMPV_DIR=$PWD/target/libmpv cargo test -p panorama-mpv
PANORAMA_LIBMPV_DIR=$PWD/target/libmpv cargo run -p panorama-app -- \
  --screenshot player:tmdb:100 /tmp/player-video.png --play-file <absolute-media-path>
```

The stage script thins the dylibs to arm64 and rewrites their install names to
`@loader_path`. `--screenshot` captures the window with `screencapture -l`, which
includes the video layer. Without `PANORAMA_LIBMPV_DIR`, the app looks in its
bundle's `Contents/Frameworks`, then beside the executable.

## Packaging (macOS)

`scripts/package-macos.sh` builds `Panorama.app` with libmpv and MoltenVK
in `Contents/Frameworks` and their licences in `Contents/Resources/licenses/libmpv`,
then signs it ad hoc. Build the runtime first, as above.

## Packaging (Windows)

Run from the repository root with PowerShell 7 (packaging runs locally; CI only checks the libmpv stage):

```powershell
pwsh scripts/package-windows.ps1
pwsh scripts/verify-windows-package.ps1
```

`package-windows.ps1` builds `panorama-app` in release mode with `--locked`, reuses the staged libmpv and Vulkan loader from `.cache/panorama/windows-libmpv/` (running `scripts/stage-windows-libmpv.ps1`, which needs 7-Zip 23 or later, only if they are missing), and writes `target/package/panorama-<version>-windows-x64.zip` plus a `.sha256` file. `pwsh scripts/package-windows-installer.ps1` wraps the same folder in a Velopack installer and update feed under `target/velopack/` (`-Publish` uploads them to the GitHub Release for the version's tag); the zip alone is enough to run Panorama. `updater.rs` runs Velopack's hooks first thing in `main`, checks GitHub Releases in the background on installed copies, and applies a downloaded update on quit or from the account menu's Restart to update; zips and dev builds skip all of it.

The zip contains `panorama.exe`, `libmpv-2.dll`, `vulkan-1.dll`, `BUILD.txt` (git commit, cargo version, libmpv and Vulkan loader sha256s) and `licenses/` (the repository's GPLv3 `LICENSE`, `libmpv/` with the libmpv licence summary, source note and third-party licence texts from `libmpv/windows-licenses/`, the Vulkan loader's Apache-2.0 licence, `OFL.txt` and the Tabler icons licence).

Two runtime dependencies are shipped or removed so a friend's PC needs nothing installed:

- The pinned libmpv links `vulkan-1.dll`, which Windows only has when a GPU driver installed it. Panorama renders through Direct3D 11, so the Khronos loader (MSYS2 build, pinned in `libmpv/windows.json`) ships beside libmpv; on a PC without a Vulkan driver it reports no devices and playback is unaffected. If it goes missing, the launch check reports missing playback files rather than a blocked DLL.
- `.cargo/config.toml` links the C runtime statically, so `panorama.exe` does not need the Visual C++ Redistributable.

`verify-windows-package.ps1` checks the exact member list and paths, that the three binaries are x64 PE images that do not reference `VCRUNTIME140.dll`, the libmpv and Vulkan loader hashes against the stage and the zip hash against the `.sha256` file. It then runs `panorama.exe --screenshot home <png>` from an extracted copy.
