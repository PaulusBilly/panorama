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

## librqbit

Copied unmodified from the `librqbit` 9.1.0 package on crates.io (Apache-2.0, see `LICENSE-APACHE`
beside it), without its lockfile, readme, `webui`, `examples` and `resources`, except for three
files. Each change is marked with a `Panorama:` comment.

- `src/torrent_state/streaming.rs`: when a stream begins to wait for a piece, `poll_read` notifies
  `new_pieces_notify`. `register_waker` returns whether the wait is new, and `set_position` clears
  the waker, so this happens once per piece waited for.
- `src/torrent_state/live/mod.rs`: `new_pieces_notify` is `pub(crate)`. In
  `task_peer_chunk_requester`, the notification is awaited from the top of the loop, and also ends
  the sleep of a peer whose torrent was finished.
- `src/piece_tracker.rs`: `mark_piece_hash_ok` also removes the piece from `inflight`.

Peers that find nothing to request sleep for up to five seconds, and upstream wakes them only when
another peer dies or sends a bad piece, so a seek past what had arrived waited out that sleep.
Nothing public reaches the notification, and restarting the torrent instead drops every connection
and what is in flight.

While a piece's hash is checked, another peer can reserve it again. Upstream never ends that
reservation, so idle peers steal the piece from each other and download it anew, for as long as the
torrent runs; woken peers would do so before they fetch what the reader waits for.

The workspace `[patch.crates-io]` section applies only to 9.1.0: when librqbit is updated, copy the
crate again or drop the patch, and run `torrent::tests::seek`, which covers all of this. Remove this
directory once upstream wakes peers for streams and ends such reservations.
