use super::super::{
    fake::Script,
    model::{PlaybackError, Stage},
};
use super::*;
use std::sync::Mutex;

#[derive(Default)]
struct RecordingProgress {
    calls: Mutex<Vec<String>>,
}
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
impl ProgressSink for RecordingProgress {
    fn send(&self, event: Progress) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            lock(&self.calls).push(match event {
                Progress::Begin(_, seconds) => format!("begin:{seconds}"),
                Progress::Sample(_, sample) => format!("sample:{}", sample.time_secs),
                Progress::Seek(_, sample) => format!("seek:{}", sample.time_secs),
                Progress::Finish(_) => "finish".into(),
                Progress::Stop(_) => "stop".into(),
            });
        })
    }
    fn presence(&self, _: &PlaybackSelection, _: &PlaybackModel) {}
    fn clear(&self) {}
}
fn selection() -> PlaybackSelection {
    let panorama_core::addons::StreamsEvent::Groups(mut groups) = crate::fixtures::streams(false)
    else {
        panic!("fixture");
    };
    if let panorama_core::addons::StreamState::Ready(streams) =
        &mut Arc::make_mut(&mut groups)[0].state
    {
        streams.push(streams[0].clone());
    }
    PlaybackSelection {
        film: crate::fixtures::details("tmdb:100").unwrap(),
        video_id: "tmdb:100".into(),
        groups,
        source: SourceRef::default(),
        start: StartMode::Restart,
        meta_base: None,
        subtitles: vec![],
        late_subtitles: None,
    }
}
fn setup() -> (Runner, Arc<FakeBackend>, Arc<RecordingProgress>) {
    let backend = Arc::new(FakeBackend::new(None));
    let progress = Arc::new(RecordingProgress::default());
    let (events, _) = mpsc::unbounded();
    (
        Runner::new(backend.clone(), progress.clone(), events),
        backend,
        progress,
    )
}
async fn resolve(runner: &mut Runner) {
    let (generation, result) = runner.pending.next().await.unwrap();
    runner.opened(generation, result).await;
    runner.tick().await;
}
#[tokio::test]
async fn start_ready_ended_and_progress_order() {
    let (mut runner, backend, progress) = setup();
    lock(&backend.scripts).push_back(Script {
        events: vec![
            PlayerEvent::Duration(Some(13.0)),
            PlayerEvent::TimePos(Some(1.0)),
            PlayerEvent::TimePos(Some(12.0)),
            PlayerEvent::EofReached(false),
            PlayerEvent::EofReached(true),
            PlayerEvent::EofReached(true),
        ],
        ..Default::default()
    });
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    assert_eq!(
        runner.model.status,
        Status::Preparing(Stage::ResolvingSource)
    );
    resolve(&mut runner).await;
    assert_eq!(runner.model.status, Status::Ended);
    runner.control(Command::Seek(0.0)).await;
    runner.control(Command::SetPaused(false)).await;
    assert_eq!(runner.model.status, Status::Ready);
    assert!(!runner.model.paused);
    assert!(lock(&backend.log).ends_with(&["seek:0".into(), "pause:false".into()]));
    runner.control(Command::Stop).await;
    assert_eq!(
        *lock(&progress.calls),
        [
            "begin:0",
            "sample:1",
            "sample:12",
            "finish",
            "seek:0",
            "sample:0",
            "stop"
        ]
    );
}
#[tokio::test]
async fn error_then_retry_resumes_and_preserves_latch() {
    let (mut runner, backend, _) = setup();
    lock(&backend.scripts).push_back(Script {
        events: vec![
            PlayerEvent::Duration(Some(600.0)),
            PlayerEvent::TimePos(Some(42.0)),
            PlayerEvent::PlaybackRestart,
            PlayerEvent::Error(panorama_mpv::MpvError::Loading),
            PlayerEvent::TimePos(None),
        ],
        ..Default::default()
    });
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    resolve(&mut runner).await;
    assert_eq!(
        runner.model.status,
        Status::Error(PlaybackError::SourceUnavailable)
    );
    runner.control(Command::Retry).await;
    assert!(!runner.model.initial_preparing());
    resolve(&mut runner).await;
    assert_eq!(runner.model.status, Status::Ready);
    assert_eq!(
        lock(&backend.log)
            .iter()
            .filter(|entry| entry.as_str() == "load@42")
            .count(),
        1
    );
}
#[tokio::test]
async fn initial_error_and_resolver_failure_are_retryable() {
    let (mut runner, backend, _) = setup();
    lock(&backend.scripts).push_back(Script {
        error: Some(PlaybackError::Runtime(
            crate::playback::runtime::RuntimeProblem::Missing,
        )),
        ..Default::default()
    });
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    resolve(&mut runner).await;
    assert_eq!(
        runner.model.status,
        Status::Error(PlaybackError::Runtime(
            crate::playback::runtime::RuntimeProblem::Missing
        ))
    );
    runner.control(Command::Retry).await;
    resolve(&mut runner).await;
    assert_eq!(runner.model.status, Status::Ready);
}
#[tokio::test]
async fn switch_mid_resolve_drops_stale_result() {
    let (mut runner, backend, _) = setup();
    lock(&backend.scripts).extend([
        Script {
            delay: Duration::from_millis(20),
            ignore_cancel: true,
            ..Default::default()
        },
        Script::default(),
    ]);
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    assert!(futures::poll!(runner.pending.next()).is_pending());
    runner
        .control(Command::SwitchSource(SourceRef {
            group: 0,
            stream: 1,
        }))
        .await;
    resolve(&mut runner).await;
    assert_eq!(runner.model.source.stream, 1);
    let (generation, result) = runner.pending.next().await.unwrap();
    runner.opened(generation, result).await;
    assert_eq!(runner.model.status, Status::Ready);
    assert_eq!(
        *lock(&backend.log),
        ["load@0", "mpv stop", "session close", "player close"]
    );
}
#[tokio::test]
async fn stop_closes_mpv_session_player_in_order() {
    let (mut runner, backend, _) = setup();
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    resolve(&mut runner).await;
    runner.control(Command::Stop).await;
    assert_eq!(
        *lock(&backend.log),
        ["load", "mpv stop", "session close", "player close"]
    );
    assert_eq!(runner.model.status, Status::Idle);
}
#[tokio::test]
async fn resume_opens_the_file_at_its_position() {
    let (mut runner, backend, _) = setup();
    lock(&backend.scripts).push_back(Script {
        events: vec![
            PlayerEvent::Duration(None),
            PlayerEvent::Duration(Some(600.0)),
            PlayerEvent::Duration(Some(600.0)),
            PlayerEvent::TimePos(Some(90.0)),
        ],
        ..Default::default()
    });
    let mut selection = selection();
    selection.start = StartMode::Resume(90.0);
    runner.control(Command::Headless(Box::new(selection))).await;
    resolve(&mut runner).await;
    assert_eq!(*lock(&backend.log), ["load@90"]);
}
#[tokio::test]
async fn controls_report_seek_and_preserve_audio_state() {
    let (mut runner, backend, progress) = setup();
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    resolve(&mut runner).await;
    for command in [
        Command::Seek(30.0),
        Command::SeekRelative(-10.0),
        Command::TogglePause,
        Command::SetVolume(255),
        Command::SetMuted(true),
        Command::SetAudioDelay(-150),
        Command::SelectAudio(2),
        Command::SelectSubtitle(None),
        Command::SelectSubtitle(Some(3)),
        Command::Seek(f64::NAN),
    ] {
        runner.control(command).await;
    }
    assert_eq!(
        (runner.model.volume, runner.model.muted, runner.model.paused),
        (100, true, true)
    );
    assert!(
        lock(&progress.calls)
            .windows(2)
            .any(|pair| pair == ["seek:30", "seek:20"])
    );
    assert!(!lock(&progress.calls).contains(&"seek:0".into()));
    assert!(lock(&backend.log).contains(&"audio:2".into()));
    assert!(lock(&backend.log).contains(&"audio-delay:-150".into()));
    runner.control(Command::Retry).await;
    resolve(&mut runner).await;
    assert_eq!((runner.model.volume, runner.model.muted), (100, true));
}
#[tokio::test]
async fn set_speed_is_clamped() {
    let (mut runner, backend, _progress) = setup();
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    resolve(&mut runner).await;
    for speed in [2.0, 0.5, 1.05] {
        runner.control(Command::SetSpeed(speed)).await;
    }
    let log = lock(&backend.log).clone();
    assert_eq!(
        log.iter()
            .filter(|line| line.starts_with("speed:"))
            .collect::<Vec<_>>(),
        ["speed:1.1", "speed:0.9", "speed:1.05"]
    );
}
#[tokio::test]
async fn set_speed_ignores_nan() {
    let (mut runner, backend, _progress) = setup();
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    resolve(&mut runner).await;
    runner.control(Command::SetSpeed(f64::NAN)).await;
    runner.control(Command::SetSpeed(f64::INFINITY)).await;
    assert!(
        !lock(&backend.log)
            .iter()
            .any(|line| line.starts_with("speed:"))
    );
}
#[tokio::test]
async fn speed_resets_on_new_source() {
    let (mut runner, backend, _progress) = setup();
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    resolve(&mut runner).await;
    runner.control(Command::SetSpeed(1.05)).await;
    runner.control(Command::Retry).await;
    resolve(&mut runner).await;
    let log = lock(&backend.log).clone();
    let loads = log
        .iter()
        .rposition(|line| line.starts_with("load"))
        .unwrap();
    assert!(log[..loads].contains(&"speed:1.05".into()));
    assert!(!log[loads..].iter().any(|line| line.starts_with("speed:")));
    runner.control(Command::Stop).await;
    assert!(runner.active.is_none());
}
/// A preload yet to begin when Play starts would open the same film twice.
#[tokio::test]
async fn playing_calls_off_a_preload_yet_to_begin_and_never_preloads_what_plays() {
    let (mut runner, backend, _progress) = setup();
    let preload = |url: &str| Command::Preload {
        source: panorama_core::media::fetch::MediaSource::new(url).unwrap(),
        resuming: false,
    };
    let asked = |at: usize| lock(&backend.preloads)[at].1.is_cancelled();
    runner.control(preload("https://a.invalid/1")).await;
    runner.control(preload("https://a.invalid/2")).await;
    assert!(asked(0), "only the latest guess counts");
    assert!(!asked(1));
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    assert!(asked(1));
    let playing = selection();
    let Ok(crate::playback::source::ResolvedSource::Http(playing)) =
        crate::playback::source::resolve(playing.selected().unwrap())
    else {
        panic!("a link");
    };
    runner.control(preload(playing.as_str())).await;
    assert_eq!(lock(&backend.preloads).len(), 2);
    runner.control(preload("https://a.invalid/next")).await;
    assert_eq!(lock(&backend.preloads).len(), 3);
    runner.control(Command::CancelPreload).await;
    assert!(asked(2), "a party started before it began");
    runner.control(Command::Stop).await;
}
#[tokio::test]
async fn channel_host_bridge_runs_without_gpui() {
    let backend = Arc::new(FakeBackend::new(Some(FixtureState::Ready)));
    let mut host = PlaybackHost::with_backend(
        &tokio::runtime::Handle::current(),
        backend,
        Arc::new(RecordingProgress::default()),
        (Reports::default(), Kind::Film),
    );
    let mut events = host.events().unwrap();
    host.send(Command::Headless(Box::new(selection())));
    tokio::time::timeout(Duration::from_secs(1), async {
        while let Some(event) = events.next().await {
            if matches!(event, HostEvent::Mpv(PlayerEvent::TimePos(Some(_)))) {
                break;
            }
        }
    })
    .await
    .unwrap();
    host.send(Command::Stop);
}

