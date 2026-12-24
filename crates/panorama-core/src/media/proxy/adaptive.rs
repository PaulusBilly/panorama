//! Adaptive transfer: long sequential range requests, each filling a run of chunks.
//!
//! Chunks stay the unit of caching and reading, so readers, the disk cache and integrity
//! checks are shared with the chunked transfer. Only the requests differ. After an open
//! or seek a short burst of two-chunk requests runs in parallel; afterwards one request
//! covers everything up to the buffer goal, and none starts while the player's buffer
//! is at the goal.

use super::{
    CHUNK_BYTES, MediaProxyEvent,
    download::{Active, backs_off},
    identity::{Added, Overlap, UNCOMPARED, needs_refresh},
    outage::Troubled,
    scheduler::ReadGuard,
    session::{Chunk, ChunkState, Session, State, cancelled},
};
use crate::media::{
    MediaError, lock,
    policy::{
        BufferingSample, TRANSFER_URGENT_SECONDS, TransferInput, burst_chunks, plan_transfer,
    },
    range::{header, media_validator, validate_media_range},
};
use bytes::{Bytes, BytesMut};
use futures::StreamExt;
use std::{
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{Notify, watch},
    time::Instant,
};

/// Furthest a request may start ahead of the foreground reader, in chunks.
const MAX_AHEAD: u64 = 16;
/// A player sample older than this no longer holds the transfer idle.
const SAMPLE_LIFETIME: Duration = Duration::from_millis(2500);
/// Samples taken this soon after an open or seek may still describe the old position.
const SAMPLE_SETTLE: Duration = Duration::from_millis(250);
/// A rate limit or stall this recent doubles the buffer goal.
const UNSTEADY_FOR: Duration = Duration::from_secs(60);
/// A reader opening at most this far before where an earlier one stopped is the player
/// refilling its own cache (its socket's unread bytes were lost with the connection),
/// not a seek.
const RESUME_SLACK: u64 = 8 * 1_048_576;
/// An earlier reader's end counts for this long.
const RESUME_WITHIN: Duration = Duration::from_secs(60);
/// How long a resumed reader waits for a player sample before fetching ahead.
const RESUME_HOLD: Duration = Duration::from_millis(1500);

#[derive(Default)]
pub(super) struct Adaptive {
    /// Latest player measurements and when they arrived.
    pub sample: Option<(Instant, BufferingSample)>,
    runs: Vec<Arc<Run>>,
    /// The burst ends once every chunk before this index is present.
    burst_until: Option<u64>,
    opened_at: Option<Instant>,
    /// The latest reader continues where an earlier one stopped.
    resumed: bool,
    /// Where recently closed readers stopped, and when.
    ends: std::collections::VecDeque<(Instant, u64)>,
    idle: bool,
    pub unsteady_at: Option<Instant>,
}

/// One upstream request filling chunks `first..first + count` in order.
pub(super) struct Run {
    first: u64,
    current: AtomicU64,
    stop: watch::Sender<bool>,
}

impl Adaptive {
    pub(super) fn closed(&mut self, position: u64) {
        if self.ends.len() == 4 {
            self.ends.pop_front();
        }
        self.ends.push_back((Instant::now(), position));
    }
}

fn present(session: &Session, state: &State, index: u64) -> bool {
    state.chunks.contains_key(&index) || session.cache.has(&session.key(index))
}

impl Session {
    fn chunk_length(&self, size: u64, index: u64) -> u64 {
        size.min((index + 1) * CHUNK_BYTES)
            .saturating_sub(index * CHUNK_BYTES)
    }

