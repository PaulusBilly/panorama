//! Which source a launch starts with and how sources are ordered, over generated lookups.
use super::{
    ranking::{at, groups, playing, source},
    *,
};
use crate::{
    performance::{Decoders, Profile},
    playback::{
        launch::Pick,
        source::{ResolvedSource, resolve},
    },
};
use panorama_core::{addons::StreamSource, party::PartyRelease};
use proptest::prelude::*;

/// What a label says about the file behind it.
#[derive(Clone, Debug)]
struct Label {
    resolution: &'static str,
    codec: &'static str,
    hdr: bool,
    seeders: Option<u32>,
    gigabytes: Option<u32>,
}

impl Label {
    fn text(&self) -> String {
        let mut text = format!("Film {} {}", self.resolution, self.codec);
        if self.hdr {
            text.push_str(" HDR");
        }
        text.push('\n');
        if let Some(seeders) = self.seeders {
            text.push_str(&format!("👤 {seeders} "));
        }
        if let Some(size) = self.gigabytes {
            text.push_str(&format!("💾 {size} GB"));
        }
        text
    }
}

fn label() -> impl Strategy<Value = Label> {
    (
        prop_oneof![
            2 => Just("2160p"),
            2 => Just("1080p"),
            1 => proptest::sample::select(vec!["720p", "480p", ""]),
        ],
        proptest::sample::select(vec!["x264", "HEVC", "AV1", ""]),
        any::<bool>(),
        proptest::option::of(prop_oneof![Just(0), 1u32..100, 90u32..100, 100u32..1000]),
        proptest::option::of(prop_oneof![1u32..=20, 21u32..=80]),
    )
        .prop_map(|(resolution, codec, hdr, seeders, gigabytes)| Label {
            resolution,
            codec,
            hdr,
            seeders,
            gigabytes,
        })
}

/// A direct link, a torrent or something that can't be played, with hashes, URLs, labels and
/// binge groups from pools small enough to collide across addons and lookups.
fn stream() -> impl Strategy<Value = StreamSource> {
    let transport = prop_oneof![
        3 => (0..3u8).prop_map(|n| serde_json::json!({ "url": format!("https://cdn.test/{n}.mkv") })),
        3 => ((0..3u8), 0..2u32).prop_map(|(hash, file)| {
            serde_json::json!({ "infoHash": hash.to_string().repeat(40), "fileIdx": file })
        }),
        1 => Just(serde_json::json!({ "ytId": "trailer" })),
    ];
    let binge = proptest::option::of(proptest::sample::select(vec!["web", "bluray"]));
    (transport, label(), binge).prop_map(|(mut stream, label, binge)| {
        if let Some(binge) = binge {
            stream["behaviorHints"] = serde_json::json!({ "bingeGroup": binge });
        }
        source(stream, &label.text())
    })
}

fn lookup() -> impl Strategy<Value = Vec<StreamGroup>> {
    proptest::collection::vec(proptest::collection::vec(stream(), 0..5), 1..4).prop_map(groups)
}

fn everything(groups: &[StreamGroup]) -> Vec<(SourceRef, &StreamSource)> {
    groups
        .iter()
        .enumerate()
        .flat_map(|(group, item)| match &item.state {
            StreamState::Ready(streams) => streams
                .iter()
                .enumerate()
                .map(|(stream, source)| (at(group, stream), source))
                .collect(),
            _ => vec![],
        })
        .collect()
}

/// What this video last played: some stream of an earlier lookup, which may since have gone or
/// had its label drift.
fn last_source() -> impl Strategy<Value = Option<LastSource>> {
    (lookup(), any::<prop::sample::Index>()).prop_map(|(before, pick)| {
        let streams = everything(&before);
        (!streams.is_empty()).then(|| playing(before.clone(), streams[pick.index(streams.len())].0))
    })
}

fn taste() -> impl Strategy<Value = Taste> {
    let support = || prop_oneof![3 => Just(Some(false)), 1 => Just(Some(true)), 1 => Just(None)];
    let decoders =
        (support(), support(), support(), support()).prop_map(|(h264, hevc, vp9, av1)| Decoders {
            h264,
            hevc,
            hevc_10bit: hevc,
            vp9,
            av1,
        });
    (
        proptest::sample::select(vec![
            Profile::Compatibility,
            Profile::Balanced,
            Profile::High,
        ]),
        decoders,
        proptest::option::of(any::<bool>()),
        proptest::collection::vec(label().prop_map(|label| Traits::parse(&label.text())), 0..4),
    )
        .prop_map(|(profile, decoders, hdr, strained)| Taste {
            profile,
            decoders,
            hdr,
            strained,
        })
}

fn party() -> Pick {
    Pick::Party {
        host: PartyRelease {
            addon: "host.addon".into(),
            torrent: None,
            label: "Film".into(),
            binge_group: None,
            file_name: None,
            file_size: None,
            cached: None,
        },
        accepted: None,
    }
}

/// The printed number after `marker`, read the way the test wrote it.
fn printed(source: &StreamSource, marker: &str) -> Option<u32> {
    let text = source.title.as_deref()?.split_once(marker)?.1;
    text.split_whitespace().next()?.parse().ok()
}

