//! Makes films, breaks their subtitles in known ways and scores what the engine does about it.
pub mod cases;
pub mod film;
pub mod random;
pub mod score;

/// The app's own source, built without the rest of its crate.
#[path = "../../../crates/panorama-core/src/subtitle_sync/mod.rs"]
pub mod subtitle_sync;