    /// A new reader is an open or a seek: forget the idle state and, unless the data
    /// ahead of it is already here, burst.
    pub(super) fn adaptive_reader(&self, state: &mut State, id: u64, start: u64) {
        for (other, reader) in state.readers.iter_mut() {
            reader.foreground = *other == id;
        }
        let Some(size) = state.size else {
            return;
        };
        let total = size.div_ceil(CHUNK_BYTES);
        let first = start / CHUNK_BYTES;
        let burst = burst_chunks(media_rate(state), CHUNK_BYTES);
        let mut ahead = 0;
        while ahead < burst && first + ahead < total && present(self, state, first + ahead) {
            ahead += 1;
        }
        let adaptive = &mut state.adaptive;
        // Player samples from before the seek describe another position.
        adaptive.opened_at = Some(Instant::now());
        adaptive
            .ends
            .retain(|(closed, _)| closed.elapsed() < RESUME_WITHIN);
        let resumed = adaptive
            .ends
            .iter()
            .position(|(_, end)| start <= *end && end - start <= RESUME_SLACK);
        // Each end resumes once.
        adaptive.resumed = resumed.and_then(|at| adaptive.ends.remove(at)).is_some();
        adaptive.burst_until = (!adaptive.resumed && ahead < burst && first + ahead < total)
            .then_some((first + burst).min(total));
        if adaptive.burst_until.is_some() {
            adaptive.idle = false;
        }
    }

