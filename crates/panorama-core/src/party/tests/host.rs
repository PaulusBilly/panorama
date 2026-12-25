use super::*;
use crate::party::transport::PartySecret;

const SAM: ConnId = ConnId(1);
const KIM: ConnId = ConnId(2);
const LENGTH: f64 = 7_200.0;
/// How far ahead a start is stamped, written out so that changing it fails here.
const LEAD_MS: i64 = 200;
const LEAD: f64 = 0.2;

fn host() -> HostSession {
    HostSession::new("Alex".into(), secret(), HostSettings::default())
}

fn hello(host: &mut HostSession, now: i64, conn: ConnId, secret: &str) -> Vec<HostOutput> {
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
            msg: Up::Hello {
                name: format!("M{}", conn.0),
                version: PROTOCOL_VERSION,
                secret: PartySecret::from_hex(secret).unwrap(),
            },
        },
    )
}

fn join(host: &mut HostSession, now: i64, conn: ConnId, name: &str) -> Vec<HostOutput> {
    join_from(host, now, conn, name, remote(conn))
}

/// As `join`, from the endpoint given: the same one is the same person back.
fn join_from(
    host: &mut HostSession,
    now: i64,
    conn: ConnId,
    name: &str,
    remote: String,
) -> Vec<HostOutput> {
    host.handle(now, HostInput::Connected { conn, remote });
    host.handle(
        now,
        HostInput::Message {
            conn,
            msg: Up::Hello {
                name: name.into(),
                version: PROTOCOL_VERSION,
                secret: secret(),
            },
        },
    )
}

fn report(host: &mut HostSession, now: i64, conn: ConnId, state: MemberState) -> Vec<HostOutput> {
    report_with(host, now, conn, state, LENGTH, true)
}

fn report_with(
    host: &mut HostSession,
    now: i64,
    conn: ConnId,
    state: MemberState,
    duration: f64,
    release_matched: bool,
) -> Vec<HostOutput> {
    host.handle(
        now,
        HostInput::Message {
            conn,
            msg: Up::Report {
                aside: None,
                state,
                position: 0.0,
                duration: Some(duration),
                release_matched,
                problem: None,
            },
        },
    )
}

fn local(host: &mut HostSession, now: i64, state: MemberState) -> Vec<HostOutput> {
    host.handle(
        now,
        HostInput::LocalReport {
            state,
            position: 0.0,
            duration: Some(LENGTH),
        },
    )
}

fn request(host: &mut HostSession, now: i64, conn: ConnId, action: Action) -> Vec<HostOutput> {
    host.handle(
        now,
        HostInput::Message {
            conn,
            msg: Up::Request { action },
        },
    )
}

fn tick(host: &mut HostSession, now: i64) -> Vec<HostOutput> {
    host.handle(now, HostInput::Tick)
}

fn sent_to(out: &[HostOutput], to: ConnId) -> Vec<Down> {
    out.iter()
        .filter_map(|output| match output {
            HostOutput::Send { conn, msg } if *conn == to => Some(msg.clone()),
            _ => None,
        })
        .collect()
}

/// The `state` messages sent to `to`, as `(revision, playback, anyone_controls)`.
fn states(out: &[HostOutput], to: ConnId) -> Vec<(u64, PlaybackState, bool)> {
    sent_to(out, to)
        .into_iter()
        .filter_map(|msg| match msg {
            Down::State {
                revision,
                playback,
                anyone_controls,
                ..
            } => Some((revision, playback, anyone_controls)),
            _ => None,
        })
        .collect()
}

fn playing(out: &[HostOutput], to: ConnId) -> Option<bool> {
    states(out, to)
        .last()
        .map(|(_, playback, _)| playback.playing)
}

fn notices(out: &[HostOutput]) -> Vec<Notice> {
    out.iter()
        .filter_map(|output| match output {
            HostOutput::Notice(notice) => Some(notice.clone()),
            _ => None,
        })
        .collect()
}

fn roster(out: &[HostOutput]) -> Option<Vec<MemberView>> {
    out.iter().rev().find_map(|output| match output {
        HostOutput::Roster(members) => Some(members.clone()),
        _ => None,
    })
}

fn dropped(out: &[HostOutput], conn: ConnId) -> bool {
    out.contains(&HostOutput::Drop { conn })
}

/// Sets the media and leaves the lobby, if the party is still in it.
fn set_media(host: &mut HostSession, now: i64, at: f64) -> Vec<HostOutput> {
    let mut out = host.handle(
        now,
        HostInput::SetMedia {
            link: None,
            media: media(),
            at,
        },
    );
    out.extend(host.handle(now, HostInput::Start));
    out
}

/// Alex hosts, Sam has joined, and the film plays from 100 s since host time 0.
fn party() -> HostSession {
    let mut host = host();
    join(&mut host, 0, SAM, "Sam");
    set_media(&mut host, 0, 100.0);
    local(&mut host, 0, MemberState::Ready);
    let out = report(&mut host, 0, SAM, MemberState::Ready);
    assert_eq!(playing(&out, SAM), Some(true));
    host
}

/// `party()` with Sam's buffering holding it since 2_500.
fn held_by_sam() -> HostSession {
    let mut host = party();
    report(&mut host, 500, SAM, MemberState::Buffering);
    let out = tick(&mut host, 2_500);
    assert_eq!(playing(&out, SAM), Some(false));
    host
}

#[test]
fn right_secret_is_welcomed() {
    let mut host = host();
    let out = hello(&mut host, 0, SAM, SECRET);
    assert_eq!(sent_to(&out, SAM)[0], Down::Welcome { member_id: 1 });
    assert!(!dropped(&out, SAM));
}

#[test]
fn wrong_secret_gets_bye_and_drop() {
    let mut host = host();
    let out = hello(&mut host, 0, SAM, "ffffffffffffffffffffffffffffffff");
    assert_eq!(
        sent_to(&out, SAM),
        vec![Down::Bye {
            reason: ByeReason::BadSecret
        }]
    );
    assert!(dropped(&out, SAM));
}

#[test]
fn version_mismatch_gets_bye() {
    let mut host = host();
    host.handle(
        0,
        HostInput::Connected {
            conn: SAM,
            remote: remote(SAM),
        },
    );
    let out = host.handle(
        0,
        HostInput::Message {
            conn: SAM,
            msg: Up::Hello {
                name: "Sam".into(),
                version: MIN_PROTOCOL_VERSION - 1,
                secret: secret(),
            },
        },
    );
    assert_eq!(
        sent_to(&out, SAM),
        vec![Down::Bye {
            reason: ByeReason::VersionMismatch
        }]
    );
    assert!(dropped(&out, SAM));
}

#[test]
fn ninth_member_gets_bye_full() {
    let mut host = host();
    for id in 1..MAX_MEMBERS as u32 {
        let out = hello(&mut host, 0, ConnId(id), SECRET);
        assert!(!dropped(&out, ConnId(id)), "member {id} fits");
    }
    let last = ConnId(MAX_MEMBERS as u32);
    let out = hello(&mut host, 0, last, SECRET);
    assert_eq!(
        sent_to(&out, last),
        vec![Down::Bye {
            reason: ByeReason::Full
        }]
    );
    assert!(dropped(&out, last));
}

#[test]
fn first_message_must_be_hello() {
    let mut host = host();
    host.handle(
        0,
        HostInput::Connected {
            conn: SAM,
            remote: remote(SAM),
        },
    );
    let out = host.handle(
        0,
        HostInput::Message {
            conn: SAM,
            msg: Up::Ping { id: 0, sent_ms: 0 },
        },
    );
    assert!(dropped(&out, SAM));
    assert!(sent_to(&out, SAM).is_empty());
}

#[test]
fn silent_connection_is_dropped_after_10s() {
    let mut host = host();
    host.handle(
        0,
        HostInput::Connected {
            conn: SAM,
            remote: remote(SAM),
        },
    );
    assert!(!dropped(&tick(&mut host, 10_000), SAM));
    assert!(dropped(&tick(&mut host, 10_001), SAM));
}

#[test]
fn pong_echoes_sent_ms_with_host_time() {
    let mut host = host();
    join(&mut host, 0, SAM, "Sam");
    let out = host.handle(
        5_000,
        HostInput::Message {
            conn: SAM,
            msg: Up::Ping {
                id: 9,
                sent_ms: 123,
            },
        },
    );
    assert_eq!(
        sent_to(&out, SAM),
        vec![Down::Pong {
            id: 9,
            sent_ms: 123,
            host_ms: 5_000
        }]
    );
}