/// One whole play, with a made-up secret in every field an addon or a provider controls.
#[tokio::test]
async fn a_play_is_reported_through_its_fallback_without_what_it_played() {
    use crate::playback::report::tests::{SECRETS, assert_clean};
    let (mut runner, backend, _) = setup();
    let mut selection = selection();
    let secret = SECRETS.join(" ");
    selection.film.name = secret.clone();
    selection.film.id = secret.clone();
    selection.video_id = secret.clone();
    for group in Arc::make_mut(&mut selection.groups) {
        group.name = secret.clone();
        if let panorama_core::addons::StreamState::Ready(streams) = &mut group.state {
            for stream in streams {
                stream.title = Some(secret.clone());
                stream.description = Some(secret.clone());
            }
        }
    }
    lock(&backend.scripts).extend([
        Script {
            error: Some(PlaybackError::SourceExpired),
            ..Default::default()
        },
        Script::default(),
    ]);
    runner.control(Command::Headless(Box::new(selection))).await;
    resolve(&mut runner).await;
    runner.fall_back().await;
    resolve(&mut runner).await;
    runner.poll_stats();
    let text = runner.reports.0.report(None).text();
    assert_clean(&text);
    let (second, first) = text.split_once("\nPlay 1\n").unwrap();
    assert!(first.contains("Result: Source expired"), "{first}");
    assert!(second.contains("continuing the play before it"), "{second}");
    assert!(second.contains("Result: Still open"), "{second}");
    assert!(second.contains("first picture inferred"), "{second}");
    runner.control(Command::Stop).await;
    let text = runner.reports.0.report(None).text();
    assert!(text.contains("Result: Closed before the end"), "{text}");
}

