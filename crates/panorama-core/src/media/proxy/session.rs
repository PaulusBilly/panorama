//! Session state and probing.

use super::{
    CHUNK_BYTES, FIRST, HttpTransfer, MediaProxyStats, PRIORITY, ProxyOptions,
    adaptive::Adaptive,
    pace::{self, Band, Pace},
};
use super::{EventSink, MediaProxyEvent};
use crate::media::policy::MAX_PARALLEL;
use crate::media::{
    MediaError,
    cache::MediaCache,
    fetch::{FetchRequest, FetchResponse, MediaFetch, MediaResolver, MediaSource},
    lock,
    policy::{BufferingPolicy, BufferingSample},
    retry::retry_after_deadline,
    token,
};
use bytes::{Bytes, BytesMut};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::{Mutex as AsyncMutex, Notify, watch},
    task::JoinHandle,
    time::Instant,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Mode {
    Ranged,
    Passthrough,
}
pub(super) struct ChunkState {
    pub data: BytesMut,
    pub complete: Option<Bytes>,
    pub error: Option<MediaError>,
}
pub(super) struct Chunk {
    pub data: Mutex<ChunkState>,
    pub notify: Notify,
    pub stop: watch::Sender<bool>,
    pub key: String,
    pub cache: MediaCache,
    pub lease: Mutex<Option<u64>>,
    pub running: std::sync::atomic::AtomicBool,
    /// A request is open for this chunk. Stopping it then resets that connection, so a
    /// chunked transfer lets it finish and return the connection for reuse instead.
    pub connected: std::sync::atomic::AtomicBool,
}
impl Drop for Chunk {
    fn drop(&mut self) {
        if let Some(lease) = lock(&self.lease).take() {
            self.cache.release(&self.key, lease);
        }
    }
}
pub(super) struct Reader {
    pub position: u64,
    /// Where it began: at a seek, or the film's start.
    pub start: u64,
    pub foreground: bool,
}
pub(super) struct State {
    pub mode: Option<Mode>,
    pub size: Option<u64>,
    pub source: MediaSource,
    /// The current link's validator, while every response has carried the same one.
    pub validator: Option<String>,
    /// The first bytes of the file, which a refreshed link must match.
    pub fingerprint: Option<Bytes>,
    /// Bytes past the first chunk were received, so a new link must continue them.
    pub past_opening: bool,
    pub generation: u64,
    pub content_type: String,
    pub error: Option<MediaError>,
    pub representation_changed: bool,
    pub unreachable_at: Option<Instant>,
    pub chunks: HashMap<u64, Arc<Chunk>>,
    pub chunk_order: VecDeque<u64>,
    pub readers: HashMap<u64, Reader>,
    pub next_reader: u64,
    pub ever_served: bool,
    pub demand: usize,
    pub background: bool,
    /// The player has little loaded, or never said how much.
    pub short: bool,
    pub stall_cap: usize,
    pub target: u32,
    pub window: u64,
    /// Complete bytes held ahead of the foreground reader, as of the last player sample.
    pub held: u64,
    /// Read-ahead stays off until then after the cache could not take a chunk.
    pub prefetch_after: Instant,
    pub paused_until: Instant,
    pub cooldown: Duration,
    pub last_stall: Instant,
    pub active: usize,
    sampling_since: Instant,
    pub samples: VecDeque<(Instant, usize)>,
    pub policy: BufferingPolicy,
    pub resolves: VecDeque<Instant>,
    /// The player showed this source's first frame, as [`super::SessionHandle::played`] says.
    /// Until then a failure ends the session, so the player can move on to another source.
    pub played: bool,
    /// A link refresh started by an outage is running.
    pub refreshing: bool,
    /// Transfers a reader waits on that keep failing, and since when the first has.
    pub troubled: usize,
    pub troubled_since: Option<Instant>,
    pub idle_generation: u64,
    pub idle_armed: bool,
    pub schedule_armed: bool,
    pub adaptive: Adaptive,
    pub pace: Pace,
    /// The connection budget, at most `MAX_PARALLEL`.
    pub connections: usize,
}
/// How long read-ahead pauses after the cache could not take a chunk. A full cache often frees
/// room as the reader moves on, so read-ahead tries again rather than staying off all film.
pub(super) const PREFETCH_RETRY: Duration = Duration::from_secs(20);
/// Media kept on disk ahead of the player: enough for a host that goes silent for a minute or
/// two, as TorBox did for 75 s on 13 December 2026.
const DEEP_SECONDS: f64 = 180.0;
/// Read ahead when nothing says how long a chunk lasts, or there is no room for more.
const LEAST_CHUNKS: u64 = 3;
/// Requests to friends a player's first chunks may take at once.
const PEER_REQUESTS: usize = 2;
/// With less than this loaded, a player waits for the chunk its reader is at.
const SHORT_SECONDS: f64 = 10.0;

