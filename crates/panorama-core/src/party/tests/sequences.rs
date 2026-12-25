//! A whole party, host and up to five friends, run through generated sequences with delayed
//! messages, slow players and late events. Nothing here touches a network or a real clock.
use super::*;
use proptest::prelude::*;
use std::collections::{BTreeMap, VecDeque};

const STEP: i64 = 50;
const TICK: i64 = 250;
const LENGTH: f64 = 7_200.0;
const FRIENDS: usize = 5;
// The reducers' timings, written out so that changing one there fails here.
const BUFFER_GRACE_MS: i64 = 1_500;
const TRACK_SWITCH_GRACE_MS: i64 = 5_000;
const WAIT_LIMIT_MS: i64 = 30_000;
const LOAD_EVERY_MS: i64 = 2_000;
const ROSTER_EVERY_MS: i64 = 250;
const READY_TIMEOUT_MS: i64 = 20_000;
/// The longest a friend's report from before it heard of a seek takes to reach the host: the
/// slowest friend's lag both ways, and the steps it is handled in.
const CROSSING_MS: i64 = 2 * 250 + 2 * STEP;
/// How far from the spot a paused friend still counts as there, in seconds.
const OFF_SPOT: f64 = 3.0;

#[derive(Clone, Debug)]
enum Op {
    Wait(i64),
    Play,
    Pause,
    Seek(f64),
    Ask(usize, Action),
    StallHost(i64),
    HostFails(i64),
    Stall(usize, i64),
    /// The friend closes the film, or has yet to say yes to it (`true`).
    Away(usize, bool),
    Back(usize),
    Drop(usize),
    Join(usize),
    /// The host's fallback, quality switch or other copy of the same film.
    Source,
    /// The host returns to the media before.
    SourceBack,
    Stop,
    /// A friend's own switch to another copy or quality.
    Switch(usize),
    Offset(usize, i32),
    WaitForEveryone(bool),
    /// The last few messages to this friend again, after newer ones.
    Late(usize),
    /// A track change on the host.
    Tracks,
    /// Another subtitle on the host, which stalls everyone who reloads for it.
    SwitchTrack(u8, i64),
    /// The host plays on without whoever holds the party.
    PlayOn,
    /// The friend asks not to be waited for, or to be waited for again.
    NoWait(usize, bool),
}

/// What the app and mpv do with commands: opening and seeking take time, and the player
/// says where it is a little late.
#[derive(Debug)]
struct Player {
    /// The media number this player has open or is opening.
    file: Option<u32>,
    position: f64,
    paused: bool,
    speed: f64,
    opens: Option<i64>,
    lands: Option<i64>,
    stalled: i64,
    failed: i64,
    open_ms: i64,
    seek_ms: i64,
}

impl Player {
    fn new(open_ms: i64, seek_ms: i64) -> Self {
        Self {
            file: None,
            position: 0.0,
            paused: true,
            speed: 1.0,
            opens: None,
            lands: None,
            stalled: 0,
            failed: 0,
            open_ms,
            seek_ms,
        }
    }

    fn open(&mut self, now: i64, file: u32, at: f64) {
        (self.file, self.position, self.paused, self.speed) = (Some(file), at, false, 1.0);
        (self.opens, self.lands, self.stalled) = (Some(now + self.open_ms), None, 0);
        self.failed = 0;
    }

    fn seek(&mut self, now: i64, to: f64) {
        self.position = to.clamp(0.0, LENGTH);
        self.lands = Some(now + self.seek_ms);
    }

    fn state(&self, now: i64) -> MemberState {
        if self.opens.is_some() {
            MemberState::Loading
        } else if now < self.failed {
            MemberState::Failed
        } else if self.lands.is_some() || now < self.stalled {
            MemberState::Buffering
        } else if self.paused || self.position >= LENGTH {
            MemberState::Paused
        } else {
            MemberState::Playing
        }
    }

    /// Plays on; whether a file just opened.
    fn step(&mut self, now: i64) -> bool {
        if self.lands.is_some_and(|at| now >= at) {
            self.lands = None;
        }
        if self.state(now) == MemberState::Playing {
            self.position = (self.position + self.speed * STEP as f64 / 1_000.0).min(LENGTH);
        }
        let opened = self.opens.is_some_and(|at| now >= at);
        if opened {
            self.opens = None;
        }
        opened
    }
}

/// How often a player tells the party where it is, as the app throttles it.
#[derive(Debug, Default)]
struct Reports(Option<(MemberState, f64, i64)>);

impl Reports {
    fn due(&mut self, now: i64, player: &Player) -> Option<(MemberState, f64)> {
        let (state, position) = (player.state(now), player.position);
        let due = self.0.is_none_or(|(last, was, at)| {
            last != state
                || (state == MemberState::Playing && now - at >= TICK)
                || (state != MemberState::Playing && (position - was).abs() > 1.0)
        });
        due.then(|| {
            self.0 = Some((state, position, now));
            (state, position)
        })
    }
}

struct Friend {
    conn: Option<ConnId>,
    session: MemberSession,
    player: Player,
    reports: Reports,
    /// Delays each way, in ms.
    lag: i64,
    /// How far this machine's clock is from the host's.
    clock: i64,
    up: VecDeque<(i64, Up)>,
    down: VecDeque<(i64, Down)>,
    heard: VecDeque<Down>,
    /// The host's media still being looked up here while the old copy stays open.
    looking: Option<i64>,
    loaded: Option<u32>,
    offset: i32,
    /// Joined, or opened a copy of its own, since the media came: it holds no start.
    apart: bool,
    /// What it says while its player is closed.
    away: Option<MemberState>,
    /// The newest load it has been sent, as (revision, media).
    offered: Option<(u64, u32)>,
    /// The last load its session handed on, as (when, media).
    last_load: Option<(i64, u32)>,
}

