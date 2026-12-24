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

#[tokio::test(start_paused = true)]
async fn the_films_own_subtitles_are_read_without_asking_the_source_for_anything() {
    let mut film = Film::new(&[(2, 1_000, Some(400)), (2, 9_000, Some(400))]);
    film.picture = 40 * 1_048_576;
    let fixture = Fixture::of(film.write());
    let size = fixture.0.bytes.len() as u64;
    let (_dir, mut proxy, handle) = drive(setup(&fixture, false)).await;
    let own = || drive(handle.own_subtitles());
    assert_eq!(own().await, Err(Unreadable::NotHeld), "nothing opened yet");
    assert!(fixture.ranges().is_empty());

    drive(read(&handle, 0, 65_535)).await.unwrap();
    let before = settled(&fixture, &handle).await;
    assert_eq!(own().await, Err(Unreadable::NotHeld), "no index yet");
    assert_eq!(settled(&fixture, &handle).await, before);

    // The player reads the index at the end when it opens the film.
    drive(read(&handle, size - 1_000, size - 1)).await.unwrap();
    let before = settled(&fixture, &handle).await;
    let tracks = own().await.unwrap();
    assert_eq!(tracks[0].cues.cues().len(), 2);
    assert_eq!(settled(&fixture, &handle).await, before);
    assert!(before.len() < 15, "most of the film was never here");
    drive(proxy.close()).await;
}