#[test]
fn joining_mid_film_gets_load_and_state() {
    let mut host = party();
    let out = join(&mut host, 3_000, KIM, "Kim");
    let sent = sent_to(&out, KIM);
    assert_eq!(sent[0], Down::Welcome { member_id: 2 });
    assert!(matches!(&sent[1], Down::Load { media: m, .. } if *m == media()));
    assert!(matches!(sent[2], Down::State { playback, .. } if playback.playing));
    assert_eq!(notices(&out)[0].kind, NoticeKind::Joined);
    assert_eq!(roster(&out).map(|r| r.len()), Some(3));
}

#[test]
fn load_reaches_every_member_and_opens_paused_at_the_start() {
    let mut host = host();
    join(&mut host, 0, SAM, "Sam");
    let out = set_media(&mut host, 1_000, 42.0);
    assert!(matches!(&sent_to(&out, SAM)[0], Down::Load { .. }));
    let expected = PlaybackState {
        playing: false,
        anchor_position: 42.0,
        anchor_host_ms: 1_000,
    };
    assert_eq!(states(&out, SAM)[0].1, expected);
    assert!(out.contains(&HostOutput::Apply(expected)));
}

#[test]
fn play_waits_for_all_ready() {
    let mut host = host();
    join(&mut host, 0, SAM, "Sam");
    set_media(&mut host, 0, 0.0);
    local(&mut host, 100, MemberState::Ready);
    let out = host.handle(200, HostInput::Local(Action::Play));
    assert_ne!(playing(&out, SAM), Some(true));
    let out = report(&mut host, 300, SAM, MemberState::Ready);
    assert_eq!(playing(&out, SAM), Some(true));
}

#[test]
fn play_starts_after_20s_even_if_not_ready() {
    let mut host = host();
    join(&mut host, 0, SAM, "Sam");
    set_media(&mut host, 0, 0.0);
    local(&mut host, 0, MemberState::Ready);
    assert_ne!(playing(&tick(&mut host, 20_000), SAM), Some(true));
    let out = tick(&mut host, 20_001);
    assert_eq!(playing(&out, SAM), Some(true));
    let sam = roster(&out).unwrap().into_iter().find(|m| m.name == "Sam");
    assert!(sam.unwrap().late);
}

#[test]
fn failed_member_does_not_block_start() {
    let mut host = host();
    join(&mut host, 0, SAM, "Sam");
    set_media(&mut host, 0, 0.0);
    report(&mut host, 0, SAM, MemberState::Failed);
    let out = local(&mut host, 100, MemberState::Ready);
    assert_eq!(playing(&out, SAM), Some(true));
}

#[test]
fn buffering_over_1500ms_pauses_party() {
    let mut host = party();
    report(&mut host, 500, SAM, MemberState::Buffering);
    assert_ne!(playing(&tick(&mut host, 2_000), SAM), Some(false));
    let out = tick(&mut host, 2_500);
    let (_, playback, _) = states(&out, SAM)[0];
    assert!(!playback.playing);
    assert_eq!(playback.anchor_position, 102.5 - LEAD);
    assert_eq!(
        notices(&out),
        vec![Notice {
            kind: NoticeKind::WaitingFor,
            by: "Sam".into(),
            at: Some(102.5 - LEAD)
        }]
    );
}

#[test]
fn a_wait_pauses_where_the_buffering_player_stopped() {
    let mut host = party();
    host.handle(
        500,
        HostInput::Message {
            conn: SAM,
            msg: Up::Report {
                aside: None,
                state: MemberState::Buffering,
                position: 100.4,
                duration: Some(LENGTH),
                release_matched: true,
                problem: None,
            },
        },
    );
    let out = tick(&mut host, 2_500);
    let (_, playback, _) = states(&out, SAM)[0];
    assert!(!playback.playing);
    assert_eq!(playback.anchor_position, 100.4);
}

#[test]
fn resumes_when_all_playing() {
    let mut host = held_by_sam();
    let out = report(&mut host, 4_000, SAM, MemberState::Paused);
    let (_, playback, _) = states(&out, SAM)[0];
    assert!(playback.playing);
    assert_eq!(playback.anchor_host_ms, 4_000 + LEAD_MS);
}

#[test]
fn failed_member_does_not_block_buffer_wait() {
    let mut host = party();
    join(&mut host, 0, KIM, "Kim");
    report(&mut host, 0, KIM, MemberState::Failed);
    report(&mut host, 500, SAM, MemberState::Buffering);
    tick(&mut host, 2_001);
    let out = report(&mut host, 3_000, SAM, MemberState::Playing);
    assert_eq!(playing(&out, SAM), Some(true));
}

#[test]
fn a_member_loading_aside_holds_nobody_and_is_shown_so() {
    let mut host = party();
    let aside = |host: &mut HostSession, now| {
        host.handle(
            now,
            HostInput::Message {
                conn: SAM,
                msg: Up::Report {
                    state: MemberState::Buffering,
                    position: 0.0,
                    duration: Some(LENGTH),
                    release_matched: true,
                    problem: None,
                    aside: Some(Aside::Background),
                },
            },
        )
    };
    let mut out = aside(&mut host, 500);
    let later = tick(&mut host, 2_001);
    assert_ne!(playing(&later, SAM), Some(false), "the party plays on");
    out.extend(later);
    let shown = out.iter().rev().find_map(|output| match output {
        HostOutput::Roster(members) => members.iter().find(|m| m.name == "Sam").cloned(),
        _ => None,
    });
    assert_eq!(shown.and_then(|sam| sam.aside), Some(Aside::Background));
}

#[test]
fn buffer_wait_gives_up_after_30s() {
    let mut host = held_by_sam();
    assert_ne!(playing(&tick(&mut host, 32_500), SAM), Some(true));
    assert_eq!(playing(&tick(&mut host, 32_501), SAM), Some(true));
    assert_ne!(
        playing(&tick(&mut host, 40_000), SAM),
        Some(false),
        "a member who outlasted the limit no longer holds the party"
    );
}

#[test]
fn member_holds_party_at_most_three_times_per_media() {
    let mut host = party();
    let mut now = 0;
    for wait in 1..=4 {
        report(&mut host, now, SAM, MemberState::Buffering);
        let held = playing(&tick(&mut host, now + 1_501), SAM) == Some(false);
        assert_eq!(held, wait <= 3, "wait {wait}");
        report(&mut host, now + 2_000, SAM, MemberState::Playing);
        now += 10_000;
    }
}

#[test]
fn load_resets_wait_counts() {
    let mut host = party();
    let mut now = 0;
    for _ in 0..3 {
        report(&mut host, now, SAM, MemberState::Buffering);
        tick(&mut host, now + 1_501);
        report(&mut host, now + 2_000, SAM, MemberState::Playing);
        now += 10_000;
    }
    set_media(&mut host, now, 0.0);
    local(&mut host, now, MemberState::Ready);
    report(&mut host, now + 1_000, SAM, MemberState::Ready);
    report(&mut host, now + 1_100, SAM, MemberState::Buffering);
    assert_eq!(playing(&tick(&mut host, now + 2_601), SAM), Some(false));
}

#[test]
fn wait_for_everyone_off_never_holds() {
    let mut host = party();
    host.handle(
        0,
        HostInput::Settings(HostSettings {
            wait_for_everyone: false,
            anyone_controls: false,
            ..HostSettings::default()
        }),
    );
    report(&mut host, 500, SAM, MemberState::Buffering);
    assert_ne!(playing(&tick(&mut host, 2_001), SAM), Some(false));
}

#[test]
fn duration_mismatch_over_2s_sends_notice() {
    let mut host = party();
    let out = report_with(
        &mut host,
        1_000,
        SAM,
        MemberState::Playing,
        LENGTH + 2.0,
        true,
    );
    assert!(notices(&out).is_empty());
    let out = report_with(
        &mut host,
        2_000,
        SAM,
        MemberState::Playing,
        LENGTH + 2.5,
        true,
    );
    let notice = &notices(&out)[0];
    assert_eq!(
        (notice.kind, notice.by.as_str()),
        (NoticeKind::DifferentLength, "Sam")
    );
    assert!(sent_to(&out, SAM).contains(&Down::Notice(notice.clone())));
    let out = report_with(
        &mut host,
        3_000,
        SAM,
        MemberState::Playing,
        LENGTH + 3.0,
        true,
    );
    assert!(notices(&out).is_empty(), "told once per media");
}

