use super::cache::Cache;
use super::{TorrentError, TorrentState, TorrentStats, lock, runtime::Host};
use crate::{
    media::fingerprint,
    subtitle_sync::{
        Fingerprint,
        embedded::{EmbeddedTrack, Unreadable, read_index},
    },
};
use bytes::Bytes;
use librqbit::{ManagedTorrent, Session};
use std::{
    collections::{HashMap, HashSet},
    io::SeekFrom,
    num::NonZeroU32,
    ops::Range,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt},
    sync::watch,
    time::Instant,
};
use tokio_util::sync::CancellationToken;

/// How long a torrent keeps downloading after its last reader closes.
/// Players drop and reopen readers between the opening probe and every seek;
/// pausing in that gap discards chunks already in flight, and librqbit then
/// never requests those pieces again, so the stream waits on them forever.
pub(super) const IDLE_PAUSE_AFTER: Duration = Duration::from_secs(3);

/// How long after that the pause may take, if something else holds the torrent just then.
const PAUSING: Duration = Duration::from_secs(1);

/// librqbit gives each open stream one of 8 permits; one goes to the anchor.
const MAX_READERS: usize = 7;

/// How long one read of a film that plays may wait for bytes before it is reconnecting, however
/// many peers are connected: they may all be choking this one.
pub(super) const RECONNECT_AFTER: Duration = Duration::from_secs(20);
/// How long a film that plays may go without a peer or a byte before it counts as peerless.
const PEERLESS_AFTER: Duration = Duration::from_secs(5);
/// How often a torrent without peers is restarted to look for them anew, and how often once it
/// has gone without for a while: a restart also abandons the search under way.
const LOOK_AGAIN: Duration = Duration::from_millis(500);
const LOOK_AGAIN_LATER: Duration = Duration::from_secs(10);

/// The longest reading the index of a film's own subtitles may take.
const INDEX_WAIT: Duration = Duration::from_secs(30);

pub(super) struct Activity {
    pub opens: usize,
    pub last_used: Instant,
    pub readers_left: Instant,
    pub last_progress: Instant,
    last_retry: Instant,
    previous_fetched: u64,
    fetched_offset: u64,
    snapshot: TorrentStats,
    /// The player showed the first frame, as [`TorrentStream::played`] says. Until then a lack
    /// of peers ends the stream, so another source can be tried.
    pub played: bool,
    /// Since when a film that plays has been without peers, which paces the search for them. It
    /// is no trouble by itself: what plays may already be on the disk.
    pub peerless_since: Option<Instant>,
}

impl Activity {
    /// The last lease closed: whoever opens the torrent next has yet to play it.
    pub fn unplayed(&mut self) {
        self.played = false;
        self.peerless_since = None;
    }
}

pub(super) struct Entry {
    pub torrent: Arc<ManagedTorrent>,
    pub session: Weak<Session>,
    pub cache: Arc<Cache>,
    pub readers: AtomicUsize,
    pub control: tokio::sync::Mutex<()>,
    pub activity: Mutex<Activity>,
    pub selected: Mutex<HashSet<usize>>,
    /// An unread librqbit stream held while any lease is open. With no
    /// stream open and no file selected, librqbit treats the torrent as
    /// finished and disconnects every peer, dropping pieces mid-transfer;
    /// the gap between two player requests is enough to trigger that.
    /// It is on the file opened last: on one that has arrived, it holds no peer.
    /// It takes one of librqbit's stream permits, hence `MAX_READERS`.
    pub anchor: Mutex<Option<Anchor>>,
    read_files: Mutex<HashMap<usize, usize>>,
    /// Since when each of the player's reads under way has waited for bytes.
    pub waits: Mutex<HashMap<u64, Instant>>,
    next_wait: AtomicU64,
    refresh: AtomicBool,
}