/// A source that fails while another is left is not an error report; the last one is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_play_that_ran_out_of_sources_is_sent_as_an_error() {
    use crate::{
        error_reporting::tests::{Capture, ERRORS},
        playback::report::{
            Reports,
            tests::{SECRETS, assert_clean},
        },
    };
    let capture = Capture::start();
    let (mut runner, backend, _) = setup();
    runner.reports.0 = Reports::new(capture.reporting(ERRORS));
    let mut selection = selection();
    selection.film.name = SECRETS.join(" ");
    selection.film.id = SECRETS.join(" ");
    for _ in 0..8 {
        lock(&backend.scripts).push_back(Script {
            error: Some(PlaybackError::SourceUnavailable),
            ..Default::default()
        });
    }
    runner.control(Command::Headless(Box::new(selection))).await;
    resolve(&mut runner).await;
    assert!(runner.fallback_due.is_some());
    capture.reports(0);
    while runner.fallback_due.is_some() {
        runner.fall_back().await;
        resolve(&mut runner).await;
    }
    let report = capture.reports(1).remove(0);
    assert_eq!(report["tags"]["cause"], "source unavailable");
    assert_clean(&capture.bodies()[0]);
}

#[path = "host_regression_tests.rs"]
mod regression;

#[path = "host_property_tests.rs"]
mod property;

#[path = "host_torrent_tests.rs"]
mod torrent;

