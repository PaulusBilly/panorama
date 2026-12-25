//! What keeps a party together across regions: slow sources, links that run out, connections
//! that drop, and versions that differ.
use super::*;
use url::Url;

const SAM: ConnId = ConnId(1);
const KIM: ConnId = ConnId(2);
const LINK: &str = "https://aio.example/playback/secret-auth/Film.mkv";
const ADDON: &str = "https://aio.example/stremio/config-abc/manifest.json";
const LENGTH: f64 = 7_200.0;

fn host(settings: HostSettings) -> HostSession {
    HostSession::new("Alex".into(), secret(), settings)
}

fn lending() -> HostSettings {
    HostSettings {
        lend: true,
        ..HostSettings::default()
    }
}

fn link(url: &str) -> HostLink {
    HostLink::new(Url::parse(url).unwrap(), Url::parse(ADDON).unwrap()).unwrap()
}

fn lent(n: u32) -> Option<Hidden<Url>> {
    Some(Hidden(
        Url::parse(&format!("https://cdn.example/dl/token-{n}/Film.mkv")).unwrap(),
    ))
}

fn say(host: &mut HostSession, now: i64, conn: ConnId, msg: Up) -> Vec<HostOutput> {
    host.handle(now, HostInput::Message { conn, msg })
}

fn hello(name: &str, version: u16) -> Up {
    Up::Hello {
        name: name.into(),
        version,
        secret: secret(),
    }
}

fn connect(host: &mut HostSession, now: i64, conn: ConnId, from: &str) {
    let remote = from.to_owned();
    host.handle(now, HostInput::Connected { conn, remote });
}

fn join(host: &mut HostSession, now: i64, conn: ConnId, name: &str, from: &str) -> Vec<HostOutput> {
    connect(host, now, conn, from);
    let mut out = say(host, now, conn, hello(name, PROTOCOL_VERSION));
    let support = Support::HERE;
    out.extend(say(host, now, conn, Up::Supports { support }));
    out
}

fn film(host: &mut HostSession, now: i64, url: &str) -> Vec<HostOutput> {
    host.handle(
        now,
        HostInput::SetMedia {
            media: media(),
            at: 0.0,
            link: Some(link(url)),
        },
    )
}

fn report(state: MemberState, position: f64) -> Up {
    Up::Report {
        aside: None,
        state,
        position,
        duration: Some(LENGTH),
        release_matched: true,
        problem: None,
    }
}

fn sent_to(out: &[HostOutput], to: ConnId) -> Vec<&Down> {
    out.iter()
        .filter_map(|output| match output {
            HostOutput::Send { conn, msg } if *conn == to => Some(msg),
            _ => None,
        })
        .collect()
}

fn minted(out: &[HostOutput]) -> Vec<ConnId> {
    out.iter()
        .filter_map(|output| match output {
            HostOutput::Mint { conn, .. } => Some(*conn),
            _ => None,
        })
        .collect()
}

fn refusal(out: &[HostOutput], to: ConnId) -> Option<bool> {
    sent_to(out, to).into_iter().find_map(|msg| match msg {
        Down::NotLent { later, .. } => Some(*later),
        _ => None,
    })
}

fn links(out: &[HostOutput], to: ConnId) -> usize {
    (sent_to(out, to).into_iter())
        .filter(|msg| matches!(msg, Down::Link { borrowed: true, .. }))
        .count()
}

fn revision(out: &[HostOutput]) -> u64 {
    out.iter()
        .find_map(|output| match output {
            HostOutput::Send {
                msg: Down::Load { revision, .. },
                ..
            } => Some(*revision),
            _ => None,
        })
        .expect("a load")
}

fn names(out: &[HostOutput]) -> Vec<String> {
    out.iter()
        .rev()
        .find_map(|output| match output {
            HostOutput::Roster(members) => Some(members.iter().map(|m| m.name.clone()).collect()),
            _ => None,
        })
        .expect("a roster")
}

