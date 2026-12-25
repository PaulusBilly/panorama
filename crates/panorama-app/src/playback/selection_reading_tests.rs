//! A source is read once a lookup, and what was read earlier ranks as a fresh reading would.
use super::{
    ranking::{at, groups, playing, source},
    *,
};
use crate::{
    performance::Decoders,
    playback::{
        source_prefs::{HdrFilter, Order, SourcePrefs},
        traits::READS,
    },
};
use panorama_core::addons::FailureKind;
use proptest::{collection::vec, option, prelude::*, sample::select};
use std::{hint::black_box, time::Instant};

/// Links and torrents labelled at the length addons print, from `addons` of `each` sources.
fn long_labels(addons: usize, each: usize) -> Vec<StreamGroup> {
    let label = |addon: usize, n: usize| {
        format!(
            "🎬 The Film Name {n} (2024) {} WEB-DL DV HDR10+ H.265 DDP5.1 Atmos-GROUP{addon}\n\
             📺 HEVC 🎨 HDR10+ | DV 🔊 Atmos | DD+ 5.1\n💾 {}.{} GB 👤 {} ⚙ Tracker-{addon}\n\
             🌐 English / Italian / French / Multi Subs\n\
             📁 The.Film.Name.{n}.2024.AMZN.WEB-DL.DDP5.1.Atmos.DV.HDR10P.H.265-GROUP{addon}.mkv\n🔍 {}",
            ["2160p", "1080p", "720p", "480p"][n % 4],
            n % 40 + 1,
            n % 10,
            n % 300,
            "indexer detail ".repeat(8)
        )
    };
    let addon = |addon: usize| {
        (0..each)
            .map(|n| {
                let stream = if n % 2 == 0 {
                    serde_json::json!({ "url": format!("https://cdn.test/{addon}/{n}.mkv") })
                } else {
                    let hash = format!("{:040x}", addon * 1000 + n);
                    serde_json::json!({ "infoHash": hash, "fileIdx": 0 })
                };
                source(stream, &label(addon, n))
            })
            .collect()
    };
    groups((0..addons).map(addon).collect())
}

/// Each answer of a lookup whose addons reply one at a time, listing the earlier ones again.
fn answers(all: &[StreamGroup]) -> Vec<Arc<Vec<StreamGroup>>> {
    (1..=all.len())
        .map(|n| Arc::new(all[..n].to_vec()))
        .collect()
}

fn reads(run: impl FnOnce()) -> usize {
    let before = READS.get();
    run();
    READS.get() - before
}

#[test]
fn a_source_is_read_once_however_many_addons_answer_after_it() {
    let mut all = long_labels(8, 10);
    // An addon with an order of its own has its sources ranked again.
    all[3].name = "AIOStreams".into();
    let taste = Taste {
        sources: SourcePrefs {
            hdr: HdrFilter::NoDolbyVision,
            ..Default::default()
        },
        legacy_renderer: true,
        ..Default::default()
    };
    let page = || {
        let mut reading = Reading::default();
        for answer in answers(&all) {
            reading.follow(&answer);
            black_box((reading.playable(), reading.automatic(&taste)));
        }
    };
    assert_eq!(reads(page), 80);
    assert_eq!(
        reads(|| {
            black_box(automatic(&all, &taste));
        }),
        80
    );
    // Looking for the last source reads its own addon; waiting for a release nobody has, nothing.
    let last = playing(all.clone(), at(5, 2));
    assert_eq!(reads(|| assert_eq!(last.find(&all), Some(at(5, 2)))), 10);
    assert_eq!(
        reads(|| assert_eq!(binge_source(&all, "web", &taste), None)),
        0
    );
    assert_eq!(reads(|| assert!(any_playable(&all))), 0);
}

