use std::{
    fs,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

use serde_json::json;
use stremio_core::{
    constants::*,
    runtime::{Env, msg::ActionCtx},
    types::{
        library::{LibraryBucket, LibraryItem, LibraryItemState},
        profile::Profile as CoreProfile,
    },
};
use tempfile::tempdir;

use super::{
    TestEnv,
    mock::{AUTH_KEY, EMAIL, MockApi, PASSWORD, addon},
};
use crate::{
    store::{Key, Store},
    stremio::{
        CoreChange, CoreError, CoreErrorKind, CoreSession, Profile, env::PanoramaEnv, model,
    },
};

#[test]
fn mock_sign_in_persists_account_order_and_reopen_pulls_other_devices_changes() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("account.db");
    let api = MockApi::start();
    let mut fixture = TestEnv::new(Store::open(&path).unwrap().0, Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let mut session = CoreSession::start().await.unwrap();
        let profile = session
            .sign_in(EMAIL.into(), PASSWORD.into())
            .await
            .unwrap();
        assert!(session.is_signed_in());
        assert_eq!(profile.as_core().auth.as_ref().unwrap().user.email, EMAIL);
        assert_eq!(
            session
                .installed_addons()
                .iter()
                .map(|addon| addon.as_core().manifest.id.clone())
                .collect::<Vec<_>>(),
            ["second", "first"]
        );
        assert_eq!(
            PanoramaEnv::get_storage::<CoreProfile>(PROFILE_STORAGE_KEY)
                .await
                .unwrap()
                .unwrap(),
            *profile.as_core()
        );
        let calls = api.calls.lock().unwrap();
        assert_eq!(calls[0], "/api/login");
        assert!(calls.iter().any(|path| path == "/api/addonCollectionGet"));
        assert!(calls.iter().any(|path| path == "/api/datastoreGet"));
    });
    fixture.replace(Store::open_in_memory().unwrap(), Some(api.base.clone()));
    fixture.replace(Store::open(&path).unwrap().0, Some(api.base.clone()));
    // Another device on the account changes the collection while this one is closed.
    *api.collection.lock().unwrap() = vec![addon("first"), addon("third")];
    fixture.runtime.block_on(async {
        let session = CoreSession::start().await.unwrap();
        assert!(session.is_signed_in());
        let mut changes = session.subscribe();
        let ids = |session: &CoreSession| {
            session
                .installed_addons()
                .iter()
                .map(|addon| addon.as_core().manifest.id.clone())
                .collect::<Vec<_>>()
        };
        while ids(&session) != ["first", "third"] {
            tokio::time::timeout(std::time::Duration::from_secs(5), changes.recv())
                .await
                .expect("the reopened session never pulled the account's addons")
                .unwrap();
        }
    });
    fixture.idle();
}

#[test]
fn failed_collection_fetch_never_succeeds_with_fallback_account_addons() {
    let api = MockApi::start();
    api.reject_addons.store(true, Ordering::Relaxed);
    let fixture = TestEnv::memory(Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let mut session = CoreSession::start().await.unwrap();
        let error = session
            .sign_in(EMAIL.into(), PASSWORD.into())
            .await
            .unwrap_err();
        assert_eq!(error.kind, CoreErrorKind::Other);
        assert!(!session.is_signed_in());
        assert_eq!(session.profile().as_core(), &CoreProfile::default());
    });
}

#[test]
fn sign_out_then_sign_in_same_session_survives_restart_with_library() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("account.db");
    let api = MockApi::start();
    let mut fixture = TestEnv::new(Store::open(&path).unwrap().0, Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let mut session = CoreSession::start().await.unwrap();
        session
            .sign_in(EMAIL.into(), PASSWORD.into())
            .await
            .unwrap();
        session.sign_out().await.unwrap();
        session
            .sign_in(EMAIL.into(), PASSWORD.into())
            .await
            .unwrap();
        let uid = session.profile().as_core().uid();
        PanoramaEnv::set_storage(
            LIBRARY_RECENT_STORAGE_KEY,
            Some(&LibraryBucket::new(
                uid,
                vec![item("saved", "saved", "2025-01-01T00:00:00Z")],
            )),
        )
        .await
        .unwrap();
    });
    fixture.replace(Store::open_in_memory().unwrap(), Some(api.base.clone()));
    fixture.replace(Store::open(&path).unwrap().0, Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let session = CoreSession::start().await.unwrap();
        assert!(session.is_signed_in());
        assert_eq!(
            session.installed_addons()[0].as_core().manifest.id,
            "second"
        );
        assert!(
            model::rehydrate()
                .await
                .unwrap()
                .library
                .items
                .contains_key("saved")
        );
    });
}

