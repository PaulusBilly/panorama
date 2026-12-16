use super::*;
use crate::{
    party::follow::{Follow, Followed, choice_of, follow},
    playback::{
        launch::Pick,
        model::{PlaybackError, SourceRef, Stage, Track},
        source::{ResolvedSource, resolve},
    },
};
use panorama_core::{
    addons::{AddonKey, StreamGroup, StreamSource, StreamState},
    party::{PartyRelease, TorrentRef, TrackChoice},
};
use serde_json::{Value, json};

const HASH: &str = "0123456789abcdef0123456789abcdef01234567";

fn model(status: Status, paused: bool, time: Option<f64>) -> PlaybackModel {
    let mut model = PlaybackModel::new("Film".into(), SourceRef::default());
    model.status = status;
    model.paused = paused;
    model.time = time;
    model.duration = Some(6_000.0);
    model
}

fn source(stream: Value, title: &str) -> StreamSource {
    StreamSource {
        stream: serde_json::from_value(stream).unwrap(),
        name: Some("Addon".into()),
        title: Some(title.into()),
        description: None,
    }
}

fn group(key: &str, streams: Vec<StreamSource>) -> StreamGroup {
    StreamGroup {
        addon: serde_json::from_value::<AddonKey>(key.into()).unwrap(),
        name: key.into(),
        state: StreamState::Ready(streams),
    }
}

fn link(title: &str) -> StreamSource {
    source(json!({ "url": "https://cdn.test/film.mkv" }), title)
}

fn release_of(group: &StreamGroup) -> PartyRelease {
    let StreamState::Ready(streams) = &group.state else {
        unreachable!()
    };
    PartyRelease::of(group, &streams[0])
}

#[test]
fn a_seek_reads_as_buffering_until_it_lands() {
    use crate::playback::model::HostEvent;
    use panorama_mpv::PlayerEvent;
    let mut model = model(Status::Ready, false, Some(10.0));
    model.apply(HostEvent::Mpv(PlayerEvent::TimePos(Some(10.5))));
    model.apply(HostEvent::Seeked(200.0));
    // mpv keeps calling a stalled seek ready, frozen at its target.
    model.apply(HostEvent::Mpv(PlayerEvent::TimePos(Some(200.0))));
    assert_eq!(member_state(&model).unwrap().0, MemberState::Buffering);
    model.apply(HostEvent::Mpv(PlayerEvent::PlaybackRestart));
    model.apply(HostEvent::Mpv(PlayerEvent::TimePos(Some(200.5))));
    assert_eq!(member_state(&model).unwrap().0, MemberState::Playing);
}

#[test]
fn a_paused_seek_is_not_ready_on_the_old_spots_cache() {
    use crate::playback::model::HostEvent;
    use panorama_mpv::{CacheState, PlayerEvent};
    let cache = |end, ahead| {
        HostEvent::Mpv(PlayerEvent::DemuxerCacheState(CacheState {
            cache_end_seconds: Some(end),
            buffered_seconds: Some(ahead),
            ..Default::default()
        }))
    };
    for target in [200.0, 136.0, 110.0] {
        let mut model = model(Status::Ready, true, Some(140.0));
        model.apply(cache(154.0, 14.0));
        model.apply(HostEvent::Seeked(target));
        assert_eq!(member_state(&model).unwrap().0, MemberState::Buffering);
        // Events mpv sent before the seek, about the spot it left.
        model.apply(HostEvent::Mpv(PlayerEvent::TimePos(Some(140.0))));
        model.apply(cache(150.0, 9.8));
        model.apply(HostEvent::Mpv(PlayerEvent::DemuxerCacheState(CacheState {
            buffered_seconds: Some(9.8),
            ..Default::default()
        })));
        assert_eq!(
            member_state(&model).unwrap().0,
            MemberState::Buffering,
            "{target}"
        );
        model.apply(HostEvent::Mpv(PlayerEvent::PlaybackRestart));
        model.apply(HostEvent::Mpv(PlayerEvent::TimePos(Some(target))));
        assert_eq!(
            member_state(&model).unwrap().0,
            MemberState::Buffering,
            "{target}"
        );
        model.apply(cache(target + 10.0, 10.0));
        assert_eq!(
            member_state(&model).unwrap().0,
            MemberState::Paused,
            "{target}"
        );
    }
}

