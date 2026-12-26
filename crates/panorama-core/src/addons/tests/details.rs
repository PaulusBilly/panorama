use super::*;

#[tokio::test(start_paused = true)]
async fn unknown_film_shows_details_with_no_sources_state() {
    let fake = Fake::default();
    let addons = [addon(
        "meta.test",
        "meta",
        json!([]),
        json!(["meta"]),
        json!(["opaque:"]),
    )];
    fake.set(
        "meta.test",
        "meta",
        "opaque:123",
        Reply::json(json!({"meta":movie("opaque:123","Unknown film")})),
    );
    let client = client(&fake).await;
    let events = client
        .details(&addons, Kind::Movie, "opaque:123", None)
        .collect::<Vec<_>>()
        .await;
    assert!(matches!(&events[0], ResourceEvent::Fresh(film) if film.name == "Unknown film"));
    assert_eq!(
        client
            .metadata_base(&addons, Kind::Movie, "opaque:123")
            .await,
        Some(addons[0].as_core().transport_url.clone())
    );
    assert!(
        client
            .metadata_base(&[], Kind::Movie, "opaque:123")
            .await
            .is_none()
    );
    assert!(
        client
            .metadata_base(&addons, Kind::Movie, "bad/id")
            .await
            .is_none()
    );
    assert!(
        client
            .metadata_base(&addons, Kind::Movie, "opaque:missing")
            .await
            .is_none()
    );
    assert_eq!(
        client
            .streams(&addons, Kind::Movie, "opaque:123")
            .collect::<Vec<_>>()
            .await,
        [StreamsEvent::NoSources]
    );
}

#[tokio::test(start_paused = true)]
async fn details_chain_prefers_meta_addon_then_matching_addons_then_cinemeta() {
    let fake = Fake::default();
    let client = client(&fake).await;
    let addons = [
        home_addon("first.test"),
        home_addon("preferred.test"),
        addon(
            "skip.test",
            "skip",
            json!([]),
            json!([{"name":"meta","types":["movie"],"idPrefixes":["kitsu:"]}]),
            Value::Null,
        ),
    ];
    client
        .write(
            Key::pref("metaAddon").unwrap(),
            &client.addon_key(&addons[1]).unwrap(),
        )
        .await
        .unwrap();
    fake.set(
        "preferred.test",
        "meta",
        "tt1",
        Reply::json(json!({"meta":movie("wrong-id", "Wrong")})),
    );
    fake.set(
        "first.test",
        "meta",
        "tt1",
        Reply::json(json!({"metas":[]})),
    );
    fake.set(
        "v3-cinemeta.strem.io",
        "meta",
        "tt1",
        Reply::json(json!({"meta":movie("tt1", "Final")})),
    );
    let events = client
        .details(&addons, Kind::Movie, "tt1", None)
        .collect::<Vec<_>>()
        .await;
    assert!(matches!(&events[0], ResourceEvent::Fresh(film) if film.name == "Final"));
    assert_eq!(
        fake.hosts(),
        ["preferred.test", "first.test", "v3-cinemeta.strem.io"]
    );
    assert_eq!(
        client
            .metadata_base(&addons, Kind::Movie, "tt1")
            .await
            .map(|url| url.host_str().map(str::to_owned)),
        Some(Some("v3-cinemeta.strem.io".into()))
    );
    fake.calls.lock().unwrap().clear();
    fake.set(
        "first.test",
        "meta",
        "tt2",
        Reply::json(json!({"meta":movie("tt2","Explicit")})),
    );
    client
        .details(
            &addons,
            Kind::Movie,
            "tt2",
            Some(client.addon_key(&addons[0]).unwrap()),
        )
        .collect::<Vec<_>>()
        .await;
    assert_eq!(fake.hosts(), ["first.test"]);
}

