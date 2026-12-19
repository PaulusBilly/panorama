use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use serde_json::{Value, json};
use stremio_core::{constants::PROFILE_STORAGE_KEY, runtime::Env, types::profile::Profile};

use super::{
    TestEnv,
    mock::{EMAIL, MockApi, PASSWORD, addon},
    tls::TlsMock,
};
use crate::{
    addons::{
        AddonKey,
        manage::{AddonUrl, InstallError, PreviewToken},
    },
    stremio::{CoreSession, Descriptor, env::PanoramaEnv},
};

pub(super) fn body(id: &str) -> Value {
    json!({"id":id, "version":"1.2.3", "name":"SECRET name", "description":"SECRET description",
        "types":["movie"], "resources":["catalog", "meta"],
        "catalogs":[{"id":"movies", "type":"movie", "name":"Movies"}],
        "behaviorHints":{"configurable":true}})
}

pub(super) fn server(fixture: &mut TestEnv) -> (TlsMock, AddonUrl) {
    let server = fixture.runtime.block_on(TlsMock::start());
    let mut base = server.base.clone();
    base.set_host(Some("addon.test")).unwrap();
    let client = crate::stremio::fetch::client_builder(fixture.state.api_base.as_ref())
        .unwrap()
        .add_root_certificate(server.certificate.clone())
        .no_proxy()
        .resolve("addon.test", server.base.socket_addrs(|| None).unwrap()[0])
        .build()
        .unwrap();
    PanoramaEnv::swap_client_for_test(client, &fixture.guard);
    fixture.state = PanoramaEnv::state().unwrap();
    *server.body.lock().unwrap() = serde_json::to_vec(&body("new-addon")).unwrap();
    let url = AddonUrl::parse(
        base.join("secret-path/manifest.json?token=SECRET")
            .unwrap()
            .as_str(),
    )
    .unwrap();
    (server, url)
}

#[test]
fn preview_install_binds_manifest_and_pushes_without_refetch() {
    let api = MockApi::start();
    let mut fixture = TestEnv::memory(Some(api.base.clone()));
    let (server, url) = server(&mut fixture);
    fixture.runtime.block_on(async {
        let mut session = CoreSession::start().await.unwrap();
        session
            .sign_in(EMAIL.into(), PASSWORD.into())
            .await
            .unwrap();
        let preview = session.preview(url).await.unwrap();
        assert!(!preview.already_installed);
        assert!(preview.replaces.is_none());
        assert_eq!(preview.resources, ["catalog", "meta"]);
        assert_eq!(preview.types, ["movie"]);
        assert_eq!(preview.catalog_names, ["Movies"]);
        for secret in ["secret-path", "SECRET", "token=", "https://"] {
            assert!(!format!("{preview:?}").contains(secret));
        }
        *server.body.lock().unwrap() = serde_json::to_vec(&body("server-swapped")).unwrap();
        let installed = session.install(preview.token).await.unwrap();
        assert_eq!(installed.last().unwrap().as_core().manifest.id, "new-addon");
        assert_eq!(server.requests.lock().unwrap().len(), 1);
        assert!(
            !server.requests.lock().unwrap()[0]
                .to_lowercase()
                .contains("referer:")
        );
        assert_eq!(
            api.pushed.lock().unwrap().last().unwrap()[2]["manifest"]["id"],
            "new-addon"
        );
        let key = session.addon_key(installed.last().unwrap()).await.unwrap();
        let configure = session.configure_url(&key).await.unwrap();
        assert_eq!(configure.path(), "/secret-path/configure");
        assert!(configure.query().is_none());
        assert_eq!(configure.scheme(), "https");
    });
}

#[test]
fn detached_preview_fetch_runs_without_the_session_and_installs() {
    let api = MockApi::start();
    let mut fixture = TestEnv::memory(Some(api.base.clone()));
    let (_server, url) = server(&mut fixture);
    fixture.runtime.block_on(async {
        let mut session = CoreSession::start().await.unwrap();
        session
            .sign_in(EMAIL.into(), PASSWORD.into())
            .await
            .unwrap();
        let fetch = session.begin_preview(url).await.unwrap();
        // The session is free while the download runs.
        let fetched = fetch.run().await.unwrap();
        assert!(!format!("{fetched:?}").contains("SECRET"));
        let preview = session.finish_preview(fetched).await.unwrap();
        let installed = session.install(preview.token).await.unwrap();
        assert_eq!(installed.last().unwrap().as_core().manifest.id, "new-addon");
    });
}

