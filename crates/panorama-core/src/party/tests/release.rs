use serde_json::{Value, json};

use super::*;
use crate::addons::{AddonKey, StreamGroup, StreamSource, StreamState};

const HASH: &str = "dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c";

fn source(stream: Value, title: &str) -> StreamSource {
    StreamSource {
        stream: serde_json::from_value(stream).unwrap(),
        name: Some("Addon".into()),
        title: Some(title.into()),
        description: None,
    }
}

fn torrent(hash: &str, file_idx: u64, title: &str) -> StreamSource {
    source(json!({ "infoHash": hash, "fileIdx": file_idx }), title)
}

fn link(url: &str, title: &str, binge_group: Option<&str>) -> StreamSource {
    source(
        json!({ "url": url, "behaviorHints": { "bingeGroup": binge_group } }),
        title,
    )
}

fn group(key: &str, streams: Vec<StreamSource>) -> StreamGroup {
    StreamGroup {
        addon: serde_json::from_value::<AddonKey>(key.into()).unwrap(),
        name: key.into(),
        embedded: false,
        state: StreamState::Ready(streams),
    }
}

#[test]
fn of_reads_manifest_torrent_label_and_binge_group() {
    let host = group(
        "com.stremio.sourcebox.addon#1a2b",
        vec![source(
            json!({
                "infoHash": HASH.to_uppercase(),
                "fileIdx": 3,
                "behaviorHints": { "bingeGroup": "sourcebox|1080p" },
            }),
            "Film 1080p",
        )],
    );
    let StreamState::Ready(streams) = &host.state else {
        unreachable!()
    };
    let release = PartyRelease::of(&host, &streams[0]);
    assert_eq!(release.addon, "com.stremio.sourcebox.addon");
    assert_eq!(
        release.torrent,
        Some(TorrentRef {
            info_hash: HASH.into(),
            file_idx: Some(3),
        })
    );
    assert_eq!(release.label, "Addon\nFilm 1080p");
    assert_eq!(release.binge_group.as_deref(), Some("sourcebox|1080p"));
}

#[test]
fn salted_addon_suffix_is_ignored() {
    let host = group(
        "org.debrid#aaaa",
        vec![link("https://debrid.test/a?token=1", "Film", None)],
    );
    let StreamState::Ready(streams) = &host.state else {
        unreachable!()
    };
    let release = PartyRelease::of(&host, &streams[0]);
    let member = [group(
        "org.debrid#ffff",
        vec![link("https://debrid.test/a?token=1", "Film", None)],
    )];
    assert_eq!(release.addon, "org.debrid");
    assert_eq!(
        against(&release, &member[0]),
        Compatibility::Likely(Evidence::Label)
    );
}

#[test]
fn torrent_matches_from_any_addon() {
    let host = group("com.sourcebox#1", vec![torrent(HASH, 1, "Sourcebox label")]);
    let StreamState::Ready(streams) = &host.state else {
        unreachable!()
    };
    let release = PartyRelease::of(&host, &streams[0]);
    let member = vec![
        group("com.sourcebox#2", vec![torrent(HASH, 2, "Sourcebox label")]),
        group("com.other#3", vec![torrent(HASH, 1, "Another label")]),
    ];
    assert_eq!(find_exact(&release, &member), Some((1, 0)));
}

fn against(release: &PartyRelease, group: &StreamGroup) -> Compatibility {
    let StreamState::Ready(streams) = &group.state else {
        unreachable!()
    };
    ReleaseMetadata::of(group, &streams[0]).against(&release.into())
}

/// How a member's link labelled `yours` lines up with a host's labelled `host`, from
/// different addons so the label alone says nothing.
fn named(host: &str, yours: &str) -> Compatibility {
    let release = PartyRelease {
        cached: None,
        addon: "org.host".into(),
        torrent: None,
        label: host.into(),
        binge_group: Some("same".into()),
        file_name: None,
        file_size: None,
    };
    against(
        &release,
        &group(
            "org.member#1",
            vec![link("https://cdn.test/1", yours, Some("same"))],
        ),
    )
}