#[test]
fn a_seek_landing_on_a_cached_spot_reads_ready_at_once() {
    use crate::playback::model::HostEvent;
    use panorama_mpv::{CacheState, PlayerEvent};
    let mut model = model(Status::Ready, true, Some(140.0));
    model.apply(HostEvent::Seeked(110.0));
    // mpv reads the new spot before it says the seek landed, then nothing changes.
    model.apply(HostEvent::Mpv(PlayerEvent::DemuxerCacheState(CacheState {
        cache_end_seconds: Some(130.0),
        buffered_seconds: Some(20.0),
        ..Default::default()
    })));
    model.apply(HostEvent::Mpv(PlayerEvent::PlaybackRestart));
    assert_eq!(member_state(&model).unwrap().0, MemberState::Paused);
}

#[test]
fn a_refused_seek_ends_without_landing() {
    use crate::playback::model::HostEvent;
    use panorama_mpv::PlayerEvent;
    let mut model = model(Status::Ready, false, Some(100.0));
    model.apply(HostEvent::Mpv(PlayerEvent::TimePos(Some(100.5))));
    model.apply(HostEvent::Seeked(300.0));
    model.apply(HostEvent::Mpv(PlayerEvent::SeekRefused));
    assert!(!model.seeking());
}

#[test]
fn reports_creeping_on_from_before_a_seek_do_not_end_it() {
    use crate::playback::model::HostEvent;
    use panorama_mpv::PlayerEvent;
    let mut model = model(Status::Ready, false, Some(109.5));
    model.apply(HostEvent::Mpv(PlayerEvent::TimePos(Some(110.0))));
    model.apply(HostEvent::Seeked(100.0));
    for stale in [110.0, 110.5, 111.0, 100.5, 101.0] {
        model.apply(HostEvent::Mpv(PlayerEvent::TimePos(Some(stale))));
    }
    assert!(model.seeking());
}

#[test]
fn the_player_reports_what_it_is_doing() {
    let report = |status, paused| member_state(&model(status, paused, Some(42.5))).unwrap().0;
    assert_eq!(member_state(&model(Status::Idle, false, None)), None);
    assert_eq!(
        member_state(&model(Status::Preparing(Stage::LoadingVideo), false, None)),
        Some((MemberState::Loading, 0.0, Some(6_000.0)))
    );
    assert_eq!(report(Status::Ready, false), MemberState::Buffering);
    let mut flowing = model(Status::Ready, false, Some(10.0));
    flowing.apply(crate::playback::model::HostEvent::Mpv(
        panorama_mpv::PlayerEvent::TimePos(Some(10.5)),
    ));
    assert_eq!(member_state(&flowing).unwrap().0, MemberState::Playing);
    assert_eq!(report(Status::Ready, true), MemberState::Paused);
    let mut starved = model(Status::Ready, true, Some(42.5));
    starved.cache_seconds = Some(0.4);
    assert_eq!(member_state(&starved).unwrap().0, MemberState::Buffering);
    starved.cache_seconds = Some(8.0);
    assert_eq!(member_state(&starved).unwrap().0, MemberState::Paused);
    let mut at_end = model(Status::Ready, true, Some(5_999.0));
    at_end.cache_seconds = Some(0.5);
    assert_eq!(member_state(&at_end).unwrap().0, MemberState::Paused);
    assert_eq!(report(Status::Buffering, false), MemberState::Buffering);
    assert_eq!(report(Status::Ended, false), MemberState::Paused);
    assert_eq!(report(Status::NoPeers, false), MemberState::Failed);
    assert_eq!(
        report(Status::Error(PlaybackError::Network), false),
        MemberState::Failed
    );
    assert_eq!(
        member_state(&model(Status::Ready, false, Some(f64::NAN))).map(|r| r.1),
        Some(0.0)
    );
}

#[test]
fn user_commands_become_absolute_actions() {
    let playing = model(Status::Ready, false, Some(100.0));
    let paused = model(Status::Ready, true, Some(100.0));
    assert_eq!(
        user_action(&Command::TogglePause, &playing, false),
        Some(Action::Pause)
    );
    assert_eq!(
        user_action(&Command::TogglePause, &paused, false),
        Some(Action::Play)
    );
    assert_eq!(
        user_action(&Command::SetPaused(false), &paused, false),
        Some(Action::Play)
    );
    assert_eq!(
        user_action(&Command::SeekRelative(-10.0), &playing, false),
        Some(Action::Seek { to: 90.0 })
    );
    assert_eq!(
        user_action(&Command::SeekRelative(-500.0), &playing, false),
        Some(Action::Seek { to: 0.0 })
    );
    assert_eq!(
        user_action(&Command::Seek(9_000.0), &playing, false),
        Some(Action::Seek { to: 6_000.0 })
    );
    assert_eq!(
        user_action(&Command::TogglePause, &paused, true),
        Some(Action::Pause),
        "pausing during a wait keeps the party paused"
    );
    assert_eq!(user_action(&Command::Seek(f64::NAN), &playing, false), None);
    assert_eq!(user_action(&Command::SetVolume(40), &playing, false), None);
    assert_eq!(user_action(&Command::SetSpeed(1.05), &playing, false), None);
    assert_eq!(
        user_action(&Command::SetAudioDelay(150), &playing, false),
        None
    );
}

