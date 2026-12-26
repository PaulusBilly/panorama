use std::time::Duration;

use futures::StreamExt;
use serde_json::json;
use stremio_core::types::resource::Stream;
use url::Url;

use super::{
    TestEnv,
    mock::{EMAIL, MockApi, PASSWORD},
    tls::TlsMock,
};
use crate::addons::{AddonClient, CoreAddonTransport, Episode, Kind, StreamState, StreamsEvent};
use crate::stremio::{
    CoreErrorKind, CoreSession, Descriptor, EpisodePointer, FilmMeta, PlaybackSample,
    PlaybackTarget, ResumePoint, Standing,
};

const FILM: &str = "tt0816692";

fn film() -> FilmMeta {
    FilmMeta {
        id: FILM.into(),
        kind: Kind::Movie,
        name: "Interstellar".into(),
        poster: None,
    }
}

fn sample(time_secs: f64, paused: bool) -> PlaybackSample {
    PlaybackSample {
        time_secs,
        duration_secs: 7200.0,
        paused,
    }
}

fn target(meta_base: &str) -> PlaybackTarget {
    PlaybackTarget {
        film: film(),
        video_id: FILM.into(),
        stream: serde_json::from_value::<Stream>(
            json!({"url": "https://video.example.test/a.mp4"}),
        )
        .unwrap(),
        meta_base: meta_base.parse().unwrap(),
        stream_base: "https://streams.example.test/manifest.json"
            .parse()
            .unwrap(),
    }
}

/// A meta addon that is unreachable; the library item must already exist.
const OFFLINE_META: &str = "https://127.0.0.1:1/manifest.json";

async fn signed_in(api: &MockApi) -> CoreSession {
    let mut session = CoreSession::start().await.unwrap();
    session
        .sign_in(EMAIL.into(), PASSWORD.into())
        .await
        .unwrap();
    let _ = api;
    session
}

/// Polls until `condition` holds; the bound is a hang guard, not a pacing sleep.
async fn until(mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

/// Offset held by the account library (updated asynchronously after a push).
fn library_offset_ms(session: &CoreSession) -> u64 {
    let model = session.running().unwrap().runtime.model().unwrap();
    model.ctx.inner.library.items[FILM].state.time_offset
}

/// Waits until the core pushed one more library write to the API.
async fn pushed(api: &MockApi, before: usize) {
    until(|| put_calls(api) > before).await;
}

/// Position the core's player item holds (updated on every dispatched action).
fn player_offset_ms(session: &CoreSession) -> u64 {
    let model = session.running().unwrap().runtime.model().unwrap();
    model
        .player
        .library_item
        .as_ref()
        .unwrap()
        .state
        .time_offset
}

fn put_calls(api: &MockApi) -> usize {
    api.calls
        .lock()
        .unwrap()
        .iter()
        .filter(|path| *path == "/api/datastorePut")
        .count()
}

async fn saved_film(session: &CoreSession, api: &MockApi) {
    session.set_in_library(&film(), true).unwrap();
    until(|| session.in_library(FILM) && put_calls(api) >= 1).await;
}

#[test]
fn watchlist_adds_and_removes_through_the_core_and_requires_an_account() {
    let api = MockApi::start();
    let fixture = TestEnv::memory(Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let mut session = CoreSession::start().await.unwrap();
        assert_eq!(
            session.set_in_library(&film(), true).unwrap_err().kind,
            CoreErrorKind::NotSignedIn
        );
        assert!(!session.in_library(FILM));
        session
            .sign_in(EMAIL.into(), PASSWORD.into())
            .await
            .unwrap();
        assert!(!session.in_library(FILM));
        saved_film(&session, &api).await;
        assert!(session.in_library(FILM));
        session.set_in_library(&film(), false).unwrap();
        until(|| !session.in_library(FILM)).await;
        until(|| put_calls(&api) >= 2).await;
    });
}

#[test]
fn progress_is_ignored_while_signed_out() {
    let api = MockApi::start();
    let fixture = TestEnv::memory(Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let session = CoreSession::start().await.unwrap();
        assert_eq!(
            session
                .begin_playback(target(OFFLINE_META), 0.0)
                .unwrap_err()
                .kind,
            CoreErrorKind::NotSignedIn
        );
        session.report_progress(FILM, sample(500.0, false));
        session.stop_playback(FILM);
        assert_eq!(session.resume(FILM), None);
        assert_eq!(session.continue_watching(), []);
        assert_eq!(put_calls(&api), 0);
    });
}

