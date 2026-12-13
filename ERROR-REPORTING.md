# Error reporting

Panorama can send technical failures to Sentry. It is off until someone turns it on in Settings → Diagnostics → Error reporting, after seeing a sample. The choice stays on that computer. A second switch adds timing for 5% of plays.

A build without a `PANORAMA_SENTRY_DSN` has nowhere to send, so it shows the switch as unavailable.

## What is sent

| Report | When | Contents |
|---|---|---|
| Playback failure | A play failed after every other source, renderer and decoder was tried, or never showed a picture | Stage, cause, transport, renderer, decoder |
| Addon lookup failure | Every addon asked for sources failed | Cause |
| Panic | Panorama's own code panicked | Addresses inside Panorama and its build ID |
| Playback start | Performance samples are on and the play is one of the 5% | Time to each step up to the first picture, transport, renderer, decoder |

Each one also has the time, a random ID, the release, the system's name and version, the hardware tier and whether it came from a release, development or synthetic build.

Reports are built from numbers and words written in [`event.rs`](crates/panorama-app/src/error_reporting/event.rs). Before sending, [`queue.rs`](crates/panorama-app/src/error_reporting/queue.rs) compares every field with a fixed list and drops the whole report if one is unexpected. Titles, links, addon names, accounts, paths, error text and panic messages are never included. The SDK runs without its default integrations, so it adds no breadcrumbs, logs, sessions, device names or environment.

Sentry sees the sender's IP address when a report arrives, as any server does. Panorama doesn't put it in the report. Sentry can retain approximate location derived from the connection even when IP storage is disabled. Turn on **Prevent Storing of IP Addresses** in the project's Security & Privacy settings so Sentry doesn't keep it.

## How it behaves

- Sending happens on the two background I/O threads. At most 16 reports wait, and later ones are dropped.
- The same failure is sent once every ten minutes with a count of the repeats. A run sends at most 50 failures and panics.
- During an outage a report is tried four times over about three minutes, then dropped. A rate limit pauses sending for as long as Sentry asks.
- Turning reporting off cancels the request under way and discards the queue. Data that already left the computer can't be recalled. Quitting discards the queue too.
- Only a panic on the main thread waits for its report, for up to two seconds.

## Set up the project

1. Create a Sentry project with the **Rust** platform.
2. Turn on **Prevent Storing of IP Addresses**, and leave **Store Minidumps As Attachments** off.
3. Add these stack trace rules, so that panics group by where they happened and not by the code that reports them:

   ```
   stack.function:panorama_app::error_reporting::* -app -group
   stack.function:backtrace::* -app -group
   ```

4. Create an organization auth token that can upload debug files and nothing else.
5. Add these to the GitHub repository:

   | Name | Kind | Used by |
   |---|---|---|
   | `PANORAMA_SENTRY_DSN` | Secret | The Windows build |
   | `SENTRY_AUTH_TOKEN` | Secret | The symbol upload only |
   | `SENTRY_ORG`, `SENTRY_PROJECT` | Variables | The symbol upload only |

Without the last three the release still publishes and the upload is skipped with a notice.

## Symbols

Panic reports hold addresses. Sentry turns them into functions and lines with the symbols of that exact build, matched by build ID.

**Windows.** Pushing a version tag builds with line tables and passes `panorama.pdb` to a separate job, which uploads it with Sentry CLI 4.8.0, checked against a fixed hash. Between the two jobs the file is a workflow artifact that anyone who can read the repository can download for seven days.

**macOS.** Build the package and its symbols together, with `PANORAMA_SENTRY_DSN` in the environment:

```sh
CARGO_PROFILE_RELEASE_DEBUG=line-tables-only CARGO_PROFILE_RELEASE_SPLIT_DEBUGINFO=packed \
  scripts/package-macos.sh
scripts/stage-macos-symbols.sh
```

The second script fails if the symbols came from another build. Then, with Sentry CLI 4 (`sentry --version`) signed in, list what would be uploaded and upload it:

```sh
sentry debug-files upload target/symbols --type dsym --no-upload
SENTRY_ORG=<org> SENTRY_PROJECT=<project> \
  sentry debug-files upload target/symbols --type dsym --wait
```

Upload before sharing the app. Symbols that arrive after a crash don't change reports already processed.

## Check delivery

`error_report_check` sends one made-up failure through the app’s reporting code, labelled `synthetic`. Loopback checks also send a panic and a timing sample. It prints event IDs and how many were accepted, never the address.

To see exactly what would be sent, without a project:

```sh
cargo run -p panorama-app --example error_report_check -- --local
```

To send to the project in `PANORAMA_SENTRY_DSN`, load it from an untracked file so it stays out of the command and shell history:

```sh
( set -a; . ./.env.local; set +a; cargo run -p panorama-app --example error_report_check )
```

To check that a packaged build's panic resolves to a function and line, turn on **Send error reports** in that build, quit, and start it with `--synthetic-panic`. It panics five seconds after the window opens:

```sh
target/package/Panorama.app/Contents/MacOS/panorama --synthetic-panic
```

```powershell
& "$env:LOCALAPPDATA\PanoramaApp\current\panorama.exe" --synthetic-panic
```

The issue should name `main.rs` in the release you built. `PANORAMA_SENTRY_DSN` in the environment replaces the built-in address for one run, and an empty value turns reporting off for that run.

## Gaps

- Crashes in libmpv, graphics drivers or other native code, running out of memory and forced quits are not reported. Native crash dumps can hold memory contents, so they stay off.
- Panics before storage opens, and panics off the main thread that end the process at once, can be lost.
- A lookup reports a connection problem or a timeout, without separating DNS, TCP and TLS.
- Failures in VLC and other external players are not reported.
- The time of a report is approximately when someone was using Panorama.
