//! A link refresh tries every candidate, and none of them can end the film.
use super::*;
use crate::media::Notice;
use crate::media::fetch::{FetchRequest, FetchResponse, MediaFetch, MediaResolver};
use crate::media::proxy::scheduler::ReadGuard;
use futures::{StreamExt, future::BoxFuture};
use std::sync::atomic::{AtomicBool, AtomicUsize};
use tokio::time::Instant;

fn link(path: &str) -> MediaSource {
    MediaSource::new(&format!("http://fixture.invalid{path}")).unwrap()
}

/// Answers by path: `/good` is the film, and the rest each fail in their own way. The first
/// link, `/resolve`, is refused once `expired`, past the opening only unless `from_start`.
struct Links {
    fixture: Fixture,
    expired: AtomicBool,
    from_start: bool,
    /// Nothing can be reached.
    down: AtomicBool,
    asked: Mutex<Vec<String>>,
    cut: AtomicBool,
}
#[derive(Clone)]
struct Shelf(Arc<Links>);
impl MediaFetch for Shelf {
    fn fetch(
        &self,
        source: MediaSource,
        request: FetchRequest,
    ) -> BoxFuture<'static, Result<FetchResponse, MediaError>> {
        let links = self.0.clone();
        Box::pin(async move {
            let path = reqwest::Url::parse(source.as_str())
                .unwrap()
                .path()
                .to_owned();
            lock(&links.asked).push(path.clone());
            if links.down.load(Ordering::SeqCst) {
                return Err(MediaError::Transport);
            }
            let opening = crate::media::range::header(&request.headers, "range")
                .is_some_and(|range| range.starts_with("bytes=0-"));
            match path.as_str() {
                "/hangs" => return std::future::pending().await,
                "/notice" => return Err(MediaError::Notice(Notice::NotReady)),
                "/cut-once" if !links.cut.swap(true, Ordering::SeqCst) => {
                    return Err(MediaError::Transport);
                }
                _ => {}
            }
            let mut response = links.fixture.fetch(link("/film"), request).await?;
            let refused = path == "/refused"
                || path == "/resolve"
                    && links.expired.load(Ordering::SeqCst)
                    && (links.from_start || !opening);
            if refused {
                response.status = 403;
                response.body = Box::pin(futures::stream::empty());
            }
            if path == "/throttled" {
                response.status = 429;
                response
                    .headers
                    .insert("retry-after", "60".parse().unwrap());
                response.body = Box::pin(futures::stream::empty());
            }
            if path == "/text-ranged" {
                response
                    .headers
                    .insert("content-type", "text/plain".parse().unwrap());
            }
            if path == "/whole" {
                response.status = 200;
            }
            if let Some(kind) = path.strip_prefix("/page/") {
                response.status = 200;
                response
                    .headers
                    .insert("content-type", kind.parse().unwrap());
            }
            if path == "/wrong-size" {
                let range = response.headers["content-range"].to_str().unwrap();
                let range = format!("{}/999999999", range.split_once('/').unwrap().0);
                response
                    .headers
                    .insert("content-range", range.parse().unwrap());
            }
            if path == "/wrong-bytes" {
                response.body = Box::pin(
                    response
                        .body
                        .map(|part| part.map(|part| Bytes::from(vec![0xff; part.len()]))),
                );
            }
            response.final_source = source;
            Ok(response)
        })
    }
}

/// Hands out these links, or never answers when there are none.
struct Several {
    paths: Arc<Mutex<Vec<&'static str>>>,
    hits: Arc<AtomicUsize>,
}
impl MediaResolver for Several {
    fn resolve(&self, _: MediaSource) -> BoxFuture<'static, Result<MediaSource, MediaError>> {
        unreachable!("the proxy asks for every candidate")
    }
    fn candidates(
        &self,
        _: MediaSource,
    ) -> BoxFuture<'static, Result<Vec<MediaSource>, MediaError>> {
        self.hits.fetch_add(1, Ordering::SeqCst);
        let paths = lock(&self.paths).clone();
        Box::pin(async move {
            if paths.is_empty() {
                std::future::pending::<()>().await;
            }
            Ok(paths.into_iter().map(link).collect())
        })
    }
}