#[test]
fn progress_syncs_every_ten_seconds_and_on_pause_and_seek() {
    let api = MockApi::start();
    let fixture = TestEnv::memory(Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let session = signed_in(&api).await;
        saved_film(&session, &api).await;
        session.begin_playback(target(OFFLINE_META), 0.0).unwrap();
        session.report_progress(FILM, sample(5.0, false));
        assert_eq!(player_offset_ms(&session), 0);
        session.report_progress(FILM, sample(9.9, false));
        assert_eq!(player_offset_ms(&session), 0);
        let puts = put_calls(&api);
        session.report_progress(FILM, sample(10.0, false));
        assert_eq!(player_offset_ms(&session), 10_000);
        // The core's first push lands in the background and rewrites the player's item.
        pushed(&api, puts).await;
        session.report_progress(FILM, sample(19.0, false));
        assert_eq!(player_offset_ms(&session), 10_000);
        session.report_progress(FILM, sample(20.5, false));
        assert_eq!(player_offset_ms(&session), 20_500);
        session.report_progress(FILM, sample(23.0, true));
        assert_eq!(player_offset_ms(&session), 23_000);
        session.report_progress(FILM, sample(24.0, true));
        assert_eq!(player_offset_ms(&session), 23_000);
        // A user seek records the position at once and restarts the 10 s window there.
        session.report_seek(FILM, sample(3000.0, true));
        assert_eq!(player_offset_ms(&session), 3_000_000);
        session.report_progress(FILM, sample(3009.0, false));
        assert_eq!(player_offset_ms(&session), 3_009_000);
        session.report_progress(FILM, sample(3015.0, false));
        assert_eq!(player_offset_ms(&session), 3_009_000);
        session.report_progress(FILM, sample(3019.5, false));
        assert_eq!(player_offset_ms(&session), 3_019_500);
    });
}

#[test]
fn reports_without_a_duration_or_for_another_film_are_not_pushed() {
    let api = MockApi::start();
    let fixture = TestEnv::memory(Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let session = signed_in(&api).await;
        saved_film(&session, &api).await;
        session.begin_playback(target(OFFLINE_META), 0.0).unwrap();
        session.report_progress(FILM, sample(1.0, false));
        let unknown = PlaybackSample {
            duration_secs: 0.0,
            ..sample(60.0, false)
        };
        session.report_progress(FILM, unknown);
        assert_eq!(player_offset_ms(&session), 0);
        session.report_progress("tt0000001", sample(100.0, false));
        assert_eq!(player_offset_ms(&session), 0);
        session.stop_playback("tt0000001");
        assert_eq!(player_offset_ms(&session), 0);
    });
}

#[test]
fn stop_flushes_and_pushes_the_library_item_so_resume_applies_only_when_meaningful() {
    let api = MockApi::start();
    let fixture = TestEnv::memory(Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let session = signed_in(&api).await;
        saved_film(&session, &api).await;
        assert_eq!(session.resume(FILM), None);
        let puts = put_calls(&api);
        session.begin_playback(target(OFFLINE_META), 0.0).unwrap();
        session.report_progress(FILM, sample(1.0, false));
        session.report_progress(FILM, sample(1800.0, false));
        session.stop_playback(FILM);
        pushed(&api, puts).await;
        until(|| library_offset_ms(&session) == 1_800_000).await;
        assert_eq!(
            session.resume(FILM),
            Some(ResumePoint {
                offset_secs: 1800.0,
                duration_secs: 7200.0,
                video_id: Some(FILM.into()),
            })
        );
        // Less than 30 s in, or less than 60 s left, is not worth resuming.
        // The second offset is past 90 %, which the core resets to 0 when unloading.
        for (seek, stored) in [(29.0, 29_000), (7141.0, 0)] {
            let puts = put_calls(&api);
            session.begin_playback(target(OFFLINE_META), 0.0).unwrap();
            session.report_progress(FILM, sample(1.0, false));
            session.report_seek(FILM, sample(seek, false));
            session.stop_playback(FILM);
            pushed(&api, puts).await;
            until(|| library_offset_ms(&session) == stored).await;
            assert_eq!(session.resume(FILM), None);
        }
    });
}