#[tokio::test]
async fn subtitle_and_output_setup_replay_onto_every_new_player() {
    use super::super::{
        output::{self, PlaybackSettings},
        subtitle_prefs::SubtitlePreferences,
        subtitle_render::{Renderer, SubtitleSetup},
    };
    let (mut runner, backend, _) = setup();
    let prefs = SubtitlePreferences {
        delay: 1.5,
        ..Default::default()
    };
    let output = output::properties(
        &PlaybackSettings::default(),
        true,
        output::Situation::default(),
    );
    // Settings sent before any player exists are held, not lost.
    runner
        .control(Command::Subtitles(Box::new(SubtitleSetup::new(
            &prefs,
            Renderer::Gpui,
        ))))
        .await;
    runner.control(Command::Output(output.clone())).await;
    assert!(lock(&backend.log).is_empty());
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    resolve(&mut runner).await;
    let first = lock(&backend.log).clone();
    let names = output
        .iter()
        .map(|(name, _)| *name)
        .collect::<Vec<_>>()
        .join(",");
    assert_eq!(
        first,
        [
            "load".to_owned(),
            format!("output:{names}"),
            "subtitles:gpui:1.5".to_owned()
        ],
        "output first, then the subtitles, right after load"
    );
    // A later change reaches the live player and is remembered for the next one.
    let bitmap = SubtitleSetup::new(
        &prefs,
        Renderer::Mpv(super::super::subtitle_render::Limitation::Bitmap),
    );
    runner.control(Command::Subtitles(Box::new(bitmap))).await;
    assert_eq!(
        lock(&backend.log).last().map(String::as_str),
        Some("subtitles:mpv:1.5")
    );
    runner
        .control(Command::SwitchSource(SourceRef {
            group: 0,
            stream: 1,
        }))
        .await;
    resolve(&mut runner).await;
    let log = lock(&backend.log).clone();
    let second_load = log
        .iter()
        .rposition(|label| label.starts_with("load"))
        .expect("second load");
    assert_eq!(
        &log[second_load + 1..second_load + 3],
        [format!("output:{names}"), "subtitles:mpv:1.5".to_owned()],
        "the newest setup replays onto the second player"
    );
}
#[tokio::test]
async fn a_failing_source_falls_back_to_the_next_before_the_first_frame() {
    // `SourceNotReady` is an addon answering with a "downloading" clip instead of the film.
    for error in [PlaybackError::SourceExpired, PlaybackError::SourceNotReady] {
        let (mut runner, backend, _) = setup();
        lock(&backend.scripts).extend([
            Script {
                error: Some(error),
                ..Default::default()
            },
            Script::default(),
        ]);
        runner
            .control(Command::Headless(Box::new(selection())))
            .await;
        resolve(&mut runner).await;
        assert_eq!(runner.fallback_due, Some(error));
        runner.fall_back().await;
        assert_eq!(runner.model.source.stream, 1);
        assert!(runner.model.falling_back);
        resolve(&mut runner).await;
        assert!(runner.fallback_due.is_none());
        assert_eq!(runner.model.status, Status::Ready);
    }
}
#[tokio::test]
async fn a_guests_failing_source_moves_only_to_the_hosts_own_file() {
    let torrent = |hash: &str| PartyRelease {
        cached: None,
        addon: "com.host".into(),
        torrent: Some(panorama_core::party::TorrentRef {
            info_hash: hash.into(),
            file_idx: Some(0),
        }),
        label: "Film".into(),
        binge_group: None,
        file_name: None,
        file_size: None,
    };
    let hash = "0123456789abcdef0123456789abcdef01234567";
    for (host, source) in [(torrent(hash), 2), (torrent(&hash.replace('0', "f")), 0)] {
        let (mut runner, backend, _) = setup();
        lock(&backend.scripts).push_back(Script {
            error: Some(PlaybackError::SourceExpired),
            ..Default::default()
        });
        let mut selection = selection();
        if let panorama_core::addons::StreamState::Ready(streams) =
            &mut Arc::make_mut(&mut selection.groups)[0].state
        {
            let mut copy = streams[0].clone();
            let stream = serde_json::json!({ "infoHash": hash, "fileIdx": 0 });
            copy.stream = serde_json::from_value(stream).unwrap();
            streams.push(copy);
        }
        runner.control(Command::Party(Some(host))).await;
        runner.control(Command::Headless(Box::new(selection))).await;
        resolve(&mut runner).await;
        runner.fall_back().await;
        // The look-alike at 1 is never tried; with no file of the host's, the failure shows.
        assert_eq!(runner.model.source.stream, source);
        assert_eq!(matches!(runner.model.status, Status::Error(_)), source == 0);
    }
}
#[tokio::test]
async fn fallback_shows_the_error_once_every_source_failed() {
    let (mut runner, backend, _) = setup();
    for _ in 0..2 {
        lock(&backend.scripts).push_back(Script {
            error: Some(PlaybackError::SourceUnavailable),
            ..Default::default()
        });
    }
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    resolve(&mut runner).await;
    runner.fall_back().await;
    resolve(&mut runner).await;
    runner.fall_back().await;
    assert_eq!(
        runner.model.status,
        Status::Error(PlaybackError::SourceUnavailable)
    );
    assert!(runner.pending.is_empty());
}
#[tokio::test]
async fn a_failure_after_the_first_frame_is_shown_not_skipped() {
    let (mut runner, backend, _) = setup();
    lock(&backend.scripts).push_back(Script {
        events: vec![
            PlayerEvent::Duration(Some(600.0)),
            PlayerEvent::TimePos(Some(42.0)),
            PlayerEvent::Error(panorama_mpv::MpvError::Loading),
        ],
        ..Default::default()
    });
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    resolve(&mut runner).await;
    runner.fall_back().await;
    assert_eq!(runner.model.source.stream, 0);
    assert_eq!(
        runner.model.status,
        Status::Error(PlaybackError::SourceUnavailable)
    );
}