impl State {
    pub fn prefetching(&self) -> bool {
        Instant::now() >= self.prefetch_after
    }
    pub fn pause_prefetch(&mut self) {
        self.prefetch_after = Instant::now() + PREFETCH_RETRY;
    }
    /// Requests allowed at once, whatever the policy asks for.
    pub fn hard_limit(&self) -> usize {
        let limit = if self.background { 2 } else { MAX_PARALLEL };
        self.stall_cap.min(self.connections).min(limit)
    }
    /// Whether a player waits for chunk `index`: a reader is there that has just opened, or that
    /// has little left to play.
    pub fn waits_for(&self, index: u64) -> bool {
        self.size.is_none()
            || self.readers.values().any(|reader| {
                reader.position / CHUNK_BYTES == index
                    && (self.short || reader.start / CHUNK_BYTES == index)
            })
    }
    pub fn parallel(&self) -> usize {
        self.demand.min(self.hard_limit())
    }
    pub fn start_transfer(&mut self) {
        if self.active == 0
            && self
                .samples
                .back()
                .is_none_or(|(last, _)| last.elapsed() > Duration::from_millis(250))
        {
            self.samples.clear();
            self.sampling_since = Instant::now();
        }
        self.active += 1;
    }
    /// Lets go of reads older than the five seconds the rate covers.
    pub fn forget_old_samples(&mut self, now: Instant) {
        while self
            .samples
            .front()
            .is_some_and(|(time, _)| now.duration_since(*time) > Duration::from_secs(5))
        {
            self.samples.pop_front();
        }
    }
    pub fn rate(&mut self) -> Option<f64> {
        let now = Instant::now();
        self.forget_old_samples(now);
        let elapsed = now
            .duration_since(self.sampling_since)
            .min(Duration::from_secs(5));
        (self.active > 0 && elapsed >= Duration::from_millis(250)).then(|| {
            self.samples
                .iter()
                .map(|(_, bytes)| *bytes as f64)
                .sum::<f64>()
                * 8.0
                / elapsed.as_secs_f64()
                / 1_000_000.0
        })
    }
}

pub(super) struct Session {
    pub original: MediaSource,
    pub fetch: Arc<dyn MediaFetch>,
    pub resolver: Option<Arc<dyn MediaResolver>>,
    pub cache: MediaCache,
    pub id: String,
    pub state: Mutex<State>,
    pub stop_signal: watch::Sender<bool>,
    pub tasks: Mutex<Vec<JoinHandle<()>>>,
    pub capacity: Notify,
    pub prepare_lock: AsyncMutex<()>,
    pub resolve_lock: AsyncMutex<()>,
    pub stall_timeout: Duration,
    pub base_cooldown: Duration,
    pub max_cooldown: Duration,
    pub adaptive: bool,
    pub from_peers: bool,
    pub transfer: HttpTransfer,
    /// Wakes readers held while the adaptive transfer is idle or at capacity.
    pub wake: Notify,
    /// When downloads may slow down, if at all; `lifted` wakes the ones waiting.
    pub pace: Option<Band>,
    pub lifted: Notify,
    pub observer: Arc<Mutex<Option<EventSink>>>,
    pub created_at: Instant,
    pub unix_epoch_ms: u64,
}
impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Session([REDACTED])")
    }
}

pub(super) async fn cancelled(mut signal: watch::Receiver<bool>) {
    if *signal.borrow() {
        return;
    }
    while signal.changed().await.is_ok() {
        if *signal.borrow() {
            return;
        }
    }
}

