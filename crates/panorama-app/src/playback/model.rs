use super::runtime::RuntimeProblem;
pub use super::selection::SourceRef;
use super::subtitle_timing::Timing;
pub use super::torrent_ui::TorrentHealth;
use panorama_mpv::{EndReason, MpvError, PlayerEvent, SoundProblem, TrackKind};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    ResolvingSource,
    LoadingVideo,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaybackError {
    /// libmpv could not be loaded.
    Runtime(RuntimeProblem),
    /// None of the addons had a playable source for the film.
    NoSource,
    /// A party guest has copies, but none certain to be the host's.
    ChooseCopy,
    SourceUnavailable,
    SourceExpired,
    /// The provider is still fetching the file.
    SourceNotReady,
    /// The debrid account is unpaid or expired, or its key was refused.
    Account,
    RateLimited,
    VideoServerUnavailable,
    NoPeers,
    NoVideoFile,
    EpisodeNotFound,
    /// The torrent cache could not be used (disk full or unwritable).
    TorrentCache,
    Network,
    Decode,
    /// Neither renderer could open on this computer.
    VideoOutput,
    Unknown,
}

impl PlaybackError {
    pub fn message(&self) -> &'static str {
        match self {
            Self::Runtime(problem) => problem.message(),
            Self::NoSource => "None of your addons has a playable source for this film.",
            Self::ChooseCopy => {
                "Couldn't get the host's copy on your account. Choose another to watch with the party."
            }
            Self::SourceUnavailable => "This source could not be played. Try another source.",
            Self::RateLimited => {
                "The video provider is limiting requests. Wait a moment or choose another source."
            }
            Self::VideoServerUnavailable => {
                "The video server is temporarily unavailable. Try another source."
            }
            Self::SourceExpired => "This source has expired. Try another source.",
            Self::SourceNotReady => {
                "Your provider is still getting this source ready. Try another source, or come back in a few minutes."
            }
            Self::Account => "Check your debrid subscription or key.",
            Self::NoPeers => "No one is sharing this torrent right now. Try another source.",
            Self::NoVideoFile => "This source does not contain a video. Try another source.",
            Self::EpisodeNotFound => {
                "This torrent does not say which file is this episode. Try another source."
            }
            Self::TorrentCache => {
                "Panorama couldn't use its torrent cache. Free some disk space or restart Panorama."
            }
            Self::Network => "The connection dropped. Check your connection and try again.",
            Self::Decode => "This video could not be played. Try another source.",
            Self::VideoOutput if cfg!(windows) => {
                "Panorama couldn't show video with this graphics driver. Update the driver, then try again."
            }
            Self::VideoOutput => "Panorama couldn't show video. Restart Panorama, then try again.",
            Self::Unknown => "Playback stopped unexpectedly. Try again.",
        }
    }
}

impl std::fmt::Display for PlaybackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}
impl std::error::Error for PlaybackError {}