#[test]
fn preview_limits_declared_streamed_json_shape_and_redirects() {
    let api = MockApi::start();
    let mut fixture = TestEnv::memory(Some(api.base.clone()));
    let (server, url) = server(&mut fixture);
    fixture.runtime.block_on(async {
        let mut session = CoreSession::start().await.unwrap();
        session
            .sign_in(EMAIL.into(), PASSWORD.into())
            .await
            .unwrap();
        let mut boundary = serde_json::to_vec(&body("boundary")).unwrap();
        boundary.resize(256 * 1024, b' ');
        *server.body.lock().unwrap() = boundary;
        assert!(session.preview(url.clone()).await.is_ok());
        for chunked in [false, true] {
            server.chunked.store(chunked, Ordering::Relaxed);
            *server.body.lock().unwrap() = vec![b' '; 256 * 1024 + 1];
            assert_eq!(
                session.preview(url.clone()).await.unwrap_err(),
                InstallError::TooLarge
            );
        }
        server.chunked.store(false, Ordering::Relaxed);
        for value in [
            json!({}),
            json!({"id":"missing"}),
            json!({"id":"bad","version":"bogus"}),
        ] {
            *server.body.lock().unwrap() = serde_json::to_vec(&value).unwrap();
            assert_eq!(
                session.preview(url.clone()).await.unwrap_err(),
                InstallError::InvalidManifest
            );
        }
        *server.body.lock().unwrap() = b"{invalid SECRET".to_vec();
        assert_eq!(
            session.preview(url.clone()).await.unwrap_err(),
            InstallError::InvalidManifest
        );
        let mut value = body("new-addon");
        value["catalogs"] = json!(
            (0..201)
                .map(|i| json!({"id":i.to_string(),"type":"movie"}))
                .collect::<Vec<_>>()
        );
        *server.body.lock().unwrap() = serde_json::to_vec(&value).unwrap();
        assert_eq!(
            session.preview(url.clone()).await.unwrap_err(),
            InstallError::InvalidManifest
        );
        value = body("new-addon");
        value["logo"] = json!("http://addon.test/SECRET");
        *server.body.lock().unwrap() = serde_json::to_vec(&value).unwrap();
        assert!(session.preview(url.clone()).await.unwrap().logo.is_none());
        *server.redirect.lock().unwrap() = Some("http://127.0.0.1/SECRET".parse().unwrap());
        assert_eq!(
            session.preview(url.clone()).await.unwrap_err(),
            InstallError::Network
        );
        *server.redirect.lock().unwrap() = Some(server.base.join("SECRET").unwrap());
        assert_eq!(
            session.preview(url).await.unwrap_err(),
            InstallError::Network
        );
    });
}

#[test]
fn signed_out_management_is_read_only_and_tokens_cannot_be_forged() {
    let fixture = TestEnv::memory(None);
    fixture.runtime.block_on(async {
        let mut session = CoreSession::start().await.unwrap();
        assert_eq!(
            session
                .preview(AddonUrl::parse("https://addon.test/manifest.json").unwrap())
                .await
                .unwrap_err(),
            InstallError::SignedOut
        );
        assert_eq!(
            session.install(PreviewToken([0; 32])).await.unwrap_err(),
            InstallError::SignedOut
        );
        assert_eq!(
            session.reorder(&[], vec![]).await.unwrap_err(),
            InstallError::SignedOut
        );
        let key = session
            .addon_key(&session.installed_addons()[0])
            .await
            .unwrap();
        assert_eq!(
            session.remove(key.clone()).await.unwrap_err(),
            InstallError::SignedOut
        );
        assert_eq!(
            session.set_meta_source(Some(key)).await.unwrap_err(),
            InstallError::SignedOut
        );
        assert_eq!(
            session.set_home_catalog(None).await.unwrap_err(),
            InstallError::SignedOut
        );
    });
}

