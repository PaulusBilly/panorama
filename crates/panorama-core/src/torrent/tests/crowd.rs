//! Several peers on one piece: a stream reads nothing of a piece before all of it is there.
use super::{
    super::*,
    fixture::get,
    seek::{MIB, engine, seeder, torrent},
};
use librqbit::Session;
use std::{sync::Arc, time::Instant};
use tokio::time::timeout;

struct Crowd {
    dir: tempfile::TempDir,
    data: Vec<u8>,
    source: TorrentSource,
    seeders: Vec<Arc<Session>>,
    engine: TorrentEngine,
}

/// A film of `size` bytes and a peer for each of the upload speeds, in bytes per second.
async fn crowd(size: u64, piece: u64, speeds: &[u64]) -> Crowd {
    let dir = tempfile::tempdir().unwrap();
    let data: Vec<_> = (0..size as usize)
        .map(|n| (n.wrapping_mul(31) ^ (n >> 16)) as u8)
        .collect();
    let mut seeders = Vec::new();
    let mut peers = Vec::new();
    let mut film = None;
    for (n, speed) in speeds.iter().enumerate() {
        let folder = dir.path().join(n.to_string());
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("film.mkv"), &data).unwrap();
        if film.is_none() {
            film = Some(torrent(&folder.join("film.mkv"), piece).await);
        }
        let (session, peer) = seeder(&folder, &film.as_ref().unwrap().1, *speed as u32).await;
        seeders.push(session);
        peers.push(peer);
    }
    let engine = engine(dir.path().join("cache"), peers);
    Crowd {
        dir,
        data,
        source: film.unwrap().0,
        seeders,
        engine,
    }
}

impl Crowd {
    async fn open(&self) -> TorrentStream {
        let opening = self
            .engine
            .open(self.source.clone(), CancellationToken::new());
        opening.await.unwrap()
    }

    async fn plays_whole(&self) {
        let stream = self.open().await;
        let film = timeout(Duration::from_secs(20), get(&stream.url, None, None)).await;
        assert!(film.expect("the film stalled").2 == self.data);
        self.engine.shutdown().await.unwrap();
    }
}

/// One peer alone needs 15 seconds for the piece.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn all_peers_send_the_piece_a_stream_waits_for() {
    let crowd = crowd(16 * MIB, 16 * MIB, &[MIB; 8]).await;
    let asked = Instant::now();
    let _stream = crowd.open().await;
    let took = asked.elapsed();
    assert!(
        took < Duration::from_secs(6),
        "{took:?} until the first byte"
    );
    crowd.engine.shutdown().await.unwrap();
}

/// Each of the slow peers would need over a minute for a piece.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slow_peers_do_not_hold_up_a_fast_one() {
    let slow = MIB / 20;
    let crowd = crowd(16 * MIB, 4 * MIB, &[slow, slow, slow, 8 * MIB]).await;
    crowd.plays_whole().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shared_piece_survives_peers_that_leave() {
    let crowd = crowd(16 * MIB, 8 * MIB, &[2 * MIB; 4]).await;
    let leaving = crowd.seeders[..2].to_vec();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        for seeder in leaving {
            seeder.stop().await;
        }
    });
    crowd.plays_whole().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_peer_with_wrong_data_does_not_stop_the_film() {
    let crowd = crowd(16 * MIB, MIB, &[8 * MIB; 4]).await;
    let wrong = vec![9; crowd.data.len()];
    std::fs::write(crowd.dir.path().join("0/film.mkv"), wrong).unwrap();
    crowd.plays_whole().await;
}