impl Session {
    pub fn new(
        source: MediaSource,
        fetch: Arc<dyn MediaFetch>,
        resolver: Option<Arc<dyn MediaResolver>>,
        cache: MediaCache,
        options: &ProxyOptions,
        observer: Arc<Mutex<Option<EventSink>>>,
    ) -> Result<Arc<Self>, MediaError> {
        let now = Instant::now();
        let base_cooldown = options.stall_timeout.mul_f64(0.25);
        let opening = if options.from_peers { PEER_REQUESTS } else { 1 };
        let (stop_signal, _) = watch::channel(false);
        Ok(Arc::new(Self {
            original: source.clone(),
            fetch,
            resolver,
            cache,
            id: format!("{}:", token()?),
            state: Mutex::new(State {
                mode: None,
                size: None,
                source,
                validator: None,
                fingerprint: None,
                past_opening: false,
                generation: 0,
                content_type: "application/octet-stream".into(),
                error: None,
                representation_changed: false,
                unreachable_at: None,
                chunks: Default::default(),
                chunk_order: Default::default(),
                readers: Default::default(),
                next_reader: 0,
                ever_served: false,
                // Measured buffering opens on one connection, before the player's first
                // sample: the opening is where one viewer used to look like a burst.
                demand: if options.adaptive { opening } else { 3 },
                background: false,
                short: true,
                stall_cap: MAX_PARALLEL,
                target: 60,
                window: 48,
                held: 0,
                prefetch_after: Instant::now(),
                paused_until: now,
                cooldown: base_cooldown,
                last_stall: now,
                active: 0,
                sampling_since: now,
                samples: Default::default(),
                policy: BufferingPolicy::starting_with(opening),
                resolves: Default::default(),
                played: false,
                refreshing: false,
                troubled: 0,
                troubled_since: None,
                idle_generation: 0,
                idle_armed: false,
                schedule_armed: false,
                adaptive: Adaptive::default(),
                pace: Pace::default(),
                connections: options.connections.clamp(1, MAX_PARALLEL),
            }),
            stop_signal,
            tasks: Default::default(),
            capacity: Notify::new(),
            prepare_lock: AsyncMutex::new(()),
            resolve_lock: AsyncMutex::new(()),
            stall_timeout: options.stall_timeout,
            base_cooldown,
            max_cooldown: options.stall_timeout.mul_f64(3.75),
            adaptive: options.adaptive,
            from_peers: options.from_peers,
            transfer: options.transfer,
            wake: Notify::new(),
            pace: options.paced.then_some(match options.transfer {
                HttpTransfer::Chunked => pace::CHUNKED,
                HttpTransfer::Adaptive => pace::ADAPTIVE,
            }),
            lifted: Notify::new(),
            observer,
            created_at: now,
            unix_epoch_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|time| time.as_millis().min(u64::MAX as u128) as u64)
                .unwrap_or(0),
        }))
    }
    pub fn key(&self, index: u64) -> String {
        format!("{}{index}", self.id)
    }
    /// The bytes of `range`, if all of them were already downloaded.
    pub async fn held(&self, range: std::ops::Range<u64>) -> Option<Bytes> {
        let mut bytes = BytesMut::with_capacity(usize::try_from(range.end - range.start).ok()?);
        let mut at = range.start;
        while at < range.end {
            let index = at / CHUNK_BYTES;
            let chunk = self.cache.get(&self.key(index)).await?;
            let start = index * CHUNK_BYTES;
            let end = range.end.min(start + CHUNK_BYTES);
            bytes.extend_from_slice(chunk.get((at - start) as usize..(end - start) as usize)?);
            at = end;
        }
        Some(bytes.freeze())
    }
    pub fn emit(&self, event: MediaProxyEvent) {
        let observer = lock(&self.observer).clone();
        if let Some(observer) = observer {
            observer(event);
        }
    }
    pub fn spawn(&self, future: impl std::future::Future<Output = ()> + Send + 'static) {
        let mut tasks = lock(&self.tasks);
        tasks.retain(|task| !task.is_finished());
        if !*self.stop_signal.borrow() {
            tasks.push(tokio::spawn(future));
        }
    }
    pub fn stopped(&self) -> bool {
        *self.stop_signal.borrow()
    }
    pub fn stop(&self) {
        self.stop_signal.send_replace(true);
        for task in lock(&self.tasks).iter() {
            task.abort();
        }
        let mut state = lock(&self.state);
        for chunk in state.chunks.values() {
            chunk.stop.send_replace(true);
            chunk.notify.notify_waiters();
        }
        state.chunks.clear();
        state.chunk_order.clear();
    }
    pub async fn close(&self) {
        self.stop();
        let tasks = std::mem::take(&mut *lock(&self.tasks));
        for task in tasks {
            let _ = task.await;
        }
        self.cache.remove_session(&self.id).await;
    }
    pub fn fail(&self, error: MediaError) {
        {
            let mut state = lock(&self.state);
            state.representation_changed |= matches!(error, MediaError::Representation(_));
            state.error = Some(error);
        }
        self.stop_signal.send_replace(true);
        let state = lock(&self.state);
        for chunk in state.chunks.values() {
            chunk.stop.send_replace(true);
            chunk.notify.notify_waiters();
        }
    }
    pub fn unreachable(&self) -> bool {
        lock(&self.state)
            .unreachable_at
            .is_some_and(|time| time.elapsed() < Duration::from_secs(120))
    }
    pub fn stats(&self) -> MediaProxyStats {
        let mut state = lock(&self.state);
        MediaProxyStats {
            download_mbps: state.rate(),
            size_bytes: state.size,
            unreachable: state
                .unreachable_at
                .is_some_and(|time| time.elapsed() < Duration::from_secs(120)),
            representation_changed: state.representation_changed,
            transfer_demanded: state.active > 0 && !state.readers.is_empty(),
            parallel: state.parallel(),
            target_ahead_seconds: state.target,
            cache: self.cache.stats(),
            held_bytes: state.held,
            on_disk: self.transfer == HttpTransfer::Chunked
                && state.size.is_some()
                && self.cache.on_disk(),
            error: state.error.clone(),
            transfer: self.transfer,
            reconnecting: state.troubled > 0,
        }
    }
    /// Chunks to fetch ahead of the reader. The cache's room is asked for each time: it shrinks
    /// when the disk fills, with or without a report from the player.
    pub(super) fn window(&self, state: &State) -> u64 {
        let window = (state.window)
            .min(self.cache.ahead_budget() / CHUNK_BYTES)
            .max(LEAST_CHUNKS);
        if state.background {
            window.min(LEAST_CHUNKS)
        } else {
            window
        }
    }
    /// Complete bytes from the foreground reader's position on, without a gap.
    fn held_ahead(&self, state: &State) -> u64 {
        let (Some(reader), Some(size)) = (
            state.readers.values().find(|reader| reader.foreground),
            state.size,
        ) else {
            return 0;
        };
        let first = reader.position / CHUNK_BYTES;
        let last = size.div_ceil(CHUNK_BYTES).min(first + state.window + 1);
        let end = (first..last)
            .find(|index| !self.cache.has(&self.key(*index)))
            .unwrap_or(last);
        (end * CHUNK_BYTES)
            .min(size)
            .saturating_sub(reader.position)
    }
    pub fn set_read_ahead(self: &Arc<Self>, mut sample: BufferingSample) {
        let mut state = lock(&self.state);
        let media_rate = sample
            .source_mbps
            .map(|rate| rate * 125_000.0)
            .filter(|rate| rate.is_finite() && *rate > 0.0);
        if self.transfer == HttpTransfer::Chunked {
            state.held = self.held_ahead(&state);
            // What the proxy holds plays next, so it is as good as buffered.
            if let (Some(seconds), Some(rate)) = (&mut sample.buffered_seconds, media_rate) {
                *seconds += state.held as f64 / rate;
            }
        }
        let was_short = state.short;
        state.short = sample.buffering
            || (sample.buffered_seconds).is_none_or(|seconds| seconds < SHORT_SECONDS);
        let runs_short = state.short && !was_short;
        self.pace_sample(&mut state, &sample);
        let previous = state.parallel();
        if state.stall_cap < MAX_PARALLEL
            && Instant::now() >= state.paused_until
            && state.last_stall.elapsed() > Duration::from_secs(60)
        {
            state.stall_cap += 1;
            state.last_stall = Instant::now();
        }
        if self.transfer == HttpTransfer::Adaptive {
            state.adaptive.sample = Some((Instant::now(), sample));
            drop(state);
            self.schedule();
            return;
        }
        if self.adaptive {
            sample.download_mbps = state.rate();
            sample.transfer_demanded = state.active > 0
                && !state.readers.is_empty()
                && !state.background
                && state.stall_cap == MAX_PARALLEL;
            sample.throttled = Instant::now() < state.paused_until;
            let decision = state.policy.update(&sample);
            state.demand = decision.parallel;
            state.target = decision.target_ahead_seconds;
            let chunks =
                |rate: f64, seconds: f64| (rate * seconds / CHUNK_BYTES as f64).ceil() as u64;
            let window = match (media_rate, decision.comfortable) {
                (Some(rate), true) => chunks(rate, DEEP_SECONDS),
                // Enough to become comfortable at any bitrate: what the player holds itself
                // is a few seconds of the heaviest films.
                (Some(rate), false) => chunks(rate, f64::from(state.target)),
                (None, true) => LEAST_CHUNKS,
                (None, false) => 30,
            };
            state.window = window;
        } else {
            state.demand = if sample.paused
                && !sample.buffering
                && sample
                    .buffered_seconds
                    .is_some_and(|seconds| seconds >= 20.0)
            {
                1
            } else if sample.buffering
                || sample
                    .buffered_seconds
                    .is_some_and(|seconds| seconds < 10.0)
            {
                MAX_PARALLEL
            } else if sample.buffered_seconds.is_none_or(|seconds| seconds < 20.0) {
                3
            } else if sample
                .buffered_seconds
                .is_some_and(|seconds| seconds < 60.0)
            {
                2
            } else {
                1
            };
        }
        let increased = state.parallel() > previous;
        drop(state);
        if increased {
            self.capacity.notify_waiters();
        }
        self.schedule();
        if runs_short {
            self.hurry();
        }
    }
    /// Tells friends which chunks they were asked for ahead of time a player now waits for.
    pub fn hurry(&self) {
        if !self.from_peers {
            return;
        }
        let waited_for: Vec<_> = {
            let state = lock(&self.state);
            let at = state.readers.values();
            at.map(|reader| reader.position / CHUNK_BYTES)
                .filter(|index| state.waits_for(*index))
                .filter_map(|index| Some((index, state.chunks.get(&index)?.clone())))
                .collect()
        };
        for (index, chunk) in waited_for {
            if lock(&chunk.data).complete.is_none() {
                self.fetch.hurry(index);
            }
        }
    }
    pub async fn cooldown(&self) -> Result<(), MediaError> {
        loop {
            let until = lock(&self.state).paused_until;
            if Instant::now() >= until {
                return if self.stopped() {
                    Err(MediaError::Closed)
                } else {
                    Ok(())
                };
            }
            tokio::select! { _ = cancelled(self.stop_signal.subscribe()) => return Err(MediaError::Closed), _ = tokio::time::sleep_until(until) => {} }
        }
    }
    pub fn throttle(&self, retry: Option<&str>) {
        let unix_ms = self
            .unix_epoch_ms
            .saturating_add(self.created_at.elapsed().as_millis().min(u64::MAX as u128) as u64);
        let server_wait = retry_after_deadline(retry, unix_ms)
            .map(|deadline| Duration::from_millis(deadline.saturating_sub(unix_ms)))
            .unwrap_or_default();
        let mut state = lock(&self.state);
        let now = Instant::now();
        if now < state.paused_until {
            if let Some(until) = now.checked_add(server_wait) {
                state.paused_until = state.paused_until.max(until);
            }
            return;
        }
        state.stall_cap = state.parallel().saturating_sub(1).max(1);
        state.last_stall = now;
        state.adaptive.unsteady_at = Some(now);
        let wait = server_wait.max(state.cooldown);
        if let Some(until) = Instant::now().checked_add(wait) {
            state.paused_until = state.paused_until.max(until);
        }
        state.cooldown = (state.cooldown * 2).min(self.max_cooldown);
    }
    /// Sends no `If-Range`: a CDN whose servers disagree on the validator would answer with the
    /// whole file.
    pub async fn request(
        &self,
        source: MediaSource,
        start: u64,
        end: u64,
        timeout: Duration,
    ) -> Result<FetchResponse, MediaError> {
        let mut headers = http::HeaderMap::new();
        headers.insert(
            "range",
            http::HeaderValue::from_str(&format!("bytes={start}-{end}"))
                .map_err(|_| MediaError::Transport)?,
        );
        headers.insert(
            "accept-encoding",
            http::HeaderValue::from_static("identity"),
        );
        if self.from_peers && lock(&self.state).waits_for(start / CHUNK_BYTES) {
            headers.insert(PRIORITY, FIRST);
        }
        tokio::select! {
            _ = cancelled(self.stop_signal.subscribe()) => Err(MediaError::Closed),
            result = tokio::time::timeout(timeout, self.fetch.fetch(source, FetchRequest { method: http::Method::GET, headers })) => result.map_err(|_| MediaError::Timeout)?,
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}