struct Sim {
    now: i64,
    host: HostSession,
    host_player: Player,
    host_reports: Reports,
    /// A start the host's own player has yet to make.
    host_start: Option<PlaybackState>,
    friends: Vec<Friend>,
    media: u32,
    open: bool,
    next_conn: u32,
    wait: bool,
    /// The last thing asked of the party: play or pause.
    plays: bool,
    playback: PlaybackState,
    holds: Vec<u32>,
    media_at: i64,
    previous: Option<u32>,
    last_number: u32,
    tracks: Option<TrackChoice>,
    switched_at: Option<i64>,
    /// Since when the host has been told its player stands still.
    host_stalled_since: Option<i64>,
    /// The friend the party waits for, and since when.
    waits_for: Option<(u32, i64)>,
    waits: usize,
    /// The revision of the last state sent to each connection.
    state_sent: BTreeMap<ConnId, u64>,
    /// When each connection last got a roster, and who was on it.
    roster_sent: BTreeMap<ConnId, (i64, Vec<u32>)>,
    /// The party was plainly paused when the host took its latest input.
    was_paused: bool,
    /// When the latest seek or play was asked for, until something else can release the party.
    asked: Option<i64>,
    /// When the party last moved to a spot so near that a report from before passes for there.
    nudged: Option<i64>,
}

fn numbered(number: u32) -> PartyMedia {
    let mut media = media();
    media.release.label = format!("copy {number}");
    media
}

fn numbered_as(media: &PartyMedia) -> u32 {
    media.release.label["copy ".len()..].parse().unwrap()
}

/// Whether a player in `state` shows no picture.
fn stands_still(state: MemberState) -> bool {
    matches!(
        state,
        MemberState::Buffering | MemberState::Loading | MemberState::Failed
    )
}

fn settings(wait: bool) -> HostSettings {
    HostSettings {
        wait_for_everyone: wait,
        anyone_controls: true,
        ..HostSettings::default()
    }
}

impl Sim {
    fn new(friends: &[(i64, i64, i64)]) -> Self {
        let mut sim = Self {
            now: 1_000,
            host: HostSession::new("Alex".into(), secret(), settings(true)),
            host_player: Player::new(400, 300),
            host_start: None,
            host_reports: Reports::default(),
            friends: friends
                .iter()
                .enumerate()
                .map(|(index, &(lag, open_ms, seek_ms))| Friend {
                    conn: None,
                    session: MemberSession::new(format!("F{index}"), secret()),
                    player: Player::new(open_ms, seek_ms),
                    reports: Reports::default(),
                    lag,
                    clock: 7_000 * index as i64 - 900,
                    up: VecDeque::new(),
                    down: VecDeque::new(),
                    heard: VecDeque::new(),
                    looking: None,
                    loaded: None,
                    offset: 0,
                    apart: false,
                    away: None,
                    offered: None,
                    last_load: None,
                })
                .collect(),
            media: 0,
            open: false,
            next_conn: 1,
            wait: true,
            plays: true,
            playback: PlaybackState {
                playing: false,
                anchor_position: 0.0,
                anchor_host_ms: 0,
            },
            holds: vec![0; friends.len()],
            media_at: 0,
            previous: None,
            last_number: 0,
            tracks: None,
            switched_at: None,
            host_stalled_since: None,
            waits_for: None,
            waits: 0,
            state_sent: BTreeMap::new(),
            roster_sent: BTreeMap::new(),
            was_paused: false,
            asked: None,
            nudged: None,
        };
        for index in 0..friends.len() {
            sim.join(index);
        }
        sim.source();
        sim
    }

    fn host(&mut self, input: HostInput) {
        self.was_paused = !self.playback.playing && !self.host.resumes_by_itself(self.now);
        let outputs = self.host.handle(self.now, input);
        self.in_order(&outputs);
        for output in outputs {
            match output {
                HostOutput::Send { conn, msg } => {
                    if let Some(friend) = self.friends.iter_mut().find(|f| f.conn == Some(conn)) {
                        let msg = decode_down(&encode(&msg)).unwrap();
                        friend.down.push_back((self.now + friend.lag, msg));
                    }
                }
                HostOutput::Apply(playback) => {
                    let expected = playback.expected_at(self.now);
                    if (self.host_player.position - expected).abs() > 0.5 {
                        self.host_player.seek(self.now, expected);
                    }
                    let early = playback.starts_after(self.now);
                    self.host_start = early.then_some(playback);
                    self.host_player.paused = !playback.playing || early;
                    self.applied(playback);
                }
                HostOutput::Notice(notice) if notice.kind == NoticeKind::WaitingFor => {
                    assert!(self.wait, "the party waits though it was told not to");
                    assert!(
                        self.switched_at
                            .is_none_or(|at| self.now - at >= TRACK_SWITCH_GRACE_MS),
                        "a track switch's stall held the party"
                    );
                    self.waits += 1;
                    self.asked = None;
                    if let Some(index) = notice
                        .by
                        .strip_prefix('F')
                        .and_then(|i| i[..1].parse::<usize>().ok())
                    {
                        self.holds[index] += 1;
                        assert!(self.holds[index] <= 3, "F{index} held the party again");
                    }
                }
                _ => {}
            }
        }
        self.holds_no_one_past_the_limit();
    }