impl From<MpvError> for PlaybackError {
    fn from(error: MpvError) -> Self {
        match error {
            MpvError::LibraryUnavailable => Self::Runtime(RuntimeProblem::Missing),
            MpvError::MissingSymbol | MpvError::IncompatibleApi => {
                Self::Runtime(RuntimeProblem::WrongVersion)
            }
            MpvError::UnsupportedPlatform => Self::Runtime(RuntimeProblem::Unsupported),
            MpvError::Loading => Self::SourceUnavailable,
            MpvError::NothingToPlay => Self::NoVideoFile,
            MpvError::VideoOutput => Self::VideoOutput,
            MpvError::Demuxer | MpvError::Output => Self::Decode,
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Idle,
    Preparing(Stage),
    Ready,
    Buffering,
    Ended,
    /// A torrent nobody is sharing; the player offers another source or more waiting.
    NoPeers,
    Error(PlaybackError),
}

#[derive(Clone, PartialEq)]
pub struct Track {
    pub id: i64,
    pub label: String,
    pub description: Option<String>,
    pub lang: Option<String>,
    pub codec: Option<String>,
    pub selected: bool,
    /// Added from a file (an addon's subtitles), not part of the video.
    pub external: bool,
    /// Which file an added track came from, as a fingerprint the same on every machine.
    pub source: Option<u64>,
}

impl std::fmt::Debug for Track {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Track")
            .field("id", &self.id)
            .field("selected", &self.selected)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq)]
pub struct PlaybackModel {
    pub status: Status,
    /// The host moved on from a failed or stuck source by itself; cleared by any source change.
    pub falling_back: bool,
    /// The source has gone [`super::host_events::STUCK_AFTER`] without a first frame and there is
    /// no other source to try; cleared by a source change or once it plays.
    pub slow: bool,
    /// The source stopped delivering mid-film (an outage or an expired link) and the proxy is
    /// asking again. Playback waits and carries on by itself; it is not a failure. Whatever
    /// mpv has buffered still plays, then it stalls as `Status::Buffering`.
    pub reconnecting: bool,
    pub has_reached_playable: bool,
    pub title: String,
    pub time: Option<f64>,
    pub duration: Option<f64>,
    pub paused: bool,
    pub volume: u8,
    pub muted: bool,
    pub buffered_until: Option<f64>,
    /// Media buffered ahead of the playhead (`demuxer-cache-duration`).
    pub cache_seconds: Option<f64>,
    /// Stalls after playback first became playable.
    pub rebuffers: u32,
    pub audio: Vec<Track>,
    pub subtitles: Vec<Track>,
    /// How the timing of a subtitle track fares, by its id, once the viewer asked.
    pub timings: std::collections::HashMap<i64, Timing>,
    /// Whether this source lets the film's own subtitles be read to time an addon's by.
    pub can_compare_subtitles: bool,
    /// The file's chapters, in order.
    pub chapters: Vec<panorama_mpv::Chapter>,
    /// The cue now showing, sanitized (`sub-text`).
    pub cue: Option<String>,
    /// Why a player asked to listen to this source can't.
    pub deaf: Option<SoundProblem>,
    /// Audio outputs mpv reported.
    pub devices: Vec<super::output::Device>,
    pub source: SourceRef,
    pub hwdec: Option<String>,
    /// mpv's renderer, and the frames it and the decoder dropped from this file.
    pub renderer: Option<String>,
    pub dropped: panorama_mpv::DroppedFrames,
    video_codec: Option<&'static str>,
    dolby_vision: Option<i64>,
    pub fullscreen: bool,
    /// Set from the start for a torrent source, then updated from the engine's stats.
    pub torrent: Option<TorrentHealth>,
    known_file: bool,
    eof_reached: bool,
    /// This load has advanced its position at least once.
    moved: bool,
    /// Where the last seek landed, until playback moves on after it.
    seek_from: Option<f64>,
    /// Where a seek was asked to go, until mpv restarts playback after it: until then its
    /// picture, position and cache may still describe where it was.
    seek_pending: Option<f64>,
    /// The newest cache mpv reported while a seek was pending, kept for when it lands.
    held_cache: Option<panorama_mpv::CacheState>,
    picture: Picture,
}

/// What the video surface shows. mpv reports a position before its first frame is up, and on
/// Windows the window is see-through wherever the surface has nothing on it.
#[derive(Clone, Copy, PartialEq)]
enum Picture {
    /// No frame yet since the player opened.
    Never,
    /// A new source is loading over an earlier one.
    Replacing,
    Shown,
}

#[derive(Clone, PartialEq)]
pub enum HostEvent {
    Resolving,
    Loading,
    Failed(PlaybackError),
    Mpv(PlayerEvent),
    SourceChanged(SourceRef),
    /// The host is trying the next ranked source after the previous one failed or stuck.
    FallingBack,
    /// The source is taking much longer than usual and nothing else is left to try.
    Slow,
    /// The proxy started or stopped waiting out an outage of the source.
    Reconnecting(bool),
    Closed,
    Volume(u8),
    Muted(bool),
    Seeked(f64),
    Link(super::health::LinkHealth),
    Torrent(TorrentHealth),
    /// What the file that plays is, for subtitles made for it; once per source.
    File(panorama_core::addons::VideoFile),
    /// How the timing of a subtitle track fares; `None` for as it came.
    Timing(i64, Option<Timing>),
    /// The film's own subtitles can be read from this source to time an addon's by.
    SubtitlesComparable,
}

impl std::fmt::Debug for HostEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Mpv(event) => f
                .debug_tuple("Mpv")
                .field(&std::mem::discriminant(event))
                .finish(),
            Self::Failed(error) => f.debug_tuple("Failed").field(error).finish(),
            Self::SourceChanged(source) => f.debug_tuple("SourceChanged").field(source).finish(),
            Self::Resolving => f.write_str("Resolving"),
            Self::Loading => f.write_str("Loading"),
            Self::FallingBack => f.write_str("FallingBack"),
            Self::Slow => f.write_str("Slow"),
            Self::Reconnecting(on) => f.debug_tuple("Reconnecting").field(on).finish(),
            Self::Closed => f.write_str("Closed"),
            Self::Volume(volume) => f.debug_tuple("Volume").field(volume).finish(),
            Self::Muted(muted) => f.debug_tuple("Muted").field(muted).finish(),
            Self::Seeked(seconds) => f.debug_tuple("Seeked").field(seconds).finish(),
            Self::Link(_) => f.write_str("Link"),
            Self::Torrent(health) => f.debug_tuple("Torrent").field(health).finish(),
            Self::File(_) => f.write_str("File"),
            Self::SubtitlesComparable => f.write_str("SubtitlesComparable"),
            Self::Timing(id, timing) => f.debug_tuple("Timing").field(id).field(timing).finish(),
        }
    }
}