fn version_refused(out: &[HostOutput], conn: ConnId) -> bool {
    let reason = ByeReason::VersionMismatch;
    sent_to(out, conn).contains(&&Down::Bye { reason }) && out.contains(&HostOutput::Drop { conn })
}

// Lent links

fn mint_id(out: &[HostOutput], to: ConnId) -> Option<u64> {
    out.iter().find_map(|output| match output {
        HostOutput::Mint { conn, id, .. } if *conn == to => Some(*id),
        _ => None,
    })
}

fn resolve(host: &mut HostSession, now: i64, conn: ConnId, id: u64, n: u32) -> Vec<HostOutput> {
    let (link, lent) = (link(LINK), lent(n));
    host.handle(
        now,
        HostInput::Lendable {
            conn,
            id,
            link,
            lent,
        },
    )
}

/// A lending host playing to Sam and Kim, each with a link of their own, and the revision.
fn lent_party() -> (HostSession, u64) {
    let mut host = host(lending());
    join(&mut host, 0, SAM, "Sam", "sam");
    join(&mut host, 0, KIM, "Kim", "kim");
    let out = film(&mut host, 0, LINK);
    assert_eq!(minted(&out), [SAM, KIM], "one each");
    let revision = revision(&out);
    let sam_id = mint_id(&out, SAM).unwrap();
    let kim_id = mint_id(&out, KIM).unwrap();
    assert_eq!(links(&resolve(&mut host, 100, SAM, sam_id, 1), KIM), 0);
    let kims = resolve(&mut host, 100, KIM, kim_id, 2);
    assert_eq!((links(&kims, KIM), links(&kims, SAM)), (1, 0));
    (host, revision)
}

#[test]
fn a_link_that_ran_out_is_replaced_for_whoever_asked() {
    let (mut host, revision) = lent_party();
    let out = say(&mut host, 20_000, SAM, Up::Renew { revision });
    assert_eq!(minted(&out), [SAM]);
    let id = mint_id(&out, SAM).unwrap();
    let again = say(&mut host, 20_100, SAM, Up::Renew { revision });
    assert!(minted(&again).is_empty(), "one is on its way");
    let out = resolve(&mut host, 20_200, SAM, id, 3);
    assert_eq!((links(&out, SAM), links(&out, KIM)), (1, 0));
    let unasked = resolve(&mut host, 20_300, SAM, id, 4);
    assert_eq!(links(&unasked, SAM), 0, "nothing was waiting for it");
}

#[test]
fn one_person_gets_only_so_many_links_and_rejoining_earns_no_more() {
    let (mut host, revision) = lent_party();
    let renew = Up::Renew { revision };
    assert_eq!(
        refusal(&say(&mut host, 5_000, SAM, renew.clone()), SAM),
        Some(true),
        "too soon after the last"
    );
    let mut given = 1;
    for turn in 1..30 {
        let now = turn * 10_000;
        let out = say(&mut host, now, SAM, renew.clone());
        given += minted(&out).len();
        if let Some(id) = mint_id(&out, SAM) {
            resolve(&mut host, now + 10, SAM, id, 5);
        }
    }
    assert_eq!(given, 8);

    host.handle(300_000, HostInput::Disconnected { conn: SAM });
    let back = ConnId(9);
    assert!(minted(&join(&mut host, 301_000, back, "Sam", "sam")).is_empty());
    let out = say(&mut host, 320_000, back, renew.clone());
    assert_eq!((minted(&out).len(), refusal(&out, back)), (0, Some(true)));
    let kims = say(&mut host, 320_000, KIM, renew.clone());
    assert_eq!(minted(&kims), [KIM], "nobody else pays for it");
    let later = say(&mut host, 700_000, back, renew);
    assert_eq!(minted(&later), [back]);
}

