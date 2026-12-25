# Vendored crates

## stremio-watched-bitfield

Copied unmodified from https://github.com/Stremio/stremio-core at revision
`474ffaa42e0b7b9bcba0dd99368c41e828579dec` (MIT, see `LICENSE.md` beside it), except for one line in
`Cargo.toml`: `flate2 = "1.0.*"` became `flate2 = "1"`.

Upstream's requirement only allows flate2 1.0.x. GPUI needs flate2 1.1 or newer through `usvg`, and
Cargo will not select two 1.x versions of one crate, so `stremio-core` and GPUI cannot share a
workspace without this. The workspace `[patch]` section in `Cargo.toml` points
`stremio-core`'s dependency here. Remove this directory once upstream relaxes the requirement.

## gpui_renderer_d3d11

Copied unmodified from the `gpui_renderer_d3d11` 0.3.0 package on crates.io (Apache-2.0, see
`LICENSE-APACHE` beside it), without its lockfile, except for one argument in
`src/directx_renderer.rs`: `CreateTargetForHwnd(hwnd, false)` became `CreateTargetForHwnd(hwnd, true)`.

mpv draws into a child window. With `true`, as in `gpui-pre` 0.3.9, GPUI's content is composed above
child windows, so the player's controls show over the film. Upstream switched to
`false` in https://github.com/zed-industries/zed/pull/66368 so that web views would show, which puts
the film over every control. The app cannot reach the composition target to change it.

The workspace `[patch.crates-io]` section points GPUI at this copy, and applies only to 0.3.0: copy
the crate again whenever GPUI is updated, and check the player's controls on Windows. Remove this
directory once GPUI can place its content above a child window; its `NativeView` element does, but
only on macOS in 0.3.0.
