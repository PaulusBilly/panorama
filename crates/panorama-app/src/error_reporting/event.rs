//! What a report is made of. Every text below is written in this repository or is a number; a
//! title, link, path, name or message has no way in. Keep it that way: no `String` in here may
//! come from anywhere else.
use crate::{
    performance,
    playback::{model::PlaybackError, runtime::RuntimeProblem},
};
use panorama_core::addons::FailureKind;
use sentry::{
    integrations::debug_images::debug_images,
    protocol::{
        Addr, Context, DebugImage, DebugMeta, Event, Exception, Frame, Level, Map, Mechanism,
        OsContext, Span, SpanStatus, Stacktrace, SymbolicDebugImage, TraceContext, Transaction,
    },
};
use std::{
    borrow::Cow,
    sync::LazyLock,
    time::{Duration, SystemTime},
};

pub(super) const RELEASE: &str = concat!("panorama@", env!("CARGO_PKG_VERSION"));
/// Panic frames kept, innermost first.
const MAX_FRAMES: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Feature {
    Playback,
    AddonLookup,
}

/// Something that went wrong, with nothing about what was being watched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Failure {
    pub feature: Feature,
    pub stage: &'static str,
    pub cause: &'static str,
    pub transport: Option<&'static str>,
    pub renderer: Option<&'static str>,
    pub decoder: Option<&'static str>,
    /// Panorama's own clip, from Settings.
    pub test_clip: bool,
}

/// What is true of the computer rather than of one failure.
pub(super) struct Facts {
    pub tier: Option<&'static str>,
    pub synthetic: bool,
}

impl Facts {
    fn environment(&self) -> &'static str {
        if self.synthetic {
            "synthetic"
        } else if cfg!(debug_assertions) {
            "development"
        } else {
            "production"
        }
    }
}

impl Failure {
    pub fn lookup(kind: FailureKind) -> Option<Self> {
        Some(Self {
            feature: Feature::AddonLookup,
            stage: "addon lookup",
            cause: match kind {
                FailureKind::Offline => "connection",
                FailureKind::Network => "server error",
                FailureKind::RateLimited => "rate limited",
                FailureKind::Timeout => "timeout",
                FailureKind::InvalidResponse => "invalid response",
                FailureKind::TooLarge => "response too large",
                FailureKind::Storage => "local storage",
                // The addon was asked about something it doesn't cover.
                FailureKind::InvalidInput => return None,
            },
            transport: None,
            renderer: None,
            decoder: None,
            test_clip: false,
        })
    }

    /// `None` for what a person can fix or wait out: nothing to play, a choice still to make,
    /// a source the provider is still fetching, a debrid account to renew,
    /// Panorama run from a zip, or a torrent nobody is sharing yet.
    pub fn playback_cause(error: PlaybackError) -> Option<&'static str> {
        Some(match error {
            PlaybackError::Runtime(problem) => match problem {
                RuntimeProblem::RunningFromZip => return None,
                RuntimeProblem::Missing => "player library missing",
                RuntimeProblem::Blocked => "player library blocked",
                RuntimeProblem::WrongVersion => "player library version",
                RuntimeProblem::Unsupported => "unsupported system",
            },
            PlaybackError::NoSource
            | PlaybackError::ChooseCopy
            | PlaybackError::SourceNotReady
            | PlaybackError::Account
            | PlaybackError::NoPeers => {
                return None;
            }
            PlaybackError::SourceUnavailable => "source unavailable",
            PlaybackError::SourceExpired => "source expired",
            PlaybackError::RateLimited => "rate limited",
            PlaybackError::VideoServerUnavailable => "video server unavailable",
            PlaybackError::NoVideoFile => "no video file",
            PlaybackError::EpisodeNotFound => "episode not in torrent",
            PlaybackError::TorrentCache => "torrent cache",
            PlaybackError::Network => "network",
            PlaybackError::Decode => "decode",
            PlaybackError::VideoOutput => "video output",
            PlaybackError::Unknown => "unknown",
        })
    }

    pub fn sample() -> Self {
        Self {
            feature: Feature::Playback,
            stage: "first picture",
            cause: "decode",
            transport: Some("range proxy"),
            renderer: Some("GPU Next"),
            decoder: Some("Software (CPU)"),
            test_clip: false,
        }
    }

    /// Reports with the same three are one problem, whatever else differs.
    pub fn group(&self) -> [&'static str; 3] {
        let feature = match self.feature {
            Feature::Playback => "Playback failure",
            Feature::AddonLookup => "Addon lookup failure",
        };
        [feature, self.stage, self.cause]
    }

    pub(super) fn event(&self, facts: &Facts, repeats: u32) -> Event<'static> {
        let group = self.group();
        let mut event = base(facts, repeats);
        event.fingerprint = Cow::Owned(group.iter().map(|part| Cow::Borrowed(*part)).collect());
        event.exception = vec![Exception {
            ty: group[0].into(),
            value: Some(format!("{}, {}", self.stage, self.cause)),
            mechanism: Some(Mechanism {
                ty: "generic".into(),
                handled: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        }]
        .into();
        for (name, value) in [
            ("stage", Some(self.stage)),
            ("cause", Some(self.cause)),
            ("transport", self.transport),
            ("renderer", self.renderer),
            ("decoder", self.decoder),
            ("test_clip", self.test_clip.then_some("yes")),
        ] {
            if let Some(value) = value {
                event.tags.insert(name.into(), value.into());
            }
        }
        event
    }
}

