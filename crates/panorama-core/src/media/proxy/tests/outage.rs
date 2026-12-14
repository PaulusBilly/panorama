//! A session that has played waits out an outage instead of failing; one that never did fails.
use super::*;
use crate::media::fetch::{FetchRequest, FetchResponse, MediaFetch, MediaResolver};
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

async fn world(adaptive: bool, failures: usize) -> World {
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
    options.adaptive = adaptive;
    if adaptive {
        options = options.with_transfer(HttpTransfer::Adaptive);
    }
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

async fn survives_a_long_outage(adaptive: bool) {
    let mut world = world(adaptive, 0).await;
    let end = world.fixture.0.bytes.len() as u64 - 1;
    drive(world.handle.session.prepare()).await.unwrap();
    drive(until(|| {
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
    // The longest wait is 30 s.
    assert!(took <= Duration::from_secs(45), "{took:?}");
    assert!(!world.handle.stats().reconnecting);
    assert_eq!(
        seen(&world, |e| matches!(e, MediaProxyEvent::Reconnected { .. })),
        1
    );
    drive(world.proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn a_session_that_has_played_waits_out_an_outage_and_resumes_when_the_host_returns() {
    survives_a_long_outage(false).await;
}

#[tokio::test(start_paused = true)]
async fn the_adaptive_transfer_waits_out_an_outage_too() {
    survives_a_long_outage(true).await;
}

#[tokio::test(start_paused = true)]
async fn a_fresh_link_is_asked_for_through_the_outage_and_carries_the_film_on() {
    // The old link never comes back; the refresh is refused three times, a minute apart.
    let mut world = world(false, 3).await;
    let end = world.fixture.0.bytes.len() as u64 - 1;
    drive(world.handle.session.prepare()).await.unwrap();
    drive(until(|| {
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
    let mut world = world(false, 0).await;
    let end = world.fixture.0.bytes.len() as u64 - 1;
    drive(world.handle.session.prepare()).await.unwrap();
    drive(until(|| {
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
        Status(401),
        Status(403),
        Status(404),
        Status(410),
        Status(429),
        Status(502),
    ];
    let terminal = [
        Closed,
        Admission,
        Status(400),
        Status(416),
        Representation("Media identity changed"),
        InvalidDestination,
    ];
    let fixture = Fixture::new();
    let (_dir, mut proxy, handle) = drive(setup(&fixture, false)).await;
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
