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
    let progress = core_progress(store.clone(), session.clone()).await;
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

async fn core_progress(
    store: Arc<Store>,
    session: Arc<tokio::sync::Mutex<CoreSession>>,
) -> CoreProgress {
    CoreProgress::new(Arc::new(Services {
        data_dir: Default::default(),
        discord: None,
        runtime: tokio::runtime::Handle::current(),
        network: Default::default(),
        session: Some(session),
        addons: Some(
            panorama_core::addons::AddonClient::new(
                store.clone(),
                panorama_core::addons::CoreAddonTransport,
            )
            .await
            .unwrap(),
        ),
        images: None,
        store: None,
        storage_reset: false,
        device: Default::default(),
        performance: Default::default(),
        reports: Default::default(),
        error_reporting: Default::default(),
        prefs_writer: None,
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
