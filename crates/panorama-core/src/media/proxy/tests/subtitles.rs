use super::*;
use crate::subtitle_sync::embedded::tests::matroska::Film;

/// What was asked of the source, once nothing read before is still being fetched.
async fn settled(fixture: &Fixture, handle: &SessionHandle) -> Vec<String> {
    loop {
        let before = fixture.ranges();
        drive(tokio::time::sleep(Duration::from_secs(1))).await;
        if lock(&handle.session.state).active == 0 && fixture.ranges() == before {
            return before;
        }
    }
}

/// A 40 MB film whose index is at the end, opened at its start as the player does.
async fn opened(transfer: HttpTransfer) -> (Fixture, tempfile::TempDir, MediaProxy, SessionHandle) {
    opened_with(ProxyOptions::default().with_transfer(transfer)).await
}

async fn opened_with(
    mut options: ProxyOptions,
) -> (Fixture, tempfile::TempDir, MediaProxy, SessionHandle) {
    let mut film = Film::new(&[(2, 1_000, Some(400)), (2, 9_000, Some(400))]);
    film.picture = 40 * 1_048_576;
    let fixture = Fixture::of(film.write());
    let dir = tempfile::tempdir().unwrap();
    options.cache.directory = dir.path().to_owned();
    options.cache.reserve_free_bytes = 0;
    let mut proxy = MediaProxy::with_fetch(options, Arc::new(fixture.clone()), None)
        .await
        .unwrap();
    let handle = proxy.create_session(Fixture::source()).await.unwrap();
    (fixture, dir, proxy, handle)
}

