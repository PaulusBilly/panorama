# Artwork: decoding, resizing and memory

How Panorama loads posters, cards and banners, what changed in streaming Phase 4, and what it measured. Run it again with `spikes/image-bench/run.sh` (`quick` skips the part that opens the app). The pictures are generated, so no addon, account or network is involved.

Everything below was measured on an 8 GB Apple silicon Mac (4 fast and 4 efficient cores, 60 Hz) in release builds, unless it says **estimate** or **not measured**.

## What was slow

1. **The disk cache decoded pictures while holding its lock**, and listed the whole cache folder on every read. Only one picture decoded at a time. During a fast scroll a card was gone before its picture was ready, so most decodes were thrown away.
2. **Resizing cost as much as decoding.** The `image` crate's triangle filter was slow, used the most memory and softened detail.
3. **Every picture scrolled past kept its texture** as well as its decoded pixels, so it took twice the memory.
4. **Home drew at full rate while any picture was loading**, so one slow server kept the processor busy.
5. **A window out of sight gave nothing back.**

## Resizing

Median of 15 runs. Peak is the resizer's own memory. PSNR and detail compare with a floating-point Lanczos3 resize, which favours Lanczos filters.

| Picture | Filter | ms | Peak MiB | PSNR dB | Detail kept |
|---|---|---:|---:|---:|---:|
| Card 1280×720 → 896×504 | before | 7.0 | 11.1 | 35.8 | 80% |
| | now | 4.1 | 4.9 | 42.8 | 93% |
| Poster 780×1170 → 341×512 | before | 4.4 | 6.6 | 38.9 | 90% |
| | now | 2.2 | 2.3 | 49.2 | 98% |
| Banner 3840×2160 → 2880×1620 | before | 93.7 | 108.3 | 39.0 | 80% |
| | now | 38.7 | 48.9 | 46.8 | 93% |
| Banner 3840×2160 → 1920×1080 | before | 54.3 | 69.2 | 38.0 | 77% |
| | now | 14.2 | 25.7 | 46.4 | 93% |
| Logo 1500×600 PNG → 640×256 | before | 3.7 | 6.5 | 35.8 | 94% |
| | now | 1.8 | 9.1 | 48.5 | 96% |

"Before" is `image` 0.25 with its triangle filter. "Now" is `fast_image_resize` 6.2 with Catmull-Rom. Logos need a little more memory than before because transparency is weighted first.

- **Why the new dependency:** it roughly halves resize time, and uses less than half the memory for opaque artwork.
- **Why not Lanczos3:** it is about as fast, but rings more at hard edges such as title lettering.
- **Why not decode straight to a smaller size:** `jpeg-decoder` can, but it only helped for 4K to 1080p and was no faster for cards, posters or Retina banners.

The resizer lives in the small `panorama-resize` crate so that development builds optimise it alone. Optimising all of `panorama-core` there raised its rebuild from 13 s to 38 s.

## Time until a page of cards is ready

Twelve cards, six at once, 1,500 files in the disk cache. Milliseconds from the first request; each cell is the range over separate runs of five pages.

| | First card | Middle card | Last card |
|---|---:|---:|---:|
| Cold (local server), before | 74–76 | 200–206 | 259–266 |
| Cold, now | 30–31 | 108–120 | 167–186 |
| Warm (disk), before | 28 | 119–121 | 193–199 |
| Warm, now | 15–16 | 31–32 | 43–45 |

Cold times have no real network in them. A run during a macOS storage scan (load average above 20) took 488 ms cold and 93 ms warm.

During review, three runs of the final loader under varying system load took 330–528 ms cold and 91–182 ms warm. A separate comparison then ran the saved baseline, final loader twice, and baseline again. Median times until the last card was ready were 293 and 304 ms cold and 207 and 240 ms warm for the baseline. The final loader took 194 and 207 ms cold and 46 and 49 ms warm. These loader measurements end before GPU upload and presentation.

## Scrolling 200 cards in five seconds

96 different pictures, all on disk. An instrumented copy of the app counted what reached the screen, with the old or the new loader and everything else the same. Ranges cover six runs each, half of them with eight busy background processes.

| | Old loader | New loader, 64 MiB | New loader, 128 MiB |
|---|---:|---:|---:|
| Card draws with no picture | 82–89% | 23–39% | 8% (one run 49%) |
| Pictures decoded | 174–215 | 300–350 | 102–106 (one run 239) |
| Pictures that reached the cache | 7–15 | 266–342 | 97–98 |
| Processor seconds | 6.7–8.0 | 10.6–11.8 | 5.4–5.7 (one run 8.5) |

**At 64 MiB a fast scroll uses more processor time than before**, because the pictures now arrive. They do not all fit, so some decode again. At 128 MiB they fit and it uses less. The old loader gave the same result at both sizes.

Frame rate averaged 60 in nearly every run. The slowest 1% of frames ranged from 26 to 57 fps with the old loader and from 40 to 56 with the new one. That spread follows what else the Mac was doing, so these runs show no frame rate gain or loss.

## Memory

At the 128 MiB budget. "Not released" is the new code with texture release and the hidden-window trim turned off, so it stands in for the old behaviour; it is not the original build.

| | Not released | Now |
|---|---:|---:|
| Most texture bytes while scrolling | 125 MiB | 64 MiB |
| Peak footprint | 477–493 MiB | 370–392 MiB |
| 10 s after browsing | 472 MiB (207 graphics) | 283–307 MiB (26–34 graphics) |
| Hidden for 20 s | 471 MiB (207 graphics) | 261–281 MiB (5–8 graphics) |

- Hiding the window also drops decoded pictures beyond 64 MiB. Live heap fell from 145 to 79 MB, but macOS keeps most freed pages with the process, so the footprint falls less. `malloc_zone_pressure_relief` made no difference and was left out.
- A size chosen in Settings is kept while hidden. Only Automatic is trimmed.

## Idle

| | Before | Now |
|---|---:|---:|
| Home while pictures are still loading | 26.7% CPU | 0.5–0.6% CPU |
| Home at rest | 0.6% CPU | 0.5–0.6% CPU |

A decorative trailer clip pauses after its frames go unused for a second and carries on when they are wanted. Films, their sound and watch parties use a different player and are untouched. The saving was **not measured**.

## Limits

- **Windows was not built or measured.** It reports a window as hidden only when minimised, so a covered window keeps its textures there.
- **Not measured:** GPU load, game frame times, real addon artwork, displays above 60 Hz, and long sessions.
- Hovering a card now fetches the banner at the size the film page shows. It used to fetch a small copy the page could not use, so a deliberate hover may download more. Moving away still cancels it, and Compatibility turns it off.
- The release binary grew from 71.2 to 73.5 MB before stripping.