#[test]
fn different_release_sends_notice_and_shows_in_roster() {
    let mut host = party();
    let out = report_with(&mut host, 1_000, SAM, MemberState::Playing, LENGTH, false);
    assert_eq!(notices(&out)[0].kind, NoticeKind::DifferentRelease);
    let sam = roster(&out).unwrap().into_iter().find(|m| m.name == "Sam");
    assert!(!sam.unwrap().release_matched);
}

#[test]
fn member_request_ignored_when_host_only() {
    let mut host = party();
    tick(&mut host, 500);
    let out = request(&mut host, 1_000, SAM, Action::Pause);
    assert!(states(&out, SAM).is_empty());
    assert_eq!(
        sent_to(&out, SAM),
        vec![Down::Notice(Notice {
            kind: NoticeKind::Denied,
            by: "Alex".into(),
            at: None
        })]
    );
}

#[test]
fn member_request_applied_when_anyone_controls() {
    let mut host = party();
    let out = host.handle(
        0,
        HostInput::Settings(HostSettings {
            wait_for_everyone: true,
            anyone_controls: true,
            ..HostSettings::default()
        }),
    );
    let (revision, ..) = states(&out, SAM)[0];
    let out = request(&mut host, 4_000, SAM, Action::Seek { to: 600.0 });
    let (next, playback, _) = states(&out, SAM)[0];
    assert_eq!(next, revision + 1);
    assert_eq!(playback.anchor_position, 600.0);
    assert_eq!(playback.anchor_host_ms, 4_000);
    assert_eq!(
        notices(&out),
        vec![Notice {
            kind: NoticeKind::Seeked,
            by: "Sam".into(),
            at: Some(600.0)
        }]
    );
}

#[test]
fn members_see_anyone_controls() {
    let mut host = party();
    let out = host.handle(
        0,
        HostInput::Settings(HostSettings {
            wait_for_everyone: true,
            anyone_controls: true,
            ..HostSettings::default()
        }),
    );
    assert!(states(&out, SAM)[0].2);
    assert!(!out.iter().any(|o| matches!(o, HostOutput::Apply(_))));
}

#[test]
fn state_refresh_every_5s() {
    let mut host = party();
    assert!(states(&tick(&mut host, 4_999), SAM).is_empty());
    let refresh = states(&tick(&mut host, 5_000), SAM);
    assert_eq!(refresh.len(), 1);
    assert!(states(&tick(&mut host, 9_999), SAM).is_empty());
    assert_eq!(states(&tick(&mut host, 10_000), SAM), refresh);
}

#[test]
fn pause_anchor_freezes_expected_position() {
    let mut host = party();
    let out = host.handle(5_000, HostInput::Local(Action::Pause));
    let (_, playback, _) = states(&out, SAM)[0];
    assert!(!playback.playing);
    assert_eq!(playback.anchor_position, 105.0 - LEAD);
    assert_eq!(playback.expected_at(60_000), 105.0 - LEAD);
    assert!(out.contains(&HostOutput::Apply(playback)));
    assert_eq!(notices(&out)[0].at, Some(105.0 - LEAD));
}

#[test]
fn last_request_wins() {
    let mut host = party();
    host.handle(1_000, HostInput::Local(Action::Pause));
    host.handle(1_050, HostInput::Local(Action::Play));
    let out = host.handle(1_100, HostInput::Local(Action::Seek { to: 30.0 }));
    let (_, playback, _) = states(&out, SAM)[0];
    assert_eq!(playback.anchor_position, 30.0);
    local_paused_at(&mut host, 1_200, 30.0);
    let out = report_at(&mut host, 1_300, SAM, MemberState::Paused, 30.0);
    assert_eq!(playing(&out, SAM), Some(true));
}

#[test]
fn a_seek_holds_everyone_at_the_new_spot_until_they_are_ready_there() {
    let mut host = party();
    let out = host.handle(10_000, HostInput::Local(Action::Seek { to: 500.0 }));
    let (_, playback, _) = states(&out, SAM)[0];
    assert!(!playback.playing);
    assert_eq!(playback.anchor_position, 500.0);
    // Reports sent before the seek reached them, and players still fetching the new spot.
    report(&mut host, 10_050, SAM, MemberState::Playing);
    local(&mut host, 10_100, MemberState::Buffering);
    assert_ne!(playing(&tick(&mut host, 13_000), SAM), Some(true));
    local_paused_at(&mut host, 13_500, 500.0);
    assert_ne!(playing(&tick(&mut host, 13_600), SAM), Some(true));
    let out = report_at(&mut host, 14_000, SAM, MemberState::Paused, 500.0);
    let (_, playback, _) = states(&out, SAM)[0];
    assert!(playback.playing);
    assert_eq!(playback.anchor_position, 500.0);
    assert_eq!(playback.anchor_host_ms, 14_000 + LEAD_MS);
}

#[test]
fn a_friend_who_stepped_away_holds_nothing_up() {
    let mut host = party();
    report(&mut host, 9_000, SAM, MemberState::Away);
    host.handle(10_000, HostInput::Local(Action::Seek { to: 500.0 }));
    let out = local_paused_at(&mut host, 10_500, 500.0);
    let out = [out, tick(&mut host, 10_600)].concat();
    assert_eq!(playing(&out, SAM), Some(true));
    let sam = roster(&out).unwrap().into_iter().find(|m| m.name == "Sam");
    assert_eq!(sam.unwrap().state, MemberState::Away);
}

#[test]
fn a_seek_without_waiting_for_everyone_keeps_playing() {
    let mut host = party();
    host.handle(
        0,
        HostInput::Settings(HostSettings {
            wait_for_everyone: false,
            anyone_controls: false,
            ..HostSettings::default()
        }),
    );
    let out = host.handle(10_000, HostInput::Local(Action::Seek { to: 500.0 }));
    assert_eq!(playing(&out, SAM), Some(true));
}

#[test]
fn leaving_member_is_announced() {
    let mut host = party();
    let out = host.handle(1_000, HostInput::Disconnected { conn: SAM });
    assert_eq!(notices(&out)[0].kind, NoticeKind::Left);
    assert_eq!(roster(&out).map(|r| r.len()), Some(1));
}

#[test]
fn end_says_host_left_and_drops_everyone() {
    let mut host = party();
    let out = host.handle(1_000, HostInput::End);
    assert_eq!(
        sent_to(&out, SAM),
        vec![Down::Bye {
            reason: ByeReason::HostLeft
        }]
    );
    assert!(dropped(&out, SAM));
    assert!(tick(&mut host, 2_000).is_empty());
}

fn local_at(host: &mut HostSession, now: i64, position: f64) -> Vec<HostOutput> {
    host.handle(
        now,
        HostInput::LocalReport {
            state: MemberState::Playing,
            position,
            duration: Some(LENGTH),
        },
    )
}

#[test]
fn a_host_behind_its_own_timeline_moves_the_timeline_to_it() {
    let mut host = party();
    // Playing from 100 s at t=0, so 110 s is expected at t=10_000; the host's player is at 109.
    let out = local_at(&mut host, 10_000, 109.0);
    let (_, playback, _) = states(&out, SAM)[0];
    assert!(playback.playing);
    assert_eq!(playback.anchor_position, 109.0);
    assert_eq!(playback.anchor_host_ms, 10_000);
}

#[test]
fn a_small_host_lag_leaves_the_timeline_alone() {
    let mut host = party();
    let out = local_at(&mut host, 10_000, 109.8);
    assert!(
        states(&out, SAM)
            .iter()
            .all(|(_, playback, _)| playback.anchor_position == 100.0)
    );
}

#[test]
fn a_report_from_before_a_seek_does_not_undo_it() {
    let mut host = party();
    host.handle(10_000, HostInput::Local(Action::Seek { to: 500.0 }));
    // The player has not caught up with the seek yet.
    let out = local_at(&mut host, 10_500, 110.4);
    assert!(
        states(&out, SAM)
            .iter()
            .all(|(_, playback, _)| playback.anchor_position == 500.0)
    );
}

fn every_state_decodes(out: &[HostOutput]) {
    for (_, playback, anyone_controls) in states(out, SAM) {
        let line = encode(&Down::State {
            revision: 1,
            playback,
            anyone_controls,
            gate: Gate::Ready,
            tracks: None,
        });
        assert!(decode_down(&line).is_ok(), "members refuse {playback:?}");
    }
}