    /// What one batch of output sends each connection: who is where before what the party does
    /// about it, and a roster that only reports moved at most once a tick.
    fn in_order(&mut self, outputs: &[HostOutput]) {
        let mut moved = Vec::new();
        let mut welcomed = Vec::new();
        let mut rosters = Vec::new();
        for output in outputs {
            let HostOutput::Send { conn, msg } = output else {
                continue;
            };
            match msg {
                Down::Welcome { .. } => welcomed.push(*conn),
                Down::State { revision, .. } => {
                    let before = self.state_sent.insert(*conn, *revision);
                    if before != Some(*revision) {
                        moved.push((*conn, before.is_some() || !welcomed.contains(conn)));
                    }
                }
                Down::Roster { members } => {
                    assert!(
                        !moved.contains(&(*conn, true)),
                        "{conn:?} heard the party move before who is where"
                    );
                    let ids = members.iter().map(|m| m.member_id).collect::<Vec<_>>();
                    rosters.push((*conn, ids));
                }
                _ => {}
            }
        }
        for (conn, ids) in rosters {
            let still = !moved.iter().any(|(other, _)| *other == conn);
            if let Some((at, before)) = self.roster_sent.get(&conn)
                && still
                && *before == ids
            {
                assert!(
                    self.now - at >= ROSTER_EVERY_MS,
                    "{conn:?} got two rosters in {} ms",
                    self.now - at
                );
            }
            self.roster_sent.insert(conn, (self.now, ids));
        }
    }

    /// No friend holds the party past the wait limit.
    fn holds_no_one_past_the_limit(&mut self) {
        match self.host.gate() {
            Gate::Waiting(member) if member != 0 => {
                let since = match self.waits_for {
                    Some((held, since)) if held == member => since,
                    _ => self.now,
                };
                assert!(
                    self.now - since <= WAIT_LIMIT_MS + TICK + STEP,
                    "the party waited for {member} past the limit"
                );
                self.waits_for = Some((member, since));
            }
            _ => self.waits_for = None,
        }
    }

    /// A host that has stood still past the grace holds the party, however often it has.
    fn holds_for_its_host(&mut self) {
        let told = self.host_reports.0.map(|report| report.0);
        if self.open && told.is_some_and(stands_still) {
            self.host_stalled_since.get_or_insert(self.now);
        } else {
            self.host_stalled_since = None;
        }
        let settled = |at: i64, grace: i64| self.now - at > grace + TICK + STEP;
        if self.wait
            && self
                .host_stalled_since
                .is_some_and(|at| settled(at, BUFFER_GRACE_MS))
            && self
                .switched_at
                .is_none_or(|at| settled(at, TRACK_SWITCH_GRACE_MS))
        {
            assert!(!self.playback.playing, "the party plays on past its host");
        }
    }

    fn applied(&mut self, playback: PlaybackState) {
        if playback.playing {
            assert!(self.plays, "the party plays though it was paused");
            assert!(
                !matches!(self.host_player.state(self.now), MemberState::Loading),
                "the party plays without its host"
            );
            if self.wait {
                let told = self.host_reports.0.map(|report| report.0);
                assert!(
                    !told.is_some_and(stands_still),
                    "the party plays while its host is {told:?}"
                );
            }
        }
        if playback.playing && !self.playback.playing {
            self.landed_for(playback);
            let early = self.wait && self.now - self.media_at <= 20_000;
            for (index, friend) in self.friends.iter_mut().enumerate() {
                let opened = friend.player.file == Some(self.media)
                    && friend.player.opens.is_none()
                    && friend.looking.is_none();
                assert!(
                    opened
                        || friend.apart
                        || friend.conn.is_none()
                        || friend.away.is_some()
                        || !early,
                    "started before F{index} opened it"
                );
                // Left behind once, it catches up alone.
                friend.apart |= !opened;
            }
        }
        self.playback = playback;
    }

    /// A resume that came too soon after a seek or play to be the wait timing out means every
    /// friend it waits for got there.
    fn landed_for(&mut self, playback: PlaybackState) {
        // Short of the limit by the time a report takes to reach the host.
        let in_time = |at: i64| self.now > at && self.now - at < READY_TIMEOUT_MS - 1_000;
        if !self.wait || !self.asked.take().is_some_and(in_time) {
            return;
        }
        for (index, friend) in self.friends.iter().enumerate() {
            if friend.conn.is_none() || friend.away.is_some() || friend.apart {
                continue;
            }
            let wanted = playback.anchor_position + f64::from(friend.offset) / 1_000.0;
            let off = friend.player.position - wanted.clamp(0.0, LENGTH);
            assert!(
                friend.player.lands.is_none() && off.abs() <= OFF_SPOT,
                "resumed with F{index} {off:.2} s from the spot, seek {:?}",
                friend.player.lands
            );
        }
    }

    /// A seek starts a wait over unless the party is paused; a play starts one only if it is.
    /// `from` is where the party was: a report from there passes for one from a spot that
    /// near, so such a seek shows nothing, nor does a play while those reports are on their way.
    fn asked_for(&mut self, action: Action, from: f64) {
        match action {
            Action::Seek { to } => {
                let near = (to - from).abs() <= OFF_SPOT;
                self.nudged = near.then_some(self.now);
                let tells = !self.was_paused && !near;
                self.asked = tells.then_some(self.now);
            }
            Action::Play if self.was_paused => {
                let crossing = self.nudged.is_some_and(|at| self.now - at <= CROSSING_MS);
                self.asked = (!crossing).then_some(self.now);
            }
            Action::Play => {}
            Action::Pause => self.asked = None,
        }
    }