#[test]
fn finishing_near_the_end_marks_the_film_watched_and_clears_resume() {
    let api = MockApi::start();
    let fixture = TestEnv::memory(Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let session = signed_in(&api).await;
        saved_film(&session, &api).await;
        session.begin_playback(target(OFFLINE_META), 0.0).unwrap();
        // The core's first push only records which video is playing; later pushes accumulate.
        session.report_progress(FILM, sample(1.0, false));
        let first = put_calls(&api);
        session.report_progress(FILM, sample(100.0, false));
        pushed(&api, first).await;
        for second in [4000.0, 7100.0] {
            session.report_progress(FILM, sample(second, false));
        }
        let puts = put_calls(&api);
        session.finish(FILM);
        session.stop_playback(FILM);
        pushed(&api, puts).await;
        until(|| {
            let model = session.running().unwrap().runtime.model().unwrap();
            model.ctx.inner.library.items[FILM].state.times_watched == 1
        })
        .await;
        let model = session.running().unwrap().runtime.model().unwrap();
        assert_eq!(model.ctx.inner.library.items[FILM].state.flagged_watched, 1);
        drop(model);
        assert_eq!(session.resume(FILM), None);
        assert!(session.in_library(FILM));
    });
}

#[test]
fn library_item_is_created_from_the_films_meta_when_needed() {
    let api = MockApi::start();
    let mut fixture = TestEnv::memory(Some(api.base.clone()));
    let server = fixture.runtime.block_on(TlsMock::start());
    fixture.trust_tls(&[&server]);
    *server.body.lock().unwrap() = serde_json::to_vec(&json!({"meta": {
        "id": FILM, "type": "movie", "name": "Interstellar"
    }}))
    .unwrap();
    fixture.runtime.block_on(async {
        let session = signed_in(&api).await;
        let meta: Url = server.base.join("manifest.json").unwrap();
        session.begin_playback(target(meta.as_str()), 0.0).unwrap();
        until(|| {
            let model = session.running().unwrap().runtime.model().unwrap();
            model.player.library_item.is_some()
        })
        .await;
        session.report_progress(FILM, sample(1.0, false));
        session.report_progress(FILM, sample(900.0, false));
        let puts = put_calls(&api);
        session.stop_playback(FILM);
        pushed(&api, puts).await;
        until(|| session.resume(FILM).is_some()).await;
        // Played but never saved: it resumes, yet stays off the watchlist.
        assert_eq!(session.resume(FILM).map(|r| r.offset_secs), Some(900.0));
        assert!(!session.in_library(FILM));
        assert!(server.requests.lock().unwrap()[0].starts_with("GET /meta/movie/tt0816692.json "));
    });
}

const SHOW: &str = "tt0386676";

fn show() -> FilmMeta {
    FilmMeta {
        id: SHOW.into(),
        kind: Kind::Series,
        name: "The Office".into(),
        poster: None,
    }
}

fn episode(id: &str, number: u32) -> Episode {
    Episode {
        id: id.into(),
        season: 1,
        number,
        numbered: true,
        title: id.into(),
        overview: None,
        thumbnail: None,
        released: None,
        runtime: None,
        streams: None,
    }
}

#[test]
fn episode_progress_is_stored_under_the_show_with_the_episode_id() {
    let api = MockApi::start();
    let fixture = TestEnv::memory(Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let session = signed_in(&api).await;
        session.set_in_library(&show(), true).unwrap();
        until(|| session.in_library(SHOW) && put_calls(&api) >= 1).await;
        let puts = put_calls(&api);
        session
            .begin_playback(
                PlaybackTarget {
                    film: show(),
                    video_id: "tt0386676:1:2".into(),
                    ..target(OFFLINE_META)
                },
                0.0,
            )
            .unwrap();
        session.report_progress(SHOW, sample(1.0, false));
        session.report_progress(SHOW, sample(1200.0, false));
        session.stop_playback(SHOW);
        pushed(&api, puts).await;
        until(|| session.resume(SHOW).is_some()).await;
        assert_eq!(
            session.resume(SHOW),
            Some(ResumePoint {
                offset_secs: 1200.0,
                duration_secs: 7200.0,
                video_id: Some("tt0386676:1:2".into()),
            })
        );
        let item = &session.continue_watching()[0];
        assert_eq!(item.film.kind, Kind::Series);
        assert_eq!(item.resume.video_id.as_deref(), Some("tt0386676:1:2"));
        let model = session.running().unwrap().runtime.model().unwrap();
        assert_eq!(model.ctx.inner.library.items[SHOW].r#type, "series");
    });
}

