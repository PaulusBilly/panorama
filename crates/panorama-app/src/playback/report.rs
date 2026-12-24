//! What the last few plays did, kept in memory until Panorama closes and shown only when the
//! user asks for it in Settings.
//!
//! Nothing here can hold text that came from outside. A field is a number, an enum, or a
//! `&'static str` written in this repository, so a URL, title, path, address or name has no
//! place to go. Keep it that way: never add a `String` to anything below [`State`].
//!
//! The playback host and the party service write this from Tokio. Drawing a frame never does.
use super::{
    health::{LinkHealth, Retry},
    model::{HostEvent, PlaybackError, PlaybackModel},
    picture::{Setup, Trouble},
    runtime::RuntimeProblem,
};
use crate::{
    error_reporting::{Failure, Feature, Reporting, Ticket, Timing},
    settings_metrics::Memory,
};
use panorama_core::{
    addons::FailureKind,
    media::proxy::{HttpTransfer, MediaProxyEvent, ProbeResult},
    party::transport::PathKind,
};
use panorama_mpv::{DroppedFrames, PlayerEvent};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant, SystemTime},
};

#[path = "report_text.rs"]
mod text;
pub use text::{Machine, Report, Section};

/// Plays kept; the oldest goes first.
pub const KEPT: usize = 5;
/// Addons described one by one.
pub const ADDONS: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Film,
    /// The generated clip from Settings.
    Test,
}

/// Moments in a play, timed from when its source was chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// The source answered Panorama's own first request.
    Answered,
    /// The source was ready to hand to the player.
    Resolved,
    /// mpv was created and given the source.
    PlayerStarted,
    /// mpv listed the file's tracks.
    Opened,
    /// mpv first had media buffered.
    Buffered,
    /// mpv named the decoder in use.
    Decoder,
    /// mpv restarted playback, which it does about when the first frame is ready. Not proof
    /// that the frame reached the screen.
    Restarted,
    /// The position moved.
    Moved,
}

impl Stage {
    const ALL: [Self; 8] = [
        Self::Answered,
        Self::Resolved,
        Self::PlayerStarted,
        Self::Opened,
        Self::Buffered,
        Self::Decoder,
        Self::Restarted,
        Self::Moved,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    File,
    /// libmpv fetched the source itself.
    Direct,
    /// Through the local range proxy, and why not directly.
    Proxy {
        transfer: HttpTransfer,
        reason: &'static str,
    },
    Torrent,
}

/// One addon's answer. Addons are numbered, never named.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Sources found, and how many of them Panorama can open.
    Sources {
        found: usize,
        playable: usize,
    },
    Empty,
    Failed(FailureKind),
}