#[test]
fn new_endpoint_keys_earn_the_party_no_more_links() {
    let mut host = host(lending());
    film(&mut host, 0, LINK);
    let turn = |host: &mut HostSession, now: i64, n: u32| {
        let conn = ConnId(100 + n);
        let out = join(host, now, conn, "Sam", &format!("key {n}"));
        host.handle(now, HostInput::Disconnected { conn });
        minted(&out).len()
    };
    let given: usize = (0..200).map(|n| turn(&mut host, i64::from(n), n)).sum();
    assert_eq!(given, 8 * (MAX_MEMBERS - 1));
    assert_eq!(turn(&mut host, 700_000, 200), 1, "the window moved on");
    film(&mut host, 700_000, "https://aio.example/playback/next.mkv");
    assert_eq!(turn(&mut host, 700_001, 201), 1);
}

#[test]
fn a_host_who_stops_lending_renews_nothing() {
    let (mut host, revision) = lent_party();
    let ask = say(&mut host, 20_000, SAM, Up::Renew { revision });
    let id = mint_id(&ask, SAM).unwrap();
    let out = host.handle(20_100, HostInput::Settings(HostSettings::default()));
    assert_eq!(refusal(&out, SAM), Some(false));
    let late = resolve(&mut host, 20_200, SAM, id, 3);
    assert_eq!(links(&late, SAM), 0, "found too late");
    let out = say(&mut host, 40_000, SAM, Up::Renew { revision });
    assert_eq!((minted(&out).len(), refusal(&out, SAM)), (0, Some(false)));
}

#[test]
fn an_earlier_failed_mint_does_not_discard_a_newer_lending_lookup() {
    let (mut host, revision) = lent_party();
    let first = say(&mut host, 20_000, SAM, Up::Renew { revision });
    let first_id = mint_id(&first, SAM).unwrap();
    host.handle(20_100, HostInput::Settings(HostSettings::default()));
    let second = host.handle(20_200, HostInput::Settings(lending()));
    let second_id = mint_id(&second, SAM).unwrap();
    assert_ne!(first_id, second_id);

    let stale_failure = HostInput::Lendable {
        conn: SAM,
        id: first_id,
        link: link(LINK),
        lent: None,
    };
    assert!(host.handle(20_300, stale_failure).is_empty());

    let fresh = resolve(&mut host, 20_400, SAM, second_id, 4);
    assert_eq!(links(&fresh, SAM), 1);
}

#[test]
fn only_someone_in_the_party_renews_and_only_for_what_plays() {
    let (mut host, before) = lent_party();
    let out = host.handle(20_000, HostInput::Disconnected { conn: SAM });
    assert_eq!(names(&out), ["Alex", "Kim"]);
    let out = say(&mut host, 20_100, SAM, Up::Renew { revision: before });
    assert!(minted(&out).is_empty(), "no longer in the party");

    let stranger = ConnId(3);
    connect(&mut host, 20_200, stranger, "stranger");
    let out = say(&mut host, 20_200, stranger, Up::Renew { revision: before });
    assert!(minted(&out).is_empty() && out.contains(&HostOutput::Drop { conn: stranger }));

    host.handle(30_000, HostInput::Code(code::RoomCode::parse("K7MP4XQR")));
    connect(&mut host, 30_000, stranger, "stranger");
    let knock = Up::Knock {
        name: "Eve".into(),
        version: PROTOCOL_VERSION,
        code: code::RoomCode::parse("K7MP4XQR").unwrap(),
    };
    say(&mut host, 30_000, stranger, knock);
    let out = say(&mut host, 30_100, stranger, Up::Renew { revision: before });
    assert!(minted(&out).is_empty(), "still at the door");

    let next = film(&mut host, 40_000, "https://aio.example/playback/next.mkv");
    let after = revision(&next);
    let old = resolve(&mut host, 40_100, KIM, 999, 6);
    assert_eq!(links(&old, KIM), 0, "about the film before");
    let out = say(&mut host, 60_000, KIM, Up::Renew { revision: before });
    assert_eq!((minted(&out).len(), refusal(&out, KIM)), (0, Some(false)));
    let ahead = Up::Renew {
        revision: after + 100,
    };
    assert!(minted(&say(&mut host, 60_000, KIM, ahead)).is_empty());
}

