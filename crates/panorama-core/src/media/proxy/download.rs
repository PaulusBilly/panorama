//! Streaming retries and link refresh.

use super::MediaProxyEvent;
use super::{
    CHUNK_BYTES,
    identity::{Added, OPENING_BYTES, Overlap, UNCOMPARED, needs_refresh},
    outage::Troubled,
    session::{Chunk, Session, cancelled},
};
use crate::media::{
    MediaError,
    fetch::FetchResponse,
    lock,
    policy::MAX_PARALLEL,
    range::{header, media_validator, validate_media_range},
};
use futures::StreamExt;
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tokio::time::Instant;

/// Whether a failed transfer should leave the server alone for a while, with one connection
/// fewer, rather than retry at once. A server that stalls, says it is busy, or won't take a
/// connection at all may be limiting this client, and asking again at full width keeps it
/// blocked: some hosts stop answering for a minute or more after a burst of connections.
fn backs_off(error: &MediaError, progressed: bool) -> bool {
    match error {
        MediaError::Timeout | MediaError::Status(429 | 503) => true,
        MediaError::Transport => !progressed,
        _ => false,
    }
}

impl Session {
    /// Whether `error` should leave the source alone for a while.
    pub(super) fn backs_off(&self, error: &MediaError, progressed: bool) -> bool {
        !self.from_peers && backs_off(error, progressed)
    }

    /// Whether the seventh failed try in a row ends the transfer, unless the session has
    /// played and waits out the outage instead (see `outlasts`). A server that is backing it
    /// off gets four of the longest waits from when the trouble began (two minutes with the
    /// 8 s stall timeout), so a host that stops answering for a minute is waited out.
    pub(super) fn gives_up(&self, attempt: u32, throttled: bool, trouble_since: Instant) -> bool {
        attempt >= 6 && !(throttled && trouble_since.elapsed() < self.max_cooldown * 4)
    }
}

/// Marks a chunk's request open while it holds a connection.
struct Connected<'a>(&'a Chunk);
impl<'a> Connected<'a> {
    fn new(chunk: &'a Chunk) -> Self {
        chunk.connected.store(true, Ordering::SeqCst);
        Self(chunk)
    }
}
impl Drop for Connected<'_> {
    fn drop(&mut self) {
        self.0.connected.store(false, Ordering::SeqCst);
    }
}

pub(super) struct Active(pub(super) Arc<Session>);
impl Drop for Active {
    fn drop(&mut self) {
        lock(&self.0.state).active -= 1;
        self.0.capacity.notify_waiters();
    }
}

