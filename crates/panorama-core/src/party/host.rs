use std::collections::BTreeMap;

use super::{
    MAX_MEMBERS, PROTOCOL_VERSION,
    code::RoomCode,
    health::{EXPIRES_MS, SourceHealth, TAKEN_EVERY_MS},
    media::MediaUp,
    protocol::{
        Action, Aside, ByeReason, Down, Gate, MAX_NAME, MAX_POSITION, MemberState, MemberView,
        Notice, NoticeKind, PartyMedia, PlaybackState, Problem, TrackChoice, Up, WireLink,
    },
    share::{self, Hidden, HostLink},
    sound::{Printer, SoundBatch},
    transport::PartySecret,
};

const HELLO_TIMEOUT_MS: i64 = 10_000;
/// How long a knock waits for the host's answer.
const KNOCK_TIMEOUT_MS: i64 = 120_000;
/// Knocks waiting at once: more are turned away, so guessing codes can't flood the host.
const MAX_KNOCKS: usize = 4;
const READY_TIMEOUT_MS: i64 = 20_000;
/// A report this soon after the host replaced what plays may have left before its sender heard,
/// so it says nothing about the new media. No report carries what it is about.
const CROSSING_MS: i64 = 1_000;
const BUFFER_GRACE_MS: i64 = 1_500;
/// Switching audio or subtitles makes mpv reload the stream, and everyone following the host
/// stalls with it. Stalls this soon after a switch are the switch, not a slow connection.
const TRACK_SWITCH_GRACE_MS: i64 = 5_000;
const WAIT_LIMIT_MS: i64 = 30_000;
const WAITS_PER_MEDIA: u8 = 3;
const REFRESH_MS: i64 = 5_000;
const LENGTH_TOLERANCE: f64 = 2.0;
/// A wait pauses the party where the buffering player stopped when it is at most this far
/// behind the timeline, so it resumes without skipping what it missed.
const CATCH_UP: f64 = 5.0;
/// A host that stalls again within this much film of its last stall can't keep up, so each wait
/// lasts longer than the one before. Resuming at once would play everyone the same few seconds
/// over and over.
const STALLED_AGAIN: f64 = 30.0;
const HOST_HOLDS_MS: [i64; 5] = [0, 5_000, 10_000, 20_000, 30_000];
/// The host's picture is the party's: once it strays this far from the timeline, the timeline
/// moves to it.
const HOST_DRIFT: f64 = 0.5;
/// How long after the timeline last moved the host's reports are trusted to show the move.
const SETTLE_MS: i64 = 1_500;
/// A tick: however often members' reports move the roster, everyone hears it at most this often.
const ROSTER_EVERY_MS: i64 = 250;
/// How far from the party's spot a paused player may report and still count as there.
const OFF_SPOT: f64 = 3.0;
/// Someone who joined a party already playing has caught up this near the timeline.
const CAUGHT_UP: f64 = 2.0;
/// How long they must then play in step before their stalls hold everyone: a player that has
/// only just reached the party has little loaded, and may stop again to fetch more.
const JOIN_SETTLE_MS: i64 = 10_000;
pub(super) const HOST_ID: u32 = 0;
/// A start is stamped this far ahead on the host's clock, so it reaches every player before the
/// moment it names. In `tests/starts.rs` a longer lead brings the pictures no closer. This much
/// while nobody knows how far a friend is.
const START_LEAD_MS: i64 = 200;
/// What the way to the furthest friend is given beyond its usual time: for jitter, and for their
/// player to hear of it.
const START_SLACK_MS: i64 = 60;
const START_LEADS_MS: std::ops::RangeInclusive<i64> = 80..=400;
/// How long a start waits before the host is offered to play without whoever holds it. Every
/// seek waits a moment for everyone.
const PLAY_ON_AFTER_MS: i64 = 2_000;
/// From this many people watching, [`HostSettings::play_through_one`] applies.
const BIG_PARTY: usize = 4;

/// A connection, numbered by the transport.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ConnId(pub u32);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HostSettings {
    /// Pause the party while anyone buffers.
    pub wait_for_everyone: bool,
    /// Members' play, pause and seek requests apply; otherwise only the host controls.
    pub anyone_controls: bool,
    /// Friends who can't play the host's source on their own accounts play the host's link,
    /// on the host's account.
    pub lend: bool,
    /// With four or more watching, one friend's stall is theirs to catch up from. Two at once,
    /// or the host's own, still pause everyone.
    pub play_through_one: bool,
}

impl Default for HostSettings {
    fn default() -> Self {
        Self {
            wait_for_everyone: true,
            anyone_controls: false,
            lend: false,
            play_through_one: false,
        }
    }
}

// Like `MemberInput`: each lives for one message and goes at once; boxing buys nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum HostInput {
    Connected {
        conn: ConnId,
    },
    Message {
        conn: ConnId,
        msg: Up,
    },
    Disconnected {
        conn: ConnId,
    },
    /// The host's own controls.
    Local(Action),
    /// The host's own player.
    LocalReport {
        state: MemberState,
        position: f64,
        duration: Option<f64>,
    },
    /// How the host's own source keeps up.
    LocalHealth(SourceHealth),
    /// How long a line takes to `conn` and back, as its connection last measured.
    RoundTrip {
        conn: ConnId,
        rtt_ms: i64,
    },
    /// The host opened `media` at `at` seconds; everyone opens it paused there. `link` is the
    /// host's own link to it, for the friends who may have it.
    SetMedia {
        media: PartyMedia,
        at: f64,
        link: Option<HostLink>,
    },
    /// The file link `link` redirects to, found by [`super::lendable`]: what the host lends
    /// in place of `link` itself, while `link` is still what plays.
    Lendable {
        link: HostLink,
        lent: Hidden<url::Url>,
    },
    /// Leave the lobby: the party plays once everyone is ready. Nothing to start before media.
    Start,
    /// Leave the lobby as soon as the host is ready.
    StartAnyway,
    /// Stop waiting for the friends holding the party now. Each catches up alone, and holds
    /// everyone again once back in step. Does nothing when the party isn't waiting.
    PlayOn,
    /// The host left the film. Members close it and wait in the lobby until the next `SetMedia`.
    Stop,
    /// The host's player changed track, or named its tracks for new media. Send it after
    /// `SetMedia`, which forgets the tracks.
    Tracks(TrackChoice),
    Settings(HostSettings),
    /// The party's room code, or `None` once it is revoked. Knocks with any other code, and
    /// those still waiting on the old one, are turned away.
    Code(Option<RoomCode>),
    /// Let a knock in.
    Admit {
        conn: ConnId,
    },
    /// Turn a knock away.
    TurnAway {
        conn: ConnId,
    },
    /// What the host's player just heard itself play. Dropped unless it is shared and a
    /// member listens.
    Heard(SoundBatch),
    End,
    /// About every 250 ms.
    Tick,
}