    pub(super) fn schedule_adaptive(self: &Arc<Self>) {
        if self.stopped() {
            return;
        }
        let mut state = lock(&self.state);
        let Some(size) = state.size else {
            return;
        };
        let total = size.div_ceil(CHUNK_BYTES);
        if state.readers.is_empty() {
            if !state.ever_served || state.idle_armed {
                return;
            }
            state.idle_armed = true;
            state.idle_generation += 1;
            let generation = state.idle_generation;
            drop(state);
            let weak = Arc::downgrade(self);
            self.spawn(async move {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if let Some(session) = weak.upgrade() {
                    let mut state = lock(&session.state);
                    if state.readers.is_empty() && state.idle_generation == generation {
                        state.idle_armed = false;
                        for run in state.adaptive.runs.drain(..) {
                            run.stop.send_replace(true);
                        }
                        for chunk in state.chunks.values() {
                            chunk.stop.send_replace(true);
                            chunk.notify.notify_waiters();
                        }
                        state.chunks.clear();
                        state.chunk_order.clear();
                    }
                }
            });
            return;
        }
        state.idle_generation += 1;
        state.idle_armed = false;
        let mut readers: Vec<_> = state
            .readers
            .iter()
            .map(|(id, reader)| (*id, reader.position / CHUNK_BYTES, reader.foreground))
            .collect();
        readers.sort_by_key(|(id, _, foreground)| (!foreground, *id));
        let wanted = |index: u64| {
            readers.iter().any(|(_, first, foreground)| {
                index + 1 >= *first && index <= first + if *foreground { MAX_AHEAD } else { 4 }
            })
        };
        let needed = |index: u64| readers.iter().any(|(_, first, _)| *first == index);

        // Seeks leave requests behind; stop them and drop what no reader will reach.
        for run in &state.adaptive.runs {
            if !wanted(run.current.load(Ordering::SeqCst)) {
                run.stop.send_replace(true);
            }
        }
        state.adaptive.runs.retain(|run| !*run.stop.borrow());
        let removed: Vec<_> = state
            .chunks
            .iter()
            .filter_map(|(index, chunk)| {
                // A finished chunk ahead of a reader stays here for it; one behind every
                // reader is read back from the cache if it is ever wanted again.
                let complete = lock(&chunk.data).complete.is_some();
                let behind = readers.iter().all(|(_, first, _)| index < first);
                (!wanted(*index) || (complete && behind && self.cache.has(&chunk.key)))
                    .then_some(*index)
            })
            .collect();
        for index in removed {
            if let Some(chunk) = state.chunks.remove(&index) {
                state.chunk_order.retain(|old| *old != index);
                chunk.stop.send_replace(true);
                chunk.notify.notify_waiters();
            }
        }

        let foreground = readers[0].1;
        let mut frontier = foreground;
        while frontier < total
            && frontier <= foreground + MAX_AHEAD
            && present(self, &state, frontier)
        {
            frontier += 1;
        }
        let fresh = state.adaptive.sample.as_ref().and_then(|(at, sample)| {
            (at.elapsed() <= SAMPLE_LIFETIME
                && state
                    .adaptive
                    .opened_at
                    .is_none_or(|opened| *at >= opened + SAMPLE_SETTLE))
            .then(|| sample.clone())
        });
        let fresh = fresh.as_ref();
        // The burst ends at its last chunk, or sooner once the player is playing again
        // with a few seconds ahead: a reopen at the end of the player's own cache needs none.
        let playing = fresh.is_some_and(|sample| {
            !sample.buffering
                && sample.buffered_seconds.is_some_and(|seconds| {
                    seconds / sample.playback_speed.max(0.25) >= TRANSFER_URGENT_SECONDS + 1.0
                })
        });
        let bursting = !playing
            && state
                .adaptive
                .burst_until
                .is_some_and(|until| frontier < until);
        if !bursting {
            state.adaptive.burst_until = None;
        }
        // After a seek into data the proxy holds, wait for the player's next sample
        // before fetching more: the data already here covers that second.
        // So does a reader refilling the player's own cache, briefly.
        let waiting = fresh.is_none()
            && !bursting
            && (frontier.saturating_sub(foreground)
                >= burst_chunks(media_rate(&state), CHUNK_BYTES)
                || (state.adaptive.resumed
                    && state
                        .adaptive
                        .opened_at
                        .is_some_and(|opened| opened.elapsed() < RESUME_HOLD)));
        // What the proxy holds or is fetching ahead of the reader counts as buffered too.
        let held = media_rate(&state).map(|rate| {
            let position = state
                .readers
                .values()
                .find(|reader| reader.foreground)
                .map_or(foreground * CHUNK_BYTES, |reader| reader.position);
            (frontier * CHUNK_BYTES).min(size).saturating_sub(position) as f64 / rate
        });
        let plan = plan_transfer(
            &TransferInput {
                buffered_seconds: fresh
                    .and_then(|sample| sample.buffered_seconds)
                    .map(|seconds| seconds + held.unwrap_or(0.0)),
                playback_speed: fresh.map_or(1.0, |sample| sample.playback_speed),
                buffering: fresh.is_some_and(|sample| sample.buffering),
                background: state.background,
                bursting,
                was_idle: state.adaptive.idle,
                media_bytes_per_second: media_rate(&state),
                unsteady: state
                    .adaptive
                    .unsteady_at
                    .is_some_and(|at| at.elapsed() < UNSTEADY_FOR),
            },
            CHUNK_BYTES,
        );
        state.adaptive.idle = plan.idle;
        state.demand = plan.parallel;
        state.target = plan.goal_seconds;
        let parallel = state.parallel();

        // Tapering only stops starting requests; the ones running are short and finish.
        // A rate limit or the background lowers the hard cap, and then the requests
        // furthest ahead that no reader is waiting on stop. So does one, when the
        // foreground reader's own chunk has no request and there is no room for one.
        let hard = state.hard_limit();
        let mut by_distance = state.adaptive.runs.clone();
        by_distance.sort_by_key(|run| std::cmp::Reverse(run.first));
        let mut surplus = by_distance.len().saturating_sub(hard);
        if surplus == 0
            && !plan.idle
            && frontier == foreground
            && foreground < total
            && by_distance.len() >= parallel.max(1)
        {
            surplus = 1;
        }
        for run in by_distance {
            if surplus == 0 {
                break;
            }
            if !needed(run.current.load(Ordering::SeqCst)) {
                run.stop.send_replace(true);
                surplus -= 1;
            }
        }
        state.adaptive.runs.retain(|run| !*run.stop.borrow());

        let paused_until = state.paused_until;
        if Instant::now() < paused_until {
            if state.schedule_armed {
                return;
            }
            state.schedule_armed = true;
            drop(state);
            let weak = Arc::downgrade(self);
            self.spawn(async move {
                tokio::time::sleep_until(paused_until).await;
                if let Some(session) = weak.upgrade() {
                    lock(&session.state).schedule_armed = false;
                    session.schedule();
                }
            });
            return;
        }

        let mut starts = Vec::new();
        // Requests feeding the foreground reader count against its connections; one for
        // another reader (an index, an interleaved track, a seek's old connection) only
        // against the hard cap.
        let ahead_of = |run: &Run| {
            run.current.load(Ordering::SeqCst) + 1 >= foreground
                && run.first <= foreground + MAX_AHEAD
        };
        let mut running = state
            .adaptive
            .runs
            .iter()
            .filter(|run| ahead_of(run))
            .count();
        let mut total_runs = state.adaptive.runs.len();
        // A second reader gets its own chunks even while the foreground stream is idle.
        for (_, first, _) in readers.iter().skip(1) {
            if total_runs < hard
                && *first < total
                && !present(self, &state, *first)
                && !starts.iter().any(|(start, _)| start == first)
            {
                let count = contiguous_missing(self, &state, *first, plan.run_chunks.min(4), total);
                starts.push((*first, count));
                total_runs += 1;
            }
        }
        if !plan.idle && !waiting {
            let mut next = frontier;
            while running < parallel
                && total_runs < hard
                && next < total
                && next <= foreground + MAX_AHEAD
            {
                if present(self, &state, next) || starts.iter().any(|(start, _)| *start == next) {
                    next += 1;
                    continue;
                }
                let length = if plan.stagger {
                    (running as u64 + 1).min(plan.run_chunks)
                } else {
                    plan.run_chunks
                };
                let count = contiguous_missing(self, &state, next, length, total);
                starts.push((next, count));
                next += count;
                running += 1;
                total_runs += 1;
            }
        }
        let started = !starts.is_empty();
        for (first, count) in starts {
            self.start_run(&mut state, first, count);
        }
        drop(state);
        if started {
            self.wake.notify_waiters();
        }
    }

