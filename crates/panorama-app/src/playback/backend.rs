use super::{
    health::LinkHealth,
    host::Command,
    model::PlaybackError,
    picture::{Recovery, Setup},
    report::{Recorder, Transport as Reported},
    runtime::RuntimeProblem,
    selection::PlaybackSelection,
    source::{self, ResolvedSource},
    subtitle_timing::SharedHistory,
};
use crate::party::share::Local;
use futures::future::BoxFuture;
use panorama_core::{
    media::{
        MediaError, Notice,
        fetch::{HttpMediaFetch, MediaSource},
        policy::BufferingSample,
        proxy::{MediaProxy, ProxyOptions, SessionHandle},
    },
    net::{Need, Play, Priority},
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
    /// Like `resolve`, but an HTTP source always plays through the loopback proxy, for
    /// handing the stream to another program without exposing the source URL.
    fn resolve_local(
        self: Arc<Self>,
        selection: PlaybackSelection,
        cancel: CancellationToken,
    ) -> BoxFuture<'static, Result<Box<dyn Playback>, PlaybackError>> {
        self.resolve(selection, cancel)
    }
    /// Opens `source` ahead of a likely play, which takes it over. Does nothing once `cancel`
    /// is cancelled, unless it has begun by then.
    fn preload(
        self: Arc<Self>,
        _source: MediaSource,
        _resuming: bool,
        _cancel: CancellationToken,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }
    fn shutdown(&self) -> BoxFuture<'_, ()>;
    /// What automatic source changes go by.
    fn taste(&self) -> crate::performance::Taste {
        Default::default()
    }
    /// `renderer` couldn't draw here, and the other one then could.
    fn renderer_failed(&self, _renderer: crate::performance::Renderer) {}
    /// The hardware decoder showed nothing here, and software decoding then did.
    fn decoder_hung(&self) {}
    /// A source dropped frames because `stage` couldn't keep up.
    fn strained(&self, _stage: crate::performance::Stage, _source: super::traits::Traits) {}
    fn link_interval(&self) -> std::time::Duration {
        std::time::Duration::from_secs(1)
    }
}

pub trait Playback: Send {
    /// How `load` draws, once it has been told what earlier players of this source ran into.
    fn setup(&mut self, recovery: Recovery) -> Setup;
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
    /// Calls for a look at `events` through `wake` whenever there are some, from `load` on.
    fn wake_with(&mut self, wake: Arc<tokio::sync::Notify>);
    /// Work beside the player runs, such as a subtitle's download, which announces no end:
    /// `events` is to be asked now and then until it is over.
    fn busy(&self) -> bool {
        false
    }
    fn cache(&self, cache: &CacheState, now_ms: u64, duration: Option<f64>) -> Option<LinkHealth>;
    fn error(&self) -> Option<PlaybackError>;
    /// The source stopped delivering and the proxy is asking again; the film waits.
    fn reconnecting(&self) -> bool {
        false
    }
    /// The host refuses this source's link for good and what is loaded runs out, so only
    /// another source carries the film on.
    fn link_dead(&self) -> bool {
        false
    }
    /// Another source takes over because this one's link is dead, for the log.
    fn moving_on(&self) {}
    /// It plays a file on this computer, whose end is always its own: no stream can break off.
    fn is_local(&self) -> bool {
        false
    }
    /// The first frame showed: from now on the source is waited for through an outage
    /// instead of given up on.
    fn played(&self) {}
    /// The torrent's stats, for a torrent source.
    fn torrent(&self) -> Option<TorrentStats> {
        None
    }
    /// Whether the film's own subtitles can be read to time an addon's by.
    fn can_compare_subtitles(&self) -> bool {
        false
    }
    /// How the subtitles whose timing the viewer had checked fared since the last call.
    fn timings(&mut self) -> Vec<(i64, Option<super::subtitle_timing::Timing>)> {
        vec![]
    }
    fn stop(&mut self);
    fn close_session(&mut self) -> BoxFuture<'_, ()>;
    fn close_player(self: Box<Self>) -> BoxFuture<'static, ()>;
}