// Like `MemberInput`: each lives for one message and goes at once; boxing buys nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum HostOutput {
    Send {
        conn: ConnId,
        msg: Down,
    },
    Drop {
        conn: ConnId,
    },
    /// Move the host's own player to the party's timeline.
    Apply(PlaybackState),
    Roster(Vec<MemberView>),
    Notice(Notice),
    /// Who is waiting to be let in, whenever that changes.
    Knocks(Vec<Knock>),
    /// Someone in the party, never anyone still at the door, says something about streaming the
    /// host's file.
    Media {
        conn: ConnId,
        msg: MediaUp,
    },
}

/// Someone who used the room code and waits for the host's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Knock {
    pub conn: ConnId,
    pub name: String,
}

/// The party's authority. Feed it every input with the host's monotonic `now_ms`; it answers
/// with what to send, whom to drop and what the host's own player and panel should show.
#[derive(Debug)]
pub struct HostSession {
    secret: PartySecret,
    code: Option<RoomCode>,
    settings: HostSettings,
    host: Participant,
    conns: BTreeMap<ConnId, Conn>,
    next_member: u32,
    showing: Option<Showing>,
    tracks: Option<TrackChoice>,
    /// When the host last switched tracks mid-film.
    switched_ms: Option<i64>,
    /// When the host last left a film.
    stopped_ms: Option<i64>,
    revision: u64,
    published: Option<Published>,
    published_ms: i64,
    roster: Vec<MemberView>,
    roster_ms: Option<i64>,
    sound: Printer,
    host_stalls: HostStalls,
    /// Waits already spent on this media by people who dropped, by name, so a connection that
    /// keeps breaking can't earn fresh ones by rejoining.
    spent_waits: BTreeMap<String, u8>,
    /// A lead for every start, whoever watches: only the tests that compare leads set one.
    pub(super) start_lead_ms: Option<i64>,
    ended: bool,
}

/// The host's latest run of stalls close together.
#[derive(Debug, Default)]
struct HostStalls {
    count: usize,
    at: f64,
}

impl HostStalls {
    fn stalled(&mut self, at: f64) {
        let again = self.count > 0 && (at - self.at).abs() <= STALLED_AGAIN;
        self.count = if again { self.count + 1 } else { 1 };
        self.at = at;
    }

    /// The least the party waits this time, for the host to fetch more than it last had.
    fn hold_ms(&self) -> i64 {
        HOST_HOLDS_MS[self.count.clamp(1, HOST_HOLDS_MS.len()) - 1]
    }
}

#[derive(Debug)]
enum Conn {
    AwaitingHello {
        since: i64,
    },
    /// Knocked with the room code; waits for the host.
    Knocking {
        name: String,
        since: i64,
    },
    Joined(Participant),
}

#[derive(Debug)]
struct Showing {
    media: PartyMedia,
    link: Option<HostLink>,
    /// What `link` redirects to, once found: the only link the host lends.
    lent: Option<Hidden<url::Url>>,
    /// The revision `media` loaded with. A claim naming it or any later one is about `media`.
    loaded: u64,
    /// When the media before this gave way to it.
    replaced_ms: Option<i64>,
    phase: Phase,
    anchor_position: f64,
    anchor_host_ms: i64,
}

#[derive(Clone, Debug, PartialEq)]
struct Published {
    playback: PlaybackState,
    anyone_controls: bool,
    gate: Gate,
    tracks: Option<TrackChoice>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    /// Nothing plays, however ready everyone is, until the host's `Start`.
    Lobby,
    /// Everyone opens the media paused; the party starts once all are ready.
    WaitingForReady {
        since: i64,
        hold: StartHold,
    },
    Playing,
    Paused,
    /// Paused because `member` is buffering; resumes when nobody is.
    WaitingFor {
        member: u32,
        since: i64,
    },
}

/// Whom a start waits for, besides the host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StartHold {
    /// The lobby's Start: everyone.
    Everyone,
    /// A resume, seek or new source mid-film: everyone while the party waits for everyone.
    AsSet,
    HostOnly,
}

#[derive(Debug)]
struct Participant {
    id: u32,
    name: String,
    state: MemberState,
    position: f64,
    duration: Option<f64>,
    release_matched: bool,
    problem: Option<Problem>,
    late: bool,
    buffering_since: Option<i64>,
    /// When the last report arrived.
    reported_ms: i64,
    waits: u8,
    told_release: bool,
    told_length: bool,
    /// Asked for the host's sound, for as long as it stays connected.
    listens: bool,
    /// Joined while the party played, or was played on without, and has yet to settle in step,
    /// so its stalls are its own.
    joining: bool,
    /// Since when someone joining has played in step without a break.
    in_step_since: Option<i64>,
    /// Loading that holds nobody, as the member last said.
    aside: Option<Aside>,
    /// How its source last kept up with this media, and when it said so.
    health: Option<(SourceHealth, i64)>,
    /// How long a line takes there and back.
    rtt_ms: Option<i64>,
}

impl Participant {
    fn new(id: u32, name: String) -> Self {
        Self {
            id,
            name,
            state: MemberState::Loading,
            position: 0.0,
            duration: None,
            release_matched: true,
            problem: None,
            late: false,
            buffering_since: None,
            reported_ms: 0,
            waits: 0,
            told_release: false,
            told_length: false,
            listens: false,
            joining: false,
            in_step_since: None,
            aside: None,
            health: None,
            rtt_ms: None,
        }
    }

    fn reset(&mut self) {
        *self = Self {
            listens: self.listens,
            rtt_ms: self.rtt_ms,
            ..Self::new(self.id, std::mem::take(&mut self.name))
        };
    }

    fn report(&mut self, now: i64, state: MemberState, position: f64, duration: Option<f64>) {
        if !self.stalls_in(state) {
            self.buffering_since = None;
        } else if self.state != state && self.buffering_since.is_none() {
            self.buffering_since = Some(now);
        }
        if matches!(
            state,
            MemberState::Ready | MemberState::Playing | MemberState::Paused
        ) {
            self.late = false;
        }
        self.state = state;
        self.position = position;
        self.duration = duration;
        self.reported_ms = now;
    }

    /// Where the picture is now, going by the last report, while it plays.
    fn playing_at(&self, now: i64) -> Option<f64> {
        (self.state == MemberState::Playing)
            .then(|| self.position + (now - self.reported_ms) as f64 / 1000.0)
    }

