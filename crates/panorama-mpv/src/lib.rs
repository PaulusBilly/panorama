//! Non-blocking libmpv host with owned Windows and macOS video surfaces.
#![deny(unsafe_op_in_unsafe_fn)]

mod error;
mod events;
#[allow(unsafe_code)]
mod ffi;
// Only Windows takes the device away from a running player.
#[cfg(any(windows, test))]
mod gpu_watch;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod macos;
mod options;
mod player;
mod sound;
mod subtitle;
mod types;
mod updates;
/// Windows surfaces.
#[cfg(windows)]
#[allow(unsafe_code)]
pub mod win32;

pub use error::MpvError;
pub use events::subtitle_source;
pub use ffi::clip::{Clip, ClipFrame, ClipState, MAX_CLIP_HEIGHT, MAX_CLIP_WIDTH};
#[cfg(target_os = "macos")]
pub use macos::{VideoSurface, displays_hdr};
pub use options::{
    FAST_RENDER_OPTIONS, FINE_RENDER_OPTIONS, INTEGRATED_RENDER_OPTIONS, LOOPBACK_HTTP_OPTIONS,
    SHARP_SCALE,
};
pub use player::{EXTRA_OPTIONS, Mpv, MpvLibrary, PROPERTIES, Player, opens_as_subtitle};
pub use subtitle::SubtitleStyle;
pub use types::*;
#[cfg(windows)]
pub use win32::VideoSurface;