#[test]
fn the_timeline_stops_at_the_end_of_the_media() {
    let mut host = party();
    local_at(&mut host, 1_000, 101.0);
    let out = host.handle(20_000_000, HostInput::Local(Action::Pause));
    assert_eq!(states(&out, SAM)[0].1.anchor_position, LENGTH);
}

#[test]
fn a_member_named_like_the_host_gets_a_suffix() {
    let mut host = host();
    let out = join(&mut host, 0, SAM, "ALEX");
    assert_eq!(sent_to(&out, SAM)[0], Down::Welcome { member_id: 1 });
    let names = roster(&out)
        .unwrap()
        .into_iter()
        .map(|member| member.name)
        .collect::<Vec<_>>();
    assert_eq!(names, ["Alex", "ALEX (2)"]);
    assert_eq!(notices(&out)[0].by, "ALEX (2)");
    let out = join(&mut host, 300, KIM, "alex");
    assert_eq!(roster(&out).unwrap()[2].name, "alex (3)");

    let long = "x".repeat(32);
    let mut host = HostSession::new(long.clone(), secret(), HostSettings::default());
    let out = join(&mut host, 0, SAM, &long);
    let sam = &roster(&out).unwrap()[1].name;
    assert_eq!(*sam, format!("{} (2)", "x".repeat(28)));
    assert!(
        decode_down(&encode(&Down::Roster {
            members: roster(&out).unwrap()
        }))
        .is_ok()
    );
}

#[test]
fn a_flapping_member_moves_the_roster_at_most_once_a_tick() {
    let mut host = party();
    let mut rosters = 0;
    for step in 0..20 {
        let state = if step % 2 == 0 {
            MemberState::Buffering
        } else {
            MemberState::Playing
        };
        let out = report(&mut host, 1_000 + step * 10, SAM, state);
        rosters += sent_to(&out, SAM)
            .iter()
            .filter(|msg| matches!(msg, Down::Roster { .. }))
            .count();
    }
    assert!(rosters <= 1, "{rosters} rosters in 200 ms");
    let out = tick(&mut host, 1_260);
    let sam = roster(&out).unwrap().into_iter().find(|m| m.name == "Sam");
    assert_eq!(sam.unwrap().state, MemberState::Playing);
    assert!(roster(&tick(&mut host, 1_520)).is_none());
}

/// Alex hosts with Sam joined, and the film is set while the party is still in the lobby.
fn lobby() -> (HostSession, Vec<HostOutput>) {
    let mut host = host();
    join(&mut host, 0, SAM, "Sam");
    let out = host.handle(
        1_000,
        HostInput::SetMedia {
            link: None,
            media: media(),
            at: 42.0,
        },
    );
    (host, out)
}

fn gate(out: &[HostOutput], to: ConnId) -> Option<Gate> {
    sent_to(out, to)
        .into_iter()
        .rev()
        .find_map(|msg| match msg {
            Down::State { gate, .. } => Some(gate),
            _ => None,
        })
}

fn tracks(out: &[HostOutput], to: ConnId) -> Option<Option<TrackChoice>> {
    sent_to(out, to)
        .into_iter()
        .rev()
        .find_map(|msg| match msg {
            Down::State { tracks, .. } => Some(tracks),
            _ => None,
        })
}

#[test]
fn a_new_party_waits_in_the_lobby_until_start() {
    let (mut host, _) = lobby();
    local(&mut host, 1_500, MemberState::Ready);
    report(&mut host, 1_500, SAM, MemberState::Ready);
    host.handle(2_000, HostInput::Local(Action::Play));
    let out = tick(&mut host, 60_000);
    assert_eq!(playing(&out, SAM), Some(false));
    let out = host.handle(60_000, HostInput::Start);
    assert_eq!(playing(&out, SAM), Some(true));
}

#[test]
fn start_anyway_waits_only_for_the_host() {
    let (mut host, _) = lobby();
    local(&mut host, 1_500, MemberState::Loading);
    let out = host.handle(2_000, HostInput::StartAnyway);
    assert_eq!(playing(&out, SAM), Some(false));
    let out = local(&mut host, 2_100, MemberState::Ready);
    assert_eq!(playing(&out, SAM), Some(true));
    assert!(roster(&out).unwrap()[1].late);
}

#[test]
fn start_leaves_the_lobby_and_waits_for_members_still_loading() {
    let (mut host, out) = lobby();
    assert_eq!(gate(&out, SAM), Some(Gate::Lobby));
    local(&mut host, 1_500, MemberState::Ready);
    let out = host.handle(2_000, HostInput::Start);
    assert_eq!(gate(&out, SAM), Some(Gate::Ready));
    assert_eq!(playing(&out, SAM), Some(false));
    let out = report(&mut host, 3_000, SAM, MemberState::Ready);
    assert_eq!(playing(&out, SAM), Some(true));
}

#[test]
fn set_media_in_the_lobby_does_not_start_playback() {
    let (mut host, out) = lobby();
    assert!(matches!(&sent_to(&out, SAM)[0], Down::Load { media: m, .. } if *m == media()));
    let paused = PlaybackState {
        playing: false,
        anchor_position: 42.0,
        anchor_host_ms: 1_000,
    };
    assert_eq!(states(&out, SAM)[0].1, paused);
    let out = report(&mut host, 1_500, SAM, MemberState::Ready);
    assert_eq!(roster(&out).unwrap()[1].state, MemberState::Ready);
    host.handle(2_000, HostInput::Local(Action::Pause));
    let out = host.handle(
        3_000,
        HostInput::SetMedia {
            link: None,
            media: media(),
            at: 0.0,
        },
    );
    assert_eq!(playing(&out, SAM), Some(false));
    let out = tick(&mut host, 40_000);
    assert_eq!(playing(&out, SAM), Some(false));
    assert!(
        !out.iter()
            .any(|o| matches!(o, HostOutput::Apply(p) if p.playing))
    );
}

#[test]
fn state_names_the_member_the_party_waits_for() {
    let mut host = party();
    report(&mut host, 500, SAM, MemberState::Buffering);
    let out = tick(&mut host, 2_500);
    assert_eq!(gate(&out, SAM), Some(Gate::Waiting(1)));
    let out = report(&mut host, 3_000, SAM, MemberState::Playing);
    assert_eq!(gate(&out, SAM), Some(Gate::Ready));
}

#[test]
fn a_version_1_member_gets_version_mismatch() {
    let mut host = host();
    host.handle(
        0,
        HostInput::Connected {
            conn: SAM,
            remote: remote(SAM),
        },
    );
    let hello =
        r#"{"t":"hello","name":"Sam","version":1,"secret":"0123456789abcdef0123456789abcdef"}"#;
    let out = host.handle(
        0,
        HostInput::Message {
            conn: SAM,
            msg: decode_up(hello).unwrap(),
        },
    );
    assert_eq!(
        sent_to(&out, SAM),
        vec![Down::Bye {
            reason: ByeReason::VersionMismatch
        }]
    );
    assert!(dropped(&out, SAM));
}

#[test]
fn the_hosts_tracks_reach_members() {
    let mut host = party();
    let out = host.handle(1_000, HostInput::Tracks(english_subtitles()));
    assert_eq!(tracks(&out, SAM), Some(Some(english_subtitles())));
    let mut long = english_subtitles();
    long.subtitle.as_mut().unwrap().title = Some(format!("Eng\u{200B}lish{}", "t".repeat(300)));
    let out = host.handle(2_000, HostInput::Tracks(long));
    let sent = tracks(&out, SAM)
        .flatten()
        .and_then(|tracks| tracks.subtitle);
    let title = sent.and_then(|key| key.title).unwrap();
    assert_eq!(title.chars().count(), 200);
    assert!(title.starts_with("Englishttt"), "{title}");
    every_state_decodes(&out);
}

#[test]
fn new_media_forgets_the_hosts_tracks() {
    let mut host = party();
    host.handle(1_000, HostInput::Tracks(english_subtitles()));
    let out = set_media(&mut host, 2_000, 0.0);
    assert_eq!(tracks(&out, SAM), Some(None));
}

#[test]
fn the_lobby_holds_on_pause_and_moves_on_seek() {
    let (mut host, _) = lobby();
    let out = host.handle(2_000, HostInput::Local(Action::Pause));
    assert!(sent_to(&out, SAM).is_empty());
    let out = host.handle(3_000, HostInput::Local(Action::Seek { to: 500.0 }));
    let (_, playback, _) = *states(&out, SAM).last().unwrap();
    assert_eq!(playback.anchor_position, 500.0);
    assert!(!playback.playing);
    assert_eq!(gate(&out, SAM), Some(Gate::Lobby));
}

