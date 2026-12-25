use super::*;
use crate::guarded::fixture::{Origin, body};
use std::net::SocketAddr;

const SHOW: &str = "tt0903747";

fn episode() -> SkipTitle {
    SkipTitle::Episode {
        imdb: SHOW.into(),
        season: 1,
        episode: 2,
    }
}

fn anime() -> SkipTitle {
    SkipTitle::Anime {
        mal: 40028,
        episode: 1,
    }
}

fn segment(kind: SkipKind, start: f64, end: f64) -> SkipSegment {
    SkipSegment { kind, start, end }
}

/// A client whose services are both the HTTPS server at `address`.
fn client(
    address: SocketAddr,
    timeout: Duration,
    trust: impl FnOnce(reqwest::ClientBuilder) -> reqwest::ClientBuilder,
) -> SkipClient {
    let builder = reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .timeout(timeout)
        .resolve("media.example", address);
    let base = format!("https://media.example:{}", address.port());
    SkipClient {
        client: MetadataClient {
            http: trust(builder).build().unwrap(),
            class: Class::default(),
        },
        introdb: base.clone(),
        aniskip: base,
    }
}

async fn answering(reply: impl Fn(&str) -> String + Send + Sync + 'static) -> (Origin, SkipClient) {
    let origin = Origin::start(reply).await;
    let client = client(origin.address, TIMEOUT, |builder| {
        builder.add_root_certificate(origin.certificate.clone())
    });
    (origin, client)
}

/// What `title` comes back with when the service answers `reply`, and whether that was kept.
async fn asked(title: SkipTitle, reply: String) -> (Vec<SkipSegment>, bool) {
    let (_origin, client) = answering(move |_| reply.clone()).await;
    let store = Store::open_in_memory().unwrap();
    let segments = client.segments(Some(&store), &title, 1435.0).await;
    let key = title.key(1435.0).unwrap();
    (segments, store.get(&key).unwrap().is_some())
}

#[tokio::test]
async fn introdb_names_each_part_of_an_episode() {
    let (origin, client) = answering(|_| {
        body(
            r#"{"imdb_id":"tt0903747","is_movie":false,"season":1,"episode":2,
            "intro":{"start_sec":314.5,"end_sec":331,"confidence":1},
            "recap":{"start_sec":0,"end_sec":60.5},
            "outro":{"start_sec":2843,"end_sec":2901},"post_credits":null}"#,
        )
    })
    .await;
    assert_eq!(
        client.segments(None, &episode(), 2901.0).await,
        [
            segment(SkipKind::Intro, 314.5, 331.0),
            segment(SkipKind::Recap, 0.0, 60.5),
            segment(SkipKind::Credits, 2843.0, 2901.0),
        ]
    );
    let film = SkipTitle::Film { imdb: SHOW.into() };
    client.segments(None, &film, 0.0).await;
    let asked = origin.asked.lock().unwrap();
    assert!(asked[0].starts_with("get /segments?imdb_id=tt0903747&season=1&episode=2 "));
    assert!(asked[1].starts_with("get /segments?imdb_id=tt0903747&is_movie=true "));
}

#[tokio::test]
async fn introdbs_older_answer_is_one_intro() {
    let flat = body(r#"{"imdb_id":"tt0903747","start_sec":314.5,"end_sec":331}"#);
    let intro = segment(SkipKind::Intro, 314.5, 331.0);
    assert_eq!(asked(episode(), flat).await, (vec![intro], true));
    let untimed = body(r#"{"intro":null,"recap":null,"outro":null}"#);
    assert_eq!(asked(episode(), untimed).await, (vec![], true));
}

#[tokio::test]
async fn aniskip_names_openings_endings_and_recaps() {
    let (origin, client) = answering(|_| {
        body(
            r#"{"found":true,"results":[
            {"interval":{"startTime":208,"endTime":298.556},"skipType":"op","episodeLength":1435.1},
            {"interval":{"startTime":1377,"endTime":1420.25},"skipType":"ed"},
            {"interval":{"startTime":0,"endTime":90},"skipType":"recap"},
            {"interval":{"startTime":5,"endTime":9},"skipType":"mixed-op"}]}"#,
        )
    })
    .await;
    assert_eq!(
        client.segments(None, &anime(), 1435.1).await,
        [
            segment(SkipKind::Intro, 208.0, 298.556),
            segment(SkipKind::Credits, 1377.0, 1420.25),
            segment(SkipKind::Recap, 0.0, 90.0),
        ]
    );
    let asked = origin.asked.lock().unwrap();
    assert!(asked[0].starts_with(
        "get /v2/skip-times/40028/1?types=op&types=ed&types=recap&episodelength=1435.100 "
    ));
}