impl Entry {
    pub fn new(
        torrent: Arc<ManagedTorrent>,
        session: Arc<Session>,
        cache: Arc<Cache>,
        index: usize,
    ) -> Self {
        Self {
            torrent,
            session: Arc::downgrade(&session),
            cache,
            readers: AtomicUsize::new(0),
            control: tokio::sync::Mutex::new(()),
            selected: Mutex::new(HashSet::from([index])),
            anchor: Mutex::new(None),
            read_files: Mutex::new(HashMap::new()),
            waits: Mutex::default(),
            next_wait: AtomicU64::new(0),
            refresh: AtomicBool::new(false),
            activity: Mutex::new(Activity {
                opens: 0,
                last_used: Instant::now(),
                readers_left: Instant::now(),
                last_progress: Instant::now(),
                last_retry: Instant::now(),
                previous_fetched: 0,
                fetched_offset: 0,
                played: false,
                peerless_since: None,
                snapshot: TorrentStats {
                    peers_live: 0,
                    peers_connecting: 0,
                    downloaded_bytes: 0,
                    verified_bytes: 0,
                    download_bps: 0,
                    upload_bps: 0,
                    state: TorrentState::Connecting,
                    error: None,
                },
            }),
        }
    }

    /// A read by the player begins to wait for bytes, until the guard is dropped.
    pub fn wait(&self) -> Waiting<'_> {
        let id = self.next_wait.fetch_add(1, Ordering::Relaxed);
        lock(&self.waits).insert(id, Instant::now());
        Waiting { entry: self, id }
    }

    /// Whether a read by the player has waited too long.
    fn starved(&self) -> bool {
        lock(&self.waits)
            .values()
            .any(|since| since.elapsed() >= RECONNECT_AFTER)
    }

    pub fn snapshot(&self) -> TorrentStats {
        let mut activity = lock(&self.activity);
        let raw = self.torrent.stats();
        let mut stats = activity.snapshot.clone();
        let selected = lock(&self.selected);
        let verified: u64 = selected
            .iter()
            .filter_map(|index| raw.file_progress.get(*index))
            .sum();
        stats.verified_bytes = stats.verified_bytes.max(verified);
        drop(selected);
        if let Some(live) = raw.live {
            let fetched = live.snapshot.fetched_bytes;
            if fetched < activity.previous_fetched {
                activity.fetched_offset += activity.previous_fetched;
            }
            activity.previous_fetched = fetched;
            stats.downloaded_bytes = activity.fetched_offset + fetched;
            stats.peers_live = live.snapshot.peer_stats.live;
            stats.peers_connecting = live.snapshot.peer_stats.connecting;
            stats.download_bps = live.download_speed.as_bytes();
            stats.upload_bps = live.upload_speed.as_bytes();
        } else {
            stats.peers_live = 0;
            stats.peers_connecting = 0;
            stats.download_bps = 0;
            stats.upload_bps = 0;
        }
        let idle = self.readers.load(Ordering::Acquire) == 0;
        if stats.downloaded_bytes > activity.snapshot.downloaded_bytes || idle {
            activity.peerless_since = None;
        }
        if stats.downloaded_bytes > activity.snapshot.downloaded_bytes
            || self.torrent.is_paused()
            || idle
        {
            activity.last_progress = Instant::now();
        }
        stats.error = lock(&self.cache.error).or(stats.error);
        if matches!(raw.state, librqbit::TorrentStatsState::Error) && stats.error.is_none() {
            stats.error = Some(TorrentError::Engine);
        }
        stats.state = if stats.error.is_some() {
            TorrentState::Stalled
        } else if activity.played && self.starved() {
            TorrentState::Reconnecting
        } else if matches!(raw.state, librqbit::TorrentStatsState::Initializing { .. }) {
            TorrentState::Metadata
        } else if stats.verified_bytes > 0 {
            TorrentState::Streaming
        } else {
            TorrentState::Connecting
        };
        activity.snapshot = stats.clone();
        stats
    }

    /// Whether [`Self::monitor`] has something to notice soon: a reader that may run dry, or a
    /// torrent whose last reader just closed and that is about to be paused.
    pub fn lively(&self) -> bool {
        self.readers.load(Ordering::Acquire) > 0
            || (!self.torrent.is_paused()
                && lock(&self.activity).readers_left.elapsed() < IDLE_PAUSE_AFTER + PAUSING)
    }

    pub fn fail(&self, error: TorrentError) {
        lock(&self.activity).snapshot.error.get_or_insert(error);
    }

    pub async fn monitor(&self, timeout: Duration) {
        let Ok(_guard) = self.control.try_lock() else {
            return;
        };
        let stats = self.snapshot();
        let unfinished = self.torrent.metadata.load_full().is_some_and(|metadata| {
            let raw = self.torrent.stats();
            lock(&self.read_files).keys().any(|index| {
                metadata.file_infos.get(*index).is_some_and(|file| {
                    raw.file_progress.get(*index).copied().unwrap_or(0) < file.len
                })
            })
        });
        {
            let mut activity = lock(&self.activity);
            let quiet = activity.last_progress.elapsed();
            if self.readers.load(Ordering::Acquire) > 0
                && stats.peers_live == 0
                && stats.peers_connecting == 0
                && unfinished
            {
                if !activity.played {
                    if quiet >= timeout {
                        activity.snapshot.error = Some(TorrentError::NoPeers);
                    }
                } else if quiet >= PEERLESS_AFTER {
                    activity.peerless_since.get_or_insert_with(Instant::now);
                }
            }
        }
        if let Some(metadata) = self.torrent.metadata.load_full() {
            let files: Vec<_> = lock(&self.read_files)
                .keys()
                .filter_map(|index| {
                    metadata
                        .file_infos
                        .get(*index)
                        .map(|file| (*index, file.len))
                })
                .collect();
            if self.cache.exhausted_for(&files) {
                lock(&self.cache.error).get_or_insert(TorrentError::Disk(super::DiskError::Full));
            }
        }
        {
            let stats = self.snapshot();
            let inactive = self.readers.load(Ordering::Acquire) == 0;
            let idle = inactive && lock(&self.activity).readers_left.elapsed() >= IDLE_PAUSE_AFTER;
            let refresh = self.refresh.load(Ordering::Acquire);
            let look_again = {
                let since = lock(&self.activity).peerless_since;
                if since.is_some_and(|since| since.elapsed() >= LOOK_AGAIN_LATER) {
                    LOOK_AGAIN_LATER
                } else {
                    LOOK_AGAIN
                }
            };
            if let Some(session) = self.session.upgrade() {
                if (idle || stats.error.is_some()) && !self.torrent.is_paused() {
                    let _ = session.pause(&self.torrent).await;
                    self.refresh.store(false, Ordering::Release);
                } else if refresh && (stats.peers_live > 0 || stats.peers_connecting > 0) {
                    self.refresh.store(false, Ordering::Release);
                } else if !inactive
                    && unfinished
                    && stats.error.is_none()
                    && stats.peers_live == 0
                    && stats.peers_connecting == 0
                    && (refresh || lock(&self.activity).last_retry.elapsed() >= look_again)
                {
                    self.refresh.store(false, Ordering::Release);
                    lock(&self.activity).last_retry = Instant::now();
                    if !self.torrent.is_paused() {
                        let _ = session.pause(&self.torrent).await;
                    }
                    let _ = session
                        .update_only_files(&self.torrent, &HashSet::new())
                        .await;
                    self.resume(&session, refresh).await.ok();
                }
            }
        }
    }

    async fn resume(
        &self,
        session: &Arc<Session>,
        reset_progress: bool,
    ) -> Result<(), TorrentError> {
        if self.torrent.is_paused() {
            {
                let mut activity = lock(&self.activity);
                activity.fetched_offset += activity.previous_fetched;
                activity.previous_fetched = 0;
                if reset_progress {
                    activity.last_progress = Instant::now();
                }
            }
            session
                .unpause(&self.torrent)
                .await
                .map_err(|_| TorrentError::Engine)?;
        }
        Ok(())
    }

    /// Forgets a failure that opening the torrent again may get past, once nobody has it open.
    /// A disk failure stays: the cache holds on to that one itself.
    pub async fn retry(&self) -> Result<(), TorrentError> {
        let _guard = self.control.lock().await;
        {
            let mut activity = lock(&self.activity);
            if activity.opens > 0
                || self.readers.load(Ordering::Acquire) > 0
                || !matches!(
                    activity.snapshot.error,
                    Some(TorrentError::NoPeers | TorrentError::Engine)
                )
            {
                return Ok(());
            }
            activity.snapshot.error = None;
            activity.last_progress = Instant::now();
            activity.last_retry = Instant::now();
            self.refresh.store(false, Ordering::Release);
        }
        // The library gave up on the torrent itself: it checks what it has and starts over.
        if matches!(
            self.torrent.stats().state,
            librqbit::TorrentStatsState::Error
        ) {
            let session = self.session.upgrade().ok_or(TorrentError::Cancelled)?;
            session
                .unpause(&self.torrent)
                .await
                .map_err(|_| TorrentError::Engine)?;
        }
        Ok(())
    }

    pub async fn reader(self: &Arc<Self>, index: usize) -> Result<Reader, TorrentError> {
        let _guard = self.control.lock().await;
        if let Some(error) = self.snapshot().error {
            return Err(error);
        }
        if self.readers.load(Ordering::Acquire) >= MAX_READERS {
            return Err(TorrentError::Engine);
        }
        let session = self.session.upgrade().ok_or(TorrentError::Cancelled)?;
        session
            .update_only_files(&self.torrent, &HashSet::new())
            .await
            .map_err(|_| TorrentError::Engine)?;
        let live = !self.torrent.is_paused();
        let reader = self
            .torrent
            .clone()
            .stream(index)
            .await
            .map_err(|_| TorrentError::Engine)?;
        self.resume(&session, true).await?;
        self.readers.fetch_add(1, Ordering::AcqRel);
        if live {
            self.refresh.store(true, Ordering::Release);
        }
        *lock(&self.read_files).entry(index).or_default() += 1;
        lock(&self.activity).last_progress = Instant::now();
        Ok(Reader {
            inner: Box::pin(reader),
            entry: self.clone(),
            index,
        })
    }
}