    fn friend(&mut self, index: usize, input: MemberInput) {
        let now = self.now;
        let friend = &mut self.friends[index];
        for output in friend.session.handle(now + friend.clock, input) {
            match output {
                MemberOutput::Send(up) => {
                    let up = decode_up(&encode(&up)).unwrap();
                    friend.up.push_back((now + friend.lag, up));
                }
                MemberOutput::Load(media) => {
                    let number = numbered_as(&media);
                    if let Some((at, before)) = friend.last_load {
                        assert!(
                            now - at >= LOAD_EVERY_MS,
                            "F{index} loaded again after {} ms",
                            now - at
                        );
                        assert_ne!(before, number, "F{index} loaded the same media twice");
                    }
                    assert_eq!(
                        friend.offered.map(|(_, media)| media),
                        Some(number),
                        "F{index} loaded older media"
                    );
                    friend.last_load = Some((now, number));
                    friend.loaded = Some(number);
                    friend.offset = 0;
                    if friend.away.is_some() {
                        // Opens when the friend comes back.
                    } else if friend.player.file == Some(number) && friend.player.opens.is_none() {
                        // Back after a drop with the same copy still open.
                        friend.looking = Some(i64::MAX);
                    } else {
                        friend.looking = Some(now + 600);
                    }
                }
                MemberOutput::Stop => {
                    (friend.looking, friend.loaded) = (None, None);
                    friend.last_load = None;
                    friend.player.file = None;
                }
                command @ (MemberOutput::Seek(_)
                | MemberOutput::SetPaused(_)
                | MemberOutput::SetSpeed(_)) => {
                    let lead = (friend.looking).is_some() && friend.player.file.is_some();
                    let harmless = matches!(command, MemberOutput::SetSpeed(1.0));
                    assert!(
                        !lead || harmless,
                        "F{index}: {command:?} moved the copy before"
                    );
                    if friend.player.file.is_none() {
                        continue;
                    }
                    match command {
                        MemberOutput::Seek(to) => friend.player.seek(now, to),
                        MemberOutput::SetPaused(paused) => friend.player.paused = paused,
                        MemberOutput::SetSpeed(speed) => friend.player.speed = speed,
                        _ => unreachable!(),
                    }
                }
                _ => {}
            }
        }
    }

    fn join(&mut self, index: usize) {
        if self.friends[index].conn.is_some() {
            return;
        }
        let conn = ConnId(self.next_conn);
        self.next_conn += 1;
        let friend = &mut self.friends[index];
        friend.conn = Some(conn);
        friend.session = MemberSession::new(format!("F{index}"), secret());
        friend.apart = true;
        friend.away = None;
        (friend.offered, friend.last_load) = (None, None);
        (friend.looking, friend.reports) = (None, Reports::default());
        friend.heard.clear();
        self.host(HostInput::Connected {
            conn,
            remote: remote(ConnId(index as u32 + 1)),
        });
        self.friend(index, MemberInput::Start);
    }

    fn drop_friend(&mut self, index: usize) {
        let friend = &mut self.friends[index];
        friend.up.clear();
        friend.down.clear();
        if let Some(conn) = friend.conn.take() {
            self.friend(index, MemberInput::Leave);
            self.host(HostInput::Disconnected { conn });
        }
    }

    fn source(&mut self) {
        self.last_number += 1;
        self.show(self.last_number);
    }

    fn show(&mut self, number: u32) {
        let at = if self.open {
            self.host_player.position
        } else {
            0.0
        };
        self.previous = self.open.then_some(self.media);
        self.media = number;
        self.media_at = self.now;
        self.holds.fill(0);
        for friend in &mut self.friends {
            // Asked for the film, so another source of it changes nothing.
            friend.apart = friend.session.no_wait();
        }
        (self.tracks, self.switched_at, self.host_stalled_since) = (None, None, None);
        let was_open = std::mem::replace(&mut self.open, true);
        if !was_open {
            self.plays = true;
        }
        self.host_player.open(self.now, self.media, at);
        self.host_reports = Reports::default();
        self.playback.playing = false;
        self.host(HostInput::SetMedia {
            link: None,
            media: numbered(self.media),
            at,
        });
        if !was_open {
            self.host(HostInput::Start);
        }
    }

    fn stop(&mut self) {
        if self.open {
            self.open = false;
            self.playback.playing = false;
            self.host_player.file = None;
            self.holds.fill(0);
            (self.tracks, self.switched_at, self.host_stalled_since) = (None, None, None);
            self.host(HostInput::Stop);
        }
    }

    fn tracks(&mut self, tracks: TrackChoice) {
        if self.open {
            if self.tracks.as_ref().is_some_and(|held| *held != tracks) {
                self.switched_at = Some(self.now);
            }
            self.tracks = Some(tracks.clone());
        }
        self.host(HostInput::Tracks(tracks));
    }

