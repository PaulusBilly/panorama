//! Properties of the playback reducer over arbitrary event sequences, each guarding a fixed bug.
use super::*;
use panorama_mpv::CacheState;
use proptest::prelude::*;

pub(crate) fn fresh() -> PlaybackModel {
    PlaybackModel::new("Film".into(), SourceRef::default())
}

/// Seconds on a coarse grid, so a time reported often lands exactly on a seek target.
fn secs() -> impl Strategy<Value = f64> {
    (0..=80u32).prop_map(|step| f64::from(step) * 2.5)
}

/// Mostly real readings, with the unknown and the nonsense mpv can also send.
fn reading() -> impl Strategy<Value = Option<f64>> {
    prop_oneof![
        12 => secs().prop_map(Some),
        2 => Just(None),
        1 => Just(Some(f64::NAN)),
        1 => Just(Some(f64::INFINITY)),
        1 => Just(Some(-3.0)),
    ]
}

fn snapshot(buffered: Option<f64>, end: Option<f64>) -> CacheState {
    CacheState {
        buffered_seconds: buffered,
        cache_end_seconds: end,
        ..Default::default()
    }
}

fn mpv_event() -> impl Strategy<Value = PlayerEvent> {
    prop_oneof![
        14 => reading().prop_map(PlayerEvent::TimePos),
        6 => (reading(), reading())
            .prop_map(|(buffered, end)| PlayerEvent::DemuxerCacheState(snapshot(buffered, end))),
        3 => Just(PlayerEvent::PlaybackRestart),
        2 => Just(PlayerEvent::SeekRefused),
        2 => any::<bool>().prop_map(PlayerEvent::Pause),
        3 => any::<bool>().prop_map(PlayerEvent::PausedForCache),
        2 => any::<bool>().prop_map(PlayerEvent::EofReached),
        2 => reading().prop_map(PlayerEvent::Duration),
        1 => Just(PlayerEvent::Ready),
        1 => Just(PlayerEvent::EndFile {
            reason: EndReason::Eof,
            playlist_entry_id: 1,
        }),
        1 => Just(PlayerEvent::EndFile {
            reason: EndReason::Error(MpvError::Demuxer),
            playlist_entry_id: 1,
        }),
        1 => Just(PlayerEvent::Error(MpvError::Loading)),
        1 => Just(PlayerEvent::SubText(Some("Hello".into()))),
    ]
}

/// Any event the host or mpv can send, weighted so a load usually gets going.
pub(crate) fn host_event() -> impl Strategy<Value = HostEvent> {
    prop_oneof![
        2 => Just(HostEvent::Resolving),
        4 => Just(HostEvent::Loading),
        1 => Just(HostEvent::Failed(PlaybackError::Network)),
        1 => Just(HostEvent::Failed(PlaybackError::NoPeers)),
        1 => (0..3usize).prop_map(|n| HostEvent::SourceChanged(SourceRef { group: n, stream: n })),
        1 => Just(HostEvent::FallingBack),
        2 => Just(HostEvent::Slow),
        1 => any::<bool>().prop_map(HostEvent::Reconnecting),
        1 => Just(HostEvent::Closed),
        1 => any::<u8>().prop_map(HostEvent::Volume),
        1 => any::<bool>().prop_map(HostEvent::Muted),
        5 => secs().prop_map(HostEvent::Seeked),
        30 => mpv_event().prop_map(HostEvent::Mpv),
    ]
}

/// An event that ends a pending seek, by landing it, refusing it or starting over.
fn ends_a_seek(event: &HostEvent) -> bool {
    matches!(
        event,
        HostEvent::Resolving
            | HostEvent::Closed
            | HostEvent::Mpv(PlayerEvent::PlaybackRestart | PlayerEvent::SeekRefused)
    )
}

/// An event that leaves a pending seek pending, or else a harmless volume change.
fn keeps_a_seek() -> impl Strategy<Value = HostEvent> {
    host_event().prop_map(|event| match event {
        HostEvent::Seeked(_) => HostEvent::Volume(1),
        event if ends_a_seek(&event) => HostEvent::Volume(1),
        event => event,
    })
}

fn is_cache(event: &HostEvent) -> bool {
    matches!(event, HostEvent::Mpv(PlayerEvent::DemuxerCacheState(_)))
}

