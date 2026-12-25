//! Joining by room code: the code finds the party, the host decides who comes in.
use super::*;
use crate::party::{code::RoomCode, transport::PartySecret};

const SAM: ConnId = ConnId(1);
const KIM: ConnId = ConnId(2);

fn secret() -> PartySecret {
    PartySecret::from_hex("0123456789abcdef0123456789abcdef").unwrap()
}

fn code(text: &str) -> RoomCode {
    RoomCode::parse(text).unwrap()
}

fn host_with_code() -> HostSession {
    let mut host = HostSession::new("Alex".into(), secret(), HostSettings::default());
    host.handle(0, HostInput::Code(Some(code("K7MP4XQR"))));
    host
}

fn knock(host: &mut HostSession, now: i64, conn: ConnId, with: &str) -> Vec<HostOutput> {
    host.handle(
        now,
        HostInput::Connected {
            conn,
            remote: remote(conn),
        },
    );
    host.handle(
        now,
        HostInput::Message {
            conn,
            msg: Up::Knock {
                name: format!("M{}", conn.0),
                version: PROTOCOL_VERSION,
                code: code(with),
            },
        },
    )
}

fn sent_to(out: &[HostOutput], to: ConnId) -> Vec<Down> {
    out.iter()
        .filter_map(|output| match output {
            HostOutput::Send { conn, msg } if *conn == to => Some(msg.clone()),
            _ => None,
        })
        .collect()
}

fn knocks(out: &[HostOutput]) -> Option<Vec<String>> {
    out.iter().rev().find_map(|output| match output {
        HostOutput::Knocks(knocks) => Some(knocks.iter().map(|k| k.name.clone()).collect()),
        _ => None,
    })
}

fn bye(out: &[HostOutput], to: ConnId) -> Option<ByeReason> {
    sent_to(out, to).into_iter().find_map(|msg| match msg {
        Down::Bye { reason } => Some(reason),
        _ => None,
    })
}

#[test]
fn a_knock_waits_for_the_host_and_gets_in_when_let_in() {
    let mut host = host_with_code();
    let out = knock(&mut host, 10, SAM, "K7MP-4XQR");
    assert_eq!(sent_to(&out, SAM), vec![Down::Knocked]);
    assert_eq!(knocks(&out), Some(vec!["M1".into()]));
    assert!(
        !out.iter()
            .any(|o| matches!(o, HostOutput::Roster(r) if r.len() > 1))
    );

    let out = host.handle(20, HostInput::Admit { conn: SAM });
    assert!(matches!(sent_to(&out, SAM)[0], Down::Welcome { .. }));
    assert!(sent_to(&out, SAM).contains(&Down::Pass { secret: secret() }));
    assert_eq!(knocks(&out), Some(vec![]));
    assert!(
        out.iter()
            .any(|o| matches!(o, HostOutput::Notice(n) if n.kind == NoticeKind::Joined))
    );
}

#[test]
fn a_turned_away_knock_is_told_and_dropped() {
    let mut host = host_with_code();
    knock(&mut host, 10, SAM, "K7MP4XQR");
    let out = host.handle(20, HostInput::TurnAway { conn: SAM });
    assert_eq!(bye(&out, SAM), Some(ByeReason::Denied));
    assert!(out.contains(&HostOutput::Drop { conn: SAM }));
    assert_eq!(knocks(&out), Some(vec![]));
    // Letting in someone already gone does nothing.
    assert!(sent_to(&host.handle(30, HostInput::Admit { conn: SAM }), SAM).is_empty());
}

#[test]
fn a_wrong_code_or_a_party_without_one_is_refused() {
    let mut host = host_with_code();
    assert_eq!(
        bye(&knock(&mut host, 10, SAM, "AAAA-AAAA"), SAM),
        Some(ByeReason::BadCode)
    );
    let mut host = HostSession::new("Alex".into(), secret(), HostSettings::default());
    assert_eq!(
        bye(&knock(&mut host, 10, SAM, "K7MP4XQR"), SAM),
        Some(ByeReason::BadCode)
    );
}