    fn start_run(self: &Arc<Self>, state: &mut State, first: u64, count: u64) {
        let (stop, _) = watch::channel(false);
        let run = Arc::new(Run {
            first,
            current: AtomicU64::new(first),
            stop,
        });
        let chunks: Vec<_> = (first..first + count)
            .map(|index| {
                let chunk = Arc::new(Chunk {
                    data: std::sync::Mutex::new(ChunkState {
                        data: BytesMut::new(),
                        complete: None,
                        error: None,
                    }),
                    notify: Notify::new(),
                    stop: watch::channel(false).0,
                    key: self.key(index),
                    cache: self.cache.clone(),
                    lease: std::sync::Mutex::new(None),
                    running: AtomicBool::new(false),
                    connected: AtomicBool::new(false),
                });
                state.chunks.insert(index, chunk.clone());
                state.chunk_order.push_back(index);
                // The map owns the chunks; a finished one is freed as soon as the reader
                // has passed it, not when the whole run ends.
                (index, Arc::downgrade(&chunk))
            })
            .collect();
        state.adaptive.runs.push(run.clone());
        let session = self.clone();
        self.spawn(async move {
            let result = tokio::select! {
                _ = cancelled(run.stop.subscribe()) => Err(MediaError::Closed),
                _ = cancelled(session.stop_signal.subscribe()) => Err(MediaError::Closed),
                result = session.fill_run(&run, &chunks) => result,
            };
            {
                let mut state = lock(&session.state);
                for (index, chunk) in &chunks {
                    let Some(chunk) = chunk.upgrade() else {
                        continue;
                    };
                    chunk.running.store(false, Ordering::SeqCst);
                    let unfinished = {
                        let mut data = lock(&chunk.data);
                        let unfinished = data.complete.is_none();
                        if unfinished {
                            data.error = Some(result.clone().err().unwrap_or(MediaError::Closed));
                        }
                        unfinished
                    };
                    if unfinished {
                        if state
                            .chunks
                            .get(index)
                            .is_some_and(|entry| Arc::ptr_eq(entry, &chunk))
                        {
                            state.chunks.remove(index);
                            state.chunk_order.retain(|old| old != index);
                        }
                        chunk.stop.send_replace(true);
                        chunk.notify.notify_waiters();
                    }
                }
                state
                    .adaptive
                    .runs
                    .retain(|other| !Arc::ptr_eq(other, &run));
            }
            if let Err(error) = &result
                && !matches!(error, MediaError::Admission | MediaError::Closed)
            {
                session.fail(error.clone());
            }
            session.capacity.notify_waiters();
            session.wake.notify_waiters();
            session.schedule();
        });
    }

