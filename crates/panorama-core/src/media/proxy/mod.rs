//! Loopback proxy and lifecycle.

mod adaptive;
mod download;
mod events;
mod identity;
mod outage;
mod pace;
mod probe;
mod scheduler;
mod server;
mod session;

use super::{
    MediaError,
    cache::{CacheStats, MediaCache, MediaCacheOptions},
    fetch::{HttpMediaFetch, MediaFetch, MediaResolver, MediaSource},
    lock,
    policy::{BufferingSample, MAX_PARALLEL},
    token,
};
use crate::subtitle_sync::embedded::{self, EmbeddedTrack, Unreadable};
pub use events::{EventSink, MediaProxyEvent, ProbeResult};
use session::Session;
use std::{
    fmt,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::watch, task::JoinHandle};

/// Range size: 2 MiB.
pub const CHUNK_BYTES: u64 = 2 * 1_048_576;

/// How the proxy requests a ranged source upstream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HttpTransfer {
    /// One request per 2 MiB chunk, several in parallel, with a long read-ahead window.
    #[default]
    Chunked,
    /// Long sequential requests that each fill many chunks: a short parallel burst after
    /// an open or seek, one connection while the buffer is healthy, none once it is
    /// full. Selected with `PANORAMA_HTTP_TRANSPORT=adaptive`.
    Adaptive,
}

impl HttpTransfer {
    /// `adaptive` or `chunked`, for diagnostics.
    pub fn label(self) -> &'static str {
        match self {
            Self::Chunked => "chunked",
            Self::Adaptive => "adaptive",
        }
    }
}

/// Marks a request to friends that a player waits for (RFC 9218).
const PRIORITY: http::HeaderName = http::HeaderName::from_static("priority");
const FIRST: http::HeaderValue = http::HeaderValue::from_static("u=0");

/// Whether a player has nothing left to show without what the request with `headers` asks for, so
/// it should come before anything only loaded ahead.
pub(crate) fn waited_for(headers: &http::HeaderMap) -> bool {
    headers.get(PRIORITY) == Some(&FIRST)
}

/// Memory budget of the cache. Completed chunks are read back from the disk, so this holds
/// little more than the transfers under way.
pub const MEMORY_BYTES: u64 = 32 * 1_048_576;

/// Proxy cache, policy and timeout configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxyOptions {
    /// Cache budgets and parent directory.
    pub cache: MediaCacheOptions,
    /// Per-byte inactivity timeout (default eight seconds).
    pub stall_timeout: Duration,
    /// Defaults to measured buffering. Set PANORAMA_ADAPTIVE_BUFFERING=0 for fixed thresholds.
    pub adaptive: bool,
    /// Deadline for draining accepted connections before aborting them.
    pub shutdown_timeout: Duration,
    /// Upstream request pattern; the measured-buffering switch above applies to `Chunked`.
    pub transfer: HttpTransfer,
    /// Slow downloads toward the playback rate while the player has plenty buffered. Off unless
    /// `PANORAMA_PACE_MEDIA=1`: measured, it did not lower a game's latency, see
    /// `NETWORK_SCHEDULING.md`.
    pub paced: bool,
    /// Most requests to one source at once, one to four, beside the one that opens it.
    pub connections: usize,
    /// The source is friends in a party, not a server. A friend who fails says nothing about the
    /// others, so nothing is left alone for a while, and a seek stops what it leaves behind: a
    /// home's upload is worth more than a connection to reuse. It opens on two requests, so the
    /// next chunk is already asked for when one ends, and each says whether a player waits for
    /// it, see [`waited_for`].
    pub from_peers: bool,
}
impl ProxyOptions {
    /// Selects the upstream request pattern.
    pub fn with_transfer(mut self, transfer: HttpTransfer) -> Self {
        self.transfer = transfer;
        self
    }
}
impl Default for ProxyOptions {
    fn default() -> Self {
        Self {
            cache: MediaCacheOptions {
                directory: std::env::temp_dir().join("panorama-media-cache"),
                max_memory_bytes: MEMORY_BYTES,
                max_disk_bytes: 2 * 1_073_741_824,
                reserve_free_bytes: 1_073_741_824,
            },
            stall_timeout: Duration::from_secs(8),
            adaptive: std::env::var("PANORAMA_ADAPTIVE_BUFFERING").as_deref() != Ok("0"),
            shutdown_timeout: Duration::from_millis(250),
            transfer: HttpTransfer::Chunked,
            paced: std::env::var("PANORAMA_PACE_MEDIA").as_deref() == Ok("1"),
            connections: MAX_PARALLEL,
            from_peers: false,
        }
    }
}

