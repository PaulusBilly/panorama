use super::*;
use panorama_core::torrent::TorrentStats;

#[tokio::test]
async fn end_file_eof_still_finishes_progress_once() {
    let (mut runner, backend, progress) = setup();
    lock(&backend.scripts).push_back(Script {
        events: vec![
            PlayerEvent::Duration(Some(600.0)),
            PlayerEvent::TimePos(Some(599.0)),
            PlayerEvent::EndFile {
                reason: panorama_mpv::EndReason::Eof,
                playlist_entry_id: 1,
            },
            PlayerEvent::EndFile {
                reason: panorama_mpv::EndReason::Eof,
                playlist_entry_id: 1,
            },
        ],
        ..Default::default()
    });
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    resolve(&mut runner).await;
    assert_eq!(runner.model.status, Status::Ended);
    assert_eq!(*lock(&progress.calls), ["begin:0", "sample:599", "finish"]);
}

#[tokio::test]
async fn whether_subtitles_can_be_compared_is_told_for_each_source() {
    let (mut runner, backend, _) = setup();
    for comparable in [false, true, false] {
        lock(&backend.scripts).push_back(Script {
            comparable,
            ..Default::default()
        });
        runner
            .control(Command::Headless(Box::new(selection())))
            .await;
        assert!(!runner.model.can_compare_subtitles, "not before it opens");
        resolve(&mut runner).await;
        assert_eq!(runner.model.can_compare_subtitles, comparable);
    }
}

#[tokio::test]
async fn stop_before_resume_seek_lands_never_reports_zero() {
    let (mut runner, backend, progress) = setup();
    lock(&backend.scripts).push_back(Script {
        events: vec![
            PlayerEvent::Duration(Some(600.0)),
            PlayerEvent::TimePos(Some(0.0)),
        ],
        ..Default::default()
    });
    let mut selection = selection();
    selection.start = StartMode::Resume(90.0);
    runner.control(Command::Headless(Box::new(selection))).await;
    resolve(&mut runner).await;
    runner.control(Command::Stop).await;
    assert_eq!(*lock(&progress.calls), ["begin:90", "stop"]);
}

#[tokio::test]
async fn retry_before_resume_seek_lands_keeps_target() {
    let (mut runner, backend, progress) = setup();
    lock(&backend.scripts).extend([
        Script {
            events: vec![
                PlayerEvent::Duration(Some(600.0)),
                PlayerEvent::TimePos(Some(0.0)),
                PlayerEvent::Error(panorama_mpv::MpvError::Loading),
            ],
            ..Default::default()
        },
        Script {
            events: vec![
                PlayerEvent::Duration(Some(600.0)),
                PlayerEvent::TimePos(Some(0.0)),
                PlayerEvent::TimePos(Some(90.0)),
            ],
            ..Default::default()
        },
    ]);
    let mut selection = selection();
    selection.start = StartMode::Resume(90.0);
    runner.control(Command::Headless(Box::new(selection))).await;
    resolve(&mut runner).await;
    runner.control(Command::Retry).await;
    resolve(&mut runner).await;
    assert_eq!(
        lock(&backend.log)
            .iter()
            .filter(|entry| *entry == "load@90")
            .count(),
        2
    );
    assert_eq!(
        *lock(&progress.calls),
        ["begin:90", "stop", "begin:90", "sample:90"]
    );
}

#[tokio::test]
async fn user_seek_releases_resume_sample_guard() {
    let (mut runner, backend, progress) = setup();
    lock(&backend.scripts).push_back(Script {
        events: vec![
            PlayerEvent::Duration(Some(600.0)),
            PlayerEvent::TimePos(Some(0.0)),
        ],
        ..Default::default()
    });
    let mut selection = selection();
    selection.start = StartMode::Resume(90.0);
    runner.control(Command::Headless(Box::new(selection))).await;
    resolve(&mut runner).await;
    runner.control(Command::Seek(30.0)).await;
    assert_eq!(*lock(&progress.calls), ["begin:90", "seek:30"]);
}

#[tokio::test]
async fn resume_confirmation_accepts_three_seconds_either_side() {
    for confirmed in [87.0, 93.0] {
        let (mut runner, backend, progress) = setup();
        lock(&backend.scripts).push_back(Script {
            events: vec![
                PlayerEvent::Duration(Some(600.0)),
                PlayerEvent::TimePos(Some(0.0)),
                PlayerEvent::TimePos(Some(86.9)),
                PlayerEvent::TimePos(Some(confirmed)),
            ],
            ..Default::default()
        });
        let mut selection = selection();
        selection.start = StartMode::Resume(90.0);
        runner.control(Command::Headless(Box::new(selection))).await;
        resolve(&mut runner).await;
        assert_eq!(
            *lock(&progress.calls),
            ["begin:90".to_owned(), format!("sample:{confirmed}")]
        );
    }
}

