use super::*;

const SAM: ConnId = ConnId(1);
const KIM: ConnId = ConnId(2);

fn loaded(ahead: f64) -> SourceHealth {
    SourceHealth::new(Some(ahead), Some(9.04), Some(15.0), None)
}

fn told(revision: u64, health: SourceHealth) -> Up {
    Up::Health { revision, health }
}

/// A host showing a film to Sam and Kim, and the revision it loaded with.
fn party() -> (HostSession, u64) {
    let mut host = HostSession::new("Alex".into(), secret(), HostSettings::default());
    let mut revision = 0;
    for (conn, name) in [(SAM, "Sam"), (KIM, "Kim")] {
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
                    name: name.into(),
                    version: PROTOCOL_VERSION,
                    secret: secret(),
                },
            },
        );
    }
    for out in open(&mut host, 0) {
        if let HostOutput::Send {
            msg: Down::Load { revision: at, .. },
            ..
        } = out
        {
            revision = at;
        }
    }
    (host, revision)
}

fn open(host: &mut HostSession, now: i64) -> Vec<HostOutput> {
    host.handle(
        now,
        HostInput::SetMedia {
            media: media(),
            at: 0.0,
            link: None,
        },
    )
}

fn say(host: &mut HostSession, now: i64, conn: ConnId, msg: Up) -> Vec<HostOutput> {
    host.handle(now, HostInput::Message { conn, msg })
}

fn known(host: &HostSession, now: i64) -> Vec<(u32, SourceHealth, i64)> {
    host.health(now).collect()
}

/// A member told to load `revision`, its player open and playing.
fn member(revision: u64) -> MemberSession {
    let mut member = MemberSession::new("Sam".into(), secret());
    member.handle(0, MemberInput::Start);
    member.handle(0, MemberInput::Down(Down::Welcome { member_id: 1 }));
    load(&mut member, 0, revision, "tt0111161");
    member
}

fn load(member: &mut MemberSession, now: i64, revision: u64, film: &str) {
    let media = PartyMedia {
        video_id: film.into(),
        ..media()
    };
    member.handle(
        now,
        MemberInput::Down(Down::Load {
            media,
            revision,
            offer: None,
        }),
    );
    member.handle(now, MemberInput::Reopened);
    play(member, now, MemberState::Playing);
}

fn play(member: &mut MemberSession, now: i64, state: MemberState) {
    member.handle(
        now,
        MemberInput::Player {
            state,
            position: 0.0,
            duration: Some(7_200.0),
        },
    );
}