#[tokio::test]
async fn ranges_that_make_no_sense_are_left_out() {
    for (start, end) in [("331", "314"), ("-1", "20"), ("20", "20"), ("null", "20")] {
        let range = format!(r#"{{"start_sec":{start},"end_sec":{end}}}"#);
        let named = body(&format!(
            r#"{{"intro":{range},"outro":{{"start_sec":9,"end_sec":10}}}}"#
        ));
        let credits = segment(SkipKind::Credits, 9.0, 10.0);
        assert_eq!(asked(episode(), named).await.0, [credits], "{range}");
        assert!(asked(episode(), body(&range)).await.0.is_empty());
        let result = body(&format!(
            r#"{{"results":[{{"skipType":"op","interval":{{"startTime":{start},"endTime":{end}}}}}]}}"#
        ));
        assert!(asked(anime(), result).await.0.is_empty(), "{range}");
    }
}

#[tokio::test]
async fn only_an_answer_is_kept() {
    let status = |line: &str| {
        format!("HTTP/1.1 {line}\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{{}}")
    };
    let missing = status("404 Not Found");
    assert_eq!(asked(anime(), missing).await, (vec![], true));
    let padded = format!(
        r#"{{"start_sec":1,"end_sec":9,"pad":"{}"}}"#,
        "x".repeat(MAX_BODY)
    );
    for reply in [
        status("500 Internal Server Error"),
        status("302 Found"),
        body("<html>"),
        body("[]"),
        body(&padded),
    ] {
        assert_eq!(asked(episode(), reply).await, (vec![], false));
    }
}

#[tokio::test]
async fn a_service_that_never_answers_is_given_up_on() {
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = silent.local_addr().unwrap();
    let client = client(address, Duration::from_millis(100), |builder| builder);
    let title = episode();
    let asked = client.segments(None, &title, 0.0);
    let segments = tokio::time::timeout(Duration::from_secs(5), asked).await;
    assert!(segments.unwrap().is_empty());
}

#[tokio::test]
async fn a_title_asked_lately_is_not_asked_again() {
    let (origin, client) = answering(|_| body(r#"{"intro":{"start_sec":10,"end_sec":70}}"#)).await;
    let store = Store::open_in_memory().unwrap();
    let first = client.segments(Some(&store), &episode(), 0.0).await;
    let again = client.segments(Some(&store), &episode(), 0.0).await;
    assert_eq!(first, [segment(SkipKind::Intro, 10.0, 70.0)]);
    assert_eq!(again, first);
    assert_eq!(origin.connections(), 1);
    // Another episode is another entry.
    let next = SkipTitle::Episode {
        imdb: SHOW.into(),
        season: 1,
        episode: 3,
    };
    client.segments(Some(&store), &next, 0.0).await;
    assert_eq!(origin.connections(), 2);
}

#[tokio::test]
async fn an_old_entry_is_asked_for_again_sooner_when_it_was_empty() {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let two_days_ago = now.as_millis() as i64 - 2 * DAY_MS;
    let store = Store::open_in_memory_with_clock(move || two_days_ago).unwrap();
    let key = episode().key(0.0).unwrap();
    store.set(&key, b"[]").unwrap();
    assert_eq!(cached(&store, &key), None);
    let kept = [segment(SkipKind::Intro, 10.0, 70.0)];
    let bytes = serde_json::to_vec(&kept).unwrap();
    store.set(&key, &bytes).unwrap();
    assert_eq!(cached(&store, &key).as_deref(), Some(&kept[..]));
}

#[test]
fn titles_are_asked_about_by_the_ids_their_addons_use() {
    let of = SkipTitle::of;
    assert_eq!(
        of(Kind::Series, SHOW, "tt0903747:1:2", None),
        Some(episode())
    );
    // The addon's own video id, with the show's IMDb id and a number beside it.
    assert_eq!(
        of(Kind::Series, SHOW, "tvdb:55", Some((1, 2))),
        Some(episode())
    );
    // One shaped like an IMDb episode id is still not one.
    assert_eq!(
        of(Kind::Series, SHOW, "tvdb:55:6", Some((1, 2))),
        Some(episode())
    );
    let film = SkipTitle::Film {
        imdb: "tt0133093".into(),
    };
    assert_eq!(of(Kind::Movie, "tt0133093", "tt0133093", None), Some(film));
    for (kind, film, video, numbered) in [
        (Kind::Series, "mal:40028", "mal:40028:1", None),
        (Kind::Series, "mal:40028", "x", Some((4, 1))),
        (Kind::Anime, "40028", "40028:1", None),
        (Kind::Movie, "mal:40028", "mal:40028", None),
    ] {
        assert_eq!(of(kind, film, video, numbered), Some(anime()), "{video}");
    }
    for (kind, film, video) in [
        // A show whose episode is unknown, and ids these services don't have.
        (Kind::Series, SHOW, SHOW),
        (Kind::Series, "mal:40028", "mal:40028"),
        (Kind::Series, "40028", "40028:1"),
        (Kind::Series, "kitsu:12", "kitsu:12:5"),
        (Kind::Movie, "tmdb:603", "tmdb:603"),
        (Kind::Movie, "magnet:abcdef", "magnet:abcdef"),
        (Kind::Movie, "tt1/../x", "tt1/../x"),
        (Kind::Series, "tt1&x", "tt1&x:1:2"),
        (Kind::Series, SHOW, "tt0903747:1:0"),
    ] {
        assert_eq!(of(kind, film, video, None), None, "{video}");
    }
}