fn torrent(file: u16, title: &str) -> StreamSource {
    source(json!({ "infoHash": HASH, "fileIdx": file }), title)
}

fn hosts(release: PartyRelease) -> Pick {
    Pick::Party {
        host: release,
        accepted: None,
    }
}

fn at(group: usize, stream: usize) -> Option<SourceRef> {
    Some(SourceRef { group, stream })
}

#[test]
fn a_party_launch_takes_only_the_hosts_own_file() {
    let pick = hosts(release_of(&group(
        "com.host#h",
        vec![torrent(2, "Film 2160p")],
    )));
    let others = vec![group(
        "com.host#m",
        vec![torrent(3, "Film 2160p"), link("Film 2160p")],
    )];
    assert_eq!(pick.early(&others, None, &Default::default()), None);
    assert_eq!(pick.last(&others, None, &Default::default()), None);
    let mut later = others;
    later.push(group("com.other#m", vec![torrent(2, "Another name")]));
    assert_eq!(pick.early(&later, None, &Default::default()), at(1, 0));
}

#[test]
fn a_look_alike_is_left_for_the_guest_to_choose() {
    let pick = hosts(release_of(&group(
        "com.debrid#h",
        vec![source(
            json!({ "url": "https://a.test/1", "behaviorHints": { "bingeGroup": "d|1080p" } }),
            "Film 1080p",
        )],
    )));
    let mut groups = std::sync::Arc::new(vec![group(
        "com.debrid#m",
        vec![source(
            json!({ "url": "https://b.test/2", "behaviorHints": { "bingeGroup": "d|1080p" } }),
            "Film 1080p",
        )],
    )]);
    assert_eq!(pick.early(&groups, None, &Default::default()), None);
    let shared = groups.clone();
    assert_eq!(pick.settle(&mut groups, None, &Default::default()), None);
    assert!(
        std::sync::Arc::ptr_eq(&groups, &shared),
        "a host with no torrent has no copy to add, so the rows stay shared"
    );
}

#[test]
fn an_agreed_copy_opens_again_and_the_hosts_file_stands_in_for_it() {
    let mut groups = std::sync::Arc::new(vec![
        group("com.a#m", vec![torrent(2, "Film 2160p")]),
        group("com.b#m", vec![link("Film 720p"), link("Film 480p")]),
    ]);
    let host = release_of(&groups[0]);
    let agreed = |groups: &[StreamGroup]| Pick::Party {
        host: host.clone(),
        accepted: copies::describe(groups, at(1, 0).unwrap()).map(Box::new),
    };
    let pick = agreed(&groups);
    assert_eq!(pick.early(&groups, None, &Default::default()), at(1, 0));
    // Two links that read the same could be different files.
    let twins = vec![group("com.b#m", vec![link("Film 720p"), link("Film 720p")])];
    assert_eq!(pick.early(&twins, None, &Default::default()), None);
    std::sync::Arc::make_mut(&mut groups).truncate(1);
    assert_eq!(
        pick.early(&groups, None, &Default::default()),
        None,
        "holds out for it"
    );
    assert_eq!(
        pick.settle(&mut groups, None, &Default::default()),
        at(0, 0)
    );
}

#[test]
fn the_guest_who_is_measured_apart_is_told_about_their_own_copy() {
    let mut view = crate::party_lobby::preview(false);
    let notice = |by: &str, kind| Notice {
        kind,
        by: by.into(),
        at: None,
    };
    let length = NoticeKind::DifferentLength;
    assert!(view.measured_apart(&notice("Sam", length)));
    assert!(!view.measured_apart(&notice("Rina", length)));
    assert!(!view.measured_apart(&notice("Sam", NoticeKind::Paused)));
    view.me = None;
    assert!(!view.measured_apart(&notice("Sam", length)));
}

#[test]
fn only_a_member_in_a_live_party_skips_up_next() {
    let host = PartyView::new(
        Role::Host {
            invite: None,
            settings: HostSettings::default(),
        },
        Link::Live,
    );
    let mut member = PartyView::new(Role::Member, Link::Live);
    assert!(up_next_allowed(None));
    assert!(up_next_allowed(Some(&host)));
    assert!(!up_next_allowed(Some(&member)));
    member.link = Link::Ended(EndReason::Bye(ByeReason::HostLeft));
    assert!(up_next_allowed(Some(&member)));
}