fn sent(out: &[MemberOutput]) -> Vec<Up> {
    out.iter()
        .filter_map(|out| match out {
            MemberOutput::Send(up @ Up::Health { .. }) => Some(up.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn figures_are_rounded_and_nonsense_is_left_out() {
    let health = SourceHealth::new(Some(12.9), Some(9.04), Some(15.27), None);
    assert_eq!(health.ahead_s, Some(12));
    assert_eq!(health.download_kbps, Some(9_000));
    assert_eq!(health.film_kbps, Some(15_300));
    let nonsense = SourceHealth::new(Some(-1.0), Some(f64::NAN), Some(f64::INFINITY), None);
    assert_eq!(nonsense, SourceHealth::default());
}

#[test]
fn a_rate_no_connection_has_is_refused() {
    let line = r#"{"t":"health","revision":1,"health":{"download_kbps":4000000000}}"#;
    assert_eq!(decode_up(line), Err(ProtocolError::Invalid("health")));
    let named = r#"{"t":"health","revision":1,"health":{"service":"x"}}"#;
    assert_eq!(decode_up(named), Err(ProtocolError::Malformed));
    let sent = told(3, loaded(48.0));
    assert_eq!(decode_up(&encode(&sent)), Ok(sent));
}

#[test]
fn only_the_host_learns_how_a_friends_source_keeps_up() {
    let (mut host, revision) = party();
    let mut out = say(&mut host, 100, SAM, told(revision, loaded(48.0)));
    out.extend(host.handle(5_000, HostInput::Tick));
    assert_eq!(known(&host, 1_100), [(1, loaded(48.0), 1_000)]);
    for output in out {
        if let HostOutput::Send { msg, .. } = output {
            let line = encode(&msg);
            assert!(
                !line.contains("ahead_s") && !line.contains("kbps"),
                "{line}"
            );
        }
    }
}

#[test]
fn health_is_forgotten_once_it_is_old() {
    let (mut host, revision) = party();
    say(&mut host, 0, SAM, told(revision, loaded(48.0)));
    assert_eq!(known(&host, 14_999).len(), 1);
    assert!(known(&host, 15_000).is_empty());
}

#[test]
fn health_from_another_film_or_a_stranger_counts_for_nothing() {
    let (mut host, revision) = party();
    say(&mut host, 0, SAM, told(revision, loaded(48.0)));
    open(&mut host, 1_000);
    assert!(known(&host, 1_000).is_empty(), "the film before");
    say(&mut host, 1_100, SAM, told(revision, loaded(48.0)));
    assert!(known(&host, 1_100).is_empty(), "sent before the switch");
    say(&mut host, 1_100, SAM, told(u64::MAX, loaded(48.0)));
    assert!(known(&host, 1_100).is_empty(), "a film yet to come");
    let stranger = ConnId(9);
    host.handle(
        1_200,
        HostInput::Connected {
            conn: stranger,
            remote: remote(stranger),
        },
    );
    say(&mut host, 1_200, stranger, told(revision, loaded(1.0)));
    assert!(known(&host, 1_200).is_empty());
}

#[test]
fn a_flood_moves_nothing_until_its_time() {
    let (mut host, revision) = party();
    say(&mut host, 0, SAM, told(revision, loaded(1.0)));
    for now in 1..2_000 {
        say(&mut host, now, SAM, told(revision, loaded(99.0)));
    }
    assert_eq!(known(&host, 1_999)[0].1, loaded(1.0));
    say(&mut host, 2_000, SAM, told(revision, loaded(99.0)));
    assert_eq!(known(&host, 2_000)[0].1, loaded(99.0));
}

#[test]
fn someone_who_left_the_film_or_the_party_has_no_health() {
    let (mut host, revision) = party();
    for conn in [SAM, KIM] {
        say(&mut host, 0, conn, told(revision, loaded(48.0)));
    }
    say(
        &mut host,
        10,
        SAM,
        Up::Report {
            state: MemberState::Away,
            position: 0.0,
            duration: None,
            release_matched: true,
            problem: None,
            aside: None,
        },
    );
    host.handle(10, HostInput::Disconnected { conn: KIM });
    assert!(known(&host, 10).is_empty());
}

#[test]
fn a_member_tells_changes_every_3_s_and_repeats_every_9_s() {
    let mut member = member(4);
    let mut times = Vec::new();
    for now in (0..30_000).step_by(250) {
        // Loads a second of film a second for ten seconds, then holds.
        let ahead = (now / 1_000).min(10) as f64;
        let mut out = member.handle(now, MemberInput::Health(loaded(ahead)));
        out.extend(member.handle(now, MemberInput::Tick));
        for up in sent(&out) {
            let Up::Health { revision, .. } = up else {
                unreachable!()
            };
            assert_eq!(revision, 4);
            times.push(now);
        }
    }
    assert_eq!(times, [0, 3_000, 6_000, 9_000, 12_000, 21_000]);
}

#[test]
fn a_member_that_stops_measuring_falls_silent() {
    let mut member = member(4);
    let first = member.handle(0, MemberInput::Health(loaded(48.0)));
    assert_eq!(sent(&first).len(), 1);
    let later = (250..60_000)
        .step_by(250)
        .flat_map(|now| member.handle(now, MemberInput::Tick))
        .collect::<Vec<_>>();
    assert!(sent(&later).is_empty());
}

#[test]
fn a_member_stuck_waiting_keeps_saying_why() {
    let mut member = member(4);
    let silent = SourceHealth::new(Some(0.0), None, None, Some(SourceTrouble::Silent));
    member.handle(0, MemberInput::Health(silent));
    play(&mut member, 100, MemberState::Buffering);
    let later = (250..20_000)
        .step_by(250)
        .flat_map(|now| member.handle(now, MemberInput::Tick))
        .collect::<Vec<_>>();
    assert_eq!(sent(&later), [told(4, silent), told(4, silent)]);
}

#[test]
fn a_new_film_drops_what_was_measured_before_it() {
    let mut member = member(4);
    member.handle(0, MemberInput::Health(loaded(48.0)));
    member.handle(500, MemberInput::Health(loaded(47.0)));
    load(&mut member, 5_000, 7, "tt0068646");
    let out = member.handle(5_250, MemberInput::Tick);
    assert!(sent(&out).is_empty(), "measured on the film before");
    let out = member.handle(5_500, MemberInput::Health(loaded(2.0)));
    assert_eq!(sent(&out), [told(7, loaded(2.0))]);
}
