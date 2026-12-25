//! A session that has played waits out an outage instead of failing; one that never did fails.
use super::*;
use crate::media::fetch::{FetchRequest, FetchResponse, MediaFetch, MediaResolver};
use crate::media::proxy::scheduler::ReadGuard;
use futures::future::BoxFuture;
use std::sync::atomic::AtomicUsize;

/// The network between the proxy and the fixture host.
#[derive(Default)]
struct Net {
    /// Every request fails to connect.
    down: bool,
    /// Requests for the refreshed link get through even while `down`.
    fresh_works: bool,
}
struct Flaky {
    fixture: Fixture,
    net: Arc<Mutex<Net>>,
    calls: Arc<AtomicUsize>,
}
impl MediaFetch for Flaky {
    fn fetch(
        &self,
        source: MediaSource,
        request: FetchRequest,
    ) -> BoxFuture<'static, Result<FetchResponse, MediaError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let (down, fresh_works) = {
            let net = lock(&self.net);
            (net.down, net.fresh_works)
        };
        if down && !(fresh_works && source.as_str().contains("/fresh")) {
            return Box::pin(async { Err(MediaError::Transport) });
        }
        self.fixture.fetch(source, request)
    }
}
/// Hands out the same link, or the fresh one after `failures` refusals.
struct Resolver {
    hits: Arc<AtomicUsize>,
    failures: usize,
}
impl MediaResolver for Resolver {
    fn resolve(&self, source: MediaSource) -> BoxFuture<'static, Result<MediaSource, MediaError>> {
        let hit = self.hits.fetch_add(1, Ordering::SeqCst);
        let failures = self.failures;
        Box::pin(async move {
            match hit {
                _ if failures == 0 => Ok(source),
                hit if hit < failures => Err(MediaError::ResolverFailed),
                _ => {
                    Ok(MediaSource::new("http://fixture.invalid/fresh?secret=do-not-log").unwrap())
                }
            }
        })
    }
}

struct World {
    _dir: tempfile::TempDir,
    proxy: MediaProxy,
    handle: SessionHandle,
    fixture: Fixture,
    net: Arc<Mutex<Net>>,
    calls: Arc<AtomicUsize>,
    resolves: Arc<AtomicUsize>,
    events: Arc<Mutex<Vec<MediaProxyEvent>>>,
}

async fn world(failures: usize) -> World {
    let dir = tempfile::tempdir().unwrap();
    let fixture = Fixture::sized(16 * 1_048_576);
    lock(&fixture.0.faults).part_time = Duration::from_millis(5);
    let (net, calls, resolves) = (
        Arc::new(Mutex::new(Net::default())),
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicUsize::new(0)),
    );
    let mut options = ProxyOptions::default();
    options.cache.directory = dir.path().to_owned();
    options.cache.reserve_free_bytes = 0;
    let fetch = Flaky {
        fixture: fixture.clone(),
        net: net.clone(),
        calls: calls.clone(),
    };
    let mut proxy = MediaProxy::with_fetch(options, Arc::new(fetch), None)
        .await
        .unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let recorder = events.clone();
    proxy.set_event_sink(Some(Arc::new(move |event| lock(&recorder).push(event))));
    let resolver = Resolver {
        hits: resolves.clone(),
        failures,
    };
    let handle = proxy
        .create_session_with_resolver(Fixture::source(), Some(Arc::new(resolver)))
        .await
        .unwrap();
    World {
        _dir: dir,
        proxy,
        handle,
        fixture,
        net,
        calls,
        resolves,
        events,
    }
}

/// Lets simulated time pass while `reading` stays unfinished.
async fn pass<T>(
    reading: &mut std::pin::Pin<&mut impl std::future::Future<Output = T>>,
    time: Duration,
) {
    for _ in 0..time.as_secs() {
        for _ in 0..200 {
            assert!(
                futures::poll!(reading.as_mut()).is_pending(),
                "the read ended"
            );
            tokio::task::yield_now().await;
        }
        tokio::time::advance(Duration::from_secs(1)).await;
    }
}
fn seen(world: &World, wanted: fn(&MediaProxyEvent) -> bool) -> usize {
    lock(&world.events)
        .iter()
        .filter(|event| wanted(event))
        .count()
}

