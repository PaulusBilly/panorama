//! Injectable deterministic upstream for `tests/unit/media-proxy.test.ts` ports.
use super::*;
use crate::media::fetch::{FetchRequest, FetchResponse, MediaFetch, MediaResolver};
use futures::{StreamExt, future::BoxFuture};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Default)]
pub struct Faults {
    pub ranged: bool,
    /// The first link answers this status past the first chunk.
    pub expire: Option<u16>,
    pub slow: bool,
    pub drop_range: bool,
    pub stalls: usize,
    pub probe_throttle: bool,
    pub pending_tail: bool,
    pub pending_all: bool,
    pub failed: bool,
    pub changed_size: bool,
    pub delay: bool,
    /// The connection of the first request for the opening is lost, after any delay.
    pub first_lost: bool,
    /// Requests past the first chunk answer only once this many have been open together.
    /// Each one follows a real disk lookup, which a simulated delay can't wait for.
    pub gather: usize,
    /// Every 64 KiB of every response takes this long.
    pub part_time: Duration,
}
pub struct Data {
    pub bytes: Bytes,
    pub faults: Mutex<Faults>,
    pub ranges: Mutex<Vec<String>>,
    /// Those asked for because a player waits for them.
    pub waited_for: Mutex<Vec<String>>,
    /// Chunks a player came to wait for after they were asked for.
    pub hurried: Mutex<Vec<u64>>,
    pub opening: AtomicUsize,
    pub resolver_hits: AtomicUsize,
    pub held: AtomicUsize,
    pub dropped: AtomicUsize,
    pub open: AtomicUsize,
    pub peak: AtomicUsize,
    /// Responses dropped before their last byte: a connection reset on a real host.
    pub abandoned: AtomicUsize,
}
#[derive(Clone)]
pub struct Fixture(pub Arc<Data>);
impl Fixture {
    pub fn new() -> Self {
        Self::sized(9 * 1_048_576 + 123)
    }
    pub fn sized(length: usize) -> Self {
        // Repeated rather than computed byte by byte, which takes seconds unoptimized.
        let mut bytes = (0..251).collect::<Vec<u8>>().repeat(length.div_ceil(251));
        bytes.truncate(length);
        Self::of(bytes)
    }
    pub fn of(bytes: Vec<u8>) -> Self {
        Self(Arc::new(Data {
            bytes: Bytes::from(bytes),
            faults: Mutex::new(Faults {
                ranged: true,
                ..Default::default()
            }),
            ranges: Default::default(),
            waited_for: Default::default(),
            hurried: Default::default(),
            opening: AtomicUsize::new(0),
            resolver_hits: AtomicUsize::new(0),
            held: AtomicUsize::new(0),
            dropped: AtomicUsize::new(0),
            open: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            abandoned: AtomicUsize::new(0),
        }))
    }
    pub fn source() -> MediaSource {
        MediaSource::new("http://fixture.invalid/resolve?secret=do-not-log").unwrap()
    }
    pub fn ranges(&self) -> Vec<String> {
        lock(&self.0.ranges).clone()
    }
}
/// One open response; `1` is set once its body was read to the end.
struct Open(Arc<Data>, bool);
impl Drop for Open {
    fn drop(&mut self) {
        self.0.open.fetch_sub(1, Ordering::SeqCst);
        if !self.1 {
            self.0.abandoned.fetch_add(1, Ordering::SeqCst);
        }
    }
}
impl MediaFetch for Fixture {
    fn hurry(&self, index: u64) {
        lock(&self.0.hurried).push(index);
    }
    fn fetch(
        &self,
        source: MediaSource,
        request: FetchRequest,
    ) -> BoxFuture<'static, Result<FetchResponse, MediaError>> {
        let fixture = self.clone();
        Box::pin(async move {
            let raw = crate::media::range::header(&request.headers, "range")
                .unwrap_or("")
                .to_owned();
            lock(&fixture.0.ranges).push(raw.clone());
            if waited_for(&request.headers) {
                lock(&fixture.0.waited_for).push(raw.clone());
            }
            let mut final_source = source.clone();
            let (start, end) = raw
                .strip_prefix("bytes=")
                .and_then(|value| value.split_once('-'))
                .map(|(start, end)| {
                    (
                        start.parse::<usize>().unwrap(),
                        end.parse::<usize>().unwrap(),
                    )
                })
                .unwrap_or((0, fixture.0.bytes.len() - 1));
            let (
                ranged,
                expire,
                slow,
                drop_range,
                stalls,
                probe_throttle,
                pending_tail,
                pending_all,
                failed,
                changed_size,
                delay,
                gather,
                part_time,
            ) = {
                let fault = lock(&fixture.0.faults);
                (
                    fault.ranged,
                    fault.expire,
                    fault.slow,
                    fault.drop_range,
                    fault.stalls,
                    fault.probe_throttle,
                    fault.pending_tail,
                    fault.pending_all,
                    fault.failed,
                    fault.changed_size,
                    fault.delay,
                    fault.gather,
                    fault.part_time,
                )
            };
            if failed {
                return Err(MediaError::Transport);
            }
            // A refreshed link is asked only for the first few KiB, which opens nothing.
            let opens = start == 0 && end as u64 >= crate::media::proxy::identity::OPENING_BYTES;
            let opening = if opens {
                fixture.0.opening.fetch_add(1, Ordering::SeqCst)
            } else {
                0
            };
            let mut status = if ranged { 206 } else { 200 };
            if source.as_str().contains("/resolve") {
                let hit = fixture.0.resolver_hits.fetch_add(1, Ordering::SeqCst);
                final_source = MediaSource::new(if hit == 0 {
                    "http://fixture.invalid/old"
                } else {
                    "http://fixture.invalid/new"
                })
                .unwrap();
            }
            if let Some(refusal) = expire
                && source.as_str().contains("/old")
                && start > 0
            {
                status = refusal;
            }
            if probe_throttle && opens && opening == 0 {
                status = 503;
            }
            let count = fixture.0.open.fetch_add(1, Ordering::SeqCst) + 1;
            fixture.0.peak.fetch_max(count, Ordering::SeqCst);
            let mut guard = Open(fixture.0.clone(), false);
            if stalls > 0
                && start > 0
                && fixture
                    .0
                    .held
                    .try_update(Ordering::SeqCst, Ordering::SeqCst, |held| {
                        (held < stalls).then_some(held + 1)
                    })
                    .is_ok()
            {
                futures::future::pending::<()>().await;
            }
            while start > 0 && fixture.0.peak.load(Ordering::SeqCst) < gather {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            if delay {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            if opens && opening == 0 && lock(&fixture.0.faults).first_lost {
                return Err(MediaError::Transport);
            }
            let total = fixture.0.bytes.len()
                + usize::from(changed_size && final_source.as_str().contains("/new"));
            let end = end.min(fixture.0.bytes.len() - 1);
            let mut headers = http::HeaderMap::new();
            headers.insert("etag", "\"fixture-v1\"".parse().unwrap());
            headers.insert("content-type", "video/x-matroska".parse().unwrap());
            let bytes = if ranged {
                fixture.0.bytes.slice(start..=end)
            } else {
                fixture.0.bytes.clone()
            };
            headers.insert("content-length", bytes.len().to_string().parse().unwrap());
            if ranged {
                headers.insert(
                    "content-range",
                    format!("bytes {start}-{end}/{total}").parse().unwrap(),
                );
            }
            let drop_body = drop_range
                && start == CHUNK_BYTES as usize
                && fixture.0.dropped.fetch_add(1, Ordering::SeqCst) == 0;
            let pending = pending_all || (pending_tail && start == 8 * 1_048_576);
            let body = if status != 206 && status != 200 {
                guard.1 = true;
                drop(guard);
                Box::pin(futures::stream::empty()) as crate::media::fetch::MediaBody
            } else {
                Box::pin(futures::stream::unfold(
                    (bytes, 0_usize, Some(guard)),
                    move |(bytes, position, mut guard)| async move {
                        if position >= bytes.len() {
                            if let Some(guard) = guard.as_mut() {
                                guard.1 = true;
                            }
                            return None;
                        }
                        if pending && position > 0 {
                            futures::future::pending::<()>().await;
                        }
                        if drop_body && position > 0 {
                            return Some((Err(MediaError::Transport), (bytes, usize::MAX, guard)));
                        }
                        if slow && start == 0 && position == 65536 {
                            tokio::time::sleep(Duration::from_millis(400)).await;
                        }
                        if !part_time.is_zero() {
                            tokio::time::sleep(part_time).await;
                        }
                        let length = if drop_body {
                            1_000_000.min(bytes.len() - position)
                        } else if pending {
                            1
                        } else {
                            65536.min(bytes.len() - position)
                        };
                        let part = bytes.slice(position..position + length);
                        Some((Ok(part), (bytes, position + length, guard)))
                    },
                )) as crate::media::fetch::MediaBody
            };
            Ok(FetchResponse {
                status,
                headers,
                body: body.boxed(),
                final_source,
            })
        })
    }
}

pub async fn setup(fixture: &Fixture) -> (tempfile::TempDir, MediaProxy, SessionHandle) {
    set_up(fixture.clone(), ProxyOptions::default(), None).await
}
/// [`setup`], as a party's file is played.
pub async fn setup_from_peers(fixture: &Fixture) -> (tempfile::TempDir, MediaProxy, SessionHandle) {
    let mut options = ProxyOptions {
        from_peers: true,
        stall_timeout: Duration::from_secs(40),
        ..ProxyOptions::default()
    };
    options.cache.max_disk_bytes = 0;
    set_up(fixture.clone(), options, None).await
}
/// A session on `fetch`, its cache in a folder of its own.
pub async fn set_up(
    fetch: impl MediaFetch + 'static,
    mut options: ProxyOptions,
    resolver: Option<Arc<dyn MediaResolver>>,
) -> (tempfile::TempDir, MediaProxy, SessionHandle) {
    let dir = tempfile::tempdir().unwrap();
    options.cache.directory = dir.path().to_owned();
    options.cache.reserve_free_bytes = 0;
    let mut proxy = MediaProxy::with_fetch(options, Arc::new(fetch), None)
        .await
        .unwrap();
    let handle = proxy
        .create_session_with_resolver(Fixture::source(), resolver)
        .await
        .unwrap();
    (dir, proxy, handle)
}
/// Preloads the fixture's film from its start.
pub async fn warm(proxy: &mut MediaProxy) -> MediaWarmResult {
    proxy.warm(Fixture::source(), false).await.unwrap().await
}
/// Everything `proxy` reports from here on.
pub fn record(proxy: &MediaProxy) -> Arc<Mutex<Vec<MediaProxyEvent>>> {
    let events = Arc::new(Mutex::new(Vec::new()));
    let recorder = events.clone();
    proxy.set_event_sink(Some(Arc::new(move |event| lock(&recorder).push(event))));
    events
}
pub async fn read(handle: &SessionHandle, start: u64, end: u64) -> Result<Bytes, MediaError> {
    handle.session.prepare().await?;
    let mut reader = handle.session.add_reader(start)?;
    let mut bytes = Vec::new();
    while let Some(part) = reader.read(end).await? {
        bytes.extend_from_slice(&part);
    }
    Ok(Bytes::from(bytes))
}
/// Awaits `future` with time paused. The clock moves only once every task is idle and no disk work
/// is running, and then straight to the next timer.
pub async fn drive<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(250), future)
        .await
        .expect("operation failed to make progress")
}