/// A source lookup, timed from when the addons were asked. It often starts before the play, as
/// the film page or a hover does, so its times are its own.
#[derive(Clone, Debug, PartialEq)]
pub struct Lookup {
    pub started: Instant,
    pub first_answer: Option<Duration>,
    pub first_playable: Option<Duration>,
    /// `None` while addons are still answering.
    pub finished: Option<Duration>,
    /// The whole lookup failed, as when offline.
    pub failure: Option<FailureKind>,
    /// No installed addon offers sources for this video.
    pub nobody_asked: bool,
    pub answers: Vec<Answer>,
    /// Answers beyond [`ADDONS`].
    pub more: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Probe {
    result: ProbeResult,
    status: Option<u16>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Retries {
    count: u32,
    stalled: u32,
    last_status: Option<u16>,
    last: Option<(Instant, Retry)>,
}

/// The last and lowest reading of something measured again and again.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Level {
    last: Option<f64>,
    lowest: Option<f64>,
}

impl Level {
    fn read(&mut self, value: Option<f64>) {
        // Later silence doesn't erase what was measured.
        let Some(value) = value.filter(|value| value.is_finite() && *value >= 0.0) else {
            return;
        };
        self.last = Some(value);
        self.lowest = Some(self.lowest.map_or(value, |lowest| lowest.min(value)));
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Party {
    pub host: bool,
    pub direct: u8,
    pub relayed: u8,
    /// Connections iroh has not settled on a path for.
    pub unsettled: u8,
    /// A guest's position against the host's timeline; positive is ahead. `None` until both
    /// are known, and for a host, whose timeline it is.
    pub drift: Option<f64>,
}

impl Party {
    pub fn new(host: bool, paths: impl IntoIterator<Item = Option<PathKind>>) -> Self {
        let mut party = Self {
            host,
            direct: 0,
            relayed: 0,
            unsettled: 0,
            drift: None,
        };
        for path in paths {
            let count = match path {
                Some(PathKind::Direct) => &mut party.direct,
                Some(PathKind::Relayed) => &mut party.relayed,
                None => &mut party.unsettled,
            };
            *count = count.saturating_add(1);
        }
        party
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Finished,
    Stopped,
    Failed(PlaybackError),
    /// Opened again with another renderer or decoder.
    Redrawn(Trouble),
}

#[derive(Clone, Debug)]
struct Attempt {
    id: u32,
    kind: Kind,
    started: Instant,
    /// It replaced the attempt before it, after a failure, a retry or a change of source.
    continues: bool,
    stages: [Option<Duration>; Stage::ALL.len()],
    lookup: Option<Lookup>,
    transport: Option<Transport>,
    probe: Option<Probe>,
    retries: Retries,
    parallel: Option<usize>,
    source_mbps: Option<f64>,
    download: Level,
    buffer: Level,
    stalls: u32,
    setup: Option<Setup>,
    light: Option<bool>,
    buffer_limit: Option<u64>,
    renderer: Option<&'static str>,
    decoder: Option<&'static str>,
    codec: Option<&'static str>,
    dropped: DroppedFrames,
    memory: Memory,
    party: Option<Party>,
    end: Option<End>,
    /// Its failure has been handed to error reporting.
    reported: bool,
    /// This play is one of the few timed, and whether its timing is still to be sent.
    ticket: Option<Ticket>,
    untimed: bool,
}

impl Attempt {
    fn transport_name(&self) -> Option<&'static str> {
        Some(match self.transport? {
            Transport::File => "local file",
            Transport::Direct => "direct",
            Transport::Torrent => "torrent",
            Transport::Proxy { transfer, .. } => match transfer {
                HttpTransfer::Chunked => "range proxy (standard)",
                HttpTransfer::Adaptive => "range proxy (efficiency)",
            },
        })
    }

    /// The renderer mpv confirmed, else the one it was asked for.
    fn renderer_name(&self) -> Option<&'static str> {
        self.renderer
            .or(self.setup.map(|setup| match setup.renderer {
                crate::performance::Renderer::GpuNext => "GPU Next",
                crate::performance::Renderer::Gpu => "GPU",
            }))
    }

    /// This play's failure for error reporting, once.
    fn failure(&mut self, cause: &'static str) -> Option<Failure> {
        if std::mem::replace(&mut self.reported, true) {
            return None;
        }
        let reached = |stage: Stage| self.stages[stage as usize].is_some();
        Some(Failure {
            feature: Feature::Playback,
            stage: if reached(Stage::Restarted) {
                "playing"
            } else if reached(Stage::Opened) {
                "first picture"
            } else if reached(Stage::PlayerStarted) {
                "opening"
            } else if reached(Stage::Resolved) {
                "starting player"
            } else {
                "resolving source"
            },
            cause,
            transport: self.transport_name(),
            renderer: self.renderer_name(),
            decoder: self.decoder,
            test_clip: self.kind == Kind::Test,
        })
    }

    /// How a timed play started, as soon as it has or has failed to.
    fn timing(&mut self, now: Instant) -> Option<(Ticket, Timing)> {
        let ticket = self.ticket.filter(|_| self.untimed)?;
        let shown = self.stages[Stage::Restarted as usize];
        if shown.is_none() && self.end.is_none() {
            return None;
        }
        self.untimed = false;
        let took = shown.unwrap_or_else(|| now.saturating_duration_since(self.started));
        let mut steps: Vec<_> = [
            (Stage::Resolved, "source.resolve"),
            (Stage::PlayerStarted, "player.start"),
            (Stage::Opened, "media.open"),
            (Stage::Buffered, "media.buffer"),
            (Stage::Restarted, "picture.first"),
        ]
        .into_iter()
        .filter_map(|(stage, name)| Some((name, self.stages[stage as usize]?)))
        .collect();
        steps.sort_by_key(|(_, at)| *at);
        Some((
            ticket,
            Timing {
                started: SystemTime::now()
                    .checked_sub(now.saturating_duration_since(self.started))?,
                steps,
                took,
                shown: match (shown, self.end) {
                    (Some(_), _) => Some(true),
                    (None, Some(End::Failed(_) | End::Redrawn(_))) => Some(false),
                    _ => None,
                },
                transport: self.transport_name(),
                renderer: self.renderer_name(),
                decoder: self.decoder,
            },
        ))
    }

    fn at(&mut self, stage: Stage, now: Instant) {
        self.stages[stage as usize]
            .get_or_insert_with(|| now.saturating_duration_since(self.started));
    }

    fn observe(&mut self, event: &HostEvent, model: &PlaybackModel, now: Instant) {
        match event {
            HostEvent::Loading => self.at(Stage::Resolved, now),
            HostEvent::Failed(error) => self.end = Some(End::Failed(*error)),
            HostEvent::Link(LinkHealth {
                source_mbps,
                download_mbps,
                ..
            }) => {
                self.source_mbps = source_mbps
                    .filter(|rate| rate.is_finite())
                    .or(self.source_mbps);
                self.download.read(*download_mbps);
            }
            HostEvent::Mpv(event) => self.player(event, model, now),
            _ => {}
        }
        self.stalls = model.rebuffers;
        if model.status == super::model::Status::Ended {
            self.end = Some(End::Finished);
        }
    }

    fn player(&mut self, event: &PlayerEvent, model: &PlaybackModel, now: Instant) {
        match event {
            PlayerEvent::TrackList(tracks) if !tracks.is_empty() => {
                self.at(Stage::Opened, now);
                self.codec = model.video_codec();
            }
            PlayerEvent::DemuxerCacheState(cache) => {
                if cache.buffered_seconds.is_some_and(|seconds| seconds > 0.0) {
                    self.at(Stage::Buffered, now);
                }
                // While a seek settles the model reads zero, which is not a shortage.
                if model.advancing() && !model.seeking() {
                    self.buffer.read(model.cache_seconds);
                }
            }
            PlayerEvent::HwdecCurrent(_) => {
                self.decoder = model.decoder();
                if self.decoder.is_some() {
                    self.at(Stage::Decoder, now);
                }
            }
            PlayerEvent::VideoOutput(Some(name)) => {
                self.renderer = Some(match name.as_str() {
                    "gpu-next" => "GPU Next",
                    "gpu" => "GPU",
                    _ => "Other",
                });
            }
            PlayerEvent::FramesDropped(dropped) => self.dropped = *dropped,
            PlayerEvent::PlaybackRestart => self.at(Stage::Restarted, now),
            PlayerEvent::TimePos(_) if model.advancing() => self.at(Stage::Moved, now),
            _ => {}
        }
    }
}

#[derive(Default)]
struct State {
    last_id: u32,
    attempts: VecDeque<Attempt>,
    /// The lookup behind the film now opening or playing.
    lookup: Option<Lookup>,
}

impl State {
    fn attempt(&mut self, id: u32) -> Option<&mut Attempt> {
        self.attempts.iter_mut().find(|attempt| attempt.id == id)
    }
}

/// Every play this session remembers.
#[derive(Clone, Default)]
pub struct Reports(Arc<Mutex<State>>, Reporting);

impl Reports {
    pub fn new(reporting: Reporting) -> Self {
        Self(Default::default(), reporting)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn begin(&self, kind: Kind, continues: bool) -> Recorder {
        let fresh = (kind == Kind::Film && !continues).then(|| self.1.ticket());
        let mut state = self.state();
        // A retry or another source is still the same play.
        let ticket = fresh.unwrap_or_else(|| {
            let before = state.attempts.back().filter(|_| continues)?;
            before.ticket.filter(|_| before.kind == kind)
        });
        state.last_id = state.last_id.wrapping_add(1);
        let id = state.last_id;
        let lookup = state.lookup.clone().filter(|_| kind == Kind::Film);
        if state.attempts.len() == KEPT {
            state.attempts.pop_front();
        }
        state.attempts.push_back(Attempt {
            id,
            kind,
            started: Instant::now(),
            continues,
            stages: Default::default(),
            lookup,
            transport: None,
            probe: None,
            retries: Retries::default(),
            parallel: None,
            source_mbps: None,
            download: Level::default(),
            buffer: Level::default(),
            stalls: 0,
            setup: None,
            light: None,
            buffer_limit: None,
            renderer: None,
            decoder: None,
            codec: None,
            dropped: DroppedFrames::default(),
            memory: Memory::default(),
            party: None,
            end: None,
            reported: false,
            ticket,
            untimed: true,
        });
        drop(state);
        Recorder(Some((self.clone(), id)))
    }

    /// The newest play still running; records nothing when there is none.
    pub fn current(&self) -> Recorder {
        let id = self
            .state()
            .attempts
            .back()
            .filter(|attempt| attempt.end.is_none())
            .map(|attempt| attempt.id);
        Recorder(id.map(|id| (self.clone(), id)))
    }

    /// The lookup behind the next film played, or the newest answers for the one playing.
    /// `None` once that film is left.
    pub fn lookup(&self, lookup: Option<Lookup>) {
        let mut state = self.state();
        if let Some(lookup) = &lookup {
            for attempt in &mut state.attempts {
                if let Some(held) = &mut attempt.lookup
                    && held.started == lookup.started
                {
                    held.clone_from(lookup);
                }
            }
        }
        state.lookup = lookup;
    }

    /// The latest retry of the film now playing, when it came within `within`.
    pub fn recent_retry(&self, within: Duration) -> Option<Retry> {
        let state = self.state();
        let playing = state.attempts.back().filter(|play| play.end.is_none())?;
        let (at, retry) = playing.retries.last?;
        (at.elapsed() <= within).then_some(retry)
    }

    pub fn party(&self, party: Party) {
        if let Some(attempt) = self.state().attempts.back_mut()
            && attempt.kind == Kind::Film
            && attempt.end.is_none()
        {
            attempt.party = Some(party);
        }
    }
}

/// Writes to one play, however late. The default writes nowhere.
#[derive(Clone, Default)]
pub struct Recorder(Option<(Reports, u32)>);

impl Recorder {
    fn with(&self, change: impl FnOnce(&mut Attempt)) {
        let Some((reports, id)) = &self.0 else {
            return;
        };
        let timing = reports.state().attempt(*id).and_then(|attempt| {
            change(attempt);
            attempt.timing(Instant::now())
        });
        if let Some((ticket, timing)) = timing {
            reports.1.timing(ticket, timing);
        }
    }

