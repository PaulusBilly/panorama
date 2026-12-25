use super::super::*;
use super::fixture::Swarm;
use http_body_util::BodyExt;
use std::{
    io::SeekFrom,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncWriteExt, ReadBuf};

struct PendingRead(tokio::io::DuplexStream);

impl AsyncRead for PendingRead {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl AsyncSeek for PendingRead {
    fn start_seek(self: Pin<&mut Self>, _: SeekFrom) -> std::io::Result<()> {
        Ok(())
    }

    fn poll_complete(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<u64>> {
        Poll::Ready(Ok(0))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pending_seek_with_a_live_peer_outlasts_the_no_peers_window() {
    let swarm = Swarm::new().await;
    let (source, _) = swarm.video("pending.mp4", 20 * 1024 * 1024).await;
    let engine = swarm.engine(swarm.dir.path().join("cache"), 32 * 1024 * 1024);
    let stream = engine.open(source, CancellationToken::new()).await.unwrap();
    let entry = stream.playback.entry.clone();
    let mut reader = entry.reader(stream.playback.index).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while stream.stats().peers_live == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let (pending, mut writer) = tokio::io::duplex(100);
    reader.inner = Box::pin(PendingRead(pending));
    let playback = stream.playback.clone();
    tokio::task::spawn_blocking(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async move {
                let window = Duration::from_secs(5);
                let mut body = super::super::server::body(reader, 0, 100, playback.clone());
                tokio::time::pause();
                let frame = body.frame();
                tokio::pin!(frame);
                assert!(futures::poll!(&mut frame).is_pending());
                tokio::time::advance(window + Duration::from_millis(1)).await;
                assert!(
                    futures::poll!(&mut frame).is_pending(),
                    "healthy seek failed at the read deadline"
                );
                assert_eq!(playback.entry.snapshot().error, None);
                writer.write_all(&[17; 100]).await.unwrap();
                assert_eq!(
                    frame.await.unwrap().unwrap().into_data().unwrap(),
                    &[17; 100][..]
                );
                assert!(body.frame().await.is_none());
            });
    })
    .await
    .unwrap();
    engine.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_range_body_aborts_the_http_connection() {
    let swarm = Swarm::new().await;
    let (source, _) = swarm.video("abort.mp4", 64 * 1024).await;
    let engine = swarm.engine(swarm.dir.path().join("cache"), 1024 * 1024);
    let stream = engine.open(source, CancellationToken::new()).await.unwrap();
    for prefix in [0, 10] {
        let mut reader = stream
            .playback
            .entry
            .reader(stream.playback.index)
            .await
            .unwrap();
        let (pending, mut writer) = tokio::io::duplex(100);
        reader.inner = Box::pin(PendingRead(pending));
        let body = super::super::server::body(reader, 0, 100, stream.playback.clone());
        let response = http::Response::builder()
            .status(206)
            .header("Content-Length", "100")
            .body(body)
            .unwrap();
        let response = std::sync::Mutex::new(Some(response));
        let (mut client, server) = tokio::io::duplex(4096);
        let connection = tokio::spawn(async move {
            hyper::server::conn::http1::Builder::new()
                .serve_connection(
                    hyper_util::rt::TokioIo::new(server),
                    hyper::service::service_fn(move |_| {
                        std::future::ready(Ok::<_, std::convert::Infallible>(
                            lock(&response).take().unwrap(),
                        ))
                    }),
                )
                .await
        });
        client
            .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .await
            .unwrap();
        let mut headers = Vec::new();
        tokio::time::timeout(Duration::from_secs(2), async {
            while !headers.ends_with(b"\r\n\r\n") {
                headers.push(client.read_u8().await.unwrap());
            }
        })
        .await
        .unwrap();
        assert!(headers.starts_with(b"HTTP/1.1 206"));
        writer.write_all(&vec![17; prefix]).await.unwrap();
        let mut received = vec![0; prefix];
        client.read_exact(&mut received).await.unwrap();
        drop(writer);
        client.read_to_end(&mut received).await.unwrap();
        assert_eq!(received, vec![17; prefix]);
        let error = tokio::time::timeout(Duration::from_secs(2), connection)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(error.is_user(), "body failure was not propagated: {error}");
    }
    engine.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_peers_prevent_stalls_and_pauses_reset_the_window() {
    let swarm = Swarm::new().await;
    let (source, _) = swarm.video("clock.mp4", 20 * 1024 * 1024).await;
    let engine = swarm.engine(swarm.dir.path().join("cache"), 32 * 1024 * 1024);
    let stream = engine.open(source, CancellationToken::new()).await.unwrap();
    let entry = stream.playback.entry.clone();
    let reader = entry.reader(stream.playback.index).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while stream.stats().peers_live == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let live = entry.torrent.live().unwrap();
    let second = entry.reader(stream.playback.index).await.unwrap();
    entry.monitor(Duration::from_secs(5)).await;
    assert!(std::sync::Arc::ptr_eq(
        &live,
        &entry.torrent.live().unwrap()
    ));
    drop(second);
    let window = Duration::from_secs(1);
    lock(&entry.activity).last_progress = tokio::time::Instant::now() - window * 2;
    entry.monitor(window).await;
    assert_eq!(entry.snapshot().error, None);
    let session = entry.session.upgrade().unwrap();
    let guard = entry.control.lock().await;
    session.pause(&entry.torrent).await.unwrap();
    lock(&entry.activity).last_progress = tokio::time::Instant::now() - window * 2;
    assert_eq!(entry.snapshot().error, None);
    assert!(lock(&entry.activity).last_progress.elapsed() < window);
    drop(guard);
    drop(reader);
    engine.shutdown().await.unwrap();
}

/// Fails every read.
struct Broken;

impl AsyncRead for Broken {
    fn poll_read(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        _: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Poll::Ready(Err(std::io::Error::other("lost")))
    }
}

impl AsyncSeek for Broken {
    fn start_seek(self: Pin<&mut Self>, _: SeekFrom) -> std::io::Result<()> {
        Ok(())
    }

    fn poll_complete(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<u64>> {
        Poll::Ready(Ok(0))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_read_goes_on_from_the_same_byte_with_a_new_reader() {
    let swarm = Swarm::new().await;
    let (source, data) = swarm.video("broken.mp4", 1024 * 1024).await;
    let engine = swarm.engine(swarm.dir.path().join("cache"), 32 * 1024 * 1024);
    let stream = engine.open(source, CancellationToken::new()).await.unwrap();
    let mut reader = stream.playback.reader_at(1000).await.unwrap();
    reader.inner = Box::pin(Broken);
    let body = super::super::server::body(reader, 1000, 500_000, stream.playback.clone());
    let bytes = tokio::time::timeout(Duration::from_secs(20), body.collect())
        .await
        .unwrap()
        .unwrap()
        .to_bytes();
    assert_eq!(bytes, data[1000..501_000]);
    assert_eq!(stream.stats().error, None);
    engine.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_engine_failure_is_forgotten_when_the_torrent_is_opened_again() {
    let swarm = Swarm::new().await;
    let (source, data) = swarm.video("engine.mp4", 256 * 1024).await;
    let engine = swarm.engine(swarm.dir.path().join("cache"), 32 * 1024 * 1024);
    let first = engine
        .open(source.clone(), CancellationToken::new())
        .await
        .unwrap();
    first.playback.entry.fail(TorrentError::Engine);
    assert_eq!(first.stats().error, Some(TorrentError::Engine));
    // Another lease still open keeps it: that player is being told.
    first.playback.entry.retry().await.unwrap();
    assert_eq!(first.stats().error, Some(TorrentError::Engine));
    first.close().await.unwrap();
    let again = engine.open(source, CancellationToken::new()).await.unwrap();
    assert_eq!(again.stats().error, None);
    assert_eq!(super::fixture::get(&again.url, None, None).await.2, data);
    engine.shutdown().await.unwrap();
}

/// Peers that all leave once the film plays are waited for, past the time a stream that never
/// played gets, and playback goes on when one is back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_film_that_plays_waits_for_its_peers_to_come_back() {
    let swarm = Swarm::new().await;
    let (source, data) = swarm.video("dropped.mp4", 64 * 1024 * 1024).await;
    let engine = TorrentEngine::offline(
        TorrentOptions {
            cache_dir: swarm.dir.path().join("cache"),
            no_peers_timeout: Duration::from_secs(2),
            metadata_timeout: Duration::from_secs(20),
            ..Default::default()
        },
        vec![swarm.peer],
    );
    let stream = engine.open(source, CancellationToken::new()).await.unwrap();
    stream.played();
    let seeding = swarm
        .seeder
        .with_torrents(|torrents| torrents.next().unwrap().1.clone());
    swarm.seeder.pause(&seeding).await.unwrap();
    let range = "bytes=67108764-67108863";
    let mut client = super::fixture::connect(&stream.url, Some(range), None).await;
    let entry = stream.playback.entry.clone();
    tokio::time::timeout(Duration::from_secs(10), async {
        while lock(&entry.activity).peerless_since.is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the read waits without a peer");
    assert!(!lock(&entry.waits).is_empty());
    assert_ne!(stream.stats().state, TorrentState::Reconnecting);
    age_waits(&entry);
    assert_eq!(stream.stats().state, TorrentState::Reconnecting);
    assert_eq!(stream.stats().error, None);
    swarm.seeder.unpause(&seeding).await.unwrap();
    let mut answer = Vec::new();
    tokio::time::timeout(Duration::from_secs(30), client.read_to_end(&mut answer))
        .await
        .unwrap()
        .unwrap();
    assert!(answer.ends_with(&data[data.len() - 100..]));
    assert_eq!(stream.stats().error, None);
    assert_ne!(stream.stats().state, TorrentState::Reconnecting);
    // The next to open it hasn't played it yet.
    stream.close().await.unwrap();
    assert!(!lock(&stream.playback.entry.activity).played);
    engine.shutdown().await.unwrap();
}

/// Makes every read under way as old as one that has waited too long.
fn age_waits(entry: &super::super::stream::Entry) {
    for since in lock(&entry.waits).values_mut() {
        *since -= super::super::stream::RECONNECT_AFTER;
    }
}

/// Peers that stay connected but send nothing stall a read as surely as none at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_choking_peers_leave_waiting_shows_as_reconnecting_until_it_completes() {
    let swarm = Swarm::new().await;
    let (source, _) = swarm.video("choked.mp4", 64 * 1024 * 1024).await;
    let engine = swarm.engine(swarm.dir.path().join("cache"), 32 * 1024 * 1024);
    let stream = engine.open(source, CancellationToken::new()).await.unwrap();
    let entry = stream.playback.entry.clone();
    let mut reader = entry.reader(stream.playback.index).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while stream.stats().peers_live == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let (pending, mut writer) = tokio::io::duplex(100);
    reader.inner = Box::pin(PendingRead(pending));
    let mut body = super::super::server::body(reader, 0, 200, stream.playback.clone());
    {
        let frame = body.frame();
        tokio::pin!(frame);
        assert!(futures::poll!(&mut frame).is_pending());
        age_waits(&entry);
        assert_ne!(
            stream.stats().state,
            TorrentState::Reconnecting,
            "before the first frame another source can be tried"
        );
        stream.played();
        let stats = stream.stats();
        assert_eq!(stats.state, TorrentState::Reconnecting);
        assert!(stats.peers_live > 0);
        assert_eq!(stats.error, None);
        writer.write_all(&[17; 100]).await.unwrap();
        frame.await.unwrap().unwrap();
    }
    assert_ne!(stream.stats().state, TorrentState::Reconnecting);
    // The next read starts its own wait, which ends with the request.
    assert!(futures::poll!(std::pin::pin!(body.frame())).is_pending());
    assert_ne!(stream.stats().state, TorrentState::Reconnecting);
    age_waits(&entry);
    assert_eq!(stream.stats().state, TorrentState::Reconnecting);
    drop(body);
    assert!(lock(&entry.waits).is_empty());
    assert_ne!(stream.stats().state, TorrentState::Reconnecting);
    engine.shutdown().await.unwrap();
}

/// What is already on the disk plays on without a single peer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn losing_every_peer_is_no_trouble_while_verified_pieces_still_play() {
    let swarm = Swarm::new().await;
    let (source, data) = swarm.video("held.mp4", 64 * 1024 * 1024).await;
    let engine = swarm.engine(swarm.dir.path().join("cache"), 128 * 1024 * 1024);
    let stream = engine.open(source, CancellationToken::new()).await.unwrap();
    let range = Some("bytes=0-65535");
    let held = super::fixture::get(&stream.url, range, None).await.2;
    assert_eq!(held, data[..65536]);
    stream.played();
    let seeding = swarm
        .seeder
        .with_torrents(|torrents| torrents.next().unwrap().1.clone());
    swarm.seeder.pause(&seeding).await.unwrap();
    let entry = stream.playback.entry.clone();
    // An open request the player isn't reading from, as while it has enough buffered.
    let _reader = entry.reader(stream.playback.index).await.unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        while lock(&entry.activity).peerless_since.is_none() {
            assert_ne!(stream.stats().state, TorrentState::Reconnecting);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the peers are gone for good");
    assert_eq!(stream.stats().peers_live, 0);
    for _ in 0..3 {
        let again = super::fixture::get(&stream.url, range, None).await.2;
        assert_eq!(again, held);
        let stats = stream.stats();
        assert_ne!(stats.state, TorrentState::Reconnecting);
        assert_eq!(stats.error, None);
    }
    engine.shutdown().await.unwrap();
}