    fn act(&mut self, op: Op) {
        let count = self.friends.len();
        if matches!(
            op,
            Op::Offset(..) | Op::Source | Op::SourceBack | Op::Stop | Op::WaitForEveryone(_)
        ) {
            self.asked = None;
        }
        match op {
            Op::Wait(ms) => self.run(ms),
            Op::Play => {
                self.plays = true;
                self.host(HostInput::Local(Action::Play));
                self.asked_for(Action::Play, 0.0);
            }
            Op::Pause => {
                self.plays = false;
                self.host(HostInput::Local(Action::Pause));
                self.asked_for(Action::Pause, 0.0);
                assert!(!self.host.resumes_by_itself(self.now));
            }
            Op::Seek(to) => {
                let from = self.playback.expected_at(self.now);
                self.host(HostInput::Local(Action::Seek { to }));
                self.asked_for(Action::Seek { to }, from);
            }
            Op::Ask(index, action) => self.friend(index % count, MemberInput::Local(action)),
            Op::StallHost(ms) => self.host_player.stalled = self.now + ms,
            Op::HostFails(ms) => self.host_player.failed = self.now + ms,
            Op::Away(index, joining) => {
                let index = index % count;
                let friend = &mut self.friends[index];
                if friend.conn.is_some() && friend.away.is_none() {
                    let state = if joining {
                        MemberState::Joining
                    } else {
                        MemberState::Away
                    };
                    (friend.away, friend.apart) = (Some(state), true);
                    (friend.looking, friend.player.file) = (None, None);
                    friend.reports = Reports::default();
                    self.friend(
                        index,
                        MemberInput::Player {
                            state,
                            position: 0.0,
                            duration: None,
                        },
                    );
                }
            }
            Op::Back(index) => {
                let index = index % count;
                let friend = &mut self.friends[index];
                if friend.away.is_some() && friend.loaded.is_some() {
                    // A start may go out before the host hears it is back.
                    (friend.away, friend.apart) = (None, true);
                    friend.player.stalled = 0;
                    friend.looking = Some(self.now + 600);
                    self.friend(
                        index,
                        MemberInput::Player {
                            state: MemberState::Loading,
                            position: 0.0,
                            duration: None,
                        },
                    );
                }
            }
            Op::Stall(index, ms) => self.friends[index % count].player.stalled = self.now + ms,
            Op::Drop(index) => self.drop_friend(index % count),
            Op::Join(index) => self.join(index % count),
            Op::Source => self.source(),
            Op::SourceBack => {
                if let Some(previous) = self.previous.filter(|_| self.open) {
                    self.show(previous);
                }
            }
            Op::Stop => self.stop(),
            Op::Switch(index) => {
                let index = index % count;
                let friend = &mut self.friends[index];
                if let (Some(file), None, None) =
                    (friend.player.file, friend.looking, friend.player.opens)
                {
                    friend.apart = true;
                    self.friend(index, MemberInput::Detour);
                    self.friends[index].player.open(self.now, file, 0.0);
                    self.friends[index].offset = 0;
                    self.friend(index, MemberInput::Offset(TimelineOffset::default()));
                }
            }
            Op::Offset(index, millis) => {
                let index = index % count;
                let friend = &mut self.friends[index];
                if friend.conn.is_some() && friend.loaded.is_some() && friend.looking.is_none() {
                    friend.offset = millis;
                    friend.apart |= friend.player.opens.is_none();
                    self.friend(
                        index,
                        MemberInput::Offset(TimelineOffset::from_millis(millis)),
                    );
                }
            }
            Op::WaitForEveryone(wait) => {
                // Anyone already on their way out of a wait was let in under the old rule.
                self.wait = wait;
                self.host(HostInput::Settings(settings(wait)));
            }
            Op::Late(index) => {
                let index = index % count;
                let late: Vec<Down> = self.friends[index]
                    .heard
                    .iter()
                    .filter(|msg| matches!(msg, Down::State { .. } | Down::Load { .. }))
                    .cloned()
                    .collect();
                if let Some(Down::State { revision, .. } | Down::Load { revision, .. }) =
                    late.last()
                {
                    let newest = *revision;
                    for msg in late {
                        let (Down::State { revision, .. } | Down::Load { revision, .. }) = &msg
                        else {
                            continue;
                        };
                        if *revision <= newest && self.friends[index].conn.is_some() {
                            self.friend(index, MemberInput::Down(msg));
                        }
                    }
                }
            }
            Op::PlayOn => {
                self.asked = None;
                let gate = self.host.gate();
                let plays_on = self.host.can_play_on(self.now);
                self.friends
                    .iter_mut()
                    .for_each(|friend| friend.apart = true);
                self.host(HostInput::PlayOn);
                if plays_on {
                    assert!(self.playback.playing, "still waits after {gate:?}");
                }
            }
            Op::NoWait(index, on) => {
                let index = index % count;
                self.asked = None;
                self.friends[index].apart = true;
                self.friend(index, MemberInput::NoWait(on));
            }
            Op::Tracks => self.tracks(english_subtitles()),
            Op::SwitchTrack(variant, ms) => {
                let mut tracks = english_subtitles();
                if let Some(subtitle) = &mut tracks.subtitle {
                    subtitle.title = Some(format!("English {variant}"));
                }
                let before = self.switched_at;
                self.tracks(tracks);
                if self.switched_at == before {
                    return;
                }
                let until = self.now + ms;
                for player in std::iter::once(&mut self.host_player)
                    .chain(self.friends.iter_mut().map(|friend| &mut friend.player))
                {
                    player.stalled = player.stalled.max(until);
                }
            }
        }
    }

    fn run(&mut self, ms: i64) {
        let until = self.now + ms;
        while self.now < until {
            self.now += STEP;
            self.step();
        }
    }