    /// Whether `state` stops this one's picture while the party plays. A friend whose source
    /// fails or reloads is left to it. The host's picture is the party's: played on without it,
    /// the timeline snaps back to wherever the host returns.
    fn stalls_in(&self, state: MemberState) -> bool {
        if self.id == HOST_ID {
            return matches!(
                state,
                MemberState::Buffering | MemberState::Loading | MemberState::Failed
            );
        }
        state == MemberState::Buffering && self.aside.is_none()
    }

    /// A player told to wait paused still reporting `Playing` has not heard yet.
    fn holds_start(&self) -> bool {
        (self.aside.is_none()
            && matches!(
                self.state,
                MemberState::Loading | MemberState::Buffering | MemberState::Playing
            ))
            || self.stalls_in(self.state)
    }

    /// Paused away from where the party waits: a report from before the party moved.
    fn paused_elsewhere(&self, anchor: f64) -> bool {
        self.state == MemberState::Paused && (self.position - anchor).abs() > OFF_SPOT
    }

    /// The host's stalls always hold: the timeline is its picture, so playing on without it
    /// only plays friends ahead until the timeline snaps back to it.
    fn can_hold(&self) -> bool {
        self.id == HOST_ID || (!self.joining && self.waits < WAITS_PER_MEDIA)
    }

    fn view(&self, is_host: bool) -> MemberView {
        MemberView {
            member_id: self.id,
            name: self.name.clone(),
            state: self.state,
            late: self.late,
            release_matched: self.release_matched,
            is_host,
            problem: self.problem,
            aside: self.aside,
        }
    }
}

impl Published {
    fn state(self, revision: u64) -> Down {
        Down::State {
            revision,
            playback: self.playback,
            anyone_controls: self.anyone_controls,
            gate: self.gate,
            tracks: self.tracks,
        }
    }
}

impl Showing {
    /// Whether members' reports may still be about the media before this.
    fn crossed(&self, now: i64) -> bool {
        self.replaced_ms.is_some_and(|at| now - at < CROSSING_MS)
    }

    fn playback(&self) -> PlaybackState {
        PlaybackState {
            playing: self.phase == Phase::Playing,
            anchor_position: self.anchor_position,
            anchor_host_ms: self.anchor_host_ms,
        }
    }

    /// `duration` is the host's length of the media, when its player knows it.
    fn set(&mut self, now: i64, phase: Phase, position: f64, duration: Option<f64>) {
        self.phase = phase;
        self.anchor_position = within(position, duration);
        self.anchor_host_ms = now;
    }

    /// Plays from a standstill, `lead_ms` from now.
    fn start(&mut self, now: i64, lead_ms: i64, position: f64, duration: Option<f64>) {
        self.set(now + lead_ms, Phase::Playing, position, duration);
    }
}

impl HostSession {
    /// `secret` is the party secret from the invite.
    pub fn new(name: String, secret: PartySecret, settings: HostSettings) -> Self {
        Self {
            secret,
            code: None,
            settings,
            host: Participant::new(HOST_ID, name),
            conns: BTreeMap::new(),
            next_member: HOST_ID + 1,
            showing: None,
            tracks: None,
            switched_ms: None,
            stopped_ms: None,
            revision: 0,
            published: None,
            published_ms: 0,
            roster: Vec::new(),
            roster_ms: None,
            sound: Printer::default(),
            host_stalls: HostStalls::default(),
            spent_waits: BTreeMap::new(),
            start_lead_ms: None,
            ended: false,
        }
    }

    pub fn handle(&mut self, now_ms: i64, input: HostInput) -> Vec<HostOutput> {
        let mut out = Vec::new();
        if self.ended {
            return out;
        }
        match input {
            HostInput::Connected { conn } => {
                self.conns
                    .entry(conn)
                    .or_insert(Conn::AwaitingHello { since: now_ms });
            }
            HostInput::Message { conn, msg } => self.message(now_ms, conn, msg, &mut out),
            HostInput::Disconnected { conn } => self.disconnect(conn, &mut out),
            HostInput::Local(action) => {
                let by = self.host.name.clone();
                self.apply(now_ms, action, by, &mut out);
            }
            HostInput::LocalReport {
                state,
                position,
                duration,
            } => {
                let started = state == MemberState::Playing && self.host.state != state;
                self.host.report(now_ms, state, position, duration);
                // A player that reopens drops the pause it was told, so the host would play
                // on alone while the party waits for it to stop at the spot. Tell it again.
                if let Some(published) = self.published.as_ref().filter(|p| !p.playback.playing)
                    && started
                {
                    out.push(HostOutput::Apply(published.playback));
                }
            }
            HostInput::LocalHealth(health) => self.host.health = Some((health, now_ms)),
            HostInput::RoundTrip { conn, rtt_ms } => {
                if let Some(Conn::Joined(member)) = self.conns.get_mut(&conn) {
                    member.rtt_ms = Some(rtt_ms.max(0));
                }
            }
            HostInput::SetMedia { media, at, link } => {
                self.load(now_ms, media, at, link, &mut out);
            }
            HostInput::Lendable { link, lent } => {
                if let Some(showing) = self
                    .showing
                    .as_mut()
                    .filter(|s| s.link.as_ref() == Some(&link))
                    && share::sendable(&lent.0)
                {
                    showing.lent = Some(lent);
                    let conns = self.joined_conns().collect::<Vec<_>>();
                    for conn in conns {
                        self.lend(conn, &mut out);
                    }
                }
            }
            HostInput::Start | HostInput::StartAnyway => {
                if let Some(showing) = &mut self.showing
                    && showing.phase == Phase::Lobby
                {
                    let hold = if matches!(input, HostInput::StartAnyway) {
                        StartHold::HostOnly
                    } else {
                        StartHold::Everyone
                    };
                    let ready = Phase::WaitingForReady {
                        since: now_ms,
                        hold,
                    };
                    showing.set(now_ms, ready, showing.anchor_position, self.host.duration);
                }
            }
            HostInput::PlayOn => self.play_on(),
            HostInput::Stop => self.stop(now_ms, &mut out),
            HostInput::Tracks(tracks) => {
                let tracks = tracks.bounded();
                if self.tracks.as_ref().is_some_and(|held| *held != tracks) {
                    self.switched_ms = Some(now_ms);
                }
                self.tracks = Some(tracks);
            }
            HostInput::Settings(settings) => {
                let lends = settings.lend && !self.settings.lend;
                self.settings = settings;
                if lends {
                    let conns = self.joined_conns().collect::<Vec<_>>();
                    for conn in conns {
                        self.lend(conn, &mut out);
                    }
                }
            }
            HostInput::Code(code) => {
                if code != self.code {
                    self.code = code;
                    let waiting = self.knocking().map(|knock| knock.conn).collect::<Vec<_>>();
                    for conn in waiting {
                        self.refuse(conn, ByeReason::BadCode, &mut out);
                    }
                }
            }
            HostInput::Admit { conn } => {
                if let Some(Conn::Knocking { name, .. }) = self.conns.get(&conn) {
                    let name = name.clone();
                    if self.joined().count() + 1 >= MAX_MEMBERS {
                        self.refuse(conn, ByeReason::Full, &mut out);
                    } else {
                        self.welcome(conn, name, &mut out);
                        out.push(HostOutput::Send {
                            conn,
                            msg: Down::Pass {
                                secret: self.secret.clone(),
                            },
                        });
                        out.push(HostOutput::Knocks(self.knocking().collect()));
                    }
                }
            }
            HostInput::TurnAway { conn } => {
                if matches!(self.conns.get(&conn), Some(Conn::Knocking { .. })) {
                    self.refuse(conn, ByeReason::Denied, &mut out);
                }
            }
            HostInput::Heard(batch) => self.heard(&batch, &mut out),
            HostInput::End => {
                self.end(&mut out);
                return out;
            }
            HostInput::Tick => {}
        }
        self.advance(now_ms, &mut out);
        self.publish(now_ms, &mut out);
        out
    }