fn holds_buffering_or_preparing(model: &PlaybackModel) -> bool {
    matches!(model.status, Status::Preparing(_) | Status::Buffering)
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    /// A seek stays pending, aimed at its target, until mpv restarts playback or refuses it,
    /// whatever positions and caches arrive in between (8fd3285e3, 9f91993bd, d50566f04, 3b3395125).
    #[test]
    fn a_seek_stays_pending_at_its_target_until_it_lands_or_is_refused(
        events in prop::collection::vec(host_event(), 0..80),
    ) {
        let mut model = fresh();
        let mut pending: Option<f64> = None;
        for event in events {
            match &event {
                HostEvent::Seeked(to) => pending = Some(*to),
                event if ends_a_seek(event) => pending = None,
                _ => {}
            }
            model.apply(event);
            prop_assert_eq!(model.seek_target(), pending);
            prop_assert_eq!(model.seeking(), pending.is_some());
        }
    }

    /// A refused seek stops the wait and leaves the status as it was, since mpv sends no restart
    /// after it (aab8b9be1, 88e090598).
    #[test]
    fn a_refused_seek_stops_waiting_and_leaves_the_status(
        before in prop::collection::vec(host_event(), 0..30),
        to in secs(),
        between in prop::collection::vec(keeps_a_seek(), 0..10),
    ) {
        let mut model = fresh();
        for event in before {
            model.apply(event);
        }
        model.apply(HostEvent::Seeked(to));
        for event in between {
            model.apply(event);
        }
        prop_assert!(model.seeking());
        let status = model.status;
        model.apply(HostEvent::Mpv(PlayerEvent::SeekRefused));
        prop_assert!(!model.seeking());
        prop_assert_eq!(model.status, status);
    }

    /// While a seek is pending the cache numbers stay as the seek left them, since whatever mpv
    /// reports still describes the spot it came from (cb1f7d60e, a1e33a56e).
    #[test]
    fn a_pending_seek_hides_every_cache_report(
        events in prop::collection::vec(host_event(), 0..80),
    ) {
        let mut model = fresh();
        let mut at_seek = None;
        for event in events {
            let seeked = matches!(event, HostEvent::Seeked(_));
            model.apply(event);
            if seeked {
                at_seek = Some(model.buffered_until);
            }
            if model.seeking() {
                prop_assert_eq!(model.cache_seconds, Some(0.0));
                prop_assert_eq!(Some(model.buffered_until), at_seek);
            }
        }
    }

    /// When a seek lands, the newest cache report counts only if it reads from the seek's target
    /// (cb1f7d60e, a1e33a56e).
    #[test]
    fn a_landed_seek_keeps_only_a_cache_report_from_its_target(
        before in prop::collection::vec(host_event(), 0..30),
        to in secs(),
        between in prop::collection::vec(
            prop_oneof![
                3 => (secs(), (-8..=8i32), any::<bool>()).prop_map(|(ahead, off, blank)| {
                    Err((ahead, f64::from(off) * 0.5, blank))
                }),
                2 => keeps_a_seek().prop_map(Ok),
            ],
            0..10,
        ),
    ) {
        let mut model = fresh();
        for event in before {
            model.apply(event);
        }
        model.apply(HostEvent::Seeked(to));
        let (until, ahead) = (model.buffered_until, model.cache_seconds);
        let mut held = None;
        for step in between {
            let event = match step {
                Ok(event) => event,
                Err((ahead, off, blank)) => {
                    let end = (to + ahead + off).max(0.0);
                    HostEvent::Mpv(PlayerEvent::DemuxerCacheState(snapshot(
                        Some(ahead),
                        (!blank).then_some(end),
                    )))
                }
            };
            if let HostEvent::Mpv(PlayerEvent::DemuxerCacheState(cache)) = &event {
                held = Some(cache.clone());
            }
            let cache = is_cache(&event);
            model.apply(event);
            prop_assert!(!cache || model.cache_seconds == Some(0.0));
        }
        model.apply(HostEvent::Mpv(PlayerEvent::PlaybackRestart));
        let near = held.as_ref().and_then(|cache| {
            let (end, ahead) = (cache.cache_end_seconds?, cache.buffered_seconds?);
            ((end - ahead - to).abs() <= 2.0).then_some((end, ahead))
        });
        match near {
            Some((end, ahead)) => {
                prop_assert_eq!(model.buffered_until, Some(end));
                prop_assert_eq!(model.cache_seconds, Some(ahead));
            }
            None => {
                prop_assert_eq!(model.buffered_until, until);
                prop_assert_eq!(model.cache_seconds, ahead);
            }
        }
    }

    /// The slow flag never outlives the stages it describes (46aba9954).
    #[test]
    fn a_slow_source_is_only_slow_while_preparing_or_buffering(
        events in prop::collection::vec(host_event(), 0..80),
    ) {
        let mut model = fresh();
        for event in events {
            model.apply(event);
            prop_assert!(!model.slow || holds_buffering_or_preparing(&model));
        }
    }

    /// No position report puts the picture on screen: only a restart seen while live does
    /// (757350d5b).
    #[test]
    fn no_picture_is_shown_before_a_restart_while_live(
        events in prop::collection::vec(host_event(), 0..80),
    ) {
        let mut model = fresh();
        let mut shown = false;
        for event in events {
            match &event {
                HostEvent::Closed => shown = false,
                HostEvent::Mpv(PlayerEvent::PlaybackRestart) => {
                    shown |= model.known_file
                        && !matches!(
                            model.status,
                            Status::Idle | Status::Error(_) | Status::NoPeers
                        );
                }
                _ => {}
            }
            model.apply(event);
            if !shown {
                prop_assert!(!model.picture_on_screen());
                prop_assert_eq!(
                    model.initial_preparing(),
                    matches!(
                        model.status,
                        Status::Preparing(_) | Status::Ready | Status::Buffering
                    )
                );
            }
        }
    }
}
