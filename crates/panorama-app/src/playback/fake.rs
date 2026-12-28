use super::{
    backend::{Backend, Playback},
    health::LinkHealth,
    host::Command,
    model::PlaybackError,
    picture::{Recovery, Setup},
    selection::PlaybackSelection,
    subtitle_timing::{Change, Timing, Why},
};
use futures::future::BoxFuture;
#[cfg(test)]
use panorama_core::media::fetch::MediaSource;
use panorama_core::torrent::{CancellationToken, TorrentState, TorrentStats};
use panorama_mpv::{CacheState, PlayerEvent, RawWindow, Track, TrackKind};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::Duration,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FixtureState {
    Preparing,
    Loading,
    Buffering,
    Error,
    Ended,
    Ready,
    /// Buffering with a slow link, so the wait estimate shows.
    Waiting,
    /// Ready after a stall on a link slower than the source.
    Heavy,
    /// Ready with an English text subtitle track selected.
    Subtitled,
    /// Ready with an addon's Indonesian subtitle selected, its timing at this point.
    Timed(Option<Timing>),
    /// Ready during a chapter named as the intro.
    Intro,
    /// Ready with an image (PGS) subtitle track selected.
    Bitmap,
    /// A torrent still looking for peers, with nothing known yet.
    FindingPeers,
    /// A torrent with peers whose first bytes are loading.
    LoadingStats,
    /// A torrent nobody is sharing.
    NoPeers,
    /// Buffering mid-film while the proxy waits out an outage of the source.
    Reconnecting,
}

/// What a corrected track shows here.
const FIXED: Timing = Timing::Fixed(Change::Moved {
    millis: -2_400,
    speed: false,
});

impl FixtureState {
    /// States that play a torrent source.
    pub fn is_torrent(self) -> bool {
        matches!(
            self,
            Self::FindingPeers | Self::LoadingStats | Self::NoPeers
        )
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "waiting" => Some(Self::Waiting),
            "reconnecting" => Some(Self::Reconnecting),
            "heavy" => Some(Self::Heavy),
            "preparing" => Some(Self::Preparing),
            "loading" => Some(Self::Loading),
            "buffering" => Some(Self::Buffering),
            "error" => Some(Self::Error),
            "ended" => Some(Self::Ended),
            "ready" => Some(Self::Ready),
            "intro" => Some(Self::Intro),
            "subtitled" => Some(Self::Subtitled),
            "timing" => Some(Self::Timed(None)),
            "timing-checking" => Some(Self::Timed(Some(Timing::Checking))),
            "timing-fixed" => Some(Self::Timed(Some(FIXED))),
            "timing-unread" => Some(Self::Timed(Some(Timing::Unfixed(Why::Unread)))),
            "timing-short" => Some(Self::Timed(Some(Timing::Unfixed(Why::TooLittle)))),
            "timing-unsure" => Some(Self::Timed(Some(Timing::Unfixed(Why::Unsure)))),
            "bitmap" => Some(Self::Bitmap),
            "finding-peers" => Some(Self::FindingPeers),
            "loading-stats" => Some(Self::LoadingStats),
            "no-peers" => Some(Self::NoPeers),
            _ => None,
        }
    }
}

pub struct Script {
    pub delay: Duration,
    pub ignore_cancel: bool,
    pub error: Option<PlaybackError>,
    pub events: Vec<PlayerEvent>,
    pub torrent: Option<TorrentStats>,
    /// Why loading into the player fails.
    pub refused: Option<PlaybackError>,
    /// Whether the proxy is waiting out an outage of the source; set while the play runs.
    pub reconnecting: Arc<AtomicBool>,
    /// Whether the source's link is dead; set while the play runs.
    pub link_dead: Arc<AtomicBool>,
    /// Whether the film's own subtitles can be read.
    pub comparable: bool,
    /// It plays as a file on this computer.
    pub local: bool,
}

impl Default for Script {
    fn default() -> Self {
        Self {
            delay: Duration::ZERO,
            ignore_cancel: false,
            error: None,
            events: vec![
                PlayerEvent::Duration(Some(600.0)),
                PlayerEvent::TimePos(Some(1.0)),
                PlayerEvent::PlaybackRestart,
            ],
            torrent: None,
            refused: None,
            reconnecting: Arc::default(),
            link_dead: Arc::default(),
            comparable: false,
            local: false,
        }
    }
}