    fn message(&mut self, now: i64, conn: ConnId, msg: Up, out: &mut Vec<HostOutput>) {
        let gate = self.gate();
        let joined = match self.conns.get_mut(&conn) {
            None => return,
            Some(Conn::AwaitingHello { .. }) => {
                match msg {
                    Up::Hello {
                        name,
                        version,
                        secret,
                    } => self.hello(conn, name, version, &secret, out),
                    Up::Knock {
                        name,
                        version,
                        code,
                    } => self.knock(now, conn, name, version, code, out),
                    _ => {
                        self.conns.remove(&conn);
                        out.push(HostOutput::Drop { conn });
                    }
                }
                return;
            }
            Some(Conn::Knocking { .. }) => {
                match msg {
                    // Its clock can settle while it waits.
                    Up::Ping { id, sent_ms } => out.push(HostOutput::Send {
                        conn,
                        msg: Down::Pong {
                            id,
                            sent_ms,
                            host_ms: now,
                        },
                    }),
                    Up::Hello { .. } | Up::Knock { .. } => {
                        self.conns.remove(&conn);
                        out.push(HostOutput::Drop { conn });
                        out.push(HostOutput::Knocks(self.knocking().collect()));
                    }
                    Up::Report { .. }
                    | Up::Request { .. }
                    | Up::Listen { .. }
                    | Up::Health { .. }
                    | Up::Media { .. }
                    | Up::Claim { .. } => {}
                }
                return;
            }
            Some(Conn::Joined(member)) => member,
        };
        match msg {
            Up::Hello { .. } | Up::Knock { .. } => {
                self.disconnect(conn, out);
                out.push(HostOutput::Drop { conn });
            }
            Up::Ping { id, sent_ms } => out.push(HostOutput::Send {
                conn,
                msg: Down::Pong {
                    id,
                    sent_ms,
                    host_ms: now,
                },
            }),
            Up::Report {
                state,
                position,
                duration,
                release_matched,
                problem,
                aside,
            } => {
                joined.aside = aside;
                if joined.joining {
                    // Playing members report every second. Silence isn't time in step.
                    if now - joined.reported_ms > 3_000 {
                        joined.in_step_since = None;
                    }
                    let in_step = state == MemberState::Playing
                        && aside.is_none()
                        && self.showing.as_ref().is_some_and(|showing| {
                            (position - showing.playback().expected_at(now)).abs() <= CAUGHT_UP
                        });
                    if in_step {
                        let since = *joined.in_step_since.get_or_insert(now);
                        joined.joining = now - since < JOIN_SETTLE_MS;
                    } else {
                        joined.in_step_since = None;
                    }
                }
                joined.report(now, state, position, duration);
                joined.release_matched = release_matched;
                joined.problem = problem;
            }
            Up::Request {
                action: Action::Play | Action::Pause,
            } if gate == Gate::Lobby => self.deny(conn, out),
            Up::Request { action } if self.settings.anyone_controls => {
                let by = joined.name.clone();
                self.apply(now, action, by, out);
            }
            Up::Request { .. } => self.deny(conn, out),
            Up::Listen { on } => joined.listens = on,
            Up::Media { msg } => out.push(HostOutput::Media { conn, msg }),
            Up::Health { revision, health } => {
                let current = self
                    .showing
                    .as_ref()
                    .is_some_and(|showing| (showing.loaded..=self.revision).contains(&revision));
                let early = joined
                    .health
                    .is_some_and(|(_, at)| now - at < TAKEN_EVERY_MS);
                if current && !early {
                    joined.health = Some((health, now));
                }
            }
            Up::Claim { revision, proof } => {
                let link = self
                    .showing
                    .as_ref()
                    .filter(|showing| (showing.loaded..=self.revision).contains(&revision))
                    .and_then(|showing| showing.link.as_ref());
                if let Some(link) = link
                    && share::claims(&self.secret, &proof, link.addon())
                {
                    let msg = Down::Link {
                        revision,
                        url: WireLink(link.url().as_str().to_owned()),
                        borrowed: false,
                    };
                    out.push(HostOutput::Send { conn, msg });
                }
            }
        }
    }

    /// Lends `conn` the host's link, when the host lends it and has one.
    fn lend(&self, conn: ConnId, out: &mut Vec<HostOutput>) {
        let Some(showing) = self.showing.as_ref().filter(|_| self.settings.lend) else {
            return;
        };
        // Never the addon link itself: it can carry the host's debrid key.
        if let Some(lent) = &showing.lent {
            let msg = Down::Link {
                revision: self.revision,
                url: WireLink(lent.0.as_str().to_owned()),
                borrowed: true,
            };
            out.push(HostOutput::Send { conn, msg });
        }
    }

    /// The offer for the host's link, which only a friend holding its addon can answer.
    fn offer(&self, link: Option<&HostLink>) -> Option<String> {
        link.map(|link| share::offer(&self.secret, link.addon()))
    }

