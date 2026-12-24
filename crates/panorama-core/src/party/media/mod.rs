//! One file the host picked, streamed to friends in the party straight from machine to machine.
//!
//! The party's own connection stays the authority. Over it a guest agrees to share its address,
//! the host names who may exchange what, and the host vouches for every piece of a chunk by its SHA-256.
//! The bytes travel on separate connections with a key made for this one file, straight from
//! machine to machine: Panorama sends none of the film through a third party, and relays only
//! tell it which address the internet sees it at. Someone who changed their copy can do what they
//! like with the parts of the film they were given.
//!
//! Every chunk belongs to one helper, whom everyone works out the same way. A helper fetches its own chunks from the host
//! and hands them to the others, so the host sends each one about once. A helper fetches only
//! from the host for someone else, so requests never travel in circles.

mod access;
mod directory;
mod file;
mod links;
mod node;
mod session;
mod source;
mod store;
mod wire;

pub use directory::{Permissions, Viewer};
pub use file::{FileError, SharedFile};
pub use links::MediaNetwork;
pub use node::{Transfers, Uploads};
pub use session::{GuestMedia, HostMedia, MediaSetupError};
pub use source::PartyFetch;
pub use wire::{Card, Digest, Generation, MediaDown, MediaUp, Route, SharedInfo};

/// Bytes in every chunk but the last.
pub const CHUNK: u64 = crate::media::proxy::CHUNK_BYTES;

/// Bytes in every piece of a chunk but the last. A piece is checked and used, or passed on, as
/// soon as it is here, and what a broken transfer already brought is not fetched again.
const PIECE_BYTES: usize = 256 * 1024;
/// Pieces in every chunk but the last.
const PIECES: usize = CHUNK as usize / PIECE_BYTES;

/// How many chunks a file of `size` bytes has.
fn chunks(size: u64) -> u64 {
    size.div_ceil(CHUNK)
}

/// How many bytes chunk `index` of a file of `size` bytes has, `None` past its end.
fn chunk_len(size: u64, index: u64) -> Option<usize> {
    let start = index.checked_mul(CHUNK)?;
    let left = size.checked_sub(start).filter(|left| *left > 0)?;
    usize::try_from(left.min(CHUNK)).ok()
}

/// How many pieces a chunk of `len` bytes has.
fn pieces(len: usize) -> usize {
    len.div_ceil(PIECE_BYTES)
}

/// How many bytes piece `at` of a chunk of `len` bytes has.
fn piece_len(len: usize, at: usize) -> usize {
    len.saturating_sub(at * PIECE_BYTES).min(PIECE_BYTES)
}

#[cfg(test)]
mod tests;
