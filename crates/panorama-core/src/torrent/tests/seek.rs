//! What peers with nothing left to send do when the reader wants more, and until then.
use super::{
    super::*,
    fixture::{Swarm, connect, get},
};
use librqbit::{
    AddTorrent, AddTorrentOptions, CreateTorrentOptions, ListenerOptions, Session, SessionOptions,
    create_torrent, limits::LimitsConfig, spawn_utils::BlockingSpawner,
};
use std::{net::SocketAddr, num::NonZeroU32, path::Path, sync::Arc, time::Instant};
use tokio::time::timeout;

pub const MIB: u64 = 1024 * 1024;

/// How long librqbit's peers sleep when they find nothing to request.
const PEER_SLEEP: Duration = Duration::from_secs(5);

/// Waits until `count` of the stream's stats has stayed the same for `quiet`.
async fn settle(stream: &TorrentStream, quiet: Duration, count: fn(TorrentStats) -> u64) {
    let mut last = (count(stream.stats()), Instant::now());
    while last.0 == 0 || last.1.elapsed() < quiet {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let now = count(stream.stats());
        if now != last.0 {
            last = (now, Instant::now());
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_seek_wakes_peers_that_had_nothing_left_to_send() {
    let swarm = Swarm::new().await;
    let (source, data) = swarm.video("seek.mp4", 120 * MIB as usize).await;
    let engine = swarm.engine(swarm.dir.path().join("cache"), 256 * MIB);
    let stream = engine.open(source, CancellationToken::new()).await.unwrap();
    for start in [40 * MIB as usize, 80 * MIB as usize] {
        settle(&stream, Duration::from_millis(500), |s| s.verified_bytes).await;
        let asked = Instant::now();
        let range = format!("bytes={start}-{}", start + 99);
        let answer = get(&stream.url, Some(&range), None).await.2;
        assert_eq!(answer, data[start..start + 100]);
        let took = asked.elapsed();
        assert!(took < PEER_SLEEP / 3, "{took:?} until the first byte");
    }
    engine.shutdown().await.unwrap();
}

/// A torrent of what is at `path`, in pieces of so many bytes.
pub async fn torrent(path: &Path, piece: u64) -> (TorrentSource, Vec<u8>) {
    let options = CreateTorrentOptions {
        piece_length: Some(piece as u32),
        ..Default::default()
    };
    let meta = create_torrent(path, options, &BlockingSpawner::new(2))
        .await
        .unwrap();
    let hash = meta.info_hash().as_string();
    let source = TorrentSource::from_stream(&hash, None, &[]).unwrap();
    (source, meta.as_bytes().unwrap().to_vec())
}

/// A peer with what `folder` holds of the torrent, that sends at most so much a second.
pub async fn seeder(
    folder: &Path,
    torrent: &[u8],
    bytes_per_second: u32,
) -> (Arc<Session>, SocketAddr) {
    let options = SessionOptions {
        dht: None,
        persistence: None,
        disable_trackers: true,
        disable_local_service_discovery: true,
        ipv4_only: true,
        listen: Some(ListenerOptions {
            listen_addr: ([127, 0, 0, 1], 0).into(),
            ipv4_only: true,
            enable_upnp_port_forwarding: false,
            ..Default::default()
        }),
        ratelimits: LimitsConfig {
            upload_bps: NonZeroU32::new(bytes_per_second),
            download_bps: None,
        },
        ..Default::default()
    };
    let session = Session::new_with_opts(folder.to_path_buf(), options)
        .await
        .unwrap();
    let options = AddTorrentOptions {
        output_folder: Some(folder.to_string_lossy().into_owned()),
        overwrite: true,
        ..Default::default()
    };
    let handle = session
        .add_torrent(AddTorrent::from_bytes(torrent.to_vec()), Some(options))
        .await
        .unwrap()
        .into_handle()
        .unwrap();
    handle.wait_until_initialized().await.unwrap();
    let address = session.listen_addr().unwrap();
    (session, address)
}

pub fn engine(cache_dir: std::path::PathBuf, peers: Vec<SocketAddr>) -> TorrentEngine {
    let options = TorrentOptions {
        cache_dir,
        max_cache_bytes: 256 * MIB,
        ..Default::default()
    };
    TorrentEngine::offline(options, peers)
}

/// A peer without all of the torrent stays connected once the film is complete.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_next_file_wakes_a_peer_that_a_complete_film_left_idle() {
    let dir = tempfile::tempdir().unwrap();
    let season = dir.path().join("season");
    std::fs::create_dir(&season).unwrap();
    std::fs::write(season.join("one.mkv"), vec![1; 2 * MIB as usize]).unwrap();
    std::fs::write(season.join("three.mkv"), vec![3; MIB as usize]).unwrap();
    std::fs::write(season.join("two.mkv"), vec![2; MIB as usize]).unwrap();
    let (source, bytes) = torrent(&season, MIB / 4).await;
    std::fs::remove_file(season.join("three.mkv")).unwrap();
    let (_seeder, peer) = seeder(&season, &bytes, 32 << 20).await;
    let engine = engine(dir.path().join("cache"), vec![peer]);
    let one = engine
        .open(source.clone(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(one.file_name, "one.mkv");
    assert_eq!(
        get(&one.url, None, None).await.2.len() as u64,
        one.file_size
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(one.stats().peers_live, 1);

    let files = one.playback.entry.torrent.metadata.load_full().unwrap();
    let index = files
        .file_infos
        .iter()
        .position(|file| file.relative_filename.ends_with("two.mkv"))
        .unwrap();
    let source = TorrentSource::from_stream(source.info_hash(), Some(index as u32), &[]).unwrap();
    let asked = Instant::now();
    let two = engine.open(source, CancellationToken::new()).await.unwrap();
    let took = asked.elapsed();
    assert_eq!(two.file_name, "two.mkv");
    assert!(took < PEER_SLEEP / 3, "{took:?} until the first byte");
    engine.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn peers_send_nothing_twice_once_the_window_is_full() {
    let dir = tempfile::tempdir().unwrap();
    let film = dir.path().join("film.mkv");
    std::fs::write(&film, vec![7; 64 * MIB as usize]).unwrap();
    let (source, bytes) = torrent(&film, MIB / 4).await;
    let mut seeders = Vec::new();
    for _ in 0..8 {
        seeders.push(seeder(dir.path(), &bytes, 2 << 20).await);
    }
    let peers = seeders.iter().map(|(_, address)| *address).collect();
    let engine = engine(dir.path().join("cache"), peers);
    let stream = engine.open(source, CancellationToken::new()).await.unwrap();
    // A paused player.
    let _reader = connect(&stream.url, None, None).await;
    let quiet = PEER_SLEEP + Duration::from_millis(500);
    timeout(quiet * 5, settle(&stream, quiet, |s| s.downloaded_bytes))
        .await
        .unwrap_or_else(|_| panic!("still downloading: {:?}", stream.stats()));
    engine.shutdown().await.unwrap();
}
