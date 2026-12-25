use super::{
    align::{Aligner, SoundMatch},
    clock::ClockSync,
    code::RoomCode,
    drift::{Correction, SEEK_COOLDOWN_MS, SEEK_LEAD, correct},
    health::{CHANGED_EVERY_MS, REPEAT_EVERY_MS, Shortfall, SourceHealth},
    media::MediaDown,
    offset::TimelineOffset,
    protocol::{
        Action, Aside, ByeReason, Down, Gate, MAX_POSITION, MemberState, MemberView, Notice,
        PartyMedia, PlaybackState, Problem, TrackChoice, Up,
    },
    share::{self, Hidden, SharedLink},
    sound::{RATE, SoundBatch},
    transport::PartySecret,
    version::{Capabilities, PROTOCOL_VERSION, Support},
};

const FAST_PING_MS: i64 = 2_000;
const SLOW_PING_MS: i64 = 10_000;
/// Pings run fast for this long after joining or after the clock went stale.
const FAST_PING_WINDOW_MS: i64 = 10_000;
const REPORT_EVERY_MS: i64 = 1_000;
/// A paused or waiting player whose position moves this far reports again.
const JUMP: f64 = 1.0;
/// A new timeline this close to the one already playing continues it without a seek.
const CONTINUOUS: f64 = 0.25;
/// A new offset is sought to once it has stood this long, so quick steps make one seek.
const OFFSET_SETTLE_MS: i64 = 300;
/// Each load sets off a details fetch and a stream lookup across every addon.
const LOAD_EVERY_MS: i64 = 2_000;
/// Every print is searched for, so a host may send them at four times the speed they play, with
/// this much in hand for a late start.
const PRINT_MS: i64 = 1_000 / RATE as i64 / 4;
const PRINTS_AHEAD_MS: i64 = 5_000;
/// The furthest past the party a seek may aim to cover its own loading.
const MAX_LEAD: f64 = 15.0;
/// A player that still plays against a paused party, or the other way round, this long after
/// it was last told is told again: a file still opening can lose what it was told.
const TELL_AGAIN_MS: i64 = 3_000;
/// The host tells everyone of a start a fifth of a second ahead. One further off than this means
/// the host's clock is wrong here, and holding the player for it would leave this member behind.
const START_WITHIN_MS: i64 = 1_500;
/// A source this slow and this often dry is worth swapping, not only waiting out.
const STALLS_BEHIND: u8 = 2;

// ponytail: one input lives per message and goes at once; boxing `Down` buys nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum MemberInput {
    /// Send `hello`; the connection to the host is open.
    Start,
    Down(Down),
    /// The local player's latest state and position, on this member's own copy.
    Player {
        state: MemberState,
        position: f64,
        duration: Option<f64>,
    },
    /// The links of this member's installed addons, to answer the host's offer with. They
    /// never leave this machine.
    Addons(Vec<url::Url>),
    /// Whether this member's window is behind another one. Its loading then holds nobody.
    Background(bool),
    /// Whether this member found the host's release among its own streams.
    Release {
        matched: bool,
    },
    /// Whether this copy is surely of what the host plays: a film, the same file, or an episode
    /// both copies name. Otherwise a theme two episodes share could pass for a match. Media the
    /// host loads next starts out unsure.
    SameTitle(bool),
    /// Why this member can't play, or `None` once it can.
    Problem(Option<Problem>),
    /// The member's own controls, seeks in this copy's time. They ask the host; the player
    /// moves when the host answers.
    Local(Action),
    /// How far this member's copy runs from the host's. Only this player moves.
    Offset(TimelineOffset),
    /// Whether to match this copy with the host's by sound. Asking again starts over.
    Listen(bool),
    /// What this member's player just heard itself play. It never leaves this machine.
    Heard(SoundBatch),
    /// How this member's source keeps up, each time its player measures it.
    Health(SourceHealth),
    /// This member is choosing or opening another copy on their own, so until that copy has
    /// caught up, its loading holds nobody.
    Detour,
    /// Whether the party should go on without this member whenever it loads or stalls, for the
    /// rest of the film.
    NoWait(bool),
    /// The player opened a new file and lost whatever it was told before; the party's
    /// timeline applies again. Reports after this one are about the new file.
    Reopened,
    /// Back in the party with the host's media still open and following it: this is where the
    /// player is now. It is only sought when the party is elsewhere.
    Resumed {
        state: MemberState,
        position: f64,
        duration: Option<f64>,
    },
    /// The link this member borrows ran out. Answered by a new `Link`, or by `NotLent`.
    Renew,
    Leave,
    /// About every 250 ms.
    Tick,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MemberOutput {
    Send(Up),
    Welcomed {
        member_id: u32,
    },
    /// The host has the knock and has yet to answer it.
    Knocked,
    /// Let in by room code: the party secret, to rejoin with if the connection drops.
    Pass(PartySecret),
    /// Open this media paused; the party's state follows.
    Load(PartyMedia),
    /// This member holds the host's addon and asked for its link: a `Link` should follow.
    Claimed,
    /// The host's link to what plays.
    Link(SharedLink),
    /// The host lends no link now. With `later`, asking again after a while may work.
    NotLent {
        later: bool,
    },
    SetPaused(bool),
    Seek(f64),
    SetSpeed(f64),
    /// Whether this member's controls do anything.
    Controls {
        anyone_controls: bool,
    },
    /// The host's tracks for the current media, when they change.
    Tracks(TrackChoice),
    /// What holds the party, when that changes; `Ready` once the party ends.
    Gate(Gate),
    Roster(Vec<MemberView>),
    /// What matching by sound has found, when that changes. Only [`MemberInput::Offset`]
    /// moves the player.
    Sound(SoundMatch),
    Notice(Notice),
    /// About streaming the host's file.
    Media(MediaDown),
    /// The host left the film: close it and wait in the lobby.
    Stop,
    /// The host ended the connection. The player keeps playing.
    Ended(ByeReason),
}