#[tokio::test]
async fn the_films_subtitle_files_reach_every_source_and_not_the_next_film() {
    let (mut runner, backend, _) = setup();
    let file = |lang: &str| panorama_core::addons::SubtitleSource {
        url: format!("https://subs.test/{lang}.srt").parse().unwrap(),
        lang: lang.into(),
        addon: "OpenSubtitles".into(),
    };
    let mut first = selection();
    first.subtitles = vec![file("eng"), file("ind")];
    runner.control(Command::Headless(Box::new(first))).await;
    resolve(&mut runner).await;
    assert!(lock(&backend.log).contains(&"add-subtitles:eng,ind".to_owned()));
    // The next source of the same film gets them again.
    runner
        .control(Command::SwitchSource(SourceRef {
            group: 0,
            stream: 1,
        }))
        .await;
    resolve(&mut runner).await;
    let log = lock(&backend.log).clone();
    let second_load = log
        .iter()
        .rposition(|label| label.starts_with("load"))
        .unwrap();
    assert!(log[second_load..].contains(&"add-subtitles:eng,ind".to_owned()));
    // Another film without files adds none.
    lock(&backend.log).clear();
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    resolve(&mut runner).await;
    assert!(
        !lock(&backend.log)
            .iter()
            .any(|label| label.starts_with("add-subtitles"))
    );
}

#[tokio::test]
async fn subtitle_files_that_arrive_after_play_starts_join_it_and_every_retry() {
    let (mut runner, backend, _) = setup();
    let file = |lang: &str| panorama_core::addons::SubtitleSource {
        url: format!("https://subs.test/{lang}.srt").parse().unwrap(),
        lang: lang.into(),
        addon: "OpenSubtitles".into(),
    };
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    // Still resolving: nothing is lost before a player exists.
    runner
        .control(Command::AddSubtitles(vec![file("eng")]))
        .await;
    resolve(&mut runner).await;
    assert!(lock(&backend.log).contains(&"add-subtitles:eng".to_owned()));
    // Arriving mid-play, they go straight to the player.
    runner
        .control(Command::AddSubtitles(vec![file("ind")]))
        .await;
    assert_eq!(
        lock(&backend.log).last().map(String::as_str),
        Some("add-subtitles:ind")
    );
    runner.control(Command::Retry).await;
    resolve(&mut runner).await;
    assert!(lock(&backend.log).contains(&"add-subtitles:eng,ind".to_owned()));
}
#[tokio::test]
async fn listening_carries_over_to_the_next_source_until_it_is_turned_off() {
    let (mut runner, backend, _) = setup();
    let heard = |backend: &FakeBackend| {
        let mut log = lock(&backend.log);
        let heard: Vec<String> = log
            .iter()
            .filter(|l| l.contains("listen"))
            .cloned()
            .collect();
        log.clear();
        heard
    };
    for expected in [vec!["listen:true"], vec!["listen:true"]] {
        runner.control(Command::Listen(true)).await;
        lock(&backend.log).clear();
        runner
            .control(Command::Headless(Box::new(selection())))
            .await;
        resolve(&mut runner).await;
        assert_eq!(heard(&backend), expected);
    }
    runner.control(Command::Listen(false)).await;
    assert_eq!(heard(&backend), ["listen:false"]);
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    resolve(&mut runner).await;
    assert!(heard(&backend).is_empty());
}

fn video(selected: bool) -> PlayerEvent {
    PlayerEvent::TrackList(vec![panorama_mpv::Track {
        id: 1,
        kind: panorama_mpv::TrackKind::Video,
        title: None,
        lang: None,
        codec: None,
        default: false,
        forced: false,
        external: false,
        source: None,
        dolby_vision_profile: None,
        hearing_impaired: false,
        selected,
    }])
}

fn refused() -> Script {
    Script {
        refused: Some(PlaybackError::VideoOutput),
        ..Default::default()
    }
}

fn setups(backend: &FakeBackend) -> Vec<String> {
    lock(&backend.log)
        .iter()
        .filter(|line| line.starts_with("setup") || line.starts_with("load"))
        .cloned()
        .collect()
}

async fn recover(runner: &mut Runner) {
    let trouble = runner.trouble.take().expect("trouble");
    runner.recover(trouble).await;
}

