use super::*;
use panorama_core::{
    store::{Key, Store},
    stremio::{
        CoreSession,
        env::{EnvConfig, PanoramaEnv},
    },
};

#[tokio::test]
async fn signed_out_core_progress_changes_no_library_and_emits_no_actions() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    PanoramaEnv::install(EnvConfig {
        store: store.clone(),
        api_base: None,
        runtime: tokio::runtime::Handle::current(),
    })
    .unwrap();
    let session = CoreSession::start().await.unwrap();
    assert!(!session.is_signed_in());
    let mut changes = session.subscribe();
    let keys = [
        Key::core("library").unwrap(),
        Key::core("library_recent").unwrap(),
    ];
    let before = keys.each_ref().map(|key| store.get(key).unwrap());
    let session = Arc::new(tokio::sync::Mutex::new(session));
    let progress = core_progress(store.clone(), Some(session.clone()), None).await;
    let args = crate::args::Args::parse(["--fixtures".into()]).unwrap();
    let selection = crate::playback::debug::selection("tmdb:100", &args).unwrap();
    let id = selection.film.id.clone();
    let sample = PlaybackSample {
        time_secs: 500.0,
        duration_secs: 600.0,
        paused: false,
    };
    for event in [
        Progress::Begin(Box::new(selection), 90.0),
        Progress::Sample(id.clone(), sample),
        Progress::Seek(id.clone(), sample),
        Progress::Finish(id.clone()),
        Progress::Stop(id.clone()),
    ] {
        progress.send(event).await;
    }
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), changes.recv())
            .await
            .is_err()
    );
    // A sample never waits for a session busy with account work; the next event sends it.
    let busy = session.lock().await;
    tokio::time::timeout(
        std::time::Duration::from_millis(50),
        progress.send(Progress::Sample(id.clone(), sample)),
    )
    .await
    .expect("a sample returns at once while the session is held");
    assert_eq!(*progress.held(), Some((id.clone(), sample)));
    drop(busy);
    progress.send(Progress::Stop(id.clone())).await;
    assert_eq!(*progress.held(), None);
    let session = session.lock().await;
    assert!(!session.in_library(&id));
    assert!(session.resume(&id).is_none());
    assert_eq!(keys.each_ref().map(|key| store.get(key).unwrap()), before);
    assert!(matches!(
        changes.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
}

/// A link a host lent carries their account: it plays, and nothing of it stays on this computer.
#[tokio::test]
async fn a_partys_copy_is_never_kept_as_the_last_source() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let progress = core_progress(store.clone(), None, Some(store.clone())).await;
    let args = crate::args::Args::parse(["--fixtures".into()]).unwrap();
    let mine = crate::playback::debug::selection("tmdb:100", &args).unwrap();
    let of_party = |addon: &str| {
        let mut selection = mine.clone();
        let at = selection.source.group;
        Arc::make_mut(&mut selection.groups)[at].addon =
            serde_json::from_value(addon.into()).unwrap();
        selection
    };
    let from_parties = [
        "com.stremio.torrentio.addon#party-link",
        "party.host#copy",
        "party.torbox#own",
        "panorama.party#file",
    ]
    .map(of_party);
    let kept = || progress.services.last_source(&mine.video_id);
    let play = |selection: &PlaybackSelection| {
        progress.send(Progress::Begin(Box::new(selection.clone()), 0.0))
    };
    for selection in &from_parties {
        play(selection).await;
        assert_eq!(kept(), None);
    }
    // A source of one's own is kept, and a party later leaves it as it was.
    play(&mine).await;
    let own = kept().expect("the source just played");
    assert!(own.pinned(crate::services::now_ms()).is_some());
    for selection in &from_parties {
        play(selection).await;
        assert_eq!(kept().as_ref(), Some(&own));
    }
    // One an earlier version kept is not opened again.
    let mut row = serde_json::to_value(&own).unwrap();
    row["addon"] = "com.stremio.torrentio.addon#party-link".into();
    let lent: crate::playback::selection::LastSource = serde_json::from_value(row).unwrap();
    assert!(lent.pinned(crate::services::now_ms()).is_none());
    // And reading it takes it off the disk, while one's own stays.
    let key = Key::last_source(&mine.video_id).unwrap();
    assert_eq!(kept().as_ref(), Some(&own));
    assert!(store.get(&key).unwrap().is_some());
    progress.services.remember_source(&mine.video_id, &lent);
    assert!(store.get(&key).unwrap().is_some());
    assert_eq!(kept(), None);
    assert_eq!(store.get(&key).unwrap(), None);
}