#[tokio::test]
async fn a_refused_seek_keeps_the_position_it_left() {
    let (mut runner, backend, _) = setup();
    lock(&backend.scripts).extend([
        Script {
            events: vec![
                PlayerEvent::Duration(Some(600.0)),
                PlayerEvent::TimePos(Some(300.0)),
                PlayerEvent::SeekRefused,
                PlayerEvent::TimePos(Some(300.5)),
            ],
            ..Default::default()
        },
        Script::default(),
    ]);
    let mut selection = selection();
    selection.start = StartMode::Resume(300.0);
    runner.control(Command::Headless(Box::new(selection))).await;
    let (generation, result) = runner.pending.next().await.unwrap();
    runner.opened(generation, result).await;
    runner.control(Command::Seek(100.0)).await;
    runner.tick().await;
    runner.control(Command::Retry).await;
    resolve(&mut runner).await;
    assert!(
        lock(&backend.log).iter().any(|entry| entry == "load@300.5"),
        "{:?}",
        lock(&backend.log)
    );
}

/// Plays the 20 seconds up to `at` of a film of `duration` seconds, where the stream ends.
fn breaking_off(at: f64, duration: f64, end: PlayerEvent) -> Script {
    Script {
        events: vec![
            PlayerEvent::Duration(Some(duration)),
            PlayerEvent::TimePos(Some(at - 20.0)),
            PlayerEvent::TimePos(Some(at)),
            PlayerEvent::PlaybackRestart,
            // mpv jumps to the end it takes this for, and pauses there.
            PlayerEvent::TimePos(Some(duration)),
            PlayerEvent::Pause(true),
            end,
        ],
        ..Default::default()
    }
}

fn eof() -> [PlayerEvent; 2] {
    [
        PlayerEvent::EofReached(true),
        PlayerEvent::EndFile {
            reason: panorama_mpv::EndReason::Eof,
            playlist_entry_id: 1,
        },
    ]
}