/// One label, from everything ranking looks for and what it must not mistake for it.
fn label() -> impl Strategy<Value = String> {
    const WORDS: [&str; 62] = [
        "2160p",
        "1080p",
        "720p",
        "480p",
        "4K",
        "Ultra HD",
        "HD",
        "DTS-HD MA",
        "x264",
        "H.265",
        "HEVC",
        "AV1",
        "VP9",
        "10bit",
        "8-bit",
        "HDR",
        "HDR10+",
        "DV",
        "Dolby Vision",
        "DV HDR10",
        "SDR",
        "REMUX",
        "Profile 7",
        "👤 0",
        "👤 7",
        "👥 140",
        "Seeders: 0",
        "seeds 900",
        "👤 1,234",
        "🌱 99",
        "4.2 GB",
        "61 GB",
        "700MB",
        "1,5 GiB",
        "8 MB/s",
        "0 GB",
        "25 Mbps",
        "9.5 Mb/s",
        "[TB⚡]",
        "[TB⏳]",
        "[RD+]",
        "[RD download]",
        "uncached",
        "❌ Not Ready",
        "⚡ Ready",
        "Web Link",
        "FRENCH",
        "ENG",
        "Dual Audio",
        "🇫🇷",
        "🇬🇧🇮🇹",
        "🇰🇷 Korean Subs",
        "Subs: German",
        "Subtitles",
        "MULTi",
        "Film",
        "(2024)",
        "Atmos",
        "\n",
        "\n",
        "\n",
        "|",
    ];
    vec(select(&WORDS[..]), 0..9).prop_map(|words| words.join(" "))
}

fn stream() -> impl Strategy<Value = StreamSource> {
    let transport = prop_oneof![
        4 => (0..6u8).prop_map(|n| serde_json::json!({ "url": format!("https://cdn.test/{n}.mkv") })),
        4 => (0..6u8, option::of(0..2u32)).prop_map(|(hash, file)| {
            serde_json::json!({ "infoHash": hash.to_string().repeat(40), "fileIdx": file })
        }),
        1 => (0..6u8).prop_map(|hash| {
            let hash = hash.to_string().repeat(40);
            serde_json::json!({ "url": format!("magnet:?xt=urn:btih:{hash}") })
        }),
        1 => Just(serde_json::json!({ "url": "magnet:?xt=broken" })),
        1 => Just(serde_json::json!({ "url": "https://a.party.invalid/x" })),
        1 => Just(serde_json::json!({ "ytId": "trailer" })),
    ];
    let hints = (
        option::of(select(vec!["web", "bluray"])),
        option::of(select(vec![
            "a.mkv",
            "Film.2160p.DV.mkv",
            "Film.1080p.FRENCH.mkv",
        ])),
        option::of(select(vec![0u64, 3 << 30, 45 << 30])),
    );
    // The core gives one text as both title and description, but nothing here relies on it.
    let texts = prop_oneof![
        4 => option::of(label()).prop_map(|text| (text.clone(), text)),
        1 => (option::of(label()), option::of(label())),
    ];
    (transport, hints, option::of(label()), texts).prop_map(
        |(mut stream, (binge, file, size), name, (title, description))| {
            stream["behaviorHints"] =
                serde_json::json!({ "bingeGroup": binge, "filename": file, "videoSize": size });
            StreamSource {
                stream: serde_json::from_value(stream).unwrap(),
                name,
                title,
                description,
            }
        },
    )
}

fn lookup(groups: usize, each: usize) -> impl Strategy<Value = Vec<StreamGroup>> {
    let group = (
        select(vec!["com.one", "com.two", "com.three", "com.aiostreams"]),
        0..2u8,
        select(vec!["One", "Two", "AIOStreams | Mine"]),
        any::<bool>(),
        prop_oneof![
            8 => vec(stream(), 0..each).prop_map(StreamState::Ready),
            1 => Just(StreamState::Empty),
            1 => Just(StreamState::Failed(FailureKind::Offline)),
        ],
    );
    let group = group.prop_map(|(id, copy, name, embedded, state)| StreamGroup {
        addon: serde_json::from_value(format!("{id}#{copy}").into()).unwrap(),
        name: name.into(),
        embedded,
        state,
    });
    vec(group, 0..groups)
}