impl Session {
    pub async fn download(
        self: &Arc<Self>,
        index: u64,
        chunk: &Arc<Chunk>,
        initial: Option<(FetchResponse, Active)>,
        length: u64,
    ) -> Result<(), MediaError> {
        let start = index * CHUNK_BYTES;
        let end = start + length - 1;
        let mut attempt = 0_u32;
        let mut trouble_since: Option<Instant> = None;
        let mut trouble = Troubled::new(self);
        // The validator the held bytes came with.
        let mut served: Option<String> = None;
        let (mut initial, mut held) = initial.unzip();
        loop {
            let active = loop {
                if let Some(active) = held.take() {
                    break (active, Connected::new(chunk));
                }
                self.cooldown().await?;
                let capacity = self.capacity.notified();
                // A stop and freed capacity can wake this together: check the stop first,
                // so a closing session or a dropped chunk never starts a request.
                if self.stopped() || *chunk.stop.borrow() {
                    return Err(MediaError::Closed);
                }
                {
                    let mut state = lock(&self.state);
                    // The chunk a reader is waiting on may take one connection beyond the
                    // cap, rather than stopping a request in flight, unless the host is
                    // pushing back.
                    let waited_on = state.stall_cap == MAX_PARALLEL
                        && state
                            .readers
                            .values()
                            .any(|reader| reader.position / CHUNK_BYTES == index);
                    let extra = usize::from(waited_on);
                    if state.active < state.parallel() + extra
                        && state.active + state.beside < state.hard_limit() + extra
                    {
                        state.start_transfer();
                        break (Active(self.clone()), Connected::new(chunk));
                    }
                }
                capacity.await;
            };
            // Whole, but its response never ended: ask for the last byte again, and compare
            // the ones before it.
            if attempt > 0 && lock(&chunk.data).data.len() as u64 == length {
                lock(&chunk.data).data.truncate(length as usize - 1);
                served = None;
            }
            let (source, validator, total, generation) = {
                let state = lock(&self.state);
                (
                    state.source.clone(),
                    state.validator.clone(),
                    state.size,
                    state.generation,
                )
            };
            let (received, mut overlap) = {
                let data = lock(&chunk.data);
                (
                    data.data.len() as u64,
                    Overlap::new(&data.data, served.as_deref(), validator.as_deref()),
                )
            };
            let expected_start = start + received - overlap.bytes();
            let response = match initial.take() {
                Some(response) => Ok(response),
                None => {
                    self.request(source, expected_start, end, self.stall_timeout)
                        .await
                }
            };
            let mut retry_after = None;
            let result = async {
                let mut response = response?;
                retry_after = header(&response.headers, "retry-after").map(str::to_owned);
                if response.status != 206 {
                    return Err(if response.status == 200 {
                        MediaError::Representation("Media representation changed")
                    } else {
                        MediaError::Status(response.status)
                    });
                }
                validate_media_range(&response.headers, expected_start, end, total)?;
                let found = media_validator(&response.headers);
                self.check_validator(found.as_deref(), generation);
                if received > 0 && overlap.bytes() == 0 && found != served {
                    return Err(UNCOMPARED);
                }
                loop {
                    let next = tokio::time::timeout(self.stall_timeout, response.body.next())
                        .await
                        .map_err(|_| MediaError::Timeout)?;
                    let Some(part) = next else {
                        break;
                    };
                    let mut part = part?;
                    let read = part.len();
                    self.received(read);
                    overlap.compare(&mut part)?;
                    if part.is_empty() {
                        continue;
                    }
                    let added = {
                        let mut data = lock(&chunk.data);
                        if part.len() as u64 > length - data.data.len() as u64 {
                            return Err(MediaError::Representation("Overlong media range"));
                        }
                        let before = data.data.len();
                        data.data.extend_from_slice(&part);
                        Added::new(index, before, &data.data)
                    };
                    if let Some(added) = added {
                        self.keep(added)?;
                    }
                    served.clone_from(&found);
                    trouble.clear();
                    chunk.notify.notify_waiters();
                    self.paced(read).await;
                }
                if lock(&chunk.data).data.len() as u64 != length {
                    return Err(MediaError::Transport);
                }
                lock(&self.state).cooldown = self.base_cooldown;
                Ok(())
            }
            .await;
            let error = match result {
                Ok(()) => return Ok(()),
                Err(error) => error,
            };
            if self.stopped() || *chunk.stop.borrow() {
                return Err(MediaError::Closed);
            }
            if error == UNCOMPARED {
                served = None;
                continue;
            }
            let refresh = needs_refresh(&error);
            if matches!(error, MediaError::Representation(_)) && !refresh {
                return Err(error);
            }
            if refresh
                && let Err(failure) = self.reresolve(generation).await
                && !self.outlasts(&failure)
            {
                self.fail(failure.clone());
                return Err(failure);
            }
            self.lift_for_trouble();
            let progressed = lock(&chunk.data).data.len() as u64 > received;
            let throttled = self.backs_off(&error, progressed);
            if progressed {
                trouble_since = None;
            }
            let trouble_since = *trouble_since.get_or_insert_with(Instant::now);
            if throttled {
                self.throttle(retry_after.as_deref());
                let state = lock(&self.state);
                let mut surplus = state.active.saturating_sub(state.parallel());
                for other_index in &state.chunk_order {
                    if surplus == 0 {
                        break;
                    }
                    let Some(other) = state.chunks.get(other_index) else {
                        continue;
                    };
                    if *other_index == index
                        || state
                            .readers
                            .values()
                            .any(|reader| reader.position / CHUNK_BYTES == *other_index)
                        || lock(&other.data).complete.is_some()
                    {
                        continue;
                    }
                    other.stop.send_replace(true);
                    other.notify.notify_waiters();
                    surplus -= 1;
                }
            }
            let parallel = lock(&self.state).parallel();
            self.emit(MediaProxyEvent::RangeRetry {
                index,
                attempt,
                status: match error {
                    MediaError::Status(status) => Some(status),
                    _ => None,
                },
                stalled: error == MediaError::Timeout,
                parallel,
            });
            let surplus_prefetch = {
                let state = lock(&self.state);
                throttled
                    && !state
                        .readers
                        .values()
                        .any(|reader| reader.position / CHUNK_BYTES == index)
                    && state
                        .chunks
                        .values()
                        .filter(|entry| entry.running.load(std::sync::atomic::Ordering::SeqCst))
                        .count()
                        > state.parallel()
            };
            if surplus_prefetch {
                return Err(MediaError::Closed);
            }
            let ended = self.gives_up(attempt, throttled, trouble_since);
            let outlasts = self.troubled(&mut trouble, index, attempt, &error);
            if ended && !outlasts {
                return Err(error);
            }
            drop(active);
            if ended {
                self.wait_out(attempt, generation, Some(chunk.stop.subscribe()))
                    .await?;
            } else if !throttled {
                tokio::time::sleep(Duration::from_millis(500 * 2_u64.pow(attempt.min(3)))).await;
            }
            attempt = attempt.saturating_add(1);
        }
    }
    pub(super) async fn reresolve(&self, generation: u64) -> Result<(), MediaError> {
        let _guard = tokio::select! { _ = cancelled(self.stop_signal.subscribe()) => return Err(MediaError::Closed), guard = self.resolve_lock.lock() => guard };
        if self.stopped() {
            return Err(lock(&self.state)
                .error
                .clone()
                .unwrap_or(MediaError::Closed));
        }
        if lock(&self.state).generation != generation {
            return Ok(());
        }
        let last = {
            let mut state = lock(&self.state);
            while state
                .resolves
                .front()
                .is_some_and(|time| time.elapsed() >= Duration::from_secs(600))
            {
                state.resolves.pop_front();
            }
            if state.resolves.len() >= 3 {
                return Err(MediaError::ResolveLimit);
            }
            state.resolves.back().copied()
        };
        if let Some(last) = last {
            tokio::select! { _ = cancelled(self.stop_signal.subscribe()) => return Err(MediaError::Closed), _ = tokio::time::sleep_until(last + Duration::from_secs(30)) => {} }
        }
        lock(&self.state).resolves.push_back(Instant::now());
        self.renew().await
    }