    /// Makes `chunks[position]` the one being filled. None if the run should end here:
    /// the scheduler dropped the chunk or there is no memory for it.
    async fn enter(
        &self,
        run: &Run,
        chunks: &[(u64, Weak<Chunk>)],
        position: usize,
        size: u64,
    ) -> Result<Option<Arc<Chunk>>, MediaError> {
        let (index, chunk) = &chunks[position];
        let Some(chunk) = chunk.upgrade() else {
            return Ok(None);
        };
        let ours = lock(&self.state)
            .chunks
            .get(index)
            .is_some_and(|entry| Arc::ptr_eq(entry, &chunk));
        if !ours || *chunk.stop.borrow() || *run.stop.borrow() {
            return Ok(None);
        }
        run.current.store(*index, Ordering::SeqCst);
        let length = self.chunk_length(size, *index);
        match self.admit(*index, &chunk, length, false).await {
            Ok(()) => {}
            Err(MediaError::Admission) => return Ok(None),
            Err(error) => return Err(error),
        }
        lock(&chunk.data).data = BytesMut::with_capacity(length as usize);
        chunk.running.store(true, Ordering::SeqCst);
        Ok(Some(chunk))
    }

    async fn finish(&self, chunk: &Chunk) {
        let bytes = {
            let mut data = lock(&chunk.data);
            let bytes = std::mem::take(&mut data.data).freeze();
            data.complete = Some(bytes.clone());
            bytes
        };
        chunk.running.store(false, Ordering::SeqCst);
        chunk.notify.notify_waiters();
        lock(&self.state).cooldown = self.base_cooldown;
        if !self.stopped()
            && !*chunk.stop.borrow()
            && self.cache.put(&chunk.key, bytes).await.is_ok()
        {
            // The cache now accounts for these bytes; the chunk keeps a shared view of
            // them until the reader passes it.
            if let Some(lease) = lock(&chunk.lease).take() {
                self.cache.release(&chunk.key, lease);
            }
        }
    }

