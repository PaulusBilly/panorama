use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    body::Bytes,
    extract::{RawQuery, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use url::Url;

use super::*;

const HASH: &str = "0123456789abcdef0123456789abcdef01234567";
const KEY: &str = "secret-key-1234";

#[derive(Clone, Default)]
struct Fake {
    state: Arc<Mutex<Inner>>,
}

#[derive(Default)]
struct Inner {
    cached: bool,
    status: Option<u16>,
    create: Option<(u16, Value)>,
    list: Vec<Value>,
    files: Vec<Value>,
    dl: Option<String>,
    calls: Vec<String>,
    create_body: String,
    auth: Vec<String>,
}

impl Fake {
    fn with(files: Vec<Value>) -> Self {
        let fake = Self::default();
        {
            let mut inner = fake.state.lock().unwrap();
            inner.cached = true;
            inner.files = files;
            inner.dl = Some("https://cdn.example/file.mkv".into());
        }
        fake
    }
    fn calls(&self) -> Vec<String> {
        self.state.lock().unwrap().calls.clone()
    }
    async fn start(&self) -> TorBox {
        let router = Router::new()
            .route("/v1/api/user/me", get(me))
            .route("/v1/api/torrents/checkcached", get(checkcached))
            .route("/v1/api/torrents/createtorrent", post(create))
            .route("/v1/api/torrents/mylist", get(mylist))
            .route("/v1/api/torrents/requestdl", get(requestdl))
            .with_state(self.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let base = Url::parse(&format!("http://127.0.0.1:{port}")).unwrap();
        TorBox::with_base(ApiKey::new(KEY).unwrap(), base).unwrap()
    }
}

fn record(fake: &Fake, name: &str, headers: &HeaderMap) -> Option<Response> {
    let mut inner = fake.state.lock().unwrap();
    inner.calls.push(name.to_owned());
    inner.auth.push(
        headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned(),
    );
    inner
        .status
        .map(|code| (StatusCode::from_u16(code).unwrap(), "{}").into_response())
}

fn json_response(code: u16, body: &Value) -> Response {
    (
        StatusCode::from_u16(code).unwrap(),
        [("content-type", "application/json")],
        body.to_string(),
    )
        .into_response()
}

fn pairs(query: Option<String>) -> HashMap<String, String> {
    let url = Url::parse(&format!("http://x/?{}", query.unwrap_or_default())).unwrap();
    url.query_pairs().into_owned().collect()
}

fn ok(data: Value) -> Response {
    json_response(
        200,
        &json!({"success": true, "error": null, "detail": "ok", "data": data}),
    )
}

async fn me(State(fake): State<Fake>, headers: HeaderMap) -> Response {
    record(&fake, "me", &headers).unwrap_or_else(|| ok(json!({})))
}

async fn checkcached(State(fake): State<Fake>, headers: HeaderMap) -> Response {
    if let Some(response) = record(&fake, "checkcached", &headers) {
        return response;
    }
    if fake.state.lock().unwrap().cached {
        ok(json!({HASH: {"name": "x", "size": 1, "hash": HASH, "files": []}}))
    } else {
        ok(json!([]))
    }
}

async fn create(State(fake): State<Fake>, headers: HeaderMap, body: Bytes) -> Response {
    if let Some(response) = record(&fake, "createtorrent", &headers) {
        return response;
    }
    let mut inner = fake.state.lock().unwrap();
    inner.create_body = String::from_utf8_lossy(&body).into_owned();
    match inner.create.clone() {
        Some((code, body)) => json_response(code, &body),
        None => ok(json!({"hash": HASH, "torrent_id": 7, "auth_id": "a"})),
    }
}

async fn mylist(
    State(fake): State<Fake>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    if let Some(response) = record(&fake, "mylist", &headers) {
        return response;
    }
    let query = pairs(query);
    let inner = fake.state.lock().unwrap();
    if query.contains_key("id") {
        ok(json!({"id": 7, "hash": HASH, "download_state": "cached", "files": inner.files}))
    } else {
        ok(Value::Array(inner.list.clone()))
    }
}

async fn requestdl(
    State(fake): State<Fake>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    if let Some(response) = record(&fake, "requestdl", &headers) {
        return response;
    }
    let query = pairs(query);
    assert_eq!(query.get("token").map(String::as_str), Some(KEY));
    let inner = fake.state.lock().unwrap();
    let file = query.get("file_id").cloned().unwrap_or_default();
    ok(json!(
        inner
            .dl
            .clone()
            .unwrap()
            .replace("file", &format!("file{file}"))
    ))
}

fn file(id: u64, name: &str, size: u64, mime: &str) -> Value {
    json!({"id": id, "name": format!("Show/{name}"), "short_name": name, "size": size, "mimetype": mime})
}

fn movie_files() -> Vec<Value> {
    vec![
        file(1, "Movie.2160p.mkv", 9000, "video/x-matroska"),
        file(2, "Movie.1080p.mkv", 4000, "video/x-matroska"),
        file(3, "info.nfo", 10, "text/plain"),
    ]
}

fn hint(name: Option<&str>, size: Option<u64>) -> FileHint {
    FileHint {
        index: Some(5),
        name: name.map(Into::into),
        size,
    }
}

#[tokio::test]
async fn cached_hash_picks_the_file_by_name() {
    let fake = Fake::with(movie_files());
    let client = fake.start().await;
    let found = client
        .cached_file(&HASH.to_uppercase(), &hint(Some("movie.1080p.MKV"), None))
        .await
        .unwrap();
    assert_eq!((found.torrent_id, found.file_id), (7, 2));
    assert_eq!(found.file_name, "Movie.1080p.mkv");
    assert_eq!(found.url.as_str(), "https://cdn.example/file2.mkv");
    let inner = fake.state.lock().unwrap();
    assert!(inner.create_body.contains("magnet:?xt=urn:btih:0123"));
    assert!(inner.create_body.contains("add_only_if_cached"));
    assert!(inner.auth.iter().all(|a| a == &format!("Bearer {KEY}")));
}

#[tokio::test]
async fn falls_back_to_size_then_largest_video() {
    let fake = Fake::with(movie_files());
    let client = fake.start().await;
    let by_size = client
        .cached_file(HASH, &hint(Some("other.mkv"), Some(4000)))
        .await
        .unwrap();
    assert_eq!(by_size.file_id, 2);
    // A pack with no file of that name or size is another episode's: nothing is guessed.
    let missing = client
        .cached_file(HASH, &hint(Some("other.mkv"), Some(1)))
        .await;
    assert_eq!(missing, Err(TorBoxError::NoVideo));
    let largest = client.cached_file(HASH, &hint(None, None)).await.unwrap();
    assert_eq!(largest.file_id, 1);
}

#[tokio::test]
async fn a_single_video_is_chosen_without_a_hint() {
    let fake = Fake::with(vec![
        file(4, "a.txt", 5, "text/plain"),
        file(9, "clip.mp4", 3, ""),
    ]);
    let client = fake.start().await;
    assert_eq!(
        client
            .cached_file(HASH, &FileHint::default())
            .await
            .unwrap()
            .file_id,
        9
    );
}

#[tokio::test]
async fn no_video_file_is_an_error() {
    let fake = Fake::with(vec![file(4, "a.txt", 5, "text/plain")]);
    let client = fake.start().await;
    assert_eq!(
        client.cached_file(HASH, &FileHint::default()).await,
        Err(TorBoxError::NoVideo)
    );
}

#[tokio::test]
async fn uncached_never_calls_createtorrent() {
    let fake = Fake::with(movie_files());
    fake.state.lock().unwrap().cached = false;
    let client = fake.start().await;
    assert_eq!(
        client.cached_file(HASH, &FileHint::default()).await,
        Err(TorBoxError::NotCached)
    );
    assert_eq!(fake.calls(), ["checkcached"]);
}

#[tokio::test]
async fn bad_key_and_rate_limit_are_told_apart() {
    let fake = Fake::with(movie_files());
    let client = fake.start().await;
    fake.state.lock().unwrap().status = Some(401);
    assert_eq!(client.check_key().await, Err(TorBoxError::BadKey));
    assert_eq!(
        client.cached_file(HASH, &FileHint::default()).await,
        Err(TorBoxError::BadKey)
    );
    fake.state.lock().unwrap().status = Some(429);
    assert_eq!(client.check_key().await, Err(TorBoxError::RateLimited));
    fake.state.lock().unwrap().status = None;
    assert_eq!(client.check_key().await, Ok(()));
}

#[tokio::test]
async fn a_duplicate_torrent_is_found_in_the_account_list() {
    let fake = Fake::with(movie_files());
    {
        let mut inner = fake.state.lock().unwrap();
        inner.create = Some((
            400,
            json!({"success": false, "error": "DUPLICATE_ITEM", "detail": "exists", "data": null}),
        ));
        inner.list = vec![
            json!({"id": 3, "hash": "other"}),
            json!({"id": 7, "hash": HASH.to_uppercase()}),
        ];
    }
    let client = fake.start().await;
    let found = client
        .cached_file(HASH, &hint(None, Some(9000)))
        .await
        .unwrap();
    assert_eq!((found.torrent_id, found.file_id), (7, 1));
}

#[tokio::test]
async fn a_refused_add_is_not_cached() {
    let fake = Fake::with(movie_files());
    fake.state.lock().unwrap().create = Some((
        400,
        json!({"success": false, "error": "DOWNLOAD_SERVER_ERROR", "detail": "Torrent is not cached", "data": null}),
    ));
    let client = fake.start().await;
    assert_eq!(
        client.cached_file(HASH, &FileHint::default()).await,
        Err(TorBoxError::NotCached)
    );
}

#[tokio::test]
async fn a_download_link_must_be_https() {
    let fake = Fake::with(movie_files());
    fake.state.lock().unwrap().dl = Some("http://cdn.example/file.mkv".into());
    let client = fake.start().await;
    assert_eq!(
        client.cached_file(HASH, &FileHint::default()).await,
        Err(TorBoxError::Invalid)
    );
    assert_eq!(client.refresh(7, 1).await, Err(TorBoxError::Invalid));
}

#[tokio::test]
async fn a_bad_hash_is_invalid_without_a_request() {
    let fake = Fake::with(movie_files());
    let client = fake.start().await;
    for hash in ["", "abc", &"z".repeat(40), &"a".repeat(41)] {
        assert_eq!(
            client.cached_file(hash, &FileHint::default()).await,
            Err(TorBoxError::Invalid)
        );
    }
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn the_key_never_appears_in_debug_output() {
    let fake = Fake::with(movie_files());
    let client = fake.start().await;
    let found = client
        .cached_file(HASH, &FileHint::default())
        .await
        .unwrap();
    let key = ApiKey::new(KEY).unwrap();
    let shown = [
        format!("{key:?}"),
        format!("{client:?}"),
        format!("{found:?}"),
        format!("{:?}", hint(None, None)),
        format!("{:?} {}", TorBoxError::BadKey, TorBoxError::BadKey),
    ];
    assert!(shown.iter().all(|text| !text.contains(KEY)), "{shown:?}");
    assert_eq!(shown[0], "ApiKey(..)");
}

#[test]
fn keys_are_validated() {
    assert!(ApiKey::new("short").is_err());
    assert!(ApiKey::new("has space 12345").is_err());
    assert!(ApiKey::new(&"a".repeat(129)).is_err());
    assert!(ApiKey::new("abcd-EFGH_1234").is_ok());
}

mod properties {
    use proptest::prelude::*;

    use super::*;

    /// One file of a torrent: whether it is a video, its size, and how TorBox names it.
    #[derive(Clone, Debug)]
    struct Listed {
        video: bool,
        size: u64,
        folder: &'static str,
        extension: &'static str,
        short: bool,
    }

    impl Listed {
        /// Unique per position, so a hint names one file.
        fn name(&self, index: usize) -> String {
            format!("Part {index} of it.{}", self.extension)
        }
    }

    fn listed(video: bool) -> impl Strategy<Value = Listed> {
        let extensions = if video {
            vec!["mkv", "mp4", "MKV", "avi"]
        } else {
            vec!["srt", "nfo", "jpg", "txt"]
        };
        (
            0u64..1000,
            prop::sample::select(vec!["", "Pack/", "Pack/Season 1/", "Pack\\"]),
            prop::sample::select(extensions),
            any::<bool>(),
        )
            .prop_map(move |(size, folder, extension, short)| Listed {
                video,
                size,
                folder,
                extension,
                short,
            })
    }

    /// A torrent with `videos` videos among other files, in any order.
    fn torrent(videos: std::ops::Range<usize>) -> impl Strategy<Value = Vec<Listed>> {
        (
            prop::collection::vec(listed(true), videos),
            prop::collection::vec(listed(false), 0..4),
        )
            .prop_map(|(mut videos, others)| {
                videos.extend(others);
                videos
            })
            .prop_shuffle()
            .prop_map(|mut files| {
                // No two files weigh the same, so there is one largest and a size names one.
                for (index, file) in files.iter_mut().enumerate() {
                    file.size = file.size * 16 + index as u64;
                }
                files
            })
    }

    fn files(listed: &[Listed]) -> Vec<File> {
        listed
            .iter()
            .enumerate()
            .map(|(index, file)| {
                let name = file.name(index);
                let mut value = json!({
                    "id": index,
                    "name": format!("{}{name}", file.folder),
                    "size": file.size,
                });
                if file.short {
                    value["short_name"] = name.into();
                }
                File::parse(&value).unwrap()
            })
            .collect()
    }

    fn chosen(listed: &[Listed], name: Option<String>, size: Option<u64>) -> Option<usize> {
        let hint = FileHint {
            index: None,
            name,
            size,
        };
        choose(&files(listed), &hint).map(|file| file.id as usize)
    }

    /// A name and size that fit no file, either of which may be left out.
    fn stray() -> impl Strategy<Value = (Option<String>, Option<u64>)> {
        (
            prop::option::of(prop::sample::select(vec![
                "Episode 9.mkv",
                "Pack/Part 99 of it.mkv",
                "Part of it",
            ])),
            prop::option::of(1_000_000u64..2_000_000),
        )
            .prop_map(|(name, size)| (name.map(str::to_owned), size))
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// Guards a pack playing another file than the one the host's addon named (e1a3ddcb9).
        #[test]
        fn a_named_file_is_the_one_chosen(
            listed in torrent(1..5),
            pick in any::<prop::sample::Index>(),
            upper in any::<bool>(),
            folder in prop::sample::select(vec!["", "Elsewhere/", "a\\b\\"]),
            size in prop::option::of(any::<prop::sample::Index>()),
        ) {
            let wanted = pick.index(listed.len());
            let name = listed[wanted].name(wanted);
            let name = if upper {
                name.to_ascii_uppercase()
            } else {
                name.to_ascii_lowercase()
            };
            // A size that points at another file does not outrank the name.
            let size = size.map(|size| listed[size.index(listed.len())].size);
            prop_assert_eq!(
                chosen(&listed, Some(format!("{folder}{name}")), size),
                Some(wanted)
            );
        }

        /// Guards a pack playing a different episode when the hinted one isn't in it (e1a3ddcb9).
        #[test]
        fn a_pack_without_the_hinted_file_gives_nothing(
            listed in torrent(2..5),
            (name, size) in stray(),
        ) {
            prop_assume!(name.is_some() || size.is_some());
            prop_assert_eq!(chosen(&listed, name, size), None);
        }

        /// Guards a sample or an extra being played in place of the film (e1a3ddcb9).
        #[test]
        fn with_nothing_to_go_by_the_largest_video_is_the_film(
            listed in torrent(0..5),
            name in prop::sample::select(vec![None, Some(""), Some("Pack/")]),
        ) {
            let largest = listed
                .iter()
                .enumerate()
                .filter(|(_, file)| file.video)
                .max_by_key(|(_, file)| file.size)
                .map(|(index, _)| index);
            prop_assert_eq!(chosen(&listed, name.map(str::to_owned), None), largest);
        }

        /// Guards a film being refused because its only video is named differently (e1a3ddcb9).
        #[test]
        fn a_lone_video_is_chosen_whatever_the_hint_says(
            listed in torrent(1..2),
            (name, size) in stray(),
        ) {
            let video = listed.iter().position(|file| file.video);
            prop_assert_eq!(chosen(&listed, name, size), video);
        }
    }
}