impl PlaybackModel {
    /// A reported backend only counts once this source has displayed a frame.
    pub fn decoder_label(&self) -> Option<String> {
        if self.picture != Picture::Shown {
            return None;
        }
        let backend = self.decoder()?;
        Some(match self.video_codec {
            Some(codec) => format!("{backend} · {codec}"),
            None => backend.to_owned(),
        })
    }

    pub fn video_codec(&self) -> Option<&'static str> {
        self.video_codec
    }

    /// Profile 5 Dolby Vision has colours only GPU Next can read. The renderer that stands in for
    /// it shows them purple and green.
    pub fn wrong_colors(&self) -> bool {
        self.dolby_vision == Some(5)
            && self.renderer.as_deref() == Some(crate::performance::Renderer::Gpu.mpv())
    }

    /// The decoder mpv named, whether or not it has shown a frame.
    pub fn decoder(&self) -> Option<&'static str> {
        Some(match self.hwdec.as_deref()? {
            "no" => "Software (CPU)",
            "videotoolbox" => "VideoToolbox",
            "videotoolbox-copy" => "VideoToolbox (copy)",
            "d3d11va" => "D3D11VA",
            "d3d11va-copy" => "D3D11VA (copy)",
            "dxva2" => "DXVA2",
            "dxva2-copy" => "DXVA2 (copy)",
            "nvdec" => "NVDEC",
            "nvdec-copy" => "NVDEC (copy)",
            "vaapi" => "VA-API",
            "vaapi-copy" => "VA-API (copy)",
            "vulkan" => "Vulkan Video",
            "vulkan-copy" => "Vulkan Video (copy)",
            "" | "none" | "auto" | "auto-safe" => return None,
            _ => "Hardware",
        })
    }

    pub fn new(title: String, source: SourceRef) -> Self {
        Self {
            status: Status::Idle,
            falling_back: false,
            slow: false,
            reconnecting: false,
            has_reached_playable: false,
            title,
            time: None,
            duration: None,
            paused: false,
            volume: 100,
            muted: false,
            buffered_until: None,
            cache_seconds: None,
            rebuffers: 0,
            audio: vec![],
            subtitles: vec![],
            timings: Default::default(),
            can_compare_subtitles: false,
            chapters: vec![],
            cue: None,
            deaf: None,
            devices: vec![],
            source,
            hwdec: None,
            renderer: None,
            dropped: Default::default(),
            video_codec: None,
            dolby_vision: None,
            fullscreen: false,
            torrent: None,
            known_file: false,
            picture: Picture::Never,
            eof_reached: false,
            moved: false,
            seek_from: None,
            seek_pending: None,
            held_cache: None,
        }
    }

    /// This load's position has advanced at least once: frames are flowing.
    pub fn advancing(&self) -> bool {
        self.moved
    }

    /// A seek has not landed yet.
    pub fn seeking(&self) -> bool {
        self.seek_pending.is_some()
    }

    /// Where a seek that has not landed is going.
    pub fn seek_target(&self) -> Option<f64> {
        self.seek_pending
    }

    pub fn apply(&mut self, event: HostEvent) {
        match event {
            HostEvent::Resolving => {
                self.status = Status::Preparing(Stage::ResolvingSource);
                self.reconnecting = false;
                self.known_file = false;
                self.eof_reached = false;
                self.paused = false;
                self.time = None;
                self.duration = None;
                self.buffered_until = None;
                self.cache_seconds = None;
                self.rebuffers = 0;
                self.moved = false;
                self.seek_from = None;
                self.seek_pending = None;
                self.held_cache = None;
                self.audio.clear();
                self.subtitles.clear();
                self.timings.clear();
                self.can_compare_subtitles = false;
                self.chapters.clear();
                self.cue = None;
                self.deaf = None;
                self.hwdec = None;
                self.renderer = None;
                self.dropped = Default::default();
                self.video_codec = None;
                self.dolby_vision = None;
                self.torrent = None;
                if self.picture == Picture::Shown {
                    self.picture = Picture::Replacing;
                }
            }
            HostEvent::Loading => {
                self.known_file = true;
                self.status = Status::Preparing(Stage::LoadingVideo);
            }
            HostEvent::Failed(PlaybackError::NoPeers) => {
                self.reconnecting = false;
                self.status = Status::NoPeers;
            }
            HostEvent::Failed(error) => {
                self.reconnecting = false;
                self.status = Status::Error(error);
            }
            HostEvent::Reconnecting(on) => self.reconnecting = on,
            HostEvent::SourceChanged(source) => {
                self.source = source;
                self.falling_back = false;
                self.slow = false;
            }
            HostEvent::FallingBack => self.falling_back = true,
            HostEvent::Slow => self.slow = true,
            HostEvent::Closed => {
                let (title, source, fullscreen) =
                    (self.title.clone(), self.source, self.fullscreen);
                *self = Self::new(title, source);
                self.fullscreen = fullscreen;
            }
            HostEvent::Volume(volume) => self.volume = volume.min(100),
            HostEvent::Muted(muted) => self.muted = muted,
            HostEvent::Seeked(seconds) => {
                self.seek_from = Some(seconds);
                self.seek_pending = Some(seconds);
                self.held_cache = None;
                self.time = finite(Some(seconds));
                // What was cached ahead of the old spot says nothing about the new one.
                self.cache_seconds = Some(0.0);
                if self.known_file && self.time.is_some() && self.status == Status::Ended {
                    self.status = Status::Ready;
                }
            }
            HostEvent::Mpv(event) => self.mpv(event),
            HostEvent::Link(_) => {}
            HostEvent::Torrent(health) => self.torrent_health(health),
            HostEvent::File(_) => {}
            HostEvent::Timing(id, Some(timing)) => {
                self.timings.insert(id, timing);
            }
            HostEvent::Timing(id, None) => {
                self.timings.remove(&id);
            }
            HostEvent::SubtitlesComparable => self.can_compare_subtitles = true,
        }
        self.has_reached_playable |= matches!(
            self.status,
            Status::Ready | Status::Buffering | Status::Ended
        );
        if !matches!(self.status, Status::Preparing(_) | Status::Buffering) {
            self.slow = false;
        }
    }

    fn mpv(&mut self, event: PlayerEvent) {
        let live = self.known_file
            && !matches!(
                self.status,
                Status::Idle | Status::Error(_) | Status::NoPeers
            );
        match event {
            PlayerEvent::TimePos(value) => {
                let value = finite(value);
                if let (Some(before), Some(now)) = (self.time, value) {
                    if now != before {
                        self.moved = true;
                    }
                    if self.seek_from.is_some_and(|from| now > from + 0.25) {
                        self.seek_from = None;
                    }
                }
                self.time = value;
                if live && self.time.is_some() && matches!(self.status, Status::Preparing(_)) {
                    self.status = Status::Ready;
                }
            }
            // No restart follows a refused seek; playback carries on from where it was.
            PlayerEvent::SoundUnavailable(problem) => self.deaf = Some(problem),
            PlayerEvent::Sound { .. } => self.deaf = None,
            PlayerEvent::SeekRefused => {
                self.seek_pending = None;
                self.held_cache = None;
            }
            PlayerEvent::PlaybackRestart => {
                // mpv restarts playback once a seek lands, paused or not, after every event
                // it sent about the spot the seek left.
                // mpv reports a cache value only when it changes, so the new spot's may
                // already be in: it counts when it reads from where the seek went.
                if let (Some(target), Some(cache)) =
                    (self.seek_pending.take(), self.held_cache.take())
                    && finite(cache.cache_end_seconds)
                        .zip(finite(cache.buffered_seconds))
                        .is_some_and(|(end, ahead)| (end - ahead - target).abs() <= 2.0)
                {
                    self.buffered_until = finite(cache.cache_end_seconds);
                    self.cache_seconds = finite(cache.buffered_seconds);
                }
                if live {
                    self.picture = Picture::Shown;
                }
            }
            PlayerEvent::Duration(value) => {
                self.duration = finite(value).filter(|value| *value > 0.0)
            }
            PlayerEvent::Pause(paused) => self.paused = paused,
            PlayerEvent::EofReached(eof) => {
                if eof && !self.eof_reached && live {
                    self.status = Status::Ended;
                }
                self.eof_reached = eof;
            }
            PlayerEvent::PausedForCache(buffering)
                if live && !matches!(self.status, Status::Ended) =>
            {
                if buffering {
                    // A stall is a cache pause while playing: not before this load has
                    // moved, not while a seek settles, not while the user has paused.
                    if self.has_reached_playable
                        && self.moved
                        && self.seek_from.is_none()
                        && !self.paused
                        && self.status != Status::Buffering
                    {
                        self.rebuffers = self.rebuffers.saturating_add(1);
                    }
                    self.status = Status::Buffering;
                } else if self.has_reached_playable {
                    self.status = Status::Ready;
                }
            }
            // Until a seek lands, mpv's cache is the one around the spot it left.
            PlayerEvent::DemuxerCacheState(cache) if self.seek_pending.is_some() => {
                self.held_cache = Some(cache);
            }
            PlayerEvent::DemuxerCacheState(cache) => {
                self.buffered_until = finite(cache.cache_end_seconds);
                self.cache_seconds = finite(cache.buffered_seconds);
            }
            PlayerEvent::HwdecCurrent(value) => self.hwdec = value,
            PlayerEvent::VideoOutput(value) => self.renderer = value,
            PlayerEvent::FramesDropped(value) => self.dropped = value,
            PlayerEvent::SubText(text) => {
                self.cue = text
                    .as_deref()
                    .and_then(super::subtitle_render::sanitize_cue);
            }
            PlayerEvent::AudioDeviceList(devices) => {
                self.devices = devices
                    .into_iter()
                    .map(|device| super::output::Device {
                        name: device.name,
                        label: device.description,
                    })
                    .collect();
            }
            PlayerEvent::Chapters(chapters) => self.chapters = chapters,
            PlayerEvent::TrackList(tracks) => {
                let video =
                    (tracks.iter()).find(|track| track.kind == TrackKind::Video && track.selected);
                self.dolby_vision = video.and_then(|track| track.dolby_vision_profile);
                self.video_codec = video.and_then(|track| match track.codec.as_deref()? {
                    "hevc" | "h265" => Some("HEVC"),
                    "h264" => Some("H.264"),
                    "av1" => Some("AV1"),
                    "vp9" => Some("VP9"),
                    "vp8" => Some("VP8"),
                    "mpeg2video" => Some("MPEG-2"),
                    "mpeg4" => Some("MPEG-4"),
                    "vc1" => Some("VC-1"),
                    _ => None,
                });
                self.audio = tracks
                    .iter()
                    .filter(|track| track.kind == TrackKind::Audio)
                    .enumerate()
                    .map(|(index, track)| track_value(track, index))
                    .collect();
                self.subtitles = tracks
                    .iter()
                    .filter(|track| track.kind == TrackKind::Subtitle)
                    .enumerate()
                    .map(|(index, track)| track_value(track, index))
                    .collect();
            }
            PlayerEvent::EndFile {
                reason: EndReason::Eof,
                ..
            } if live => self.status = Status::Ended,
            // The torrent has already said why nothing plays; mpv's own failure adds nothing.
            PlayerEvent::EndFile {
                reason: EndReason::Error(_),
                ..
            }
            | PlayerEvent::Error(_)
                if self.status == Status::NoPeers => {}
            PlayerEvent::EndFile {
                reason: EndReason::Error(error),
                ..
            }
            | PlayerEvent::Error(error) => self.status = Status::Error(error.into()),
            _ => {}
        }
    }

    /// The loader owns the frame until the first picture of the session is on screen.
    pub fn initial_preparing(&self) -> bool {
        self.picture == Picture::Never
            && matches!(
                self.status,
                Status::Preparing(_) | Status::Ready | Status::Buffering
            )
    }

    /// The surface shows a frame of this load; elsewhere the player paints its own canvas.
    pub fn picture_on_screen(&self) -> bool {
        // On Windows mpv's window can go empty while it waits for data, letting the desktop
        // show through, so a stall is covered rather than left on its last frame.
        let stalled = cfg!(windows) && self.status == Status::Buffering;
        self.picture == Picture::Shown && self.surface_visible() && !stalled
    }

    pub fn surface_visible(&self) -> bool {
        matches!(
            self.status,
            Status::Preparing(_) | Status::Ready | Status::Buffering | Status::Ended
        ) || (self.status == Status::NoPeers && self.has_reached_playable)
    }
}

fn finite(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite() && *value >= 0.0)
}

#[path = "model_torrent.rs"]
mod torrent;

#[path = "model_tracks.rs"]
mod tracks;
use tracks::track_value;

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "model_torrent_tests.rs"]
mod torrent_tests;

#[cfg(test)]
#[path = "model_property_tests.rs"]
pub(crate) mod property_tests;
