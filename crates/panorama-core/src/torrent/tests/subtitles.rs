use super::super::*;
use super::fixture::{Swarm, get};
use crate::subtitle_sync::embedded::{Unreadable, tests::matroska::Film};
use std::sync::atomic::Ordering;
use tokio::time::timeout;

/// A film whose index is behind 4 MB of picture.
fn film() -> Vec<u8> {
    let mut film = Film::new(&[(2, 1_000, Some(400)), (2, 9_000, Some(400))]);
    film.picture = 4 * 1024 * 1024;
    film.write()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_films_own_subtitles_are_read_beside_what_plays_when_it_can_spare_them() {
    let swarm = Swarm::new().await;
    let data = film();
    let source = swarm.file("film.mkv", &data).await;
    let engine = swarm.engine(swarm.dir.path().join("cache"), 32 * 1024 * 1024);
    let stream = engine.open(source, CancellationToken::new()).await.unwrap();
    assert_eq!(stream.identity(), stream.identity());

    stream.set_strained(true);
    let asking = tokio::spawn(stream.own_subtitles());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!asking.is_finished(), "playback comes first");
    let entry = stream.playback.entry.clone();
    assert_eq!(entry.readers.load(Ordering::Acquire), 0);
    stream.set_strained(false);
    let tracks = timeout(Duration::from_secs(20), asking).await.unwrap();
    assert_eq!(tracks.unwrap().unwrap()[0].cues.cues().len(), 2);

    assert_eq!(stream.stats().error, None);
    let (status, _, bytes) = get(&stream.url, Some("bytes=0-99"), None).await;
    assert_eq!((status, bytes), (206, data[..100].to_vec()));

    // Given up on, or closed: neither leaves anything reading.
    stream.set_strained(true);
    let asking = tokio::spawn(stream.own_subtitles());
    asking.abort();
    assert!(asking.await.is_err());
    let asking = tokio::spawn(stream.own_subtitles());
    tokio::time::sleep(Duration::from_millis(50)).await;
    stream.close().await.unwrap();
    let closed = timeout(Duration::from_secs(5), asking).await.unwrap();
    assert_eq!(closed.unwrap(), Err(Unreadable::NotHeld));
    assert_eq!(entry.readers.load(Ordering::Acquire), 0);
    drop(entry);
    engine.shutdown().await.unwrap();
    swarm.seeder.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_film_without_an_index_leaves_the_stream_playing() {
    let swarm = Swarm::new().await;
    let (source, data) = swarm.video("plain.mp4", 512 * 1024).await;
    let engine = swarm.engine(swarm.dir.path().join("cache"), 8 * 1024 * 1024);
    let stream = engine.open(source, CancellationToken::new()).await.unwrap();
    let own = timeout(Duration::from_secs(20), stream.own_subtitles()).await;
    assert_eq!(own.unwrap(), Err(Unreadable::Format));
    assert_eq!(stream.stats().error, None);
    assert_eq!(get(&stream.url, None, None).await.2, data);
    engine.shutdown().await.unwrap();
    swarm.seeder.stop().await;
}
