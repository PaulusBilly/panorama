---
name: verify
description: Drive the real Panorama app on macOS as a person would, without taking the user's pointer or keyboard. Use to check a change in the running app, reproduce an interface bug, test keyboard or accessibility behaviour, or prove that navigation and playback work.
---

# Drive Panorama

`scripts/drive`, in this folder, starts one Panorama window on an empty throwaway data directory
and sends events to that process alone. It works while the user's own app stays in front.

**Captures or driving?** To see how a screen looks in a fixed state, use
`scripts/capture-matrix.sh` at the repository root: it renders every screen from fixtures and
compares two builds, but clicks nothing. Drive the app when the question is what happens after an
action.

## Steps

1. **Build**, if the code changed: `cargo build --locked -j 4 -p panorama-app`. For playback, stage
   libmpv once with `scripts/stage-macos-libmpv.sh`; the main checkout's `target/libmpv` is found too.
2. **Launch** and confirm it prints a pid and a window size:

   ```sh
   drive=.claude/skills/verify/scripts/drive
   $drive launch --fixtures --reduced-motion --size 1200x800
   ```

   | To test | Launch with |
   | --- | --- |
   | Screens and navigation, made-up data, offline | `--fixtures --reduced-motion --size 1200x800` |
   | Real playback of a local file | `--size 1200x800 --play-file <file>` |
   | One screen directly | add `--route <route>`; syntax in `crates/panorama-app/src/router.rs` |
   | Real network data, signed out | `--size 1200x800` |
   | A release build | set `PANORAMA_BIN`; it takes only `--size` and `--play-file` |

3. **Drive.** Find things by accessible name, act, then `wait` for what should appear. Run
   `$drive` alone for every command. [features.md](features.md) has a working recipe for each
   main screen.

   ```sh
   $drive click Search --role Link
   $drive type after
   $drive key enter
   $drive wait "Open details for Aftersun"
   $drive shot /tmp/search.png
   ```

4. **Look at every screenshot.** The tree says what exists; only the picture shows what is drawn.
   A proof has the state before the action and after it.
5. **Quit**: `$drive quit`, also after a failure. It ends with `no session running`. Screenshots stay.

## Ground rules

- Act only through `drive`. It checks that the pid still is the process it started.
- One session at a time, for all worktrees. If `launch` says one is running, find out whose it is
  before you quit it.
- Stay signed out, and play only local files, unless the user says otherwise.
- `launch` takes focus for about a second as the window opens, then gives it back. Batch your
  checks into few launches.
- If a permission is missing, `launch` says which. Ask the user; leave system settings alone.
- The screen must be unlocked. A locked Mac draws no frames.

## Reading what you see

- Coordinates are window points from the top left, the same in `tree`, `click x,y` and the pixels of
  `shot`. Use coordinates only for things without a name.
- `tree` lists elements that are scrolled out of view. `click` refuses those; `scroll` first.
- A name matches exactly, or else as a part. When several match, `click` lists them: add `--role` or
  `--nth`.
- `click` is the pointer and `press` is the accessibility action a screen reader sends. For
  accessibility work, test both: an element can answer one and not the other.
- A covered window is not drawn by GPUI. `tree`, `find`, `wait` and `shot` force a frame by making it
  one point taller and back, so an app covered by other windows sees small resizes. Animations don't
  run between those frames; `--reduced-motion` avoids half-finished ones.

## What needs the user's screen

These need Panorama in front, so ask the user to click its window first. Don't run them unattended.

- `drive focus`: macOS hears about keyboard focus only from the active app. In the background, `key
  tab` still moves focus and `shot` shows the focus ring.
- VoiceOver itself, animation smoothness, full screen, and dragging the window.