fn tags(facts: &Facts) -> Map<String, String> {
    facts
        .tier
        .map(|tier| ("hardware_tier".to_owned(), tier.to_owned()))
        .into_iter()
        .collect()
}

fn system() -> Context {
    static VERSION: LazyLock<Option<String>> = LazyLock::new(performance::system_version);
    Context::from(OsContext {
        name: Some(
            match std::env::consts::OS {
                "macos" => "macOS",
                "windows" => "Windows",
                _ => "Other",
            }
            .into(),
        ),
        version: VERSION.clone(),
        ..Default::default()
    })
}

fn base(facts: &Facts, repeats: u32) -> Event<'static> {
    let mut event = Event {
        level: Level::Error,
        environment: Some(facts.environment().into()),
        tags: tags(facts),
        ..Default::default()
    };
    event.contexts.insert("os".into(), system());
    if repeats > 0 {
        event.tags.insert("repeats".into(), repeats.to_string());
    }
    event
}

/// Panorama's own program as loaded. Its build id finds the matching symbols at Sentry.
static IMAGE: LazyLock<Option<SymbolicDebugImage>> = LazyLock::new(|| {
    let here = prepare as fn() as usize as u64;
    debug_images().into_iter().find_map(|image| match image {
        DebugImage::Symbolic(image)
            if (image.image_addr.0..image.image_addr.0 + image.image_size).contains(&here) =>
        {
            // The real names are paths on this computer and on the one that built it.
            Some(SymbolicDebugImage {
                name: if cfg!(windows) {
                    "panorama.exe"
                } else {
                    "panorama"
                }
                .into(),
                debug_file: Some(
                    if cfg!(windows) {
                        "panorama.pdb"
                    } else {
                        "panorama"
                    }
                    .into(),
                ),
                arch: Some(
                    match std::env::consts::ARCH {
                        "aarch64" => "arm64",
                        arch => arch,
                    }
                    .into(),
                ),
                ..image
            })
        }
        _ => None,
    })
});

/// Reads now what a panic shouldn't have to.
pub(super) fn prepare() {
    LazyLock::force(&IMAGE);
    system();
}

/// Where this thread is, as addresses inside Panorama. Other libraries are left out, and names
/// and lines are found only at Sentry.
pub(super) fn frames() -> Vec<u64> {
    let Some(image) = &*IMAGE else { return vec![] };
    let program = image.image_addr.0..image.image_addr.0 + image.image_size;
    let mut frames = Vec::with_capacity(MAX_FRAMES);
    backtrace::trace(|frame| {
        let address = frame.ip() as usize as u64;
        if program.contains(&address) {
            frames.push(address);
        }
        frames.len() < MAX_FRAMES
    });
    frames
}

