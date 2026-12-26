//! What this window holds for its side of the party. A host and a friend share nothing here,
//! so each has a seat of its own, and all a friend holds about one film is one [`FilmSession`],
//! replaced whole when the host moves on.
use super::{
    Blocked, GuestCopy,
    service::Input,
    share::{Receiving, ShareError},
};
use crate::playback::selection::PlaybackSelection;
use gpui::Task;
use panorama_core::party::{
    MemberState, PartyMedia, Problem, SharedLink, TrackChoice, media::SharedInfo,
};
use std::{
    cell::Cell,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) enum Seat {
    Host(Box<HostSeat>),
    Guest(Box<GuestSeat>),
}

#[derive(Default)]
pub(super) struct HostSeat {
    /// The media last announced.
    pub media: Option<PartyMedia>,
    /// The film picked in the lobby, to come back to.
    pub lobby_selection: Option<Box<PlaybackSelection>>,
    /// The video file it picked to stream to friends.
    pub sharing: Sharing,
    /// Files asked to be shared so far, to tell the last one's answer from an earlier one's.
    pub share_asks: u64,
}

/// A friend's seat: what outlasts the film. Joining the same party again keeps it.
#[derive(Default)]
pub(super) struct GuestSeat {
    pub film: FilmSession,
    /// The copy this person plays, once there is one they may. It names the media it is for,
    /// so it counts only while the host plays that.
    pub copy: Option<GuestCopy>,
    /// Their copy is matched by sound, in this party: on its own once it differs from the
    /// host's, or because they asked.
    pub matching: bool,
    /// They turned matching off themselves, so it never comes back on its own.
    pub declined_matching: bool,
    /// How many times the host switched the source of what plays, for the player to say so.
    pub switches: u32,
    /// The link joined with, for rejoining after a dropped connection. Once a room code gets
    /// this person in, the full invite the host handed over.
    pub invite: Option<String>,
    /// The room code joined with, while `invite` is the full link it led to.
    pub came_by: Option<String>,
    pub joined_as: Option<String>,
    pub retry: Retry,
    /// What played when the connection dropped, until the host names it again.
    pub resume: Option<PartyMedia>,
    /// The film and video this person asked not to be waited for, when the connection dropped,
    /// until the host names what plays again.
    pub no_wait: Option<(String, String)>,
    /// The show, episode and release that last opened here, for the episode after it.
    pub last_release: Option<(String, String, String)>,
    /// They pass shared files on to other friends. Off until they say so.
    pub passes_on: bool,
    /// Dropped with the seat, so leaving also stops rejoining.
    pub rejoin: Option<Task<()>>,
}

/// Everything a friend holds about the one film the host plays now.
#[derive(Default)]
pub(super) struct FilmSession {
    /// The media last loaded.
    pub media: Option<PartyMedia>,
    /// The copy was chosen and has yet to open, so what plays, and what is heard, is still the
    /// copy before it.
    pub opening_copy: bool,
    /// The host's latest track choice, once it has named its tracks.
    pub host_tracks: Option<TrackChoice>,
    /// The details of the host's film could not be fetched here.
    pub lookup_failed: bool,
    /// This player's source failed, so the film can't play here.
    pub source_failed: bool,
    /// Why the source failed, and at which addon, when the lookup knows.
    pub trouble: Option<(Problem, Option<String>)>,
    /// The host's own link to what plays, as far as the host shared it.
    pub host_source: HostSource,
    /// The file the host streams, and how far this person is with taking it.
    pub taking: Option<Taking>,
    /// The player's last word, and when.
    pub said: Cell<Option<(Word, Instant)>>,
    /// What the party last heard.
    pub told: Cell<Option<Outbound>>,
}

/// A player's state, position and length.
pub(super) type Word = (MemberState, f64, Option<f64>);

const LOADING: Word = (MemberState::Loading, 0.0, None);
const FAILED: Word = (MemberState::Failed, 0.0, None);