/// See [`Entry::wait`].
pub(super) struct Waiting<'a> {
    entry: &'a Entry,
    id: u64,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        lock(&self.entry.waits).remove(&self.id);
    }
}

pub(super) trait MediaRead: tokio::io::AsyncRead + tokio::io::AsyncSeek + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncSeek + Send> MediaRead for T {}

pub(super) struct Anchor {
    pub index: usize,
    pub _stream: std::pin::Pin<Box<dyn MediaRead>>,
}

pub(super) struct Reader {
    pub inner: std::pin::Pin<Box<dyn MediaRead>>,
    pub entry: Arc<Entry>,
    index: usize,
}

impl Drop for Reader {
    fn drop(&mut self) {
        let mut files = lock(&self.entry.read_files);
        if let Some(count) = files.get_mut(&self.index) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                files.remove(&self.index);
            }
        }
        drop(files);
        if self.entry.readers.fetch_sub(1, Ordering::AcqRel) > 1 {
            self.entry.refresh.store(true, Ordering::Release);
        } else {
            lock(&self.entry.activity).readers_left = Instant::now();
        }
    }
}

pub(super) struct Playback {
    pub entry: Arc<Entry>,
    pub index: usize,
    pub size: u64,
    pub stop: CancellationToken,
    /// Playback needs all that peers send, as of the last player sample.
    pub strained: watch::Sender<bool>,
}