#[test]
fn only_the_same_file_of_the_same_torrent_is_exact() {
    let release = |file_idx| PartyRelease {
        cached: None,
        addon: "org.host".into(),
        torrent: Some(TorrentRef {
            info_hash: HASH.into(),
            file_idx,
        }),
        label: "Film".into(),
        binge_group: None,
        file_name: None,
        file_size: None,
    };
    let second = group("org.member#1", vec![torrent(HASH, 2, "Film")]);
    assert_eq!(against(&release(Some(2)), &second), Compatibility::Exact);
    assert_eq!(
        against(&release(None), &second),
        Compatibility::Likely(Evidence::Torrent)
    );
    assert_eq!(
        against(&release(Some(1)), &second),
        Compatibility::Unknown(Doubt::OtherFile)
    );
    assert_eq!(find_exact(&release(Some(1)), &[second]), None);
}

#[test]
fn a_label_or_binge_group_is_never_exact() {
    let host = group(
        "org.debrid#1",
        vec![link("https://d.test/old", "Film 2160p", Some("d|2160p"))],
    );
    let StreamState::Ready(streams) = &host.state else {
        unreachable!()
    };
    let release = PartyRelease::of(&host, &streams[0]);
    let same_label = group(
        "org.debrid#2",
        vec![link("https://d.test/new", "Film 2160p", Some("d|2160p"))],
    );
    assert_eq!(
        against(&release, &same_label),
        Compatibility::Likely(Evidence::Label)
    );
    let same_binge = group(
        "org.debrid#2",
        vec![link("https://d.test/new", "Film REPACK", Some("d|2160p"))],
    );
    assert_eq!(
        against(&release, &same_binge),
        Compatibility::Unknown(Doubt::Unnamed)
    );
    assert_eq!(find_exact(&release, &[same_label, same_binge]), None);
}

#[test]
fn differently_named_cuts_conflict() {
    for (host, yours, cuts) in [
        (
            "Film.2003.Theatrical.1080p",
            "Film.2003.EXTENDED.720p",
            (Cut::Theatrical, Cut::Extended),
        ),
        (
            "Film (2005) Director\u{2019}s Cut 1080p",
            "Film 2005 Theatrical Cut",
            (Cut::Directors, Cut::Theatrical),
        ),
        (
            "Film.1982.The.Final.Cut.2160p",
            "Film.1982.DC.1080p",
            (Cut::Final, Cut::Directors),
        ),
        (
            "The Film Extended Edition (2001)",
            "The.Film.2001.Directors.Cut",
            (Cut::Extended, Cut::Directors),
        ),
    ] {
        assert_eq!(
            named(host, yours),
            Compatibility::Conflict {
                host: cuts.0,
                yours: cuts.1
            },
            "{host} / {yours}"
        );
    }
}

#[test]
fn names_that_leave_the_cut_open_need_the_members_word() {
    use Compatibility::{Likely, Unknown};
    for (host, yours, verdict) in [
        (
            "Film.2003.EXTENDED.2160p",
            "Film 2003 Extended Cut 720p",
            Likely(Evidence::Cut(Cut::Extended)),
        ),
        (
            "Film.2003.2160p.WEB-DL",
            "Film.2003.720p.WEBRip",
            Likely(Evidence::Medium(Medium::Web)),
        ),
        (
            "Film.2003.2160p.WEB-DL",
            "Film.2003.720p.BluRay",
            Unknown(Doubt::Unnamed),
        ),
        (
            "Film.2003.EXTENDED.BluRay",
            "Film.2003.BluRay",
            Unknown(Doubt::OnlyHostNames(Cut::Extended)),
        ),
        (
            "Film.2003.BluRay",
            "Film.2003.Unrated.BluRay",
            Unknown(Doubt::OnlyYoursNames(Cut::Unrated)),
        ),
        // A pack of both cuts, and two names studios use for one edit.
        (
            "Film 2003 Extended and Theatrical",
            "Film 2003 Extended",
            Unknown(Doubt::Ambiguous),
        ),
        (
            "Film 2003 Unrated",
            "Film 2003 Extended",
            Unknown(Doubt::Ambiguous),
        ),
        (
            "Show.S01E02.1080p.WEB-DL",
            "Show.S01E03.1080p.WEB-DL",
            Compatibility::DifferentEpisode,
        ),
        (
            "Show.S01E01.1080p.WEB-DL",
            "Show.S01E01-E02.1080p.WEB-DL",
            Compatibility::DifferentEpisode,
        ),
        (
            "Film\nFilm.2003.1080p-GRP.mkv",
            "Other text\nFilm.2003.1080p-GRP.mkv",
            Likely(Evidence::FileName),
        ),
    ] {
        assert_eq!(named(host, yours), verdict, "{host} / {yours}");
    }
}

