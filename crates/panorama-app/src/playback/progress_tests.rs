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
        shared: Default::default(),
        fixture_file: None,
        credits: None,
        mubi: None,
        tmdb: None,
        mdblist: None,
        trailers: None,
        clips: tokio::sync::OnceCell::new(),
    }))
}