pub struct NativeBackend {
    services: std::sync::Weak<crate::services::Services>,
    file: Option<PathBuf>,
    diagnostics: bool,
    /// Client for subtitles to correct; built on first use.
    client: Arc<OnceCell<Arc<HttpMediaFetch>>>,
    stats: OnceCell<Option<super::diagnostics::Diagnostics>>,
    library: OnceCell<MpvLibrary>,
    proxy: Mutex<Option<MediaProxy>>,
    /// Serves the file a watch party shares. It holds a friend's film in memory only.
    shared: Mutex<Option<MediaProxy>>,
    torrent: Mutex<Option<Arc<TorrentEngine>>>,
    /// The subtitles corrected so far, for when the same film plays again.
    corrected: SharedHistory,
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
            client: Default::default(),
            stats: OnceCell::new(),
            library: OnceCell::new(),
            proxy: Mutex::new(None),
            shared: Mutex::new(None),
            torrent: Mutex::new(None),
            corrected: Default::default(),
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

    async fn diagnostics(
        &self,
        services: &crate::services::Services,
    ) -> Option<super::diagnostics::Diagnostics> {
        self.stats
            .get_or_init(|| async {
                services.addons.as_ref()?;
                super::diagnostics::Diagnostics::start(services.data_dir.clone())
            })
            .await
            .clone()
    }

    /// Reports the path an HTTP source took to the player.
    fn proxied(&self, stats: Option<&super::diagnostics::Diagnostics>, record: &Recorder) {
        record.transport(Reported::Proxy);
        if self.diagnostics {
            crate::debug::log("player transport=proxy".into());
        }
        if let Some(log) = stats {
            log.transport("proxy");
        }
    }