pub struct FakeBackend {
    state: Option<FixtureState>,
    pub scripts: Mutex<VecDeque<Script>>,
    pub log: Arc<Mutex<Vec<String>>>,
    /// Renderers reported as failed.
    pub failed: Mutex<Vec<crate::performance::Renderer>>,
    /// Times the hardware decoder was reported as hung.
    pub hung: std::sync::atomic::AtomicUsize,
    /// Events a test hands the open player, delivered on its next poll.
    #[cfg(test)]
    pub feed: Arc<Mutex<Vec<PlayerEvent>>>,
    /// Times an open player was asked for its events.
    #[cfg(test)]
    pub asked: Arc<std::sync::atomic::AtomicUsize>,
    /// What the open player tells of new events, for a test that feeds it some.
    #[cfg(test)]
    pub wake: Arc<Mutex<Option<Arc<tokio::sync::Notify>>>>,
    /// What was asked to be opened ahead, and what calls it off.
    #[cfg(test)]
    pub preloads: Mutex<Vec<(MediaSource, CancellationToken)>>,
}

impl FakeBackend {
    pub fn new(state: Option<FixtureState>) -> Self {
        Self {
            state,
            scripts: Mutex::new(VecDeque::new()),
            log: Arc::default(),
            failed: Mutex::default(),
            hung: Default::default(),
            #[cfg(test)]
            feed: Arc::default(),
            #[cfg(test)]
            asked: Arc::default(),
            #[cfg(test)]
            wake: Arc::default(),
            #[cfg(test)]
            preloads: Mutex::default(),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Backend for FakeBackend {
    #[cfg(test)]
    fn preload(
        self: Arc<Self>,
        source: MediaSource,
        _resuming: bool,
        cancel: CancellationToken,
    ) -> BoxFuture<'static, ()> {
        lock(&self.preloads).push((source, cancel));
        Box::pin(async {})
    }
    fn resolve(
        self: Arc<Self>,
        _selection: PlaybackSelection,
        cancel: CancellationToken,
    ) -> BoxFuture<'static, Result<Box<dyn Playback>, PlaybackError>> {
        Box::pin(async move {
            if matches!(
                self.state,
                Some(FixtureState::Preparing | FixtureState::FindingPeers)
            ) {
                cancel.cancelled().await;
                return Err(PlaybackError::SourceUnavailable);
            }
            let script = lock(&self.scripts).pop_front().unwrap_or_default();
            if script.ignore_cancel {
                tokio::time::sleep(script.delay).await;
            } else {
                tokio::select! {
                    _ = tokio::time::sleep(script.delay) => {},
                    _ = cancel.cancelled() => return Err(PlaybackError::SourceUnavailable),
                }
            }
            if self.state == Some(FixtureState::NoPeers) {
                return Err(PlaybackError::NoPeers);
            }
            if let Some(error) = script.error {
                return Err(error);
            }
            let mut events = script.events;
            if let Some(state) = self.state {
                events = match state {
                    FixtureState::Loading => vec![],
                    FixtureState::Error => {
                        vec![PlayerEvent::Error(panorama_mpv::MpvError::Loading)]
                    }
                    FixtureState::Preparing
                    | FixtureState::FindingPeers
                    | FixtureState::LoadingStats
                    | FixtureState::NoPeers => vec![],
                    _ => vec![
                        PlayerEvent::HwdecCurrent(Some("no".into())),
                        PlayerEvent::VideoOutput(Some("gpu-next".into())),
                        PlayerEvent::Duration(Some(6100.0)),
                        PlayerEvent::TimePos(Some(1200.0)),
                        PlayerEvent::PlaybackRestart,
                        PlayerEvent::TrackList(fixture_tracks(match state {
                            FixtureState::Subtitled => Some(5),
                            FixtureState::Timed(_) => Some(9),
                            FixtureState::Bitmap => Some(8),
                            _ => None,
                        })),
                        PlayerEvent::AudioDeviceList(fixture_devices()),
                        PlayerEvent::DemuxerCacheState(CacheState {
                            buffered_seconds: Some(180.0),
                            cache_end_seconds: Some(1380.0),
                            ..Default::default()
                        }),
                    ],
                };
                match state {
                    FixtureState::Buffering
                    | FixtureState::Waiting
                    | FixtureState::Reconnecting => {
                        events.push(PlayerEvent::PausedForCache(true));
                    }
                    FixtureState::Ended => {
                        events.push(PlayerEvent::TimePos(Some(6099.0)));
                        events.push(PlayerEvent::EofReached(true));
                    }
                    FixtureState::Intro => {
                        let chapter = |time, title: &str| panorama_mpv::Chapter {
                            time,
                            title: Some(title.into()),
                        };
                        events.push(PlayerEvent::Chapters(vec![
                            chapter(1180.0, "Intro"),
                            chapter(1270.0, "Part 1"),
                        ]));
                    }
                    FixtureState::Heavy => {
                        // A stall only counts once this load has moved.
                        events.push(PlayerEvent::TimePos(Some(1201.0)));
                        for _ in 0..3 {
                            events.push(PlayerEvent::PausedForCache(true));
                            events.push(PlayerEvent::PausedForCache(false));
                        }
                    }
                    _ => {}
                }
                if matches!(state, FixtureState::Waiting | FixtureState::Heavy) {
                    let buffered = if state == FixtureState::Waiting {
                        0.0
                    } else {
                        1.0
                    };
                    let samples = if state == FixtureState::Waiting {
                        3
                    } else {
                        10
                    };
                    events.extend((0..samples).map(|_| {
                        PlayerEvent::DemuxerCacheState(CacheState {
                            buffered_seconds: Some(buffered),
                            cache_end_seconds: Some(1200.0 + buffered),
                            ..Default::default()
                        })
                    }));
                }
            }
            let link = matches!(
                self.state,
                Some(FixtureState::Waiting | FixtureState::Heavy)
            )
            .then_some(LinkHealth {
                source_mbps: Some(8.4),
                download_mbps: Some(2.1),
                transfer_demanded: Some(true),
                held_seconds: 0.0,
                wait_for: None,
            });
            let torrent = script.torrent.or_else(|| {
                (self.state == Some(FixtureState::LoadingStats))
                    .then(|| stats(TorrentState::Streaming, 7, 1_800_000))
            });
            let playback: Box<dyn Playback> = Box::new(FakePlayback {
                events,
                timings: match self.state {
                    Some(FixtureState::Timed(Some(timing))) => vec![(9, Some(timing))],
                    _ => vec![],
                },
                comparable: script.comparable || matches!(self.state, Some(FixtureState::Timed(_))),
                local: script.local,
                link,
                torrent,
                refused: script.refused,
                reconnecting: {
                    let reconnecting = script.reconnecting;
                    if self.state == Some(FixtureState::Reconnecting) {
                        reconnecting.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    reconnecting
                },
                link_dead: script.link_dead,
                log: self.log.clone(),
                #[cfg(test)]
                feed: self.feed.clone(),
                #[cfg(test)]
                asked: self.asked.clone(),
                #[cfg(test)]
                wake: self.wake.clone(),
            });
            Ok(playback)
        })
    }

    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    fn renderer_failed(&self, renderer: crate::performance::Renderer) {
        lock(&self.failed).push(renderer);
    }

    fn decoder_hung(&self) {
        self.hung.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    fn link_interval(&self) -> Duration {
        if self.state.is_some() {
            Duration::ZERO
        } else {
            Duration::from_secs(1)
        }
    }
}

fn track(id: i64, kind: TrackKind, title: &str, lang: &str, codec: &str, selected: bool) -> Track {
    Track {
        id,
        kind,
        title: Some(title.into()),
        lang: Some(lang.into()),
        codec: Some(codec.into()),
        default: selected,
        forced: false,
        external: false,
        source: None,
        dolby_vision_profile: None,
        hearing_impaired: false,
        selected,
    }
}

fn fixture_devices() -> Vec<panorama_mpv::AudioDevice> {
    ["Speakers (Realtek Audio)", "HDMI (Living Room TV)"]
        .into_iter()
        .map(|description| panorama_mpv::AudioDevice {
            name: format!("wasapi/{}", description.len()),
            description: description.into(),
        })
        .collect()
}

fn fixture_tracks(subtitle: Option<i64>) -> Vec<Track> {
    let subtitle_track = |id, title: &str, lang: &str, codec: &str| {
        track(
            id,
            TrackKind::Subtitle,
            title,
            lang,
            codec,
            subtitle == Some(id),
        )
    };
    vec![
        track(1, TrackKind::Video, "Video", "", "hevc", true),
        track(1, TrackKind::Audio, "English", "eng", "eac3 5.1", true),
        track(
            2,
            TrackKind::Audio,
            "English Commentary",
            "eng",
            "aac stereo",
            false,
        ),
        track(3, TrackKind::Audio, "French", "fra", "ac3 5.1", false),
        track(4, TrackKind::Audio, "Japanese", "jpn", "aac stereo", false),
        subtitle_track(5, "English", "eng", "subrip"),
        subtitle_track(6, "English SDH", "eng", "subrip"),
        subtitle_track(7, "Indonesian", "ind", "subrip"),
        subtitle_track(8, "English", "eng", "hdmv_pgs_subtitle"),
    ]
    .into_iter()
    .chain(
        (9..18)
            .filter(|_| subtitle == Some(9))
            .map(|id: i64| Track {
                external: true,
                source: Some(id.unsigned_abs()),
                ..subtitle_track(id, "OpenSubtitles", "ind", "subrip")
            }),
    )
    .collect()
}

/// Torrent stats with the given state, live peers and download rate.
pub fn stats(state: TorrentState, peers_live: u32, download_bps: u64) -> TorrentStats {
    TorrentStats {
        peers_live,
        peers_connecting: 2,
        downloaded_bytes: 0,
        verified_bytes: 0,
        download_bps,
        upload_bps: 0,
        state,
        error: None,
    }
}

struct FakePlayback {
    events: Vec<PlayerEvent>,
    timings: Vec<(i64, Option<Timing>)>,
    comparable: bool,
    local: bool,
    link: Option<LinkHealth>,
    torrent: Option<TorrentStats>,
    refused: Option<PlaybackError>,
    reconnecting: Arc<AtomicBool>,
    link_dead: Arc<AtomicBool>,
    log: Arc<Mutex<Vec<String>>>,
    #[cfg(test)]
    feed: Arc<Mutex<Vec<PlayerEvent>>>,
    #[cfg(test)]
    asked: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(test)]
    wake: Arc<Mutex<Option<Arc<tokio::sync::Notify>>>>,
}

impl Playback for FakePlayback {
    fn setup(&mut self, recovery: Recovery) -> Setup {
        let setup = recovery.apply(Setup {
            renderer: crate::performance::Renderer::GpuNext,
            hardware: true,
        });
        if recovery.renderer.is_some() || recovery.software {
            lock(&self.log).push(format!(
                "setup:{}:{}",
                setup.renderer.mpv(),
                if setup.hardware {
                    "hardware"
                } else {
                    "software"
                }
            ));
        }
        setup
    }
    fn load(
        &mut self,
        _: Option<RawWindow>,
        _: u8,
        _: bool,
        _: bool,
        start: Option<f64>,
    ) -> Result<(), PlaybackError> {
        lock(&self.log).push(start.map_or_else(|| "load".into(), |start| format!("load@{start}")));
        self.refused.map_or(Ok(()), Err)
    }

    fn command(&mut self, command: &Command) -> Result<(), PlaybackError> {
        let label = match command {
            Command::SetPaused(paused) => format!("pause:{paused}"),
            Command::Seek(seconds) => format!("seek:{seconds}"),
            Command::SeekRelative(seconds) => format!("relative:{seconds}"),
            Command::SetVolume(volume) => format!("volume:{volume}"),
            Command::SetMuted(muted) => format!("mute:{muted}"),
            Command::Listen(on) => format!("listen:{on}"),
            Command::SetAudioDelay(ms) => format!("audio-delay:{ms}"),
            Command::SetSpeed(speed) => format!("speed:{speed}"),
            Command::SelectAudio(id) => format!("audio:{id}"),
            Command::SelectSubtitle(id) => format!("subtitle:{id:?}"),
            Command::MatchTiming(id) => {
                self.timings.push((*id, Some(FIXED)));
                format!("match-timing:{id}")
            }
            Command::UndoTiming(id) => {
                self.timings.push((*id, None));
                format!("undo-timing:{id}")
            }
            Command::Subtitles(setup) => format!(
                "subtitles:{}:{}",
                if setup.mpv_visible { "mpv" } else { "gpui" },
                setup.style.delay
            ),
            Command::AddSubtitles(files) => format!(
                "add-subtitles:{}",
                files
                    .iter()
                    .map(|file| file.lang.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            Command::Output(properties) => format!(
                "output:{}",
                properties
                    .iter()
                    .map(|(name, _)| *name)
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            _ => "command".into(),
        };
        lock(&self.log).push(label);
        Ok(())
    }

    // Its events are there when it opens; the host looks then, and after every command.
    fn wake_with(&mut self, _wake: Arc<tokio::sync::Notify>) {
        #[cfg(test)]
        lock(&self.wake).replace(_wake);
    }

    fn events(&mut self) -> Vec<PlayerEvent> {
        #[cfg(test)]
        self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        #[cfg_attr(not(test), allow(unused_mut))]
        let mut events = std::mem::take(&mut self.events);
        #[cfg(test)]
        events.append(&mut lock(&self.feed));
        events
    }
    fn cache(&self, _: &CacheState, _: u64, _: Option<f64>) -> Option<LinkHealth> {
        self.link
    }
    fn error(&self) -> Option<PlaybackError> {
        self.torrent
            .as_ref()
            .and_then(|stats| stats.error)
            .map(super::backend::torrent_error)
    }
    fn reconnecting(&self) -> bool {
        self.reconnecting.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn link_dead(&self) -> bool {
        self.link_dead.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn torrent(&self) -> Option<TorrentStats> {
        self.torrent.clone()
    }
    fn is_local(&self) -> bool {
        self.local
    }
    fn can_compare_subtitles(&self) -> bool {
        self.comparable
    }
    fn timings(&mut self) -> Vec<(i64, Option<Timing>)> {
        std::mem::take(&mut self.timings)
    }
    fn stop(&mut self) {
        lock(&self.log).push("mpv stop".into());
    }
    fn close_session(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async {
            lock(&self.log).push("session close".into());
        })
    }
    fn close_player(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            lock(&self.log).push("player close".into());
        })
    }
}