#[test]
fn revoking_the_code_turns_away_those_still_waiting_and_new_knocks() {
    let mut host = host_with_code();
    knock(&mut host, 10, SAM, "K7MP4XQR");
    let out = host.handle(20, HostInput::Code(None));
    assert_eq!(bye(&out, SAM), Some(ByeReason::BadCode));
    assert_eq!(knocks(&out), Some(vec![]));
    assert_eq!(
        bye(&knock(&mut host, 30, KIM, "K7MP4XQR"), KIM),
        Some(ByeReason::BadCode)
    );
}

#[test]
fn a_new_code_retires_the_old_one() {
    let mut host = host_with_code();
    host.handle(5, HostInput::Code(Some(code("BBBB-BBBB"))));
    assert_eq!(
        bye(&knock(&mut host, 10, SAM, "K7MP4XQR"), SAM),
        Some(ByeReason::BadCode)
    );
    assert_eq!(
        sent_to(&knock(&mut host, 10, KIM, "BBBBBBBB"), KIM),
        vec![Down::Knocked]
    );
}

#[test]
fn members_who_came_by_code_stay_when_it_is_revoked() {
    let mut host = host_with_code();
    knock(&mut host, 10, SAM, "K7MP4XQR");
    host.handle(20, HostInput::Admit { conn: SAM });
    let out = host.handle(30, HostInput::Code(None));
    assert_eq!(bye(&out, SAM), None);
    assert!(!out.contains(&HostOutput::Drop { conn: SAM }));
}

#[test]
fn an_unanswered_knock_gives_up_after_two_minutes() {
    let mut host = host_with_code();
    knock(&mut host, 0, SAM, "K7MP4XQR");
    assert_eq!(bye(&host.handle(119_000, HostInput::Tick), SAM), None);
    let out = host.handle(121_000, HostInput::Tick);
    assert_eq!(bye(&out, SAM), Some(ByeReason::Unanswered));
    assert_eq!(knocks(&out), Some(vec![]));
}

#[test]
fn only_a_few_knocks_wait_at_once() {
    let mut host = host_with_code();
    for n in 1..=4 {
        assert_eq!(
            sent_to(&knock(&mut host, 10, ConnId(n), "K7MP4XQR"), ConnId(n)),
            vec![Down::Knocked]
        );
    }
    assert_eq!(
        bye(&knock(&mut host, 10, ConnId(5), "K7MP4XQR"), ConnId(5)),
        Some(ByeReason::Full)
    );
}

#[test]
fn a_waiting_knock_hears_pongs_but_its_reports_and_requests_do_nothing() {
    let mut host = host_with_code();
    knock(&mut host, 10, SAM, "K7MP4XQR");
    let pong = host.handle(
        20,
        HostInput::Message {
            conn: SAM,
            msg: Up::Ping { id: 1, sent_ms: 5 },
        },
    );
    assert!(matches!(
        sent_to(&pong, SAM)[..],
        [Down::Pong { id: 1, .. }]
    ));
    let request = host.handle(
        30,
        HostInput::Message {
            conn: SAM,
            msg: Up::Request {
                action: Action::Pause,
            },
        },
    );
    assert!(sent_to(&request, SAM).is_empty());
    assert!(!request.iter().any(|o| matches!(o, HostOutput::Apply(_))));
}

#[test]
fn a_knock_that_hangs_up_leaves_the_list() {
    let mut host = host_with_code();
    knock(&mut host, 10, SAM, "K7MP4XQR");
    knock(&mut host, 11, KIM, "K7MP4XQR");
    let out = host.handle(20, HostInput::Disconnected { conn: SAM });
    assert_eq!(knocks(&out), Some(vec!["M2".into()]));
    assert!(
        !out.iter()
            .any(|o| matches!(o, HostOutput::Notice(n) if n.kind == NoticeKind::Left))
    );
}

#[test]
fn ending_the_party_tells_waiting_knocks_too() {
    let mut host = host_with_code();
    knock(&mut host, 10, SAM, "K7MP4XQR");
    assert_eq!(
        bye(&host.handle(20, HostInput::End), SAM),
        Some(ByeReason::HostLeft)
    );
}

#[test]
fn a_full_link_still_joins_without_asking() {
    let mut host = host_with_code();
    host.handle(
        10,
        HostInput::Connected {
            conn: SAM,
            remote: remote(SAM),
        },
    );
    let out = host.handle(
        10,
        HostInput::Message {
            conn: SAM,
            msg: Up::Hello {
                name: "Sam".into(),
                version: PROTOCOL_VERSION,
                secret: secret(),
            },
        },
    );
    assert!(matches!(sent_to(&out, SAM)[0], Down::Welcome { .. }));
    assert!(
        !sent_to(&out, SAM)
            .iter()
            .any(|msg| matches!(msg, Down::Pass { .. }))
    );
}