/// One member's side of a party. Feed it every input with the member's monotonic `now_ms`.
#[derive(Debug)]
pub struct MemberSession {
    name: String,
    entry: Entry,
    link: Link,
    clock: ClockSync,
    pings: Pings,
    revision: Option<u64>,
    media: Option<PartyMedia>,
    opener: Opener,
    playback: Option<PlaybackState>,
    applied: Option<PlaybackState>,
    anyone_controls: Option<bool>,
    tracks: Option<TrackChoice>,
    gate: Option<Gate>,
    speed: f64,
    last_seek_ms: Option<i64>,
    /// The last seek, until the player is there.
    landing: Option<Landing>,
    /// How far past the party the next seek aims: what the last one needed to land on it.
    lead: f64,
    /// When the player was last paused or resumed.
    told_ms: i64,
    /// The host's media has yet to open here, so what the player says, plays and hears is
    /// still the copy before it.
    opening: bool,
    /// The player has a file, or is opening one.
    has_file: bool,
    /// Back to zero with every load: it belongs to one pair of copies.
    offset: TimelineOffset,
    /// When a changed offset is due to move the player.
    offset_due_ms: Option<i64>,
    listens: bool,
    aligner: Aligner,
    /// The party secret, once known: from the invite, or from the host after a knock.
    secret: Option<PartySecret>,
    addons: Hidden<Vec<url::Url>>,
    /// The host's offer for what plays, while it stands.
    offer: Option<String>,
    /// The revision what plays loaded with. Claims name it; links name it or a later one.
    loaded: Option<u64>,
    /// The addon that answered the offer.
    claimed: Option<Hidden<url::Url>>,
    /// The host's offer waits for an answer, sent once the load it is about has gone out, so
    /// the app never takes the answer for the media before.
    claim_due: bool,
    /// The host's link, held for the same reason until the load it is about has gone out.
    link_due: Option<SharedLink>,
    background: bool,
    /// What the host can do too, once it has said.
    capabilities: Capabilities,
    sound: SoundMatch,
    /// When the prints taken so far will have been earned.
    prints_until_ms: i64,
    /// How far ahead of the party this copy last was, in seconds.
    drift: Option<f64>,
    /// Held paused at the start of a copy the party has not reached yet.
    early: bool,
    detour: bool,
    no_wait: bool,
    player: Option<Player>,
    /// The player followed the party before the connection dropped, and has yet to again.
    resumed: bool,
    release_matched: bool,
    problem: Option<Problem>,
    reported: Option<Reported>,
    /// What the player last measured, and whether the host has yet to hear it.
    health: Option<(SourceHealth, bool)>,
    /// What the host was last told about this media, and when.
    told_health: Option<(SourceHealth, i64)>,
    shortfall: Shortfall,
    /// How often this copy ran dry while playing.
    stalls: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Link {
    Idle,
    Joining,
    Joined,
    Ended,
}

#[derive(Debug, Default)]
struct Pings {
    next_id: u32,
    window_from: i64,
    last_ms: Option<i64>,
}

#[derive(Clone, Copy, Debug)]
struct Player {
    state: MemberState,
    position: f64,
    duration: Option<f64>,
    at_ms: i64,
}

#[derive(Clone, Copy, Debug)]
struct Landing {
    target: f64,
    /// The party has played on since the seek, so how long it takes to land is what it costs.
    timed: bool,
}

/// Hands on the host's media at most once every [`LOAD_EVERY_MS`], the latest winning.
#[derive(Debug, Default)]
struct Opener {
    opened: Option<(PartyMedia, i64)>,
    /// The player has reopened since it was handed `opened`.
    open: bool,
    pending: Option<PartyMedia>,
}

/// What [`Opener::due`] decided.
#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
enum Due {
    Load(PartyMedia),
    /// Media came back to what the player was last handed, so nothing loads.
    Already,
    Nothing,
}

impl Opener {
    fn offer(&mut self, media: PartyMedia) {
        self.pending = Some(media);
    }