#[test]
fn display_names_fit_the_protocol() {
    assert_eq!(display_name("  billy \n").as_deref(), Some("billy"));
    assert_eq!(display_name(" \t "), None);
    assert_eq!(display_name(&"x".repeat(40)).map(|n| n.len()), Some(32));
    assert_eq!(display_name("a\u{7}b").as_deref(), Some("ab"));
    assert_eq!(
        display_name("Bi\u{202E}ll\u{200B}y").as_deref(),
        Some("Billy")
    );
}

#[test]
fn the_invite_never_prints() {
    let view = PartyView::new(
        Role::Host {
            invite: Some(InviteLink("panorama://party/abc?s=secret".into())),
            settings: HostSettings::default(),
        },
        Link::Live,
    );
    let printed = format!("{view:?}");
    assert!(!printed.contains("secret") && !printed.contains("abc"));
}

#[test]
fn a_connection_may_burst_then_keeps_to_its_rate() {
    let start = Instant::now();
    let mut limit = service::RateLimit::new(start);
    assert_eq!((0..100).filter(|_| limit.allow(start)).count(), 60);
    let later = start + std::time::Duration::from_secs(1);
    assert_eq!((0..100).filter(|_| limit.allow(later)).count(), 30);
    let much_later = later + std::time::Duration::from_secs(60);
    assert_eq!((0..100).filter(|_| limit.allow(much_later)).count(), 60);
}

mod rate_properties {
    use super::{
        Instant,
        service::{BURST, RATE, RateLimit},
    };
    use proptest::prelude::*;
    use std::time::Duration;

    proptest! {
        #![proptest_config(ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// A peer could flood a connection (6e3a550e2): over any stretch of time, no more
        /// gets through than a burst and what the rate earns in it.
        #[test]
        fn no_stretch_of_time_lets_more_than_a_burst_and_the_rate_through(
            sends in proptest::collection::vec(
                (prop_oneof![Just(0u64), 0..100u64, 0..5_000u64], 1..90usize),
                1..20,
            ),
        ) {
            let start = Instant::now();
            let mut limit = RateLimit::new(start);
            let mut now = 0;
            let accepted: Vec<(u64, usize)> = sends
                .iter()
                .map(|&(gap, lines)| {
                    now += gap;
                    let at = start + Duration::from_millis(now);
                    (now, (0..lines).filter(|_| limit.allow(at)).count())
                })
                .collect();
            for (first, &(from, _)) in accepted.iter().enumerate() {
                let mut through = 0;
                for &(until, lines) in &accepted[first..] {
                    through += lines;
                    let allowed = BURST + RATE * (until - from) as f64 / 1000.0;
                    prop_assert!(through as f64 <= allowed + 1e-6, "{through} in {accepted:?}");
                }
            }
        }

        /// A clock read out of order must neither panic nor earn lines (6e3a550e2).
        #[test]
        fn a_clock_that_stands_still_or_steps_back_earns_nothing(
            mut times in proptest::collection::vec(0..10_000u64, 1..200),
        ) {
            times.sort_unstable_by(|a, b| b.cmp(a));
            let start = Instant::now();
            let mut limit = RateLimit::new(start + Duration::from_millis(times[0]));
            let through = times
                .iter()
                .filter(|&&at| limit.allow(start + Duration::from_millis(at)))
                .count();
            prop_assert_eq!(through, times.len().min(BURST as usize));
        }
    }
}

mod follow_properties {
    use super::{Followed, Track, TrackChoice, choice_of};
    use crate::party::{PartySync, follow::fit, follow::key_of};
    use proptest::prelude::*;

    /// A track from pools small enough that the host's and a friend's often agree on some
    /// of the language, title, codec and file.
    fn any_track() -> impl Strategy<Value = Track> {
        (
            proptest::sample::select(vec![None, Some("eng"), Some("en"), Some("fra")]),
            proptest::sample::select(vec!["English", "OpenSubtitles"]),
            proptest::sample::select(vec![None, Some("subrip"), Some("pgs")]),
            any::<bool>(),
            proptest::option::of(proptest::sample::select(vec![0xa_u64, 0xb])),
        )
            .prop_map(|(lang, label, codec, external, source)| Track {
                id: 0,
                label: label.into(),
                description: None,
                lang: lang.map(Into::into),
                codec: codec.map(Into::into),
                selected: false,
                external,
                source,
            })
    }

    /// A list of one kind of track: which of `pool` has arrived, and which of it is on.
    type Listing = (Vec<bool>, Option<prop::sample::Index>);