#[tokio::test(start_paused = true)]
async fn streams_grouped_by_addon_in_account_order_with_failures_isolated() {
    let fake = Fake::default();
    let client = client(&fake).await;
    let addons = [
        home_addon("slow.test"),
        home_addon("ready.test"),
        home_addon("empty.test"),
        home_addon("down.test"),
    ];
    fake.set(
        "slow.test",
        "stream",
        "tt1",
        Reply::json(json!({"streams":[]})).delayed(61),
    );
    fake.set("ready.test", "stream", "tt1", Reply::json(json!({"streams":[{"url":"https://video.test/a","name":"Direct","title":"Movie","behaviorHints":{"notWebReady":true}}, {"infoHash":"0123456789012345678901234567890123456789","fileIdx":3}, {"externalUrl":"https://external.test"}]})).delayed(1));
    fake.set(
        "empty.test",
        "stream",
        "tt1",
        Reply::json(json!({"streams":[]})).delayed(1),
    );
    fake.set(
        "down.test",
        "stream",
        "tt1",
        Reply::error(FailureKind::Network).delayed(1),
    );
    let events = client
        .streams(&addons, Kind::Movie, "tt1")
        .collect::<Vec<_>>()
        .await;
    assert_eq!(events.len(), 3);
    let StreamsEvent::Groups(first) = &events[0] else {
        panic!("expected groups");
    };
    assert!(first.iter().any(|group| group.name == "ready.test"));
    assert!(!first.iter().any(|group| group.name == "slow.test"));
    let StreamsEvent::Slow(late) = &events[1] else {
        panic!("expected a slow addon to be told");
    };
    let StreamsEvent::Groups(groups) = &events[2] else {
        panic!("expected groups");
    };
    assert_eq!(late, groups);
    assert_eq!(
        groups
            .iter()
            .map(|group| group.name.as_str())
            .collect::<Vec<_>>(),
        ["slow.test", "ready.test", "empty.test", "down.test"]
    );
    assert_eq!(groups[0].state, StreamState::Failed(FailureKind::Timeout));
    let StreamState::Ready(sources) = &groups[1].state else {
        panic!("expected ready");
    };
    assert_eq!(sources.len(), 3);
    assert_eq!(sources[0].title.as_deref(), Some("Movie"));
    assert!(sources[0].stream.behavior_hints.not_web_ready);
    assert_eq!(groups[2].state, StreamState::Empty);
    assert_eq!(groups[3].state, StreamState::Failed(FailureKind::Network));
    assert_eq!(fake.maximum.load(Ordering::SeqCst), 4);
    assert_eq!(fake.active.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn streams_never_ask_stremio_local_files() {
    let fake = Fake::default();
    let client = client(&fake).await;
    let addons = [
        addon(
            "local.test",
            "org.stremio.local",
            json!([]),
            json!(["stream"]),
            Value::Null,
        ),
        home_addon("ready.test"),
    ];
    fake.set(
        "ready.test",
        "stream",
        "tt1",
        Reply::json(json!({"streams":[{"url":"https://video.test/a"}]})),
    );
    let events = client
        .streams(&addons, Kind::Movie, "tt1")
        .collect::<Vec<_>>()
        .await;
    let [StreamsEvent::Groups(groups)] = events.as_slice() else {
        panic!("expected one groups event, got {events:?}");
    };
    assert_eq!(
        groups
            .iter()
            .map(|group| group.name.as_str())
            .collect::<Vec<_>>(),
        ["ready.test"]
    );
    assert_eq!(fake.hosts(), ["ready.test"]);
}

#[tokio::test(start_paused = true)]
async fn details_offline_cache_and_removed_installation_and_non_imdb_fallback() {
    let fake = Fake::default();
    let client = client(&fake).await;
    let addons = [home_addon("meta.test")];
    fake.set(
        "meta.test",
        "meta",
        "custom:1",
        Reply::json(json!({"meta":movie("custom:1", "Cached")})),
    );
    client
        .details(&addons, Kind::Movie, "custom:1", None)
        .collect::<Vec<_>>()
        .await;
    fake.set(
        "meta.test",
        "meta",
        "custom:1",
        Reply::error(FailureKind::Offline),
    );
    let events = client
        .details(&addons, Kind::Movie, "custom:1", None)
        .collect::<Vec<_>>()
        .await;
    assert!(matches!(&events[0], ResourceEvent::CacheHit(film) if film.name == "Cached"));
    assert_eq!(events[1], ResourceEvent::Failed(FailureKind::Offline));
    assert_eq!(
        client
            .details(&[], Kind::Movie, "custom:1", None)
            .collect::<Vec<_>>()
            .await,
        [ResourceEvent::Failed(FailureKind::InvalidResponse)]
    );
    fake.set(
        "v3-cinemeta.strem.io",
        "meta",
        "tt1",
        Reply::error(FailureKind::Offline),
    );
    assert_eq!(
        client
            .details(&[], Kind::Movie, "tt1", None)
            .collect::<Vec<_>>()
            .await,
        [ResourceEvent::Failed(FailureKind::Offline)]
    );
}

#[tokio::test(start_paused = true)]
async fn streams_offline_are_uncached_and_resource_types_and_prefixes_are_respected() {
    let fake = Fake::default();
    let client = client(&fake).await;
    let addons = [
        home_addon("offline.test"),
        addon(
            "series.test",
            "series",
            json!([]),
            json!([{"name":"stream","types":["series"]}]),
            Value::Null,
        ),
        addon(
            "other.test",
            "other",
            json!([]),
            json!(["stream"]),
            json!(["other:"]),
        ),
    ];
    fake.set(
        "offline.test",
        "stream",
        "tt1",
        Reply::error(FailureKind::Offline),
    );
    let events = client
        .streams(&addons, Kind::Movie, "tt1")
        .collect::<Vec<_>>()
        .await;
    assert_eq!(events, [StreamsEvent::Failed(FailureKind::Offline)]);
    // A dropped connection is asked once more before the addon counts as unreachable.
    assert_eq!(fake.hosts(), ["offline.test", "offline.test"]);
    assert!(
        client
            .store
            .get(&Key::core("streams").unwrap())
            .unwrap()
            .is_none()
    );
}

#[tokio::test(start_paused = true)]
async fn full_resource_declarations_inherit_manifest_constraints_and_preferred_meta_is_first() {
    let fake = Fake::default();
    let client = client(&fake).await;
    let mut inherited = addon(
        "inherited.test",
        "inherited",
        json!([]),
        json!([{"name":"meta"},{"name":"stream"}]),
        json!(["custom:"]),
    );
    let preferred = addon(
        "preferred.test",
        "preferred",
        json!([]),
        json!(["meta"]),
        json!(["other:"]),
    );
    fake.set(
        "preferred.test",
        "meta",
        "custom:1",
        Reply::error(FailureKind::Network),
    );
    fake.set(
        "inherited.test",
        "meta",
        "custom:1",
        Reply::json(json!({"meta":movie("custom:1","Inherited")})),
    );
    let addons = [inherited.clone(), preferred.clone()];
    let events = client
        .details(
            &addons,
            Kind::Movie,
            "custom:1",
            Some(client.addon_key(&preferred).unwrap()),
        )
        .collect::<Vec<_>>()
        .await;
    assert!(matches!(&events[..], [ResourceEvent::Fresh(film)] if film.name == "Inherited"));
    assert_eq!(fake.hosts(), ["preferred.test", "inherited.test"]);
    assert_eq!(
        client
            .streams(std::slice::from_ref(&inherited), Kind::Movie, "other:1")
            .collect::<Vec<_>>()
            .await,
        [StreamsEvent::NoSources]
    );
    let mut core = inherited.as_core().clone();
    core.manifest.types = vec!["series".into()];
    inherited = Descriptor::from_core(core);
    assert_eq!(
        client
            .streams(&[inherited], Kind::Movie, "custom:1")
            .collect::<Vec<_>>()
            .await,
        [StreamsEvent::NoSources]
    );
}

#[test]
fn original_title_is_read_from_any_known_field() {
    let credits = super::sanitize::credits(&json!({"metas": [
        {"id": "tt1", "originalName": "Faust: Eine deutsche Volkssage"},
        {"id": "tt2", "original_title": "Fallen Angels"},
        {"id": "tt3", "originalTitle": "  "},
        {"id": "tt4"},
    ]}));
    let names: Vec<_> = credits
        .previews
        .iter()
        .map(|p| p.original_name.as_deref())
        .collect();
    assert_eq!(
        names,
        [
            Some("Faust: Eine deutsche Volkssage"),
            Some("Fallen Angels"),
            None,
            None
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn subtitles_come_from_every_offering_addon_and_failures_add_nothing() {
    let fake = Fake::default();
    let client = client(&fake).await;
    let subs = |host: &str| {
        addon(
            host,
            &format!("{host}.id"),
            json!([]),
            json!(["subtitles"]),
            json!(["tt"]),
        )
    };
    let addons = [
        subs("open.test"),
        subs("down.test"),
        home_addon("streams.test"),
    ];
    fake.set(
        "open.test",
        "subtitles",
        "tt1",
        Reply::json(json!({"subtitles":[
            {"id":"1","lang":" eng ","url":"https://subs.test/1.srt"},
            {"id":"2","lang":"ind","url":"file:///etc/passwd"},
            {"id":"3","lang":"ind","url":"http://subs.test/3.srt"}
        ]})),
    );
    fake.set(
        "down.test",
        "subtitles",
        "tt1",
        Reply::error(FailureKind::Network),
    );
    let found = client.subtitles(&addons, Kind::Movie, "tt1").concat().await;
    assert_eq!(
        found
            .iter()
            .map(|sub| (sub.url.as_str(), sub.lang.as_str(), sub.addon.as_str()))
            .collect::<Vec<_>>(),
        [
            ("https://subs.test/1.srt", "eng", "open.test"),
            ("http://subs.test/3.srt", "ind", "open.test"),
        ]
    );
    assert!(
        client
            .subtitles(&addons, Kind::Movie, "bad/id")
            .concat()
            .await
            .is_empty()
    );
}

#[tokio::test(start_paused = true)]
async fn a_slow_connection_failure_does_not_restart_the_stream_deadline() {
    let fake = Fake::default();
    let client = client(&fake).await;
    fake.set(
        "offline.test",
        "stream",
        "tt1",
        Reply::error(FailureKind::Offline).delayed(15),
    );
    let events = client
        .streams(&[home_addon("offline.test")], Kind::Movie, "tt1")
        .collect::<Vec<_>>()
        .await;
    assert_eq!(events, [StreamsEvent::Failed(FailureKind::Offline)]);
    assert_eq!(fake.hosts(), ["offline.test"]);
}

/// A hovered film's lookup waits while a film starts, at no cost to its deadline, its one
/// retry or the addon, and goes at once when the user opens the film.
#[tokio::test(start_paused = true)]
async fn a_deferred_lookup_keeps_its_whole_deadline_and_its_retry() {
    use crate::net::{Network, Priority};
    let fake = Fake::default();
    fake.set(
        "slow.test",
        "stream",
        "tt1",
        Reply::error(FailureKind::Network).delayed(1),
    );
    let network = Network::default();
    let play = network.play();
    let class = network.class(Priority::Speculative);
    let client = client(&fake).await.at(class.clone());
    let started = tokio::time::Instant::now();
    let lookup = tokio::spawn(
        client
            .streams(&[home_addon("slow.test")], Kind::Movie, "tt1")
            .collect::<Vec<_>>(),
    );
    tokio::time::sleep(Duration::from_secs(12)).await;
    assert!(fake.hosts().is_empty());
    class.raise(Priority::Selected);
    let events = lookup.await.unwrap();
    assert_eq!(fake.hosts(), ["slow.test", "slow.test"]);
    assert_eq!(started.elapsed().as_secs(), 15);
    assert_eq!(events.len(), 1);

    // Dropping a waiting lookup asks nobody.
    let client = client.at(network.class(Priority::Speculative));
    let waiting = client.streams(&[home_addon("slow.test")], Kind::Movie, "tt1");
    tokio::time::sleep(Duration::from_secs(1)).await;
    drop(waiting);
    drop(play);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(fake.hosts().len(), 2);
}

/// AIOStreams behind a slow debrid account can take half a minute: the viewer hears about it at
/// 25 seconds, and its streams still arrive.
#[tokio::test(start_paused = true)]
async fn an_addon_late_past_the_warning_still_delivers_its_streams() {
    let fake = Fake::default();
    let client = client(&fake).await;
    let sources = json!({"streams":[{"url":"https://video.test/a"}]});
    fake.set(
        "aio.test",
        "stream",
        "tt1",
        Reply::json(sources.clone()).delayed(40),
    );
    fake.set("quick.test", "stream", "tt1", Reply::json(sources));
    let addons = [home_addon("aio.test"), home_addon("quick.test")];
    let started = tokio::time::Instant::now();
    let mut events = client.streams(&addons, Kind::Movie, "tt1");
    let mut heard = vec![];
    while let Some(event) = events.next().await {
        heard.push((started.elapsed().as_secs(), event));
    }
    let [
        (0, StreamsEvent::Groups(first)),
        (25, StreamsEvent::Slow(warned)),
        (40, StreamsEvent::Groups(all)),
    ] = heard.as_slice()
    else {
        panic!("unexpected events: {heard:?}");
    };
    assert_eq!(first.len(), 1);
    assert_eq!(warned[0].name, "aio.test");
    assert_eq!(warned[0].state, StreamState::Failed(FailureKind::Timeout));
    assert_eq!(warned[1], first[0]);
    assert!(matches!(all[0].state, StreamState::Ready(_)));
    assert_eq!(fake.hosts().len(), 2, "a late addon is asked only once");
}

/// One addon never answers and others answer with rubbish; the working one is usable at once
/// and each failure keeps its own reason.
#[tokio::test(start_paused = true)]
async fn malformed_and_stalled_addons_fail_alone() {
    let fake = Fake::default();
    let client = client(&fake).await;
    let raw = |bytes: &[u8]| Reply {
        delay: Duration::ZERO,
        value: Ok(bytes.to_vec()),
    };
    let working = json!({"streams":[{"url":"https://video.test/a"}]});
    for (host, reply) in [
        ("stalled.test", Reply::json(working.clone()).delayed(3600)),
        ("cut.test", raw(b"{\"streams\":[{\"url\":")),
        ("page.test", raw(b"<html>Bad gateway</html>")),
        ("shape.test", Reply::json(json!({"streams":"none"}))),
        ("working.test", Reply::json(working).delayed(1)),
    ] {
        fake.set(host, "stream", "tt1", reply);
    }
    let addons = [
        "stalled.test",
        "cut.test",
        "page.test",
        "shape.test",
        "working.test",
    ]
    .map(home_addon);
    let started = tokio::time::Instant::now();
    let mut events = client.streams(&addons, Kind::Movie, "tt1");
    let mut usable = None;
    let mut last = None;
    while let Some(event) = events.next().await {
        let (StreamsEvent::Groups(groups) | StreamsEvent::Slow(groups)) = event else {
            panic!("expected groups");
        };
        if usable.is_none()
            && groups
                .iter()
                .any(|group| matches!(group.state, StreamState::Ready(_)))
        {
            usable = Some(started.elapsed());
        }
        last = Some(groups);
    }
    assert!(usable.unwrap() < Duration::from_secs(5), "{usable:?}");
    assert_eq!(started.elapsed().as_secs(), 60);
    let groups = last.unwrap();
    let states: Vec<_> = groups.iter().map(|group| &group.state).collect();
    assert_eq!(*states[0], StreamState::Failed(FailureKind::Timeout));
    for state in &states[1..4] {
        assert_eq!(**state, StreamState::Failed(FailureKind::InvalidResponse));
    }
    assert!(matches!(states[4], StreamState::Ready(sources) if sources.len() == 1));
}

#[tokio::test(start_paused = true)]
async fn matched_subtitles_tell_the_addon_the_files_hash_size_and_name() {
    let fake = Fake::default();
    let client = client(&fake).await;
    let addons = [addon(
        "open.test",
        "open.id",
        json!([]),
        json!(["subtitles"]),
        json!(["tt"]),
    )];
    fake.set(
        "open.test",
        "subtitles",
        "tt1",
        Reply::json(json!({"subtitles":[{"id":"1","lang":"eng","url":"https://subs.test/1.srt"}]})),
    );
    let file = VideoFile {
        hash: Some("8e245d9679d31e12".into()),
        size: Some(12_909_756),
        filename: Some("Film.2024.1080p.mkv".into()),
    };
    let found = client
        .subtitles_for(&addons, Kind::Movie, "tt1", &file)
        .concat()
        .await;
    assert_eq!(found.len(), 1);
    let calls = fake.calls.lock().unwrap().clone();
    let extra: Vec<_> = calls[0]
        .1
        .extra
        .iter()
        .map(|extra| (extra.name.as_str(), extra.value.as_str()))
        .collect();
    assert_eq!(
        extra,
        [
            ("videoHash", "8e245d9679d31e12"),
            ("videoSize", "12909756"),
            ("filename", "Film.2024.1080p.mkv"),
        ]
    );
    // A file that names nothing asks nothing; a bad hash or a path is left out.
    fake.calls.lock().unwrap().clear();
    let empty = client
        .subtitles_for(&addons, Kind::Movie, "tt1", &VideoFile::default())
        .concat()
        .await;
    assert!(empty.is_empty() && fake.calls.lock().unwrap().is_empty());
    let odd = VideoFile {
        hash: Some("not-a-hash".into()),
        size: None,
        filename: Some("../etc/passwd".into()),
    };
    assert!(odd.extra().is_empty());
}

#[test]
fn the_opensubtitles_hash_sums_the_size_and_both_ends() {
    let zeros = vec![0u8; HASH_CHUNK];
    assert_eq!(
        opensubtitles_hash(131_072, &zeros, &zeros).as_deref(),
        Some("0000000000020000")
    );
    let mut head = zeros.clone();
    head[0] = 1;
    let mut tail = zeros.clone();
    tail[8] = 2;
    assert_eq!(
        opensubtitles_hash(131_072, &head, &tail).as_deref(),
        Some("0000000000020003")
    );
    // Words wrap rather than overflow.
    let ones = vec![0xffu8; HASH_CHUNK];
    let words = (HASH_CHUNK / 8) as u64;
    let expected = 131_072u64
        .wrapping_add(u64::MAX.wrapping_mul(words))
        .wrapping_add(u64::MAX.wrapping_mul(words));
    assert_eq!(
        opensubtitles_hash(131_072, &ones, &ones),
        Some(format!("{expected:016x}"))
    );
    assert_eq!(opensubtitles_hash(1000, &zeros, &zeros), None);
    assert_eq!(opensubtitles_hash(131_072, &zeros[..10], &zeros), None);
}

mod origin_properties {
    use proptest::prelude::*;

    use super::super::sanitize::country;

    const SEPARATORS: [char; 5] = [',', '/', '&', ';', '|'];

    /// Names addons send that read as a shorter one, with that shorter name.
    const SHORTENED: [(&str, &str); 9] = [
        ("United States of America", "United States"),
        ("U.S.A.", "United States"),
        ("U.S.", "United States"),
        ("usa", "United States"),
        (
            "United Kingdom of Great Britain and Northern Ireland",
            "United Kingdom",
        ),
        ("UK", "United Kingdom"),
        ("KOR", "South Korea"),
        ("fr", "France"),
        ("CIV", "Ivory Coast"),
    ];

    /// One entry of a country list and what it reads as.
    fn entry() -> impl Strategy<Value = (String, String)> {
        prop_oneof![
            prop::sample::select(SHORTENED.to_vec())
                .prop_map(|(sent, shown)| (sent.to_owned(), shown.to_owned())),
            // Four characters and up, so never a country code.
            "[A-Za-zé日][A-Za-zé日 .'-]{2,12}[A-Za-zé日]"
                .prop_filter("not a shortened name", |name| {
                    !SHORTENED.iter().any(|(sent, _)| sent == name)
                })
                .prop_map(|name| (name.clone(), name)),
        ]
    }

    fn padding() -> impl Strategy<Value = &'static str> {
        prop::sample::select(vec!["", " ", "  ", "\t", "\u{a0}"])
    }

    /// Any text, heavy on separators and spaces.
    fn anything() -> impl Strategy<Value = String> {
        prop_oneof![
            any::<String>(),
            "(\\PC|[,/&;| \t]){0,40}",
            "[a ,|]{290,320}",
            "[ab]{296,299} {1,3}[ab]{1,6}",
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// Guards a whole list, or a long official name, being shown as a film's origin
        /// (e3e1636f3).
        #[test]
        fn a_list_of_countries_reads_as_its_first_one(
            blanks in prop::collection::vec((padding(), prop::sample::select(SEPARATORS.to_vec())), 0..3),
            entries in prop::collection::vec((padding(), entry(), padding()), 1..4),
            separator in prop::sample::select(SEPARATORS.to_vec()),
        ) {
            let mut sent = blanks
                .iter()
                .map(|(blank, separator)| format!("{blank}{separator}"))
                .collect::<String>();
            sent += &entries
                .iter()
                .map(|(before, (name, _), after)| format!("{before}{name}{after}"))
                .collect::<Vec<_>>()
                .join(&separator.to_string());
            prop_assert_eq!(country(&sent), Some(entries[0].1.1.clone()), "{:?}", sent);
        }

        /// Guards an origin that is empty, unbounded or still a list, whatever an addon sends
        /// (e3e1636f3).
        #[test]
        fn an_origin_is_always_one_bounded_name(sent in anything()) {
            let first = sent
                .split(SEPARATORS)
                .map(str::trim)
                .find(|part| !part.is_empty());
            let shown = country(&sent);
            prop_assert_eq!(shown.is_none(), first.is_none());
            if let Some(name) = shown {
                prop_assert!((1..=300).contains(&name.chars().count()), "{:?}", name);
                prop_assert!(!name.contains(SEPARATORS), "{:?}", name);
                prop_assert_eq!(name.as_str(), name.trim());
            }
        }
    }

    #[test]
    fn a_name_cut_on_a_space_does_not_keep_it() {
        let sent = format!("{} b", "a".repeat(299));
        assert_eq!(country(&sent), Some("a".repeat(299)));
    }
}

mod metadata_base_properties {
    use proptest::prelude::*;

    use super::*;

    /// The id the caller asks for and the id of the details cached under its key: the same, a
    /// near miss, or unrelated.
    fn ids() -> impl Strategy<Value = (String, String)> {
        let id = || "opaque:[a-z0-9:._-]{1,6}";
        (id(), id(), 0u8..5).prop_map(|(asked, other, how)| {
            let cached = match how {
                0 | 1 => asked.clone(),
                2 => format!("{asked}:1"),
                3 => asked.to_ascii_uppercase().replace("OPAQUE:", "opaque:"),
                _ => other,
            };
            (asked, cached)
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 32,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// Guards playback being pointed at the addon of another title whose details sit
        /// under this one's key (f5cda5be1).
        #[test]
        fn cached_details_name_their_addon_only_for_their_own_title((asked, cached) in ids()) {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .start_paused(true)
                .build()
                .unwrap();
            let (found, installed) = runtime.block_on(async {
                let fake = Fake::default();
                fake.set(
                    "meta.test",
                    "meta",
                    &cached,
                    Reply::json(json!({"meta": movie(&cached, "Film")})),
                );
                let store = Arc::new(Store::open_in_memory().unwrap());
                let client = AddonClient::new(store.clone(), fake).await.unwrap();
                let addons = [addon(
                    "meta.test",
                    "meta",
                    json!([]),
                    json!(["meta"]),
                    json!(["opaque:"]),
                )];
                client
                    .details(&addons, Kind::Movie, &cached, None)
                    .collect::<Vec<_>>()
                    .await;
                // Move what was cached for one title under the other's key.
                let bytes = store.get(&Key::meta(&cached).unwrap()).unwrap().unwrap();
                store.set(&Key::meta(&asked).unwrap(), &bytes).unwrap();
                let found = client.metadata_base(&addons, Kind::Movie, &asked).await;
                (found, addons[0].as_core().transport_url.clone())
            });
            prop_assert_eq!(found, (asked == cached).then_some(installed));
        }
    }
}

#[tokio::test(start_paused = true)]
async fn subtitle_files_do_not_wait_for_a_slow_addon_and_its_own_still_follow() {
    let subs = |host: &str| addon(host, host, json!([]), json!(["subtitles"]), Value::Null);
    let addons = [subs("a.test"), subs("b.test"), subs("c.test")];
    let file = VideoFile {
        size: Some(12_909_756),
        ..Default::default()
    };
    const HUNG: Option<u64> = Some(100);
    type Batches = &'static [(u64, &'static [&'static str])];
    // When each addon answers (`None` fails at once), what comes when, and when all is known.
    let cases: [([Option<u64>; 3], Batches, u64); 11] = [
        ([Some(1); 3], &[(1, &["a", "b", "c"])], 1),
        ([Some(3), Some(2), Some(1)], &[(3, &["a", "b", "c"])], 3),
        ([Some(1), Some(1), HUNG], &[(3, &["a", "b"])], 10),
        ([HUNG, Some(2), Some(1)], &[(3, &["b", "c"])], 10),
        ([HUNG, Some(1), HUNG], &[(3, &["b"])], 10),
        ([Some(1), Some(3), None], &[(3, &["a", "b"])], 3),
        ([Some(5), Some(1), HUNG], &[(3, &["b"]), (5, &["a"])], 10),
        (
            [Some(6), Some(1), Some(5)],
            &[(3, &["b"]), (5, &["c"]), (6, &["a"])],
            6,
        ),
        ([Some(1), None, None], &[(1, &["a"])], 1),
        ([HUNG; 3], &[], 10),
        ([None; 3], &[], 0),
    ];
    for (answers, expected, ends) in cases {
        let fake = Fake::default();
        for (name, after) in ["a", "b", "c"].iter().zip(answers) {
            let url = format!("https://subs.test/{name}.srt");
            let reply = match after {
                Some(after) => {
                    Reply::json(json!({"subtitles":[{"id":"1","lang":"eng","url":url}]}))
                        .delayed(after)
                }
                None => Reply::error(FailureKind::Network),
            };
            fake.set(&format!("{name}.test"), "subtitles", "tt1", reply);
        }
        let client = client(&fake).await;
        for matched in [false, true] {
            fake.calls.lock().unwrap().clear();
            let start = tokio::time::Instant::now();
            let mut found = if matched {
                client.subtitles_for(&addons, Kind::Movie, "tt1", &file)
            } else {
                client.subtitles(&addons, Kind::Movie, "tt1")
            };
            let mut batches = vec![];
            while let Some(files) = found.next().await {
                let names: Vec<_> = files
                    .iter()
                    .map(|sub| sub.addon.trim_end_matches(".test").to_owned())
                    .collect();
                batches.push((start.elapsed().as_secs(), names));
            }
            let expected: Vec<_> = expected
                .iter()
                .map(|(at, names)| (*at, names.iter().map(|name| name.to_string()).collect()))
                .collect();
            assert_eq!(batches, expected, "{answers:?}");
            assert_eq!(start.elapsed().as_secs(), ends, "{answers:?}");
            assert_eq!(fake.hosts().len(), 3, "each addon is asked once");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn subtitle_files_nobody_took_yet_hold_up_no_addon() {
    let fake = Fake::default();
    let subs = |host: &str| addon(host, host, json!([]), json!(["subtitles"]), Value::Null);
    let hosts = ["a.test", "b.test", "c.test", "d.test"];
    for (host, after) in hosts.iter().zip([0, 4, 5, 9]) {
        let url = format!("https://{host}/1.srt");
        let reply = Reply::json(json!({"subtitles":[{"id":"1","lang":"eng","url":url}]}));
        fake.set(host, "subtitles", "tt1", reply.delayed(after));
    }
    let client = client(&fake).await;
    let found = client.subtitles(&hosts.map(subs), Kind::Movie, "tt1");
    tokio::time::sleep(Duration::from_secs(60)).await;
    let start = tokio::time::Instant::now();
    assert_eq!(found.count().await, 4);
    assert!(start.elapsed().is_zero());
    // One nobody wants any more stops asking.
    let dropped = client.subtitles(&hosts.map(subs), Kind::Movie, "tt1");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(fake.active.load(Ordering::SeqCst), 3);
    drop(dropped);
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert_eq!(fake.active.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn recent_details_are_reused_only_from_the_first_choice() {
    let fake = Fake::default();
    let now = Arc::new(std::sync::atomic::AtomicI64::new(1_000));
    let clock = now.clone();
    let store =
        Store::open_in_memory_with_clock(move || clock.load(std::sync::atomic::Ordering::Relaxed));
    let client = AddonClient::new(Arc::new(store.unwrap()), fake.clone())
        .await
        .unwrap();
    let addons = [home_addon("meta.test")];
    let answer = |name| Reply::json(json!({"meta":movie("tt1", name)}));
    let asked = async |client: &AddonClient, addons: &[Descriptor]| {
        let events = client.details(addons, Kind::Movie, "tt1", None);
        events.collect::<Vec<_>>().await
    };
    // Cinemeta stands in for the first choice, which is asked again even so.
    fake.set(
        "meta.test",
        "meta",
        "tt1",
        Reply::error(FailureKind::Network),
    );
    fake.set("v3-cinemeta.strem.io", "meta", "tt1", answer("Stand-in"));
    asked(&client, &addons).await;
    fake.set("meta.test", "meta", "tt1", answer("First"));
    let events = asked(&client.reusing(), &addons).await;
    assert!(matches!(&events[1], ResourceEvent::Fresh(film) if film.name == "First"));

    let before = fake.hosts().len();
    let events = asked(&client.reusing(), &addons).await;
    assert!(matches!(&events[..], [ResourceEvent::CacheHit(film)] if film.name == "First"));
    assert_eq!(fake.hosts().len(), before, "nothing is asked");
    assert_eq!(asked(&client, &addons).await.len(), 2);

    let age = super::super::details::fresh_for(Kind::Movie).as_millis();
    now.fetch_add(age as i64, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(asked(&client.reusing(), &addons).await.len(), 2);
}