#[test]
fn watched_episodes_reads_what_the_core_marked_after_a_full_watch() {
    let api = MockApi::start();
    let mut fixture = TestEnv::memory(Some(api.base.clone()));
    let server = fixture.runtime.block_on(TlsMock::start());
    fixture.trust_tls(&[&server]);
    let videos = json!([
        {"id": "tt0386676:1:1", "title": "One", "season": 1, "episode": 1, "released": "2005-03-24T00:00:00.000Z"},
        {"id": "tt0386676:1:2", "title": "Two", "season": 1, "episode": 2, "released": "2005-03-29T00:00:00.000Z"},
        {"id": "tt0386676:1:3", "title": "Three", "season": 1, "episode": 3, "released": "2005-04-05T00:00:00.000Z"},
    ]);
    *server.body.lock().unwrap() = serde_json::to_vec(&json!({"meta": {
        "id": SHOW, "type": "series", "name": "The Office", "videos": videos
    }}))
    .unwrap();
    let episodes = [
        episode("tt0386676:1:3", 3),
        episode("tt0386676:1:1", 1),
        episode("tt0386676:1:2", 2),
    ];
    fixture.runtime.block_on(async {
        let session = signed_in(&api).await;
        assert!(session.watched_episodes(SHOW, &episodes).is_empty());
        let meta: Url = server.base.join("manifest.json").unwrap();
        session
            .begin_playback(
                PlaybackTarget {
                    film: show(),
                    video_id: "tt0386676:1:2".into(),
                    ..target(meta.as_str())
                },
                0.0,
            )
            .unwrap();
        until(|| {
            let model = session.running().unwrap().runtime.model().unwrap();
            model.player.library_item.is_some()
        })
        .await;
        for second in [1.0, 100.0, 4000.0, 7100.0] {
            session.report_progress(SHOW, sample(second, false));
        }
        let puts = put_calls(&api);
        session.finish(SHOW);
        session.stop_playback(SHOW);
        pushed(&api, puts).await;
        until(|| !session.watched_episodes(SHOW, &episodes).is_empty()).await;
        assert_eq!(
            session.watched_episodes(SHOW, &episodes),
            ["tt0386676:1:2".to_string()].into()
        );
        assert!(server.requests.lock().unwrap()[0].starts_with("GET /meta/series/tt0386676.json "));
    });
}

fn long_show() -> Vec<Episode> {
    let at = |season, number, released: Option<&str>| Episode {
        season,
        released: released.map(Into::into),
        ..episode(&format!("{SHOW}:{season}:{number}"), number)
    };
    vec![
        at(1, 1, None),
        at(1, 2, None),
        at(1, 3, None),
        at(2, 1, None),
        at(2, 2, Some("2024-07-01")),
        at(0, 1, None),
    ]
}

const TODAY: &str = "2024-06-01";

fn watched(session: &CoreSession, episodes: &[Episode]) -> Vec<String> {
    let ids = session.watched_episodes(SHOW, episodes);
    let codes = ids.iter().map(|id| id[SHOW.len() + 1..].to_owned());
    let mut codes: Vec<_> = codes.collect();
    codes.sort();
    codes
}