    #[cfg(test)]
    pub(crate) fn timed(&self) -> bool {
        let mut timed = false;
        self.with(|attempt| timed = attempt.ticket.is_some());
        timed
    }

    fn report(&self, cause: &'static str) {
        let mut failure = None;
        self.with(|attempt| failure = attempt.failure(cause));
        if let (Some(failure), Some((reports, _))) = (failure, &self.0) {
            reports.1.failure(failure);
        }
    }

    /// It failed and nothing is left to try.
    pub fn exhausted(&self, error: PlaybackError) {
        self.failed(error);
        if let Some(cause) = Failure::playback_cause(error) {
            self.report(cause);
        }
    }

    /// There is media to decode, still no picture, and nothing left to change. The player
    /// keeps waiting.
    pub fn stuck(&self) {
        self.report("no picture");
    }

    pub fn observe(&self, event: &HostEvent, model: &PlaybackModel) {
        self.with(|attempt| attempt.observe(event, model, Instant::now()));
    }

    pub fn failed(&self, error: PlaybackError) {
        self.with(|attempt| attempt.end = Some(End::Failed(error)));
    }

    pub fn redrawn(&self, trouble: Trouble) {
        self.with(|attempt| attempt.end = Some(End::Redrawn(trouble)));
    }

    /// The user or the next play ended it; a play already over keeps its own ending.
    pub fn stopped(&self) {
        self.with(|attempt| {
            attempt.end.get_or_insert(End::Stopped);
        });
    }