fn taste() -> impl Strategy<Value = Taste> {
    let order = || select(Order::ALL.to_vec());
    let sources = (
        order(),
        option::of((select(vec!["com.one", "com.aiostreams"]), order())),
        select(vec![0u32, 0, 5, 50]),
        (any::<bool>(), any::<bool>(), any::<bool>()),
        select(HdrFilter::ALL.to_vec()),
        option::of(select(vec!["en", "fr", "ja", "ko", "xx"])),
    );
    let sources = sources.prop_map(|(order, own, max_gb, flags, hdr, language)| SourcePrefs {
        order,
        addons: (own.into_iter())
            .map(|(id, order)| (id.to_owned(), order))
            .collect(),
        max_gb,
        hide_unready: flags.0,
        hide_torrents: flags.1,
        dedupe: flags.2,
        hdr,
        language: language.map(Into::into),
    });
    let support = || option::of(any::<bool>());
    (
        sources,
        select(vec![
            Profile::Compatibility,
            Profile::Balanced,
            Profile::High,
        ]),
        (support(), support(), support()),
        support(),
        vec(label().prop_map(|label| Traits::parse(&label)), 0..2),
        option::of(select(vec![1500.0, 7200.0])),
        option::of(select(vec![3.0, 12.0, 60.0])),
        any::<bool>(),
    )
        .prop_map(
            |(sources, profile, decodes, hdr, strained, seconds, budget, legacy_renderer)| Taste {
                profile,
                decoders: Decoders {
                    h264: decodes.0,
                    hevc: decodes.1,
                    hevc_10bit: decodes.2,
                    vp9: decodes.0,
                    av1: decodes.1,
                },
                hdr,
                strained,
                seconds,
                budget,
                legacy_renderer,
                sources,
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 256,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Addons answer in any order and may be asked again, so groups move, change and repeat.
    #[test]
    fn a_reading_kept_through_a_lookup_ranks_as_a_fresh_one(
        all in lookup(6, 6),
        again in lookup(3, 6),
        order in vec(any::<prop::sample::Index>(), 1..6),
        taste in taste(),
    ) {
        let mut reading = Reading::default();
        let mut heard: Vec<StreamGroup> = vec![];
        for index in order {
            let pool = if heard.len() % 3 == 2 { &again } else { &all };
            if !pool.is_empty() {
                heard.insert(index.index(heard.len() + 1), pool[index.index(pool.len())].clone());
            }
            let groups = Arc::new(heard.clone());
            reading.follow(&groups);
            prop_assert_eq!(reading.playable(), ranked(&groups).len());
            prop_assert_eq!(any_playable(&groups), !ranked(&groups).is_empty());
            prop_assert_eq!(reading.recommended(&taste), recommended(&groups, &taste));
            prop_assert_eq!(reading.automatic(&taste), automatic(&groups, &taste));
            prop_assert_eq!(reading.binge_source("web", &taste), binge_source(&groups, "web", &taste));
        }
    }
}

/// Run with `--ignored --nocapture`.
#[test]
#[ignore = "prints how long ranking takes"]
fn ranking_speed() {
    fn best<T>(mut run: impl FnMut() -> T) -> f64 {
        let times = (0..5).map(|_| {
            let start = Instant::now();
            black_box(run());
            start.elapsed().as_secs_f64() * 1e3
        });
        times.fold(f64::MAX, f64::min)
    }
    for (addons, each, name) in [
        (1, 1, ""),
        (1, 30, ""),
        (1, 30, "AIOStreams"),
        (5, 50, ""),
        (10, 100, ""),
        (10, 100, "AIOStreams"),
        (20, 100, ""),
        (20, 200, ""),
    ] {
        let mut all = long_labels(addons, each);
        all.iter_mut().for_each(|group| group.name.push_str(name));
        let answers = answers(&all);
        let (last, earlier) = answers.split_last().unwrap();
        let taste = Taste::default();
        let french = Taste {
            sources: SourcePrefs {
                language: Some("fr".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let page = |reading: &mut Reading, answer, taste: &Taste| {
            reading.follow(answer);
            black_box((reading.playable(), reading.automatic(taste)));
        };
        let whole = |taste: &Taste| {
            best(|| {
                let mut reading = Reading::default();
                (answers.iter()).for_each(|answer| page(&mut reading, answer, taste));
            })
        };
        let last_answer = (0..5).map(|_| {
            let mut reading = Reading::default();
            (earlier.iter()).for_each(|answer| page(&mut reading, answer, &taste));
            let start = Instant::now();
            page(&mut reading, last, &taste);
            start.elapsed().as_secs_f64() * 1e3
        });
        let played = playing(all.clone(), at(addons - 1, 0));
        println!(
            "{addons} x {each} {name}: last answer {:.3} ms, all {:.3}, all with a language {:.3}, \
             ranked once {:.3}, find the last source {:.3}, any playable {:.4}",
            last_answer.fold(f64::MAX, f64::min),
            whole(&taste),
            whole(&french),
            best(|| automatic(&all, &taste)),
            best(|| played.find(&all)),
            best(|| any_playable(&all)),
        );
    }
}
