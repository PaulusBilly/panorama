use crate::MpvError;

/// A retained video-surface lease. Obtain it from `VideoSurface::raw_window`.
/// The parent must stay alive and pump messages until shutdown completes.
#[derive(Clone)]
pub struct RawWindow {
    #[cfg(windows)]
    pub(crate) lease: std::sync::Arc<crate::win32::WindowLease>,
    #[cfg(target_os = "macos")]
    pub(crate) lease: std::sync::Arc<crate::macos::WindowLease>,
}

impl RawWindow {
    pub(crate) fn id(&self) -> usize {
        #[cfg(windows)]
        {
            self.lease.id
        }
        #[cfg(target_os = "macos")]
        {
            self.lease.id()
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            0
        }
    }
}

/// Physical rectangle relative to the window content's top-left, in pixels.
#[derive(Clone, Copy, Debug, Default)]
pub struct PhysicalRect {
    /// Left offset.
    pub x: i32,
    /// Top offset.
    pub y: i32,
    /// Non-negative width.
    pub width: i32,
    /// Non-negative height.
    pub height: i32,
}

/// Initialization options; overrides are applied after the defaults.
#[derive(Default)]
pub struct PlayerOptions {
    /// Owned child-window lease; `None` is suitable for null-output tests.
    pub wid: Option<RawWindow>,
    /// Explicit option overrides, in order, from a fixed allowlist; others are rejected
    /// as `InvalidArgument`. Values never appear in diagnostics.
    pub extra: Vec<(String, String)>,
}

/// Seek interpretation; both variants request exact seeking.
#[derive(Clone, Copy, Debug)]
pub enum SeekMode {
    /// Seconds from the beginning of the media.
    Absolute,
    /// Signed offset from the current position.
    Relative,
}

/// Copied scalar accepted by the property API.
pub enum PropertyValue {
    /// mpv flag.
    Bool(bool),
    /// Signed 64-bit integer.
    Integer(i64),
    /// Finite double.
    Double(f64),
    /// UTF-8 string without NUL.
    String(String),
}

/// Converts a Rust scalar into an owned mpv property value.
pub trait MpvValue {
    /// Performs conversion and validation without touching libmpv.
    fn into_mpv_value(self) -> Result<PropertyValue, MpvError>;
}

impl MpvValue for bool {
    fn into_mpv_value(self) -> Result<PropertyValue, MpvError> {
        Ok(PropertyValue::Bool(self))
    }
}
impl MpvValue for i64 {
    fn into_mpv_value(self) -> Result<PropertyValue, MpvError> {
        Ok(PropertyValue::Integer(self))
    }
}
impl MpvValue for f64 {
    fn into_mpv_value(self) -> Result<PropertyValue, MpvError> {
        if !self.is_finite() {
            return Err(MpvError::InvalidArgument);
        }
        Ok(PropertyValue::Double(self))
    }
}
impl MpvValue for String {
    fn into_mpv_value(self) -> Result<PropertyValue, MpvError> {
        if self.contains('\0') {
            return Err(MpvError::InvalidArgument);
        }
        Ok(PropertyValue::String(self))
    }
}
impl MpvValue for &str {
    fn into_mpv_value(self) -> Result<PropertyValue, MpvError> {
        self.to_owned().into_mpv_value()
    }
}

/// Track category.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrackKind {
    /// Audio stream.
    Audio,
    /// Video stream.
    Video,
    /// Subtitle stream.
    Subtitle,
}

/// A chapter the file marks, as an intro or the credits.
#[derive(Clone, Debug, PartialEq)]
pub struct Chapter {
    /// Seconds from the start of the media.
    pub time: f64,
    pub title: Option<String>,
}

/// Owned track-list entry; IDs are local to the loaded media.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    /// mpv track identifier.
    pub id: i64,
    /// Stream category.
    pub kind: TrackKind,
    /// Optional descriptive title.
    pub title: Option<String>,
    /// Optional language code.
    pub lang: Option<String>,
    /// Optional codec name.
    pub codec: Option<String>,
    /// Default stream flag.
    pub default: bool,
    /// Forced stream flag.
    pub forced: bool,
    /// Loaded from an external source.
    pub external: bool,
    /// A fingerprint of an external track's file URL, the same on every machine that loads
    /// the same file. Never the URL itself, which can carry addon credentials.
    pub source: Option<u64>,
    /// The Dolby Vision profile a video stream carries. Profile 5 has no HDR10 underneath.
    pub dolby_vision_profile: Option<i64>,
    /// Accessibility subtitle flag.
    pub hearing_impaired: bool,
    /// Currently selected stream.
    pub selected: bool,
}

/// Owned audio output device entry.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioDevice {
    /// Value accepted by the `audio-device` property.
    pub name: String,
    /// User-facing description from mpv.
    pub description: String,
}

