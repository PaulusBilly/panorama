//! What a start does to a whole party: when each picture moves, how far apart the players are,
//! and how much correcting follows. Every lag, clock and seed is made up; nothing is timed.
use super::*;
use std::collections::VecDeque;

const TICK: i64 = 250;
/// From being told to play to the first new frame, the same for every player.
const FIRST_FRAME_MS: i64 = 40;
const STARTS: usize = 20;

/// A small repeatable random source, so a run can be read again.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: i64) -> i64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        if limit == 0 {
            0
        } else {
            (self.0 % limit as u64) as i64
        }
    }
}

/// A route that keeps order: a message overtaken by jitter waits for the one before it.
struct Route<T> {
    base: i64,
    jitter: i64,
    queue: VecDeque<(i64, T)>,
}

impl<T> Route<T> {
    fn new(base: i64, jitter: i64) -> Self {
        Self {
            base,
            jitter,
            queue: VecDeque::new(),
        }
    }

    fn send(&mut self, now: i64, msg: T, random: &mut Random) {
        let at = now + self.base + random.below(self.jitter);
        let at = self.queue.back().map_or(at, |(last, _)| at.max(*last));
        self.queue.push_back((at, msg));
    }

    fn arrived(&mut self, now: i64) -> Option<T> {
        (self.queue.front()?.0 <= now).then(|| self.queue.pop_front().unwrap().1)
    }
}

struct Player {
    position: f64,
    paused: bool,
    moves_at: i64,
    /// Its source runs dry until then.
    stalled_until: i64,
    speed: f64,
    /// The moment its picture last began to move.
    first_frame: Option<i64>,
    told: Option<(MemberState, i64)>,
}

impl Player {
    fn new() -> Self {
        Self {
            position: 0.0,
            paused: true,
            moves_at: 0,
            stalled_until: 0,
            speed: 1.0,
            first_frame: None,
            told: None,
        }
    }

    fn set_paused(&mut self, now: i64, paused: bool) {
        if self.paused && !paused {
            self.moves_at = now + FIRST_FRAME_MS;
            self.first_frame = None;
        }
        self.paused = paused;
    }

    fn state(&self, now: i64) -> MemberState {
        if now < self.stalled_until {
            MemberState::Buffering
        } else if self.paused {
            MemberState::Paused
        } else {
            MemberState::Playing
        }
    }

    fn step(&mut self, now: i64) {
        if !self.paused && now >= self.moves_at.max(self.stalled_until) {
            self.first_frame.get_or_insert(now);
            self.position += self.speed / 1_000.0;
        }
    }

    fn says(&mut self, now: i64) -> Option<(MemberState, f64)> {
        let state = self.state(now);
        let due = self
            .told
            .is_none_or(|(told, at)| told != state || (!self.paused && now - at >= TICK));
        due.then(|| {
            self.told = Some((state, now));
            (state, self.position)
        })
    }
}

struct Friend {
    conn: ConnId,
    session: MemberSession,
    player: Player,
    up: Route<Up>,
    down: Route<Down>,
    clock: i64,
    corrections: usize,
    /// Seconds of the film skipped to catch up.
    missed: f64,
}

struct Party {
    now: i64,
    random: Random,
    host: HostSession,
    host_player: Player,
    host_start: Option<PlaybackState>,
    friends: Vec<Friend>,
}

/// One start, in milliseconds.
#[derive(Clone, Copy, Debug, Default)]
struct Start {
    /// Between the first picture to move and the last.
    spread: f64,
    /// From the host's press to the host's picture.
    wait: f64,
    /// The furthest any friend is from the host's picture half a second later.
    apart: f64,
}

impl Party {
    /// The host knows how far each friend is, from `rtts` in turn, and goes by that.
    fn knows(&mut self, rtts: &[i64]) {
        self.host.start_lead_ms = None;
        for (conn, rtt_ms) in (0..).map(ConnId).zip(rtts.iter().copied()) {
            self.host(HostInput::RoundTrip { conn, rtt_ms });
        }
    }