#[test]
fn a_members_play_in_the_lobby_is_denied() {
    let (mut host, _) = lobby();
    host.handle(
        1_500,
        HostInput::Settings(HostSettings {
            anyone_controls: true,
            ..HostSettings::default()
        }),
    );
    let out = request(&mut host, 2_000, SAM, Action::Play);
    assert!(sent_to(&out, SAM).iter().any(
        |msg| matches!(msg, Down::Notice(Notice { kind, .. }) if *kind == NoticeKind::Denied)
    ));
    assert_eq!(playing(&out, SAM), None);
}

#[test]
fn a_member_joining_the_lobby_gets_the_media_and_the_lobby() {
    let (mut host, _) = lobby();
    let out = join(&mut host, 2_000, KIM, "Kim");
    let sent = sent_to(&out, KIM);
    assert!(matches!(&sent[1], Down::Load { media: m, .. } if *m == media()));
    assert!(matches!(
        sent[2],
        Down::State { gate: Gate::Lobby, playback, .. } if !playback.playing
    ));
}

#[test]
fn start_before_media_does_nothing() {
    let mut host = host();
    join(&mut host, 0, SAM, "Sam");
    local(&mut host, 0, MemberState::Ready);
    host.handle(500, HostInput::Start);
    let out = host.handle(
        1_000,
        HostInput::SetMedia {
            link: None,
            media: media(),
            at: 0.0,
        },
    );
    assert_eq!(gate(&out, SAM), Some(Gate::Lobby));
    report(&mut host, 1_500, SAM, MemberState::Ready);
    let out = tick(&mut host, 30_000);
    assert_eq!(playing(&out, SAM), Some(false));
}

fn stops(out: &[HostOutput], to: ConnId) -> usize {
    sent_to(out, to)
        .iter()
        .filter(|msg| matches!(msg, Down::Stop { .. }))
        .count()
}

#[test]
fn the_host_leaving_the_film_sends_everyone_back_to_the_lobby() {
    let mut host = party();
    let out = host.handle(5_000, HostInput::Stop);
    assert_eq!(stops(&out, SAM), 1);
    assert_eq!(host.gate(), Gate::Lobby);
    assert!(states(&tick(&mut host, 20_000), SAM).is_empty());

    let out = host.handle(
        21_000,
        HostInput::SetMedia {
            link: None,
            media: media(),
            at: 0.0,
        },
    );
    assert!(
        sent_to(&out, SAM)
            .iter()
            .any(|msg| matches!(msg, Down::Load { .. }))
    );
    assert_eq!(gate(&out, SAM), Some(Gate::Lobby));
}

#[test]
fn stopping_twice_tells_the_party_once() {
    let mut host = party();
    host.handle(5_000, HostInput::Stop);
    assert_eq!(stops(&host.handle(6_000, HostInput::Stop), SAM), 0);
}

#[test]
fn a_friend_joining_after_the_stop_waits_in_the_lobby_with_nothing_to_load() {
    let mut host = party();
    host.handle(5_000, HostInput::Stop);
    let out = join(&mut host, 6_000, KIM, "Kim");
    let sent = sent_to(&out, KIM);
    assert_eq!(stops(&out, KIM), 1);
    assert!(sent.iter().any(|msg| matches!(msg, Down::Welcome { .. })));
    assert!(
        !sent
            .iter()
            .any(|msg| matches!(msg, Down::Load { .. } | Down::State { .. }))
    );
}

#[test]
fn ending_after_a_stop_still_says_goodbye() {
    let mut host = party();
    host.handle(5_000, HostInput::Stop);
    let out = host.handle(6_000, HostInput::End);
    assert!(sent_to(&out, SAM).contains(&Down::Bye {
        reason: ByeReason::HostLeft
    }));
}

fn waits(out: &[HostOutput]) -> usize {
    notices(out)
        .iter()
        .filter(|notice| notice.kind == NoticeKind::WaitingFor)
        .count()
}

/// `party()` once the host switched audio at 1_000 and both players stalled on the reload.
fn switched_audio() -> HostSession {
    let mut host = party();
    let mut french_audio = english_subtitles();
    french_audio.audio = Some(TrackKey {
        language: Some("fr".into()),
        title: None,
        codec: Some("aac".into()),
        external: false,
        source: None,
    });
    host.handle(500, HostInput::Tracks(english_subtitles()));
    host.handle(1_000, HostInput::Tracks(french_audio));
    local(&mut host, 1_100, MemberState::Buffering);
    report(&mut host, 1_300, SAM, MemberState::Buffering);
    host
}

fn loads(out: &[HostOutput], to: ConnId) -> usize {
    sent_to(out, to)
        .iter()
        .filter(|msg| matches!(msg, Down::Load { .. }))
        .count()
}

#[test]
fn a_source_picked_mid_film_reloads_everyone_where_the_host_is() {
    let mut host = party();
    let out = host.handle(
        30_000,
        HostInput::SetMedia {
            link: None,
            media: media(),
            at: 130.0,
        },
    );
    assert_eq!(loads(&out, SAM), 1);
    assert_eq!(playing(&out, SAM), Some(false));
    local(&mut host, 32_000, MemberState::Ready);
    let out = report(&mut host, 33_000, SAM, MemberState::Ready);
    assert_eq!(playing(&out, SAM), Some(true));
    let (_, playback, _) = *states(&out, SAM).last().unwrap();
    assert_eq!(playback.anchor_position, 130.0);
}

#[test]
fn a_source_picked_while_paused_stays_paused() {
    let mut host = party();
    host.handle(10_000, HostInput::Local(Action::Pause));
    host.handle(
        30_000,
        HostInput::SetMedia {
            link: None,
            media: media(),
            at: 110.0,
        },
    );
    local(&mut host, 32_000, MemberState::Ready);
    report(&mut host, 33_000, SAM, MemberState::Ready);
    let out = tick(&mut host, 60_000);
    assert_ne!(playing(&out, SAM), Some(true));
    assert_eq!(host.gate(), Gate::Ready);
}

#[test]
fn resuming_before_everyone_loaded_the_new_source_waits_for_them() {
    let mut host = party();
    host.handle(10_000, HostInput::Local(Action::Pause));
    host.handle(
        30_000,
        HostInput::SetMedia {
            link: None,
            media: media(),
            at: 110.0,
        },
    );
    local(&mut host, 31_000, MemberState::Ready);
    let out = host.handle(32_000, HostInput::Local(Action::Play));
    assert_ne!(playing(&out, SAM), Some(true));
    let out = report(&mut host, 34_000, SAM, MemberState::Ready);
    assert_eq!(playing(&out, SAM), Some(true));
}

#[test]
fn new_media_ends_the_track_switch_grace() {
    let mut host = switched_audio();
    host.handle(
        1_500,
        HostInput::SetMedia {
            link: None,
            media: media(),
            at: 0.0,
        },
    );
    local(&mut host, 1_600, MemberState::Ready);
    report(&mut host, 1_700, SAM, MemberState::Ready);
    tick(&mut host, 2_500);
    report(&mut host, 2_600, SAM, MemberState::Buffering);
    assert_eq!(waits(&tick(&mut host, 4_200)), 1);
}

#[test]
fn resuming_waits_for_a_friend_still_buffering() {
    let mut host = party();
    host.handle(10_000, HostInput::Local(Action::Pause));
    report_at(&mut host, 10_500, SAM, MemberState::Buffering, 110.0);
    let out = host.handle(11_000, HostInput::Local(Action::Play));
    assert_ne!(playing(&out, SAM), Some(true));
    let out = report_at(&mut host, 12_000, SAM, MemberState::Paused, 110.0);
    assert_eq!(playing(&out, SAM), Some(true));
}

fn report_at(
    host: &mut HostSession,
    now: i64,
    conn: ConnId,
    state: MemberState,
    position: f64,
) -> Vec<HostOutput> {
    host.handle(
        now,
        HostInput::Message {
            conn,
            msg: Up::Report {
                aside: None,
                state,
                position,
                duration: Some(LENGTH),
                release_matched: true,
                problem: None,
            },
        },
    )
}

fn local_paused_at(host: &mut HostSession, now: i64, position: f64) -> Vec<HostOutput> {
    host.handle(
        now,
        HostInput::LocalReport {
            state: MemberState::Paused,
            position,
            duration: Some(LENGTH),
        },
    )
}