/// Player measurements for the proxy's `BufferingSample`.
/// Transport bitrate, demand, throttling, and monotonic time come from PR 3.2.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CacheState {
    /// Forward buffered media duration (`demuxer-cache-duration`).
    pub buffered_seconds: Option<f64>,
    /// Last buffered media timestamp (`demuxer-cache-time`).
    pub cache_end_seconds: Option<f64>,
    /// Forward bytes (`demuxer-cache-state/fw-bytes`).
    pub forward_bytes: Option<i64>,
    /// Download bytes per second (`cache-speed`); multiply by 8 / 1e6 for Mbps.
    pub input_bytes_per_second: Option<f64>,
    /// Player is waiting for cache.
    pub buffering: bool,
    /// User pause state.
    pub paused: bool,
    /// Current playback speed; defaults to 1.
    pub playback_speed: f64,
}

/// Frames dropped since the file opened; `None` where mpv has not counted.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DroppedFrames {
    /// Decoded in time but not drawn in time.
    pub output: Option<u64>,
    /// Skipped by a decoder that fell behind the sound.
    pub decoder: Option<u64>,
}

/// Sanitized end-file reason.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EndReason {
    /// Natural end of media.
    Eof,
    /// Explicit stop or replacement.
    Stop,
    /// Player quit.
    Quit,
    /// Loading or playback failed; Display is the sanitized message.
    Error(MpvError),
    /// Playlist redirection.
    Redirect,
    /// A future runtime reason.
    Other,
}

/// Bands in a [`SoundLevel`], from below 250 Hz to 4 kHz.
pub const SOUND_BANDS: usize = 8;

/// How loud the film's decoded audio is over 50 ms from `at`, per band. The film's own sound
/// cannot be rebuilt from it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SoundLevel {
    /// Media seconds, on the clock of `TimePos`. Measured a little ahead of what is heard.
    pub at: f64,
    /// Decibels below full scale; negative infinity for silence.
    pub bands: [f32; SOUND_BANDS],
}

/// Why a player asked to listen hears nothing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SoundProblem {
    /// The receiver decodes the audio, so there is none here to hear.
    Passthrough,
    /// This runtime refused the filter. Playback is unaffected.
    Unsupported,
}

/// Copied events consumed by one GPUI background task.
#[derive(Clone, Debug, PartialEq)]
pub enum PlayerEvent {
    /// Initialization and property subscriptions succeeded.
    Ready,
    /// The first frame after a load or seek is on screen.
    PlaybackRestart,
    /// Current seconds, or unavailable after stop.
    TimePos(Option<f64>),
    /// Media duration, if known.
    Duration(Option<f64>),
    /// User pause changed.
    Pause(bool),
    EofReached(bool),
    /// Cache pause changed.
    PausedForCache(bool),
    /// Buffering completion percent, if known.
    CacheBufferingState(Option<f64>),
    /// Updated measurements for buffering policy.
    DemuxerCacheState(CacheState),
    /// Active hardware decoder, if any.
    HwdecCurrent(Option<String>),
    /// The renderer drawing the video, or none while nothing is open or it could not start.
    VideoOutput(Option<String>),
    /// The film's frame rate as its container states it.
    FrameRate(Option<f64>),
    /// Frames this file has dropped so far.
    FramesDropped(DroppedFrames),
    /// Copied and parsed tracks.
    TrackList(Vec<Track>),
    /// The file's chapters, in order; empty when it marks none.
    Chapters(Vec<Chapter>),
    /// Copied output device list.
    AudioDeviceList(Vec<AudioDevice>),
    /// Subtitle text for a renderer bridge; mpv keeps rendering by default. Styling tags are
    /// gone except a line's position, as `{\an8}`.
    SubText(Option<String>),
    /// Full subtitle start time, including delayed cues.
    SubStart(Option<f64>),
    /// Full subtitle end time, including delayed cues.
    SubEnd(Option<f64>),
    /// Media ended, with playlist entry ID to distinguish replacements.
    EndFile {
        /// Sanitized reason and message.
        reason: EndReason,
        /// mpv playlist entry ID.
        playlist_entry_id: i64,
    },
    /// Sanitized startup or asynchronous operation failure.
    Error(MpvError),
    /// A subtitle file could not be added; playback is unaffected.
    SubtitleFailed {
        /// The [`Track::source`] its track would have had.
        source: u64,
    },
    /// Levels heard since the last of these, in order, while [`crate::Player::listen`] is on.
    Sound {
        /// The first after a seek, a track change or a new file: nothing before it joins on.
        restarted: bool,
        levels: Vec<SoundLevel>,
    },
    /// Listening was asked for and can't be had. Sound arriving later means it can again.
    SoundUnavailable(SoundProblem),
    /// The graphics driver restarted and took the picture with it. mpv doesn't recover: a new
    /// player is needed. Told once, when the driver is back. Windows only.
    DeviceLost,
    /// mpv refused a seek: playback stays where it was, and no restart follows.
    SeekRefused,
    /// mpv is destroyed; the retained child lease has been released.
    /// On timeout this arrives later, after actual destruction.
    Shutdown,
}