impl Playback {
    /// A reader at byte `at`, in place of one that failed.
    pub async fn reader_at(&self, at: u64) -> Result<Reader, TorrentError> {
        let mut reader = self.entry.reader(self.index).await?;
        reader
            .inner
            .seek(SeekFrom::Start(at))
            .await
            .map_err(|_| TorrentError::Engine)?;
        Ok(reader)
    }

    /// The bytes of `range`, read beside playback whenever it can spare them. An open reader has
    /// the engine fetch pieces for it, so it goes while playback can't. What fails here ends
    /// only this, never the stream.
    async fn beside(&self, range: Range<u64>) -> Option<Bytes> {
        let length = usize::try_from(range.end - range.start).ok()?;
        let mut strained = self.strained.subscribe();
        loop {
            strained.wait_for(|strained| !*strained).await.ok()?;
            let read = async {
                let mut reader = self.entry.reader(self.index).await.ok()?;
                let start = SeekFrom::Start(range.start);
                reader.inner.seek(start).await.ok()?;
                let mut bytes = vec![0; length];
                reader.inner.read_exact(&mut bytes).await.ok()?;
                Some(Bytes::from(bytes))
            };
            tokio::select! {
                biased;
                _ = strained.wait_for(|strained| *strained) => {}
                bytes = read => return bytes,
            }
        }
    }
}

