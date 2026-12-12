use super::{
    health::LinkHealth,
    host::Command,
    model::PlaybackError,
    runtime::RuntimeProblem,
    selection::PlaybackSelection,
    source::{self, ResolvedSource},
};
use futures::future::BoxFuture;
use panorama_core::{
    media::{
        MediaError,
        policy::BufferingSample,
        proxy::{MediaProxy, SessionHandle},
    },
    torrent::{CancellationToken, TorrentEngine, TorrentError, TorrentStats, TorrentStream},
};
use panorama_mpv::{
    CacheState, MpvLibrary, Player, PlayerEvent, PlayerOptions, RawWindow, SeekMode,
};
use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    time::Duration,
};
use tokio::sync::{Mutex, OnceCell};
#[path = "backend_playback.rs"]
mod playback;
use playback::{NativePlayback, Transport};

pub trait Backend: Send + Sync + 'static {
    fn resolve(
        self: Arc<Self>,
        selection: PlaybackSelection,
        cancel: CancellationToken,
    ) -> BoxFuture<'static, Result<Box<dyn Playback>, PlaybackError>>;
    fn shutdown(&self) -> BoxFuture<'_, ()>;
    fn link_interval(&self) -> std::time::Duration {
        std::time::Duration::from_secs(1)
    }
}

pub trait Playback: Send {
    fn local_stream(&self) -> Option<&str> {
        None
    }
    fn load(
        &mut self,
        window: Option<RawWindow>,
        volume: u8,
        muted: bool,
        paused: bool,
        start: Option<f64>,
    ) -> Result<(), PlaybackError>;
    fn command(&mut self, command: &Command) -> Result<(), PlaybackError>;
    fn events(&mut self) -> Vec<PlayerEvent>;
    fn cache(&self, cache: &CacheState, now_ms: u64, duration: Option<f64>) -> Option<LinkHealth>;
    fn error(&self) -> Option<PlaybackError>;
    /// The torrent's stats, for a torrent source.
    fn torrent(&self) -> Option<TorrentStats> {
        None
    }
    fn stop(&mut self);
    fn close_session(&mut self) -> BoxFuture<'_, ()>;
    fn close_player(self: Box<Self>) -> BoxFuture<'static, ()>;
}

pub struct NativeBackend {
    services: std::sync::Weak<crate::services::Services>,
    file: Option<PathBuf>,
    diagnostics: bool,
    stats: OnceCell<Option<super::diagnostics::Diagnostics>>,
    library: OnceCell<MpvLibrary>,
    proxy: Mutex<Option<MediaProxy>>,
    torrent: Mutex<Option<Arc<TorrentEngine>>>,
}

impl NativeBackend {
    pub fn new(
        services: std::sync::Weak<crate::services::Services>,
        file: Option<PathBuf>,
        diagnostics: bool,
    ) -> Self {
        Self {
            services,
            file,
            diagnostics,
            stats: OnceCell::new(),
            library: OnceCell::new(),
            proxy: Mutex::new(None),
            torrent: Mutex::new(None),
        }
    }

    async fn library(&self) -> Result<MpvLibrary, PlaybackError> {
        self.library
            .get_or_try_init(|| async {
                tokio::task::spawn_blocking(super::runtime::load)
                    .await
                    .map_err(|_| PlaybackError::Runtime(RuntimeProblem::Missing))?
                    .map_err(PlaybackError::Runtime)
            })
            .await
            .cloned()
    }
}