    fn pool() -> impl Strategy<Value = Vec<Track>> {
        proptest::collection::vec(any_track(), 1..6).prop_map(|mut tracks| {
            for (index, track) in tracks.iter_mut().enumerate() {
                track.id = index as i64 + 1;
            }
            tracks
        })
    }

    fn listing() -> impl Strategy<Value = Listing> {
        (
            proptest::collection::vec(prop::bool::weighted(0.7), 6),
            proptest::option::of(any::<prop::sample::Index>()),
        )
    }

    fn listed(pool: &[Track], (arrived, on): &Listing) -> Vec<Track> {
        let mut tracks: Vec<Track> = pool
            .iter()
            .zip(arrived)
            .filter(|(_, arrived)| **arrived)
            .map(|(track, _)| track.clone())
            .collect();
        if let Some(on) = on
            && !tracks.is_empty()
        {
            let at = on.index(tracks.len());
            tracks[at].selected = true;
        }
        tracks
    }

    /// The host's selected track: usually one the friend could also hold.
    fn hosts(pool: &[Track], choice: &Option<Result<prop::sample::Index, Track>>) -> Vec<Track> {
        let mut on = match choice {
            Some(Ok(at)) => pool[at.index(pool.len())].clone(),
            Some(Err(other)) => other.clone(),
            None => return vec![],
        };
        on.selected = true;
        vec![on]
    }

    fn host_choice() -> impl Strategy<Value = Option<Result<prop::sample::Index, Track>>> {
        proptest::option::weighted(
            0.8,
            prop_oneof![
                3 => any::<prop::sample::Index>().prop_map(Ok),
                1 => any_track().prop_map(Err),
            ],
        )
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 1024,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// Following pulled a friend's own pick back, or passed over the host's very file
        /// (67a7181bd, fbbb1f433, 7c2c62b33, b2e8f89e4).
        #[test]
        fn a_hosts_choice_is_applied_once_and_bettered_at_most_once(
            audio_pool in pool(),
            subtitle_pool in pool(),
            host_audio in host_choice(),
            host_subtitle in host_choice(),
            sync_audio in any::<bool>(),
            sync_subtitles in prop::bool::weighted(0.9),
            steps in proptest::collection::vec((listing(), listing()), 1..8),
        ) {
            let host_audio = hosts(&audio_pool, &host_audio);
            let host_subtitle = hosts(&subtitle_pool, &host_subtitle);
            // The host has listed something even with subtitles off.
            let listed_off = [Track { id: 99, ..audio_pool[0].clone() }];
            let choice: TrackChoice = choice_of(
                if host_audio.is_empty() { &listed_off } else { &host_audio },
                &host_subtitle,
            )
            .unwrap();
            let sync = PartySync { audio: sync_audio, subtitles: sync_subtitles };
            let wanted = host_subtitle.first().map(key_of);
            let mut followed = Followed::new(choice, sync);
            let (mut audio_picks, mut subtitle_picks, mut offs) = (0, 0, 0);
            // How close the first match seen was.
            let mut settled = None;
            for (step, (audio, subtitles)) in steps.iter().enumerate() {
                let audio = listed(&audio_pool, audio);
                let subtitles = listed(&subtitle_pool, subtitles);
                let plan = followed.step(&audio, &subtitles);
                let best = wanted
                    .as_ref()
                    .and_then(|key| subtitles.iter().filter_map(|track| fit(track, key)).max());
                let hosts_file = subtitles.iter().find(|track| {
                    track.source.is_some()
                        && wanted.as_ref().is_some_and(|key| key.source == track.source)
                });
                if let Some(id) = plan.audio {
                    prop_assert!(sync.audio);
                    prop_assert!(audio.iter().any(|track| track.id == id && !track.selected));
                    audio_picks += 1;
                }
                match plan.subtitle {
                    Some(None) => {
                        prop_assert!(sync.subtitles && wanted.is_none(), "turned off unasked");
                        offs += 1;
                    }
                    Some(Some(id)) => {
                        prop_assert!(sync.subtitles && wanted.is_some());
                        let picked = subtitles.iter().find(|track| track.id == id).unwrap();
                        prop_assert!(!picked.selected);
                        if let Some(file) = hosts_file {
                            prop_assert_eq!(picked.source, file.source);
                        }
                        if settled.is_some() {
                            prop_assert!(best > settled, "moved to no closer a match");
                        }
                        subtitle_picks += 1;
                    }
                    None => {}
                }
                // The host's own file is taken the first time there is anything to take.
                if step == 0 && sync.subtitles && let Some(file) = hosts_file {
                    let on = subtitles
                        .iter()
                        .any(|track| track.selected && track.source == file.source);
                    prop_assert!(on || plan.subtitle.is_some(), "{:?}", subtitles);
                }
                settled = settled.or(best);
            }
            prop_assert!(audio_picks <= 1);
            prop_assert!(offs <= 1);
            prop_assert!(subtitle_picks <= 2);
        }
    }
}