#[test]
fn sign_out_removes_auth_bytes_from_database_wal_and_quarantines() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("account.db");
    let api = MockApi::start();
    let fixture = TestEnv::new(Store::open(&path).unwrap().0, Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let mut session = CoreSession::start().await.unwrap();
        session
            .sign_in(EMAIL.into(), PASSWORD.into())
            .await
            .unwrap();
        let wal = dir.path().join("account.db-wal");
        assert!(
            fs::read(&wal)
                .unwrap()
                .windows(AUTH_KEY.len())
                .any(|part| part == AUTH_KEY.as_bytes())
        );
        let reader = rusqlite::Connection::open(&path).unwrap();
        reader
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .unwrap();
        assert!(
            fs::read(&path)
                .unwrap()
                .windows(AUTH_KEY.len())
                .any(|part| part == AUTH_KEY.as_bytes())
        );
        drop(reader);
        PanoramaEnv::set_storage(PROFILE_STORAGE_KEY, Some(session.profile().as_core()))
            .await
            .unwrap();
        for suffix in [".corrupt-100", ".corrupt-100-wal", ".corrupt-100-shm"] {
            fs::write(dir.path().join(format!("account.db{suffix}")), AUTH_KEY).unwrap();
        }
        session.sign_out().await.unwrap();
        assert!(
            api.calls
                .lock()
                .unwrap()
                .iter()
                .any(|path| path == "/api/logout")
        );
        assert!(!session.is_signed_in());
        assert_eq!(session.profile().as_core(), &CoreProfile::default());
        for file in [&path, &wal] {
            assert!(
                !fs::read(file)
                    .unwrap()
                    .windows(AUTH_KEY.len())
                    .any(|part| part == AUTH_KEY.as_bytes())
            );
        }
        assert_eq!(fs::metadata(&wal).unwrap().len(), 0);
        assert!(!dir.path().join("account.db.corrupt-100").exists());
        assert!(!dir.path().join("account.db.corrupt-100-wal").exists());
        assert!(!dir.path().join("account.db.corrupt-100-shm").exists());
        assert_eq!(
            fixture
                .state
                .store
                .get(&Key::core(PROFILE_STORAGE_KEY).unwrap())
                .unwrap(),
            None
        );
        drop(session);
        let session = CoreSession::start().await.unwrap();
        assert!(!session.is_signed_in());
    });
}

#[test]
fn failed_sign_out_clears_memory_and_can_be_retried() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("account.db");
    let api = MockApi::start();
    let fixture = TestEnv::new(Store::open(&path).unwrap().0, Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let mut session = CoreSession::start().await.unwrap();
        session
            .sign_in(EMAIL.into(), PASSWORD.into())
            .await
            .unwrap();
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TRIGGER reject_clear BEFORE DELETE ON kv
            WHEN OLD.key='core:profile' BEGIN SELECT RAISE(ABORT, 'private failure'); END;",
            )
            .unwrap();
        assert_eq!(
            session.sign_out().await.unwrap_err().kind,
            CoreErrorKind::Storage
        );
        assert!(!session.is_signed_in());
        assert_eq!(session.profile().as_core(), &CoreProfile::default());
        connection
            .execute_batch("DROP TRIGGER reject_clear")
            .unwrap();
        session.sign_out().await.unwrap();
        assert_eq!(
            PanoramaEnv::get_storage::<CoreProfile>(PROFILE_STORAGE_KEY)
                .await
                .unwrap(),
            None
        );
    });
}

#[test]
fn profile_session_addons_errors_and_changes_have_redacted_debug() {
    let api = MockApi::start();
    let fixture = TestEnv::memory(Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let mut session = CoreSession::start().await.unwrap();
        let mut changes = session.subscribe();
        let profile = session
            .sign_in(EMAIL.into(), PASSWORD.into())
            .await
            .unwrap();
        let mut seen = vec![];
        while let Ok(change) = changes.try_recv() {
            seen.push(change);
        }
        assert!(seen.contains(&CoreChange::ProfileChanged));
        assert!(seen.contains(&CoreChange::AddonsChanged));
        assert!(seen.contains(&CoreChange::LibraryChanged));
        let signed_in = format!(
            "{profile:?} {session:?} {:?} {seen:?}",
            session.installed_addons()
        );
        api.login_error.store(1, Ordering::Relaxed);
        let error = session
            .sign_in(EMAIL.into(), PASSWORD.into())
            .await
            .unwrap_err();
        assert_eq!(error.kind, CoreErrorKind::WrongCredentials);
        for output in [
            signed_in,
            format!("{error:?} {error} {:?}", changes.try_recv()),
        ] {
            for secret in [
                AUTH_KEY,
                EMAIL,
                PASSWORD,
                "mock-secret",
                "secret-path",
                "mock-token",
                "https://",
            ] {
                assert!(!output.contains(secret));
            }
        }
    });
}

