# Panorama

An unofficial Stremio client for browsing and watching films, with a calm, editorial layout. It is a native desktop app for macOS (Apple Silicon) and Windows (x64), written in Rust with GPUI, and plays video through mpv.

Panorama is not affiliated with Stremio. It does not host or provide any content: films come from the addons already installed on your own Stremio account.

## What it does

- **Browse.** A featured film, then a grid from your addons' catalogs, with a switcher that remembers your choice. Signed out, it uses Cinemeta.
- **Search.** Films across your search-capable addons.
- **Sign in with Stremio.** Your password goes to Stremio only and is never stored.
- **Watch.** Film and show details, seasons and episodes, and playable sources from every installed stream addon. Sources play directly in Panorama, so no Stremio Service is needed.
- **Audio and subtitles.** Pick audio tracks, choose embedded or addon subtitles, and adjust how subtitles look. An addon's subtitle that runs early or late can be matched to the film's own.
- **Resume.** Progress syncs through your Stremio account.
- **Addons.** List, install by URL, configure, reorder, and remove addons, and choose the metadata source.
- **Discord activity (optional).** Shows what you're watching. Off by default.

Not included: an addon discovery catalog.

## Quick start

Install [rustup](https://rustup.rs); the workspace selects its own toolchain. Then:

```sh
cargo run -p panorama-app
```

Playback needs a libmpv runtime. On macOS, build it once and point the app at it:

```sh
python3 scripts/build-macos-libmpv.py
scripts/stage-macos-libmpv.sh
PANORAMA_LIBMPV_DIR=$PWD/target/libmpv cargo run -p panorama-app
```

On Windows, `pwsh scripts/stage-windows-libmpv.ps1` downloads and verifies the pinned build (it needs 7-Zip).

To give Panorama to someone on Windows, build the installer with [Velopack](https://velopack.io) (needs 7-Zip and the .NET SDK, then `dotnet tool install -g vpk --version 1.3.39-g8d2844f`):

```powershell
pwsh scripts/package-windows-installer.ps1
```

It writes `target/velopack/PanoramaApp-win-Setup.exe` and the update feed beside it. The installer needs no administrator rights, installs to `%LocalAppData%\PanoramaApp` (apart from the user data in `%LocalAppData%\Panorama`), and adds Start menu and desktop shortcuts. Panorama registers `panorama://` watch party invite links itself on launch.

Installed copies update themselves from GitHub Releases: at launch Panorama checks for a newer release and downloads it in the background, the account menu offers **Restart to update**, and otherwise the update is applied when Panorama quits. Pushing a version tag such as `v0.1.3` runs `.github/workflows/release.yml`, which builds the installer and publishes it with the feed to that tag's release.

To look around without an account, run on fixture data: `cargo run -p panorama-app -- --fixtures`.

## Project layout

```text
crates/panorama-app    GPUI interface: routes, theme, motion, playback UI
crates/panorama-core   UI-free logic: Stremio core, addons, store, images, media proxy, torrents, Discord
crates/panorama-mpv    libmpv host, loaded at runtime
libmpv                 Pinned libmpv sources, patches, and licence notices
scripts                libmpv build and stage, macOS and Windows packaging
native/spikes                 Phase 0 feasibility spikes
```

Module-level detail, dependency rationale, and test coverage are in [ARCHITECTURE.md](ARCHITECTURE.md).

## Security and privacy

- Your Stremio password is sent to Stremio only. The session lives in Panorama's local SQLite store until you sign out.
- Addon metadata, URLs, and stream fields are treated as untrusted, length-capped, and never rendered as markup.
- Source URLs and loopback session tokens are never logged. The media proxy and torrent engine bind to `127.0.0.1` and require a per-session token.
- Error reports to Sentry are off until you turn them on in Settings → Diagnostics. [ERROR-REPORTING.md](ERROR-REPORTING.md) lists every field and how to check it.
- HTTP sources play through that proxy. The [direct playback experiment](crates/panorama-core/DIRECT_PLAYBACK.md) lets libmpv fetch eligible files from one explicitly trusted HTTPS origin.

## Fonts

The interface uses bundled Aspekta at weights 400, 500, and 700, under the SIL Open Font License 1.1 ([licence](crates/panorama-app/assets/fonts/OFL.txt)).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## Licence

Panorama is licensed under the [GNU General Public License, version 3 or later](LICENSE). It plays video through libmpv, which is GPL. The licences of libmpv and everything it includes ship with each package; the Windows details are in [`libmpv/windows-licenses/`](libmpv/windows-licenses/README.md) and the macOS ones in [`libmpv/macos-SOURCE.md`](libmpv/macos-SOURCE.md).