#[test]
fn a_peer_that_stops_reading_overflows_its_queue() {
    let (queue, _unread) = service::Queue::new();
    for _ in 0..256 {
        assert!(queue.line("{}".into()).is_ok());
    }
    assert!(queue.line("{}".into()).is_err());
}

fn track(id: i64, lang: &str, label: &str, external: bool, selected: bool) -> Track {
    Track {
        id,
        label: label.into(),
        description: None,
        lang: Some(lang.into()),
        codec: Some("subrip".into()),
        selected,
        external,
        source: None,
    }
}

/// What the host's party hears, from the host's own subtitle list.
fn hosts_choice(subtitles: &[Track]) -> TrackChoice {
    choice_of(&[track(1, "eng", "English", false, true)], subtitles).unwrap()
}

#[test]
fn a_friend_follows_the_hosts_subtitle_by_language() {
    let host = [
        track(2, "fra", "French", false, false),
        track(7, "eng", "OpenSubtitles", true, true),
    ];
    let choice = hosts_choice(&host);
    assert_eq!(
        choice
            .subtitle
            .as_ref()
            .and_then(|key| key.language.as_deref()),
        Some("eng")
    );
    // The friend's ids and order differ, and they have the embedded English, not the addon's.
    let friend = [
        track(1, "fra", "French", false, true),
        track(4, "jpn", "Japanese", false, false),
        track(9, "en", "English", false, false),
    ];
    assert_eq!(
        follow(PartySync::default(), &choice, &[], &friend),
        Follow {
            audio: None,
            subtitle: Some(Some(9))
        }
    );
    let own = [track(3, "fra", "French", false, true)];
    assert_eq!(
        follow(PartySync::default(), &choice, &[], &own).subtitle,
        None,
        "no match keeps the friend's own pick"
    );
}

#[test]
fn a_friend_follows_the_host_turning_subtitles_off() {
    let host = [track(2, "eng", "English", false, false)];
    let choice = hosts_choice(&host);
    assert_eq!(choice.subtitle, None);
    let friend = [track(5, "eng", "English", false, true)];
    assert_eq!(
        follow(PartySync::default(), &choice, &[], &friend).subtitle,
        Some(None)
    );
}

#[test]
fn a_friend_with_sync_off_keeps_their_subtitle() {
    let host = [track(7, "eng", "English", false, true)];
    let choice = hosts_choice(&host);
    let friend = [
        track(1, "fra", "French", false, true),
        track(2, "eng", "English", false, false),
    ];
    let sync = PartySync {
        subtitles: false,
        audio: true,
    };
    assert_eq!(follow(sync, &choice, &[], &friend).subtitle, None);
    assert_eq!(
        follow(PartySync::default(), &choice, &[], &friend).subtitle,
        Some(Some(2))
    );
}

#[test]
fn sync_settings_survive_a_restart() {
    let store = panorama_core::store::Store::open_in_memory().expect("store");
    assert_eq!(PartySync::load(Some(&store)), PartySync::default());
    let sync = PartySync {
        subtitles: false,
        audio: true,
    };
    sync.save(Some(&store));
    assert_eq!(PartySync::load(Some(&store)), sync);
    assert_eq!(PartySync::load(None), PartySync::default());
}

#[test]
fn an_unmatched_subtitle_does_not_revert_the_friends_audio() {
    let audio = |id, lang: &str, selected| track(id, lang, lang, false, selected);
    let host_subs = [track(2, "ind", "Indonesian", false, true)];
    let choice = choice_of(&[audio(1, "eng", true)], &host_subs).unwrap();
    let friend_subs = [track(5, "fra", "French", false, true)];

    let mut followed = Followed::new(choice, PartySync::default());
    let friend_audio = [audio(7, "jpn", true), audio(8, "eng", false)];
    let first = followed.step(&friend_audio, &friend_subs);
    assert_eq!(first.audio, Some(8));
    assert_eq!(first.subtitle, None, "no Indonesian here: keep their own");

    let chose_japanese = [audio(7, "jpn", true), audio(8, "eng", false)];
    for _ in 0..3 {
        assert_eq!(
            followed.step(&chose_japanese, &friend_subs),
            Follow::default(),
            "the unmatched subtitle must not pull the audio back"
        );
    }
}

