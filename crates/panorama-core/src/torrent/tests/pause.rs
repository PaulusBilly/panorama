//! A torrent paused while the hash of a piece is being checked.
use super::{
    super::{
        cache::{Budget, Cache, Factory},
        *,
    },
    seek::{MIB, seeder, torrent},
};
use librqbit::{
    AddTorrent, AddTorrentOptions, ManagedTorrentShared, Session, SessionOptions, TorrentMetadata,
    storage::{BoxStorageFactory, StorageFactory, StorageFactoryExt, TorrentStorage},
};
use std::{
    path::Path,
    sync::{Arc, mpsc},
};
use tokio::{io::AsyncReadExt, sync::oneshot, time::timeout};

/// Tells that a hash check has begun, and what it then waits for.
type Hold = Arc<Mutex<Option<(oneshot::Sender<()>, mpsc::Receiver<()>)>>>;

/// The app's own storage, except that the first hash check takes until the test lets it go on.
#[derive(Clone)]
struct Held<S>(S, Hold);

impl StorageFactory for Held<Factory> {
    type Storage = Held<Box<dyn TorrentStorage>>;

    fn create(
        &self,
        shared: &ManagedTorrentShared,
        metadata: &TorrentMetadata,
    ) -> anyhow::Result<Self::Storage> {
        let storage = self.0.create(shared, metadata)?;
        Ok(Held(Box::new(storage), self.1.clone()))
    }

    fn clone_box(&self) -> BoxStorageFactory {
        self.clone().boxed()
    }
}

impl TorrentStorage for Held<Box<dyn TorrentStorage>> {
    fn init(
        &mut self,
        shared: &ManagedTorrentShared,
        data: &TorrentMetadata,
    ) -> anyhow::Result<()> {
        self.0.init(shared, data)
    }

    /// Nothing is there to read before the first piece, and a stream gets that only once its hash
    /// is checked. So the first read that works is the check.
    fn pread_exact(&self, file: usize, offset: u64, buf: &mut [u8]) -> anyhow::Result<()> {
        self.0.pread_exact(file, offset, buf)?;
        let first = lock(&self.1).take();
        if let Some((begun, go_on)) = first {
            let _ = begun.send(());
            let _ = go_on.recv();
        }
        Ok(())
    }

    fn pwrite_all(&self, file: usize, offset: u64, buf: &[u8]) -> anyhow::Result<()> {
        self.0.pwrite_all(file, offset, buf)
    }

    fn remove_file(&self, file: usize, name: &Path) -> anyhow::Result<()> {
        self.0.remove_file(file, name)
    }

    fn remove_directory_if_empty(&self, path: &Path) -> anyhow::Result<()> {
        self.0.remove_directory_if_empty(path)
    }

    fn ensure_file_length(&self, file: usize, length: u64) -> anyhow::Result<()> {
        self.0.ensure_file_length(file, length)
    }

    fn take(&self) -> anyhow::Result<Box<dyn TorrentStorage>> {
        Ok(Box::new(Held(self.0.take()?, self.1.clone())))
    }
}

/// The check ends after the pause, so nobody takes its result: the piece has to be sent again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_piece_being_checked_when_the_torrent_is_paused_is_not_lost() {
    let dir = tempfile::tempdir().unwrap();
    let film: Vec<_> = (0..MIB as usize).map(|n| (n % 251) as u8).collect();
    let path = dir.path().join("film.mkv");
    std::fs::write(&path, &film).unwrap();
    let (_, meta) = torrent(&path, MIB / 4).await;
    let (_seeder, peer) = seeder(dir.path(), &meta, 32 << 20).await;

    let budget = Budget::new(dir.path(), 16 * MIB).unwrap();
    let cache = Cache::new(dir.path().join("cache"), budget).unwrap();
    let (begun, checking) = oneshot::channel();
    let (go_on, held) = mpsc::channel();
    let storage = Held(Factory(cache), Arc::new(Mutex::new(Some((begun, held)))));
    let options = SessionOptions {
        dht: None,
        persistence: None,
        disable_trackers: true,
        disable_local_service_discovery: true,
        ..Default::default()
    };
    let session = Session::new_with_opts(dir.path().join("ours"), options)
        .await
        .unwrap();
    let options = AddTorrentOptions {
        initial_peers: Some(vec![peer]),
        storage_factory: Some(storage.boxed()),
        overwrite: true,
        ..Default::default()
    };
    let ours = session
        .add_torrent(AddTorrent::from_bytes(meta), Some(options))
        .await
        .unwrap()
        .into_handle()
        .unwrap();

    let check = timeout(Duration::from_secs(20), checking).await;
    check.expect("no piece arrived").unwrap();
    session.pause(&ours).await.unwrap();
    go_on.send(()).unwrap();
    session.unpause(&ours).await.unwrap();

    let mut stream = ours.stream(0).await.unwrap();
    let mut played = Vec::new();
    let end = timeout(Duration::from_secs(20), stream.read_to_end(&mut played)).await;
    assert!(end.is_ok(), "stalled after {} bytes", played.len());
    assert!(played == film);
    session.stop().await;
}