#[tokio::test(start_paused = true)]
async fn a_session_that_has_played_waits_out_an_outage_and_resumes_when_the_host_returns() {
    let mut world = world(0).await;
    let end = world.fixture.0.bytes.len() as u64 - 1;
    drive(world.handle.session.prepare()).await.unwrap();
    drive_real(until(|| {
        !lock(&world.handle.session.state).samples.is_empty()
    }))
    .await;
    world.handle.played();
    lock(&world.net).down = true;
    let reading = read(&world.handle, 0, end);
    tokio::pin!(reading);
    // Eight minutes: far past the two it used to take to give up.
    pass(&mut reading, Duration::from_secs(480)).await;
    assert!(!world.handle.session.stopped());
    let stats = world.handle.stats();
    assert_eq!(stats.error, None);
    assert!(stats.reconnecting);
    assert_eq!(
        seen(&world, |e| matches!(e, MediaProxyEvent::Reconnecting)),
        1
    );
    // Asking again is paced: no tight loop, and the link is refreshed about once a minute.
    let calls = world.calls.load(Ordering::SeqCst);
    assert!(calls < 150, "{calls} requests in an outage");
    let resolves = world.resolves.load(Ordering::SeqCst);
    assert!((3..=8).contains(&resolves), "{resolves} refreshes");
    lock(&world.net).down = false;
    let (bytes, took) = finish(&mut reading, Duration::from_secs(120)).await;
    assert_eq!(bytes.unwrap(), world.fixture.0.bytes);
    // The longest wait is 10 s while the reader is out of bytes.
    assert!(took <= Duration::from_secs(15), "{took:?}");
    assert!(!world.handle.stats().reconnecting);
    assert_eq!(
        seen(&world, |e| matches!(e, MediaProxyEvent::Reconnected { .. })),
        1
    );
    drive(world.proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn a_fresh_link_is_asked_for_through_the_outage_and_carries_the_film_on() {
    // The old link never comes back; the refresh is refused three times, a minute apart.
    let mut world = world(3).await;
    let end = world.fixture.0.bytes.len() as u64 - 1;
    drive(world.handle.session.prepare()).await.unwrap();
    drive_real(until(|| {
        !lock(&world.handle.session.state).samples.is_empty()
    }))
    .await;
    world.handle.played();
    {
        let mut net = lock(&world.net);
        net.down = true;
        net.fresh_works = true;
    }
    let (bytes, took) = finish(read(&world.handle, 0, end), Duration::from_secs(900)).await;
    assert_eq!(bytes.unwrap(), world.fixture.0.bytes);
    assert_eq!(world.resolves.load(Ordering::SeqCst), 4);
    assert!(took >= Duration::from_secs(180), "{took:?}");
    assert_eq!(world.handle.stats().error, None);
    assert!(!world.handle.stats().reconnecting);
    drive(world.proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn closing_the_session_ends_a_wait_and_the_pending_read() {
    let mut world = world(0).await;
    let end = world.fixture.0.bytes.len() as u64 - 1;
    drive(world.handle.session.prepare()).await.unwrap();
    drive_real(until(|| {
        !lock(&world.handle.session.state).samples.is_empty()
    }))
    .await;
    world.handle.played();
    lock(&world.net).down = true;
    let reading = read(&world.handle, 0, end);
    tokio::pin!(reading);
    pass(&mut reading, Duration::from_secs(200)).await;
    world.handle.close().await;
    let (result, _) = finish(&mut reading, Duration::from_secs(5)).await;
    assert!(result.is_err());
    drive(world.proxy.close()).await;
}

/// The probe answers but nothing is ever played; every later request is refused.
struct Hollow {
    fixture: Fixture,
    calls: Arc<AtomicUsize>,
}
impl MediaFetch for Hollow {
    fn fetch(
        &self,
        source: MediaSource,
        request: FetchRequest,
    ) -> BoxFuture<'static, Result<FetchResponse, MediaError>> {
        let first = self.calls.fetch_add(1, Ordering::SeqCst) == 0;
        let fixture = self.fixture.clone();
        Box::pin(async move {
            let mut response = fixture.fetch(source, request).await?;
            if first {
                response.body = Box::pin(futures::stream::iter([Err(MediaError::Transport)]));
            } else {
                response.status = 503;
                response.body = Box::pin(futures::stream::empty());
            }
            Ok(response)
        })
    }
}

#[tokio::test(start_paused = true)]
async fn a_session_that_never_played_still_fails_so_another_source_can_be_tried() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut options = ProxyOptions::default();
    options.cache.directory = dir.path().to_owned();
    options.cache.reserve_free_bytes = 0;
    let fetch = Hollow {
        fixture: Fixture::new(),
        calls: calls.clone(),
    };
    let mut proxy = MediaProxy::with_fetch(options, Arc::new(fetch), None)
        .await
        .unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let recorder = events.clone();
    proxy.set_event_sink(Some(Arc::new(move |event| lock(&recorder).push(event))));
    let handle = proxy.create_session(Fixture::source()).await.unwrap();
    assert_eq!(
        drive(read(&handle, 0, CHUNK_BYTES - 1)).await,
        Err(MediaError::Status(503))
    );
    assert_eq!(handle.stats().error, Some(MediaError::Status(503)));
    assert!(!handle.stats().reconnecting);
    assert!(!lock(&handle.session.state).played);
    assert!(
        !lock(&events)
            .iter()
            .any(|event| matches!(event, MediaProxyEvent::Reconnecting))
    );
    // It stays failed: nothing restarts it.
    let tries = calls.load(Ordering::SeqCst);
    assert!((7..=11).contains(&tries), "{tries}");
    tokio::time::advance(Duration::from_secs(600)).await;
    tokio::task::yield_now().await;
    assert_eq!(calls.load(Ordering::SeqCst), tries);
    drive(proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn only_a_session_that_has_played_outlasts_transient_failures() {
    use MediaError::*;
    let transient = [
        Transport,
        Timeout,
        ResolverFailed,
        ResolveLimit,
        Status(400),
        Status(401),
        Status(403),
        Status(404),
        Status(410),
        Status(408),
        Status(416),
        Status(423),
        Status(425),
        Status(429),
        Status(451),
        Status(502),
        RedirectLimit,
        InvalidDestination,
        Representation("Invalid media range"),
        Representation("Media range changed"),
        Representation("Encoded media range"),
        Representation("Multipart media range"),
        Representation("Invalid media range length"),
        Representation("Overlong media range"),
        Representation("Media representation changed"),
    ];
    let terminal = [
        Closed,
        Representation("Media content changed"),
        Representation("Resolved media size changed"),
        Representation("Media identity changed"),
    ];
    let fixture = Fixture::new();
    let (_dir, mut proxy, handle) = drive(setup(&fixture)).await;
    let session = &handle.session;
    for error in transient.iter().chain(&terminal) {
        assert!(!session.outlasts(error), "{error:?} before any media");
    }
    session.received(1 << 20);
    assert!(
        !session.outlasts(&Transport),
        "bytes alone are no first frame"
    );
    handle.played();
    for error in &transient {
        assert!(session.outlasts(error), "{error:?}");
    }
    for error in &terminal {
        assert!(!session.outlasts(error), "{error:?}");
    }
    drive(proxy.close()).await;
}

/// What stands between the proxy and the host past the opening chunk.
#[derive(Clone, Debug)]
enum Odd {
    /// This header is replaced, or removed when empty.
    Header(&'static str, &'static str),
    Overlong,
    Status(u16),
    Error(MediaError),
    /// 429, asking to be left alone for this many seconds.
    Busy(&'static str),
    /// Nothing for this long, then the right answer.
    Late(Duration),
}
/// A host that answers oddly from byte `from` on, up to `to`.
struct Portal {
    fixture: Fixture,
    odd: Mutex<Option<Odd>>,
    from: u64,
    to: u64,
    /// When each request it meddled with came in, and for which byte.
    asked: Mutex<Vec<(tokio::time::Instant, u64)>>,
}
struct Behind(Arc<Portal>);
impl MediaFetch for Behind {
    fn fetch(
        &self,
        source: MediaSource,
        request: FetchRequest,
    ) -> BoxFuture<'static, Result<FetchResponse, MediaError>> {
        let portal = self.0.clone();
        Box::pin(async move {
            let range = crate::media::range::header(&request.headers, "range").unwrap();
            let (start, end) = range["bytes=".len()..].split_once('-').unwrap();
            let (start, end): (u64, u64) = (start.parse().unwrap(), end.parse().unwrap());
            // A refresh, which asks for the first few KiB, meets the same trouble.
            let refresh = start == 0 && end < CHUNK_BYTES - 1;
            let odd = lock(&portal.odd).clone();
            let odd = odd.filter(|_| refresh || (portal.from..portal.to).contains(&start));
            if odd.is_some() && !refresh {
                lock(&portal.asked).push((tokio::time::Instant::now(), start));
            }
            let response = portal.fixture.fetch(source, request);
            let Some(odd) = odd else {
                return response.await;
            };
            match odd {
                Odd::Error(error) => return Err(error),
                Odd::Late(time) => tokio::time::sleep(time).await,
                _ => {}
            }
            let mut response = response.await?;
            match odd {
                Odd::Header(name, "") => {
                    response.headers.remove(name);
                }
                Odd::Header(name, value) => {
                    response.headers.insert(name, value.parse().unwrap());
                }
                Odd::Overlong => {
                    response.body = Box::pin(futures::stream::iter([Ok(Bytes::from(vec![
                            0xff;
                            2 * CHUNK_BYTES as usize
                        ]))]));
                }
                Odd::Status(status) => {
                    response.status = status;
                    response.body = Box::pin(futures::stream::empty());
                }
                Odd::Busy(wait) => {
                    response.status = 429;
                    response
                        .headers
                        .insert("retry-after", wait.parse().unwrap());
                    response.body = Box::pin(futures::stream::empty());
                }
                Odd::Error(_) | Odd::Late(_) => {}
            }
            Ok(response)
        })
    }
}

struct Trouble {
    _dir: tempfile::TempDir,
    proxy: MediaProxy,
    handle: SessionHandle,
    portal: Arc<Portal>,
    events: Arc<Mutex<Vec<MediaProxyEvent>>>,
}
async fn behind(odd: Odd, from: u64, to: u64) -> Trouble {
    let dir = tempfile::tempdir().unwrap();
    let mut options = ProxyOptions::default();
    options.cache.directory = dir.path().to_owned();
    options.cache.reserve_free_bytes = 0;
    let portal = Arc::new(Portal {
        fixture: Fixture::new(),
        odd: Mutex::new(Some(odd)),
        from,
        to,
        asked: Mutex::default(),
    });
    let mut proxy = MediaProxy::with_fetch(options, Arc::new(Behind(portal.clone())), None)
        .await
        .unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let recorder = events.clone();
    proxy.set_event_sink(Some(Arc::new(move |event| lock(&recorder).push(event))));
    let handle = proxy.create_session(Fixture::source()).await.unwrap();
    handle.session.prepare().await.unwrap();
    Trouble {
        _dir: dir,
        proxy,
        handle,
        portal,
        events,
    }
}
/// Everything the reader has left.
async fn rest(reader: &mut ReadGuard) -> Result<Vec<u8>, MediaError> {
    let end = lock(&reader.session.state).size.unwrap() - 1;
    let mut bytes = Vec::new();
    while let Some(part) = reader.read(end).await? {
        bytes.extend_from_slice(&part);
    }
    Ok(bytes)
}
impl Trouble {
    /// The reader once the opening chunk is read, with nothing asked for ahead of it.
    async fn opened(&self) -> ReadGuard {
        let mut reader = self.handle.session.add_reader(0).unwrap();
        while reader.read(CHUNK_BYTES - 1).await.unwrap().is_some() {}
        reader
    }
    fn told(&self) -> usize {
        lock(&self.events)
            .iter()
            .filter(|event| matches!(event, MediaProxyEvent::Reconnecting))
            .count()
    }
}

#[tokio::test(start_paused = true)]
async fn odd_answers_after_the_first_frame_are_waited_out_until_the_host_is_itself_again() {
    for odd in [
        Odd::Header("content-range", ""),
        Odd::Header("content-range", "bytes 0-1/2"),
        Odd::Header("content-encoding", "gzip"),
        Odd::Header("content-type", "multipart/byteranges"),
        Odd::Header("content-length", "7"),
        Odd::Overlong,
        // A login page in a hotel.
        Odd::Status(200),
        Odd::Status(408),
        Odd::Status(416),
        Odd::Status(451),
        Odd::Error(MediaError::RedirectLimit),
        // A name that resolves to a private address, or not at all.
        Odd::Error(MediaError::InvalidDestination),
        Odd::Error(MediaError::Transport),
    ] {
        let case = format!("{odd:?}");
        let mut world = drive(behind(odd, CHUNK_BYTES, u64::MAX)).await;
        let mut reader = drive(world.opened()).await;
        world.handle.played();
        let reading = rest(&mut reader);
        tokio::pin!(reading);
        pass(&mut reading, Duration::from_secs(90)).await;
        assert!(!world.handle.session.stopped(), "{case}");
        assert_eq!(world.handle.stats().error, None, "{case}");
        assert!(world.handle.stats().reconnecting, "{case}");
        let asked = lock(&world.portal.asked).len();
        assert!((5..=25).contains(&asked), "{case}: {asked}");
        *lock(&world.portal.odd) = None;
        let (bytes, took) = finish(&mut reading, Duration::from_secs(60)).await;
        let film = &world.portal.fixture.0.bytes;
        assert!(
            bytes.is_ok_and(|bytes| bytes == film[CHUNK_BYTES as usize..]),
            "{case}"
        );
        assert!(took <= Duration::from_secs(12), "{case}: {took:?}");
        assert!(!world.handle.stats().reconnecting, "{case}");
        drive(world.proxy.close()).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_failed_chunk_nobody_waits_for_is_dropped_and_fetched_again_later() {
    // It never played, so nothing is retried for long and the chunk fails outright.
    let odd = Odd::Header("content-range", "");
    let mut world = drive(behind(odd, CHUNK_BYTES, 2 * CHUNK_BYTES)).await;
    let session = world.handle.session.clone();
    let mut reader = session.add_reader(0).unwrap();
    drive(reader.read(99)).await.unwrap();
    drive_real(until(|| lock(&session.state).set_aside.contains_key(&1))).await;
    // Later chunks still arrive, and the bad one isn't asked for in a loop.
    drive_real(until(|| session.cache.has(&session.key(2)))).await;
    for _ in 0..1000 {
        session.schedule();
        tokio::task::yield_now().await;
    }
    assert_eq!(lock(&world.portal.asked).len(), 1);
    assert!(!session.stopped());
    assert_eq!(world.handle.stats().error, None);
    // A reader that gets there asks afresh, without waiting for read-ahead to come round.
    *lock(&world.portal.odd) = None;
    let bytes = drive(rest(&mut reader)).await.unwrap();
    assert_eq!(bytes, world.portal.fixture.0.bytes[100..]);
    drop(reader);
    drop(session);
    drive(world.proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn a_host_asking_for_an_hour_gets_a_minute_and_the_player_is_told() {
    let mut world = drive(behind(Odd::Busy("3600"), CHUNK_BYTES, u64::MAX)).await;
    let mut reader = drive(world.opened()).await;
    world.handle.played();
    let reading = rest(&mut reader);
    tokio::pin!(reading);
    pass(&mut reading, Duration::from_secs(5)).await;
    assert_eq!(world.told(), 1);
    assert!(world.handle.stats().reconnecting);
    *lock(&world.portal.odd) = None;
    let (bytes, took) = finish(&mut reading, Duration::from_secs(90)).await;
    assert!(bytes.is_ok());
    assert!(
        (Duration::from_secs(54)..=Duration::from_secs(58)).contains(&took),
        "{took:?}"
    );
    assert_eq!(lock(&world.portal.asked).len(), 1);
    drive(world.proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn a_seek_away_from_a_throttled_chunk_ends_the_reconnecting_it_caused() {
    let mut world = drive(behind(Odd::Busy("3600"), CHUNK_BYTES, u64::MAX)).await;
    let mut reader = drive(world.opened()).await;
    world.handle.played();
    {
        let reading = rest(&mut reader);
        tokio::pin!(reading);
        pass(&mut reading, Duration::from_secs(5)).await;
    }
    assert!(world.handle.stats().reconnecting);
    // Back to the opening, which the proxy still holds. The next chunk stays wanted.
    let mut back = world.handle.session.add_reader(0).unwrap();
    drop(reader);
    assert_eq!(drive(back.read(99)).await.unwrap().unwrap().len(), 100);
    let idle = std::future::pending::<()>();
    tokio::pin!(idle);
    pass(&mut idle, Duration::from_secs(3)).await;
    assert!(
        lock(&world.handle.session.state).chunks.contains_key(&1),
        "the throttled chunk is still waiting"
    );
    assert!(!world.handle.stats().reconnecting);
    assert!(
        lock(&world.events)
            .iter()
            .any(|event| matches!(event, MediaProxyEvent::Reconnected { .. }))
    );
    drop(back);
    drive(world.proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn a_pause_read_ahead_earned_is_cut_short_for_a_reader() {
    let mut world = drive(behind(Odd::Status(200), u64::MAX, u64::MAX)).await;
    world.handle.played();
    {
        let mut state = lock(&world.handle.session.state);
        state.cooldown = Duration::from_secs(30);
    }
    world.handle.session.throttle(None);
    let film = world.portal.fixture.0.bytes.clone();
    let reading = read(&world.handle, 0, film.len() as u64 - 1);
    let (bytes, took) = finish(reading, Duration::from_secs(40)).await;
    assert_eq!(bytes.unwrap(), film);
    assert!(took <= Duration::from_secs(12), "{took:?}");
    drive(world.proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn a_slow_start_gets_more_patience_with_each_stall_until_a_chunk_completes() {
    let fixture = Fixture::new();
    for (base, expected) in [
        (8_000, [8_000, 15_000, 30_000, 30_000]),
        (400, [400, 750, 1_500, 1_500]),
        (40_000, [40_000; 4]),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut options = ProxyOptions {
            stall_timeout: Duration::from_millis(base),
            ..Default::default()
        };
        options.cache.directory = dir.path().to_owned();
        let mut proxy = MediaProxy::with_fetch(options, Arc::new(fixture.clone()), None)
            .await
            .unwrap();
        let handle = proxy.create_session(Fixture::source()).await.unwrap();
        let steps = [0, 1, 2, 9].map(|stalls| handle.session.patience(stalls).as_millis() as u64);
        assert_eq!(steps, expected);
        drive(proxy.close()).await;
    }

    let late = Odd::Late(Duration::from_secs(25));
    let mut world = drive(behind(late, CHUNK_BYTES, 3 * CHUNK_BYTES)).await;
    let mut reader = drive(world.opened()).await;
    world.handle.played();
    let (bytes, _) = finish(rest(&mut reader), Duration::from_secs(300)).await;
    assert!(bytes.is_ok());
    // 8 and 15 seconds are too short, 30 is enough; the next chunk starts from 8 again.
    let asked = lock(&world.portal.asked).clone();
    for chunk in [1, 2] {
        let times: Vec<_> = asked
            .iter()
            .filter(|(_, start)| start / CHUNK_BYTES == chunk)
            .map(|(at, _)| *at)
            .collect();
        assert_eq!(times.len(), 3, "chunk {chunk}");
        let gap = times[1] - times[0];
        assert!((8..15).contains(&gap.as_secs()), "chunk {chunk}: {gap:?}");
        assert!((times[2] - times[1]).as_secs() >= 15, "chunk {chunk}");
    }
    drive(world.proxy.close()).await;
}