#[test]
fn a_subtitle_that_turns_up_later_is_followed_once() {
    let host_subs = [track(2, "eng", "OpenSubtitles", true, true)];
    let choice = choice_of(&[], &host_subs).unwrap();
    let mut followed = Followed::new(choice, PartySync::default());
    let early = [track(1, "fra", "French", false, true)];
    assert_eq!(followed.step(&[], &early), Follow::default());
    let late = [
        track(1, "fra", "French", false, true),
        track(6, "eng", "OpenSubtitles", true, false),
    ];
    assert_eq!(followed.step(&[], &late).subtitle, Some(Some(6)));
    assert_eq!(followed.step(&[], &early), Follow::default());
}

#[test]
fn a_closer_subtitle_turning_up_later_replaces_the_first_match() {
    // The host reads an addon's English; the friend's file has its own English (an image
    // subtitle) from the start, and the addon's arrives once downloaded.
    let host_subs = [
        track(3, "eng", "English PGS", false, false),
        track(8, "eng", "OpenSubtitles", true, true),
    ];
    let choice = choice_of(&[], &host_subs).unwrap();
    let mut followed = Followed::new(choice, PartySync::default());
    let embedded_only = [track(3, "eng", "English PGS", false, false)];
    assert_eq!(followed.step(&[], &embedded_only).subtitle, Some(Some(3)));
    let on_embedded = [track(3, "eng", "English PGS", false, true)];
    assert_eq!(followed.step(&[], &on_embedded), Follow::default());
    let arrived = [
        track(3, "eng", "English PGS", false, true),
        track(11, "eng", "OpenSubtitles", true, false),
    ];
    assert_eq!(followed.step(&[], &arrived).subtitle, Some(Some(11)));
    // The friend picking their own afterwards is left alone.
    let own = [
        track(3, "eng", "English PGS", false, true),
        track(11, "eng", "OpenSubtitles", true, false),
    ];
    assert_eq!(followed.step(&[], &own), Follow::default());
}

#[test]
fn a_friend_already_on_a_copy_of_the_hosts_file_is_left_on_it() {
    // The same addon file listed twice, as when it was added again; the second copy is on.
    let file = |id, selected| Track {
        source: Some(0xb),
        ..track(id, "eng", "OpenSubtitles v3", true, selected)
    };
    let choice = choice_of(&[], &[file(3, true)]).unwrap();
    let friend = [file(5, false), file(6, true)];
    assert_eq!(
        follow(PartySync::default(), &choice, &[], &friend),
        Follow::default()
    );
}

#[test]
fn a_friend_picks_the_hosts_own_file_among_alike_addon_subtitles() {
    // OpenSubtitles offers many English files, all named alike, timed for different cuts.
    let file = |id, source, selected| Track {
        source: Some(source),
        ..track(id, "eng", "OpenSubtitles v3", true, selected)
    };
    let choice = choice_of(&[], &[file(2, 0xa, false), file(3, 0xb, true)]).unwrap();
    // The friend's list holds the same files in another order.
    let friend = [file(5, 0xb, false), file(4, 0xa, true)];
    assert_eq!(
        follow(
            PartySync::default(),
            &choice,
            &[],
            &[friend[1].clone(), friend[0].clone()]
        )
        .subtitle,
        Some(Some(5))
    );
}

#[test]
fn only_the_first_closer_subtitle_replaces_the_followed_one() {
    let host_subs = [Track {
        source: Some(0xc),
        ..track(8, "eng", "OpenSubtitles", true, true)
    }];
    let choice = choice_of(&[], &host_subs).unwrap();
    let mut followed = Followed::new(choice, PartySync::default());
    let embedded = track(3, "eng", "English PGS", false, true);
    assert_eq!(
        followed.step(&[], std::slice::from_ref(&embedded)),
        Follow::default()
    );
    let alike = track(11, "eng", "OpenSubtitles", true, false);
    assert_eq!(
        followed
            .step(&[], &[embedded.clone(), alike.clone()])
            .subtitle,
        Some(Some(11))
    );
    // The friend went back to the video's own; the host's very file turning up now leaves it.
    let exact = Track {
        source: Some(0xc),
        ..track(12, "eng", "OpenSubtitles", true, false)
    };
    assert_eq!(
        followed.step(&[], &[embedded, alike, exact]),
        Follow::default()
    );
}

#[test]
fn the_hosts_very_file_is_followed_whatever_language_it_names() {
    let host_subs = [Track {
        source: Some(0xd),
        ..track(8, "eng", "OpenSubtitles", true, true)
    }];
    let choice = choice_of(&[], &host_subs).unwrap();
    let untagged = Track {
        lang: None,
        source: Some(0xd),
        ..track(5, "eng", "OpenSubtitles", true, false)
    };
    let other = track(6, "eng", "OpenSubtitles", true, false);
    assert_eq!(
        follow(PartySync::default(), &choice, &[], &[other, untagged]).subtitle,
        Some(Some(5))
    );
}