#[test]
fn episodes_and_seasons_are_marked_watched_by_hand() {
    let api = MockApi::start();
    let fixture = TestEnv::memory(Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let session = signed_in(&api).await;
        let episodes = long_show();
        let id = |code: &str| format!("{SHOW}:{code}");
        // A show never saved or played takes a mark without joining the watchlist.
        let puts = put_calls(&api);
        session
            .mark_episode_watched(&show(), &episodes, &id("1:2"), true, TODAY)
            .unwrap();
        until(|| watched(&session, &episodes) == ["1:2"]).await;
        pushed(&api, puts).await;
        assert!(!session.in_library(SHOW));
        assert!(session.continue_watching().is_empty());

        session
            .mark_episode_watched(&show(), &episodes, &id("1:2"), false, TODAY)
            .unwrap();
        until(|| watched(&session, &episodes).is_empty()).await;

        // Only what is out can have been seen.
        session
            .mark_season_watched(&show(), &episodes, 2, true, TODAY)
            .unwrap();
        until(|| watched(&session, &episodes) == ["2:1"]).await;
        session
            .mark_season_watched(&show(), &episodes, 1, true, TODAY)
            .unwrap();
        until(|| watched(&session, &episodes) == ["1:1", "1:2", "1:3", "2:1"]).await;
        session
            .mark_season_watched(&show(), &episodes, 1, false, TODAY)
            .unwrap();
        until(|| watched(&session, &episodes) == ["2:1"]).await;
    });
}

#[test]
fn a_mark_is_refused_when_the_list_lost_the_episode_the_history_is_placed_by() {
    let api = MockApi::start();
    let fixture = TestEnv::memory(Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let session = signed_in(&api).await;
        let episodes = long_show();
        let id = |code: &str| format!("{SHOW}:{code}");
        session
            .mark_episode_watched(&show(), &episodes, &id("1:2"), true, TODAY)
            .unwrap();
        until(|| watched(&session, &episodes) == ["1:2"]).await;
        let shorter: Vec<Episode> = episodes
            .iter()
            .filter(|episode| episode.id != id("1:2"))
            .cloned()
            .collect();
        assert!(
            session
                .mark_episode_watched(&show(), &shorter, &id("1:1"), true, TODAY)
                .is_err()
        );
        assert!(
            session
                .mark_season_watched(&show(), &shorter, 1, true, TODAY)
                .is_err()
        );
        assert_eq!(watched(&session, &episodes), ["1:2"]);
    });
}

#[test]
fn marking_the_episode_in_progress_moves_continue_watching_on() {
    let api = MockApi::start();
    let fixture = TestEnv::memory(Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let session = signed_in(&api).await;
        let episodes = long_show();
        session.set_in_library(&show(), true).unwrap();
        until(|| session.in_library(SHOW)).await;
        assert_eq!(session.episode_pointer(SHOW), None);
        let play = |code: &str| {
            let target = PlaybackTarget {
                film: show(),
                video_id: format!("{SHOW}:{code}"),
                ..target(OFFLINE_META)
            };
            session.begin_playback(target, 0.0).unwrap();
            session.report_progress(SHOW, sample(1.0, false));
            session.report_progress(SHOW, sample(1200.0, false));
            session.stop_playback(SHOW);
        };
        let points_at = |code: &str, standing| {
            session.episode_pointer(SHOW)
                == Some(EpisodePointer {
                    video_id: format!("{SHOW}:{code}"),
                    standing,
                })
        };
        play("1:1");
        until(|| points_at("1:1", Standing::InProgress)).await;
        session
            .mark_season_watched(&show(), &episodes, 1, true, TODAY)
            .unwrap();
        until(|| points_at("2:1", Standing::Next)).await;
        let item = &session.continue_watching()[0];
        assert_eq!(
            (item.standing, item.progress()),
            (Standing::Next, 0.0),
            "the show stays in the row, at the next season"
        );
        // Nothing after it is out yet: it rests at that one's end, to go on once more airs.
        session
            .mark_episode_watched(&show(), &episodes, &format!("{SHOW}:2:1"), true, TODAY)
            .unwrap();
        until(|| points_at("2:1", Standing::Ended)).await;
        let item = &session.continue_watching()[0];
        assert_eq!(
            (item.standing, item.resume.offset_secs),
            (Standing::Ended, 0.0)
        );
        // Unmarking that finale clears the ended state so Play offers it again instead of Caught up.
        session
            .mark_episode_watched(&show(), &episodes, &format!("{SHOW}:2:1"), false, TODAY)
            .unwrap();
        until(|| points_at("2:1", Standing::Cleared)).await;
    });
}