    fn resolve_with(
        self: Arc<Self>,
        selection: PlaybackSelection,
        cancel: CancellationToken,
        record: Recorder,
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
            // Opening needs the network most, before the player can report.
            let network = self.file.is_none().then(|| services.network.play());
            let library = self.library().await?;
            let (settings, cache_dir) = settings(&services).await?;
            if cancel.is_cancelled() {
                return Err(PlaybackError::SourceUnavailable);
            }
            let stats = self.diagnostics(&services).await;
            let (url, transport) = if let Some(file) = &self.file {
                let path = file.clone();
                let path = tokio::task::spawn_blocking(move || path.canonicalize())
                    .await
                    .map_err(|_| PlaybackError::SourceUnavailable)?
                    .map_err(|_| PlaybackError::SourceUnavailable)?;
                record.transport(Reported::File);
                (path.to_string_lossy().into_owned(), Transport::File)
            } else {
                match resolved.ok_or(PlaybackError::SourceUnavailable)? {
                    ResolvedSource::Http(source) => {
                        self.proxied(stats.as_ref(), &record);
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
                        let proxy = started(&mut slot, options, &services, stats.clone())
                            .await
                            .map_err(media_error)?;
                        if cancel.is_cancelled() {
                            return Err(PlaybackError::SourceUnavailable);
                        }
                        let size = (selection.selected())
                            .and_then(|source| source.stream.behavior_hints.video_size);
                        let session = proxy
                            .create_session_with_resolver(
                                source,
                                source::refresh(&services, &selection),
                            )
                            .await
                            .map_err(media_error)?;
                        session.expect_size(size);
                        (session.url.clone(), Transport::Http(session))
                    }
                    ResolvedSource::Shared(source) => {
                        // Held across the match: only the shared file asked for may open, and a
                        // friend's proxy is made afresh so nothing of an earlier file is left.
                        let mut slot = self.shared.lock().await;
                        if let Some(mut old) = slot.take() {
                            old.close().await;
                        }
                        let open = match services
                            .shared_file()
                            .as_ref()
                            .filter(|local| local.source() == source)
                            .ok_or(PlaybackError::SourceUnavailable)?
                        {
                            Local::File { path, .. } => Err(path.clone()),
                            Local::Party(fetch) => Ok(fetch.clone()),
                        };
                        match open {
                            Err(path) => {
                                record.transport(Reported::File);
                                (path.to_string_lossy().into_owned(), Transport::File)
                            }
                            Ok(fetch) => {
                                record.transport(Reported::Proxy);
                                let options = settings.proxy_options(&cache_dir);
                                let proxy =
                                    slot.insert(fetch.proxy(options).await.map_err(media_error)?);
                                if cancel.is_cancelled() {
                                    return Err(PlaybackError::SourceUnavailable);
                                }
                                let session =
                                    proxy.create_session(source).await.map_err(media_error)?;
                                (session.url.clone(), Transport::Http(session))
                            }
                        }
                    }
                    ResolvedSource::Torrent(torrent) => {
                        record.transport(Reported::Torrent);
                        let source = match source::episode(&selection) {
                            Some((season, number)) => {
                                torrent.for_episode(season, number).with_absolute(
                                    panorama_core::addons::absolute_number(
                                        &selection.film.episodes,
                                        &selection.video_id,
                                    ),
                                    selection
                                        .film
                                        .episodes
                                        .iter()
                                        .filter(|episode| {
                                            episode.season == season && episode.numbered
                                        })
                                        .map(|episode| episode.number)
                                        .max(),
                                )
                            }
                            None => torrent,
                        };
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
            let shaders = services.data_dir.join("cache").join("shaders");
            let shaders = tokio::task::spawn_blocking(move || {
                std::fs::create_dir_all(&shaders).map(|()| shaders)
            })
            .await
            .ok()
            .and_then(Result::ok)
            .filter(|dir| dir.is_absolute());
            let output = tokio::task::spawn_blocking({
                let services = services.clone();
                move || super::prefs::load(services.store.as_deref()).output.video
            })
            .await
            .map_err(|_| PlaybackError::Unknown)?;
            let (setup, detail) = services.performance.setup(output);
            let playback: Box<dyn Playback> = Box::new(NativePlayback {
                library,
                setup: Setup {
                    hardware: settings.hardware && setup.hardware,
                    ..setup
                },
                detail,
                compatible_video: settings.compatible_video,
                video_buffer: playback::video_buffer(
                    &transport,
                    services.performance.decision().video_buffer(),
                ),
                buffer_limits: None,
                opening: Default::default(),
                refill: Default::default(),
                services: self.services.clone(),
                device: settings.device,
                fonts,
                shaders,
                url,
                transport,
                player: None,
                events: None,
                wake: None,
                cancel,
                shutdown: false,
                diagnostics: self.diagnostics,
                stats,
                record,
                last_sample: std::cell::Cell::new(None),
                pending_seek: None,
                reported_time: false,
                close_started: None,
                output: Default::default(),
                subtitles_due: Vec::new(),
                timings: Default::default(),
                downloads: Default::default(),
                served: Default::default(),
                recognising: None,
                corrected: self.corrected.clone(),
                client: self.client.clone(),
                file_loaded: false,
                network,
                torrent_pace: (std::env::var("PANORAMA_PACE_TORRENTS").as_deref() != Ok("0"))
                    .then(Default::default),
            });
            Ok(playback)
        })
    }
}

/// The user's settings, and where the cache goes by them.
async fn settings(
    services: &Arc<crate::services::Services>,
) -> Result<(crate::settings_prefs::Settings, PathBuf), PlaybackError> {
    let services = services.clone();
    tokio::task::spawn_blocking(move || {
        let settings = services.settings();
        let dir = settings.available_cache_dir(&services.data_dir);
        (settings, dir)
    })
    .await
    .map_err(|_| PlaybackError::Unknown)
}

/// The proxy in `slot`, started with `options` if there is none.
async fn started<'a>(
    slot: &'a mut Option<MediaProxy>,
    options: ProxyOptions,
    services: &crate::services::Services,
    log: Option<super::diagnostics::Diagnostics>,
) -> Result<&'a mut MediaProxy, MediaError> {
    if slot.is_none() {
        let proxy = MediaProxy::start(options, None).await?;
        let reports = services.reports.clone();
        proxy.set_event_sink(Some(Arc::new(move |event| {
            reports.current().proxy(&event);
            if let Some(log) = &log {
                log.proxy(event);
            }
        })));
        *slot = Some(proxy);
    }
    slot.as_mut().ok_or(MediaError::Closed)
}

