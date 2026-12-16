//! Properties of the host runner's position tracking and source fallbacks, each guarding a fix.
use super::super::events::{MAX_FALLBACKS, MAX_LEAP};
use super::*;
use panorama_core::addons::StreamState;
use panorama_mpv::{EndReason, MpvError};
use proptest::prelude::*;

type Events = mpsc::UnboundedReceiver<HostEvent>;

struct Rig {
    runner: Runner,
    backend: Arc<FakeBackend>,
    progress: Arc<RecordingProgress>,
    events: Events,
}

fn rig() -> Rig {
    let backend = Arc::new(FakeBackend::new(None));
    let progress = Arc::new(RecordingProgress::default());
    let (sender, events) = mpsc::unbounded();
    Rig {
        runner: Runner::new(backend.clone(), progress.clone(), sender),
        backend,
        progress,
        events,
    }
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

/// The fixture's films with `count` copies of its first stream in the first addon.
fn selection_of(count: usize) -> PlaybackSelection {
    let mut selection = selection();
    if let StreamState::Ready(streams) = &mut Arc::make_mut(&mut selection.groups)[0].state {
        let first = streams[0].clone();
        streams.resize(count, first);
    }
    selection
}

fn frames(extra: Vec<PlayerEvent>) -> Script {
    let mut events = vec![
        PlayerEvent::Duration(Some(6_000.0)),
        PlayerEvent::TimePos(Some(10.0)),
        PlayerEvent::TimePos(Some(11.0)),
        PlayerEvent::PlaybackRestart,
    ];
    events.extend(extra);
    Script {
        events,
        ..Default::default()
    }
}

/// A film that has shown its first frames and moved, ready for commands.
async fn playing(rig: &mut Rig) {
    lock(&rig.backend.scripts).push_back(frames(vec![]));
    rig.runner
        .control(Command::Headless(Box::new(selection())))
        .await;
    resolve(&mut rig.runner).await;
    assert!(rig.runner.begun && rig.runner.model.advancing());
}

async fn deliver(rig: &mut Rig, events: impl IntoIterator<Item = PlayerEvent>) {
    lock(&rig.backend.feed).extend(events);
    rig.runner.tick().await;
}

fn loaded_at(backend: &FakeBackend) -> Option<String> {
    lock(&backend.log)
        .iter()
        .rev()
        .find(|entry| entry.starts_with("load"))
        .cloned()
}

fn drain(events: &mut Events) -> Vec<HostEvent> {
    let mut seen = vec![];
    while let Ok(event) = events.try_recv() {
        seen.push(event);
    }
    seen
}

fn failed(event: &HostEvent) -> bool {
    matches!(
        event,
        HostEvent::Failed(_)
            | HostEvent::Mpv(
                PlayerEvent::Error(_)
                    | PlayerEvent::EndFile {
                        reason: EndReason::Error(_),
                        ..
                    }
            )
    )
}

/// Positions mpv might report while playing: creeping, leaping or going back.
fn step() -> impl Strategy<Value = f64> {
    prop_oneof![
        5 => (0..=5).prop_map(f64::from),
        3 => (30..=2_000).prop_map(f64::from),
        2 => (-60..=0).prop_map(f64::from),
    ]
}

fn seconds() -> impl Strategy<Value = f64> {
    (0..=2_400u32).prop_map(|step| f64::from(step) * 2.5)
}

/// What can reach the runner while a seek has yet to land: the position the player was at, a
/// pause, new measurements.
#[derive(Clone, Debug)]
enum Late {
    Stale(f64),
    Pause(bool),
    Duration(f64),
    Cache(f64, f64),
    Stall(bool),
    Pressed(bool),
}

fn late() -> impl Strategy<Value = Late> {
    prop_oneof![
        4 => seconds().prop_map(Late::Stale),
        3 => any::<bool>().prop_map(Late::Pause),
        1 => seconds().prop_map(Late::Duration),
        2 => (seconds(), seconds()).prop_map(|(ahead, end)| Late::Cache(ahead, end)),
        1 => any::<bool>().prop_map(Late::Stall),
        2 => any::<bool>().prop_map(Late::Pressed),
    ]
}

async fn happens(rig: &mut Rig, late: &Late) {
    let event = match *late {
        Late::Stale(at) => PlayerEvent::TimePos(Some(at)),
        Late::Pause(paused) => PlayerEvent::Pause(paused),
        Late::Duration(seconds) => PlayerEvent::Duration(Some(seconds)),
        Late::Cache(ahead, end) => PlayerEvent::DemuxerCacheState(panorama_mpv::CacheState {
            buffered_seconds: Some(ahead),
            cache_end_seconds: Some(end),
            ..Default::default()
        }),
        Late::Stall(on) => PlayerEvent::PausedForCache(on),
        Late::Pressed(paused) => {
            rig.runner.control(Command::SetPaused(paused)).await;
            return;
        }
    };
    deliver(rig, [event]).await;
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        cases: 32,
        ..ProptestConfig::default()
    })]

    /// While a film plays, a position report far past the last one is a dying stream's end and
    /// leaves the resume point alone, so a retry reopens where it was (c285d9770).
    #[test]
    fn a_position_leap_never_moves_the_resume_point(steps in prop::collection::vec(step(), 1..12)) {
        block_on(async {
            let mut rig = rig();
            playing(&mut rig).await;
            for step in steps {
                let (before, time) = (rig.runner.position, rig.runner.model.time);
                let advancing = rig.runner.model.advancing();
                let at = (before + step).max(0.0);
                deliver(&mut rig, [PlayerEvent::TimePos(Some(at))]).await;
                if advancing {
                    prop_assert!(rig.runner.position <= before + MAX_LEAP);
                }
                if advancing && at > before + MAX_LEAP {
                    prop_assert_eq!(rig.runner.position, before);
                    prop_assert_eq!(rig.runner.model.time, time);
                }
            }
            let position = rig.runner.position;
            rig.runner.control(Command::Retry).await;
            resolve(&mut rig.runner).await;
            prop_assert_eq!(loaded_at(&rig.backend), Some(format!("load@{position}")));
            Ok(())
        })?;
    }

    /// Until a seek lands, saved progress and a retry go to the seek's target, not to the
    /// position the player still reports (8fd3285e3, 9f91993bd).
    #[test]
    fn progress_and_retry_follow_a_seek_before_it_lands(
        to in seconds(),
        happenings in prop::collection::vec(late(), 0..10),
    ) {
        block_on(async {
            let mut rig = rig();
            playing(&mut rig).await;
            rig.runner.control(Command::Seek(to)).await;
            let seen = lock(&rig.progress.calls).len();
            for happening in &happenings {
                happens(&mut rig, happening).await;
            }
            let calls = lock(&rig.progress.calls)[seen..].to_vec();
            let target = format!("sample:{to}");
            prop_assert!(calls.iter().all(|call| *call == target), "{calls:?}");
            rig.runner.control(Command::Retry).await;
            resolve(&mut rig.runner).await;
            prop_assert_eq!(loaded_at(&rig.backend), Some(format!("load@{to}")));
            Ok(())
        })?;
    }

    /// A refused seek puts the position back to where the first of the seeks before it left it
    /// (a8cdab609).
    #[test]
    fn a_refused_seek_leaves_the_position_where_it_was(
        creep in prop::collection::vec(1..=5u32, 0..6),
        jumps in prop::collection::vec(1..=900u32, 1..4),
        happenings in prop::collection::vec(late(), 0..6),
    ) {
        block_on(async {
            let mut rig = rig();
            playing(&mut rig).await;
            for by in creep {
                let at = rig.runner.position + f64::from(by);
                deliver(&mut rig, [PlayerEvent::TimePos(Some(at))]).await;
            }
            let before = rig.runner.position;
            for jump in jumps {
                rig.runner.control(Command::Seek(before + f64::from(jump))).await;
            }
            for happening in &happenings {
                if !matches!(happening, Late::Pressed(_)) {
                    happens(&mut rig, happening).await;
                }
            }
            deliver(&mut rig, [PlayerEvent::SeekRefused]).await;
            prop_assert_eq!(rig.runner.position, before);
            rig.runner.control(Command::Retry).await;
            resolve(&mut rig.runner).await;
            prop_assert_eq!(loaded_at(&rig.backend), Some(format!("load@{before}")));
            Ok(())
        })?;
    }
}