#[test]
fn confirmation_expires_is_single_use_and_rejects_forgery() {
    let api = MockApi::start();
    let guard = crate::stremio::env::TEST_MUTEX
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    PanoramaEnv::swap_for_test(
        crate::stremio::env::EnvConfig {
            store: std::sync::Arc::new(crate::store::Store::open_in_memory().unwrap()),
            api_base: Some(api.base.clone()),
            runtime: runtime.handle().clone(),
        },
        &guard,
    );
    let mut fixture = TestEnv {
        runtime,
        state: PanoramaEnv::state().unwrap(),
        guard,
    };
    let (_server, url) = server(&mut fixture);
    fixture.runtime.block_on(async {
        let mut session = CoreSession::start().await.unwrap();
        session
            .sign_in(EMAIL.into(), PASSWORD.into())
            .await
            .unwrap();
        assert_eq!(
            session.install(PreviewToken([0; 32])).await.unwrap_err(),
            InstallError::InvalidToken
        );
        let preview = session.preview(url.clone()).await.unwrap();
        let replay = PreviewToken(preview.token.0);
        session.install(preview.token).await.unwrap();
        assert_eq!(
            session.install(replay).await.unwrap_err(),
            InstallError::InvalidToken
        );
        let expired = session.preview(url.clone()).await.unwrap();
        tokio::time::pause();
        tokio::time::advance(std::time::Duration::from_secs(600)).await;
        tokio::time::resume();
        assert_eq!(
            session.install(expired.token).await.unwrap_err(),
            InstallError::InvalidToken
        );
        let foreign = session.preview(url.clone()).await.unwrap();
        drop(session);
        let mut session = CoreSession::start().await.unwrap();
        assert_eq!(
            session.install(foreign.token).await.unwrap_err(),
            InstallError::InvalidToken
        );
        let tampered = session.preview(url).await.unwrap();
        let saved = session
            .management
            .tokens
            .get_mut(&tampered.token.0)
            .unwrap();
        let mut core = saved.descriptor.as_core().clone();
        core.manifest.name = "tampered".into();
        saved.descriptor = crate::stremio::Descriptor::from_core(core);
        assert_eq!(
            session.install(tampered.token).await.unwrap_err(),
            InstallError::InvalidToken
        );
    });
}

#[test]
fn same_id_replaces_in_position_and_protected_official_impersonation_is_rejected() {
    let api = MockApi::start();
    let mut fixture = TestEnv::memory(Some(api.base.clone()));
    let (server, url) = server(&mut fixture);
    fixture.runtime.block_on(async {
        let mut session = CoreSession::start().await.unwrap();
        session
            .sign_in(EMAIL.into(), PASSWORD.into())
            .await
            .unwrap();
        let old = session.installed_addons()[0].clone();
        let old_key = session.addon_key(&old).await.unwrap();
        *server.body.lock().unwrap() = serde_json::to_vec(&body("second")).unwrap();
        let preview = session.preview(url.clone()).await.unwrap();
        assert_eq!(preview.replaces, Some(old_key));
        let installed = session.install(preview.token).await.unwrap();
        assert_eq!(installed.len(), 2);
        assert_eq!(installed[0].as_core().manifest.id, "second");
        assert_eq!(installed[0].as_core().transport_url.as_str(), url.as_str());
        assert_eq!(
            api.pushed.lock().unwrap().last().unwrap()[0]["manifest"]["id"],
            "second"
        );
    });
    fixture.idle();
    for official in [false, true] {
        fixture.runtime.block_on(async {
            let mut profile = PanoramaEnv::get_storage::<stremio_core::types::profile::Profile>(
                PROFILE_STORAGE_KEY,
            )
            .await
            .unwrap()
            .unwrap();
            profile.addons[0].flags.protected = !official;
            profile.addons[0].flags.official = official;
            profile.addons[0].transport_url = "https://trusted.test/manifest.json".parse().unwrap();
            api.seed_account(&profile).await;
            let mut session = CoreSession::start().await.unwrap();
            assert_eq!(
                session.preview(url.clone()).await.unwrap_err(),
                InstallError::ImpersonatesProtected
            );
            if !official {
                let key = session
                    .addon_key(&session.installed_addons()[0])
                    .await
                    .unwrap();
                assert_eq!(
                    session.remove(key).await.unwrap_err(),
                    InstallError::Protected
                );
            }
        });
        fixture.idle();
    }
}