#[test]
fn network_failure_is_sanitized_and_session_can_sign_in_again() {
    let api = MockApi::start();
    api.network_error.store(true, Ordering::Relaxed);
    let fixture = TestEnv::memory(Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let mut session = CoreSession::start().await.unwrap();
        assert_eq!(
            session
                .sign_in(EMAIL.into(), PASSWORD.into())
                .await
                .unwrap_err()
                .kind,
            CoreErrorKind::Network
        );
        api.network_error.store(false, Ordering::Relaxed);
        session
            .sign_in(EMAIL.into(), PASSWORD.into())
            .await
            .unwrap();
        assert!(session.is_signed_in());
    });
}

#[test]
fn rehydration_loads_all_ctx_buckets_and_merges_library_by_uid_and_mtime() {
    let fixture = TestEnv::memory(None);
    fixture.runtime.block_on(async {
        let mut ctx = model::defaults();
        ctx.profile.addons = vec![serde_json::from_value(addon("saved")).unwrap()];
        ctx.search_history
            .items
            .insert("persisted search".into(), PanoramaEnv::now());
        ctx.streaming_server_urls.items.clear();
        ctx.streaming_server_urls
            .add_url::<PanoramaEnv>("https://saved.example.test/".parse().unwrap());
        ctx.notifications.last_updated = Some(PanoramaEnv::now());
        let recent = LibraryBucket::new(None, vec![item("overlap", "new", "2025-02-01T00:00:00Z")]);
        let older = LibraryBucket::new(
            None,
            vec![
                item("overlap", "old", "2025-01-01T00:00:00Z"),
                item("older", "older", "2025-01-01T00:00:00Z"),
            ],
        );
        PanoramaEnv::set_storage(SCHEMA_VERSION_STORAGE_KEY, Some(&SCHEMA_VERSION))
            .await
            .unwrap();
        PanoramaEnv::set_storage(PROFILE_STORAGE_KEY, Some(&ctx.profile))
            .await
            .unwrap();
        PanoramaEnv::set_storage(LIBRARY_RECENT_STORAGE_KEY, Some(&recent))
            .await
            .unwrap();
        PanoramaEnv::set_storage(LIBRARY_STORAGE_KEY, Some(&older))
            .await
            .unwrap();
        PanoramaEnv::set_storage(STREAMS_STORAGE_KEY, Some(&ctx.streams))
            .await
            .unwrap();
        PanoramaEnv::set_storage(
            STREAMING_SERVER_URLS_STORAGE_KEY,
            Some(&ctx.streaming_server_urls),
        )
        .await
        .unwrap();
        PanoramaEnv::set_storage(NOTIFICATIONS_STORAGE_KEY, Some(&ctx.notifications))
            .await
            .unwrap();
        PanoramaEnv::set_storage(SEARCH_HISTORY_STORAGE_KEY, Some(&ctx.search_history))
            .await
            .unwrap();
        PanoramaEnv::set_storage(DISMISSED_EVENTS_STORAGE_KEY, Some(&ctx.dismissed_events))
            .await
            .unwrap();
        let loaded = model::rehydrate().await.unwrap();
        assert_eq!(loaded.profile, ctx.profile);
        assert_eq!(loaded.library.items.len(), 2);
        assert_eq!(loaded.library.items["overlap"].name, "new");
        assert_eq!(loaded.streams, ctx.streams);
        assert_eq!(loaded.streaming_server_urls, ctx.streaming_server_urls);
        assert_eq!(loaded.notifications, ctx.notifications);
        assert_eq!(loaded.search_history, ctx.search_history);
        assert_eq!(loaded.dismissed_events, ctx.dismissed_events);
        PanoramaEnv::set_storage(
            LIBRARY_STORAGE_KEY,
            Some(&LibraryBucket::new(
                Some(stremio_core::types::profile::UserId("other-user".into())),
                vec![item("foreign", "foreign", "2025-01-01T00:00:00Z")],
            )),
        )
        .await
        .unwrap();
        assert!(
            !model::rehydrate()
                .await
                .unwrap()
                .library
                .items
                .contains_key("foreign")
        );
    });
}