    fn step(&mut self) {
        let now = self.now;
        if self
            .host_start
            .take_if(|start| !start.starts_after(now))
            .is_some()
        {
            self.host_player.paused = false;
        }
        if self.open {
            self.host_player.step(now);
            if let Some((state, position)) = self.host_reports.due(now, &self.host_player) {
                self.host(HostInput::LocalReport {
                    state,
                    position,
                    duration: Some(LENGTH),
                });
            }
        }
        for index in 0..self.friends.len() {
            while self.friends[index]
                .down
                .front()
                .is_some_and(|(at, _)| *at <= now)
            {
                let (_, msg) = self.friends[index].down.pop_front().unwrap();
                if let Down::Load {
                    media, revision, ..
                } = &msg
                {
                    let friend = &mut self.friends[index];
                    let number = numbered_as(media);
                    // The session forgets its offset on any newer media, even one it never
                    // loads: it is away, or was sent elsewhere and back.
                    if friend.offered.is_none_or(|(held, _)| *revision > held) {
                        friend.offset = 0;
                    }
                    if friend.offered.is_none_or(|(held, _)| *revision >= held) {
                        friend.offered = Some((*revision, number));
                    }
                }
                let heard = &mut self.friends[index].heard;
                heard.push_back(msg.clone());
                if heard.len() > 12 {
                    heard.pop_front();
                }
                self.friend(index, MemberInput::Down(msg));
            }
            self.play_friend(index);
            while self.friends[index]
                .up
                .front()
                .is_some_and(|(at, _)| *at <= now)
            {
                let (_, msg) = self.friends[index].up.pop_front().unwrap();
                let Some(conn) = self.friends[index].conn else {
                    break;
                };
                if let Up::Request { action } = &msg
                    && self.open
                {
                    match action {
                        Action::Play => self.plays = true,
                        Action::Pause => self.plays = false,
                        Action::Seek { .. } => {}
                    }
                }
                let request = match &msg {
                    Up::Request { action } => Some(*action),
                    _ => None,
                };
                let from = self.playback.expected_at(self.now);
                self.host(HostInput::Message { conn, msg });
                if let Some(action) = request {
                    self.asked_for(action, from);
                }
            }
            let friend = &self.friends[index];
            let local = now + friend.clock;
            let wakes = (friend.session.wake_at(local - STEP)).is_some_and(|at| at <= local);
            if (wakes || now % TICK == 0) && friend.conn.is_some() {
                self.friend(index, MemberInput::Tick);
            }
        }
        if now % TICK == 0 {
            self.host(HostInput::Tick);
        }
        self.holds_for_its_host();
    }

    /// The app's part: looks the host's copy up, opens it, and passes on what the player says.
    fn play_friend(&mut self, index: usize) {
        let now = self.now;
        let friend = &mut self.friends[index];
        let live = friend.conn.is_some();
        if friend.looking == Some(i64::MAX) {
            friend.looking = None;
            friend.reports = Reports::default();
            self.friend(index, MemberInput::Reopened);
        } else if live
            && friend.looking.is_some_and(|at| now >= at)
            && let Some(file) = friend.loaded
        {
            friend.looking = None;
            friend.player.open(now, file, 0.0);
            friend.reports = Reports::default();
        }
        let friend = &mut self.friends[index];
        if friend.player.file.is_none() {
            return;
        }
        let opened = friend.player.step(now);
        if !live {
            return;
        }
        if opened {
            friend.reports = Reports::default();
            // Every file opens with its own pause and the party's offset for it.
            if friend.looking.is_none() {
                self.friend(index, MemberInput::Reopened);
            }
        }
        let friend = &mut self.friends[index];
        if let Some((state, position)) = friend.reports.due(now, &friend.player) {
            self.friend(
                index,
                MemberInput::Player {
                    state,
                    position,
                    duration: Some(LENGTH),
                },
            );
        }
    }

    /// With every fault over, the party plays and everyone in it is where they should be.
    fn settles(&mut self) {
        if !self.open {
            self.source();
        }
        (self.host_player.stalled, self.host_player.failed) = (0, 0);
        for index in 0..self.friends.len() {
            self.friends[index].player.stalled = 0;
            self.act(Op::Back(index));
        }
        // What friends asked for before this is still on its way.
        self.run(1_000);
        self.act(Op::Seek(1_000.0));
        self.act(Op::Play);
        self.run(90_000);
        assert!(self.playback.playing, "the party never played again");
        let party = self.playback.expected_at(self.now);
        assert!((self.host_player.position - party).abs() < 1.0);
        for (index, friend) in self.friends.iter().enumerate() {
            if friend.conn.is_none() || friend.away.is_some() {
                continue;
            }
            assert_eq!(friend.player.file, Some(self.media), "F{index}");
            assert_eq!(
                friend.player.state(self.now),
                MemberState::Playing,
                "F{index}"
            );
            let apart = friend.player.position - f64::from(friend.offset) / 1_000.0 - party;
            assert!(apart.abs() < 0.6, "F{index} is {apart:.2} s off");
        }
    }
}

fn op() -> impl Strategy<Value = Op> {
    let who = 0..FRIENDS;
    let action = prop_oneof![
        Just(Action::Play),
        Just(Action::Pause),
        (0.0..6_000.0).prop_map(|to| Action::Seek { to }),
    ];
    prop_oneof![
        6 => (1i64..120).prop_map(|steps| Op::Wait(steps * 100)),
        2 => Just(Op::Play),
        2 => Just(Op::Pause),
        2 => (0.0..6_000.0).prop_map(Op::Seek),
        2 => (who.clone(), action).prop_map(|(who, action)| Op::Ask(who, action)),
        1 => (500i64..45_000).prop_map(Op::StallHost),
        1 => (500i64..45_000).prop_map(Op::HostFails),
        2 => (who.clone(), any::<bool>()).prop_map(|(who, joining)| Op::Away(who, joining)),
        2 => who.clone().prop_map(Op::Back),
        3 => (who.clone(), 500i64..40_000).prop_map(|(who, ms)| Op::Stall(who, ms)),
        2 => who.clone().prop_map(Op::Drop),
        3 => who.clone().prop_map(Op::Join),
        2 => Just(Op::Source),
        1 => Just(Op::SourceBack),
        1 => Just(Op::Stop),
        2 => who.clone().prop_map(Op::Switch),
        2 => (who.clone(), -5_000i32..5_000).prop_map(|(who, ms)| Op::Offset(who, ms)),
        1 => any::<bool>().prop_map(Op::WaitForEveryone),
        2 => who.clone().prop_map(Op::Late),
        2 => Just(Op::PlayOn),
        1 => (who, any::<bool>()).prop_map(|(who, on)| Op::NoWait(who, on)),
        1 => Just(Op::Tracks),
        1 => (0u8..3, 500i64..4_000).prop_map(|(variant, ms)| Op::SwitchTrack(variant, ms)),
    ]
}