#[test]
fn a_link_the_host_cannot_find_is_said_to_whoever_asked() {
    let (mut host, revision) = lent_party();
    let ask = say(&mut host, 20_000, SAM, Up::Renew { revision });
    let id = mint_id(&ask, SAM).unwrap();
    let failed = HostInput::Lendable {
        conn: SAM,
        id,
        link: link(LINK),
        lent: None,
    };
    assert_eq!(refusal(&host.handle(20_100, failed), SAM), Some(true));
}

/// A member in the party with the film open, whose host can renew lent links or not.
fn borrower(capabilities: Capabilities) -> MemberSession {
    let mut member = MemberSession::new("Sam".into(), secret());
    member.handle(0, MemberInput::Start);
    member.handle(0, MemberInput::Down(Down::Welcome { member_id: 1 }));
    let support = Support {
        capabilities,
        ..Support::HERE
    };
    member.handle(0, MemberInput::Down(Down::Supports { support }));
    let load = Down::Load {
        media: media(),
        revision: 4,
        offer: None,
    };
    member.handle(0, MemberInput::Down(load));
    member
}

#[test]
fn a_member_asks_a_host_that_can_renew_and_hears_no_at_once_from_one_that_cannot() {
    let ask = |member: &mut MemberSession| member.handle(10, MemberInput::Renew);
    let mut member = borrower(Capabilities::HERE);
    let asked = MemberOutput::Send(Up::Renew { revision: 4 });
    assert!(ask(&mut member).contains(&asked));
    let says = |revision| {
        MemberInput::Down(Down::NotLent {
            revision,
            later: true,
        })
    };
    let no = MemberOutput::NotLent { later: true };
    assert!(!member.handle(20, says(3)).contains(&no), "an older film's");
    assert!(member.handle(20, says(4)).contains(&no));

    let out = ask(&mut borrower(Capabilities::NONE));
    assert!(!out.contains(&asked));
    assert!(out.contains(&MemberOutput::NotLent { later: false }));
}

/// Loads are spaced out, so for a moment the player is still on the film before.
#[test]
fn a_link_for_the_next_film_never_reaches_the_player_of_the_one_before() {
    let mut member = borrower(Capabilities::HERE);
    let next = Down::Load {
        media: PartyMedia {
            film_id: "tt2".into(),
            video_id: "tt2".into(),
            ..media()
        },
        revision: 5,
        offer: None,
    };
    let out = member.handle(500, MemberInput::Down(next));
    assert!(!out.iter().any(|out| matches!(out, MemberOutput::Load(_))));
    let line = r#"{"t":"link","revision":5,"url":"https://cdn.example/2.mkv","borrowed":true}"#;
    let mut early = member.handle(600, MemberInput::Down(decode_down(line).unwrap()));
    early.extend(member.handle(700, MemberInput::Renew));
    assert!(!early.iter().any(|out| matches!(out, MemberOutput::Link(_))));
    assert!(early.contains(&MemberOutput::NotLent { later: true }));
    let out = member.handle(2_500, MemberInput::Tick);
    let at = |wanted: fn(&MemberOutput) -> bool| out.iter().position(wanted).unwrap();
    let load = at(|out| matches!(out, MemberOutput::Load(_)));
    assert!(load < at(|out| matches!(out, MemberOutput::Link(_))));
}

#[test]
fn a_link_held_for_the_player_is_dropped_when_the_host_stops_lending() {
    let mut member = borrower(Capabilities::HERE);
    let next = Down::Load {
        media: PartyMedia {
            film_id: "tt2".into(),
            video_id: "tt2".into(),
            ..media()
        },
        revision: 5,
        offer: None,
    };
    member.handle(500, MemberInput::Down(next));
    let line = r#"{"t":"link","revision":5,"url":"https://cdn.example/2.mkv","borrowed":true}"#;
    member.handle(600, MemberInput::Down(decode_down(line).unwrap()));
    let stopped = Down::NotLent {
        revision: 5,
        later: false,
    };
    member.handle(700, MemberInput::Down(stopped));
    let out = member.handle(2_500, MemberInput::Tick);
    assert!(out.iter().any(|out| matches!(out, MemberOutput::Load(_))));
    assert!(!out.iter().any(|out| matches!(out, MemberOutput::Link(_))));
}

