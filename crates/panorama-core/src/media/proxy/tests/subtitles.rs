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
    let mut film = Film::new(&[(2, 1_000, Some(400)), (2, 9_000, Some(400))]);
    film.picture = 40 * 1_048_576;
    let fixture = Fixture::of(film.write());
    let dir = tempfile::tempdir().unwrap();
    let mut options = ProxyOptions::default().with_transfer(transfer);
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
async fn an_index_that_is_too_much_or_would_move_the_player_is_left_alone() {
    let (fixture, _dir, mut proxy, handle) = drive(opened(HttpTransfer::Chunked)).await;
    drive(read(&handle, 0, 65_535)).await.unwrap();
    let before = settled(&fixture, &handle).await;
    let size = fixture.0.bytes.len() as u64;
    let left = AtomicUsize::new(1);
    let two = size - CHUNK_BYTES - 1..size;
    assert_eq!(drive(handle.session.index(two, &left)).await, None);
    assert_eq!(settled(&fixture, &handle).await, before);
    drive(proxy.close()).await;

    let (_fixture, _dir, mut proxy, handle) = drive(opened(HttpTransfer::Adaptive)).await;
    drive(read(&handle, 0, 65_535)).await.unwrap();
    assert_eq!(
        drive(handle.own_subtitles()).await,
        Err(Unreadable::NotHeld)
    );
    drive(proxy.close()).await;
}

#[tokio::test(start_paused = true)]
async fn giving_up_on_the_index_lets_go_of_the_download() {
    let (fixture, _dir, mut proxy, handle) = drive(opened(HttpTransfer::Chunked)).await;
    drive(read(&handle, 0, 65_535)).await.unwrap();
    settled(&fixture, &handle).await;
    lock(&fixture.0.faults).pending_all = true;
    let started = tokio::time::Instant::now();
    let readers = |count| {
        let session = handle.session.clone();
        drive(async move {
            while lock(&session.state).readers.len() != count {
                tokio::task::yield_now().await;
            }
        })
    };
    let asking = tokio::spawn(handle.own_subtitles());
    readers(1).await;
    asking.abort();
    readers(0).await;
    assert!(started.elapsed() < INDEX_WAIT, "not by running out of time");
    drive(proxy.close()).await;
}