#[test]
fn push_failure_is_sanitized_and_core_keeps_local_install() {
    let api = MockApi::start();
    let mut fixture = TestEnv::memory(Some(api.base.clone()));
    let (_server, url) = server(&mut fixture);
    fixture.runtime.block_on(async {
        let mut session = CoreSession::start().await.unwrap();
        session
            .sign_in(EMAIL.into(), PASSWORD.into())
            .await
            .unwrap();
        let preview = session.preview(url.clone()).await.unwrap();
        api.reject_push.store(true, Ordering::Relaxed);
        let error = session.install(preview.token).await.unwrap_err();
        assert_eq!(error, InstallError::ApiPush);
        assert_eq!(session.installed_addons().len(), 3);
        let saved =
            PanoramaEnv::get_storage::<stremio_core::types::profile::Profile>(PROFILE_STORAGE_KEY)
                .await
                .unwrap()
                .unwrap();
        assert_eq!(saved.addons.len(), 3);
        assert!(!format!("{error:?} {error}").contains("SECRET"));
        api.reject_push.store(false, Ordering::Relaxed);
        let retry = session.preview(url).await.unwrap();
        // The retry starts from the account's list, which the failed push never reached.
        assert!(!retry.already_installed);
        session.install(retry.token).await.unwrap();
        assert_eq!(api.pushed.lock().unwrap().len(), 2);
    });
}

#[test]
fn reorder_checks_permutation_and_persists_across_session_restart() {
    let api = MockApi::start();
    let fixture = TestEnv::memory(Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let mut session = CoreSession::start().await.unwrap();
        session
            .sign_in(EMAIL.into(), PASSWORD.into())
            .await
            .unwrap();
        let addons = session.installed_addons();
        let first = session.addon_key(&addons[0]).await.unwrap();
        let second = session.addon_key(&addons[1]).await.unwrap();
        let shown = [first.clone(), second.clone()];
        for order in [
            vec![],
            vec![first.clone()],
            vec![first.clone(), first.clone()],
        ] {
            assert_eq!(
                session.reorder(&shown, order).await.unwrap_err(),
                InstallError::InvalidOrder
            );
        }
        session.reorder(&shown, vec![second, first]).await.unwrap();
        assert_eq!(
            api.pushed.lock().unwrap().last().unwrap()[0]["manifest"]["id"],
            "first"
        );
        drop(session);
        let session = CoreSession::start().await.unwrap();
        assert_eq!(session.installed_addons()[0].as_core().manifest.id, "first");
        assert_eq!(
            session.installed_addons()[1].as_core().manifest.id,
            "second"
        );
    });
}