struct Refresh {
    _dir: tempfile::TempDir,
    proxy: MediaProxy,
    handle: SessionHandle,
    links: Arc<Links>,
    paths: Arc<Mutex<Vec<&'static str>>>,
    hits: Arc<AtomicUsize>,
}
impl Refresh {
    async fn new(from_start: bool, paths: &[&'static str]) -> Self {
        let links = Arc::new(Links {
            fixture: Fixture::new(),
            expired: AtomicBool::new(true),
            from_start,
            down: AtomicBool::new(false),
            asked: Mutex::default(),
            cut: AtomicBool::new(false),
        });
        let paths = Arc::new(Mutex::new(paths.to_vec()));
        let hits = Arc::new(AtomicUsize::new(0));
        let resolver = Several {
            paths: paths.clone(),
            hits: hits.clone(),
        };
        let (dir, proxy, handle) = set_up(
            Shelf(links.clone()),
            ProxyOptions::default(),
            Some(Arc::new(resolver)),
        )
        .await;
        Self {
            _dir: dir,
            proxy,
            handle,
            links,
            paths,
            hits,
        }
    }
    fn film(&self) -> &Bytes {
        &self.links.fixture.0.bytes
    }
    fn tried(&self) -> Vec<String> {
        let mut tried = lock(&self.links.asked).clone();
        tried.retain(|path| path != "/resolve");
        tried.dedup();
        tried
    }
    /// Reads the opening chunk, and says the first frame showed.
    async fn play(&self) -> ReadGuard {
        self.handle.session.prepare().await.unwrap();
        let mut reader = self.handle.session.add_reader(0).unwrap();
        while reader.read(CHUNK_BYTES - 1).await.unwrap().is_some() {}
        self.handle.played();
        reader
    }
}

#[tokio::test(start_paused = true)]
async fn candidates_that_lead_elsewhere_are_passed_over_for_the_one_that_matches() {
    let paths = [
        "/wrong-size",
        "/wrong-bytes",
        "/notice",
        "/refused",
        "/good",
    ];
    let mut world = drive(Refresh::new(false, &paths)).await;
    let bytes = drive(read(&world.handle, 0, world.film().len() as u64 - 1)).await;
    assert!(
        bytes.as_ref().is_ok_and(|bytes| bytes == world.film()),
        "{:?}",
        bytes.err()
    );
    assert_eq!(world.tried(), paths);
    assert_eq!(world.hits.load(Ordering::SeqCst), 1);
    assert_eq!(world.handle.stats().error, None);
    assert!(!world.handle.stats().representation_changed);
    drive(world.proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn a_refresh_that_finds_only_other_files_keeps_the_film_open_until_one_matches() {
    let mut world = drive(Refresh::new(false, &["/wrong-size", "/wrong-bytes"])).await;
    let end = world.film().len() as u64 - 1;
    let mut reader = drive(world.play()).await;
    let rest = async {
        let mut bytes = Vec::new();
        while let Some(part) = reader.read(end).await.unwrap() {
            bytes.extend_from_slice(&part);
        }
        bytes
    };
    tokio::pin!(rest);
    for _ in 0..300 {
        for _ in 0..100 {
            assert!(futures::poll!(&mut rest).is_pending());
            tokio::task::yield_now().await;
        }
        tokio::time::advance(Duration::from_secs(1)).await;
    }
    assert!(!world.handle.session.stopped());
    assert_eq!(world.handle.stats().error, None);
    assert!(world.handle.stats().reconnecting);
    lock(&world.paths).push("/good");
    // The next refresh is at most a minute away.
    let (bytes, _) = finish(&mut rest, Duration::from_secs(80)).await;
    assert_eq!(bytes, world.film()[CHUNK_BYTES as usize..]);
    assert!(!world.handle.stats().reconnecting);
    drive(world.proxy.close()).await;
}

/// The addon hands out the very address that stopped working, whether its opening still answers
/// or not. The source is called dead only once little of the film is left to play.
#[tokio::test(start_paused = true)]
async fn a_link_refused_again_after_a_refresh_is_dead_until_bytes_arrive() {
    for from_start in [false, true] {
        let mut world = drive(Refresh::new(from_start, &["/resolve?secret=do-not-log"])).await;
        world.links.expired.store(false, Ordering::SeqCst);
        let events = record(&world.proxy);
        let end = world.film().len() as u64 - 1;
        let mut reader = drive(world.play()).await;
        world.links.expired.store(true, Ordering::SeqCst);
        let session = world.handle.session.clone();
        let rest = async {
            let mut bytes = Vec::new();
            while let Some(part) = reader.read(end).await.unwrap() {
                bytes.extend_from_slice(&part);
            }
            bytes
        };
        tokio::pin!(rest);
        let mut wait = async |seconds: u64| {
            for _ in 0..seconds {
                for _ in 0..100 {
                    assert!(futures::poll!(&mut rest).is_pending());
                    tokio::task::yield_now().await;
                }
                tokio::time::advance(Duration::from_secs(1)).await;
            }
        };
        session.set_read_ahead(sample(60.0, false));
        wait(60).await;
        assert!(!world.handle.stats().link_dead, "a minute is still loaded");
        session.set_read_ahead(sample(4.0, false));
        assert!(world.handle.stats().link_dead, "from_start={from_start}");
        assert_eq!(world.handle.stats().error, None);
        let refreshed = lock(&events)
            .iter()
            .find(|event| matches!(event, MediaProxyEvent::Refreshed { .. }))
            .cloned();
        let Some(MediaProxyEvent::Refreshed {
            renewed,
            links: 1,
            same: true,
            status,
            ..
        }) = refreshed
        else {
            panic!("{refreshed:?}");
        };
        assert_eq!(renewed, !from_start);
        assert_eq!(status, from_start.then_some(403));
        world.links.expired.store(false, Ordering::SeqCst);
        let (bytes, _) = finish(&mut rest, Duration::from_secs(80)).await;
        assert_eq!(bytes, world.film()[CHUNK_BYTES as usize..]);
        assert!(!world.handle.stats().link_dead);
        drive(world.proxy.close()).await;
    }
}

#[tokio::test(start_paused = true)]
async fn an_outage_after_a_refusal_does_not_make_the_link_dead() {
    let mut world = drive(Refresh::new(true, &["/resolve?secret=do-not-log"])).await;
    world.links.expired.store(false, Ordering::SeqCst);
    let end = world.film().len() as u64 - 1;
    let mut reader = drive(world.play()).await;
    world.links.expired.store(true, Ordering::SeqCst);
    let session = world.handle.session.clone();
    session.set_read_ahead(sample(4.0, false));
    let rest = async { while reader.read(end).await.unwrap().is_some() {} };
    tokio::pin!(rest);
    let mut dead_within = async |seconds: u64| {
        for _ in 0..seconds {
            for _ in 0..100 {
                assert!(futures::poll!(&mut rest).is_pending());
                tokio::task::yield_now().await;
            }
            if world.handle.stats().link_dead {
                return true;
            }
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        false
    };
    assert!(!dead_within(2).await);
    assert!(lock(&session.state).refusals.since().is_some());
    world.links.down.store(true, Ordering::SeqCst);
    assert!(!dead_within(120).await, "the host was not even reached");
    world.links.down.store(false, Ordering::SeqCst);
    assert!(dead_within(60).await, "it still refuses the link");
    drive(world.proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn only_another_link_clears_the_refusals_of_this_one() {
    for (path, dead) in [("/resolve?secret=do-not-log", true), ("/good", false)] {
        let mut world = drive(Refresh::new(false, &[path])).await;
        let _reader = drive(world.play()).await;
        let session = world.handle.session.clone();
        session.set_read_ahead(sample(4.0, false));
        {
            let mut state = lock(&session.state);
            let seen = state.refusals.seen();
            state.refusals.add(seen);
        }
        tokio::time::advance(Duration::from_secs(6)).await;
        session.received(0);
        assert!(world.handle.stats().link_dead, "an empty part is no byte");
        drive(session.renew()).await.unwrap();
        assert_eq!(world.handle.stats().link_dead, dead, "{path}");
        drive(world.proxy.close()).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_refusal_from_before_bytes_arrived_no_longer_counts() {
    let mut world = drive(Refresh::new(false, &["/good"])).await;
    let session = world.handle.session.clone();
    let seen = lock(&session.state).refusals.seen();
    session.received(1);
    lock(&session.state).refusals.add(seen);
    assert_eq!(lock(&session.state).refusals.since(), None);
    drive(world.proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn a_refresh_reports_the_status_of_the_last_link_only() {
    for (paths, expected) in [
        (["/refused", "/notice"], None),
        (["/notice", "/refused"], Some(403)),
    ] {
        let mut world = drive(Refresh::new(false, &paths)).await;
        drive(world.play()).await;
        let events = record(&world.proxy);
        drive(world.handle.session.renew()).await.unwrap_err();
        let status = lock(&events).iter().find_map(|event| match event {
            MediaProxyEvent::Refreshed { status, .. } => Some(*status),
            _ => None,
        });
        assert_eq!(status, Some(expected), "{paths:?}");
        drive(world.proxy.close()).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_whole_refresh_ends_within_thirty_seconds() {
    for (paths, expected) in [
        // The addon never answers.
        (&[][..], Err(MediaError::ResolverFailed)),
        (&["/hangs"], Err(MediaError::ResolverFailed)),
        (
            &["/hangs", "/hangs", "/hangs"],
            Err(MediaError::ResolverFailed),
        ),
        // One that hangs leaves time for the next.
        (&["/hangs", "/good"], Ok(())),
        // One failed connection is tried once more.
        (&["/cut-once"], Ok(())),
    ] {
        let mut world = drive(Refresh::new(false, paths)).await;
        drive(world.handle.session.prepare()).await.unwrap();
        let started = Instant::now();
        let renewed = drive(world.handle.session.reresolve(0)).await;
        let took = started.elapsed();
        match expected {
            Ok(()) => assert_eq!(renewed, Ok(()), "{paths:?}"),
            // A candidate that hangs to the end may be named by its own timeout.
            Err(_) => assert!(
                matches!(
                    renewed,
                    Err(MediaError::ResolverFailed | MediaError::Timeout)
                ),
                "{paths:?}: {renewed:?}"
            ),
        }
        assert!(took <= Duration::from_secs(31), "{paths:?}: {took:?}");
        assert!(!world.handle.session.stopped(), "{paths:?}");
        assert!(world.handle.session.resolve_lock.try_lock().is_ok());
        drive(world.proxy.close()).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_link_refused_at_the_start_is_replaced_before_the_source_is_given_up() {
    let mut world = drive(Refresh::new(true, &["/resolve", "/refused", "/good"])).await;
    let bytes = drive(read(&world.handle, 0, world.film().len() as u64 - 1)).await;
    assert_eq!(bytes.as_ref(), Ok(world.film()));
    assert_eq!(world.tried(), ["/refused", "/good"]);
    drive(world.proxy.close()).await;

    // A server without ranges is read straight through, from the link that worked.
    let mut world = drive(Refresh::new(true, &["/whole"])).await;
    let response = drive_real(reqwest::get(&world.handle.url)).await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(drive_real(response.bytes()).await.unwrap(), world.film());
    drive(world.proxy.close()).await;

    // Nothing better turns up: the first refusal is what the player hears about.
    let mut world = drive(Refresh::new(true, &["/refused"])).await;
    assert_eq!(
        drive(world.handle.session.prepare()).await,
        Err(MediaError::Status(403))
    );
    assert_eq!(world.hits.load(Ordering::SeqCst), 1);
    drive(world.proxy.close()).await;
}

/// The source each probe settles on, after trying `tried`.
async fn settles_on(paths: &[&'static str], size: Option<u64>, tried: &[&str], chosen: &str) {
    let mut world = drive(Refresh::new(true, paths)).await;
    world.handle.expect_size(size);
    let mode = drive(world.handle.session.prepare()).await;
    assert!(mode.is_ok(), "{paths:?}: {mode:?}");
    assert_eq!(world.tried(), tried, "{paths:?}");
    let source = lock(&world.handle.session.state).source.clone();
    assert_eq!(source, link(chosen), "{paths:?}");
    drive(world.proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn a_page_in_place_of_the_video_is_passed_over_for_the_next_link() {
    for page in [
        "/page/text/html;charset=utf-8",
        "/page/Text/HTML",
        "/page/text/plain",
        "/page/application/json",
        "/page/application/xhtml+xml",
        "/page/application/xml",
    ] {
        settles_on(&[page, "/good"], None, &[page, "/good"], "/good").await;
        // With nothing else, the first refusal stands: a page never plays.
        let mut world = drive(Refresh::new(true, &[page])).await;
        assert_eq!(
            drive(world.handle.session.prepare()).await,
            Err(MediaError::Status(403)),
            "{page}"
        );
        drive(world.proxy.close()).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_throttled_candidate_does_not_hold_back_the_next_link() {
    let started = Instant::now();
    settles_on(
        &["/throttled", "/good"],
        None,
        &["/throttled", "/good"],
        "/good",
    )
    .await;
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test(start_paused = true)]
async fn a_ranged_film_mislabeled_as_plain_text_still_plays() {
    settles_on(
        &["/text-ranged", "/good"],
        None,
        &["/text-ranged"],
        "/text-ranged",
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_link_with_ranges_wins_over_an_earlier_one_without() {
    settles_on(&["/whole", "/good"], None, &["/whole", "/good"], "/good").await;
    settles_on(
        &["/whole", "/refused"],
        None,
        &["/whole", "/refused"],
        "/whole",
    )
    .await;
    // Also when the last link hangs until the time for a refresh is up.
    settles_on(&["/whole", "/hangs"], None, &["/whole", "/hangs"], "/whole").await;
}

#[tokio::test(start_paused = true)]
async fn a_link_of_the_stated_size_wins_over_an_earlier_one_of_another() {
    let size = Fixture::new().0.bytes.len() as u64;
    let paths = ["/wrong-size", "/whole", "/good"];
    settles_on(&paths, Some(size), &paths, "/good").await;
    // Without a stated size, or when no link has it, the first with ranges plays.
    settles_on(&["/good", "/refused"], None, &["/good"], "/good").await;
    settles_on(&["/good", "/refused"], Some(0), &["/good"], "/good").await;
    let none = ["/whole", "/good", "/wrong-size"];
    settles_on(&none, Some(1), &none, "/good").await;
}