    /// Replaces the source with a fresh link to the same media: a file of the same size that
    /// opens with the same bytes. Its validator may differ.
    pub(super) async fn renew(&self) -> Result<(), MediaError> {
        let fresh = if let Some(resolver) = &self.resolver {
            tokio::select! { _ = cancelled(self.stop_signal.subscribe()) => return Err(MediaError::Closed), result = tokio::time::timeout(Duration::from_secs(90), resolver.resolve(self.original.clone())) => result.map_err(|_| MediaError::ResolverFailed)?.map_err(|_| MediaError::ResolverFailed)? }
        } else {
            self.original.clone()
        };
        let total = lock(&self.state).size;
        let last = total.map_or(0, |total| total.min(OPENING_BYTES).saturating_sub(1));
        let mut retried = false;
        let (response, opening) = loop {
            let mut response = self
                .request(fresh.clone(), 0, last, Duration::from_secs(90))
                .await?;
            if response.status != 206 {
                return Err(MediaError::Status(response.status));
            }
            let range = validate_media_range(&response.headers, 0, last, None)?;
            if Some(range.total) != total {
                return Err(MediaError::Representation("Resolved media size changed"));
            }
            match self
                .read_opening(&mut response.body, last as usize + 1)
                .await
            {
                Ok(opening) => break (response, opening),
                Err(MediaError::Transport | MediaError::Timeout) if !retried => retried = true,
                Err(error) => return Err(error),
            }
        };
        let validator = media_validator(&response.headers);
        let mut state = lock(&self.state);
        let same = match (&state.fingerprint, &state.validator, &validator) {
            (Some(known), ..) => *known == opening,
            // The start of the file never arrived, but later chunks did, and only the
            // validators can say whether the new link continues those.
            (None, Some(known), Some(found)) if state.past_opening => known == found,
            // Nothing else to compare. A resumed opening chunk compares the bytes it holds.
            _ => true,
        };
        if !same {
            return Err(MediaError::Representation("Media identity changed"));
        }
        state.fingerprint = Some(opening);
        state.validator = validator;
        state.source = response.final_source;
        state.generation += 1;
        Ok(())
    }
}
