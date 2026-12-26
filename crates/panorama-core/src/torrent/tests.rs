use super::*;

mod crowd;
mod fixture;
mod pacing;
mod pause;
mod policy;
mod seek;
mod stall;
mod subtitles;
mod swarm;
mod teardown;

#[test]
fn peer_profiles_require_a_new_engine() {
    let options = TorrentOptions::default();
    let engine = TorrentEngine::new(options.clone());
    assert_eq!(options.profile.peer_limit(), None);
    assert!(engine.matches_options(&options));
    for (profile, limit) in [
        (TorrentProfile::Soft, 32),
        (TorrentProfile::Fast, 192),
        (TorrentProfile::UltraFast, 256),
    ] {
        assert_eq!(profile.peer_limit(), Some(limit));
        let changed = TorrentOptions {
            profile,
            ..options.clone()
        };
        assert!(!engine.matches_options(&changed));
    }
}

#[test]
fn hashes_normalize_and_invalid_sources_are_rejected() {
    for (value, expected) in [
        (
            "0123456789ABCDEF0123456789abcdef01234567",
            "0123456789abcdef0123456789abcdef01234567",
        ),
        (
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "0000000000000000000000000000000000000000",
        ),
        (
            "77777777777777777777777777777777",
            "ffffffffffffffffffffffffffffffffffffffff",
        ),
        (
            "aerukz4jvpg66ajdivtytk6n54asgrlh",
            "0123456789abcdef0123456789abcdef01234567",
        ),
    ] {
        assert_eq!(
            TorrentSource::from_stream(value, Some(2), &[])
                .unwrap()
                .info_hash(),
            expected
        );
    }
    for value in [
        "",
        "abc",
        "0123456789abcdef0123456789abcdef0123456g",
        "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA1",
        "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        " 0000000000000000000000000000000000000000",
    ] {
        assert_eq!(
            TorrentSource::from_stream(value, None, &[]).unwrap_err(),
            TorrentError::InvalidSource
        );
    }
}

#[test]
fn tracker_filter_caps_encoding_round_trip_and_debug_redaction() {
    let mut sources: Vec<String> = [
        "tracker:udp://127.0.0.1:80/announce",
        "tracker:https://tracker.test/a?passkey=secret&x=a b",
        "tracker:http://tracker.test/announce",
        "tracker:file:///secrets",
        "dht:0000000000000000000000000000000000000000",
        "https://tracker.test/bare",
        "tracker:udp://",
        "tracker:https://tracker.test/\nsecret",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    sources.push(format!("tracker:https://tracker.test/{}", "x".repeat(2048)));
    let source =
        TorrentSource::from_stream("0000000000000000000000000000000000000001", None, &sources)
            .unwrap();
    let decoded: Vec<_> =
        url::form_urlencoded::parse(source.magnet_uri().split_once('?').unwrap().1.as_bytes())
            .filter(|(key, _)| key == "tr")
            .map(|(_, value)| value.into_owned())
            .collect();
    assert_eq!(
        decoded,
        sources[..3]
            .iter()
            .map(|source| source.strip_prefix("tracker:").unwrap().to_owned())
            .collect::<Vec<_>>()
    );
    let debug = format!("{source:?}");
    assert!(!debug.contains("secret"));
    assert!(!debug.contains("tracker.test"));
    assert!(debug.contains("tracker_count: 3"));
    sources.extend((0..30).map(|idx| format!("tracker:udp://tracker.test:{}/", idx + 1000)));
    let capped = TorrentSource::from_stream(source.info_hash(), None, &sources).unwrap();
    assert_eq!(
        librqbit::Magnet::parse(capped.magnet_uri())
            .unwrap()
            .trackers
            .len(),
        20
    );
}

#[test]
fn only_a_local_peer_asking_for_this_server_by_one_host_is_served() {
    use crate::loopback::authorized;
    let mut headers = http::HeaderMap::new();
    headers.insert("host", "127.0.0.1:1234".parse().unwrap());
    let uri = "/torrent/token".parse().unwrap();
    assert!(authorized(
        &headers,
        &uri,
        "127.0.0.1:1".parse().unwrap(),
        "127.0.0.1:1234"
    ));
    assert!(!authorized(
        &headers,
        &uri,
        "192.0.2.1:1".parse().unwrap(),
        "127.0.0.1:1234"
    ));
    assert!(!authorized(
        &headers,
        &uri,
        "127.0.0.1:1".parse().unwrap(),
        "evil.test"
    ));
    assert!(!authorized(
        &headers,
        &"http://127.0.0.1:1234/torrent/token".parse().unwrap(),
        "127.0.0.1:1".parse().unwrap(),
        "127.0.0.1:1234"
    ));
    headers.append("host", "127.0.0.1:1234".parse().unwrap());
    assert!(!authorized(
        &headers,
        &uri,
        "127.0.0.1:1".parse().unwrap(),
        "127.0.0.1:1234"
    ));
}

#[tokio::test]
async fn construction_and_unused_shutdown_have_no_io() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache");
    let engine = TorrentEngine::new(TorrentOptions {
        cache_dir: path.clone(),
        ..Default::default()
    });
    assert!(!path.exists());
    engine.shutdown().await.unwrap();
    assert!(!path.exists());
    assert_eq!(
        engine
            .open(
                TorrentSource::from_stream("0000000000000000000000000000000000000001", None, &[])
                    .unwrap(),
                CancellationToken::new()
            )
            .await
            .err(),
        Some(TorrentError::Cancelled)
    );
}
mod concurrency;
mod review;

#[test]
fn addon_sources_control_unresolved_magnet_dht() {
    let hash = "0000000000000000000000000000000000000001";
    for (sources, allowed) in [
        (vec![], true),
        (vec!["tracker:http://127.0.0.1:1/announce".into()], false),
        (vec!["tracker:file:///invalid".into()], false),
        (vec![format!("dht:{hash}")], true),
        (
            vec![
                "tracker:http://127.0.0.1:1/announce".into(),
                format!("dht:{hash}"),
            ],
            true,
        ),
        (
            vec![
                "tracker:http://127.0.0.1:1/announce".into(),
                "dht:0000000000000000000000000000000000000002".into(),
            ],
            false,
        ),
    ] {
        assert_eq!(
            TorrentSource::from_stream(hash, None, &sources)
                .unwrap()
                .dht,
            allowed
        );
    }
    let mut capped: Vec<_> = (0..21)
        .map(|_| "tracker:http://127.0.0.1:1/announce".into())
        .collect();
    capped.push(format!("dht:{hash}"));
    assert!(TorrentSource::from_stream(hash, None, &capped).unwrap().dht);
}
