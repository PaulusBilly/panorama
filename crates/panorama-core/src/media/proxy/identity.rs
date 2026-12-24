//! Telling the same file from another by its bytes.
//!
//! Many hosts send no validator, or a different one from each server of a CDN, so a missing or
//! changed validator proves nothing. A resumed transfer asks for the last bytes it holds again,
//! and a refreshed link is asked for the start of the file; only bytes that differ end a session.

use super::session::{Session, cancelled};
use crate::media::{MediaError, fetch::MediaBody, lock};
use bytes::{Bytes, BytesMut};
use futures::StreamExt;

/// How much of the start of the file identifies it.
pub(super) const OPENING_BYTES: u64 = 4096;
/// Most held bytes a resumed transfer asks for again.
const OVERLAP_BYTES: usize = 4096;

/// A resumed response carries another validator than the held bytes came with, and was asked for
/// without an overlap to compare. The transfer asks again with one.
pub(super) const UNCOMPARED: MediaError = MediaError::Representation("Media validator changed");

/// The end of what a transfer holds, asked for again and compared before anything is added.
pub(super) struct Overlap(Bytes);

impl Overlap {
    /// Empty while the host keeps sending `served`, the validator the held bytes came with.
    pub(super) fn new(held: &[u8], served: Option<&str>, current: Option<&str>) -> Self {
        let length = if served.is_some() && served == current {
            0
        } else {
            held.len().min(OVERLAP_BYTES)
        };
        Self(Bytes::copy_from_slice(&held[held.len() - length..]))
    }

    /// Bytes still to compare.
    pub(super) fn bytes(&self) -> u64 {
        self.0.len() as u64
    }

    /// Takes the overlap off the front of `part`, or fails if it differs from the held bytes.
    pub(super) fn compare(&mut self, part: &mut Bytes) -> Result<(), MediaError> {
        let length = self.0.len().min(part.len());
        if part.split_to(length) != self.0.split_to(length) {
            return Err(MediaError::Representation("Media content changed"));
        }
        Ok(())
    }
}

/// What a transfer just added that matters to telling files apart.
pub(super) enum Added {
    /// The start of the file so far.
    Opening(Bytes),
    /// The first bytes of a chunk after the opening one.
    LaterChunk,
}

impl Added {
    /// `data` is what chunk `index` holds, of which `before` bytes are older.
    pub(super) fn new(index: u64, before: usize, data: &[u8]) -> Option<Self> {
        let limit = OPENING_BYTES as usize;
        if index > 0 {
            (before == 0).then_some(Self::LaterChunk)
        } else {
            (before < limit)
                .then(|| Self::Opening(Bytes::copy_from_slice(&data[..data.len().min(limit)])))
        }
    }
}

/// Whether a failed request may mean the link no longer leads to this file, so that it is
/// refreshed: refused, or answered for another size. A file that became shorter answers 416.
pub(super) fn needs_refresh(error: &MediaError) -> bool {
    error.link_refused()
        || matches!(
            error,
            MediaError::Status(416)
                | MediaError::Representation(
                    "Media representation changed" | "Media range changed"
                )
        )
}

impl Session {
    /// Remembers the start of the file once there is enough of it, or fails if it differs from
    /// the one already known: from a refreshed link, or from before the chunk was dropped.
    pub(super) fn keep(&self, added: Added) -> Result<(), MediaError> {
        let mut state = lock(&self.state);
        let opening = match added {
            Added::LaterChunk => {
                state.past_opening = true;
                return Ok(());
            }
            Added::Opening(opening) => opening,
        };
        let enough = state
            .size
            .is_some_and(|size| opening.len() as u64 == size.min(OPENING_BYTES));
        if enough && *state.fingerprint.get_or_insert_with(|| opening.clone()) != opening {
            return Err(MediaError::Representation("Media content changed"));
        }
        Ok(())
    }

    /// Stops trusting the validator of link `generation` once a response disagrees with it, so
    /// later resumes compare bytes at once.
    pub(super) fn check_validator(&self, found: Option<&str>, generation: u64) {
        let mut state = lock(&self.state);
        if state.generation == generation && state.validator.as_deref() != found {
            state.validator = None;
        }
    }

    /// The first `length` bytes of `body`, which must all arrive within the stall timeout: a
    /// host that trickles them would hold up every transfer waiting for the refresh.
    pub(super) async fn read_opening(
        &self,
        body: &mut MediaBody,
        length: usize,
    ) -> Result<Bytes, MediaError> {
        let read = async {
            let mut opening = BytesMut::with_capacity(length);
            while opening.len() < length {
                let part = body.next().await.ok_or(MediaError::Transport)??;
                opening.extend_from_slice(&part[..part.len().min(length - opening.len())]);
            }
            Ok::<_, MediaError>(opening.freeze())
        };
        tokio::select! {
            _ = cancelled(self.stop_signal.subscribe()) => Err(MediaError::Closed),
            opening = tokio::time::timeout(self.stall_timeout, read) => opening.map_err(|_| MediaError::Timeout)?,
        }
    }
}