impl Backend for NativeBackend {
    fn resolve(
        self: Arc<Self>,
        selection: PlaybackSelection,
        cancel: CancellationToken,
    ) -> BoxFuture<'static, Result<Box<dyn Playback>, PlaybackError>> {
        Box::pin(async move {
            let resolved = if self.file.is_none() {
                Some(source::resolve(
                    selection
                        .selected()
                        .ok_or(PlaybackError::SourceUnavailable)?,
                )?)
            } else {
                None
            };
            let services = self
                .services
                .upgrade()
                .ok_or(PlaybackError::SourceUnavailable)?;
            let library = self.library().await?;
            let (settings, cache_dir) = tokio::task::spawn_blocking({
                let services = services.clone();
                move || {
                    let settings = services.settings();
                    let dir = settings.available_cache_dir(&services.data_dir);
                    (settings, dir)
                }
            })
            .await
            .map_err(|_| PlaybackError::Unknown)?;
            if cancel.is_cancelled() {
                return Err(PlaybackError::SourceUnavailable);
            }
            let stats = self
                .stats
                .get_or_init(|| async {
                    services.addons.as_ref()?;
                    super::diagnostics::Diagnostics::start(services.data_dir.clone())
                })
                .await
                .clone();
            let (url, transport) = if let Some(file) = &self.file {
                let path = file.clone();
                let path = tokio::task::spawn_blocking(move || path.canonicalize())
                    .await
                    .map_err(|_| PlaybackError::SourceUnavailable)?
                    .map_err(|_| PlaybackError::SourceUnavailable)?;
                (path.to_string_lossy().into_owned(), Transport::File)
            } else {
                match resolved.ok_or(PlaybackError::SourceUnavailable)? {
                    ResolvedSource::Http(source) => {
                        let mut slot = self.proxy.lock().await;
                        if cancel.is_cancelled() {
                            return Err(PlaybackError::SourceUnavailable);
                        }
                        let options = settings.proxy_options(&cache_dir);
                        if slot
                            .as_ref()
                            .is_some_and(|proxy| !proxy.matches_options(&options))
                            && let Some(mut old) = slot.take()
                        {
                            old.close().await;
                        }
                        if slot.is_none() {
                            *slot = Some(
                                MediaProxy::start(options, None)
                                    .await
                                    .map_err(media_error)?,
                            );
                            if let (Some(proxy), Some(log)) = (slot.as_ref(), stats.clone()) {
                                proxy.set_event_sink(Some(Arc::new(move |event| log.proxy(event))));
                            }
                        }
                        if cancel.is_cancelled() {
                            return Err(PlaybackError::SourceUnavailable);
                        }
                        let session = slot
                            .as_mut()
                            .ok_or(PlaybackError::Network)?
                            .create_session_with_resolver(
                                source,
                                source::refresh(&services, &selection),
                            )
                            .await
                            .map_err(media_error)?;
                        (session.url.clone(), Transport::Http(session))
                    }
                    ResolvedSource::Torrent(source) => {
                        let options = settings.torrent_options(&cache_dir);
                        let engine = {
                            let mut slot = self.torrent.lock().await;
                            if cancel.is_cancelled() {
                                return Err(PlaybackError::SourceUnavailable);
                            }
                            if slot
                                .as_ref()
                                .is_some_and(|engine| !engine.matches_options(&options))
                                && let Some(old) = slot.take()
                            {
                                old.shutdown().await.map_err(torrent_error)?;
                            }
                            slot.get_or_insert_with(|| Arc::new(TorrentEngine::new(options)))
                                .clone()
                        };
                        let stream = engine
                            .open(source, cancel.clone())
                            .await
                            .map_err(torrent_error)?;
                        (stream.url.clone(), Transport::Torrent(stream))
                    }
                }
            };
            let fonts = services.data_dir.join("fonts");
            let fonts = tokio::task::spawn_blocking(move || {
                crate::assets::write_fonts(&fonts).map(|()| fonts)
            })
            .await
            .ok()
            .and_then(Result::ok);
            let playback: Box<dyn Playback> = Box::new(NativePlayback {
                library,
                hardware: settings.hardware,
                device: settings.device,
                fonts,
                url,
                transport,
                player: None,
                events: None,
                cancel,
                shutdown: false,
                diagnostics: self.diagnostics,
                stats,
                last_sample: std::cell::Cell::new(None),
                pending_seek: None,
                reported_time: false,
                close_started: None,
                subtitles_due: Vec::new(),
                file_loaded: false,
            });
            Ok(playback)
        })
    }

    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {
            if let Some(mut proxy) = self.proxy.lock().await.take() {
                proxy.close().await;
            }
            if let Some(engine) = self.torrent.lock().await.take() {
                let _ = engine.shutdown().await;
            }
        })
    }
}

fn media_error(error: MediaError) -> PlaybackError {
    match error {
        MediaError::Status(401 | 403 | 404 | 410)
        | MediaError::ResolverFailed
        | MediaError::ResolveLimit
        | MediaError::Representation(_) => PlaybackError::SourceExpired,
        MediaError::Status(429) => PlaybackError::RateLimited,
        MediaError::Status(500..=599) => PlaybackError::VideoServerUnavailable,
        MediaError::InvalidDestination => PlaybackError::SourceUnavailable,
        _ => PlaybackError::Network,
    }
}

pub(super) fn torrent_error(error: TorrentError) -> PlaybackError {
    match error {
        TorrentError::NoPeers | TorrentError::MetadataTimeout => PlaybackError::NoPeers,
        TorrentError::NoVideoFile => PlaybackError::NoVideoFile,
        TorrentError::Disk(_) => PlaybackError::TorrentCache,
        TorrentError::InvalidSource => PlaybackError::SourceUnavailable,
        _ => PlaybackError::Network,
    }
}

pub(super) async fn close(mut playback: Box<dyn Playback>) {
    playback.stop();
    playback.close_session().await;
    playback.close_player().await;
}

#[test]
fn provider_errors_are_distinct_from_link_loss() {
    assert_eq!(
        media_error(MediaError::Status(429)),
        PlaybackError::RateLimited
    );
    assert_eq!(
        media_error(MediaError::Status(503)),
        PlaybackError::VideoServerUnavailable
    );
    assert_eq!(media_error(MediaError::Transport), PlaybackError::Network);
}