#[test]
fn an_episode_played_to_its_end_is_watched_however_much_was_skipped() {
    let api = MockApi::start();
    let mut fixture = TestEnv::memory(Some(api.base.clone()));
    let server = fixture.runtime.block_on(TlsMock::start());
    fixture.trust_tls(&[&server]);
    *server.body.lock().unwrap() = serde_json::to_vec(&json!({"meta": {
        "id": SHOW, "type": "series", "name": "The Office", "videos": [
            {"id": "tt0386676:1:1", "title": "One", "season": 1, "episode": 1},
            {"id": "tt0386676:1:2", "title": "Two", "season": 1, "episode": 2},
        ]
    }}))
    .unwrap();
    let episodes = [episode("tt0386676:1:1", 1), episode("tt0386676:1:2", 2)];
    fixture.runtime.block_on(async {
        let session = signed_in(&api).await;
        let meta: Url = server.base.join("manifest.json").unwrap();
        let play = PlaybackTarget {
            film: show(),
            video_id: "tt0386676:1:1".into(),
            ..target(meta.as_str())
        };
        session.begin_playback(play, 0.0).unwrap();
        until(|| {
            let model = session.running().unwrap().runtime.model().unwrap();
            model.player.library_item.is_some()
        })
        .await;
        session.report_progress(SHOW, sample(1.0, false));
        session.report_seek(SHOW, sample(7100.0, false));
        session.finish(SHOW);
        session.stop_playback(SHOW);
        until(|| watched(&session, &episodes) == ["1:1"]).await;
        let pointer = session.episode_pointer(SHOW).unwrap();
        assert_eq!(
            (pointer.video_id.as_str(), pointer.standing),
            ("tt0386676:1:2", Standing::Next)
        );
    });
}

/// The core's player looks up the next episode's sources as soon as it knows the show, and
/// Panorama never reads them: a whole search at the addon for each episode played.
#[test]
fn playing_through_a_show_searches_for_sources_only_when_panorama_asks() {
    let api = MockApi::start();
    let mut fixture = TestEnv::memory(Some(api.base.clone()));
    let meta = fixture.runtime.block_on(TlsMock::start());
    let sources = fixture.runtime.block_on(TlsMock::start());
    fixture.trust_tls(&[&meta, &sources]);
    let id = |number: u32| format!("{SHOW}:1:{number}");
    let videos: Vec<_> = (1..=3)
        .map(|number| json!({"id": id(number), "title": "t", "season": 1, "episode": number}))
        .collect();
    *meta.body.lock().unwrap() = serde_json::to_vec(&json!({"meta": {
        "id": SHOW, "type": "series", "name": "The Office", "videos": videos
    }}))
    .unwrap();
    // The same binge group as the stream played, so the core would take it as the next one.
    let stream = json!({
        "url": "https://video.example.test/a.mp4", "behaviorHints": {"bingeGroup": "group"}
    });
    *sources.body.lock().unwrap() = serde_json::to_vec(&json!({"streams": [stream]})).unwrap();
    let manifest = sources.base.join("manifest.json").unwrap();
    let addon = Descriptor::from_core(
        serde_json::from_value(json!({"transportUrl": manifest, "manifest": {
            "id": "sources", "name": "Sources", "version": "1.0.0",
            "types": ["series"], "resources": ["stream"]
        }}))
        .unwrap(),
    );
    let episodes = [1, 2, 3].map(|number| episode(&id(number), number));
    let searches = || {
        let requests = sources.requests.lock().unwrap();
        let lines = requests.iter().filter_map(|request| request.lines().next());
        lines.map(str::to_owned).collect::<Vec<_>>()
    };
    fixture.runtime.block_on(async {
        let session = signed_in(&api).await;
        // What the core saved after each episode while its own search was still answered.
        for (number, overall, bits) in [
            (1, 0, "tt0386676:1:1:1:eJxjBAAAAgAC"),
            (2, 200_000, "tt0386676:1:2:2:eJxjBgAABAAE"),
        ] {
            let play = PlaybackTarget {
                film: show(),
                video_id: id(number),
                stream: serde_json::from_value(stream.clone()).unwrap(),
                meta_base: meta.base.join("manifest.json").unwrap(),
                stream_base: manifest.clone(),
            };
            session.begin_playback(play, 0.0).unwrap();
            // The core's own lookup is over, whether it was answered or refused.
            until(|| {
                let model = session.running().unwrap().runtime.model().unwrap();
                let next = model.player.next_streams.as_ref();
                next.and_then(|next| next.content.as_ref())
                    .is_some_and(|content| !content.is_loading())
            })
            .await;
            {
                let model = session.running().unwrap().runtime.model().unwrap();
                let next = model.player.next_video.as_ref().unwrap();
                assert_eq!(next.id, id(number + 1));
            }
            session.report_progress(SHOW, sample(1.0, false));
            session.report_seek(SHOW, sample(7100.0, false));
            session.finish(SHOW);
            session.stop_playback(SHOW);
            until(|| {
                let pointer = session.episode_pointer(SHOW);
                pointer.is_some_and(|pointer| pointer.video_id == id(number + 1))
            })
            .await;
            let model = session.running().unwrap().runtime.model().unwrap();
            let state = &model.ctx.inner.library.items[SHOW].state;
            let mut saved = serde_json::to_value(state).unwrap();
            saved.as_object_mut().unwrap().remove("lastWatched");
            assert_eq!(
                saved,
                json!({
                    "video_id": id(number + 1), "timeOffset": 1, "duration": 7_200_000,
                    "timeWatched": 0, "overallTimeWatched": overall, "timesWatched": 0,
                    "flaggedWatched": 0, "watched": bits, "noNotif": false,
                })
            );
        }
        assert_eq!(watched(&session, &episodes), ["1:1", "1:2"]);
        assert_eq!(session.continue_watching()[0].standing, Standing::Next);
        assert_eq!(searches(), Vec::<String>::new(), "nobody reads these");

        let store = fixture.state.store.clone();
        let client = AddonClient::new(store, CoreAddonTransport).await.unwrap();
        let found = client.streams(&[addon], Kind::Series, &id(3));
        let found = found.collect::<Vec<_>>().await;
        let Some(StreamsEvent::Groups(groups)) = found.last() else {
            panic!("expected sources: {found:?}");
        };
        assert!(matches!(&groups[0].state, StreamState::Ready(sources) if sources.len() == 1));
        assert_eq!(
            searches(),
            ["GET /stream/series/tt0386676%3A1%3A3.json HTTP/1.1"]
        );
    });
}