    fn joined_conns(&self) -> impl Iterator<Item = ConnId> + '_ {
        self.conns
            .iter()
            .filter(|(_, state)| matches!(state, Conn::Joined(_)))
            .map(|(&conn, _)| conn)
    }

    /// Whether the host's player should listen: someone matches their copy by its sound.
    pub fn wants_sound(&self) -> bool {
        self.showing.is_some() && self.joined().any(|member| member.listens)
    }

    fn heard(&mut self, batch: &SoundBatch, out: &mut Vec<HostOutput>) {
        if !self.wants_sound() {
            self.sound.clear();
            return;
        }
        let Some(print) = self.sound.hear(batch) else {
            return;
        };
        for (&conn, state) in &self.conns {
            if matches!(state, Conn::Joined(member) if member.listens) {
                out.push(HostOutput::Send {
                    conn,
                    msg: Down::Sound(print.clone()),
                });
            }
        }
    }

    fn deny(&self, conn: ConnId, out: &mut Vec<HostOutput>) {
        out.push(HostOutput::Send {
            conn,
            msg: Down::Notice(Notice {
                kind: NoticeKind::Denied,
                by: self.host.name.clone(),
                at: None,
            }),
        });
    }

    #[cfg(test)]
    pub(super) fn position(&self, now: i64) -> f64 {
        let showing = self.showing.as_ref().expect("media");
        showing.playback().expected_at(now)
    }

    #[cfg(test)]
    pub(super) fn playing(&self) -> bool {
        (self.showing.as_ref()).is_some_and(|showing| showing.phase == Phase::Playing)
    }

    /// Whether the party plays again by itself, once those it waits for are ready or its start
    /// comes. Pausing then is the host's own pause, and it stays paused.
    pub fn resumes_by_itself(&self, now: i64) -> bool {
        self.showing.as_ref().is_some_and(|showing| {
            matches!(
                showing.phase,
                Phase::WaitingForReady { .. } | Phase::WaitingFor { .. }
            ) || showing.playback().starts_after(now)
        })
    }

    /// Whether only friends hold the party, so [`HostInput::PlayOn`] would let it play.
    pub fn can_play_on(&self, now: i64) -> bool {
        let waits = match self.showing.as_ref().map(|showing| showing.phase) {
            Some(Phase::WaitingFor { member, .. }) => member != HOST_ID,
            Some(Phase::WaitingForReady { since, hold }) => {
                hold != StartHold::HostOnly
                    && now - since >= PLAY_ON_AFTER_MS
                    && self.joined().any(Participant::holds_start)
            }
            _ => false,
        };
        waits && !self.host.holds_start()
    }

    fn play_on(&mut self) {
        let Some(showing) = &mut self.showing else {
            return;
        };
        match &mut showing.phase {
            Phase::WaitingForReady { hold, .. } => *hold = StartHold::HostOnly,
            Phase::WaitingFor { .. } => {}
            Phase::Lobby | Phase::Playing | Phase::Paused => return,
        }
        for friend in self
            .participants_mut()
            .filter(|p| p.id != HOST_ID && p.holds_start())
        {
            friend.joining = true;
            friend.in_step_since = None;
            friend.buffering_since = None;
        }
    }

    /// How far ahead to stamp a start: as long as it takes to reach the furthest friend watching.
    /// With nobody else watching there is nothing to line up.
    fn start_lead(&self) -> i64 {
        let leads = self.friends_watching().map(|friend| {
            friend.rtt_ms.map_or(START_LEAD_MS, |rtt| {
                (rtt / 2 + START_SLACK_MS).clamp(*START_LEADS_MS.start(), *START_LEADS_MS.end())
            })
        });
        let lead = leads.max().unwrap_or(0);
        self.start_lead_ms.filter(|_| lead > 0).unwrap_or(lead)
    }

    /// The friends who have the film open or are opening it.
    fn friends_watching(&self) -> impl Iterator<Item = &Participant> {
        self.joined()
            .filter(|p| !matches!(p.state, MemberState::Away | MemberState::Joining))
    }

    /// How many have the film open or are opening it, the host included.
    fn watching(&self) -> usize {
        1 + self.friends_watching().count()
    }

    /// How many friends must stall at once to pause everyone.
    fn stalls_to_wait(&self) -> usize {
        if self.settings.play_through_one && self.watching() >= BIG_PARTY {
            2
        } else {
            1
        }
    }

    /// How each person's source keeps up, by member id, and how many milliseconds ago they
    /// said so. Leaves out anyone without the film open, and anyone not heard from lately.
    pub fn health(&self, now: i64) -> impl Iterator<Item = (u32, SourceHealth, i64)> + '_ {
        std::iter::once(&self.host)
            .chain(self.joined())
            .filter(|person| {
                !matches!(
                    person.state,
                    MemberState::Failed | MemberState::Away | MemberState::Joining
                )
            })
            .filter_map(move |person| {
                let (health, at) = person.health?;
                // The host's own player measures nothing while it is stuck, and is right here.
                let stuck = person.id == HOST_ID && person.state == MemberState::Buffering;
                (stuck || now - at < EXPIRES_MS).then_some((person.id, health, now - at))
            })
    }

    /// What holds the party's timeline now.
    pub fn gate(&self) -> Gate {
        match self.showing.as_ref().map(|showing| showing.phase) {
            None | Some(Phase::Lobby) => Gate::Lobby,
            Some(Phase::WaitingFor { member, .. }) => Gate::Waiting(member),
            Some(_) => Gate::Ready,
        }
    }

    fn hello(
        &mut self,
        conn: ConnId,
        name: String,
        version: u16,
        secret: &PartySecret,
        out: &mut Vec<HostOutput>,
    ) {
        let refusal = if *secret != self.secret {
            Some(ByeReason::BadSecret)
        } else if version != PROTOCOL_VERSION {
            Some(ByeReason::VersionMismatch)
        } else if self.joined().count() + 1 >= MAX_MEMBERS {
            Some(ByeReason::Full)
        } else {
            None
        };
        match refusal {
            Some(reason) => self.refuse(conn, reason, out),
            None => self.welcome(conn, name, out),
        }
    }

    fn knock(
        &mut self,
        now: i64,
        conn: ConnId,
        name: String,
        version: u16,
        code: RoomCode,
        out: &mut Vec<HostOutput>,
    ) {
        let refusal = if self.code != Some(code) {
            Some(ByeReason::BadCode)
        } else if version != PROTOCOL_VERSION {
            Some(ByeReason::VersionMismatch)
        } else if self.joined().count() + 1 >= MAX_MEMBERS || self.knocking().count() >= MAX_KNOCKS
        {
            Some(ByeReason::Full)
        } else {
            None
        };
        if let Some(reason) = refusal {
            self.refuse(conn, reason, out);
            return;
        }
        let name = self.unique_name(name, conn);
        self.conns.insert(conn, Conn::Knocking { name, since: now });
        out.push(HostOutput::Send {
            conn,
            msg: Down::Knocked,
        });
        out.push(HostOutput::Knocks(self.knocking().collect()));
    }

    /// Says why and drops the connection. A knock that leaves updates the host's list.
    fn refuse(&mut self, conn: ConnId, reason: ByeReason, out: &mut Vec<HostOutput>) {
        let knocked = matches!(self.conns.remove(&conn), Some(Conn::Knocking { .. }));
        out.push(HostOutput::Send {
            conn,
            msg: Down::Bye { reason },
        });
        out.push(HostOutput::Drop { conn });
        if knocked {
            out.push(HostOutput::Knocks(self.knocking().collect()));
        }
    }

    /// Who waits to be let in, first knock first.
    fn knocking(&self) -> impl Iterator<Item = Knock> + '_ {
        let mut knocks = self
            .conns
            .iter()
            .filter_map(|(&conn, state)| match state {
                Conn::Knocking { name, since } => Some((*since, conn, name.clone())),
                _ => None,
            })
            .collect::<Vec<_>>();
        knocks.sort();
        knocks
            .into_iter()
            .map(|(_, conn, name)| Knock { conn, name })
    }

    fn welcome(&mut self, conn: ConnId, name: String, out: &mut Vec<HostOutput>) {
        let name = self.unique_name(name, conn);
        let member_id = self.next_member;
        self.next_member += 1;
        let member = Participant {
            waits: self.spent_waits.remove(&name).unwrap_or(0),
            joining: self.showing.as_ref().is_some_and(|showing| {
                matches!(showing.phase, Phase::Playing | Phase::WaitingFor { .. })
            }),
            ..Participant::new(member_id, name.clone())
        };
        self.conns.insert(conn, Conn::Joined(member));
        out.push(HostOutput::Send {
            conn,
            msg: Down::Welcome { member_id },
        });
        if let Some(showing) = &self.showing {
            for msg in [
                Down::Load {
                    media: showing.media.clone(),
                    revision: self.revision,
                    offer: self.offer(showing.link.as_ref()),
                },
                self.published_of(showing).state(self.revision),
            ] {
                out.push(HostOutput::Send { conn, msg });
            }
            self.lend(conn, out);
        } else if self.revision > 0 {
            out.push(HostOutput::Send {
                conn,
                msg: Down::Stop {
                    revision: self.revision,
                },
            });
        }
        self.notify(NoticeKind::Joined, name, None, out);
    }

    /// `name`, or when someone in the party already goes by it, whatever the case, `name (n)`.
    /// Knocks count too, so two people at the door, or one claiming a member's name, never
    /// look alike to the host. `conn` is the asker's own connection, which never clashes.
    fn unique_name(&self, name: String, conn: ConnId) -> String {
        let taken = |candidate: &str| {
            let candidate = candidate.to_lowercase();
            let knocking = self.conns.iter().filter_map(|(&other, state)| match state {
                Conn::Knocking { name, .. } if other != conn => Some(name.as_str()),
                _ => None,
            });
            std::iter::once(self.host.name.as_str())
                .chain(self.joined().map(|p| p.name.as_str()))
                .chain(knocking)
                .any(|name| name.to_lowercase() == candidate)
        };
        if !taken(&name) {
            return name;
        }
        (2..=MAX_MEMBERS + MAX_KNOCKS + 1)
            .map(|n| {
                let suffix = format!(" ({n})");
                let base = name
                    .chars()
                    .take(MAX_NAME - suffix.len())
                    .collect::<String>();
                format!("{}{suffix}", base.trim_end())
            })
            .find(|candidate| !taken(candidate))
            .unwrap_or(name)
    }

    fn disconnect(&mut self, conn: ConnId, out: &mut Vec<HostOutput>) {
        match self.conns.remove(&conn) {
            Some(Conn::Joined(member)) => {
                if member.waits > 0 {
                    self.spent_waits.insert(member.name.clone(), member.waits);
                }
                self.notify(NoticeKind::Left, member.name, None, out);
            }
            Some(Conn::Knocking { .. }) => out.push(HostOutput::Knocks(self.knocking().collect())),
            Some(Conn::AwaitingHello { .. }) | None => {}
        }
    }

    fn load(
        &mut self,
        now: i64,
        media: PartyMedia,
        at: f64,
        link: Option<HostLink>,
        out: &mut Vec<HostOutput>,
    ) {
        self.host.reset();
        for conn in self.conns.values_mut() {
            if let Conn::Joined(member) = conn {
                member.reset();
            }
        }
        let phase = match self.showing.as_ref().map(|showing| showing.phase) {
            None | Some(Phase::Lobby) => Phase::Lobby,
            Some(Phase::Paused) => Phase::Paused,
            Some(_) => Phase::WaitingForReady {
                since: now,
                hold: StartHold::AsSet,
            },
        };
        self.tracks = None;
        self.sound.clear();
        self.switched_ms = None;
        self.spent_waits.clear();
        self.host_stalls = HostStalls::default();
        self.revision += 1;
        self.published = None;
        self.broadcast(
            Down::Load {
                media: media.clone(),
                revision: self.revision,
                offer: self.offer(link.as_ref()),
            },
            out,
        );
        self.showing = Some(Showing {
            media,
            link,
            lent: None,
            loaded: self.revision,
            replaced_ms: if phase == Phase::Lobby {
                self.stopped_ms
            } else {
                Some(now)
            },
            phase,
            anchor_position: within(at, None),
            anchor_host_ms: now,
        });
        let conns = self.joined_conns().collect::<Vec<_>>();
        for conn in conns {
            self.lend(conn, out);
        }
    }

    fn stop(&mut self, now: i64, out: &mut Vec<HostOutput>) {
        if self.showing.take().is_none() {
            return;
        }
        self.stopped_ms = Some(now);
        self.host.reset();
        for conn in self.conns.values_mut() {
            if let Conn::Joined(member) = conn {
                member.reset();
            }
        }
        self.tracks = None;
        self.sound.clear();
        self.switched_ms = None;
        self.spent_waits.clear();
        self.host_stalls = HostStalls::default();
        self.revision += 1;
        self.published = None;
        self.broadcast(
            Down::Stop {
                revision: self.revision,
            },
            out,
        );
    }

    fn apply(&mut self, now: i64, action: Action, by: String, out: &mut Vec<HostOutput>) {
        // Still opening or filling its cache: resuming now would only stop again for them. A
        // host whose player failed has no picture to play either; a failed friend does not
        // hold the rest.
        let unready = self.host.state == MemberState::Failed
            || std::iter::once(&self.host).chain(self.joined()).any(|p| {
                p.aside.is_none()
                    && matches!(p.state, MemberState::Loading | MemberState::Buffering)
            });
        let lead = self.start_lead();
        let Some(showing) = &mut self.showing else {
            return;
        };
        let unready = unready || showing.crossed(now);
        let expected = showing.playback().expected_at(now);
        // Pausing stops where the host's picture is. Each start costs its player a few frames,
        // and a pause at the timeline's spot instead would add them up.
        let position = (self.host.playing_at(now))
            .filter(|here| {
                action == Action::Pause
                    && self.host.reported_ms > showing.anchor_host_ms
                    && (here - expected).abs() <= HOST_DRIFT
            })
            .unwrap_or(expected);
        let (phase, position, kind) = match (action, showing.phase) {
            (Action::Play, Phase::Paused) if unready => (
                Phase::WaitingForReady {
                    since: now,
                    hold: StartHold::AsSet,
                },
                position,
                NoticeKind::Played,
            ),
            (Action::Play, Phase::Paused) => (Phase::Playing, position, NoticeKind::Played),
            (Action::Play, _) | (Action::Pause, Phase::Paused | Phase::Lobby) => return,
            (Action::Pause, _) => (Phase::Paused, position, NoticeKind::Paused),
            // Everyone stalls fetching the new spot: hold the party there until all are ready.
            (
                Action::Seek { to },
                Phase::Playing | Phase::WaitingFor { .. } | Phase::WaitingForReady { .. },
            ) if self.settings.wait_for_everyone => (
                Phase::WaitingForReady {
                    since: now,
                    hold: StartHold::AsSet,
                },
                to,
                NoticeKind::Seeked,
            ),
            (Action::Seek { to }, phase) => (phase, to, NoticeKind::Seeked),
        };
        if kind == NoticeKind::Played && phase == Phase::Playing {
            showing.start(now, lead, position, self.host.duration);
        } else {
            showing.set(now, phase, position, self.host.duration);
        }
        let at = showing.anchor_position;
        // A host already paused at the new spot keeps its state: its player barely moves for
        // so small a seek, and may report nothing more that would release the party.
        if kind == NoticeKind::Seeked && matches!(phase, Phase::WaitingForReady { .. }) {
            for p in self.participants_mut().filter(|p| {
                p.id != HOST_ID || p.state != MemberState::Paused || p.paused_elsewhere(at)
            }) {
                if !matches!(
                    p.state,
                    MemberState::Failed | MemberState::Away | MemberState::Joining
                ) {
                    p.state = MemberState::Loading;
                }
            }
        }
        self.notify(kind, by, Some(at), out);
    }

    /// Moves the party along on time alone: readiness, buffer waits and their limits, and
    /// mismatch notices.
    fn advance(&mut self, now: i64, out: &mut Vec<HostOutput>) {
        let stale = self
            .conns
            .iter()
            .filter(|(_, conn)| {
                matches!(conn, Conn::AwaitingHello { since } if now - since > HELLO_TIMEOUT_MS)
            })
            .map(|(&conn, _)| conn)
            .collect::<Vec<_>>();
        for conn in stale {
            self.conns.remove(&conn);
            out.push(HostOutput::Drop { conn });
        }
        let unanswered = self
            .conns
            .iter()
            .filter(|(_, conn)| {
                matches!(conn, Conn::Knocking { since, .. } if now - since > KNOCK_TIMEOUT_MS)
            })
            .map(|(&conn, _)| conn)
            .collect::<Vec<_>>();
        for conn in unanswered {
            self.refuse(conn, ByeReason::Unanswered, out);
        }
        let Some(phase) = self.showing.as_ref().map(|showing| showing.phase) else {
            return;
        };
        let wait = self.settings.wait_for_everyone;
        let needed = self.stalls_to_wait();
        let lead = self.start_lead();
        let mut notices = Vec::new();
        let mut stopped_at = None;
        let mut host_stalled = false;
        let next = match phase {
            Phase::WaitingForReady { since, hold } => {
                let skips = match hold {
                    StartHold::Everyone => false,
                    StartHold::AsSet => !wait,
                    StartHold::HostOnly => true,
                };
                let timed_out = skips || now - since > READY_TIMEOUT_MS;
                let anchor = self.showing.as_ref().map(|showing| showing.anchor_position);
                let crossing = self
                    .showing
                    .as_ref()
                    .is_some_and(|showing| showing.crossed(now));
                let (mut friends_held, mut host_held) = (false, false);
                for member in self.participants_mut().filter(|p| {
                    p.holds_start()
                        || anchor.is_some_and(|at| p.paused_elsewhere(at))
                        || (crossing && p.id != HOST_ID && p.state != MemberState::Failed)
                }) {
                    // The host's picture is the party's: starting without it only plays
                    // friends ahead until the timeline snaps back to the host.
                    if member.id == HOST_ID {
                        host_held = true;
                        continue;
                    }
                    friends_held = true;
                    member.late |= timed_out;
                    // Given up on: the stall it is still in holds nothing more. A new one does.
                    if timed_out {
                        member.buffering_since = None;
                    }
                }
                (!host_held && (!friends_held || timed_out)).then_some(Phase::Playing)
            }
            Phase::Playing
                if wait
                    && self
                        .switched_ms
                        .is_some_and(|at| now - at < TRACK_SWITCH_GRACE_MS) =>
            {
                None
            }
            Phase::Playing if wait => {
                let mut stalled = self
                    .participants_mut()
                    .filter(|p| {
                        p.can_hold()
                            && p.buffering_since
                                .is_some_and(|since| now - since > BUFFER_GRACE_MS)
                    })
                    .collect::<Vec<_>>();
                let holds = stalled.len() >= needed || stalled.iter().any(|p| p.id == HOST_ID);
                stalled.first_mut().filter(|_| holds).map(|holder| {
                    holder.waits = holder.waits.saturating_add(1);
                    stopped_at = Some(holder.position);
                    notices.push((NoticeKind::WaitingFor, holder.name.clone()));
                    host_stalled = holder.id == HOST_ID;
                    Phase::WaitingFor {
                        member: holder.id,
                        since: now,
                    }
                })
            }
            Phase::WaitingFor { member, since } => {
                let timed_out = member != HOST_ID && now - since > WAIT_LIMIT_MS;
                let mut host_held = member == HOST_ID && now - since < self.host_stalls.hold_ms();
                let mut friends_held = 0;
                let mut given_up = timed_out;
                for p in self.participants_mut() {
                    let holder = p.id == member;
                    if holder && timed_out {
                        p.waits = WAITS_PER_MEDIA;
                    }
                    given_up |= holder && p.joining;
                    if !p.stalls_in(p.state) {
                        continue;
                    }
                    if p.id == HOST_ID {
                        host_held = true;
                    } else if p.can_hold() || (holder && !p.joining) {
                        friends_held += 1;
                    }
                }
                let track_grace = self
                    .switched_ms
                    .is_some_and(|at| now - at < TRACK_SWITCH_GRACE_MS);
                if !wait || !(host_held || friends_held >= needed) {
                    Some(Phase::Playing)
                } else if !given_up {
                    None
                } else if self.host.stalls_in(self.host.state) {
                    // Given up on a friend while the host stands still: the host's picture is
                    // the party's, so the wait is the host's now.
                    if !track_grace {
                        notices.push((NoticeKind::WaitingFor, self.host.name.clone()));
                    }
                    host_stalled = true;
                    Some(Phase::WaitingFor {
                        member: HOST_ID,
                        since: now,
                    })
                } else {
                    Some(Phase::Playing)
                }
            }
            Phase::Lobby | Phase::Playing | Phase::Paused => None,
        };
        let host_duration = self.host.duration;
        for conn in self.conns.values_mut() {
            let Conn::Joined(member) = conn else {
                continue;
            };
            if !member.release_matched && !member.told_release {
                member.told_release = true;
                notices.push((NoticeKind::DifferentRelease, member.name.clone()));
            }
            let differs = matches!((member.duration, host_duration),
                (Some(theirs), Some(ours)) if (theirs - ours).abs() > LENGTH_TOLERANCE);
            // No length yet means another copy is opening, whose length is news again.
            member.told_length &= member.duration.is_some();
            if differs && !member.told_length {
                member.told_length = true;
                notices.push((NoticeKind::DifferentLength, member.name.clone()));
            }
        }
        if let (Some(next), Some(showing)) = (next, &mut self.showing) {
            let expected = showing.playback().expected_at(now);
            let position = stopped_at
                .filter(|at| (expected - CATCH_UP..=expected).contains(at))
                .unwrap_or(expected);
            if next == Phase::Playing {
                showing.start(now, lead, position, host_duration);
            } else {
                showing.set(now, next, position, host_duration);
            }
            if host_stalled {
                self.host_stalls.stalled(position);
            }
        }
        if let Some(showing) = &mut self.showing
            && showing.phase == Phase::Playing
            && let Some(here) = self.host.playing_at(now)
            && self.host.reported_ms - showing.anchor_host_ms >= SETTLE_MS
            && (here - showing.playback().expected_at(now)).abs() > HOST_DRIFT
        {
            showing.set(now, Phase::Playing, here, host_duration);
        }
        for (kind, by) in notices {
            let at = match (kind, &self.showing) {
                (NoticeKind::WaitingFor, Some(showing)) => Some(showing.anchor_position),
                _ => None,
            };
            self.notify(kind, by, at, out);
        }
    }

    /// Sends the party's state whenever it changes, and every 5 s as a refresh; and the roster
    /// when someone joins or leaves, and when only reports moved it, at most once a tick.
    fn publish(&mut self, now: i64, out: &mut Vec<HostOutput>) {
        let current = self
            .showing
            .as_ref()
            .map(|showing| self.published_of(showing));
        let changed = current
            .as_ref()
            .is_some_and(|current| self.published.as_ref() != Some(current));
        // Who is where goes out first whenever the party moves, so a friend never reads the
        // party as started while its roster still shows the host before it began loading.
        self.publish_roster(now, changed, out);
        let Some(current) = current else {
            return;
        };
        if changed {
            self.revision += 1;
            if self.published.as_ref().map(|published| published.playback) != Some(current.playback)
            {
                out.push(HostOutput::Apply(current.playback));
            }
            self.published = Some(current.clone());
        }
        if changed || now - self.published_ms >= REFRESH_MS {
            self.published_ms = now;
            self.broadcast(current.state(self.revision), out);
        }
    }

    /// The roster when someone joins or leaves, when `now_due`, and when only reports moved
    /// it, at most once a tick.
    fn publish_roster(&mut self, now: i64, now_due: bool, out: &mut Vec<HostOutput>) {
        let roster = std::iter::once(self.host.view(true))
            .chain(self.joined().map(|member| member.view(false)))
            .collect::<Vec<_>>();
        let ids = |roster: &[MemberView]| roster.iter().map(|m| m.member_id).collect::<Vec<_>>();
        let due = now_due
            || ids(&roster) != ids(&self.roster)
            || self
                .roster_ms
                .is_none_or(|at| now.saturating_sub(at) >= ROSTER_EVERY_MS);
        if roster != self.roster && due {
            self.roster = roster.clone();
            self.roster_ms = Some(now);
            self.broadcast(
                Down::Roster {
                    members: roster.clone(),
                },
                out,
            );
            out.push(HostOutput::Roster(roster));
        }
    }

    fn published_of(&self, showing: &Showing) -> Published {
        Published {
            playback: showing.playback(),
            anyone_controls: self.settings.anyone_controls,
            gate: self.gate(),
            tracks: self.tracks.clone(),
        }
    }

    fn end(&mut self, out: &mut Vec<HostOutput>) {
        self.ended = true;
        for (&conn, state) in &self.conns {
            if matches!(state, Conn::Joined(_) | Conn::Knocking { .. }) {
                out.push(HostOutput::Send {
                    conn,
                    msg: Down::Bye {
                        reason: ByeReason::HostLeft,
                    },
                });
            }
        }
        for conn in std::mem::take(&mut self.conns).into_keys() {
            out.push(HostOutput::Drop { conn });
        }
    }

    fn notify(&self, kind: NoticeKind, by: String, at: Option<f64>, out: &mut Vec<HostOutput>) {
        let notice = Notice { kind, by, at };
        self.broadcast(Down::Notice(notice.clone()), out);
        out.push(HostOutput::Notice(notice));
    }

    fn broadcast(&self, msg: Down, out: &mut Vec<HostOutput>) {
        for (&conn, state) in &self.conns {
            if matches!(state, Conn::Joined(_)) {
                out.push(HostOutput::Send {
                    conn,
                    msg: msg.clone(),
                });
            }
        }
    }

    fn joined(&self) -> impl Iterator<Item = &Participant> {
        self.conns.values().filter_map(|conn| match conn {
            Conn::Joined(member) => Some(member),
            Conn::AwaitingHello { .. } | Conn::Knocking { .. } => None,
        })
    }

    fn participants_mut(&mut self) -> impl Iterator<Item = &mut Participant> {
        std::iter::once(&mut self.host).chain(self.conns.values_mut().filter_map(
            |conn| match conn {
                Conn::Joined(member) => Some(member),
                Conn::AwaitingHello { .. } | Conn::Knocking { .. } => None,
            },
        ))
    }
}

/// A position members accept: on the media, and never past its end.
fn within(position: f64, duration: Option<f64>) -> f64 {
    let end = duration
        .filter(|duration| duration.is_finite() && *duration > 0.0)
        .map_or(MAX_POSITION, |duration| duration.min(MAX_POSITION));
    if position.is_finite() {
        position.clamp(0.0, end)
    } else {
        0.0
    }
}