#[tokio::test]
async fn settings_are_read_from_memory_and_written_to_the_store() {
    use crate::settings_prefs::Settings;
    let store = Arc::new(Store::open_in_memory().unwrap());
    let services = core_progress(store.clone(), None, Some(store.clone()))
        .await
        .services;
    let before = services.settings();
    let mut changed = before.clone();
    changed.hardware = !before.hardware;
    services.save_settings(&changed).unwrap();
    assert!(services.settings() == changed);
    assert!(Settings::load(&store) == changed);
    // What the store holds is not looked at again.
    let key = panorama_core::store::Key::pref("streamingSettings").unwrap();
    assert!(store.get(&key).unwrap().is_some());
    store.remove(&key).unwrap();
    assert!(services.settings() == changed);
}

async fn core_progress(
    store: Arc<Store>,
    session: Option<Arc<tokio::sync::Mutex<CoreSession>>>,
    kept: Option<Arc<Store>>,
) -> CoreProgress {
    CoreProgress::new(Arc::new(Services {
        data_dir: Default::default(),
        discord: None,
        runtime: tokio::runtime::Handle::current(),
        network: Default::default(),
        session,
        addons: Some(
            panorama_core::addons::AddonClient::new(
                store.clone(),
                panorama_core::addons::CoreAddonTransport,
            )
            .await
            .unwrap(),
        ),
        images: None,
        store: kept,
        storage_reset: false,
        device: Default::default(),
        performance: Default::default(),
        reports: Default::default(),
        error_reporting: Default::default(),
        prefs_writer: None,
        settings_lock: Default::default(),
        saved_settings: Default::default(),
        habits_lock: Default::default(),
        habit_writes: Default::default(),
        mark_writes: Default::default(),
        shared: Default::default(),
        lender: Default::default(),
        fixture_file: None,
        credits: None,
        mubi: None,
        tmdb: None,
        mdblist: None,
        skips: None,
        trailers: None,
        clips: tokio::sync::OnceCell::new(),
    }))
}

/// A guest's play counts for them too, without the core keeping the link the host lent.
#[test]
fn a_partys_copy_is_recorded_under_the_catalog_and_never_with_its_link() {
    let args = crate::args::Args::parse(["--fixtures".into()]).unwrap();
    let selection = crate::playback::debug::selection("tmdb:100", &args).unwrap();
    let mut lent = selection.selected().unwrap().clone();
    let url = "https://lent.invalid/account-token/file.mkv";
    lent.stream = serde_json::from_value(serde_json::json!({ "url": url })).unwrap();
    let catalog = url::Url::parse("https://catalog.invalid/manifest.json").unwrap();
    let addon = url::Url::parse("https://addon.invalid/manifest.json").unwrap();
    for copy in [
        "com.example.addon#party-link",
        "party.host#copy",
        "party.torbox#own",
    ] {
        // Even one whose addon this person has as well.
        for installed in [None, Some(addon.clone())] {
            let (base, kept) = recorded(copy, installed, &catalog, &lent).unwrap();
            assert_eq!(base, catalog);
            assert!(kept.name.is_none() && kept.title.is_none() && kept.description.is_none());
            let kept = serde_json::to_string(&kept.stream).unwrap();
            assert!(!kept.contains("lent.invalid") && !kept.contains("account-token"));
        }
    }
    let own = recorded("com.example.addon", Some(addon.clone()), &catalog, &lent).unwrap();
    assert_eq!((own.0, own.1 == lent), (addon, true));
    assert!(recorded("com.example.addon", None, &catalog, &lent).is_none());
}