#[test]
fn configuration_required_is_not_installed_and_same_url_upgrade_preserves_flags() {
    let api = MockApi::start();
    let mut fixture = TestEnv::memory(Some(api.base.clone()));
    let (server, url) = server(&mut fixture);
    fixture.runtime.block_on(async {
        let mut session = CoreSession::start().await.unwrap();
        session
            .sign_in(EMAIL.into(), PASSWORD.into())
            .await
            .unwrap();
        let mut manifest = body("new-addon");
        manifest["behaviorHints"]["configurationRequired"] = json!(true);
        *server.body.lock().unwrap() = serde_json::to_vec(&manifest).unwrap();
        let preview = session.preview(url.clone()).await.unwrap();
        assert!(preview.configuration_required);
        assert_eq!(
            session.install(preview.token).await.unwrap_err(),
            InstallError::ConfigurationRequired
        );
        assert!(api.pushed.lock().unwrap().is_empty());
        manifest["behaviorHints"]["configurationRequired"] = json!(false);
        *server.body.lock().unwrap() = serde_json::to_vec(&manifest).unwrap();
        let preview = session.preview(url.clone()).await.unwrap();
        session.install(preview.token).await.unwrap();
        let mut profile = session.profile().as_core().clone();
        profile.addons[2].flags.official = true;
        drop(session);
        drop(fixture.state.session_gate.lock().await);
        api.seed_account(&profile).await;
        let mut session = CoreSession::start().await.unwrap();
        manifest["version"] = json!("2.0.0");
        *server.body.lock().unwrap() = serde_json::to_vec(&manifest).unwrap();
        let preview = session.preview(url.clone()).await.unwrap();
        assert!(preview.already_installed);
        session.install(preview.token).await.unwrap();
        let addons = session.installed_addons();
        assert_eq!(addons.len(), 3);
        assert_eq!(addons[2].as_core().manifest.version.to_string(), "2.0.0");
        assert!(addons[2].as_core().flags.official);
        let mut profile = session.profile().as_core().clone();
        profile.addons[2].flags.protected = true;
        drop(session);
        drop(fixture.state.session_gate.lock().await);
        api.seed_account(&profile).await;
        let mut session = CoreSession::start().await.unwrap();
        manifest["version"] = json!("3.0.0");
        *server.body.lock().unwrap() = serde_json::to_vec(&manifest).unwrap();
        let preview = session.preview(url).await.unwrap();
        assert_eq!(
            session.install(preview.token).await.unwrap_err(),
            InstallError::Protected
        );
    });
}

/// Signs in, then restarts with the start-up pull held back by the mock.
async fn restart_with_stalled_pull(fixture: &TestEnv, api: &MockApi) -> CoreSession {
    let mut session = CoreSession::start().await.unwrap();
    session
        .sign_in(EMAIL.into(), PASSWORD.into())
        .await
        .unwrap();
    drop(session);
    drop(fixture.state.session_gate.lock().await);
    api.stall_pull.store(true, Ordering::Relaxed);
    CoreSession::start().await.unwrap()
}

/// Runs `change` while the pull is held back, checks nothing reaches the account, then lets the
/// pull land and returns the change's result.
async fn change_during_pull<T>(api: &MockApi, change: impl Future<Output = T>) -> T {
    let mut change = std::pin::pin!(change);
    let early = tokio::time::timeout(Duration::from_millis(200), &mut change).await;
    assert!(early.is_err(), "the change did not wait for the pull");
    assert!(api.pushed.lock().unwrap().is_empty());
    api.stall_pull.store(false, Ordering::Relaxed);
    change.await
}

async fn keys(session: &mut CoreSession) -> Vec<AddonKey> {
    let mut keys = vec![];
    for addon in session.installed_addons() {
        keys.push(session.addon_key(&addon).await.unwrap());
    }
    keys
}

fn ids(addons: &[Descriptor]) -> Vec<&str> {
    addons
        .iter()
        .map(|addon| addon.as_core().manifest.id.as_str())
        .collect()
}

#[test]
fn a_change_before_the_start_up_pull_lands_keeps_what_another_device_added() {
    let api = MockApi::start();
    let fixture = TestEnv::memory(Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let mut session = restart_with_stalled_pull(&fixture, &api).await;
        api.collection.lock().unwrap().push(addon("elsewhere"));
        let second = session.installed_addons().remove(0);
        let second = session.addon_key(&second).await.unwrap();

        let removed = change_during_pull(&api, session.remove(second))
            .await
            .unwrap();

        assert_eq!(ids(&removed), ["first", "elsewhere"]);
        let account = api.collection.lock().unwrap().clone();
        let account = account
            .iter()
            .map(|addon| addon["manifest"]["id"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(account, ["first", "elsewhere"]);
    });
}

/// A reorder, because the core itself refuses to remove from a locked collection but not to push.
#[test]
fn a_change_is_refused_while_the_account_cannot_be_read() {
    let api = MockApi::start();
    let fixture = TestEnv::memory(Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let mut session = restart_with_stalled_pull(&fixture, &api).await;
        api.reject_addons.store(true, Ordering::Relaxed);
        let shown = keys(&mut session).await;
        let order = shown.iter().rev().cloned().collect::<Vec<_>>();

        let reordered = change_during_pull(&api, session.reorder(&shown, order.clone())).await;

        assert_eq!(reordered.unwrap_err(), InstallError::AccountUnavailable);
        assert!(api.pushed.lock().unwrap().is_empty());
        assert_eq!(ids(&session.installed_addons()), ["second", "first"]);

        // Once the account answers again, the same change goes through without a restart.
        api.reject_addons.store(false, Ordering::Relaxed);
        let reordered = session.reorder(&shown, order).await.unwrap();
        assert_eq!(ids(&reordered), ["first", "second"]);
    });
}