fn item(id: &str, name: &str, mtime: &str) -> LibraryItem {
    serde_json::from_value(
        json!({"_id": id, "name": name, "type": "movie", "removed": false,
        "temp": false, "_mtime": mtime, "state": LibraryItemState::default()}),
    )
    .unwrap()
}

#[test]
#[ignore = "requires real account credentials and public network access"]
fn real_sign_in_from_environment_without_printing_credentials() {
    let fixture = TestEnv::memory(None);
    fixture.runtime.block_on(async {
        let email = std::env::var("PANORAMA_STREMIO_EMAIL")
            .unwrap_or_else(|_| panic!("email variable required"));
        let password = std::env::var("PANORAMA_STREMIO_PASSWORD")
            .unwrap_or_else(|_| panic!("password variable required"));
        let mut session = CoreSession::start().await.unwrap();
        session.sign_in(email, password).await.unwrap();
        assert!(session.is_signed_in());
        session.sign_out().await.unwrap();
    });
}

mod rehydration_properties {
    use proptest::prelude::*;
    use stremio_core::types::{
        events::DismissedEventsBucket, library::LibraryBucket, notifications::NotificationsBucket,
        profile::UserId, search_history::SearchHistoryBucket, server_urls::ServerUrlsBucket,
        streams::StreamsBucket,
    };

    use super::*;

    fn marker() -> Option<UserId> {
        Some(UserId("saved".into()))
    }

