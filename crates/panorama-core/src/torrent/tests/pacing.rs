//! What a torrent does to a game on the same connection, with and without a download limit.
#[path = "../../../tests/support/link.rs"]
mod link;

use super::{super::*, fixture::*};
use link::Link;
use std::{
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio::{io::AsyncReadExt, net::UdpSocket};

/// A small packet 60 times a second and its 200-byte answer, in milliseconds.
async fn game(link: &Arc<Link>, trips: Arc<Mutex<Vec<f64>>>) {
    let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = link.udp(server.local_addr().unwrap(), false).await;
    tokio::spawn(async move {
        let mut buffer = [0; 256];
        while let Ok((_, from)) = server.recv_from(&mut buffer).await {
            let _ = server.send_to(&buffer[..200], from).await;
        }
    });
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    socket.connect(address).await.unwrap();
    let began = Instant::now();
    let answers = socket.clone();
    tokio::spawn(async move {
        let mut buffer = [0; 256];
        while answers.recv(&mut buffer).await.is_ok() {
            let sent = u64::from_le_bytes(buffer[..8].try_into().unwrap());
            let took = began.elapsed().as_micros() as u64 - sent;
            trips.lock().unwrap().push(took as f64 / 1000.0);
        }
    });
    tokio::spawn(async move {
        let mut ticks = tokio::time::interval(Duration::from_micros(16_667));
        loop {
            ticks.tick().await;
            let mut packet = [0; 100];
            packet[..8].copy_from_slice(&(began.elapsed().as_micros() as u64).to_le_bytes());
            let _ = socket.send(&packet).await;
        }
    });
}

/// One real seeder through a simulated 25 Mbps, 40 ms connection with a 100 ms queue. Run with
/// `--ignored --nocapture`; the table is in `NETWORK_SCHEDULING.md`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, not a check"]
async fn torrent_downloads_beside_a_game() {
    println!("| download | Mbps | game p50 ms | p95 | max | answers | seek to first byte ms |");
    println!("|---|---|---|---|---|---|---|");
    for round in 0..3 {
        let modes = [
            ("uncapped", None, false),
            ("limited to 12 Mbps", Some(1_500_000), false),
            ("limited, lifted by the seek", Some(1_500_000), true),
        ];
        for (name, limit, lift) in modes.into_iter().cycle().skip(round).take(3) {
            let mut swarm = Swarm::new().await;
            let link = Link::new(25.0, Duration::from_millis(20), Duration::from_millis(100));
            swarm.peer = link.tcp(swarm.peer).await;
            let (source, data) = swarm.video("film.mkv", 160 * 1024 * 1024).await;
            let dir = tempfile::tempdir().unwrap();
            let engine = swarm.engine(dir.path().to_path_buf(), 1 << 30);
            let stream = engine.open(source, CancellationToken::new()).await.unwrap();
            let mut reader = connect(&stream.url, Some("bytes=0-"), None).await;
            let read = tokio::spawn(async move {
                let mut buffer = vec![0; 64 * 1024];
                while reader.read(&mut buffer).await.unwrap_or(0) > 0 {}
            });
            tokio::time::sleep(Duration::from_secs(4)).await;
            stream.set_download_limit(limit);
            // What was already asked for is still arriving.
            tokio::time::sleep(Duration::from_secs(2)).await;
            let trips = Arc::new(Mutex::new(Vec::new()));
            game(&link, trips.clone()).await;
            let before = link.totals().0;
            let started = Instant::now();
            tokio::time::sleep(Duration::from_secs(12)).await;
            let mbps =
                (link.totals().0 - before) as f64 * 8.0 / 1e6 / started.elapsed().as_secs_f64();
            let mut trips = std::mem::take(&mut *trips.lock().unwrap());
            trips.sort_by(f64::total_cmp);

            let started = Instant::now();
            if lift {
                stream.set_download_limit(None);
            }
            let from = data.len() - 8 * 1024 * 1024;
            let range = format!("bytes={from}-");
            let mut sought = connect(&stream.url, Some(&range), None).await;
            let mut buffer = vec![0; 64 * 1024];
            let mut received = 0;
            // Headers come first; a megabyte is about what starts a film.
            while received < 1024 * 1024 {
                let length = sought.read(&mut buffer).await.unwrap();
                assert!(length > 0);
                received += length;
            }
            let seek = started.elapsed().as_millis();
            let part = |share: f64| trips[(trips.len() as f64 * share) as usize];
            println!(
                "| {name} | {mbps:.1} | {:.0} | {:.0} | {:.0} | {} | {seek} |",
                part(0.5),
                part(0.95),
                trips.last().unwrap(),
                trips.len()
            );
            read.abort();
            stream.close().await.unwrap();
            engine.shutdown().await.unwrap();
        }
    }
}

#[tokio::test]
async fn a_download_limit_applies_and_lifts_at_once() {
    let swarm = Swarm::new().await;
    let (source, _) = swarm.video("film.mkv", 1024 * 1024).await;
    let dir = tempfile::tempdir().unwrap();
    let engine = swarm.engine(dir.path().to_path_buf(), 64 << 20);
    let stream = engine.open(source, CancellationToken::new()).await.unwrap();
    let limit = || {
        let session = stream.playback.entry.session.upgrade().unwrap();
        session
            .ratelimits
            .get_download_bps()
            .map(|limit| limit.get())
    };
    assert_eq!(limit(), None);
    stream.set_download_limit(Some(1_500_000));
    assert_eq!(limit(), Some(1_500_000));
    stream.set_download_limit(None);
    assert_eq!(limit(), None);
    stream.set_download_limit(Some(1_500_000));
    // The session outlives the film, so the limit must not.
    stream.close().await.unwrap();
    assert_eq!(limit(), None);
    engine.shutdown().await.unwrap();
}