    pub fn transport(&self, transport: Transport) {
        self.with(|attempt| {
            // Choosing the direct path means the source has just answered.
            if transport == Transport::Direct {
                attempt.at(Stage::Answered, Instant::now());
            }
            attempt.transport = Some(transport);
        });
    }

    pub fn started(&self, setup: Setup, light: bool, buffer_limit: u64) {
        self.with(|attempt| {
            attempt.at(Stage::PlayerStarted, Instant::now());
            attempt.setup = Some(setup);
            attempt.light = Some(light);
            attempt.buffer_limit = Some(buffer_limit);
        });
    }

    pub fn buffer_limit(&self, bytes: u64) {
        self.with(|attempt| attempt.buffer_limit = Some(bytes));
    }

    pub fn parallel(&self, connections: usize) {
        self.with(|attempt| attempt.parallel = Some(connections));
    }

    pub fn memory(&self, memory: Memory) {
        self.with(|attempt| attempt.memory = memory);
    }

    pub fn proxy(&self, event: &MediaProxyEvent) {
        self.with(|attempt| match event {
            MediaProxyEvent::Probe { result, status, .. } => {
                attempt.probe = Some(Probe {
                    result: *result,
                    status: *status,
                });
                if *result != ProbeResult::Failed {
                    attempt.at(Stage::Answered, Instant::now());
                }
            }
            MediaProxyEvent::RangeRetry {
                status, stalled, ..
            } => {
                attempt.retries.count = attempt.retries.count.saturating_add(1);
                attempt.retries.stalled += u32::from(*stalled);
                attempt.retries.last_status = *status;
                attempt.retries.last = Some((
                    Instant::now(),
                    Retry {
                        status: *status,
                        stalled: *stalled,
                    },
                ));
            }
            MediaProxyEvent::Reconnecting
            | MediaProxyEvent::Reconnected { .. }
            | MediaProxyEvent::Warm { .. } => {}
        });
    }

    /// Sets a stage's time outright, for made-up plays.
    pub(crate) fn preview(&self, stage: Stage, ms: u64) {
        self.with(|attempt| attempt.stages[stage as usize] = Some(Duration::from_millis(ms)));
    }
}

#[cfg(test)]
#[path = "report_tests.rs"]
pub(super) mod tests;