fn loads(backend: &FakeBackend) -> Vec<String> {
    let log = lock(&backend.log);
    log.iter()
        .filter(|entry| entry.starts_with("load"))
        .cloned()
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_stream_that_breaks_off_is_reopened_where_it_was_and_never_counts_as_watched() {
    for end in eof() {
        let (mut runner, backend, progress) = setup();
        for at in [1200.0, 1220.0, 1240.0, 1260.0] {
            lock(&backend.scripts).push_back(breaking_off(at, 6000.0, end.clone()));
        }
        runner
            .control(Command::Headless(Box::new(selection())))
            .await;
        for at in [1200.0, 1220.0] {
            resolve(&mut runner).await;
            assert!(runner.ended_early);
            assert_eq!(runner.position, at);
            assert_eq!(runner.model.status, Status::Ready);
            runner.reopen().await;
            assert_eq!(
                runner.model.status,
                Status::Preparing(Stage::ResolvingSource)
            );
            assert!(!runner.model.paused, "nobody paused it");
        }
        // The third in five minutes is no passing fault.
        resolve(&mut runner).await;
        runner.reopen().await;
        assert_eq!(runner.model.status, Status::Error(PlaybackError::Network));
        assert!(runner.fallback_due.is_none(), "it stays with this source");
        assert_eq!(loads(&backend), ["load", "load@1200", "load@1220"]);
        // A retry goes on from the same spot, and by then the tries are fresh again.
        tokio::time::advance(Duration::from_secs(301)).await;
        runner.control(Command::Retry).await;
        resolve(&mut runner).await;
        assert!(runner.ended_early);
        assert_eq!(loads(&backend).last().unwrap(), "load@1240");
        runner.reopen().await;
        resolve(&mut runner).await;
        assert_eq!(loads(&backend).last().unwrap(), "load@1260");
        assert!(!lock(&progress.calls).contains(&"finish".to_owned()));
    }
}

#[tokio::test]
async fn a_pause_of_the_viewers_own_survives_a_reopening() {
    let (mut runner, backend, _) = setup();
    lock(&backend.scripts).push_back(breaking_off(1200.0, 6000.0, PlayerEvent::EofReached(false)));
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    resolve(&mut runner).await;
    runner.control(Command::SetPaused(true)).await;
    lock(&backend.feed).push(PlayerEvent::EofReached(true));
    runner.tick().await;
    runner.reopen().await;
    assert!(runner.model.paused);
}

#[tokio::test]
async fn an_end_near_the_films_own_end_finishes_it() {
    // In the credits, within the last twentieth, and a clip too short to judge.
    for (at, duration) in [(5975.0, 6000.0), (5750.0, 6000.0), (20.0, 60.0)] {
        for end in eof() {
            let (mut runner, backend, progress) = setup();
            lock(&backend.scripts).push_back(breaking_off(at, duration, end));
            runner
                .control(Command::Headless(Box::new(selection())))
                .await;
            resolve(&mut runner).await;
            assert!(!runner.ended_early, "{at}");
            assert_eq!(runner.model.status, Status::Ended, "{at}");
            assert!(lock(&progress.calls).contains(&"finish".to_owned()), "{at}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_web_link_gets_longer_to_start_than_a_torrent() {
    let hash = serde_json::json!({ "infoHash": "0123456789abcdef0123456789abcdef01234567" });
    for (torrent, patience) in [(false, 70), (true, 45)] {
        let (mut runner, backend, _) = setup();
        lock(&backend.scripts).push_back(Script {
            events: vec![],
            ..Default::default()
        });
        let mut selection = selection();
        if torrent
            && let panorama_core::addons::StreamState::Ready(streams) =
                &mut Arc::make_mut(&mut selection.groups)[0].state
        {
            streams[0].stream = serde_json::from_value(hash.clone()).unwrap();
        }
        runner.control(Command::Headless(Box::new(selection))).await;
        resolve(&mut runner).await;
        tokio::time::advance(Duration::from_secs(patience - 1)).await;
        runner.poll_stats();
        assert_eq!(runner.fallback_due, None, "{patience}");
        tokio::time::advance(Duration::from_secs(1)).await;
        runner.poll_stats();
        assert_eq!(
            runner.fallback_due,
            Some(PlaybackError::SourceUnavailable),
            "{patience}"
        );
    }
}

#[tokio::test]
async fn a_file_on_this_computer_ends_where_it_ends() {
    for end in eof() {
        let (mut runner, backend, progress) = setup();
        lock(&backend.scripts).push_back(Script {
            local: true,
            ..breaking_off(1200.0, 6000.0, end)
        });
        runner
            .control(Command::Headless(Box::new(selection())))
            .await;
        resolve(&mut runner).await;
        assert!(!runner.ended_early);
        assert_eq!(runner.model.status, Status::Ended);
        assert!(lock(&progress.calls).contains(&"finish".to_owned()));
        assert_eq!(loads(&backend), ["load"]);
    }
}

/// A film whose container says it is longer than it is ends twice at the same spot.
#[tokio::test(start_paused = true)]
async fn an_end_met_again_where_it_was_reopened_is_the_films_own() {
    for end in eof() {
        let (mut runner, backend, progress) = setup();
        lock(&backend.scripts).extend([
            breaking_off(1200.0, 6000.0, end.clone()),
            Script {
                events: vec![
                    PlayerEvent::Duration(Some(6000.0)),
                    PlayerEvent::TimePos(Some(1199.0)),
                    PlayerEvent::PlaybackRestart,
                    PlayerEvent::TimePos(Some(1204.0)),
                    end,
                ],
                ..Default::default()
            },
        ]);
        runner
            .control(Command::Headless(Box::new(selection())))
            .await;
        resolve(&mut runner).await;
        assert!(runner.ended_early, "the first may be a passing fault");
        runner.reopen().await;
        resolve(&mut runner).await;
        assert!(!runner.ended_early);
        assert_eq!(runner.model.status, Status::Ended);
        assert_eq!(runner.reopened.len(), 1);
        assert!(lock(&progress.calls).contains(&"finish".to_owned()));
        assert_eq!(loads(&backend), ["load", "load@1200"]);
    }
}

#[tokio::test(start_paused = true)]
async fn an_end_met_again_with_an_error_or_before_the_spot_is_reached_is_no_end() {
    let failed = TorrentStats {
        error: Some(panorama_core::torrent::TorrentError::Engine),
        ..crate::playback::fake::stats(panorama_core::torrent::TorrentState::Stalled, 0, 0)
    };
    // The source reports a failure, or the player starts at zero and never gets there.
    for (at, torrent) in [(1200.0, Some(failed)), (0.0, None)] {
        let (mut runner, backend, progress) = setup();
        lock(&backend.scripts).extend([
            breaking_off(1200.0, 6000.0, PlayerEvent::EofReached(true)),
            Script {
                events: vec![
                    PlayerEvent::Duration(Some(6000.0)),
                    PlayerEvent::TimePos(Some(at)),
                    PlayerEvent::EofReached(true),
                ],
                torrent,
                ..Default::default()
            },
        ]);
        runner
            .control(Command::Headless(Box::new(selection())))
            .await;
        resolve(&mut runner).await;
        runner.reopen().await;
        resolve(&mut runner).await;
        assert!(runner.ended_early, "{at}");
        assert_ne!(runner.model.status, Status::Ended, "{at}");
        assert!(!lock(&progress.calls).contains(&"finish".to_owned()));
    }
}

#[tokio::test(start_paused = true)]
async fn an_end_right_after_a_reopening_never_ends_the_film() {
    for end in eof() {
        // Before mpv says the length again, and after.
        for length in [None, Some(PlayerEvent::Duration(Some(6000.0)))] {
            let (mut runner, backend, progress) = setup();
            lock(&backend.scripts).push_back(breaking_off(1200.0, 6000.0, end.clone()));
            for _ in 0..super::super::events::MAX_REOPENS {
                lock(&backend.scripts).push_back(Script {
                    events: length.iter().cloned().chain([end.clone()]).collect(),
                    ..Default::default()
                });
            }
            runner
                .control(Command::Headless(Box::new(selection())))
                .await;
            resolve(&mut runner).await;
            for _ in 0..super::super::events::MAX_REOPENS {
                runner.reopen().await;
                assert!(runner.reopening);
                resolve(&mut runner).await;
                assert!(runner.ended_early);
                assert_eq!(runner.model.status, Status::Preparing(Stage::LoadingVideo));
            }
            // Out of tries: it never opened again, so another source takes over from there.
            runner.reopen().await;
            assert_eq!(runner.fallback_due, Some(PlaybackError::Network));
            runner.fall_back().await;
            assert!(!runner.reopening);
            resolve(&mut runner).await;
            assert_eq!(runner.model.status, Status::Ready);
            assert_eq!(
                loads(&backend),
                ["load", "load@1200", "load@1200", "load@1200"]
            );
            assert!(!lock(&progress.calls).contains(&"finish".to_owned()));
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_reopened_stream_that_shows_again_is_no_longer_reopening() {
    let (mut runner, backend, _) = setup();
    lock(&backend.scripts).extend([
        breaking_off(1200.0, 6000.0, PlayerEvent::EofReached(true)),
        breaking_off(1230.0, 6000.0, PlayerEvent::EofReached(false)),
    ]);
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    resolve(&mut runner).await;
    runner.reopen().await;
    resolve(&mut runner).await;
    assert!(runner.begun && !runner.reopening);
    assert_eq!(runner.last_reopen_position, Some(1200.0));
    runner.control(Command::Stop).await;
    assert!(!runner.reopening);
}

#[tokio::test(start_paused = true)]
async fn moving_on_by_hand_forgets_a_pause_and_a_reopening() {
    let other = SourceRef {
        group: 0,
        stream: 1,
    };
    for command in [
        Command::SwitchSource(other),
        Command::NextSource,
        Command::Retry,
        Command::RetryTorrent,
    ] {
        let torrent = matches!(command, Command::RetryTorrent);
        let (mut runner, backend, _) = setup();
        lock(&backend.scripts).extend([
            breaking_off(1200.0, 6000.0, PlayerEvent::EofReached(true)),
            Script {
                events: vec![],
                ..Default::default()
            },
            breaking_off(1200.0, 6000.0, PlayerEvent::EofReached(true)),
        ]);
        runner
            .control(Command::Headless(Box::new(selection())))
            .await;
        resolve(&mut runner).await;
        runner.reopen().await;
        resolve(&mut runner).await;
        runner.control(Command::SetPaused(true)).await;
        assert!(runner.pause_wanted && runner.reopening);
        if torrent {
            runner.model.status = Status::NoPeers;
        }
        runner.control(command).await;
        assert!(!runner.pause_wanted);
        assert!(!runner.reopening);
        assert_eq!(runner.last_reopen_position, None);
        // It plays, so the next time the stream breaks off nobody has paused it.
        resolve(&mut runner).await;
        assert!(runner.ended_early);
        runner.reopen().await;
        assert!(!runner.model.paused);
    }
}
