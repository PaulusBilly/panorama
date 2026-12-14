//! A whole party, host and up to five friends, run through generated sequences with delayed
//! messages, slow players and late events. Nothing here touches a network or a real clock.
use super::*;
use proptest::prelude::*;
use std::collections::VecDeque;

const STEP: i64 = 50;
const TICK: i64 = 250;
const LENGTH: f64 = 7_200.0;
const FRIENDS: usize = 5;

#[derive(Clone, Debug)]
enum Op {
    Wait(i64),
    Play,
    Pause,
    Seek(f64),
    Ask(usize, Action),
    StallHost(i64),
    Stall(usize, i64),
    Drop(usize),
    Join(usize),
    /// The host's fallback, quality switch or other copy of the same film.
    Source,
    Stop,
    /// A friend's own switch to another copy or quality.
    Switch(usize),
    Offset(usize, i32),
    WaitForEveryone(bool),
    /// The last few messages to this friend again, after newer ones.
    Late(usize),
    /// A track change on the host.
    Tracks,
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
            open_ms,
            seek_ms,
        }
    }

    fn open(&mut self, now: i64, file: u32, at: f64) {
        (self.file, self.position, self.paused, self.speed) = (Some(file), at, false, 1.0);
        (self.opens, self.lands, self.stalled) = (Some(now + self.open_ms), None, 0);
    }

    fn seek(&mut self, now: i64, to: f64) {
        self.position = to.clamp(0.0, LENGTH);
        self.lands = Some(now + self.seek_ms);
    }

    fn state(&self, now: i64) -> MemberState {
        if self.opens.is_some() {
            MemberState::Loading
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
}

struct Sim {
    now: i64,
    host: HostSession,
    host_player: Player,
    host_reports: Reports,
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
}

fn numbered(number: u32) -> PartyMedia {
    let mut media = media();
    media.release.label = format!("copy {number}");
    media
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
        };
        for index in 0..friends.len() {
            sim.join(index);
        }
        sim.source();
        sim
    }

    fn host(&mut self, input: HostInput) {
        for output in self.host.handle(self.now, input) {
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
                    self.host_player.paused = !playback.playing;
                    self.applied(playback);
                }
                HostOutput::Notice(notice) if notice.kind == NoticeKind::WaitingFor => {
                    assert!(self.wait, "the party waits though it was told not to");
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
    }

    fn applied(&mut self, playback: PlaybackState) {
        if playback.playing {
            assert!(self.plays, "the party plays though it was paused");
            assert!(
                !matches!(self.host_player.state(self.now), MemberState::Loading),
                "the party plays without its host"
            );
        }
        if playback.playing && !self.playback.playing {
            let early = self.wait && self.now - self.media_at <= 20_000;
            for (index, friend) in self.friends.iter_mut().enumerate() {
                let opened = friend.player.file == Some(self.media)
                    && friend.player.opens.is_none()
                    && friend.looking.is_none();
                assert!(
                    opened || friend.apart || friend.conn.is_none() || !early,
                    "started before F{index} opened it"
                );
                // Left behind once, it catches up alone.
                friend.apart |= !opened;
            }
        }
        self.playback = playback;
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
                    let number = media.release.label["copy ".len()..].parse().unwrap();
                    friend.loaded = Some(number);
                    friend.offset = 0;
                    if friend.player.file == Some(number) && friend.player.opens.is_none() {
                        // Back after a drop with the same copy still open.
                        friend.looking = Some(i64::MAX);
                    } else {
                        friend.looking = Some(now + 600);
                    }
                }
                MemberOutput::Stop => {
                    (friend.looking, friend.loaded) = (None, None);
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
        (friend.looking, friend.reports) = (None, Reports::default());
        friend.heard.clear();
        self.host(HostInput::Connected { conn });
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
        let at = if self.open {
            self.host_player.position
        } else {
            0.0
        };
        self.media += 1;
        self.media_at = self.now;
        self.holds.fill(0);
        for friend in &mut self.friends {
            friend.apart = false;
        }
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
            self.host(HostInput::Stop);
        }
    }

    fn act(&mut self, op: Op) {
        let count = self.friends.len();
        match op {
            Op::Wait(ms) => self.run(ms),
            Op::Play => {
                self.plays = true;
                self.host(HostInput::Local(Action::Play));
            }
            Op::Pause => {
                self.plays = false;
                self.host(HostInput::Local(Action::Pause));
                assert!(!self.host.resumes_by_itself());
            }
            Op::Seek(to) => self.host(HostInput::Local(Action::Seek { to })),
            Op::Ask(index, action) => self.friend(index % count, MemberInput::Local(action)),
            Op::StallHost(ms) => self.host_player.stalled = self.now + ms,
            Op::Stall(index, ms) => self.friends[index % count].player.stalled = self.now + ms,
            Op::Drop(index) => self.drop_friend(index % count),
            Op::Join(index) => self.join(index % count),
            Op::Source => self.source(),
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
                        if *revision < newest && self.friends[index].conn.is_some() {
                            self.friend(index, MemberInput::Down(msg));
                        }
                    }
                }
            }
            Op::Tracks => self.host(HostInput::Tracks(english_subtitles())),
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
                self.host(HostInput::Message { conn, msg });
            }
            if now % TICK == 0 && self.friends[index].conn.is_some() {
                self.friend(index, MemberInput::Tick);
            }
        }
        if now % TICK == 0 {
            self.host(HostInput::Tick);
        }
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
        self.host_player.stalled = 0;
        for friend in &mut self.friends {
            friend.player.stalled = 0;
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
            if friend.conn.is_none() {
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
        1 => (500i64..8_000).prop_map(Op::StallHost),
        3 => (who.clone(), 500i64..40_000).prop_map(|(who, ms)| Op::Stall(who, ms)),
        2 => who.clone().prop_map(Op::Drop),
        3 => who.clone().prop_map(Op::Join),
        2 => Just(Op::Source),
        1 => Just(Op::Stop),
        2 => who.clone().prop_map(Op::Switch),
        2 => (who.clone(), -5_000i32..5_000).prop_map(|(who, ms)| Op::Offset(who, ms)),
        1 => any::<bool>().prop_map(Op::WaitForEveryone),
        2 => who.prop_map(Op::Late),
        1 => Just(Op::Tracks),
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

    #[test]
    fn any_sequence_ends_with_everyone_in_step(
        friends in friends(),
        ops in proptest::collection::vec(op(), 1..40),
    ) {
        play_out(&friends, ops);
    }
}

/// The shortest sequences that once failed, kept as they were found.
mod found {
    use super::*;
    use Op::*;

    const QUICK: (i64, i64, i64) = (0, 200, 100);
    const FAR: (i64, i64, i64) = (200, 200, 100);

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