/// Safe player diagnostics without source URLs.
#[derive(Clone, Debug)]
pub struct MediaProxyStats {
    /// Recent throughput; None when no transfers are active.
    pub download_mbps: Option<f64>,
    /// Probed representation size; None for passthrough.
    pub size_bytes: Option<u64>,
    /// Source transport recently refused a probe.
    pub unreachable: bool,
    /// Integrity validation failed.
    pub representation_changed: bool,
    /// Reader and upstream transfer are both active.
    pub transfer_demanded: bool,
    /// Current connection cap.
    pub parallel: usize,
    /// Forward buffer target.
    pub target_ahead_seconds: u32,
    /// Media the proxy held ahead of the player at its last sample.
    pub held_bytes: u64,
    /// The proxy reads far ahead onto the disk, so the player need hold little itself.
    pub on_disk: bool,
    /// Shared cache budget accounting.
    pub cache: CacheStats,
    /// Terminal sanitized session failure.
    pub error: Option<MediaError>,
    /// Upstream request pattern in use.
    pub transfer: HttpTransfer,
    /// The player is waiting for data that the source is not delivering, and the proxy keeps
    /// asking: an outage or an expired link. It clears once bytes flow again.
    pub reconnecting: bool,
}

/// Warm-up status for one source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaWarmResult {
    /// True if probing succeeded.
    pub ready: bool,
    /// Sanitized probe failure.
    pub error: Option<MediaError>,
    /// True during the two-minute unreachable hold.
    pub unreachable: bool,
}

/// Playback URL and lifetime controls; Debug never includes URL or token.
pub struct SessionHandle {
    /// Loopback URL passed to MPV.
    pub url: String,
    session: Arc<Session>,
    registry: std::sync::Weak<Shared>,
    token: String,
}
impl fmt::Debug for SessionHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionHandle([REDACTED])")
    }
}
impl SessionHandle {
    /// Feeds player measurements and updates upstream demand.
    pub fn set_read_ahead(&self, sample: BufferingSample) {
        self.session.set_read_ahead(sample);
    }
    /// Limit new range requests while the window is hidden.
    pub fn set_background(&self, background: bool) {
        lock(&self.session.state).background = background;
        self.session.capacity.notify_waiters();
        self.session.schedule();
    }
    /// The player showed the first frame: from now on an outage is waited out, never failed.
    pub fn played(&self) {
        lock(&self.session.state).played = true;
    }
    /// Returns diagnostics for this session.
    pub fn stats(&self) -> MediaProxyStats {
        self.session.stats()
    }
    /// When the lines of the film's own subtitles show, from what the player already has.
    /// Fetches nothing: an index nobody read yet is [`Unreadable::NotHeld`].
    pub async fn own_subtitles(&self) -> Result<Vec<EmbeddedTrack>, Unreadable> {
        let session = self.session.clone();
        let size = lock(&session.state).size.ok_or(Unreadable::NotHeld)?;
        // A large index takes long enough to parse to hold up other downloads.
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            runtime.block_on(embedded::read_index(size, |range| session.held(range)))
        })
        .await
        .unwrap_or(Err(Unreadable::Malformed))
    }
    /// Aborts transfers and explicitly removes this session's cache entries.
    pub async fn close(&self) {
        if let Some(registry) = self.registry.upgrade() {
            lock(&registry.sessions).remove(&self.token);
        }
        self.session.close().await;
    }
}

pub(super) struct Shared {
    sessions: Mutex<std::collections::HashMap<String, Arc<Session>>>,
    host: String,
    stop: watch::Sender<bool>,
}
struct Warmed {
    source: MediaSource,
    session: Arc<Session>,
    expires: tokio::time::Instant,
}

/// Ephemeral IPv4 loopback listener, owning every connection and transfer task.
pub struct MediaProxy {
    shared: Arc<Shared>,
    accept: Option<JoinHandle<()>>,
    cache: MediaCache,
    fetch: Arc<dyn MediaFetch>,
    resolver: Option<Arc<dyn MediaResolver>>,
    options: ProxyOptions,
    warmed: Option<Warmed>,
    warm_timer: Option<JoinHandle<()>>,
    observer: Arc<Mutex<Option<EventSink>>>,
}