#[test]
fn a_renewal_never_prints_its_link() {
    let (mut host, revision) = lent_party();
    let mut out = say(&mut host, 20_000, SAM, Up::Renew { revision });
    let id = mint_id(&out, SAM).unwrap();
    out.extend(resolve(&mut host, 20_100, SAM, id, 3));
    let input = HostInput::Lendable {
        conn: SAM,
        id,
        link: link(LINK),
        lent: lent(3),
    };
    let printed = format!("{out:?} {host:?} {input:?}");
    assert!(!printed.contains("secret-auth") && !printed.contains("token-3"));
}

// Versions

#[test]
fn ranges_that_overlap_meet() {
    let range = |min_version, max_version| Support {
        min_version,
        max_version,
        capabilities: Capabilities::NONE,
    };
    assert!(range(11, 12).meets(range(12, 14)));
    assert!(range(11, 14).meets(Support::only(12)));
    assert!(!range(11, 12).meets(range(13, 14)));
    assert!(!range(13, 14).meets(range(11, 12)));
    assert!(!range(14, 11).meets(range(11, 14)), "no version at all");
}

#[test]
fn every_version_in_the_range_joins_and_older_ones_hear_why_not() {
    for version in MIN_PROTOCOL_VERSION..=PROTOCOL_VERSION {
        let mut host = host(HostSettings::default());
        connect(&mut host, 0, SAM, "sam");
        let out = say(&mut host, 0, SAM, hello("Sam", version));
        assert!(matches!(sent_to(&out, SAM)[0], Down::Welcome { .. }));
    }
    let mut host = host(HostSettings::default());
    connect(&mut host, 0, SAM, "sam");
    let out = say(&mut host, 0, SAM, hello("Sam", MIN_PROTOCOL_VERSION - 1));
    assert!(version_refused(&out, SAM));
}

#[test]
fn a_newer_friend_joins_only_if_they_still_speak_this_version() {
    let newer = |min_version| Up::Supports {
        support: Support {
            min_version,
            max_version: PROTOCOL_VERSION + 3,
            capabilities: Capabilities::from_bits(u64::MAX),
        },
    };
    let arrive = || {
        let mut host = host(HostSettings::default());
        connect(&mut host, 0, SAM, "sam");
        let out = say(&mut host, 0, SAM, hello("Sam", PROTOCOL_VERSION + 3));
        assert!(
            sent_to(&out, SAM).is_empty(),
            "first it says what it speaks"
        );
        host
    };
    let out = say(&mut arrive(), 10, SAM, newer(PROTOCOL_VERSION));
    let sent = sent_to(&out, SAM);
    assert!(sent.iter().any(|msg| matches!(msg, Down::Welcome { .. })));
    let support = Support::HERE;
    assert!(sent.contains(&&Down::Supports { support }));

    let out = say(&mut arrive(), 10, SAM, newer(PROTOCOL_VERSION + 1));
    assert!(version_refused(&out, SAM));
    let out = arrive().handle(60_000, HostInput::Tick);
    assert!(version_refused(&out, SAM), "one that never says");
}