    fn due(&mut self, now: i64) -> Due {
        let Some(media) = self.pending.take() else {
            return Due::Nothing;
        };
        match &self.opened {
            Some((opened, _)) if *opened == media => Due::Already,
            Some((_, at)) if now.saturating_sub(*at) < LOAD_EVERY_MS => {
                self.pending = Some(media);
                Due::Nothing
            }
            _ => {
                self.opened = Some((media.clone(), now));
                self.open = false;
                Due::Load(media)
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Reported {
    state: MemberState,
    aside: Option<Aside>,
    position: f64,
    release_matched: bool,
    problem: Option<Problem>,
    at_ms: i64,
}

/// How this member gets in.
#[derive(Clone, Debug)]
enum Entry {
    /// The secret from a full invite: straight in.
    Secret(PartySecret),
    /// A room code: in once the host says so.
    Code(RoomCode),
}

/// Whether a start the host has announced is further off than it ever announces one.
fn too_soon(playback: PlaybackState, host_now: i64) -> bool {
    playback.playing && playback.anchor_host_ms.saturating_sub(host_now) > START_WITHIN_MS
}

impl MemberSession {
    /// `secret` comes from the invite.
    pub fn new(name: String, secret: PartySecret) -> Self {
        Self::entering(name, Entry::Secret(secret))
    }

    /// Joins by room code: the host lets this member in, or turns it away.
    pub fn with_code(name: String, code: RoomCode) -> Self {
        Self::entering(name, Entry::Code(code))
    }

    fn entering(name: String, entry: Entry) -> Self {
        Self {
            name,
            link: Link::Idle,
            clock: ClockSync::new(),
            pings: Pings::default(),
            revision: None,
            media: None,
            opener: Opener::default(),
            playback: None,
            applied: None,
            anyone_controls: None,
            tracks: None,
            gate: None,
            speed: 1.0,
            drift: None,
            last_seek_ms: None,
            landing: None,
            lead: SEEK_LEAD,
            told_ms: 0,
            opening: false,
            has_file: false,
            offset: TimelineOffset::default(),
            offset_due_ms: None,
            listens: false,
            aligner: Aligner::default(),
            secret: match &entry {
                Entry::Secret(secret) => Some(secret.clone()),
                Entry::Code(_) => None,
            },
            addons: Hidden::default(),
            offer: None,
            loaded: None,
            claimed: None,
            claim_due: false,
            link_due: None,
            background: false,
            capabilities: Capabilities::NONE,
            sound: SoundMatch::default(),
            prints_until_ms: 0,
            early: false,
            detour: false,
            no_wait: false,
            player: None,
            resumed: false,
            release_matched: true,
            problem: None,
            reported: None,
            health: None,
            told_health: None,
            shortfall: Shortfall::default(),
            stalls: 0,
            entry,
        }
    }

    pub fn handle(&mut self, now_ms: i64, input: MemberInput) -> Vec<MemberOutput> {
        let mut out = Vec::new();
        if self.link == Link::Ended {
            return out;
        }
        if self.clock.note_local_time(now_ms) {
            self.pings.window_from = now_ms;
            self.pings.last_ms = None;
        }
        let mut moved = false;
        match input {
            MemberInput::Start if self.link == Link::Idle => {
                self.link = Link::Joining;
                self.pings.window_from = now_ms;
                let name = self.name.clone();
                let version = PROTOCOL_VERSION;
                out.push(MemberOutput::Send(match &self.entry {
                    Entry::Secret(secret) => Up::Hello {
                        name,
                        version,
                        secret: secret.clone(),
                    },
                    Entry::Code(code) => Up::Knock {
                        name,
                        version,
                        code: *code,
                    },
                }));
                out.push(MemberOutput::Send(Up::Supports {
                    support: Support::HERE,
                }));
            }
            MemberInput::Start => {}
            MemberInput::Down(msg) => self.down(now_ms, msg, &mut out),
            MemberInput::Player {
                state,
                position,
                duration,
            } => {
                // The copy before can still play, pause or end here; only its failing or the
                // person leaving says anything about the host's media.
                let (state, position, duration) = match state {
                    MemberState::Failed | MemberState::Away | MemberState::Joining => {
                        (state, position, duration)
                    }
                    _ if self.opening => (MemberState::Loading, 0.0, None),
                    _ => (state, position, duration),
                };
                self.has_file = true;
                let ran_dry = state == MemberState::Buffering
                    && (self.player).is_some_and(|player| player.state == MemberState::Playing)
                    && self.landing.is_none();
                if ran_dry {
                    self.stalls = self.stalls.saturating_add(1);
                }
                self.player = Some(Player {
                    state,
                    position,
                    duration,
                    at_ms: now_ms,
                });
                self.landed(now_ms);
                let party_plays = self.playback.is_some_and(|playback| playback.playing);
                // Just after a seek the player may still read as where it was.
                let settled = self.offset_due_ms.is_none()
                    && self
                        .last_seek_ms
                        .is_none_or(|at| now_ms - at >= SEEK_COOLDOWN_MS);
                self.detour &= match state {
                    MemberState::Failed => false,
                    MemberState::Playing => !settled,
                    MemberState::Paused | MemberState::Ready => party_plays || !settled,
                    _ => true,
                };
                moved = true;
            }
            MemberInput::Addons(addons) => {
                self.addons = Hidden(addons);
                self.claim_due = true;
            }
            MemberInput::Background(background) => self.background = background,
            MemberInput::Release { matched } => self.release_matched = matched,
            MemberInput::SameTitle(same) => self.aligner.trust(same),
            MemberInput::Problem(problem) => self.problem = problem,
            MemberInput::Offset(offset) => {
                if self.offset != offset {
                    self.offset = offset;
                    self.offset_due_ms = Some(now_ms + OFFSET_SETTLE_MS);
                    // A copy still opening starts from its offset, with everyone else.
                    self.detour |= self
                        .player
                        .is_some_and(|player| player.state != MemberState::Loading);
                }
            }
            MemberInput::Listen(on) => {
                self.aligner.forget();
                if self.listens != on {
                    self.listens = on;
                    if self.link == Link::Joined {
                        out.push(MemberOutput::Send(Up::Listen { on }));
                    }
                }
            }
            MemberInput::Heard(batch) => {
                if self.listens && !self.opening {
                    self.aligner.hear(&batch);
                }
            }
            MemberInput::Health(health) => {
                self.shortfall.hear(now_ms, health);
                self.health = Some((health, true));
            }
            MemberInput::Detour => self.detour = true,
            MemberInput::NoWait(on) => self.no_wait = on,
            MemberInput::Reopened => self.reopened(),
            MemberInput::Resumed {
                state,
                position,
                duration,
            } => {
                self.reopened();
                if !self.opening {
                    // The offset it already plays at moves nothing.
                    self.offset_due_ms = None;
                    self.resumed = true;
                    self.player = Some(Player {
                        state,
                        position,
                        duration,
                        at_ms: now_ms,
                    });
                }
            }
            MemberInput::Renew => {
                let renews = self.capabilities.has(Capabilities::RENEW_LENT);
                match self.loaded {
                    // The film the player is on is no longer what the host lends for.
                    _ if self.opener.pending.is_some() => {
                        out.push(MemberOutput::NotLent { later: true });
                    }
                    Some(revision) if self.link == Link::Joined && renews => {
                        out.push(MemberOutput::Send(Up::Renew { revision }));
                    }
                    _ => out.push(MemberOutput::NotLent {
                        later: self.link != Link::Joined,
                    }),
                }
            }
            MemberInput::Local(action) => {
                if self.link == Link::Joined {
                    let action = match action {
                        Action::Seek { to } => Action::Seek {
                            to: self.offset.to_host(to),
                        },
                        action => action,
                    };
                    out.push(MemberOutput::Send(Up::Request { action }));
                }
            }
            MemberInput::Leave => {
                self.end(&mut out);
                return out;
            }
            MemberInput::Tick => {}
        }
        if self.link == Link::Ended {
            return out;
        }
        match self.opener.due(now_ms) {
            Due::Load(media) => {
                self.opening = std::mem::replace(&mut self.has_file, true);
                // One set while this waited was for the copy before.
                self.forget_offset();
                out.push(MemberOutput::Load(media));
            }
            // Sent elsewhere and back before anything else loaded: the copy open here is the
            // host's media again, once its own load has opened.
            Due::Already => self.opening = !self.opener.open,
            Due::Nothing => {}
        }
        if self.claim_due && self.opener.pending.is_none() {
            self.claim_due = false;
            self.claim(&mut out);
        }
        if self.opener.pending.is_none()
            && let Some(link) = self.link_due.take()
        {
            out.push(MemberOutput::Link(link));
        }
        self.follow(now_ms, &mut out);
        self.tell_again(now_ms, &mut out);
        if moved {
            self.correct(now_ms, &mut out);
        }
        self.keep_alive(now_ms, &mut out);
        let sound = if self.listens {
            self.aligner.state()
        } else {
            SoundMatch::Off
        };
        if self.sound != sound {
            self.sound = sound;
            out.push(MemberOutput::Sound(sound));
        }
        out
    }

    /// A file is open that has been told nothing yet.
    fn reopened(&mut self) {
        self.aligner.forget();
        self.applied = None;
        self.early = false;
        self.tracks = None;
        // A new file starts at normal speed.
        self.speed = 1.0;
        self.forget_seek();
        self.opener.open = true;
        // While newer media waits its turn to load, this is still the copy before it.
        self.opening = self.opener.pending.is_some();
        self.has_file = true;
        // What the file before it last said is not news about this one.
        self.player = None;
        self.resumed = false;
        self.health = None;
        self.forget_stalls();
    }

    fn forget_stalls(&mut self) {
        self.shortfall = Shortfall::default();
        self.stalls = 0;
    }

    /// Whether this source keeps running dry because it is slower than the film, so a lighter
    /// copy would serve better than another wait.
    pub fn behind(&self, now_ms: i64) -> bool {
        self.stalls >= STALLS_BEHIND && self.shortfall.sustained(now_ms)
    }

    fn down(&mut self, now: i64, msg: Down, out: &mut Vec<MemberOutput>) {
        match msg {
            Down::Welcome { member_id } => {
                if self.link == Link::Joining {
                    self.link = Link::Joined;
                    // What is open from before may not be what the host plays.
                    self.await_file();
                    out.push(MemberOutput::Welcomed { member_id });
                    if self.listens {
                        out.push(MemberOutput::Send(Up::Listen { on: true }));
                    }
                }
            }
            Down::Pass { secret } => {
                if self.link == Link::Joined && matches!(self.entry, Entry::Code(_)) {
                    self.secret = Some(secret.clone());
                    out.push(MemberOutput::Pass(secret));
                    self.claim_due = true;
                }
            }
            Down::Knocked => {
                if self.link == Link::Joining {
                    out.push(MemberOutput::Knocked);
                }
            }
            Down::Pong {
                sent_ms, host_ms, ..
            } => {
                if self.clock.record(sent_ms, host_ms, now) {
                    self.pings.window_from = now;
                }
            }
            Down::Load {
                media,
                revision,
                offer,
            } => {
                let repeat = self.revision == Some(revision) && self.media.as_ref() == Some(&media);
                if self.stale(revision) || repeat {
                    return;
                }
                self.revision = Some(revision);
                // The same film from another source is still the film it was asked for.
                self.no_wait &= self.media.as_ref().is_some_and(|held| {
                    (&held.film_id, &held.video_id) == (&media.film_id, &media.video_id)
                });
                self.media = Some(media.clone());
                self.offer = offer;
                self.loaded = Some(revision);
                self.claimed = None;
                self.link_due = None;
                (self.health, self.told_health) = (None, None);
                self.forget_stalls();
                self.resumed = false;
                self.playback = None;
                // The host forgot every member's state, so the next report goes out even if unchanged.
                self.reported = None;
                self.applied = None;
                self.tracks = None;
                // Opening a new source resets the player's speed.
                self.speed = 1.0;
                self.forget_seek();
                self.forget_offset();
                self.aligner = Aligner::default();
                self.detour = false;
                self.await_file();
                self.opener.offer(media);
                self.claim_due = true;
            }
            Down::Link {
                revision,
                url,
                borrowed,
            } => {
                // Newer than what loaded here: about it, as any older one is about the media before.
                if self.loaded.is_none_or(|loaded| revision < loaded) {
                    return;
                }
                let Some(link) = url.shared(borrowed) else {
                    return;
                };
                // A friend's own link comes from the addon it answered for, and nowhere else.
                let own = self
                    .claimed
                    .as_ref()
                    .is_some_and(|addon| share::same_site(&link.url, &addon.0));
                if borrowed || own {
                    self.link_due = Some(link);
                }
            }
            Down::State {
                revision,
                playback,
                anyone_controls,
                gate,
                tracks,
            } => {
                if self.stale(revision) {
                    return;
                }
                self.revision = Some(revision);
                self.playback = Some(playback);
                if self.anyone_controls != Some(anyone_controls) {
                    self.anyone_controls = Some(anyone_controls);
                    out.push(MemberOutput::Controls { anyone_controls });
                }
                if let Some(tracks) = tracks
                    && self.tracks.as_ref() != Some(&tracks)
                {
                    self.tracks = Some(tracks.clone());
                    out.push(MemberOutput::Tracks(tracks));
                }
                if self.gate != Some(gate) {
                    self.gate = Some(gate);
                    out.push(MemberOutput::Gate(gate));
                }
            }
            Down::Stop { revision } => {
                if self.stale(revision) {
                    return;
                }
                self.revision = Some(revision);
                self.media = None;
                self.no_wait = false;
                (self.offer, self.loaded, self.claimed) = (None, None, None);
                self.link_due = None;
                (self.health, self.told_health) = (None, None);
                self.forget_stalls();
                self.resumed = false;
                self.opener = Opener::default();
                self.playback = None;
                self.applied = None;
                self.tracks = None;
                self.opening = false;
                self.has_file = false;
                self.forget_seek();
                self.forget_offset();
                self.aligner.forget();
                self.detour = false;
                self.set_speed(1.0, out);
                if self.gate != Some(Gate::Lobby) {
                    self.gate = Some(Gate::Lobby);
                    out.push(MemberOutput::Gate(Gate::Lobby));
                }
                out.push(MemberOutput::Stop);
            }
            Down::Sound(print) => {
                let until = self.prints_until_ms.max(now) + print.prints.len() as i64 * PRINT_MS;
                if self.listens && until - now <= PRINTS_AHEAD_MS {
                    self.prints_until_ms = until;
                    self.aligner.host(&print);
                }
            }
            Down::Supports { support } => {
                if support.meets(Support::HERE) {
                    self.capabilities = support.capabilities.shared_with(Capabilities::HERE);
                } else {
                    self.end(out);
                    out.push(MemberOutput::Ended(ByeReason::VersionMismatch));
                }
            }
            Down::NotLent { revision, later } => {
                if self.loaded.is_some_and(|loaded| revision >= loaded) {
                    // One still waiting for the player would start the lending again.
                    if !later && self.link_due.as_ref().is_some_and(|link| link.borrowed) {
                        self.link_due = None;
                    }
                    out.push(MemberOutput::NotLent { later });
                }
            }
            Down::Roster { members } => out.push(MemberOutput::Roster(members)),
            Down::Notice(notice) => out.push(MemberOutput::Notice(notice)),
            Down::Media { msg } => out.push(MemberOutput::Media(msg)),
            Down::Bye { reason } => {
                self.end(out);
                out.push(MemberOutput::Ended(reason));
            }
        }
    }

    /// Answers the host's offer when one of this member's addons is the one offered.
    fn claim(&mut self, out: &mut Vec<MemberOutput>) {
        if self.claimed.is_some() || self.link != Link::Joined {
            return;
        }
        let (Some(secret), Some(offer), Some(revision)) = (&self.secret, &self.offer, self.loaded)
        else {
            return;
        };
        let answer = self.addons.0.iter().find_map(|addon| {
            share::claim(secret, offer, addon).map(|proof| (addon.clone(), proof))
        });
        if let Some((addon, proof)) = answer {
            self.claimed = Some(Hidden(addon));
            out.push(MemberOutput::Claimed);
            out.push(MemberOutput::Send(Up::Claim { revision, proof }));
        }
    }

    fn stale(&self, revision: u64) -> bool {
        self.revision.is_some_and(|held| revision < held)
    }

    /// What the player has open is not known to be the host's media until it opens again, and
    /// what it last reported belongs to that copy.
    fn await_file(&mut self) {
        self.opening = self.has_file;
        if let Some(player) = &mut self.player {
            player.duration = None;
            if !matches!(
                player.state,
                MemberState::Away | MemberState::Joining | MemberState::Failed
            ) {
                (player.state, player.position) = (MemberState::Loading, 0.0);
            }
        }
    }

    fn forget_seek(&mut self) {
        self.last_seek_ms = None;
        self.landing = None;
        self.lead = SEEK_LEAD;
    }

    fn seek(&mut self, now: i64, to: f64, out: &mut Vec<MemberOutput>) {
        let to = self.on_copy(to);
        self.last_seek_ms = Some(now);
        self.landing = Some(Landing {
            target: to,
            timed: self.playback.is_some_and(|playback| playback.playing),
        });
        out.push(MemberOutput::Seek(to));
    }

    fn pause(&mut self, now: i64, paused: bool, out: &mut Vec<MemberOutput>) {
        self.told_ms = now;
        if paused && let Some(landing) = &mut self.landing {
            landing.timed = false;
        }
        out.push(MemberOutput::SetPaused(paused));
    }

    /// Learns from a seek that just landed how long the next one needs. On a slow connection a
    /// seek aimed at the party lands far behind it, and aiming the next the same way never
    /// catches up.
    fn landed(&mut self, now: i64) {
        let (Some(landing), Some(at), Some(player)) =
            (self.landing, self.last_seek_ms, self.player)
        else {
            return;
        };
        let here = player.position - landing.target;
        let still = matches!(player.state, MemberState::Loading | MemberState::Buffering);
        let since = (now - at) as f64 / 1000.0;
        // Before the seek takes hold the player still says where it was.
        if still || !(-JUMP..=since + JUMP).contains(&here) {
            return;
        }
        self.landing = None;
        if landing.timed && player.state == MemberState::Playing {
            self.lead = (since - here).clamp(SEEK_LEAD, MAX_LEAD);
        }
    }

    fn forget_offset(&mut self) {
        self.offset = TimelineOffset::default();
        self.offset_due_ms = None;
        self.early = false;
    }

    /// `local` kept on this copy, as far as its length is known.
    fn on_copy(&self, local: f64) -> f64 {
        let end = self
            .player
            .and_then(|player| player.duration)
            .filter(|duration| duration.is_finite() && *duration > 0.0)
            .map_or(MAX_POSITION, |duration| duration.min(MAX_POSITION));
        local.clamp(0.0, end)
    }

    /// Where this copy's `local` position is in the party. A copy that starts late or ends
    /// early waits at its edge, which is the right place for it, so it reports the party's.
    fn in_party(&self, now: i64, local: f64) -> f64 {
        if let Some(playback) = self.applied {
            let host_now = self.clock.host_now(now).unwrap_or(playback.anchor_host_ms);
            let party = playback.expected_at(host_now);
            let wanted = self.offset.to_local(party);
            let edge = self.on_copy(wanted);
            if edge != wanted && (local - edge).abs() <= JUMP {
                return party.clamp(0.0, MAX_POSITION);
            }
        }
        self.offset.to_host(local)
    }

    /// Moves the player onto a timeline it has not followed yet, or onto the one it follows
    /// after its offset changed. A playing timeline needs the host's clock to place, so it
    /// waits for the first pong.
    fn follow(&mut self, now: i64, out: &mut Vec<MemberOutput>) {
        let Some(playback) = self.playback.filter(|_| !self.opening) else {
            return;
        };
        let offset_due = self.offset_due_ms.is_some_and(|due| now >= due);
        let followed = self.applied == Some(playback);
        if followed && !offset_due && !self.early {
            return;
        }
        let host_now = match self.clock.host_now(now) {
            // Starts at once, and catches up once the next pong has put the clock right.
            Some(host_now) if too_soon(playback, host_now) => {
                if !followed {
                    self.pings.window_from = now;
                    self.pings.last_ms = None;
                }
                playback.anchor_host_ms
            }
            Some(host_now) => host_now,
            None if playback.playing => return,
            None => playback.anchor_host_ms,
        };
        let wanted = self.offset.to_local(playback.expected_at(host_now));
        let starts_at = self.starts_at(playback);
        let early = playback.playing && host_now < starts_at;
        if followed && !offset_due && early {
            return;
        }
        let continues = self.applied.is_some_and(|applied| {
            (applied.expected_at(playback.anchor_host_ms) - playback.anchor_position).abs()
                < CONTINUOUS
        });
        // Where this player stopped to refill is where the party now waits for it. Seeking there
        // would throw away what it has fetched since.
        let refilling = !playback.playing
            && self.landing.is_none()
            && self.offset_due_ms.is_none()
            && self.applied.is_some()
            && self.player.is_some_and(|player| {
                player.state == MemberState::Buffering
                    && (player.position - wanted).abs() < CONTINUOUS
            });
        // Back after a dropped connection, and still in step: a seek would only make it stall.
        let resumes = std::mem::take(&mut self.resumed)
            && self.player.is_some_and(|player| {
                let here = match player.state {
                    MemberState::Playing => {
                        player.position + (now - player.at_ms).max(0) as f64 / 1_000.0
                    }
                    MemberState::Paused | MemberState::Ready => player.position,
                    _ => return false,
                };
                (here - self.on_copy(wanted)).abs() < CONTINUOUS
            });
        if (!continues && !refilling && !resumes) || self.offset_due_ms.is_some() {
            let lead = if playback.playing && (offset_due || self.lead > 2.0 * SEEK_LEAD) {
                // A start still to come gives the seek that long to land.
                let until_start = playback.anchor_host_ms.saturating_sub(host_now).max(0);
                (self.lead - until_start as f64 / 1_000.0).max(0.0)
            } else {
                0.0
            };
            self.seek(now, wanted + lead, out);
            self.offset_due_ms = None;
        }
        self.pause(now, !playback.playing || early, out);
        self.early = early;
        self.applied = Some(playback);
    }

    /// When, on the host's clock, a playing timeline reaches the spot this player waits at. That
    /// is the start of a copy that begins later than the party, or where the player last paused:
    /// a pause arrives late, so each player stops a little past the party's spot, and one let go
    /// at the same moment would stay that far ahead.
    fn starts_at(&self, playback: PlaybackState) -> i64 {
        let anchor = self.offset.to_local(playback.anchor_position);
        let paused_at = self
            .player
            .filter(|player| {
                matches!(player.state, MemberState::Paused | MemberState::Ready)
                    && self.landing.is_none()
                    && self.offset_due_ms.is_none()
                    && (player.position - anchor).abs() < JUMP
            })
            .map(|player| player.position);
        let waits_at = paused_at.unwrap_or(anchor).max(0.0);
        playback
            .anchor_host_ms
            .saturating_add(((waits_at - anchor) * 1_000.0) as i64)
    }

    /// When, on this member's clock, the player is due to be let go, for the caller to tick then
    /// instead of up to a tick late. `None` when it waits for nothing timed.
    pub fn wake_at(&self, now_ms: i64) -> Option<i64> {
        let playback = self.applied.filter(|_| self.early)?;
        let at = self
            .starts_at(playback)
            .saturating_sub(self.clock.offset_ms()?);
        (at > now_ms).then_some(at)
    }

    /// Whether the player is held paused for a start still to come, so its pause is nobody's.
    pub fn resumes_by_itself(&self) -> bool {
        self.early
    }

    /// Whether the party goes on without this member, as [`MemberInput::NoWait`] last asked.
    pub fn no_wait(&self) -> bool {
        self.no_wait
    }

    fn tell_again(&mut self, now: i64, out: &mut Vec<MemberOutput>) {
        let (Some(player), Some(playback)) = (self.player, self.applied) else {
            return;
        };
        if self.opening || self.early || now - self.told_ms < TELL_AGAIN_MS {
            return;
        }
        let strayed = matches!(
            (playback.playing, player.state),
            (true, MemberState::Paused | MemberState::Ready) | (false, MemberState::Playing)
        );
        // A copy that ran out stays paused at its end.
        let ended = player
            .duration
            .is_some_and(|duration| player.position >= duration - JUMP);
        if strayed && !ended {
            self.pause(now, !playback.playing, out);
        }
    }

    /// How far ahead of the party this player is, in seconds; `None` unless both are playing
    /// and the host's clock is known.
    pub fn drift(&self) -> Option<f64> {
        self.drift
    }

    fn correct(&mut self, now: i64, out: &mut Vec<MemberOutput>) {
        self.drift = None;
        if self.early || self.opening || self.offset_due_ms.is_some() {
            return;
        }
        let (Some(player), Some(playback)) = (self.player, self.applied) else {
            return;
        };
        let host_now = self.clock.host_now(now);
        if host_now.is_some_and(|host_now| too_soon(playback, host_now)) {
            return;
        }
        let correction = match host_now {
            Some(host_now) if playback.playing && player.state == MemberState::Playing => {
                let expected = self.on_copy(self.offset.to_local(playback.expected_at(host_now)));
                self.drift = Some(player.position - expected);
                correct(
                    player.position,
                    expected,
                    self.speed,
                    self.last_seek_ms.map_or(i64::MAX, |at| now - at),
                )
            }
            _ if self.speed != 1.0 => Correction::Speed(1.0),
            _ => Correction::None,
        };
        match correction {
            Correction::None => {}
            Correction::Speed(speed) => self.set_speed(speed, out),
            Correction::Seek(to) => {
                self.seek(now, to - SEEK_LEAD + self.lead, out);
                self.set_speed(1.0, out);
            }
        }
    }

    fn keep_alive(&mut self, now: i64, out: &mut Vec<MemberOutput>) {
        if self.link == Link::Idle {
            return;
        }
        let every = if now - self.pings.window_from < FAST_PING_WINDOW_MS {
            FAST_PING_MS
        } else {
            SLOW_PING_MS
        };
        if self.pings.last_ms.is_none_or(|last| now - last >= every) {
            out.push(MemberOutput::Send(Up::Ping {
                id: self.pings.next_id,
                sent_ms: now,
            }));
            self.pings.next_id = self.pings.next_id.wrapping_add(1);
            self.pings.last_ms = Some(now);
        }
        let (Link::Joined, Some(player)) = (self.link, self.player) else {
            return;
        };
        let state = player.state;
        let started = self.gate.is_some_and(|gate| gate != Gate::Lobby);
        let aside = match state {
            MemberState::Loading | MemberState::Buffering if started && self.detour => {
                Some(Aside::Choosing)
            }
            MemberState::Loading | MemberState::Buffering if started && self.no_wait => {
                Some(Aside::NoWait)
            }
            MemberState::Loading | MemberState::Buffering if started && self.background => {
                Some(Aside::Background)
            }
            _ => None,
        };
        let position = self.in_party(now, player.position);
        let due = match self.reported {
            None => true,
            Some(last) => {
                last.state != state
                    || last.aside != aside
                    || last.release_matched != self.release_matched
                    || last.problem != self.problem
                    || (state == MemberState::Playing && now - last.at_ms >= REPORT_EVERY_MS)
                    // A seek can land without the state changing; the host waits on where.
                    || (state != MemberState::Playing
                        && (position - last.position).abs() > JUMP)
            }
        };
        if due {
            out.push(MemberOutput::Send(Up::Report {
                state,
                position,
                duration: player.duration,
                release_matched: self.release_matched,
                problem: self.problem,
                aside,
            }));
            self.reported = Some(Reported {
                state,
                aside,
                position,
                release_matched: self.release_matched,
                problem: self.problem,
                at_ms: now,
            });
        }
        self.tell_health(now, state, out);
    }

    /// Tells the host how this source keeps up. A player that stops measuring falls silent and
    /// the host forgets it, except while it is stuck waiting, when nothing arrives to measure.
    fn tell_health(&mut self, now: i64, state: MemberState, out: &mut Vec<MemberOutput>) {
        let (Some(revision), Some((health, fresh))) = (self.loaded, self.health) else {
            return;
        };
        let watching = !matches!(
            state,
            MemberState::Failed | MemberState::Away | MemberState::Joining
        );
        let due = self.told_health.is_none_or(|(told, at)| {
            let every = if told == health {
                REPEAT_EVERY_MS
            } else {
                CHANGED_EVERY_MS
            };
            now - at >= every
        });
        let holds = fresh || state == MemberState::Buffering;
        if !self.opening && watching && holds && due {
            self.health = Some((health, false));
            self.told_health = Some((health, now));
            out.push(MemberOutput::Send(Up::Health { revision, health }));
        }
    }

    fn end(&mut self, out: &mut Vec<MemberOutput>) {
        self.link = Link::Ended;
        if self.gate.is_some_and(|gate| gate != Gate::Ready) {
            self.gate = Some(Gate::Ready);
            out.push(MemberOutput::Gate(Gate::Ready));
        }
        if std::mem::take(&mut self.early) {
            out.push(MemberOutput::SetPaused(false));
        }
        self.set_speed(1.0, out);
    }

    fn set_speed(&mut self, speed: f64, out: &mut Vec<MemberOutput>) {
        if self.speed != speed {
            self.speed = speed;
            out.push(MemberOutput::SetSpeed(speed));
        }
    }
}