#[tokio::test]
async fn a_show_keeps_its_release_and_every_episodes_place() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let progress = core_progress(store.clone(), None, Some(store.clone())).await;
    let args = crate::args::Args::parse(["--fixtures".into()]).unwrap();
    let show = crate::fixtures::details("tmdb:200").unwrap();
    let playing = |episode: usize, group: &str, addon: Option<&str>| {
        let mut selection = crate::playback::debug::selection("tmdb:100", &args).unwrap();
        selection.film = show.clone();
        selection.video_id = show.episodes[episode].id.clone();
        let at = selection.source;
        let from = &mut Arc::make_mut(&mut selection.groups)[at.group];
        if let Some(addon) = addon {
            from.addon = serde_json::from_value(addon.into()).unwrap();
        }
        let panorama_core::addons::StreamState::Ready(streams) = &mut from.state else {
            panic!("the fixture source is ready");
        };
        streams[at.stream].stream.behavior_hints.binge_group = Some(group.into());
        Progress::Begin(Box::new(selection), 0.0)
    };
    let left_at = |time_secs| {
        let sample = PlaybackSample {
            time_secs,
            duration_secs: 2400.0,
            paused: false,
        };
        Progress::Sample(show.id.clone(), sample)
    };
    let stop = || Progress::Stop(show.id.clone());
    let place = |episode: usize| {
        let kept = progress.services.episode_resumes(&show.id);
        let point = kept.get(&show.episodes[episode].id)?;
        Some(point.offset_secs)
    };
    for event in [playing(2, "web-1080p", None), left_at(900.0), stop()] {
        progress.send(event).await;
    }
    // Opening another for a moment.
    for event in [playing(4, "web-1080p", None), left_at(8.0), stop()] {
        progress.send(event).await;
    }
    assert_eq!((place(2), place(4)), (Some(900.0), None));
    let release = || progress.services.series_habits(&show.id).binge_group;
    assert_eq!(release().as_deref(), Some("web-1080p"));
    // A party's copy says nothing about the release this person watches.
    for event in [
        playing(2, "the-hosts", Some("party.host#copy")),
        left_at(2000.0),
        Progress::Finish(show.id.clone()),
        stop(),
    ] {
        progress.send(event).await;
    }
    assert_eq!(release().as_deref(), Some("web-1080p"));
    assert_eq!(place(2), None, "finished");
    // Replay after the end leaves a new place; leaving at the end saves none.
    let finish = || Progress::Finish(show.id.clone());
    for event in [
        playing(3, "web-1080p", None),
        left_at(2390.0),
        finish(),
        stop(),
    ] {
        progress.send(event).await;
    }
    assert_eq!(place(3), None);
    for event in [
        playing(3, "web-1080p", None),
        finish(),
        left_at(600.0),
        stop(),
    ] {
        progress.send(event).await;
    }
    assert_eq!(place(3), Some(600.0));
}

#[tokio::test]
async fn using_a_shows_habits_keeps_them_from_ageing_out() {
    let now = Arc::new(std::sync::atomic::AtomicI64::new(1_000));
    let clock = now.clone();
    let store =
        Store::open_in_memory_with_clock(move || clock.load(std::sync::atomic::Ordering::Relaxed))
            .unwrap();
    let store = Arc::new(store);
    let progress = core_progress(store.clone(), None, Some(store.clone())).await;
    let keep = || {
        (progress.services)
            .update_series_habits("tt1", |habits| habits.binge_group = Some("web".into()))
    };
    let key = Key::series_habits("tt1").unwrap();
    let written = || store.get_entry(&key).unwrap().unwrap().updated_at;
    keep();
    assert_eq!(written(), 1_000);
    now.store(90_000_000, std::sync::atomic::Ordering::Relaxed);
    keep();
    assert_eq!(written(), 90_000_000);
}

/// The playback thread keeps the release while the player keeps the audio.
#[tokio::test]
async fn habits_written_at_once_keep_each_others_changes() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let progress = core_progress(store.clone(), None, Some(store)).await;
    let services = &progress.services;
    let audio = crate::playback::habits::AudioHabit::of(&crate::playback::model::Track {
        id: 1,
        label: "Japanese".into(),
        description: None,
        lang: Some("jpn".into()),
        codec: None,
        selected: true,
        external: false,
        source: None,
    });
    for show in 0..100 {
        let show = format!("tt{show}");
        std::thread::scope(|scope| {
            scope.spawn(|| {
                services.update_series_habits(&show, |habits| {
                    std::thread::yield_now();
                    habits.binge_group = Some("web".into());
                });
            });
            scope.spawn(|| {
                services.update_series_habits(&show, |habits| habits.audio = audio.clone());
            });
        });
        let kept = services.series_habits(&show);
        assert_eq!(
            (kept.binge_group.as_deref(), kept.audio),
            (Some("web"), audio.clone())
        );
    }
}

#[tokio::test]
async fn a_refused_watched_mark_keeps_the_episodes_place() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let progress = core_progress(store.clone(), None, Some(store)).await;
    let services = &progress.services;
    services.update_episode_resumes("tt1", |kept| kept.leave("tt1:1:1", 900.0, 2400.0));
    let ids = ["tt1:1:1".to_owned()];
    let kept = || services.episode_resumes("tt1").get("tt1:1:1").is_some();
    services.forget_marked("tt1", &ids, false);
    assert!(kept());
    services.forget_marked("tt1", &ids, true);
    assert!(!kept());
}