impl Backend for NativeBackend {
    fn resolve(
        self: Arc<Self>,
        selection: PlaybackSelection,
        cancel: CancellationToken,
    ) -> BoxFuture<'static, Result<Box<dyn Playback>, PlaybackError>> {
        let record = self
            .services
            .upgrade()
            .map(|services| services.reports.current())
            .unwrap_or_default();
        self.resolve_with(selection, cancel, record)
    }

    fn resolve_local(
        self: Arc<Self>,
        selection: PlaybackSelection,
        cancel: CancellationToken,
    ) -> BoxFuture<'static, Result<Box<dyn Playback>, PlaybackError>> {
        // Another program plays this, and reports nothing back.
        self.resolve_with(selection, cancel, Recorder::default())
    }

    fn preload(
        self: Arc<Self>,
        source: MediaSource,
        resuming: bool,
        cancel: CancellationToken,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let Some(services) = self.services.upgrade().filter(|_| self.file.is_none()) else {
                return;
            };
            // A guess: it waits while the film playing starts or runs low.
            let guess = services.network.class(Priority::Speculative);
            let _permit = tokio::select! {
                () = cancel.cancelled() => return,
                permit = guess.admit() => permit,
            };
            // The profile may have changed while it waited.
            if services.performance.decision().hover() == crate::performance::Hover::Off {
                return;
            }
            let Ok((settings, cache_dir)) = settings(&services).await else {
                return;
            };
            let options = settings.proxy_options(&cache_dir);
            let stats = self.diagnostics(&services).await;
            let warming = {
                let mut slot = self.proxy.lock().await;
                // The film playing keeps the proxy it opened with, whatever changed since.
                let outdated =
                    (slot.as_ref()).is_some_and(|proxy| !proxy.matches_options(&options));
                if cancel.is_cancelled() || outdated {
                    return;
                }
                let Ok(proxy) = started(&mut slot, options, &services, stats).await else {
                    return;
                };
                proxy.warm(source, resuming).await
            };
            // Play takes the session over while this runs, so the proxy is free by now.
            if let Ok(warming) = warming {
                warming.await;
            }
        })
    }

    fn taste(&self) -> crate::performance::Taste {
        self.services
            .upgrade()
            .map(|services| services.taste())
            .unwrap_or_default()
    }

    fn renderer_failed(&self, renderer: crate::performance::Renderer) {
        if let Some(services) = self.services.upgrade() {
            services.performance.renderer_failed(renderer);
            services.keep_fallback();
        }
    }

    fn decoder_hung(&self) {
        if let Some(services) = self.services.upgrade() {
            services.performance.decoder_hung();
            services.keep_fallback();
        }
    }

    fn strained(&self, stage: crate::performance::Stage, source: super::traits::Traits) {
        if let Some(services) = self.services.upgrade() {
            services.performance.strained(stage, source);
        }
    }

    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {
            if let Some(mut proxy) = self.proxy.lock().await.take() {
                proxy.close().await;
            }
            if let Some(mut proxy) = self.shared.lock().await.take() {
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
        MediaError::Notice(Notice::NotReady) => PlaybackError::SourceNotReady,
        MediaError::Notice(Notice::Limited) => PlaybackError::RateLimited,
        MediaError::Notice(Notice::ServerError) => PlaybackError::VideoServerUnavailable,
        MediaError::Notice(Notice::Account) => PlaybackError::Account,
        MediaError::Notice(Notice::Unavailable) => PlaybackError::SourceUnavailable,
        refused if refused.link_refused() => PlaybackError::SourceExpired,
        MediaError::ResolverFailed | MediaError::ResolveLimit | MediaError::Representation(_) => {
            PlaybackError::SourceExpired
        }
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
        TorrentError::EpisodeNotFound => PlaybackError::EpisodeNotFound,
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
    assert_eq!(
        media_error(MediaError::Status(400)),
        PlaybackError::SourceExpired
    );
    assert_eq!(
        media_error(MediaError::Notice(Notice::Account)),
        PlaybackError::Account
    );
    assert_eq!(media_error(MediaError::Transport), PlaybackError::Network);
}