#[test]
fn unknown_flags_and_fields_are_ignored_and_missing_flags_mean_none() {
    let read = |support: &str| {
        let line = format!(r#"{{"t":"supports","support":{support}}}"#);
        match decode_up(&line) {
            Ok(Up::Supports { support }) => support,
            other => panic!("{other:?}"),
        }
    };
    let later = read(
        r#"{"min_version":12,"max_version":20,"capabilities":18446744073709551615,"more":[1]}"#,
    );
    assert!(later.meets(Support::HERE));
    let shared = later.capabilities.shared_with(Capabilities::HERE);
    assert_eq!(shared, Capabilities::HERE);
    let plain = read(r#"{"min_version":11,"max_version":12}"#);
    assert_eq!(plain.capabilities, Capabilities::NONE);
    assert!(!plain.capabilities.has(Capabilities::RENEW_LENT));
}

/// One on the oldest version drops the connection over a message it can't read.
#[test]
fn a_friend_who_says_nothing_of_flags_is_sent_only_what_every_version_reads() {
    let mut host = host(lending());
    connect(&mut host, 0, SAM, "sam");
    let mut out = say(&mut host, 0, SAM, hello("Sam", MIN_PROTOCOL_VERSION));
    out.extend(film(&mut host, 0, LINK));
    assert_eq!(minted(&out), [SAM], "still lent to");
    let id = mint_id(&out, SAM).unwrap();
    out.extend(resolve(&mut host, 100, SAM, id, 1));
    out.extend(host.handle(200, HostInput::Settings(HostSettings::default())));
    assert_eq!(links(&out, SAM), 1);
    assert!(
        (sent_to(&out, SAM).iter())
            .all(|msg| !matches!(msg, Down::Supports { .. } | Down::NotLent { .. }))
    );
}

// Dropped connections

#[test]
fn a_friend_back_on_a_new_connection_replaces_the_old_one() {
    let mut host = host(HostSettings::default());
    join(&mut host, 0, SAM, "Sam", "sam");
    let out = join(&mut host, 5_000, KIM, "Sam", "sam");
    assert!(out.contains(&HostOutput::Drop { conn: SAM }));
    assert_eq!(names(&out), ["Alex", "Sam"]);
    assert!(!out.iter().any(|out| matches!(out, HostOutput::Notice(_))));
    let late = host.handle(6_000, HostInput::Disconnected { conn: SAM });
    assert!(!late.iter().any(|out| matches!(out, HostOutput::Roster(_))));

    let other = join(&mut host, 7_000, ConnId(3), "Sam", "another");
    assert_eq!(names(&other), ["Alex", "Sam", "Sam (2)"]);
}

#[test]
fn a_friend_back_in_a_full_party_still_has_their_place() {
    let mut host = host(HostSettings::default());
    for id in 1..MAX_MEMBERS as u32 {
        join(&mut host, 0, ConnId(id), "Sam", &format!("endpoint {id}"));
    }
    let back = ConnId(50);
    let out = join(&mut host, 1_000, back, "Sam", "endpoint 3");
    assert!(!out.contains(&HostOutput::Drop { conn: back }));
    let ninth = ConnId(51);
    let out = join(&mut host, 1_000, ninth, "Sam", "endpoint 51");
    assert!(out.contains(&HostOutput::Drop { conn: ninth }));
}

/// The film plays for Alex, Sam and Kim.
fn playing() -> HostSession {
    let mut host = host(HostSettings::default());
    join(&mut host, 0, SAM, "Sam", "sam");
    join(&mut host, 0, KIM, "Kim", "kim");
    film(&mut host, 0, LINK);
    host.handle(0, HostInput::Start);
    local(&mut host, 0, MemberState::Ready, 0.0);
    for conn in [SAM, KIM] {
        say(&mut host, 0, conn, report(MemberState::Ready, 0.0));
    }
    assert!(host.playing());
    host
}

fn local(host: &mut HostSession, now: i64, state: MemberState, position: f64) {
    let input = HostInput::LocalReport {
        state,
        position,
        duration: Some(LENGTH),
    };
    host.handle(now, input);
}

#[test]
fn a_seek_waits_for_nobody_who_has_gone_silent() {
    let seek = |silent: bool| {
        let mut host = playing();
        for now in (1_000..=10_000).step_by(1_000) {
            let at = now as f64 / 1_000.0;
            local(&mut host, now, MemberState::Playing, at);
            say(&mut host, now, KIM, report(MemberState::Playing, at));
            if !silent || now <= 2_000 {
                say(&mut host, now, SAM, report(MemberState::Playing, at));
            }
        }
        host.handle(10_100, HostInput::Local(Action::Seek { to: 600.0 }));
        local(&mut host, 10_500, MemberState::Ready, 600.0);
        say(&mut host, 10_500, KIM, report(MemberState::Ready, 600.0));
        host.handle(12_000, HostInput::Tick);
        host
    };
    assert!(!seek(false).playing(), "Sam is there, and still seeking");
    let mut host = seek(true);
    assert!(host.playing());
    // Heard from again, Sam has the usual say once caught up.
    say(
        &mut host,
        13_000,
        SAM,
        report(MemberState::Buffering, 600.0),
    );
    host.handle(16_000, HostInput::Tick);
    assert!(host.playing(), "still catching up");
}

fn state(playing: bool, at: f64, host_ms: i64) -> MemberInput {
    MemberInput::Down(Down::State {
        revision: 5,
        playback: PlaybackState {
            playing,
            anchor_position: at,
            anchor_host_ms: host_ms,
        },
        anyone_controls: false,
        gate: Gate::Ready,
        tracks: None,
    })
}

/// What a rejoining player is told when it is at `position`, and the party at 100 s.
fn rejoin(player: MemberState, position: f64, playing: bool) -> Vec<MemberOutput> {
    let mut member = borrower(Capabilities::HERE);
    let pong = Down::Pong {
        id: 0,
        sent_ms: 0,
        host_ms: 0,
    };
    member.handle(0, MemberInput::Down(pong));
    let resumed = MemberInput::Resumed {
        state: player,
        position,
        duration: Some(LENGTH),
    };
    member.handle(1_000, resumed);
    let mut out = member.handle(2_000, state(playing, 100.0, 2_000));
    out.retain(|out| matches!(out, MemberOutput::Seek(_) | MemberOutput::SetPaused(_)));
    out
}

#[test]
fn a_player_still_in_step_after_rejoining_is_not_sought() {
    let on = [MemberOutput::SetPaused(false)];
    // It played on for the second since it said where it was.
    assert_eq!(rejoin(MemberState::Playing, 99.0, true), on);
    assert_eq!(rejoin(MemberState::Playing, 99.2, true), on);
    let paused = [MemberOutput::SetPaused(true)];
    assert_eq!(rejoin(MemberState::Paused, 100.1, false), paused);

    let sought = |out: &[MemberOutput]| matches!(out[0], MemberOutput::Seek(_));
    assert!(sought(&rejoin(MemberState::Playing, 98.7, true)));
    assert!(sought(&rejoin(MemberState::Paused, 101.0, false)));
    assert!(sought(&rejoin(MemberState::Buffering, 100.0, false)));
}

// Slow sources

fn rates(download: f64, film: f64) -> SourceHealth {
    SourceHealth::new(Some(2.0), Some(download), Some(film), None)
}

#[test]
fn a_refill_is_sized_by_how_the_source_keeps_up() {
    let refill = |download, film| refill_seconds(8.0, Some(download), Some(film));
    assert_eq!(refill(10.0, 10.0), 8.0);
    assert_eq!(refill(20.0, 10.0), 3.0);
    assert_eq!(refill(500.0, 10.0), 3.0, "never less");
    assert!((3.0..8.0).contains(&refill(15.0, 10.0)));
    assert!((refill(9.0, 10.0) - 14.0).abs() < 1e-9, "holds more");
    for download in 1..100 {
        let wait = refill(f64::from(download), 10.0);
        assert!((3.0..=15.0).contains(&wait), "{download}: {wait}");
    }
    for unknown in [None, Some(0.0), Some(f64::NAN), Some(f64::INFINITY)] {
        assert_eq!(refill_seconds(8.0, unknown, Some(10.0)), 8.0);
        assert_eq!(refill_seconds(8.0, Some(10.0), unknown), 8.0);
    }
    assert_eq!(refill_seconds(2.0, Some(50.0), Some(10.0)), 2.0);
}

#[test]
fn a_slow_friend_who_takes_a_new_seat_is_still_slow() {
    let mut host = host(HostSettings::default());
    join(&mut host, 0, SAM, "Sam", "sam");
    let revision = revision(&film(&mut host, 0, LINK));
    host.handle(0, HostInput::Start);
    local(&mut host, 0, MemberState::Ready, 0.0);
    say(&mut host, 0, SAM, report(MemberState::Ready, 0.0));
    for now in (1_000..=15_000).step_by(1_000) {
        let health = rates(5.0, 10.0);
        say(&mut host, now, SAM, Up::Health { revision, health });
    }
    // Paused, so the new seat is not one that joins a running film.
    host.handle(15_500, HostInput::Local(Action::Pause));
    let back = ConnId(9);
    join(&mut host, 16_000, back, "Samuel", "sam");
    // One sample alone is no sustained shortfall: the rest of it came along.
    let health = rates(5.0, 10.0);
    say(&mut host, 16_000, back, Up::Health { revision, health });
    say(&mut host, 16_100, back, report(MemberState::Ready, 0.0));
    local(&mut host, 16_100, MemberState::Ready, 0.0);
    host.handle(16_200, HostInput::Local(Action::Play));
    host.handle(17_000, HostInput::Tick);
    say(&mut host, 18_000, back, report(MemberState::Buffering, 0.0));
    host.handle(21_000, HostInput::Tick);
    assert_eq!(host.waits_for_slow(), Some(2));
}

/// How often Sam's stalls pause the party, with a source that sends `download` of 10 Mbps.
fn waits_for_sam(download: f64) -> (usize, bool) {
    let mut host = host(HostSettings::default());
    join(&mut host, 0, SAM, "Sam", "sam");
    let revision = revision(&film(&mut host, 0, LINK));
    host.handle(0, HostInput::Start);
    local(&mut host, 0, MemberState::Ready, 0.0);
    say(&mut host, 0, SAM, report(MemberState::Ready, 0.0));
    let (mut waits, mut named) = (0, false);
    for turn in 0..6 {
        let start = turn * 60_000;
        for now in (start + 1_000..start + 40_000).step_by(1_000) {
            let health = rates(download, 10.0);
            say(&mut host, now, SAM, Up::Health { revision, health });
            local(&mut host, now, MemberState::Playing, 0.0);
            say(&mut host, now, SAM, report(MemberState::Playing, 0.0));
        }
        say(
            &mut host,
            start + 40_000,
            SAM,
            report(MemberState::Buffering, 0.0),
        );
        host.handle(start + 43_000, HostInput::Tick);
        if !host.playing() {
            waits += 1;
            named |= host.waits_for_slow() == Some(1);
        }
        say(
            &mut host,
            start + 45_000,
            SAM,
            report(MemberState::Ready, 0.0),
        );
        host.handle(start + 46_000, HostInput::Tick);
        assert!(host.playing(), "turn {turn}");
    }
    (waits, named)
}

#[test]
fn a_source_slower_than_the_film_holds_the_party_fewer_times_and_says_so() {
    assert_eq!(waits_for_sam(20.0), (3, false));
    assert_eq!(waits_for_sam(5.0), (2, true));
}

#[test]
fn a_member_whose_source_keeps_running_dry_is_told_a_lighter_copy_helps() {
    let run = |download: f64| {
        let mut member = borrower(Capabilities::HERE);
        member.handle(0, MemberInput::Reopened);
        let mut said = Vec::new();
        for turn in 0..3 {
            for (after, state) in [(0, MemberState::Playing), (8_000, MemberState::Buffering)] {
                let now = turn * 10_000 + after;
                member.handle(now, MemberInput::Health(rates(download, 10.0)));
                let player = MemberInput::Player {
                    state,
                    position: 5.0,
                    duration: Some(LENGTH),
                };
                member.handle(now, player);
            }
            said.push(member.behind(turn * 10_000 + 8_000));
        }
        member.handle(29_000, MemberInput::Reopened);
        assert!(!member.behind(29_000), "a new copy starts afresh");
        said
    };
    assert_eq!(run(5.0), [false, true, true]);
    assert_eq!(run(12.0), [false; 3], "fast enough: only a dip");
}
