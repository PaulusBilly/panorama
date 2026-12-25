use super::*;

const SAM: ConnId = ConnId(1);

type Bands = [f32; SOUND_BANDS];

/// A repeatable draw from 0 to 1.
fn draw(seed: u64, at: i64, band: usize) -> f64 {
    let mut x = seed
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .wrapping_add(at as u64)
        .wrapping_mul(0xbf58_476d_1ce4_e5b9)
        .wrapping_add(band as u64 + 1);
    x = (x ^ (x >> 30)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    (x >> 11) as f64 / (1u64 << 53) as f64
}

/// A made-up film: every band wanders between quiet and loud about six times a second.
fn film(seed: u64, at: f64) -> Bands {
    let place = at * 6.0;
    std::array::from_fn(|band| {
        let place = place + band as f64 * 0.37;
        let (cell, part) = (place.floor() as i64, place.fract());
        let level = draw(seed, cell, band) * (1.0 - part) + draw(seed, cell + 1, band) * part;
        (-55.0 + 40.0 * level) as f32
    })
}

/// Another encode of it: quieter, with other highs, and errors of its own in every frame.
fn encoded(bands: Bands, at: f64) -> Bands {
    std::array::from_fn(|band| {
        let error = draw(99, (at * 1_000.0) as i64, band) * 5.0 - 2.5;
        bands[band] - 9.0 + band as f32 * 1.2 + error as f32
    })
}

const SILENT: Bands = [f32::NEG_INFINITY; SOUND_BANDS];

/// A host and a guest, each playing its own copy, talking over the wire's own text.
struct Pair<H, G> {
    host: HostSession,
    guest: MemberSession,
    now: i64,
    /// What each copy sounds like at its own media time.
    host_film: H,
    guest_film: G,
    host_at: f64,
    guest_at: f64,
    jumped: (bool, bool),
    found: SoundMatch,
    prints: Vec<SoundPrint>,
}

impl<H: Fn(f64) -> Bands, G: Fn(f64) -> Bands> Pair<H, G> {
    fn new(host_film: H, guest_film: G) -> Self {
        let settings = HostSettings::default();
        let mut pair = Self {
            host: HostSession::new("Alex".into(), secret(), settings),
            guest: MemberSession::new("Sam".into(), secret()),
            now: 0,
            host_film,
            guest_film,
            host_at: 600.0,
            guest_at: 600.0,
            jumped: (true, true),
            found: SoundMatch::Off,
            prints: Vec::new(),
        };
        pair.host(HostInput::Connected {
            conn: SAM,
            remote: remote(SAM),
        });
        pair.guest(MemberInput::Start);
        pair.host(HostInput::SetMedia {
            link: None,
            media: media(),
            at: 600.0,
        });
        pair.guest(MemberInput::SameTitle(true));
        pair.guest(MemberInput::Listen(true));
        pair
    }

    /// Of two copies nothing says are the same episode.
    fn unsure(mut self) -> Self {
        self.guest(MemberInput::SameTitle(false));
        self
    }

    fn host(&mut self, input: HostInput) {
        for output in self.host.handle(self.now, input) {
            if let HostOutput::Send { msg, .. } = output {
                let msg = decode_down(&encode(&msg)).unwrap();
                if let Down::Sound(print) = &msg {
                    self.prints.push(print.clone());
                }
                self.guest(MemberInput::Down(msg));
            }
        }
    }

    fn guest(&mut self, input: MemberInput) {
        for output in self.guest.handle(self.now, input) {
            match output {
                MemberOutput::Send(up) => {
                    let msg = decode_up(&encode(&up)).unwrap();
                    self.host(HostInput::Message { conn: SAM, msg });
                }
                MemberOutput::Sound(found) => self.found = found,
                _ => {}
            }
        }
    }

    fn seek(&mut self, to: f64) {
        (self.host_at, self.guest_at, self.jumped) = (to, to + 0.31, (true, true));
    }

    fn play(&mut self, seconds: f64) -> SoundMatch {
        let until = self.now + (seconds * 1_000.0) as i64;
        while self.now < until {
            self.now += 250;
            let batch = |at: &mut f64, jumped: &mut bool, film: &dyn Fn(f64) -> Bands| {
                let from = *at;
                *at += 0.25;
                SoundBatch {
                    restarted: std::mem::take(jumped),
                    frames: (0..5)
                        .map(|index| from + f64::from(index) * 0.05)
                        .map(|at| SoundFrame {
                            at,
                            bands: film(at + 0.025),
                        })
                        .collect(),
                }
            };
            // Frames land where the decoder happens to start, not on anyone's grid.
            let ours = batch(&mut self.host_at, &mut self.jumped.0, &self.host_film);
            let theirs = batch(&mut self.guest_at, &mut self.jumped.1, &self.guest_film);
            self.host(HostInput::Heard(ours));
            self.guest(MemberInput::Heard(theirs));
        }
        self.found
    }
}

fn offset_of(found: SoundMatch) -> f64 {
    match found {
        SoundMatch::Matched(offset) => offset.seconds(),
        other => panic!("not matched: {other:?}"),
    }
}

#[test]
fn another_encode_is_placed_ahead_or_behind() {
    for offset in [0.0, 1.337, -0.42, 23.08, -61.5] {
        let mut pair = Pair::new(
            |at| film(1, at),
            move |at| encoded(film(1, at - offset), at),
        );
        pair.guest_at += 0.017;
        pair.play(60.0 + f64::abs(offset));
        let found = offset_of(pair.found);
        assert!((found - offset).abs() <= 0.04, "{offset} read as {found}");
    }
}

#[test]
fn one_matching_stretch_proves_nothing() {
    let mut pair = Pair::new(|at| film(1, at), |at| encoded(film(1, at - 1.0), at));
    assert_eq!(pair.play(30.0), SoundMatch::Listening);
    pair.play(30.0);
    offset_of(pair.found);

    // The same studio jingle in two unrelated films. At 26 s, three separate stretches each
    // hold well over half of it.
    for seconds in [20.0, 26.0] {
        let jingle = |seed| {
            move |at: f64| {
                let shared = (610.0..610.0 + seconds).contains(&at);
                film(if shared { 7 } else { seed }, at)
            }
        };
        let mut pair = Pair::new(jingle(1), jingle(2));
        assert_eq!(pair.play(90.0), SoundMatch::Listening, "{seconds} s");
    }
}

/// Plays on, five seconds at a time, and says how long it took to match and at what.
fn matches_within<H: Fn(f64) -> Bands, G: Fn(f64) -> Bands>(
    pair: &mut Pair<H, G>,
    seconds: u32,
) -> Option<(u32, f64)> {
    (1..=seconds / 5).find_map(|fives| match pair.play(5.0) {
        SoundMatch::Matched(offset) => Some((fives * 5, offset.seconds())),
        _ => None,
    })
}

#[test]
fn a_theme_two_episodes_share_never_moves_anyone() {
    // Once, and again over a short episode's credits.
    for (starts, seconds, again) in [(20.0, 90.0, 9_000.0), (0.0, 45.0, 140.0)] {
        let episode = |seed, late: f64| {
            move |at: f64| {
                let at = at - late;
                let shared = [starts, again].map(|from| (from..from + seconds).contains(&at));
                film(if shared.contains(&true) { 7 } else { seed }, at)
            }
        };
        let mut pair = Pair::new(episode(1, 0.0), episode(2, 3.0)).unsure();
        (pair.host_at, pair.guest_at) = (0.0, 0.0);
        pair.play(starts + seconds);
        let SoundMatch::Likely(offset) = pair.found else {
            panic!("the theme wasn't found: {:?}", pair.found);
        };
        assert!((offset.seconds() - 3.0).abs() <= 0.04);
        // Nothing after it agrees, so it is taken back rather than kept as a maybe.
        assert_eq!(matches_within(&mut pair, 150), None, "{seconds} s");
        if again < 200.0 {
            assert_eq!(matches_within(&mut pair, 130), None);
        }
        assert_eq!(pair.found, SoundMatch::NoMatch, "{seconds} s");
    }
}

/// Anime credits run past the first ten minutes, and some songs are longer than 90 seconds.
#[test]
fn a_song_two_episodes_share_moves_no_one_wherever_it_plays() {
    for (starts, seconds) in [(20.0, 110.0), (1_300.0, 98.0), (1_300.0, 130.0)] {
        let episode = |seed, late: f64| {
            move |at: f64| {
                let shared = (starts..starts + seconds).contains(&(at - late));
                film(if shared { 7 } else { seed }, at - late)
            }
        };
        let mut pair = Pair::new(episode(1, 0.0), episode(2, 3.0)).unsure();
        (pair.host_at, pair.guest_at) = (starts - 20.0, starts - 20.0);
        assert_eq!(matches_within(&mut pair, 300), None, "{starts} {seconds}");
        assert_eq!(pair.found, SoundMatch::NoMatch);
    }
}

#[test]
fn copies_known_to_be_the_same_match_as_soon_as_three_stretches_agree() {
    for from in [0.0, 1_300.0] {
        let mut pair = Pair::new(|at| film(1, at), |at| encoded(film(1, at - 0.31), at));
        (pair.host_at, pair.guest_at) = (from, from);
        let (after, _) = matches_within(&mut pair, 90).expect("no match");
        assert!(after <= 50, "{after} s");
    }
    // Told while it is still only likely.
    let mut pair = Pair::new(|at| film(1, at), |at| film(1, at)).unsure();
    pair.play(60.0);
    assert!(matches!(pair.found, SoundMatch::Likely(_)));
    pair.guest(MemberInput::SameTitle(true));
    offset_of(pair.found);
}

/// The guest's copy has a scene of other sound every half minute, so the evidence keeps breaking.
#[test]
fn a_right_match_with_gaps_is_not_likely_for_ever() {
    let patchy = |at: f64| film(if at.rem_euclid(60.0) < 14.0 { 5 } else { 1 }, at);
    let mut pair = Pair::new(|at| film(1, at), patchy).unsure();
    let (after, offset) = matches_within(&mut pair, 600).expect("no match");
    assert!(offset.abs() <= 0.04, "{offset}");
    assert!(after >= 150, "{after} s");
}

#[test]
fn an_opening_match_is_confirmed_past_the_theme() {
    let opening = || {
        let mut pair = Pair::new(|at| film(1, at), |at| encoded(film(1, at - 0.31), at)).unsure();
        (pair.host_at, pair.guest_at) = (0.0, 0.0);
        pair
    };
    let mut pair = opening();
    let (after, offset) = matches_within(&mut pair, 240).expect("no match");
    assert!((offset - 0.31).abs() <= 0.04, "{offset}");
    assert!((140..=180).contains(&after), "{after} s");

    // A jump alone settles nothing, but what plays after it does in time.
    let mut pair = opening();
    pair.play(60.0);
    assert!(matches!(pair.found, SoundMatch::Likely(_)));
    pair.seek(3_000.0);
    let (after, offset) = matches_within(&mut pair, 240).expect("no match");
    assert!((offset - 0.31).abs() <= 0.04, "{offset}");
    assert!((100..=180).contains(&after), "{after} s");
}

#[test]
fn a_jump_from_one_shared_song_to_another_moves_no_one() {
    // The opening at 20 s and the closing at 1,300 s, the same distance apart in both episodes.
    let episode = |seed, late: f64| {
        move |at: f64| {
            let at = at - late;
            let song = [20.0, 1_300.0]
                .iter()
                .position(|from| (*from..from + 90.0).contains(&at));
            film(song.map_or(seed, |song| 7 + song as u64), at)
        }
    };
    let mut pair = Pair::new(episode(1, 0.31), episode(2, 0.62)).unsure();
    (pair.host_at, pair.guest_at) = (20.0, 20.31);
    pair.play(70.0);
    assert!(matches!(pair.found, SoundMatch::Likely(_)));
    pair.seek(1_300.0);
    assert_eq!(matches_within(&mut pair, 85), None);
    assert!(
        matches!(pair.found, SoundMatch::Likely(_)),
        "{:?}",
        pair.found
    );
}

#[test]
fn a_theme_placed_apart_from_the_film_gives_way_to_the_films_own_offset() {
    // Both copies open with the same minute, then the guest's has eight seconds more.
    let mut pair = Pair::new(
        |at| film(1, at),
        |at| film(1, if at > 60.0 { at - 8.0 } else { at }),
    )
    .unsure();
    (pair.host_at, pair.guest_at) = (0.0, 0.0);
    pair.play(60.0);
    assert_eq!(pair.found, SoundMatch::Likely(TimelineOffset::default()));
    let (_, offset) = matches_within(&mut pair, 240).expect("no match");
    assert!((offset - 8.0).abs() <= 0.04, "{offset}");
}

#[test]
fn sound_that_could_lie_anywhere_is_refused() {
    for (what, sound) in [
        ("silence", (|_| SILENT) as fn(f64) -> Bands),
        ("a steady hum", |_| [-20.0; SOUND_BANDS]),
        ("hiss too low to hear", |at| film(1, at).map(|b| b - 60.0)),
        ("a four second loop", |at| film(1, at.rem_euclid(4.0))),
    ] {
        let mut pair = Pair::new(sound, sound);
        let found = pair.play(150.0);
        assert!(
            matches!(found, SoundMatch::Listening | SoundMatch::NoMatch),
            "{what}: {found:?}"
        );
    }
}

#[test]
fn another_dub_is_said_not_to_match() {
    let mut pair = Pair::new(|at| film(1, at), |at| film(2, at));
    assert_eq!(pair.play(60.0), SoundMatch::Listening);
    assert_eq!(pair.play(120.0), SoundMatch::NoMatch);
    // A copy that runs at another speed has no one offset either.
    let mut pair = Pair::new(|at| film(1, at), |at| film(1, at * 25.0 / 24.0));
    assert_eq!(pair.play(180.0), SoundMatch::NoMatch);
}

#[test]
fn a_match_survives_quiet_scenes_and_is_checked_again_after_a_jump() {
    let quiet = |at: f64| {
        if (700.0..760.0).contains(&at) {
            SILENT
        } else {
            film(1, at)
        }
    };
    let mut pair = Pair::new(quiet, move |at| quiet(at - 0.8));
    pair.play(60.0);
    let held = pair.found;
    assert!((offset_of(held) - 0.8).abs() <= 0.04);
    assert_eq!(pair.play(110.0), held);

    pair.seek(3_000.0);
    let SoundMatch::Matched(offset) = held else {
        unreachable!()
    };
    assert_eq!(pair.play(5.0), SoundMatch::Checking(offset));
    assert_eq!(pair.play(40.0), held);
}

#[test]
fn a_scene_cut_from_one_copy_stops_it_for_good() {
    // From 700 s on, the guest's copy lacks five seconds.
    let cut = |at: f64| film(1, if at > 700.0 { at + 5.0 } else { at });
    let mut pair = Pair::new(|at| film(1, at), cut);
    pair.play(60.0);
    assert_eq!(offset_of(pair.found), 0.0);
    assert_eq!(pair.play(90.0), SoundMatch::DifferentCut);
    assert_eq!(pair.play(60.0), SoundMatch::DifferentCut, "it never chases");
    // Asking again looks afresh.
    pair.guest(MemberInput::Listen(true));
    assert_eq!(pair.found, SoundMatch::Listening);
    pair.play(60.0);
    assert!((offset_of(pair.found) + 5.0).abs() <= 0.04);

    // The same, found by jumping past the cut.
    let mut pair = Pair::new(|at| film(1, at), cut);
    pair.play(60.0);
    pair.seek(3_000.0);
    assert_eq!(pair.play(60.0), SoundMatch::DifferentCut);
}

#[test]
fn evidence_starts_over_with_another_film_file_or_track() {
    let matched = || {
        let mut pair = Pair::new(|at| film(1, at), |at| film(1, at));
        pair.play(60.0);
        offset_of(pair.found);
        pair
    };
    let mut pair = matched();
    pair.guest(MemberInput::Reopened);
    assert_eq!(pair.found, SoundMatch::Listening);

    let mut pair = matched();
    let mut next = media();
    next.video_id = "tt2".into();
    pair.host(HostInput::SetMedia {
        link: None,
        media: next,
        at: 0.0,
    });
    assert_eq!(pair.found, SoundMatch::Listening);
    assert!(pair.host.wants_sound(), "the guest need not ask again");

    // mpv restarts its filter for a new track, wherever it plays.
    let mut pair = matched();
    let held = pair.found;
    pair.jumped.0 = true;
    pair.play(3.0);
    assert!(
        pair.prints.last().unwrap().restarted || pair.prints.iter().rev().nth(1).unwrap().restarted
    );
    assert_ne!(pair.found, held);
    assert_eq!(pair.play(40.0), held);
}

#[test]
fn prints_go_only_to_those_who_listen() {
    let sounds = |out: &[HostOutput]| {
        out.iter()
            .filter(|o| {
                matches!(
                    o,
                    HostOutput::Send {
                        msg: Down::Sound(_),
                        ..
                    }
                )
            })
            .count()
    };
    let batch = || SoundBatch {
        restarted: false,
        frames: (0..100)
            .map(|index| f64::from(index) * 0.05)
            .map(|at| SoundFrame {
                at,
                bands: film(1, at),
            })
            .collect(),
    };
    for listens in [false, true] {
        let mut host = HostSession::new("Alex".into(), secret(), HostSettings::default());
        for conn in [SAM, ConnId(2)] {
            host.handle(
                0,
                HostInput::Connected {
                    conn,
                    remote: remote(conn),
                },
            );
            host.handle(
                0,
                HostInput::Message {
                    conn,
                    msg: Up::Hello {
                        name: "Sam".into(),
                        version: PROTOCOL_VERSION,
                        secret: secret(),
                    },
                },
            );
        }
        host.handle(
            0,
            HostInput::SetMedia {
                link: None,
                media: media(),
                at: 0.0,
            },
        );
        host.handle(
            0,
            HostInput::Message {
                conn: SAM,
                msg: Up::Listen { on: listens },
            },
        );
        assert_eq!(host.wants_sound(), listens);
        let sent = sounds(&host.handle(0, HostInput::Heard(batch())));
        assert_eq!(sent, usize::from(listens), "only the one who listens");
        // Changing its mind ends it at once.
        host.handle(
            0,
            HostInput::Message {
                conn: SAM,
                msg: Up::Listen { on: false },
            },
        );
        assert!(!host.wants_sound());
        assert_eq!(sounds(&host.handle(0, HostInput::Heard(batch()))), 0);
    }
    let mut pair = Pair::new(|at| film(1, at), |at| film(1, at));
    pair.play(60.0);
    let (sent, text) = (
        pair.prints.len(),
        encode(&Down::Sound(pair.prints[1].clone())),
    );
    assert!(sent <= 30, "{sent} messages in a minute");
    assert!(text.len() < 120, "{text}");
}

#[test]
fn malformed_prints_are_refused() {
    let line = |start: &str, prints: &str| {
        decode_down(&format!(
            r#"{{"t":"sound","restarted":false,"start":{start},"prints":"{prints}"}}"#
        ))
    };
    assert!(line("0", "ff00").is_ok());
    assert!(line("691198", "ff00").is_ok());
    for (start, prints) in [
        ("0", ""),
        ("0", "f"),
        ("0", "FF"),
        ("0", "zz"),
        ("0", "é"),
        ("-1", "ff"),
        ("691199", "ff00"),
        ("4294967295", "ff00"),
    ] {
        assert!(line(start, prints).is_err(), "{start} {prints}");
    }
    assert!(line("0", &"ff".repeat(40)).is_ok());
    assert!(line("0", &"ff".repeat(41)).is_err());
}

#[test]
fn a_host_that_floods_prints_is_not_kept_up_with() {
    let mut pair = Pair::new(|at| film(1, at), |at| film(1, at));
    pair.play(60.0);
    let held = pair.found;
    let started = std::time::Instant::now();
    for round in 0..20_000u32 {
        pair.guest(MemberInput::Down(Down::Sound(SoundPrint {
            restarted: false,
            start: 10_000 + round * 16,
            prints: vec![0xff; 16],
        })));
    }
    assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    assert_ne!(pair.found, held);
}