    /// Streams one range into the run's chunks, resuming from the first missing byte after a
    /// failure, or a little before it when the bytes must be compared (see `Overlap`). Every
    /// chunk gets the chunked transfer's seven attempts, or longer while the server backs it
    /// off; progress resets the count.
    async fn fill_run(
        self: &Arc<Self>,
        run: &Run,
        chunks: &[(u64, Weak<Chunk>)],
    ) -> Result<(), MediaError> {
        let size = lock(&self.state).size.unwrap_or(0);
        let mut position = 0;
        let Some(mut current) = self.enter(run, chunks, 0, size).await? else {
            return Ok(());
        };
        let last = chunks.last().map_or(0, |(index, _)| *index);
        let end = last * CHUNK_BYTES + self.chunk_length(size, last) - 1;
        let mut attempt = 0_u32;
        let mut trouble_since: Option<Instant> = None;
        let mut trouble = Troubled::new(self);
        // The validator the current chunk's bytes came with.
        let mut served: Option<String> = None;
        loop {
            self.cooldown().await?;
            let active = {
                lock(&self.state).start_transfer();
                Active(self.clone())
            };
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
                let data = lock(&current.data);
                (
                    data.data.len() as u64,
                    Overlap::new(&data.data, served.as_deref(), validator.as_deref()),
                )
            };
            let start = chunks[position].0 * CHUNK_BYTES + received - overlap.bytes();
            let response = self.request(source, start, end, self.stall_timeout).await;
            let mut retry_after = None;
            let mut progressed = false;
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
                validate_media_range(&response.headers, start, end, total)?;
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
                        return Err(MediaError::Transport);
                    };
                    let mut part: Bytes = part?;
                    let read = part.len();
                    self.received(read);
                    overlap.compare(&mut part)?;
                    if part.is_empty() {
                        continue;
                    }
                    served.clone_from(&found);
                    trouble.clear();
                    progressed = true;
                    while !part.is_empty() {
                        let index = chunks[position].0;
                        let length = self.chunk_length(size, index);
                        let (full, added) = {
                            let mut data = lock(&current.data);
                            let before = data.data.len();
                            let take = ((length - before as u64) as usize).min(part.len());
                            data.data.extend_from_slice(&part[..take]);
                            part = part.slice(take..);
                            (
                                data.data.len() as u64 == length,
                                Added::new(index, before, &data.data),
                            )
                        };
                        if let Some(added) = added {
                            self.keep(added)?;
                        }
                        current.notify.notify_waiters();
                        if !full {
                            continue;
                        }
                        attempt = 0;
                        self.finish(&current).await;
                        position += 1;
                        if position == chunks.len() {
                            if !part.is_empty() {
                                return Err(MediaError::Representation("Overlong media range"));
                            }
                            return Ok(());
                        }
                        match self.enter(run, chunks, position, size).await? {
                            Some(next) => current = next,
                            // Ending early drops the rest of the response.
                            None => return Ok(()),
                        }
                    }
                    self.paced(read).await;
                }
            }
            .await;
            let error = match result {
                Ok(()) => return Ok(()),
                Err(error) => error,
            };
            if self.stopped() || *run.stop.borrow() {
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
            let throttled = backs_off(&error, progressed);
            if progressed {
                trouble_since = None;
            }
            let trouble_since = *trouble_since.get_or_insert_with(Instant::now);
            if throttled {
                self.throttle(retry_after.as_deref());
            }
            let parallel = lock(&self.state).parallel();
            self.emit(MediaProxyEvent::RangeRetry {
                index: chunks[position].0,
                attempt,
                status: match error {
                    MediaError::Status(status) => Some(status),
                    _ => None,
                },
                stalled: error == MediaError::Timeout,
                parallel,
            });
            let ended = self.gives_up(attempt, throttled, trouble_since);
            let outlasts = self.troubled(&mut trouble, chunks[position].0, attempt, &error);
            if ended && !outlasts {
                return Err(error);
            }
            drop(active);
            if ended {
                self.wait_out(attempt, generation, None).await?;
            } else if throttled {
                // Fewer connections now; the scheduler may stop this run.
                self.schedule();
            } else if !(progressed && attempt == 0) {
                // A transfer that was moving resumes at once; otherwise back off.
                tokio::time::sleep(Duration::from_millis(500 * 2_u64.pow(attempt.min(3)))).await;
            }
            attempt = attempt.saturating_add(1);
        }
    }

    /// The chunk at `index` for a reader, holding the reader while the transfer is idle.
    async fn reader_chunk(self: &Arc<Self>, index: u64) -> Result<Arc<Chunk>, MediaError> {
        loop {
            if self.stopped() {
                return Err(lock(&self.state)
                    .error
                    .clone()
                    .unwrap_or(MediaError::Closed));
            }
            if let Some(chunk) = lock(&self.state).chunks.get(&index) {
                return Ok(chunk.clone());
            }
            if self.cache.has(&self.key(index)) {
                return Ok(self.chunk(index, None));
            }
            self.schedule();
            let wake = self.wake.notified();
            tokio::pin!(wake);
            wake.as_mut().enable();
            if let Some(chunk) = lock(&self.state).chunks.get(&index) {
                return Ok(chunk.clone());
            }
            tokio::select! {
                _ = cancelled(self.stop_signal.subscribe()) => {}
                _ = wake => {}
                // A player sample can go stale without any event; look again.
                _ = tokio::time::sleep(Duration::from_millis(250)) => {}
            }
        }
    }
}