/// Like [`drive`], for a future that waits on a real socket, a thread or [`until`]. The paused clock
/// doesn't wait for those, so time passes in small steps with many polls between them.
pub async fn drive_real<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::pin!(future);
    let started = std::time::Instant::now();
    let mut ticks = 0;
    loop {
        tokio::select! { biased; result = &mut future => return result, _ = tokio::task::yield_now() => {} }
        ticks += 1;
        if ticks % 1000 == 0 {
            tokio::time::advance(Duration::from_millis(50)).await;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "operation failed to make progress"
        );
    }
}

/// Polls `future` as simulated time passes in small steps, so a download timed by the
/// fixture moves; panics after `limit`.
pub async fn finish<T>(
    future: impl std::future::Future<Output = T>,
    limit: Duration,
) -> (T, Duration) {
    tokio::pin!(future);
    let start = tokio::time::Instant::now();
    loop {
        for _ in 0..20 {
            if let std::task::Poll::Ready(value) = futures::poll!(&mut future) {
                return (value, start.elapsed());
            }
            tokio::task::yield_now().await;
        }
        assert!(start.elapsed() < limit, "still waiting after {limit:?}");
        tokio::time::advance(Duration::from_millis(20)).await;
    }
}
/// Waits in real time: the disk and other threads don't follow the paused clock.
pub async fn until(condition: impl Fn() -> bool) {
    let started = std::time::Instant::now();
    while !condition() {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "condition never became true"
        );
        tokio::task::yield_now().await;
    }
}
pub fn sample(ahead: f64, buffering: bool) -> BufferingSample {
    BufferingSample {
        now_ms: 0,
        buffered_seconds: Some(ahead),
        source_mbps: None,
        download_mbps: None,
        transfer_demanded: false,
        buffering,
        paused: false,
        playback_speed: 1.0,
        throttled: false,
    }
}