#[test]
fn a_friend_still_buffering_when_the_start_times_out_holds_no_more() {
    let mut host = party();
    host.handle(1_000, HostInput::Local(Action::Pause));
    report_at(&mut host, 1_100, SAM, MemberState::Buffering, 101.0);
    host.handle(1_200, HostInput::Local(Action::Play));
    let out = tick(&mut host, 21_300);
    assert_eq!(playing(&out, SAM), Some(true), "the wait gives up");
    assert_ne!(playing(&tick(&mut host, 23_500), SAM), Some(false));
    // Buffering afresh later is a new stall, and gets the usual wait.
    report_at(&mut host, 30_000, SAM, MemberState::Playing, 110.0);
    report_at(&mut host, 31_000, SAM, MemberState::Buffering, 111.0);
    assert_eq!(playing(&tick(&mut host, 33_000), SAM), Some(false));
}

fn local_buffering_at(host: &mut HostSession, now: i64, position: f64) -> Vec<HostOutput> {
    host.handle(
        now,
        HostInput::LocalReport {
            state: MemberState::Buffering,
            position,
            duration: Some(LENGTH),
        },
    )
}

#[test]
fn a_late_friend_still_stops_holding_the_start_after_20s() {
    let mut host = party();
    host.handle(10_000, HostInput::Local(Action::Seek { to: 500.0 }));
    local_paused_at(&mut host, 10_500, 500.0);
    report_at(&mut host, 10_600, SAM, MemberState::Buffering, 500.0);
    assert_ne!(playing(&tick(&mut host, 30_000), SAM), Some(true));
    assert_eq!(playing(&tick(&mut host, 30_001), SAM), Some(true));
}

#[test]
fn a_tiny_seek_while_waiting_does_not_strand_a_host_already_there() {
    let mut host = party();
    host.handle(10_000, HostInput::Local(Action::Seek { to: 500.0 }));
    local_paused_at(&mut host, 10_500, 500.0);
    report_at(&mut host, 10_600, SAM, MemberState::Buffering, 500.0);
    // Close enough that the host's own player does not move, so it reports nothing new.
    host.handle(11_000, HostInput::Local(Action::Seek { to: 500.3 }));
    let out = report_at(&mut host, 11_500, SAM, MemberState::Paused, 500.3);
    assert_eq!(playing(&out, SAM), Some(true));
}

#[test]
fn a_host_player_that_reopens_unpaused_is_paused_again_while_the_party_waits() {
    let (mut host, _) = lobby();
    host.handle(2_000, HostInput::Start);
    // Start reopened the host's player, so it never took the pause and played on alone.
    local(&mut host, 2_000, MemberState::Loading);
    local_buffering_at(&mut host, 4_500, 42.0);
    report_at(&mut host, 5_000, SAM, MemberState::Paused, 42.0);
    let out = local_at(&mut host, 6_400, 42.04);
    let told = out.iter().find_map(|o| match o {
        HostOutput::Apply(playback) => Some(*playback),
        _ => None,
    });
    assert!(
        told.is_some_and(|p| !p.playing && p.anchor_position == 42.0),
        "{told:?}"
    );
    // Still playing a moment later only means it has not heard yet: tell it once.
    let out = local_at(&mut host, 6_650, 42.29);
    assert!(!out.iter().any(|o| matches!(o, HostOutput::Apply(_))));
    let out = local_paused_at(&mut host, 6_900, 42.0);
    assert_eq!(playing(&out, SAM), Some(true));
}

#[test]
fn the_roster_says_why_a_friend_cant_play() {
    let mut host = host();
    join(&mut host, 0, SAM, "Sam");
    let mut out = host.handle(
        100,
        HostInput::Message {
            conn: SAM,
            msg: Up::Report {
                aside: None,
                state: MemberState::Failed,
                position: 0.0,
                duration: None,
                release_matched: true,
                problem: Some(Problem::Unreachable),
            },
        },
    );
    out.extend(host.handle(400, HostInput::Tick));
    let sam = roster(&out)
        .and_then(|members| members.into_iter().find(|member| member.name == "Sam"))
        .expect("Sam is listed");
    assert_eq!(sam.problem, Some(Problem::Unreachable));
}

#[test]
fn a_newly_opened_copy_of_another_length_is_told_again() {
    let mut host = party();
    let long = LENGTH + 5.0;
    report_with(&mut host, 1_000, SAM, MemberState::Playing, long, true);
    host.handle(
        2_000,
        HostInput::Message {
            conn: SAM,
            msg: Up::Report {
                aside: None,
                state: MemberState::Loading,
                position: 0.0,
                duration: None,
                release_matched: true,
                problem: None,
            },
        },
    );
    let out = report_with(&mut host, 3_000, SAM, MemberState::Playing, long, true);
    assert_eq!(notices(&out)[0].kind, NoticeKind::DifferentLength);
}

fn wait_for_everyone(host: &mut HostSession, now: i64, wait: bool) {
    host.handle(
        now,
        HostInput::Settings(HostSettings {
            wait_for_everyone: wait,
            ..HostSettings::default()
        }),
    );
}

#[test]
fn a_pause_during_a_wait_outlasts_it() {
    let mut host = held_by_sam();
    assert!(host.resumes_by_itself(3_000));
    let out = host.handle(3_000, HostInput::Local(Action::Pause));
    assert_eq!(gate(&out, SAM), Some(Gate::Ready));
    assert!(!host.resumes_by_itself(3_000));
    report(&mut host, 4_000, SAM, MemberState::Paused);
    assert_ne!(playing(&tick(&mut host, 60_000), SAM), Some(true));
    let out = host.handle(61_000, HostInput::Local(Action::Play));
    assert_eq!(playing(&out, SAM), Some(true));
}

#[test]
fn a_host_who_waits_for_nobody_resumes_and_switches_without_them() {
    let mut host = party();
    wait_for_everyone(&mut host, 1_000, false);
    host.handle(2_000, HostInput::Local(Action::Pause));
    report(&mut host, 2_500, SAM, MemberState::Buffering);
    let out = host.handle(3_000, HostInput::Local(Action::Play));
    assert_eq!(playing(&out, SAM), Some(true));

    set_media(&mut host, 10_000, 8.0);
    assert_ne!(playing(&tick(&mut host, 12_000), SAM), Some(true));
    let out = local(&mut host, 13_000, MemberState::Ready);
    assert_eq!(
        playing(&out, SAM),
        Some(true),
        "only the host is waited for"
    );
}

#[test]
fn someone_who_joins_a_playing_party_catches_up_alone() {
    let mut host = party();
    join(&mut host, 10_000, KIM, "Kim");
    report_at(&mut host, 11_000, KIM, MemberState::Buffering, 11.0);
    assert_eq!(waits(&tick(&mut host, 14_000)), 0);
    // Playing, but still behind: not caught up.
    report_at(&mut host, 15_000, KIM, MemberState::Playing, 11.0);
    report_at(&mut host, 15_500, KIM, MemberState::Buffering, 15.0);
    assert_eq!(waits(&tick(&mut host, 18_000)), 0);
    // Reaching the party on an almost empty buffer, then running dry, is still catching up.
    let last = in_step(&mut host, 19_000, KIM, 5);
    report_at(&mut host, 25_000, KIM, MemberState::Buffering, last);
    assert_eq!(waits(&tick(&mut host, 28_000)), 0, "only just caught up");
    let last = in_step(&mut host, 29_000, KIM, 10);
    report_at(&mut host, 40_000, KIM, MemberState::Buffering, last);
    assert_eq!(
        waits(&tick(&mut host, 42_000)),
        1,
        "settled in step, it counts again"
    );
}

/// `conn` plays in step with the party for `seconds`, telling it every second. Returns where
/// it last was.
fn in_step(host: &mut HostSession, from: i64, conn: ConnId, seconds: i64) -> f64 {
    for now in (0..=seconds).map(|second| from + second * 1_000) {
        let here = host.position(now);
        report_at(host, now, conn, MemberState::Playing, here);
    }
    host.position(from + seconds * 1_000)
}

#[test]
fn silence_does_not_count_as_playing_in_step() {
    let mut host = party();
    join(&mut host, 10_000, KIM, "Kim");
    in_step(&mut host, 11_000, KIM, 1);
    let last = in_step(&mut host, 23_000, KIM, 1);
    report_at(&mut host, 25_000, KIM, MemberState::Buffering, last);
    assert_eq!(waits(&tick(&mut host, 28_000)), 0);
}