fn contiguous_missing(session: &Session, state: &State, first: u64, limit: u64, total: u64) -> u64 {
    let mut count = 1;
    while count < limit.max(1) && first + count < total && !present(session, state, first + count) {
        count += 1;
    }
    count
}

fn media_rate(state: &State) -> Option<f64> {
    state
        .adaptive
        .sample
        .as_ref()
        .and_then(|(_, sample)| sample.source_mbps)
        .filter(|rate| rate.is_finite() && *rate > 0.0)
        .map(|rate| rate * 125_000.0)
}

impl ReadGuard {
    /// `read` for the adaptive transfer: a chunk the transfer abandoned (a stopped or
    /// truncated run) is requested again instead of failing the reader.
    pub(super) async fn read_adaptive(&mut self, end: u64) -> Result<Option<Bytes>, MediaError> {
        if self.position > end {
            return Ok(None);
        }
        loop {
            let session = self.session.clone();
            if session.stopped() {
                return Err(lock(&session.state)
                    .error
                    .clone()
                    .unwrap_or(MediaError::Closed));
            }
            let index = self.position / CHUNK_BYTES;
            let key = session.key(index);
            if self.pin.as_ref() != Some(&key) {
                if let Some(old) = self.pin.take() {
                    session.cache.unpin(&old);
                }
                session.cache.pin(&key);
                self.pin = Some(key);
                if let Some(reader) = lock(&session.state).readers.get_mut(&self.id) {
                    reader.position = self.position;
                }
                session.schedule();
            }
            let chunk = session.reader_chunk(index).await?;
            let offset = (self.position % CHUNK_BYTES) as usize;
            let expected =
                session.chunk_length(lock(&session.state).size.unwrap_or(0), index) as usize;
            let bytes = loop {
                let notified = chunk.notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                let result = {
                    let data = lock(&chunk.data);
                    let bytes: &[u8] = data.complete.as_deref().unwrap_or(&data.data);
                    let available = bytes.len().saturating_sub(offset);
                    if available > 0 && (data.complete.is_some() || offset + available < expected) {
                        let length = available.min(65536).min((end - self.position + 1) as usize);
                        let range = offset..offset + length;
                        Some(Ok(match &data.complete {
                            Some(complete) => complete.slice(range),
                            None => Bytes::copy_from_slice(&bytes[range]),
                        }))
                    } else {
                        data.error.clone().map(Err)
                    }
                };
                match result {
                    Some(Ok(bytes)) => break Some(bytes),
                    Some(Err(MediaError::Closed | MediaError::Admission)) => break None,
                    Some(Err(error)) => {
                        return Err(lock(&session.state).error.clone().unwrap_or(error));
                    }
                    None => {}
                }
                if *chunk.stop.borrow() {
                    break None;
                }
                tokio::select! {
                    _ = cancelled(session.stop_signal.subscribe()) => {}
                    _ = cancelled(chunk.stop.subscribe()) => {}
                    _ = notified => {}
                }
                if session.stopped() {
                    return Err(lock(&session.state)
                        .error
                        .clone()
                        .unwrap_or(MediaError::Closed));
                }
            };
            // An abandoned chunk: ask for it again.
            let Some(bytes) = bytes else {
                continue;
            };
            self.position += bytes.len() as u64;
            if let Some(reader) = lock(&session.state).readers.get_mut(&self.id) {
                reader.position = self.position;
            }
            return Ok(Some(bytes));
        }
    }
}