/// What the party should know of this person. It is worked out afresh from what blocks them
/// and what their player says, and only what differs from the last goes out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Outbound {
    pub problem: Option<Problem>,
    /// They are deciding what to open, which holds nobody up.
    pub choosing: bool,
    pub report: Option<Word>,
}

impl Outbound {
    pub fn news(self, told: Option<Self>) -> Vec<Input> {
        let mut news = Vec::new();
        if told.is_none_or(|told| told.problem != self.problem) {
            news.push(Input::Problem(self.problem));
        }
        if self.choosing && told.is_none_or(|told| !told.choosing) {
            news.push(Input::Detour);
        }
        let before = told.and_then(|told| told.report);
        // Nothing stops them any more, and nothing has played yet.
        let report = self.report.or(before.map(|_| LOADING));
        if report != before
            && let Some((state, position, duration)) = report
        {
            news.push(Input::Report {
                state,
                position,
                duration,
            });
        }
        news
    }
}

impl FilmSession {
    /// What the party should hear of this person while `blocked` stops them.
    pub fn outbound(&self, blocked: Option<Blocked>) -> Outbound {
        let said = self.said.get().map(|(word, _)| word);
        let gone =
            || said.filter(|(state, ..)| matches!(state, MemberState::Away | MemberState::Joining));
        let report = match blocked {
            None => said,
            // What it still plays of a file that no longer comes is nothing to wait on.
            Some(Blocked::Stopped | Blocked::NoDirect | Blocked::FileFailed) => Some(FAILED),
            Some(Blocked::ChooseSource | Blocked::Offer) => Some(gone().unwrap_or(LOADING)),
            Some(Blocked::SourceFailed | Blocked::FilmNotFound) => Some(gone().unwrap_or(FAILED)),
            // A film opened before they signed out plays on.
            Some(Blocked::SignedOut | Blocked::NoAddons) => Some(
                said.filter(|(state, ..)| *state != MemberState::Loading)
                    .unwrap_or(FAILED),
            ),
        };
        Outbound {
            problem: blocked.and_then(|blocked| blocked.problem(self.trouble.as_ref())),
            choosing: matches!(blocked, Some(Blocked::ChooseSource | Blocked::Offer)),
            report,
        }
    }

    /// The player lost what it was told, so what the party heard of it no longer holds.
    pub fn reopened(&self) {
        self.said.set(None);
        let told = self.told.get();
        self.told.set(told.map(|told| Outbound {
            report: None,
            ..told
        }));
    }

    /// Where the player is now, when it has the film open.
    pub fn open_at(&self) -> Option<Word> {
        let ((state, position, duration), at) = self.said.get()?;
        match state {
            MemberState::Playing => Some((state, position + at.elapsed().as_secs_f64(), duration)),
            MemberState::Paused | MemberState::Ready | MemberState::Buffering => {
                Some((state, position, duration))
            }
            _ => None,
        }
    }
}

impl GuestSeat {
    /// The host plays `next`, or nothing. Everything about the film before goes at once; only a
    /// file this person already streams, and the host still plays, is kept.
    pub fn moves_to(&mut self, next: Option<PartyMedia>) {
        let taking = next.as_ref().and_then(|media| media.shared).map(|info| {
            (self.film.taking.take())
                .filter(|taking| taking.info == info)
                .unwrap_or_else(|| Taking::offered(info))
        });
        self.resume = None;
        self.no_wait = None;
        self.film = FilmSession {
            media: next,
            taking,
            ..FilmSession::default()
        };
    }

    /// This seat for joining the same party again. The film stays open meanwhile: its player,
    /// copy and stream are kept, and all the host said of it is asked again.
    pub fn rejoining(mut self) -> Self {
        self.resume = self.film.media.take().or(self.resume);
        self.film = FilmSession {
            opening_copy: self.film.opening_copy,
            said: self.film.said,
            taking: self.film.taking,
            ..FilmSession::default()
        };
        self.switches = 0;
        self.retry = Retry::default();
        self.rejoin = None;
        self
    }