#[test]
fn rejoining_earns_no_fresh_waits() {
    let mut host = party();
    let mut held = 0;
    for round in 0..6i64 {
        let (now, conn) = (round * 20_000, ConnId(10 + round as u32));
        if round == 0 {
            host.handle(now, HostInput::Disconnected { conn: SAM });
        } else {
            host.handle(
                now,
                HostInput::Disconnected {
                    conn: ConnId(9 + round as u32),
                },
            );
        }
        join_from(&mut host, now, conn, "Sam", remote(SAM));
        let here = host.position(now + 100);
        local_at(&mut host, now + 100, here);
        let here = in_step(&mut host, now + 200, conn, 10);
        report_at(&mut host, now + 11_000, conn, MemberState::Buffering, here);
        held += waits(&tick(&mut host, now + 13_000));
        report_at(&mut host, now + 13_500, conn, MemberState::Paused, here);
    }
    assert_eq!(held, 3);
}

fn local_in(
    host: &mut HostSession,
    now: i64,
    state: MemberState,
    position: f64,
) -> Vec<HostOutput> {
    host.handle(
        now,
        HostInput::LocalReport {
            state,
            position,
            duration: Some(LENGTH),
        },
    )
}

#[test]
fn a_host_whose_source_fails_or_reloads_holds_the_party_instead_of_pulling_it_back() {
    let mut host = party();
    local_at(&mut host, 10_000, 10.0);
    local_in(&mut host, 10_100, MemberState::Failed, 10.0);
    assert_eq!(playing(&tick(&mut host, 11_700), SAM), Some(false));
    let held = host.position(11_700);
    // Trying again, for as long as it takes, replays nothing to anyone.
    local_in(&mut host, 20_000, MemberState::Loading, 0.0);
    tick(&mut host, 40_000);
    assert_eq!(host.position(40_000), held);
    let out = local_in(&mut host, 41_000, MemberState::Paused, held);
    assert_eq!(playing(&out, SAM), Some(true));
    assert_eq!(host.position(41_000), held);
}

/// How often a friend is told to play over `for_ms` while the host stalls at once every time
/// the party resumes, yet looks ready whenever it is paused.
fn resumes_on_a_starved_host(for_ms: i64) -> usize {
    let mut host = party();
    let (mut resumes, mut plays) = (0, true);
    for now in (10_000..10_000 + for_ms).step_by(250) {
        let state = if plays {
            MemberState::Buffering
        } else {
            MemberState::Paused
        };
        let mut out = local_in(&mut host, now, state, 10.0);
        out.extend(tick(&mut host, now));
        for (_, playback, _) in states(&out, SAM) {
            resumes += usize::from(playback.playing && !plays);
            plays = playback.playing;
        }
    }
    resumes
}

#[test]
fn a_host_that_keeps_stalling_does_not_loop_the_scene_for_everyone() {
    let resumes = resumes_on_a_starved_host(120_000);
    assert!(
        (1..=7).contains(&resumes),
        "{resumes} replays in two minutes"
    );
}

mod properties {
    use super::*;
    use crate::party::code::RoomCode;
    use proptest::prelude::*;

    /// Draws nothing, or breaks the line: no roster name may hold one.
    const UNSEEN: [char; 8] = [
        '\u{202E}',
        '\u{200B}',
        '\u{2066}',
        '\u{FEFF}',
        '\u{00AD}',
        '\u{E0041}',
        '\n',
        '\u{7}',
    ];

    /// Names that collide: cases of one name, ones already suffixed, and ones at the limit.
    fn name() -> impl Strategy<Value = String> {
        let base = prop_oneof![
            3 => prop_oneof![Just("Alex"), Just("aLEX"), Just("Sam")].prop_map(str::to_owned),
            2 => prop_oneof![Just("Alex (2)"), Just("alex (3)"), Just("Alex (2) (2)")]
                .prop_map(str::to_owned),
            3 => prop_oneof![Just("x"), Just("X"), Just("é"), Just("İ"), Just("🍿")]
                .prop_flat_map(|c| (26usize..34).prop_map(move |n| c.repeat(n))),
            1 => (25usize..29).prop_map(|n| format!("{} (2)", "x".repeat(n))),
            1 => "\\PC{0,40}",
        ];
        let extra = prop_oneof![
            8 => Just(None),
            1 => (0..UNSEEN.len()).prop_map(|at| Some(UNSEEN[at])),
            1 => Just(Some(' ')),
        ];
        (base, extra, any::<prop::sample::Index>()).prop_map(|(mut name, extra, at)| {
            if let Some(extra) = extra {
                let places = name.chars().count() + 1;
                let byte = name
                    .char_indices()
                    .map(|(byte, _)| byte)
                    .chain([name.len()])
                    .nth(at.index(places))
                    .unwrap();
                name.insert(byte, extra);
            }
            name
        })
    }

    #[derive(Clone, Debug)]
    enum Step {
        /// Says hello, or knocks with the room code.
        Arrive(String, bool),
        Leave(prop::sample::Index),
        Admit(prop::sample::Index),
    }