impl MediaProxy {
    /// Starts the production rustls transport on 127.0.0.1 port zero.
    pub async fn start(
        options: ProxyOptions,
        resolver: Option<Arc<dyn MediaResolver>>,
    ) -> Result<Self, MediaError> {
        Self::with_fetch(options, Arc::new(HttpMediaFetch::new()?), resolver).await
    }
    /// Starts with an injected upstream for isolated tests or host integration.
    pub async fn with_fetch(
        options: ProxyOptions,
        fetch: Arc<dyn MediaFetch>,
        resolver: Option<Arc<dyn MediaResolver>>,
    ) -> Result<Self, MediaError> {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|_| MediaError::Transport)?;
        let port = listener
            .local_addr()
            .map_err(|_| MediaError::Transport)?
            .port();
        let cache = MediaCache::open(options.cache.clone()).await?;
        let (stop, _) = watch::channel(false);
        let shared = Arc::new(Shared {
            sessions: Default::default(),
            host: format!("127.0.0.1:{port}"),
            stop,
        });
        let accept = tokio::spawn(server::accept(
            listener,
            shared.clone(),
            options.shutdown_timeout,
        ));
        Ok(Self {
            shared,
            accept: Some(accept),
            cache,
            fetch,
            resolver,
            options,
            warmed: None,
            warm_timer: None,
            observer: Arc::new(Mutex::new(None)),
        })
    }
    fn session(
        &self,
        source: MediaSource,
        resolver: Option<Arc<dyn MediaResolver>>,
    ) -> Result<Arc<Session>, MediaError> {
        Session::new(
            source,
            self.fetch.clone(),
            resolver.or_else(|| self.resolver.clone()),
            self.cache.clone(),
            &self.options,
            self.observer.clone(),
        )
    }
    /// Replaces prior playback, adopting a matching unexpired warm-up.
    pub async fn create_session(
        &mut self,
        source: MediaSource,
    ) -> Result<SessionHandle, MediaError> {
        self.create_session_with_resolver(source, None).await
    }

    /// Bind link refresh to this selection only. A prewarmed session may
    /// belong to a different installation, even for the same initial URL.
    pub async fn create_session_with_resolver(
        &mut self,
        source: MediaSource,
        resolver: Option<Arc<dyn MediaResolver>>,
    ) -> Result<SessionHandle, MediaError> {
        if *self.shared.stop.borrow() {
            return Err(MediaError::Closed);
        }
        let previous: Vec<_> = lock(&self.shared.sessions)
            .drain()
            .map(|(_, session)| session)
            .collect();
        for session in previous {
            session.close().await;
        }
        let adopted = resolver.is_none()
            && self.warmed.as_ref().is_some_and(|warm| {
                warm.source == source && tokio::time::Instant::now() < warm.expires
            });
        let session = if adopted {
            if let Some(timer) = self.warm_timer.take() {
                timer.abort();
                let _ = timer.await;
            }
            self.warmed
                .take()
                .map(|warm| warm.session)
                .ok_or(MediaError::Closed)?
        } else {
            self.discard_warm().await;
            self.session(source, resolver)?
        };
        let token = token()?;
        lock(&self.shared.sessions).insert(token.clone(), session.clone());
        Ok(SessionHandle {
            url: format!("http://{}/media/{token}", self.shared.host),
            session,
            registry: Arc::downgrade(&self.shared),
            token,
        })
    }
    /// Warms the first three chunks and the tail; keeps at most one source for ten minutes.
    pub async fn warm(&mut self, source: MediaSource) -> Result<MediaWarmResult, MediaError> {
        if *self.shared.stop.borrow() {
            return Err(MediaError::Closed);
        }
        if !self
            .warmed
            .as_ref()
            .is_some_and(|warm| warm.source == source && tokio::time::Instant::now() < warm.expires)
        {
            self.discard_warm().await;
            let session = self.session(source.clone(), None)?;
            let expires = tokio::time::Instant::now() + Duration::from_secs(600);
            let weak = Arc::downgrade(&session);
            self.warm_timer = Some(tokio::spawn(async move {
                tokio::time::sleep_until(expires).await;
                if let Some(session) = weak.upgrade() {
                    session.close().await;
                }
            }));
            self.warmed = Some(Warmed {
                source,
                session,
                expires,
            });
        }
        match &self.warmed {
            Some(warm) => {
                let result = warm.session.warm().await;
                warm.session.emit(MediaProxyEvent::Warm {
                    ready: result.ready,
                    error: result.error.clone(),
                });
                Ok(result)
            }
            None => Err(MediaError::Closed),
        }
    }
    async fn discard_warm(&mut self) {
        if let Some(timer) = self.warm_timer.take() {
            timer.abort();
            let _ = timer.await;
        }
        if let Some(warm) = self.warmed.take() {
            warm.session.close().await;
        }
    }
    /// Stops accepting, cancels upstream work, bounds connection drain and deletes owned cache.
    pub async fn close(&mut self) {
        self.shared.stop.send_replace(true);
        self.discard_warm().await;
        let sessions: Vec<_> = lock(&self.shared.sessions)
            .drain()
            .map(|(_, session)| session)
            .collect();
        for session in sessions {
            session.close().await;
        }
        if let Some(accept) = self.accept.take() {
            let _ = accept.await;
        }
        self.cache.close().await;
    }
    /// Current shared cache budget accounting.
    pub fn cache_stats(&self) -> CacheStats {
        self.cache.stats()
    }
    /// Installs structured diagnostics for existing and future sessions.
    pub fn set_event_sink(&self, sink: Option<EventSink>) {
        *lock(&self.observer) = sink;
    }
    /// Whether this proxy can be reused with the requested playback settings.
    pub fn matches_options(&self, options: &ProxyOptions) -> bool {
        &self.options == options
    }
}
impl Drop for MediaProxy {
    fn drop(&mut self) {
        self.shared.stop.send_replace(true);
        if let Some(accept) = self.accept.take() {
            accept.abort();
        }
        if let Some(timer) = self.warm_timer.take() {
            timer.abort();
        }
        if let Some(warm) = self.warmed.take() {
            warm.session.stop();
        }
        for (_, session) in lock(&self.shared.sessions).drain() {
            session.stop();
        }
        self.cache.close_now();
    }
}

#[cfg(test)]
mod tests;