#[tokio::test(start_paused = true)]
async fn the_index_of_the_films_own_subtitles_is_downloaded_once_beside_what_plays() {
    let (fixture, _dir, mut proxy, handle) = drive(opened(HttpTransfer::Chunked)).await;
    let size = fixture.0.bytes.len() as u64;
    let own = || drive(handle.own_subtitles());
    assert_eq!(own().await, Err(Unreadable::NotHeld), "nothing opened yet");
    assert!(fixture.ranges().is_empty());

    drive(handle.session.prepare()).await.unwrap();
    // Reads only a little ahead, so the end of this small film stays out of reach.
    handle.set_background(true);
    let mut player = handle.session.add_reader(0).unwrap();
    drive(player.read(size - 1)).await.unwrap();
    let before = settled(&fixture, &handle).await;
    assert!(before.len() < 15, "most of the film was never here");

    let tracks = own().await.unwrap();
    assert_eq!(tracks[0].cues.cues().len(), 2);
    let after = settled(&fixture, &handle).await;
    let index: Vec<_> = after[before.len()..].to_vec();
    assert!((1..=2).contains(&index.len()), "{index:?}");
    let tail = size - 2 * CHUNK_BYTES;
    for range in &index {
        let start = range["bytes=".len()..].split('-').next().unwrap();
        assert!(start.parse::<u64>().unwrap() >= tail, "{index:?}");
    }
    // The player carries on where it was, and asking again costs nothing.
    drive(player.read(size - 1)).await.unwrap();
    assert!(lock(&handle.session.state).readers[&player.id].foreground);
    own().await.unwrap();
    assert_eq!(settled(&fixture, &handle).await, after);
    drop(player);
    drive(proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn an_index_that_is_too_much_is_left_alone() {
    let (fixture, _dir, mut proxy, handle) = drive(opened(HttpTransfer::Chunked)).await;
    drive(read(&handle, 0, 65_535)).await.unwrap();
    let before = settled(&fixture, &handle).await;
    let size = fixture.0.bytes.len() as u64;
    let left = AtomicUsize::new(1);
    let two = size - CHUNK_BYTES - 1..size;
    assert_eq!(drive(handle.session.index(two, &left)).await, None);
    assert_eq!(settled(&fixture, &handle).await, before);
    drive(proxy.close()).await;
}

/// Opens the film with a player reading its start, and nothing more on its way.
async fn playing(
    transfer: HttpTransfer,
) -> (
    Fixture,
    tempfile::TempDir,
    MediaProxy,
    SessionHandle,
    super::super::scheduler::ReadGuard,
) {
    let (fixture, dir, proxy, handle) = drive(opened(transfer)).await;
    drive(handle.session.prepare()).await.unwrap();
    // Reads only a little ahead, so the end of this small film stays out of reach.
    handle.set_background(true);
    let mut player = handle.session.add_reader(0).unwrap();
    drive(player.read(CHUNK_BYTES)).await.unwrap();
    settled(&fixture, &handle).await;
    (fixture, dir, proxy, handle, player)
}

/// Waits until this many responses are open.
async fn open(fixture: &Fixture, count: usize) {
    drive(async {
        while fixture.0.open.load(Ordering::SeqCst) != count {
            tokio::task::yield_now().await;
        }
    })
    .await;
}

/// Whether anything of the film's end, where the index is, was asked for.
fn asked_for_the_end(fixture: &Fixture) -> bool {
    let tail = fixture.0.bytes.len() as u64 - 2 * CHUNK_BYTES;
    fixture.ranges().iter().any(|range| {
        let start = range["bytes=".len()..].split('-').next().unwrap();
        start.parse::<u64>().unwrap() >= tail
    })
}

#[tokio::test(start_paused = true)]
async fn the_adaptive_transfer_reads_the_index_without_taking_it_for_a_seek() {
    let (fixture, _dir, mut proxy, handle, mut player) = playing(HttpTransfer::Adaptive).await;
    assert!(!asked_for_the_end(&fixture));
    let tracks = drive(handle.own_subtitles()).await.unwrap();
    assert_eq!(tracks[0].cues.cues().len(), 2);
    assert!(asked_for_the_end(&fixture));
    {
        let state = lock(&handle.session.state);
        assert_eq!(state.readers.len(), 1);
        assert!(state.readers[&player.id].foreground);
    }
    drive(player.read(CHUNK_BYTES)).await.unwrap();
    drop(player);
    drive(proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn an_index_that_fails_leaves_playback_alone() {
    for transfer in [HttpTransfer::Chunked, HttpTransfer::Adaptive] {
        let (fixture, _dir, mut proxy, handle, mut player) = playing(transfer).await;
        // Not even a played session, which would wait an outage out, and never one that fails.
        lock(&fixture.0.faults).failed = true;
        assert_eq!(
            drive(handle.own_subtitles()).await,
            Err(Unreadable::NotHeld)
        );
        assert!(asked_for_the_end(&fixture));
        let stats = handle.stats();
        assert_eq!(stats.error, None);
        assert!(!stats.reconnecting);
        assert!(!handle.session.stopped());
        lock(&fixture.0.faults).failed = false;
        drive(player.read(CHUNK_BYTES)).await.unwrap();
        assert!(drive(handle.own_subtitles()).await.is_ok(), "asked again");
        drop(player);
        drive(proxy.close()).await;
    }
}

#[tokio::test(start_paused = true)]
async fn the_index_waits_until_playback_has_enough_buffered() {
    for transfer in [HttpTransfer::Chunked, HttpTransfer::Adaptive] {
        let (fixture, _dir, mut proxy, handle, player) = playing(transfer).await;
        handle.set_read_ahead(sample(0.5, true));
        let asking = tokio::spawn(handle.own_subtitles());
        drive(tokio::time::sleep(Duration::from_secs(3))).await;
        assert!(!asked_for_the_end(&fixture), "while the player waits");
        handle.set_read_ahead(sample(60.0, false));
        assert!(drive(asking).await.unwrap().is_ok());
        drop(player);
        drive(proxy.close()).await;
    }
}

#[tokio::test(start_paused = true)]
async fn the_index_waits_for_the_only_connection_a_session_may_use() {
    let options = ProxyOptions {
        connections: 1,
        ..ProxyOptions::default()
    };
    let (fixture, _dir, mut proxy, handle) = drive(opened_with(options)).await;
    drive(read(&handle, 0, 65_535)).await.unwrap();
    settled(&fixture, &handle).await;
    assert!(!asked_for_the_end(&fixture));
    // As while playback downloads.
    lock(&handle.session.state).active = 1;
    let asking = tokio::spawn(handle.own_subtitles());
    drive(tokio::time::sleep(Duration::from_secs(3))).await;
    assert!(!asked_for_the_end(&fixture));
    lock(&handle.session.state).active = 0;
    assert!(drive(asking).await.unwrap().is_ok());
    drive(proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn an_index_under_way_makes_room_when_playback_runs_low() {
    let (fixture, _dir, mut proxy, handle, player) = playing(HttpTransfer::Chunked).await;
    let idle = fixture.0.open.load(Ordering::SeqCst);
    lock(&fixture.0.faults).pending_all = true;
    let asking = tokio::spawn(handle.own_subtitles());
    open(&fixture, idle + 1).await;
    // Set first, so whatever playback now asks for is answered.
    lock(&fixture.0.faults).pending_all = false;
    let session = &handle.session;
    session.strained.send_replace(true);
    open(&fixture, idle).await;
    session.strained.send_replace(false);
    assert!(drive(asking).await.unwrap().is_ok(), "carries on after");
    drop(player);
    drive(proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn playback_counts_the_index_against_the_connections_a_session_may_use() {
    const FURTHER: u64 = 10;
    let (fixture, _dir, mut proxy, handle, player) = playing(HttpTransfer::Chunked).await;
    let session = &handle.session;
    lock(&session.state).connections = 1;
    let idle = fixture.0.open.load(Ordering::SeqCst);
    lock(&fixture.0.faults).pending_all = true;
    let asking = tokio::spawn(handle.own_subtitles());
    open(&fixture, idle + 1).await;
    {
        let state = lock(&session.state);
        assert_eq!((state.active, state.beside), (0, 1), "none of the rate");
    }
    // Ahead of where the player reads, so nothing waits on it.
    session.chunk(FURTHER, None);
    drive(tokio::time::sleep(Duration::from_secs(3))).await;
    let start = format!("bytes={}-", FURTHER * CHUNK_BYTES);
    let asked = || {
        fixture
            .ranges()
            .iter()
            .any(|range| range.starts_with(&start))
    };
    assert!(!asked(), "that would be a second connection");
    lock(&fixture.0.faults).pending_all = false;
    session.strained.send_replace(true);
    drive(async {
        while !asked() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert_eq!(lock(&session.state).beside, 0);
    session.strained.send_replace(false);
    assert!(drive(asking).await.unwrap().is_ok());
    assert_eq!(lock(&session.state).beside, 0);
    drop(player);
    drive(proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn giving_up_on_the_index_lets_go_of_the_download() {
    let (fixture, _dir, mut proxy, handle) = drive(opened(HttpTransfer::Chunked)).await;
    drive(read(&handle, 0, 65_535)).await.unwrap();
    settled(&fixture, &handle).await;
    lock(&fixture.0.faults).pending_all = true;
    let started = tokio::time::Instant::now();
    let idle = fixture.0.open.load(Ordering::SeqCst);
    let asking = tokio::spawn(handle.own_subtitles());
    open(&fixture, idle + 1).await;
    asking.abort();
    open(&fixture, idle).await;
    // Its thread lets go of the response first, and then of its place.
    until(|| lock(&handle.session.state).beside == 0).await;
    assert!(started.elapsed() < INDEX_WAIT, "not by running out of time");
    drive(proxy.close()).await;
}

const SRT: &[u8] = b"1\n00:00:01,000 --> 00:00:02,000\nHi\n";

async fn status(url: &str) -> u16 {
    drive(reqwest::get(url)).await.unwrap().status().as_u16()
}

#[tokio::test(start_paused = true)]
async fn a_subtitle_is_served_only_at_its_own_address_and_only_while_it_is_needed() {
    let (fixture, _dir, mut proxy, handle) = drive(opened(HttpTransfer::Chunked)).await;
    let (token, url) = handle.register_subtitle(SRT.into()).unwrap();
    const VTT: &[u8] = b"\xef\xbb\xbfWEBVTT\n";
    let (_, vtt) = handle.register_subtitle(VTT.into()).unwrap();
    assert_ne!(url, vtt);
    for (url, bytes, kind) in [
        (&url, SRT, "text/plain; charset=utf-8"),
        (&vtt, VTT, "text/vtt"),
    ] {
        let answer = drive(reqwest::get(url.as_str())).await.unwrap();
        assert_eq!(answer.status(), 200);
        assert_eq!(answer.headers()["content-type"], kind);
        let length = bytes.len().to_string();
        assert_eq!(answer.headers()["content-length"], length.as_str());
        assert_eq!(drive(answer.bytes()).await.unwrap(), bytes);
    }
    let client = reqwest::Client::new();
    let head = drive(client.head(&url).send()).await.unwrap();
    assert_eq!(head.status(), 200);
    let length = SRT.len().to_string();
    assert_eq!(head.headers()["content-length"], length.as_str());
    let elsewhere = drive(client.get(&url).header("host", "evil.test").send()).await;
    assert_eq!(elsewhere.unwrap().status(), 404);
    assert_eq!(drive(client.post(&url).send()).await.unwrap().status(), 404);
    assert_eq!(status(&format!("{url}?a=1")).await, 404);
    assert_eq!(status(&url.replace("/subtitle/", "/media/")).await, 404);
    assert_eq!(
        status(&handle.url.replace("/media/", "/subtitle/")).await,
        404
    );
    assert!(
        fixture.ranges().is_empty(),
        "the film's source is left alone"
    );

    handle.remove_subtitle(&token);
    assert_eq!(status(&url).await, 404);
    assert_eq!(status(&vtt).await, 200);
    drive(handle.close()).await;
    assert_eq!(status(&vtt).await, 404);
    assert!(handle.register_subtitle(SRT.into()).is_err(), "closed");
    drive(proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn subtitles_go_with_the_film_they_came_for_and_take_only_so_much_memory() {
    let (_fixture, _dir, mut proxy, handle) = drive(opened(HttpTransfer::Chunked)).await;
    let (_, url) = handle.register_subtitle(SRT.into()).unwrap();
    let next = drive(proxy.create_session(Fixture::source()))
        .await
        .unwrap();
    assert_eq!(status(&url).await, 404);
    let large: Arc<[u8]> = vec![b'a'; MAX_SUBTITLE].into();
    for _ in 0..MAX_SUBTITLES / MAX_SUBTITLE {
        next.register_subtitle(large.clone()).unwrap();
    }
    assert!(next.register_subtitle(SRT.into()).is_err());
    drive(proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn a_film_is_known_again_by_its_size_and_opening() {
    let (fixture, _dir, mut proxy, handle) = drive(opened(HttpTransfer::Chunked)).await;
    assert_eq!(drive(handle.identity()).await, None, "nothing opened yet");
    assert!(fixture.ranges().is_empty());
    drive(read(&handle, 0, 65_535)).await.unwrap();
    let before = settled(&fixture, &handle).await;
    let known = drive(handle.identity()).await;
    assert!(known.is_some());
    assert_eq!(fixture.ranges(), before, "asks nothing of the source");

    let again = drive(proxy.create_session(Fixture::source()))
        .await
        .unwrap();
    drive(read(&again, 0, 65_535)).await.unwrap();
    settled(&fixture, &again).await;
    assert_eq!(drive(again.identity()).await, known);
    drive(proxy.close()).await;

    let fixture = Fixture::sized(9 * 1_048_576);
    let (_dir, mut proxy, other) = drive(setup(&fixture, false)).await;
    drive(read(&other, 0, 65_535)).await.unwrap();
    assert_ne!(drive(other.identity()).await, known);
    drive(proxy.close()).await;
}