fn friends() -> impl Strategy<Value = Vec<(i64, i64, i64)>> {
    let friend = (0i64..6, 2i64..60, 1i64..50)
        .prop_map(|(lag, open, seek)| (lag * 50, open * 100, seek * 100));
    proptest::collection::vec(friend, 1..=FRIENDS)
}

fn play_out(friends: &[(i64, i64, i64)], ops: Vec<Op>) {
    let mut sim = Sim::new(friends);
    for op in ops {
        sim.act(op);
        sim.run(STEP);
    }
    sim.settles();
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// The sim's checks on the way guard holds, message order and the load and roster throttles
    /// (21e562581, 1ff8d3bf2, 7c2c62b33, 69224dd46, fa571d052).
    #[test]
    fn any_sequence_ends_with_everyone_in_step(
        friends in friends(),
        ops in proptest::collection::vec(op(), 1..40),
    ) {
        play_out(&friends, ops);
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        cases: 64,
        ..ProptestConfig::default()
    })]

    /// Guards the party playing on past a host that has stalled more often than a friend may
    /// hold it (21e562581, b41fed64a).
    #[test]
    fn the_party_waits_for_its_host_however_often_it_stalls(
        friends in friends(),
        stalls in proptest::collection::vec((2_000i64..45_000, 500i64..40_000, any::<bool>()), 4..8),
    ) {
        let mut sim = Sim::new(&friends);
        sim.run(30_000);
        for (ms, gap, failed) in stalls {
            sim.act(if failed { Op::HostFails(ms) } else { Op::StallHost(ms) });
            // Every step holds the sim to its host: no play while it stands still.
            sim.run(ms + gap);
        }
        sim.settles();
    }

    /// Guards someone with the film closed, or yet to say yes to it, holding everyone up
    /// (1ff8d3bf2, e1a3ddcb9).
    #[test]
    fn an_absent_friend_holds_no_seek_play_or_new_source(
        friends in friends(),
        absent in any::<prop::sample::Index>(),
        joining in any::<bool>(),
        to in 100.0..6_000.0,
    ) {
        let mut sim = Sim::new(&friends);
        sim.run(30_000);
        sim.act(Op::Away(absent.index(friends.len()), joining));
        sim.run(1_000);
        // Past the slowest open and seek here, and well inside the limit on a start.
        sim.act(Op::Seek(to));
        sim.run(12_000);
        prop_assert!(sim.playback.playing, "held a seek");
        sim.act(Op::Pause);
        sim.run(1_000);
        sim.act(Op::Play);
        sim.run(12_000);
        prop_assert!(sim.playback.playing, "held a play");
        sim.act(Op::Source);
        sim.run(12_000);
        prop_assert!(sim.playback.playing, "held a new source");
    }

    /// Guards a report a friend sent before it heard of a seek releasing the party
    /// (57ec140a9, cdaa44ff6). The sim checks each resume.
    #[test]
    fn seeks_in_quick_succession_still_wait_for_everyone_to_land(
        friends in proptest::collection::vec(
            (1i64..6, 2i64..20, 10i64..50).prop_map(|(lag, open, seek)| (lag * 50, open * 100, seek * 100)),
            1..=2,
        ),
        moves in proptest::collection::vec(
            (
                prop_oneof![
                    5 => (100.0..6_000.0).prop_map(Op::Seek),
                    1 => Just(Op::Pause),
                    1 => Just(Op::Play),
                ],
                50i64..6_000,
            ),
            4..16,
        ),
    ) {
        let mut sim = Sim::new(&friends);
        sim.run(30_000);
        for (op, gap) in moves {
            sim.act(op);
            sim.run(gap);
        }
        sim.settles();
    }

    /// Guards the reload a track switch causes from pausing everyone, without letting it hide
    /// a stall that goes on (1bb3204f9, 6878e2e1f).
    #[test]
    fn only_a_stall_that_outlasts_a_track_switch_holds_the_party(
        friends in friends(),
        who in any::<prop::sample::Index>(),
        ms in prop_oneof![500i64..4_500, 6_500i64..25_000],
    ) {
        // Quick seekers: catching up after a stall stands still too.
        let friends: Vec<_> = friends.iter().map(|&(lag, open, _)| (lag, open, 100)).collect();
        let mut sim = Sim::new(&friends);
        sim.act(Op::Tracks);
        sim.run(30_000);
        prop_assert!(sim.playback.playing && sim.waits == 0);
        sim.act(Op::SwitchTrack(0, 0));
        // One stalls: a friend, or the host.
        let who = who.index(friends.len() + 1);
        let until = sim.now + ms;
        match sim.friends.get_mut(who) {
            Some(friend) => friend.player.stalled = until,
            None => sim.host_player.stalled = until,
        }
        let mut paused = false;
        for _ in 0..(ms + 5_000) / STEP {
            sim.run(STEP);
            paused |= !sim.playback.playing;
        }
        let held = ms > TRACK_SWITCH_GRACE_MS;
        prop_assert_eq!(paused, held, "a {} ms stall of {}", ms, who);
        prop_assert_eq!(sim.waits > 0, held, "a {} ms stall of {}", ms, who);
    }
}