#[test]
fn the_start_up_pull_is_never_stored_over_a_later_change() {
    let api = MockApi::start();
    let fixture = TestEnv::memory(Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let mut session = restart_with_stalled_pull(&fixture, &api).await;
        api.collection.lock().unwrap().push(addon("elsewhere"));
        let second = session.installed_addons().remove(0);
        let second = session.addon_key(&second).await.unwrap();

        // Holds the pull just before it queues its copy of the profile for storage.
        let armed = AtomicBool::new(true);
        let (entered, held) = tokio::sync::oneshot::channel();
        let entered = Mutex::new(Some(entered));
        let (release, resume) = std::sync::mpsc::channel();
        let resume = Mutex::new(resume);
        *fixture.state.before_sequential.lock().unwrap() = Some(Arc::new(move || {
            if armed.swap(false, Ordering::SeqCst) {
                entered.lock().unwrap().take().unwrap().send(()).unwrap();
                resume.lock().unwrap().recv().unwrap();
            }
        }));
        api.stall_pull.store(false, Ordering::Relaxed);
        held.await.unwrap();

        {
            let mut remove = std::pin::pin!(session.remove(second));
            let early = tokio::time::timeout(Duration::from_millis(300), &mut remove).await;
            release.send(()).unwrap();
            match early {
                Ok(removed) => removed.unwrap(),
                Err(_) => remove.await.unwrap(),
            };
        }
        *fixture.state.before_sequential.lock().unwrap() = None;
        drop(session);
        drop(fixture.state.session_gate.lock().await);

        let stored = PanoramaEnv::get_storage::<Profile>(PROFILE_STORAGE_KEY)
            .await
            .unwrap()
            .unwrap();
        let stored = stored
            .addons
            .iter()
            .map(|addon| addon.manifest.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(stored, ["first", "elsewhere"]);
    });
}

#[test]
fn a_change_keeps_what_another_device_did_during_the_session() {
    let api = MockApi::start();
    let fixture = TestEnv::memory(Some(api.base.clone()));
    fixture.runtime.block_on(async {
        let mut session = CoreSession::start().await.unwrap();
        session
            .sign_in(EMAIL.into(), PASSWORD.into())
            .await
            .unwrap();
        let shown = keys(&mut session).await;

        // Another device swaps the two addons: the order asked for here is no longer a move
        // of the account's, even though it holds the same addons.
        *api.collection.lock().unwrap() = vec![addon("first"), addon("second")];
        assert_eq!(
            session.reorder(&shown, shown.clone()).await.unwrap_err(),
            InstallError::InvalidOrder
        );
        assert!(api.pushed.lock().unwrap().is_empty());
        let refreshed = keys(&mut session).await;
        session.reorder(&refreshed, shown.clone()).await.unwrap();
        assert_eq!(api.pushed.lock().unwrap().len(), 1);

        // Another device swaps the two addons and installs a third.
        *api.collection.lock().unwrap() = vec![addon("first"), addon("second"), addon("elsewhere")];
        let order = shown.iter().rev().cloned().collect();
        assert_eq!(
            session.reorder(&shown, order).await.unwrap_err(),
            InstallError::InvalidOrder
        );
        assert_eq!(api.pushed.lock().unwrap().len(), 1);
        assert_eq!(
            ids(&session.installed_addons()),
            ["first", "second", "elsewhere"]
        );

        // It swaps them back; removing one here keeps the rest as the account has them.
        *api.collection.lock().unwrap() = vec![addon("elsewhere"), addon("second"), addon("first")];
        let removed = session.remove(shown[0].clone()).await.unwrap();
        assert_eq!(ids(&removed), ["elsewhere", "first"]);
        assert_eq!(api.collection.lock().unwrap().len(), 2);
    });
}