#[tokio::test]
async fn a_renderer_that_cannot_open_is_replaced_at_the_same_spot_once() {
    let (mut runner, backend, _) = setup();
    lock(&backend.scripts).extend([
        refused(),
        Script {
            events: vec![
                PlayerEvent::VideoOutput(Some("gpu".into())),
                video(true),
                PlayerEvent::TimePos(Some(42.0)),
                PlayerEvent::PlaybackRestart,
            ],
            ..Default::default()
        },
    ]);
    let mut selection = selection();
    selection.start = StartMode::Resume(42.0);
    runner.control(Command::Headless(Box::new(selection))).await;
    runner.control(Command::SetPaused(true)).await;
    resolve(&mut runner).await;
    recover(&mut runner).await;
    assert!(runner.model.paused, "still paused in the new player");
    resolve(&mut runner).await;
    assert_eq!(
        setups(&backend),
        ["load@42", "setup:gpu:hardware", "load@42"]
    );
    assert_eq!(runner.model.status, Status::Ready);
    assert_eq!(runner.fallbacks, 0, "the source was never at fault");
    assert!(!runner.model.falling_back);
    assert_eq!(
        *lock(&backend.failed),
        [crate::performance::Renderer::GpuNext]
    );
}

#[tokio::test]
async fn a_renderer_that_failed_after_drawing_is_not_remembered() {
    let (mut runner, backend, _) = setup();
    let drawn = vec![
        PlayerEvent::VideoOutput(Some("gpu-next".into())),
        video(true),
        PlayerEvent::TimePos(Some(42.0)),
        PlayerEvent::PlaybackRestart,
    ];
    let mut fails = drawn.clone();
    fails.push(PlayerEvent::Error(panorama_mpv::MpvError::VideoOutput));
    lock(&backend.scripts).extend([fails, drawn].map(|events| Script {
        events,
        ..Default::default()
    }));
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    resolve(&mut runner).await;
    recover(&mut runner).await;
    resolve(&mut runner).await;
    assert_eq!(setups(&backend), ["load", "setup:gpu:hardware", "load@42"]);
    assert!(lock(&backend.failed).is_empty());
}

#[tokio::test]
async fn two_failed_renderers_say_so_instead_of_trying_every_source() {
    let (mut runner, backend, _) = setup();
    lock(&backend.scripts).extend([refused(), refused()]);
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    for _ in 0..2 {
        resolve(&mut runner).await;
        recover(&mut runner).await;
    }
    assert_eq!(
        runner.model.status,
        Status::Error(PlaybackError::VideoOutput)
    );
    assert!(runner.active.is_none() && runner.pending.is_empty());
    assert!(runner.fallback_due.is_none());
    assert!(lock(&backend.failed).is_empty());
    // Retry starts over.
    runner.control(Command::Retry).await;
    resolve(&mut runner).await;
    assert_eq!(runner.model.status, Status::Ready);
}