fn hosts_release(torrent: Option<TorrentRef>) -> PartyRelease {
    PartyRelease {
        cached: None,
        addon: "com.host.addon".into(),
        torrent,
        label: "Host addon\nFilm 1080p".into(),
        binge_group: None,
        file_name: None,
        file_size: None,
    }
}

#[test]
fn no_match_with_a_host_torrent_plays_the_torrent() {
    let release = hosts_release(Some(TorrentRef {
        info_hash: HASH.into(),
        file_idx: Some(2),
    }));
    let shared = std::sync::Arc::new(vec![group("com.other#a", vec![link("Another film")])]);
    let mut groups = shared.clone();
    let picked = hosts(release.clone())
        .settle(&mut groups, None, &Default::default())
        .expect("a source");
    assert_eq!(
        shared.len(),
        1,
        "other readers of the lookup don't see the host's copy"
    );
    let chosen = &groups[picked.group];
    let StreamState::Ready(streams) = &chosen.state else {
        panic!("the torrent's group is ready");
    };
    let stream = &streams[picked.stream];
    assert!(matches!(resolve(stream), Ok(ResolvedSource::Torrent(_))));
    assert!(
        copies::is_hosts_file(&release, &groups, picked),
        "the roster shows the friend as matched"
    );
}

#[test]
fn a_new_release_of_the_same_video_is_a_source_switch() {
    let media = |video: &str, label: &str| panorama_core::party::PartyMedia {
        film_id: "tt1".into(),
        kind: Default::default(),
        video_id: video.into(),
        title: "Film".into(),
        release: PartyRelease {
            cached: None,
            label: label.into(),
            ..hosts_release(None)
        },
    };
    let playing = media("tt1", "1080p");
    assert!(switched_source(Some(&playing), &media("tt1", "2160p")));
    assert!(!switched_source(Some(&playing), &media("tt1", "1080p")));
    assert!(
        !switched_source(Some(&playing), &media("tt1:1:2", "2160p")),
        "a new episode"
    );
    assert!(!switched_source(None, &playing), "the first film");
}

#[test]
fn a_turned_away_friend_learns_who_needs_to_update() {
    use super::version_mismatch_text;
    assert!(version_mismatch_text(Some(true)).starts_with("A newer Panorama is out"));
    assert!(version_mismatch_text(Some(false)).contains("host is on an older"));
    assert!(version_mismatch_text(None).contains("different versions"));
}

mod reports {
    use super::*;
    use crate::playback::model::{
        HostEvent,
        property_tests::{fresh, host_event},
    };
    use panorama_mpv::PlayerEvent;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

        /// A player is never reported as playing while a seek has yet to land or before its
        /// position has moved (57ec140a9, ae14cc463).
        #[test]
        fn a_player_is_not_playing_until_its_position_moves_past_every_seek(
            events in prop::collection::vec(host_event(), 0..80),
        ) {
            let mut model = fresh();
            let mut moved = false;
            for event in events {
                match &event {
                    HostEvent::Resolving | HostEvent::Closed => moved = false,
                    HostEvent::Mpv(PlayerEvent::TimePos(Some(now))) => {
                        let now = Some(*now).filter(|now| now.is_finite() && *now >= 0.0);
                        moved |= model.time.zip(now).is_some_and(|(before, now)| now != before);
                    }
                    _ => {}
                }
                model.apply(event);
                if let Some((MemberState::Playing, ..)) = member_state(&model) {
                    prop_assert!(moved);
                    prop_assert!(!model.seeking());
                }
            }
        }

        /// A ready player with a seek pending counts as buffering, except a paused one within
        /// the last 3 s of the film, where `thin_cache` deliberately finds nothing left to
        /// cache and it reads as paused (ae14cc463).
        #[test]
        fn a_ready_player_with_a_seek_pending_is_buffering_unless_paused_at_the_very_end(
            events in prop::collection::vec(host_event(), 0..80),
        ) {
            let mut model = fresh();
            for event in events {
                model.apply(event);
                if model.status == Status::Ready && model.seeking() {
                    let at_the_end = model
                        .time
                        .zip(model.duration)
                        .is_some_and(|(time, duration)| duration - time <= READY_CACHE);
                    let expected = if model.paused && at_the_end {
                        MemberState::Paused
                    } else {
                        MemberState::Buffering
                    };
                    prop_assert_eq!(member_state(&model).unwrap().0, expected);
                }
            }
        }
    }
}