/// A panic without its message, which can quote anything.
pub(super) fn panic(frames: Vec<u64>, facts: &Facts, repeats: u32) -> Event<'static> {
    let mut event = base(facts, repeats);
    event.level = Level::Fatal;
    event.exception = vec![Exception {
        ty: "panic".into(),
        mechanism: Some(Mechanism {
            ty: "panic".into(),
            handled: Some(false),
            ..Default::default()
        }),
        stacktrace: Stacktrace::from_frames_reversed(
            frames
                .into_iter()
                .map(|address| Frame {
                    instruction_addr: Some(Addr(address)),
                    ..Default::default()
                })
                .collect(),
        ),
        ..Default::default()
    }]
    .into();
    if let Some(image) = &*IMAGE {
        event.debug_meta = Cow::Owned(DebugMeta {
            images: vec![image.clone().into()],
            ..Default::default()
        });
    }
    event
}

/// How long one play took to show a picture, or to fail before it did. It ends there, so
/// nothing says how long anyone watched.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Timing {
    pub started: SystemTime,
    /// Each step and when it was done, in order.
    pub steps: Vec<(&'static str, Duration)>,
    pub took: Duration,
    /// `None` when it was closed or replaced first.
    pub shown: Option<bool>,
    pub transport: Option<&'static str>,
    pub renderer: Option<&'static str>,
    pub decoder: Option<&'static str>,
}

impl Timing {
    pub fn sample() -> Self {
        let ms = Duration::from_millis;
        Self {
            started: SystemTime::now(),
            steps: vec![
                ("source.resolve", ms(201)),
                ("player.start", ms(246)),
                ("media.open", ms(530)),
                ("media.buffer", ms(571)),
                ("picture.first", ms(618)),
            ],
            took: ms(618),
            shown: Some(true),
            transport: Some("range proxy"),
            renderer: Some("GPU Next"),
            decoder: None,
        }
    }

    pub(super) fn transaction(&self, facts: &Facts) -> Transaction<'static> {
        let status = match self.shown {
            Some(true) => SpanStatus::Ok,
            Some(false) => SpanStatus::InternalError,
            None => SpanStatus::Cancelled,
        };
        let trace = TraceContext {
            op: Some("playback.start".into()),
            status: Some(status),
            ..Default::default()
        };
        let mut from = Duration::ZERO;
        let spans = self
            .steps
            .iter()
            .map(|(step, done)| {
                let start = std::mem::replace(&mut from, *done);
                Span {
                    trace_id: trace.trace_id,
                    parent_span_id: Some(trace.span_id),
                    op: Some((*step).into()),
                    start_timestamp: self.started + start,
                    timestamp: Some(self.started + *done),
                    ..Default::default()
                }
            })
            .collect();
        let mut tags = tags(facts);
        for (name, value) in [
            ("transport", self.transport),
            ("renderer", self.renderer),
            ("decoder", self.decoder),
        ] {
            if let Some(value) = value {
                tags.insert(name.into(), value.into());
            }
        }
        Transaction {
            name: Some("Playback start".into()),
            platform: "native".into(),
            release: Some(RELEASE.into()),
            environment: Some(facts.environment().into()),
            tags,
            start_timestamp: self.started,
            timestamp: Some(self.started + self.took),
            spans,
            contexts: [
                ("os".to_owned(), system()),
                ("trace".to_owned(), trace.into()),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        }
    }
}

/// A report in words, read from the report itself.
pub(super) fn describe(event: &Event<'_>) -> Vec<(&'static str, String)> {
    let mut rows = vec![];
    if let Some(exception) = event.exception.values.first() {
        rows.push(("Problem", exception.ty.clone()));
    }
    for (label, tag) in [
        ("Stage", "stage"),
        ("Cause", "cause"),
        ("Transport", "transport"),
        ("Renderer", "renderer"),
        ("Decoder", "decoder"),
        ("Hardware tier", "hardware_tier"),
    ] {
        if let Some(value) = event.tags.get(tag) {
            let mut value = value.clone();
            // Only the first letter differs from what is sent.
            value[..1].make_ascii_uppercase();
            rows.push((label, value));
        }
    }
    if let Some(Context::Os(os)) = event.contexts.get("os") {
        let parts = [os.name.as_deref(), os.version.as_deref()];
        rows.push((
            "System",
            parts.into_iter().flatten().collect::<Vec<_>>().join(" "),
        ));
    }
    if let Some(release) = &event.release {
        rows.push(("Panorama", release.trim_start_matches("panorama@").into()));
    }
    rows.push(("Time and report ID", "Added when it’s sent".into()));
    rows
}