    fn garbage() -> impl Strategy<Value = serde_json::Value> {
        prop_oneof![
            Just(json!("written by another version")),
            Just(json!(42)),
            Just(json!([1, 2, 3])),
            Just(json!({"uid": 7, "items": "nope"})),
            Just(json!({"items": {"a": []}})),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 16,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// Guards startup failing, or losing readable buckets, because some other bucket no
        /// longer parses (46aba9954).
        #[test]
        fn startup_survives_any_set_of_unreadable_buckets(
            broken in 0u16..256,
            junk in proptest::collection::vec(garbage(), 8),
        ) {
            let fixture = TestEnv::memory(None);
            let broken = |index: usize| broken >> index & 1 == 1;
            let loaded = fixture.runtime.block_on(async {
                let mut profile = model::defaults().profile;
                profile.addons = vec![serde_json::from_value(addon("saved")).unwrap()];
                let mut recent = LibraryBucket::new(None, vec![]);
                recent.merge_items(vec![item("recent", "Recent", "2024-01-01T00:00:00Z")]);
                let mut older = LibraryBucket::new(None, vec![]);
                older.merge_items(vec![item("older", "Older", "2023-01-01T00:00:00Z")]);
                PanoramaEnv::set_storage(SCHEMA_VERSION_STORAGE_KEY, Some(&SCHEMA_VERSION))
                    .await
                    .unwrap();
                async fn put<T: serde::Serialize>(
                    key: &str,
                    broken: bool,
                    junk: &serde_json::Value,
                    value: T,
                ) {
                    let written = if broken {
                        PanoramaEnv::set_storage(key, Some(junk)).await
                    } else {
                        PanoramaEnv::set_storage(key, Some(&value)).await
                    };
                    written.unwrap();
                }
                put(PROFILE_STORAGE_KEY, broken(0), &junk[0], &profile).await;
                put(LIBRARY_RECENT_STORAGE_KEY, broken(1), &junk[1], &recent).await;
                put(LIBRARY_STORAGE_KEY, broken(2), &junk[2], &older).await;
                put(STREAMS_STORAGE_KEY, broken(3), &junk[3], StreamsBucket::new(marker())).await;
                put(
                    STREAMING_SERVER_URLS_STORAGE_KEY,
                    broken(4),
                    &junk[4],
                    ServerUrlsBucket::new::<PanoramaEnv>(marker()),
                )
                .await;
                put(
                    NOTIFICATIONS_STORAGE_KEY,
                    broken(5),
                    &junk[5],
                    NotificationsBucket::new::<PanoramaEnv>(marker(), vec![]),
                )
                .await;
                put(
                    SEARCH_HISTORY_STORAGE_KEY,
                    broken(6),
                    &junk[6],
                    SearchHistoryBucket::new(marker()),
                )
                .await;
                put(
                    DISMISSED_EVENTS_STORAGE_KEY,
                    broken(7),
                    &junk[7],
                    DismissedEventsBucket::new(marker()),
                )
                .await;
                (model::rehydrate().await.unwrap(), profile)
            });
            let (ctx, profile) = loaded;
            let kept = |index: usize| !broken(index);
            let expected = if kept(0) { profile } else { model::defaults().profile };
            prop_assert_eq!(&ctx.profile, &expected);
            prop_assert_eq!(ctx.library.items.contains_key("recent"), kept(1));
            prop_assert_eq!(ctx.library.items.contains_key("older"), kept(2));
            let uid = |saved: bool| if saved { marker() } else { None };
            prop_assert_eq!(&ctx.streams.uid, &uid(kept(3)));
            prop_assert_eq!(&ctx.streaming_server_urls.uid, &uid(kept(4)));
            prop_assert_eq!(&ctx.notifications.uid, &uid(kept(5)));
            prop_assert_eq!(&ctx.search_history.uid, &uid(kept(6)));
            prop_assert_eq!(&ctx.dismissed_events.uid, &uid(kept(7)));
        }
    }
}

async fn sign_in(session: &mut CoreSession) -> Result<Profile, CoreError> {
    session.sign_in(EMAIL.into(), PASSWORD.into()).await
}

/// What the session answers, checked against the profile it is read from.
fn signed_in(session: &CoreSession) -> bool {
    let answer = session.is_signed_in();
    assert_eq!(answer, session.profile().is_signed_in());
    answer
}

#[test]
fn signed_in_agrees_with_the_profile_in_every_state() {
    let api = MockApi::start();
    let fixture = TestEnv::memory(Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let mut session = CoreSession::start().await.unwrap();
        assert!(!signed_in(&session), "never signed in");
        sign_in(&mut session).await.unwrap();
        assert!(signed_in(&session));

        api.stall_login.store(true, Ordering::Relaxed);
        api.calls.lock().unwrap().clear();
        // Left only once the API has the request: by then the old account is gone.
        let asked = async {
            while !api
                .calls
                .lock()
                .unwrap()
                .iter()
                .any(|path| path == "/api/login")
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::select! {
            _ = sign_in(&mut session) => panic!("a stalled sign-in finished"),
            _ = asked => {}
        }
        assert!(!signed_in(&session), "a sign-in was left part way");
        api.stall_login.store(false, Ordering::Relaxed);
        sign_in(&mut session).await.unwrap();
        assert!(signed_in(&session));

        api.stall_logout.store(true, Ordering::Relaxed);
        let waited = Duration::from_millis(50);
        let logout = tokio::time::timeout(waited, session.sign_out()).await;
        assert!(logout.is_err());
        assert!(!signed_in(&session), "a sign-out was left part way");
        api.stall_logout.store(false, Ordering::Relaxed);
        session.sign_out().await.unwrap();
        assert!(!signed_in(&session));

        // The API refuses the stored key: the account stays until the core logs it out, which
        // it does in place, with the session still running.
        sign_in(&mut session).await.unwrap();
        api.reject_addons.store(true, Ordering::Relaxed);
        drop(session);
        let session = CoreSession::start().await.unwrap();
        assert!(signed_in(&session), "a refused key is still an account");
        session.running().unwrap().dispatch(ActionCtx::Logout);
        tokio::time::timeout(Duration::from_secs(10), async {
            while session.is_signed_in() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the core's own logout must be seen");
        assert!(!signed_in(&session));
    });
}

/// The player asks on every position it reports, so the answer must not cost a copy of the
/// account's addons.
#[test]
fn asking_who_is_signed_in_does_not_copy_the_addons() {
    let api = MockApi::start();
    let genres: Vec<_> = (0..30).map(|genre| format!("Genre {genre}")).collect();
    let catalogs: Vec<_> = (0..10)
        .map(|id| {
            json!({"id": format!("catalog-{id}"), "type": "movie", "name": "Catalog",
                "extra": [{"name": "genre", "options": genres}]})
        })
        .collect();
    *api.collection.lock().unwrap() = (0..50)
        .map(|id| {
            let mut addon = addon(&format!("addon-{id}"));
            addon["manifest"]["catalogs"] = catalogs.clone().into();
            addon
        })
        .collect();
    let fixture = TestEnv::memory(Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let mut session = CoreSession::start().await.unwrap();
        session
            .sign_in(EMAIL.into(), PASSWORD.into())
            .await
            .unwrap();
        assert_eq!(session.installed_addons().len(), 50);
        // The quickest of many, so a busy machine slows neither side of the comparison.
        let quickest = |work: &dyn Fn()| {
            let timed = (0..50).map(|_| {
                let started = Instant::now();
                work();
                started.elapsed()
            });
            timed.min().unwrap()
        };
        let copy = quickest(&|| drop(std::hint::black_box(session.profile())));
        let ask = quickest(&|| assert!(session.is_signed_in()));
        assert!(ask * 10 < copy, "asking took {ask:?}, a copy {copy:?}");
    });
}
