//! Downloads beside playback, such as the index of a film's own subtitles.
//!
//! These never become a reader: the player's reader stays the one read-ahead follows, the
//! adaptive transfer takes no seek from them, and one that fails ends only what asked for it.

use super::{
    CHUNK_BYTES,
    session::{Session, State, cancelled},
};
use crate::media::{
    MediaError, lock,
    policy::{BufferingSample, MAX_PARALLEL, TRANSFER_LOW_SECONDS},
    range::{media_validator, validate_media_range},
};
use bytes::{Bytes, BytesMut};
use futures::StreamExt;
use std::{
    ops::Range,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

/// Tries at one chunk. Playback asks again for minutes; this can simply be asked for again.
const TRIES: usize = 2;
/// How often to look again whether playback leaves room, besides when a transfer ends.
const LOOK_AGAIN: Duration = Duration::from_millis(250);

/// Whether playback needs the whole connection. `sample` counts what the chunked transfer holds
/// as buffered; the adaptive one keeps far less ahead, so there half as much is still enough.
pub(super) fn strained(state: &State, sample: &BufferingSample, chunked: bool) -> bool {
    let speed = if sample.playback_speed.is_finite() {
        sample.playback_speed.max(0.25)
    } else {
        1.0
    };
    let low = if chunked {
        TRANSFER_LOW_SECONDS
    } else {
        TRANSFER_LOW_SECONDS / 2.0
    };
    // What the proxy holds can't be told in seconds without the film's rate.
    let unmeasured = chunked && sample.source_mbps.is_none() && state.held >= CHUNK_BYTES;
    sample.buffering
        || state.troubled > 0
        || (!unmeasured
            && sample
                .buffered_seconds
                .is_some_and(|seconds| seconds / speed < low))
}

/// Room for one download beside playback, which counts as a connection while this is held.
struct Room<'a>(&'a Session);
impl Drop for Room<'_> {
    fn drop(&mut self) {
        lock(&self.0.state).beside -= 1;
        self.0.capacity.notify_waiters();
    }
}

impl Session {
    /// The bytes of `range`, downloading at most `left` chunks more for them, while playback can
    /// spare the connection.
    pub async fn index(&self, range: Range<u64>, left: &AtomicUsize) -> Option<Bytes> {
        tokio::select! {
            _ = cancelled(self.stop_signal.subscribe()) => None,
            bytes = self.gather(range, left) => bytes,
        }
    }

    async fn gather(&self, range: Range<u64>, left: &AtomicUsize) -> Option<Bytes> {
        let chunks = range.start / CHUNK_BYTES..range.end.div_ceil(CHUNK_BYTES);
        let missing = chunks
            .clone()
            .filter(|index| !self.cache.has(&self.key(*index)))
            .count();
        if range.is_empty() || missing > left.load(Ordering::Relaxed) {
            return None;
        }
        let mut bytes = BytesMut::with_capacity(usize::try_from(range.end - range.start).ok()?);
        for index in chunks {
            let key = self.key(index);
            let chunk = match self.cache.get(&key).await {
                Some(chunk) => chunk,
                None => {
                    left.try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                        left.checked_sub(1)
                    })
                    .ok()?;
                    let chunk = self.beside(index).await?;
                    // One the cache has no room for still serves this once.
                    let _ = self.cache.put(&key, chunk.clone()).await;
                    chunk
                }
            };
            let start = index * CHUNK_BYTES;
            let from = range.start.max(start) - start;
            let to = range.end.min(start + CHUNK_BYTES) - start;
            bytes.extend_from_slice(chunk.get(from as usize..to as usize)?);
        }
        Some(bytes.freeze())
    }

    /// Downloads one chunk, giving way whenever playback runs low.
    async fn beside(&self, index: u64) -> Option<Bytes> {
        let mut tries = 0;
        loop {
            let _room = self.spared().await?;
            tokio::select! {
                biased;
                _ = cancelled(self.strained.subscribe()) => {}
                fetched = self.fetch_beside(index) => match fetched {
                    Ok(bytes) => return Some(bytes),
                    Err(MediaError::Transport | MediaError::Timeout) if tries + 1 < TRIES => {
                        tries += 1;
                    }
                    Err(_) => return None,
                },
            }
        }
    }

    /// Waits until playback can spare one connection more than it uses. `None` once closed.
    async fn spared(&self) -> Option<Room<'_>> {
        loop {
            self.cooldown().await.ok()?;
            let ended = self.capacity.notified();
            tokio::pin!(ended);
            ended.as_mut().enable();
            let strained = *self.strained.borrow();
            if !strained {
                let mut state = lock(&self.state);
                // A host that pushed back gets no more than playback was cut down to, and any
                // other no more than the session may ask of it.
                let most = if state.stall_cap == MAX_PARALLEL {
                    state.hard_limit()
                } else {
                    state.parallel()
                };
                if state.troubled == 0 && state.active + state.beside < most {
                    state.beside += 1;
                    return Some(Room(self));
                }
            }
            tokio::select! {
                _ = ended => {}
                _ = tokio::time::sleep(LOOK_AGAIN) => {}
            }
        }
    }

    async fn fetch_beside(&self, index: u64) -> Result<Bytes, MediaError> {
        let (source, validator, total) = {
            let state = lock(&self.state);
            (state.source.clone(), state.validator.clone(), state.size)
        };
        let start = index * CHUNK_BYTES;
        let length = total
            .unwrap_or(0)
            .min(start + CHUNK_BYTES)
            .checked_sub(start)
            .filter(|length| *length > 0)
            .ok_or(MediaError::Representation("Media range changed"))?;
        let end = start + length - 1;
        let mut response = self
            .request(source, start, end, validator.clone(), self.stall_timeout)
            .await?;
        if response.status != 206 {
            return Err(MediaError::Status(response.status));
        }
        validate_media_range(&response.headers, start, end, total)?;
        if validator.is_some() && media_validator(&response.headers) != validator {
            return Err(MediaError::Representation("Media validator changed"));
        }
        let mut bytes = BytesMut::with_capacity(length as usize);
        while let Some(part) = tokio::time::timeout(self.stall_timeout, response.body.next())
            .await
            .map_err(|_| MediaError::Timeout)?
        {
            let part = part?;
            if part.len() as u64 > length - bytes.len() as u64 {
                return Err(MediaError::Representation("Overlong media range"));
            }
            bytes.extend_from_slice(&part);
        }
        if bytes.len() as u64 != length {
            return Err(MediaError::Transport);
        }
        Ok(bytes.freeze())
    }
}