fn direct(source: &StreamSource) -> bool {
    matches!(resolve(source), Ok(ResolvedSource::Http(_)))
}

fn dead(source: &StreamSource) -> bool {
    !direct(source) && printed(source, "👤 ") == Some(0)
}

/// Where each source of `order` stands in the lookup.
fn streams<'a>(groups: &'a [StreamGroup], order: &[SourceRef]) -> Vec<&'a StreamSource> {
    let all = everything(groups);
    order
        .iter()
        .map(|wanted| all.iter().find(|(at, _)| at == wanted).unwrap().1)
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 512,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// A resume spun until every addon answered once its link had drifted (46aba9954,
    /// 10ef1d4ba): when the wait runs out, a resume starts what it would have at the end.
    #[test]
    fn a_resume_that_stops_waiting_starts_what_the_finished_lookup_would(
        groups in lookup(),
        last in last_source(),
        taste in taste(),
    ) {
        let advice = Advice { capacity: None, taste };
        let chosen = Pick::Ranked.after_wait(&groups, last.as_ref(), &advice);
        prop_assert_eq!(chosen, Pick::Ranked.last(&groups, last.as_ref(), &advice));
        prop_assert_eq!(chosen.is_some(), !ranked(&groups).is_empty());
        // The next episode may keep waiting, but never settles for anything else.
        let binge = Pick::Binge("web".into());
        let chosen = binge.after_wait(&groups, last.as_ref(), &advice);
        prop_assert!(chosen.is_none() || chosen == binge.last(&groups, last.as_ref(), &advice));
        prop_assert_eq!(party().after_wait(&groups, last.as_ref(), &advice), None);
    }

    /// A resume could open another addon's copy or another release (10ef1d4ba).
    #[test]
    fn a_resume_stays_with_the_addon_and_release_it_played(
        before in lookup(),
        pick in any::<prop::sample::Index>(),
        after in lookup(),
    ) {
        let played = everything(&before);
        prop_assume!(!played.is_empty());
        let (was_at, was) = played[pick.index(played.len())];
        let last = playing(before.clone(), was_at);
        let addon = &before[was_at.group].addon;
        if let Some(found) = last.find(&after) {
            prop_assert_eq!(&after[found.group].addon, addon);
            prop_assert!(ranked(&after).contains(&found));
        }
        let binge = &was.stream.behavior_hints.binge_group;
        match last.release(&after) {
            Some(found) => {
                let source = streams(&after, &[found])[0];
                prop_assert!(binge.is_some());
                prop_assert_eq!(&source.stream.behavior_hints.binge_group, binge);
            }
            None => {
                let offered = binge.is_some()
                    && streams(&after, &ranked(&after))
                        .iter()
                        .any(|source| source.stream.behavior_hints.binge_group == *binge);
                prop_assert!(!offered);
            }
        }
        // Still listed by its addon, a stream is found again.
        if resolve(was).is_ok() {
            prop_assert!(last.find(&before).is_some());
        }
    }

    /// Dead torrents and preferences could lead the list (9cd2316db).
    #[test]
    fn every_playable_source_is_ranked_once_and_reliability_comes_first(
        groups in lookup(),
        taste in taste(),
    ) {
        let mut playable: Vec<(usize, usize)> = everything(&groups)
            .iter()
            .filter(|(_, source)| resolve(source).is_ok())
            .map(|(at, _)| (at.group, at.stream))
            .collect();
        playable.sort_unstable();
        let plain = ranked(&groups);
        let preferred = recommended(&groups, &taste);
        for order in [&plain, &preferred] {
            let mut listed: Vec<_> = order.iter().map(|at| (at.group, at.stream)).collect();
            listed.sort_unstable();
            prop_assert_eq!(&listed, &playable);
            let listed = streams(&groups, order);
            prop_assert!(listed.windows(2).all(|pair| !dead(pair[0]) || dead(pair[1])));
        }
        // With no preference, a direct link of any ordinary size is ahead of every torrent.
        let listed = streams(&groups, &plain);
        let first_torrent = listed.iter().position(|source| !direct(source));
        for (place, source) in listed.iter().enumerate() {
            if direct(source) && printed(source, "💾 ").is_none_or(|size| size <= 40) {
                prop_assert!(first_torrent.is_none_or(|torrent| place < torrent));
            }
        }
        // No preference puts an ordinary torrent above a direct link that isn't oversized.
        let listed = streams(&groups, &preferred);
        let ordinary = listed.iter().position(|source| {
            !direct(source) && printed(source, "👤 ").is_none_or(|seeders| seeders < 100)
        });
        for (place, source) in listed.iter().enumerate() {
            if direct(source) && printed(source, "💾 ").is_none_or(|size| size <= 20) {
                prop_assert!(
                    ordinary.is_none_or(|torrent| place < torrent),
                    "{:?} behind {:?}",
                    source.title,
                    ordinary.map(|torrent| &listed[torrent].title),
                );
            }
        }
    }
}