/// How one source of a film goes when it is tried.
#[derive(Clone, Copy, Debug)]
enum Source {
    /// mpv cannot open it: no frame, then an error.
    Dead(MpvError),
    EndsDead(MpvError),
    /// The proxy cannot reach it.
    Unreachable(PlaybackError),
    /// Shows its first frames, then the stream dies.
    DiesPlaying,
    Plays,
    /// A failure no other source avoids.
    Broken,
}

fn source() -> impl Strategy<Value = Source> {
    let error = || {
        prop_oneof![
            Just(MpvError::Loading),
            Just(MpvError::Demuxer),
            Just(MpvError::Output),
            Just(MpvError::NothingToPlay),
        ]
    };
    prop_oneof![
        4 => error().prop_map(Source::Dead),
        3 => error().prop_map(Source::EndsDead),
        2 => prop_oneof![
            Just(PlaybackError::Network),
            Just(PlaybackError::SourceExpired),
            Just(PlaybackError::NoPeers),
        ]
        .prop_map(Source::Unreachable),
        2 => Just(Source::DiesPlaying),
        1 => Just(Source::Plays),
        1 => Just(Source::Broken),
    ]
}

fn script_of(source: Source) -> Script {
    let end = |error| PlayerEvent::EndFile {
        reason: EndReason::Error(error),
        playlist_entry_id: 1,
    };
    match source {
        Source::Dead(error) => Script {
            events: vec![PlayerEvent::Error(error)],
            ..Default::default()
        },
        Source::EndsDead(error) => Script {
            events: vec![PlayerEvent::Duration(Some(600.0)), end(error)],
            ..Default::default()
        },
        Source::Unreachable(error) => Script {
            error: Some(error),
            ..Default::default()
        },
        Source::DiesPlaying => frames(vec![PlayerEvent::Error(MpvError::Loading)]),
        Source::Plays => frames(vec![]),
        Source::Broken => Script {
            error: Some(PlaybackError::Runtime(
                crate::playback::runtime::RuntimeProblem::Missing,
            )),
            ..Default::default()
        },
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        cases: 32,
        ..ProptestConfig::default()
    })]

    /// However sources fail, playback changes source at most MAX_FALLBACKS times, never goes
    /// back to one it tried, and never moves on once a picture has shown (9cd2316db, e1a3ddcb9).
    #[test]
    fn fallbacks_are_bounded_distinct_and_only_before_the_first_frame(
        sources in prop::collection::vec(source(), 1..9),
    ) {
        block_on(async {
            let mut rig = rig();
            lock(&rig.backend.scripts).extend(sources.iter().copied().map(script_of));
            rig.runner
                .control(Command::Headless(Box::new(selection_of(6))))
                .await;
            let mut order = vec![rig.runner.selection.as_ref().unwrap().source];
            loop {
                if rig.runner.pending.is_empty() {
                    break;
                }
                resolve(&mut rig.runner).await;
                if rig.runner.fallback_due.is_none() {
                    break;
                }
                prop_assert!(!rig.runner.begun, "fell back after a first frame");
                rig.runner.fall_back().await;
                order.push(rig.runner.selection.as_ref().unwrap().source);
                prop_assert!(order.len() <= 1 + usize::from(MAX_FALLBACKS), "{order:?}");
            }
            let mut distinct = order.clone();
            distinct.sort_by_key(|at| (at.group, at.stream));
            distinct.dedup();
            prop_assert_eq!(distinct.len(), order.len(), "{:?}", order);
            Ok(())
        })?;
    }

    /// A source mpv cannot open before any frame is replaced by another and its failure is never
    /// shown (b2e8f89e4).
    #[test]
    fn a_source_that_fails_before_its_first_frame_is_replaced_without_a_failure(
        before in prop::collection::vec(
            prop_oneof![
                Just(PlayerEvent::Duration(Some(600.0))),
                Just(PlayerEvent::TimePos(None)),
                Just(PlayerEvent::PausedForCache(true)),
            ],
            0..4,
        ),
        error in prop_oneof![
            Just(MpvError::Loading),
            Just(MpvError::Demuxer),
            Just(MpvError::Output),
            Just(MpvError::NothingToPlay),
        ],
        as_end_file in any::<bool>(),
    ) {
        block_on(async {
            let mut rig = rig();
            let mut events = before;
            events.push(if as_end_file {
                PlayerEvent::EndFile {
                    reason: EndReason::Error(error),
                    playlist_entry_id: 1,
                }
            } else {
                PlayerEvent::Error(error)
            });
            lock(&rig.backend.scripts).extend([
                Script {
                    events,
                    ..Default::default()
                },
                Script::default(),
            ]);
            rig.runner
                .control(Command::Headless(Box::new(selection_of(3))))
                .await;
            let first = rig.runner.model.source;
            resolve(&mut rig.runner).await;
            prop_assert!(rig.runner.fallback_due.is_some());
            prop_assert!(!matches!(rig.runner.model.status, Status::Error(_)));
            rig.runner.fall_back().await;
            resolve(&mut rig.runner).await;
            prop_assert_ne!(rig.runner.model.source, first);
            prop_assert_eq!(rig.runner.model.status, Status::Ready);
            let shown = drain(&mut rig.events);
            prop_assert!(!shown.iter().any(failed), "{shown:?}");
            Ok(())
        })?;
    }
}