#[test]
fn a_different_episode_cannot_be_confirmed_even_in_the_same_pack() {
    let host = group("a#1", vec![torrent(HASH, 1, "Show.S01E01")]);
    let StreamState::Ready(streams) = &host.state else {
        unreachable!()
    };
    let release = PartyRelease::of(&host, &streams[0]);
    let other = group("a#2", vec![torrent(HASH, 2, "Show.S01E02")]);
    assert!(against(&release, &other).blocked());
}

#[test]
fn a_title_is_not_a_cut() {
    for (host, yours) in [
        ("Uncut.Gems.2019.WEB-DL", "Uncut Gems (2019) WEBRip"),
        ("The.Final.Cut.2004.WEB-DL", "The Final Cut 2004 WEBRip"),
        ("Film.2003.WEB-DL", "Film.2003.WEB-DL.Non-Extended"),
        ("Film.2003.WEB-DL", "Film 2003 WEB-DL Theatrical Audio"),
        ("DC.League.2022.WEB-DL", "DC League 2022 WEBRip"),
    ] {
        assert_eq!(
            named(host, yours),
            Compatibility::Likely(Evidence::Medium(Medium::Web)),
            "{host} / {yours}"
        );
    }
}

#[test]
fn resolution_reads_the_encode_not_the_disc() {
    let of = |label: &str| {
        let group = group("a#1", vec![link("https://cdn.test/1", label, None)]);
        let StreamState::Ready(streams) = &group.state else {
            unreachable!()
        };
        ReleaseMetadata::of(&group, &streams[0]).resolution()
    };
    assert_eq!(of("Film UHD BluRay 1080p"), Some(1080));
    assert_eq!(of("Film 4K"), Some(2160));
    assert_eq!(of("Film"), None);
}

#[test]
fn debug_hides_label() {
    let mut leaky = media();
    leaky.release.label = "Sourcebox\nhttps://debrid.test/secret-key/x.mkv".into();
    for text in [
        format!("{leaky:?}"),
        format!("{:?}", leaky.release),
        format!("{:?}", ReleaseMetadata::from(&leaky.release)),
        format!(
            "{:?}",
            Down::Load {
                offer: None,
                media: leaky,
                revision: 1
            }
        ),
    ] {
        assert!(!text.contains("secret-key"), "{text}");
        assert!(!text.contains("Sourcebox"), "{text}");
        assert!(!text.contains("sourcebox|1080p"), "{text}");
    }
    let text = format!("{:?}", media());
    assert!(
        text.contains("tt0111161") && text.contains("torrent: true"),
        "{text}"
    );
}

fn debrid(label: &str, name: Option<&str>, size: Option<u64>) -> StreamGroup {
    group(
        "org.debrid#1",
        vec![source(
            json!({
                "url": "https://d.test/x",
                "behaviorHints": { "filename": name, "videoSize": size },
            }),
            label,
        )],
    )
}

#[test]
fn a_debrid_file_of_the_same_name_and_size_is_exact_however_its_label_reads() {
    const NAME: &str = "The.Film.2026.1080p.BluRay.x264-GRP.mkv";
    let hosts = |name, size| {
        let group = debrid("\u{26A1} Bluray \u{2605} 4d", name, size);
        let StreamState::Ready(streams) = &group.state else {
            unreachable!()
        };
        PartyRelease::of(&group, &streams[0])
    };
    let mine = [debrid("Bluray 5d", Some(NAME), Some(16_428_000_000))];
    let same = hosts(Some(NAME), Some(16_428_000_000));
    assert_eq!(against(&same, &mine[0]), Compatibility::Exact);
    assert_eq!(find_exact(&same, &mine), Some((0, 0)));
    for doubtful in [
        hosts(Some(NAME), None),
        hosts(Some(NAME), Some(0)),
        hosts(Some(NAME), Some(16_000_000_000)),
    ] {
        assert_eq!(
            against(&doubtful, &mine[0]),
            Compatibility::Likely(Evidence::FileName)
        );
    }
}

mod properties {
    use super::*;
    use proptest::prelude::*;

    const HASHES: [&str; 2] = [HASH, "0000000000000000000000000000000000000000"];
    const NAMES: [&str; 3] = [
        "The.Film.2026.1080p.BluRay.x264-GRP.mkv",
        "The.Film.2026.2160p.WEB-DL-GRP.mkv",
        "Show.S01E02.1080p.WEB-DL.mkv",
    ];