#[test]
fn a_member_hears_the_secret_only_once_let_in_by_code() {
    let mut member = MemberSession::with_code("Sam".into(), code("K7MP4XQR"));
    member.handle(0, MemberInput::Start);
    assert!(
        member
            .handle(5, MemberInput::Down(Down::Pass { secret: secret() }))
            .is_empty()
    );
    member.handle(10, MemberInput::Down(Down::Welcome { member_id: 1 }));
    let out = member.handle(11, MemberInput::Down(Down::Pass { secret: secret() }));
    assert_eq!(out, vec![MemberOutput::Pass(secret())]);

    let mut invited = MemberSession::new("Kim".into(), secret());
    invited.handle(0, MemberInput::Start);
    invited.handle(10, MemberInput::Down(Down::Welcome { member_id: 2 }));
    assert!(
        invited
            .handle(11, MemberInput::Down(Down::Pass { secret: secret() }))
            .is_empty()
    );
}

#[test]
fn a_member_with_a_code_knocks_and_says_when_it_waits() {
    let mut member = MemberSession::with_code("Sam".into(), code("K7MP4XQR"));
    let out = member.handle(0, MemberInput::Start);
    assert!(out.contains(&MemberOutput::Send(Up::Knock {
        name: "Sam".into(),
        version: PROTOCOL_VERSION,
        code: code("K7MP4XQR"),
    })));
    let out = member.handle(10, MemberInput::Down(Down::Knocked));
    assert_eq!(out, vec![MemberOutput::Knocked]);
    let out = member.handle(
        20,
        MemberInput::Down(Down::Bye {
            reason: ByeReason::Denied,
        }),
    );
    assert!(out.contains(&MemberOutput::Ended(ByeReason::Denied)));
}

#[test]
fn knock_and_knocked_round_trip_on_the_wire() {
    let up = Up::Knock {
        name: "Sam".into(),
        version: PROTOCOL_VERSION,
        code: code("K7MP4XQR"),
    };
    assert_eq!(decode_up(&encode(&up)), Ok(up));
    assert_eq!(encode(&Down::Knocked), r#"{"t":"knocked"}"#);
    assert_eq!(decode_down(r#"{"t":"knocked"}"#), Ok(Down::Knocked));
    assert!(decode_up(r#"{"t":"knock","name":"Sam","version":7,"code":"k7mp4xqr"}"#).is_err());
    assert!(decode_up(r#"{"t":"knock","name":"","version":7,"code":"K7MP4XQR"}"#).is_err());
}

#[test]
fn a_knock_never_looks_like_someone_else() {
    let mut host = host_with_code();
    // M1 knocks, then a second connection knocks claiming the same name.
    knock(&mut host, 10, SAM, "K7MP4XQR");
    host.handle(
        11,
        HostInput::Connected {
            conn: KIM,
            remote: remote(KIM),
        },
    );
    let out = host.handle(
        11,
        HostInput::Message {
            conn: KIM,
            msg: Up::Knock {
                name: "m1".into(),
                version: PROTOCOL_VERSION,
                code: code("K7MP4XQR"),
            },
        },
    );
    assert_eq!(knocks(&out), Some(vec!["M1".into(), "m1 (2)".into()]));
    // Nor like the host.
    host.handle(
        12,
        HostInput::Connected {
            conn: ConnId(3),
            remote: remote(ConnId(3)),
        },
    );
    let out = host.handle(
        12,
        HostInput::Message {
            conn: ConnId(3),
            msg: Up::Knock {
                name: "Alex".into(),
                version: PROTOCOL_VERSION,
                code: code("K7MP4XQR"),
            },
        },
    );
    assert_eq!(knocks(&out).unwrap()[2], "Alex (2)");
    // Let in, a knock keeps the name the host saw.
    let out = host.handle(20, HostInput::Admit { conn: SAM });
    assert!(
        out.iter()
            .any(|o| matches!(o, HostOutput::Notice(n) if n.by == "M1"))
    );
}