    fn step() -> impl Strategy<Value = Step> {
        prop_oneof![
            6 => (name(), prop::bool::weighted(0.25))
                .prop_map(|(name, knocks)| Step::Arrive(name, knocks)),
            2 => any::<prop::sample::Index>().prop_map(Step::Leave),
            1 => any::<prop::sample::Index>().prop_map(Step::Admit),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// Guards names that could pose as another person in the party (a3500eb5e).
        #[test]
        fn names_stay_distinct_readable_and_short(
            host_name in prop_oneof![Just("Alex".to_owned()), Just("x".repeat(32))],
            steps in proptest::collection::vec(step(), 1..30),
        ) {
            let code = RoomCode::parse("ABCD-EFGH").expect("a code");
            let mut host = HostSession::new(host_name, secret(), HostSettings::default());
            host.handle(0, HostInput::Code(Some(code)));
            let mut here: Vec<ConnId> = Vec::new();
            let mut members: Vec<String> = Vec::new();
            let mut knocks: Vec<Knock> = Vec::new();
            for (number, step) in steps.into_iter().enumerate() {
                let now = number as i64 * 300;
                let out = match step {
                    Step::Arrive(name, knocking) => {
                        let version = PROTOCOL_VERSION;
                        let msg = if knocking {
                            Up::Knock { name, version, code }
                        } else {
                            Up::Hello { name, version, secret: secret() }
                        };
                        // A name the wire refuses never reaches the host.
                        let Ok(msg) = decode_up(&encode(&msg)) else {
                            continue;
                        };
                        let conn = ConnId(number as u32 + 1);
                        here.push(conn);
                        host.handle(now, HostInput::Connected { conn, remote: remote(conn) });
                        host.handle(now, HostInput::Message { conn, msg })
                    }
                    Step::Leave(at) if !here.is_empty() => {
                        let conn = here.swap_remove(at.index(here.len()));
                        host.handle(now, HostInput::Disconnected { conn })
                    }
                    Step::Admit(at) if !knocks.is_empty() => {
                        let conn = knocks[at.index(knocks.len())].conn;
                        host.handle(now, HostInput::Admit { conn })
                    }
                    Step::Leave(_) | Step::Admit(_) => continue,
                };
                for output in out {
                    match output {
                        HostOutput::Roster(roster) => {
                            members = roster.iter().map(|m| m.name.clone()).collect();
                            let msg = Down::Roster { members: roster };
                            prop_assert!(decode_down(&encode(&msg)).is_ok(), "{:?}", msg);
                        }
                        HostOutput::Knocks(waiting) => knocks = waiting,
                        _ => {}
                    }
                }
                let names = members
                    .iter()
                    .chain(knocks.iter().map(|knock| &knock.name))
                    .collect::<Vec<_>>();
                let mut folded = names.iter().map(|n| n.to_lowercase()).collect::<Vec<_>>();
                folded.sort();
                folded.dedup();
                prop_assert_eq!(folded.len(), names.len(), "alike: {:?}", names);
                for name in names {
                    prop_assert!((1..=32).contains(&name.chars().count()), "{:?}", name);
                    prop_assert!(!name.contains(UNSEEN), "{:?}", name);
                }
            }
        }

        /// Guards seek targets and readings outside the media reaching members (542003e02).
        #[test]
        fn the_timeline_stays_on_the_media_for_any_seek(
            start in any_position(),
            duration in proptest::option::of(any_position()),
            wait in any::<bool>(),
            moves in proptest::collection::vec(
                (0i64..40_000, any_position(), 0u8..6),
                1..20,
            ),
        ) {
            let mut host = HostSession::new(
                "Alex".into(),
                secret(),
                HostSettings { wait_for_everyone: wait, anyone_controls: true, ..HostSettings::default() },
            );
            join(&mut host, 0, SAM, "Sam");
            let mut out = set_media(&mut host, 0, start);
            out.extend(host.handle(0, HostInput::Start));
            let end = duration
                .filter(|d| d.is_finite() && *d > 0.0)
                .map_or(86_400.0, |d| d.min(86_400.0));
            // Anchors set from here on know the length.
            let known = 1_000;
            out.extend(host.handle(known, HostInput::LocalReport {
                state: MemberState::Paused,
                position: 0.0,
                duration,
            }));
            let mut now = known;
            for (later, at, kind) in moves {
                now += later;
                let report = |state| HostInput::LocalReport { state, position: at, duration };
                out.extend(match kind {
                    0 => host.handle(now, HostInput::Local(Action::Seek { to: at })),
                    1 => request(&mut host, now, SAM, Action::Seek { to: at }),
                    2 => host.handle(now, HostInput::Local(Action::Play)),
                    3 => host.handle(now, HostInput::Local(Action::Pause)),
                    4 => host.handle(now, report(MemberState::Playing)),
                    _ => host.handle(now, report(MemberState::Buffering)),
                });
            }
            for output in &out {
                let anchor = match output {
                    HostOutput::Apply(playback) => *playback,
                    HostOutput::Send { msg, .. } => {
                        prop_assert!(decode_down(&encode(msg)).is_ok(), "members refuse {:?}", msg);
                        let Down::State { playback, .. } = msg else { continue };
                        *playback
                    }
                    _ => continue,
                };
                let end = if anchor.anchor_host_ms > known { end } else { 86_400.0 };
                prop_assert!(
                    (0.0..=end).contains(&anchor.anchor_position),
                    "{:?} past {}", anchor, end
                );
            }
        }
    }

    fn any_position() -> impl Strategy<Value = f64> {
        prop_oneof![
            3 => 0.0..200.0f64,
            1 => Just(f64::NAN),
            1 => Just(f64::INFINITY),
            1 => Just(f64::NEG_INFINITY),
            1 => Just(-5.0),
            1 => Just(1e300),
            1 => Just(90_000.0),
            1 => any::<f64>(),
        ]
    }
}

fn join_all(host: &mut HostSession, others: &[(ConnId, &str)]) {
    for (conn, name) in others {
        join(host, 0, *conn, name);
    }
}

/// Alex and `friends` watch from 100 s since host time 0, with these settings.
fn big_party(friends: usize, settings: HostSettings) -> HostSession {
    let mut host = host();
    host.handle(0, HostInput::Settings(settings));
    let names = ["Sam", "Kim", "Lee", "Max"];
    let friends = (1..)
        .map(ConnId)
        .zip(names)
        .take(friends)
        .collect::<Vec<_>>();
    join_all(&mut host, &friends);
    set_media(&mut host, 0, 100.0);
    local(&mut host, 0, MemberState::Ready);
    for (conn, _) in &friends {
        report(&mut host, 0, *conn, MemberState::Ready);
    }
    assert!(host.playing());
    host
}

fn through_one() -> HostSettings {
    HostSettings {
        play_through_one: true,
        ..HostSettings::default()
    }
}

#[test]
fn a_host_alone_starts_at_once() {
    let mut host = host();
    set_media(&mut host, 0, 100.0);
    local(&mut host, 0, MemberState::Ready);
    host.handle(1_000, HostInput::Local(Action::Pause));
    let out = host.handle(5_000, HostInput::Local(Action::Play));
    let applied = out.iter().find_map(|output| match output {
        HostOutput::Apply(playback) => Some(*playback),
        _ => None,
    });
    assert_eq!(applied.unwrap().anchor_host_ms, 5_000);
}

#[test]
fn a_pause_before_the_start_comes_leaves_the_party_where_it_was() {
    let mut host = party();
    host.handle(5_000, HostInput::Local(Action::Pause));
    local(&mut host, 5_100, MemberState::Paused);
    report(&mut host, 5_100, SAM, MemberState::Paused);
    let out = host.handle(8_000, HostInput::Local(Action::Play));
    let start = states(&out, SAM)[0].1;
    assert!(start.starts_after(8_199) && !start.starts_after(8_200));
    assert!(host.resumes_by_itself(8_100), "its pause is not the user's");
    let out = host.handle(8_100, HostInput::Local(Action::Pause));
    let stopped = states(&out, SAM)[0].1;
    assert!(!stopped.playing);
    assert_eq!(stopped.anchor_position, start.anchor_position);
    assert!(!host.resumes_by_itself(8_150));
}

#[test]
fn playing_on_lets_the_stalled_friend_catch_up_alone() {
    let mut host = held_by_sam();
    assert!(host.can_play_on(2_600));
    let out = host.handle(2_600, HostInput::PlayOn);
    assert_eq!(playing(&out, SAM), Some(true));
    assert!(!host.can_play_on(2_600));
    // The same stall, and the ones on the way back, are Sam's own.
    report(&mut host, 6_000, SAM, MemberState::Playing);
    report(&mut host, 7_000, SAM, MemberState::Buffering);
    assert_ne!(playing(&tick(&mut host, 12_000), SAM), Some(false));
}

#[test]
fn a_friend_played_on_without_holds_the_party_again_once_back_in_step() {
    let mut host = held_by_sam();
    host.handle(2_600, HostInput::PlayOn);
    for now in (13_000..=24_000).step_by(1_000) {
        let at = host.position(now);
        local_at(&mut host, now, at);
        report_at(&mut host, now, SAM, MemberState::Playing, at);
    }
    report(&mut host, 24_500, SAM, MemberState::Buffering);
    assert_eq!(playing(&tick(&mut host, 26_500), SAM), Some(false));
}

#[test]
fn playing_on_never_undoes_a_pause_or_skips_a_stalled_host() {
    let mut paused = party();
    paused.handle(5_000, HostInput::Local(Action::Pause));
    assert!(!paused.can_play_on(9_000));
    let out = paused.handle(9_000, HostInput::PlayOn);
    assert_ne!(playing(&out, SAM), Some(true));
    assert!(!paused.playing());

    let mut held = held_by_sam();
    local(&mut held, 2_600, MemberState::Buffering);
    assert!(!held.can_play_on(2_700));
    held.handle(2_700, HostInput::PlayOn);
    assert_eq!(held.gate(), Gate::Waiting(0), "the wait is the host's now");
    assert!(!held.playing());
}

#[test]
fn playing_on_during_a_start_skips_whoever_is_not_ready() {
    let mut host = host();
    join(&mut host, 0, SAM, "Sam");
    set_media(&mut host, 0, 100.0);
    local(&mut host, 500, MemberState::Ready);
    assert!(!host.can_play_on(1_000), "every start waits a moment");
    assert!(host.can_play_on(2_000));
    let out = host.handle(2_000, HostInput::PlayOn);
    assert_eq!(playing(&out, SAM), Some(true));
}

#[test]
fn one_stall_pauses_a_big_party_unless_the_host_chose_otherwise() {
    let mut waits = big_party(3, HostSettings::default());
    report(&mut waits, 500, SAM, MemberState::Buffering);
    tick(&mut waits, 2_500);
    assert_eq!(waits.gate(), Gate::Waiting(1));

    let mut plays = big_party(3, through_one());
    report(&mut plays, 500, SAM, MemberState::Buffering);
    tick(&mut plays, 2_500);
    assert!(plays.playing());
    report(&mut plays, 3_000, KIM, MemberState::Buffering);
    tick(&mut plays, 5_000);
    assert!(!plays.playing(), "two at once is likely what they share");
    report(&mut plays, 6_000, KIM, MemberState::Paused);
    assert!(plays.playing(), "one left again");
}

#[test]
fn playing_through_one_stall_works_for_two_and_three_people() {
    for friends in [1, 2] {
        let mut small = big_party(friends, through_one());
        report(&mut small, 500, SAM, MemberState::Buffering);
        tick(&mut small, 2_500);
        assert!(small.playing(), "{friends} friends: one stall is theirs");
    }
}

#[test]
fn playing_through_one_stall_keeps_the_host_waiting() {
    for friends in [1, 4] {
        let mut host = big_party(friends, through_one());
        local(&mut host, 500, MemberState::Buffering);
        tick(&mut host, 2_500);
        assert_eq!(host.gate(), Gate::Waiting(0));
    }
}