    /// The marks an addon prints around a release: cache state, age, size, edition words.
    /// Never an episode or a video file name, which say what the file is.
    fn noise() -> impl Strategy<Value = String> {
        let mark = prop_oneof![
            Just("\u{26A1}"),
            Just("\u{2605}"),
            Just("cached"),
            Just("4d"),
            Just("RD+"),
            Just("16.4 GB"),
            Just("Bluray"),
            Just("WEB-DL"),
            Just("Extended"),
            Just("Theatrical Cut"),
            Just("1080p"),
            Just("\n"),
        ];
        proptest::collection::vec(mark, 0..6).prop_map(|marks| marks.join(" "))
    }

    /// What one addon says of one file.
    #[derive(Clone, Debug)]
    struct Copy {
        hash: Option<usize>,
        file_idx: Option<u64>,
        name: Option<usize>,
        size: Option<u64>,
        label: String,
    }

    fn copy() -> impl Strategy<Value = Copy> {
        (
            proptest::option::weighted(0.3, 0..HASHES.len()),
            proptest::option::of(0u64..2),
            proptest::option::weighted(0.8, 0..NAMES.len()),
            proptest::option::weighted(0.8, prop_oneof![Just(0u64), Just(7), Just(8)]),
            noise(),
        )
            .prop_map(|(hash, file_idx, name, size, label)| Copy {
                hash,
                file_idx,
                name,
                size,
                label,
            })
    }

    fn streams(copy: &Copy) -> StreamGroup {
        let mut stream = json!({
            "behaviorHints": {
                "filename": copy.name.map(|at| NAMES[at]),
                "videoSize": copy.size,
            },
        });
        match copy.hash {
            Some(at) => {
                stream["infoHash"] = HASHES[at].into();
                stream["fileIdx"] = json!(copy.file_idx);
            }
            None => stream["url"] = "https://d.test/x".into(),
        }
        group("org.debrid#1", vec![source(stream, &copy.label)])
    }

    fn metadata(copy: &Copy) -> ReleaseMetadata {
        let group = streams(copy);
        let StreamState::Ready(streams) = &group.state else {
            unreachable!()
        };
        ReleaseMetadata::of(&group, &streams[0])
    }

    fn released(copy: &Copy) -> PartyRelease {
        let group = streams(copy);
        let StreamState::Ready(streams) = &group.state else {
            unreachable!()
        };
        PartyRelease::of(&group, &streams[0])
    }

    /// Whether the two provably name one file: by torrent and file in it, or by the file's
    /// name and size when the torrents don't already say it is another file.
    fn one_file(host: &Copy, yours: &Copy) -> bool {
        let same_torrent = host.hash.is_some() && host.hash == yours.hash;
        if same_torrent && host.file_idx == yours.file_idx {
            return true;
        }
        if same_torrent && host.file_idx.is_some() && yours.file_idx.is_some() {
            return false;
        }
        let named = |copy: &Copy| Some((copy.name?, copy.size.filter(|size| *size > 0)?));
        named(host).is_some() && named(host) == named(yours)
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// Guards a friend with the host's own file being told it matches nothing (f6c66f60b).
        #[test]
        fn a_copy_that_names_its_file_is_exact_against_itself(copy in copy()) {
            let own = metadata(&copy);
            prop_assert_eq!(
                own.against(&own) == Compatibility::Exact,
                own.names_a_file(),
                "{:?}", copy
            );
        }

        /// Guards a new label hiding that a file of the same name and size is the same (f6c66f60b).
        #[test]
        fn the_same_name_and_size_is_exact_however_the_labels_read(
            name in 0..NAMES.len(),
            size in 1u64..u64::MAX,
            host_label in noise(),
            label in noise(),
        ) {
            let copy = |label| Copy {
                hash: None,
                file_idx: None,
                name: Some(name),
                size: Some(size),
                label,
            };
            let verdict = metadata(&copy(label)).against(&metadata(&copy(host_label)));
            prop_assert_eq!(verdict, Compatibility::Exact);
        }

        /// Guards the member's copy being chosen for them on less than proof (f6c66f60b).
        #[test]
        fn find_exact_picks_the_hosts_file_and_nothing_less(
            host in copy(),
            mine in proptest::collection::vec(copy(), 0..5),
        ) {
            let groups = mine.iter().map(streams).collect::<Vec<_>>();
            let found = find_exact(&released(&host), &groups);
            prop_assert_eq!(
                found,
                mine.iter().position(|copy| one_file(&host, copy)).map(|at| (at, 0)),
                "host {:?}", host
            );
        }
    }
}