#[tokio::test(start_paused = true)]
async fn a_hanging_decoder_gives_way_to_software_and_the_renderer_stays() {
    let (mut runner, backend, _) = setup();
    let stuck = || Script {
        events: vec![
            PlayerEvent::VideoOutput(Some("gpu-next".into())),
            video(true),
            PlayerEvent::DemuxerCacheState(panorama_mpv::CacheState {
                buffered_seconds: Some(30.0),
                ..Default::default()
            }),
        ],
        ..Default::default()
    };
    lock(&backend.scripts).extend([stuck(), stuck(), stuck()]);
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    for _ in 0..2 {
        resolve(&mut runner).await;
        runner.poll_stats();
        assert_eq!(runner.trouble, None);
        tokio::time::advance(Duration::from_secs(13)).await;
        runner.poll_stats();
        recover(&mut runner).await;
    }
    resolve(&mut runner).await;
    tokio::time::advance(Duration::from_secs(13)).await;
    runner.poll_stats();
    assert_eq!(runner.trouble, None, "nothing is left to change");
    assert_eq!(backend.hung.load(std::sync::atomic::Ordering::Relaxed), 0);
    assert_eq!(
        setups(&backend),
        [
            "load",
            "setup:gpu-next:software",
            "load",
            "setup:gpu:hardware",
            "load"
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn software_decoding_that_ends_a_hang_is_remembered() {
    let (mut runner, backend, _) = setup();
    let opened = vec![
        PlayerEvent::VideoOutput(Some("gpu-next".into())),
        video(true),
        PlayerEvent::DemuxerCacheState(panorama_mpv::CacheState {
            buffered_seconds: Some(30.0),
            ..Default::default()
        }),
    ];
    let mut draws = opened.clone();
    draws.extend([
        PlayerEvent::TimePos(Some(1.0)),
        PlayerEvent::PlaybackRestart,
    ]);
    lock(&backend.scripts).extend([opened, draws].map(|events| Script {
        events,
        ..Default::default()
    }));
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    resolve(&mut runner).await;
    runner.poll_stats();
    tokio::time::advance(Duration::from_secs(13)).await;
    runner.poll_stats();
    recover(&mut runner).await;
    resolve(&mut runner).await;
    assert_eq!(backend.hung.load(std::sync::atomic::Ordering::Relaxed), 1);
    assert!(lock(&backend.failed).is_empty());
}

#[tokio::test]
async fn a_restarted_graphics_driver_reopens_at_the_same_spot_until_it_keeps_happening() {
    let (mut runner, backend, _) = setup();
    let lost = || Script {
        events: vec![
            PlayerEvent::VideoOutput(Some("gpu-next".into())),
            video(true),
            PlayerEvent::TimePos(Some(42.0)),
            PlayerEvent::PlaybackRestart,
            PlayerEvent::DeviceLost,
        ],
        ..Default::default()
    };
    lock(&backend.scripts).extend([lost(), lost(), lost(), lost()]);
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    runner.control(Command::SetPaused(true)).await;
    for _ in 0..3 {
        resolve(&mut runner).await;
        assert_eq!(runner.trouble, Some(Trouble::DeviceLost));
        recover(&mut runner).await;
        assert!(runner.model.paused, "still paused in the new player");
    }
    resolve(&mut runner).await;
    assert_eq!(setups(&backend), ["load", "load@42", "load@42", "load@42"]);
    assert_eq!(runner.fallbacks, 0, "the source was never at fault");
    assert!(lock(&backend.failed).is_empty());
    recover(&mut runner).await;
    assert_eq!(
        runner.model.status,
        Status::Error(PlaybackError::VideoOutput)
    );
    // Retry starts over.
    runner.control(Command::Retry).await;
    resolve(&mut runner).await;
    assert_eq!(runner.model.status, Status::Ready);
}

#[tokio::test]
async fn a_driver_restart_after_the_end_replaces_the_player_once_it_is_wanted() {
    for (command, load) in [
        (Command::Seek(0.0), "load"),
        (Command::Seek(5.0), "load@5"),
        (Command::SetPaused(false), "load@12"),
    ] {
        let (mut runner, backend, _) = setup();
        lock(&backend.scripts).push_back(Script {
            events: vec![
                PlayerEvent::Duration(Some(13.0)),
                PlayerEvent::TimePos(Some(12.0)),
                PlayerEvent::Pause(true),
                PlayerEvent::EofReached(true),
                PlayerEvent::DeviceLost,
            ],
            ..Default::default()
        });
        runner
            .control(Command::Headless(Box::new(selection())))
            .await;
        resolve(&mut runner).await;
        assert_eq!(runner.model.status, Status::Ended);
        assert_eq!(runner.trouble, None, "nothing reopens until asked");
        runner.control(command).await;
        assert_eq!(runner.trouble, Some(Trouble::DeviceLost));
        recover(&mut runner).await;
        resolve(&mut runner).await;
        assert_eq!(setups(&backend), ["load", load]);
    }
}

#[tokio::test]
async fn a_driver_restart_before_the_first_frame_saves_no_fallback() {
    let (mut runner, backend, _) = setup();
    let output = || PlayerEvent::VideoOutput(Some("gpu-next".into()));
    lock(&backend.scripts).extend(
        [
            vec![output(), video(true), PlayerEvent::DeviceLost],
            vec![PlayerEvent::Error(panorama_mpv::MpvError::VideoOutput)],
            vec![
                output(),
                video(true),
                PlayerEvent::TimePos(Some(1.0)),
                PlayerEvent::PlaybackRestart,
            ],
        ]
        .map(|events| Script {
            events,
            ..Default::default()
        }),
    );
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    for _ in 0..2 {
        resolve(&mut runner).await;
        recover(&mut runner).await;
    }
    resolve(&mut runner).await;
    assert_eq!(runner.model.status, Status::Ready);
    assert!(lock(&backend.failed).is_empty());
    assert_eq!(backend.hung.load(std::sync::atomic::Ordering::Relaxed), 0);
}

#[tokio::test]
async fn waiting_out_an_outage_shows_as_reconnecting_until_data_flows_and_never_as_a_failure() {
    let (mut runner, backend, _) = setup();
    let outage = Arc::new(std::sync::atomic::AtomicBool::new(false));
    lock(&backend.scripts).push_back(Script {
        events: vec![
            PlayerEvent::Duration(Some(600.0)),
            PlayerEvent::TimePos(Some(41.0)),
            PlayerEvent::TimePos(Some(42.0)),
            PlayerEvent::PlaybackRestart,
        ],
        reconnecting: outage.clone(),
        ..Default::default()
    });
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    resolve(&mut runner).await;
    runner.poll_stats();
    assert!(!runner.model.reconnecting);
    outage.store(true, std::sync::atomic::Ordering::SeqCst);
    runner.poll_stats();
    assert!(runner.model.reconnecting);
    assert_eq!(runner.model.status, Status::Ready);
    outage.store(false, std::sync::atomic::Ordering::SeqCst);
    runner.poll_stats();
    assert!(!runner.model.reconnecting);
    outage.store(true, std::sync::atomic::Ordering::SeqCst);
    runner.poll_stats();
    runner.control(Command::Stop).await;
    assert!(!runner.model.reconnecting);
}
#[tokio::test]
async fn try_another_source_moves_on_from_where_playback_is() {
    let (mut runner, backend, _) = setup();
    lock(&backend.scripts).extend([
        Script {
            events: vec![
                PlayerEvent::Duration(Some(600.0)),
                PlayerEvent::TimePos(Some(41.0)),
                PlayerEvent::TimePos(Some(42.0)),
                PlayerEvent::PlaybackRestart,
            ],
            ..Default::default()
        },
        Script::default(),
    ]);
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    resolve(&mut runner).await;
    let first = runner.model.source;
    runner.control(Command::NextSource).await;
    resolve(&mut runner).await;
    assert_ne!(runner.model.source, first);
    assert!(lock(&backend.log).contains(&"load@42".to_string()));
    assert_eq!(runner.model.status, Status::Ready);
}

/// A film at 42 seconds whose link the host has refused for good.
fn dead_at_42() -> Script {
    Script {
        events: vec![
            PlayerEvent::Duration(Some(600.0)),
            PlayerEvent::TimePos(Some(41.0)),
            PlayerEvent::TimePos(Some(42.0)),
            PlayerEvent::PlaybackRestart,
        ],
        link_dead: Arc::new(true.into()),
        ..Default::default()
    }
}

#[tokio::test]
async fn a_dead_link_carries_the_film_on_from_the_next_source_where_it_was() {
    let (mut runner, backend, _) = setup();
    lock(&backend.scripts).extend([dead_at_42(), Script::default()]);
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    resolve(&mut runner).await;
    let first = runner.model.source;
    runner.control(Command::SetPaused(true)).await;
    runner.poll_stats();
    assert!(runner.link_dead);
    runner.move_on().await;
    assert!(runner.model.falling_back);
    resolve(&mut runner).await;
    assert_ne!(runner.model.source, first);
    assert!(lock(&backend.log).contains(&"load@42".to_string()));
    assert_eq!(runner.model.status, Status::Ready);
    assert!(runner.model.paused, "the viewer's pause holds");
    runner.poll_stats();
    assert!(!runner.link_dead);
}

#[tokio::test]
async fn a_pause_holds_when_the_source_after_a_dead_link_fails_too() {
    let (mut runner, backend, _) = setup();
    lock(&backend.scripts).extend([
        dead_at_42(),
        // mpv says at once that it isn't waiting for data, which is no sign of a picture.
        Script {
            events: vec![
                PlayerEvent::PausedForCache(false),
                PlayerEvent::Error(panorama_mpv::MpvError::Loading),
            ],
            ..Default::default()
        },
        Script::default(),
    ]);
    let mut selection = selection();
    if let panorama_core::addons::StreamState::Ready(streams) =
        &mut Arc::make_mut(&mut selection.groups)[0].state
    {
        streams.push(streams[0].clone());
    }
    runner.control(Command::Headless(Box::new(selection))).await;
    resolve(&mut runner).await;
    runner.control(Command::SetPaused(true)).await;
    runner.poll_stats();
    runner.move_on().await;
    resolve(&mut runner).await;
    assert_eq!(runner.fallback_due, Some(PlaybackError::SourceUnavailable));
    runner.fall_back().await;
    resolve(&mut runner).await;
    assert_eq!(runner.tried.len(), 3);
    assert_eq!(runner.model.status, Status::Ready);
    assert!(runner.model.paused && runner.pause_wanted);
    assert!(lock(&backend.log).contains(&"load@42".to_string()));
}

#[tokio::test]
async fn a_dead_link_stays_with_its_source_in_a_party_or_with_nowhere_to_go() {
    let (mut runner, backend, _) = setup();
    lock(&backend.scripts).push_back(dead_at_42());
    runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    resolve(&mut runner).await;
    runner.control(Command::InParty(true)).await;
    runner.poll_stats();
    assert!(!runner.link_dead, "everyone in a party watches one file");
    runner.control(Command::InParty(false)).await;
    while let Some(source) = runner.next_source() {
        runner.tried.push(source);
    }
    runner.poll_stats();
    assert!(!runner.link_dead);
    assert_eq!(runner.model.status, Status::Ready);
}

/// Lets the runner work until it has nothing left to do at this moment.
async fn quiet() {
    for _ in 0..32 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn an_idle_player_is_left_alone_and_its_events_are_taken_at_once() {
    use std::sync::atomic::Ordering;
    let (runner, backend, _) = setup();
    let (commands, incoming) = tokio::sync::mpsc::unbounded_channel();
    let running = tokio::spawn(runner.run(incoming));
    let send = |command| commands.send(command).ok().unwrap();
    let (events, mut heard) = mpsc::unbounded();
    send(Command::Attach(events));
    send(Command::Headless(Box::new(selection())));
    send(Command::SetPaused(true));
    tokio::time::sleep(Duration::from_secs(2)).await;
    // A minute of a paused film: once a second, where it was a hundred times.
    let before = backend.asked.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(60)).await;
    let asked = backend.asked.load(Ordering::SeqCst) - before;
    assert!((55..=62).contains(&asked), "asked {asked} times");
    // Between two of those, an event is taken as soon as the player tells of it.
    tokio::time::sleep(Duration::from_millis(300)).await;
    while heard.try_recv().is_ok() {}
    lock(&backend.feed).push(PlayerEvent::TimePos(Some(9.0)));
    lock(&backend.wake).as_ref().unwrap().notify_one();
    tokio::time::sleep(LOOK_GAP).await;
    quiet().await;
    let took = std::iter::from_fn(|| heard.try_recv().ok())
        .any(|event| event == HostEvent::Mpv(PlayerEvent::TimePos(Some(9.0))));
    assert!(took);
    drop(commands);
    running.await.unwrap();
}
