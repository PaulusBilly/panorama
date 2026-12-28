//! Streaming retries and link refresh.

use super::MediaProxyEvent;
use super::{
    CHUNK_BYTES,
    identity::{Added, OPENING_BYTES, Overlap, UNCOMPARED, needs_refresh},
    outage::{REFRESH_LIMIT, Troubled, share},
    partial::Partial,
    session::{Chunk, Session, cancelled},
};
use crate::media::{
    MediaError,
    fetch::{FetchResponse, MediaSource},
    lock,
    policy::MAX_PARALLEL,
    range::{header, media_validator, validate_media_range},
};
use bytes::Bytes;
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tokio::time::Instant;

/// Longest a request that escalated its patience waits for the next bytes.
const MAX_STALL: Duration = Duration::from_secs(30);
/// Least time between link refreshes a refused link asks for.
const REFRESH_SPACING: Duration = Duration::from_secs(30);
/// What a request must bring before it stalls for its host to count as healthy again.
const HEALTHY_BYTES: u64 = 256 * 1024;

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

    /// How long a request may go without bytes after `stalls` before it did: 8, 15, then 30
    /// seconds, or in proportion for another base. A host that is only slow to start gets the
    /// time it needs, while the first stall is still noticed soon.
    pub(super) fn patience(&self, stalls: u32) -> Duration {
        let factor = match stalls {
            0 => return self.stall_timeout,
            1 => 1.875,
            _ => 3.75,
        };
        self.stall_timeout
            .mul_f64(factor)
            .min(MAX_STALL.max(self.stall_timeout))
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

/// What a refresh ran into, for the log.
struct Tried {
    /// Where the link that stopped working led.
    failed: MediaSource,
    links: usize,
    same: bool,
    status: Option<u16>,
}
impl Tried {
    fn new(failed: MediaSource) -> Self {
        Self {
            failed,
            links: 0,
            same: false,
            status: None,
        }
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
        // Requests in a row that went quiet.
        let mut stalls = 0_u32;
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
                self.cooldown_for(index, &mut trouble).await?;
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
            let patience = self.patience(stalls);
            let response = match initial.take() {
                Some(response) => Ok(response),
                None => self.request(source, expected_start, end, patience).await,
            };
            let mut retry_after = None;
            let result = async {
                let response = response?;
                retry_after = header(&response.headers, "retry-after").map(str::to_owned);
                let found = media_validator(&response.headers);
                let mut partial = Partial::accept(response, expected_start, end, total, patience)?;
                self.check_validator(found.as_deref(), generation);
                if received > 0 && overlap.bytes() == 0 && found != served {
                    return Err(UNCOMPARED);
                }
                while let Some(mut part) = partial.next().await? {
                    self.received(part.len());
                    overlap.compare(&mut part)?;
                    if part.is_empty() {
                        continue;
                    }
                    let added = {
                        let mut data = lock(&chunk.data);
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
            let arrived = (lock(&chunk.data).data.len() as u64).saturating_sub(received);
            if arrived >= HEALTHY_BYTES {
                stalls = 0;
            }
            if error == MediaError::Timeout {
                stalls += 1;
            }
            let refusals = {
                let mut state = lock(&self.state);
                // Out of reach is an outage, not the link's fault.
                if matches!(error, MediaError::Transport | MediaError::Timeout) {
                    state.refusals.clear();
                }
                state.refusals.seen()
            };
            let refresh = needs_refresh(&error);
            if matches!(error, MediaError::Representation(_)) && !refresh && !self.outlasts(&error)
            {
                return Err(error);
            }
            if refresh && let Err(failure) = self.reresolve(generation).await {
                if error.link_refused() {
                    lock(&self.state).refusals.add(refusals);
                }
                if !self.outlasts(&failure) {
                    return Err(failure);
                }
            }
            let progressed = arrived > 0;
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
                self.wait_out(index, attempt, generation, chunk.stop.subscribe())
                    .await?;
            } else if !throttled && !(progressed && attempt == 0) {
                // A transfer that was moving resumes at once.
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
            // A film that plays goes on asking the link it has rather than hold its reader up.
            if lock(&self.state).played && last.elapsed() < REFRESH_SPACING {
                return Err(MediaError::ResolveLimit);
            }
            tokio::select! { _ = cancelled(self.stop_signal.subscribe()) => return Err(MediaError::Closed), _ = tokio::time::sleep_until(last + REFRESH_SPACING) => {} }
        }
        lock(&self.state).resolves.push_back(Instant::now());
        self.renew().await
    }

    /// Replaces the source with a fresh link to the same media: a file of the same size that
    /// opens with the same bytes. Its validator may differ. A link to anything else is passed
    /// over, and never held against the film: another may turn up later.
    pub(super) async fn renew(&self) -> Result<(), MediaError> {
        let began = Instant::now();
        let mut tried = Tried::new(lock(&self.state).source.clone());
        let renewed = tokio::select! {
            _ = cancelled(self.stop_signal.subscribe()) => return Err(MediaError::Closed),
            renewed = tokio::time::timeout(REFRESH_LIMIT, self.try_candidates(&mut tried)) => {
                renewed.unwrap_or(Err(MediaError::ResolverFailed))
            }
        };
        self.emit(MediaProxyEvent::Refreshed {
            renewed: renewed.is_ok(),
            links: tried.links,
            same: tried.same,
            status: tried.status,
            ms: began.elapsed().as_millis().min(u64::MAX as u128) as u64,
        });
        renewed
    }

    async fn try_candidates(&self, tried: &mut Tried) -> Result<(), MediaError> {
        let deadline = Instant::now() + REFRESH_LIMIT;
        let candidates = self.candidates().await?;
        let mut refused = None;
        for candidate in &candidates {
            tried.links += 1;
            tried.status = None;
            let share = share(deadline, tried.links == candidates.len());
            let error = match tokio::time::timeout(share, self.adopt(candidate, tried)).await {
                Ok(Ok(())) => return Ok(()),
                Ok(Err(MediaError::Closed)) => return Err(MediaError::Closed),
                Ok(Err(error)) => error,
                Err(_) => MediaError::Timeout,
            };
            if let MediaError::Status(status) = error {
                tried.status = Some(status);
            }
            if !matches!(error, MediaError::Representation(_)) {
                refused.get_or_insert(error);
            }
        }
        Err(refused.unwrap_or(MediaError::ResolverFailed))
    }

    /// Goes on from `candidate`, if it leads to the same media.
    async fn adopt(&self, candidate: &MediaSource, tried: &mut Tried) -> Result<(), MediaError> {
        let total = lock(&self.state).size;
        let last = total.map_or(0, |total| total.min(OPENING_BYTES).saturating_sub(1));
        let mut retried = false;
        let (response, opening) = loop {
            match self.open_candidate(candidate, total, last, tried).await {
                Ok(opened) => break opened,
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
        // The addon may hand out the address that is being refused.
        if state.source.as_str() != response.final_source.as_str() {
            state.refusals.clear();
        }
        state.source = response.final_source;
        state.generation += 1;
        Ok(())
    }

    /// What `candidate` answers for the start of a file of `total` bytes, up to byte `last`.
    async fn open_candidate(
        &self,
        candidate: &MediaSource,
        total: Option<u64>,
        last: u64,
        tried: &mut Tried,
    ) -> Result<(FetchResponse, Bytes), MediaError> {
        let mut response = self
            .request(candidate.clone(), 0, last, REFRESH_LIMIT)
            .await?;
        tried.same |= response.final_source.as_str() == tried.failed.as_str();
        if response.status != 206 {
            return Err(MediaError::Status(response.status));
        }
        let range = validate_media_range(&response.headers, 0, last, None)?;
        if Some(range.total) != total {
            return Err(MediaError::Representation("Resolved media size changed"));
        }
        let opening = self
            .read_opening(&mut response.body, last as usize + 1)
            .await?;
        Ok((response, opening))
    }
}
