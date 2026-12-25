use super::*;

fn member() -> MemberSession {
    MemberSession::new("Sam".into(), secret())
}

/// Joined at 0, with a clock that agrees with the host's.
fn joined() -> MemberSession {
    let mut member = member();
    member.handle(0, MemberInput::Start);
    member.handle(10, MemberInput::Down(Down::Welcome { member_id: 1 }));
    member.handle(
        50,
        MemberInput::Down(Down::Pong {
            id: 0,
            sent_ms: 0,
            host_ms: 25,
        }),
    );
    member
}

fn state(revision: u64, playing: bool, at: f64, host_ms: i64) -> MemberInput {
    MemberInput::Down(Down::State {
        revision,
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

fn player(state: MemberState, position: f64) -> MemberInput {
    MemberInput::Player {
        state,
        position,
        duration: Some(7_200.0),
    }
}

/// `joined()`, playing in step with a party that plays from 100 s since host time 0.
fn watching() -> MemberSession {
    let mut member = joined();
    member.handle(100, state(1, true, 100.0, 0));
    member.handle(2_000, player(MemberState::Playing, 102.0));
    member
}

fn player_commands(out: &[MemberOutput]) -> Vec<MemberOutput> {
    out.iter()
        .filter(|o| {
            matches!(
                o,
                MemberOutput::Seek(_) | MemberOutput::SetPaused(_) | MemberOutput::SetSpeed(_)
            )
        })
        .cloned()
        .collect()
}

fn reports(out: &[MemberOutput]) -> Vec<Up> {
    out.iter()
        .filter_map(|o| match o {
            MemberOutput::Send(up @ Up::Report { .. }) => Some(up.clone()),
            _ => None,
        })
        .collect()
}

fn speed(out: &[MemberOutput]) -> Option<f64> {
    out.iter().find_map(|o| match o {
        MemberOutput::SetSpeed(speed) => Some(*speed),
        _ => None,
    })
}

#[test]
fn hello_then_pings_on_start() {
    let out = member().handle(0, MemberInput::Start);
    assert_eq!(
        out,
        vec![
            MemberOutput::Send(Up::Hello {
                name: "Sam".into(),
                version: PROTOCOL_VERSION,
                secret: secret(),
            }),
            MemberOutput::Send(Up::Supports {
                support: Support::HERE,
            }),
            MemberOutput::Send(Up::Ping { id: 0, sent_ms: 0 }),
        ]
    );
}

#[test]
fn pings_every_2s_then_every_10s() {
    let mut member = member();
    let mut sent = Vec::new();
    for now in (0..=30_000).step_by(250) {
        let input = if now == 0 {
            MemberInput::Start
        } else {
            MemberInput::Tick
        };
        for out in member.handle(now, input) {
            if let MemberOutput::Send(Up::Ping { sent_ms, .. }) = out {
                sent.push(sent_ms);
            }
        }
    }
    assert_eq!(sent, vec![0, 2_000, 4_000, 6_000, 8_000, 18_000, 28_000]);
}

#[test]
fn welcome_is_surfaced() {
    let mut member = member();
    member.handle(0, MemberInput::Start);
    let out = member.handle(10, MemberInput::Down(Down::Welcome { member_id: 4 }));
    assert_eq!(out, vec![MemberOutput::Welcomed { member_id: 4 }]);
}

#[test]
fn load_opens_paused_at_anchor() {
    let mut member = joined();
    let out = member.handle(
        100,
        MemberInput::Down(Down::Load {
            offer: None,
            media: media(),
            revision: 1,
        }),
    );
    assert_eq!(out, vec![MemberOutput::Load(media())]);
    let out = member.handle(200, state(2, false, 42.0, 0));
    assert_eq!(
        player_commands(&out),
        vec![MemberOutput::Seek(42.0), MemberOutput::SetPaused(true)]
    );
}

#[test]
fn state_playing_emits_seek_and_unpause() {
    let mut member = joined();
    let out = member.handle(1_000, state(1, true, 100.0, 0));
    assert_eq!(
        player_commands(&out),
        vec![MemberOutput::Seek(101.0), MemberOutput::SetPaused(false)]
    );
}

#[test]
fn playing_state_waits_for_the_clock() {
    let mut member = member();
    member.handle(0, MemberInput::Start);
    member.handle(10, MemberInput::Down(Down::Welcome { member_id: 1 }));
    let out = member.handle(500, state(1, true, 100.0, 0));
    assert!(player_commands(&out).is_empty());
    let out = member.handle(
        1_000,
        MemberInput::Down(Down::Pong {
            id: 0,
            sent_ms: 0,
            host_ms: 500,
        }),
    );
    assert_eq!(
        player_commands(&out),
        vec![MemberOutput::Seek(101.0), MemberOutput::SetPaused(false)]
    );
}

#[test]
fn pause_continues_without_seek() {
    let mut member = watching();
    let out = member.handle(5_000, state(2, false, 105.0, 5_000));
    assert_eq!(player_commands(&out), vec![MemberOutput::SetPaused(true)]);
}

#[test]
fn host_seek_moves_the_player() {
    let mut member = watching();
    let out = member.handle(5_000, state(2, true, 600.0, 5_000));
    assert_eq!(
        player_commands(&out),
        vec![MemberOutput::Seek(600.0), MemberOutput::SetPaused(false)]
    );
}

#[test]
fn stale_revision_is_ignored() {
    let mut member = watching();
    let out = member.handle(2_500, state(0, false, 50.0, 2_500));
    assert!(out.is_empty());
    let out = member.handle(
        2_600,
        MemberInput::Down(Down::Load {
            offer: None,
            media: media(),
            revision: 0,
        }),
    );
    assert!(out.is_empty());
}

#[test]
fn state_refresh_does_not_touch_the_player() {
    let mut member = watching();
    let out = member.handle(5_000, state(1, true, 100.0, 0));
    assert!(player_commands(&out).is_empty());
}

#[test]
fn members_see_anyone_controls() {
    let mut member = joined();
    let update = |anyone_controls| {
        MemberInput::Down(Down::State {
            revision: 1,
            playback: PlaybackState {
                playing: false,
                anchor_position: 0.0,
                anchor_host_ms: 0,
            },
            anyone_controls,
            gate: Gate::Ready,
            tracks: None,
        })
    };
    let out = member.handle(100, update(true));
    assert!(out.contains(&MemberOutput::Controls {
        anyone_controls: true
    }));
    let out = member.handle(200, update(true));
    assert!(
        !out.iter()
            .any(|o| matches!(o, MemberOutput::Controls { .. }))
    );
}

#[test]
fn local_pause_sends_request_not_set_paused() {
    let mut member = watching();
    let out = member.handle(2_100, MemberInput::Local(Action::Pause));
    assert_eq!(
        out,
        vec![MemberOutput::Send(Up::Request {
            action: Action::Pause
        })]
    );
}

#[test]
fn reports_every_second_while_playing() {
    let mut member = joined();
    let first = member.handle(1_000, player(MemberState::Playing, 10.0));
    assert_eq!(
        reports(&first),
        vec![Up::Report {
            aside: None,
            state: MemberState::Playing,
            position: 10.0,
            duration: Some(7_200.0),
            release_matched: true,
            problem: None,
        }]
    );
    assert!(reports(&member.handle(1_500, player(MemberState::Playing, 10.5))).is_empty());
    assert_eq!(
        reports(&member.handle(2_000, player(MemberState::Playing, 11.0))).len(),
        1
    );
}

#[test]
fn paused_member_reports_only_on_change() {
    let mut member = joined();
    member.handle(1_000, player(MemberState::Paused, 10.0));
    assert!(reports(&member.handle(5_000, MemberInput::Tick)).is_empty());
    let out = member.handle(5_100, MemberInput::Release { matched: false });
    assert!(matches!(
        reports(&out)[..],
        [Up::Report {
            release_matched: false,
            ..
        }]
    ));
}

#[test]
fn drift_slows_a_member_ahead() {
    let mut member = watching();
    let out = member.handle(4_000, player(MemberState::Playing, 105.0));
    let speed = speed(&out).expect("a speed correction");
    assert!((speed - 0.95).abs() < 1e-9);
}

#[test]
fn drift_seeks_a_member_far_behind() {
    let mut member = watching();
    let out = member.handle(4_000, player(MemberState::Playing, 101.0));
    assert!(matches!(
        player_commands(&out)[..],
        [MemberOutput::Seek(to)] if (to - 104.15).abs() < 1e-9
    ));
}

#[test]
fn no_drift_correction_without_clock() {
    let mut member = watching();
    // Over 5 s of silence, as when the laptop sleeps, makes the clock stale.
    let out = member.handle(8_000, player(MemberState::Playing, 50.0));
    assert!(player_commands(&out).is_empty());
}

#[test]
fn paused_party_restores_normal_speed() {
    let mut member = watching();
    member.handle(4_000, player(MemberState::Playing, 105.0));
    member.handle(4_100, state(2, false, 104.1, 4_100));
    let out = member.handle(4_200, player(MemberState::Paused, 105.1));
    assert_eq!(speed(&out), Some(1.0));
}

#[test]
fn bye_host_left_emits_ended() {
    let mut member = watching();
    member.handle(4_000, player(MemberState::Playing, 105.0));
    let out = member.handle(
        4_100,
        MemberInput::Down(Down::Bye {
            reason: ByeReason::HostLeft,
        }),
    );
    assert_eq!(
        out,
        vec![
            MemberOutput::SetSpeed(1.0),
            MemberOutput::Ended(ByeReason::HostLeft)
        ]
    );
    assert!(member.handle(4_200, MemberInput::Tick).is_empty());
}

#[test]
fn a_reopened_player_gets_the_timeline_again() {
    let mut member = watching();
    assert!(player_commands(&member.handle(2_100, MemberInput::Tick)).is_empty());
    let out = member.handle(3_000, MemberInput::Reopened);
    assert_eq!(
        player_commands(&out),
        vec![MemberOutput::Seek(103.0), MemberOutput::SetPaused(false)]
    );
}

fn load(revision: u64, title: &str) -> MemberInput {
    let mut media = media();
    media.title = title.into();
    MemberInput::Down(Down::Load {
        offer: None,
        media,
        revision,
    })
}

fn loads(out: &[MemberOutput]) -> Vec<String> {
    out.iter()
        .filter_map(|o| match o {
            MemberOutput::Load(media) => Some(media.title.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn loads_open_at_most_every_two_seconds_and_the_latest_wins() {
    let mut member = joined();
    assert_eq!(loads(&member.handle(100, load(1, "A"))), ["A"]);
    assert!(loads(&member.handle(500, load(2, "B"))).is_empty());
    assert!(loads(&member.handle(900, load(3, "C"))).is_empty());
    assert!(loads(&member.handle(2_000, MemberInput::Tick)).is_empty());
    assert_eq!(loads(&member.handle(2_100, MemberInput::Tick)), ["C"]);
    assert!(loads(&member.handle(9_000, MemberInput::Tick)).is_empty());
}

#[test]
fn a_member_loads_in_the_lobby_and_reports_ready_without_playing() {
    let mut member = joined();
    let out = member.handle(
        100,
        MemberInput::Down(Down::Load {
            offer: None,
            media: media(),
            revision: 1,
        }),
    );
    assert_eq!(out, vec![MemberOutput::Load(media())]);
    let out = member.handle(200, state(2, false, 0.0, 100));
    assert_eq!(
        player_commands(&out),
        vec![MemberOutput::Seek(0.0), MemberOutput::SetPaused(true)]
    );
    let out = member.handle(3_000, player(MemberState::Ready, 0.0));
    assert!(
        reports(&out)
            .iter()
            .any(|up| matches!(up, Up::Report { state, .. } if *state == MemberState::Ready))
    );
    let out = member.handle(60_000, state(2, false, 0.0, 100));
    assert!(player_commands(&out).is_empty());
}

#[test]
fn a_member_hears_the_hosts_tracks_and_who_holds_the_party() {
    let mut member = joined();
    let update = |revision, gate, tracks| {
        MemberInput::Down(Down::State {
            revision,
            playback: PlaybackState {
                playing: false,
                anchor_position: 0.0,
                anchor_host_ms: 0,
            },
            anyone_controls: false,
            gate,
            tracks,
        })
    };
    let heard = |out: &[MemberOutput]| {
        out.iter()
            .filter(|o| matches!(o, MemberOutput::Tracks(_) | MemberOutput::Gate(_)))
            .cloned()
            .collect::<Vec<_>>()
    };
    let out = member.handle(50, update(1, Gate::Lobby, None));
    assert_eq!(heard(&out), [MemberOutput::Gate(Gate::Lobby)]);
    let out = member.handle(100, update(2, Gate::Waiting(2), Some(english_subtitles())));
    assert_eq!(
        heard(&out),
        [
            MemberOutput::Tracks(english_subtitles()),
            MemberOutput::Gate(Gate::Waiting(2))
        ]
    );
    let out = member.handle(200, update(3, Gate::Waiting(2), Some(english_subtitles())));
    assert!(heard(&out).is_empty());
    let out = member.handle(300, update(4, Gate::Ready, None));
    assert_eq!(heard(&out), [MemberOutput::Gate(Gate::Ready)]);
    member.handle(400, load(5, "Next"));
    let out = member.handle(500, update(6, Gate::Ready, Some(english_subtitles())));
    assert_eq!(heard(&out), [MemberOutput::Tracks(english_subtitles())]);
    member.handle(600, MemberInput::Reopened);
    let out = member.handle(700, update(7, Gate::Waiting(1), Some(english_subtitles())));
    assert_eq!(
        heard(&out),
        [
            MemberOutput::Tracks(english_subtitles()),
            MemberOutput::Gate(Gate::Waiting(1))
        ]
    );
    let out = member.handle(800, MemberInput::Leave);
    assert_eq!(heard(&out), [MemberOutput::Gate(Gate::Ready)]);
}

#[test]
fn the_hosts_stop_closes_the_film_even_while_it_loads() {
    let mut member = joined();
    assert_eq!(loads(&member.handle(100, load(1, "A"))), ["A"]);
    member.handle(200, player(MemberState::Loading, 0.0));
    let out = member.handle(300, MemberInput::Down(Down::Stop { revision: 3 }));
    assert!(out.contains(&MemberOutput::Stop));
    assert!(out.contains(&MemberOutput::Gate(Gate::Lobby)));

    let out = member.handle(400, state(2, true, 50.0, 0));
    assert!(player_commands(&out).is_empty());
}

#[test]
fn after_a_stop_the_same_film_opens_again() {
    let mut member = joined();
    assert_eq!(loads(&member.handle(100, load(1, "A"))), ["A"]);
    member.handle(5_000, MemberInput::Down(Down::Stop { revision: 2 }));
    assert_eq!(loads(&member.handle(9_000, load(3, "A"))), ["A"]);
}

#[test]
fn a_stale_stop_is_ignored() {
    let mut member = watching();
    let out = member.handle(3_000, MemberInput::Down(Down::Stop { revision: 0 }));
    assert!(!out.contains(&MemberOutput::Stop));
}

#[test]
fn a_paused_member_reports_a_jump() {
    let mut member = joined();
    member.handle(1_000, player(MemberState::Paused, 10.0));
    // A seek that lands without the player ever reading as anything but paused.
    let out = member.handle(2_000, player(MemberState::Paused, 500.0));
    assert!(matches!(
        reports(&out)[..],
        [Up::Report { position, .. }] if position == 500.0
    ));
    assert!(reports(&member.handle(2_500, player(MemberState::Paused, 500.0))).is_empty());
}

#[test]
fn a_friend_away_tells_the_host_again_after_each_new_film() {
    let mut member = joined();
    member.handle(100, load(1, "A"));
    member.handle(200, player(MemberState::Away, 0.0));
    // The host forgets everyone's state on a new film, so the same report must go again.
    let mut out = member.handle(5_000, load(2, "B"));
    out.extend(member.handle(5_100, player(MemberState::Away, 0.0)));
    assert!(matches!(
        reports(&out)[..],
        [Up::Report {
            state: MemberState::Away,
            ..
        }]
    ));
}

#[test]
fn a_new_problem_is_reported_at_once_and_its_end_too() {
    let mut member = joined();
    member.handle(1_000, player(MemberState::Failed, 0.0));
    let mut out = member.handle(1_100, MemberInput::Problem(Some(Problem::Slow)));
    out.extend(member.handle(1_200, MemberInput::Tick));
    assert!(matches!(
        reports(&out).as_slice(),
        [Up::Report {
            problem: Some(Problem::Slow),
            ..
        }]
    ));
    let mut out = member.handle(1_300, MemberInput::Problem(None));
    out.extend(member.handle(1_400, MemberInput::Tick));
    assert!(matches!(
        reports(&out).as_slice(),
        [Up::Report { problem: None, .. }]
    ));
}

fn offset(millis: i32) -> MemberInput {
    MemberInput::Offset(TimelineOffset::from_millis(millis))
}

fn seeks(out: &[MemberOutput]) -> Vec<f64> {
    out.iter()
        .filter_map(|o| match o {
            MemberOutput::Seek(to) => Some(*to),
            _ => None,
        })
        .collect()
}

#[track_caller]
fn assert_near(value: f64, expected: f64) {
    assert!((value - expected).abs() < 1e-6, "{value}, not {expected}");
}

/// `watching()` with this copy running `millis` behind the host's, settled at 5 s.
fn watching_at(millis: i32) -> MemberSession {
    let mut member = watching();
    member.handle(2_100, offset(millis));
    member.handle(2_500, MemberInput::Tick);
    let here = 105.0 + f64::from(millis) / 1000.0;
    member.handle(5_000, player(MemberState::Playing, here));
    member
}

#[test]
fn an_offset_is_bounded_and_steps_exactly() {
    let most = TimelineOffset::LIMIT_MS;
    assert_eq!(TimelineOffset::from_millis(i32::MAX).millis(), most);
    assert_eq!(
        TimelineOffset::from_millis(-most).stepped(-1_000).millis(),
        -most
    );
    let stepped = (0..10).fold(TimelineOffset::default(), |at, _| at.stepped(100));
    assert_eq!(stepped.seconds(), 1.0);
    assert_eq!(stepped.to_host(0.4), 0.0);
}

#[test]
fn quick_offset_steps_make_one_seek_and_ask_the_host_for_nothing() {
    let mut member = watching();
    let mut out = member.handle(3_000, offset(1_000));
    out.extend(member.handle(3_100, offset(2_000)));
    out.extend(member.handle(3_200, player(MemberState::Playing, 103.2)));
    assert!(player_commands(&out).is_empty());
    out.extend(member.handle(3_500, MemberInput::Tick));
    // The seek leads by what it takes to land.
    assert_eq!(seeks(&out).len(), 1);
    assert_near(seeks(&out)[0], 103.5 + 2.0 + 0.15);
    assert!(
        !out.iter()
            .any(|o| matches!(o, MemberOutput::Send(Up::Request { .. }))),
        "the party stays where it is"
    );
}

#[test]
fn an_offset_member_reports_and_seeks_in_the_hosts_time() {
    let mut member = watching_at(3_000);
    let out = member.handle(6_000, player(MemberState::Playing, 109.0));
    let [Up::Report { position, .. }] = reports(&out)[..] else {
        panic!("one report");
    };
    assert_near(position, 106.0);
    let ask = |member: &mut MemberSession, to| {
        member
            .handle(6_100, MemberInput::Local(Action::Seek { to }))
            .into_iter()
            .find_map(|o| match o {
                MemberOutput::Send(Up::Request {
                    action: Action::Seek { to },
                }) => Some(to),
                _ => None,
            })
    };
    assert_eq!(ask(&mut member, 503.0), Some(500.0));
    assert_eq!(ask(&mut member, 1.0), Some(0.0), "never before the start");
    let out = member.handle(7_000, state(2, true, 600.0, 7_000));
    assert_eq!(seeks(&out), [603.0], "the host's seek lands on this copy");
}

#[test]
fn drift_is_measured_against_the_offset() {
    let mut member = watching_at(3_000);
    let out = member.handle(6_000, player(MemberState::Playing, 109.0));
    assert!(player_commands(&out).is_empty(), "in step");
    let out = member.handle(7_000, player(MemberState::Playing, 107.0));
    assert_near(seeks(&out)[0], 110.15);
}

#[test]
fn a_paused_party_shows_the_offset_frame() {
    let mut member = joined();
    member.handle(100, state(1, false, 40.0, 0));
    member.handle(200, player(MemberState::Paused, 40.0));
    member.handle(300, offset(-1_500));
    let out = member.handle(700, MemberInput::Tick);
    assert_eq!(
        player_commands(&out),
        [MemberOutput::Seek(38.5), MemberOutput::SetPaused(true)]
    );
}

#[test]
fn a_copy_the_party_has_not_reached_waits_at_its_start() {
    let mut member = joined();
    member.handle(100, offset(-5_000));
    let out = member.handle(1_000, state(1, true, 0.0, 1_000));
    assert_eq!(
        player_commands(&out),
        [MemberOutput::Seek(0.0), MemberOutput::SetPaused(true)]
    );
    // It waits where the party wants it, so it reports the party's own position.
    let out = member.handle(3_000, player(MemberState::Paused, 0.0));
    assert!(player_commands(&out).is_empty());
    let [Up::Report { position, .. }] = reports(&out)[..] else {
        panic!("one report");
    };
    assert_near(position, 2.0);
    assert!(player_commands(&member.handle(5_750, MemberInput::Tick)).is_empty());
    let out = member.handle(6_000, MemberInput::Tick);
    assert_eq!(player_commands(&out), [MemberOutput::SetPaused(false)]);
}

#[test]
fn a_seek_past_this_copys_end_stays_on_it() {
    let mut member = watching_at(60_000);
    let out = member.handle(6_000, state(2, true, 7_190.0, 6_000));
    assert_eq!(seeks(&out), [7_200.0]);
}

#[test]
fn a_late_joiner_and_a_reopened_file_land_on_the_offset() {
    let mut member = joined();
    member.handle(100, offset(2_000));
    let out = member.handle(1_000, state(1, true, 100.0, 0));
    assert_near(seeks(&out)[0], 103.15);
    let out = member.handle(4_000, MemberInput::Reopened);
    assert_eq!(seeks(&out), [106.0]);
}

#[test]
fn another_release_or_a_closed_film_drops_the_offset() {
    for closing in [load(2, "B"), MemberInput::Down(Down::Stop { revision: 2 })] {
        let mut member = watching_at(3_000);
        member.handle(6_000, closing);
        member.handle(8_000, MemberInput::Reopened);
        let out = member.handle(9_000, state(3, true, 600.0, 9_000));
        assert_eq!(seeks(&out), [600.0]);
    }
}

#[test]
fn a_members_own_switch_or_offset_never_holds_the_party() {
    let held = |out: &[MemberOutput]| match reports(out).last() {
        Some(Up::Report { state, aside, .. }) => (*state, *aside),
        _ => panic!("a report"),
    };
    let mut member = watching();
    member.handle(3_000, MemberInput::Detour);
    let out = member.handle(3_100, player(MemberState::Loading, 0.0));
    assert_eq!(held(&out), (MemberState::Loading, Some(Aside::Choosing)));
    member.handle(5_000, player(MemberState::Paused, 103.0));
    let out = member.handle(5_100, player(MemberState::Buffering, 103.0));
    assert_eq!(
        held(&out),
        (MemberState::Buffering, Some(Aside::Choosing)),
        "still catching up"
    );
    member.handle(8_000, player(MemberState::Playing, 108.0));
    let out = member.handle(9_000, player(MemberState::Buffering, 109.0));
    assert_eq!(
        held(&out),
        (MemberState::Buffering, None),
        "a stall of its own"
    );

    let mut member = watching();
    member.handle(3_000, offset(1_000));
    member.handle(3_100, player(MemberState::Playing, 103.1));
    member.handle(3_400, MemberInput::Tick);
    let out = member.handle(3_500, player(MemberState::Buffering, 104.5));
    assert_eq!(held(&out), (MemberState::Buffering, Some(Aside::Choosing)));
}

fn reported_state(out: &[MemberOutput]) -> Option<MemberState> {
    reports(out).last().map(|up| match up {
        Up::Report { state, .. } => *state,
        _ => unreachable!(),
    })
}

#[test]
fn the_copy_before_says_nothing_about_the_hosts_new_one() {
    let mut member = watching();
    member.handle(2_500, load(1, "A"));
    member.handle(2_600, MemberInput::Reopened);
    member.handle(5_000, player(MemberState::Paused, 105.0));
    let out = member.handle(6_000, load(2, "B"));
    assert_eq!(reported_state(&out), Some(MemberState::Loading));
    let mut out = member.handle(6_100, state(3, false, 106.0, 6_100));
    out.extend(member.handle(6_200, player(MemberState::Paused, 106.0)));
    out.extend(member.handle(9_900, state(4, true, 106.0, 9_900)));
    out.extend(member.handle(12_000, player(MemberState::Playing, 300.0)));
    assert!(reports(&out).is_empty(), "{out:?}");
    assert!(player_commands(&out).is_empty(), "{out:?}");
    let out = member.handle(13_000, MemberInput::Reopened);
    assert_near(seeks(&out)[0], 109.1);
    let out = member.handle(13_100, player(MemberState::Buffering, 109.1));
    assert_eq!(reported_state(&out), Some(MemberState::Buffering));
}

#[test]
fn a_player_that_missed_its_command_is_told_again() {
    let mut member = watching();
    let out = member.handle(4_000, player(MemberState::Paused, 104.0));
    assert_eq!(player_commands(&out), [MemberOutput::SetPaused(false)]);
    let out = member.handle(5_000, MemberInput::Tick);
    assert!(player_commands(&out).is_empty(), "not on every tick");
    member.handle(5_500, state(2, false, 105.5, 5_500));
    member.handle(5_600, player(MemberState::Playing, 105.5));
    let out = member.handle(8_600, player(MemberState::Playing, 108.6));
    assert_eq!(player_commands(&out), [MemberOutput::SetPaused(true)]);
    // A copy that ran out is where it should be.
    let mut member = watching();
    member.handle(4_000, player(MemberState::Paused, 7_200.0));
    let out = member.handle(8_000, MemberInput::Tick);
    assert!(player_commands(&out).is_empty());
}

#[test]
fn a_wait_for_this_player_leaves_its_refill_alone() {
    let mut member = watching();
    member.handle(4_000, player(MemberState::Buffering, 104.0));
    let out = member.handle(5_600, state(2, false, 104.0, 5_600));
    assert_eq!(player_commands(&out), [MemberOutput::SetPaused(true)]);
    let out = member.handle(8_000, state(3, true, 104.0, 8_000));
    assert_eq!(player_commands(&out), [MemberOutput::SetPaused(false)]);
}

#[test]
fn a_start_stamped_ahead_waits_paused_until_it_comes() {
    let mut member = joined();
    member.handle(100, state(1, false, 100.0, 90));
    member.handle(200, player(MemberState::Paused, 100.0));
    let out = member.handle(1_000, state(2, true, 100.0, 1_350));
    assert_eq!(player_commands(&out), vec![MemberOutput::SetPaused(true)]);
    assert_eq!(member.wake_at(1_000), Some(1_350));
    assert!(member.resumes_by_itself());
    assert!(player_commands(&member.handle(1_349, MemberInput::Tick)).is_empty());
    let out = member.handle(1_350, MemberInput::Tick);
    assert_eq!(player_commands(&out), vec![MemberOutput::SetPaused(false)]);
    assert_eq!(member.wake_at(1_350), None);
    assert!(player_commands(&member.handle(1_351, MemberInput::Tick)).is_empty());
}

/// The clock stopped with the machine while it slept for a minute, so the host's time is a minute
/// out here.
#[test]
fn a_start_too_far_off_to_be_true_is_not_waited_for() {
    let mut member = joined();
    member.handle(100, state(1, false, 100.0, 0));
    member.handle(200, player(MemberState::Paused, 100.0));
    let out = member.handle(4_000, state(2, true, 100.0, 64_200));
    assert!(out.contains(&MemberOutput::SetPaused(false)), "{out:?}");
    assert!(!member.resumes_by_itself());
    let ping = |out: &[MemberOutput]| {
        out.iter()
            .any(|o| matches!(o, MemberOutput::Send(Up::Ping { .. })))
    };
    assert!(ping(&out), "the clock is asked about at once");
    // Nothing is corrected by a clock known to be wrong.
    let out = member.handle(4_250, player(MemberState::Playing, 100.2));
    assert_eq!(player_commands(&out), []);
    assert!(!ping(&out), "once is enough");

    member.handle(
        4_300,
        MemberInput::Down(Down::Pong {
            id: 9,
            sent_ms: 4_000,
            host_ms: 64_150,
        }),
    );
    member.handle(4_500, player(MemberState::Playing, 100.4));
    let drift = member.drift().unwrap();
    assert!(drift.abs() < 0.3, "{drift}");
}

#[test]
fn a_player_that_stopped_past_the_spot_starts_that_much_later() {
    let mut member = joined();
    member.handle(100, state(1, false, 100.0, 90));
    member.handle(200, player(MemberState::Paused, 100.12));
    member.handle(1_000, state(2, true, 100.0, 1_350));
    assert_eq!(member.wake_at(1_000), Some(1_470));
}

#[test]
fn a_start_heard_late_begins_at_once() {
    let mut member = joined();
    member.handle(100, state(1, false, 100.0, 90));
    member.handle(200, player(MemberState::Paused, 100.0));
    let out = member.handle(1_500, state(2, true, 100.0, 1_350));
    assert_eq!(player_commands(&out), vec![MemberOutput::SetPaused(false)]);
    assert_eq!(member.wake_at(1_500), None);
}

#[test]
fn a_newer_pause_or_seek_cancels_a_start_still_to_come() {
    for newer in [
        state(3, false, 100.0, 1_200),
        state(3, false, 500.0, 1_200),
        MemberInput::Down(Down::Stop { revision: 3 }),
    ] {
        let mut member = joined();
        member.handle(100, state(1, false, 100.0, 90));
        member.handle(200, player(MemberState::Paused, 100.0));
        member.handle(1_000, state(2, true, 100.0, 1_350));
        member.handle(1_200, newer);
        assert_eq!(member.wake_at(1_200), None);
        let out = member.handle(1_350, MemberInput::Tick);
        assert!(!out.contains(&MemberOutput::SetPaused(false)));
    }
}

fn aside(out: &[MemberOutput]) -> Option<Option<Aside>> {
    reports(out).last().map(|up| match up {
        Up::Report { aside, .. } => *aside,
        _ => unreachable!(),
    })
}

#[test]
fn not_waiting_for_me_lasts_for_the_film_and_no_longer() {
    let mut member = joined();
    member.handle(100, load(1, "First"));
    member.handle(100, MemberInput::Reopened);
    member.handle(150, state(1, true, 100.0, 0));
    member.handle(200, MemberInput::NoWait(true));
    let out = member.handle(300, player(MemberState::Buffering, 100.0));
    assert_eq!(aside(&out), Some(Some(Aside::NoWait)));
    // The host picks another source of the same film.
    let mut same = load(2, "First");
    if let MemberInput::Down(Down::Load { media, .. }) = &mut same {
        media.release.label = "another copy".into();
    }
    member.handle(400, same);
    assert!(member.no_wait());
    let mut next = load(3, "Second");
    if let MemberInput::Down(Down::Load { media, .. }) = &mut next {
        media.film_id = "tt0068646".into();
    }
    member.handle(500, next);
    assert!(!member.no_wait());
}