    /// What the host plays, kept across a dropped connection until it says again.
    pub fn hosts_media(&self) -> Option<&PartyMedia> {
        self.film.media.as_ref().or(self.resume.as_ref())
    }
}

/// Joining again on its own, since the connection was last live.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Retry {
    pub tries: u32,
    pub dropped_at: Option<Instant>,
}

/// How long a friend waits before the first rejoins, then between all that follow.
const REJOIN_AFTER: [Duration; 4] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(15),
];
const REJOIN_EVERY: Duration = Duration::from_secs(30);
/// After this long without the party, Rejoin is theirs. A router restart, a train tunnel or a
/// laptop moved to another network is over by then.
const REJOIN_FOR: Duration = Duration::from_secs(600);

/// How long to wait before joining again for the `tries + 1`th time, `since_drop` having passed.
pub(super) fn rejoin_delay(tries: u32, since_drop: Duration) -> Option<Duration> {
    let delay = usize::try_from(tries)
        .ok()
        .and_then(|tries| REJOIN_AFTER.get(tries))
        .copied()
        .unwrap_or(REJOIN_EVERY);
    (since_drop + delay <= REJOIN_FOR).then_some(delay)
}

/// Host: the video file it picked to stream to friends.
#[derive(Default)]
pub(super) enum Sharing {
    #[default]
    None,
    Opening(PathBuf),
    /// Ready, with the lobby yet to open on it.
    Picked(SharedInfo, Box<PlaybackSelection>),
    On(SharedInfo),
    Failed(ShareError),
}

/// Member: the file the host streams from its own computer.
pub(super) struct Taking {
    pub info: SharedInfo,
    pub stage: TakeStage,
    /// The host stopped it, which closed the player. Once allowed again it opens by itself.
    pub stopped: bool,
}

pub(super) enum TakeStage {
    /// Nothing connects until this person agrees.
    Offered,
    /// They agreed, for the so-manieth time.
    Starting(u64),
    On(Arc<Receiving>),
    Failed,
}

impl Taking {
    pub fn offered(info: SharedInfo) -> Self {
        Self {
            info,
            stage: TakeStage::Offered,
            stopped: false,
        }
    }

    /// Whether setting up for `info`, agreed to for the `take`th time, still matters. It does after
    /// it took too long, but not once this person tried again.
    pub fn awaits(&self, info: SharedInfo, take: u64) -> bool {
        self.info == info && !matches!(self.stage, TakeStage::Starting(at) if at != take)
    }

    /// `source_failed` is whether the player gave up on the file.
    pub fn blocked(&self, source_failed: bool) -> Option<Blocked> {
        match &self.stage {
            TakeStage::Offered => Some(Blocked::Offer),
            TakeStage::Starting(_) => None,
            TakeStage::Failed => Some(Blocked::NoDirect),
            TakeStage::On(receiving) if receiving.media.revoked() => Some(Blocked::Stopped),
            TakeStage::On(receiving) if receiving.no_way() => Some(Blocked::NoDirect),
            TakeStage::On(_) if !source_failed => None,
            TakeStage::On(receiving) if receiving.media.reachable() => Some(Blocked::FileFailed),
            TakeStage::On(_) => Some(Blocked::NoDirect),
        }
    }

    pub fn receiving(&self) -> Option<&Arc<Receiving>> {
        match &self.stage {
            TakeStage::On(receiving) => Some(receiving),
            _ => None,
        }
    }
}

/// Member: the host's link to what plays, as far as the host shared it.
#[derive(Clone, Debug, Default)]
pub(crate) struct HostSource {
    /// This install holds the host's addon, so the host's own link is on its way.
    pub expected: bool,
    /// The host's own link: the friend could have made it themselves.
    pub own: Option<SharedLink>,
    /// Lent: it plays on the host's account.
    pub lent: Option<SharedLink>,
}