    /// How far ahead the host stamps a start now.
    fn lead(&mut self) -> i64 {
        self.host(HostInput::Local(Action::Pause));
        self.run(2_500);
        self.host(HostInput::Local(Action::Play));
        let start = self.host_start.expect("stamped ahead");
        start.anchor_host_ms - self.now
    }

    /// `lags` are each friend's one-way delay and the most jitter on top of it.
    fn new(lags: &[(i64, i64)], lead: i64, seed: u64) -> Self {
        let mut random = Random(seed);
        let settings = HostSettings::default();
        let mut host = HostSession::new("Alex".into(), secret(), settings);
        host.start_lead_ms = Some(lead);
        let friends = lags
            .iter()
            .enumerate()
            .map(|(index, &(base, jitter))| Friend {
                conn: ConnId(index as u32),
                session: MemberSession::new(format!("F{index}"), secret()),
                player: Player::new(),
                up: Route::new(base, jitter),
                down: Route::new(base, jitter),
                clock: random.below(5_000_000),
                corrections: 0,
                missed: 0.0,
            })
            .collect::<Vec<_>>();
        let mut party = Self {
            now: 0,
            random,
            host,
            host_player: Player::new(),
            host_start: None,
            friends,
        };
        for index in 0..party.friends.len() {
            let conn = party.friends[index].conn;
            party.host(HostInput::Connected {
                conn,
                remote: remote(conn),
            });
            party.friend(index, MemberInput::Start);
        }
        party.run(1_000);
        party.host(HostInput::SetMedia {
            media: media(),
            at: 600.0,
            link: None,
        });
        party.host_player.position = 600.0;
        party.host_player.told = None;
        party.host(HostInput::Start);
        party.run(8_000);
        party
    }

    fn host(&mut self, input: HostInput) {
        for output in self.host.handle(self.now, input) {
            match output {
                HostOutput::Send { conn, msg } => {
                    let friend = self.friends.iter_mut().find(|f| f.conn == conn).unwrap();
                    friend.down.send(self.now, msg, &mut self.random);
                }
                HostOutput::Apply(playback) => {
                    let expected = playback.expected_at(self.now);
                    if (self.host_player.position - expected).abs() > 0.5 {
                        self.host_player.position = expected;
                        self.host_player.told = None;
                    }
                    let early = playback.starts_after(self.now);
                    self.host_start = early.then_some(playback);
                    self.host_player
                        .set_paused(self.now, !playback.playing || early);
                }
                _ => {}
            }
        }
    }

    fn friend(&mut self, index: usize, input: MemberInput) {
        let now = self.now;
        let friend = &mut self.friends[index];
        let mut opened = false;
        for output in friend.session.handle(now + friend.clock, input) {
            match output {
                MemberOutput::Send(up) => friend.up.send(now, up, &mut self.random),
                MemberOutput::SetPaused(paused) => friend.player.set_paused(now, paused),
                MemberOutput::Seek(to) => {
                    friend.missed += (to - friend.player.position).max(0.0);
                    friend.player.position = to;
                    friend.player.told = None;
                    friend.corrections += 1;
                }
                MemberOutput::SetSpeed(speed) => {
                    friend.corrections += usize::from(friend.player.speed == 1.0);
                    friend.player.speed = speed;
                }
                MemberOutput::Load(_) => opened = true,
                _ => {}
            }
        }
        if opened {
            self.friends[index].player.told = None;
            self.friend(index, MemberInput::Reopened);
        }
    }