/// The shortest sequences that once failed, kept as they were found.
mod found {
    use super::*;
    use Op::*;

    const QUICK: (i64, i64, i64) = (0, 200, 100);
    const FAR: (i64, i64, i64) = (200, 200, 100);

    #[test]
    fn a_play_right_after_a_small_seek_takes_a_friend_that_near_for_there() {
        let mut sim = Sim::new(&[(150, 200, 4_000)]);
        sim.run(30_000);
        for (op, gap) in [
            (Seek(100.0), 50),
            (Seek(100.0), 50),
            (Pause, 50),
            (Seek(1_001.839_420_501_286_4), 3_001),
        ] {
            sim.act(op);
            sim.run(gap);
        }
        sim.settles();
    }

    #[test]
    fn play_does_not_start_while_the_hosts_player_has_failed() {
        play_out(&[QUICK], vec![Wait(900), Pause, HostFails(500), Play]);
    }

    #[test]
    fn a_friend_sent_back_to_the_copy_it_has_open_stays_with_the_party() {
        play_out(
            &[QUICK],
            vec![Wait(10_000), Source, Wait(1_500), Source, SourceBack],
        );
    }

    #[test]
    fn a_report_crossing_a_new_source_is_not_readiness_for_it() {
        play_out(&[FAR], vec![Wait(100), Switch(0), Source]);
        play_out(&[(250, 200, 100)], vec![Wait(1_100), Switch(0), Stop]);
    }

    #[test]
    fn resuming_does_not_trust_a_report_that_crossed_a_new_source() {
        play_out(
            &[(250, 200, 100)],
            vec![
                Wait(1_200),
                Source,
                Pause,
                Join(0),
                Ask(0, Action::Play),
                Wait(100),
            ],
        );
    }

    #[test]
    fn two_sources_in_a_row_wait_for_the_second_to_open() {
        play_out(&[QUICK], vec![Late(0), Source]);
        play_out(&[QUICK], vec![Switch(0), Source, Wait(100)]);
    }

    #[test]
    fn an_offset_set_while_a_copy_opens_does_not_start_without_it() {
        play_out(&[(0, 1_900, 100)], vec![Wait(700), Offset(0, -1)]);
    }

    #[test]
    fn an_offset_never_passes_to_the_copy_after() {
        play_out(
            &[QUICK],
            vec![
                Wait(2_100),
                Stop,
                Wait(100),
                Source,
                Source,
                Wait(700),
                Offset(0, -600),
            ],
        );
    }

    #[test]
    fn an_offset_set_while_away_is_gone_after_a_source_and_back() {
        play_out(
            &[QUICK, QUICK],
            vec![Play, Away(1, false), Offset(1, -551), Source, SourceBack],
        );
    }

    #[test]
    fn a_friend_given_up_on_hands_the_wait_to_a_stalled_host() {
        play_out(
            &[(0, 3_100, 3_700), QUICK, QUICK, QUICK],
            vec![
                Wait(3_800),
                Switch(4),
                Wait(2_300),
                Wait(6_400),
                StallHost(29_801),
                Wait(2_600),
                Wait(11_100),
                Wait(11_300),
                StallHost(4_601),
                Wait(4_500),
            ],
        );
    }

    #[test]
    fn a_file_still_open_at_a_rejoin_is_not_the_next_film() {
        play_out(
            &[(150, 200, 100)],
            vec![Play, Wait(1_000), Drop(0), Stop, Wait(500), Join(0)],
        );
    }

    #[test]
    fn five_friends_recover_from_a_stall_a_drop_and_a_new_source() {
        let friends = [
            (0, 500, 300),
            (50, 2_000, 4_500),
            (100, 800, 900),
            (200, 4_000, 2_500),
            (250, 300, 150),
        ];
        play_out(
            &friends,
            vec![
                Wait(10_000),
                Stall(1, 40_000),
                Offset(2, 1_500),
                Wait(20_000),
                Drop(3),
                Drop(4),
                Wait(15_000),
                Join(3),
                Source,
                Wait(2_000),
                Join(4),
                Pause,
                Stall(2, 5_000),
                Wait(30_000),
                Play,
                WaitForEveryone(false),
                Stall(0, 8_000),
                Switch(1),
                Wait(10_000),
            ],
        );
    }

    /// Playing on without a stalled friend right after the host switches tracks must not turn
    /// the host's brief track-reload stall into a new wait.
    #[test]
    fn playing_on_during_a_host_track_switch_does_not_hold_the_party() {
        use Op::*;
        play_out(
            &[(0, 4_100, 4_100)],
            vec![
                Tracks,
                Wait(4_700),
                Switch(0),
                Wait(9_900),
                SwitchTrack(0, 500),
                PlayOn,
            ],
        );
    }
}

/// On a slow connection every seek aimed at the party itself lands seconds behind it.
#[test]
fn a_slow_friend_catches_up_in_a_few_seeks_instead_of_chasing() {
    let mut sim = Sim::new(&[(50, 500, 4_000)]);
    sim.act(Op::WaitForEveryone(false));
    sim.run(12_000);
    sim.friends[0].player.stalled = sim.now + 6_000;
    let mut seeks = 0;
    let mut seeking = false;
    for _ in 0..1_200 {
        sim.run(STEP);
        let lands = sim.friends[0].player.lands.is_some();
        seeks += usize::from(lands && !seeking);
        seeking = lands;
    }
    assert!(seeks <= 3, "{seeks} seeks in a minute");
    let party = sim.playback.expected_at(sim.now);
    assert!((sim.friends[0].player.position - party).abs() < 0.6);
}