/// An open playback lease. Close explicitly to await torrent pausing.
pub struct TorrentStream {
    /// Loopback URL with a random 128-bit bearer token; treat it as a secret.
    pub url: String,
    /// Selected torrent file's display name.
    pub file_name: String,
    /// Logical media length in bytes, independent of cache occupancy.
    pub file_size: u64,
    pub(super) playback: Arc<Playback>,
    pub(super) token: String,
    pub(super) host: Weak<Host>,
}

impl TorrentStream {
    /// Current peer, transfer, availability, and terminal-error snapshot.
    pub fn stats(&self) -> TorrentStats {
        self.playback.entry.snapshot()
    }

    /// The player shows this torrent's first frame. From here on a lack of peers is waited out
    /// rather than ending the stream.
    pub fn played(&self) {
        lock(&self.playback.entry.activity).played = true;
    }

    /// Download at most this many bytes a second, or as fast as peers send. The engine asks
    /// peers for less, so unlike reading slowly this does keep the traffic off the connection.
    /// It covers everything the engine downloads, and ends with this stream.
    pub fn set_download_limit(&self, bytes_per_second: Option<u32>) {
        let limit = bytes_per_second.and_then(NonZeroU32::new);
        if let Some(session) = self.playback.entry.session.upgrade()
            // Setting it again would allow another second's worth at once.
            && session.ratelimits.get_download_bps() != limit
        {
            session.ratelimits.set_download_bps(limit);
        }
    }

    /// Whether playback runs low and needs all that peers send. [`Self::own_subtitles`] waits
    /// for as long as it does.
    pub fn set_strained(&self, strained: bool) {
        self.playback
            .strained
            .send_if_modified(|was| std::mem::replace(was, strained) != strained);
    }

    /// Tells the film that plays from any other.
    pub fn identity(&self) -> Fingerprint {
        let torrent = self.playback.entry.torrent.info_hash().as_string();
        fingerprint(&[
            b"torrent",
            torrent.as_bytes(),
            &(self.playback.index as u64).to_le_bytes(),
            &self.playback.size.to_le_bytes(),
        ])
    }

    /// When the lines of the film's own subtitles show, from the part of the file that says so.
    /// Dropping the future stops the reading, and so does closing the stream.
    pub fn own_subtitles(
        &self,
    ) -> impl Future<Output = Result<Vec<EmbeddedTrack>, Unreadable>> + Send + use<> {
        let playback = self.playback.clone();
        let runtime = self.host.upgrade().map(|host| host.handle.clone());
        async move {
            // The engine's own runtime, which its streams need.
            let runtime = runtime.ok_or(Unreadable::NotHeld)?;
            let stop = playback.stop.child_token();
            let _wanted = stop.clone().drop_guard();
            runtime
                .spawn(async move {
                    let read = read_index(playback.size, |range| playback.beside(range));
                    tokio::select! {
                        biased;
                        _ = stop.cancelled() => Err(Unreadable::NotHeld),
                        _ = tokio::time::sleep(INDEX_WAIT) => Err(Unreadable::NotHeld),
                        tracks = read => tracks,
                    }
                })
                .await
                .unwrap_or(Err(Unreadable::Malformed))
        }
    }

    /// Invalidate the URL and readers, release the lease, and await pausing.
    pub async fn close(&self) -> Result<(), TorrentError> {
        self.playback.stop.cancel();
        self.set_download_limit(None);
        if let Some(host) = self.host.upgrade() {
            if host.shared.stop.is_cancelled() {
                return Ok(());
            }
            let shared = host.shared.clone();
            let token = self.token.clone();
            host.handle
                .spawn(async move { shared.release(&token).await })
                .await
                .map_err(|_| TorrentError::Engine)?;
        }
        Ok(())
    }
}

impl Drop for TorrentStream {
    fn drop(&mut self) {
        self.playback.stop.cancel();
        self.set_download_limit(None);
    }
}