    fn run(&mut self, ms: i64) {
        for _ in 0..ms {
            self.now += 1;
            let now = self.now;
            if let Some(start) = self.host_start.filter(|start| !start.starts_after(now)) {
                self.host_start = None;
                self.host_player.set_paused(now, !start.playing);
            }
            self.host_player.step(now);
            if let Some((state, position)) = self.host_player.says(now) {
                self.host(HostInput::LocalReport {
                    state,
                    position,
                    duration: Some(7_200.0),
                });
            }
            if now % TICK == 0 {
                self.host(HostInput::Tick);
            }
            for index in 0..self.friends.len() {
                self.friends[index].player.step(now);
                while let Some(msg) = self.friends[index].down.arrived(now) {
                    self.friend(index, MemberInput::Down(msg));
                }
                while let Some(msg) = self.friends[index].up.arrived(now) {
                    let conn = self.friends[index].conn;
                    self.host(HostInput::Message { conn, msg });
                }
                if let Some((state, position)) = self.friends[index].player.says(now) {
                    let report = MemberInput::Player {
                        state,
                        position,
                        duration: Some(7_200.0),
                    };
                    self.friend(index, report);
                }
                let friend = &self.friends[index];
                let local = now + friend.clock;
                let due = friend.session.wake_at(local - 1) == Some(local);
                if due || (now + 37 * index as i64) % TICK == 0 {
                    self.friend(index, MemberInput::Tick);
                }
            }
        }
    }

    fn start(&mut self) -> Start {
        self.host(HostInput::Local(Action::Pause));
        self.run(2_500);
        for friend in &mut self.friends {
            friend.player.first_frame = None;
        }
        self.host_player.first_frame = None;
        let pressed = self.now;
        self.host(HostInput::Local(Action::Play));
        self.run(1_500);
        let frames = std::iter::once(&self.host_player)
            .chain(self.friends.iter().map(|friend| &friend.player))
            .map(|player| player.first_frame.expect("everyone starts"))
            .collect::<Vec<_>>();
        let apart = self
            .friends
            .iter()
            .map(|friend| (friend.player.position - self.host_player.position).abs())
            .fold(0.0, f64::max);
        let start = Start {
            spread: (frames.iter().max().unwrap() - frames.iter().min().unwrap()) as f64,
            wait: (frames[0] - pressed) as f64,
            apart: apart * 1_000.0,
        };
        self.run(8_000);
        start
    }
}

/// The mean of `STARTS` starts, and how many corrections the friends made over all of them.
fn measure(lags: &[(i64, i64)], lead: i64) -> (Start, usize) {
    measure_in(Party::new(lags, lead, 0x9e37_79b9))
}

fn measure_in(mut party: Party) -> (Start, usize) {
    for friend in &mut party.friends {
        friend.corrections = 0;
    }
    let mut mean = Start::default();
    for _ in 0..STARTS {
        let start = party.start();
        mean.spread += start.spread / STARTS as f64;
        mean.wait += start.wait / STARTS as f64;
        mean.apart += start.apart / STARTS as f64;
    }
    let corrections = party.friends.iter().map(|friend| friend.corrections).sum();
    (mean, corrections)
}

const NEARBY: &[(i64, i64)] = &[(5, 5); 4];
const COUNTRY: &[(i64, i64)] = &[(20, 15), (35, 20), (45, 30), (60, 40)];
const WORLD: &[(i64, i64)] = &[(30, 20), (90, 40), (140, 60), (180, 120)];
const RELAYED: &[(i64, i64)] = &[(120, 100), (200, 150), (260, 200), (320, 250)];

#[test]
#[ignore = "prints a comparison for a person to read"]
fn compare_leads() {
    for (name, lags) in [
        ("nearby", NEARBY),
        ("country", COUNTRY),
        ("world", WORLD),
        ("relayed", RELAYED),
    ] {
        for lead in [0, 100, 200, 400] {
            let (mean, corrections) = measure(lags, lead);
            println!(
                "{name:8} lead {lead:3}  spread {:5.0}  wait {:4.0}  apart {:5.0}  corrections {corrections}",
                mean.spread, mean.wait, mean.apart
            );
        }
    }
}