#[test]
fn finishing_keeps_history_placed_by_an_episode_the_metadata_lacks() {
    let api = MockApi::start();
    let mut fixture = TestEnv::memory(Some(api.base.clone()));
    let server = fixture.runtime.block_on(TlsMock::start());
    fixture.trust_tls(&[&server]);
    *server.body.lock().unwrap() = serde_json::to_vec(&json!({"meta": {
        "id": SHOW, "type": "series", "name": "The Office", "videos": [
            {"id": "tt0386676:1:1", "title": "One", "season": 1, "episode": 1},
            {"id": "tt0386676:1:3", "title": "Three", "season": 1, "episode": 3},
        ]
    }}))
    .unwrap();
    let episodes = long_show();
    fixture.runtime.block_on(async {
        let session = signed_in(&api).await;
        session
            .mark_episode_watched(&show(), &episodes, &format!("{SHOW}:1:2"), true, TODAY)
            .unwrap();
        until(|| watched(&session, &episodes) == ["1:2"]).await;
        let meta: Url = server.base.join("manifest.json").unwrap();
        let play = PlaybackTarget {
            film: show(),
            video_id: "tt0386676:1:1".into(),
            ..target(meta.as_str())
        };
        session.begin_playback(play, 0.0).unwrap();
        until(|| {
            let model = session.running().unwrap().runtime.model().unwrap();
            model.player.library_item.is_some() && model.player.watched.is_some()
        })
        .await;
        session.report_progress(SHOW, sample(1.0, false));
        session.report_seek(SHOW, sample(7100.0, false));
        session.finish(SHOW);
        session.stop_playback(SHOW);
        until(|| {
            let model = session.running().unwrap().runtime.model().unwrap();
            model.player.library_item.is_none()
        })
        .await;
        assert_eq!(watched(&session, &episodes), ["1:2"]);
    });
}
