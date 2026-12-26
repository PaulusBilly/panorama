//! Several peers on one piece: a stream reads nothing of a piece before all of it is there.
use super::{
    super::*,
    fixture::get,
    seek::{MIB, engine, seeder, torrent},
};
use librqbit::Session;
use std::{net::SocketAddr, sync::Arc, time::Instant};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};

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

/// An address that leads to `peer`, which chokes us once, after it sent `after` chunks, and takes
/// no connection after that. As the protocol has it, it forgets what it was asked for.
async fn choking(peer: SocketAddr, after: usize) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let choked = CancellationToken::new();
    tokio::spawn(async move {
        while let Some(Ok((ours, _))) = choked.run_until_cancelled(listener.accept()).await {
            tokio::spawn(relay(ours, peer, after, choked.clone()));
        }
    });
    address
}

async fn relay(ours: TcpStream, peer: SocketAddr, after: usize, choked: CancellationToken) {
    let (mut from_us, mut to_us) = ours.into_split();
    let (mut from_peer, mut to_peer) = TcpStream::connect(peer).await.unwrap().into_split();
    tokio::spawn(async move { tokio::io::copy(&mut from_us, &mut to_peer).await });
    let mut handshake = [0; 68];
    from_peer.read_exact(&mut handshake).await.unwrap();
    to_us.write_all(&handshake).await.unwrap();
    let (messages, mut next) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok(length) = from_peer.read_u32().await {
            let mut message = vec![0; length as usize];
            if from_peer.read_exact(&mut message).await.is_err() || messages.send(message).is_err()
            {
                return;
            }
        }
    });
    let mut chunks = 0;
    while let Some(message) = next.recv().await {
        chunks += usize::from(message.first() == Some(&7));
        if chunks == after && !choked.is_cancelled() {
            choked.cancel();
            to_us.write_all(&[0, 0, 0, 1, 0]).await.unwrap();
            let forget = async { while next.recv().await.is_some() {} };
            let _ = timeout(Duration::from_millis(500), forget).await;
            to_us.write_all(&[0, 0, 0, 1, 1]).await.unwrap();
            continue;
        }
        let length = message.len() as u32;
        if to_us.write_u32(length).await.is_err() || to_us.write_all(&message).await.is_err() {
            return;
        }
    }
}

/// The only one, so nobody else can send what it owed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_peer_that_chokes_is_asked_again() {
    let mut crowd = crowd(16 * MIB, 4 * MIB, &[8 * MIB]).await;
    let peer = crowd.seeders[0].listen_addr().unwrap();
    let peers = vec![choking(peer, 300).await];
    crowd.engine = engine(crowd.dir.path().join("cache"), peers);
    crowd.plays_whole().await;
}