#[test]
fn a_stamped_start_brings_every_picture_closer_and_needs_no_correcting() {
    for (name, lags, within) in [
        ("nearby", NEARBY, 10.0),
        ("country", COUNTRY, 20.0),
        ("world", WORLD, 40.0),
    ] {
        let (at_once, _) = measure(lags, 0);
        let (stamped, corrections) = measure(lags, 200);
        assert!(stamped.apart <= within, "{name}: {stamped:?}");
        assert!(stamped.apart < at_once.apart / 2.0, "{name}: {at_once:?}");
        assert_eq!(corrections, 0, "{name}");
    }
}

#[test]
fn a_start_is_stamped_as_far_ahead_as_the_furthest_friend_needs() {
    for (rtts, lead) in [
        (&[][..], 200),
        (&[10, 4], 80),
        (&[180, 20], 150),
        (&[20, 900], 400),
        // One is still unknown, so it could be anyone.
        (&[10], 200),
        (&[900], 400),
    ] {
        let mut party = Party::new(&[(5, 5); 2], 200, 7);
        party.knows(rtts);
        assert_eq!(party.lead(), lead, "{rtts:?}");
    }
}

#[test]
fn only_friends_with_the_film_open_hold_a_start_back() {
    let mut party = Party::new(&[(5, 5); 2], 200, 7);
    party.knows(&[10, 900]);
    let conn = ConnId(1);
    party.host(HostInput::Disconnected { conn });
    party.friends.pop();
    assert_eq!(party.lead(), 80);
    // A new source starts everyone over, and says nothing about how far they are.
    party.host(HostInput::SetMedia {
        media: media(),
        at: 0.0,
        link: None,
    });
    party.host_player.told = None;
    party.run(8_000);
    assert_eq!(party.lead(), 80);
}

#[test]
fn a_lead_fitted_to_the_party_is_as_close_and_nobody_near_waits_for_it() {
    for (name, lags, within) in [
        ("nearby", NEARBY, 10.0),
        ("country", COUNTRY, 20.0),
        ("world", WORLD, 40.0),
    ] {
        let mut party = Party::new(lags, 200, 0x9e37_79b9);
        let rtts = lags.iter().map(|(base, jitter)| 2 * base + jitter);
        party.knows(&rtts.collect::<Vec<_>>());
        let (fitted, corrections) = measure_in(party);
        assert!(fitted.apart <= within, "{name}: {fitted:?}");
        assert_eq!(corrections, 0, "{name}");
        if name != "world" {
            let (fixed, _) = measure(lags, 200);
            assert!(fitted.wait < fixed.wait, "{name}: {fitted:?}");
        }
    }
}

/// Ten minutes with four friends whose sources each run dry for eight seconds about every
/// three minutes: how long everyone stood still, and how much film the friends skipped.
fn weather_stalls(settings: HostSettings) -> (f64, f64) {
    let mut party = Party::new(COUNTRY, 200, 0x9e37_79b9);
    party.host(HostInput::Settings(settings));
    party
        .friends
        .iter_mut()
        .for_each(|friend| friend.missed = 0.0);
    let mut paused_ms = 0;
    for step in 0..6_000 {
        for index in 0..party.friends.len() {
            if party.random.below(1_800) == 0 && step < 5_600 {
                party.friends[index].player.stalled_until = party.now + 8_000;
            }
        }
        party.run(100);
        paused_ms += 100 * i64::from(party.host_player.paused);
    }
    let missed = party.friends.iter().map(|friend| friend.missed).sum();
    (paused_ms as f64 / 1_000.0, missed)
}

#[test]
#[ignore = "prints a comparison for a person to read"]
fn compare_waits() {
    let set = |wait_for_everyone, play_through_one| HostSettings {
        wait_for_everyone,
        play_through_one,
        ..HostSettings::default()
    };
    for (name, settings) in [
        ("wait for everyone", set(true, false)),
        ("play through one", set(true, true)),
        ("never wait", set(false, false)),
    ] {
        let (paused, missed) = weather_stalls(settings);
        println!("{name:18} everyone paused {paused:4.0} s  friends skipped {missed:4.0} s in all");
    }
}
